//! Notes and todos: the calls of web/js/notes.js and web/js/todos.js, as legacy/server/index.js answered them
//! (notes.ts, todos.js), done by the desktop app's notes code (src/notes) and the "todos" collection.
use super::{require_agent, type_into_agent};
use crate::app;
use crate::server::{on_ui, ApiError, ApiResult};
use crate::views::notes::model::{self as nm, logic, versions, Fail, Input};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

type Q = Query<HashMap<String, String>>;

pub fn routes() -> Router {
    Router::new()
        .route("/api/notes", get(list).post(create))
        .route("/api/notes/search", get(search))
        .route("/api/notes/bulk", post(bulk))
        .route("/api/notes/{id}", get(view_note).put(update).delete(remove))
        .route("/api/notes/{id}/append", post(append))
        .route("/api/notes/{id}/versions", get(versions_list).post(save_version))
        .route("/api/notes/{id}/versions/{vid}", get(version))
        .route("/api/notes/{id}/versions/{vid}/restore", post(restore))
        .route("/api/notes/{id}/send", post(send))
        .route("/api/notes/{id}/todos", post(to_todos))
        .route("/api/notes/{id}/sync", put(set_sync))
        .route("/api/notes/{id}/sync/push", post(push))
        .route("/api/notes/{id}/sync/pull", post(pull))
        // (the raw file is the body: up to the notes' own limit of 50 MB)
        .route("/api/notes/{id}/attachments", put(add_attachment).layer(DefaultBodyLimit::max(logic::ATTACHMENT_MAX as usize + (1 << 20))))
        .route("/api/notes/{id}/attachments/{aid}", get(attachment).delete(remove_attachment))
        .route("/api/todos", get(todos))
        .route("/api/agents/{id}/todos", post(add_todo))
        .route("/api/todos/{id}", put(update_todo).delete(remove_todo))
        .route("/api/todos/{id}/send", post(send_todo))
        // a note's text can be long (legacy: 4 MB of JSON)
        .layer(DefaultBodyLimit::max(5 << 20))
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// The status a message of the notes code stands for (legacy HttpError codes).
fn note_err(msg: String) -> ApiError {
    if msg.ends_with("not found.") {
        ApiError::not_found(msg)
    } else if msg.contains("could not be decrypted") {
        ApiError(StatusCode::CONFLICT, msg)
    } else if msg.contains("too big") {
        ApiError(StatusCode::PAYLOAD_TOO_LARGE, msg)
    } else {
        ApiError::bad(msg)
    }
}

fn fail_err(f: Fail) -> ApiError {
    match f {
        Fail::Conflict => ApiError(StatusCode::CONFLICT, f.text()),
        Fail::Msg(m) => note_err(m),
    }
}

/// Runs `f` with the store on the app's thread.
async fn with_store<T: Send + 'static>(f: impl FnOnce(&crate::store::Store) -> ApiResult<T> + Send + 'static) -> ApiResult<T> {
    on_ui(move || app::with(|x| f(&x.store))).await?
}

// ---------- notes ----------

/// A note as lists, search and the live updates carry it: everything but the text (legacy noteSummary).
fn summary(n: &Value) -> Value {
    let locked = n["locked"].as_bool() == Some(true);
    let body = if locked { String::new() } else { nm::s(n, "body") };
    let (open, done) = if locked { (0, 0) } else { logic::checklist_counts(&body) };
    json!({
        "id": n["id"], "agentId": n["agentId"], "title": n["title"], "tags": n["tags"], "pinned": n["pinned"], "locked": locked,
        "excerpt": if locked { String::new() } else { logic::excerpt(&body) },
        "size": body.encode_utf16().count(),
        "checklist": { "open": open, "done": done },
        "attachments": n["attachments"].as_array().map(Vec::len).unwrap_or(0),
        "sync": { "file": n["sync"]["file"], "error": n["sync"]["error"], "conflict": n["sync"]["conflict"], "at": n["sync"]["at"] },
        "createdAt": n["createdAt"], "updatedAt": n["updatedAt"],
    })
}

/// What the /ws/events "notes" list holds (legacy notes.list()). On the app's thread.
pub fn notes_list() -> Value {
    app::with(|x| Value::Array(nm::all(&x.store).iter().map(summary).collect()))
}

/// The whole note for the editor; a locked note's text only when asked for (legacy notes.view()).
fn view(store: &crate::store::Store, id: &str, unlock: bool) -> ApiResult<Value> {
    let note = nm::get(store, id).map_err(note_err)?;
    let locked = note["locked"].as_bool() == Some(true);
    let body = if locked {
        if unlock {
            nm::plain(&note).map_err(note_err)?
        } else {
            String::new()
        }
    } else {
        nm::s(&note, "body")
    };
    let mut v = note.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("bodyEnc");
    }
    v["body"] = json!(body);
    v["sealed"] = json!(locked && !unlock);
    v["file"] = match nm::file_state(store, &note) {
        Some((path, exists, changed)) => json!({ "path": path, "exists": exists, "changed": changed }),
        None => Value::Null,
    };
    let atts: Vec<Value> = note["attachments"]
        .as_array()
        .map(|l| {
            l.iter()
                .map(|a| {
                    let mut a = a.clone();
                    a["kind"] = json!(logic::view_kind(a["type"].as_str().unwrap_or("")));
                    a
                })
                .collect()
        })
        .unwrap_or_default();
    v["attachments"] = json!(atts);
    v["versions"] = json!(versions::count(id));
    Ok(v)
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// A change from the page's JSON: only what it names (legacy NoteInput).
fn input_of(b: &Value) -> Input {
    let has = |k: &str| b.get(k).is_some();
    Input {
        agent_id: has("agentId").then(|| text_of(&b["agentId"])),
        title: has("title").then(|| text_of(&b["title"])),
        body: has("body").then(|| text_of(&b["body"])),
        tags: has("tags").then(|| b["tags"].clone()),
        pinned: has("pinned").then(|| truthy(&b["pinned"])),
        locked: has("locked").then(|| truthy(&b["locked"])),
        base: b.get("baseUpdatedAt").filter(|v| !v.is_null()).map(text_of),
    }
}

fn body_of(b: Option<Json<Value>>) -> Value {
    b.map(|b| b.0).filter(Value::is_object).unwrap_or(json!({}))
}

async fn list() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(notes_list).await?))
}

async fn search(Query(q): Q) -> ApiResult<Response> {
    let query = q.get("q").cloned().unwrap_or_default();
    let hits = with_store(move |s| Ok(nm::search(s, &query))).await?;
    Ok(no_store(Value::Array(hits.into_iter().map(|(id, snippet)| json!({ "id": id, "snippet": snippet })).collect())))
}

async fn create(body: Option<Json<Value>>) -> ApiResult<Response> {
    let b = body_of(body);
    let v = with_store(move |s| {
        let tags = if b["tags"].is_null() { json!([]) } else { b["tags"].clone() };
        let note = nm::create(s, &text_of(&b["agentId"]), &text_of(&b["title"]), &text_of(&b["body"]), &tags, truthy(&b["locked"])).map_err(note_err)?;
        view(s, &nm::s(&note, "id"), false)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn view_note(Path(id): Path<String>, Query(q): Q) -> ApiResult<Response> {
    let unlock = q.get("unlock").map(String::as_str) == Some("1");
    Ok(no_store(with_store(move |s| view(s, &id, unlock)).await?))
}

async fn update(Path(id): Path<String>, Query(q): Q, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let force = q.get("force").map(String::as_str) == Some("1");
    let unlock = b.get("body").is_some() || b.get("locked") == Some(&json!(false));
    let v = with_store(move |s| {
        nm::apply(s, &id, &input_of(&b), force).map_err(fail_err)?;
        view(s, &id, unlock)
    })
    .await?;
    Ok(Json(v))
}

async fn remove(Path(id): Path<String>) -> ApiResult<StatusCode> {
    with_store(move |s| nm::remove(s, &id).map_err(note_err)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// One id of a bulk call, through the same note code as its own route (DELETE, PUT {pinned}).
fn bulk_one(s: &crate::store::Store, action: &str, id: &str) -> ApiResult<()> {
    match action {
        "delete" => nm::remove(s, id).map_err(note_err),
        _ => nm::apply(s, id, &Input { pinned: Some(action == "pin"), ..Default::default() }, false).map(|_| ()).map_err(fail_err),
    }
}

/// `POST /api/notes/bulk {action: delete | pin | unpin, ids}` -> `{results: [{id, ok, error?}]}`, one id after the
/// other on the app's thread (where the notes' store is), as their single routes do.
async fn bulk(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let (action, ids) = crate::server::api_vault::bulk_request(&b, &["delete", "pin", "unpin"])?;
    let results = with_store(move |s| Ok(crate::server::api_vault::bulk_results(&ids, |id| bulk_one(s, &action, id)))).await?;
    Ok(Json(json!({ "results": results })))
}

/// Adds text at the end (output saved from a terminal); answers the note's summary.
async fn append(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let v = with_store(move |s| {
        let note = nm::get(s, &id).map_err(note_err)?;
        let add = logic::clean_body(&text_of(&b["text"])).map_err(note_err)?;
        let add = add.trim_end();
        if add.is_empty() {
            return Err(ApiError::bad("Nothing to add."));
        }
        let heading: String = text_of(&b["heading"]).chars().take(200).collect();
        let old = nm::plain(&note).map_err(note_err)?;
        let old = old.trim_end();
        let block = if heading.is_empty() { add.to_string() } else { format!("{heading}\n\n{add}") };
        let text = if old.is_empty() { format!("{block}\n") } else { format!("{old}\n\n{block}\n") };
        let n = nm::apply(s, &id, &Input { body: Some(text), ..Default::default() }, true).map_err(fail_err)?;
        Ok(summary(&n))
    })
    .await?;
    Ok(Json(v))
}

fn versions_of(s: &crate::store::Store, id: &str) -> ApiResult<Value> {
    nm::get(s, id).map_err(note_err)?;
    Ok(Value::Array(
        versions::list(id, logic::VERSIONS_KEEP)
            .iter()
            .map(|v| {
                let enc = !nm::s(&v.data, "bodyEnc").is_empty();
                json!({ "id": v.id, "at": v.at, "title": v.data["title"], "reason": v.data["reason"], "locked": enc,
                    "size": if enc { Value::Null } else { json!(nm::s(&v.data, "body").encode_utf16().count()) } })
            })
            .collect(),
    ))
}

async fn versions_list(Path(id): Path<String>) -> ApiResult<Response> {
    Ok(no_store(with_store(move |s| versions_of(s, &id)).await?))
}

async fn save_version(Path(id): Path<String>) -> ApiResult<Response> {
    let v = with_store(move |s| {
        nm::save_version(s, &id).map_err(note_err)?;
        versions_of(s, &id)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

fn version_id(vid: &str) -> ApiResult<i64> {
    vid.parse().map_err(|_| ApiError::not_found("Version not found."))
}

async fn version(Path((id, vid)): Path<(String, String)>) -> ApiResult<Response> {
    let vid = version_id(&vid)?;
    let v = with_store(move |s| {
        nm::get(s, &id).map_err(note_err)?;
        let (v, text) = nm::version_text(&id, vid).map_err(note_err)?;
        Ok(json!({ "id": v.id, "noteId": v.note_id, "at": v.at, "title": v.data["title"], "tags": v.data["tags"], "reason": v.data["reason"], "bodyEnc": "", "body": text }))
    })
    .await?;
    Ok(no_store(v))
}

async fn restore(Path((id, vid)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let vid = version_id(&vid)?;
    let v = with_store(move |s| {
        nm::get(s, &id).map_err(note_err)?;
        nm::restore_version(s, &id, vid).map_err(fail_err)?;
        view(s, &id, true)
    })
    .await?;
    Ok(Json(v))
}

/// Types the note (or the selection sent along) into an agent's running CLI. submit: false only pastes it.
async fn send(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let v = on_ui(move || -> ApiResult<Value> {
        let (note, text) = app::with(|x| -> ApiResult<(Value, String)> {
            let note = nm::get(&x.store, &id).map_err(note_err)?;
            let text = nm::prompt_text(&note, b["text"].as_str().unwrap_or("")).map_err(note_err)?;
            Ok((note, text))
        })?;
        let agent_id = Some(nm::s(&note, "agentId")).filter(|a| !a.is_empty()).unwrap_or_else(|| text_of(&b["agentId"]));
        if agent_id.is_empty() {
            return Err(ApiError::bad("Pick the agent to send this note to."));
        }
        let agent = require_agent(&agent_id)?;
        type_into_agent(&agent_id, &text, b["submit"] != json!(false))?;
        Ok(json!({ "agentId": agent.id(), "agentName": agent.name() }))
    })
    .await??;
    Ok(Json(v))
}

async fn to_todos(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let v = with_store(move |s| {
        let note = nm::get(s, &id).map_err(note_err)?;
        let agent_id = Some(nm::s(&note, "agentId")).filter(|a| !a.is_empty()).unwrap_or_else(|| text_of(&b["agentId"]));
        let (_, created, skipped) = nm::to_todos(s, &id, &agent_id).map_err(note_err)?;
        Ok(json!({ "agentId": agent_id, "created": created, "skipped": skipped }))
    })
    .await?;
    Ok(Json(v))
}

async fn set_sync(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body_of(body);
    let v = with_store(move |s| {
        nm::set_sync(s, &id, &text_of(&b["file"])).map_err(note_err)?;
        view(s, &id, false)
    })
    .await?;
    Ok(Json(v))
}

async fn push(Path(id): Path<String>, Query(q): Q) -> ApiResult<Json<Value>> {
    let force = q.get("force").map(String::as_str) == Some("1");
    let v = with_store(move |s| {
        nm::push(s, &id, force).map_err(note_err)?;
        view(s, &id, false)
    })
    .await?;
    Ok(Json(v))
}

async fn pull(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let v = with_store(move |s| {
        nm::pull(s, &id).map_err(fail_err)?;
        view(s, &id, false)
    })
    .await?;
    Ok(Json(v))
}

// ---------- attachments ----------

/// The raw file is the body; ?name= its file name. Written next to the note's other attachments (off the app's
/// thread), then added to the note.
async fn add_attachment(Path(id): Path<String>, Query(q): Q, bytes: Bytes) -> ApiResult<Response> {
    let note_id = id.clone();
    let count = with_store(move |s| {
        let note = nm::get(s, &note_id).map_err(note_err)?;
        Ok(note["attachments"].as_array().map(Vec::len).unwrap_or(0))
    })
    .await?;
    if !logic::safe_id(&id) {
        return Err(ApiError::bad("This note cannot have attachments."));
    }
    if count >= logic::ATTACHMENTS_MAX {
        return Err(ApiError::bad(format!("A note can have at most {} attachments.", logic::ATTACHMENTS_MAX)));
    }
    if bytes.len() as u64 > logic::ATTACHMENT_MAX {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "That file is too big (at most 50 MB).".into()));
    }
    let name = logic::safe_name(q.get("name").map(String::as_str).unwrap_or(""));
    let att_id = crate::agents::uuid();
    let dir = nm::notes_dir().join(&id);
    let target = dir.join(&att_id);
    let size = bytes.len();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        crate::os::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let part = target.with_extension("part");
        if let Err(e) = crate::os::fs::write(&part, &bytes) {
            let _ = crate::os::fs::remove_file(&part);
            return Err(e.to_string());
        }
        crate::os::fs::rename(&part, &target).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| ApiError::bad(e.to_string()))?
    .map_err(ApiError::bad)?;
    let media = logic::media_type(&name);
    let att = json!({ "id": att_id, "name": name, "size": size, "type": media, "addedAt": crate::agents::chrono_now() });
    let added = att.clone();
    // (add_attachment removes the file again when the note is gone meanwhile)
    with_store(move |s| nm::add_attachment(s, &id, &added).map_err(note_err)).await?;
    let mut out = att;
    out["kind"] = json!(logic::view_kind(media));
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

/// Served so nothing in a file can run as part of this page: text as plain text, a sandbox for the rest, and a
/// download for what the browser cannot show.
async fn attachment(Path((id, aid)): Path<(String, String)>, Query(q): Q) -> ApiResult<Response> {
    let (file, att) = with_store(move |s| {
        let note = nm::get(s, &id).map_err(note_err)?;
        let att = note["attachments"]
            .as_array()
            .and_then(|l| l.iter().find(|a| a["id"].as_str() == Some(aid.as_str())).cloned())
            .ok_or_else(|| ApiError::not_found("Attachment not found."))?;
        let file = nm::attachment_file(&id, &aid).ok_or_else(|| ApiError::not_found("The attachment file is missing."))?;
        Ok((file, att))
    })
    .await?;
    let data = tokio::fs::read(&file).await.map_err(|_| ApiError::not_found("The attachment file is missing."))?;
    let media = att["type"].as_str().unwrap_or("application/octet-stream").to_string();
    let kind = logic::view_kind(&media);
    let download = q.get("download").map(String::as_str) == Some("1") || kind == "other";
    let name = att["name"].as_str().unwrap_or("file");
    let ascii: String = name.chars().map(|c| if (' '..='~').contains(&c) && c != '"' && c != '\\' { c } else { '_' }).collect();
    let disposition = format!("{}; filename=\"{ascii}\"; filename*=UTF-8''{}", if download { "attachment" } else { "inline" }, pct(name));
    let ctype = if kind == "text" { "text/plain; charset=utf-8".to_string() } else { media };
    let mut resp = ([(header::CONTENT_TYPE, ctype), (header::CONTENT_DISPOSITION, disposition), (header::CACHE_CONTROL, "private, max-age=3600".to_string())], data).into_response();
    if kind != "pdf" {
        resp.headers_mut().insert(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'".parse().unwrap());
    }
    Ok(resp)
}

/// encodeURIComponent
fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn remove_attachment(Path((id, aid)): Path<(String, String)>) -> ApiResult<StatusCode> {
    with_store(move |s| nm::remove_attachment(s, &id, &aid).map_err(note_err)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- todos ----------

const TITLE_MAX: usize = 300;
const NOTES_MAX: usize = 20000;

fn valid_date(d: &str) -> bool {
    let p: Vec<&str> = d.split('-').collect();
    if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 || !d.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return false;
    }
    let (Ok(y), Ok(m), Ok(day)) = (p[0].parse::<u32>(), p[1].parse::<u32>(), p[2].parse::<u32>()) else { return false };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&m) && day >= 1 && day <= days[(m - 1) as usize]
}

/// A todo from what the page sent and the saved one when editing (legacy normalizeTodo): its agentId, id and
/// createdAt are kept.
fn normalize_todo(input: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let mut merged = existing.cloned().unwrap_or(json!({}));
    if let (Some(m), Some(i)) = (merged.as_object_mut(), input.as_object()) {
        for (k, v) in i {
            m.insert(k.clone(), v.clone());
        }
    }
    let title = text_of(&merged["title"]).split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("A todo needs a title.".into());
    }
    if title.encode_utf16().count() > TITLE_MAX {
        return Err(format!("The title is too long (at most {TITLE_MAX} characters)."));
    }
    let notes = text_of(&merged["notes"]).replace("\r\n", "\n").trim_end().to_string();
    if notes.encode_utf16().count() > NOTES_MAX {
        return Err(format!("The notes are too long (at most {NOTES_MAX} characters)."));
    }
    let status = if merged["status"].is_null() { "todo".to_string() } else { text_of(&merged["status"]) };
    if !["todo", "doing", "done"].contains(&status.as_str()) {
        return Err(format!("Unknown status: {status}"));
    }
    let priority = if merged["priority"].is_null() { "normal".to_string() } else { text_of(&merged["priority"]) };
    if !["low", "normal", "high"].contains(&priority.as_str()) {
        return Err(format!("Unknown priority: {priority}"));
    }
    let due = text_of(&merged["due"]).trim().to_string();
    if !due.is_empty() && !valid_date(&due) {
        return Err(format!("\"{due}\" is not a date: use YYYY-MM-DD, e.g. 2026-12-31."));
    }
    let ex = existing.cloned().unwrap_or(json!({}));
    let agent_id = if ex["agentId"].is_string() { text_of(&ex["agentId"]) } else { text_of(&merged["agentId"]) };
    if agent_id.is_empty() {
        return Err("A todo belongs to an agent.".into());
    }
    let now = crate::agents::chrono_now();
    let was_done = ex["status"].as_str() == Some("done");
    let done_at = if status == "done" {
        if was_done {
            ex.get("doneAt").filter(|v| !v.is_null()).cloned().unwrap_or(json!(now))
        } else {
            json!(now)
        }
    } else {
        Value::Null
    };
    Ok(json!({
        "id": ex.get("id").filter(|v| v.is_string()).cloned().unwrap_or_else(|| json!(crate::agents::uuid())),
        "agentId": agent_id,
        "title": title,
        "notes": notes,
        "status": status,
        "priority": priority,
        "due": due,
        "createdAt": ex.get("createdAt").filter(|v| !v.is_null()).cloned().unwrap_or(json!(now)),
        "updatedAt": now,
        "sentAt": ex.get("sentAt").cloned().unwrap_or(Value::Null),
        "sentCount": ex["sentCount"].as_f64().map(|n| n as i64).unwrap_or(0),
        "doneAt": done_at,
    }))
}

/// Open work first (doing, then todo by priority, then by due date, oldest first), then what is done, newest first.
fn sort_todos(list: &mut [Value]) {
    let rank = |t: &Value| match t["status"].as_str() {
        Some("doing") => 0,
        Some("todo") => 1,
        _ => 2,
    };
    let prio = |t: &Value| match t["priority"].as_str() {
        Some("high") => 0,
        Some("low") => 2,
        _ => 1,
    };
    let due = |t: &Value| Some(nm::s(t, "due")).filter(|d| !d.is_empty()).unwrap_or_else(|| "9".into());
    list.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then_with(|| {
            if rank(a) == 2 {
                nm::s(b, "doneAt").cmp(&nm::s(a, "doneAt"))
            } else {
                prio(a).cmp(&prio(b)).then_with(|| due(a).cmp(&due(b))).then_with(|| nm::s(a, "createdAt").cmp(&nm::s(b, "createdAt")))
            }
        })
    });
}

/// What the /ws/events "todos" list holds (legacy allTodos()). On the app's thread.
pub fn todos_list() -> Value {
    let mut list = app::with(|x| x.store.items("todos"));
    sort_todos(&mut list);
    Value::Array(list)
}

/// An agent is deleted: its todos go with it, its notes stay as global notes (legacy DELETE /api/agents/:id).
/// On the app's thread.
#[allow(dead_code)]
pub fn agent_removed(agent_id: &str) {
    app::with(|x| {
        for t in x.store.items("todos").into_iter().filter(|t| t["agentId"].as_str() == Some(agent_id)) {
            x.store.delete("todos", t["id"].as_str().unwrap_or(""));
        }
        for mut n in x.store.items("notes").into_iter().filter(|n| n["agentId"].as_str() == Some(agent_id)) {
            n["agentId"] = json!("");
            n["sync"] = json!({"file": "", "hash": "", "at": null, "error": "", "conflict": false});
            n["updatedAt"] = json!(crate::agents::chrono_now());
            x.store.put("notes", n["id"].as_str().unwrap_or(""), &n);
        }
    });
}

fn require_todo(id: &str) -> ApiResult<Value> {
    app::with(|x| x.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(id)).ok_or_else(|| ApiError::not_found("Todo not found."))
}

async fn todos() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(todos_list).await?))
}

async fn add_todo(Path(agent_id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let mut b = body_of(body);
    let todo = on_ui(move || -> ApiResult<Value> {
        let agent = require_agent(&agent_id)?;
        b["agentId"] = json!(agent.id());
        let todo = normalize_todo(&b, None).map_err(ApiError::bad)?;
        app::with(|x| x.store.put("todos", todo["id"].as_str().unwrap_or(""), &todo));
        Ok(todo)
    })
    .await??;
    Ok((StatusCode::CREATED, Json(todo)).into_response())
}

async fn update_todo(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let mut b = body_of(body);
    // (what the page may not change)
    if let Some(o) = b.as_object_mut() {
        for k in ["agentId", "id", "createdAt", "sentAt", "sentCount"] {
            o.remove(k);
        }
    }
    let todo = on_ui(move || -> ApiResult<Value> {
        let existing = require_todo(&id)?;
        let todo = normalize_todo(&b, Some(&existing)).map_err(ApiError::bad)?;
        app::with(|x| x.store.put("todos", &id, &todo));
        Ok(todo)
    })
    .await??;
    Ok(Json(todo))
}

async fn remove_todo(Path(id): Path<String>) -> ApiResult<StatusCode> {
    on_ui(move || -> ApiResult<()> {
        require_todo(&id)?;
        app::with(|x| x.store.delete("todos", &id));
        Ok(())
    })
    .await??;
    Ok(StatusCode::NO_CONTENT)
}

/// Types the todo into the agent's running CLI (as one pasted message, then Enter) and marks it "doing".
async fn send_todo(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let todo = on_ui(move || -> ApiResult<Value> {
        let mut todo = require_todo(&id)?;
        let agent_id = nm::s(&todo, "agentId");
        require_agent(&agent_id)?;
        let notes = nm::s(&todo, "notes");
        let prompt = if notes.is_empty() { nm::s(&todo, "title") } else { format!("{}\n\n{notes}", nm::s(&todo, "title")) };
        type_into_agent(&agent_id, &prompt, true)?;
        let now = crate::agents::chrono_now();
        todo["status"] = json!("doing");
        todo["doneAt"] = Value::Null;
        todo["sentAt"] = json!(now);
        todo["sentCount"] = json!(todo["sentCount"].as_f64().map(|n| n as i64).unwrap_or(0) + 1);
        todo["updatedAt"] = json!(now);
        app::with(|x| x.store.put("todos", &id, &todo));
        Ok(todo)
    })
    .await??;
    Ok(Json(todo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todos_are_checked_and_sorted() {
        assert!(valid_date("2026-02-28") && !valid_date("2026-02-30") && !valid_date("2026-2-3"));
        let t = normalize_todo(&json!({"title": "  Fix   it ", "agentId": "a1"}), None).unwrap();
        assert_eq!(t["title"], "Fix it");
        assert_eq!(t["status"], "todo");
        assert!(normalize_todo(&json!({"title": "x"}), None).is_err());
        assert!(normalize_todo(&json!({"title": "x", "agentId": "a", "due": "tomorrow"}), None).is_err());
        let done = normalize_todo(&json!({"status": "done"}), Some(&t)).unwrap();
        assert_eq!(done["agentId"], "a1");
        assert_eq!(done["id"], t["id"]);
        assert!(done["doneAt"].is_string());
        let mut list = vec![
            done.clone(),
            json!({"status": "todo", "priority": "low", "due": "", "createdAt": "1"}),
            json!({"status": "doing"}),
            json!({"status": "todo", "priority": "high", "due": "", "createdAt": "2"}),
        ];
        sort_todos(&mut list);
        let order: Vec<String> = list.iter().map(|t| format!("{}-{}", nm::s(t, "status"), nm::s(t, "priority"))).collect();
        assert_eq!(order, ["doing-", "todo-high", "todo-low", "done-normal"]);
        assert_eq!(super::super::paste_bytes("a\r\nb"), "\x1b[200~a\nb\x1b[201~");
    }

    #[test]
    fn bulk_pins_and_deletes_each_note() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-api-notes-bulk-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = crate::store::Store::open().unwrap();
        let a = nm::create(&store, "", "A", "text", &json!([]), false).unwrap();
        let b = nm::create(&store, "", "B", "", &json!([]), false).unwrap();
        let (ida, idb) = (nm::s(&a, "id"), nm::s(&b, "id"));
        let ids = vec![ida.clone(), "nope".to_string(), idb.clone()];
        let r = crate::server::api_vault::bulk_results(&ids, |id| bulk_one(&store, "pin", id));
        assert_eq!(r.iter().map(|x| x["ok"].as_bool().unwrap()).collect::<Vec<_>>(), [true, false, true]);
        assert_eq!(nm::get(&store, &ida).unwrap()["pinned"], json!(true));
        bulk_one(&store, "unpin", &ida).unwrap();
        assert_eq!(nm::get(&store, &ida).unwrap()["pinned"], json!(false));
        let r = crate::server::api_vault::bulk_results(&[ida.clone()], |id| bulk_one(&store, "delete", id));
        assert_eq!(r[0]["ok"], json!(true));
        assert!(nm::get(&store, &ida).is_err() && nm::get(&store, &idb).is_ok());
        assert!(bulk_one(&store, "delete", &ida).is_err());
        drop(store);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
