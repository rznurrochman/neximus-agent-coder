//! What the desktop app has that the Electron pages lacked, for the web version: Search agent history and the
//! Recordings (src/history.rs), Review changes (hunk by hunk, src/views/review.rs), Parallel agents in git worktrees
//! and Merge back, Plugins (src/plugins.rs), and the shell tabs of an agent (the same list as the agent window of
//! the desktop app, src/views/workspace.rs) with their terminal `/ws/shell?id=<key>`.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::require_agent;
use crate::app;
use crate::server::{on_ui, ApiError, ApiResult};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub fn routes() -> Router {
    Router::new()
        .route("/api/history/search", get(history_search))
        .route("/api/history/recordings", get(recordings))
        .route("/api/history/recordings/bulk", post(recordings_bulk))
        .route("/api/history/recordings/{agent}/{rec}", get(recording).delete(delete_recording))
        .route("/api/agents/{id}/review", get(review))
        .route("/api/agents/{id}/review/apply", post(review_apply))
        .route("/api/agents/{id}/review/commit", post(review_commit))
        .route("/api/agents/{id}/parallel", post(parallel))
        .route("/api/agents/{id}/merge-back", post(merge_back))
        .route("/api/plugins", get(plugins))
        .route("/api/plugins/example", post(plugin_example))
        .route("/api/plugins/{index}/run", post(plugin_run))
        .route("/api/agents/{id}/shells", get(shells).post(shell_open))
        .route("/api/agents/{id}/shells/{key}", put(shell_rename).delete(shell_close))
        .route("/ws/shell", get(shell_socket))
}

type Q = Query<HashMap<String, String>>;

/// Runs blocking work (files, git, plugin commands) off the server's threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped unexpectedly.".into()))
}

fn agent_names() -> HashMap<String, String> {
    app::with(|x| x.agents.iter().map(|a| (a.id(), a.name())).collect())
}

/// The agents that run now (their newest recording is being written).
fn live_agents() -> std::collections::HashSet<String> {
    app::with(|x| x.agents.iter().map(|a| a.id()).filter(|id| x.manager.is_live(id)).collect())
}

/// The recordings being written now ("<agent>/<ms>"), never deleted.
async fn busy_recordings() -> ApiResult<std::collections::HashSet<String>> {
    let live = on_ui(live_agents).await?;
    blocking(move || crate::history::live_ids(&crate::history::recordings(None), |id| live.contains(id))).await
}

// ---------- Search agent history, Recordings ----------

/// `?q=` the text, `agent=` one agent (else all), `limit=` (at most 500): the lines of the recorded sessions that
/// contain it, newest sessions first, each with the moment it appeared (`at`, seconds into the recording).
async fn history_search(Query(q): Q) -> ApiResult<Json<Value>> {
    let query = q.get("q").cloned().unwrap_or_default();
    let agent = q.get("agent").cloned().filter(|a| !a.is_empty());
    let limit = q.get("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(200).clamp(1, 500);
    let names = on_ui(agent_names).await?;
    let hits = blocking(move || crate::history::search(&query, agent.as_deref(), limit)).await?;
    Ok(Json(Value::Array(
        hits.into_iter()
            .map(|h| {
                json!({
                    "agentId": h.agent_id, "agentName": names.get(&h.agent_id).cloned().unwrap_or_else(|| "(deleted agent)".into()),
                    "recording": h.started_ms.to_string(), "startedAt": h.started_ms, "at": h.at, "line": h.line,
                })
            })
            .collect(),
    )))
}

/// `?agent=` one agent's recordings (else all), newest first.
async fn recordings(Query(q): Q) -> ApiResult<Json<Value>> {
    let agent = q.get("agent").cloned().filter(|a| !a.is_empty());
    let (names, live) = on_ui(|| (agent_names(), live_agents())).await?;
    let list = blocking(move || crate::history::recordings(agent.as_deref())).await?;
    let busy = crate::history::live_ids(&list, |id| live.contains(id));
    Ok(Json(Value::Array(
        list.into_iter()
            .map(|r| {
                // (`live`: its agent runs and this session is being recorded now: it cannot be deleted)
                json!({
                    "agentId": r.agent_id, "agentName": names.get(&r.agent_id).cloned().unwrap_or_else(|| "(deleted agent)".into()),
                    "id": r.started_ms.to_string(), "startedAt": r.started_ms, "size": r.size, "live": busy.contains(&r.id()),
                })
            })
            .collect(),
    )))
}

/// Deletes one recording (not the one its running agent writes now). `{freed}`: its bytes.
async fn delete_recording(Path((agent, rec)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let busy = busy_recordings().await?;
    let id = format!("{agent}/{rec}");
    let freed = blocking(move || crate::history::delete_recording(&id, &busy)).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "freed": freed })))
}

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
const BULK_MAX: usize = 500;

/// `POST /api/history/recordings/bulk {action: "delete", ids: ["<agent>/<ms>"]}` -> `{results: [{id, ok, error,
/// detail}]}`: each id through the same checks as `DELETE /api/history/recordings/{agent}/{rec}`, one after the other.
async fn recordings_bulk(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let b = body.map(|Json(v)| v).unwrap_or(Value::Null);
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(ApiError::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    if b["action"].as_str() != Some("delete") {
        return Err(ApiError::bad(format!("Unknown action \"{}\".", b["action"].as_str().unwrap_or(""))));
    }
    let busy = busy_recordings().await?;
    let results = blocking(move || {
        ids.iter()
            .map(|id| match crate::history::delete_recording(id, &busy) {
                Ok(freed) => json!({ "id": id, "ok": true, "detail": format!("{} KB freed", freed.div_ceil(1024)) }),
                Err(e) => json!({ "id": id, "ok": false, "error": e }),
            })
            .collect::<Vec<_>>()
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

/// The biggest recording sent to the page whole (a replay in the browser holds it in memory).
const MAX_RECORDING: u64 = 64 * 1024 * 1024;

/// One recording for the replay: its terminal size and its output events `[seconds, text]`.
async fn recording(Path((agent, rec)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    // (names as history.rs makes them: the agent's id with / \ . replaced, the start in ms)
    let path = crate::history::recording_path(&agent, &rec).map_err(ApiError::bad)?;
    let r = blocking(move || -> ApiResult<Value> {
        let size = crate::os::fs::metadata(&path).map_err(|_| ApiError::not_found("No such recording."))?.len();
        if size > MAX_RECORDING {
            return Err(ApiError::bad(format!("This recording is too big to replay in the browser ({} MB).", size / 1024 / 1024)));
        }
        let text = crate::os::fs::read_to_string(&path).map_err(|e| ApiError::bad(e.to_string()))?;
        let header: Value = text.lines().next().and_then(|l| serde_json::from_str(l).ok()).unwrap_or_default();
        let events: Vec<Value> = crate::history::events(&path).into_iter().map(|(t, s)| json!([t, s])).collect();
        Ok(json!({
            "cols": header["width"].as_u64().unwrap_or(120), "rows": header["height"].as_u64().unwrap_or(32),
            "title": header["title"], "startedAt": rec.parse::<i64>().unwrap_or(0), "events": events,
        }))
    })
    .await??;
    Ok(Json(r))
}

// ---------- Review changes ----------

/// The top of the git repository the agent's folder is in (git apply must run there: from a sub-folder it skips
/// the files outside it and still reports success).
fn repo_top(folder: &str) -> Result<String, ApiError> {
    crate::views::git::git(folder, &["rev-parse", "--show-toplevel"])
        .map(|t| t.trim().to_string())
        .ok()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ApiError::bad("This agent's folder is not in a git repository."))
}

async fn agent_of(id: String) -> ApiResult<crate::agents::Agent> {
    on_ui(move || require_agent(&id)).await?
}

/// The unstaged changes of the agent's repository, hunk by hunk (each a patch `git apply` takes).
async fn review(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let agent = agent_of(id).await?;
    let r = blocking(move || -> ApiResult<Value> {
        let top = repo_top(&agent.folder())?;
        let diff = crate::views::git::git(&top, &["diff", "--no-color", "--no-ext-diff", "-U3"]).map_err(ApiError::bad)?;
        let staged = crate::views::git::git(&top, &["diff", "--cached", "--name-only"]).map(|s| s.lines().filter(|l| !l.is_empty()).count()).unwrap_or(0);
        let hunks: Vec<Value> = crate::views::review::parse_hunks(&diff)
            .into_iter()
            .map(|h| json!({ "file": h.file, "header": h.header, "body": h.body, "patch": h.patch }))
            .collect();
        Ok(json!({ "top": top, "hunks": hunks, "stagedFiles": staged }))
    })
    .await??;
    Ok(Json(r))
}

/// `{ patch, action: "accept" | "reject" }`: accept stages the hunk, reject undoes it in the working tree.
async fn review_apply(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let patch = body["patch"].as_str().unwrap_or("").to_string();
    let action = body["action"].as_str().unwrap_or("").to_string();
    if !patch.starts_with("diff --git ") {
        return Err(ApiError::bad("That is not a hunk of this review."));
    }
    let args: &'static [&'static str] = match action.as_str() {
        "accept" => &["--cached"],
        "reject" => &["-R"],
        _ => return Err(ApiError::bad("action: accept or reject")),
    };
    let agent = agent_of(id).await?;
    blocking(move || -> ApiResult<()> {
        let top = repo_top(&agent.folder())?;
        crate::views::review::apply(&top, &patch, args).map_err(|e| ApiError(StatusCode::CONFLICT, if e.is_empty() { "git apply failed.".into() } else { e }))
    })
    .await??;
    Ok(Json(json!({ "ok": true })))
}

/// `{ message }`: commits what is staged (the accepted hunks).
async fn review_commit(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let message = body["message"].as_str().unwrap_or("").trim().to_string();
    if message.is_empty() {
        return Err(ApiError::bad("Write a commit message."));
    }
    let agent = agent_of(id).await?;
    let out = blocking(move || -> ApiResult<String> {
        let top = repo_top(&agent.folder())?;
        let staged = crate::views::git::git(&top, &["diff", "--cached", "--name-only"]).unwrap_or_default();
        if staged.trim().is_empty() {
            return Err(ApiError::bad("Nothing is accepted (staged) yet: accept at least one hunk first."));
        }
        crate::views::git::git(&top, &["commit", "-m", &message]).map_err(ApiError::bad)
    })
    .await??;
    Ok(Json(json!({ "ok": true, "output": out.trim() })))
}

// ---------- Parallel agent, Merge back ----------

/// `{ branch }`: a new branch and git worktree of the agent's repository (beside it, <repo>-worktrees/<branch>),
/// and a new agent with the same CLI and settings working there. 201 with the new agent.
async fn parallel(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Response> {
    let branch = body["branch"].as_str().unwrap_or("").trim().replace(' ', "-");
    if branch.is_empty() || branch.starts_with('-') || branch.contains("..") || branch.chars().any(|c| c.is_control() || "~^:?*[\\".contains(c)) {
        return Err(ApiError::bad("Give the new branch a valid name, e.g. agent/task-1."));
    }
    let agent = agent_of(id.clone()).await?;
    let folder = agent.folder();
    let (top, dir) = {
        let (folder, branch) = (folder.clone(), branch.clone());
        blocking(move || -> ApiResult<(String, std::path::PathBuf)> {
            let top = repo_top(&folder)?;
            let dir = crate::views::review::add_worktree(&top, &branch).map_err(ApiError::bad)?;
            Ok((top, dir))
        })
        .await??
    };
    let view = on_ui(move || {
        // the same CLI and settings, in the worktree (in the sub-folder of the repository the agent was in)
        let sub = std::path::Path::new(&folder).strip_prefix(&top).map(|p| p.to_path_buf()).unwrap_or_default();
        let mut data = agent.0.clone();
        data["id"] = json!(crate::agents::uuid());
        data["name"] = json!(format!("{} · {branch}", agent.name()));
        data["folder"] = json!(dir.join(sub).to_string_lossy());
        data["worktreeOf"] = json!(id);
        data["branch"] = json!(branch);
        data["autoStart"] = json!(false);
        data["createdAt"] = json!(crate::agents::chrono_now());
        let new_id = data["id"].as_str().unwrap_or("").to_string();
        app::with(|a| {
            a.store.put("agents", &new_id, &data);
            a.reload_agents();
        });
        crate::views::workspace::render_list();
        crate::server::api::agent_view(&crate::agents::Agent(data))
    })
    .await?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// Merges a parallel agent's branch into the branch its parent agent is on, removes the worktree, the branch and
/// the agent. 409 while the worktree has uncommitted changes; a merge that stops leaves everything as it was.
async fn merge_back(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (agent, parent) = on_ui({
        let id = id.clone();
        move || -> ApiResult<_> {
            let agent = require_agent(&id)?;
            let parent = agent.0["worktreeOf"].as_str().and_then(|p| app::with(|a| a.agent(p)));
            Ok((agent, parent))
        }
    })
    .await??;
    let Some(parent) = parent else {
        return Err(ApiError::bad("This agent is not a parallel agent (no worktree), or the agent it was made from is gone."));
    };
    let branch = agent.0["branch"].as_str().unwrap_or("").to_string();
    if branch.is_empty() {
        return Err(ApiError::bad("This agent has no branch to merge."));
    }
    let (folder, parent_folder) = (agent.folder(), parent.folder());
    let (top, wt) = blocking(move || -> ApiResult<(String, String)> {
        if let Ok(s) = crate::views::git::git(&folder, &["status", "--porcelain"]) {
            if !s.trim().is_empty() {
                return Err(ApiError(StatusCode::CONFLICT, "The worktree has uncommitted changes: review and commit them first.".into()));
            }
        }
        let top = repo_top(&parent_folder).unwrap_or(parent_folder);
        let wt = repo_top(&folder).unwrap_or(folder);
        Ok((top, wt))
    })
    .await??;
    // the CLI and the shells leave the worktree before it is removed (they run inside the folder being deleted)
    on_ui({
        let id = id.clone();
        move || {
            app::with(|a| a.manager.stop(&id));
            crate::views::workspace::stop_shells(&id);
        }
    })
    .await?;
    for _ in 0..50 {
        let id = id.clone();
        if !on_ui(move || app::with(|a| a.manager.is_live(&id))).await? {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let b = branch.clone();
    let parent_name = parent.name();
    blocking(move || crate::views::review::merge_worktree(&top, &wt, &b)).await?.map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e}\nResolve it in {parent_name}.")))?;
    on_ui(move || {
        app::with(|a| {
            a.store.delete("agents", &id);
            a.reload_agents();
        });
        crate::views::workspace::render_list();
    })
    .await?;
    Ok(Json(json!({ "ok": true, "branch": branch, "parentId": parent.id(), "parentName": parent.name() })))
}

// ---------- Plugins ----------

/// The plugins folder and the actions of the plugins in it (`index` is what /run takes).
async fn plugins() -> ApiResult<Json<Value>> {
    let actions = blocking(crate::plugins::actions).await?;
    let list: Vec<Value> = actions
        .iter()
        .enumerate()
        .map(|(i, a)| json!({ "index": i, "key": a.key(), "plugin": a.plugin, "label": a.label, "command": a.command, "scope": if a.agent_scope { "agent" } else { "global" }, "terminal": a.terminal }))
        .collect();
    Ok(Json(json!({ "dir": crate::plugins::dir().to_string_lossy(), "actions": list })))
}

/// Adds the example plugin of the desktop app's plugins dialog.
async fn plugin_example() -> ApiResult<Json<Value>> {
    blocking(|| -> ApiResult<()> {
        let d = crate::plugins::dir().join("example");
        crate::os::fs::create_dir_all(&d).map_err(|e| ApiError::bad(e.to_string()))?;
        let manifest = json!({
            "name": "Example",
            "actions": [
                {"label": "Disk usage of the agent folder", "command": "du -sh . | cut -f1", "scope": "agent"},
                {"label": "Git log (last 20)", "command": "git log --oneline -20", "scope": "agent", "terminal": true}
            ],
            "events": {"agent.waiting": "command -v notify-send >/dev/null && notify-send \"$NEXIMUS_AGENT_NAME\" \"waits for you (example plugin)\" || true"}
        });
        crate::os::fs::write(d.join("plugin.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default()).map_err(|e| ApiError::bad(e.to_string()))
    })
    .await??;
    plugins().await
}

/// The terminals of plugin actions with "terminal": true, by key ("plugin:<8 hex>"), shown through /ws/shell.
static PLUGIN_TERMS: Mutex<Vec<(String, Arc<crate::term::Session>)>> = Mutex::new(Vec::new());

/// `{ agentId? }`: runs a plugin action (in the agent's folder for an agent action). An action of a terminal
/// answers `{ terminal: key }` at once (the page shows it with /ws/shell?id=key); any other runs to its end and
/// answers `{ ok, message }` with the last line of its output (what the desktop app shows in a toast).
async fn plugin_run(Path(index): Path<usize>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let agent_id = body.and_then(|b| b.0["agentId"].as_str().map(String::from)).filter(|s| !s.is_empty());
    let action = blocking(move || crate::plugins::actions().into_iter().nth(index)).await?.ok_or_else(|| ApiError::not_found("No such plugin action (the plugins changed: reload the list)."))?;
    let key = action.key();
    let agent = on_ui(move || -> ApiResult<Option<crate::agents::Agent>> {
        // for "Last used" in the desktop app's plugins dialog
        crate::views::sort::touch_setting(crate::views::plugins::SORT_KEY, &key);
        agent_id.map(|id| require_agent(&id)).transpose()
    })
    .await??;
    if action.agent_scope && agent.is_none() {
        return Err(ApiError::bad("This action runs for an agent: open the agent first."));
    }
    let cwd = agent.as_ref().map(|a| std::path::PathBuf::from(a.folder())).unwrap_or(action.dir.clone());
    let mut env = vec![("NEXIMUS_DATA_DIR".to_string(), crate::store::data_dir().to_string_lossy().into_owned())];
    if let Some(a) = &agent {
        env.push(("NEXIMUS_AGENT_ID".into(), a.id()));
        env.push(("NEXIMUS_AGENT_NAME".into(), a.name()));
        env.push(("NEXIMUS_AGENT_FOLDER".into(), a.folder()));
        env.push(("NEXIMUS_AGENT_TYPE".into(), a.kind()));
    }
    let label = action.label.clone();
    if action.terminal {
        // as the desktop app's terminal window of a plugin: the user's login shell, then a "done" line
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let status = if shell.ends_with("fish") { "$status" } else { "$?" };
        let launch = crate::term::Launch {
            program: shell,
            args: vec!["-l".into(), "-c".into(), format!("{}\nprintf '\\n\\033[90m[neximus] done, exit %s\\033[0m\\n' {status}", action.command)],
            cwd: cwd.to_string_lossy().into_owned(),
            env,
            banner: String::new(),
        };
        let session = crate::term::Session::spawn(launch, 110, 30).map_err(ApiError::bad)?;
        let key = format!("plugin:{}", &crate::agents::uuid()[..8]);
        let mut terms = PLUGIN_TERMS.lock();
        // the finished ones beyond the last few are forgotten
        while terms.len() >= 8 {
            match terms.iter().position(|(_, s)| !s.is_live()) {
                Some(i) => drop(terms.remove(i)),
                None => break,
            }
        }
        terms.push((key.clone(), session));
        return Ok(Json(json!({ "terminal": key, "label": label })));
    }
    let command = action.command.clone();
    let out = blocking(move || crate::os::process::Command::new("sh").arg("-c").arg(&command).current_dir(&cwd).envs(env).output()).await?;
    Ok(Json(match out {
        Ok(o) if o.status.success() => {
            let t = String::from_utf8_lossy(&o.stdout).trim().lines().last().unwrap_or("").to_string();
            json!({ "ok": true, "message": format!("{label}: {}", if t.is_empty() { "done".into() } else { t }), "output": String::from_utf8_lossy(&o.stdout) })
        }
        Ok(o) => json!({ "ok": false, "message": format!("{label} failed: {}", String::from_utf8_lossy(&o.stderr).trim().lines().last().unwrap_or("")), "output": String::from_utf8_lossy(&o.stderr) }),
        Err(e) => json!({ "ok": false, "message": format!("{label}: {e}") }),
    }))
}

// ---------- shell tabs of an agent ----------

fn shell_list(id: &str) -> Value {
    Value::Array(
        crate::views::workspace::shell_tabs(id)
            .into_iter()
            .map(|(key, title, s)| json!({ "id": key, "title": title, "live": s.is_live(), "command": s.command }))
            .collect(),
    )
}

async fn shells(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_agent(&id)?;
        Ok(shell_list(&id))
    })
    .await?
    .map(Json)
}

/// `{ dir? }` (relative to the agent's folder): a new shell tab there. 201 `{ id, title, tabs }`.
async fn shell_open(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let rel = body.and_then(|b| b.0["dir"].as_str().map(String::from)).unwrap_or_default();
    let agent = agent_of(id.clone()).await?;
    // the folder must be inside the agent's folder (symbolic links resolved)
    let dir = blocking(move || -> ApiResult<String> {
        let root = crate::os::fs::canonicalize(agent.folder()).map_err(|_| ApiError::bad(format!("Folder does not exist: {}", agent.folder())))?;
        let rel = rel.trim_start_matches('/');
        if rel.is_empty() {
            return Ok(String::new());
        }
        let abs = crate::os::fs::canonicalize(root.join(rel)).map_err(|_| ApiError::bad(format!("{rel} does not exist.")))?;
        if !abs.starts_with(&root) || !abs.nx_is_dir() {
            return Err(ApiError::bad(format!("{rel} is not a folder of this agent.")));
        }
        Ok(abs.to_string_lossy().into_owned())
    })
    .await??;
    let r = on_ui(move || -> ApiResult<Value> {
        let (key, title) = crate::views::workspace::add_shell(&id, &dir).map_err(ApiError::bad)?;
        Ok(json!({ "id": key, "title": title, "tabs": shell_list(&id) }))
    })
    .await??;
    Ok((StatusCode::CREATED, Json(r)).into_response())
}

/// `{ title }`: renames a shell tab.
async fn shell_rename(Path((id, key)): Path<(String, String)>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let title = body["title"].as_str().unwrap_or("").trim().chars().take(60).collect::<String>();
    if title.is_empty() {
        return Err(ApiError::bad("Give the terminal a name."));
    }
    on_ui(move || -> ApiResult<Value> {
        if !crate::views::workspace::rename_shell_tab(&id, &key, &title) {
            return Err(ApiError::not_found("Terminal not found."));
        }
        Ok(shell_list(&id))
    })
    .await?
    .map(Json)
}

/// Closes a shell tab: its shell ends.
async fn shell_close(Path((id, key)): Path<(String, String)>) -> ApiResult<StatusCode> {
    on_ui(move || {
        if crate::views::workspace::close_shell_tab(&id, &key) {
            Ok(StatusCode::NO_CONTENT)
        } else {
            Err(ApiError::not_found("Terminal not found."))
        }
    })
    .await?
}

/// The terminal of a shell tab (`shell:<agent>:<hex>`) or of a plugin action (`plugin:<hex>`).
async fn shell_socket(ws: WebSocketUpgrade, Query(q): Q) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = if id.starts_with("plugin:") {
            PLUGIN_TERMS.lock().iter().find(|(k, _)| *k == id).map(|(_, s)| s.clone())
        } else {
            on_ui(move || crate::views::workspace::shell_session(&id)).await.ok().flatten()
        };
        crate::server::ws::terminal(socket, session).await;
    })
}
