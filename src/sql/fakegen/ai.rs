//! Realistic values written by the AI provider the user chose in Settings (Anthropic API, a logged-in Claude Code
//! or Codex CLI, or Ollama: code/ai.rs `ask`), for text columns such as product names, descriptions, reviews and
//! comments. Only the structure is sent: the table and column names, types, lengths, NULL / unique and the values
//! of a list; never rows of the database, unless the user ticks "send 5 sample rows" (then 5 rows of only the AI
//! columns go along as examples of the style). The answer must be JSON rows; every value is checked against its
//! column (type, length, list, unique) and a value that fails falls back to the column's normal generator.
//! Cost-aware: rows per request are capped (50), the requests per table too, and rows beyond what the AI wrote reuse
//! its values (non-unique columns) or the generator.
use super::super::copy::{self, Holds};
use super::super::diff::canon;
use super::super::Value;
use super::locale::Locale;
use super::{parse_date, ColSpec, Gen, Rng};
use crate::views::code::codecore::ai as provider;
use serde_json::{json, Value as J};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_PER_REQUEST: usize = 50;
pub const MAX_REQUESTS: usize = 100;

/// How much the AI is asked.
#[derive(Debug, Clone, PartialEq)]
pub struct AiOpts {
    /// rows per request (1..=50)
    pub per_request: usize,
    /// requests per table at most
    pub max_requests: usize,
    /// send 5 existing rows of the AI columns as examples
    pub samples: bool,
}

impl Default for AiOpts {
    fn default() -> Self {
        AiOpts { per_request: 20, max_requests: 5, samples: false }
    }
}

impl AiOpts {
    pub fn to_json(&self) -> J {
        json!({ "perRequest": self.per_request, "maxRequests": self.max_requests, "samples": self.samples })
    }
    pub fn from_json(v: &J) -> AiOpts {
        let d = AiOpts::default();
        AiOpts {
            per_request: v["perRequest"].as_u64().map(|n| n as usize).unwrap_or(d.per_request).clamp(1, MAX_PER_REQUEST),
            max_requests: v["maxRequests"].as_u64().map(|n| n as usize).unwrap_or(d.max_requests).clamp(1, MAX_REQUESTS),
            samples: v["samples"].as_bool().unwrap_or(false),
        }
    }
}

/// The requests a table of `rows` rows costs.
pub fn requests_needed(rows: u64, o: &AiOpts) -> usize {
    let per = o.per_request.clamp(1, MAX_PER_REQUEST) as u64;
    (rows.div_ceil(per) as usize).min(o.max_requests)
}

/// What the AI is told about a column.
#[derive(Debug, Clone, PartialEq)]
pub struct AiCol {
    pub name: String,
    pub type_: String,
    pub holds: Holds,
    pub max_len: Option<usize>,
    pub nullable: bool,
    pub unique: bool,
    /// the values of a list (ENUM, CHECK, a weighted list)
    pub values: Vec<String>,
}

impl AiCol {
    pub fn of(c: &ColSpec, unique: bool) -> AiCol {
        let values = match &c.gen {
            Gen::Enum(v) => v.clone(),
            Gen::Weighted(v) => v.iter().map(|(s, _)| s.clone()).collect(),
            _ => Vec::new(),
        };
        AiCol { name: c.name.clone(), type_: c.type_.clone(), holds: copy::holds(&c.type_), max_len: c.max_len, nullable: c.nullable, unique, values }
    }
}

/// Columns that "Use AI" on a table fills: text that people write (names of things, titles, descriptions, reviews,
/// comments), not keys, codes, people's data or lists.
pub fn suitable(c: &ColSpec) -> bool {
    if copy::holds(&c.type_) != Holds::Text || c.max_len.is_some_and(|l| l < 8) {
        return false;
    }
    let n = c.name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    let words = ["product", "produk", "title", "judul", "review", "ulasan", "comment", "komentar", "description", "deskripsi", "desc", "note", "catatan", "summary", "ringkasan", "bio", "message", "pesan", "content", "isi", "body", "headline", "subject", "tagline", "slogan", "caption", "feedback", "keterangan", "itemname", "menu"];
    matches!(c.gen, Gen::Lorem { .. }) || (words.iter().any(|w| n.contains(w)) && !matches!(c.gen, Gen::Pick(_) | Gen::Skip | Gen::Enum(_) | Gen::Uuid | Gen::Email))
}

pub const SYSTEM: &str = "You write realistic test data for a database table. You are given the table's name and its \
columns (name, type, limits). Answer with one JSON object and nothing else: {\"rows\": [ {...}, ... ]}, with exactly \
the requested number of rows, each an object with exactly the listed column names as keys. Values must fit their \
column: numbers as JSON numbers, booleans as true/false, dates as \"YYYY-MM-DD\", timestamps as \"YYYY-MM-DD \
HH:MM:SS\", text within the maximum length, one of the listed values where a list is given, different in every row \
where the column is unique. Make the rows varied and believable, as a real application would hold them; the rows of \
one answer belong together (a product's name and its description describe the same product). Never use real \
people's private data.";

/// The question: the table, its AI columns, how many rows, the language, and (only when the user allowed it) some
/// existing rows as examples of the style.
pub fn user_prompt(table: &str, cols: &[AiCol], n: usize, l: Locale, samples: &[Vec<String>]) -> String {
    let mut out = format!("Table: {table}\nRows to write: {n}\nColumns:\n");
    for c in cols {
        let mut limits = Vec::new();
        if let Some(m) = c.max_len {
            limits.push(format!("at most {m} characters"));
        }
        limits.push(if c.nullable { "may be null (rarely)".to_string() } else { "never null".to_string() });
        if c.unique {
            limits.push("unique".to_string());
        }
        if !c.values.is_empty() {
            limits.push(format!("one of: {}", c.values.iter().take(40).map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join(", ")));
        }
        out.push_str(&format!("- {} ({}): {}\n", c.name, if c.type_.is_empty() { "text" } else { &c.type_ }, limits.join(", ")));
    }
    if l == Locale::Id {
        out.push_str("\nWrite the text in Indonesian (Bahasa Indonesia), with Indonesian names, places and prices in rupiah where they fit.\n");
    }
    if !samples.is_empty() {
        out.push_str("\nExisting rows, as examples of the style only (do not copy them):\n");
        for r in samples.iter().take(5) {
            let o: serde_json::Map<String, J> = cols.iter().zip(r).map(|(c, v)| (c.name.clone(), J::String(v.chars().take(300).collect()))).collect();
            out.push_str(&J::Object(o).to_string());
            out.push('\n');
        }
    }
    out.push_str(&format!("\nAnswer with {{\"rows\": [...]}} holding {n} rows."));
    out
}

/// The rows of an answer: the JSON object {"rows": [...]} (or a bare array), also inside a ``` block or after some
/// words.
pub fn extract_rows(answer: &str) -> Result<Vec<serde_json::Map<String, J>>, String> {
    let t = answer.trim();
    let candidates = [t.find('{').map(|a| (a, t.rfind('}'))), t.find('[').map(|a| (a, t.rfind(']')))];
    let mut parsed: Option<J> = serde_json::from_str(t).ok();
    if parsed.is_none() {
        for (a, b) in candidates.into_iter().flatten() {
            if let Some(b) = b.filter(|b| *b > a) {
                if let Ok(v) = serde_json::from_str::<J>(&t[a..=b]) {
                    parsed = Some(v);
                    break;
                }
            }
        }
    }
    let v = parsed.ok_or("The AI's answer is not JSON.")?;
    let list = match &v {
        J::Array(a) => a.clone(),
        J::Object(o) => o.get("rows").or_else(|| o.values().find(|x| x.is_array())).and_then(|x| x.as_array()).cloned().ok_or("The AI's answer has no rows.")?,
        _ => return Err("The AI's answer has no rows.".into()),
    };
    Ok(list.into_iter().filter_map(|r| r.as_object().cloned()).collect())
}

/// A value of the answer made a value of the column, or None when it does not fit.
pub fn check_value(c: &AiCol, v: &J) -> Option<Value> {
    if v.is_null() {
        return c.nullable.then_some(Value::Null);
    }
    let text = match v {
        J::String(s) => s.trim().to_string(),
        J::Number(n) => n.to_string(),
        J::Bool(b) => b.to_string(),
        _ => return None,
    };
    let out = match c.holds {
        Holds::Int => Value::Int(match v {
            J::Number(n) => n.as_i64()?,
            _ => text.parse().ok()?,
        }),
        Holds::Num => {
            let f: f64 = text.parse().ok()?;
            if !f.is_finite() {
                return None;
            }
            // within the digits of numeric(p, s)
            let t = c.type_.to_ascii_lowercase();
            if let Some((p, s)) = t.split_once('(').and_then(|(_, x)| x.trim_end_matches(')').split_once(',')).and_then(|(p, s)| Some((p.trim().parse::<i32>().ok()?, s.trim().parse::<i32>().ok()?))) {
                if f.abs() >= 10f64.powi(p - s) {
                    return None;
                }
            }
            Value::Text(text)
        }
        Holds::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Value::Bool(true),
            "false" | "0" | "no" => Value::Bool(false),
            _ => return None,
        },
        Holds::Time => {
            let t = c.type_.to_ascii_lowercase();
            if t.starts_with("time") && !t.starts_with("timestamp") {
                let p: Vec<&str> = text.split(':').collect();
                if !(2..=3).contains(&p.len()) || p.iter().any(|x| x.parse::<u32>().is_err()) {
                    return None;
                }
            } else {
                parse_date(text.get(..10)?)?;
                if t.starts_with("date") && !t.starts_with("datetime") && text.len() != 10 {
                    return None;
                }
            }
            Value::Text(text)
        }
        Holds::Bin => return None,
        Holds::Text => {
            if text.is_empty() || c.max_len.is_some_and(|m| text.chars().count() > m) {
                return None;
            }
            Value::Text(text)
        }
    };
    if !c.values.is_empty() && !c.values.contains(&out.full_text()) {
        return None;
    }
    Some(out)
}

/// Checked rows: the values that fit (None where the generator takes over), counted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checked {
    pub rows: Vec<Vec<Option<Value>>>,
    pub valid: usize,
    pub invalid: usize,
}

/// Checks the rows of an answer; `seen` holds the values of the unique columns so far (one set per column).
pub fn validate(cols: &[AiCol], rows: &[serde_json::Map<String, J>], seen: &mut [HashSet<String>]) -> Checked {
    let mut out = Checked::default();
    for r in rows {
        let mut vals = Vec::with_capacity(cols.len());
        for (i, c) in cols.iter().enumerate() {
            let v = r.get(&c.name).and_then(|v| check_value(c, v)).filter(|v| !c.unique || v.is_null() || seen[i].insert(canon(v)));
            if v.is_some() {
                out.valid += 1;
            } else {
                out.invalid += 1;
            }
            vals.push(v);
        }
        out.rows.push(vals);
    }
    out
}

/// What the AI wrote for a table.
#[derive(Debug, Clone, Default)]
pub struct Pool {
    /// the AI columns (indexes in the generator's columns)
    pub cols: Vec<usize>,
    pub unique: Vec<bool>,
    pub rows: Vec<Vec<Option<Value>>>,
    pub requests: usize,
    pub valid: usize,
    pub invalid: usize,
    pub errors: Vec<String>,
}

impl Pool {
    /// The values for row `row` (0-based): the AI's own row while there are, then its values again for the columns
    /// that need not be unique (unique ones go back to the generator).
    pub fn overrides(&self, row: u64, rng: &mut Rng) -> Vec<(usize, Value)> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let (r, fresh) = if (row as usize) < self.rows.len() { (&self.rows[row as usize], true) } else { (&self.rows[rng.range(0, self.rows.len() as i64 - 1) as usize], false) };
        r.iter().enumerate().filter(|(i, _)| fresh || !self.unique[*i]).filter_map(|(i, v)| v.clone().map(|v| (self.cols[i], v))).collect()
    }
}

/// Asks for the rows of a table, request after request (stops on `cancel`, after two failed requests in a row, or
/// at the cap). `ask(system, user)` is the provider.
#[allow(clippy::too_many_arguments)]
pub fn fetch(ask: &mut dyn FnMut(&str, &str) -> Result<String, String>, table: &str, cols: &[AiCol], at: Vec<usize>, rows: u64, o: &AiOpts, l: Locale, samples: &[Vec<String>], cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Pool {
    let per = o.per_request.clamp(1, MAX_PER_REQUEST);
    let requests = requests_needed(rows, o);
    let mut pool = Pool { cols: at, unique: cols.iter().map(|c| c.unique).collect(), ..Default::default() };
    let mut seen: Vec<HashSet<String>> = vec![HashSet::new(); cols.len()];
    let mut failed = 0;
    let mut left = rows;
    for k in 0..requests {
        if cancel.load(Ordering::SeqCst) || left == 0 {
            break;
        }
        let n = (left as usize).min(per);
        log(&format!("{table}: AI request {} of {requests} ({n} rows)…", k + 1));
        pool.requests += 1;
        let answer = ask(SYSTEM, &user_prompt(table, cols, n, l, if k == 0 { samples } else { &[] }));
        match answer.and_then(|a| extract_rows(&a)) {
            Ok(list) => {
                failed = 0;
                let c = validate(cols, &list[..list.len().min(n)], &mut seen);
                if c.invalid > 0 {
                    log(&format!("{table}: {} of {} AI values did not fit their column; the generator fills those.", c.invalid, c.valid + c.invalid));
                }
                pool.valid += c.valid;
                pool.invalid += c.invalid;
                left = left.saturating_sub(c.rows.len() as u64);
                pool.rows.extend(c.rows);
            }
            Err(e) => {
                failed += 1;
                log(&format!("{table}: the AI request failed: {e}"));
                pool.errors.push(e);
                if failed >= 2 {
                    log(&format!("{table}: two AI requests failed in a row: the generator fills the rest."));
                    break;
                }
            }
        }
    }
    pool
}

/// The provider of Settings (None when it is off), with the decrypted Anthropic key.
pub fn load_provider() -> Option<(provider::Settings, Option<String>)> {
    let store = crate::store::Store::open().ok()?;
    let s = store.setting(provider::SETTING).map(|v| provider::Settings::from_json(&v)).unwrap_or_default();
    if s.provider == provider::Provider::Off {
        return None;
    }
    let key = if s.provider == provider::Provider::Anthropic { crate::secrets::unprotect(&s.anthropic_key).ok() } else { None };
    Some((s, key))
}

/// What the screens say the AI is: "Ollama · qwen2.5" or "off".
pub fn provider_label() -> String {
    load_provider().map(|(s, _)| s.label()).unwrap_or_else(|| "off".into())
}

/// `ask` of a provider, for `fetch`.
pub fn asker(s: provider::Settings, key: Option<String>) -> impl FnMut(&str, &str) -> Result<String, String> {
    move |system, user| provider::ask(&s, key.clone(), system, user, true, 8000)
}

#[cfg(test)]
mod tests {
    use super::super::super::ColumnInfo;
    use super::*;
    use std::io::{Read, Write};

    fn spec(n: &str, t: &str, g: Gen, nullable: bool) -> ColSpec {
        ColSpec::new(&ColumnInfo { name: n.into(), type_: t.into(), nullable, ..Default::default() }, g)
    }

    #[test]
    fn sql_gen_ai_validation() {
        let cols = vec![
            AiCol::of(&spec("name", "varchar(20)", Gen::Lorem { words: 2 }, false), true),
            AiCol::of(&spec("price", "numeric(6,2)", Gen::Decimal { min: 0.0, max: 9.0, scale: 2 }, false), false),
            AiCol::of(&spec("stock", "int", Gen::Int { min: 0, max: 9 }, true), false),
            AiCol::of(&spec("tier", "varchar(10)", Gen::Enum(vec!["gold".into(), "silver".into()]), false), false),
            AiCol::of(&spec("since", "date", Gen::Date { from: 0, to: 9 }, true), false),
            AiCol::of(&spec("ok", "boolean", Gen::Bool, false), false),
        ];
        let answer = r#"Sure! ```json
{"rows": [
 {"name": "Kopi Gayo 250g", "price": 89.5, "stock": 12, "tier": "gold", "since": "2025-03-01", "ok": true},
 {"name": "Kopi Gayo 250g", "price": "10000", "stock": "x", "tier": "bronze", "since": "2025-13-01", "ok": "maybe"},
 {"name": "A name that is far too long for twenty", "price": 1, "stock": null, "tier": "silver", "since": null, "ok": 0},
 {"price": 2}
]}
```"#;
        let rows = extract_rows(answer).unwrap();
        assert_eq!(rows.len(), 4);
        let mut seen = vec![HashSet::new(); cols.len()];
        let c = validate(&cols, &rows, &mut seen);
        assert_eq!(c.rows[0], vec![Some(Value::Text("Kopi Gayo 250g".into())), Some(Value::Text("89.5".into())), Some(Value::Int(12)), Some(Value::Text("gold".into())), Some(Value::Text("2025-03-01".into())), Some(Value::Bool(true))]);
        // a repeat of a unique value, a price beyond numeric(6,2), not a number, not in the list, a wrong date, not a boolean
        assert_eq!(c.rows[1], vec![None, None, None, None, None, None]);
        assert_eq!(c.rows[2], vec![None, Some(Value::Text("1".into())), Some(Value::Null), Some(Value::Text("silver".into())), Some(Value::Null), Some(Value::Bool(false))]);
        assert_eq!(c.rows[3][1], Some(Value::Text("2".into())));
        assert_eq!(c.rows[3][0], None, "a missing key falls back");
        assert_eq!(c.valid, 6 + 5 + 1);
        assert_eq!(c.invalid, 24 - 12);
        assert!(extract_rows("no json here").is_err());
        assert_eq!(extract_rows(r#"[{"a": 1}]"#).unwrap().len(), 1);
        assert_eq!(extract_rows(r#"{"data": [{"a": 1}, {"a": 2}]}"#).unwrap().len(), 2);
        // the prompt carries the structure, never rows unless given
        let p = user_prompt("products", &cols, 7, Locale::Id, &[]);
        assert!(p.contains("Rows to write: 7") && p.contains("- name (varchar(20)): at most 20 characters, never null, unique") && p.contains("one of: \"gold\", \"silver\"") && p.contains("Bahasa Indonesia"));
        assert!(!p.contains("Existing rows"));
        let p = user_prompt("products", &cols[..1], 1, Locale::En, &[vec!["Real value".into()]]);
        assert!(p.contains("Existing rows") && p.contains("{\"name\":\"Real value\"}"));
        assert_eq!(requests_needed(1000, &AiOpts { per_request: 20, max_requests: 5, samples: false }), 5);
        assert_eq!(requests_needed(30, &AiOpts::default()), 2);
        assert_eq!(requests_needed(0, &AiOpts::default()), 0);
        assert!(suitable(&spec("description", "text", Gen::Lorem { words: 9 }, true)));
        assert!(suitable(&spec("product_name", "varchar(80)", Gen::FullName, true)));
        assert!(!suitable(&spec("email", "varchar(80)", Gen::Email, true)));
        assert!(!suitable(&spec("code", "char(4)", Gen::Code { len: 4 }, true)));
        // pool reuse: beyond the AI's rows only non-unique columns are reused
        let pool = Pool { cols: vec![2, 5], unique: vec![true, false], rows: vec![vec![Some(Value::Text("a".into())), Some(Value::Text("b".into()))]], ..Default::default() };
        let mut r = Rng::new(1);
        assert_eq!(pool.overrides(0, &mut r), vec![(2, Value::Text("a".into())), (5, Value::Text("b".into()))]);
        assert_eq!(pool.overrides(9, &mut r), vec![(5, Value::Text("b".into()))]);
    }

    /// A fake Ollama: answers /api/chat with rows made from the request (some of them bad), counts the requests and
    /// keeps what it was sent.
    fn fake_ollama(answers: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let mut got = Vec::new();
            for k in 0..answers {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = vec![0u8; 65536];
                let mut req = Vec::new();
                loop {
                    let n = c.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let t = String::from_utf8_lossy(&req).to_string();
                    if let Some(i) = t.find("\r\n\r\n") {
                        let len: usize = t.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                        if req.len() >= i + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let t = String::from_utf8_lossy(&req).to_string();
                let body: J = serde_json::from_str(&t[t.find("\r\n\r\n").unwrap() + 4..]).unwrap();
                let user = body["messages"][1]["content"].as_str().unwrap().to_string();
                let n: usize = user.lines().find_map(|l| l.strip_prefix("Rows to write: ")).unwrap().parse().unwrap();
                let rows: Vec<J> = (0..n).map(|i| if i == 0 { json!({"title": "x".repeat(99), "body": ""}) } else { json!({"title": format!("Produk {k}-{i}"), "body": format!("Deskripsi {k}-{i}")}) }).collect();
                let content = json!({ "rows": rows }).to_string();
                let out = json!({ "message": { "role": "assistant", "content": content }, "done": true }).to_string();
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
                got.push(body.to_string());
            }
            got
        });
        (format!("http://127.0.0.1:{port}"), h)
    }

    #[test]
    fn sql_gen_ai_fake_ollama() {
        let (url, h) = fake_ollama(3);
        let s = provider::Settings { provider: provider::Provider::Ollama, ollama_url: url, ollama_model: "test-model".into(), ..Default::default() };
        let cols = vec![AiCol::of(&spec("title", "varchar(40)", Gen::Lorem { words: 3 }, false), true), AiCol::of(&spec("body", "text", Gen::Lorem { words: 9 }, true), false)];
        let mut ask = asker(s, None);
        let mut lines = Vec::new();
        let o = AiOpts { per_request: 4, max_requests: 3, samples: false };
        let pool = fetch(&mut ask, "products", &cols, vec![1, 2], 100, &o, Locale::Id, &[], &AtomicBool::new(false), &mut |l| lines.push(l.to_string()));
        let sent = h.join().unwrap();
        assert_eq!(pool.requests, 3, "capped at 3 requests");
        assert_eq!(sent.len(), 3);
        assert_eq!(pool.rows.len(), 12);
        // the first row of every answer is bad (too long, empty text): the generator takes those
        assert_eq!(pool.invalid, 3 * 2);
        assert_eq!(pool.valid, 12 * 2 - 6);
        assert!(pool.rows[0][0].is_none() && pool.rows[1][0] == Some(Value::Text("Produk 0-1".into())));
        assert!(lines.iter().any(|l| l.contains("did not fit")));
        let first: J = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(first["model"], "test-model");
        assert_eq!(first["format"], "json");
        assert!(first["messages"][0]["content"].as_str().unwrap().contains("realistic test data"));
        assert!(!sent[0].contains("Existing rows"));
        // no provider: a clear error and no request
        let off = provider::Settings::default();
        let mut ask = asker(off, None);
        let pool = fetch(&mut ask, "t", &cols, vec![0, 1], 10, &o, Locale::En, &[], &AtomicBool::new(false), &mut |_| {});
        assert_eq!(pool.rows.len(), 0);
        assert!(pool.errors[0].contains("Settings"));
        assert_eq!(pool.requests, 2, "stops after two failures in a row");
    }

    #[test]
    fn sql_gen_ai_fake_anthropic_and_cli() {
        // a fake Messages API that answers with a fenced block
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 65536];
            let mut got = Vec::new();
            loop {
                let n = c.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got).to_string();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len: usize = t.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let text = "```json\n{\"rows\": [{\"review\": \"Great coffee, fast delivery.\"}]}\n```";
            let body = json!({ "content": [{ "type": "text", "text": text }], "stop_reason": "end_turn" }).to_string();
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&got).to_string()
        });
        let s = provider::Settings { provider: provider::Provider::Anthropic, anthropic_url: format!("http://127.0.0.1:{port}/v1/messages"), ..Default::default() };
        let cols = vec![AiCol::of(&spec("review", "text", Gen::Lorem { words: 9 }, true), false)];
        let mut ask = asker(s, Some("test-key".into()));
        let pool = fetch(&mut ask, "reviews", &cols, vec![0], 1, &AiOpts::default(), Locale::En, &[vec!["sample".into()]], &AtomicBool::new(false), &mut |_| {});
        let sent = h.join().unwrap();
        assert_eq!(pool.rows, vec![vec![Some(Value::Text("Great coffee, fast delivery.".into()))]]);
        assert!(sent.contains("x-api-key: test-key"));
        assert!(sent.contains("Existing rows") && sent.contains("sample"), "the samples the user allowed go along");
        // the CLI path, with a script that stands in for the agent (the real CLIs are never run here)
        let dir = std::env::temp_dir().join(format!("nx-gen-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-agent.sh");
        std::fs::write(&script, "#!/bin/sh\ncat > \"$(dirname \"$0\")/prompt.txt\"\necho 'Here you go:'\necho '{\"rows\": [{\"review\": \"Mantap, sesuai pesanan.\"}]}'\n").unwrap();
        use crate::os::posix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = script.to_string_lossy().to_string();
        let mut ask = |system: &str, user: &str| provider::ask_with_program(&path, system, user);
        let pool = fetch(&mut ask, "reviews", &cols, vec![0], 1, &AiOpts::default(), Locale::Id, &[], &AtomicBool::new(false), &mut |_| {});
        assert_eq!(pool.rows[0][0], Some(Value::Text("Mantap, sesuai pesanan.".into())));
        let prompt = std::fs::read_to_string(dir.join("prompt.txt")).unwrap();
        assert!(prompt.starts_with("You write realistic test data") && prompt.contains("Table: reviews"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
