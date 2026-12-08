//! MongoDB Extended JSON v2 (relaxed and canonical) and the shell's syntax, both ways, straight between text and
//! BSON (no serde_json in between, so the order of the fields stays). The reader takes what people paste: strict
//! JSON, extended JSON wrappers ({"$oid": ...}, {"$date": ...}, ...), and the shell's forms (unquoted keys, single
//! quotes, ObjectId("..."), ISODate("..."), NumberLong(..), /regex/i, comments, trailing commas).
use super::bson::{self, Bson, Doc};
use base64::Engine;
use std::fmt::Write as _;

/// How BSON is written as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// numbers as JSON numbers, dates as ISO text (Extended JSON v2 relaxed)
    Relaxed,
    /// every type kept exactly ({"$numberInt": "1"}, ...)
    Canonical,
    /// the shell's look: ObjectId("..."), ISODate("..."), NumberLong(..)
    Shell,
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s.trim()).ok()
}

pub fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn double_text(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        format!("{f:?}")
    }
}

fn uuid_text(b: &[u8]) -> String {
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// One value as text. indent: Some(n) pretty-prints with n spaces per level.
pub fn write(v: &Bson, mode: Mode, indent: Option<usize>) -> String {
    let mut out = String::new();
    write_value(&mut out, v, mode, indent, 0);
    out
}

pub fn write_doc(d: &Doc, mode: Mode, indent: Option<usize>) -> String {
    let mut out = String::new();
    write_fields(&mut out, d.0.iter().map(|(k, v)| (k.as_str(), v)), mode, indent, 0);
    out
}

fn newline(out: &mut String, indent: Option<usize>, level: usize) {
    if let Some(n) = indent {
        out.push('\n');
        out.push_str(&" ".repeat(n * level));
    }
}

fn write_fields<'a>(out: &mut String, fields: impl ExactSizeIterator<Item = (&'a str, &'a Bson)>, mode: Mode, indent: Option<usize>, level: usize) {
    if fields.len() == 0 {
        out.push_str("{}");
        return;
    }
    out.push('{');
    for (i, (k, v)) in fields.enumerate() {
        if i > 0 {
            out.push(',');
        }
        if indent.is_some() {
            newline(out, indent, level + 1);
        } else if i > 0 {
            out.push(' ');
        }
        out.push_str(&quote(k));
        out.push_str(": ");
        write_value(out, v, mode, indent, level + 1);
    }
    newline(out, indent, level);
    out.push('}');
}

fn wrap(out: &mut String, key: &str, inner: &str) {
    let _ = write!(out, "{{{}: {inner}}}", quote(key));
}

fn write_value(out: &mut String, v: &Bson, mode: Mode, indent: Option<usize>, level: usize) {
    let canon = mode == Mode::Canonical;
    let shell = mode == Mode::Shell;
    match v {
        Bson::Double(f) => {
            if shell {
                out.push_str(&double_text(*f));
            } else if canon || !f.is_finite() {
                wrap(out, "$numberDouble", &quote(&if f.is_finite() { format!("{f:?}") } else { double_text(*f) }));
            } else {
                out.push_str(&double_text(*f));
            }
        }
        Bson::String(s) => out.push_str(&quote(s)),
        Bson::Document(d) => write_fields(out, d.0.iter().map(|(k, v)| (k.as_str(), v)), mode, indent, level),
        Bson::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent.is_some() {
                    newline(out, indent, level + 1);
                } else if i > 0 {
                    out.push(' ');
                }
                write_value(out, x, mode, indent, level + 1);
            }
            newline(out, indent, level);
            out.push(']');
        }
        Bson::Binary(sub, b) => {
            if shell {
                if *sub == 4 && b.len() == 16 {
                    let _ = write!(out, "UUID(\"{}\")", uuid_text(b));
                } else {
                    let _ = write!(out, "BinData({sub}, \"{}\")", b64(b));
                }
            } else {
                let _ = write!(out, "{{\"$binary\": {{\"base64\": {}, \"subType\": \"{sub:02x}\"}}}}", quote(&b64(b)));
            }
        }
        Bson::Undefined => out.push_str(if shell { "undefined" } else { "{\"$undefined\": true}" }),
        Bson::ObjectId(o) => {
            if shell {
                let _ = write!(out, "ObjectId(\"{}\")", bson::oid_hex(o));
            } else {
                wrap(out, "$oid", &quote(&bson::oid_hex(o)));
            }
        }
        Bson::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Bson::DateTime(ms) => {
            if shell {
                let _ = write!(out, "ISODate(\"{}\")", bson::iso_date(*ms));
            } else if !canon && (0..253_402_300_800_000).contains(ms) {
                wrap(out, "$date", &quote(&bson::iso_date(*ms)));
            } else {
                let _ = write!(out, "{{\"$date\": {{\"$numberLong\": \"{ms}\"}}}}");
            }
        }
        Bson::Null => out.push_str("null"),
        Bson::Regex(p, o) => {
            if shell && !p.contains('/') && !p.is_empty() {
                let _ = write!(out, "/{p}/{o}");
            } else {
                let _ = write!(out, "{{\"$regularExpression\": {{\"pattern\": {}, \"options\": {}}}}}", quote(p), quote(o));
            }
        }
        Bson::DbPointer(ns, id) => {
            let _ = write!(out, "{{\"$dbPointer\": {{\"$ref\": {}, \"$id\": {{\"$oid\": \"{}\"}}}}}}", quote(ns), bson::oid_hex(id));
        }
        Bson::JavaScript(c) => wrap(out, "$code", &quote(c)),
        Bson::Symbol(s) => wrap(out, "$symbol", &quote(s)),
        Bson::JsWithScope(c, s) => {
            let _ = write!(out, "{{\"$code\": {}, \"$scope\": ", quote(c));
            write_fields(out, s.0.iter().map(|(k, v)| (k.as_str(), v)), mode, None, 0);
            out.push('}');
        }
        Bson::Int32(i) => {
            if canon {
                wrap(out, "$numberInt", &quote(&i.to_string()));
            } else {
                let _ = write!(out, "{i}");
            }
        }
        Bson::Timestamp(t, i) => {
            if shell {
                let _ = write!(out, "Timestamp({{\"t\": {t}, \"i\": {i}}})");
            } else {
                let _ = write!(out, "{{\"$timestamp\": {{\"t\": {t}, \"i\": {i}}}}}");
            }
        }
        Bson::Int64(i) => {
            if shell {
                if i32::try_from(*i).is_ok() {
                    let _ = write!(out, "NumberLong({i})");
                } else {
                    let _ = write!(out, "NumberLong(\"{i}\")");
                }
            } else if canon {
                wrap(out, "$numberLong", &quote(&i.to_string()));
            } else {
                let _ = write!(out, "{i}");
            }
        }
        Bson::Decimal128(d) => {
            if shell {
                let _ = write!(out, "NumberDecimal(\"{}\")", bson::decimal_to_string(d));
            } else {
                wrap(out, "$numberDecimal", &quote(&bson::decimal_to_string(d)));
            }
        }
        Bson::MinKey => out.push_str(if shell { "MinKey()" } else { "{\"$minKey\": 1}" }),
        Bson::MaxKey => out.push_str(if shell { "MaxKey()" } else { "{\"$maxKey\": 1}" }),
    }
}

/// A short text of a value for a cell or a tree row.
pub fn brief(v: &Bson, max: usize) -> String {
    let t = match v {
        Bson::String(s) => s.clone(),
        Bson::Document(d) => format!("{{{} field{}}}", d.len(), if d.len() == 1 { "" } else { "s" }),
        Bson::Array(a) => format!("[{} item{}]", a.len(), if a.len() == 1 { "" } else { "s" }),
        Bson::Double(f) => double_text(*f),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::DateTime(ms) => bson::iso_date(*ms),
        Bson::Decimal128(d) => bson::decimal_to_string(d),
        other => write(other, Mode::Shell, None),
    };
    let t: String = t.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
    if t.chars().count() > max {
        format!("{}…", t.chars().take(max).collect::<String>())
    } else {
        t
    }
}

// ---------- reading ----------

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (line {}, column {})", self.message, self.line, self.col)
    }
}

pub struct Parser<'a> {
    s: &'a str,
    pub i: usize,
}

impl<'a> Parser<'a> {
    pub fn new(s: &'a str) -> Parser<'a> {
        Parser { s, i: 0 }
    }

    pub fn err(&self, m: impl Into<String>) -> ParseError {
        let before = &self.s[..self.i.min(self.s.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0) + 1;
        ParseError { message: m.into(), line, col }
    }

    pub fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    pub fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    pub fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        Some(c)
    }

    /// Skips spaces and comments.
    pub fn ws(&mut self) {
        loop {
            let r = self.rest();
            if let Some(c) = r.chars().next().filter(|c| c.is_whitespace()) {
                self.i += c.len_utf8();
            } else if r.starts_with("//") {
                self.i += r.find('\n').unwrap_or(r.len());
            } else if r.starts_with("/*") {
                self.i += r[2..].find("*/").map(|n| n + 4).unwrap_or(r.len());
            } else {
                break;
            }
        }
    }

    pub fn eat(&mut self, c: char) -> bool {
        self.ws();
        if self.peek() == Some(c) {
            self.i += c.len_utf8();
            true
        } else {
            false
        }
    }

    pub fn expect(&mut self, c: char) -> Result<(), ParseError> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.err(format!("Expected '{c}'{}", self.found())))
        }
    }

    fn found(&self) -> String {
        match self.peek() {
            Some(c) => format!(", found '{c}'"),
            None => " before the end".into(),
        }
    }

    pub fn at_end(&mut self) -> bool {
        self.ws();
        self.i >= self.s.len()
    }

    /// An identifier: letters, digits, _ and $.
    pub fn ident(&mut self) -> Option<String> {
        self.ws();
        let r = self.rest();
        let n = r.char_indices().find(|(i, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$' || (*i > 0 && c.is_ascii_digit()))).map(|(i, _)| i).unwrap_or(r.len());
        if n == 0 || r.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        self.i += n;
        Some(r[..n].to_string())
    }

    pub fn string(&mut self) -> Result<String, ParseError> {
        self.ws();
        let q = self.bump().ok_or_else(|| self.err("Expected a string"))?;
        if q != '"' && q != '\'' {
            return Err(self.err("Expected a string"));
        }
        let mut out = String::new();
        loop {
            let c = self.bump().ok_or_else(|| self.err("A string has no closing quote"))?;
            if c == q {
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let e = self.bump().ok_or_else(|| self.err("A string has no closing quote"))?;
            match e {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                '0' => out.push('\0'),
                'u' => {
                    let hex = self.rest().get(..4).ok_or_else(|| self.err("Bad \\u escape"))?;
                    let mut code = u32::from_str_radix(hex, 16).map_err(|_| self.err("Bad \\u escape"))?;
                    self.i += 4;
                    if (0xD800..0xDC00).contains(&code) && self.rest().starts_with("\\u") {
                        if let Some(lo) = self.rest().get(2..6).and_then(|h| u32::from_str_radix(h, 16).ok()).filter(|l| (0xDC00..0xE000).contains(l)) {
                            self.i += 6;
                            code = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                        }
                    }
                    out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                }
                'x' => {
                    let hex = self.rest().get(..2).ok_or_else(|| self.err("Bad \\x escape"))?;
                    let code = u32::from_str_radix(hex, 16).map_err(|_| self.err("Bad \\x escape"))?;
                    self.i += 2;
                    out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                }
                '\n' => {}
                other => out.push(other),
            }
        }
    }

    fn number(&mut self) -> Result<Bson, ParseError> {
        self.ws();
        let r = self.rest();
        let n = r.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || *c == 'e' || *c == 'E' || *c == 'x' || *c == 'X' || c.is_ascii_hexdigit() || ((*c == '-' || *c == '+') && (*i == 0 || matches!(r.as_bytes()[i - 1], b'e' | b'E'))))).map(|(i, _)| i).unwrap_or(r.len());
        let t = &r[..n];
        self.i += n;
        number_value(t).ok_or_else(|| self.err(format!("Bad number '{t}'")))
    }

    /// One value.
    pub fn value(&mut self) -> Result<Bson, ParseError> {
        self.ws();
        let c = self.peek().ok_or_else(|| self.err("Expected a value before the end"))?;
        match c {
            '{' => {
                self.i += 1;
                let mut d = Doc::new();
                loop {
                    if self.eat('}') {
                        break;
                    }
                    self.ws();
                    let key = match self.peek() {
                        Some('"') | Some('\'') => self.string()?,
                        _ => {
                            let r = self.rest();
                            let n = r.char_indices().find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$' || *c == '.' || *c == '-')).map(|(i, _)| i).unwrap_or(r.len());
                            if n == 0 {
                                return Err(self.err(format!("Expected a field name{}", self.found())));
                            }
                            self.i += n;
                            r[..n].to_string()
                        }
                    };
                    self.expect(':')?;
                    let v = self.value()?;
                    d.0.push((key, v));
                    if self.eat(',') {
                        continue;
                    }
                    self.expect('}')?;
                    break;
                }
                Ok(from_wrapper(d).map_err(|m| self.err(m))?)
            }
            '[' => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    if self.eat(']') {
                        break;
                    }
                    a.push(self.value()?);
                    if self.eat(',') {
                        continue;
                    }
                    self.expect(']')?;
                    break;
                }
                Ok(Bson::Array(a))
            }
            '"' | '\'' => Ok(Bson::String(self.string()?)),
            '/' => {
                self.i += 1;
                let mut pat = String::new();
                let mut class = false;
                loop {
                    let c = self.bump().ok_or_else(|| self.err("A regular expression has no closing /"))?;
                    match c {
                        '\\' => {
                            pat.push(c);
                            if let Some(n) = self.bump() {
                                pat.push(n);
                            }
                        }
                        '[' => {
                            class = true;
                            pat.push(c);
                        }
                        ']' => {
                            class = false;
                            pat.push(c);
                        }
                        '/' if !class => break,
                        c => pat.push(c),
                    }
                }
                let r = self.rest();
                let n = r.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(r.len());
                let flags = r[..n].to_string();
                self.i += n;
                Ok(Bson::Regex(pat, flags))
            }
            '-' | '+' | '.' | '0'..='9' => {
                if self.rest().starts_with("-Infinity") {
                    self.i += 9;
                    return Ok(Bson::Double(f64::NEG_INFINITY));
                }
                self.number()
            }
            _ => {
                let start = self.i;
                let mut word = self.ident().ok_or_else(|| self.err(format!("Unexpected '{c}'")))?;
                if word == "new" {
                    word = self.ident().ok_or_else(|| self.err("Expected a type after new"))?;
                }
                match word.as_str() {
                    "true" => return Ok(Bson::Bool(true)),
                    "false" => return Ok(Bson::Bool(false)),
                    "null" => return Ok(Bson::Null),
                    "undefined" => return Ok(Bson::Undefined),
                    "Infinity" => return Ok(Bson::Double(f64::INFINITY)),
                    "NaN" => return Ok(Bson::Double(f64::NAN)),
                    _ => {}
                }
                self.ws();
                if self.peek() != Some('(') {
                    match word.as_str() {
                        "MinKey" => return Ok(Bson::MinKey),
                        "MaxKey" => return Ok(Bson::MaxKey),
                        _ => {
                            self.i = start;
                            return Err(self.err(format!("Unknown word '{word}'")));
                        }
                    }
                }
                self.i += 1;
                let mut args = Vec::new();
                loop {
                    if self.eat(')') {
                        break;
                    }
                    args.push(self.value()?);
                    if self.eat(',') {
                        continue;
                    }
                    self.expect(')')?;
                    break;
                }
                constructor(&word, args).map_err(|m| {
                    self.i = start;
                    self.err(m)
                })
            }
        }
    }
}

fn number_value(t: &str) -> Option<Bson> {
    let (neg, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        let v = i64::from_str_radix(h, 16).ok()?;
        let v = if neg { -v } else { v };
        return Some(i32::try_from(v).map(Bson::Int32).unwrap_or(Bson::Int64(v)));
    }
    if body.is_empty() || !body.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    if body.bytes().all(|c| c.is_ascii_digit()) {
        if let Ok(v) = t.parse::<i64>() {
            return Some(i32::try_from(v).map(Bson::Int32).unwrap_or(Bson::Int64(v)));
        }
    }
    t.parse::<f64>().ok().map(Bson::Double)
}

fn arg_str(args: &[Bson], i: usize, what: &str) -> Result<String, String> {
    match args.get(i) {
        Some(Bson::String(s)) => Ok(s.clone()),
        Some(Bson::Int32(n)) => Ok(n.to_string()),
        Some(Bson::Int64(n)) => Ok(n.to_string()),
        Some(Bson::Double(f)) => Ok(double_text(*f)),
        _ => Err(format!("{what} expects a value")),
    }
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    let s: String = s.chars().filter(|c| *c != '-').collect();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// ObjectId("..."), ISODate("..."), NumberLong(1), ... of the shell.
fn constructor(name: &str, args: Vec<Bson>) -> Result<Bson, String> {
    Ok(match name {
        "ObjectId" | "ObjectID" => match args.first() {
            None => Bson::ObjectId(bson::oid_new()),
            Some(Bson::String(s)) => Bson::ObjectId(bson::oid_parse(s).ok_or("ObjectId expects 24 hexadecimal characters")?),
            _ => return Err("ObjectId expects 24 hexadecimal characters".into()),
        },
        "ISODate" | "Date" => match args.first() {
            None => Bson::DateTime(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)),
            Some(Bson::String(s)) => Bson::DateTime(bson::parse_iso_date(s).ok_or_else(|| format!("Not a date: {s}"))?),
            Some(v) => Bson::DateTime(v.as_i64().ok_or("Date expects a text or milliseconds")?),
        },
        "NumberLong" | "Long" | "Int64" => Bson::Int64(arg_str(&args, 0, name)?.trim().parse::<i64>().map_err(|_| format!("{name} expects a whole number"))?),
        "NumberInt" | "Int32" => Bson::Int32(arg_str(&args, 0, name)?.trim().parse::<i32>().map_err(|_| format!("{name} expects a 32-bit whole number"))?),
        "Double" | "Number" => Bson::Double(arg_str(&args, 0, name)?.trim().parse::<f64>().map_err(|_| format!("{name} expects a number"))?),
        "NumberDecimal" | "Decimal128" => Bson::Decimal128(bson::decimal_parse(&arg_str(&args, 0, name)?).ok_or("NumberDecimal expects a decimal number")?),
        "UUID" => {
            let s = arg_str(&args, 0, name)?;
            let b = hex_bytes(&s).filter(|b| b.len() == 16).ok_or("UUID expects 32 hexadecimal characters")?;
            Bson::Binary(4, b)
        }
        "BinData" => {
            let sub = args.first().and_then(|v| v.as_i64()).ok_or("BinData expects (subtype, base64)")?;
            let data = unb64(&arg_str(&args, 1, name)?).ok_or("BinData: the data is not base64")?;
            Bson::Binary(sub as u8, data)
        }
        "HexData" => {
            let sub = args.first().and_then(|v| v.as_i64()).ok_or("HexData expects (subtype, hex)")?;
            Bson::Binary(sub as u8, hex_bytes(&arg_str(&args, 1, name)?).ok_or("HexData: the data is not hexadecimal")?)
        }
        "Timestamp" => match args.as_slice() {
            [Bson::Document(d)] => Bson::Timestamp(d.int("t").unwrap_or(0) as u32, d.int("i").unwrap_or(0) as u32),
            [t, i] => Bson::Timestamp(t.as_i64().unwrap_or(0) as u32, i.as_i64().unwrap_or(0) as u32),
            [] => Bson::Timestamp(0, 0),
            _ => return Err("Timestamp expects (seconds, increment)".into()),
        },
        "RegExp" => Bson::Regex(arg_str(&args, 0, name)?, args.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string()),
        "MinKey" => Bson::MinKey,
        "MaxKey" => Bson::MaxKey,
        "Code" => Bson::JavaScript(arg_str(&args, 0, name)?),
        _ => return Err(format!("Unknown function {name}()")),
    })
}

/// An object that is an extended JSON wrapper becomes its value; any other stays a document.
fn from_wrapper(d: Doc) -> Result<Bson, String> {
    let first = match d.0.first() {
        Some((k, _)) if k.starts_with('$') => k.clone(),
        _ => return Ok(Bson::Document(d)),
    };
    let one = d.len() == 1;
    let v = &d.0[0].1;
    let text = |v: &Bson| -> Option<String> {
        match v {
            Bson::String(s) => Some(s.clone()),
            _ => None,
        }
    };
    let out = match (first.as_str(), one) {
        ("$oid", true) => text(v).and_then(|s| bson::oid_parse(&s)).map(Bson::ObjectId).ok_or("$oid expects 24 hexadecimal characters")?,
        ("$numberInt", true) => Bson::Int32(text(v).and_then(|s| s.parse().ok()).ok_or("$numberInt expects a whole number in quotes")?),
        ("$numberLong", true) => Bson::Int64(text(v).and_then(|s| s.parse().ok()).or_else(|| v.as_i64()).ok_or("$numberLong expects a whole number in quotes")?),
        ("$numberDouble", true) => Bson::Double(text(v).and_then(|s| match s.as_str() {
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            "NaN" => Some(f64::NAN),
            s => s.parse().ok(),
        }).ok_or("$numberDouble expects a number in quotes")?),
        ("$numberDecimal", true) => Bson::Decimal128(text(v).and_then(|s| bson::decimal_parse(&s)).ok_or("$numberDecimal expects a decimal number in quotes")?),
        ("$date", true) => match v {
            Bson::String(s) => Bson::DateTime(bson::parse_iso_date(s).ok_or_else(|| format!("Not a date: {s}"))?),
            Bson::Int64(n) => Bson::DateTime(*n),
            Bson::Int32(n) => Bson::DateTime(*n as i64),
            Bson::Double(f) => Bson::DateTime(*f as i64),
            _ => return Err("$date expects ISO text or {\"$numberLong\": ...}".into()),
        },
        ("$binary", _) => match (v, d.get("$type")) {
            (Bson::Document(b), None) => {
                let data = b.str("base64").and_then(unb64).ok_or("$binary expects base64")?;
                let sub = b.str("subType").and_then(|s| u8::from_str_radix(s, 16).ok()).ok_or("$binary expects a subType in hexadecimal")?;
                Bson::Binary(sub, data)
            }
            (Bson::String(s), Some(Bson::String(t))) if d.len() == 2 => Bson::Binary(u8::from_str_radix(t, 16).map_err(|_| "$type expects hexadecimal")?, unb64(s).ok_or("$binary expects base64")?),
            _ => return Ok(Bson::Document(d)),
        },
        ("$uuid", true) => Bson::Binary(4, text(v).and_then(|s| hex_bytes(&s)).filter(|b| b.len() == 16).ok_or("$uuid expects a UUID")?),
        ("$regularExpression", true) => match v {
            Bson::Document(r) => Bson::Regex(r.str("pattern").unwrap_or("").to_string(), r.str("options").unwrap_or("").to_string()),
            _ => return Err("$regularExpression expects {pattern, options}".into()),
        },
        // the legacy {"$regex": "x", "$options": "i"} stays a document: in a query it is the operator
        ("$timestamp", true) => match v {
            Bson::Document(t) => Bson::Timestamp(t.int("t").unwrap_or(0) as u32, t.int("i").unwrap_or(0) as u32),
            _ => return Err("$timestamp expects {t, i}".into()),
        },
        ("$minKey", true) => Bson::MinKey,
        ("$maxKey", true) => Bson::MaxKey,
        ("$undefined", true) => Bson::Undefined,
        ("$symbol", true) => Bson::Symbol(text(v).unwrap_or_default()),
        ("$code", true) => Bson::JavaScript(text(v).unwrap_or_default()),
        ("$code", false) if d.len() == 2 => match d.get("$scope") {
            Some(Bson::Document(s)) => Bson::JsWithScope(text(v).unwrap_or_default(), s.clone()),
            _ => return Ok(Bson::Document(d)),
        },
        ("$dbPointer", true) => match v {
            Bson::Document(p) => match (p.str("$ref"), p.get("$id")) {
                (Some(ns), Some(Bson::ObjectId(id))) => Bson::DbPointer(ns.to_string(), *id),
                _ => return Err("$dbPointer expects {$ref, $id}".into()),
            },
            _ => return Err("$dbPointer expects {$ref, $id}".into()),
        },
        _ => Bson::Document(d),
    };
    Ok(out)
}

/// Reads one value; nothing may follow it.
pub fn parse(text: &str) -> Result<Bson, ParseError> {
    let mut p = Parser::new(text);
    let v = p.value()?;
    if !p.at_end() {
        return Err(p.err("Unexpected text after the value"));
    }
    Ok(v)
}

/// Reads a document ({} for empty text).
pub fn parse_doc(text: &str) -> Result<Doc, ParseError> {
    if text.trim().is_empty() {
        return Ok(Doc::new());
    }
    match parse(text)? {
        Bson::Document(d) => Ok(d),
        _ => Err(ParseError { message: "Expected a document { ... }".into(), line: 1, col: 1 }),
    }
}

/// Reads a file of documents: a JSON array of them, or one per line (also documents simply following each other).
pub fn parse_many(text: &str) -> Result<Vec<Doc>, ParseError> {
    let mut p = Parser::new(text);
    p.ws();
    let mut out = Vec::new();
    if p.peek() == Some('[') {
        match p.value()? {
            Bson::Array(a) => {
                for (i, v) in a.into_iter().enumerate() {
                    match v {
                        Bson::Document(d) => out.push(d),
                        _ => return Err(ParseError { message: format!("Item {} of the array is not a document", i + 1), line: 1, col: 1 }),
                    }
                }
            }
            _ => unreachable!(),
        }
        if !p.at_end() {
            return Err(p.err("Unexpected text after the array"));
        }
        return Ok(out);
    }
    while !p.at_end() {
        match p.value()? {
            Bson::Document(d) => out.push(d),
            _ => return Err(p.err("Expected a document")),
        }
        p.eat(',');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaxed_and_canonical() {
        let d = parse_doc(r#"{"_id": {"$oid": "5f1d7a8e9c3b2a1d0e4f5a6b"}, "n": 1, "big": {"$numberLong": "12345678901"}, "f": 1.5, "w": 2.0,
            "at": {"$date": "2024-01-02T03:04:05.678Z"}, "old": {"$date": {"$numberLong": "-5000"}}, "dec": {"$numberDecimal": "1.10"},
            "bin": {"$binary": {"base64": "AQID", "subType": "00"}}, "re": {"$regularExpression": {"pattern": "^a", "options": "i"}},
            "ts": {"$timestamp": {"t": 5, "i": 6}}, "min": {"$minKey": 1}, "inf": {"$numberDouble": "Infinity"}, "s": "a\"b\n", "nested": {"a": [1, {"b": null}]}}"#).unwrap();
        assert!(matches!(d.get("_id"), Some(Bson::ObjectId(_))));
        assert_eq!(d.get("n"), Some(&Bson::Int32(1)));
        assert_eq!(d.get("big"), Some(&Bson::Int64(12345678901)));
        assert_eq!(d.get("w"), Some(&Bson::Double(2.0)));
        assert_eq!(d.get("old"), Some(&Bson::DateTime(-5000)));
        assert_eq!(d.get("bin"), Some(&Bson::Binary(0, vec![1, 2, 3])));
        assert_eq!(d.get("ts"), Some(&Bson::Timestamp(5, 6)));
        // every form reads back as the same BSON
        for mode in [Mode::Relaxed, Mode::Canonical, Mode::Shell] {
            for indent in [None, Some(2)] {
                let t = write_doc(&d, mode, indent);
                assert_eq!(parse_doc(&t).unwrap(), d, "{mode:?} {t}");
            }
        }
        let relaxed = write_doc(&d, Mode::Relaxed, None);
        assert!(relaxed.contains(r#""n": 1,"#), "{relaxed}");
        assert!(relaxed.contains(r#""w": 2.0"#), "{relaxed}");
        assert!(relaxed.contains(r#""at": {"$date": "2024-01-02T03:04:05.678Z"}"#), "{relaxed}");
        let canon = write_doc(&d, Mode::Canonical, None);
        assert!(canon.contains(r#""n": {"$numberInt": "1"}"#), "{canon}");
        assert!(canon.contains(r#""at": {"$date": {"$numberLong": "1704164645678"}}"#), "{canon}");
    }

    #[test]
    fn shell_syntax() {
        let d = parse_doc(
            "{ _id: ObjectId('5f1d7a8e9c3b2a1d0e4f5a6b'), name: 'Ann', // a comment\n age: NumberInt(30), n: NumberLong(\"9007199254740993\"),
               at: ISODate('2024-01-02'), d: new Date(0), re: /^an+\\/x[/]/i, u: UUID('0123456789abcdef0123456789abcdef'),
               'a.b': -1, h: 0x10, tags: ['x', 'y',], dec: NumberDecimal('0.1'), ts: Timestamp(1, 2), e: 1e3 }",
        )
        .unwrap();
        assert_eq!(d.get("name"), Some(&Bson::String("Ann".into())));
        assert_eq!(d.get("age"), Some(&Bson::Int32(30)));
        assert_eq!(d.get("n"), Some(&Bson::Int64(9007199254740993)));
        assert_eq!(d.get("d"), Some(&Bson::DateTime(0)));
        assert_eq!(d.get("re"), Some(&Bson::Regex("^an+\\/x[/]".into(), "i".into())));
        assert_eq!(d.get("a.b"), Some(&Bson::Int32(-1)));
        assert_eq!(d.get("h"), Some(&Bson::Int32(16)));
        assert_eq!(d.get("e"), Some(&Bson::Double(1000.0)));
        assert_eq!(d.array("tags").map(|a| a.len()), Some(2));
        assert!(matches!(d.get("u"), Some(Bson::Binary(4, b)) if b.len() == 16));
        // a query operator stays a document
        let q = parse_doc(r#"{"name": {"$regex": "^a", "$options": "i"}, "n": {"$gt": 5}}"#).unwrap();
        assert!(matches!(q.get("name"), Some(Bson::Document(_))));
        assert!(matches!(q.get("n"), Some(Bson::Document(_))));
    }

    #[test]
    fn errors_tell_where() {
        let e = parse_doc("{\n  a: 1,\n  b: }").unwrap_err();
        assert_eq!(e.line, 3);
        assert!(parse_doc("{a: ObjectId('xyz')}").is_err());
        assert!(parse_doc("{a: 1} extra").is_err());
        assert!(parse_doc("[1]").is_err());
        assert!(parse("Foo(1)").is_err());
        assert_eq!(parse_doc("  ").unwrap(), Doc::new());
    }

    #[test]
    fn many_documents() {
        let lines = "{\"a\": 1}\n{\"a\": 2}\n\n{a: 3}\n";
        assert_eq!(parse_many(lines).unwrap().len(), 3);
        let arr = "[{\"a\": 1}, {\"a\": 2}]";
        assert_eq!(parse_many(arr).unwrap().len(), 2);
        assert!(parse_many("[1, 2]").is_err());
        assert_eq!(parse_many("").unwrap().len(), 0);
    }

    #[test]
    fn brief_texts() {
        assert_eq!(brief(&Bson::String("a\nb".into()), 10), "a b");
        assert_eq!(brief(&Bson::String("abcdefghijkl".into()), 5), "abcde…");
        assert_eq!(brief(&Bson::Document(Doc::new().with("a", 1)), 20), "{1 field}");
        assert_eq!(brief(&Bson::ObjectId([0; 12]), 40), "ObjectId(\"000000000000000000000000\")");
    }
}
