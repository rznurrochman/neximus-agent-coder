//! Requests, folders and collections, kept as Postman v2.1 JSON (so import and export are a copy), with a typed view
//! of one request (`Req`) for the editor. Our additions ride in fields Postman ignores: an `id` on every item, the
//! collection's `workspace`, `protocolProfileBehavior.timeoutMs`, scripts typed `text/x-neximus`.
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";
pub const SCRIPT_TYPE: &str = "text/x-neximus";
pub const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
pub const DEFAULT_WORKSPACE: &str = "My Workspace";

/// A row of a table (params, headers, form fields): disabled rows are kept but not sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Kv {
    pub key: String,
    pub value: String,
    pub enabled: bool,
    pub desc: String,
    /// a form-data file: `value` is its path
    pub file: bool,
}

impl Default for Kv {
    fn default() -> Kv {
        Kv { key: String::new(), value: String::new(), enabled: true, desc: String::new(), file: false }
    }
}

impl Kv {
    pub fn new(key: &str, value: &str) -> Kv {
        Kv { key: key.into(), value: value.into(), ..Default::default() }
    }
}

pub fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

pub fn kv_from(v: &Value) -> Vec<Kv> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter(|x| x.is_object())
                .map(|x| {
                    let file = x["type"].as_str() == Some("file");
                    let value = if file {
                        match &x["src"] {
                            Value::Array(a) => a.first().map(s).unwrap_or_default(),
                            other => s(other),
                        }
                    } else {
                        s(&x["value"])
                    };
                    Kv {
                        key: s(&x["key"]),
                        value,
                        enabled: !x["disabled"].as_bool().unwrap_or(false),
                        desc: match &x["description"] {
                            Value::Object(o) => o.get("content").map(s).unwrap_or_default(),
                            other => s(other),
                        },
                        file,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn kv_to(list: &[Kv]) -> Value {
    Value::Array(
        list.iter()
            .filter(|k| !k.key.is_empty() || !k.value.is_empty())
            .map(|k| {
                let mut o = Map::new();
                o.insert("key".into(), json!(k.key));
                if k.file {
                    o.insert("type".into(), json!("file"));
                    o.insert("src".into(), json!(k.value));
                } else {
                    o.insert("value".into(), json!(k.value));
                    o.insert("type".into(), json!("text"));
                }
                if !k.enabled {
                    o.insert("disabled".into(), json!(true));
                }
                if !k.desc.is_empty() {
                    o.insert("description".into(), json!(k.desc));
                }
                Value::Object(o)
            })
            .collect(),
    )
}

/// How a request proves who it is. `inherit` takes the auth of its folder, then of its collection.
#[derive(Clone, Debug, PartialEq)]
pub struct Auth {
    /// inherit, noauth, basic, bearer, apikey, oauth2
    pub kind: String,
    pub p: BTreeMap<String, String>,
}

impl Default for Auth {
    fn default() -> Auth {
        Auth { kind: "inherit".into(), p: BTreeMap::new() }
    }
}

pub const AUTH_KINDS: &[(&str, &str)] = &[
    ("inherit", "Inherit from parent"),
    ("noauth", "No auth"),
    ("basic", "Basic"),
    ("bearer", "Bearer token"),
    ("apikey", "API key"),
    ("oauth2", "OAuth 2.0"),
];

impl Auth {
    pub fn get(&self, k: &str) -> &str {
        self.p.get(k).map(|s| s.as_str()).unwrap_or("")
    }
    pub fn set(&mut self, k: &str, v: &str) {
        self.p.insert(k.to_string(), v.to_string());
    }
    pub fn from_json(v: &Value) -> Auth {
        let Some(kind) = v["type"].as_str() else { return Auth::default() };
        let mut p = BTreeMap::new();
        if let Some(list) = v[kind].as_array() {
            for x in list {
                p.insert(s(&x["key"]), s(&x["value"]));
            }
        } else if let Some(o) = v[kind].as_object() {
            // v2.0 wrote an object
            for (k, x) in o {
                p.insert(k.clone(), s(x));
            }
        }
        Auth { kind: kind.to_string(), p }
    }
    pub fn to_json(&self) -> Value {
        if self.kind == "inherit" {
            return Value::Null;
        }
        if self.kind == "noauth" {
            return json!({"type": "noauth"});
        }
        let list: Vec<Value> = self.p.iter().map(|(k, v)| json!({"key": k, "value": v, "type": "string"})).collect();
        json!({"type": self.kind, self.kind.clone(): list})
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    /// none, raw, urlencoded, formdata, file, graphql
    pub mode: String,
    pub raw: String,
    /// json, xml, text, html, javascript
    pub lang: String,
    pub urlencoded: Vec<Kv>,
    pub formdata: Vec<Kv>,
    pub file: String,
    pub gql_query: String,
    pub gql_vars: String,
}

impl Default for Body {
    fn default() -> Body {
        Body { mode: "none".into(), raw: String::new(), lang: "json".into(), urlencoded: vec![], formdata: vec![], file: String::new(), gql_query: String::new(), gql_vars: String::new() }
    }
}

pub const BODY_MODES: &[(&str, &str)] = &[("none", "None"), ("raw", "Raw"), ("urlencoded", "x-www-form-urlencoded"), ("formdata", "Form data (multipart)"), ("file", "Binary file"), ("graphql", "GraphQL")];
pub const RAW_LANGS: &[(&str, &str)] = &[("json", "JSON"), ("xml", "XML"), ("text", "Text"), ("html", "HTML"), ("javascript", "JavaScript")];

impl Body {
    pub fn from_json(v: &Value) -> Body {
        let mut b = Body::default();
        let Some(mode) = v["mode"].as_str() else { return b };
        b.mode = mode.to_string();
        b.raw = s(&v["raw"]);
        if let Some(l) = v["options"]["raw"]["language"].as_str() {
            b.lang = l.to_string();
        } else if mode == "raw" {
            b.lang = if b.raw.trim_start().starts_with(['{', '[']) { "json" } else { "text" }.into();
        }
        b.urlencoded = kv_from(&v["urlencoded"]);
        b.formdata = kv_from(&v["formdata"]);
        b.file = match &v["file"]["src"] {
            Value::Array(a) => a.first().map(s).unwrap_or_default(),
            other => s(other),
        };
        b.gql_query = s(&v["graphql"]["query"]);
        b.gql_vars = s(&v["graphql"]["variables"]);
        b
    }
    pub fn to_json(&self) -> Value {
        match self.mode.as_str() {
            "raw" => json!({"mode": "raw", "raw": self.raw, "options": {"raw": {"language": self.lang}}}),
            "urlencoded" => json!({"mode": "urlencoded", "urlencoded": kv_to(&self.urlencoded)}),
            "formdata" => json!({"mode": "formdata", "formdata": kv_to(&self.formdata)}),
            "file" => json!({"mode": "file", "file": {"src": self.file}}),
            "graphql" => json!({"mode": "graphql", "graphql": {"query": self.gql_query, "variables": self.gql_vars}}),
            _ => Value::Null,
        }
    }
    /// The Content-Type the body implies (unless the headers give one).
    pub fn content_type(&self) -> Option<&'static str> {
        match self.mode.as_str() {
            "raw" => Some(match self.lang.as_str() {
                "json" => "application/json",
                "xml" => "application/xml",
                "html" => "text/html",
                "javascript" => "application/javascript",
                _ => "text/plain",
            }),
            "urlencoded" => Some("application/x-www-form-urlencoded"),
            "graphql" => Some("application/json"),
            "file" => Some("application/octet-stream"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub timeout_ms: u64,
    pub follow: bool,
    pub verify: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { timeout_ms: 30_000, follow: true, verify: true }
    }
}

/// One request, as the editor sees it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Req {
    pub id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<Kv>,
    pub headers: Vec<Kv>,
    pub auth: Auth,
    pub body: Body,
    pub pre: String,
    pub test: String,
    pub settings: Settings,
    pub desc: String,
    /// saved responses (Postman "response" entries)
    pub examples: Vec<Value>,
}

/// The text of the scripts of an item: (pre-request, tests).
pub fn scripts(item: &Value) -> (String, String) {
    let mut pre = String::new();
    let mut test = String::new();
    for e in item["event"].as_array().into_iter().flatten() {
        let exec = match &e["script"]["exec"] {
            Value::Array(a) => a.iter().map(s).collect::<Vec<_>>().join("\n"),
            other => s(other),
        };
        match e["listen"].as_str() {
            Some("prerequest") => pre = exec,
            Some("test") => test = exec,
            _ => {}
        }
    }
    (pre, test)
}

pub fn events(pre: &str, test: &str) -> Value {
    let mut out = vec![];
    for (listen, text) in [("prerequest", pre), ("test", test)] {
        if !text.trim().is_empty() {
            out.push(json!({"listen": listen, "script": {"type": SCRIPT_TYPE, "exec": text.lines().collect::<Vec<_>>()}}));
        }
    }
    Value::Array(out)
}

/// The URL of a Postman url (a string, or an object with `raw`, or its parts).
pub fn url_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            if let Some(raw) = o.get("raw").and_then(|r| r.as_str()) {
                return raw.to_string();
            }
            let join = |v: Option<&Value>, sep: &str| match v {
                Some(Value::Array(a)) => a.iter().map(s).collect::<Vec<_>>().join(sep),
                Some(other) => s(other),
                None => String::new(),
            };
            let mut u = String::new();
            if let Some(p) = o.get("protocol") {
                u.push_str(&format!("{}://", s(p)));
            }
            u.push_str(&join(o.get("host"), "."));
            if let Some(p) = o.get("port") {
                u.push_str(&format!(":{}", s(p)));
            }
            let path = join(o.get("path"), "/");
            if !path.is_empty() {
                u.push('/');
                u.push_str(&path);
            }
            let q: Vec<String> = kv_from(o.get("query").unwrap_or(&Value::Null)).iter().filter(|k| k.enabled).map(|k| format!("{}={}", k.key, k.value)).collect();
            if !q.is_empty() {
                u.push('?');
                u.push_str(&q.join("&"));
            }
            u
        }
        _ => String::new(),
    }
}

/// The URL without its query, and the query pairs as typed (not decoded).
pub fn split_query(url: &str) -> (String, Vec<(String, String)>) {
    let (no_frag, _) = url.split_once('#').map(|(a, b)| (a, Some(b))).unwrap_or((url, None));
    match no_frag.split_once('?') {
        Some((base, q)) => {
            let pairs = q
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| match p.split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => (p.to_string(), String::new()),
                })
                .collect();
            (base.to_string(), pairs)
        }
        None => (no_frag.to_string(), vec![]),
    }
}

/// The params table after the URL was typed: the URL's pairs (keeping descriptions), then the disabled rows.
pub fn params_from_url(url: &str, old: &[Kv]) -> Vec<Kv> {
    let (_, pairs) = split_query(url);
    let mut out: Vec<Kv> = pairs
        .iter()
        .map(|(k, v)| {
            let desc = old.iter().find(|o| o.enabled && &o.key == k).map(|o| o.desc.clone()).unwrap_or_default();
            Kv { key: k.clone(), value: v.clone(), desc, ..Default::default() }
        })
        .collect();
    out.extend(old.iter().filter(|o| !o.enabled).cloned());
    out
}

/// The URL after the params table changed.
pub fn url_with_params(url: &str, params: &[Kv]) -> String {
    let (base, _) = split_query(url);
    let frag = url.split_once('#').map(|(_, f)| format!("#{f}")).unwrap_or_default();
    let q: Vec<String> = params.iter().filter(|p| p.enabled && !p.key.is_empty()).map(|p| if p.value.is_empty() && !p.key.contains('=') { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
    if q.is_empty() {
        format!("{base}{frag}")
    } else {
        format!("{base}?{}{frag}", q.join("&"))
    }
}

impl Req {
    pub fn new(name: &str) -> Req {
        Req { id: crate::agents::uuid(), name: name.to_string(), method: "GET".into(), ..Default::default() }
    }

    pub fn from_item(item: &Value) -> Req {
        let r = &item["request"];
        let (url, mut params) = match &r["url"] {
            Value::Object(o) => (url_text(&r["url"]), kv_from(o.get("query").unwrap_or(&Value::Null))),
            other => (url_text(other), vec![]),
        };
        if params.is_empty() {
            params = params_from_url(&url, &[]);
        }
        let (pre, test) = scripts(item);
        let ppb = &item["protocolProfileBehavior"];
        let method = match r {
            Value::String(_) => "GET".to_string(),
            _ => r["method"].as_str().unwrap_or("GET").to_uppercase(),
        };
        Req {
            id: s(&item["id"]),
            name: s(&item["name"]),
            method,
            url,
            params,
            headers: match &r["header"] {
                Value::String(h) => h.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| Kv::new(k.trim(), v.trim())).collect(),
                other => kv_from(other),
            },
            auth: Auth::from_json(&r["auth"]),
            body: Body::from_json(&r["body"]),
            pre,
            test,
            settings: Settings {
                timeout_ms: ppb["timeoutMs"].as_u64().unwrap_or(30_000),
                follow: ppb["followRedirects"].as_bool().unwrap_or(true),
                verify: ppb["strictSSL"].as_bool().unwrap_or(true),
            },
            desc: match &r["description"] {
                Value::Object(o) => o.get("content").map(s).unwrap_or_default(),
                other => s(other),
            },
            examples: item["response"].as_array().cloned().unwrap_or_default(),
        }
    }

    pub fn to_item(&self) -> Value {
        let (base, _) = split_query(&self.url);
        let mut url = Map::new();
        url.insert("raw".into(), json!(self.url));
        if let Ok(u) = url_parts(&base) {
            for (k, v) in u {
                url.insert(k, v);
            }
        }
        if !self.params.is_empty() {
            url.insert("query".into(), kv_to(&self.params));
        }
        let mut request = Map::new();
        request.insert("method".into(), json!(self.method));
        request.insert("header".into(), kv_to(&self.headers));
        let body = self.body.to_json();
        if !body.is_null() {
            request.insert("body".into(), body);
        }
        request.insert("url".into(), Value::Object(url));
        let auth = self.auth.to_json();
        if !auth.is_null() {
            request.insert("auth".into(), auth);
        }
        if !self.desc.is_empty() {
            request.insert("description".into(), json!(self.desc));
        }
        let mut item = Map::new();
        item.insert("id".into(), json!(self.id));
        item.insert("name".into(), json!(self.name));
        let ev = events(&self.pre, &self.test);
        if ev.as_array().is_some_and(|a| !a.is_empty()) {
            item.insert("event".into(), ev);
        }
        let d = Settings::default();
        if self.settings != d {
            item.insert("protocolProfileBehavior".into(), json!({"followRedirects": self.settings.follow, "strictSSL": self.settings.verify, "timeoutMs": self.settings.timeout_ms}));
        }
        item.insert("request".into(), Value::Object(request));
        item.insert("response".into(), Value::Array(self.examples.clone()));
        Value::Object(item)
    }
}

/// protocol / host / port / path of a URL for Postman's url object (best effort; {{vars}} stay as they are).
fn url_parts(base: &str) -> Result<Vec<(String, Value)>, ()> {
    let mut out = vec![];
    let rest = match base.split_once("://") {
        Some((p, r)) => {
            out.push(("protocol".into(), json!(p)));
            r
        }
        None => base,
    };
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    if auth.is_empty() {
        return Err(());
    }
    let (host, port) = match auth.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h, Some(p)),
        _ => (auth, None),
    };
    out.push(("host".into(), json!(host.split('.').collect::<Vec<_>>())));
    if let Some(p) = port {
        out.push(("port".into(), json!(p)));
    }
    if !path.is_empty() {
        out.push(("path".into(), json!(path.split('/').collect::<Vec<_>>())));
    }
    Ok(out)
}

// ---------- the tree of a collection ----------

pub fn is_folder(item: &Value) -> bool {
    item.get("item").is_some_and(|v| v.is_array()) && item.get("request").is_none()
}

/// Gives every item an id (Postman exports often have none).
pub fn ensure_ids(items: &mut Value) {
    if let Some(a) = items.as_array_mut() {
        for it in a {
            if it["id"].as_str().is_none_or(|s| s.is_empty()) {
                it["id"] = json!(crate::agents::uuid());
            }
            if let Some(sub) = it.get_mut("item") {
                ensure_ids(sub);
            }
        }
    }
}

/// The indexes leading to an item.
pub fn find_path(items: &Value, id: &str) -> Option<Vec<usize>> {
    for (i, it) in items.as_array()?.iter().enumerate() {
        if it["id"].as_str() == Some(id) {
            return Some(vec![i]);
        }
        if let Some(sub) = it.get("item") {
            if let Some(mut p) = find_path(sub, id) {
                p.insert(0, i);
                return Some(p);
            }
        }
    }
    None
}

pub fn get<'a>(items: &'a Value, path: &[usize]) -> Option<&'a Value> {
    let mut cur = items.as_array()?.get(path[0])?;
    for &i in &path[1..] {
        cur = cur["item"].as_array()?.get(i)?;
    }
    Some(cur)
}

pub fn get_mut<'a>(items: &'a mut Value, path: &[usize]) -> Option<&'a mut Value> {
    let mut cur = items.as_array_mut()?.get_mut(path[0])?;
    for &i in &path[1..] {
        cur = cur.get_mut("item")?.as_array_mut()?.get_mut(i)?;
    }
    Some(cur)
}

pub fn find<'a>(items: &'a Value, id: &str) -> Option<&'a Value> {
    get(items, &find_path(items, id)?)
}

pub fn find_mut<'a>(items: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    let p = find_path(items, id)?;
    get_mut(items, &p)
}

/// Takes an item out of the tree.
pub fn remove(items: &mut Value, id: &str) -> Option<Value> {
    let p = find_path(items, id)?;
    let (last, parent) = p.split_last()?;
    let list = if parent.is_empty() { items.as_array_mut()? } else { get_mut(items, parent)?.get_mut("item")?.as_array_mut()? };
    Some(list.remove(*last))
}

/// Puts an item into a folder (`parent` None: the top of the collection) at `index` (None: at the end).
pub fn insert(items: &mut Value, parent: Option<&str>, index: Option<usize>, item: Value) -> bool {
    let list = match parent {
        None => items.as_array_mut(),
        Some(pid) => match find_mut(items, pid) {
            Some(f) => {
                if !f["item"].is_array() {
                    f["item"] = json!([]);
                }
                f["item"].as_array_mut()
            }
            None => None,
        },
    };
    let Some(list) = list else { return false };
    let at = index.unwrap_or(list.len()).min(list.len());
    list.insert(at, item);
    true
}

/// Whether `id` is `ancestor` or inside it.
pub fn is_within(items: &Value, ancestor: &str, id: &str) -> bool {
    match find(items, ancestor) {
        Some(a) => a["id"].as_str() == Some(id) || a.get("item").is_some_and(|sub| find_path(sub, id).is_some()),
        None => false,
    }
}

/// The folders from the top of the collection down to the item (the item excluded).
pub fn ancestors<'a>(items: &'a Value, id: &str) -> Vec<&'a Value> {
    let Some(p) = find_path(items, id) else { return vec![] };
    (1..p.len()).filter_map(|n| get(items, &p[..n])).collect()
}

/// The auth a request really uses: its own, else the nearest folder's, else the collection's.
pub fn effective_auth(col: &Value, id: &str, own: &Auth) -> Auth {
    if own.kind != "inherit" {
        return own.clone();
    }
    for f in ancestors(&col["item"], id).into_iter().rev() {
        let a = Auth::from_json(&f["auth"]);
        if a.kind != "inherit" {
            return a;
        }
    }
    let a = Auth::from_json(&col["auth"]);
    if a.kind == "inherit" {
        Auth { kind: "noauth".into(), p: BTreeMap::new() }
    } else {
        a
    }
}

/// The scripts that run around a request, outermost first: the collection's, the folders', then its own.
pub fn script_chain(col: &Value, id: &str) -> Vec<(String, String)> {
    let mut out = vec![scripts(col)];
    for f in ancestors(&col["item"], id) {
        out.push(scripts(f));
    }
    out.into_iter().filter(|(p, t)| !p.trim().is_empty() || !t.trim().is_empty()).collect()
}

/// The requests of a collection or a folder, in order (depth first).
pub fn requests_in(items: &Value) -> Vec<Value> {
    let mut out = vec![];
    for it in items.as_array().into_iter().flatten() {
        if is_folder(it) {
            out.extend(requests_in(&it["item"]));
        } else if it.get("request").is_some() {
            out.push(it.clone());
        }
    }
    out
}

/// Every request id of the tree with its path of names, for pickers: ("Folder / Name", id).
pub fn request_labels(items: &Value, prefix: &str, out: &mut Vec<(String, String)>) {
    for it in items.as_array().into_iter().flatten() {
        let name = s(&it["name"]);
        if is_folder(it) {
            request_labels(&it["item"], &format!("{prefix}{name} / "), out);
        } else {
            out.push((format!("{prefix}{name}"), s(&it["id"])));
        }
    }
}

/// A copy of an item with new ids (for Duplicate).
pub fn renew_ids(item: &mut Value) {
    item["id"] = json!(crate::agents::uuid());
    if let Some(a) = item.get_mut("item").and_then(|v| v.as_array_mut()) {
        for it in a {
            renew_ids(it);
        }
    }
}

pub fn new_collection(name: &str, workspace: &str) -> Value {
    let id = crate::agents::uuid();
    json!({"id": id, "workspace": workspace, "info": {"_postman_id": id, "name": name, "schema": SCHEMA}, "item": [], "variable": []})
}

pub fn new_folder(name: &str) -> Value {
    json!({"id": crate::agents::uuid(), "name": name, "item": []})
}

pub fn collection_name(col: &Value) -> String {
    s(&col["info"]["name"])
}

/// A collection as Postman exports it (our own fields removed).
pub fn export_collection(col: &Value) -> Value {
    let mut c = col.clone();
    if let Some(o) = c.as_object_mut() {
        o.remove("workspace");
        o.remove("id");
    }
    c["info"]["schema"] = json!(SCHEMA);
    if c["info"]["_postman_id"].is_null() {
        c["info"]["_postman_id"] = col["id"].clone();
    }
    c
}

// ---------- environments ----------

/// A variable of an environment (or of the globals). Secret values are kept encrypted in the store.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Var {
    pub key: String,
    pub initial: String,
    pub current: String,
    pub enabled: bool,
    pub secret: bool,
}

pub const GLOBALS_ID: &str = "globals";

pub fn vars_from(env: &Value, open: &dyn Fn(&str) -> String) -> Vec<Var> {
    env["values"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| {
            let secret = x["type"].as_str() == Some("secret");
            let dec = |v: &Value| {
                let t = s(v);
                if secret && t.starts_with("nx1:") {
                    open(&t)
                } else {
                    t
                }
            };
            let initial = dec(&x["value"]);
            let current = if x.get("current").is_some() { dec(&x["current"]) } else { initial.clone() };
            Var { key: s(&x["key"]), initial, current, enabled: x["enabled"].as_bool().unwrap_or(true), secret }
        })
        .collect()
}

pub fn vars_to(vars: &[Var], seal: &dyn Fn(&str) -> String) -> Value {
    Value::Array(
        vars.iter()
            .filter(|v| !v.key.is_empty())
            .map(|v| {
                let enc = |t: &str| if v.secret && !t.is_empty() { seal(t) } else { t.to_string() };
                json!({"key": v.key, "value": enc(&v.initial), "current": enc(&v.current), "enabled": v.enabled, "type": if v.secret { "secret" } else { "default" }})
            })
            .collect(),
    )
}

pub fn new_environment(name: &str) -> Value {
    json!({"id": crate::agents::uuid(), "name": name, "values": [], "_postman_variable_scope": "environment", "cookies": []})
}

/// An environment as Postman exports it: the current values are not shared, secrets are left empty.
pub fn export_environment(env: &Value, open: &dyn Fn(&str) -> String) -> Value {
    let vars = vars_from(env, open);
    let values: Vec<Value> = vars.iter().map(|v| json!({"key": v.key, "value": if v.secret { String::new() } else { v.initial.clone() }, "type": if v.secret { "secret" } else { "default" }, "enabled": v.enabled})).collect();
    json!({"id": env["id"], "name": env["name"], "values": values, "_postman_variable_scope": "environment"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_follow_the_url() {
        let old = vec![Kv { key: "off".into(), value: "1".into(), enabled: false, ..Default::default() }, Kv { key: "a".into(), value: "x".into(), desc: "the a".into(), ..Default::default() }];
        let p = params_from_url("http://h/p?a=1&b={{v}}#top", &old);
        assert_eq!(p.iter().map(|k| (k.key.as_str(), k.value.as_str(), k.enabled)).collect::<Vec<_>>(), [("a", "1", true), ("b", "{{v}}", true), ("off", "1", false)]);
        assert_eq!(p[0].desc, "the a");
        assert_eq!(url_with_params("http://h/p?a=1#top", &p), "http://h/p?a=1&b={{v}}#top");
        assert_eq!(url_with_params("http://h/p?a=1", &[]), "http://h/p");
    }

    #[test]
    fn request_round_trip() {
        let mut r = Req::new("Get user");
        r.method = "POST".into();
        r.url = "https://{{host}}/users/1?verbose=true".into();
        r.params = params_from_url(&r.url, &[]);
        r.headers = vec![Kv::new("X-A", "1"), Kv { key: "X-Off".into(), value: "2".into(), enabled: false, ..Default::default() }];
        r.auth = Auth { kind: "bearer".into(), p: [("token".to_string(), "{{tok}}".to_string())].into() };
        r.body = Body { mode: "raw".into(), raw: "{\"a\":1}".into(), ..Default::default() };
        r.pre = "set var x = 1".into();
        r.test = "assert status == 200\nassert time < 500".into();
        r.settings.timeout_ms = 5000;
        let item = r.to_item();
        assert_eq!(item["request"]["url"]["host"], json!(["{{host}}"]));
        assert_eq!(item["request"]["url"]["path"], json!(["users", "1"]));
        let back = Req::from_item(&item);
        assert_eq!(back, r);
    }

    #[test]
    fn tree_moves_and_inheritance() {
        let mut col = new_collection("C", DEFAULT_WORKSPACE);
        col["auth"] = Auth { kind: "bearer".into(), p: [("token".to_string(), "T".to_string())].into() }.to_json();
        let mut f = new_folder("F");
        let fid = s(&f["id"]);
        f["auth"] = json!({"type": "basic", "basic": [{"key": "username", "value": "u"}]});
        let r1 = Req::new("one").to_item();
        let r2 = Req::new("two").to_item();
        let (id1, id2) = (s(&r1["id"]), s(&r2["id"]));
        insert(&mut col["item"], None, None, f);
        insert(&mut col["item"], Some(&fid), None, r1);
        insert(&mut col["item"], None, None, r2);
        assert_eq!(find_path(&col["item"], &id1), Some(vec![0, 0]));
        assert_eq!(effective_auth(&col, &id1, &Auth::default()).kind, "basic");
        assert_eq!(effective_auth(&col, &id2, &Auth::default()).kind, "bearer");
        let moved = remove(&mut col["item"], &id2).unwrap();
        insert(&mut col["item"], Some(&fid), Some(0), moved);
        assert_eq!(find_path(&col["item"], &id2), Some(vec![0, 0]));
        assert!(is_within(&col["item"], &fid, &id1));
        assert_eq!(requests_in(&col["item"]).len(), 2);
    }

    #[test]
    fn env_secrets_are_sealed() {
        let vars = vec![Var { key: "token".into(), initial: "a".into(), current: "b".into(), enabled: true, secret: true }, Var { key: "host".into(), initial: "h".into(), current: "h".into(), enabled: true, secret: false }];
        let seal = |t: &str| format!("nx1:{t}");
        let open = |t: &str| t.trim_start_matches("nx1:").to_string();
        let doc = json!({"values": vars_to(&vars, &seal)});
        assert_eq!(doc["values"][0]["value"], "nx1:a");
        assert_eq!(vars_from(&doc, &open), vars);
        assert_eq!(export_environment(&doc, &open)["values"][0]["value"], "");
    }
}
