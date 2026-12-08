//! WP5 SQL: connections, queries, grids, structure, backups, transfers.
//!
//! The same calls (paths, bodies, answers) the web UI's pages make (web/js/sql*.js), as the Electron app's server
//! answered them (legacy/server/sql/routes.js, all under /api/sql), done by the desktop app's SQL engine
//! (src/sql, `crate::views::sql::sqlcore`). Every call that talks to a database, a file or an SSH server runs in
//! `tokio::task::spawn_blocking` (the engine blocks); none of them needs the app's own state (the saved
//! connections are read and written through the store, which works on any thread).
//!
//! Beyond the old server: the engine's other drivers (DuckDB, ClickHouse, CockroachDB, TiDB, libSQL), backups with
//! the built-in engine (compression, encryption, SFTP / S3 destinations, restore with a preview), transfers,
//! schema and data compares, migrations, saved tasks with their schedules, fake data, saved queries, the
//! natural-language helper and the monitor. Long work runs as a job the page polls ("work", see `Work`).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::ApiError;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Instant;

use crate::views::sql::sqlcore as core;
use core::client::ResultSet;
use core::copy::{self, Place, TransferCfg};
use core::manager::{self, ExecError, ExecLine, ExecReq, Opening};
use core::records::{self, ConnInput, ConnRec};
use core::{bookmarks, diff, dump, fakegen, nl, stats, tasks, transfer};
use core::{Change, Col, ColumnInfo, Ctx, FkInfo, IndexInfo, Kind, OrderBy, SqlError, TableInfo, UserInput, Value};

/// The sync endpoints (/api/sql/sync/...): api_sql/sync.rs.
mod sync;
/// The whole-database migration endpoints (/api/sql/migration/...): api_sql/migration.rs.
mod migration;

/// Generate data (a whole database, rules, presets, AI) and masked copies: api_sql/generate.rs.
mod generate;

pub fn routes() -> Router {
    let api = Router::new()
        // ----- what the page shows: connections and jobs (also sent on /ws/events as "sql") -----
        .route("/api/sql/state", get(state_route))
        .route("/api/sql/servers", get(ssh_servers))
        // ----- saved connections -----
        .route("/api/sql/connections", get(list_connections).post(add_connection))
        .route("/api/sql/connections/{id}", put(update_connection).delete(delete_connection))
        .route("/api/sql/connections/{id}/duplicate", post(duplicate_connection))
        .route("/api/sql/test", post(test_connection))
        // ----- scripts -----
        .route("/api/sql/scripts", get(list_scripts))
        .route("/api/sql/scripts/{name}", get(read_script).put(write_script).delete(delete_script))
        .route("/api/sql/scripts/{name}/rename", post(rename_script))
        // ----- export downloads, import uploads, dump jobs -----
        .route("/api/sql/download/{token}", get(download))
        .route("/api/sql/import/preview", post(import_preview))
        .route("/api/sql/import/{token}", delete(drop_upload))
        .route("/api/sql/jobs/{job}/log", get(job_log))
        .route("/api/sql/jobs/{job}/cancel", post(job_cancel))
        .route("/api/sql/jobs/{job}/download", get(job_download))
        .route("/api/sql/jobs/clear", post(jobs_clear))
        // ----- a connection -----
        .route("/api/sql/c/{id}/connect", post(connect))
        .route("/api/sql/c/{id}/disconnect", post(disconnect))
        .route("/api/sql/c/{id}/meta", get(meta))
        .route("/api/sql/c/{id}/databases", get(databases))
        .route("/api/sql/c/{id}/schemas", get(schemas))
        .route("/api/sql/c/{id}/objects", get(objects))
        .route("/api/sql/c/{id}/table", get(table))
        .route("/api/sql/c/{id}/ddl", post(ddl))
        .route("/api/sql/c/{id}/completion", get(completion))
        .route("/api/sql/c/{id}/er", get(er))
        .route("/api/sql/c/{id}/er/layout", put(er_layout))
        .route("/api/sql/c/{id}/object", post(object_action))
        .route("/api/sql/c/{id}/bulk", post(bulk))
        .route("/api/sql/c/{id}/data", post(table_data))
        .route("/api/sql/c/{id}/count", post(table_count))
        .route("/api/sql/c/{id}/edits", post(edits))
        .route("/api/sql/c/{id}/alter", post(alter))
        .route("/api/sql/c/{id}/exec", post(exec))
        .route("/api/sql/c/{id}/more", post(more))
        .route("/api/sql/c/{id}/cancel", post(cancel))
        .route("/api/sql/c/{id}/tx", post(tx))
        .route("/api/sql/c/{id}/tab/close", post(tab_close))
        .route("/api/sql/c/{id}/explain", post(explain))
        .route("/api/sql/c/{id}/history", get(history).delete(clear_history))
        .route("/api/sql/c/{id}/export", post(prepare_export))
        .route("/api/sql/c/{id}/import", post(import_csv))
        .route("/api/sql/c/{id}/dump/tools", get(dump_tools))
        .route("/api/sql/c/{id}/dump", post(dump_start))
        .route("/api/sql/c/{id}/sessions", get(sessions))
        .route("/api/sql/c/{id}/sessions/kill", post(kill_session))
        .route("/api/sql/c/{id}/users", get(users))
        .route("/api/sql/c/{id}/users/detail", post(user_detail))
        .route("/api/sql/c/{id}/users/action", post(user_action))
        // ----- what the desktop app has beyond the old pages -----
        .route("/api/sql/c/{id}/backup", post(backup_start))
        .route("/api/sql/backup/test", post(backup_test_dest))
        .route("/api/sql/backup/list", post(backup_list_dest))
        .route("/api/sql/c/{id}/restore/preview", post(restore_preview))
        .route("/api/sql/c/{id}/restore", post(restore_start))
        .route("/api/sql/work", get(work_list))
        .route("/api/sql/work/clear", post(work_clear))
        .route("/api/sql/work/{wid}", get(work_get))
        .route("/api/sql/work/{wid}/cancel", post(work_cancel))
        .route("/api/sql/transfer/columns", post(transfer_columns))
        .route("/api/sql/transfer", post(transfer_start))
        .route("/api/sql/compare/schema", post(compare_schema))
        .route("/api/sql/compare/data", post(compare_data))
        .route("/api/sql/compare/apply", post(compare_apply))
        .route("/api/sql/compare/script", post(compare_script))
        .route("/api/sql/migrations", post(migrations_overview))
        .route("/api/sql/migrations/save", post(migrations_save))
        .route("/api/sql/migrations/apply", post(migrations_apply))
        .route("/api/sql/tasks", get(tasks_list).post(task_create))
        .route("/api/sql/tasks/{tid}", put(task_update).delete(task_delete))
        .route("/api/sql/tasks/{tid}/run", post(task_run))
        .route("/api/sql/tasks/{tid}/schedule", post(task_schedule))
        .route("/api/sql/tasks/{tid}/log", get(task_log))
        .route("/api/sql/c/{id}/fake/plan", post(fake_plan))
        .route("/api/sql/c/{id}/fake/preview", post(fake_preview))
        .route("/api/sql/c/{id}/fake/insert", post(fake_insert))
        .route("/api/sql/ai/agents", get(ai_agents))
        .route("/api/sql/c/{id}/ai", post(ai_ask))
        .route("/api/sql/c/{id}/monitor", get(monitor))
        .route("/api/sql/saved", get(saved_list).post(saved_create))
        .route("/api/sql/saved/{sid}", put(saved_update).delete(saved_delete))
        // scripts and data edits can be much bigger than the other menus' requests (the old server took 64 MB)
        .layer(DefaultBodyLimit::max(64 << 20));
    // an upload streams to a file: no limit on its size
    let upload = Router::new().route("/api/sql/import/upload", put(upload)).layer(DefaultBodyLimit::disable());
    api.merge(upload).merge(sync::routes()).merge(migration::routes()).merge(generate::routes())
}

// ---------- errors ----------

/// A failed call as the pages expect it: `{ "error": "..." }` with a status, and what some calls add (a host key to
/// confirm, statements to confirm, a file that exists).
#[derive(Debug)]
pub struct Fail(StatusCode, J);

impl Fail {
    fn new(status: u16, msg: impl Into<String>) -> Fail {
        Fail(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), json!({ "error": msg.into() }))
    }
    fn bad(msg: impl Into<String>) -> Fail {
        Fail::new(400, msg)
    }
}

impl From<SqlError> for Fail {
    fn from(e: SqlError) -> Fail {
        // 412 is the engine's "the backup file exists": the page asks to overwrite on a 409 with `exists`
        let status = match e.status {
            412 => 409,
            s if (400..600).contains(&s) => s,
            0 => 500,
            _ => 400,
        };
        let mut body = json!({ "error": e.message });
        if e.status == 412 {
            body["exists"] = json!(true);
        }
        if let Some(hk) = &e.host_key {
            body["hostKey"] = json!({ "fingerprint": hk.fingerprint, "type": hk.key_type, "host": hk.host, "port": hk.port, "changed": hk.changed });
        }
        Fail(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), body)
    }
}

impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Fail {
        Fail(e.0, json!({ "error": e.1 }))
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

type Out = Result<Response, Fail>;

/// Runs blocking work (a database, a file, an SSH server) off the server's threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, Fail> + Send + 'static) -> Result<T, Fail> {
    tokio::task::spawn_blocking(f).await.map_err(|_| Fail::new(500, "The work failed (an error on the server's side)."))?
}

fn ok(v: J) -> Out {
    Ok(Json(v).into_response())
}

fn created(v: J) -> Out {
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

fn no_content() -> Out {
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Not cached by the browser (lists that change while the page is open).
fn fresh(v: J) -> Out {
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response())
}

/// The JSON of a request (an empty body is `{}`; a malformed one is the caller's mistake).
fn body_json(b: &Bytes) -> Result<J, Fail> {
    if b.iter().all(|c| c.is_ascii_whitespace()) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("The request is not valid JSON: {e}")))
}

fn s(v: &J, k: &str) -> String {
    match &v[k] {
        J::String(x) => x.clone(),
        J::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn opt(v: &J, k: &str) -> Option<String> {
    Some(s(v, k)).filter(|x| !x.is_empty())
}

fn flag(v: &J, k: &str, d: bool) -> bool {
    v[k].as_bool().unwrap_or(d)
}

fn strings(v: &J) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// The place of an object: `db`, `schema`, `name`, `kind`, `oid` / `id`, `args`, `table`, `info`.
fn ctx_of(v: &J) -> Ctx {
    Ctx { db: opt(v, "db"), schema: opt(v, "schema"), name: opt(v, "name"), kind: opt(v, "kind"), id: opt(v, "oid").or_else(|| opt(v, "id")), args: opt(v, "args"), table: opt(v, "table"), info: opt(v, "info") }
}

fn query_ctx(q: &HashMap<String, String>) -> Ctx {
    let o = |k: &str| q.get(k).filter(|x| !x.is_empty()).cloned();
    Ctx { db: o("db"), schema: o("schema"), name: o("name"), kind: o("kind"), id: o("oid"), ..Default::default() }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- values as the pages know them ----------

/// A cell as the legacy drivers made it JSON-safe: numbers that do not fit a double stay text, binary is
/// `{ $bin: hex, size }`, text cut for the grid is `{ $text, size }`.
pub fn cell(v: &Value) -> J {
    const SAFE: i64 = 9_007_199_254_740_991;
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) if (-SAFE..=SAFE).contains(i) => json!(i),
        Value::Int(i) => json!(i.to_string()),
        Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or_else(|| json!(core::float_text(*f))),
        Value::Text(t) => json!(t),
        Value::Bin { bytes, size } => json!({ "$bin": core::hex(bytes), "size": size }),
        Value::Cut { text, size } => json!({ "$text": text, "size": size }),
    }
}

fn row_json(r: &[Value]) -> J {
    J::Array(r.iter().map(cell).collect())
}

fn rows_json(rows: &[Vec<Value>]) -> J {
    J::Array(rows.iter().map(|r| row_json(r)).collect())
}

/// A value the page sends (a grid edit, a key): the reverse of `cell`.
fn value_of(j: &J) -> Value {
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
        J::String(t) => Value::Text(t.clone()),
        J::Object(o) => {
            if let Some(h) = o.get("$bin").and_then(|h| h.as_str()) {
                let bytes: Vec<u8> = (0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect();
                Value::Bin { size: bytes.len(), bytes }
            } else if let Some(t) = o.get("$text").and_then(|t| t.as_str()) {
                Value::Text(t.to_string())
            } else {
                Value::Text(j.to_string())
            }
        }
        J::Array(_) => Value::Text(j.to_string()),
    }
}

fn col_json(c: &Col) -> J {
    json!({ "name": c.name, "type": c.type_, "cat": c.cat.as_str() })
}

fn set_json(s: &ResultSet) -> J {
    json!({
        "columns": s.columns.as_ref().map(|c| c.iter().map(col_json).collect::<Vec<_>>()),
        "rows": rows_json(&s.rows),
        "more": s.more,
        "affected": s.affected,
        "command": s.command,
        "insertId": s.insert_id,
        "info": s.info,
    })
}

fn column_json(c: &ColumnInfo) -> J {
    json!({ "name": c.name, "type": c.type_, "nullable": c.nullable, "default": c.default, "autoIncrement": c.auto_increment, "comment": c.comment, "pk": c.pk, "generated": c.generated })
}

/// What the grid needs of a column to edit it (legacy: generated as a flag).
fn edit_meta_json(c: &ColumnInfo) -> J {
    json!({ "name": c.name, "type": c.type_, "nullable": c.nullable, "default": c.default, "autoIncrement": c.auto_increment, "generated": c.generated.is_some(), "pk": c.pk })
}

fn table_json(t: &TableInfo) -> J {
    json!({
        "kind": t.kind, "name": t.name, "comment": t.comment, "pkName": t.pk_name,
        "columns": t.columns.iter().map(column_json).collect::<Vec<_>>(),
        "indexes": t.indexes.iter().map(|i| json!({ "name": i.name, "columns": i.columns, "unique": i.unique, "primary": i.primary, "constraint": i.constraint, "def": i.def })).collect::<Vec<_>>(),
        "foreignKeys": t.foreign_keys.iter().map(|f| json!({ "name": f.name, "columns": f.columns, "refSchema": f.ref_schema, "refTable": f.ref_table, "refColumns": f.ref_columns, "onUpdate": f.on_update, "onDelete": f.on_delete })).collect::<Vec<_>>(),
        "triggers": t.triggers,
        "unkept": t.unkept,
    })
}

/// The structure editor's spec (with `orig`, the names the parts had when it was loaded).
fn spec_of(v: &J) -> TableInfo {
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    TableInfo {
        kind: "table".into(),
        name: s(v, "name"),
        comment: s(v, "comment"),
        pk_name: opt(v, "pkName"),
        columns: list("columns")
            .iter()
            .map(|c| ColumnInfo {
                name: s(c, "name"),
                type_: s(c, "type"),
                nullable: flag(c, "nullable", true),
                default: s(c, "default"),
                auto_increment: flag(c, "autoIncrement", false),
                comment: s(c, "comment"),
                pk: flag(c, "pk", false),
                generated: match &c["generated"] {
                    J::String(g) if !g.is_empty() => Some(g.clone()),
                    J::Bool(true) => Some("generated".into()),
                    _ => None,
                },
                orig: opt(c, "orig"),
            })
            .collect(),
        indexes: list("indexes").iter().map(|i| IndexInfo { name: s(i, "name"), columns: strings(&i["columns"]), unique: flag(i, "unique", false), primary: flag(i, "primary", false), constraint: opt(i, "constraint"), def: opt(i, "def"), orig: opt(i, "orig") }).collect(),
        foreign_keys: list("foreignKeys")
            .iter()
            .map(|f| FkInfo { name: s(f, "name"), columns: strings(&f["columns"]), ref_schema: opt(f, "refSchema"), ref_table: s(f, "refTable"), ref_columns: strings(&f["refColumns"]), on_update: s(f, "onUpdate"), on_delete: s(f, "onDelete"), orig: opt(f, "orig") })
            .collect(),
        triggers: Vec::new(),
        unkept: Vec::new(),
    }
}

// ---------- answers that keep coming ----------

/// Bytes sent while the answer is already on its way (statement results as they finish, a file).
struct Chunks(tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// Sends a file of the server as a download, then deletes it when it was a temporary one.
fn file_response(path: PathBuf, filename: &str, ctype: &str, temp: bool) -> Out {
    let f = crate::os::fs::File::open(&path).map_err(|e| Fail::new(404, format!("Cannot read {}: {e}", path.display())))?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    // a few chunks ahead of the network at most: a slow browser does not pull the file into memory
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    std::thread::spawn(move || {
        use std::io::Read;
        let mut f = f;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.blocking_send(Ok(Bytes::copy_from_slice(&buf[..n]))).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
        if temp {
            let _ = crate::os::fs::remove_file(&path);
        }
    });
    let safe: String = filename.chars().map(|c| if c == '"' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let ascii: String = safe.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, ctype)
        .header(header::CONTENT_LENGTH, size)
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", pct(&safe)))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(Chunks(rx)))
        .unwrap_or_default())
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ---------- saved connections ----------

fn conn_docs() -> Vec<J> {
    tasks::store_items("databases")
}

fn record(id: &str) -> Result<ConnRec, Fail> {
    conn_docs().iter().find(|d| d["id"].as_str() == Some(id)).map(ConnRec::from_json).ok_or_else(|| Fail::new(404, "Connection not found."))
}

fn status_json(id: &str) -> J {
    let st = manager::status(id);
    if st.state == "connected" {
        json!({ "state": "connected", "version": st.version, "defaultDb": st.default_db, "tunnel": st.tunnel, "tabs": st.tabs })
    } else {
        json!({ "state": st.state, "error": st.error })
    }
}

/// A connection as the page sees it: never its encrypted password.
fn public_conn(doc: &J) -> J {
    let mut v = doc.clone();
    let has = doc["passwordEnc"].as_str().is_some_and(|p| !p.is_empty());
    if let Some(o) = v.as_object_mut() {
        o.remove("passwordEnc");
        o.insert("hasPassword".into(), json!(has));
    }
    v
}

fn tail(log: &str, max: usize) -> String {
    if log.len() <= max {
        return log.to_string();
    }
    let mut cut = log.len() - max;
    while !log.is_char_boundary(cut) {
        cut += 1;
    }
    log[cut..].to_string()
}

fn job_json(j: &dump::Job) -> J {
    json!({
        "id": j.id, "connId": j.conn_id, "connName": j.conn_name, "action": j.action, "db": j.db, "where": j.where_, "file": j.file,
        "state": j.state, "log": tail(&j.log, 6000), "error": j.error, "size": j.size, "startedAt": j.started_at, "endedAt": j.ended_at,
        "progress": j.progress, "outputs": j.outputs, "task": j.task,
    })
}

/// The live list of the SQL menu: { connections, jobs, work }. Cheap (the store and the engine's own state), so it
/// may be called from /ws/events on the app's thread too.
pub fn state() -> J {
    let connections: Vec<J> = conn_docs()
        .iter()
        .filter(|d| d["id"].as_str().is_some_and(|i| !i.is_empty()))
        .map(|d| {
            let mut v = public_conn(d);
            v["status"] = status_json(d["id"].as_str().unwrap_or(""));
            v
        })
        .collect();
    json!({ "connections": connections, "jobs": dump::list().iter().map(job_json).collect::<Vec<_>>(), "work": work_view() })
}

async fn state_route() -> Out {
    fresh(blocking(|| Ok(state())).await?)
}

/// The saved SSH servers a tunnel or an SFTP destination can use (the page's list of servers comes from the SSH
/// menu's events; this is the same, for the SQL menu on its own).
async fn ssh_servers() -> Out {
    let list = blocking(|| {
        Ok(tasks::store_items("servers")
            .iter()
            .map(|s| json!({ "id": s["id"], "name": s["name"], "host": s["host"], "port": s["port"], "username": s["username"], "protocol": s["protocol"].as_str().unwrap_or("ssh") }))
            .collect::<Vec<_>>())
    })
    .await?;
    fresh(J::Array(list))
}

async fn list_connections() -> Out {
    fresh(blocking(|| Ok(state()["connections"].clone())).await?)
}

/// What the connection dialog sent, over the saved connection (fields the page does not send keep their value).
fn conn_input(b: &J, existing: Option<&ConnRec>) -> ConnInput {
    let mut i = match existing {
        Some(e) => ConnInput {
            kind: e.kind().as_str().into(),
            name: e.name.clone(),
            color: e.color.clone(),
            host: e.host.clone(),
            port: e.port.map(|p| p.to_string()).unwrap_or_default(),
            user: e.user.clone(),
            password: String::new(),
            save_password: e.save_password,
            database: e.database.clone(),
            ssl: e.ssl.clone(),
            ca_file: e.ca_file.clone(),
            cert_file: e.cert_file.clone(),
            key_file: e.key_file.clone(),
            ssh_server_id: e.ssh_server_id.clone(),
            ssh_jump_server_id: e.ssh_jump_server_id.clone(),
            file: e.file.clone(),
            env: e.env.clone(),
            read_only: e.read_only,
            folder: e.folder.clone(),
            auto_reconnect: e.auto_reconnect,
            create_if_missing: e.create_if_missing,
        },
        None => ConnInput { save_password: true, ..Default::default() },
    };
    let text = |k: &str, to: &mut String| {
        if !b[k].is_null() {
            *to = s(b, k);
        }
    };
    text("kind", &mut i.kind);
    text("name", &mut i.name);
    text("color", &mut i.color);
    text("host", &mut i.host);
    text("port", &mut i.port);
    text("user", &mut i.user);
    text("password", &mut i.password);
    text("database", &mut i.database);
    text("ssl", &mut i.ssl);
    text("sslCa", &mut i.ca_file);
    text("sslCert", &mut i.cert_file);
    text("sslKey", &mut i.key_file);
    text("sshServerId", &mut i.ssh_server_id);
    text("sshJumpServerId", &mut i.ssh_jump_server_id);
    text("file", &mut i.file);
    text("env", &mut i.env);
    text("folder", &mut i.folder);
    i.save_password = flag(b, "savePassword", i.save_password);
    i.read_only = flag(b, "readOnly", i.read_only);
    i.auto_reconnect = flag(b, "autoReconnect", i.auto_reconnect);
    i.create_if_missing = flag(b, "createIfMissing", i.create_if_missing);
    i
}

fn save_connection(b: &J, id: Option<&str>) -> Result<J, Fail> {
    let existing = match id {
        Some(id) => Some(record(id)?),
        None => None,
    };
    let input = conn_input(b, existing.as_ref());
    let kind = Kind::parse(&input.kind);
    for (f, what) in [(&input.ca_file, "CA certificate"), (&input.cert_file, "client certificate"), (&input.key_file, "client key")] {
        if kind.is_some_and(|k| !k.is_file() && k != Kind::Libsql) && input.ssl != "off" && !f.trim().is_empty() && !std::path::Path::new(f.trim()).nx_is_file() {
            return Err(Fail::bad(format!("The {what} file {} does not exist on the server.", f.trim())));
        }
    }
    let servers = tasks::store_items("servers");
    let mut rec = records::normalize(&input, existing.as_ref(), &servers)?;
    if flag(b, "clearPassword", false) {
        rec.password_enc.clear();
    }
    records::set_password(&mut rec, &input.password)?;
    let doc = rec.to_json();
    tasks::store_put("databases", &rec.id, &doc);
    manager::update_record(&rec);
    manager::notify();
    Ok(public_conn(&doc))
}

async fn add_connection(b: Bytes) -> Out {
    let b = body_json(&b)?;
    created(blocking(move || save_connection(&b, None)).await?)
}

async fn update_connection(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || save_connection(&b, Some(&id))).await?)
}

async fn delete_connection(Path(id): Path<String>) -> Out {
    blocking(move || {
        record(&id)?;
        manager::disconnect(&id);
        tasks::store_delete("databases", &id);
        records::history_clear(&id);
        let _ = crate::os::fs::remove_file(records::sql_dir().join("er").join(format!("{}.json", id.replace(['/', '\\'], "_"))));
        manager::notify();
        Ok(())
    })
    .await?;
    no_content()
}

async fn duplicate_connection(Path(id): Path<String>) -> Out {
    let v = blocking(move || {
        let doc = conn_docs().into_iter().find(|d| d["id"].as_str() == Some(id.as_str())).ok_or_else(|| Fail::new(404, "Connection not found."))?;
        let mut copy = doc.clone();
        let new_id = records::uuid();
        copy["id"] = json!(new_id);
        copy["name"] = json!(format!("{} copy", doc["name"].as_str().unwrap_or("")).chars().take(40).collect::<String>());
        copy["createdAt"] = json!(records::now_iso());
        tasks::store_put("databases", &new_id, &copy);
        manager::notify();
        Ok(public_conn(&copy))
    })
    .await?;
    created(v)
}

/// The SSH server of a connection's tunnel (with its jump server), passwords decrypted; None without a tunnel.
fn tunnel_server(rec: &ConnRec) -> Result<Option<core::tunnel::SshServer>, Fail> {
    if rec.ssh_server_id.is_empty() || rec.kind().is_file() || rec.kind() == Kind::Libsql {
        return Ok(None);
    }
    let gone = |e: SqlError, what: &str| Fail::bad(e.message.replace("of this destination", what));
    let mut srv = dump::sftp::server(&rec.ssh_server_id).map_err(|e| gone(e, "of the tunnel"))?;
    if !rec.ssh_jump_server_id.is_empty() {
        srv.jump = Some(Box::new(dump::sftp::server(&rec.ssh_jump_server_id).map_err(|e| gone(e, "used as jump server"))?));
    }
    Ok(Some(srv))
}

fn saved_password(rec: &ConnRec) -> Result<String, Fail> {
    if !rec.has_password() {
        return Ok(String::new());
    }
    crate::secrets::unprotect(&rec.password_enc).map_err(|_| Fail::new(500, "The saved password could not be decrypted (was it saved by another user of this machine?). Edit the connection and type it again."))
}

async fn test_connection(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let existing = match opt(&b, "id") {
            Some(id) => Some(record(&id)?),
            None => None,
        };
        let input = conn_input(&b, existing.as_ref());
        let rec = records::normalize(&input, existing.as_ref(), &tasks::store_items("servers"))?;
        let password = if !input.password.is_empty() { input.password.clone() } else { existing.as_ref().map(saved_password).transpose()?.unwrap_or_default() };
        let server = tunnel_server(&rec)?;
        let trust: Vec<String> = opt(&b, "trustHostKey").into_iter().collect();
        let (version, tunnel, trusted) = manager::test(&rec, &Opening { password, server, trust })?;
        for (sid, fp) in trusted {
            dump::trust_host_key(&sid, &fp);
        }
        Ok(json!({ "version": version, "tunnel": tunnel }))
    })
    .await?;
    ok(v)
}

// ---------- scripts ----------

async fn list_scripts() -> Out {
    let v = blocking(|| Ok(records::scripts().iter().map(|x| json!({ "name": x.name, "size": x.size, "mtime": x.mtime })).collect::<Vec<_>>())).await?;
    fresh(J::Array(v))
}

async fn read_script(Path(name): Path<String>) -> Out {
    let (name, text) = blocking(move || Ok(records::read_script(&name)?)).await?;
    fresh(json!({ "name": name, "text": text }))
}

async fn write_script(Path(name): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let name = blocking(move || Ok(records::write_script(&name, &s(&b, "text"), flag(&b, "create", false))?)).await?;
    ok(json!({ "name": name }))
}

async fn rename_script(Path(name): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let to = blocking(move || Ok(records::rename_script(&name, &s(&b, "to"))?)).await?;
    ok(json!({ "name": to }))
}

async fn delete_script(Path(name): Path<String>) -> Out {
    blocking(move || Ok(records::delete_script(&name)?)).await?;
    no_content()
}

// ---------- connecting ----------

async fn connect(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let rec = record(&id)?;
        let password = match &b["password"] {
            J::String(p) => p.clone(),
            _ => saved_password(&rec)?,
        };
        let server = tunnel_server(&rec)?;
        let trust: Vec<String> = opt(&b, "trustHostKey").into_iter().collect();
        let (_, trusted) = manager::connect(&rec, &Opening { password, server, trust })?;
        for (sid, fp) in trusted {
            dump::trust_host_key(&sid, &fp);
        }
        Ok(status_json(&id))
    })
    .await?;
    ok(v)
}

async fn disconnect(Path(id): Path<String>) -> Out {
    blocking(move || {
        manager::disconnect(&id);
        Ok(())
    })
    .await?;
    no_content()
}

async fn meta(Path(id): Path<String>) -> Out {
    let v = blocking(move || {
        record(&id)?;
        let m = manager::meta(&id)?;
        Ok(json!({
            "kind": m.kind.as_str(), "family": m.kind.family().as_str(), "label": m.kind.label(),
            "hasDatabases": m.has_databases, "hasSchemas": m.has_schemas, "defaultDb": m.default_db, "defaultSchema": m.default_schema,
            "version": m.version, "mariadb": m.mariadb, "types": m.types, "noComments": m.no_comments, "sessions": m.sessions,
            "users": if m.users { json!({ "roles": m.users_roles, "privileges": m.privileges, "levels": m.levels, "dbRoles": m.db_roles }) } else { J::Null },
            "canCreateDatabase": m.can_create_database, "canCreateSchema": m.can_create_schema, "tunnel": m.tunnel,
        }))
    })
    .await?;
    ok(v)
}

// ---------- the navigator ----------

fn items_json(list: &[core::DbItem]) -> J {
    J::Array(list.iter().map(|d| json!({ "name": d.name, "system": d.system })).collect())
}

async fn databases(Path(id): Path<String>) -> Out {
    ok(blocking(move || Ok(items_json(&manager::databases(&id)?))).await?)
}

async fn schemas(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    ok(blocking(move || Ok(items_json(&manager::schemas(&id, q.get("db").map(|d| d.as_str()).filter(|d| !d.is_empty()))?))).await?)
}

async fn objects(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        let o = manager::objects(&id, &query_ctx(&q))?;
        let list = |l: &Option<Vec<core::ObjItem>>| {
            l.as_ref().map(|l| J::Array(l.iter().map(|x| json!({ "name": x.name, "rows": x.rows, "comment": x.comment, "info": x.info, "size": x.size, "label": x.label, "id": x.id, "args": x.args, "table": x.table })).collect()))
        };
        let mut out = Map::new();
        for (k, l) in [("tables", &o.tables), ("views", &o.views), ("procedures", &o.procedures), ("functions", &o.functions), ("sequences", &o.sequences), ("triggers", &o.triggers)] {
            if let Some(v) = list(l) {
                out.insert(k.into(), v);
            }
        }
        Ok(J::Object(out))
    })
    .await?;
    ok(v)
}

async fn table(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    fresh(blocking(move || Ok(table_json(&manager::table(&id, &query_ctx(&q))?))).await?)
}

async fn ddl(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || Ok(json!({ "ddl": manager::ddl(&id, &ctx_of(&b))? }))).await?)
}

async fn completion(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        let c = manager::completion(&id, q.get("db").map(|d| d.as_str()).filter(|d| !d.is_empty()))?;
        Ok(serde_json::to_value(c).unwrap_or(J::Null))
    })
    .await?;
    ok(v)
}

fn er_scope(db: &str, schema: &str) -> String {
    format!("{db}/{schema}")
}

async fn er(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        record(&id)?;
        let ctx = query_ctx(&q);
        let m = manager::er(&id, &ctx)?;
        let model = json!({
            "tables": m.tables.iter().map(|t| json!({ "name": t.name, "columns": t.columns.iter().map(|c| json!({ "name": c.name, "type": c.type_, "pk": c.pk, "nullable": c.nullable, "fk": c.fk })).collect::<Vec<_>>() })).collect::<Vec<_>>(),
            "relations": m.relations.iter().map(|r| json!({ "name": r.name, "from": r.from, "columns": r.columns, "to": r.to, "refColumns": r.ref_columns })).collect::<Vec<_>>(),
        });
        let layout = records::er_layout(&id, &er_scope(ctx.db_str(), ctx.schema_str()));
        Ok(json!({ "model": model, "layout": layout }))
    })
    .await?;
    ok(v)
}

async fn er_layout(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    blocking(move || {
        record(&id)?;
        let layout = Some(b["layout"].clone()).filter(|l| l.is_object());
        records::save_er_layout(&id, &er_scope(&s(&b, "db"), &s(&b, "schema")), layout);
        Ok(())
    })
    .await?;
    no_content()
}

async fn object_action(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let sql = manager::object_action(&id, &s(&b, "action"), &s(&b, "kind"), &ctx_of(&b["ctx"]), flag(&b, "apply", false))?;
        Ok(json!({ "statements": [sql] }))
    })
    .await?;
    ok(v)
}

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
const BULK_MAX: usize = 500;

/// `POST /api/sql/c/{id}/bulk {action, ids, options, ctx}` -> `{results: [{id, ok, error?, detail?}]}`, one per id
/// in order (docs/bulk-actions/BRIEF.md). Actions: `rows.delete` (ids: each row's key values as a JSON array, ctx:
/// the table; refused for a table without a primary key; each row in a transaction of its own that must remove
/// exactly one row), `table.drop` and `table.truncate` (ids: table names, ctx: db / schema). Each id goes through
/// the function of its single route (apply_edits, object_action): same checks, read-only refused. With
/// `preview: true` nothing runs: each result's `detail` is the statement it would run.
async fn bulk(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let action = s(&b, "action");
    let ids = strings(&b["ids"]);
    if ids.is_empty() {
        return Err(Fail::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(Fail::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    if !["rows.delete", "table.drop", "table.truncate"].contains(&action.as_str()) {
        return Err(Fail::bad(format!("Unknown action \"{action}\".")));
    }
    let ctx = ctx_of(&b["ctx"]);
    // preview: only the statement of each id (the confirmation shows them before anything runs)
    let preview = flag(&b, "preview", false);
    let v = blocking(move || {
        let answer = |i: &str, r: Result<String, SqlError>| match r {
            Ok(sql) => json!({ "id": i, "ok": true, "detail": sql }),
            Err(e) => json!({ "id": i, "ok": false, "error": e.message }),
        };
        let results: Vec<J> = if action == "rows.delete" {
            // the key comes from the table itself, never from the page
            let key = core::bulkops::table_key(&id, &ctx)?;
            let run = |i: &String| -> Result<String, SqlError> {
                if preview {
                    let change = core::bulkops::delete_change(&key, core::bulkops::parse_row_id(i, key.len())?);
                    return Ok(manager::preview_edits(&id, &ctx, &[change])?.join("\n"));
                }
                core::bulkops::delete_row(&id, &ctx, &key, i)
            };
            ids.iter().map(|i| answer(i, run(i))).collect()
        } else {
            let what = action.trim_start_matches("table.");
            let run = |i: &String| if preview { core::bulkops::table_statement(&id, what, &ctx.named(i)) } else { core::bulkops::table_action(&id, what, &ctx.named(i)) };
            ids.iter().map(|i| answer(i, run(i))).collect()
        };
        Ok(json!({ "results": results }))
    })
    .await?;
    ok(v)
}

// ---------- table data and inline editing ----------

fn order_of(v: &J) -> Vec<OrderBy> {
    v.as_array()
        .map(|a| a.iter().filter_map(|o| Some(OrderBy { column: o["column"].as_str()?.to_string(), desc: o["dir"].as_str() == Some("desc") || o["desc"].as_bool() == Some(true) })).collect())
        .unwrap_or_default()
}

fn table_ctx(b: &J) -> Ctx {
    Ctx { db: opt(b, "db"), schema: opt(b, "schema"), name: opt(b, "name"), ..Default::default() }
}

async fn table_data(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let limit = b["limit"].as_u64().unwrap_or(200) as usize;
        let offset = b["offset"].as_u64().unwrap_or(0) as usize;
        let d = manager::table_data(&id, &table_ctx(&b), &s(&b, "where"), &order_of(&b["orderBy"]), limit, offset)?;
        Ok(json!({
            "columns": d.columns.iter().map(col_json).collect::<Vec<_>>(),
            "rows": rows_json(&d.rows),
            "more": d.more,
            "kind": d.kind,
            "key": d.key,
            "meta": d.meta.iter().map(edit_meta_json).collect::<Vec<_>>(),
            "sql": d.sql,
        }))
    })
    .await?;
    fresh(v)
}

async fn table_count(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || Ok(json!({ "count": manager::table_count(&id, &table_ctx(&b), &s(&b, "where"))? }))).await?)
}

fn pairs(v: &J) -> Vec<(String, Value)> {
    v.as_object().map(|o| o.iter().map(|(k, x)| (k.clone(), value_of(x))).collect()).unwrap_or_default()
}

fn changes_of(v: &J) -> Result<Vec<Change>, Fail> {
    let mut out = Vec::new();
    for c in v.as_array().cloned().unwrap_or_default() {
        out.push(match c["type"].as_str() {
            Some("update") => Change::Update { key: pairs(&c["key"]), set: pairs(&c["set"]) },
            Some("insert") => Change::Insert { values: pairs(&c["values"]) },
            Some("delete") => Change::Delete { key: pairs(&c["key"]) },
            _ => return Err(Fail::bad("Unknown change.")),
        });
    }
    Ok(out)
}

/// Saves the staged changes of a grid in one transaction (the engine's apply_edits: one row per statement, else
/// nothing is saved; one transaction at a time on the connection). preview: only the statements.
async fn edits(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let ctx = table_ctx(&b);
        let changes = changes_of(&b["changes"])?;
        if flag(&b, "preview", false) {
            return Ok(json!({ "statements": manager::preview_edits(&id, &ctx, &changes)? }));
        }
        Ok(json!({ "applied": manager::apply_edits(&id, &ctx, &changes)? }))
    })
    .await?;
    ok(v)
}

async fn alter(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let ctx = Ctx { db: opt(&b, "db"), schema: opt(&b, "schema"), ..Default::default() };
        let apply = flag(&b, "apply", false);
        let (statements, name) = manager::alter_table(&id, &ctx, opt(&b, "original").as_deref(), &spec_of(&b["spec"]), apply)?;
        let mut v = json!({ "statements": statements, "name": name });
        if apply {
            v["applied"] = json!(statements.len());
        }
        Ok(v)
    })
    .await?;
    ok(v)
}

// ---------- running statements ----------

fn line_json(l: &ExecLine) -> J {
    if l.ok {
        let mut sets: Vec<J> = l.sets.iter().map(set_json).collect();
        if let (Some(e), Some(first)) = (&l.edit, sets.first_mut()) {
            first["edit"] = json!({ "db": e.db, "schema": e.schema, "name": e.name, "key": e.key, "columns": e.columns, "meta": e.meta.iter().map(edit_meta_json).collect::<Vec<_>>() });
        }
        json!({ "index": l.index, "ok": true, "ms": l.ms, "sets": sets, "cursor": l.cursor, "notices": l.notices, "tx": l.tx })
    } else {
        let e = l.error.clone().unwrap_or_default();
        json!({ "index": l.index, "ok": false, "ms": l.ms, "error": { "message": e.message, "position": e.position, "line": e.line, "detail": e.detail }, "notices": l.notices, "tx": l.tx })
    }
}

enum ExecMsg {
    Line(J),
    End(Result<(bool, bool), ExecError>),
}

/// Runs statements on the tab's own connection and answers one JSON line per finished statement, then
/// `{ done, tx, cancelled }`, so a long script shows its progress while it runs. Statements that need a
/// confirmation give a 409 with `confirm`. The statements keep running when the page goes away: the tab's Cancel
/// (or closing the tab) stops them.
async fn exec(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let statements = match &b["statements"] {
        J::Array(a) => a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect(),
        J::String(one) => vec![one.clone()],
        _ => Vec::new(),
    };
    let req = ExecReq {
        tab: s(&b, "tab"),
        db: opt(&b, "db"),
        statements,
        max_rows: b["maxRows"].as_u64().unwrap_or(200) as usize,
        autocommit: flag(&b, "autocommit", true),
        confirmed: flag(&b, "confirmed", false),
        editable: flag(&b, "editable", false),
        stop_on_error: flag(&b, "stopOnError", true),
    };
    // (unbounded: the database work never waits for the browser)
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecMsg>();
    tokio::task::spawn_blocking(move || {
        let tx2 = tx.clone();
        let r = manager::execute(&id, &req, &mut |l| {
            let _ = tx2.send(ExecMsg::Line(line_json(&l)));
        });
        let _ = tx.send(ExecMsg::End(r));
    });
    let end_line = |r: (bool, bool)| format!("{}\n", json!({ "done": true, "tx": r.0, "cancelled": r.1 }));
    let first = match rx.recv().await.ok_or_else(|| Fail::new(500, "The statement ended without an answer."))? {
        ExecMsg::End(Err(ExecError::Confirm(risks))) => {
            return Err(Fail(StatusCode::CONFLICT, json!({ "error": "These statements need a confirmation.", "confirm": risks.iter().map(|r| json!({ "index": r.index, "reason": r.reason, "sql": r.sql })).collect::<Vec<_>>() })));
        }
        ExecMsg::End(Err(ExecError::Failed(e))) => return Err(e.into()),
        ExecMsg::End(Ok(r)) => end_line(r),
        ExecMsg::Line(l) => format!("{l}\n"),
    };
    let (out_tx, out_rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    tokio::spawn(async move {
        let mut gone = out_tx.send(Ok(Bytes::from(first))).await.is_err();
        while let Some(m) = rx.recv().await {
            let text = match m {
                ExecMsg::Line(l) => format!("{l}\n"),
                ExecMsg::End(Ok(r)) => end_line(r),
                // (the engine only fails before its first statement)
                ExecMsg::End(Err(_)) => end_line((false, false)),
            };
            // the page went away: the rest is read and dropped while the statements run to their end
            if !gone {
                gone = out_tx.send(Ok(Bytes::from(text))).await.is_err();
            }
        }
    });
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(Chunks(out_rx)))
        .unwrap_or_default())
}

async fn more(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let (rows, more, extra) = manager::fetch_more(&id, &s(&b, "tab"), &s(&b, "cursor"), b["maxRows"].as_u64().unwrap_or(200) as usize)?;
        Ok(json!({ "rows": rows_json(&rows), "more": more, "extra": extra.iter().map(set_json).collect::<Vec<_>>() }))
    })
    .await?;
    ok(v)
}

async fn cancel(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || Ok(json!({ "cancelled": manager::cancel(&id, &s(&b, "tab"))? }))).await?)
}

async fn tx(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let commit = match s(&b, "action").as_str() {
            "commit" => true,
            "rollback" => false,
            _ => return Err(Fail::bad("Unknown action.")),
        };
        manager::transaction(&id, &s(&b, "tab"), commit)?;
        Ok(json!({ "tx": false }))
    })
    .await?;
    ok(v)
}

async fn tab_close(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    blocking(move || {
        manager::close_tab(&id, &s(&b, "tab"));
        Ok(())
    })
    .await?;
    no_content()
}

async fn explain(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let p = manager::explain(&id, opt(&b, "db").as_deref(), &s(&b, "sql"), flag(&b, "analyze", false))?;
        Ok(json!({ "columns": p.columns, "rows": p.rows.iter().map(|r| json!({ "depth": r.depth, "cells": r.cells })).collect::<Vec<_>>(), "text": p.text, "analyzed": p.analyzed, "rolledBack": p.rolled_back }))
    })
    .await?;
    ok(v)
}

async fn history(Path(id): Path<String>) -> Out {
    let v = blocking(move || {
        record(&id)?;
        Ok(records::history_list(&id)
            .iter()
            .map(|h| json!({ "id": h.id, "sql": h.sql, "at": h.at, "ms": h.ms, "ok": h.ok, "db": h.db, "rows": h.rows, "affected": h.affected, "error": h.error }))
            .collect::<Vec<_>>())
    })
    .await?;
    fresh(J::Array(v))
}

async fn clear_history(Path(id): Path<String>) -> Out {
    blocking(move || {
        record(&id)?;
        records::history_clear(&id);
        Ok(())
    })
    .await?;
    no_content()
}

// ---------- exports, uploads ----------

struct Export {
    conn: String,
    db: Option<String>,
    source: transfer::Source,
    opts: transfer::ExportOpts,
    filename: String,
    at: Instant,
}

fn exports() -> &'static Mutex<HashMap<String, Export>> {
    static M: OnceLock<Mutex<HashMap<String, Export>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

struct Upload {
    dir: PathBuf,
    file: PathBuf,
    name: String,
    size: u64,
    at: Instant,
}

fn uploads() -> &'static Mutex<HashMap<String, Upload>> {
    static M: OnceLock<Mutex<HashMap<String, Upload>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Forgets downloads nobody fetched (10 minutes) and uploads nobody used (an hour).
fn sweep() {
    lock(exports()).retain(|_, e| e.at.elapsed().as_secs() < 600);
    let old: Vec<String> = lock(uploads()).iter().filter(|(_, u)| u.at.elapsed().as_secs() > 3600).map(|(k, _)| k.clone()).collect();
    for t in old {
        drop_upload_now(&t);
    }
}

fn drop_upload_now(token: &str) {
    if let Some(u) = lock(uploads()).remove(token) {
        let _ = crate::os::fs::remove_dir_all(&u.dir);
    }
}

/// The file of an upload (it then stays a while longer).
fn upload_path(token: &str) -> Result<(PathBuf, String, u64), Fail> {
    let mut all = lock(uploads());
    let u = all.get_mut(token).ok_or_else(|| Fail::new(404, "The uploaded file is gone. Choose the file again."))?;
    u.at = Instant::now();
    Ok((u.file.clone(), u.name.clone(), u.size))
}

fn content_type(format: &str) -> &'static str {
    match format {
        "csv" => "text/csv; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "jsonl" => "application/x-ndjson; charset=utf-8",
        "sql" => "application/sql; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

/// source: { sql } (a query) or { table: { db, schema, name }, where, orderBy }. Returns a token for the download.
async fn prepare_export(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        manager::live(&id)?;
        sweep();
        let format = s(&b, "format");
        if !transfer::FORMATS.iter().any(|f| f.0 == format) {
            return Err(Fail::bad("Unknown export format."));
        }
        let src = &b["source"];
        let o = &b["options"];
        let mut source = transfer::Source::default();
        if src["table"].is_object() {
            let mut t = ctx_of(&src["table"]);
            t.db = t.db.or_else(|| opt(&b, "db"));
            t.kind = None;
            source.table = Some(t);
            source.where_ = s(src, "where");
            source.order_by = order_of(&src["orderBy"]);
        } else {
            let sql = s(src, "sql").trim().trim_end_matches(';').trim().to_string();
            if sql.is_empty() {
                return Err(Fail::bad("Nothing to export."));
            }
            source.sql = Some(sql);
        }
        let delimiter = Some(s(o, "delimiter")).filter(|d| !d.is_empty()).unwrap_or_else(|| ",".into());
        let opts = transfer::ExportOpts {
            format: format.clone(),
            delimiter,
            header: flag(o, "header", true),
            null_text: s(o, "nullText"),
            bom: flag(o, "bom", false),
            table: s(o, "table"),
            batch: o["batch"].as_u64().unwrap_or(1) as usize,
            title: s(o, "title"),
        };
        let name = opt(&b, "name").or_else(|| source.table.as_ref().and_then(|t| t.name.clone())).unwrap_or_else(|| "result".into());
        let filename = transfer::file_name(&name, &format);
        let token = records::uuid();
        let db = source.table.as_ref().and_then(|t| t.db.clone()).or_else(|| opt(&b, "db"));
        lock(exports()).insert(token.clone(), Export { conn: id, db, source, opts, filename: filename.clone(), at: Instant::now() });
        Ok(json!({ "token": token, "filename": filename }))
    })
    .await?;
    created(v)
}

/// The export runs into a file of the server first (an error is then still a JSON answer the page shows), and the
/// file goes to the browser.
async fn download(Path(token): Path<String>) -> Out {
    let job = lock(exports()).remove(&token).ok_or_else(|| Fail::new(404, "This download has expired. Start the export again."))?;
    let (path, filename, format) = blocking(move || {
        let dir = dump::staging_dir().join("exports");
        let _ = crate::os::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}-{}", records::uuid(), job.filename));
        transfer::export(&job.conn, job.db.as_deref(), &job.source, &job.opts, &path, &AtomicBool::new(false), &mut |_| {})?;
        Ok((path, job.filename, job.opts.format))
    })
    .await?;
    file_response(path, &filename, content_type(&format), true)
}

/// A file from the browser (a CSV to import, a backup to restore), streamed to a folder of its own.
async fn upload(Query(q): Query<HashMap<String, String>>, body: Body) -> Out {
    let raw = q.get("name").cloned().unwrap_or_default();
    let name: String = std::path::Path::new(&raw).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().chars().map(|c| if c.is_control() || c == '/' || c == '\\' { '_' } else { c }).take(120).collect();
    let name = if name.trim().is_empty() || name.chars().all(|c| c == '.') { "upload".to_string() } else { name };
    sweep();
    let token = records::uuid();
    let dir = dump::staging_dir().join("uploads").join(&token);
    crate::os::fs::create_dir_all(&dir).map_err(|e| Fail::new(500, format!("Upload failed: {e}")))?;
    let file = dir.join(&name);
    let mut out = tokio::fs::File::create(&file).await.map_err(|e| Fail::new(500, format!("Upload failed: {e}")))?;
    let mut stream = body.into_data_stream();
    let mut size: u64 = 0;
    use tokio::io::AsyncWriteExt;
    loop {
        let next = std::future::poll_fn(|cx| futures_core::Stream::poll_next(Pin::new(&mut stream), cx)).await;
        match next {
            None => break,
            Some(Ok(chunk)) => {
                size += chunk.len() as u64;
                if let Err(e) = out.write_all(&chunk).await {
                    let _ = crate::os::fs::remove_dir_all(&dir);
                    return Err(Fail::new(500, format!("Upload failed: {e}")));
                }
            }
            Some(Err(e)) => {
                let _ = crate::os::fs::remove_dir_all(&dir);
                return Err(Fail::bad(format!("Upload failed: {e}")));
            }
        }
    }
    out.flush().await.map_err(|e| Fail::new(500, format!("Upload failed: {e}")))?;
    lock(uploads()).insert(token.clone(), Upload { dir, file, name: name.clone(), size, at: Instant::now() });
    created(json!({ "token": token, "name": name, "size": size }))
}

async fn drop_upload(Path(token): Path<String>) -> Out {
    drop_upload_now(&token);
    no_content()
}

fn delimiter_of(d: &str) -> Option<char> {
    match d {
        "" => None,
        "tab" | "\t" => Some('\t'),
        d => d.chars().next(),
    }
}

async fn import_preview(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let (path, name, size) = upload_path(&s(&b, "token"))?;
        let p = transfer::preview(&path, delimiter_of(&s(&b, "delimiter")), flag(&b, "header", true))?;
        Ok(json!({ "name": name, "size": size, "delimiter": if p.delimiter == '\t' { "tab".to_string() } else { p.delimiter.to_string() }, "columns": p.columns, "rows": p.rows, "partial": p.partial }))
    })
    .await?;
    ok(v)
}

/// mapping: [{ column, index }]: the table column that gets the CSV column at `index` (0-based).
async fn import_csv(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let (path, _, _) = upload_path(&s(&b, "token"))?;
        manager::ensure_writable(&id, "Importing")?;
        let mapping: Vec<(String, usize)> = b["mapping"].as_array().map(|a| a.iter().filter_map(|m| Some((m["column"].as_str()?.to_string(), m["index"].as_u64()? as usize))).collect()).unwrap_or_default();
        if mapping.is_empty() {
            return Err(Fail::bad("Map at least one CSV column to a table column."));
        }
        let req = transfer::ImportReq {
            db: opt(&b, "db"),
            schema: opt(&b, "schema"),
            table: s(&b, "table"),
            delimiter: delimiter_of(&s(&b, "delimiter")).unwrap_or(','),
            header: flag(&b, "header", true),
            mapping,
            empty_as_null: flag(&b, "emptyAsNull", true),
            empty_first: flag(&b, "emptyFirst", false),
            hints: Vec::new(),
        };
        let n = transfer::import_csv(&id, &path, &req, &mut |_| {})?;
        drop_upload_now(&s(&b, "token"));
        Ok(json!({ "inserted": n }))
    })
    .await?;
    ok(v)
}

// ---------- backup and restore jobs ----------

async fn dump_tools(Path(id): Path<String>) -> Out {
    let v = blocking(move || {
        let t = dump::tools(&id)?;
        if t.built_in {
            return Ok(json!({ "builtIn": true, "local": null, "server": null, "serverName": null }));
        }
        let obj = |l: &[(String, Option<String>)]| J::Object(l.iter().map(|(k, v)| (k.clone(), json!(v))).collect());
        Ok(json!({
            "builtIn": false,
            "names": J::Object(t.names.iter().map(|(k, v)| (k.clone(), json!(v))).collect()),
            "local": obj(&t.local),
            "server": t.server.as_ref().map(|s| obj(s)),
            "serverName": t.server_name,
        }))
    })
    .await?;
    ok(v)
}

/// body: { action: backup | restore, db, where: local | server, file, options: { schemaOnly, dataOnly, format,
/// overwrite } }, or `upload` (a token of /import/upload) instead of `file` for a restore from the browser.
async fn dump_start(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let o = &b["options"];
        let mut file = s(&b, "file");
        if let Some(t) = opt(&b, "upload") {
            file = upload_path(&t)?.0.to_string_lossy().into_owned();
        }
        let req = dump::DumpReq {
            action: s(&b, "action"),
            db: s(&b, "db"),
            where_: opt(&b, "where").unwrap_or_else(|| "local".into()),
            file,
            format: s(o, "format"),
            schema_only: flag(o, "schemaOnly", false),
            data_only: flag(o, "dataOnly", false),
            overwrite: flag(o, "overwrite", false),
        };
        let job = dump::start(&id, &req)?;
        Ok(dump::job(&job).map(|j| job_json(&j)).unwrap_or_else(|| json!({ "id": job })))
    })
    .await?;
    created(v)
}

async fn job_log(Path(job): Path<String>) -> Out {
    let j = dump::job(&job).ok_or_else(|| Fail::new(404, "Job not found."))?;
    fresh(json!({ "log": j.log }))
}

async fn job_cancel(Path(job): Path<String>) -> Out {
    dump::job(&job).ok_or_else(|| Fail::new(404, "Job not found."))?;
    dump::cancel(&job);
    no_content()
}

async fn jobs_clear() -> Out {
    dump::clear();
    no_content()
}

/// A file a finished backup wrote on this machine, as a download (`i`: which of its outputs).
async fn job_download(Path(job): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let j = dump::job(&job).ok_or_else(|| Fail::new(404, "Job not found."))?;
    if j.state != "done" || j.action != "backup" {
        return Err(Fail::bad("Only a finished backup can be downloaded."));
    }
    let i: usize = q.get("i").and_then(|i| i.parse().ok()).unwrap_or(0);
    let candidates: Vec<String> = if j.outputs.is_empty() { vec![j.file.clone()] } else { j.outputs.clone() };
    let path = PathBuf::from(candidates.get(i).cloned().unwrap_or_default());
    if j.where_ == "server" || !path.is_absolute() || !path.nx_is_file() {
        return Err(Fail::new(404, "That backup is not a file on this machine (it is on the SSH server, at the remote destination, or a folder)."));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "backup".into());
    file_response(path, &name, "application/octet-stream", false)
}

// ---------- sessions and users ----------

async fn sessions(Path(id): Path<String>) -> Out {
    let v = blocking(move || {
        let x = manager::sessions(&id)?;
        Ok(json!({ "columns": x.columns, "rows": rows_json(&x.rows), "canCancel": x.can_cancel, "own": x.own }))
    })
    .await?;
    fresh(v)
}

async fn kill_session(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    blocking(move || {
        let pid = s(&b, "pid");
        if pid.is_empty() || pid == "NaN" {
            return Err(Fail::bad("Unknown session."));
        }
        manager::kill_session_id(&id, &pid, flag(&b, "cancel", false))?;
        Ok(())
    })
    .await?;
    ok(json!({ "ok": true }))
}

async fn users(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        let u = manager::users(&id, q.get("db").map(|d| d.as_str()).filter(|d| !d.is_empty()))?;
        Ok(json!({ "columns": u.columns, "rows": u.rows.iter().map(|r| json!({ "id": r.id, "cells": row_json(&r.cells) })).collect::<Vec<_>>() }))
    })
    .await?;
    fresh(v)
}

async fn user_detail(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || Ok(json!({ "grants": manager::user_detail(&id, opt(&b, "db").as_deref(), &s(&b, "user"))? }))).await?)
}

async fn user_action(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let i = &b["input"];
        let sc = &i["scope"];
        let input = UserInput {
            name: s(i, "name"),
            host: s(i, "host"),
            password: s(i, "password"),
            login: flag(i, "login", true),
            superuser: flag(i, "superuser", false),
            createdb: flag(i, "createdb", false),
            createrole: flag(i, "createrole", false),
            db_user: flag(i, "dbUser", false),
            id: s(i, "id"),
            privileges: s(i, "privileges"),
            scope: core::GrantScope { level: s(sc, "level"), db: s(sc, "db"), schema: s(sc, "schema"), table: s(sc, "table") },
            with_grant: flag(i, "withGrant", false),
            role: s(i, "role"),
            owned: flag(i, "owned", false),
        };
        let apply = flag(&b, "apply", false);
        let statements = manager::user_action(&id, opt(&b, "db").as_deref(), &s(&b, "action"), &input, apply)?;
        let mut v = json!({ "statements": statements });
        if apply {
            v["applied"] = json!(statements.len());
        }
        Ok(v)
    })
    .await?;
    ok(v)
}

// ---------- long work the page polls ----------

/// A long piece of work started from a page (a transfer, a compare, fake rows, a task run, the AI helper): it runs
/// on a thread of its own; the page polls /api/sql/work/{id} for its progress, log and result.
struct Work {
    id: String,
    kind: String,
    title: String,
    conn: Option<String>,
    /// running | done | error | cancelled
    state: String,
    log: String,
    progress: Option<f64>,
    status: String,
    result: J,
    error: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
    cancel: Arc<AtomicBool>,
}

fn works() -> &'static Mutex<Vec<Work>> {
    static W: OnceLock<Mutex<Vec<Work>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(Vec::new()))
}

/// What the work's function reports with.
#[derive(Clone)]
struct WorkCtx {
    id: String,
    cancel: Arc<AtomicBool>,
}

impl WorkCtx {
    fn with(&self, f: impl FnOnce(&mut Work)) {
        if let Some(w) = lock(works()).iter_mut().find(|w| w.id == self.id) {
            f(w);
        }
    }
    fn log(&self, text: &str) {
        self.with(|w| {
            w.log.push_str(text);
            if !text.ends_with('\n') {
                w.log.push('\n');
            }
            if w.log.len() > 400_000 {
                w.log = tail(&w.log, 300_000);
            }
        });
    }
    fn progress(&self, p: Option<f64>, status: &str) {
        self.with(|w| {
            w.progress = p.map(|x| x.clamp(0.0, 1.0));
            w.status = status.to_string();
        });
    }
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

const KEEP_WORK: usize = 30;

/// Starts `f` on a thread; returns the work's id at once.
fn work_start(kind: &str, title: &str, conn: Option<String>, f: impl FnOnce(&WorkCtx) -> Result<J, SqlError> + Send + 'static) -> String {
    let id = records::uuid();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut all = lock(works());
        all.push(Work { id: id.clone(), kind: kind.into(), title: title.into(), conn, state: "running".into(), log: String::new(), progress: None, status: String::new(), result: J::Null, error: None, started_at: records::now_ms(), ended_at: None, cancel: cancel.clone() });
        let finished: Vec<String> = all.iter().filter(|w| w.state != "running").map(|w| w.id.clone()).collect();
        if finished.len() > KEEP_WORK {
            let gone: Vec<String> = finished[..finished.len() - KEEP_WORK].to_vec();
            all.retain(|w| !gone.contains(&w.id));
            lock(compares()).retain(|k, _| !gone.contains(k));
        }
    }
    let ctx = WorkCtx { id: id.clone(), cancel };
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&ctx))).unwrap_or_else(|_| Err(SqlError::new(500, "The work failed (an error on the server's side).")));
        let stopped = ctx.stopped();
        ctx.with(|w| {
            w.ended_at = Some(records::now_ms());
            match r {
                Ok(v) => {
                    w.state = "done".into();
                    w.result = v;
                    if w.progress.is_some() {
                        w.progress = Some(1.0);
                    }
                }
                Err(e) => {
                    w.state = if stopped { "cancelled".into() } else { "error".into() };
                    w.error = Some(e.message.clone());
                    w.log.push_str(&format!("{}\n", if stopped { "Stopped.".to_string() } else { format!("Failed: {}", e.message) }));
                }
            }
        });
    });
    id
}

fn work_json(w: &Work, full: bool) -> J {
    let mut v = json!({ "id": w.id, "kind": w.kind, "title": w.title, "connId": w.conn, "state": w.state, "progress": w.progress, "status": w.status, "error": w.error, "startedAt": w.started_at, "endedAt": w.ended_at });
    if full {
        v["log"] = json!(tail(&w.log, 60_000));
        v["result"] = w.result.clone();
    }
    v
}

fn work_view() -> J {
    J::Array(lock(works()).iter().map(|w| work_json(w, false)).collect())
}

async fn work_list() -> Out {
    fresh(work_view())
}

async fn work_get(Path(wid): Path<String>) -> Out {
    let v = lock(works()).iter().find(|w| w.id == wid).map(|w| work_json(w, true)).ok_or_else(|| Fail::new(404, "That work is no longer known."))?;
    fresh(v)
}

async fn work_cancel(Path(wid): Path<String>) -> Out {
    if let Some(w) = lock(works()).iter().find(|w| w.id == wid) {
        w.cancel.store(true, Ordering::SeqCst);
    }
    no_content()
}

async fn work_clear() -> Out {
    let mut all = lock(works());
    let gone: Vec<String> = all.iter().filter(|w| w.state != "running").map(|w| w.id.clone()).collect();
    all.retain(|w| w.state == "running");
    lock(compares()).retain(|k, _| !gone.contains(k));
    no_content()
}

fn started(id: String) -> Out {
    created(json!({ "id": id }))
}

// ---------- backups with the built-in engine, remote destinations, restore with a preview ----------

/// A destination as the page sends it: the S3 secret in plain text (`secret`), kept encrypted only in saved tasks.
fn dest_of(v: &J) -> dump::Dest {
    let mut d = dump::Dest::from_json(v);
    if let Some(sec) = opt(&v["s3"], "secret") {
        d.s3.secret = sec;
    }
    d
}

/// Backup options as the page sends them (plain passphrase and S3 secret); `base`: a saved task's options, whose
/// secrets stay when the page sends none.
fn backup_opts_of(v: &J, base: Option<&dump::BackupOpts>) -> dump::BackupOpts {
    let mut o = dump::BackupOpts::from_json(v);
    o.passphrase = s(v, "passphrase");
    o.dest = if v["dest"].is_object() { dest_of(&v["dest"]) } else { o.dest };
    // a local destination left empty: the engine's default folder (backups in the home of the server's user)
    if o.dest.kind == "local" && o.dest.dir.trim().is_empty() {
        o.dest.dir = dump::BackupOpts::default().dest.dir;
    }
    if let Some(b) = base {
        if o.passphrase.is_empty() && flag(v, "keepPassphrase", true) {
            o.passphrase = b.passphrase.clone();
        }
        if o.dest.s3.secret.is_empty() {
            o.dest.s3.secret = b.dest.s3.secret.clone();
        }
    }
    o
}

async fn backup_start(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let opts = backup_opts_of(&b, None);
        let job = dump::start_backup(&id, &opts)?;
        Ok(dump::job(&job).map(|j| job_json(&j)).unwrap_or_else(|| json!({ "id": job })))
    })
    .await?;
    created(v)
}

async fn backup_test_dest(b: Bytes) -> Out {
    let b = body_json(&b)?;
    ok(blocking(move || Ok(json!({ "message": dump::test_dest(&dest_of(&b["dest"]))? }))).await?)
}

async fn backup_list_dest(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let list = dump::list_dest(&dest_of(&b["dest"]))?;
        Ok(J::Array(list.iter().map(|(n, size, dir)| json!({ "name": n, "size": size, "dir": dir })).collect()))
    })
    .await?;
    fresh(v)
}

/// Where a restore reads from: { kind: local | sftp | s3 | upload, path, dest, upload }.
fn restore_source(v: &J) -> Result<dump::Source, Fail> {
    if let Some(t) = opt(v, "upload") {
        return Ok(dump::Source { kind: "local".into(), path: upload_path(&t)?.0.to_string_lossy().into_owned(), dest: dump::Dest::default() });
    }
    Ok(dump::Source { kind: opt(v, "kind").unwrap_or_else(|| "local".into()), path: s(v, "path"), dest: dest_of(&v["dest"]) })
}

async fn restore_preview(Path(_id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let src = restore_source(&b["source"])?;
        let (p, checksum, layers) = dump::preview(&src, &s(&b, "passphrase"))?;
        Ok(json!({
            "native": p.native, "header": p.header, "complete": p.complete,
            "tables": p.tables.iter().map(|(t, n)| json!({ "name": t, "rows": n })).collect::<Vec<_>>(),
            "objects": p.objects.iter().map(|(k, n)| json!({ "kind": k, "name": n })).collect::<Vec<_>>(),
            "source": p.source, "copyBlocks": p.copy_blocks, "statements": p.statements, "notes": p.notes, "notUtf8": p.not_utf8,
            "checksum": checksum, "layers": layers,
        }))
    })
    .await?;
    ok(v)
}

async fn restore_start(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let req = dump::RestoreReq {
            source: restore_source(&b["source"])?,
            engine: opt(&b, "engine").unwrap_or_else(|| "auto".into()),
            target: s(&b, "target"),
            target_db: s(&b, "targetDb"),
            confirm: s(&b, "confirm"),
            tables: strings(&b["tables"]),
            other_objects: flag(&b, "otherObjects", true),
            continue_on_error: flag(&b, "continueOnError", false),
            transaction: flag(&b, "transaction", true),
            passphrase: s(&b, "passphrase"),
            ignore_checksum: flag(&b, "ignoreChecksum", false),
            jobs: b["jobs"].as_u64().unwrap_or(2) as u32,
        };
        let job = dump::start_restore(&id, &req)?;
        Ok(dump::job(&job).map(|j| job_json(&j)).unwrap_or_else(|| json!({ "id": job })))
    })
    .await?;
    created(v)
}

// ---------- transfers between connections ----------

/// The columns of the tables to transfer, with the types they get on the target (the mapping the page edits).
async fn transfer_columns(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let src = Place::from_json(&b["source"]);
        let tgt = Place::from_json(&b["target"]);
        let (slive, c) = manager::main(&src.conn, src.db.as_deref())?;
        let to = manager::live(&tgt.conn)?.kind;
        let mut out = Vec::new();
        for name in strings(&b["tables"]) {
            let info = copy::table_info(&c, slive.dialect(), &src.ctx(&name))?;
            let cols = copy::default_columns(slive.kind, to, &info);
            out.push(json!({ "source": name, "target": name, "columns": cols.iter().map(|c| json!({ "source": c.source, "sourceType": c.source_type, "target": c.target, "type": c.type_, "include": c.include, "note": c.note })).collect::<Vec<_>>() }));
        }
        Ok(J::Array(out))
    })
    .await?;
    ok(v)
}

fn transfer_title(cfg: &TransferCfg) -> String {
    let name = |id: &str| conn_docs().iter().find(|d| d["id"].as_str() == Some(id)).and_then(|d| d["name"].as_str().map(String::from)).unwrap_or_default();
    format!("Transfer {} → {}", name(&cfg.source.conn), name(&cfg.target.conn))
}

async fn transfer_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = TransferCfg::from_json(&b);
        if cfg.tables.is_empty() {
            return Err(Fail::bad("Pick at least one table to transfer."));
        }
        manager::live(&cfg.source.conn)?;
        manager::ensure_writable(&cfg.target.conn, "Transferring into it")?;
        let title = transfer_title(&cfg);
        let conn = Some(cfg.target.conn.clone());
        Ok(work_start("transfer", &title, conn, move |w| {
            let n = cfg.tables.len().max(1);
            let mut tables: Vec<J> = cfg.tables.iter().map(|t| json!({ "source": t.source, "target": t.target, "rows": 0, "total": null, "ok": null })).collect();
            let cancel = w.cancel.clone();
            let r = copy::run_transfer(&cfg, &cancel, &mut |e| match e {
                copy::XEv::Log(s) => w.log(&s),
                copy::XEv::Progress { table, rows, total, rate } => {
                    if let Some(t) = tables.get_mut(table) {
                        t["rows"] = json!(rows);
                        t["total"] = json!(total);
                    }
                    let part = total.filter(|t| *t > 0).map(|t| rows as f64 / t as f64).unwrap_or(0.0);
                    w.progress(Some((table as f64 + part.min(1.0)) / n as f64), &format!("{}: {rows} rows · {} rows/s", cfg.tables.get(table).map(|t| t.source.as_str()).unwrap_or(""), rate as u64));
                }
                copy::XEv::Done { table, ok } => {
                    if let Some(t) = tables.get_mut(table) {
                        t["ok"] = json!(ok);
                    }
                }
            });
            r.map(|_| json!({ "tables": tables }))
        }))
    })
    .await?;
    started(id)
}

// ---------- schema and data compare, migrations ----------

enum Compared {
    Schema(Box<diff::Schema>, Box<diff::Schema>, Vec<diff::Item>),
    Data(Box<diff::DataCfg>, Box<diff::DataResult>),
}

/// What a finished compare found, by work id (the page then asks for the script of what it ticked).
fn compares() -> &'static Mutex<HashMap<String, Compared>> {
    static C: OnceLock<Mutex<HashMap<String, Compared>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn item_json(i: &diff::Item) -> J {
    json!({ "parent": i.parent, "kind": i.kind, "table": i.table, "name": i.name, "status": i.status.label(), "mark": i.status.mark(), "source": i.source, "target": i.target, "detail": i.detail })
}

fn connected(place: &Place) -> Result<(), Fail> {
    manager::live(&place.conn).map(|_| ()).map_err(|_| Fail::new(409, format!("{} is not connected. Connect it first.", conn_docs().iter().find(|d| d["id"].as_str() == Some(place.conn.as_str())).and_then(|d| d["name"].as_str().map(String::from)).unwrap_or_else(|| "The connection".into()))))
}

/// body: { source: place, target: place, same, drops }. The result lists the items; /compare/script makes the
/// script of the ticked ones.
async fn compare_schema(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let (src, tgt) = (Place::from_json(&b["source"]), Place::from_json(&b["target"]));
        connected(&src)?;
        connected(&tgt)?;
        let same = flag(&b, "same", false);
        let drops = flag(&b, "drops", false);
        Ok(work_start("compare", "Compare structures", Some(tgt.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let a = diff::load_schema(&src, &cancel, &mut |m| w.progress(None, &format!("Source: {m}")))?;
            let t = diff::load_schema(&tgt, &cancel, &mut |m| w.progress(None, &format!("Target: {m}")))?;
            let items = diff::compare_schemas(&a, &t, same);
            let ticked = diff::tick_all(&items, drops);
            let script = diff::schema_script(&a, &t, &items, &ticked)?;
            let out = json!({
                "items": items.iter().map(item_json).collect::<Vec<_>>(),
                "ticked": ticked,
                "notes": a.notes.iter().map(|n| format!("Source: {n}")).chain(t.notes.iter().map(|n| format!("Target: {n}"))).collect::<Vec<_>>(),
                "script": diff::script_text(t.kind(), &script),
                "targetKind": t.kind().as_str(),
            });
            lock(compares()).insert(w.id.clone(), Compared::Schema(Box::new(a), Box::new(t), items));
            Ok(out)
        }))
    })
    .await?;
    started(id)
}

fn data_result_json(cfg: &diff::DataCfg, r: &diff::DataResult, insert: bool, update: bool, delete: bool) -> Result<J, SqlError> {
    let live = manager::live(&cfg.target.conn)?;
    let script = diff::data_script(live.dialect(), &cfg.target.ctx(&cfg.target_table), r, insert, update, delete)?;
    let shown: Vec<J> = r
        .diffs
        .iter()
        .take(500)
        .map(|d| match d {
            diff::RowDiff::Insert(row) => json!({ "kind": "insert", "row": row_json(row) }),
            diff::RowDiff::Update { key, cells } => json!({ "kind": "update", "key": row_json(key), "cells": cells.iter().map(|(i, a, b)| json!({ "column": i, "source": cell(a), "target": cell(b) })).collect::<Vec<_>>() }),
            diff::RowDiff::Delete { key, row } => json!({ "kind": "delete", "key": row_json(key), "row": row_json(row) }),
        })
        .collect();
    Ok(json!({
        "columns": r.columns.iter().map(|(a, b, t)| json!({ "source": a, "target": b, "type": t })).collect::<Vec<_>>(),
        "key": r.key,
        "stats": { "same": r.stats.same, "different": r.stats.different, "onlySource": r.stats.only_source, "onlyTarget": r.stats.only_target, "readSource": r.stats.read_source, "readTarget": r.stats.read_target },
        "diffs": shown,
        "capped": r.capped,
        "partial": r.partial,
        "script": diff::script_text(live.kind, &script),
        "statements": script.len(),
    }))
}

/// body: { source, target, table, targetTable, maxRows, insert, update, delete }.
async fn compare_data(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = diff::DataCfg {
            source: Place::from_json(&b["source"]),
            target: Place::from_json(&b["target"]),
            table: s(&b, "table"),
            target_table: opt(&b, "targetTable").unwrap_or_else(|| s(&b, "table")),
            chunk: 5000,
            max_rows: b["maxRows"].as_u64().unwrap_or(0),
            keep: 20_000,
        };
        if cfg.table.is_empty() {
            return Err(Fail::bad("Choose the table to compare."));
        }
        connected(&cfg.source)?;
        connected(&cfg.target)?;
        let (ins, upd, del) = (flag(&b, "insert", true), flag(&b, "update", true), flag(&b, "delete", false));
        Ok(work_start("compare", &format!("Compare rows of {}", cfg.table), Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let r = diff::compare_data(&cfg, &cancel, &mut |st| w.progress(None, &format!("{} source rows, {} target rows read · {} differ", st.read_source, st.read_target, st.different + st.only_source + st.only_target)))?;
            let out = data_result_json(&cfg, &r, ins, upd, del)?;
            lock(compares()).insert(w.id.clone(), Compared::Data(Box::new(cfg), Box::new(r)));
            Ok(out)
        }))
    })
    .await?;
    started(id)
}

/// The script of a finished compare for what the page ticked: { work, ticked: [bool] } (structure) or
/// { work, insert, update, delete } (data).
async fn compare_script(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let all = lock(compares());
        match all.get(&s(&b, "work")) {
            Some(Compared::Schema(a, t, items)) => {
                let ticked: Vec<bool> = b["ticked"].as_array().map(|x| x.iter().map(|v| v.as_bool().unwrap_or(false)).collect()).unwrap_or_default();
                let ticked: Vec<bool> = (0..items.len()).map(|i| ticked.get(i).copied().unwrap_or(false)).collect();
                let script = diff::schema_script(a, t, items, &ticked)?;
                Ok(json!({ "script": diff::script_text(t.kind(), &script), "statements": script.len() }))
            }
            Some(Compared::Data(cfg, r)) => Ok(data_result_json(cfg, r, flag(&b, "insert", true), flag(&b, "update", true), flag(&b, "delete", false))?),
            None => Err(Fail::new(410, "That compare is no longer known: compare again.")),
        }
    })
    .await?;
    ok(v)
}

/// Runs a sync script on the target: { target: place, script, data }.
async fn compare_apply(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let place = Place::from_json(&b["target"]);
        connected(&place)?;
        manager::ensure_writable(&place.conn, "Running the script")?;
        let script = s(&b, "script");
        let data = flag(&b, "data", false);
        Ok(work_start("apply", "Run the sync script", Some(place.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let n = diff::run_script(&place, &script, data, &cancel, &mut |m| w.log(m))?;
            w.log(&format!("{n} statements ran."));
            Ok(json!({ "statements": n }))
        }))
    })
    .await?;
    started(id)
}

/// The migrations folder of a connection and what is pending on a database: { place }.
async fn migrations_overview(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let place = Place::from_json(&b["place"]);
        record(&place.conn)?;
        let dir = diff::migrate::folder(&place.conn);
        let files = diff::migrate::list(&dir);
        let history = if manager::is_connected(&place.conn) { diff::migrate::applied(&place)? } else { None };
        let o = diff::migrate::overview(&files, history.as_deref());
        let mig = |m: &diff::migrate::Migration| json!({ "version": m.version, "description": m.description, "file": m.file.to_string_lossy(), "checksum": m.checksum });
        Ok(json!({
            "folder": dir.to_string_lossy(),
            "connected": manager::is_connected(&place.conn),
            "files": files.iter().map(mig).collect::<Vec<_>>(),
            "pending": o.pending.iter().map(mig).collect::<Vec<_>>(),
            "applied": o.applied.iter().map(|a| json!({ "rank": a.rank, "version": a.version, "description": a.description, "checksum": a.checksum, "appliedAt": a.applied_at, "success": a.success })).collect::<Vec<_>>(),
            "mismatches": o.mismatches.iter().map(|(v, f, d)| json!({ "version": v, "file": f, "applied": d })).collect::<Vec<_>>(),
            "missing": o.missing,
            "outOfOrder": o.out_of_order,
            "hasTable": o.has_table,
        }))
    })
    .await?;
    fresh(v)
}

/// Saves a script as the next migration of a connection: { place, description, script }.
async fn migrations_save(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let place = Place::from_json(&b["place"]);
        record(&place.conn)?;
        let p = diff::migrate::save_new(&diff::migrate::folder(&place.conn), &s(&b, "description"), &s(&b, "script"))?;
        Ok(json!({ "file": p.to_string_lossy() }))
    })
    .await?;
    created(v)
}

async fn migrations_apply(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let place = Place::from_json(&b["place"]);
        connected(&place)?;
        manager::ensure_writable(&place.conn, "Applying migrations")?;
        Ok(work_start("migrations", "Apply pending migrations", Some(place.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let n = diff::migrate::apply_pending(&place, &diff::migrate::folder(&place.conn), &cancel, &mut |m| w.log(m))?;
            w.log(&format!("{n} migration(s) applied."));
            Ok(json!({ "applied": n }))
        }))
    })
    .await?;
    started(id)
}

// ---------- saved tasks and their schedules ----------

/// A task's config as the page may see it: secrets replaced by whether they are set.
fn task_view(t: &tasks::Task) -> J {
    let mut v = t.to_json();
    if t.kind == "backup" {
        let cfg = &mut v["config"];
        let has_pass = cfg["passphraseEnc"].as_str().is_some_and(|p| !p.is_empty());
        let has_secret = cfg["dest"]["s3"]["secretEnc"].as_str().is_some_and(|p| !p.is_empty());
        if let Some(o) = cfg.as_object_mut() {
            o.remove("passphraseEnc");
            o.insert("passphraseSet".into(), json!(has_pass));
        }
        if let Some(o) = cfg["dest"]["s3"].as_object_mut() {
            o.remove("secretEnc");
            o.insert("secretSet".into(), json!(has_secret));
        }
    }
    v["scheduled"] = json!(tasks::scheduled(&t.id));
    v["lastRun"] = tasks::last_run(&t.id).unwrap_or(J::Null);
    v
}

/// The task the page sent; a backup's secrets are encrypted here (and kept from `old` when not typed again).
fn task_of(b: &J, old: Option<&tasks::Task>) -> tasks::Task {
    let kind = s(b, "kind");
    let config = match kind.as_str() {
        "backup" => {
            let base = old.map(|o| dump::BackupOpts::from_json(&o.config));
            backup_opts_of(&b["config"], base.as_ref()).to_json()
        }
        "transfer" => TransferCfg::from_json(&b["config"]).to_json(),
        "compare" => diff::CompareCfg::from_json(&b["config"]).to_json(),
        "sync" => core::sync::cfg_for_api(b, old),
        _ => b["config"].clone(),
    };
    tasks::Task {
        id: old.map(|o| o.id.clone()).unwrap_or_default(),
        kind,
        name: s(b, "name"),
        conn_id: s(b, "connId"),
        config,
        schedule: s(b, "schedule").trim().to_string(),
        keep_last: b["keepLast"].as_u64().map(|n| n as u32).filter(|n| *n > 0),
        keep_days: b["keepDays"].as_u64().map(|n| n as u32).filter(|n| *n > 0),
    }
}

async fn tasks_list() -> Out {
    fresh(blocking(|| Ok(J::Array(tasks::list(None).iter().map(task_view).collect()))).await?)
}

async fn task_create(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let t = task_of(&b, None);
        let id = tasks::create(&t)?;
        let saved = tasks::get(&id).ok_or_else(|| Fail::new(500, "The task was not saved."))?;
        if flag(&b, "scheduled", false) && !saved.schedule.is_empty() {
            tasks::schedule(&saved, true)?;
        }
        Ok(task_view(&saved))
    })
    .await?;
    created(v)
}

async fn task_update(Path(tid): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let old = tasks::get(&tid).ok_or_else(|| Fail::new(404, "Task not found."))?;
        let t = task_of(&b, Some(&old));
        tasks::save(&t)?;
        // a timer that runs follows the new schedule
        let on = b["scheduled"].as_bool().unwrap_or_else(|| tasks::scheduled(&tid));
        if on && !t.schedule.is_empty() {
            tasks::schedule(&t, true)?;
        } else if tasks::scheduled(&tid) {
            tasks::schedule(&t, false)?;
        }
        Ok(task_view(&t))
    })
    .await?;
    ok(v)
}

async fn task_delete(Path(tid): Path<String>) -> Out {
    blocking(move || Ok(tasks::delete(&tid)?)).await?;
    no_content()
}

async fn task_run(Path(tid): Path<String>) -> Out {
    let id = blocking(move || {
        let t = tasks::get(&tid).ok_or_else(|| Fail::new(404, "Task not found."))?;
        Ok(work_start("task", &format!("Task {}", t.name), Some(t.conn_id.clone()), move |w| {
            let cancel = w.cancel.clone();
            tasks::run_and_record(&t, &cancel, &mut |m| w.log(m))?;
            Ok(json!({ "ok": true }))
        }))
    })
    .await?;
    started(id)
}

async fn task_schedule(Path(tid): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let t = tasks::get(&tid).ok_or_else(|| Fail::new(404, "Task not found."))?;
        tasks::schedule(&t, flag(&b, "on", true))?;
        Ok(task_view(&t))
    })
    .await?;
    ok(v)
}

async fn task_log(Path(tid): Path<String>) -> Out {
    let v = blocking(move || Ok(tail(&crate::os::fs::read_to_string(tasks::log_file(&tid)).unwrap_or_default(), 200_000))).await?;
    fresh(json!({ "log": v }))
}

// ---------- fake data ----------

const FAKE_PARENTS: usize = 1000;

fn fake_ctx(b: &J) -> Ctx {
    Ctx { db: opt(b, "db"), schema: opt(b, "schema"), name: opt(b, "name"), kind: Some("table".into()), ..Default::default() }
}

/// The table's plan, with the page's choices per column ({ name, kind, params, nulls }) put over it.
fn fake_generator(id: &str, b: &J) -> Result<(fakegen::Plan, Vec<fakegen::ColSpec>), Fail> {
    let ctx = fake_ctx(b);
    let (live, c) = manager::main(id, ctx.db.as_deref())?;
    let plan = fakegen::plan(&c, live.dialect(), &ctx, FAKE_PARENTS)?;
    let mut cols = plan.cols.clone();
    if let Some(list) = b["columns"].as_array() {
        for want in list {
            let Some(col) = cols.iter_mut().find(|c| c.name == s(want, "name")) else { continue };
            let kind = s(want, "kind");
            if !kind.is_empty() {
                let pick: Vec<Value> = match &col.gen {
                    fakegen::Gen::Pick(v) => v.clone(),
                    _ => Vec::new(),
                };
                col.gen = fakegen::Gen::parse(&kind, &s(want, "params"), &pick).map_err(|e| Fail::bad(format!("{}: {e}", col.name)))?;
            }
            if let Some(n) = want["nulls"].as_f64() {
                col.nulls = if col.nullable { n.clamp(0.0, 1.0) } else { 0.0 };
            }
        }
    }
    Ok((plan, cols))
}

fn seed_of(b: &J) -> u64 {
    b["seed"].as_u64().unwrap_or_else(|| records::now_ms() as u64)
}

async fn fake_plan(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let (plan, cols) = fake_generator(&id, &json!({ "db": b["db"], "schema": b["schema"], "name": b["name"] }))?;
        Ok(json!({
            "columns": cols.iter().map(|c| json!({ "name": c.name, "type": c.type_, "kind": c.gen.kind(), "params": c.gen.params(), "nulls": c.nulls, "nullable": c.nullable })).collect::<Vec<_>>(),
            "unique": plan.unique,
            "notes": plan.notes,
            "kinds": fakegen::KINDS,
        }))
    })
    .await?;
    ok(v)
}

async fn fake_preview(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let (plan, cols) = fake_generator(&id, &b)?;
        let mut g = fakegen::Generator::new(cols, &plan.unique, seed_of(&b));
        let names: Vec<String> = g.insert_columns().iter().map(|c| c.name.clone()).collect();
        let mut rows = Vec::new();
        for _ in 0..b["count"].as_u64().unwrap_or(20).clamp(1, 200) {
            rows.push(row_json(&g.row().map_err(Fail::bad)?));
        }
        Ok(json!({ "columns": names, "rows": rows }))
    })
    .await?;
    ok(v)
}

async fn fake_insert(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let wid = blocking(move || {
        let count = b["count"].as_u64().unwrap_or(0);
        if count == 0 || count > 10_000_000 {
            return Err(Fail::bad("Rows: a number from 1 to 10,000,000."));
        }
        manager::ensure_writable(&id, "Inserting fake rows")?;
        let batch = b["batch"].as_u64().unwrap_or(500).clamp(1, 50_000) as usize;
        let (plan, cols) = fake_generator(&id, &b)?;
        let ctx = fake_ctx(&b);
        let seed = seed_of(&b);
        let conn = id.clone();
        Ok(work_start("fake", &format!("Fake rows into {}", ctx.name_str()), Some(id), move |w| {
            let live = manager::live(&conn)?;
            let d = live.dialect();
            let c = manager::temp(&conn, ctx.db.as_deref())?;
            let mut g = fakegen::Generator::new(cols, &plan.unique, seed);
            w.progress(Some(0.0), "Reading the existing unique values…");
            fakegen::load_existing(&c, d, &ctx, &mut g, 200_000)?;
            let started = Instant::now();
            let cancel = w.cancel.clone();
            let r = fakegen::insert(&c, d, &ctx, &mut g, count, batch, &cancel, &mut |done| {
                let rate = done as f64 / started.elapsed().as_secs_f64().max(0.001);
                w.progress(Some(done as f64 / count as f64), &format!("{done} of {count} rows · {} rows/s", rate as u64));
            });
            c.close();
            let n = r?;
            w.log(&format!("{n} rows inserted{}.", if n < count { " (stopped)" } else { "" }));
            Ok(json!({ "inserted": n }))
        }))
    })
    .await?;
    started(wid)
}

// ---------- the natural-language helper ----------

async fn ai_agents() -> Out {
    fresh(json!(blocking(|| Ok(nl::available())).await?))
}

/// How long an agent may think.
const AI_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(240);

/// Asks an AI agent of this machine: { ask: write | explain | optimize, agent, request, sql, db }. The result is
/// { answer, sql }.
async fn ai_ask(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let wid = blocking(move || {
        let live = manager::live(&id)?;
        let ask = opt(&b, "ask").unwrap_or_else(|| "write".into());
        let agent = s(&b, "agent");
        if !nl::available().contains(&agent) {
            return Err(Fail::bad(format!("{agent} is not installed on the server (or not a known agent).")));
        }
        let request = s(&b, "request");
        let query = s(&b, "sql");
        if ask == "write" && request.trim().is_empty() {
            return Err(Fail::bad("Write what the query should do."));
        }
        if ask != "write" && query.trim().is_empty() {
            return Err(Fail::bad("Select the query first (or put the cursor in it)."));
        }
        let db = opt(&b, "db").or_else(|| Some(live.default_db.clone()).filter(|d| !d.is_empty()));
        let meta = manager::meta(&id)?;
        let schema = if meta.has_schemas { meta.default_schema.map(String::from) } else { None };
        let (kind, version) = (live.kind, live.version.clone());
        let conn = id.clone();
        Ok(work_start("ai", &format!("Ask {agent}"), Some(id), move |w| {
            w.progress(None, &format!("Asking {agent}…"));
            let mut list = Vec::new();
            if let Ok(er) = manager::er(&conn, &Ctx { db: db.clone(), schema: schema.clone(), ..Default::default() }) {
                list = nl::from_er(schema.as_deref().unwrap_or(""), &er);
                if schema.is_some() {
                    for t in list.iter_mut() {
                        t.schema.clear();
                    }
                }
            }
            if let Ok(comp) = manager::completion(&conn, db.as_deref()) {
                for (sch, tables) in comp {
                    let main = sch.is_empty() || Some(sch.as_str()) == schema.as_deref();
                    for (name, cols) in tables {
                        if main && list.iter().any(|t| t.name == name) {
                            continue;
                        }
                        list.push(nl::TableSum { schema: if main { String::new() } else { sch.clone() }, name, columns: cols.into_iter().map(|c| nl::ColSum { name: c, ..Default::default() }).collect() });
                    }
                }
            }
            let summary = nl::summary(kind, &list, &format!("{request} {query}"), nl::SUMMARY_CAP);
            let prompt = match ask.as_str() {
                "explain" => nl::prompt_explain(kind, &version, &summary, &query),
                "optimize" => nl::prompt_optimize(kind, &version, &summary, &query),
                _ => nl::prompt_sql(kind, &version, db.as_deref().unwrap_or(""), &summary, &request),
            };
            let (program, args) = nl::command(&agent, &prompt).ok_or_else(|| SqlError::bad(format!("{agent} is not a known agent.")))?;
            let answer = nl::run(&program, &args, AI_TIMEOUT, w.cancel.clone()).map_err(SqlError::bad)?;
            let sql = if ask == "explain" { String::new() } else { nl::extract_sql(&answer) };
            Ok(json!({ "answer": answer.trim(), "sql": sql, "ask": ask, "agent": agent }))
        }))
    })
    .await?;
    started(wid)
}

// ---------- the monitor ----------

fn part_json(p: &stats::Part) -> J {
    match p {
        stats::Part::NotAvailable => json!({ "state": "na" }),
        stats::Part::Failed(e) => json!({ "state": "error", "error": e }),
        stats::Part::Rows(r) => json!({ "state": "rows", "columns": r.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), "rows": rows_json(&r.rows) }),
    }
}

/// One snapshot of the server: overview counters, sessions, running statements, locks and (sizes=1) the biggest
/// tables and indexes. The page polls it and works out the rates.
async fn monitor(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        let live = manager::live(&id)?;
        let top = q.get("top").and_then(|t| t.parse().ok()).unwrap_or(10usize).clamp(1, 100);
        let sizes = q.get("sizes").is_some_and(|v| v == "1" || v == "true");
        let c = manager::temp(&id, q.get("db").map(|d| d.as_str()).filter(|d| !d.is_empty()))?;
        let snap = stats::snapshot(&c, live.kind, top, sizes);
        c.close();
        let running = snap.running.rows().map(|r| stats::shape_running(r)).unwrap_or_default();
        let blocks = snap.locks.rows().map(|r| stats::chains(&stats::shape_locks(r))).unwrap_or_default();
        Ok(json!({
            "at": records::now_ms(),
            "kind": live.kind.as_str(),
            "overview": match &snap.overview {
                Ok(o) => json!({ "version": o.version, "uptime": o.uptime, "connections": o.connections, "maxConnections": o.max_connections, "queries": o.queries, "cacheHit": o.cache_hit }),
                Err(e) => json!({ "error": e }),
            },
            "tps": snap.tps,
            "sessions": part_json(&snap.sessions),
            "running": running.iter().map(|r| json!({ "id": r.id, "user": r.user, "db": r.db, "state": r.state, "ms": r.ms, "wait": r.wait, "query": r.query, "canKill": stats::kill_sql(live.kind, &r.id, false).is_some() })).collect::<Vec<_>>(),
            "runningState": part_json(&snap.running)["state"],
            "chains": blocks,
            "locks": part_json(&snap.locks),
            "tables": part_json(&snap.tables),
            "indexes": part_json(&snap.indexes),
        }))
    })
    .await?;
    fresh(v)
}

// ---------- saved queries ----------

async fn saved_list(Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || {
        let list: Vec<bookmarks::Bookmark> = tasks::store_items(bookmarks::COLLECTION).iter().map(bookmarks::Bookmark::from_json).filter(|b| !b.id.is_empty()).collect();
        let words = bookmarks::words(q.get("q").map(|s| s.as_str()).unwrap_or(""));
        let mut out: Vec<J> = list.iter().filter(|b| bookmarks::matches(b, &words)).map(|b| {
            let mut v = b.to_json();
            v["params"] = J::Array(bookmarks::params(&b.sql).iter().map(|p| json!({ "name": p.name, "default": p.default })).collect());
            v
        }).collect();
        out.sort_by_key(|v| (v["folder"].as_str().unwrap_or("").to_lowercase(), v["name"].as_str().unwrap_or("").to_lowercase()));
        Ok(J::Array(out))
    })
    .await?;
    fresh(v)
}

fn saved_of(b: &J, old: Option<bookmarks::Bookmark>) -> Result<bookmarks::Bookmark, Fail> {
    let name = bookmarks::check_name(&s(b, "name")).map_err(Fail::bad)?;
    let conn = opt(b, "connId");
    let mut bm = match old {
        Some(o) => o,
        None => bookmarks::Bookmark::new(&name, &s(b, "folder"), conn.clone(), &s(b, "sql")),
    };
    bm.name = name;
    if !b["folder"].is_null() {
        bm.folder = bookmarks::clean_folder(&s(b, "folder"));
    }
    if !b["connId"].is_null() {
        bm.conn_id = conn;
    }
    if !b["sql"].is_null() {
        bm.sql = s(b, "sql");
    }
    bm.favorite = flag(b, "favorite", bm.favorite);
    if flag(b, "used", false) {
        bm.last_used = records::now_ms();
    }
    bm.updated_at = records::now_iso();
    Ok(bm)
}

async fn saved_create(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let bm = saved_of(&b, None)?;
        tasks::store_put(bookmarks::COLLECTION, &bm.id, &bm.to_json());
        Ok(bm.to_json())
    })
    .await?;
    created(v)
}

async fn saved_update(Path(sid): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let old = tasks::store_items(bookmarks::COLLECTION).iter().map(bookmarks::Bookmark::from_json).find(|x| x.id == sid).ok_or_else(|| Fail::new(404, "That saved query no longer exists."))?;
        let mut b2 = b.clone();
        if b2["name"].is_null() {
            b2["name"] = json!(old.name);
        }
        let bm = saved_of(&b2, Some(old))?;
        tasks::store_put(bookmarks::COLLECTION, &bm.id, &bm.to_json());
        Ok(bm.to_json())
    })
    .await?;
    ok(v)
}

async fn saved_delete(Path(sid): Path<String>) -> Out {
    blocking(move || {
        tasks::store_delete(bookmarks::COLLECTION, &sid);
        Ok(())
    })
    .await?;
    no_content()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_web_values_round_trip() {
        // the shapes of the legacy drivers: big numbers as text, binary as $bin, cut text as $text
        assert_eq!(cell(&Value::Int(5)), json!(5));
        assert_eq!(cell(&Value::Int(i64::MAX)), json!(i64::MAX.to_string()));
        assert_eq!(cell(&Value::Bin { bytes: vec![1, 255], size: 9 }), json!({ "$bin": "01ff", "size": 9 }));
        assert_eq!(cell(&Value::Float(f64::NAN)), json!("NaN"));
        assert_eq!(value_of(&json!({ "$bin": "01ff", "size": 2 })), Value::Bin { bytes: vec![1, 255], size: 2 });
        assert_eq!(value_of(&json!(1.5)), Value::Float(1.5));
        assert_eq!(value_of(&json!(null)), Value::Null);
        let changes = changes_of(&json!([{ "type": "update", "key": { "id": 1 }, "set": { "n": "x" } }, { "type": "delete", "key": { "id": 2 } }])).unwrap();
        assert_eq!(changes.len(), 2);
        assert!(changes_of(&json!([{ "type": "nope" }])).is_err());
    }

    #[test]
    fn sql_web_errors_keep_their_details() {
        let mut e = SqlError::new(412, "/x.sql already exists.");
        let f = Fail::from(e.clone());
        assert_eq!((f.0, f.1["exists"].as_bool()), (StatusCode::CONFLICT, Some(true)));
        e.status = 409;
        e.host_key = Some(core::HostKey { fingerprint: "SHA256:x".into(), key_type: "ssh-ed25519".into(), host: "h".into(), port: 22, changed: false });
        let f = Fail::from(e);
        assert_eq!(f.1["hostKey"]["fingerprint"], json!("SHA256:x"));
        assert_eq!(Fail::from(SqlError::new(0, "x")).0, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn sql_web_connection_input_keeps_what_is_not_sent() {
        let rec = ConnRec { id: "c1".into(), kind: Some(Kind::Postgres), host: "db".into(), port: Some(5433), folder: "prod/eu".into(), auto_reconnect: false, save_password: true, ..Default::default() };
        let i = conn_input(&json!({ "name": "x", "port": 5434 }), Some(&rec));
        assert_eq!((i.kind.as_str(), i.host.as_str(), i.port.as_str(), i.folder.as_str(), i.auto_reconnect), ("postgres", "db", "5434", "prod/eu", false));
        let fresh = conn_input(&json!({ "kind": "sqlite", "file": "/tmp/a.db" }), None);
        assert!(fresh.save_password && fresh.auto_reconnect);
    }
}
