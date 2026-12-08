//! Notes, as legacy/server/notes.ts keeps them: Markdown notes, global (agentId "") or of one agent, in the "notes"
//! collection (the same JSON as the Electron app), earlier versions in the note_versions table, attachments in
//! <data>/notes/<note id>/<attachment id>, a locked note's text only encrypted (crate::secrets), and a note of an
//! agent optionally written to a file in the agent's folder.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod logic;

use crate::agents;
use crate::secrets;
use crate::store::{self, Store};
use logic::*;
use crate::os::db::{params, Db as Connection};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::PathBuf;

pub enum Fail {
    /// The note was changed somewhere else since the editor read it.
    Conflict,
    Msg(String),
}

impl From<String> for Fail {
    fn from(s: String) -> Fail {
        Fail::Msg(s)
    }
}

impl Fail {
    pub fn text(&self) -> String {
        match self {
            Fail::Conflict => "This note was changed somewhere else in the meantime.".into(),
            Fail::Msg(s) => s.clone(),
        }
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn notes_dir() -> PathBuf {
    store::data_dir().join("notes")
}

pub fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn tags_of(v: &Value) -> Vec<String> {
    v["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn empty_sync() -> Value {
    json!({"file": "", "hash": "", "at": null, "error": "", "conflict": false})
}

/// The fields legacy always has (the agent window of this app writes a few less).
pub fn normalize(mut n: Value) -> Value {
    if !n.is_object() {
        return n;
    }
    for (k, d) in [("agentId", json!("")), ("title", json!("Untitled")), ("body", json!("")), ("bodyEnc", json!("")), ("locked", json!(false)), ("tags", json!([])), ("pinned", json!(false)), ("attachments", json!([]))] {
        if n.get(k).is_none_or(Value::is_null) {
            n[k] = d;
        }
    }
    if !n["sync"].is_object() {
        n["sync"] = empty_sync();
    }
    for (k, d) in [("file", json!("")), ("hash", json!("")), ("at", Value::Null), ("error", json!("")), ("conflict", json!(false))] {
        if n["sync"].get(k).is_none() {
            n["sync"][k] = d;
        }
    }
    n
}

pub fn all(store: &Store) -> Vec<Value> {
    let mut list: Vec<Value> = store.items("notes").into_iter().map(normalize).collect();
    sort(&mut list);
    list
}

/// Pinned first, then the newest change first.
pub fn sort(list: &mut [Value]) {
    list.sort_by(|a, b| b["pinned"].as_bool().unwrap_or(false).cmp(&a["pinned"].as_bool().unwrap_or(false)).then_with(|| s(b, "updatedAt").cmp(&s(a, "updatedAt"))));
}

pub fn get(store: &Store, id: &str) -> Result<Value, String> {
    store.items("notes").into_iter().find(|n| n["id"].as_str() == Some(id)).map(normalize).ok_or_else(|| "Note not found.".to_string())
}

fn agent_folder(store: &Store, id: &str) -> Result<(String, String), String> {
    store
        .items("agents")
        .into_iter()
        .find(|a| a["id"].as_str() == Some(id))
        .map(|a| (s(&a, "folder"), s(&a, "name")))
        .ok_or_else(|| "Agent not found.".to_string())
}

/// The text of a note (decrypted when it is locked).
pub fn plain(note: &Value) -> Result<String, String> {
    let enc = s(note, "bodyEnc");
    if enc.is_empty() {
        return Ok(s(note, "body"));
    }
    secrets::unprotect(&enc).map_err(|_| "This locked note could not be decrypted here (it was locked by another user or on another machine).".to_string())
}

fn save(store: &Store, note: &Value) {
    store.put("notes", note["id"].as_str().unwrap_or(""), note);
}

pub fn create(store: &Store, agent_id: &str, title: &str, body: &str, tags: &Value, locked: bool) -> Result<Value, String> {
    if !agent_id.is_empty() {
        agent_folder(store, agent_id)?;
    }
    let body = clean_body(body)?;
    let now = agents::chrono_now();
    let note = json!({
        "id": agents::uuid(),
        "agentId": agent_id,
        "title": clean_title(title, if locked { "" } else { &body })?,
        "body": if locked { String::new() } else { body.clone() },
        "bodyEnc": if locked { secrets::protect(&body)? } else { String::new() },
        "locked": locked,
        "tags": clean_tags(tags)?,
        "pinned": false,
        "attachments": [],
        "sync": empty_sync(),
        "createdAt": now,
        "updatedAt": now,
    });
    save(store, &note);
    Ok(note)
}

/// What a change gives (None: unchanged).
#[derive(Default, Clone)]
pub struct Input {
    pub agent_id: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub tags: Option<Value>,
    pub pinned: Option<bool>,
    pub locked: Option<bool>,
    /// The updatedAt the editor started from; a note changed since then is not overwritten unless forced.
    pub base: Option<String>,
}

pub fn apply(store: &Store, id: &str, input: &Input, force: bool) -> Result<Value, Fail> {
    let note = get(store, id)?;
    if !force {
        if let Some(base) = &input.base {
            if *base != s(&note, "updatedAt") {
                return Err(Fail::Conflict);
            }
        }
    }
    let mut next = note.clone();
    if let Some(agent_id) = &input.agent_id {
        if *agent_id != s(&note, "agentId") {
            if !agent_id.is_empty() {
                agent_folder(store, agent_id)?;
            }
            next["agentId"] = json!(agent_id);
            next["sync"] = empty_sync();
        }
    }
    let old_text = plain(&note)?;
    let text = match &input.body {
        Some(b) => clean_body(b)?,
        None => old_text.clone(),
    };
    let locked = input.locked.unwrap_or_else(|| note["locked"].as_bool().unwrap_or(false));
    if let Some(t) = &input.title {
        next["title"] = json!(clean_title(t, if locked { "" } else { &text })?);
    }
    if let Some(t) = &input.tags {
        next["tags"] = json!(clean_tags(t)?);
    }
    if let Some(p) = input.pinned {
        next["pinned"] = json!(p);
    }
    if text != old_text || next["title"] != note["title"] {
        keep_version(&note, &old_text, "edit", false)?;
    }
    if locked {
        next["locked"] = json!(true);
        next["body"] = json!("");
        let enc = s(&note, "bodyEnc");
        next["bodyEnc"] = json!(if text == old_text && !enc.is_empty() { enc } else { secrets::protect(&text)? });
        if !s(&next["sync"], "file").is_empty() {
            let mut sync = empty_sync();
            sync["error"] = json!("Not written to a file while the note is locked.");
            next["sync"] = sync;
        }
        if note["locked"].as_bool() != Some(true) {
            lock_versions(id)?;
        }
    } else {
        next["locked"] = json!(false);
        next["body"] = json!(text);
        next["bodyEnc"] = json!("");
    }
    next["updatedAt"] = json!(agents::chrono_now());
    save(store, &next);
    let file = s(&next["sync"], "file");
    if !file.is_empty() && next["sync"]["conflict"].as_bool() != Some(true) && (text != old_text || s(&note["sync"], "file").is_empty()) {
        push(store, id, false)?;
    }
    Ok(get(store, id)?)
}

#[allow(dead_code)] // (the Notes menu deletes with an Undo: store.delete now, purge later)
pub fn remove(store: &Store, id: &str) -> Result<(), String> {
    get(store, id)?;
    store.delete("notes", id);
    purge(id);
    Ok(())
}

/// What a deleted note leaves behind: its earlier versions and its attachment files (the Notes menu removes them
/// once the Undo of the deletion is no longer offered).
pub fn purge(id: &str) {
    versions::delete(id);
    if safe_id(id) {
        let _ = crate::os::fs::remove_dir_all(notes_dir().join(id));
    }
}

// ---------- versions ----------

fn keep_version(note: &Value, text: &str, reason: &str, always: bool) -> Result<(), String> {
    let id = s(note, "id");
    let last = versions::list(&id, 1).first().map(|v| v.at);
    if !should_keep_version(text, &s(note, "title"), last, now_ms(), always) {
        return Ok(());
    }
    let locked = note["locked"].as_bool() == Some(true);
    let enc = if locked {
        let e = s(note, "bodyEnc");
        if e.is_empty() { secrets::protect(text)? } else { e }
    } else {
        String::new()
    };
    versions::add(&id, json!({"title": s(note, "title"), "tags": tags_of(note), "reason": reason, "body": if locked { "" } else { text }, "bodyEnc": enc}));
    Ok(())
}

/// The note is being locked: its earlier versions are encrypted too.
fn lock_versions(id: &str) -> Result<(), String> {
    for mut v in versions::list(id, VERSIONS_KEEP * 2) {
        let body = s(&v.data, "body");
        if !s(&v.data, "bodyEnc").is_empty() || body.is_empty() {
            continue;
        }
        v.data["bodyEnc"] = json!(secrets::protect(&body)?);
        v.data["body"] = json!("");
        versions::update(&v);
    }
    Ok(())
}

pub fn save_version(store: &Store, id: &str) -> Result<(), String> {
    let note = get(store, id)?;
    keep_version(&note, &plain(&note)?, "manual", true)
}

/// A version with its text (decrypted).
pub fn version_text(id: &str, vid: i64) -> Result<(versions::Version, String), String> {
    let v = versions::get(id, vid).ok_or_else(|| "Version not found.".to_string())?;
    let text = plain(&v.data)?;
    Ok((v, text))
}

pub fn restore_version(store: &Store, id: &str, vid: i64) -> Result<Value, Fail> {
    let (v, text) = version_text(id, vid)?;
    let note = get(store, id)?;
    keep_version(&note, &plain(&note)?, "restore", true)?;
    apply(store, id, &Input { title: Some(s(&v.data, "title")), body: Some(text), tags: Some(v.data["tags"].clone()), ..Default::default() }, true)
}

// ---------- with the agent ----------

/// What "Send" types: the selection when there is one, else the whole note (or its title when it is empty).
pub fn prompt_text(note: &Value, selection: &str) -> Result<String, String> {
    let text = if selection.trim().is_empty() { plain(note)? } else { selection.to_string() };
    Ok(if text.trim().is_empty() { s(note, "title") } else { text })
}

/// Adds a todo of the agent for every open "- [ ]" line it has no todo with that title for. (agent name, created, skipped)
pub fn to_todos(store: &Store, id: &str, agent_input: &str) -> Result<(String, usize, usize), String> {
    let note = get(store, id)?;
    let agent_id = if s(&note, "agentId").is_empty() { agent_input.to_string() } else { s(&note, "agentId") };
    if agent_id.is_empty() {
        return Err("Pick the agent the todos are for.".into());
    }
    let (_, agent_name) = agent_folder(store, &agent_id)?;
    let items = open_checklist(&plain(&note)?);
    if items.is_empty() {
        return Err("This note has no open checklist items (\"- [ ] ...\") to turn into todos.".into());
    }
    let mut have: std::collections::HashSet<String> =
        store.items("todos").into_iter().filter(|t| t["agentId"].as_str() == Some(&agent_id)).map(|t| s(&t, "title").to_lowercase()).collect();
    let (mut created, mut skipped) = (0, 0);
    for item in items {
        let title: String = item.chars().take(300).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() || !have.insert(title.to_lowercase()) {
            skipped += 1;
            continue;
        }
        let now = agents::chrono_now();
        let todo = json!({"id": agents::uuid(), "agentId": agent_id, "title": title, "notes": format!("From the note \"{}\".", s(&note, "title")),
            "status": "todo", "priority": "normal", "due": "", "createdAt": now, "updatedAt": now, "sentAt": null, "sentCount": 0, "doneAt": null});
        store.put("todos", todo["id"].as_str().unwrap_or(""), &todo);
        created += 1;
    }
    Ok((agent_name, created, skipped))
}

// ---------- a file in the agent's folder ----------

/// (full path, exists, changed outside Neximus) of the file a note is written to.
pub fn file_state(store: &Store, note: &Value) -> Option<(String, bool, bool)> {
    let file = s(&note["sync"], "file");
    let agent = s(note, "agentId");
    if file.is_empty() || agent.is_empty() {
        return None;
    }
    let (folder, _) = agent_folder(store, &agent).ok()?;
    let full = sync_target(&folder, &file).ok()?;
    let path = full.to_string_lossy().into_owned();
    match crate::os::fs::read(&full) {
        Ok(b) => Some((path, true, sha256_hex(&b) != s(&note["sync"], "hash"))),
        Err(_) => Some((path, false, false)),
    }
}

/// file "" stops writing the note to a file. The first write never replaces a file with other text.
pub fn set_sync(store: &Store, id: &str, file: &str) -> Result<Value, String> {
    let mut note = get(store, id)?;
    let name = file.trim();
    if name.is_empty() {
        note["sync"] = empty_sync();
        save(store, &note);
        return Ok(note);
    }
    if s(&note, "agentId").is_empty() {
        return Err("Only a note of an agent can be written to a file in its folder.".into());
    }
    if note["locked"].as_bool() == Some(true) {
        return Err("A locked note is not written to a file. Unlock it first.".into());
    }
    let (folder, _) = agent_folder(store, &s(&note, "agentId"))?;
    sync_target(&folder, name)?;
    let mut sync = empty_sync();
    sync["file"] = json!(name.replace('\\', "/"));
    note["sync"] = sync;
    save(store, &note);
    push(store, id, false)
}

/// Writes the note to its file. force: also over changes made outside Neximus.
pub fn push(store: &Store, id: &str, force: bool) -> Result<Value, String> {
    let mut note = get(store, id)?;
    let file = s(&note["sync"], "file");
    if file.is_empty() {
        return Err("This note is not written to a file.".into());
    }
    if note["locked"].as_bool() == Some(true) {
        return Err("A locked note is not written to a file.".into());
    }
    let (folder, _) = agent_folder(store, &s(&note, "agentId"))?;
    let full = sync_target(&folder, &file)?;
    let content = file_text(&s(&note, "body"));
    note["sync"]["error"] = json!("");
    let result: Result<bool, String> = (|| {
        let current = match crate::os::fs::read(&full) {
            Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        if let Some(cur) = &current {
            if *cur != content && !force && sha256_hex(cur.as_bytes()) != s(&note["sync"], "hash") {
                return Ok(false);
            }
        }
        if current.as_deref() != Some(content.as_str()) {
            if let Some(dir) = full.parent() {
                crate::os::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            crate::os::fs::write(&full, &content).map_err(|e| e.to_string())?;
        }
        Ok(true)
    })();
    match result {
        Ok(false) => note["sync"]["conflict"] = json!(true),
        Ok(true) => {
            note["sync"]["hash"] = json!(sha256_hex(content.as_bytes()));
            note["sync"]["at"] = json!(agents::chrono_now());
            note["sync"]["conflict"] = json!(false);
        }
        Err(e) => note["sync"]["error"] = json!(format!("Could not write {file}: {e}")),
    }
    save(store, &note);
    Ok(note)
}

/// Reads the file into the note (what the note held before is kept as a version).
pub fn pull(store: &Store, id: &str) -> Result<Value, Fail> {
    let mut note = get(store, id)?;
    let file = s(&note["sync"], "file");
    if file.is_empty() {
        return Err(Fail::Msg("This note is not written to a file.".into()));
    }
    let (folder, _) = agent_folder(store, &s(&note, "agentId"))?;
    let full = sync_target(&folder, &file)?;
    let text = crate::os::fs::read(&full).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| format!("Could not read {file}: {e}"))?;
    keep_version(&note, &s(&note, "body"), "pull", true)?;
    note["sync"]["hash"] = json!(sha256_hex(text.as_bytes()));
    note["sync"]["conflict"] = json!(false);
    note["sync"]["error"] = json!("");
    save(store, &note);
    let body = clean_body(&text)?;
    let body = body.strip_suffix('\n').unwrap_or(&body).to_string();
    apply(store, id, &Input { body: Some(body), ..Default::default() }, true)
}

// ---------- attachments ----------

pub fn attachment_file(note_id: &str, att_id: &str) -> Option<PathBuf> {
    (safe_id(note_id) && safe_id(att_id)).then(|| notes_dir().join(note_id).join(att_id))
}

/// Copies a file into the note's folder (off the UI thread): the attachment's JSON, not yet in the note.
pub fn copy_attachment(note_id: &str, source: &str) -> Result<Value, String> {
    if !safe_id(note_id) {
        return Err("This note cannot have attachments.".into());
    }
    let meta = crate::os::fs::metadata(source).map_err(|e| format!("{source}: {e}"))?;
    if !meta.nx_is_file() {
        return Err("Only files can be attached (not folders).".into());
    }
    if meta.len() > ATTACHMENT_MAX {
        return Err("That file is too big (at most 50 MB).".into());
    }
    let name = safe_name(source);
    let id = agents::uuid();
    let target = notes_dir().join(note_id).join(&id);
    let part = target.with_extension("part");
    crate::os::fs::create_dir_all(notes_dir().join(note_id)).map_err(|e| e.to_string())?;
    let size = match crate::os::fs::copy(source, &part) {
        Ok(n) => n,
        Err(e) => {
            let _ = crate::os::fs::remove_file(&part);
            return Err(e.to_string());
        }
    };
    if size > ATTACHMENT_MAX {
        let _ = crate::os::fs::remove_file(&part);
        return Err("That file is too big (at most 50 MB).".into());
    }
    crate::os::fs::rename(&part, &target).map_err(|e| e.to_string())?;
    let media = media_type(&name);
    Ok(json!({"id": id, "name": name, "size": size, "type": media, "addedAt": agents::chrono_now()}))
}

/// Adds a copied attachment to the note (not a change of the text: updatedAt stays).
pub fn add_attachment(store: &Store, id: &str, att: &Value) -> Result<(), String> {
    let mut note = match get(store, id) {
        Ok(n) => n,
        Err(e) => {
            if let Some(f) = attachment_file(id, &s(att, "id")) {
                let _ = crate::os::fs::remove_file(f);
            }
            return Err(e);
        }
    };
    let list = note["attachments"].as_array_mut().ok_or("Damaged note.")?;
    if list.len() >= ATTACHMENTS_MAX {
        if let Some(f) = attachment_file(id, &s(att, "id")) {
            let _ = crate::os::fs::remove_file(f);
        }
        return Err(format!("A note can have at most {ATTACHMENTS_MAX} attachments."));
    }
    list.push(att.clone());
    save(store, &note);
    Ok(())
}

pub fn remove_attachment(store: &Store, id: &str, att_id: &str) -> Result<(), String> {
    let mut note = get(store, id)?;
    let list = note["attachments"].as_array_mut().ok_or("Damaged note.")?;
    let before = list.len();
    list.retain(|a| a["id"].as_str() != Some(att_id));
    if list.len() == before {
        return Err("Attachment not found.".into());
    }
    save(store, &note);
    if let Some(f) = attachment_file(id, att_id) {
        let _ = crate::os::fs::remove_file(f);
    }
    Ok(())
}

// ---------- search ----------

/// Notes that hold every word (a locked note: title and tags only), with a bit of text around the first match.
pub fn search(store: &Store, query: &str) -> Vec<(String, String)> {
    let words = search_words(query);
    if words.is_empty() {
        return Vec::new();
    }
    all(store)
        .iter()
        .filter_map(|n| {
            let body = if n["locked"].as_bool() == Some(true) { String::new() } else { s(n, "body") };
            search_match(&s(n, "title"), &tags_of(n), &body, &words).map(|snip| (s(n, "id"), snip))
        })
        .collect()
}

// ---------- the note_versions table (legacy/server/db.ts) ----------

pub mod versions {
    use super::*;

    pub struct Version {
        pub id: i64,
        pub note_id: String,
        pub at: i64,
        pub data: Value,
    }

    thread_local! {
        static DB: RefCell<Option<Connection>> = const { RefCell::new(None) };
    }

    fn with<R>(f: impl FnOnce(&Connection) -> R) -> Option<R> {
        DB.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_none() {
                let conn = Connection::open(store::machine_data_dir().join("neximus.db")).ok()?;
                let _ = conn.busy_timeout(std::time::Duration::from_secs(3));
                let _ = conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS note_versions (id INTEGER PRIMARY KEY AUTOINCREMENT, note_id TEXT NOT NULL, at INTEGER NOT NULL, data TEXT NOT NULL);
                     CREATE INDEX IF NOT EXISTS note_versions_by_note ON note_versions (note_id, id DESC);",
                );
                *d = Some(conn);
            }
            d.as_ref().map(f)
        })
    }

    pub fn add(note_id: &str, mut data: Value) {
        let at = super::now_ms();
        data["at"] = json!(at);
        with(|c| {
            let _ = c.execute("INSERT INTO note_versions (note_id, at, data) VALUES (?1, ?2, ?3)", params![note_id, at, data.to_string()]);
            let _ = c.execute(
                "DELETE FROM note_versions WHERE note_id = ?1 AND id NOT IN (SELECT id FROM note_versions WHERE note_id = ?1 ORDER BY id DESC LIMIT ?2)",
                params![note_id, VERSIONS_KEEP as i64],
            );
        });
    }

    fn row(r: &crate::os::db::Row) -> rusqlite::Result<Version> {
        let data: String = r.get(3)?;
        let data: Value = serde_json::from_str(&data).unwrap_or(json!({}));
        Ok(Version { id: r.get(0)?, note_id: r.get(1)?, at: r.get(2)?, data })
    }

    /// Newest first.
    pub fn list(note_id: &str, limit: usize) -> Vec<Version> {
        with(|c| {
            c.query_map("SELECT id, note_id, at, data FROM note_versions WHERE note_id = ?1 ORDER BY id DESC LIMIT ?2", params![note_id, limit as i64], row).map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default()
        })
        .unwrap_or_default()
    }

    pub fn count(note_id: &str) -> usize {
        list(note_id, VERSIONS_KEEP).len()
    }

    pub fn get(note_id: &str, id: i64) -> Option<Version> {
        with(|c| c.query_row("SELECT id, note_id, at, data FROM note_versions WHERE note_id = ?1 AND id = ?2", params![note_id, id], row).ok()).flatten()
    }

    pub fn update(v: &Version) {
        let mut data = v.data.clone();
        data["at"] = json!(v.at);
        with(|c| c.execute("UPDATE note_versions SET data = ?1 WHERE id = ?2 AND note_id = ?3", params![data.to_string(), v.id, v.note_id]));
    }

    pub fn delete(note_id: &str) {
        with(|c| c.execute("DELETE FROM note_versions WHERE note_id = ?1", params![note_id]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The operations on a throwaway database: conflicts, versions, todos, the file in the agent folder,
    /// attachments, search, restore and removal. (Locking is left to the secrets tests: their key file is global.)
    #[test]
    fn operations() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-notes-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("agent")).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        let folder = dir.join("agent").to_string_lossy().into_owned();
        store.put("agents", "a1", &json!({"id": "a1", "name": "Agent one", "folder": folder}));

        let note = create(&store, "a1", "Untitled", "- [ ] one\n- [ ] two", &json!("x"), false).unwrap();
        let id = s(&note, "id");
        assert_eq!(tags_of(&note), vec!["x"]);
        let stale = Input { body: Some("new".into()), base: Some("old".into()), ..Default::default() };
        assert!(matches!(apply(&store, &id, &stale, false), Err(Fail::Conflict)));
        let base = s(&get(&store, &id).unwrap(), "updatedAt");
        let n = apply(&store, &id, &Input { title: Some("".into()), body: Some("# Plan\n- [ ] one\n- [ ] two".into()), base: Some(base), ..Default::default() }, false).ok().unwrap();
        assert_eq!(s(&n, "title"), "Plan");
        assert_eq!(versions::count(&id), 1);
        apply(&store, &id, &Input { body: Some("# Plan\n- [ ] one\n- [ ] two\n- [x] three".into()), ..Default::default() }, false).ok().unwrap();
        assert_eq!(versions::count(&id), 1, "one version per editing session");
        save_version(&store, &id).unwrap();
        assert_eq!(versions::count(&id), 2);

        assert_eq!(to_todos(&store, &id, "").unwrap(), ("Agent one".to_string(), 2, 0));
        assert_eq!(to_todos(&store, &id, "").unwrap().1, 0);
        assert_eq!(store.items("todos").len(), 2);

        let n = set_sync(&store, &id, "NOTES.md").unwrap();
        let file = dir.join("agent/NOTES.md");
        let written = crate::os::fs::read_to_string(&file).unwrap();
        assert_eq!(written, "# Plan\n- [ ] one\n- [ ] two\n- [x] three\n");
        assert_eq!(s(&n["sync"], "hash"), sha256_hex(written.as_bytes()));
        assert_eq!(file_state(&store, &n).map(|f| f.2), Some(false));
        crate::os::fs::write(&file, "edited outside\n").unwrap();
        assert_eq!(file_state(&store, &get(&store, &id).unwrap()).map(|f| f.2), Some(true));
        let n = apply(&store, &id, &Input { body: Some("mine".into()), ..Default::default() }, false).ok().unwrap();
        assert_eq!(n["sync"]["conflict"], json!(true));
        assert_eq!(crate::os::fs::read_to_string(&file).unwrap(), "edited outside\n");
        let n = pull(&store, &id).ok().unwrap();
        assert_eq!(s(&n, "body"), "edited outside");
        assert_eq!(n["sync"]["conflict"], json!(false));
        apply(&store, &id, &Input { body: Some("after pull".into()), ..Default::default() }, false).ok().unwrap();
        assert_eq!(crate::os::fs::read_to_string(&file).unwrap(), "after pull\n");

        let src = dir.join("pic.png");
        crate::os::fs::write(&src, b"\x89PNG....").unwrap();
        let att = copy_attachment(&id, &src.to_string_lossy()).unwrap();
        assert_eq!(s(&att, "type"), "image/png");
        add_attachment(&store, &id, &att).unwrap();
        let path = attachment_file(&id, &s(&att, "id")).unwrap();
        assert!(path.nx_exists());
        assert_eq!(get(&store, &id).unwrap()["attachments"].as_array().unwrap().len(), 1);
        remove_attachment(&store, &id, &s(&att, "id")).unwrap();
        assert!(!path.nx_exists());

        assert_eq!(search(&store, "after #x").len(), 1);
        assert!(search(&store, "nothing-like-it").is_empty());

        let oldest = versions::list(&id, 50).last().map(|v| v.id).unwrap();
        let n = restore_version(&store, &id, oldest).ok().unwrap();
        assert_eq!(s(&n, "body"), "- [ ] one\n- [ ] two");
        assert!(versions::count(&id) >= 3);

        crate::os::fs::create_dir_all(notes_dir().join(&id)).unwrap();
        remove(&store, &id).unwrap();
        assert!(get(&store, &id).is_err());
        assert_eq!(versions::count(&id), 0);
        assert!(!notes_dir().join(&id).nx_exists());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
