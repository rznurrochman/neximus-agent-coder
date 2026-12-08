//! Converters and formatters: JSON format / minify / validate, JSON <-> YAML <-> TOML <-> XML, JSON -> TypeScript /
//! Rust / Go types, CSV <-> JSON, query string <-> JSON. The documents go through `serde_yaml::Value`, whose maps
//! keep the order of the keys (serde_json's do not in this build).
use serde_yaml::{Mapping, Value};

// ---------- JSON ----------

/// Where a JSON document is wrong: (line, column, message), 1-based as serde_json counts.
pub fn json_error(text: &str) -> Option<(usize, usize, String)> {
    match serde_json::from_str::<serde::de::IgnoredAny>(text) {
        Ok(_) => None,
        Err(e) => {
            let msg = e.to_string();
            let msg = msg.split(" at line ").next().unwrap_or(&msg).to_string();
            Some((e.line(), e.column(), msg))
        }
    }
}

fn json_err(text: &str) -> String {
    match json_error(text) {
        Some((l, c, m)) => format!("Line {l}, column {c}: {m}"),
        None => "Not JSON".into(),
    }
}

/// Re-indents JSON as written (order of keys, numbers): `indent` spaces, or a tab when it is 0.
pub fn json_format(text: &str, indent: usize) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    if json_error(text).is_some() {
        return Err(json_err(text));
    }
    let unit = if indent == 0 { "\t".to_string() } else { " ".repeat(indent) };
    let mut out = String::with_capacity(text.len() * 5 / 4);
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    let bytes: Vec<char> = text.chars().collect();
    let nl = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(&unit);
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        i += 1;
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                let close = if c == '{' { '}' } else { ']' };
                let mut j = i;
                while j < bytes.len() && bytes[j].is_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == close {
                    out.push(c);
                    out.push(close);
                    i = j + 1;
                    continue;
                }
                out.push(c);
                depth += 1;
                nl(&mut out, depth);
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                nl(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                nl(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// JSON on one line, without spaces outside strings.
pub fn json_minify(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    if json_error(text).is_some() {
        return Err(json_err(text));
    }
    let mut out = String::with_capacity(text.len());
    let (mut in_str, mut escaped) = (false, false);
    for c in text.chars() {
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if !c.is_whitespace() {
            out.push(c);
        }
    }
    Ok(out)
}

/// What the document holds, for "Validate".
pub fn json_validate(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("Empty".into());
    }
    if json_error(text).is_some() {
        return Err(json_err(text));
    }
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let (mut objects, mut arrays, mut values, mut depth) = (0usize, 0usize, 0usize, 0usize);
    fn walk(v: &Value, d: usize, o: &mut usize, a: &mut usize, n: &mut usize, depth: &mut usize) {
        *depth = (*depth).max(d);
        match v {
            Value::Mapping(m) => {
                *o += 1;
                for (_, x) in m {
                    walk(x, d + 1, o, a, n, depth);
                }
            }
            Value::Sequence(s) => {
                *a += 1;
                for x in s {
                    walk(x, d + 1, o, a, n, depth);
                }
            }
            _ => *n += 1,
        }
    }
    walk(&v, 0, &mut objects, &mut arrays, &mut values, &mut depth);
    Ok(format!("Valid JSON\n\nobjects: {objects}\narrays: {arrays}\nvalues: {values}\ndepth: {depth}\nsize: {} bytes", text.len()))
}

// ---------- JSON / YAML / TOML / XML ----------

pub fn parse_as(format: &str, text: &str) -> Result<Value, String> {
    match format {
        "JSON" => serde_json::from_str::<Value>(text).map_err(|_| json_err(text)),
        "YAML" => serde_yaml::from_str::<Value>(text).map_err(|e| e.to_string()),
        "TOML" => toml::from_str::<Value>(text).map(toml_dates).map_err(|e| e.to_string().trim().to_string()),
        "XML" => xml_to_value(text),
        _ => Err(format!("Unknown format {format}")),
    }
}

pub fn write_as(format: &str, v: &Value) -> Result<String, String> {
    match format {
        "JSON" => serde_json::to_string_pretty(v).map_err(|e| e.to_string()),
        "YAML" => serde_yaml::to_string(v).map_err(|e| e.to_string()),
        "TOML" => {
            if !matches!(v, Value::Mapping(_)) {
                return Err("TOML needs a table (an object) at the top.".into());
            }
            if has_null(v) {
                return Err("TOML has no null: remove the null values first.".into());
            }
            toml::to_string_pretty(v).map_err(|e| e.to_string())
        }
        "XML" => Ok(value_to_xml(v)),
        _ => Err(format!("Unknown format {format}")),
    }
}

/// TOML dates come through serde as {"$__toml_private_datetime": "..."}: back to their text.
fn toml_dates(v: Value) -> Value {
    match v {
        Value::Mapping(m) => {
            if m.len() == 1 {
                if let Some(Value::String(d)) = m.get("$__toml_private_datetime") {
                    return Value::String(d.clone());
                }
            }
            Value::Mapping(m.into_iter().map(|(k, x)| (k, toml_dates(x))).collect())
        }
        Value::Sequence(s) => Value::Sequence(s.into_iter().map(toml_dates).collect()),
        other => other,
    }
}

fn has_null(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Mapping(m) => m.iter().any(|(_, x)| has_null(x)),
        Value::Sequence(s) => s.iter().any(has_null),
        _ => false,
    }
}

pub fn convert(from: &str, to: &str, text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let v = parse_as(from, text)?;
    write_as(to, &v)
}

fn key_str(k: &Value) -> String {
    match k {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".into(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim().to_string(),
    }
}

fn scalar_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_name(k: &str) -> String {
    let mut s: String = k.chars().map(|c| if c.is_alphanumeric() || "_-.".contains(c) { c } else { '_' }).collect();
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') {
        s.insert(0, '_');
    }
    s
}

/// JSON-like value -> XML: keys "@x" are attributes, "#text" the text; arrays repeat their element. A single key at the
/// top is the root element, else everything goes in <root>.
pub fn value_to_xml(v: &Value) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    match v {
        Value::Mapping(m) if m.len() == 1 && !matches!(m.iter().next().map(|(_, x)| x), Some(Value::Sequence(_))) => {
            let (k, x) = m.iter().next().unwrap();
            element(&mut out, &xml_name(&key_str(k)), x, 0);
        }
        _ => element(&mut out, "root", v, 0),
    }
    out
}

fn element(out: &mut String, name: &str, v: &Value, depth: usize) {
    let pad = "  ".repeat(depth);
    match v {
        Value::Sequence(items) => {
            for it in items {
                element(out, name, it, depth);
            }
        }
        Value::Mapping(m) => {
            let mut attrs = String::new();
            let mut text = None;
            let mut children = Vec::new();
            for (k, x) in m {
                let k = key_str(k);
                if let Some(a) = k.strip_prefix('@') {
                    attrs.push_str(&format!(" {}=\"{}\"", xml_name(a), xml_esc(&scalar_str(x))));
                } else if k == "#text" {
                    text = Some(scalar_str(x));
                } else {
                    children.push((k, x));
                }
            }
            if children.is_empty() {
                match text {
                    Some(t) => out.push_str(&format!("{pad}<{name}{attrs}>{}</{name}>\n", xml_esc(&t))),
                    None => out.push_str(&format!("{pad}<{name}{attrs}/>\n")),
                }
                return;
            }
            out.push_str(&format!("{pad}<{name}{attrs}>\n"));
            if let Some(t) = text {
                out.push_str(&format!("{pad}  {}\n", xml_esc(&t)));
            }
            for (k, x) in children {
                element(out, &xml_name(&k), x, depth + 1);
            }
            out.push_str(&format!("{pad}</{name}>\n"));
        }
        Value::Null => out.push_str(&format!("{pad}<{name}/>\n")),
        other => out.push_str(&format!("{pad}<{name}>{}</{name}>\n", xml_esc(&scalar_str(other)))),
    }
}

/// XML -> value: the root element is the only key; attributes are "@name", text beside children is "#text", repeated
/// children make an array, an element with only text is that text.
pub fn xml_to_value(text: &str) -> Result<Value, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().trim_text(false);
    // stack of (name, map, text)
    let mut stack: Vec<(String, Mapping, String)> = vec![(String::new(), Mapping::new(), String::new())];
    fn attrs_of(e: &quick_xml::events::BytesStart) -> Result<Mapping, String> {
        let mut m = Mapping::new();
        for a in e.attributes() {
            let a = a.map_err(|e| e.to_string())?;
            let k = a.key.as_ref().to_string();
            let v = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map_err(|e| e.to_string())?.to_string();
            m.insert(Value::String(format!("@{k}")), Value::String(v));
        }
        Ok(m)
    }
    fn finish(map: Mapping, text: String) -> Value {
        let text = text.trim().to_string();
        if map.is_empty() {
            if text.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            }
        } else {
            let mut map = map;
            if !text.is_empty() {
                map.insert(Value::String("#text".into()), Value::String(text));
            }
            Value::Mapping(map)
        }
    }
    fn add(parent: &mut Mapping, name: String, v: Value) {
        let key = Value::String(name);
        match parent.get_mut(&key) {
            Some(Value::Sequence(s)) => s.push(v),
            Some(existing) => {
                let old = std::mem::replace(existing, Value::Null);
                *existing = Value::Sequence(vec![old, v]);
            }
            None => {
                parent.insert(key, v);
            }
        }
    }
    loop {
        let ev = reader.read_event().map_err(|e| format!("Position {}: {e}", reader.error_position()))?;
        match ev {
            Event::Start(e) => {
                let name = e.name().as_ref().to_string();
                stack.push((name, attrs_of(&e)?, String::new()));
            }
            Event::Empty(e) => {
                let name = e.name().as_ref().to_string();
                let v = finish(attrs_of(&e)?, String::new());
                add(&mut stack.last_mut().unwrap().1, name, v);
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err("A closing tag without its opening tag".into());
                }
                let (name, map, text) = stack.pop().unwrap();
                add(&mut stack.last_mut().unwrap().1, name, finish(map, text));
            }
            Event::Text(t) => {
                let s = t.xml_content(quick_xml::XmlVersion::Implicit1_0);
                let s = quick_xml::escape::unescape(&s).map_err(|e| e.to_string())?.to_string();
                let top = &mut stack.last_mut().unwrap().2;
                top.push_str(&s);
            }
            Event::CData(t) => {
                let s = t.into_inner().to_string();
                stack.last_mut().unwrap().2.push_str(&s);
            }
            Event::GeneralRef(r) => {
                let name = r.into_inner().to_string();
                let s = quick_xml::escape::unescape(&format!("&{name};")).map(|c| c.to_string()).unwrap_or_else(|_| format!("&{name};"));
                stack.last_mut().unwrap().2.push_str(&s);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(format!("<{}> is not closed", stack.last().map(|s| s.0.clone()).unwrap_or_default()));
    }
    let (_, root, _) = stack.pop().unwrap();
    if root.is_empty() {
        return Err("No element".into());
    }
    Ok(Value::Mapping(root))
}

// ---------- JSON -> types ----------

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Null,
    Bool,
    Int,
    Float,
    Str,
    Any,
    Arr(Box<Ty>),
    /// the name of a struct
    Obj(String),
}

struct Field {
    key: String,
    ty: Ty,
    optional: bool,
}

struct Shape {
    name: String,
    fields: Vec<Field>,
}

fn pascal(s: &str) -> String {
    let mut out = String::new();
    for part in s.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        if let Some(f) = cs.next() {
            out.extend(f.to_uppercase());
            out.push_str(cs.as_str());
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'T');
    }
    out
}

fn singular(s: &str) -> String {
    if let Some(x) = s.strip_suffix("ies") {
        format!("{x}y")
    } else if s.ends_with("ss") {
        s.to_string()
    } else if let Some(x) = s.strip_suffix('s') {
        if x.is_empty() { s.to_string() } else { x.to_string() }
    } else {
        format!("{s}Item")
    }
}

struct Infer {
    shapes: Vec<Shape>,
}

impl Infer {
    fn unique(&self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while self.shapes.iter().any(|s| s.name == name) {
            name = format!("{base}{n}");
            n += 1;
        }
        name
    }

    fn of(&mut self, v: &Value, name: &str) -> Ty {
        match v {
            Value::Null => Ty::Null,
            Value::Bool(_) => Ty::Bool,
            Value::Number(n) => {
                if n.is_f64() { Ty::Float } else { Ty::Int }
            }
            Value::String(_) => Ty::Str,
            Value::Sequence(items) => {
                let objs: Vec<&Mapping> = items.iter().filter_map(|x| x.as_mapping()).collect();
                if !objs.is_empty() && objs.len() == items.len() {
                    return Ty::Arr(Box::new(self.objects(&objs, &singular(name))));
                }
                let mut t: Option<Ty> = None;
                for it in items {
                    let ti = self.of(it, &singular(name));
                    t = Some(match t {
                        None => ti,
                        Some(p) => merge(p, ti),
                    });
                }
                Ty::Arr(Box::new(t.unwrap_or(Ty::Any)))
            }
            Value::Mapping(m) => self.objects(&[m], name),
            Value::Tagged(t) => self.of(&t.value, name),
        }
    }

    /// One struct for objects of the same place: the keys of all of them, optional when some lack it.
    fn objects(&mut self, objs: &[&Mapping], name: &str) -> Ty {
        let sname = self.unique(&pascal(name));
        // reserve the name before the children take theirs
        self.shapes.push(Shape { name: sname.clone(), fields: Vec::new() });
        let idx = self.shapes.len() - 1;
        let mut keys: Vec<String> = Vec::new();
        for m in objs {
            for (k, _) in m.iter() {
                let k = key_str(k);
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        let mut fields = Vec::new();
        for k in keys {
            let vals: Vec<&Value> = objs.iter().filter_map(|m| m.get(Value::String(k.clone()))).collect();
            let optional = vals.len() < objs.len() || vals.iter().any(|v| v.is_null());
            let nested_objs: Vec<&Mapping> = vals.iter().filter_map(|v| v.as_mapping()).collect();
            let ty = if !nested_objs.is_empty() && nested_objs.len() == vals.iter().filter(|v| !v.is_null()).count() {
                self.objects(&nested_objs, &k)
            } else {
                let mut t: Option<Ty> = None;
                for v in vals.iter().filter(|v| !v.is_null()) {
                    let ti = self.of(v, &k);
                    t = Some(match t {
                        None => ti,
                        Some(p) => merge(p, ti),
                    });
                }
                t.unwrap_or(Ty::Null)
            };
            fields.push(Field { key: k, ty, optional });
        }
        self.shapes[idx].fields = fields;
        Ty::Obj(sname)
    }
}

fn merge(a: Ty, b: Ty) -> Ty {
    match (a, b) {
        (a, b) if a == b => a,
        (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int) => Ty::Float,
        (Ty::Null, x) | (x, Ty::Null) => x,
        (Ty::Arr(a), Ty::Arr(b)) => Ty::Arr(Box::new(merge(*a, *b))),
        _ => Ty::Any,
    }
}

fn snake(s: &str) -> String {
    super::testers::case_words(s).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_")
}

fn ident_ok(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

const RUST_KEYWORDS: &[&str] = &["type", "match", "ref", "mod", "move", "fn", "struct", "enum", "impl", "use", "loop", "where", "self", "super", "crate", "trait", "async", "await", "dyn", "box", "in", "for", "if", "else", "let", "mut", "pub", "return", "static", "const", "true", "false", "while", "break", "continue", "as", "extern", "unsafe", "override", "priv", "yield", "abstract", "final", "macro", "virtual", "do", "try"];

/// Types for the JSON document: "TypeScript", "Rust" (serde) or "Go" (encoding/json).
pub fn json_to_types(text: &str, lang: &str, root: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let v: Value = serde_json::from_str(text).map_err(|_| json_err(text))?;
    let root = if root.trim().is_empty() { "Root" } else { root.trim() };
    let mut inf = Infer { shapes: Vec::new() };
    let top = inf.of(&v, root);
    let mut out = String::new();
    match lang {
        "TypeScript" => {
            fn ts(t: &Ty) -> String {
                match t {
                    Ty::Null => "null".into(),
                    Ty::Bool => "boolean".into(),
                    Ty::Int | Ty::Float => "number".into(),
                    Ty::Str => "string".into(),
                    Ty::Any => "unknown".into(),
                    Ty::Arr(x) => {
                        let inner = ts(x);
                        if inner.contains(' ') { format!("Array<{inner}>") } else { format!("{inner}[]") }
                    }
                    Ty::Obj(n) => n.clone(),
                }
            }
            if !matches!(top, Ty::Obj(_)) {
                out.push_str(&format!("export type {} = {};\n\n", pascal(root), ts(&top)));
            }
            for s in &inf.shapes {
                out.push_str(&format!("export interface {} {{\n", s.name));
                for f in &s.fields {
                    let key = if ident_ok(&f.key) { f.key.clone() } else { format!("{:?}", f.key) };
                    let ty = if f.ty == Ty::Null { "null".to_string() } else { ts(&f.ty) };
                    out.push_str(&format!("  {key}{}: {ty};\n", if f.optional { "?" } else { "" }));
                }
                out.push_str("}\n\n");
            }
        }
        "Rust" => {
            fn rs(t: &Ty) -> String {
                match t {
                    Ty::Null | Ty::Any => "serde_json::Value".into(),
                    Ty::Bool => "bool".into(),
                    Ty::Int => "i64".into(),
                    Ty::Float => "f64".into(),
                    Ty::Str => "String".into(),
                    Ty::Arr(x) => format!("Vec<{}>", rs(x)),
                    Ty::Obj(n) => n.clone(),
                }
            }
            out.push_str("use serde::{Deserialize, Serialize};\n\n");
            if !matches!(top, Ty::Obj(_)) {
                out.push_str(&format!("pub type {} = {};\n\n", pascal(root), rs(&top)));
            }
            for s in &inf.shapes {
                out.push_str("#[derive(Debug, Clone, Serialize, Deserialize)]\n");
                out.push_str(&format!("pub struct {} {{\n", s.name));
                for f in &s.fields {
                    let mut name = snake(&f.key);
                    if name.is_empty() {
                        name = "field".into();
                    }
                    if name.starts_with(|c: char| c.is_ascii_digit()) {
                        name.insert(0, '_');
                    }
                    if RUST_KEYWORDS.contains(&name.as_str()) {
                        name = format!("r#{name}");
                    }
                    if name.trim_start_matches("r#") != f.key {
                        out.push_str(&format!("    #[serde(rename = {:?})]\n", f.key));
                    }
                    let ty = rs(&f.ty);
                    let ty = if f.optional && f.ty != Ty::Null && f.ty != Ty::Any { format!("Option<{ty}>") } else { ty };
                    if f.optional {
                        out.push_str("    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n");
                    }
                    out.push_str(&format!("    pub {name}: {ty},\n"));
                }
                out.push_str("}\n\n");
            }
            // the skip attribute only fits Option fields
            out = out.replace("    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n    pub", "\u{1}");
            let mut fixed = String::new();
            for line in out.split_inclusive('\n') {
                if let Some(rest) = line.strip_prefix('\u{1}') {
                    if rest.contains(": Option<") {
                        fixed.push_str("    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n    pub");
                    } else {
                        fixed.push_str("    #[serde(default)]\n    pub");
                    }
                    fixed.push_str(rest);
                } else {
                    fixed.push_str(line);
                }
            }
            out = fixed;
        }
        "Go" => {
            fn go(t: &Ty) -> String {
                match t {
                    Ty::Null | Ty::Any => "interface{}".into(),
                    Ty::Bool => "bool".into(),
                    Ty::Int => "int64".into(),
                    Ty::Float => "float64".into(),
                    Ty::Str => "string".into(),
                    Ty::Arr(x) => format!("[]{}", go(x)),
                    Ty::Obj(n) => n.clone(),
                }
            }
            if !matches!(top, Ty::Obj(_)) {
                out.push_str(&format!("type {} {}\n\n", pascal(root), go(&top)));
            }
            for s in &inf.shapes {
                out.push_str(&format!("type {} struct {{\n", s.name));
                let width = s.fields.iter().map(|f| pascal(&f.key).len()).max().unwrap_or(0);
                for f in &s.fields {
                    let mut ty = go(&f.ty);
                    if f.optional && matches!(f.ty, Ty::Obj(_)) {
                        ty = format!("*{ty}");
                    }
                    let tag = if f.optional { format!("`json:\"{},omitempty\"`", f.key) } else { format!("`json:\"{}\"`", f.key) };
                    out.push_str(&format!("\t{:width$} {} {}\n", pascal(&f.key), ty, tag, width = width));
                }
                out.push_str("}\n\n");
            }
        }
        _ => return Err(format!("Unknown language {lang}")),
    }
    Ok(out.trim_end().to_string() + "\n")
}

// ---------- CSV ----------

/// The delimiter of a CSV text: the one of , ; tab | found most on the first line.
pub fn csv_delimiter(text: &str) -> char {
    let first = text.lines().next().unwrap_or("");
    [',', ';', '\t', '|'].into_iter().max_by_key(|d| first.matches(*d).count()).filter(|d| first.contains(*d)).unwrap_or(',')
}

/// Rows of a CSV text (RFC 4180: quotes, doubled quotes, new lines inside quotes).
pub fn csv_parse(text: &str, delim: char) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut line = 1;
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                if c == '\n' {
                    line += 1;
                }
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            c if c == delim => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                line += 1;
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            c => field.push(c),
        }
    }
    if quoted {
        return Err(format!("A quote is not closed (line {line})"));
    }
    if any || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

fn typed(s: &str) -> serde_json::Value {
    if let Ok(i) = s.parse::<i64>() {
        if !(s.len() > 1 && s.starts_with('0')) {
            return serde_json::Value::from(i);
        }
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() && s.contains('.') && !s.starts_with('.') && !s.ends_with('.') {
            return serde_json::Value::from(f);
        }
    }
    match s {
        "true" => serde_json::Value::Bool(true),
        "false" => serde_json::Value::Bool(false),
        "" | "null" => serde_json::Value::Null,
        _ => serde_json::Value::String(s.to_string()),
    }
}

/// CSV (first line: the names) -> a JSON array of objects. `types`: numbers, booleans and empty cells as such.
pub fn csv_to_json(text: &str, types: bool) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let rows = csv_parse(text, csv_delimiter(text))?;
    let mut it = rows.into_iter().filter(|r| !(r.len() == 1 && r[0].is_empty()));
    let head = it.next().unwrap_or_default();
    let mut out = String::from("[\n");
    let mut first = true;
    for r in it {
        if !first {
            out.push_str(",\n");
        }
        first = false;
        out.push_str("  {");
        for (i, name) in head.iter().enumerate() {
            let cell = r.get(i).cloned().unwrap_or_default();
            let v = if types { typed(&cell) } else { serde_json::Value::String(cell) };
            out.push_str(&format!("{}\n    {}: {}", if i > 0 { "," } else { "" }, serde_json::to_string(name).unwrap(), serde_json::to_string(&v).unwrap()));
        }
        out.push_str("\n  }");
    }
    out.push_str("\n]");
    Ok(out)
}

fn csv_cell(s: &str, delim: char) -> String {
    if s.contains(delim) || s.contains('"') || s.contains('\n') || s.contains('\r') || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// A JSON array of objects (or one object) -> CSV with the keys of all of them; nested values are written as JSON.
pub fn json_to_csv(text: &str, delim: char) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let v: Value = serde_json::from_str(text).map_err(|_| json_err(text))?;
    let rows: Vec<Value> = match v {
        Value::Sequence(s) => s,
        o @ Value::Mapping(_) => vec![o],
        _ => return Err("Expected an array of objects".into()),
    };
    let mut keys: Vec<String> = Vec::new();
    for r in &rows {
        match r {
            Value::Mapping(m) => {
                for (k, _) in m {
                    let k = key_str(k);
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            _ => {
                if !keys.contains(&"value".to_string()) {
                    keys.push("value".into());
                }
            }
        }
    }
    let mut out = keys.iter().map(|k| csv_cell(k, delim)).collect::<Vec<_>>().join(&delim.to_string());
    out.push('\n');
    for r in &rows {
        let cells: Vec<String> = keys
            .iter()
            .map(|k| {
                let v = match r {
                    Value::Mapping(m) => m.get(Value::String(k.clone())).cloned().unwrap_or(Value::Null),
                    other if k == "value" => other.clone(),
                    _ => Value::Null,
                };
                csv_cell(&scalar_str(&v), delim)
            })
            .collect();
        out.push_str(&cells.join(&delim.to_string()));
        out.push('\n');
    }
    Ok(out)
}

// ---------- query string ----------

pub fn pct_decode(s: &str, plus_space: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' if plus_space => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(x) => {
                        out.push(x);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encoding of everything but the unreserved characters of RFC 3986.
pub fn pct_encode(s: &str, plus_space: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' if plus_space => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `a=1&b=2&b=3&c[d]=4&e[]=5` -> {"a":"1","b":["2","3"],"c":{"d":"4"},"e":["5"]}. A full URL is cut at "?".
pub fn query_to_json(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    let q = match t.split_once('?') {
        Some((_, q)) => q,
        None => t,
    };
    let q = q.split('#').next().unwrap_or("");
    let mut root = Mapping::new();
    for pair in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = pct_decode(k, true);
        let v = Value::String(pct_decode(v, true));
        // a[b][c] -> ["a","b","c"], a[] -> ["a",""]
        let mut path: Vec<String> = Vec::new();
        match k.find('[') {
            Some(i) if k.ends_with(']') => {
                path.push(k[..i].to_string());
                for part in k[i + 1..k.len() - 1].split("][") {
                    path.push(part.to_string());
                }
            }
            _ => path.push(k.clone()),
        }
        insert_path(&mut root, &path, v);
    }
    serde_json::to_string_pretty(&Value::Mapping(root)).map_err(|e| e.to_string())
}

fn insert_path(map: &mut Mapping, path: &[String], v: Value) {
    let key = Value::String(path[0].clone());
    if path.len() == 1 {
        match map.get_mut(&key) {
            Some(Value::Sequence(s)) => s.push(v),
            Some(old) => {
                let o = std::mem::replace(old, Value::Null);
                *old = Value::Sequence(vec![o, v]);
            }
            None => {
                map.insert(key, v);
            }
        }
        return;
    }
    if path[1].is_empty() {
        // a[] = v
        match map.get_mut(&key) {
            Some(Value::Sequence(s)) => s.push(v),
            _ => {
                map.insert(key, Value::Sequence(vec![v]));
            }
        }
        return;
    }
    if !matches!(map.get(&key), Some(Value::Mapping(_))) {
        map.insert(key.clone(), Value::Mapping(Mapping::new()));
    }
    if let Some(Value::Mapping(m)) = map.get_mut(&key) {
        insert_path(m, &path[1..], v);
    }
}

/// A JSON object -> a query string: nested objects as a[b]=, arrays repeated (a=1&a=2).
pub fn json_to_query(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let v: Value = serde_json::from_str(text).map_err(|_| json_err(text))?;
    let Value::Mapping(m) = v else { return Err("Expected an object".into()) };
    let mut parts = Vec::new();
    fn walk(prefix: &str, v: &Value, parts: &mut Vec<String>) {
        match v {
            Value::Mapping(m) => {
                for (k, x) in m {
                    walk(&format!("{prefix}[{}]", key_str(k)), x, parts);
                }
            }
            Value::Sequence(s) => {
                for x in s {
                    if x.is_mapping() || x.is_sequence() {
                        walk(&format!("{prefix}[]"), x, parts);
                    } else {
                        parts.push(format!("{}={}", enc_key(prefix), pct_encode(&scalar_str(x), false)));
                    }
                }
            }
            other => parts.push(format!("{}={}", enc_key(prefix), pct_encode(&scalar_str(other), false))),
        }
    }
    fn enc_key(k: &str) -> String {
        pct_encode(k, false).replace("%5B", "[").replace("%5D", "]")
    }
    for (k, x) in &m {
        walk(&key_str(k), x, &mut parts);
    }
    Ok(parts.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_keeps_order_and_reports_lines() {
        let s = r#"{"b":1,"a":[1,2,{}],"c":"x, y"}"#;
        assert_eq!(json_format(s, 2).unwrap(), "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2,\n    {}\n  ],\n  \"c\": \"x, y\"\n}");
        assert_eq!(json_minify("{ \"a\" : [ 1, 2 ],\n \"b\": \"x y\" }").unwrap(), r#"{"a":[1,2],"b":"x y"}"#);
        let (line, col, _) = json_error("{\n  \"a\": 1,\n  \"b\" 2\n}").unwrap();
        assert_eq!((line, col), (3, 7));
        assert!(json_format("{\"a\":}", 2).unwrap_err().starts_with("Line 1"));
        assert!(json_validate("[1,{\"a\":2}]").unwrap().contains("objects: 1"));
        assert_eq!(json_format("[1]", 0).unwrap(), "[\n\t1\n]");
    }

    #[test]
    fn yaml_toml_xml_round_trip() {
        let j = r#"{"name":"nx","version":3,"tags":["a","b"],"db":{"host":"localhost","port":5432}}"#;
        let y = convert("JSON", "YAML", j).unwrap();
        assert!(y.starts_with("name: nx\nversion: 3\ntags:\n- a\n- b\ndb:\n  host: localhost"), "{y}");
        let t = convert("YAML", "TOML", &y).unwrap();
        assert!(t.contains("name = \"nx\"") && t.contains("[db]") && t.contains("port = 5432"), "{t}");
        let back = convert("TOML", "JSON", &t).unwrap();
        let a: serde_json::Value = serde_json::from_str(&back).unwrap();
        let b: serde_json::Value = serde_json::from_str(j).unwrap();
        assert_eq!(a, b);
        let x = convert("JSON", "XML", r#"{"note":{"@id":"7","to":"Tove","item":["a","b"]}}"#).unwrap();
        assert!(x.contains("<note id=\"7\">") && x.contains("<item>a</item>\n  <item>b</item>"), "{x}");
        let j2 = convert("XML", "JSON", "<note id=\"7\"><to>Tove &amp; Jani</to><item>a</item><item>b</item><e/></note>").unwrap();
        let v: serde_json::Value = serde_json::from_str(&j2).unwrap();
        assert_eq!(v["note"]["@id"], "7");
        assert_eq!(v["note"]["to"], "Tove & Jani");
        assert_eq!(v["note"]["item"][1], "b");
        assert!(v["note"]["e"].is_null());
        assert!(convert("XML", "JSON", "<a><b></a>").is_err());
        assert!(convert("JSON", "TOML", "[1,2]").is_err());
        let d: serde_json::Value = serde_json::from_str(&convert("TOML", "JSON", "d = 1979-05-27T07:32:00Z\n[t]\nx = [1979-05-27]").unwrap()).unwrap();
        assert_eq!(d["d"], "1979-05-27T07:32:00Z");
        assert_eq!(d["t"]["x"][0], "1979-05-27");
    }

    #[test]
    fn types_from_json() {
        let j = r#"{"id":1,"user_name":"x","score":1.5,"tags":["a"],"items":[{"sku":"a","qty":1},{"sku":"b"}],"meta":null}"#;
        let ts = json_to_types(j, "TypeScript", "Order").unwrap();
        assert!(ts.contains("export interface Order {") && ts.contains("  items: Item[];") && ts.contains("  qty?: number;"), "{ts}");
        let rs = json_to_types(j, "Rust", "Order").unwrap();
        assert!(rs.contains("pub struct Order {") && rs.contains("pub items: Vec<Item>,") && rs.contains("pub qty: Option<i64>,"), "{rs}");
        let go = json_to_types(j, "Go", "Order").unwrap();
        assert!(go.contains("type Order struct {") && go.contains("UserName") && go.contains("`json:\"user_name\"`"), "{go}");
    }

    #[test]
    fn csv_both_ways() {
        let csv = "name;age;note\nAna;31;\"a; b\"\nBo;7;\"say \"\"hi\"\"\"\n";
        assert_eq!(csv_delimiter(csv), ';');
        let j = csv_to_json(csv, true).unwrap();
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v[0]["age"], 31);
        assert_eq!(v[0]["note"], "a; b");
        assert_eq!(v[1]["note"], "say \"hi\"");
        let back = json_to_csv(&j, ',').unwrap();
        assert_eq!(back, "name,age,note\nAna,31,a; b\nBo,7,\"say \"\"hi\"\"\"\n");
    }

    #[test]
    fn query_both_ways() {
        let j = query_to_json("https://x.io/p?a=1&b=2&b=3&c[d]=hello%20world&e[]=5&f=a+b#top").unwrap();
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["a"], "1");
        assert_eq!(v["b"][1], "3");
        assert_eq!(v["c"]["d"], "hello world");
        assert_eq!(v["e"][0], "5");
        assert_eq!(v["f"], "a b");
        assert_eq!(json_to_query(r#"{"a":"1 2","b":["x","y"],"c":{"d":"&"}}"#).unwrap(), "a=1%202&b=x&b=y&c[d]=%26");
        assert_eq!(pct_decode("%E2%9C%93%zz", false), "✓%zz");
    }
}
