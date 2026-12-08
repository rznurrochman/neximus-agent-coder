//! The Vault menu of the web version (web/js/vault.js): the saved logins and other secrets of src/vault, the links
//! of the SSH servers / SQL / Redis-MongoDB connections that take their login from an item, and the agents' nx-vault
//! requests (answered from any page: /ws/events carries them as "vaultRequests").
//!
//!   GET    /api/vault                              {items: [summary], folders, tags, kinds, linkable}
//!   GET    /api/vault/kinds                        the kinds and their fields
//!   POST   /api/vault/items                        save (new without id) -> summary
//!   PUT    /api/vault/items/{id}                   save -> summary
//!   DELETE /api/vault/items/{id}                   -> {item: summary, undo: id} (kept here for Undo)
//!   POST   /api/vault/items/{id}/restore           Undo of a delete -> summary
//!   POST   /api/vault/bulk                         {action: delete, ids} -> {results: [{id, ok, error?}]}
//!   POST   /api/vault/items/{id}/reveal            the item with its secrets, and its linked records
//!   GET    /api/vault/items/{id}/linked            [{collection, label, id, name}]
//!   POST   /api/vault/items/{id}/history           the old values, in plain text
//!   POST   /api/vault/items/{id}/history/{i}/restore
//!   PUT    /api/vault/items/{id}/agents            {agents: [agent id]} (allowed always) -> summary
//!   POST   /api/vault/generate                     GenOptions -> {password}
//!   POST   /api/vault/import?folder=F              a browser's CSV as the body -> {imported}
//!   GET    /api/vault/export                       the browser CSV, as a download
//!   GET    /api/vault/login-choices                the items that can give a login (the pickers of other menus)
//!   POST   /api/vault/link                         {collection, recordId, itemId | null} -> the record (no secret)
//!   POST   /api/vault/expand                       {text} -> {text} with its {{vault:name.field}} filled in
//!   GET    /api/vault/requests                     the agents' requests waiting for the user
//!   POST   /api/vault/requests/{id}                {decision: once | always | deny}
//!   GET    /api/vault/log  DELETE /api/vault/log   what the agents asked, and the answers
//!
//! Secrets travel only in answers to POST (the origin check of writes applies) marked no-store. The store is opened
//! on a blocking thread for each call (SQLite: the app's thread is not needed for the Vault's collections).
use super::{ApiError, ApiResult};
use crate::store::Store;
use crate::vault::{self, access};
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

pub fn routes() -> Router {
    Router::new()
        .route("/api/vault", get(list))
        .route("/api/vault/kinds", get(kinds))
        .route("/api/vault/items", post(create))
        .route("/api/vault/items/{id}", put(update).delete(remove))
        .route("/api/vault/items/{id}/restore", post(restore))
        .route("/api/vault/bulk", post(bulk))
        .route("/api/vault/items/{id}/reveal", post(reveal))
        .route("/api/vault/items/{id}/linked", get(linked))
        .route("/api/vault/items/{id}/history", post(history))
        .route("/api/vault/items/{id}/history/{index}/restore", post(restore_history))
        .route("/api/vault/items/{id}/agents", put(agents))
        .route("/api/vault/generate", post(generate))
        .route("/api/vault/import", post(import))
        .route("/api/vault/export", get(export))
        .route("/api/vault/login-choices", get(login_choices))
        .route("/api/vault/link", post(link))
        .route("/api/vault/expand", post(expand))
        .route("/api/vault/requests", get(requests))
        .route("/api/vault/requests/{id}", post(decide))
        .route("/api/vault/log", get(log).delete(clear_log))
}

/// Runs `f` with the store on a blocking thread.
async fn with_store<T: Send + 'static>(f: impl FnOnce(&Store) -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(move || {
        let store = Store::open().map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("Neximus cannot open its data: {e}")))?;
        f(&store)
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The Vault failed on this request.".into()))?
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

fn item_of(store: &Store, id: &str) -> ApiResult<Value> {
    vault::find(store, id).ok_or_else(|| ApiError::not_found("This item no longer exists."))
}

// ---------- the list ----------

/// The page's list: the items (no secret in them), the folders and tags in use, the kinds, the linkable menus.
pub fn list_json(store: &Store) -> Value {
    let (folders, tags) = vault::folders_and_tags(store);
    let linkable: Vec<Value> = vault::LINKABLE.iter().map(|(c, _, l)| json!({ "collection": c, "label": l })).collect();
    // (each item says how many connections take their login from it: the warnings of a bulk delete)
    let items: Vec<Value> = vault::list(store)
        .into_iter()
        .map(|mut i| {
            let n = vault::linked_json(store, i["id"].as_str().unwrap_or("")).len();
            i["linked"] = json!(n);
            i
        })
        .collect();
    json!({ "items": items, "folders": folders, "tags": tags, "kinds": vault::kinds_json(), "linkable": linkable })
}

async fn list() -> ApiResult<Response> {
    Ok(no_store(with_store(|s| Ok(list_json(s))).await?))
}

async fn kinds() -> Json<Value> {
    Json(vault::kinds_json())
}

// ---------- save, delete, Undo ----------

async fn create(Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| Ok(vault::save(s, &body)?)).await?))
}

async fn update(Path(id): Path<String>, Json(mut body): Json<Value>) -> ApiResult<Json<Value>> {
    body["id"] = json!(id);
    Ok(Json(with_store(move |s| Ok(vault::save(s, &body)?)).await?))
}

/// Deleted items, kept in memory for Undo (newest last; the page offers Undo for a few seconds only).
static DELETED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
const DELETED_KEEP: usize = 20;

pub fn delete_item(store: &Store, id: &str) -> ApiResult<Value> {
    item_of(store, id)?;
    let item = vault::delete(store, id)?;
    let mut kept = DELETED.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|x| x["id"] != item["id"]);
    kept.push(item.clone());
    let over = kept.len().saturating_sub(DELETED_KEEP);
    kept.drain(..over);
    Ok(json!({ "item": vault::summary(&item), "undo": id }))
}

pub fn restore_item(store: &Store, id: &str) -> ApiResult<Value> {
    let item = {
        let mut kept = DELETED.lock().unwrap_or_else(|e| e.into_inner());
        let i = kept.iter().position(|x| x["id"].as_str() == Some(id)).ok_or_else(|| ApiError::not_found("Nothing to restore (too late, or the server was restarted)."))?;
        kept.remove(i)
    };
    vault::restore(store, &item)?;
    Ok(vault::summary(&item))
}

// ---------- bulk actions (web/js/bulk.js) ----------

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
pub const BULK_MAX: usize = 500;

/// The `{action, ids}` of a bulk call, checked: one of `known`, 1 to BULK_MAX ids (400 otherwise).
pub fn bulk_request(b: &Value, known: &[&str]) -> ApiResult<(String, Vec<String>)> {
    let action = b["action"].as_str().unwrap_or("").to_string();
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(ApiError::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    if !known.contains(&action.as_str()) {
        return Err(ApiError::bad(format!("Unknown action \"{action}\".")));
    }
    Ok((action, ids))
}

/// Runs each id one after the other: one result per id, in order, `{id, ok, error?}`.
pub fn bulk_results(ids: &[String], mut f: impl FnMut(&str) -> ApiResult<()>) -> Vec<Value> {
    ids.iter()
        .map(|id| match f(id) {
            Ok(()) => json!({ "id": id, "ok": true }),
            Err(e) => json!({ "id": id, "ok": false, "error": e.1 }),
        })
        .collect()
}

/// `POST /api/vault/bulk {action: "delete", ids}`: each id through `delete_item`, as its DELETE route (kept for
/// Undo the same way; the page offers none for a bulk delete).
async fn bulk(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body.map(|b| b.0).unwrap_or(Value::Null);
    let (_, ids) = bulk_request(&b, &["delete"])?;
    let results = with_store(move |s| Ok(bulk_results(&ids, |id| delete_item(s, id).map(|_| ())))).await?;
    Ok(Json(json!({ "results": results })))
}

async fn remove(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| delete_item(s, &id)).await?))
}

async fn restore(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| restore_item(s, &id)).await?))
}

// ---------- secrets ----------

async fn reveal(Path(id): Path<String>) -> ApiResult<Response> {
    let v = with_store(move |s| {
        let item = item_of(s, &id)?;
        let mut v = vault::reveal(&item)?;
        v["linked"] = json!(vault::linked_json(s, &id));
        Ok(v)
    })
    .await?;
    Ok(no_store(v))
}

async fn linked(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| {
        item_of(s, &id)?;
        Ok(json!(vault::linked_json(s, &id)))
    })
    .await?))
}

async fn history(Path(id): Path<String>) -> ApiResult<Response> {
    let v = with_store(move |s| Ok(json!(vault::history(&item_of(s, &id)?)?))).await?;
    Ok(no_store(v))
}

async fn restore_history(Path((id, index)): Path<(String, usize)>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| {
        item_of(s, &id)?;
        Ok(vault::restore_history(s, &id, index)?)
    })
    .await?))
}

/// The agents allowed always: ids only, each one once.
pub fn set_agents(store: &Store, id: &str, body: &Value) -> ApiResult<Value> {
    item_of(store, id)?;
    let mut ids: Vec<String> = vec![];
    for a in body["agents"].as_array().ok_or_else(|| ApiError::bad("Send {agents: [agent id, ...]}."))? {
        let a = a.as_str().unwrap_or("").trim().to_string();
        if !a.is_empty() && !ids.contains(&a) {
            ids.push(a);
        }
    }
    vault::set_agents_allowed(store, id, &ids)?;
    Ok(vault::summary(&item_of(store, id)?))
}

async fn agents(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| set_agents(s, &id, &body)).await?))
}

async fn generate(body: Option<Json<Value>>) -> ApiResult<Response> {
    let opts = vault::GenOptions::from_json(&body.map(|b| b.0).unwrap_or(Value::Null));
    let password = tokio::task::spawn_blocking(move || vault::generate(&opts)).await.map_err(|_| ApiError::bad("The generator failed."))?;
    Ok(no_store(json!({ "password": password })))
}

// ---------- CSV ----------

async fn import(Query(q): Query<HashMap<String, String>>, body: Bytes) -> ApiResult<Json<Value>> {
    let text = String::from_utf8_lossy(&body).trim_start_matches('\u{feff}').to_string();
    let folder = q.get("folder").map(|f| f.trim().to_string()).unwrap_or_default();
    let n = with_store(move |s| Ok(vault::import_csv(s, &text, &folder)?)).await?;
    Ok(Json(json!({ "imported": n })))
}

async fn export() -> ApiResult<Response> {
    let csv = with_store(|s| Ok(vault::export_csv(s)?)).await?;
    let day = crate::agents::chrono_now().chars().take(10).collect::<String>();
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"neximus-vault-{day}.csv\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        csv,
    )
        .into_response())
}

// ---------- logins of other menus ----------

async fn login_choices() -> ApiResult<Json<Value>> {
    Ok(Json(with_store(|s| Ok(json!(vault::login_choices(s)))).await?))
}

/// Links or unlinks a record: the record as its menu lists it (no password in it).
pub fn link_record(store: &Store, body: &Value) -> ApiResult<Value> {
    let coll = body["collection"].as_str().unwrap_or("");
    let record = body["recordId"].as_str().filter(|r| !r.is_empty()).ok_or_else(|| ApiError::bad("Which record? (recordId)"))?;
    let item = body["itemId"].as_str().filter(|i| !i.is_empty());
    let mut rec = vault::link(store, coll, record, item)?;
    let has = rec["passwordEnc"].as_str().is_some_and(|p| !p.is_empty());
    if let Some(m) = rec.as_object_mut() {
        m.remove("passwordEnc");
    }
    rec["hasPassword"] = json!(has);
    Ok(rec)
}

async fn link(Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    Ok(Json(with_store(move |s| link_record(s, &body)).await?))
}

async fn expand(Json(body): Json<Value>) -> ApiResult<Response> {
    let text = body["text"].as_str().unwrap_or("").to_string();
    let v = with_store(move |s| Ok(json!({ "text": vault::expand(s, &text)? }))).await?;
    Ok(no_store(v))
}

// ---------- the agents' requests ----------

async fn requests() -> Response {
    no_store(json!(access::pending()))
}

async fn decide(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let d = access::Decision::parse(body["decision"].as_str().unwrap_or("")).ok_or_else(|| ApiError::bad("decision: once, always or deny."))?;
    access::decide(&id, d).map_err(|e| ApiError(StatusCode::GONE, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn log() -> ApiResult<Response> {
    Ok(no_store(with_store(|s| Ok(json!(access::access_log(s)))).await?))
}

async fn clear_log() -> ApiResult<Json<Value>> {
    with_store(|s| {
        access::clear_log(s);
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_store(name: &str, f: impl FnOnce(&Store)) {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-api-vault-{name}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        f(&store);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_delete_undo_agents_and_links() {
        in_store("all", |store| {
            let saved = vault::save(store, &json!({"kind": "login", "name": "Prod DB", "folder": "Work", "tags": ["db"], "values": {"username": "app", "password": "pw"}})).unwrap();
            let id = saved["id"].as_str().unwrap().to_string();
            let l = list_json(store);
            assert_eq!((l["items"].as_array().unwrap().len(), l["folders"][0].as_str(), l["tags"][0].as_str()), (1, Some("Work"), Some("db")));
            assert_eq!(l["linkable"].as_array().unwrap().len(), vault::LINKABLE.len());
            assert!(!l.to_string().contains("\"pw\""));
            // agents allowed: ids once each, blanks dropped
            let s = set_agents(store, &id, &json!({"agents": ["a1", " a1 ", "", "a2"]})).unwrap();
            assert_eq!(s["agentsAllowed"], json!(["a1", "a2"]));
            assert_eq!(set_agents(store, "nope", &json!({"agents": []})).unwrap_err().0, StatusCode::NOT_FOUND);
            assert!(set_agents(store, &id, &json!({})).is_err());
            // a SQL connection takes its login from the item; the answer has no secret
            store.put("databases", "c1", &json!({"id": "c1", "name": "Prod", "user": "old", "passwordEnc": ""}));
            let rec = link_record(store, &json!({"collection": "databases", "recordId": "c1", "itemId": id})).unwrap();
            assert_eq!((rec["user"].as_str(), rec["hasPassword"].as_bool(), rec.get("passwordEnc").is_none(), rec["vaultRef"].as_str()), (Some("app"), Some(true), true, Some(id.as_str())));
            assert!(link_record(store, &json!({"collection": "agents", "recordId": "c1", "itemId": id})).is_err());
            assert!(link_record(store, &json!({"collection": "databases", "itemId": id})).is_err());
            let rec = link_record(store, &json!({"collection": "databases", "recordId": "c1", "itemId": null})).unwrap();
            assert!(rec.get("vaultRef").is_none());
            // delete keeps the item here for Undo, once
            let gone = delete_item(store, &id).unwrap();
            assert_eq!((gone["undo"].as_str(), gone["item"]["name"].as_str()), (Some(id.as_str()), Some("Prod DB")));
            assert!(vault::find(store, &id).is_none());
            assert_eq!(delete_item(store, &id).unwrap_err().0, StatusCode::NOT_FOUND);
            assert_eq!(restore_item(store, &id).unwrap()["name"], "Prod DB");
            assert_eq!(vault::value_of(&vault::find(store, &id).unwrap(), "password").unwrap(), "pw");
            assert!(restore_item(store, &id).is_err());
        });
    }

    #[test]
    fn bulk_requests_are_checked_and_each_id_reported() {
        let ok = bulk_request(&json!({"action": "delete", "ids": ["a", 3, "b"]}), &["delete"]).unwrap();
        assert_eq!(ok, ("delete".to_string(), vec!["a".to_string(), "b".to_string()]));
        for bad in [json!({"action": "delete", "ids": []}), json!({"action": "delete"}), json!({"action": "wipe", "ids": ["a"]}), json!({"action": "delete", "ids": vec!["x"; BULK_MAX + 1]})] {
            assert_eq!(bulk_request(&bad, &["delete"]).unwrap_err().0, StatusCode::BAD_REQUEST);
        }
        in_store("bulk", |store| {
            let mut ids = Vec::new();
            for n in ["One", "Two"] {
                let s = vault::save(store, &json!({"kind": "login", "name": n, "values": {"username": "u", "password": "p"}})).unwrap();
                ids.push(s["id"].as_str().unwrap().to_string());
            }
            store.put("databases", "c1", &json!({"id": "c1", "name": "Prod", "user": "u", "vaultRef": ids[0]}));
            let l = list_json(store);
            let linked: Vec<i64> = l["items"].as_array().unwrap().iter().map(|i| i["linked"].as_i64().unwrap()).collect();
            assert_eq!(linked.iter().sum::<i64>(), 1);
            ids.insert(1, "missing".into());
            let r = bulk_results(&ids, |id| delete_item(store, id).map(|_| ()));
            assert_eq!(r.iter().map(|x| x["ok"].as_bool().unwrap()).collect::<Vec<_>>(), [true, false, true]);
            assert_eq!(r[1]["id"], "missing");
            assert!(r[1]["error"].as_str().unwrap().contains("no longer exists"));
            assert!(vault::list(store).is_empty());
            // the linked connection keeps its login, unlinked
            assert!(store.items("databases")[0].get("vaultRef").is_none());
        });
    }
}
