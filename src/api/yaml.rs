//! Enough YAML for OpenAPI files, without a crate: block mappings and sequences, plain / quoted scalars, flow
//! `[...]` and `{...}`, `|` and `>` blocks, comments, one document. Anchors, tags and multi-documents are not read.
use serde_json::{json, Map, Value};

struct Line {
    indent: usize,
    text: String,
    no: usize,
}

fn strip_comment(s: &str) -> String {
    let mut out = String::new();
    let (mut sq, mut dq) = (false, false);
    let mut prev = ' ';
    for c in s.chars() {
        match c {
            '\'' if !dq => sq = !sq,
            '"' if !sq && prev != '\\' => dq = !dq,
            '#' if !sq && !dq && (prev == ' ' || prev == '\t') => break,
            _ => {}
        }
        out.push(c);
        prev = c;
    }
    out.trim_end().to_string()
}

pub fn parse(text: &str) -> Result<Value, String> {
    let raw: Vec<&str> = text.lines().collect();
    let mut lines = vec![];
    let mut i = 0;
    while i < raw.len() {
        let l = raw[i];
        let t = l.trim_start();
        if t.starts_with("---") && lines.is_empty() || t.starts_with("%") {
            i += 1;
            continue;
        }
        if t == "..." || (t.starts_with("---") && !lines.is_empty()) {
            break;
        }
        let indent = l.len() - t.len();
        let s = strip_comment(l);
        if s.trim().is_empty() {
            i += 1;
            continue;
        }
        lines.push(Line { indent, text: s[indent.min(s.len())..].to_string(), no: i });
        i += 1;
    }
    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut p = Parser { lines, pos: 0, raw: raw.iter().map(|s| s.to_string()).collect() };
    let ind = p.lines[0].indent;
    p.block(ind)
}

struct Parser {
    lines: Vec<Line>,
    pos: usize,
    raw: Vec<String>,
}

/// The place of the `: ` that ends a key, outside quotes and brackets.
fn key_colon(s: &str) -> Option<usize> {
    let (mut sq, mut dq, mut depth) = (false, false, 0i32);
    let b: Vec<char> = s.chars().collect();
    let mut byte = 0;
    for (i, &c) in b.iter().enumerate() {
        match c {
            '\'' if !dq => sq = !sq,
            '"' if !sq => dq = !dq,
            '[' | '{' if !sq && !dq => depth += 1,
            ']' | '}' if !sq && !dq => depth -= 1,
            ':' if !sq && !dq && depth == 0 && (i + 1 == b.len() || b[i + 1] == ' ') => return Some(byte),
            _ => {}
        }
        byte += c.len_utf8();
    }
    None
}

impl Parser {
    fn block(&mut self, indent: usize) -> Result<Value, String> {
        let Some(first) = self.lines.get(self.pos) else { return Ok(Value::Null) };
        if first.text == "-" || first.text.starts_with("- ") {
            self.seq(indent)
        } else if key_colon(&first.text).is_some() {
            self.map(indent)
        } else {
            let v = scalar(&first.text.clone());
            self.pos += 1;
            Ok(v)
        }
    }

    fn value_after(&mut self, rest: &str, indent: usize, line_no: usize) -> Result<Value, String> {
        let r = rest.trim();
        if r.is_empty() {
            // the value is the block below, more indented (or a sequence at the same indent)
            match self.lines.get(self.pos) {
                Some(n) if n.indent > indent => {
                    let ni = n.indent;
                    self.block(ni)
                }
                Some(n) if n.indent == indent && (n.text == "-" || n.text.starts_with("- ")) => self.seq(indent),
                _ => Ok(Value::Null),
            }
        } else if r.starts_with('|') || r.starts_with('>') {
            Ok(Value::String(self.block_scalar(r, indent, line_no)))
        } else if r.starts_with('[') || r.starts_with('{') {
            // a flow collection may span lines
            let mut text = r.to_string();
            while !balanced(&text) && self.pos < self.lines.len() {
                text.push(' ');
                text.push_str(self.lines[self.pos].text.trim());
                self.pos += 1;
            }
            flow(&text)
        } else {
            let mut text = r.to_string();
            // plain multi-line scalars: folded continuation lines
            while let Some(n) = self.lines.get(self.pos) {
                if n.indent > indent && key_colon(&n.text).is_none() && !n.text.starts_with("- ") && !r.starts_with('"') && !r.starts_with('\'') {
                    text.push(' ');
                    text.push_str(n.text.trim());
                    self.pos += 1;
                } else {
                    break;
                }
            }
            Ok(scalar(&text))
        }
    }

    fn block_scalar(&mut self, head: &str, indent: usize, line_no: usize) -> String {
        let folded = head.starts_with('>');
        let keep = head.contains('+');
        let strip = head.contains('-');
        // read the raw lines (blank ones included) after line_no that are more indented
        let mut out: Vec<String> = vec![];
        let mut j = line_no + 1;
        let mut block_indent = None;
        while j < self.raw.len() {
            let l = &self.raw[j];
            let t = l.trim_start();
            let ind = l.len() - t.len();
            if t.is_empty() {
                out.push(String::new());
                j += 1;
                continue;
            }
            if ind <= indent {
                break;
            }
            let bi = *block_indent.get_or_insert(ind);
            out.push(l[bi.min(ind)..].to_string());
            j += 1;
        }
        while self.pos < self.lines.len() && self.lines[self.pos].no < j {
            self.pos += 1;
        }
        while out.last().is_some_and(|l| l.is_empty()) && !keep {
            out.pop();
        }
        let mut s = if folded {
            let mut r = String::new();
            for (i, l) in out.iter().enumerate() {
                if i > 0 {
                    r.push(if l.is_empty() || out[i - 1].is_empty() { '\n' } else { ' ' });
                }
                r.push_str(l);
            }
            r
        } else {
            out.join("\n")
        };
        if !strip {
            s.push('\n');
        }
        s
    }

    fn map(&mut self, indent: usize) -> Result<Value, String> {
        let mut m = Map::new();
        while let Some(l) = self.lines.get(self.pos) {
            if l.indent < indent {
                break;
            }
            if l.indent > indent {
                return Err(format!("line {}: unexpected indentation", l.no + 1));
            }
            if l.text.starts_with("- ") {
                break;
            }
            let text = l.text.clone();
            let no = l.no;
            let Some(c) = key_colon(&text) else { return Err(format!("line {}: expected 'key: value'", no + 1)) };
            let key = match scalar(&text[..c]) {
                Value::String(s) => s,
                other => other.to_string(),
            };
            self.pos += 1;
            let v = self.value_after(&text[c + 1..], indent, no)?;
            m.insert(key, v);
        }
        Ok(Value::Object(m))
    }

    fn seq(&mut self, indent: usize) -> Result<Value, String> {
        let mut a = vec![];
        while let Some(l) = self.lines.get(self.pos) {
            if l.indent != indent || !(l.text == "-" || l.text.starts_with("- ")) {
                break;
            }
            let rest = l.text[1..].to_string();
            let no = l.no;
            let r = rest.trim_start();
            if r.is_empty() {
                self.pos += 1;
                a.push(self.value_after("", indent, no)?);
                continue;
            }
            let inner_indent = indent + 1 + (rest.len() - r.len());
            if key_colon(r).is_some() && !r.starts_with('[') && !r.starts_with('{') && !r.starts_with('"') {
                // "- key: value" starts a mapping indented at the key
                self.lines[self.pos].indent = inner_indent;
                self.lines[self.pos].text = r.to_string();
                a.push(self.map(inner_indent)?);
            } else {
                self.pos += 1;
                a.push(self.value_after(r, indent, no)?);
            }
        }
        Ok(Value::Array(a))
    }
}

fn balanced(s: &str) -> bool {
    let (mut depth, mut sq, mut dq) = (0i32, false, false);
    for c in s.chars() {
        match c {
            '\'' if !dq => sq = !sq,
            '"' if !sq => dq = !dq,
            '[' | '{' if !sq && !dq => depth += 1,
            ']' | '}' if !sq && !dq => depth -= 1,
            _ => {}
        }
    }
    depth <= 0
}

fn unquote(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return serde_json::from_str::<String>(s).ok().or_else(|| Some(s[1..s.len() - 1].to_string()));
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Some(s[1..s.len() - 1].replace("''", "'"));
    }
    None
}

pub fn scalar(s: &str) -> Value {
    let t = s.trim();
    if let Some(q) = unquote(t) {
        return Value::String(q);
    }
    match t {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return json!(true),
        "false" | "False" | "FALSE" => return json!(false),
        _ => {}
    }
    if let Ok(i) = t.parse::<i64>() {
        if !(t.len() > 1 && t.starts_with('0')) {
            return json!(i);
        }
    }
    if t.contains('.') || t.contains('e') {
        if let Ok(f) = t.parse::<f64>() {
            if f.is_finite() && t.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-' || c == '.') {
                return json!(f);
            }
        }
    }
    Value::String(t.to_string())
}

/// A flow collection: [a, b], {k: v}, nested.
fn flow(s: &str) -> Result<Value, String> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let v = flow_value(&c, &mut i)?;
    Ok(v)
}

fn skip_ws(c: &[char], i: &mut usize) {
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
}

fn flow_value(c: &[char], i: &mut usize) -> Result<Value, String> {
    skip_ws(c, i);
    match c.get(*i) {
        Some('[') => {
            *i += 1;
            let mut a = vec![];
            loop {
                skip_ws(c, i);
                if c.get(*i) == Some(&']') {
                    *i += 1;
                    break;
                }
                a.push(flow_value(c, i)?);
                skip_ws(c, i);
                match c.get(*i) {
                    Some(',') => *i += 1,
                    Some(']') => {
                        *i += 1;
                        break;
                    }
                    _ => return Err("bad flow sequence".into()),
                }
            }
            Ok(Value::Array(a))
        }
        Some('{') => {
            *i += 1;
            let mut m = Map::new();
            loop {
                skip_ws(c, i);
                if c.get(*i) == Some(&'}') {
                    *i += 1;
                    break;
                }
                let k = flow_scalar(c, i, true);
                skip_ws(c, i);
                let v = if c.get(*i) == Some(&':') {
                    *i += 1;
                    flow_value(c, i)?
                } else {
                    Value::Null
                };
                m.insert(match scalar(&k) {
                    Value::String(s) => s,
                    o => o.to_string(),
                }, v);
                skip_ws(c, i);
                match c.get(*i) {
                    Some(',') => *i += 1,
                    Some('}') => {
                        *i += 1;
                        break;
                    }
                    _ => return Err("bad flow mapping".into()),
                }
            }
            Ok(Value::Object(m))
        }
        _ => Ok(scalar(&flow_scalar(c, i, false))),
    }
}

fn flow_scalar(c: &[char], i: &mut usize, key: bool) -> String {
    let start = *i;
    if let Some(&q) = c.get(*i).filter(|q| **q == '"' || **q == '\'') {
        *i += 1;
        while *i < c.len() && c[*i] != q {
            if c[*i] == '\\' && q == '"' {
                *i += 1;
            }
            *i += 1;
        }
        *i += 1;
        return c[start..(*i).min(c.len())].iter().collect();
    }
    while *i < c.len() && !matches!(c[*i], ',' | ']' | '}') && !(key && c[*i] == ':') {
        *i += 1;
    }
    c[start..*i].iter().collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_like() {
        let y = r#"
openapi: 3.0.0   # a comment
info:
  title: "Pet store"
  version: 1.0.0
servers:
  - url: https://api.example.com/v1
    description: prod
paths:
  /pets/{id}:
    get:
      tags: [pets, read]
      summary: Get a pet
      parameters:
        - name: id
          in: path
          required: true
        - {name: verbose, in: query, example: 'yes'}
      description: |
        Line one
        Line two
      responses:
        '200':
          description: ok
empty:
list:
- a
- 2
- true
"#;
        let v = parse(y).unwrap();
        assert_eq!(v["openapi"], "3.0.0");
        assert_eq!(v["info"]["title"], "Pet store");
        assert_eq!(v["info"]["version"], "1.0.0");
        assert_eq!(v["servers"][0]["url"], "https://api.example.com/v1");
        assert_eq!(v["servers"][0]["description"], "prod");
        let get = &v["paths"]["/pets/{id}"]["get"];
        assert_eq!(get["tags"], json!(["pets", "read"]));
        assert_eq!(get["parameters"][0]["required"], true);
        assert_eq!(get["parameters"][1]["example"], "yes");
        assert_eq!(get["description"], "Line one\nLine two\n");
        assert_eq!(get["responses"]["200"]["description"], "ok");
        assert_eq!(v["empty"], Value::Null);
        assert_eq!(v["list"], json!(["a", 2, true]));
    }
}
