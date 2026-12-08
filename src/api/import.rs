//! Imports: Postman v2.0 / v2.1 collections and environments, Insomnia v4 exports, OpenAPI 3 (JSON or YAML) and a
//! pasted curl command. All become Postman v2.1 JSON, the shape the store keeps.
use super::model::{self, Auth, Body, Kv, Req};
use serde_json::{json, Value};

#[derive(Debug, Default)]
pub struct Imported {
    pub collections: Vec<Value>,
    pub environments: Vec<Value>,
    /// what kind of file it was
    pub kind: String,
}

/// Recognizes the text and imports it.
pub fn import_text(text: &str, workspace: &str) -> Result<Imported, String> {
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.starts_with("curl ") || t.starts_with("curl.exe ") || t == "curl" {
        let req = curl(t)?;
        let mut col = model::new_collection("Imported from curl", workspace);
        model::insert(&mut col["item"], None, None, req.to_item());
        return Ok(Imported { collections: vec![col], kind: "curl".into(), ..Default::default() });
    }
    let v: Value = match serde_json::from_str(t) {
        Ok(v) => v,
        Err(_) => super::yaml::parse(t).map_err(|e| format!("Neither JSON nor YAML: {e}"))?,
    };
    if v.get("openapi").is_some() || v.get("swagger").is_some() {
        if v.get("swagger").is_some() {
            return Err("Swagger 2 is not supported: convert it to OpenAPI 3 first.".into());
        }
        return Ok(Imported { collections: vec![openapi(&v, workspace)?], kind: "OpenAPI".into(), ..Default::default() });
    }
    if v["_type"] == "export" || v.get("__export_format").is_some() {
        return insomnia(&v, workspace);
    }
    if v.get("info").is_some() && v.get("item").is_some() {
        return Ok(Imported { collections: vec![postman_collection(&v, workspace)], kind: "Postman collection".into(), ..Default::default() });
    }
    if v.get("values").is_some() && v.get("name").is_some() {
        return Ok(Imported { environments: vec![postman_environment(&v)], kind: "Postman environment".into(), ..Default::default() });
    }
    // a Postman dump of several collections / environments
    if let (Some(cs), es) = (v["collections"].as_array(), v["environments"].as_array()) {
        let mut out = Imported { kind: "Postman data dump".into(), ..Default::default() };
        for c in cs {
            out.collections.push(postman_collection(c, workspace));
        }
        for e in es.into_iter().flatten() {
            out.environments.push(postman_environment(e));
        }
        return Ok(out);
    }
    Err("This is not a Postman, Insomnia or OpenAPI file, nor a curl command.".into())
}

/// Postman scripts in JavaScript become NxScript where possible.
fn convert_events(item: &mut Value) {
    if let Some(evs) = item.get_mut("event").and_then(|e| e.as_array_mut()) {
        for e in evs {
            let ty = e["script"]["type"].as_str().unwrap_or("text/javascript").to_string();
            if ty != model::SCRIPT_TYPE {
                let exec = match &e["script"]["exec"] {
                    Value::Array(a) => a.iter().map(model::s).collect::<Vec<_>>().join("\n"),
                    other => model::s(other),
                };
                let nx = super::script::from_postman_js(&exec);
                e["script"] = json!({"type": model::SCRIPT_TYPE, "exec": nx.lines().collect::<Vec<_>>()});
            }
        }
    }
    if let Some(items) = item.get_mut("item").and_then(|i| i.as_array_mut()) {
        for it in items {
            convert_events(it);
        }
    }
}

pub fn postman_collection(v: &Value, workspace: &str) -> Value {
    let mut c = v.clone();
    let id = crate::agents::uuid();
    c["id"] = json!(id);
    c["workspace"] = json!(workspace);
    if c["info"]["name"].is_null() {
        c["info"]["name"] = json!("Imported collection");
    }
    c["info"]["schema"] = json!(model::SCHEMA);
    if c["item"].is_null() {
        c["item"] = json!([]);
    }
    model::ensure_ids(&mut c["item"]);
    // v2.0 wrote urls as text and auth as objects: rewrite every request through the typed model
    normalize_items(&mut c["item"]);
    convert_events(&mut c);
    c
}

fn normalize_items(items: &mut Value) {
    if let Some(a) = items.as_array_mut() {
        for it in a {
            if model::is_folder(it) {
                if !it["auth"].is_null() {
                    it["auth"] = Auth::from_json(&it["auth"]).to_json();
                }
                normalize_items(&mut it["item"]);
            } else if it.get("request").is_some() {
                let events = it.get("event").cloned();
                let r = Req::from_item(it);
                let mut n = r.to_item();
                if let Some(e) = events {
                    n["event"] = e;
                }
                *it = n;
            }
        }
    }
}

pub fn postman_environment(v: &Value) -> Value {
    let mut e = model::new_environment(v["name"].as_str().unwrap_or("Imported environment"));
    let values: Vec<Value> = v["values"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| json!({"key": x["key"], "value": model::s(&x["value"]), "current": model::s(&x["value"]), "enabled": x["enabled"].as_bool().unwrap_or(true), "type": if x["type"] == "secret" { "secret" } else { "default" }}))
        .collect();
    e["values"] = Value::Array(values);
    e
}

// ---------- Insomnia ----------

fn insomnia_vars(s: &str) -> String {
    // {{ _.name }} → {{name}}
    let re = regex::Regex::new(r"\{\{\s*_\.([\w.-]+)\s*\}\}").unwrap();
    re.replace_all(s, "{{$1}}").into_owned()
}

fn insomnia(v: &Value, workspace: &str) -> Result<Imported, String> {
    let res = v["resources"].as_array().ok_or("No resources in the Insomnia export.")?;
    let mut out = Imported { kind: "Insomnia export".into(), ..Default::default() };
    let children = |parent: &str| res.iter().filter(move |r| r["parentId"].as_str() == Some(parent)).collect::<Vec<_>>();
    fn build(res: &[Value], parent: &str) -> Vec<Value> {
        let mut kids: Vec<&Value> = res.iter().filter(|r| r["parentId"].as_str() == Some(parent)).collect();
        kids.sort_by(|a, b| a["metaSortKey"].as_f64().unwrap_or(0.0).partial_cmp(&b["metaSortKey"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
        let mut items = vec![];
        for r in kids {
            match r["_type"].as_str() {
                Some("request_group") => {
                    let mut f = model::new_folder(r["name"].as_str().unwrap_or("Folder"));
                    f["item"] = Value::Array(build(res, r["_id"].as_str().unwrap_or("")));
                    items.push(f);
                }
                Some("request") => items.push(insomnia_request(r).to_item()),
                _ => {}
            }
        }
        items
    }
    for ws in res.iter().filter(|r| r["_type"] == "workspace") {
        let wid = ws["_id"].as_str().unwrap_or("");
        let mut col = model::new_collection(ws["name"].as_str().unwrap_or("Insomnia"), workspace);
        col["item"] = Value::Array(build(res, wid));
        // base environment → collection variables; sub environments → environments
        for env in children(wid).into_iter().filter(|r| r["_type"] == "environment") {
            if let Some(o) = env["data"].as_object() {
                col["variable"] = Value::Array(o.iter().map(|(k, x)| json!({"key": k, "value": model::s(x)})).collect());
            }
            for sub in children(env["_id"].as_str().unwrap_or("")).into_iter().filter(|r| r["_type"] == "environment") {
                let mut e = model::new_environment(sub["name"].as_str().unwrap_or("Environment"));
                e["values"] = Value::Array(sub["data"].as_object().into_iter().flatten().map(|(k, x)| json!({"key": k, "value": model::s(x), "current": model::s(x), "enabled": true, "type": "default"})).collect());
                out.environments.push(e);
            }
        }
        out.collections.push(col);
    }
    if out.collections.is_empty() {
        return Err("The Insomnia export has no workspace.".into());
    }
    Ok(out)
}

fn insomnia_request(r: &Value) -> Req {
    let mut q = Req::new(r["name"].as_str().unwrap_or("Request"));
    q.method = r["method"].as_str().unwrap_or("GET").to_uppercase();
    q.url = insomnia_vars(r["url"].as_str().unwrap_or(""));
    let mut params = model::params_from_url(&q.url, &[]);
    for p in r["parameters"].as_array().into_iter().flatten() {
        params.push(Kv { key: insomnia_vars(&model::s(&p["name"])), value: insomnia_vars(&model::s(&p["value"])), enabled: !p["disabled"].as_bool().unwrap_or(false), ..Default::default() });
    }
    q.url = model::url_with_params(&q.url, &params);
    q.params = params;
    q.headers = r["headers"].as_array().into_iter().flatten().map(|h| Kv { key: insomnia_vars(&model::s(&h["name"])), value: insomnia_vars(&model::s(&h["value"])), enabled: !h["disabled"].as_bool().unwrap_or(false), ..Default::default() }).collect();
    let b = &r["body"];
    let mime = b["mimeType"].as_str().unwrap_or("");
    q.body = match mime {
        "" if b["text"].is_null() => Body::default(),
        "application/x-www-form-urlencoded" => Body { mode: "urlencoded".into(), urlencoded: insomnia_params(&b["params"]), ..Default::default() },
        "multipart/form-data" => Body { mode: "formdata".into(), formdata: insomnia_params(&b["params"]), ..Default::default() },
        "application/graphql" => {
            let g: Value = serde_json::from_str(b["text"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
            Body { mode: "graphql".into(), gql_query: model::s(&g["query"]), gql_vars: if g["variables"].is_null() { String::new() } else { serde_json::to_string_pretty(&g["variables"]).unwrap_or_default() }, ..Default::default() }
        }
        "application/octet-stream" => Body { mode: "file".into(), file: model::s(&b["fileName"]), ..Default::default() },
        m => Body {
            mode: "raw".into(),
            raw: insomnia_vars(b["text"].as_str().unwrap_or("")),
            lang: if m.contains("json") { "json" } else if m.contains("xml") { "xml" } else if m.contains("html") { "html" } else { "text" }.into(),
            ..Default::default()
        },
    };
    let a = &r["authentication"];
    q.auth = match a["type"].as_str() {
        Some("basic") => Auth { kind: "basic".into(), p: [("username".to_string(), insomnia_vars(&model::s(&a["username"]))), ("password".to_string(), insomnia_vars(&model::s(&a["password"])))].into() },
        Some("bearer") => Auth { kind: "bearer".into(), p: [("token".to_string(), insomnia_vars(&model::s(&a["token"])))].into() },
        Some("apikey") => Auth { kind: "apikey".into(), p: [("key".to_string(), model::s(&a["key"])), ("value".to_string(), insomnia_vars(&model::s(&a["value"]))), ("in".to_string(), if a["addTo"] == "queryParams" { "query".to_string() } else { "header".to_string() })].into() },
        Some("oauth2") => {
            let mut x = Auth { kind: "oauth2".into(), ..Default::default() };
            x.set("grant_type", if a["grantType"] == "authorization_code" { "authorization_code_with_pkce" } else { "client_credentials" });
            x.set("accessTokenUrl", &insomnia_vars(&model::s(&a["accessTokenUrl"])));
            x.set("authUrl", &insomnia_vars(&model::s(&a["authorizationUrl"])));
            x.set("clientId", &insomnia_vars(&model::s(&a["clientId"])));
            x.set("clientSecret", &insomnia_vars(&model::s(&a["clientSecret"])));
            x.set("scope", &model::s(&a["scope"]));
            x.set("redirect_uri", &model::s(&a["redirectUrl"]));
            x
        }
        _ => Auth::default(),
    };
    q
}

fn insomnia_params(v: &Value) -> Vec<Kv> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let file = p["type"] == "file";
            Kv { key: model::s(&p["name"]), value: if file { model::s(&p["fileName"]) } else { insomnia_vars(&model::s(&p["value"])) }, enabled: !p["disabled"].as_bool().unwrap_or(false), file, ..Default::default() }
        })
        .collect()
}

// ---------- OpenAPI 3 ----------

fn resolve_ref<'a>(root: &'a Value, v: &'a Value) -> &'a Value {
    let mut cur = v;
    for _ in 0..16 {
        let Some(r) = cur["$ref"].as_str() else { return cur };
        let Some(path) = r.strip_prefix("#/") else { return cur };
        let mut t = root;
        for part in path.split('/') {
            t = &t[part.replace("~1", "/").replace("~0", "~")];
        }
        cur = t;
    }
    cur
}

/// An example value for a schema (its example / default / first enum, else a value of its type).
pub fn example(root: &Value, schema: &Value, depth: usize) -> Value {
    let s = resolve_ref(root, schema);
    if depth > 8 {
        return Value::Null;
    }
    if let Some(e) = s.get("example") {
        return e.clone();
    }
    if let Some(e) = s.get("default") {
        return e.clone();
    }
    if let Some(e) = s["enum"].as_array().and_then(|a| a.first()) {
        return e.clone();
    }
    for k in ["allOf", "oneOf", "anyOf"] {
        if let Some(list) = s[k].as_array() {
            if k == "allOf" {
                let mut m = serde_json::Map::new();
                for x in list {
                    if let Value::Object(o) = example(root, x, depth + 1) {
                        m.extend(o);
                    }
                }
                return Value::Object(m);
            }
            if let Some(first) = list.first() {
                return example(root, first, depth + 1);
            }
        }
    }
    match s["type"].as_str().unwrap_or(if s.get("properties").is_some() { "object" } else { "" }) {
        "object" => Value::Object(s["properties"].as_object().into_iter().flatten().map(|(k, x)| (k.clone(), example(root, x, depth + 1))).collect()),
        "array" => json!([example(root, &s["items"], depth + 1)]),
        "integer" => json!(0),
        "number" => json!(0.0),
        "boolean" => json!(true),
        "string" => json!(match s["format"].as_str() {
            Some("date-time") => "2024-01-01T00:00:00Z",
            Some("date") => "2024-01-01",
            Some("email") => "user@example.com",
            Some("uuid") => "00000000-0000-0000-0000-000000000000",
            Some("uri") | Some("url") => "https://example.com",
            _ => "string",
        }),
        _ => Value::Null,
    }
}

pub fn openapi(v: &Value, workspace: &str) -> Result<Value, String> {
    let title = v["info"]["title"].as_str().unwrap_or("OpenAPI");
    let mut col = model::new_collection(title, workspace);
    let mut server = v["servers"][0]["url"].as_str().unwrap_or("http://localhost").trim_end_matches('/').to_string();
    for (k, var) in v["servers"][0]["variables"].as_object().into_iter().flatten() {
        server = server.replace(&format!("{{{k}}}"), &model::s(&var["default"]));
    }
    col["variable"] = json!([{"key": "baseUrl", "value": server}]);
    if let Some(d) = v["info"]["description"].as_str() {
        col["info"]["description"] = json!(d);
    }
    // auth from the first security scheme
    if let Some((_, scheme)) = v["components"]["securitySchemes"].as_object().and_then(|o| o.iter().next()) {
        let scheme = resolve_ref(v, scheme);
        let auth = match (scheme["type"].as_str(), scheme["scheme"].as_str()) {
            (Some("http"), Some("bearer")) => Some(Auth { kind: "bearer".into(), p: [("token".to_string(), "{{token}}".to_string())].into() }),
            (Some("http"), Some("basic")) => Some(Auth { kind: "basic".into(), p: [("username".to_string(), "{{username}}".to_string()), ("password".to_string(), "{{password}}".to_string())].into() }),
            (Some("apiKey"), _) => Some(Auth { kind: "apikey".into(), p: [("key".to_string(), model::s(&scheme["name"])), ("value".to_string(), "{{apiKey}}".to_string()), ("in".to_string(), if scheme["in"] == "query" { "query".to_string() } else { "header".to_string() })].into() }),
            (Some("oauth2"), _) => {
                let mut a = Auth { kind: "oauth2".into(), ..Default::default() };
                let flows = &scheme["flows"];
                if let Some(f) = flows.get("clientCredentials") {
                    a.set("grant_type", "client_credentials");
                    a.set("accessTokenUrl", &model::s(&f["tokenUrl"]));
                } else if let Some(f) = flows.get("authorizationCode") {
                    a.set("grant_type", "authorization_code_with_pkce");
                    a.set("authUrl", &model::s(&f["authorizationUrl"]));
                    a.set("accessTokenUrl", &model::s(&f["tokenUrl"]));
                }
                a.set("clientId", "{{clientId}}");
                Some(a)
            }
            _ => None,
        };
        if let Some(a) = auth {
            col["auth"] = a.to_json();
        }
    }
    let mut folders: Vec<(String, Value)> = vec![];
    let mut loose: Vec<Value> = vec![];
    for (path, ops) in v["paths"].as_object().into_iter().flatten() {
        let ops = resolve_ref(v, ops);
        let shared: Vec<Value> = ops["parameters"].as_array().cloned().unwrap_or_default();
        for method in ["get", "post", "put", "patch", "delete", "head", "options"] {
            let Some(op) = ops.get(method) else { continue };
            let name = op["summary"].as_str().or(op["operationId"].as_str()).map(String::from).unwrap_or_else(|| format!("{} {path}", method.to_uppercase()));
            let mut r = Req::new(&name);
            r.method = method.to_uppercase();
            // /pets/{id} → /pets/{{id}}
            let re = regex::Regex::new(r"\{([^}/]+)\}").unwrap();
            let p = re.replace_all(path, "{{$1}}").into_owned();
            let mut params = vec![];
            for prm in shared.iter().chain(op["parameters"].as_array().into_iter().flatten()) {
                let prm = resolve_ref(v, prm);
                let pname = model::s(&prm["name"]);
                let ex = prm.get("example").cloned().unwrap_or_else(|| example(v, &prm["schema"], 0));
                let val = if ex.is_null() { String::new() } else { super::script::text(&ex) };
                match prm["in"].as_str() {
                    Some("query") => params.push(Kv { key: pname, enabled: prm["required"].as_bool().unwrap_or(false) || !val.is_empty(), value: val, desc: model::s(&prm["description"]), ..Default::default() }),
                    Some("header") => r.headers.push(Kv { key: pname, value: val, desc: model::s(&prm["description"]), ..Default::default() }),
                    _ => {}
                }
            }
            r.url = model::url_with_params(&format!("{{{{baseUrl}}}}{p}"), &params);
            r.params = params;
            r.desc = op["description"].as_str().unwrap_or("").to_string();
            let content = &resolve_ref(v, &op["requestBody"])["content"];
            if let Some(c) = content.get("application/json").or_else(|| content.as_object().and_then(|o| o.iter().find(|(k, _)| k.contains("json")).map(|(_, x)| x))) {
                let ex = c.get("example").cloned().unwrap_or_else(|| example(v, &c["schema"], 0));
                r.body = Body { mode: "raw".into(), raw: serde_json::to_string_pretty(&ex).unwrap_or_default(), lang: "json".into(), ..Default::default() };
            } else if let Some(c) = content.get("application/x-www-form-urlencoded").or(content.get("multipart/form-data")) {
                let form = content.get("multipart/form-data").is_some();
                let s = resolve_ref(v, &c["schema"]);
                let fields: Vec<Kv> = s["properties"].as_object().into_iter().flatten().map(|(k, x)| Kv { key: k.clone(), value: super::script::text(&example(v, x, 0)), file: x["format"] == "binary", ..Default::default() }).collect();
                r.body = if form { Body { mode: "formdata".into(), formdata: fields, ..Default::default() } } else { Body { mode: "urlencoded".into(), urlencoded: fields, ..Default::default() } };
            } else if let Some((ct, c)) = content.as_object().and_then(|o| o.iter().next()) {
                r.body = Body { mode: "raw".into(), raw: c.get("example").map(super::script::text).unwrap_or_default(), lang: if ct.contains("xml") { "xml" } else { "text" }.into(), ..Default::default() };
            }
            if !matches!(r.body.mode.as_str(), "none" | "formdata") {
                if let Some(ct) = content.as_object().and_then(|o| o.keys().next()) {
                    r.headers.push(Kv::new("Content-Type", ct));
                }
            }
            let item = r.to_item();
            match op["tags"][0].as_str() {
                Some(tag) => match folders.iter_mut().find(|(t, _)| t == tag) {
                    Some((_, f)) => f["item"].as_array_mut().unwrap().push(item),
                    None => {
                        let mut f = model::new_folder(tag);
                        f["item"].as_array_mut().unwrap().push(item);
                        folders.push((tag.to_string(), f));
                    }
                },
                None => loose.push(item),
            }
        }
    }
    let mut items: Vec<Value> = folders.into_iter().map(|(_, f)| f).collect();
    items.extend(loose);
    col["item"] = Value::Array(items);
    Ok(col)
}

// ---------- curl ----------

/// Shell words: quotes, backslashes, line continuations, $'…'.
pub fn shell_words(s: &str) -> Result<Vec<String>, String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut has = false;
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' if c.get(i + 1) == Some(&'\n') => i += 2,
            '\\' if c.get(i + 1) == Some(&'\r') && c.get(i + 2) == Some(&'\n') => i += 3,
            '^' if c.get(i + 1) == Some(&'\n') => i += 2,
            '\\' => {
                if let Some(n) = c.get(i + 1) {
                    cur.push(*n);
                    has = true;
                }
                i += 2;
            }
            '\'' => {
                i += 1;
                while i < c.len() && c[i] != '\'' {
                    cur.push(c[i]);
                    i += 1;
                }
                if i >= c.len() {
                    return Err("A quote is not closed.".into());
                }
                has = true;
                i += 1;
            }
            '$' if c.get(i + 1) == Some(&'\'') => {
                i += 2;
                while i < c.len() && c[i] != '\'' {
                    if c[i] == '\\' && i + 1 < c.len() {
                        cur.push(match c[i + 1] {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            o => o,
                        });
                        i += 2;
                        continue;
                    }
                    cur.push(c[i]);
                    i += 1;
                }
                has = true;
                i += 1;
            }
            '"' => {
                i += 1;
                while i < c.len() && c[i] != '"' {
                    if c[i] == '\\' && i + 1 < c.len() && matches!(c[i + 1], '"' | '\\' | '$' | '`' | '\n') {
                        if c[i + 1] != '\n' {
                            cur.push(c[i + 1]);
                        }
                        i += 2;
                        continue;
                    }
                    cur.push(c[i]);
                    i += 1;
                }
                if i >= c.len() {
                    return Err("A quote is not closed.".into());
                }
                has = true;
                i += 1;
            }
            c0 if c0.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
                i += 1;
            }
            c0 => {
                cur.push(c0);
                has = true;
                i += 1;
            }
        }
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// A curl command as a request.
pub fn curl(cmd: &str) -> Result<Req, String> {
    let words = shell_words(cmd)?;
    if words.first().map(|w| w.trim_end_matches(".exe")) != Some("curl") {
        return Err("Not a curl command.".into());
    }
    let mut r = Req::new("Imported request");
    let mut method: Option<String> = None;
    let mut data: Vec<String> = vec![];
    let mut urlenc: Vec<(String, String)> = vec![];
    let mut form: Vec<Kv> = vec![];
    let mut get = false;
    let mut url = String::new();
    let mut i = 1;
    let take = |i: &mut usize, w: &str| -> Result<String, String> {
        *i += 1;
        words.get(*i).cloned().ok_or(format!("{w} needs a value"))
    };
    while i < words.len() {
        let w = words[i].clone();
        // --opt=value
        let (flag, inline) = match w.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (w.clone(), None),
        };
        let val = |i: &mut usize| -> Result<String, String> {
            match &inline {
                Some(v) => Ok(v.clone()),
                None => take(i, &flag),
            }
        };
        match flag.as_str() {
            "-X" | "--request" => method = Some(val(&mut i)?.to_uppercase()),
            "-H" | "--header" => {
                let h = val(&mut i)?;
                if let Some((k, v)) = h.split_once(':') {
                    r.headers.push(Kv::new(k.trim(), v.trim()));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-ascii" | "--data-binary" => {
                let d = val(&mut i)?;
                if let Some(path) = d.strip_prefix('@').filter(|_| flag != "--data-raw") {
                    r.body.mode = "file".into();
                    r.body.file = path.to_string();
                } else {
                    data.push(d);
                }
            }
            "--data-urlencode" => {
                let d = val(&mut i)?;
                match d.split_once('=') {
                    Some((k, v)) => urlenc.push((k.to_string(), v.to_string())),
                    None => urlenc.push((d, String::new())),
                }
            }
            "--json" => {
                data.push(val(&mut i)?);
                r.headers.push(Kv::new("Content-Type", "application/json"));
                r.headers.push(Kv::new("Accept", "application/json"));
            }
            "-F" | "--form" | "--form-string" => {
                let f = val(&mut i)?;
                if let Some((k, v)) = f.split_once('=') {
                    match v.strip_prefix('@').filter(|_| flag != "--form-string") {
                        Some(p) => form.push(Kv { key: k.into(), value: p.split(';').next().unwrap_or(p).into(), file: true, ..Default::default() }),
                        None => form.push(Kv::new(k, v)),
                    }
                }
            }
            "-u" | "--user" => {
                let u = val(&mut i)?;
                let (user, pass) = u.split_once(':').unwrap_or((&u, ""));
                r.auth = Auth { kind: "basic".into(), p: [("username".to_string(), user.to_string()), ("password".to_string(), pass.to_string())].into() };
            }
            "-A" | "--user-agent" => r.headers.push(Kv::new("User-Agent", &val(&mut i)?)),
            "-e" | "--referer" => r.headers.push(Kv::new("Referer", &val(&mut i)?)),
            "-b" | "--cookie" => r.headers.push(Kv::new("Cookie", &val(&mut i)?)),
            "-I" | "--head" => method = Some("HEAD".into()),
            "-G" | "--get" => get = true,
            "-L" | "--location" => r.settings.follow = true,
            "-k" | "--insecure" => r.settings.verify = false,
            "--url" => url = val(&mut i)?,
            "-m" | "--max-time" => r.settings.timeout_ms = (val(&mut i)?.parse::<f64>().unwrap_or(30.0) * 1000.0) as u64,
            "--compressed" | "-s" | "--silent" | "-S" | "--show-error" | "-v" | "--verbose" | "-i" | "--include" | "-f" | "--fail" => {}
            "-o" | "--output" | "-w" | "--write-out" | "--connect-timeout" | "--retry" | "-x" | "--proxy" => {
                val(&mut i)?;
            }
            f if f.starts_with('-') && f.len() > 2 && !f.starts_with("--") => {
                // combined short flags: -sSL, -XPOST, -HAccept:x
                let rest = &f[2..];
                match &f[1..2] {
                    "X" => method = Some(rest.to_uppercase()),
                    "H" => {
                        if let Some((k, v)) = rest.split_once(':') {
                            r.headers.push(Kv::new(k.trim(), v.trim()));
                        }
                    }
                    "d" => data.push(rest.to_string()),
                    _ => {
                        if f.contains('k') {
                            r.settings.verify = false;
                        }
                        if f.contains('L') {
                            r.settings.follow = true;
                        }
                    }
                }
            }
            f if f.starts_with('-') => {}
            _ => {
                if url.is_empty() {
                    url = w.clone();
                }
            }
        }
        i += 1;
    }
    if url.is_empty() {
        return Err("The curl command has no URL.".into());
    }
    if !curl_has_follow(&words) {
        r.settings.follow = false;
    }
    let mut body_text = data.join("&");
    if !urlenc.is_empty() {
        let enc = urlenc.iter().map(|(k, v)| if v.is_empty() { super::client::form_escape(k) } else { format!("{}={}", k, super::client::form_escape(v)) }).collect::<Vec<_>>().join("&");
        body_text = if body_text.is_empty() { enc } else { format!("{body_text}&{enc}") };
    }
    if get && !body_text.is_empty() {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&body_text);
        body_text.clear();
    }
    r.url = url;
    r.params = model::params_from_url(&r.url, &[]);
    let ct = r.headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map(|h| h.value.to_lowercase()).unwrap_or_default();
    if !form.is_empty() {
        r.body = Body { mode: "formdata".into(), formdata: form, ..Default::default() };
    } else if !body_text.is_empty() {
        if ct.contains("x-www-form-urlencoded") || (ct.is_empty() && !body_text.trim_start().starts_with(['{', '[', '<']) && body_text.contains('=')) {
            let fields = body_text.split('&').filter(|p| !p.is_empty()).map(|p| match p.split_once('=') {
                Some((k, v)) => Kv::new(&super::client::pct_decode(k), &super::client::pct_decode(v)),
                None => Kv::new(&super::client::pct_decode(p), ""),
            });
            r.body = Body { mode: "urlencoded".into(), urlencoded: fields.collect(), ..Default::default() };
            r.headers.retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
        } else {
            let lang = if ct.contains("json") || body_text.trim_start().starts_with(['{', '[']) {
                "json"
            } else if ct.contains("xml") {
                "xml"
            } else if ct.contains("html") {
                "html"
            } else {
                "text"
            };
            r.body = Body { mode: "raw".into(), raw: body_text, lang: lang.into(), ..Default::default() };
        }
    }
    r.method = method.unwrap_or_else(|| if r.body.mode != "none" { "POST".into() } else { "GET".into() });
    // a name from the path
    if let Ok(u) = crate::views::tools::tools_core::http::parse_url(&r.url) {
        let p = u.target.split('?').next().unwrap_or("/").trim_matches('/');
        r.name = format!("{} {}", r.method, if p.is_empty() { u.host.clone() } else { format!("/{p}") });
    }
    Ok(r)
}

fn curl_has_follow(words: &[String]) -> bool {
    words.iter().any(|w| w == "-L" || w == "--location" || (w.starts_with('-') && !w.starts_with("--") && w.len() > 2 && w[1..].chars().all(|c| c.is_ascii_alphabetic()) && w.contains('L')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_commands() {
        let r = curl("curl -X POST 'https://api.x.com/v1/users?team=a' \\\n  -H 'Content-Type: application/json' -H \"Authorization: Bearer abc\" \\\n  --data-raw '{\"name\":\"it'\\''s\"}' -L -k").unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://api.x.com/v1/users?team=a");
        assert_eq!(r.params[0], Kv::new("team", "a"));
        assert_eq!(r.headers.len(), 2);
        assert_eq!(r.body.mode, "raw");
        assert_eq!(r.body.raw, "{\"name\":\"it's\"}");
        assert_eq!(r.body.lang, "json");
        assert!(r.settings.follow && !r.settings.verify);
        let r = curl("curl -u bob:pw -d a=1 -d b=2%203 http://h/form").unwrap();
        assert_eq!((r.method.as_str(), r.auth.kind.as_str(), r.auth.get("password")), ("POST", "basic", "pw"));
        assert_eq!(r.body.mode, "urlencoded");
        assert_eq!(r.body.urlencoded[1], Kv::new("b", "2 3"));
        let r = curl("curl -F 'file=@/tmp/a.png' -F name=x http://h/up").unwrap();
        assert_eq!(r.body.formdata[0].file, true);
        assert_eq!(r.body.formdata[0].value, "/tmp/a.png");
        let r = curl("curl -G --data-urlencode 'q=a b' http://h/s").unwrap();
        assert_eq!((r.method.as_str(), r.url.as_str()), ("GET", "http://h/s?q=a+b"));
        assert!(curl("curl -X GET").is_err());
    }

    #[test]
    fn postman_and_insomnia() {
        let pm = r#"{"info":{"name":"P","schema":"https://schema.getpostman.com/json/collection/v2.0.0/collection.json"},
          "item":[{"name":"F","item":[{"name":"R","request":{"method":"GET","url":"http://h/{{p}}?a=1","header":[{"key":"X","value":"1"}]},
            "event":[{"listen":"test","script":{"type":"text/javascript","exec":["pm.response.to.have.status(200);"]}}]}]}]}"#;
        let im = import_text(pm, "W").unwrap();
        let c = &im.collections[0];
        assert_eq!(c["workspace"], "W");
        let r = Req::from_item(&c["item"][0]["item"][0]);
        assert_eq!(r.url, "http://h/{{p}}?a=1");
        assert_eq!(r.test, "assert status == 200");
        assert!(!r.id.is_empty());
        let env = import_text(r#"{"name":"Dev","values":[{"key":"p","value":"x","enabled":true}]}"#, "W").unwrap();
        assert_eq!(env.environments[0]["values"][0]["key"], "p");
        let ins = r#"{"_type":"export","__export_format":4,"resources":[
          {"_id":"wrk_1","_type":"workspace","name":"Ins"},
          {"_id":"fld_1","_type":"request_group","parentId":"wrk_1","name":"Users"},
          {"_id":"req_1","_type":"request","parentId":"fld_1","name":"List","method":"GET","url":"{{ _.base }}/users","headers":[{"name":"A","value":"b"}],"parameters":[{"name":"page","value":"2"}],"body":{},"authentication":{"type":"bearer","token":"{{ _.tok }}"}},
          {"_id":"req_2","_type":"request","parentId":"wrk_1","name":"Create","method":"POST","url":"http://h","body":{"mimeType":"application/json","text":"{\"a\":1}"},"authentication":{}},
          {"_id":"env_1","_type":"environment","parentId":"wrk_1","name":"Base","data":{"base":"http://h"}},
          {"_id":"env_2","_type":"environment","parentId":"env_1","name":"Prod","data":{"base":"https://p"}}]}"#;
        let im = import_text(ins, "W").unwrap();
        let c = &im.collections[0];
        assert_eq!(model::collection_name(c), "Ins");
        let r = Req::from_item(&c["item"][0]["item"][0]);
        assert_eq!(r.url, "{{base}}/users?page=2");
        assert_eq!(r.auth.get("token"), "{{tok}}");
        assert_eq!(Req::from_item(&c["item"][1]).body.lang, "json");
        assert_eq!(c["variable"][0]["key"], "base");
        assert_eq!(im.environments[0]["name"], "Prod");
    }

    #[test]
    fn openapi_json_and_yaml() {
        let y = r#"
openapi: 3.0.1
info: {title: Pets, version: "1"}
servers:
  - url: https://{env}.pets.io/v1
    variables:
      env: {default: api}
components:
  securitySchemes:
    bearer: {type: http, scheme: bearer}
  schemas:
    Pet:
      type: object
      properties:
        id: {type: integer}
        name: {type: string, example: Rex}
paths:
  /pets:
    get:
      tags: [pets]
      summary: List pets
      parameters:
        - {name: limit, in: query, schema: {type: integer, default: 10}}
    post:
      tags: [pets]
      summary: Add a pet
      requestBody:
        content:
          application/json:
            schema: {$ref: '#/components/schemas/Pet'}
  /pets/{petId}:
    get:
      summary: One pet
"#;
        let im = import_text(y, "W").unwrap();
        let c = &im.collections[0];
        assert_eq!(c["variable"][0]["value"], "https://api.pets.io/v1");
        assert_eq!(c["auth"]["type"], "bearer");
        let list = Req::from_item(&c["item"][0]["item"][0]);
        assert_eq!(list.url, "{{baseUrl}}/pets?limit=10");
        let add = Req::from_item(&c["item"][0]["item"][1]);
        assert_eq!(add.method, "POST");
        let body: Value = serde_json::from_str(&add.body.raw).unwrap();
        assert_eq!(body, json!({"id": 0, "name": "Rex"}));
        assert_eq!(Req::from_item(&c["item"][1]).url, "{{baseUrl}}/pets/{{petId}}");
        // the same as JSON
        let j = serde_json::to_string(&super::super::yaml::parse(y).unwrap()).unwrap();
        assert_eq!(import_text(&j, "W").unwrap().kind, "OpenAPI");
    }
}
