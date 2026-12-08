//! Code (web/js/code.js): a project's files in CodeMirror with the language servers of src/code/lsp.rs (the
//! desktop's LSP client), and the Search, Diff, Snippets and Problems tabs of src/views/code.rs.
//!
//! The LSP client works on the app's text editors: for each file the page opens, a hidden Raven TextEditor holds
//! the page's text and is attached like an editor of the agent window (didOpen, didChange, diagnostics). Positions
//! travel as the LSP's (line from 0, UTF-16 character), which is what CodeMirror's strings count in.
//!
//! - `GET /api/code/projects`, `POST /api/code/folder`; `GET /api/code/ls?folder&dir`; `GET|PUT /api/code/file`
//! - `POST /api/code/doc/open` {folder, rel, text} -> {doc}; `POST /api/code/doc/{doc}/change` {text};
//!   `POST /api/code/doc/{doc}/close`; `GET /api/code/doc/{doc}/diags`;
//!   `POST /api/code/doc/{doc}/{hover|complete|definition}` {line, ch}
//! - `GET /api/code/problems`, `POST /api/code/restart`
//! - `POST /api/code/search` -> {job}; `POST /api/code/replace` {preview?}
//! - `POST /api/code/diff` {mode: files|git, left, right, file, rev}
//! - `GET /api/code/snippets`, `PUT /api/code/snippets/{id}`, `DELETE /api/code/snippets/{id}`,
//!   `POST /api/code/snippets/import`, `GET /api/code/snippets/export?format`
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{on_ui, ApiError, ApiResult};
use super::{blocking, download, s, start_job};
use crate::app;
use crate::views::code::codecore::{lsp, pos, search, snippets, textdiff, uri};
use axum::extract::{DefaultBodyLimit, Path as P, Query};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn routes() -> Router {
    Router::new()
        .route("/api/code/projects", get(projects))
        .route("/api/code/folder", post(set_folder))
        .route("/api/code/ls", get(ls))
        .route("/api/code/file", get(file_get).put(file_put).layer(DefaultBodyLimit::max(32 << 20)))
        .route("/api/code/doc/open", post(doc_open).layer(DefaultBodyLimit::max(32 << 20)))
        .route("/api/code/doc/{doc}/change", post(doc_change).layer(DefaultBodyLimit::max(32 << 20)))
        .route("/api/code/doc/{doc}/close", post(doc_close))
        .route("/api/code/doc/{doc}/diags", get(doc_diags))
        .route("/api/code/doc/{doc}/{op}", post(doc_request))
        .route("/api/code/problems", get(problems))
        .route("/api/code/restart", post(restart))
        .route("/api/code/search", post(search_run))
        .route("/api/code/replace", post(replace))
        .route("/api/code/diff", post(diff))
        .route("/api/code/snippets", get(snippets_list))
        .route("/api/code/snippets/import", post(snippets_import))
        .route("/api/code/snippets/export", get(snippets_export))
        .route("/api/code/snippets/{id}", put(snippet_put))
        .route("/api/code/snippets/{id}", delete(snippet_delete))
}

const MAX_FILE: u64 = 20 << 20;

fn norm(f: &str) -> String {
    let f = f.trim();
    if f.len() > 1 { f.trim_end_matches('/').to_string() } else { f.to_string() }
}

fn folder_of(v: &str) -> ApiResult<String> {
    let f = norm(v);
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return Err(ApiError::bad("Choose an existing project folder first."));
    }
    Ok(f)
}

/// A file of the project: `rel` inside `folder` (no way out of it with ..).
fn path_in(folder: &str, rel: &str) -> ApiResult<PathBuf> {
    let rel = rel.trim_start_matches('/');
    if rel.split('/').any(|p| p == "..") {
        return Err(ApiError::bad("The path goes out of the project."));
    }
    Ok(Path::new(folder).join(rel))
}

// ---------- projects and files ----------

async fn projects() -> ApiResult<Json<Value>> {
    Ok(Json(
        on_ui(|| {
            let agents = app::with(|a| a.agents.clone());
            let extra: Vec<String> = app::with(|a| a.store.setting("codeFolders")).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default();
            let mut list: Vec<Value> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for a in &agents {
                let f = norm(&a.folder());
                if f.is_empty() || seen.contains(&f) {
                    continue;
                }
                list.push(json!({ "folder": f, "label": format!("{}  ·  {}", a.name(), f) }));
                seen.push(f);
            }
            for f in extra.iter().map(|f| norm(f)) {
                if !f.is_empty() && !seen.contains(&f) {
                    list.push(json!({ "folder": f, "label": f }));
                    seen.push(f);
                }
            }
            let current = app::with(|a| a.store.setting("codeFolder")).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            json!({ "projects": list, "current": current })
        })
        .await?,
    ))
}

async fn set_folder(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let f2 = f.clone();
    on_ui(move || {
        app::with(|a| {
            let is_agent = a.agents.iter().any(|x| norm(&x.folder()) == f2);
            let mut extra: Vec<Value> = a.store.setting("codeFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            if !is_agent && !extra.iter().any(|x| x.as_str() == Some(&f2)) {
                extra.push(json!(f2));
                a.store.set_setting("codeFolders", &Value::Array(extra));
            }
            a.store.set_setting("codeFolder", &json!(f2));
        })
    })
    .await?;
    Ok(Json(json!({ "folder": f })))
}

/// The entries of a folder of the project (folders first); .git and the like are left out.
async fn ls(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let folder = folder_of(q.get("folder").map(String::as_str).unwrap_or(""))?;
    let dir = q.get("dir").cloned().unwrap_or_default();
    let path = path_in(&folder, &dir)?;
    blocking(move || {
        let mut list: Vec<(bool, String, u64)> = crate::os::fs::read_dir(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .filter_map(|e| e.ok())
            .filter(|e| !matches!(e.file_name().to_str(), Some(".git" | ".hg" | ".svn")))
            .map(|e| {
                let is_dir = e.path().nx_is_dir();
                (!is_dir, e.file_name().to_string_lossy().into_owned(), e.metadata().map(|m| m.len()).unwrap_or(0))
            })
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
        let base = dir.trim_matches('/');
        Ok(Json(json!(list
            .iter()
            .map(|(file, name, size)| json!({ "name": name, "rel": if base.is_empty() { name.clone() } else { format!("{base}/{name}") }, "dir": !file, "size": size }))
            .collect::<Vec<_>>())))
    })
    .await
}

async fn file_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let folder = folder_of(q.get("folder").map(String::as_str).unwrap_or(""))?;
    let path = path_in(&folder, q.get("rel").map(String::as_str).unwrap_or(""))?;
    blocking(move || {
        let meta = crate::os::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > MAX_FILE {
            return Err("The file is over 20 MB: too big for the editor.".into());
        }
        let bytes = crate::os::fs::read(&path).map_err(|e| e.to_string())?;
        let text = String::from_utf8(bytes).map_err(|_| "Not a text file (it is not UTF-8).".to_string())?;
        Ok(Json(json!({ "text": text, "size": meta.len() })))
    })
    .await
}

async fn file_put(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let path = path_in(&folder, &s(&b, "rel"))?;
    let text = s(&b, "text");
    let p2 = path.clone();
    blocking(move || crate::os::fs::write(&p2, text).map_err(|e| format!("{}: {e}", p2.display()))).await?;
    // the language server hears of it (didSave) when the file is open
    let doc = s(&b, "doc");
    if !doc.is_empty() {
        on_ui(move || {
            if let Some(e) = editor_of(&doc) {
                lsp::saved(e);
            }
        })
        .await?;
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------- documents of the language servers ----------

struct WebDoc {
    editor: Rid,
    /// for answers about other files: the project they are in
    folder: String,
    rel: String,
}

thread_local! {
    static DOCS: RefCell<HashMap<String, WebDoc>> = RefCell::new(HashMap::new());
}

fn editor_of(doc: &str) -> Option<Rid> {
    DOCS.with(|d| d.borrow().get(doc).map(|x| x.editor))
}

fn set_text(editor: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
}

/// A file opened in the page: a hidden editor with its text, attached to the language server of its kind.
async fn doc_open(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let rel = s(&b, "rel").trim_start_matches('/').to_string();
    path_in(&folder, &rel)?;
    let text = s(&b, "text");
    on_ui(move || -> ApiResult<Value> {
        // a file has one document per server: the one of an earlier page (closed without saying so, or another
        // tab) gives its place
        let old: Vec<String> = DOCS.with(|d| d.borrow().iter().filter(|(_, x)| x.folder == folder && x.rel == rel).map(|(k, _)| k.clone()).collect());
        for k in old {
            if let Some(d) = DOCS.with(|m| m.borrow_mut().remove(&k)) {
                lsp::detach(d.editor);
                unsafe { Rwidget_destroy(d.editor) };
            }
        }
        let editor = widget_from_xml(r#"<TextEditor Name="web.lsp.doc"/>"#);
        if editor == R_INVALID_ID {
            return Err(ApiError::bad("The editor of the language servers could not be made."));
        }
        set_text(editor, &text);
        lsp::attach(editor, &folder, &rel);
        let id = crate::views::devtoys::toyscore::gen::uuid_v4();
        DOCS.with(|d| d.borrow_mut().insert(id.clone(), WebDoc { editor, folder, rel: rel.clone() }));
        let (_, server, ready) = lsp::diagnostics_of(editor);
        let lang = crate::views::code::codecore::servers::language_of(&rel);
        let missing = match (lang, server) {
            (Some((_, spec)), None) => Some(json!({ "name": spec.name, "install": spec.install })),
            _ => None,
        };
        Ok(json!({ "doc": id, "server": server, "ready": ready, "missing": missing }))
    })
    .await?
    .map(Json)
}

async fn doc_change(P(doc): P<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let text = s(&b, "text");
    on_ui(move || -> ApiResult<Value> {
        let e = editor_of(&doc).ok_or_else(|| ApiError::not_found("This document is closed."))?;
        set_text(e, &text);
        lsp::changed(e);
        Ok(json!({ "ok": true }))
    })
    .await?
    .map(Json)
}

async fn doc_close(P(doc): P<String>) -> ApiResult<Json<Value>> {
    on_ui(move || {
        if let Some(d) = DOCS.with(|m| m.borrow_mut().remove(&doc)) {
            lsp::detach(d.editor);
            unsafe { Rwidget_destroy(d.editor) };
        }
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn doc_diags(P(doc): P<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let e = editor_of(&doc).ok_or_else(|| ApiError::not_found("This document is closed."))?;
        let (diags, server, ready) = lsp::diagnostics_of(e);
        Ok(json!({
            "server": server, "ready": ready,
            "diags": diags.iter().map(|d| json!({ "from": [d.start.0, d.start.1], "to": [d.end.0, d.end.1], "severity": d.severity, "message": d.message, "source": d.source })).collect::<Vec<_>>(),
        }))
    })
    .await?
    .map(Json)
}

/// A location of an answer (Location or LocationLink) as the page opens it.
fn location(v: &Value, folder: &str) -> Option<Value> {
    let u = v["uri"].as_str().or_else(|| v["targetUri"].as_str())?;
    let r = if v["range"].is_object() { &v["range"] } else if v["targetSelectionRange"].is_object() { &v["targetSelectionRange"] } else { &v["targetRange"] };
    let path = uri::to_path(u)?;
    let ps = path.to_string_lossy().into_owned();
    let rel = path.strip_prefix(folder).ok().map(|p| p.to_string_lossy().into_owned());
    Some(json!({ "path": ps, "rel": rel, "line": r["start"]["line"], "ch": r["start"]["character"] }))
}

/// hover | complete | definition at {line, ch} of a document.
async fn doc_request(P((doc, op)): P<(String, String)>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let method = match op.as_str() {
        "hover" => "textDocument/hover",
        "complete" => "textDocument/completion",
        "definition" => "textDocument/definition",
        _ => return Err(ApiError::not_found("Unknown request.")),
    };
    let line = b["line"].as_u64().unwrap_or(0) as i32;
    let ch = b["ch"].as_u64().unwrap_or(0) as u32;
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Value, String>>();
    let folder = on_ui(move || -> ApiResult<String> {
        let (e, folder) = DOCS.with(|d| d.borrow().get(&doc).map(|x| (x.editor, x.folder.clone()))).ok_or_else(|| ApiError::not_found("This document is closed."))?;
        // the column of the editor is in bytes
        let text = crate::ui::editor_text(e);
        let lt = text.split('\n').nth(line.max(0) as usize).unwrap_or("");
        let col = pos::utf16_to_byte(lt, ch) as i32;
        let extra = if method == "textDocument/completion" { json!({ "context": { "triggerKind": 1 } }) } else { json!({}) };
        lsp::request_at(e, method, line, col, extra, move |r| {
            let _ = tx.send(r);
        });
        Ok(folder)
    })
    .await??;
    let r = tokio::time::timeout(std::time::Duration::from_secs(20), rx).await.map_err(|_| ApiError::bad("The language server did not answer in time."))?.map_err(|_| ApiError::bad("No answer."))?.map_err(ApiError::bad)?;
    Ok(Json(match op.as_str() {
        "hover" => json!({ "markdown": if r.is_null() { String::new() } else { lsp::hover_text(&r) } }),
        "definition" => {
            let list: Vec<Value> = match &r {
                Value::Array(a) => a.iter().filter_map(|x| location(x, &folder)).collect(),
                Value::Null => vec![],
                other => location(other, &folder).into_iter().collect(),
            };
            json!({ "locations": list })
        }
        _ => {
            let items = if r.is_array() { r.as_array().cloned().unwrap_or_default() } else { r["items"].as_array().cloned().unwrap_or_default() };
            let list: Vec<Value> = items
                .iter()
                .take(300)
                .map(|it| {
                    let te = &it["textEdit"];
                    let range = if te["range"].is_object() { &te["range"] } else { &te["replace"] };
                    json!({
                        "label": it["label"], "kind": it["kind"], "detail": it["detail"], "sort": it["sortText"], "filter": it["filterText"],
                        "insert": te["newText"].as_str().or(it["insertText"].as_str()).unwrap_or(it["label"].as_str().unwrap_or("")),
                        "snippet": it["insertTextFormat"].as_u64() == Some(2),
                        "from": range["start"].is_object().then(|| json!([range["start"]["line"], range["start"]["character"]])),
                        "to": range["end"].is_object().then(|| json!([range["end"]["line"], range["end"]["character"]])),
                        "doc": it["documentation"]["value"].as_str().or(it["documentation"].as_str()),
                    })
                })
                .collect();
            json!({ "items": list, "incomplete": r["isIncomplete"].as_bool().unwrap_or(false) })
        }
    }))
}

async fn problems() -> ApiResult<Json<Value>> {
    let (list, servers) = on_ui(|| (lsp::problems(), lsp::servers_state())).await?;
    let installed = lsp::installed();
    Ok(Json(json!({
        "problems": list.iter().map(|p| json!({ "folder": p.folder, "rel": p.rel, "path": p.path, "line": p.line, "col": p.col, "severity": p.severity, "message": p.message, "source": p.source, "open": p.open })).collect::<Vec<_>>(),
        "servers": servers.iter().map(|(n, r, st)| json!({ "name": n, "root": r, "state": st })).collect::<Vec<_>>(),
        "installed": installed.iter().map(|(n, path, inst)| json!({ "name": n, "path": path, "install": inst })).collect::<Vec<_>>(),
    })))
}

async fn restart() -> ApiResult<Json<Value>> {
    on_ui(lsp::restart).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- search and replace ----------

fn query_of(b: &Value) -> search::Query {
    search::Query { text: s(b, "text"), regex: b["regex"].as_bool().unwrap_or(false), case: b["case"].as_bool().unwrap_or(false), word: b["word"].as_bool().unwrap_or(false), include: s(b, "include"), exclude: s(b, "exclude") }
}

async fn search_run(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let q = query_of(&b);
    search::build_regex(&q).map_err(ApiError::bad)?;
    let id = start_job(move |job| {
        let o = search::search(Path::new(&folder), &q, 5000, &job.cancel)?;
        Ok(json!({
            "files": o.files.iter().map(|f| json!({ "rel": f.rel, "hits": f.hits.iter().map(|h| json!({ "line": h.line, "text": h.text.chars().take(400).collect::<String>(), "spans": h.spans })).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "matches": o.matches, "scanned": o.scanned, "truncated": o.truncated, "stopped": job.stopped(),
        }))
    });
    Ok(Json(json!({ "job": id })))
}

/// Replace all: the changes (preview), or they are written. `texts`: the page's open files with unsaved text
/// ({rel: text}), changed instead of the file on disk (the page applies the answer's `texts` to its editors).
async fn replace(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let q = query_of(&b);
    let re = search::build_regex(&q).map_err(ApiError::bad)?;
    let with = s(&b, "with");
    let preview = b["preview"].as_bool().unwrap_or(true);
    let rels: Vec<String> = b["files"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    let open: HashMap<String, String> = b["texts"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default();
    blocking(move || {
        let literal = !q.regex;
        let mut files = Vec::new();
        let mut texts = serde_json::Map::new();
        let mut total = 0;
        let mut errors = Vec::new();
        for rel in rels {
            let Ok(path) = path_in(&folder, &rel) else { continue };
            let text = match open.get(&rel) {
                Some(t) => Some(t.clone()),
                None => search::read_text(&path),
            };
            let Some(text) = text else { continue };
            let (new, changes, n) = search::replace_all(&text, &re, &with, literal);
            if n == 0 || new == text {
                continue;
            }
            total += n;
            files.push(json!({ "rel": rel, "count": n, "changes": changes.iter().take(200).map(|c| json!({ "line": c.line, "before": c.before, "after": c.after })).collect::<Vec<_>>(), "more": changes.len().saturating_sub(200) }));
            if !preview {
                if open.contains_key(&rel) {
                    texts.insert(rel.clone(), json!(new));
                } else if let Err(e) = crate::os::fs::write(&path, &new) {
                    errors.push(format!("{rel}: {e}"));
                }
            }
        }
        Ok(Json(json!({ "files": files, "total": total, "texts": texts, "errors": errors })))
    })
    .await
}

// ---------- diff ----------

fn git_show(dir: &str, rev: &str, name: &str) -> Result<String, String> {
    let o = crate::os::process::Command::new("git").envs(crate::agents::git_trust_env()).args(["show", &format!("{rev}:./{name}")]).current_dir(dir).output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn read_side(path: &str) -> Result<String, String> {
    let meta = crate::os::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
    if meta.len() > MAX_FILE {
        return Err(format!("{path}: over 20 MB"));
    }
    String::from_utf8(crate::os::fs::read(path).map_err(|e| e.to_string())?).map_err(|_| format!("{path}: not a text file"))
}

/// Two files (paths of the server), or a file and its version at a git revision: the unified rows of
/// src/code/textdiff.rs with the text of each line.
async fn diff(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let (left, right, llabel, rlabel) = if s(&b, "mode") == "git" {
            let file = s(&b, "file");
            let rev = if s(&b, "rev").trim().is_empty() { "HEAD".to_string() } else { s(&b, "rev").trim().to_string() };
            let p = PathBuf::from(&file);
            let dir = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let right = if p.nx_exists() { read_side(&file)? } else { String::new() };
            let left = match git_show(&dir, &rev, &name) {
                Ok(t) => t,
                Err(e) if e.contains("exists on disk, but not in") || e.contains("does not exist in") => String::new(),
                Err(e) => return Err(e),
            };
            (left, right, format!("{file} @ {rev}"), file)
        } else {
            let (l, r) = (s(&b, "left"), s(&b, "right"));
            (read_side(&l)?, read_side(&r)?, l, r)
        };
        let d = textdiff::diff(&left, &right);
        let (ll, rl) = (textdiff::lines(&left), textdiff::lines(&right));
        let rows: Vec<Value> = textdiff::unified(&d)
            .iter()
            .take(20000)
            .map(|r| {
                let text = match (r.old, r.new) {
                    (Some(o), _) if r.sign != '+' => ll.get(o).map(|x| textdiff::body(x)).unwrap_or(""),
                    (_, Some(n)) => rl.get(n).map(|x| textdiff::body(x)).unwrap_or(""),
                    _ => "",
                };
                json!({ "sign": r.sign.to_string(), "old": r.old.map(|x| x + 1), "new": r.new.map(|x| x + 1), "text": text, "hunk": r.hunk })
            })
            .collect();
        Ok(Json(json!({ "rows": rows, "added": d.added, "removed": d.removed, "hunks": d.hunks.len(), "left": llabel, "right": rlabel })))
    })
    .await
}

// ---------- snippets (the "snippets" collection, shared with the desktop's Snippets tab) ----------

async fn snippets_list() -> ApiResult<Json<Value>> {
    let list = on_ui(|| app::with(|a| a.store.items("snippets"))).await?;
    let mut v: Vec<snippets::Snippet> = list.iter().map(snippets::Snippet::from_json).collect();
    v.sort_by(|a, b| b.last_used.max(b.updated_at).cmp(&a.last_used.max(a.updated_at)));
    Ok(Json(json!(v.iter().map(|s| s.to_json()).collect::<Vec<_>>())))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

async fn snippet_put(P(id): P<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let mut sn = snippets::Snippet::from_json(&b);
    if sn.title.trim().is_empty() {
        return Err(ApiError::bad("Give the snippet a title."));
    }
    sn.id = id;
    sn.updated_at = now_ms();
    if sn.created_at == 0 {
        sn.created_at = sn.updated_at;
    }
    let doc = sn.to_json();
    let d2 = doc.clone();
    on_ui(move || app::with(|a| a.store.put("snippets", &sn.id, &d2))).await?;
    Ok(Json(doc))
}

async fn snippet_delete(P(id): P<String>) -> ApiResult<Json<Value>> {
    on_ui(move || app::with(|a| a.store.delete("snippets", &id))).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn snippets_import(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let list = snippets::import(&s(&b, "text"), &s(&b, "language")).map_err(ApiError::bad)?;
    let n = list.len();
    on_ui(move || {
        app::with(|a| {
            for sn in list {
                a.store.put("snippets", &sn.id, &sn.to_json());
            }
        })
    })
    .await?;
    Ok(Json(json!({ "imported": n })))
}

async fn snippets_export(Query(q): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let list = on_ui(|| app::with(|a| a.store.items("snippets"))).await?;
    let v: Vec<snippets::Snippet> = list.iter().map(snippets::Snippet::from_json).collect();
    let vscode = q.get("format").is_some_and(|f| f == "vscode");
    Ok(if vscode { download("snippets.code-snippets", "application/json", snippets::export_vscode(&v)) } else { download("snippets.json", "application/json", snippets::export_ours(&v)) })
}
