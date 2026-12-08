//! From a saved request to bytes on the wire and back: the pre-request scripts (collection, folders, request), the
//! variables, the auth (inherited from the folders and the collection), the body, the cookies; then the test
//! scripts. Blocking: the menu and the runner call it from a thread.
use super::client::{self, HttpReq, HttpResp, Part, SendError};
use super::cookies::Jar;
use super::model::{self, Auth, Kv, Req};
use super::script::{self, Effect, Input, Outcome, Phase};
use super::vars::Scope;
use base64::Engine;
use serde_json::{json, Value};

/// What happened to one request.
#[derive(Clone, Debug, Default)]
pub struct Executed {
    pub http: HttpReq,
    pub resp: Option<Result<HttpResp, SendError>>,
    pub pre: Outcome,
    pub tests: Outcome,
    /// variables the request uses that have no value
    pub missing: Vec<String>,
    /// a token fetched for OAuth 2.0 client credentials (to keep on the request / folder / collection)
    pub token: Option<String>,
    /// the pre-request script said `skip`
    pub skipped: bool,
    /// error before sending (a file that cannot be read...)
    pub error: Option<String>,
}

fn merge(into: &mut Outcome, o: Outcome) {
    into.tests.extend(o.tests);
    into.logs.extend(o.logs);
    into.effects.extend(o.effects);
    into.errors.extend(o.errors);
    if o.next.is_some() {
        into.next = o.next;
    }
    into.skip |= o.skip;
}

fn set_kv(list: &mut Vec<(String, String)>, name: &str, value: Option<&str>) {
    list.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    if let Some(v) = value {
        list.push((name.to_string(), v.to_string()));
    }
}

/// Spaces and other characters a URL cannot hold, encoded; what is already encoded stays.
pub fn clean_url(url: &str) -> String {
    let u = url.trim();
    let u = if u.contains("://") { u.to_string() } else { format!("http://{u}") };
    let mut out = String::new();
    for c in u.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '"' => out.push_str("%22"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '`' => out.push_str("%60"),
            c if (c as u32) < 0x20 => {}
            c if !c.is_ascii() => {
                let mut b = [0u8; 4];
                for x in c.encode_utf8(&mut b).bytes() {
                    out.push_str(&format!("%{x:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// The headers, URL and body of a request with the variables filled in (no scripts, no network).
pub fn build(req: &Req, auth: &Auth, scope: &Scope, effects: &[Effect]) -> Result<(HttpReq, Vec<String>), String> {
    let mut missing: Vec<String> = vec![];
    let mut r = |t: &str| {
        let (out, miss) = scope.resolve(t);
        for m in miss {
            if !missing.contains(&m) {
                missing.push(m);
            }
        }
        out
    };
    // params from the table, changed by `set param`
    let mut params: Vec<Kv> = req.params.clone();
    for e in effects {
        if let Effect::Param(name, value) = e {
            params.retain(|p| !(p.enabled && &p.key == name));
            if let Some(v) = value {
                params.push(Kv::new(name, v));
            }
        }
    }
    // the table follows the URL in the editor; a request made elsewhere may have its query only in the URL
    let table_used = params.iter().any(|p| !p.key.is_empty()) || effects.iter().any(|e| matches!(e, Effect::Param(..)));
    let url_typed = if table_used { model::url_with_params(&req.url, &params) } else { req.url.clone() };
    let mut url = clean_url(&r(&url_typed));
    let mut headers: Vec<(String, String)> = req.headers.iter().filter(|h| h.enabled && !h.key.trim().is_empty()).map(|h| (r(h.key.trim()), r(&h.value))).collect();
    // auth
    match auth.kind.as_str() {
        "basic" => {
            let cred = format!("{}:{}", r(auth.get("username")), r(auth.get("password")));
            set_kv(&mut headers, "Authorization", Some(&format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(cred))));
        }
        "bearer" => {
            let t = r(auth.get("token"));
            if !t.is_empty() {
                set_kv(&mut headers, "Authorization", Some(&format!("Bearer {t}")));
            }
        }
        "apikey" => {
            let (k, v) = (r(auth.get("key")), r(auth.get("value")));
            if !k.is_empty() {
                if auth.get("in") == "query" {
                    url.push(if url.contains('?') { '&' } else { '?' });
                    url.push_str(&format!("{}={}", client::pct(&k), client::pct(&v)));
                } else {
                    set_kv(&mut headers, &k, Some(&v));
                }
            }
        }
        "oauth2" => {
            let t = r(auth.get("accessToken"));
            if !t.is_empty() {
                if auth.get("addTokenTo") == "queryParams" {
                    url.push(if url.contains('?') { '&' } else { '?' });
                    url.push_str(&format!("access_token={}", client::pct(&t)));
                } else {
                    let prefix = if auth.get("headerPrefix").is_empty() { "Bearer".to_string() } else { r(auth.get("headerPrefix")) };
                    set_kv(&mut headers, "Authorization", Some(format!("{prefix} {t}").trim()));
                }
            }
        }
        _ => {}
    }
    let has_ct = |h: &[(String, String)]| h.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    let b = &req.body;
    let body: Vec<u8> = match b.mode.as_str() {
        "raw" => r(&b.raw).into_bytes(),
        "urlencoded" => client::urlencoded(&b.urlencoded.iter().filter(|k| k.enabled && !k.key.is_empty()).map(|k| (r(&k.key), r(&k.value))).collect::<Vec<_>>()).into_bytes(),
        "formdata" => {
            let mut parts = vec![];
            for k in b.formdata.iter().filter(|k| k.enabled && !k.key.is_empty()) {
                if k.file {
                    let path = r(&k.value);
                    let bytes = crate::os::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
                    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                    parts.push((r(&k.key), Part::File(name, client::mime_for(&path).into(), bytes)));
                } else {
                    parts.push((r(&k.key), Part::Text(r(&k.value))));
                }
            }
            let boundary = client::boundary();
            if !has_ct(&headers) {
                headers.push(("Content-Type".into(), format!("multipart/form-data; boundary={boundary}")));
            }
            client::multipart(&parts, &boundary)
        }
        "file" => {
            let path = r(&b.file);
            if path.trim().is_empty() {
                vec![]
            } else {
                crate::os::fs::read(&path).map_err(|e| format!("{path}: {e}"))?
            }
        }
        "graphql" => {
            let vars_text = r(&b.gql_vars);
            let vars: Value = if vars_text.trim().is_empty() { json!({}) } else { serde_json::from_str(&vars_text).map_err(|e| format!("GraphQL variables are not JSON: {e}"))? };
            json!({"query": r(&b.gql_query), "variables": vars}).to_string().into_bytes()
        }
        _ => vec![],
    };
    if !has_ct(&headers) {
        if let Some(ct) = b.content_type() {
            if b.mode != "formdata" && !(b.mode == "raw" && b.raw.is_empty()) {
                headers.push(("Content-Type".into(), ct.into()));
            }
        }
    }
    for e in effects {
        if let Effect::Header(name, value) = e {
            set_kv(&mut headers, name, value.as_deref());
        }
    }
    let http = HttpReq { method: req.method.to_uppercase(), url, headers, body, timeout_ms: req.settings.timeout_ms, follow: req.settings.follow, verify: req.settings.verify };
    Ok((http, missing))
}

/// The input of the test scripts for an answer.
pub fn script_input(http: &HttpReq, resp: Option<&HttpResp>, jar: &Jar) -> Input {
    let mut cookies: Vec<(String, String)> = vec![];
    if let Ok(u) = crate::views::tools::tools_core::http::parse_url(resp.map(|r| r.url.as_str()).unwrap_or(&http.url)) {
        for c in &jar.cookies {
            if u.host.ends_with(&c.domain) || c.domain.ends_with(&u.host) {
                cookies.push((c.name.clone(), c.value.clone()));
            }
        }
    }
    Input {
        status: resp.map(|r| r.status),
        time_ms: resp.map(|r| r.timing.total).unwrap_or(0.0),
        size: resp.map(|r| r.body.len()).unwrap_or(0),
        body: resp.map(|r| String::from_utf8_lossy(&r.body).into_owned()).unwrap_or_default(),
        headers: resp.map(|r| r.headers.clone()).unwrap_or_default(),
        cookies,
        method: http.method.clone(),
        url: http.url.clone(),
        req_headers: http.headers.clone(),
    }
}

/// Runs one request with its scripts. `col` is its collection (for the inherited auth and scripts), when it is saved.
pub fn execute(req: &Req, col: Option<&Value>, scope: &mut Scope, jar: &mut Jar) -> Executed {
    let mut ex = Executed::default();
    let chain = col.map(|c| model::script_chain(c, &req.id)).unwrap_or_default();
    let pre_in = Input { method: req.method.clone(), url: req.url.clone(), ..Default::default() };
    for (pre, _) in chain.iter().map(|(p, t)| (p.clone(), t.clone())).chain(std::iter::once((req.pre.clone(), String::new()))) {
        if !pre.trim().is_empty() {
            let o = script::run(&pre, Phase::Pre, &pre_in, scope);
            merge(&mut ex.pre, o);
        }
    }
    if ex.pre.skip {
        ex.skipped = true;
        return ex;
    }
    let mut auth = match col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None if req.auth.kind == "inherit" => Auth { kind: "noauth".into(), ..Default::default() },
        None => req.auth.clone(),
    };
    // client credentials: fetch a token when there is none yet
    if auth.kind == "oauth2" && auth.get("accessToken").is_empty() && auth.get("grant_type") == "client_credentials" {
        match super::oauth::client_credentials(&auth, &|t| scope.r(t), req.settings.verify) {
            Ok(t) => {
                auth.set("accessToken", &t.access);
                ex.token = Some(t.access);
            }
            Err(e) => ex.pre.logs.push(format!("OAuth 2.0 token: {e}")),
        }
    }
    let (http, missing) = match build(req, &auth, scope, &ex.pre.effects) {
        Ok(x) => x,
        Err(e) => {
            ex.error = Some(e);
            return ex;
        }
    };
    ex.missing = missing;
    ex.http = http.clone();
    let resp = client::send(&http, Some(jar));
    let input = script_input(&http, resp.as_ref().ok(), jar);
    for (_, test) in chain.iter().map(|(p, t)| (p.clone(), t.clone())).chain(std::iter::once((String::new(), req.test.clone()))) {
        if !test.trim().is_empty() {
            let o = script::run(&test, Phase::Test, &input, scope);
            merge(&mut ex.tests, o);
        }
    }
    ex.resp = Some(resp);
    ex
}

/// A request saved in the history: its Postman JSON plus what came back.
pub fn history_doc(req: &Req, ex: &Executed) -> Value {
    let (status, ms, size, err) = match &ex.resp {
        Some(Ok(r)) => (json!(r.status), json!(r.timing.total.round()), json!(r.body.len()), Value::Null),
        Some(Err(e)) => (Value::Null, Value::Null, Value::Null, json!(e.msg)),
        None => (Value::Null, Value::Null, Value::Null, json!(ex.error.clone().unwrap_or_default())),
    };
    let now = super::vars::now_ms();
    json!({
        "id": crate::agents::uuid(),
        "time": now,
        "at": crate::agents::iso(now),
        "name": req.name,
        "method": req.method,
        "url": ex.http.url,
        "status": status,
        "ms": ms,
        "size": size,
        "error": err,
        "requestId": req.id,
        "item": req.to_item(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::vars::Layer;

    #[test]
    fn builds_bodies_and_auth() {
        let mut s = Scope::default();
        s.set(Layer::Env, "host", "api.test");
        s.set(Layer::Env, "tok", "T0K");
        let mut req = Req::new("x");
        req.method = "post".into();
        req.url = "{{host}}/a b?q={{tok}}".into();
        req.params = model::params_from_url(&req.url, &[]);
        req.headers = vec![Kv::new("X-A", "{{tok}}"), Kv { key: "X-Off".into(), value: "1".into(), enabled: false, ..Default::default() }];
        req.body.mode = "urlencoded".into();
        req.body.urlencoded = vec![Kv::new("a", "1 2"), Kv::new("b", "{{nope}}")];
        let auth = Auth { kind: "bearer".into(), p: [("token".to_string(), "{{tok}}".to_string())].into() };
        let effects = vec![Effect::Header("X-B".into(), Some("2".into())), Effect::Param("page".into(), Some("3".into()))];
        let (h, missing) = build(&req, &auth, &s, &effects).unwrap();
        assert_eq!(h.method, "POST");
        assert_eq!(h.url, "http://api.test/a%20b?q=T0K&page=3");
        assert_eq!(missing, ["nope"]);
        assert!(h.headers.contains(&("Authorization".into(), "Bearer T0K".into())));
        assert!(h.headers.contains(&("X-B".into(), "2".into())));
        assert!(!h.headers.iter().any(|(k, _)| k == "X-Off"));
        assert!(h.headers.contains(&("Content-Type".into(), "application/x-www-form-urlencoded".into())));
        assert_eq!(String::from_utf8(h.body).unwrap(), "a=1+2&b=%7B%7Bnope%7D%7D");
        req.body.mode = "graphql".into();
        req.body.gql_query = "{ me { id } }".into();
        req.body.gql_vars = "{\"n\": 1}".into();
        let apikey = Auth { kind: "apikey".into(), p: [("key".to_string(), "k".to_string()), ("value".to_string(), "v 1".to_string()), ("in".to_string(), "query".to_string())].into() };
        let (h, _) = build(&req, &apikey, &s, &[]).unwrap();
        assert_eq!(String::from_utf8(h.body).unwrap(), r#"{"query":"{ me { id } }","variables":{"n":1}}"#);
        assert!(h.url.ends_with("&k=v%201"));
    }

    #[test]
    fn runs_scripts_around_a_local_request() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.contains("X-Pre: yes"), "{req}");
            let body = r#"{"data":{"token":"abc"}}"#;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        });
        let mut col = model::new_collection("C", "W");
        col["event"] = model::events("set header X-Pre = yes", "assert status == 200");
        let mut req = Req::new("r");
        req.url = format!("http://127.0.0.1:{port}/x");
        req.test = "set env token = json.data.token\nassert json.data.token == \"abc\"".into();
        model::insert(&mut col["item"], None, None, req.to_item());
        let mut scope = Scope::default();
        let mut jar = Jar::default();
        let ex = execute(&req, Some(&col), &mut scope, &mut jar);
        assert_eq!(ex.resp.as_ref().unwrap().as_ref().unwrap().status, 200);
        assert_eq!(ex.tests.tests.iter().filter(|t| t.passed).count(), 2, "{:?}", ex.tests);
        assert_eq!(scope.get("token").as_deref(), Some("abc"));
        assert_eq!(history_doc(&req, &ex)["status"], 200);
    }
}
