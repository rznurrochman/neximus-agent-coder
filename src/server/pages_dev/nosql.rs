//! Redis & MongoDB (web/js/nosql.js): the engine of src/nosql/ (clients, tunnels, the saved connections of the
//! "nosqlConnections" collection, the console's parsers, import / export) as the desktop's src/views/nosql.rs and
//! src/nosql/ui/ use it. Keys and values of Redis travel as text for showing and base64 ("b") for naming them back
//! exactly (they are bytes); MongoDB documents as extended JSON text.
//!
//! - `GET /api/nosql/state` the connections (and the SSH servers a tunnel can use); `POST /api/nosql/conns`,
//!   `PUT|DELETE /api/nosql/conns/{id}`, `POST /api/nosql/conns/test`, `POST /api/nosql/conns/{id}/dup`
//! - `POST /api/nosql/c/{id}/connect` {password?, trust?} -> {ok, version} | {hostKey} | {needPassword, error};
//!   `POST .../disconnect`; `GET .../dbs`; `GET .../colls?db`
//! - Redis: `GET .../keys`, `GET .../key`, `GET .../key/more`, `POST .../key/{string|change|create|rename|ttl|delete}`
//! - MongoDB: `POST .../find`, `POST .../docs/{insert|replace|delete}`, `GET .../indexes`,
//!   `POST .../indexes/{create|drop}`, `POST .../coll/{create|drop}`, `POST .../db/drop`
//! - `POST .../bulk {action: key.delete | doc.delete, ids, db, coll?}` -> `{results: [{id, ok, error?}]}` (one key
//!   or document per id: base64 key bytes, or `_id` as Extended JSON; docs/bulk-actions/BRIEF.md)
//! - `POST .../console`, `GET .../monitor`, `POST .../monitor/{kill|slowreset}`, `GET .../export`, `POST .../import`
use super::super::{on_ui, ApiError, ApiResult};
use super::{download, s, start_job};
use crate::app;
use crate::views::nosql::nscore::bson::{Bson, Doc};
use crate::views::nosql::nscore::ejson::{self, Mode};
use crate::views::nosql::nscore::manager::{self, Live, Opening};
use crate::views::nosql::nscore::mongo::Query;
use crate::views::nosql::nscore::records::{self, ConnInput, Kind, NoConn};
use crate::views::nosql::nscore::rvalue::{self, Change, RValue};
use crate::views::nosql::nscore::transfer::{self, ImportMode};
use crate::views::nosql::nscore::{console, redis, resp, Error as NsError, Res};
use crate::views::sql::sqlcore::tunnel::SshServer;
use axum::extract::{DefaultBodyLimit, Path, Query as Q};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub fn routes() -> Router {
    Router::new()
        .route("/api/nosql/state", get(state))
        .route("/api/nosql/conns", post(conn_create))
        .route("/api/nosql/conns/test", post(conn_test))
        .route("/api/nosql/conns/{id}", put(conn_update).delete(conn_delete))
        .route("/api/nosql/conns/{id}/dup", post(conn_dup))
        .route("/api/nosql/c/{id}/connect", post(connect))
        .route("/api/nosql/c/{id}/disconnect", post(disconnect))
        .route("/api/nosql/c/{id}/dbs", get(dbs))
        .route("/api/nosql/c/{id}/colls", get(colls))
        .route("/api/nosql/c/{id}/keys", get(keys))
        .route("/api/nosql/c/{id}/key", get(key_get))
        .route("/api/nosql/c/{id}/key/more", get(key_more))
        .route("/api/nosql/c/{id}/key/{op}", post(key_op))
        .route("/api/nosql/c/{id}/find", post(find))
        .route("/api/nosql/c/{id}/docs/{op}", post(docs_op))
        .route("/api/nosql/c/{id}/bulk", post(bulk))
        .route("/api/nosql/c/{id}/indexes", get(indexes))
        .route("/api/nosql/c/{id}/indexes/{op}", post(index_op))
        .route("/api/nosql/c/{id}/coll/{op}", post(coll_op))
        .route("/api/nosql/c/{id}/db/drop", post(db_drop))
        .route("/api/nosql/c/{id}/console", post(console_run))
        .route("/api/nosql/c/{id}/monitor", get(monitor))
        .route("/api/nosql/c/{id}/monitor/{op}", post(monitor_op))
        .route("/api/nosql/c/{id}/export", get(export))
        .route("/api/nosql/c/{id}/import", post(import).layer(DefaultBodyLimit::max(200 << 20)))
}

/// An error of the engine as the pages expect it.
fn err(e: NsError) -> ApiError {
    ApiError(StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST), e.message)
}

/// Runs work on the live connection `id`, off the async threads.
async fn with_live<T: Send + 'static>(id: String, f: impl FnOnce(Arc<Live>) -> Res<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(move || manager::live(&id).and_then(f)).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work failed on the server's side.".into()))?.map_err(err)
}

fn rec_of(id: &str) -> Option<NoConn> {
    app::with(|a| a.store.items(records::COLLECTION)).iter().map(NoConn::from_json).find(|c| c.id == id)
}

/// The record, for a change of data: refused on a read-only connection (production asks first, on the page).
async fn writable(id: &str) -> ApiResult<NoConn> {
    let i = id.to_string();
    let rec = on_ui(move || rec_of(&i)).await?.ok_or_else(|| ApiError::not_found("No such connection."))?;
    if rec.read_only {
        return Err(ApiError::bad("This connection is read-only (Edit the connection to change that)."));
    }
    Ok(rec)
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn unb64(v: &Value, k: &str) -> ApiResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s(v, k)).map_err(|_| ApiError::bad(format!("{k}: not base64")))
}

/// Bytes for the page: their text (invalid UTF-8 shown as such) and their exact base64.
fn bytes_json(b: &[u8]) -> Value {
    json!({ "t": String::from_utf8_lossy(b), "b": b64(b), "bin": std::str::from_utf8(b).is_err() })
}

// ---------- the saved connections ----------

fn conn_json(c: &NoConn) -> Value {
    let mut v = c.to_json();
    if let Some(o) = v.as_object_mut() {
        o.remove("passwordEnc");
    }
    v["hasPassword"] = json!(c.has_password());
    v["wantsPassword"] = json!(c.wants_password());
    v["address"] = json!(c.address());
    v["userLabel"] = json!(c.user_label());
    v["connected"] = json!(manager::is_connected(&c.id));
    v["connecting"] = json!(manager::is_connecting(&c.id));
    v["version"] = json!(manager::live(&c.id).ok().map(|l| l.version.clone()));
    v["via"] = json!(manager::live(&c.id).ok().and_then(|l| l.via.clone()));
    v
}

fn ssh_servers() -> Vec<Value> {
    app::with(|a| a.store.items("servers")).into_iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect()
}

async fn state() -> ApiResult<Json<Value>> {
    let (conns, servers) = on_ui(|| {
        let mut conns: Vec<NoConn> = app::with(|a| a.store.items(records::COLLECTION)).iter().map(NoConn::from_json).collect();
        conns.sort_by_key(|c| c.name.to_lowercase());
        (conns, ssh_servers())
    })
    .await?;
    let servers: Vec<Value> = servers.iter().map(|s| json!({ "id": s["id"], "name": s["name"], "host": s["host"], "username": s["username"] })).collect();
    Ok(Json(json!({ "conns": conns.iter().map(conn_json).collect::<Vec<_>>(), "servers": servers })))
}

fn input_of(b: &Value) -> ConnInput {
    ConnInput {
        kind: s(b, "kind"),
        name: s(b, "name"),
        color: s(b, "color"),
        host: s(b, "host"),
        port: s(b, "port"),
        user: s(b, "user"),
        password: s(b, "password"),
        save_password: b["savePassword"].as_bool().unwrap_or(true),
        database: s(b, "database"),
        url: s(b, "url"),
        tls: b["tls"].as_bool().unwrap_or(false),
        tls_insecure: b["tlsInsecure"].as_bool().unwrap_or(false),
        ca_file: s(b, "tlsCa"),
        cert_file: s(b, "tlsCert"),
        key_file: s(b, "tlsKey"),
        ssh_server_id: s(b, "sshServerId"),
        ssh_jump_server_id: s(b, "sshJumpServerId"),
        env: s(b, "env"),
        read_only: b["readOnly"].as_bool().unwrap_or(false),
    }
}

/// Saves a new or changed connection (as the desktop's connection dialog): the record, its password encrypted.
async fn save_conn(existing: Option<String>, b: Value) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let old = match &existing {
            Some(id) => Some(rec_of(id).ok_or_else(|| ApiError::not_found("No such connection."))?),
            None => None,
        };
        let (mut rec, password) = records::normalize(&input_of(&b), old.as_ref(), &ssh_servers()).map_err(err)?;
        records::set_password(&mut rec, &password).map_err(err)?;
        app::with(|a| a.store.put(records::COLLECTION, &rec.id, &rec.to_json()));
        // a connection that is open takes the read-only flag at once; other changes on the next connect
        manager::set_read_only(&rec.id, rec.read_only);
        Ok(conn_json(&rec))
    })
    .await?
    .map(Json)
}

async fn conn_create(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    save_conn(None, b).await
}

async fn conn_update(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    save_conn(Some(id), b).await
}

async fn conn_delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let i = id.clone();
    tokio::task::spawn_blocking(move || manager::disconnect(&i)).await.ok();
    on_ui(move || app::with(|a| a.store.delete(records::COLLECTION, &id))).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn conn_dup(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut c = rec_of(&id).ok_or_else(|| ApiError::not_found("No such connection."))?;
        c.id = records::uuid();
        c.name = format!("{} (copy)", c.name);
        c.raw["id"] = json!(c.id);
        app::with(|a| a.store.put(records::COLLECTION, &c.id, &c.to_json()));
        Ok(conn_json(&c))
    })
    .await?
    .map(Json)
}

/// The SSH server of a tunnel (with its jump server), passwords decrypted (as the desktop's tunnel_server).
fn tunnel_server(rec: &NoConn) -> Result<Option<SshServer>, String> {
    if rec.ssh_server_id.is_empty() {
        return Ok(None);
    }
    let get = |id: &str| -> Result<SshServer, String> {
        let server = app::with(|a| a.store.items("servers")).into_iter().find(|s| s["id"].as_str() == Some(id)).ok_or("The SSH server of the tunnel no longer exists.")?;
        let enc = server["passwordEnc"].as_str().unwrap_or("");
        let password = if enc.is_empty() { String::new() } else { crate::secrets::unprotect(enc).map_err(|_| format!("The saved password of {} could not be decrypted.", server["name"].as_str().unwrap_or("")))? };
        Ok(SshServer::from_json(&server, password))
    };
    let mut s = get(&rec.ssh_server_id)?;
    if !rec.ssh_jump_server_id.is_empty() {
        s.jump = Some(Box::new(get(&rec.ssh_jump_server_id).map_err(|e| e.replace("of the tunnel", "used as jump server"))?));
    }
    Ok(Some(s))
}

fn remember_host_keys(trusted: &[(String, String)]) {
    app::with(|a| {
        for (sid, fp) in trusted {
            if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(sid)) {
                s["knownHostKey"] = json!(fp);
                a.store.put("servers", sid, &s);
            }
        }
    });
}

/// An answer that asks the page for something (a host key to trust, a password) instead of failing.
fn ask(e: &NsError) -> Option<Value> {
    if let Some(hk) = &e.host_key {
        return Some(json!({ "ok": false, "hostKey": { "fingerprint": hk.fingerprint, "keyType": hk.key_type, "host": hk.host, "port": hk.port, "changed": hk.changed } }));
    }
    (e.status == 401).then(|| json!({ "ok": false, "needPassword": true, "error": e.message }))
}

fn trust_of(b: &Value) -> Vec<String> {
    b["trust"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

async fn connect(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let i = id.clone();
    let (rec, server, saved) = on_ui(move || -> ApiResult<_> {
        let rec = rec_of(&i).ok_or_else(|| ApiError::not_found("No such connection."))?;
        crate::views::sort::touch(records::COLLECTION, &i);
        let server = tunnel_server(&rec).map_err(ApiError::bad)?;
        let saved = if rec.has_password() { Some(crate::secrets::unprotect(&rec.password_enc).map_err(|_| ApiError::bad("The saved password could not be decrypted (was it saved by another user of this machine?). Edit the connection and type it again."))?) } else { None };
        Ok((rec, server, saved))
    })
    .await??;
    let typed = s(&b, "password");
    if rec.wants_password() && typed.is_empty() {
        return Ok(Json(json!({ "ok": false, "needPassword": true, "error": "" })));
    }
    let password = if typed.is_empty() { saved.unwrap_or_default() } else { typed };
    let o = Opening { password, server, trust: trust_of(&b) };
    let r = tokio::task::spawn_blocking(move || manager::connect(&rec, &o)).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "Connecting failed.".into()))?;
    match r {
        Ok((version, trusted)) => {
            on_ui(move || remember_host_keys(&trusted)).await?;
            Ok(Json(json!({ "ok": true, "version": version })))
        }
        Err(e) => ask(&e).map(Json).ok_or_else(|| err(e)),
    }
}

/// Tries the connection of the dialog without saving it.
async fn conn_test(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let b2 = b.clone();
    let (rec, password, server) = on_ui(move || -> ApiResult<_> {
        let existing = Some(s(&b2, "id")).filter(|i| !i.is_empty()).and_then(|i| rec_of(&i));
        let (rec, mut password) = records::normalize(&input_of(&b2), existing.as_ref(), &ssh_servers()).map_err(err)?;
        if password.is_empty() && rec.has_password() {
            password = crate::secrets::unprotect(&rec.password_enc).unwrap_or_default();
        }
        let server = tunnel_server(&rec).map_err(ApiError::bad)?;
        Ok((rec, password, server))
    })
    .await??;
    let o = Opening { password, server, trust: trust_of(&b) };
    let r = tokio::task::spawn_blocking(move || manager::test(&rec, &o)).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The test failed.".into()))?;
    match r {
        Ok((version, via, trusted)) => {
            on_ui(move || remember_host_keys(&trusted)).await?;
            Ok(Json(json!({ "ok": true, "version": version, "via": via })))
        }
        Err(e) => ask(&e).map(Json).ok_or_else(|| err(e)),
    }
}

async fn disconnect(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    tokio::task::spawn_blocking(move || manager::disconnect(&id)).await.ok();
    Ok(Json(json!({ "ok": true })))
}

// ---------- databases and collections ----------

async fn dbs(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    with_live(id, |l| match l.kind {
        Kind::Redis => {
            let (n, list) = l.redis(None, |r| r.databases())?;
            Ok(json!({ "kind": "redis", "count": n, "dbs": list }))
        }
        Kind::Mongo => {
            let mut list = l.mongo(|m| m.databases())?;
            // the default database shows even before it has data
            let def = l.default_db();
            if !list.iter().any(|x| x.0 == def) {
                list.push((def.clone(), 0));
            }
            list.sort_by(|a, b| a.0.cmp(&b.0));
            Ok(json!({ "kind": "mongo", "dbs": list, "default": def }))
        }
    })
    .await
    .map(Json)
}

async fn colls(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let db = q.get("db").cloned().unwrap_or_default();
    with_live(id, move |l| {
        l.mongo(|m| {
            let mut out = Vec::new();
            for c in m.collections(&db)? {
                let name = c.str("name").unwrap_or("").to_string();
                let kind = c.str("type").unwrap_or("collection").to_string();
                // counts from metadata: cheap; views have none
                let count = if kind == "collection" && out.len() < 300 { m.estimated_count(&db, &name).ok() } else { None };
                out.push(json!({ "name": name, "kind": kind, "count": count }));
            }
            out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!(out))
        })
    })
    .await
    .map(Json)
}

// ---------- Redis keys ----------

fn db_of(q: &HashMap<String, String>) -> u32 {
    q.get("db").and_then(|d| d.parse().ok()).unwrap_or(0)
}

/// A page of keys by SCAN (about 500, or 1.5 s of scanning), with their type, TTL and memory.
async fn keys(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let db = db_of(&q);
    let pattern = q.get("pattern").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).unwrap_or_else(|| "*".into());
    let type_ = q.get("type").cloned().unwrap_or_default();
    let cursor = q.get("cursor").cloned().filter(|c| !c.is_empty()).unwrap_or_else(|| "0".into());
    with_live(id, move |l| {
        l.redis(Some(db), |c| {
            let start = std::time::Instant::now();
            let mut cur = cursor;
            let mut keys: Vec<Vec<u8>> = Vec::new();
            let mut rounds = 0;
            loop {
                let (next, found) = c.scan(&cur, &pattern, 1000, &type_)?;
                keys.extend(found);
                cur = next;
                rounds += 1;
                if cur == "0" || keys.len() >= 500 || rounds >= 500 || start.elapsed().as_millis() > 1500 {
                    break;
                }
            }
            keys.sort();
            keys.dedup();
            let mut infos = Vec::new();
            for chunk in keys.chunks(200) {
                infos.extend(c.key_infos(chunk, true)?);
            }
            let list: Vec<Value> = infos.iter().filter(|i| i.type_ != "none").map(|i| json!({ "key": bytes_json(&i.key), "type": i.type_, "ttl": i.ttl_ms, "ttlText": redis::ttl_text(i.ttl_ms), "memory": i.memory })).collect();
            Ok(json!({ "cursor": cur, "keys": list }))
        })
    })
    .await
    .map(Json)
}

fn value_json(v: &RValue) -> Value {
    let pairs = |items: &[(Vec<u8>, Vec<u8>)]| items.iter().map(|(a, b)| json!([bytes_json(a), bytes_json(b)])).collect::<Vec<_>>();
    let mut out = match v {
        RValue::Str { bytes, total } => json!({ "kind": "string", "value": bytes_json(bytes), "total": total, "cut": (*total as usize) > bytes.len(), "pretty": rvalue::pretty_json(bytes) }),
        RValue::Hash { items, cursor, total } => json!({ "kind": "hash", "items": pairs(items), "cursor": cursor, "total": total }),
        RValue::List { items, start, total } => json!({ "kind": "list", "items": items.iter().map(|x| bytes_json(x)).collect::<Vec<_>>(), "start": start, "total": total }),
        RValue::Set { items, cursor, total } => json!({ "kind": "set", "items": items.iter().map(|x| bytes_json(x)).collect::<Vec<_>>(), "cursor": cursor, "total": total }),
        RValue::ZSet { items, start, total } => json!({ "kind": "zset", "items": items.iter().map(|(m, sc)| json!([bytes_json(m), sc, rvalue::score_text(*sc)])).collect::<Vec<_>>(), "start": start, "total": total }),
        RValue::Stream { items, total, last } => json!({ "kind": "stream", "items": items.iter().map(|(id, f)| json!([id, pairs(f)])).collect::<Vec<_>>(), "total": total, "last": last }),
        RValue::Json(t) => json!({ "kind": "json", "text": t, "pretty": rvalue::pretty_json(t.as_bytes()) }),
        RValue::Other(t) => json!({ "kind": "other", "type": t }),
    };
    out["more"] = json!(v.has_more());
    out
}

async fn key_get(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let db = db_of(&q);
    let key = base64::engine::general_purpose::STANDARD.decode(q.get("b").map(String::as_str).unwrap_or("")).map_err(|_| ApiError::bad("b: not base64"))?;
    with_live(id, move |l| {
        l.redis(Some(db), |c| {
            let info = c.key_infos(std::slice::from_ref(&key), true)?.into_iter().next().unwrap_or_default();
            if info.type_ == "none" || info.type_.is_empty() {
                return Err(NsError::new(404, "This key does not exist any more."));
            }
            let v = rvalue::read(c, &key, &info.type_)?;
            Ok(json!({ "key": bytes_json(&key), "type": info.type_, "ttl": info.ttl_ms, "ttlText": redis::ttl_text(info.ttl_ms), "memory": info.memory, "value": value_json(&v) }))
        })
    })
    .await
    .map(Json)
}

/// The next page of a value: the page says where it is (a SCAN cursor, an offset, a stream id).
async fn key_more(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let db = db_of(&q);
    let key = base64::engine::general_purpose::STANDARD.decode(q.get("b").map(String::as_str).unwrap_or("")).map_err(|_| ApiError::bad("b: not base64"))?;
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    let total: i64 = g("total").parse().unwrap_or(0);
    let offset: i64 = g("offset").parse().unwrap_or(0);
    let at = match g("kind").as_str() {
        "hash" => RValue::Hash { items: vec![], cursor: g("cursor"), total },
        "set" => RValue::Set { items: vec![], cursor: g("cursor"), total },
        "list" => RValue::List { items: vec![], start: offset, total },
        "zset" => RValue::ZSet { items: vec![], start: offset, total },
        "stream" => RValue::Stream { items: vec![], total, last: Some(g("last")).filter(|x| !x.is_empty()) },
        _ => return Err(ApiError::bad("This value has no more pages.")),
    };
    with_live(id, move |l| l.redis(Some(db), |c| rvalue::more(c, &key, &at, false)).map(|v| value_json(&v))).await.map(Json)
}

fn text_bytes(v: &Value, k: &str) -> Vec<u8> {
    s(v, k).into_bytes()
}

fn opt_b64(v: &Value, k: &str) -> ApiResult<Option<Vec<u8>>> {
    if v[k].is_null() || s(v, k).is_empty() {
        Ok(None)
    } else {
        unb64(v, k).map(Some)
    }
}

fn score(v: &Value) -> ApiResult<f64> {
    v["score"].as_f64().or_else(|| s(v, "score").trim().parse().ok()).ok_or_else(|| ApiError::bad("The score must be a number."))
}

/// A change of the browser: string (a whole string), change (an item), create, rename, ttl, delete.
async fn key_op(Path((id, op)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    let db = b["db"].as_u64().unwrap_or(0) as u32;
    match op.as_str() {
        "string" => {
            let key = unb64(&b, "b")?;
            let value = text_bytes(&b, "value");
            with_live(id, move |l| l.redis(Some(db), |c| rvalue::set_string(c, &key, &value))).await?;
        }
        "change" => {
            let key = unb64(&b, "b")?;
            let ch = &b["change"];
            let change = match s(ch, "op").as_str() {
                "hset" => Change::HashSet(opt_b64(ch, "old")?, text_bytes(ch, "field"), text_bytes(ch, "value")),
                "hdel" => Change::HashDel(unb64(ch, "field")?),
                "lset" => Change::ListSet(ch["index"].as_i64().unwrap_or(0), text_bytes(ch, "value")),
                "lpush" => Change::ListPush(ch["head"].as_bool().unwrap_or(false), text_bytes(ch, "value")),
                "ldel" => Change::ListDel(ch["index"].as_i64().unwrap_or(0)),
                "sadd" => Change::SetAdd(opt_b64(ch, "old")?, text_bytes(ch, "member")),
                "sdel" => Change::SetDel(unb64(ch, "member")?),
                "zadd" => Change::ZAdd(opt_b64(ch, "old")?, text_bytes(ch, "member"), score(ch)?),
                "zdel" => Change::ZDel(unb64(ch, "member")?),
                "xadd" => {
                    let fields: Vec<(Vec<u8>, Vec<u8>)> = ch["fields"].as_array().into_iter().flatten().map(|p| (s(p, "k").into_bytes(), s(p, "v").into_bytes())).filter(|(k, _)| !k.is_empty()).collect();
                    if fields.is_empty() {
                        return Err(ApiError::bad("An entry needs at least one field."));
                    }
                    Change::XAdd(if s(ch, "id").trim().is_empty() { "*".into() } else { s(ch, "id").trim().to_string() }, fields)
                }
                "xdel" => Change::XDel(s(ch, "id")),
                _ => return Err(ApiError::bad("Unknown change.")),
            };
            with_live(id, move |l| l.redis(Some(db), |c| rvalue::apply(c, &key, &change))).await?;
        }
        "create" => {
            let key = text_bytes(&b, "key");
            if key.is_empty() {
                return Err(ApiError::bad("Type the key's name."));
            }
            let (type_, a, b2) = (s(&b, "type"), text_bytes(&b, "a"), text_bytes(&b, "b2"));
            let ttl = b["ttl"].as_i64().or_else(|| s(&b, "ttl").trim().parse().ok());
            with_live(id, move |l| l.redis(Some(db), |c| rvalue::create(c, &key, &type_, &a, &b2, ttl))).await?;
        }
        "rename" => {
            let (from, to) = (unb64(&b, "b")?, text_bytes(&b, "to"));
            if to.is_empty() {
                return Err(ApiError::bad("Type the new name."));
            }
            let replace = b["replace"].as_bool().unwrap_or(false);
            let to2 = to.clone();
            with_live(id, move |l| l.redis(Some(db), |c| rvalue::rename(c, &from, &to2, replace))).await?;
            return Ok(Json(json!({ "ok": true, "key": bytes_json(&to) })));
        }
        "ttl" => {
            let key = unb64(&b, "b")?;
            let secs = b["secs"].as_i64().or_else(|| s(&b, "secs").trim().parse().ok()).filter(|x| *x > 0);
            with_live(id, move |l| l.redis(Some(db), |c| rvalue::set_ttl(c, &key, secs))).await?;
        }
        "delete" => {
            let keys: Vec<Vec<u8>> = b["keys"].as_array().into_iter().flatten().filter_map(|k| k.as_str().and_then(|t| base64::engine::general_purpose::STANDARD.decode(t).ok())).collect();
            let n = with_live(id, move |l| l.redis(Some(db), |c| rvalue::delete(c, &keys))).await?;
            return Ok(Json(json!({ "ok": true, "deleted": n })));
        }
        _ => return Err(ApiError::not_found("Unknown action.")),
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------- MongoDB documents ----------

fn doc_of(v: &Value, k: &str, what: &str) -> ApiResult<Doc> {
    let t = s(v, k);
    if t.trim().is_empty() {
        return Ok(Doc::new());
    }
    ejson::parse_doc(&t).map_err(|e| ApiError::bad(format!("{what}: {e}")))
}

/// A document for the page: its _id (canonical, to name it back), its text (relaxed, pretty) and the shell look.
fn doc_json(d: &Doc) -> Value {
    json!({
        "id": d.get("_id").map(|i| ejson::write(i, Mode::Canonical, None)),
        "text": ejson::write_doc(d, Mode::Relaxed, Some(2)),
        "shell": ejson::write_doc(d, Mode::Shell, Some(2)),
        "cells": d.keys().map(|k| (k.to_string(), json!(d.get(k).map(|v| ejson::brief(v, 300)).unwrap_or_default()))).collect::<serde_json::Map<_, _>>(),
    })
}

async fn find(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let (db, coll) = (s(&b, "db"), s(&b, "coll"));
    let q = Query {
        filter: doc_of(&b, "filter", "Filter")?,
        projection: doc_of(&b, "projection", "Projection")?,
        sort: doc_of(&b, "sort", "Sort")?,
        skip: b["skip"].as_i64().unwrap_or(0).max(0),
        limit: b["limit"].as_i64().unwrap_or(50).clamp(1, 1000),
    };
    let want_count = b["count"].as_bool().unwrap_or(true);
    with_live(id, move |l| {
        l.mongo(|m| {
            let docs = m.find(&db, &coll, &q)?;
            let count = if want_count { m.count(&db, &coll, &q.filter).ok() } else { None };
            // the columns: the top-level fields, in the order they first come
            let mut cols: Vec<String> = Vec::new();
            for d in &docs {
                for k in d.keys() {
                    if !cols.iter().any(|c| c == k) && cols.len() < 60 {
                        cols.push(k.to_string());
                    }
                }
            }
            Ok(json!({ "docs": docs.iter().map(doc_json).collect::<Vec<_>>(), "columns": cols, "count": count }))
        })
    })
    .await
    .map(Json)
}

fn id_of(v: &Value) -> ApiResult<Bson> {
    ejson::parse(v.as_str().unwrap_or("")).map_err(|e| ApiError::bad(format!("_id: {e}")))
}

async fn docs_op(Path((id, op)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    let (db, coll) = (s(&b, "db"), s(&b, "coll"));
    match op.as_str() {
        "insert" => {
            let t = s(&b, "text");
            let docs = if b["many"].as_bool().unwrap_or(false) { ejson::parse_many(&t) } else { ejson::parse_doc(&t).map(|d| vec![d]) }.map_err(|e| ApiError::bad(format!("Document: {e}")))?;
            let n = with_live(id, move |l| l.mongo(|m| m.insert(&db, &coll, docs))).await?;
            Ok(Json(json!({ "inserted": n })))
        }
        "replace" => {
            let key = id_of(&b["id"])?;
            let mut doc = ejson::parse_doc(&s(&b, "text")).map_err(|e| ApiError::bad(format!("Document: {e}")))?;
            // (the _id stays the document's own)
            doc.remove("_id");
            let ok = with_live(id, move |l| l.mongo(|m| m.replace(&db, &coll, key, doc))).await?;
            if !ok {
                return Err(ApiError::not_found("No document with this _id any more."));
            }
            Ok(Json(json!({ "ok": true })))
        }
        "delete" => {
            let ids: Vec<Bson> = b["ids"].as_array().into_iter().flatten().map(id_of).collect::<ApiResult<_>>()?;
            if ids.is_empty() {
                return Err(ApiError::bad("No document chosen."));
            }
            let filter = Doc::new().with("_id", Doc::new().with("$in", Bson::Array(ids)));
            let n = with_live(id, move |l| l.mongo(|m| m.delete(&db, &coll, filter, true))).await?;
            Ok(Json(json!({ "deleted": n })))
        }
        _ => Err(ApiError::not_found("Unknown action.")),
    }
}

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
const BULK_MAX: usize = 500;

/// `POST /api/nosql/c/{id}/bulk {action, ids, db, coll?}` -> `{results: [{id, ok, error?}]}`, one per id in order:
/// `key.delete` (ids: base64 key bytes, `db` the Redis database) or `doc.delete` (ids: `_id` as Extended JSON, in
/// `db`.`coll`). Refused on a read-only connection, like the single deletes; each id is deleted on its own.
async fn bulk(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    use crate::views::nosql::nscore::bulkops;
    let action = s(&b, "action");
    let ids: Vec<String> = b["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(ApiError::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    if action != "key.delete" && action != "doc.delete" {
        return Err(ApiError::bad(format!("Unknown action \"{action}\".")));
    }
    writable(&id).await?;
    let (rdb, db, coll) = (b["db"].as_u64().unwrap_or(0) as u32, s(&b, "db"), s(&b, "coll"));
    let results = with_live(id, move |l| {
        let mut out = Vec::new();
        for i in &ids {
            let r = if action == "key.delete" {
                bulkops::parse_key_id(i).and_then(|k| l.redis(Some(rdb), |c| bulkops::delete_key(c, &k)))
            } else {
                l.mongo(|m| bulkops::delete_doc(m, &db, &coll, i))
            };
            out.push(match r {
                Ok(_) => json!({ "id": i, "ok": true }),
                Err(e) => json!({ "id": i, "ok": false, "error": e.message }),
            });
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

async fn indexes(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let (db, coll) = (q.get("db").cloned().unwrap_or_default(), q.get("coll").cloned().unwrap_or_default());
    with_live(id, move |l| {
        l.mongo(|m| {
            let list = m.indexes(&db, &coll)?;
            Ok(json!(list
                .iter()
                .map(|ix| {
                    let mut flags = Vec::new();
                    for f in ["unique", "sparse", "hidden"] {
                        if ix.bool(f) == Some(true) {
                            flags.push(f.to_string());
                        }
                    }
                    if let Some(t) = ix.int("expireAfterSeconds") {
                        flags.push(format!("TTL {t} s"));
                    }
                    if let Some(p) = ix.doc("partialFilterExpression") {
                        flags.push(format!("partial {}", ejson::write_doc(p, Mode::Shell, None)));
                    }
                    json!({ "name": ix.str("name").unwrap_or(""), "keys": ix.doc("key").map(|k| ejson::write_doc(k, Mode::Shell, None)).unwrap_or_default(), "flags": flags.join(" · ") })
                })
                .collect::<Vec<_>>()))
        })
    })
    .await
    .map(Json)
}

async fn index_op(Path((id, op)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    let (db, coll) = (s(&b, "db"), s(&b, "coll"));
    match op.as_str() {
        "create" => {
            let keys = doc_of(&b, "keys", "Keys")?;
            if keys.is_empty() {
                return Err(ApiError::bad("Keys: { field: 1 } or { field: -1 }."));
            }
            let options = doc_of(&b, "options", "Options")?;
            let name = with_live(id, move |l| l.mongo(|m| m.create_index(&db, &coll, keys, options))).await?;
            Ok(Json(json!({ "name": name })))
        }
        "drop" => {
            let name = s(&b, "name");
            with_live(id, move |l| l.mongo(|m| m.drop_index(&db, &coll, &name))).await?;
            Ok(Json(json!({ "ok": true })))
        }
        _ => Err(ApiError::not_found("Unknown action.")),
    }
}

async fn coll_op(Path((id, op)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    let (db, name) = (s(&b, "db"), s(&b, "name").trim().to_string());
    if name.is_empty() {
        return Err(ApiError::bad("Type the collection's name."));
    }
    match op.as_str() {
        "create" => with_live(id, move |l| l.mongo(|m| m.create_collection(&db, &name, Doc::new()))).await?,
        "drop" => with_live(id, move |l| l.mongo(|m| m.drop_collection(&db, &name))).await?,
        _ => return Err(ApiError::not_found("Unknown action.")),
    }
    Ok(Json(json!({ "ok": true })))
}

async fn db_drop(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    let db = s(&b, "db");
    with_live(id, move |l| l.mongo(|m| m.drop_database(&db))).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- the console ----------

/// The page's console limit of documents (as the desktop's).
const MAX_DOCS: usize = 500;

async fn console_run(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let text = s(&b, "input").trim().to_string();
    if text.is_empty() {
        return Err(ApiError::bad("Type a command."));
    }
    let i = id.clone();
    let rec = on_ui(move || rec_of(&i)).await?.ok_or_else(|| ApiError::not_found("No such connection."))?;
    let started = std::time::Instant::now();
    match rec.kind {
        Kind::Redis => {
            let cmds = console::parse_redis(&text).map_err(err)?;
            for c in &cmds {
                let name = String::from_utf8_lossy(&c[0]).to_string();
                if let Some(why) = redis::blocked_in_console(&name) {
                    return Err(ApiError::bad(format!("{}: {why}", name.to_uppercase())));
                }
            }
            if cmds.iter().any(|c| redis::writes(&String::from_utf8_lossy(&c[0]))) && rec.read_only {
                return Err(ApiError::bad("This connection is read-only (Edit the connection to change that)."));
            }
            let (out, db) = with_live(id, |l| {
                let out = l.console(|c| {
                    let mut out = Vec::new();
                    for a in cmds {
                        let line = a.iter().map(|x| resp::quote_arg(x)).collect::<Vec<_>>().join(" ");
                        let r = c.cmd(&a)?;
                        if String::from_utf8_lossy(&a[0]).eq_ignore_ascii_case("select") && !r.is_error() {
                            if let Ok(n) = String::from_utf8_lossy(a.get(1).map(|x| x.as_slice()).unwrap_or(b"0")).parse::<u32>() {
                                c.db = n;
                            }
                        }
                        out.push(json!({ "cmd": line, "text": resp::render(&r), "error": r.is_error() }));
                    }
                    Ok(out)
                })?;
                Ok((out, l.console_db()))
            })
            .await?;
            Ok(Json(json!({ "kind": "redis", "results": out, "db": db, "ms": started.elapsed().as_millis() as u64 })))
        }
        Kind::Mongo => {
            let op = console::parse_mongo(&text).map_err(err)?;
            if op.writes() && rec.read_only {
                return Err(ApiError::bad("This connection is read-only (Edit the connection to change that)."));
            }
            let db = s(&b, "db");
            let r = with_live(id, move |l| {
                let db = if db.is_empty() { l.default_db() } else { db };
                l.mongo(|m| console::run_mongo(m, &db, op, MAX_DOCS))
            })
            .await?;
            let mut cols: Vec<String> = Vec::new();
            for d in &r.docs {
                for k in d.keys() {
                    if !cols.iter().any(|c| c == k) && cols.len() < 60 {
                        cols.push(k.to_string());
                    }
                }
            }
            Ok(Json(json!({ "kind": "mongo", "docs": r.docs.iter().map(doc_json).collect::<Vec<_>>(), "columns": cols, "note": r.note, "more": r.more, "newDb": r.new_db, "ms": started.elapsed().as_millis() as u64 })))
        }
    }
}

// ---------- the monitor ----------

fn bson_num(d: &Doc, path: &str) -> f64 {
    d.path(path).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

/// A reading of the server (the page polls it and draws the rates from two readings, as the desktop's monitor).
async fn monitor(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    with_live(id, |l| match l.kind {
        Kind::Redis => {
            // its own client: the browser and the console stay usable meanwhile
            let mut r = l.new_redis()?;
            let replies = r.pipeline(&[vec![b"INFO".to_vec(), b"everything".to_vec()], vec![b"SLOWLOG".to_vec(), b"GET".to_vec(), b"50".to_vec()], vec![b"CLIENT".to_vec(), b"LIST".to_vec()]]);
            let replies = match replies {
                Ok(x) => x,
                Err(e) => {
                    r.close();
                    return Err(e);
                }
            };
            let info = match &replies[0] {
                resp::Reply::Error(_) => r.call(&["INFO"])?.text().unwrap_or_default(),
                x => x.text().unwrap_or_default(),
            };
            r.close();
            let st = redis::stats(&info);
            let slow: Vec<Value> = if replies[1].is_error() { vec![] } else { redis::parse_slowlog(&replies[1]).iter().map(|e| json!({ "id": e.id, "at": e.at, "micros": e.micros, "command": e.command, "client": e.client, "name": e.name })).collect() };
            let clients: Vec<Value> = if replies[2].is_error() { vec![] } else { redis::parse_client_list(&replies[2].text().unwrap_or_default()).iter().map(|c| Value::Object(c.iter().map(|(k, v)| (k.clone(), json!(v))).collect())).collect() };
            Ok(json!({
                "kind": "redis", "clientsAllowed": !replies[2].is_error(),
                "stats": { "version": st.version, "mode": st.mode, "role": st.role, "uptime": st.uptime, "clients": st.clients, "blocked": st.blocked, "usedMemory": st.used_memory, "peakMemory": st.peak_memory, "maxMemory": st.max_memory, "rss": st.rss, "frag": st.frag, "ops": st.ops, "hits": st.hits, "misses": st.misses, "hitRate": st.hit_rate(), "commands": st.commands, "netIn": st.net_in, "netOut": st.net_out, "evicted": st.evicted, "expired": st.expired, "keyspace": st.keyspace },
                "slow": slow, "clients": clients,
            }))
        }
        Kind::Mongo => {
            let mut m = l.new_mongo()?;
            let status = m.server_status();
            let ops = m.current_ops();
            m.close();
            let status = status?;
            let n = |p: &str| bson_num(&status, p);
            let counters: serde_json::Map<String, Value> = ["insert", "query", "update", "delete", "getmore", "command"].iter().map(|k| (k.to_string(), json!(n(&format!("opcounters.{k}"))))).collect();
            let (ops, ops_error) = match ops {
                Ok(o) => (o, None),
                Err(e) => (vec![], Some(e.message)),
            };
            let ops: Vec<Value> = ops
                .iter()
                .map(|o| {
                    let what = o.doc("command").map(|c| ejson::write_doc(c, Mode::Shell, None)).or_else(|| o.doc("query").map(|c| ejson::write_doc(c, Mode::Shell, None))).unwrap_or_default();
                    json!({ "opid": o.get("opid").map(|x| ejson::write(x, Mode::Canonical, None)), "opidText": o.get("opid").map(|x| ejson::write(x, Mode::Shell, None)), "op": o.str("op"), "ns": o.str("ns"), "secs": o.int("secs_running"), "client": o.str("client").or(o.str("client_s")), "desc": o.str("desc"), "command": what })
                })
                .collect();
            Ok(json!({
                "kind": "mongo",
                "status": { "version": status.str("version"), "host": status.str("host"), "process": status.str("process"), "uptime": n("uptime"), "connections": n("connections.current"), "available": n("connections.available"), "resident": n("mem.resident"), "virtual": n("mem.virtual"), "bytesIn": n("network.bytesIn"), "bytesOut": n("network.bytesOut"), "opcounters": counters },
                "ops": ops, "opsError": ops_error,
            }))
        }
    })
    .await
    .map(Json)
}

async fn monitor_op(Path((id, op)): Path<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    writable(&id).await?;
    match op.as_str() {
        "kill" => {
            let client = s(&b, "client");
            let opid = s(&b, "opid");
            with_live(id, move |l| match l.kind {
                Kind::Redis => l.redis(None, |r| r.call(&["CLIENT", "KILL", "ID", &client]).map(|_| ())),
                Kind::Mongo => {
                    let op = ejson::parse(&opid).map_err(|e| NsError::new(400, format!("opid: {e}")))?;
                    l.mongo(|m| m.kill_op(op))
                }
            })
            .await?;
        }
        "slowreset" => with_live(id, |l| l.redis(None, |r| r.call(&["SLOWLOG", "RESET"]).map(|_| ()))).await?,
        _ => return Err(ApiError::not_found("Unknown action.")),
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------- import / export ----------

fn file_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// A download of the keys of a Redis database (by pattern) or of the documents of a collection (by filter), in
/// the desktop's formats.
async fn export(Path(id): Path<String>, Q(q): Q<HashMap<String, String>>) -> ApiResult<Response> {
    let i = id.clone();
    let rec = on_ui(move || rec_of(&i)).await?.ok_or_else(|| ApiError::not_found("No such connection."))?;
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    let abort = std::sync::atomic::AtomicBool::new(false);
    match rec.kind {
        Kind::Redis => {
            let db = db_of(&q);
            let pattern = Some(g("pattern").trim().to_string()).filter(|p| !p.is_empty()).unwrap_or_else(|| "*".into());
            let (n, data) = with_live(id, move |l| {
                let mut c = l.new_redis()?;
                if db != 0 {
                    c.select(db)?;
                }
                let mut out = Vec::new();
                let n = transfer::export_redis(&mut c, &pattern, &mut out, &abort, &|_| {});
                c.close();
                Ok((n?, out))
            })
            .await?;
            let _ = n;
            Ok(download(&format!("{}-db{db}-keys.json", file_name(&rec.name)), "application/json", data))
        }
        Kind::Mongo => {
            let (db, coll) = (g("db"), g("coll"));
            let filter = if g("filter").trim().is_empty() { Doc::new() } else { ejson::parse_doc(&g("filter")).map_err(|e| ApiError::bad(format!("Filter: {e}")))? };
            let mode = if g("mode") == "canonical" { Mode::Canonical } else { Mode::Relaxed };
            let lines = g("lines") == "1";
            let name = format!("{}.{}.{}", file_name(&db), file_name(&coll), if lines { "jsonl" } else { "json" });
            let data = with_live(id, move |l| {
                let mut m = l.new_mongo()?;
                let mut out = Vec::new();
                let r = transfer::export_mongo(&mut m, &db, &coll, filter, mode, lines, &mut out, &abort, &|_| {});
                m.close();
                r.map(|_| out)
            })
            .await?;
            Ok(download(&name, "application/json", data))
        }
    }
}

/// An import (a job: its progress counts what was written). Redis: {db, text, replace}; MongoDB: {db, coll, text,
/// upsert, drop}.
async fn import(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let rec = writable(&id).await?;
    let text = s(&b, "text");
    let live = tokio::task::spawn_blocking({
        let id = id.clone();
        move || manager::live(&id)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "Import failed.".into()))?
    .map_err(err)?;
    let job = match rec.kind {
        Kind::Redis => {
            let entries = transfer::redis_entries(&text).map_err(err)?;
            let db = b["db"].as_u64().unwrap_or(0) as u32;
            let replace = b["replace"].as_bool().unwrap_or(false);
            start_job(move |job| {
                let mut c = live.new_redis().map_err(|e| e.message)?;
                if db != 0 {
                    c.select(db).map_err(|e| e.message)?;
                }
                let total = entries.len();
                let r = transfer::import_redis(&mut c, &entries, replace, &job.cancel, &|n| job.progress(json!({ "done": n, "total": total })));
                c.close();
                let (written, skipped) = r.map_err(|e| e.message)?;
                Ok(json!({ "written": written, "skipped": skipped, "total": total }))
            })
        }
        Kind::Mongo => {
            let (db, coll) = (s(&b, "db"), s(&b, "coll"));
            if coll.trim().is_empty() {
                return Err(ApiError::bad("Choose the collection to import into."));
            }
            let docs = ejson::parse_many(&text).map_err(|e| ApiError::bad(format!("Documents: {e}")))?;
            let mode = if b["upsert"].as_bool().unwrap_or(false) { ImportMode::Upsert } else { ImportMode::Insert };
            let drop = b["drop"].as_bool().unwrap_or(false);
            start_job(move |job| {
                let mut m = live.new_mongo().map_err(|e| e.message)?;
                let total = docs.len();
                let r = (|| {
                    if drop {
                        // (a collection that does not exist is fine)
                        let _ = m.drop_collection(&db, &coll);
                    }
                    transfer::import_mongo(&mut m, &db, &coll, docs, mode, &job.cancel, &|n| job.progress(json!({ "done": n, "total": total })))
                })();
                m.close();
                let n = r.map_err(|e| e.message)?;
                Ok(json!({ "written": n, "total": total }))
            })
        }
    };
    Ok(Json(json!({ "job": job })))
}
