//! NxScript: the small language of the pre-request and test scripts (no JavaScript engine). One statement per line;
//! lines starting with `#` or `//` are comments.
//!
//! ```text
//! set env token = json.data.token          # also: set global / set collection / set var (this run only)
//! unset env token
//! set header X-Request-Id = {{$guid}}      # pre-request: change the request (also: unset header, set param)
//! assert status == 200
//! assert json.items.length > 0
//! assert header Content-Type contains json
//! assert time < 500
//! test "has an id": json.data.id exists
//! if status == 401 then log "not signed in"
//! next "Get user"                          # the runner goes on with that request (next stop: it stops)
//! skip                                     # pre-request, in the runner: this request is not sent
//! wait 250                                 # milliseconds
//! ```
//!
//! Values: `status`, `time` (ms), `size` (bytes), `body` (text), `json` (the parsed body), `headers`, `cookies`,
//! `request.method`, `request.url`, `header NAME`, `cookie NAME`, `{{variable}}`, numbers, "texts", true, false,
//! null, [lists]. After a value: `.key`, `[0]`, `[-1]` (from the end), `["a key"]`, `[*]` / `.*` (every element),
//! `..key` (at any depth), `.length`. Operators: `== != > >= < <=`, `contains`, `not contains`, `in`, `matches`
//! (regular expression), `startswith`, `endswith`, `exists`, `not exists`, `is number|string|boolean|array|object|null`,
//! `and`, `or`, `not`, `+` (adds numbers, joins texts), `-`. Functions: `len lower upper trim number string base64
//! base64decode urlencode sha256 hmac_sha256(key, text) uuid() now() timestamp() json(text) keys(object)`.
use super::vars::{Layer, Scope};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Pre,
    Test,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub message: String,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Var(Layer, String, Option<String>),
    Header(String, Option<String>),
    Param(String, Option<String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub tests: Vec<TestResult>,
    pub logs: Vec<String>,
    pub effects: Vec<Effect>,
    /// Some(None): `next stop`; Some(Some(name)): go on with that request
    pub next: Option<Option<String>>,
    pub skip: bool,
    pub errors: Vec<String>,
}

/// What a script can read.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub status: Option<u16>,
    pub time_ms: f64,
    pub size: usize,
    pub body: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<(String, String)>,
    pub method: String,
    pub url: String,
    pub req_headers: Vec<(String, String)>,
}

// ---------- tokens ----------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Var(String),
    Op(&'static str),
}

const OPS: &[&str] = &["==", "!=", ">=", "<=", "&&", "||", "..", "!", ">", "<", "+", "-", "(", ")", "[", "]", ".", ",", "=", "*", ":"];

fn tokenize(line: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = line.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        // the name after `header` / `cookie` is taken as written (Content-Type)
        if let Some(Tok::Ident(prev)) = out.last() {
            if (prev == "header" || prev == "cookie") && ch != '(' && ch != '.' && ch != '"' && ch != '\'' {
                let start = i;
                while i < c.len() && !c[i].is_whitespace() {
                    i += 1;
                }
                out.push(Tok::Str(c[start..i].iter().collect()));
                continue;
            }
        }
        if ch == '"' || ch == '\'' {
            let q = ch;
            let mut s = String::new();
            i += 1;
            loop {
                if i >= c.len() {
                    return Err("a text is not closed".into());
                }
                if c[i] == '\\' && i + 1 < c.len() {
                    s.push(match c[i + 1] {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    });
                    i += 2;
                    continue;
                }
                if c[i] == q {
                    i += 1;
                    break;
                }
                s.push(c[i]);
                i += 1;
            }
            out.push(Tok::Str(s));
            continue;
        }
        if ch == '{' && c.get(i + 1) == Some(&'{') {
            let rest: String = c[i + 2..].iter().collect();
            let end = rest.find("}}").ok_or("a {{variable}} is not closed")?;
            out.push(Tok::Var(rest[..end].trim().to_string()));
            i += 2 + rest[..end].chars().count() + 2;
            continue;
        }
        if ch.is_ascii_digit() {
            let start = i;
            while i < c.len() && (c[i].is_ascii_digit() || (c[i] == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))) {
                i += 1;
            }
            let t: String = c[start..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("bad number {t}"))?));
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            out.push(Tok::Ident(c[start..i].iter().collect()));
            continue;
        }
        let rest: String = c[i..].iter().take(2).collect();
        match OPS.iter().find(|o| rest.starts_with(**o)) {
            Some(o) => {
                out.push(Tok::Op(o));
                i += o.chars().count();
            }
            None => return Err(format!("unexpected '{ch}'")),
        }
    }
    Ok(out)
}

// ---------- expressions ----------

#[derive(Clone, Debug)]
enum Ex {
    Lit(Value),
    Name(String),
    Var(String),
    Header(String),
    Cookie(String),
    Get(Box<Ex>, Box<Ex>),
    /// a key taken from every element of a list (after `[*]` or `..key`)
    Map(Box<Ex>, Box<Ex>),
    All(Box<Ex>),
    Deep(Box<Ex>, String),
    List(Vec<Ex>),
    Call(String, Vec<Ex>),
    Not(Box<Ex>),
    Bin(String, Box<Ex>, Box<Ex>),
    Exists(Box<Ex>, bool),
    Is(Box<Ex>, String),
}

struct P {
    t: Vec<Tok>,
    i: usize,
}

const STOP_WORDS: &[&str] = &["and", "or", "then", "as"];

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn peek_at(&self, n: usize) -> Option<&Tok> {
        self.t.get(self.i + n)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn is_op(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(x)) if *x == o)
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(x)) if x.eq_ignore_ascii_case(w))
    }
    fn eat_op(&mut self, o: &str) -> bool {
        if self.is_op(o) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_word(&mut self, w: &str) -> bool {
        if self.is_word(w) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect_op(&mut self, o: &str) -> Result<(), String> {
        if self.eat_op(o) {
            Ok(())
        } else {
            Err(format!("expected '{o}'"))
        }
    }
    fn done(&self) -> bool {
        self.i >= self.t.len()
    }

    fn expr(&mut self) -> Result<Ex, String> {
        let mut l = self.and()?;
        while self.eat_word("or") || self.eat_op("||") {
            let r = self.and()?;
            l = Ex::Bin("or".into(), Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<Ex, String> {
        let mut l = self.not()?;
        while self.eat_word("and") || self.eat_op("&&") {
            let r = self.not()?;
            l = Ex::Bin("and".into(), Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn not(&mut self) -> Result<Ex, String> {
        if self.eat_word("not") || self.eat_op("!") {
            return Ok(Ex::Not(Box::new(self.not()?)));
        }
        self.cmp()
    }
    /// The right side of `contains json`: a lone word is a text.
    fn word_rhs(&mut self) -> Result<Ex, String> {
        if let Some(Tok::Ident(w)) = self.peek().cloned() {
            let after = self.peek_at(1);
            let lone = after.is_none() || matches!(after, Some(Tok::Ident(x)) if STOP_WORDS.contains(&x.as_str()));
            if lone {
                self.i += 1;
                return Ok(Ex::Lit(json!(w)));
            }
        }
        self.add()
    }
    fn cmp(&mut self) -> Result<Ex, String> {
        let l = self.add()?;
        for o in ["==", "!=", ">=", "<=", ">", "<"] {
            if self.eat_op(o) {
                let r = self.add()?;
                return Ok(Ex::Bin(o.into(), Box::new(l), Box::new(r)));
            }
        }
        if self.is_word("not") {
            if matches!(self.peek_at(1), Some(Tok::Ident(w)) if w == "exists") {
                self.i += 2;
                return Ok(Ex::Exists(Box::new(l), false));
            }
            if matches!(self.peek_at(1), Some(Tok::Ident(w)) if w == "contains") {
                self.i += 2;
                let r = self.word_rhs()?;
                return Ok(Ex::Not(Box::new(Ex::Bin("contains".into(), Box::new(l), Box::new(r)))));
            }
        }
        if self.is_op("!") && matches!(self.peek_at(1), Some(Tok::Ident(w)) if w == "contains") {
            self.i += 2;
            let r = self.word_rhs()?;
            return Ok(Ex::Not(Box::new(Ex::Bin("contains".into(), Box::new(l), Box::new(r)))));
        }
        if self.eat_word("exists") {
            return Ok(Ex::Exists(Box::new(l), true));
        }
        if self.eat_word("is") {
            let neg = self.eat_word("not");
            let Some(Tok::Ident(t)) = self.next() else { return Err("expected a type after 'is'".into()) };
            let e = Ex::Is(Box::new(l), t.to_lowercase());
            return Ok(if neg { Ex::Not(Box::new(e)) } else { e });
        }
        for w in ["contains", "matches", "startswith", "endswith", "in"] {
            if self.eat_word(w) {
                let r = if w == "in" { self.add()? } else { self.word_rhs()? };
                return Ok(Ex::Bin(w.into(), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }
    fn add(&mut self) -> Result<Ex, String> {
        let mut l = self.postfix()?;
        loop {
            if self.eat_op("+") {
                let r = self.postfix()?;
                l = Ex::Bin("+".into(), Box::new(l), Box::new(r));
            } else if self.eat_op("-") {
                let r = self.postfix()?;
                l = Ex::Bin("-".into(), Box::new(l), Box::new(r));
            } else {
                return Ok(l);
            }
        }
    }
    fn postfix(&mut self) -> Result<Ex, String> {
        let mut e = self.primary()?;
        // after a wildcard, keys are taken from every element
        let mut wild = false;
        let get = |e: Ex, k: Ex, wild: &mut bool| {
            let count = matches!(&k, Ex::Lit(Value::String(s)) if s == "length" || s == "count");
            if *wild && !count {
                Ex::Map(Box::new(e), Box::new(k))
            } else {
                *wild = false;
                Ex::Get(Box::new(e), Box::new(k))
            }
        };
        loop {
            if self.eat_op("..") {
                let Some(Tok::Ident(k)) = self.next() else { return Err("expected a name after '..'".into()) };
                e = Ex::Deep(Box::new(e), k);
                wild = true;
            } else if self.eat_op(".") {
                match self.next() {
                    Some(Tok::Ident(k)) | Some(Tok::Str(k)) => e = get(e, Ex::Lit(json!(k)), &mut wild),
                    Some(Tok::Num(n)) => e = get(e, Ex::Lit(json!(n)), &mut wild),
                    Some(Tok::Op("*")) => {
                        e = Ex::All(Box::new(e));
                        wild = true;
                    }
                    _ => return Err("expected a name after '.'".into()),
                }
            } else if self.is_op("[") {
                self.i += 1;
                if self.eat_op("*") {
                    self.expect_op("]")?;
                    e = Ex::All(Box::new(e));
                    wild = true;
                } else {
                    let k = self.expr()?;
                    self.expect_op("]")?;
                    e = get(e, k, &mut wild);
                }
            } else {
                return Ok(e);
            }
        }
    }
    fn primary(&mut self) -> Result<Ex, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Ex::Lit(json!(n))),
            Some(Tok::Str(s)) => Ok(Ex::Lit(json!(s))),
            Some(Tok::Var(v)) => Ok(Ex::Var(v)),
            Some(Tok::Op("-")) => match self.next() {
                Some(Tok::Num(n)) => Ok(Ex::Lit(json!(-n))),
                _ => Err("expected a number after '-'".into()),
            },
            Some(Tok::Op("(")) => {
                let e = self.expr()?;
                self.expect_op(")")?;
                Ok(e)
            }
            Some(Tok::Op("[")) => {
                let mut items = vec![];
                if !self.eat_op("]") {
                    loop {
                        items.push(self.expr()?);
                        if self.eat_op("]") {
                            break;
                        }
                        self.expect_op(",")?;
                    }
                }
                Ok(Ex::List(items))
            }
            Some(Tok::Ident(w)) => {
                match w.as_str() {
                    "true" => return Ok(Ex::Lit(json!(true))),
                    "false" => return Ok(Ex::Lit(json!(false))),
                    "null" => return Ok(Ex::Lit(Value::Null)),
                    "header" | "cookie" => {
                        let name = match self.next() {
                            Some(Tok::Str(s)) => s,
                            Some(Tok::Op("(")) => {
                                let Some(Tok::Str(s)) = self.next() else { return Err(format!("{w}(\"Name\")")) };
                                self.expect_op(")")?;
                                s
                            }
                            _ => return Err(format!("expected a name after '{w}'")),
                        };
                        return Ok(if w == "header" { Ex::Header(name) } else { Ex::Cookie(name) });
                    }
                    _ => {}
                }
                if self.is_op("(") {
                    self.i += 1;
                    let mut args = vec![];
                    if !self.eat_op(")") {
                        loop {
                            args.push(self.expr()?);
                            if self.eat_op(")") {
                                break;
                            }
                            self.expect_op(",")?;
                        }
                    }
                    return Ok(Ex::Call(w, args));
                }
                Ok(Ex::Name(w))
            }
            Some(t) => Err(format!("unexpected {t:?}")),
            None => Err("the line ends too early".into()),
        }
    }
}

fn parse_expr(toks: Vec<Tok>) -> Result<Ex, String> {
    let mut p = P { t: toks, i: 0 };
    let e = p.expr()?;
    if !p.done() {
        return Err(format!("unexpected {:?}", p.peek().unwrap()));
    }
    Ok(e)
}

// ---------- values ----------

type V = Option<Value>;

pub fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", f as i64)
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn show(v: &V) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::String(s)) => {
            let t: String = s.chars().take(80).collect();
            format!("\"{t}{}\"", if s.chars().count() > 80 { "…" } else { "" })
        }
        Some(x) => {
            let t = text(x);
            if t.chars().count() > 80 {
                format!("{}…", t.chars().take(80).collect::<String>())
            } else {
                t
            }
        }
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i32 as f64),
        _ => None,
    }
}

fn truthy(v: &V) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(_), _) | (_, Value::Number(_)) => match (num(a), num(b)) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => false,
        },
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Bool(x), Value::String(y)) | (Value::String(y), Value::Bool(x)) => &x.to_string() == y,
        _ => a == b,
    }
}

fn index(base: &Value, key: &Value) -> V {
    match base {
        Value::Array(a) => {
            if let Some(Value::String(k)) = Some(key) {
                if k == "length" || k == "count" {
                    return Some(json!(a.len()));
                }
            }
            let n = num(key)? as i64;
            let i = if n < 0 { a.len() as i64 + n } else { n };
            if i < 0 {
                return None;
            }
            a.get(i as usize).cloned()
        }
        Value::Object(o) => {
            let k = text(key);
            match o.get(&k) {
                Some(v) => Some(v.clone()),
                None if k == "length" || k == "count" => Some(json!(o.len())),
                None => None,
            }
        }
        Value::String(s) => match text(key).as_str() {
            "length" | "count" => Some(json!(s.chars().count())),
            _ => {
                let n = num(key)? as usize;
                s.chars().nth(n).map(|c| json!(c.to_string()))
            }
        },
        _ => None,
    }
}

fn deep(v: &Value, key: &str, out: &mut Vec<Value>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if k == key {
                    out.push(x.clone());
                }
                deep(x, key, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| deep(x, key, out)),
        _ => {}
    }
}

pub struct Env<'a> {
    pub input: &'a Input,
    pub json: Option<Value>,
    pub scope: &'a Scope,
}

impl Env<'_> {
    fn eval(&self, e: &Ex) -> Result<V, String> {
        Ok(match e {
            Ex::Lit(v) => Some(v.clone()),
            Ex::Var(n) => self.scope.get(n).or_else(|| super::vars::dynamic(n)).map(Value::String),
            Ex::Header(n) => self.input.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| json!(v)),
            Ex::Cookie(n) => self.input.cookies.iter().find(|(k, _)| k == n).map(|(_, v)| json!(v)),
            Ex::Name(n) => match n.as_str() {
                "status" | "code" => self.input.status.map(|s| json!(s)),
                "time" => Some(json!((self.input.time_ms * 10.0).round() / 10.0)),
                "size" => Some(json!(self.input.size)),
                "body" | "text" => Some(json!(self.input.body)),
                "json" => self.json.clone(),
                "headers" => Some(Value::Object(self.input.headers.iter().map(|(k, v)| (k.to_lowercase(), json!(v))).collect())),
                "cookies" => Some(Value::Object(self.input.cookies.iter().map(|(k, v)| (k.clone(), json!(v))).collect())),
                "request" => Some(json!({"method": self.input.method, "url": self.input.url, "headers": self.input.req_headers.iter().map(|(k, v)| (k.to_lowercase(), json!(v))).collect::<serde_json::Map<_, _>>()})),
                "vars" | "env" => Some(Value::Object(self.scope.all().into_iter().map(|(k, (v, _))| (k, json!(v))).collect())),
                // a bare word is a text: `= yes`, `contains json`
                other => Some(json!(other)),
            },
            Ex::Get(b, k) => {
                let base = self.eval(b)?;
                let key = self.eval(k)?;
                match (base, key) {
                    (Some(b), Some(k)) => index(&b, &k),
                    _ => None,
                }
            }
            Ex::Map(b, k) => {
                let base = self.eval(b)?;
                let key = self.eval(k)?;
                match (base, key) {
                    (Some(Value::Array(a)), Some(k)) => Some(Value::Array(a.iter().filter_map(|x| index(x, &k)).collect())),
                    (Some(b), Some(k)) => index(&b, &k),
                    _ => None,
                }
            }
            Ex::All(b) => match self.eval(b)? {
                Some(Value::Array(a)) => Some(Value::Array(a)),
                Some(Value::Object(o)) => Some(Value::Array(o.values().cloned().collect())),
                _ => None,
            },
            Ex::Deep(b, k) => self.eval(b)?.map(|v| {
                let mut out = vec![];
                deep(&v, k, &mut out);
                Value::Array(out)
            }),
            Ex::List(items) => Some(Value::Array(items.iter().map(|x| self.eval(x).map(|v| v.unwrap_or(Value::Null))).collect::<Result<_, _>>()?)),
            Ex::Not(x) => Some(json!(!truthy(&self.eval(x)?))),
            Ex::Exists(x, want) => {
                let v = self.eval(x)?;
                Some(json!(v.is_some() == *want))
            }
            Ex::Is(x, t) => {
                let v = self.eval(x)?;
                Some(json!(match (t.as_str(), &v) {
                    ("number", Some(Value::Number(_))) => true,
                    ("string" | "text", Some(Value::String(_))) => true,
                    ("boolean" | "bool", Some(Value::Bool(_))) => true,
                    ("array" | "list", Some(Value::Array(_))) => true,
                    ("object", Some(Value::Object(_))) => true,
                    ("null", Some(Value::Null)) => true,
                    ("empty", Some(Value::String(s))) => s.is_empty(),
                    ("empty", Some(Value::Array(a))) => a.is_empty(),
                    ("empty", Some(Value::Object(o))) => o.is_empty(),
                    ("empty", None | Some(Value::Null)) => true,
                    ("undefined", None) => true,
                    _ => false,
                }))
            }
            Ex::Call(f, args) => {
                let a: Vec<V> = args.iter().map(|x| self.eval(x)).collect::<Result<_, _>>()?;
                call(f, &a)?
            }
            Ex::Bin(op, l, r) => {
                if op == "and" {
                    return Ok(Some(json!(truthy(&self.eval(l)?) && truthy(&self.eval(r)?))));
                }
                if op == "or" {
                    return Ok(Some(json!(truthy(&self.eval(l)?) || truthy(&self.eval(r)?))));
                }
                let a = self.eval(l)?;
                let b = self.eval(r)?;
                Some(binary(op, &a, &b)?)
            }
        })
    }
}

fn binary(op: &str, a: &V, b: &V) -> Result<Value, String> {
    let (an, bn) = (a.clone().unwrap_or(Value::Null), b.clone().unwrap_or(Value::Null));
    Ok(match op {
        "==" => json!(a.is_some() == b.is_some() && loose_eq(&an, &bn)),
        "!=" => json!(!(a.is_some() == b.is_some() && loose_eq(&an, &bn))),
        ">" | ">=" | "<" | "<=" => {
            let ord = match (num(&an), num(&bn)) {
                (Some(x), Some(y)) => x.partial_cmp(&y),
                _ if a.is_some() && b.is_some() => Some(text(&an).cmp(&text(&bn))),
                _ => None,
            };
            let Some(o) = ord else { return Ok(json!(false)) };
            json!(match op {
                ">" => o.is_gt(),
                ">=" => o.is_ge(),
                "<" => o.is_lt(),
                _ => o.is_le(),
            })
        }
        "contains" => json!(contains(&an, &bn)),
        "in" => json!(contains(&bn, &an)),
        "startswith" => json!(a.is_some() && text(&an).starts_with(&text(&bn))),
        "endswith" => json!(a.is_some() && text(&an).ends_with(&text(&bn))),
        "matches" => {
            let re = regex::Regex::new(&text(&bn)).map_err(|e| format!("bad pattern: {e}"))?;
            json!(a.is_some() && re.is_match(&text(&an)))
        }
        "+" => match (&an, &bn) {
            (Value::Number(_), Value::Number(_)) => json!(num(&an).unwrap_or(0.0) + num(&bn).unwrap_or(0.0)),
            _ => json!(format!("{}{}", if a.is_some() { text(&an) } else { String::new() }, if b.is_some() { text(&bn) } else { String::new() })),
        },
        "-" => json!(num(&an).unwrap_or(f64::NAN) - num(&bn).unwrap_or(f64::NAN)),
        other => return Err(format!("unknown operator {other}")),
    })
}

fn contains(hay: &Value, needle: &Value) -> bool {
    match hay {
        Value::Array(a) => a.iter().any(|x| loose_eq(x, needle)),
        Value::Object(o) => o.contains_key(&text(needle)),
        Value::Null => false,
        other => text(other).contains(&text(needle)),
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    let mut k = if key.len() > 64 { sha2::Sha256::digest(key).to_vec() } else { key.to_vec() };
    k.resize(64, 0);
    let mut inner = sha2::Sha256::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
    inner.update(msg);
    let ih = inner.finalize();
    let mut outer = sha2::Sha256::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<_>>());
    outer.update(ih);
    outer.finalize().to_vec()
}

fn call(f: &str, a: &[V]) -> Result<V, String> {
    use base64::Engine;
    let arg = |i: usize| a.get(i).cloned().flatten();
    let t = |i: usize| arg(i).map(|v| text(&v)).unwrap_or_default();
    Ok(match f {
        "len" | "length" | "count" => Some(json!(match arg(0) {
            Some(Value::Array(x)) => x.len(),
            Some(Value::Object(x)) => x.len(),
            Some(Value::String(x)) => x.chars().count(),
            Some(Value::Null) | None => 0,
            Some(other) => text(&other).len(),
        })),
        "lower" => Some(json!(t(0).to_lowercase())),
        "upper" => Some(json!(t(0).to_uppercase())),
        "trim" => Some(json!(t(0).trim())),
        "number" => arg(0).as_ref().and_then(num).map(|n| json!(n)),
        "string" => Some(json!(t(0))),
        "base64" => Some(json!(base64::engine::general_purpose::STANDARD.encode(t(0)))),
        "base64decode" => Some(json!(String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(t(0).trim()).map_err(|e| e.to_string())?))),
        "urlencode" => Some(json!(super::client::pct(&t(0)))),
        "sha256" => Some(json!(sha256_hex(t(0).as_bytes()))),
        "hmac_sha256" => Some(json!(hmac_sha256(t(0).as_bytes(), t(1).as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>())),
        "uuid" => Some(json!(crate::agents::uuid())),
        "now" => Some(json!(super::vars::now_ms())),
        "timestamp" => Some(json!(super::vars::now_ms() / 1000)),
        "json" => serde_json::from_str(&t(0)).ok(),
        "keys" => match arg(0) {
            Some(Value::Object(o)) => Some(Value::Array(o.keys().map(|k| json!(k)).collect())),
            _ => None,
        },
        other => return Err(format!("unknown function {other}()")),
    })
}

// ---------- statements ----------

fn layer_of(w: &str) -> Option<Layer> {
    Some(match w {
        "env" | "environment" => Layer::Env,
        "global" | "globals" => Layer::Global,
        "collection" => Layer::Collection,
        "var" | "local" | "variable" => Layer::Local,
        _ => return None,
    })
}

/// Runs a script. Variables it sets are written to `scope` at once (later lines see them) and listed in the effects.
pub fn run(src: &str, phase: Phase, input: &Input, scope: &mut Scope) -> Outcome {
    let mut out = Outcome::default();
    let json = serde_json::from_str::<Value>(&input.body).ok();
    for (n, raw) in src.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if let Err(e) = statement(line, n + 1, phase, input, &json, scope, &mut out) {
            out.errors.push(format!("line {}: {e}", n + 1));
            if phase == Phase::Test {
                out.tests.push(TestResult { name: line.to_string(), passed: false, message: e, line: n + 1 });
            }
        }
    }
    out
}

fn statement(line: &str, n: usize, phase: Phase, input: &Input, json: &Option<Value>, scope: &mut Scope, out: &mut Outcome) -> Result<(), String> {
    let toks = tokenize(line)?;
    let Some(Tok::Ident(first)) = toks.first().cloned() else { return Err("a line starts with a word: set, assert, test, log...".into()) };
    let rest = toks[1..].to_vec();
    let eval = |toks: Vec<Tok>, scope: &Scope| -> Result<V, String> {
        let e = parse_expr(toks)?;
        Env { input, json: json.clone(), scope }.eval(&e)
    };
    match first.as_str() {
        "set" | "unset" => {
            let unset = first == "unset";
            let Some(Tok::Ident(target)) = rest.first().cloned() else { return Err("set env|global|collection|var|header|param NAME = value".into()) };
            let name = match rest.get(1) {
                Some(Tok::Ident(x)) | Some(Tok::Str(x)) => x.clone(),
                _ => return Err("a name is missing".into()),
            };
            // a name may hold dashes and dots (X-Request-Id, api.key)
            let mut i = 2;
            let mut full = name;
            while let (Some(Tok::Op(o)), Some(next)) = (rest.get(i), rest.get(i + 1)) {
                if *o != "-" && *o != "." {
                    break;
                }
                match next {
                    Tok::Ident(x) => full.push_str(&format!("{o}{x}")),
                    Tok::Num(x) => full.push_str(&format!("{o}{x}")),
                    _ => break,
                }
                i += 2;
            }
            let value = if unset {
                None
            } else {
                if !matches!(rest.get(i), Some(Tok::Op("="))) {
                    return Err("expected '=' after the name".into());
                }
                let v = eval(rest[i + 1..].to_vec(), scope)?;
                Some(v.map(|v| text(&v)).unwrap_or_default())
            };
            match target.as_str() {
                "header" => out.effects.push(Effect::Header(full, value)),
                "param" | "query" => out.effects.push(Effect::Param(full, value)),
                t => {
                    let layer = layer_of(t).ok_or(format!("set what? env, global, collection, var, header or param (not '{t}')"))?;
                    match &value {
                        Some(v) => scope.set(layer, &full, v),
                        None => scope.unset(layer, &full),
                    }
                    out.effects.push(Effect::Var(layer, full, value));
                }
            }
            Ok(())
        }
        "assert" | "expect" | "test" => {
            let (name, toks) = if first == "test" {
                let Some(Tok::Str(name)) = rest.first().cloned() else { return Err("test \"name\": condition".into()) };
                let mut t = rest[1..].to_vec();
                if matches!(t.first(), Some(Tok::Op(":"))) {
                    t.remove(0);
                }
                (name, t)
            } else {
                (line.trim_start_matches(first.as_str()).trim().to_string(), rest)
            };
            let e = parse_expr(toks)?;
            let env = Env { input, json: json.clone(), scope };
            let v = env.eval(&e)?;
            let passed = truthy(&v);
            let message = if passed { String::new() } else { explain(&e, &env) };
            out.tests.push(TestResult { name, passed, message, line: n });
            Ok(())
        }
        "log" | "print" => {
            let v = eval(rest, scope)?;
            out.logs.push(match v {
                Some(Value::String(s)) => s,
                Some(other) => serde_json::to_string_pretty(&other).unwrap_or_default(),
                None => "undefined".into(),
            });
            Ok(())
        }
        "if" => {
            let at = rest.iter().position(|t| matches!(t, Tok::Ident(w) if w == "then")).ok_or("if CONDITION then STATEMENT")?;
            let cond = eval(rest[..at].to_vec(), scope)?;
            if truthy(&cond) {
                let then_text = line.splitn(2, " then ").nth(1).ok_or("if CONDITION then STATEMENT")?;
                statement(then_text.trim(), n, phase, input, json, scope, out)?;
            }
            Ok(())
        }
        "next" => {
            match rest.first() {
                Some(Tok::Ident(w)) if w == "stop" || w == "null" => out.next = Some(None),
                Some(_) => {
                    let v = eval(rest, scope)?;
                    out.next = Some(v.map(|v| text(&v)));
                }
                None => return Err("next \"Request name\" or next stop".into()),
            }
            Ok(())
        }
        "skip" => {
            out.skip = true;
            Ok(())
        }
        "wait" | "sleep" => {
            let v = eval(rest, scope)?.as_ref().and_then(num).ok_or("wait MILLISECONDS")?;
            std::thread::sleep(std::time::Duration::from_millis(v.clamp(0.0, 60_000.0) as u64));
            Ok(())
        }
        other => Err(format!("unknown statement '{other}'")),
    }
}

/// Why a condition failed: the values of both sides.
fn explain(e: &Ex, env: &Env) -> String {
    match e {
        Ex::Bin(op, l, r) if op != "and" && op != "or" => {
            let a = env.eval(l).ok().flatten();
            let b = env.eval(r).ok().flatten();
            format!("got {} — expected {op} {}", show(&a), show(&b))
        }
        Ex::Exists(x, want) => format!("got {}", if *want { "nothing".to_string() } else { show(&env.eval(x).ok().flatten()) }),
        Ex::Is(x, t) => format!("got {} — not {t}", show(&env.eval(x).ok().flatten())),
        Ex::Not(x) => match &**x {
            Ex::Bin(op, l, r) => format!("got {} — expected not {op} {}", show(&env.eval(l).ok().flatten()), show(&env.eval(r).ok().flatten())),
            _ => "the condition is true".into(),
        },
        other => format!("got {}", show(&env.eval(other).ok().flatten())),
    }
}

/// Postman JavaScript turned into NxScript where the line is a common one; other lines are kept as comments.
pub fn from_postman_js(js: &str) -> String {
    let re = |p: &str| regex::Regex::new(p).unwrap();
    let rules: Vec<(regex::Regex, &str)> = vec![
        (re(r#"pm\.response\.to\.have\.status\((\d+)\)"#), "assert status == $1"),
        (re(r#"pm\.expect\(pm\.response\.code\)\.to\.(?:eql|equal|be\.equal)\((\d+)\)"#), "assert status == $1"),
        (re(r#"pm\.expect\(pm\.response\.responseTime\)\.to\.be\.below\((\d+)\)"#), "assert time < $1"),
        (re(r#"pm\.response\.to\.have\.header\(["']([^"']+)["']\)"#), "assert header $1 exists"),
        (re(r#"pm\.(environment|globals|collectionVariables|variables)\.set\(["']([^"']+)["']\s*,\s*(?:pm\.response\.json\(\)|jsonData|data|json)\.([\w.\[\]]+)\s*\)"#), "set $1 $2 = json.$3"),
        (re(r#"pm\.(environment|globals|collectionVariables|variables)\.set\(["']([^"']+)["']\s*,\s*["']([^"']*)["']\s*\)"#), "set $1 $2 = \"$3\""),
        (re(r#"pm\.(environment|globals|collectionVariables|variables)\.unset\(["']([^"']+)["']\)"#), "unset $1 $2"),
        (re(r#"postman\.setNextRequest\(null\)"#), "next stop"),
        (re(r#"postman\.setNextRequest\(["']([^"']+)["']\)"#), "next \"$1\""),
        (re(r#"console\.log\(["']([^"']*)["']\)"#), "log \"$1\""),
    ];
    let mut out = vec![];
    for line in js.lines() {
        let t = line.trim();
        if t.is_empty() || t == "});" || t == "})" || t == "}" {
            continue;
        }
        let mut done = None;
        for (r, rep) in &rules {
            if let Some(c) = r.captures(t) {
                let mut s = String::new();
                c.expand(rep, &mut s);
                let s = s.replace("set environment ", "set env ").replace("set globals ", "set global ").replace("set collectionVariables ", "set collection ").replace("set variables ", "set var ");
                let s = s.replace("unset environment ", "unset env ").replace("unset globals ", "unset global ").replace("unset collectionVariables ", "unset collection ").replace("unset variables ", "unset var ");
                done = Some(s);
                break;
            }
        }
        if let Some(c) = re(r#"^pm\.test\(["']([^"']+)["']"#).captures(t) {
            if done.is_none() {
                out.push(format!("# test: {}", &c[1]));
                continue;
            }
        }
        match done {
            Some(s) => out.push(s),
            None if t.starts_with("var ") || t.starts_with("let ") || t.starts_with("const ") => {
                if !t.contains("pm.response.json()") {
                    out.push(format!("# JS: {t}"));
                }
            }
            None => out.push(format!("# JS: {t}")),
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Input {
        Input {
            status: Some(200),
            time_ms: 123.4,
            size: 60,
            body: r#"{"data":{"token":"abc","id":7},"items":[{"id":1,"tag":"a"},{"id":2,"tag":"b"}],"ok":true,"name":"Ann Lee"}"#.into(),
            headers: vec![("Content-Type".into(), "application/json; charset=utf-8".into()), ("X-Count".into(), "2".into())],
            cookies: vec![("sid".into(), "42".into())],
            method: "GET".into(),
            url: "http://x/a".into(),
            req_headers: vec![],
        }
    }

    #[test]
    fn asserts_and_sets() {
        let mut scope = Scope::default();
        scope.set(Layer::Env, "expected", "7");
        let src = r#"
# comments are skipped
set env token = json.data.token
assert status == 200
assert json.items.length > 0
assert header Content-Type contains json
assert time < 500
assert json.items[*].id contains 2
assert json.items[-1].tag == "b"
assert json..id contains 7
assert json.data.id == {{expected}}
assert json.missing not exists
assert json.ok is boolean and json.items is array
assert cookie sid == 42
assert json.name matches "^Ann"
assert header X-Count == 3
test "token is set": {{token}} == "abc"
set var full = "Bearer " + {{token}}
log {{full}}
if status == 200 then set global seen = yes
"#;
        let o = run(src, Phase::Test, &input(), &mut scope);
        assert!(o.errors.is_empty(), "{:?}", o.errors);
        let failed: Vec<_> = o.tests.iter().filter(|t| !t.passed).collect();
        assert_eq!(failed.len(), 1, "{:?}", o.tests);
        assert_eq!(failed[0].name, "header X-Count == 3");
        assert_eq!(failed[0].message, "got \"2\" — expected == 3");
        assert_eq!(o.tests.len(), 14);
        assert_eq!(scope.get("token").as_deref(), Some("abc"));
        assert_eq!(o.logs, ["Bearer abc"]);
        assert_eq!(scope.lookup("seen"), Some(("yes".into(), Layer::Global)));
        assert!(o.effects.contains(&Effect::Var(Layer::Env, "token".into(), Some("abc".into()))));
    }

    #[test]
    fn pre_request_and_errors() {
        let mut scope = Scope::default();
        let o = run("set header X-Request-Id = uuid()\nset param page = 2\nunset header Accept\nnext \"Login\"\nskip\nbogus line\nassert (", Phase::Pre, &Input::default(), &mut scope);
        assert!(matches!(&o.effects[0], Effect::Header(n, Some(v)) if n == "X-Request-Id" && v.len() == 36));
        assert_eq!(o.effects[1], Effect::Param("page".into(), Some("2".into())));
        assert_eq!(o.effects[2], Effect::Header("Accept".into(), None));
        assert_eq!(o.next, Some(Some("Login".into())));
        assert!(o.skip);
        assert_eq!(o.errors.len(), 2);
        assert_eq!(hmac_sha256(b"key", b"The quick brown fox jumps over the lazy dog").iter().map(|b| format!("{b:02x}")).collect::<String>(), "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8");
    }

    #[test]
    fn postman_translation() {
        let js = "pm.test(\"Status code is 200\", function () {\n    pm.response.to.have.status(200);\n});\nvar jsonData = pm.response.json();\npm.environment.set(\"token\", jsonData.data.token);\nfoo();";
        assert_eq!(from_postman_js(js), "# test: Status code is 200\nassert status == 200\nset env token = json.data.token\n# JS: foo();");
    }
}
