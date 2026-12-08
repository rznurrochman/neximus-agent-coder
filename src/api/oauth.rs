//! OAuth 2.0 for a request: client credentials, and authorization code with PKCE through the browser and a local
//! redirect listener (http://127.0.0.1:PORT/callback). Field names are Postman's (accessTokenUrl, authUrl,
//! clientId, clientSecret, scope, redirect_uri, client_authentication, accessToken, headerPrefix, addTokenTo).
use super::client::{self, HttpReq};
use super::model::Auth;
use base64::Engine;
use serde_json::Value;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

pub const DEFAULT_REDIRECT: &str = "http://127.0.0.1:53682/callback";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Token {
    pub access: String,
    pub refresh: String,
    pub kind: String,
    pub expires_in: Option<i64>,
    pub scope: String,
}

fn b64url(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// A PKCE verifier (43..128 characters) and its S256 challenge.
pub fn pkce_pair() -> (String, String) {
    let mut b = [0u8; 32];
    for chunk in b.chunks_mut(8) {
        chunk.copy_from_slice(&super::vars::random_u64().to_le_bytes());
    }
    let verifier = b64url(&b);
    let challenge = challenge(&verifier);
    (verifier, challenge)
}

pub fn challenge(verifier: &str) -> String {
    use sha2::Digest;
    b64url(&sha2::Sha256::digest(verifier.as_bytes()))
}

pub fn parse_token(body: &str) -> Result<Token, String> {
    let v: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        // some servers answer form-encoded
        Err(_) => {
            let pairs: serde_json::Map<String, Value> = body.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (client::pct_decode(k), Value::String(client::pct_decode(v)))).collect();
            Value::Object(pairs)
        }
    };
    if let Some(e) = v["error"].as_str() {
        return Err(format!("{e}: {}", v["error_description"].as_str().unwrap_or("")).trim_end_matches([':', ' ']).to_string());
    }
    let access = v["access_token"].as_str().ok_or("The answer has no access_token.")?.to_string();
    Ok(Token {
        access,
        refresh: v["refresh_token"].as_str().unwrap_or("").into(),
        kind: v["token_type"].as_str().unwrap_or("Bearer").into(),
        expires_in: v["expires_in"].as_i64().or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok())),
        scope: v["scope"].as_str().unwrap_or("").into(),
    })
}

/// The token request: client id and secret in a Basic header (client_authentication "header", the default) or in
/// the body.
fn token_request(auth: &Auth, mut form: Vec<(String, String)>, r: &dyn Fn(&str) -> String, verify: bool) -> Result<Token, String> {
    let url = r(auth.get("accessTokenUrl"));
    if url.trim().is_empty() {
        return Err("The access token URL is empty.".into());
    }
    let id = r(auth.get("clientId"));
    let secret = r(auth.get("clientSecret"));
    let mut headers = vec![("Content-Type".to_string(), "application/x-www-form-urlencoded".to_string()), ("Accept".to_string(), "application/json".to_string())];
    if auth.get("client_authentication") == "body" {
        form.push(("client_id".into(), id));
        if !secret.is_empty() {
            form.push(("client_secret".into(), secret));
        }
    } else if !secret.is_empty() {
        headers.push(("Authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", client::pct(&id), client::pct(&secret))))));
    } else {
        form.push(("client_id".into(), id));
    }
    let req = HttpReq { method: "POST".into(), url, headers, body: client::urlencoded(&form).into_bytes(), timeout_ms: 30_000, follow: true, verify };
    let resp = client::send(&req, None).map_err(|e| e.msg)?;
    let text = resp.text();
    match parse_token(&text) {
        Ok(t) => Ok(t),
        Err(e) if resp.status >= 400 => Err(format!("HTTP {}: {e}", resp.status)),
        Err(e) => Err(e),
    }
}

pub fn client_credentials(auth: &Auth, r: &dyn Fn(&str) -> String, verify: bool) -> Result<Token, String> {
    let mut form = vec![("grant_type".to_string(), "client_credentials".to_string())];
    let scope = r(auth.get("scope"));
    if !scope.is_empty() {
        form.push(("scope".into(), scope));
    }
    token_request(auth, form, r, verify)
}

/// The query of the redirect: the code, or the error the server gave.
pub fn parse_callback(target: &str, state: &str) -> Result<String, String> {
    let q = target.split_once('?').map(|x| x.1).unwrap_or("");
    let get = |k: &str| q.split('&').filter_map(|p| p.split_once('=')).find(|(a, _)| *a == k).map(|(_, v)| client::pct_decode(v));
    if let Some(e) = get("error") {
        return Err(format!("{e} {}", get("error_description").unwrap_or_default()).trim().to_string());
    }
    if get("state").as_deref() != Some(state) {
        return Err("The state of the answer does not match (a stale or forged redirect).".into());
    }
    get("code").ok_or("The redirect has no code.".into())
}

pub fn auth_url(auth: &Auth, r: &dyn Fn(&str) -> String, redirect: &str, state: &str, challenge: &str) -> String {
    let base = r(auth.get("authUrl"));
    let mut q = vec![("response_type", "code".to_string()), ("client_id", r(auth.get("clientId"))), ("redirect_uri", redirect.to_string()), ("state", state.to_string()), ("code_challenge", challenge.to_string()), ("code_challenge_method", "S256".to_string())];
    let scope = r(auth.get("scope"));
    if !scope.is_empty() {
        q.push(("scope", scope));
    }
    let qs: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", client::pct(v))).collect();
    format!("{base}{}{}", if base.contains('?') { "&" } else { "?" }, qs.join("&"))
}

/// The whole authorization-code flow: listens on the redirect address, opens the browser, waits for the code (up
/// to 3 minutes), then trades it for a token. Blocking: call it from a thread.
pub fn authorization_code(auth: &Auth, r: &dyn Fn(&str) -> String, verify: bool, open: &dyn Fn(&str)) -> Result<Token, String> {
    let redirect = {
        let v = r(auth.get("redirect_uri"));
        if v.trim().is_empty() {
            DEFAULT_REDIRECT.to_string()
        } else {
            v
        }
    };
    let u = crate::views::tools::tools_core::http::parse_url(&redirect)?;
    if !(u.host == "127.0.0.1" || u.host == "localhost" || u.host == "::1") || u.https {
        return Err("The redirect URL must be http://127.0.0.1:PORT/… (a listener on this machine).".into());
    }
    let listener = std::net::TcpListener::bind((if u.host == "::1" { "::1" } else { "127.0.0.1" }, u.port)).map_err(|e| format!("Port {}: {e}", u.port))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let (verifier, ch) = pkce_pair();
    let state = format!("{:016x}", super::vars::random_u64());
    open(&auth_url(auth, r, &redirect, &state, &ch));
    let deadline = Instant::now() + Duration::from_secs(180);
    let code = loop {
        if Instant::now() > deadline {
            return Err("No answer from the browser within 3 minutes.".into());
        }
        match listener.accept() {
            Ok((mut s, _)) => {
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                if !target.starts_with(u.target.split('?').next().unwrap_or("/")) || target.contains("favicon") {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let result = parse_callback(&target, &state);
                let page = match &result {
                    Ok(_) => "<h2>Signed in.</h2><p>You can close this tab and go back to Neximus.</p>".to_string(),
                    Err(e) => format!("<h2>Sign-in failed</h2><p>{}</p>", e.replace('<', "&lt;")),
                };
                let html = format!("<!doctype html><meta charset=utf-8><title>Neximus</title><body style=\"font-family:sans-serif;margin:3em\">{page}</body>");
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len()).as_bytes());
                break result?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let form = vec![("grant_type".to_string(), "authorization_code".to_string()), ("code".to_string(), code), ("redirect_uri".to_string(), redirect), ("code_verifier".to_string(), verifier)];
    token_request(auth, form, r, verify)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_parsing() {
        // RFC 7636, appendix B
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (v, c) = pkce_pair();
        assert!(v.len() >= 43 && challenge(&v) == c);
        let t = parse_token(r#"{"access_token":"abc","token_type":"bearer","expires_in":3600}"#).unwrap();
        assert_eq!((t.access.as_str(), t.expires_in), ("abc", Some(3600)));
        assert_eq!(parse_token("access_token=x%20y&token_type=bearer").unwrap().access, "x y");
        assert!(parse_token(r#"{"error":"invalid_client"}"#).unwrap_err().starts_with("invalid_client"));
        assert_eq!(parse_callback("/callback?code=C1&state=S", "S").unwrap(), "C1");
        assert!(parse_callback("/callback?code=C1&state=X", "S").is_err());
        assert!(parse_callback("/callback?error=access_denied", "S").unwrap_err().contains("access_denied"));
    }

    #[test]
    fn client_credentials_against_a_local_server() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.contains("grant_type=client_credentials"));
            assert!(req.contains("Authorization: Basic aWQ6c2VjcmV0"), "{req}");
            let body = r#"{"access_token":"tok","token_type":"Bearer"}"#;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
        });
        let mut a = Auth { kind: "oauth2".into(), ..Default::default() };
        a.set("accessTokenUrl", &format!("http://127.0.0.1:{port}/token"));
        a.set("clientId", "id");
        a.set("clientSecret", "{{sec}}");
        let t = client_credentials(&a, &|s: &str| s.replace("{{sec}}", "secret"), true).unwrap();
        assert_eq!(t.access, "tok");
    }
}
