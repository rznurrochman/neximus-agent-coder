//! The SSH help page: ready commands, scripts and runbooks for maintaining servers (ui/ssh-help/catalog.json),
//! the user's own snippets, favourites, history and per-server variables, what a server has (the probe), a visual
//! health report, one command on several servers, and an agent CLI that writes a command. The rules are in
//! src/sshhelp; the connections are the ones of the Services menu (src/linux/host.rs). A command goes to the SSH
//! terminal of the server (the SSH page shows it) as typed text WITHOUT Enter, as in the desktop panel.
use super::{blocking, download, flag, ok, s, R};
use crate::app;
use crate::server::{on_ui, ApiError};
use crate::sshhelp::{self as sh, ai, catalog, health, probe::Probe, Family, Snippet};
use crate::views::services::linux::{bar, host};
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub fn routes() -> Router {
    Router::new()
        .route("/api/sshhelp/catalog", get(get_catalog))
        .route("/api/sshhelp/servers", get(servers))
        .route("/api/sshhelp/favorites", post(toggle_favorite))
        .route("/api/sshhelp/snippets", post(save_snippet))
        .route("/api/sshhelp/snippets/{id}", delete(delete_snippet))
        .route("/api/sshhelp/export", get(export_snippets))
        .route("/api/sshhelp/import", post(import_snippets))
        .route("/api/sshhelp/history", get(history).delete(clear_history))
        .route("/api/sshhelp/vars/{server}", get(get_vars).put(put_vars))
        .route("/api/sshhelp/runbooks/{server}/{runbook}", get(get_ticks).put(put_ticks).delete(reset_ticks))
        .route("/api/sshhelp/probe/{server}", post(probe))
        .route("/api/sshhelp/check", post(check))
        .route("/api/sshhelp/send", post(send))
        .route("/api/sshhelp/health/{server}", post(health_report))
        .route("/api/sshhelp/multi", post(multi_start))
        .route("/api/sshhelp/multi/{job}", get(multi_state))
        .route("/api/sshhelp/ai", get(ai_agents).post(ai_start))
        .route("/api/sshhelp/ai/{job}", get(ai_state).delete(ai_stop))
}

// ---------- what the page shows ----------

fn custom() -> Vec<Snippet> {
    let mut v: Vec<Snippet> = app::with(|a| a.store.items(sh::COLLECTION)).into_iter().filter_map(|x| serde_json::from_value(x).ok()).collect();
    v.sort_by(|a, b| crate::views::sort::natural_cmp(a.title.get("en"), b.title.get("en")));
    v
}

fn favorites() -> Vec<String> {
    app::with(|a| a.store.setting(sh::FAVORITES)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// The command lines of a snippet for each family (as sh::variants gives them), with their {{marks}}.
fn variants_json(cmd: &str, debian: &str, rhel: &str) -> Value {
    let one = |f: Family| -> Value {
        Value::Array(sh::variants(cmd, debian, rhel, f).into_iter().map(|(label, c)| json!({ "label": label, "cmd": c, "marks": sh::placeholders(&c) })).collect())
    };
    json!({ "unknown": one(Family::Unknown), "debian": one(Family::Debian), "rhel": one(Family::Rhel) })
}

fn snippet_json(s: &Snippet) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    v["variants"] = variants_json(&s.cmd, &s.debian, &s.rhel);
    v["script"] = json!(s.is_script());
    v
}

async fn get_catalog() -> R {
    let v = on_ui(|| {
        let c = catalog::get();
        let mut snippets: Vec<Value> = c.snippets.iter().map(snippet_json).collect();
        snippets.extend(custom().iter().map(snippet_json));
        let runbooks: Vec<Value> = c
            .runbooks
            .iter()
            .map(|rb| {
                let mut v = serde_json::to_value(rb).unwrap_or(Value::Null);
                for (i, st) in rb.steps.iter().enumerate() {
                    v["steps"][i]["variants"] = variants_json(&st.cmd, &st.debian, &st.rhel);
                    v["steps"][i]["hasCommand"] = json!(st.has_command());
                }
                v
            })
            .collect();
        json!({ "categories": c.categories, "snippets": snippets, "runbooks": runbooks, "favorites": favorites(), "mine": sh::MINE })
    })
    .await?;
    ok(v)
}

/// The saved SSH servers (no FTP), with whether their SSH terminal is open (a command can be typed into it).
async fn servers() -> R {
    let v = on_ui(|| {
        let list: Vec<Value> = bar::machines()
            .into_iter()
            .filter(|m| !m.local)
            .map(|m| {
                let live = crate::views::ssh::session(&m.id).is_some_and(|s| s.is_live());
                json!({ "id": m.id, "name": m.name, "color": m.color, "target": m.target, "live": live, "probe": probe_cache().lock().get(&m.id).map(probe_json) })
            })
            .collect();
        list
    })
    .await?;
    ok(json!({ "servers": v }))
}

async fn toggle_favorite(Json(b): Json<Value>) -> R {
    let id = s(&b, "id").to_string();
    let v = on_ui(move || {
        let mut f = favorites();
        if let Some(i) = f.iter().position(|x| *x == id) {
            f.remove(i);
        } else {
            f.push(id);
        }
        app::with(|a| a.store.set_setting(sh::FAVORITES, &json!(f)));
        f
    })
    .await?;
    ok(json!({ "favorites": v }))
}

async fn save_snippet(Json(b): Json<Value>) -> R {
    let snip: Snippet = serde_json::from_value(b).map_err(|e| ApiError::bad(format!("The snippet could not be read: {e}")))?;
    let v = on_ui(move || -> Result<Value, String> {
        let clean = sh::clean_custom(snip, &catalog::get().categories)?;
        let v = serde_json::to_value(&clean).map_err(|e| e.to_string())?;
        app::with(|a| a.store.put(sh::COLLECTION, &clean.id, &v));
        Ok(snippet_json(&clean))
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(v)
}

async fn delete_snippet(Path(id): Path<String>) -> R {
    if !id.starts_with(&format!("{}.", sh::MINE)) {
        return Err(ApiError::bad("Only your own snippets can be deleted."));
    }
    on_ui(move || app::with(|a| a.store.delete(sh::COLLECTION, &id))).await?;
    ok(json!({ "ok": true }))
}

async fn export_snippets() -> R {
    let text = on_ui(|| sh::export(&custom())).await?;
    download("neximus-ssh-snippets.json", "application/json", text.into_bytes())
}

async fn import_snippets(Json(b): Json<Value>) -> R {
    let text = s(&b, "text").to_string();
    let n = on_ui(move || -> Result<usize, String> {
        let list = sh::import(&text, &catalog::get().categories)?;
        for snip in &list {
            let v = serde_json::to_value(snip).map_err(|e| e.to_string())?;
            app::with(|a| a.store.put(sh::COLLECTION, &snip.id, &v));
        }
        Ok(list.len())
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "imported": n }))
}

async fn history(Query(q): Query<HashMap<String, String>>) -> R {
    let server = q.get("server").cloned().unwrap_or_default();
    let v = on_ui(move || {
        let mut all = app::with(|a| a.store.items(sh::HISTORY));
        all.retain(|h| server.is_empty() || h["server"].as_str() == Some(&server));
        all.sort_by_key(|h| std::cmp::Reverse(h["at"].as_i64().unwrap_or(0)));
        for h in &mut all {
            let name = crate::remote::find_server(h["server"].as_str().unwrap_or("")).map(|s| s["name"].as_str().unwrap_or("").to_string()).unwrap_or_default();
            h["serverName"] = json!(name);
        }
        all
    })
    .await?;
    ok(json!({ "history": v }))
}

async fn clear_history() -> R {
    on_ui(|| {
        app::with(|a| {
            for h in a.store.items(sh::HISTORY) {
                a.store.delete(sh::HISTORY, h["id"].as_str().unwrap_or(""));
            }
        })
    })
    .await?;
    ok(json!({ "ok": true }))
}

// ---------- per-server variables and runbook ticks ----------

async fn get_vars(Path(server): Path<String>) -> R {
    let v = on_ui(move || crate::remote::find_server(&server).and_then(|s| s.get(sh::VARS).cloned()).unwrap_or_else(|| json!({}))).await?;
    ok(json!({ "vars": v }))
}

async fn put_vars(Path(server): Path<String>, Json(b): Json<Value>) -> R {
    let vars: HashMap<String, String> = serde_json::from_value(b.get("vars").cloned().unwrap_or_else(|| json!({}))).map_err(|e| ApiError::bad(e.to_string()))?;
    let vars: HashMap<String, String> = vars.into_iter().map(|(k, v)| (k.trim().to_string(), v)).filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')).collect();
    on_ui(move || -> Result<(), ApiError> {
        let mut srv = crate::remote::find_server(&server).ok_or_else(|| ApiError::not_found("Server not found."))?;
        srv[sh::VARS] = json!(vars);
        app::with(|a| a.store.put("servers", &server, &srv));
        Ok(())
    })
    .await??;
    ok(json!({ "ok": true }))
}

fn rb_key(server: &str, rb: &str) -> String {
    format!("{server}|{rb}")
}

async fn get_ticks(Path((server, rb)): Path<(String, String)>) -> R {
    let key = rb_key(&server, &rb);
    let v = on_ui(move || app::with(|a| a.store.items(sh::RUNBOOKS)).into_iter().find(|v| v["id"].as_str() == Some(key.as_str())).map(|v| v["done"].clone()).unwrap_or_else(|| json!([]))).await?;
    ok(json!({ "done": v }))
}

async fn put_ticks(Path((server, rb)): Path<(String, String)>, Json(b): Json<Value>) -> R {
    let done: Vec<usize> = serde_json::from_value(b.get("done").cloned().unwrap_or_else(|| json!([]))).map_err(|e| ApiError::bad(e.to_string()))?;
    let key = rb_key(&server, &rb);
    on_ui(move || app::with(|a| a.store.put(sh::RUNBOOKS, &key, &json!({ "id": key, "done": done })))).await?;
    ok(json!({ "ok": true }))
}

async fn reset_ticks(Path((server, rb)): Path<(String, String)>) -> R {
    let key = rb_key(&server, &rb);
    on_ui(move || app::with(|a| a.store.delete(sh::RUNBOOKS, &key))).await?;
    ok(json!({ "ok": true }))
}

// ---------- connections, the probe ----------

fn probe_cache() -> &'static Mutex<HashMap<String, Probe>> {
    static P: OnceLock<Mutex<HashMap<String, Probe>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn probe_json(p: &Probe) -> Value {
    json!({
        "family": match p.family { Family::Debian => "debian", Family::Rhel => "rhel", Family::Unknown => "unknown" },
        "familyLabel": p.family.label(), "manager": p.family.manager(), "pretty": p.pretty, "user": p.user, "root": p.root,
        "sudo": p.sudo, "sudoNoPass": p.sudo_nopass, "has": p.has, "asked": p.asked,
    })
}

/// The connected host of a saved server (the Services menu's connection, made when there is none). Host key
/// questions are not asked here: they come back as an error to confirm in the SSH page.
async fn host_of(id: &str) -> Result<Arc<host::Host>, ApiError> {
    let id2 = id.to_string();
    let target = on_ui(move || bar::target_of(&id2)).await?.ok_or_else(|| ApiError::not_found("Server not found."))?;
    let id = id.to_string();
    blocking(move || match host::get(&id) {
        Some(h) => Ok(h),
        None => host::connect(&id, target, None).map(|x| x.0).map_err(|e| match e {
            host::Error::HostKey(_) => "Unknown host key: open the server once in the SSH menu (Connect or Test) to trust it.".to_string(),
            e => e.to_string(),
        }),
    })
    .await?
    .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))
}

async fn probe(Path(server): Path<String>, body: Option<Json<Value>>) -> R {
    let force = body.map(|b| flag(&b, "force")).unwrap_or(false);
    if !force {
        if let Some(p) = probe_cache().lock().get(&server) {
            return ok(probe_json(p));
        }
    }
    let needs: Vec<String> = on_ui(|| {
        let c = catalog::get();
        let mut needs: Vec<String> = c.snippets.iter().flat_map(|s| s.needs.clone()).chain(c.runbooks.iter().flat_map(|r| r.steps.iter().flat_map(|s| s.needs.clone()))).chain(custom().into_iter().flat_map(|s| s.needs)).collect();
        needs.sort();
        needs.dedup();
        needs
    })
    .await?;
    let h = host_of(&server).await?;
    let p = blocking(move || -> Result<Probe, String> {
        let script = sh::probe::script(&needs);
        let o = h.sh(&script, false, None, Duration::from_secs(20)).map_err(|e| e.to_string())?;
        Ok(sh::probe::parse(&o.stdout, &needs))
    })
    .await?
    .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    let v = probe_json(&p);
    probe_cache().lock().insert(server, p);
    ok(v)
}

/// What to say before a command is sent: the programs the server lacks, a root it cannot get, whether it is
/// dangerous (the card's flag or the words of the command).
async fn check(Json(b): Json<Value>) -> R {
    let cmd = s(&b, "cmd").to_string();
    let needs: Vec<String> = b["needs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let problems = probe_cache().lock().get(s(&b, "server")).map(|p| sh::probe::problems(p, &needs, flag(&b, "sudo"))).unwrap_or_default();
    ok(json!({ "problems": problems, "dangerous": flag(&b, "danger") || sh::looks_dangerous(&cmd) }))
}

/// Types the command into the server's open SSH terminal, without Enter, and keeps it in the history.
async fn send(Json(b): Json<Value>) -> R {
    let server = s(&b, "server").to_string();
    let cmd = s(&b, "cmd").to_string();
    let title = s(&b, "title").to_string();
    if cmd.trim().is_empty() {
        return Err(ApiError::bad("Nothing to send."));
    }
    on_ui(move || -> Result<(), ApiError> {
        let name = crate::remote::find_server(&server).map(|s| s["name"].as_str().unwrap_or("").to_string()).ok_or_else(|| ApiError::not_found("Server not found."))?;
        let session = crate::views::ssh::session(&server).filter(|s| s.is_live()).ok_or_else(|| ApiError(StatusCode::CONFLICT, format!("{name} is not connected: open its terminal in the SSH menu first.")))?;
        // a bracketed paste, as the desktop terminal pastes: line breaks of a script do not run it early
        let text = cmd.replace("\r\n", "\n");
        if text.contains('\n') {
            session.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        } else {
            session.write(text.as_bytes());
        }
        let now = crate::term::session::now_ms();
        let entry = sh::history_entry(&server, &title, &cmd, now);
        let hid = entry["id"].as_str().unwrap_or("").to_string();
        app::with(|a| {
            a.store.put(sh::HISTORY, &hid, &entry);
            let mut all = a.store.items(sh::HISTORY);
            if all.len() > sh::HISTORY_MAX {
                all.sort_by_key(|v| v["at"].as_i64().unwrap_or(0));
                for old in &all[..all.len() - sh::HISTORY_MAX] {
                    a.store.delete(sh::HISTORY, old["id"].as_str().unwrap_or(""));
                }
            }
        });
        Ok(())
    })
    .await??;
    ok(json!({ "ok": true }))
}

// ---------- health ----------

async fn health_report(Path(server): Path<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let lang = if q.get("lang").map(String::as_str) == Some("id") { "id" } else { "en" };
    let name = {
        let id = server.clone();
        on_ui(move || crate::remote::find_server(&id).map(|s| s["name"].as_str().unwrap_or("").to_string())).await?.ok_or_else(|| ApiError::not_found("Server not found."))?
    };
    let h = host_of(&server).await?;
    let out = blocking(move || h.sh(health::SCRIPT, false, None, Duration::from_secs(90)).map(|o| o.stdout).map_err(|e| e.to_string())).await?.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    let rep = health::parse(&out);
    let cards = health::cards(&rep, lang);
    let when = crate::agents::chrono_now();
    let list: Vec<Value> = cards.iter().map(|c| json!({ "icon": c.icon, "title": c.title.get(lang), "value": c.value, "detail": c.detail, "level": c.level.class() })).collect();
    ok(json!({
        "cards": list, "overall": health::overall(&cards).class(), "markdown": health::markdown(&rep, &name, &when, lang), "at": when,
        "host": rep.host, "os": rep.os, "kernel": rep.kernel, "uptime": health::uptime_text(rep.uptime_s, lang),
    }))
}

// ---------- one command on several servers ----------

#[derive(Clone)]
struct MultiRow {
    id: String,
    name: String,
    /// None while it runs
    result: Option<Result<(i32, String), String>>,
}

fn multi_jobs() -> &'static Mutex<HashMap<String, (String, Vec<MultiRow>)>> {
    static J: OnceLock<Mutex<HashMap<String, (String, Vec<MultiRow>)>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn multi_start(Json(b): Json<Value>) -> R {
    let cmd = s(&b, "cmd").trim().to_string();
    if cmd.is_empty() {
        return Err(ApiError::bad("Write the command first."));
    }
    let root = flag(&b, "root");
    let ids: BTreeSet<String> = b["servers"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let targets = on_ui(move || bar::machines().into_iter().filter(|m| !m.local && ids.contains(&m.id)).map(|m| (m.id.clone(), m.name.clone(), bar::target_of(&m.id))).collect::<Vec<_>>()).await?;
    if targets.is_empty() {
        return Err(ApiError::bad("Tick at least one server."));
    }
    let script = if root { sh::strip_sudo(&cmd) } else { cmd.clone() };
    let job = crate::agents::uuid();
    {
        let mut jobs = multi_jobs().lock();
        // the results of old runs are not kept forever
        if jobs.len() > 20 {
            jobs.clear();
        }
        jobs.insert(job.clone(), (cmd.clone(), targets.iter().map(|(id, name, _)| MultiRow { id: id.clone(), name: name.clone(), result: None }).collect()));
    }
    for (id, _, target) in targets {
        let (job, script) = (job.clone(), script.clone());
        std::thread::spawn(move || {
            let r = (|| -> Result<(i32, String), String> {
                let h = match host::get(&id) {
                    Some(h) => h,
                    None => {
                        let t = target.ok_or("Server not found.")?;
                        host::connect(&id, t, None).map(|x| x.0).map_err(|e| match e {
                            host::Error::HostKey(_) => "Unknown host key: click Test on this server's card once to trust it.".to_string(),
                            e => e.to_string(),
                        })?
                    }
                };
                h.sh(&script, root, None, Duration::from_secs(120)).map(|o| (o.code, format!("{}{}{}", o.stdout, if o.stderr.trim().is_empty() { "" } else { "\n" }, o.stderr))).map_err(|e| e.to_string())
            })();
            if let Some((_, rows)) = multi_jobs().lock().get_mut(&job) {
                if let Some(x) = rows.iter_mut().find(|x| x.id == id) {
                    x.result = Some(r);
                }
            }
        });
    }
    ok(json!({ "job": job }))
}

async fn multi_state(Path(job): Path<String>) -> R {
    let (cmd, rows) = multi_jobs().lock().get(&job).cloned().ok_or_else(|| ApiError::not_found("That run is no longer kept."))?;
    let list: Vec<Value> = rows
        .iter()
        .map(|r| match &r.result {
            None => json!({ "id": r.id, "name": r.name, "running": true }),
            Some(Ok((code, out))) => json!({ "id": r.id, "name": r.name, "code": code, "output": out }),
            Some(Err(e)) => json!({ "id": r.id, "name": r.name, "error": e }),
        })
        .collect();
    let done = rows.iter().all(|r| r.result.is_some());
    ok(json!({ "cmd": cmd, "rows": list, "done": done }))
}

// ---------- the agent CLI that writes a command ----------

struct AiJob {
    stop: Arc<AtomicBool>,
    result: Option<Result<ai::Answer, String>>,
}

fn ai_jobs() -> &'static Mutex<HashMap<String, AiJob>> {
    static J: OnceLock<Mutex<HashMap<String, AiJob>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn ai_agents() -> R {
    let list = blocking(crate::views::sql::sqlcore::nl::available).await?;
    ok(json!({ "agents": list }))
}

async fn ai_start(Json(b): Json<Value>) -> R {
    let req = s(&b, "request").trim().to_string();
    if req.is_empty() {
        return Err(ApiError::bad("Describe what the command should do first."));
    }
    let agent = s(&b, "agent").to_string();
    let lang = if s(&b, "lang") == "id" { "id" } else { "en" }.to_string();
    let server = s(&b, "server").to_string();
    let probe = probe_cache().lock().get(&server).cloned();
    let sid = server.clone();
    let name = on_ui(move || crate::remote::find_server(&sid).map(|s| s["name"].as_str().unwrap_or("").to_string())).await?.unwrap_or_else(|| "?".into());
    let prompt = ai::prompt(&req, probe.as_ref(), &name, &lang);
    let (program, args) = crate::views::sql::sqlcore::nl::command(&agent, &prompt).ok_or_else(|| ApiError::bad(format!("{agent} is not a known agent.")))?;
    let job = crate::agents::uuid();
    let stop = Arc::new(AtomicBool::new(false));
    ai_jobs().lock().insert(job.clone(), AiJob { stop: stop.clone(), result: None });
    let j = job.clone();
    std::thread::spawn(move || {
        let r = crate::views::sql::sqlcore::nl::run(&program, &args, Duration::from_secs(180), stop).and_then(|t| ai::parse(&t));
        if let Some(x) = ai_jobs().lock().get_mut(&j) {
            x.result = Some(r);
        }
    });
    ok(json!({ "job": job }))
}

async fn ai_state(Path(job): Path<String>) -> R {
    let jobs = ai_jobs().lock();
    let j = jobs.get(&job).ok_or_else(|| ApiError::not_found("That request is no longer kept."))?;
    ok(match &j.result {
        None => json!({ "running": true }),
        Some(Ok(a)) => json!({ "answer": { "command": a.command, "explanation": a.explanation, "danger": a.danger || sh::looks_dangerous(&a.command), "sudo": a.sudo, "variants": variants_json(&a.command, "", "") } }),
        Some(Err(e)) => json!({ "error": e }),
    })
}

async fn ai_stop(Path(job): Path<String>) -> R {
    if let Some(j) = ai_jobs().lock().remove(&job) {
        j.stop.store(true, Ordering::Relaxed);
    }
    ok(json!({ "ok": true }))
}
