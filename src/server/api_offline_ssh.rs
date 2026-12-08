//! The SSH hosts a paired phone keeps for its offline mode: `GET /api/offline/ssh`.
//!
//! When the server cannot be reached, the phone connects to the saved SSH servers itself (the SSH terminal, Files
//! over SFTP, Services, Cron Jobs, Firewall, Docker / Podman and the Monitor). For that it needs what this server
//! would log in with: every saved SSH server (the "servers" collection, which all those menus share) with its
//! ~/.ssh/config alias resolved (HostName, User, Port, IdentityFile), the saved password decrypted (it is also the
//! passphrase of key files, as `remote::ssh::authenticate` tries it), the private keys the server would try (the
//! server's IdentityFile, else ~/.ssh/id_ed25519, id_ecdsa, id_rsa; each key once, by id) and the host keys it
//! knows (the fingerprint saved with the server, and the known_hosts entries of that host), so the phone refuses a
//! changed key as the server would.
//!
//! Answer:
//! ```text
//! { version: 1, exportedAt: ms,
//!   servers: [{ id, name, color, protocol, view,          // view: the server as GET /api/servers lists it
//!               offline: bool, why?,                       // false: the phone cannot log in by itself (FTP, a proxy)
//!               target: { host, port, username }, proxy,   // where to connect (the alias resolved)
//!               password, keys: [keyId], remoteCommand, remotePath,
//!               knownHostKey, knownHosts: [{ type, fingerprint }] }],
//!   keys: { keyId: { name, private } } }
//! ```
//! Only a paired phone (a device token) gets it, never a browser session; every export is logged with the device.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{on_ui, ApiError, Caller};
use crate::remote::{hash, server};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub fn routes() -> Router {
    Router::new().route("/api/offline/ssh", get(export_route))
}

const DEFAULT_KEYS: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];
/// a private key file bigger than this is not a key
const KEY_LIMIT: u64 = 64 * 1024;

async fn export_route(caller: Option<Extension<Caller>>) -> Response {
    let Some(device) = caller.and_then(|c| c.0.device) else {
        return ApiError(StatusCode::FORBIDDEN, "Only a paired phone can keep the SSH hosts for offline use.".into()).into_response();
    };
    // the saved servers and their views on the app's thread, the files (keys, known_hosts) off it
    let listed = on_ui(|| {
        let list = crate::remote::servers();
        let views: Vec<Value> = list.iter().map(super::api_remote::server_view).collect();
        (list, views)
    })
    .await;
    let (list, views) = match listed {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let out = tokio::task::spawn_blocking(move || export(&list, &views, &server::ssh_dir(), &|v| server::reveal_password(v))).await;
    let Ok(out) = out else {
        return ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The export stopped (an error on the server).".into()).into_response();
    };
    let name = super::devices::name_of(&device).unwrap_or_else(|| device.clone());
    let n = out["servers"].as_array().map(|a| a.iter().filter(|s| s["offline"] == json!(true)).count()).unwrap_or(0);
    let k = out["keys"].as_object().map(|o| o.len()).unwrap_or(0);
    eprintln!("neximus: the phone \"{name}\" ({device}) took {n} SSH host(s) with their passwords and {k} private key(s) for offline use");
    ([(header::CACHE_CONTROL, "no-store")], Json(out)).into_response()
}

/// The export of `servers` (their `views` in the same order), reading keys and known_hosts in `ssh_dir`;
/// `reveal` decrypts a saved password. Pure apart from reading those files (the tests give their own folder).
pub fn export(servers: &[Value], views: &[Value], ssh_dir: &Path, reveal: &dyn Fn(&Value) -> Result<String, String>) -> Value {
    let known = std::fs::read_to_string(ssh_dir.join("known_hosts")).unwrap_or_default();
    let mut keys: Map<String, Value> = Map::new();
    let mut key_ids: Vec<(PathBuf, String)> = Vec::new();
    let mut out = Vec::new();
    for (i, v) in servers.iter().enumerate() {
        let view = views.get(i).cloned().unwrap_or_else(|| v.clone());
        let mut e = json!({
            "id": server::id(v), "name": server::name(v), "color": server::color(v), "protocol": server::protocol(v),
            "view": view, "remoteCommand": server::s(v, "remoteCommand"), "remotePath": server::s(v, "remotePath"),
            "knownHostKey": server::s(v, "knownHostKey"),
        });
        if !server::is_ssh(v) {
            e["offline"] = json!(false);
            e["why"] = json!("An FTP server: the phone logs in to SSH servers only.");
            out.push(e);
            continue;
        }
        let t = match server::target_of(v) {
            Ok(t) => t,
            Err(m) => {
                e["offline"] = json!(false);
                e["why"] = json!(m);
                out.push(e);
                continue;
            }
        };
        e["target"] = json!({ "host": t.host, "port": t.port, "username": t.username });
        e["proxy"] = t.proxy.as_ref().map(|p| json!(p.label)).unwrap_or(Value::Null);
        e["offline"] = json!(t.proxy.is_none());
        if t.proxy.is_some() {
            e["why"] = json!("It is reached through a ProxyCommand / ProxyJump of the server's ~/.ssh/config, which the phone cannot run.");
        }
        e["password"] = json!(if server::has_password(v) { reveal(v).unwrap_or_default() } else { String::new() });
        // the keys the server would try, in its order (remote::ssh::authenticate)
        let files: Vec<PathBuf> = if !t.identity_file.is_empty() { vec![PathBuf::from(&t.identity_file)] } else { DEFAULT_KEYS.iter().map(|k| ssh_dir.join(k)).collect() };
        let mut ids = Vec::new();
        for f in files {
            if let Some((_, id)) = key_ids.iter().find(|(p, _)| *p == f) {
                ids.push(id.clone());
                continue;
            }
            let Some(text) = read_key(&f) else { continue };
            let id = format!("k{}", key_ids.len() + 1);
            keys.insert(id.clone(), json!({ "name": f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "private": text }));
            key_ids.push((f, id.clone()));
            ids.push(id);
        }
        e["keys"] = json!(ids);
        e["knownHosts"] = json!(known_keys(&known, &t.host, t.port));
        out.push(e);
    }
    json!({ "version": 1, "exportedAt": now_ms(), "servers": out, "keys": keys })
}

/// A private key file's text (None: missing, too big, or not a private key).
fn read_key(f: &Path) -> Option<String> {
    let meta = std::fs::metadata(f).ok()?;
    if !meta.is_file() || meta.len() > KEY_LIMIT {
        return None;
    }
    let text = std::fs::read_to_string(f).ok()?;
    text.contains("PRIVATE KEY-----").then_some(text)
}

/// The host keys known_hosts has for `host` (port 22: "host", else "[host]:port"; hashed entries too), as the
/// fingerprints the phone compares: `{ type, fingerprint }`. Revoked (@revoked) and CA lines are left out.
pub fn known_keys(text: &str, host: &str, port: u16) -> Vec<Value> {
    let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    let mut out: Vec<Value> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(hosts), Some(kind), Some(key)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if !crate::remote::ssh::field_names(hosts, &name) {
            continue;
        }
        let Some(blob) = hash::unb64(key) else { continue };
        let v = json!({ "type": kind, "fingerprint": hash::fingerprint(&blob) });
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n";
    // the public key blob of an ed25519 key, and another one
    const BLOB: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const BLOB2: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIBe7bNe9XHHE8CnfM3Ts2dNbLdOKoJd6OjXTnGfV8Gi4";

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-offline-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn known_hosts_entries_of_a_host() {
        let text = format!("example.com ssh-ed25519 {BLOB}\n[example.com]:2222 ssh-ed25519 {BLOB2}\n# comment\n@revoked example.com ssh-ed25519 {BLOB2}\nother.org,example.com ssh-ed25519 {BLOB}\nbad line\n");
        let k = known_keys(&text, "example.com", 22);
        assert_eq!(k.len(), 1, "the same key twice counts once");
        assert_eq!(k[0]["type"], "ssh-ed25519");
        assert_eq!(k[0]["fingerprint"], json!(hash::fingerprint(&hash::unb64(BLOB).unwrap())));
        assert!(k[0]["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
        let k2 = known_keys(&text, "example.com", 2222);
        assert_eq!(k2.len(), 1);
        assert_eq!(k2[0]["fingerprint"], json!(hash::fingerprint(&hash::unb64(BLOB2).unwrap())));
        assert!(known_keys(&text, "nowhere.net", 22).is_empty());
    }

    #[test]
    fn exports_logins_keys_and_host_keys() {
        let _env = crate::remote::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = dir("export");
        std::env::set_var("NEXIMUS_SSH_DIR", &d);
        std::fs::write(d.join("id_ed25519"), KEY).unwrap();
        std::fs::write(d.join("id_rsa"), "not a key").unwrap();
        let own = d.join("work.pem");
        std::fs::write(&own, KEY.replace("AAAA", "BBBB")).unwrap();
        std::fs::write(d.join("known_hosts"), format!("10.0.0.5 ssh-ed25519 {BLOB}\n[10.0.0.6]:2200 ssh-ed25519 {BLOB2}\n")).unwrap();
        std::fs::write(d.join("config"), "Host prod\n  HostName 10.0.0.6\n  User deploy\n  Port 2200\n\nHost jumped\n  HostName 10.9.9.9\n  ProxyCommand ssh -W %h:%p bastion\n").unwrap();
        let servers = vec![
            json!({ "id": "a", "name": "web", "host": "10.0.0.5", "username": "root", "passwordEnc": "enc:pw", "knownHostKey": "SHA256:saved", "color": "#112233" }),
            json!({ "id": "b", "name": "prod", "host": "prod", "identityFile": own.to_string_lossy() }),
            json!({ "id": "c", "name": "web2", "host": "10.0.0.7", "username": "me" }),
            json!({ "id": "d", "name": "ftp", "protocol": "ftp", "host": "files.example", "passwordEnc": "enc:ftp" }),
            json!({ "id": "e", "name": "behind", "host": "jumped" }),
        ];
        let views: Vec<Value> = servers.iter().map(|s| json!({ "id": s["id"], "name": s["name"], "hasPassword": s.get("passwordEnc").is_some() })).collect();
        let reveal = |v: &Value| -> Result<String, String> { Ok(v["passwordEnc"].as_str().unwrap_or("").trim_start_matches("enc:").to_string()) };
        let out = export(&servers, &views, &d, &reveal);
        std::env::remove_var("NEXIMUS_SSH_DIR");
        assert_eq!(out["version"], 1);
        let s = out["servers"].as_array().unwrap();
        assert_eq!(s.len(), 5);
        // a plain server: its password, the default key that is a key (id_rsa is not), its known_hosts key
        assert_eq!(s[0]["offline"], true);
        assert_eq!(s[0]["password"], "pw");
        assert_eq!(s[0]["target"], json!({ "host": "10.0.0.5", "port": 22, "username": "root" }));
        assert_eq!(s[0]["knownHostKey"], "SHA256:saved");
        assert_eq!(s[0]["knownHosts"].as_array().unwrap().len(), 1);
        assert_eq!(s[0]["view"]["name"], "web");
        let k1 = s[0]["keys"][0].as_str().unwrap().to_string();
        assert_eq!(s[0]["keys"].as_array().unwrap().len(), 1);
        assert_eq!(out["keys"][&k1]["name"], "id_ed25519");
        assert_eq!(out["keys"][&k1]["private"], KEY);
        // an alias of ~/.ssh/config: resolved; its own key file only; the [host]:port entry of known_hosts
        assert_eq!(s[1]["target"], json!({ "host": "10.0.0.6", "port": 2200, "username": "deploy" }));
        assert_eq!(s[1]["password"], "");
        let k2 = s[1]["keys"][0].as_str().unwrap();
        assert_ne!(k2, k1);
        assert_eq!(out["keys"][k2]["name"], "work.pem");
        assert_eq!(s[1]["knownHosts"][0]["fingerprint"], json!(hash::fingerprint(&hash::unb64(BLOB2).unwrap())));
        // the same default key for another server: listed once, used by both
        assert_eq!(s[2]["keys"], json!([k1]));
        assert_eq!(out["keys"].as_object().unwrap().len(), 2);
        // FTP: listed (its view) but no login, no password
        assert_eq!(s[3]["offline"], false);
        assert!(s[3].get("password").is_none());
        // a ProxyCommand: the phone cannot follow it
        assert_eq!(s[4]["offline"], false);
        assert!(s[4]["proxy"].as_str().unwrap().contains("bastion"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_a_paired_phone_gets_it() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // a browser's session (no device) and no caller at all: refused before anything is read
        let r = rt.block_on(export_route(Some(Extension(Caller { device: None }))));
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(rt.block_on(export_route(None)).status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn a_password_that_cannot_be_decrypted_is_left_empty() {
        let _env = crate::remote::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = dir("undecryptable");
        std::env::set_var("NEXIMUS_SSH_DIR", &d);
        let servers = vec![json!({ "id": "a", "host": "h.example", "passwordEnc": "x" })];
        let out = export(&servers, &[], &d, &|_| Err("no key".into()));
        std::env::remove_var("NEXIMUS_SSH_DIR");
        assert_eq!(out["servers"][0]["password"], "");
        assert_eq!(out["servers"][0]["keys"], json!([]));
        // no view given: the record itself
        assert_eq!(out["servers"][0]["view"]["host"], "h.example");
        let _ = std::fs::remove_dir_all(&d);
    }
}
