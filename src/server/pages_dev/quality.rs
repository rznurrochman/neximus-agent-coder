//! Quality (web/js/quality.js): src/quality/ (dependencies and advisories, the secret scanner and its pre-commit
//! hook, GitHub Actions through gh, linters and tests) for one project folder, as src/views/quality.rs uses it.
//! Long checks are jobs; updates, `act` and `gh auth login` run in the page's terminal ("quality", see
//! `/ws/dev/term?key=quality`).
//!
//! - `GET /api/quality/projects`, `POST /api/quality/folder` {folder}
//! - `POST /api/quality/deps` {folder} -> {job}; `POST /api/quality/deps/update` {folder, index?, latest?, all?, fix?}
//! - `POST /api/quality/secrets` {folder, history, ext} -> {job}; `POST /api/quality/secrets/ignore` {folder, index}
//! - `GET|PUT /api/quality/allowlist?folder`; `GET /api/quality/hook?folder`; `POST /api/quality/hook` {folder, action}
//! - `GET /api/quality/ci?folder&force`, `GET /api/quality/ci/runs`, `GET /api/quality/ci/run`, `GET /api/quality/ci/log`,
//!   `POST /api/quality/ci/action`, `GET|POST /api/quality/ci/dispatch`, `GET|POST /api/quality/ci/act`, `POST /api/quality/ci/login`
//! - `GET /api/quality/lint?folder` (the tools and the saved run), `POST /api/quality/lint` {folder, off} -> {job}
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{on_ui, ApiError, ApiResult};
use super::{blocking, run_in_term, s, start_job};
use crate::app;
use crate::views::quality::qcore::{self, ci, deps, hook, lint, secrets};
use axum::extract::Query;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

pub fn routes() -> Router {
    Router::new()
        .route("/api/quality/projects", get(projects))
        .route("/api/quality/folder", post(set_folder))
        .route("/api/quality/deps", post(deps_check))
        .route("/api/quality/deps/update", post(deps_update))
        .route("/api/quality/secrets", post(secrets_scan))
        .route("/api/quality/secrets/ignore", post(secrets_ignore))
        .route("/api/quality/allowlist", get(allow_get).put(allow_put))
        .route("/api/quality/hook", get(hook_get).post(hook_post))
        .route("/api/quality/ci", get(ci_state))
        .route("/api/quality/ci/runs", get(ci_runs))
        .route("/api/quality/ci/run", get(ci_run))
        .route("/api/quality/ci/log", get(ci_log))
        .route("/api/quality/ci/action", post(ci_action))
        .route("/api/quality/ci/dispatch", get(dispatch_get).post(dispatch_post))
        .route("/api/quality/ci/act", get(act_get).post(act_post))
        .route("/api/quality/ci/login", post(ci_login))
        .route("/api/quality/lint", get(lint_get).post(lint_run))
}

/// The collection the desktop keeps the last lint run of each folder in.
const LINT_COLLECTION: &str = "localQualityLint";

/// The last dependency report and secret findings of each folder (the update commands and the allowlist name them
/// by their row).
static REPORTS: LazyLock<Mutex<HashMap<String, deps::Report>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static FINDINGS: LazyLock<Mutex<HashMap<String, Vec<secrets::Finding>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The folder of a request: an existing directory.
fn folder_of(v: &str) -> ApiResult<String> {
    let f = qcore::norm(v);
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return Err(ApiError::bad("Choose an existing project folder first."));
    }
    Ok(f)
}

fn qf(q: &HashMap<String, String>) -> ApiResult<String> {
    folder_of(q.get("folder").map(String::as_str).unwrap_or(""))
}

fn term_env() -> Vec<(String, String)> {
    vec![("PATH".into(), qcore::path_env())]
}

// ---------- projects ----------

/// The agents' folders, the folders chosen before ("qualityFolders"), the current one ("qualityFolder").
async fn projects() -> ApiResult<Json<Value>> {
    Ok(Json(
        on_ui(|| {
            let agents = app::with(|a| a.agents.clone());
            let extra: Vec<String> = app::with(|a| a.store.setting("qualityFolders")).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default();
            let mut list: Vec<Value> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for a in &agents {
                let f = qcore::norm(&a.folder());
                if f.is_empty() || seen.contains(&f) {
                    continue;
                }
                list.push(json!({ "folder": f, "label": format!("{}  ·  {}", a.name(), f) }));
                seen.push(f);
            }
            for f in extra.iter().map(|f| qcore::norm(f)) {
                if !f.is_empty() && !seen.contains(&f) {
                    list.push(json!({ "folder": f, "label": f }));
                    seen.push(f);
                }
            }
            let current = app::with(|a| a.store.setting("qualityFolder")).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            json!({ "projects": list, "current": current })
        })
        .await?,
    ))
}

/// A folder chosen: kept in the project list (when it is not an agent's) and made the current one.
async fn set_folder(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let f2 = f.clone();
    on_ui(move || {
        app::with(|a| {
            let is_agent = a.agents.iter().any(|x| qcore::norm(&x.folder()) == f2);
            let mut extra: Vec<Value> = a.store.setting("qualityFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            if !is_agent && !extra.iter().any(|x| x.as_str() == Some(&f2)) {
                extra.push(json!(f2));
                a.store.set_setting("qualityFolders", &Value::Array(extra));
            }
            a.store.set_setting("qualityFolder", &json!(f2));
        })
    })
    .await?;
    Ok(Json(json!({ "folder": f })))
}

// ---------- dependencies ----------

fn pkg_json(p: &deps::Pkg, i: usize) -> Value {
    json!({
        "index": i, "eco": p.eco.label(), "name": p.name, "current": p.current, "wanted": p.wanted, "latest": p.latest,
        "kind": format!("{:?}", p.kind).to_lowercase(), "direct": p.direct, "dev": p.dev, "compatible": p.compatible_update(), "outdated": p.outdated(),
        "worst": p.worst().map(|s| s.label()),
        "advisories": p.advisories.iter().map(|a| json!({ "id": a.id, "version": a.version, "title": a.title, "severity": a.severity.label(), "url": a.url, "fixed": a.fixed })).collect::<Vec<_>>(),
    })
}

fn report_json(r: &deps::Report) -> Value {
    json!({
        "ecos": r.ecos.iter().map(|e| e.label()).collect::<Vec<_>>(),
        "pkgs": r.pkgs.iter().enumerate().map(|(i, p)| pkg_json(p, i)).collect::<Vec<_>>(),
        "notes": r.notes.iter().map(|n| json!({ "eco": n.eco.label(), "text": n.text, "hint": n.hint, "dep": n.dep, "error": n.error })).collect::<Vec<_>>(),
        "fix": r.ecos.iter().any(|e| deps::audit_fix_cmd(*e).is_some()) && r.pkgs.iter().any(|p| !p.advisories.is_empty()),
    })
}

async fn deps_check(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let ecos = deps::detect(Path::new(&f));
    if ecos.is_empty() {
        return Ok(Json(json!({ "none": "No package manager found in this folder (Cargo.toml, package.json, pyproject.toml / requirements.txt, composer.json, go.mod)." })));
    }
    let id = start_job(move |job| {
        let report = deps::check(Path::new(&f), &job.cancel, |eco| job.progress(json!({ "checking": eco.label() })));
        if job.stopped() {
            return Err("Stopped.".into());
        }
        let out = report_json(&report);
        REPORTS.lock().unwrap().insert(f, report);
        Ok(out)
    });
    Ok(Json(json!({ "job": id, "ecos": ecos.iter().map(|e| e.label()).collect::<Vec<_>>() })))
}

/// An update (one package, all compatible ones, or the audit fix), in the terminal: the commands of deps.rs.
async fn deps_update(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let (title, cmd) = {
        let reports = REPORTS.lock().unwrap();
        let r = reports.get(&f).ok_or_else(|| ApiError::bad("Press Check first."))?;
        if b["all"].as_bool() == Some(true) {
            let cmds: Vec<String> = r.ecos.iter().map(|e| deps::update_all_cmd(*e, &r.pkgs, r.python.as_deref())).filter(|c| !c.is_empty()).collect();
            if cmds.is_empty() {
                return Err(ApiError::bad("Nothing to update."));
            }
            ("Update all compatible".to_string(), cmds.join(" && "))
        } else if b["fix"].as_bool() == Some(true) {
            let cmds: Vec<&str> = r.ecos.iter().filter_map(|e| deps::audit_fix_cmd(*e)).collect();
            if cmds.is_empty() {
                return Err(ApiError::bad("No audit fix for these package managers."));
            }
            ("Audit fix".to_string(), cmds.join(" && "))
        } else {
            let p = r.pkgs.get(b["index"].as_u64().unwrap_or(u64::MAX) as usize).ok_or_else(|| ApiError::bad("No such package (Check again)."))?;
            (format!("Update {}", p.name), deps::update_cmd(p, b["latest"].as_bool().unwrap_or(false), r.python.as_deref()))
        }
    };
    if b["dry"].as_bool() == Some(true) {
        return Ok(Json(json!({ "command": cmd })));
    }
    run_in_term("quality", &title, &f, &cmd, term_env()).map_err(ApiError::bad)?;
    Ok(Json(json!({ "term": "quality", "title": title, "command": cmd })))
}

// ---------- secrets ----------

fn finding_json(x: &secrets::Finding, i: usize) -> Value {
    json!({ "index": i, "rule": x.rule, "title": x.title, "file": x.file, "line": x.line, "masked": x.masked, "fp": x.fp, "commit": x.commit, "source": x.source, "verified": x.verified })
}

async fn secrets_scan(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let history = b["history"].as_bool().unwrap_or(false);
    let ext = b["ext"].as_bool().unwrap_or(false);
    let id = start_job(move |job| {
        let root = PathBuf::from(&f);
        let mut notes: Vec<String> = Vec::new();
        let mut found = secrets::scan_tree(&root, &job.cancel, &|n| job.progress(json!({ "text": format!("Scanning the files... {n} read") })));
        let is_repo = root.join(".git").nx_exists();
        if history && !job.stopped() {
            if is_repo {
                match secrets::scan_history(&root, &job.cancel, &|n| job.progress(json!({ "text": format!("Scanning the history... {n} commits") }))) {
                    Ok(h) => {
                        for x in h {
                            if !found.iter().any(|y| y.fp == x.fp && y.file == x.file) {
                                found.push(x);
                            }
                        }
                    }
                    Err(e) => notes.push(format!("history: {e}")),
                }
            } else {
                notes.push("not a git repository: no history".into());
            }
        }
        if ext && !job.stopped() {
            job.progress(json!({ "text": "Running gitleaks / trufflehog..." }));
            let allow = secrets::Allow::load(&root);
            let mut ran = false;
            for (name, res) in [("gitleaks", secrets::run_gitleaks(&root, history && is_repo)), ("trufflehog", secrets::run_trufflehog(&root, history && is_repo))] {
                match res {
                    None => {}
                    Some(Ok(v)) => {
                        ran = true;
                        secrets::merge_findings(&mut found, v, &allow);
                    }
                    Some(Err(e)) => {
                        ran = true;
                        notes.push(format!("{name}: {e}"));
                    }
                }
            }
            if !ran {
                notes.push("gitleaks and trufflehog are not installed: the built-in scanner ran alone".into());
            }
        }
        found.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        let ignored = secrets::Allow::load(&root).len();
        let out = json!({ "findings": found.iter().enumerate().map(|(i, x)| finding_json(x, i)).collect::<Vec<_>>(), "notes": notes, "ignored": ignored, "stopped": job.stopped() });
        FINDINGS.lock().unwrap().insert(f, found);
        Ok(out)
    });
    Ok(Json(json!({ "job": id })))
}

/// "Not a secret": the finding is added to `.neximus-secrets-ignore`.
async fn secrets_ignore(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let finding = FINDINGS.lock().unwrap().get(&f).and_then(|l| l.get(b["index"].as_u64().unwrap_or(u64::MAX) as usize).cloned()).ok_or_else(|| ApiError::bad("No such finding (Scan again)."))?;
    blocking(move || secrets::add_to_allowlist(Path::new(&f), &finding).map_err(|e| e.to_string())).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn allow_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let text = crate::os::fs::read_to_string(Path::new(&f).join(secrets::IGNORE_FILE)).unwrap_or_default();
    Ok(Json(json!({ "text": text, "file": secrets::IGNORE_FILE })))
}

async fn allow_put(Query(q): Query<HashMap<String, String>>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let text = s(&b, "text");
    blocking(move || crate::os::fs::write(Path::new(&f).join(secrets::IGNORE_FILE), text).map_err(|e| e.to_string())).await?;
    Ok(Json(json!({ "ok": true })))
}

fn hook_json(state: &hook::State) -> Value {
    let (text, can_install, can_remove) = match state {
        hook::State::NoRepo(_) => ("not a git repository", false, false),
        hook::State::None => ("not installed", true, false),
        hook::State::Ours { chained: false } => ("installed: a commit with a secret is stopped", true, true),
        hook::State::Ours { chained: true } => ("installed, then runs the hook that was there before", true, true),
        hook::State::Foreign => ("another tool's hook is there (Install keeps it and runs it after the scan)", true, false),
    };
    json!({ "text": text, "install": can_install, "remove": can_remove, "ours": matches!(state, hook::State::Ours { .. }), "foreign": matches!(state, hook::State::Foreign), "chained": matches!(state, hook::State::Ours { chained: true }) })
}

async fn hook_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    blocking(move || Ok(Json(hook_json(&hook::state(Path::new(&f)))))).await
}

async fn hook_post(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let action = s(&b, "action");
    blocking(move || {
        let repo = Path::new(&f);
        match action.as_str() {
            "install" => {
                let chain = match hook::state(repo) {
                    hook::State::Foreign => true,
                    hook::State::NoRepo(e) => return Err(format!("Not a git repository: {e}")),
                    _ => false,
                };
                hook::install(repo, &hook::app_path(), chain)?;
            }
            "remove" => hook::remove(repo)?,
            _ => return Err("Unknown action.".into()),
        }
        Ok(Json(hook_json(&hook::state(repo))))
    })
    .await
}

// ---------- CI (GitHub Actions through gh) ----------

fn run_json(r: &ci::Run, now: i64) -> Value {
    json!({
        "id": r.id, "number": r.number, "attempt": r.attempt, "title": r.title, "workflow": r.workflow, "branch": r.branch, "event": r.event,
        "status": r.status, "conclusion": r.conclusion, "state": r.state(), "active": r.active(), "created": r.created, "url": r.url,
        "duration": r.duration(now).map(qcore::duration_text),
    })
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

async fn ci_state(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    blocking(move || {
        let state = ci::gh_state();
        let (gh, who) = match &state {
            ci::Gh::Missing => ("missing", String::new()),
            ci::Gh::LoggedOut(w) => ("loggedOut", w.clone()),
            ci::Gh::Ready(w) => ("ready", w.clone()),
        };
        let (wfs, err) = if gh == "ready" {
            match ci::workflows(&f) {
                Ok(w) => (w, String::new()),
                Err(e) => (Vec::new(), e),
            }
        } else {
            (Vec::new(), String::new())
        };
        Ok(Json(json!({
            "gh": gh, "who": who, "error": err, "act": qcore::which("act").is_some(),
            "workflows": wfs.iter().map(|w| json!({ "id": w.id, "name": w.name, "path": w.path, "state": w.state })).collect::<Vec<_>>(),
        })))
    })
    .await
}

async fn ci_runs(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let wf = q.get("workflow").cloned().filter(|w| !w.is_empty());
    let branch = q.get("branch").map(|b| b.trim().to_string()).unwrap_or_default();
    blocking(move || {
        let runs = ci::runs(&f, wf.as_deref(), &branch, 40)?;
        let now = now_secs();
        Ok(Json(json!(runs.iter().map(|r| run_json(r, now)).collect::<Vec<_>>())))
    })
    .await
}

fn id_q(q: &HashMap<String, String>) -> ApiResult<u64> {
    q.get("id").and_then(|i| i.parse().ok()).ok_or_else(|| ApiError::bad("Which run?"))
}

async fn ci_run(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let id = id_q(&q)?;
    blocking(move || {
        let (run, jobs) = ci::run_view(&f, id)?;
        let now = now_secs();
        Ok(Json(json!({
            "run": run_json(&run, now),
            "jobs": jobs.iter().map(|j| json!({
                "id": j.id, "name": j.name, "state": j.state(), "url": j.url, "duration": j.duration(now).map(qcore::duration_text),
                "steps": j.steps.iter().map(|s| json!({ "number": s.number, "name": s.name, "state": if s.status != "completed" || s.conclusion.is_empty() { s.status.clone() } else { s.conclusion.clone() } })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })))
    })
    .await
}

async fn ci_log(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let id = id_q(&q)?;
    let full = q.get("full").is_some_and(|v| v == "1");
    blocking(move || Ok(Json(json!({ "text": ci::logs(&f, id, full)? })))).await
}

async fn ci_action(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let id = b["id"].as_u64().ok_or_else(|| ApiError::bad("Which run?"))?.to_string();
    let args: Vec<String> = match s(&b, "what").as_str() {
        "cancel" => vec!["run".into(), "cancel".into(), id],
        "rerun-failed" => vec!["run".into(), "rerun".into(), id, "--failed".into()],
        "rerun" => vec!["run".into(), "rerun".into(), id],
        _ => return Err(ApiError::bad("Unknown action.")),
    };
    blocking(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        ci::gh(&f, &a).map(|_| Json(json!({ "ok": true })))
    })
    .await
}

fn current_branch(dir: &str) -> String {
    crate::os::process::Command::new("git")
        .envs(crate::agents::git_trust_env())
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// The workflows with a workflow_dispatch trigger (in the files of the folder), with their inputs.
async fn dispatch_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    blocking(move || {
        let wfs = ci::workflows(&f)?;
        let list: Vec<Value> = wfs
            .into_iter()
            .filter(|w| w.state == "active")
            .filter_map(|w| {
                let text = crate::os::fs::read_to_string(Path::new(&f).join(&w.path)).ok()?;
                ci::dispatch_inputs(&text).map(|inputs| {
                    json!({ "id": w.id, "name": w.name, "path": w.path, "inputs": inputs.iter().map(|i| json!({ "name": i.name, "description": i.description, "required": i.required, "default": i.default, "kind": i.kind, "options": i.options })).collect::<Vec<_>>() })
                })
            })
            .collect();
        Ok(Json(json!({ "workflows": list, "branch": current_branch(&f) })))
    })
    .await
}

async fn dispatch_post(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let wf = s(&b, "workflow");
    let git_ref = s(&b, "ref").trim().to_string();
    let values: Vec<(String, String)> = b["values"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect();
    let args = ci::dispatch_args(&wf, &git_ref, &values);
    blocking(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        ci::gh(&f, &a).map(|_| Json(json!({ "ok": true })))
    })
    .await
}

async fn act_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    Ok(Json(json!({ "installed": qcore::which("act").is_some(), "files": ci::workflow_files(Path::new(&f)) })))
}

/// Runs a workflow locally with act, in the terminal.
async fn act_post(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    if qcore::which("act").is_none() {
        return Err(ApiError::bad("act is not installed: it runs GitHub Actions workflows on this machine, in Docker containers."));
    }
    let file = s(&b, "file");
    if !ci::workflow_files(Path::new(&f)).contains(&file) {
        return Err(ApiError::bad("No such workflow file."));
    }
    let event = match s(&b, "event").as_str() {
        e @ ("push" | "pull_request" | "workflow_dispatch" | "schedule") => e.to_string(),
        _ => "push".into(),
    };
    let job = s(&b, "job").trim().to_string();
    let mut cmd = format!("act {event} -W {}", deps::shell_word(&format!(".github/workflows/{file}")));
    if !job.is_empty() {
        cmd.push_str(&format!(" -j {}", deps::shell_word(&job)));
    }
    run_in_term("quality", &format!("act: {file}"), &f, &cmd, term_env()).map_err(ApiError::bad)?;
    Ok(Json(json!({ "term": "quality", "command": cmd })))
}

async fn ci_login(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    run_in_term("quality", "gh auth login", &f, "gh auth login", term_env()).map_err(ApiError::bad)?;
    Ok(Json(json!({ "term": "quality" })))
}

// ---------- lint & test ----------

fn plan_json(p: &lint::Plan) -> Value {
    json!({ "key": p.key, "label": p.label, "kind": p.kind, "command": p.command(), "missing": p.missing.as_ref().map(|m| json!({ "hint": m.0, "dep": m.1 })) })
}

async fn lint_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let f = qf(&q)?;
    let f2 = f.clone();
    let saved = on_ui(move || {
        let id = secrets::fingerprint("lint", &f2);
        app::with(|a| a.store.items(LINT_COLLECTION)).into_iter().find(|d| d["id"].as_str() == Some(&id) || d["folder"].as_str() == Some(&f2))
    })
    .await?;
    let plans = blocking(move || Ok(lint::detect(Path::new(&f)))).await?;
    let off: Vec<String> = on_ui(|| app::with(|a| a.store.setting("qualityLintOff"))).await?.and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default();
    Ok(Json(json!({ "plans": plans.iter().map(plan_json).collect::<Vec<_>>(), "saved": saved, "off": off })))
}

async fn lint_run(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let off: Vec<String> = b["off"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    let off2 = off.clone();
    on_ui(move || app::with(|a| a.store.set_setting("qualityLintOff", &json!(off2)))).await?;
    let f2 = f.clone();
    let plans: Vec<lint::Plan> = blocking(move || Ok(lint::detect(Path::new(&f2)))).await?.into_iter().filter(|p| p.missing.is_none() && !off.iter().any(|k| k == p.key)).collect();
    if plans.is_empty() {
        return Err(ApiError::bad("No tool to run: check one (missing ones have an install hint)."));
    }
    let id = start_job(move |job| {
        let mut runs = Vec::new();
        for p in &plans {
            if job.stopped() {
                break;
            }
            job.progress(json!({ "current": p.label, "runs": runs }));
            runs.push(lint::run_plan(p, Path::new(&f), &job.cancel));
        }
        let done = lint::LintRun { folder: f.clone(), at: crate::term::session::now_ms(), runs };
        let mut doc = serde_json::to_value(&done).unwrap_or_default();
        let key = secrets::fingerprint("lint", &done.folder);
        doc["id"] = json!(key);
        let d2 = doc.clone();
        crate::rt::post(move || app::with(|a| a.store.put(LINT_COLLECTION, &key, &d2)));
        Ok(doc)
    });
    Ok(Json(json!({ "job": id })))
}
