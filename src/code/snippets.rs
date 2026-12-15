//! The snippets library (the "snippets" collection): bodies with placeholders in the VS Code syntax (`$1`,
//! `${1:name}`, `${2|a,b|}`, `$0`, `${CURRENT_YEAR}`), filled in before they are inserted; import and export as
//! JSON, ours or VS Code's.
use crate::os::posix::libc;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snippet {
    pub id: String,
    pub title: String,
    pub language: String,
    pub tags: Vec<String>,
    pub body: String,
    /// "" for every project, else a project folder
    pub scope: String,
    /// what is typed to insert it (VS Code's prefix)
    pub prefix: String,
    pub description: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// when it was last copied, inserted or sent (ms; 0: never): the "Last used" order of the list
    pub last_used: i64,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

impl Snippet {
    pub fn from_json(v: &Value) -> Snippet {
        Snippet {
            id: s(v, "id"),
            title: s(v, "title"),
            language: s(v, "language"),
            tags: v.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default(),
            body: s(v, "body"),
            scope: s(v, "scope"),
            prefix: s(v, "prefix"),
            description: s(v, "description"),
            created_at: v.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
            updated_at: v.get("updatedAt").and_then(Value::as_i64).unwrap_or(0),
            last_used: v.get("lastUsed").and_then(Value::as_i64).unwrap_or(0),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id, "title": self.title, "language": self.language, "tags": self.tags, "body": self.body,
            "scope": self.scope, "prefix": self.prefix, "description": self.description,
            "createdAt": self.created_at, "updatedAt": self.updated_at,
        });
        if self.last_used > 0 {
            v["lastUsed"] = json!(self.last_used);
        }
        v
    }

    /// Shown for the project `folder` ("" = whatever the project).
    pub fn in_scope(&self, folder: &str) -> bool {
        self.scope.is_empty() || folder.is_empty() || self.scope.trim_end_matches('/') == folder.trim_end_matches('/')
    }

    /// Every word of `query` is in its title, language, tags, prefix, description or body (case ignored).
    pub fn matches(&self, query: &str) -> bool {
        let hay = format!("{} {} {} {} {} {}", self.title, self.language, self.tags.join(" "), self.prefix, self.description, self.body).to_lowercase();
        query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
    }
}

pub fn tags_from(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text.split([',', ' ']).map(|t| t.trim().trim_start_matches('#').to_string()).filter(|t| !t.is_empty()).collect();
    v.dedup();
    v
}

// ---------- placeholders ----------

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Text(String),
    /// $1, ${1:default} (the default may hold other placeholders), ${1|a,b|}
    Tab { index: u32, default: Vec<Tok>, choices: Vec<String> },
    /// $NAME, ${NAME:default}
    Var { name: String, default: Vec<Tok> },
}

struct P<'a> {
    c: Vec<char>,
    i: usize,
    _s: &'a str,
}

impl P<'_> {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn number(&mut self) -> Option<u32> {
        let st = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        (self.i > st).then(|| self.c[st..self.i].iter().collect::<String>().parse().ok()).flatten()
    }
    fn name(&mut self) -> Option<String> {
        let st = self.i;
        if !self.peek().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
            return None;
        }
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            self.i += 1;
        }
        Some(self.c[st..self.i].iter().collect())
    }
    /// Tokens up to `}` (nested) or the end.
    fn seq(&mut self, nested: bool) -> Vec<Tok> {
        let mut out = Vec::new();
        let mut text = String::new();
        let flush = |text: &mut String, out: &mut Vec<Tok>| {
            if !text.is_empty() {
                out.push(Tok::Text(std::mem::take(text)));
            }
        };
        while let Some(c) = self.peek() {
            if c == '\\' {
                if let Some(n) = self.c.get(self.i + 1).copied().filter(|n| matches!(n, '$' | '}' | '\\')) {
                    text.push(n);
                    self.i += 2;
                    continue;
                }
            }
            if nested && c == '}' {
                break;
            }
            if c == '$' {
                let save = self.i;
                self.i += 1;
                if let Some(t) = self.dollar() {
                    flush(&mut text, &mut out);
                    out.push(t);
                    continue;
                }
                self.i = save;
            }
            text.push(c);
            self.i += 1;
        }
        flush(&mut text, &mut out);
        out
    }
    /// After a `$`.
    fn dollar(&mut self) -> Option<Tok> {
        if let Some(n) = self.number() {
            return Some(Tok::Tab { index: n, default: vec![], choices: vec![] });
        }
        if let Some(name) = self.name() {
            return Some(Tok::Var { name, default: vec![] });
        }
        if self.peek() != Some('{') {
            return None;
        }
        self.i += 1;
        if let Some(n) = self.number() {
            match self.peek() {
                Some('}') => {
                    self.i += 1;
                    return Some(Tok::Tab { index: n, default: vec![], choices: vec![] });
                }
                Some(':') => {
                    self.i += 1;
                    let default = self.seq(true);
                    if self.peek() != Some('}') {
                        return None;
                    }
                    self.i += 1;
                    return Some(Tok::Tab { index: n, default, choices: vec![] });
                }
                Some('|') => {
                    self.i += 1;
                    let mut choices = Vec::new();
                    let mut cur = String::new();
                    while let Some(c) = self.peek() {
                        self.i += 1;
                        match c {
                            '\\' => {
                                if let Some(n) = self.peek() {
                                    cur.push(n);
                                    self.i += 1;
                                }
                            }
                            ',' => choices.push(std::mem::take(&mut cur)),
                            '|' if self.peek() == Some('}') => {
                                self.i += 1;
                                choices.push(cur);
                                return Some(Tok::Tab { index: n, default: vec![], choices });
                            }
                            _ => cur.push(c),
                        }
                    }
                    return None;
                }
                _ => return None,
            }
        }
        let name = self.name()?;
        match self.peek() {
            Some('}') => {
                self.i += 1;
                Some(Tok::Var { name, default: vec![] })
            }
            Some(':') => {
                self.i += 1;
                let default = self.seq(true);
                if self.peek() != Some('}') {
                    return None;
                }
                self.i += 1;
                Some(Tok::Var { name, default })
            }
            _ => None,
        }
    }
}

pub fn parse(body: &str) -> Vec<Tok> {
    P { c: body.chars().collect(), i: 0, _s: body }.seq(false)
}

fn plain(toks: &[Tok], values: &BTreeMap<u32, String>, vars: &dyn Fn(&str) -> Option<String>, defaults: &BTreeMap<u32, String>) -> String {
    let mut out = String::new();
    for t in toks {
        match t {
            Tok::Text(s) => out.push_str(s),
            Tok::Tab { index, default, choices } => {
                if let Some(v) = values.get(index) {
                    out.push_str(v);
                } else if !default.is_empty() {
                    out.push_str(&plain(default, values, vars, defaults));
                } else if let Some(c) = choices.first() {
                    out.push_str(c);
                } else if let Some(d) = defaults.get(index) {
                    out.push_str(d);
                }
            }
            Tok::Var { name, default } => match vars(name) {
                Some(v) => out.push_str(&v),
                None => out.push_str(&plain(default, values, vars, defaults)),
            },
        }
    }
    out
}

fn collect(toks: &[Tok], out: &mut BTreeMap<u32, (String, Vec<String>)>, vars: &dyn Fn(&str) -> Option<String>) {
    for t in toks {
        match t {
            Tok::Tab { index, default, choices } => {
                let d = plain(default, &BTreeMap::new(), vars, &BTreeMap::new());
                let e = out.entry(*index).or_insert_with(|| (String::new(), Vec::new()));
                if e.0.is_empty() && !d.is_empty() {
                    e.0 = d;
                }
                if e.1.is_empty() && !choices.is_empty() {
                    e.1 = choices.clone();
                    if e.0.is_empty() {
                        e.0 = choices[0].clone();
                    }
                }
                collect(default, out, vars);
            }
            Tok::Var { default, .. } => collect(default, out, vars),
            Tok::Text(_) => {}
        }
    }
}

/// The places to fill, in order ($1, $2…; $0, the final cursor, is left out): (index, default, choices).
pub fn tabstops(body: &str, vars: &dyn Fn(&str) -> Option<String>) -> Vec<(u32, String, Vec<String>)> {
    let mut m = BTreeMap::new();
    collect(&parse(body), &mut m, vars);
    m.into_iter().filter(|(i, _)| *i != 0).map(|(i, (d, c))| (i, d, c)).collect()
}

/// The body with every placeholder replaced: by `values`, else by its default (mirrors of a tab stop take the same
/// text), and the variables by `vars` (else their default).
pub fn expand(body: &str, values: &BTreeMap<u32, String>, vars: &dyn Fn(&str) -> Option<String>) -> String {
    let toks = parse(body);
    let mut m = BTreeMap::new();
    collect(&toks, &mut m, vars);
    let defaults: BTreeMap<u32, String> = m.into_iter().map(|(i, (d, _))| (i, d)).collect();
    plain(&toks, values, vars, &defaults)
}

/// The variables of VS Code that make sense here.
pub fn variable(name: &str, file: &str, project: &str, clipboard: &dyn Fn() -> String) -> Option<String> {
    let now = || unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    Some(match name {
        "CURRENT_YEAR" => format!("{}", now().tm_year + 1900),
        "CURRENT_YEAR_SHORT" => format!("{:02}", (now().tm_year + 1900) % 100),
        "CURRENT_MONTH" => format!("{:02}", now().tm_mon + 1),
        "CURRENT_DATE" => format!("{:02}", now().tm_mday),
        "CURRENT_HOUR" => format!("{:02}", now().tm_hour),
        "CURRENT_MINUTE" => format!("{:02}", now().tm_min),
        "CURRENT_SECOND" => format!("{:02}", now().tm_sec),
        "CLIPBOARD" => clipboard(),
        "TM_FILENAME" if !file.is_empty() => base(file),
        "TM_FILENAME_BASE" if !file.is_empty() => {
            let b = base(file);
            b.rsplit_once('.').map(|(a, _)| a.to_string()).unwrap_or(b)
        }
        "TM_FILEPATH" if !file.is_empty() => file.to_string(),
        "WORKSPACE_NAME" if !project.is_empty() => base(project),
        "WORKSPACE_FOLDER" if !project.is_empty() => project.to_string(),
        "UUID" => crate::agents::uuid(),
        _ => return None,
    })
}

// ---------- import / export ----------

/// The language of a VS Code snippets file from its name ("rust.json"), or "".
pub fn language_of_file(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let stem = base.split('.').next().unwrap_or("");
    if base.ends_with(".code-snippets") || stem.is_empty() {
        String::new()
    } else {
        stem.to_string()
    }
}

/// VS Code allows comments and trailing commas in its JSON files: removes them.
pub fn strip_jsonc(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    while i < c.len() {
        let ch = c[i];
        if in_str {
            out.push(ch);
            if ch == '\\' && i + 1 < c.len() {
                out.push(c[i + 1]);
                i += 2;
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match ch {
            '"' => {
                in_str = true;
                out.push(ch);
                i += 1;
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            ',' => {
                let mut j = i + 1;
                while j < c.len() && c[j].is_whitespace() {
                    j += 1;
                }
                if !matches!(c.get(j), Some('}') | Some(']')) {
                    out.push(ch);
                }
                i += 1;
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

fn lines_or_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(|l| l.as_str()).collect::<Vec<_>>().join("\n"),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// Snippets from a JSON file: ours (an array, or {"snippets": [...]}) or VS Code's ({name: {prefix, body,
/// description, scope}}). `language`: for VS Code files without a scope (from the file name).
pub fn import(text: &str, language: &str) -> Result<Vec<Snippet>, String> {
    let v: Value = serde_json::from_str(&strip_jsonc(text)).map_err(|e| format!("Not JSON: {e}"))?;
    let ours = match &v {
        Value::Array(a) => Some(a.clone()),
        Value::Object(o) if o.get("snippets").is_some_and(Value::is_array) => o["snippets"].as_array().cloned(),
        _ => None,
    };
    if let Some(items) = ours {
        let out: Vec<Snippet> = items.iter().map(Snippet::from_json).filter(|s| !s.body.is_empty() || !s.title.is_empty()).collect();
        return Ok(out);
    }
    let Value::Object(o) = v else { return Err("Expected snippets: an array or VS Code's object".into()) };
    let mut out = Vec::new();
    for (name, def) in o {
        let Some(def) = def.as_object() else { continue };
        if !def.contains_key("body") {
            continue;
        }
        let prefixes: Vec<String> = match def.get("prefix") {
            Some(Value::Array(a)) => a.iter().filter_map(|p| p.as_str().map(String::from)).collect(),
            Some(Value::String(p)) => vec![p.clone()],
            _ => vec![],
        };
        let scope = def.get("scope").and_then(Value::as_str).unwrap_or("");
        let lang = scope.split(',').map(str::trim).find(|s| !s.is_empty()).unwrap_or(language).to_string();
        out.push(Snippet {
            title: name.clone(),
            language: lang,
            tags: prefixes.iter().skip(1).cloned().collect(),
            body: lines_or_text(def.get("body")),
            prefix: prefixes.first().cloned().unwrap_or_default(),
            description: def.get("description").map(|d| lines_or_text(Some(d))).unwrap_or_default(),
            ..Default::default()
        });
    }
    if out.is_empty() {
        return Err("No snippets in this file".into());
    }
    Ok(out)
}

pub fn export_ours(list: &[Snippet]) -> String {
    serde_json::to_string_pretty(&Value::Array(list.iter().map(|s| s.to_json()).collect())).unwrap_or_default()
}

/// VS Code's format (a global .code-snippets file: each snippet keeps its language as scope).
pub fn export_vscode(list: &[Snippet]) -> String {
    let mut o = Map::new();
    for s in list {
        let mut name = if s.title.is_empty() { "snippet".to_string() } else { s.title.clone() };
        let mut n = 2;
        while o.contains_key(&name) {
            name = format!("{} ({n})", s.title);
            n += 1;
        }
        let mut def = Map::new();
        let mut prefixes = vec![];
        if !s.prefix.is_empty() {
            prefixes.push(s.prefix.clone());
        }
        prefixes.extend(s.tags.iter().cloned());
        if prefixes.is_empty() {
            prefixes.push(s.title.to_lowercase().replace(' ', "-"));
        }
        def.insert("prefix".into(), if prefixes.len() == 1 { json!(prefixes[0]) } else { json!(prefixes) });
        def.insert("body".into(), json!(s.body.split('\n').collect::<Vec<_>>()));
        if !s.description.is_empty() {
            def.insert("description".into(), json!(s.description));
        }
        if !s.language.is_empty() {
            def.insert("scope".into(), json!(s.language.to_lowercase()));
        }
        o.insert(name, Value::Object(def));
    }
    serde_json::to_string_pretty(&Value::Object(o)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn placeholders() {
        let body = "fn ${1:name}(${2:arg}: ${3|i32,u64|}) {\n    $0${1}\n} // \\$1 ${TM_FILENAME:file} $UNKNOWN";
        let stops = tabstops(body, &none);
        assert_eq!(stops, vec![(1, "name".into(), vec![]), (2, "arg".into(), vec![]), (3, "i32".into(), vec!["i32".into(), "u64".into()])]);
        assert_eq!(expand(body, &BTreeMap::new(), &none), "fn name(arg: i32) {\n    name\n} // $1 file ");
        let mut vals = BTreeMap::new();
        vals.insert(1, "run".to_string());
        vals.insert(3, "u64".to_string());
        let vars = |n: &str| (n == "TM_FILENAME").then(|| "main.rs".to_string());
        assert_eq!(expand(body, &vals, &vars), "fn run(arg: u64) {\n    run\n} // $1 main.rs ");
        // nested defaults, a lone $ and a broken placeholder stay text
        assert_eq!(expand("${1:outer ${2:inner}} $ ${x", &BTreeMap::new(), &none), "outer inner $ ${x");
        assert_eq!(tabstops("${1:outer ${2:inner}}", &none).len(), 2);
        assert_eq!(expand("cost: \\$5 and }", &BTreeMap::new(), &none), "cost: $5 and }");
    }

    #[test]
    fn vscode_import_export() {
        let file = r#"{
            // a comment
            "For loop": { "prefix": ["for", "loop"], "body": ["for ${1:i} in 0..${2:n} {", "\t$0", "}"], "description": "A loop", },
            "Print": { "prefix": "pr", "body": "println!(\"{}\", $1);", "scope": "rust,toml" },
        }"#;
        let v = import(file, "rust").unwrap();
        assert_eq!(v.len(), 2);
        let f = v.iter().find(|s| s.title == "For loop").unwrap();
        assert_eq!(f.body, "for ${1:i} in 0..${2:n} {\n\t$0\n}");
        assert_eq!((f.prefix.as_str(), f.tags.clone(), f.language.as_str(), f.description.as_str()), ("for", vec!["loop".to_string()], "rust", "A loop"));
        let p = v.iter().find(|s| s.title == "Print").unwrap();
        assert_eq!(p.language, "rust");
        let out = export_vscode(&v);
        let back = import(&out, "").unwrap();
        assert_eq!(back.iter().find(|s| s.title == "For loop").unwrap().body, f.body);
        // ours round trip
        let mut s = f.clone();
        s.id = "x1".into();
        s.scope = "/home/me/p".into();
        let back = import(&export_ours(&[s.clone()]), "").unwrap();
        assert_eq!(back, vec![s]);
        assert_eq!(language_of_file("/x/rust.json"), "rust");
        assert_eq!(language_of_file("/x/all.code-snippets"), "");
    }

    #[test]
    fn search_and_scope() {
        let s = Snippet { title: "Axum handler".into(), language: "rust".into(), tags: vec!["web".into()], body: "async fn".into(), scope: "/p".into(), ..Default::default() };
        assert!(s.matches("axum WEB"));
        assert!(!s.matches("python"));
        assert!(s.in_scope("/p/") && !s.in_scope("/q"));
        assert_eq!(tags_from("#web, api  db"), vec!["web", "api", "db"]);
    }
}
