//! What the phone app needs for its offline mode (mobile/flutter/lib/offline/): a copy of the Vault to keep on the
//! phone (encrypted there, behind the phone's fingerprint / PIN), and the sync of the Vault changes made while the
//! server could not be reached. Notes need nothing here: their PUT already refuses a stale `baseUpdatedAt` (409).
//!
//!   GET  /api/offline/vault        {at, items: [item with its secrets, as reveal gives it + linked], folders, tags,
//!                                   kinds, linkable, failed: [{id, name, error}]} (paired phones only; written to the
//!                                   Vault's access log)
//!   POST /api/offline/vault/sync   {ops: [{op: create|update|delete, ref?, id?, base?, item?, copyName?}]}
//!                                   -> {applied: [{op, ref?, id, item?}], conflicts: [{op, ref?, id, name, reason, copy?}]}
//!
//! A conflict keeps both: the server's item stays as it is, and the phone's version is saved as a new item named
//! `copyName` (the phone names it "<name> (from phone, <time of the change>)"). A delete of an item changed on the
//! server meanwhile is not done.
use super::{ApiError, ApiResult, Caller};
use crate::store::Store;
use crate::vault::{self, access};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router {
    Router::new().route("/api/offline/vault", get(export)).route("/api/offline/vault/sync", post(sync))
}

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

/// The paired phone that calls (its name for the log): a browser's session gets no offline copy.
fn phone_of(caller: Option<Extension<Caller>>) -> ApiResult<String> {
    let id = caller.and_then(|c| c.0.device).ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "The offline copy of the Vault is for a paired phone only.".into()))?;
    Ok(super::devices::name_of(&id).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "a phone".into()))
}

/// Every item with its secrets (what reveal answers, plus the count and list of its linked records), and the page's
/// folders, tags, kinds. An item whose secrets cannot be read here (another machine's key) is left out, named in
/// `failed`. Writes one line to the Vault's access log.
pub fn export_json(store: &Store, phone: &str) -> Value {
    let list = super::api_vault::list_json(store);
    let mut items = vec![];
    let mut failed = vec![];
    for item in vault::items(store) {
        let id = item["id"].as_str().unwrap_or("").to_string();
        match vault::reveal(&item) {
            Ok(mut v) => {
                let linked = vault::linked_json(store, &id);
                v["linked"] = json!(linked.len());
                v["linkedRecords"] = json!(linked);
                items.push(v);
            }
            Err(e) => failed.push(json!({ "id": id, "name": item["name"], "error": e })),
        }
    }
    access::log(store, &format!("{phone} (phone)"), &format!("All items ({})", items.len()), "offline copy", &format!("exported for offline use by {phone}"));
    json!({
        "at": crate::agents::chrono_now(),
        "items": items,
        "failed": failed,
        "folders": list["folders"],
        "tags": list["tags"],
        "kinds": list["kinds"],
        "linkable": list["linkable"],
    })
}

async fn export(caller: Option<Extension<Caller>>) -> ApiResult<Response> {
    let phone = phone_of(caller)?;
    Ok(no_store(with_store(move |s| Ok(export_json(s, &phone))).await?))
}

/// A name no other item has: `want`, else `want 2`, `want 3`... (names are how {{vault:name}} finds an item).
fn free_name(store: &Store, want: &str) -> String {
    let want: String = want.replace(['{', '}'], "").trim().to_string();
    let taken = |n: &str| vault::items(store).iter().any(|x| x["name"].as_str().is_some_and(|m| m.eq_ignore_ascii_case(n)));
    if !taken(&want) {
        return want;
    }
    (2..).map(|i| format!("{want} {i}")).find(|n| !taken(n)).unwrap_or(want)
}

/// The phone's version of an item, saved as a new item under `copyName` (or "<name> (from phone)").
fn save_copy(store: &Store, op: &Value) -> Result<Value, String> {
    let mut item = op["item"].clone();
    if !item.is_object() {
        return Err("The phone sent no item.".into());
    }
    let name = item["name"].as_str().unwrap_or("").trim().to_string();
    let want = op["copyName"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| format!("{name} (from phone)"));
    item["id"] = json!("");
    item["name"] = json!(free_name(store, &want));
    vault::save(store, &item)
}

/// One change of the phone, against the item as the server has it now.
fn apply_op(store: &Store, op: &Value, applied: &mut Vec<Value>, conflicts: &mut Vec<Value>) {
    let kind = op["op"].as_str().unwrap_or("");
    let id = op["id"].as_str().unwrap_or("").to_string();
    let base = op["base"].as_str().unwrap_or("");
    let r#ref = op["ref"].clone();
    let name = op["item"]["name"].as_str().map(String::from).or_else(|| vault::find(store, &id).and_then(|i| i["name"].as_str().map(String::from))).unwrap_or_default();
    let mut conflict = |reason: String, copy: Option<Value>| conflicts.push(json!({ "op": kind, "ref": r#ref, "id": id, "name": name, "reason": reason, "copy": copy }));
    match kind {
        "create" => {
            let mut item = op["item"].clone();
            if !item.is_object() {
                return conflict("The phone sent no item.".into(), None);
            }
            item["id"] = json!("");
            match vault::save(store, &item) {
                Ok(s) => applied.push(json!({ "op": kind, "ref": op["ref"], "id": s["id"], "item": s })),
                // (an item of that name was added on the server meanwhile: both kept)
                Err(e) if e.starts_with("Another item is named") => match save_copy(store, op) {
                    Ok(c) => conflict("An item of this name was added on the server meanwhile: the phone's one was saved as a copy.".into(), Some(c)),
                    Err(e) => conflict(e, None),
                },
                Err(e) => conflict(e, None),
            }
        }
        "update" => match vault::find(store, &id) {
            None => match save_copy(store, op) {
                Ok(c) => conflict("Deleted on the server meanwhile: the phone's version was saved as a copy.".into(), Some(c)),
                Err(e) => conflict(e, None),
            },
            Some(cur) if cur["updatedAt"].as_str().unwrap_or("") != base => match save_copy(store, op) {
                Ok(c) => conflict("Changed on the server meanwhile: the server's version stays, the phone's was saved as a copy.".into(), Some(c)),
                Err(e) => conflict(e, None),
            },
            Some(_) => {
                let mut item = op["item"].clone();
                if !item.is_object() {
                    return conflict("The phone sent no item.".into(), None);
                }
                item["id"] = json!(id);
                match vault::save(store, &item) {
                    Ok(s) => applied.push(json!({ "op": kind, "ref": op["ref"], "id": id, "item": s })),
                    Err(e) if e.starts_with("Another item is named") => match save_copy(store, op) {
                        Ok(c) => conflict("Another item has this name on the server: the phone's version was saved as a copy.".into(), Some(c)),
                        Err(e) => conflict(e, None),
                    },
                    Err(e) => conflict(e, None),
                }
            }
        },
        "delete" => match vault::find(store, &id) {
            // (already gone: nothing to do)
            None => applied.push(json!({ "op": kind, "ref": op["ref"], "id": id })),
            Some(cur) if cur["updatedAt"].as_str().unwrap_or("") != base => conflict("Changed on the server meanwhile: it was not deleted.".into(), None),
            Some(_) => match super::api_vault::delete_item(store, &id) {
                Ok(_) => applied.push(json!({ "op": kind, "ref": op["ref"], "id": id })),
                Err(e) => conflict(e.1, None),
            },
        },
        other => conflict(format!("Unknown change \"{other}\"."), None),
    }
}

/// The phone's queued changes, in order: what was applied, and the conflicts (both versions kept).
pub fn sync_json(store: &Store, body: &Value) -> ApiResult<Value> {
    let ops = body["ops"].as_array().ok_or_else(|| ApiError::bad("Send {ops: [...]}."))?;
    if ops.len() > super::api_vault::BULK_MAX {
        return Err(ApiError::bad(format!("At most {} changes in one call.", super::api_vault::BULK_MAX)));
    }
    let (mut applied, mut conflicts) = (vec![], vec![]);
    for op in ops {
        apply_op(store, op, &mut applied, &mut conflicts);
    }
    Ok(json!({ "applied": applied, "conflicts": conflicts }))
}

async fn sync(caller: Option<Extension<Caller>>, Json(body): Json<Value>) -> ApiResult<Response> {
    phone_of(caller)?;
    Ok(no_store(with_store(move |s| sync_json(s, &body)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_store(name: &str, f: impl FnOnce(&Store)) {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-api-offline-{name}-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        f(&store);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    fn login(store: &Store, name: &str, pw: &str) -> Value {
        vault::save(store, &json!({"kind": "login", "name": name, "folder": "Work", "values": {"username": "app", "password": pw}, "notes": "secret notes", "fields": [{"name": "pin", "value": "1234", "secret": true}]})).unwrap()
    }

    #[test]
    fn export_has_the_secrets_and_is_logged() {
        in_store("export", |store| {
            let s = login(store, "Prod DB", "pw1");
            store.put("databases", "c1", &json!({"id": "c1", "name": "Prod", "user": "app", "vaultRef": s["id"]}));
            let v = export_json(store, "Pixel 8");
            let items = v["items"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            let it = &items[0];
            assert_eq!((it["values"]["password"].as_str(), it["notes"].as_str(), it["fields"][0]["value"].as_str()), (Some("pw1"), Some("secret notes"), Some("1234")));
            assert_eq!((it["updatedAt"].as_str().is_some_and(|u| !u.is_empty()), it["linked"].as_u64(), it["linkedRecords"][0]["id"].as_str()), (true, Some(1), Some("c1")));
            assert_eq!((v["folders"][0].as_str(), v["kinds"].as_array().map(|k| !k.is_empty())), (Some("Work"), Some(true)));
            assert!(v["failed"].as_array().unwrap().is_empty());
            let log = access::access_log(store);
            assert_eq!(log.len(), 1);
            assert_eq!(log[0]["result"].as_str(), Some("exported for offline use by Pixel 8"));
            assert_eq!(log[0]["item"].as_str(), Some("All items (1)"));
        });
    }

    #[test]
    fn only_a_paired_phone_gets_the_copy() {
        assert_eq!(phone_of(None).unwrap_err().0, StatusCode::FORBIDDEN);
        assert_eq!(phone_of(Some(Extension(Caller { device: None }))).unwrap_err().0, StatusCode::FORBIDDEN);
        // (a device id that is not paired any more still names "a phone": the guard checked the token)
        assert_eq!(phone_of(Some(Extension(Caller { device: Some("nope".into()) }))).unwrap(), "a phone");
    }

    #[test]
    fn sync_applies_and_keeps_both_on_conflict() {
        in_store("sync", |store| {
            let a = login(store, "Alpha", "a1");
            let b = login(store, "Beta", "b1");
            let c = login(store, "Gamma", "c1");
            let d = login(store, "Delta", "d1");
            let (aid, bid, cid, did) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap(), c["id"].as_str().unwrap(), d["id"].as_str().unwrap());
            // Beta and Delta change on the server after the phone took its copy
            std::thread::sleep(std::time::Duration::from_millis(5));
            vault::save(store, &json!({"id": bid, "kind": "login", "name": "Beta", "values": {"username": "app", "password": "server"}})).unwrap();
            vault::save(store, &json!({"id": did, "kind": "login", "name": "Delta", "values": {"username": "app", "password": "server"}})).unwrap();
            let item = |name: &str, pw: &str| json!({"kind": "login", "name": name, "values": {"username": "app", "password": pw}});
            let r = sync_json(store, &json!({"ops": [
                {"op": "update", "id": aid, "base": a["updatedAt"], "item": item("Alpha", "phone")},
                {"op": "update", "id": bid, "base": b["updatedAt"], "item": item("Beta", "phone"), "copyName": "Beta (from phone, 2026-12-06 10:42)"},
                {"op": "delete", "id": cid, "base": c["updatedAt"]},
                {"op": "delete", "id": did, "base": d["updatedAt"]},
                {"op": "create", "ref": "local-1", "item": item("New one", "n1")},
                {"op": "create", "ref": "local-2", "item": item("Alpha", "dup"), "copyName": "Alpha (from phone, 2026-12-06 10:43)"},
                {"op": "update", "id": "gone", "base": "x", "item": item("Ghost", "g"), "copyName": "Ghost (from phone)"},
                {"op": "delete", "id": "gone-too", "base": "x"},
            ]})).unwrap();
            let applied = r["applied"].as_array().unwrap();
            let conflicts = r["conflicts"].as_array().unwrap();
            assert_eq!(applied.iter().map(|x| x["op"].as_str().unwrap()).collect::<Vec<_>>(), ["update", "delete", "create", "delete"]);
            assert_eq!(applied[2]["ref"].as_str(), Some("local-1"));
            assert_eq!(conflicts.len(), 4, "{conflicts:?}");
            let pw = |name: &str| vault::value_of(&vault::by_name(store, name).unwrap(), "password").unwrap();
            // applied: Alpha changed, Gamma deleted, the new one added
            assert_eq!(pw("Alpha"), "phone");
            assert!(vault::by_name(store, "Gamma").is_err());
            assert_eq!(pw("New one"), "n1");
            // Beta: the server's version stays, the phone's is a copy
            assert_eq!(pw("Beta"), "server");
            assert_eq!(pw("Beta (from phone, 2026-12-06 10:42)"), "phone");
            assert_eq!(conflicts[0]["copy"]["name"].as_str(), Some("Beta (from phone, 2026-12-06 10:42)"));
            // Delta changed on the server: not deleted
            assert_eq!(pw("Delta"), "server");
            assert!(conflicts[1]["reason"].as_str().unwrap().contains("not deleted"));
            // a name taken meanwhile: the phone's one is a copy
            assert_eq!(pw("Alpha (from phone, 2026-12-06 10:43)"), "dup");
            assert_eq!(conflicts[2]["ref"].as_str(), Some("local-2"));
            // deleted on the server: the phone's version comes back as a copy
            assert_eq!(pw("Ghost (from phone)"), "g");
            // a copy name in use gets a number
            let again = sync_json(store, &json!({"ops": [{"op": "update", "id": bid, "base": "old", "item": item("Beta", "p2"), "copyName": "Beta (from phone, 2026-12-06 10:42)"}]})).unwrap();
            assert_eq!(again["conflicts"][0]["copy"]["name"].as_str(), Some("Beta (from phone, 2026-12-06 10:42) 2"));
            assert!(sync_json(store, &json!({})).is_err());
            let bad = sync_json(store, &json!({"ops": [{"op": "wipe", "id": aid}]})).unwrap();
            assert!(bad["conflicts"][0]["reason"].as_str().unwrap().contains("Unknown"));
        });
    }
}
