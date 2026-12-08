//! SQL sync over the API (the phone app, the web): the same engine as the desktop's Sync tab (src/sql/sync.rs).
//! Long work is a "work" the client polls at GET /api/sql/work/{id} (state, log, result), like the compares.
//!
//! A sync configuration (`config` below) is the JSON of `SyncCfg`:
//!   { mode: "oneway" | "twoway" | "continuous", source: {conn, db, schema}, target: {conn, db, schema},
//!     tables: [{ source, target, columns: [..], ignore: [..], rename: {src: tgt}, where, targetWhere, updatedAt,
//!                detect: "key" | "updated" }]   (empty: every table of the source),
//!     schema, objects, drops, data, insert, update, delete,     (oneway)
//!     conflict: "source" | "newest" | "ask",                   (twoway)
//!     intervalMin, batch,                                      (continuous)
//!     backup, dryRun, allowDestructive }
//!
//! Endpoints:
//! - POST /api/sql/sync/preview  { config } -> 201 { id }. The work's result: the plan (nothing changed):
//!   { planId, mode, schema: [stmt], schemaItems, tables: [{ source, target, counts: {insert, update, delete,
//!   sourceInsert, sourceUpdate, sourceDelete, same, conflicts, skipped}, createRows, columns, key, toTarget: [diff],
//!   toSource: [diff], conflicts: [{ id, key, source, target, pick, why, columns }], notes, error }], counts, empty,
//!   impact: { changes, deletes, sourceDeletes, drops, destructive, confirmWord }, script, sourceScript }.
//! - POST /api/sql/sync/script   { planId, resolutions } -> { script, sourceScript } (the scripts with the picks).
//! - POST /api/sql/sync/apply    { planId | config, confirm, resolutions, label } -> 201 { id }; 409 { error,
//!   confirmWord } when the plan is destructive and `confirm` is not that word; 410 when the preview is unknown or
//!   was applied already (a preview is applied once: preview again). Without planId the plan is made in the work
//!   (a destructive one then fails with the word in its error). The work's result: { backups: [path],
//!   schemaStatements, targetStatements, sourceStatements, counts, conflictsSkipped, notes, ms, text }.
//!   `resolutions`: [{ id, pick: "source" | "target" | "skip" }] or { id: pick } (two-way "ask" conflicts).
//! - GET  /api/sql/sync/continuous                 -> [{ taskId, name, label, running, busy, intervalMin, lastAt,
//!   lastOk, lastRows, totalRows, runs, errors, lastError, nextAt, startedAt }] (the saved continuous tasks)
//! - POST /api/sql/sync/continuous/{tid}/start     -> that item (the background job of the app starts)
//! - POST /api/sql/sync/continuous/{tid}/stop      -> that item
//! - GET  /api/sql/sync/continuous/{tid}/log       -> { log } (the task's log file, per run)
//! - GET  /api/sql/sync/tasks/{tid}/report         -> what the task's last run found: { at, summary | plan, conflicts }
//! Saved sync tasks are the generic /api/sql/tasks with kind "sync" and the config above; "allowDestructive" is kept
//! only with "confirm" (the typed name) in the body. Schedules: /api/sql/tasks/{tid}/schedule as for the others.
use super::*;
use crate::views::sql::sqlcore::sync::{self as engine, continuous, ApplyOpts, Pick, Plan, SyncCfg};

pub fn routes() -> Router {
    Router::new()
        .route("/api/sql/sync/preview", post(preview))
        .route("/api/sql/sync/script", post(script))
        .route("/api/sql/sync/apply", post(apply))
        .route("/api/sql/sync/continuous", get(continuous_list))
        .route("/api/sql/sync/continuous/{tid}/start", post(continuous_start))
        .route("/api/sql/sync/continuous/{tid}/stop", post(continuous_stop))
        .route("/api/sql/sync/continuous/{tid}/log", get(continuous_log))
        .route("/api/sql/sync/tasks/{tid}/report", get(task_report))
}

/// The plans of the last previews, by their work id (an apply can run exactly what was shown).
fn plans() -> &'static Mutex<Vec<(String, Arc<Plan>)>> {
    static P: OnceLock<Mutex<Vec<(String, Arc<Plan>)>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(Vec::new()))
}

fn keep_plan(id: &str, p: Plan) {
    let mut all = lock(plans());
    all.retain(|(k, _)| k != id);
    all.push((id.to_string(), Arc::new(p)));
    if all.len() > 10 {
        let n = all.len() - 10;
        all.drain(..n);
    }
}

fn plan_of(id: &str) -> Option<Arc<Plan>> {
    lock(plans()).iter().find(|(k, _)| k == id).map(|(_, p)| p.clone())
}

/// A preview is applied once: it leaves the list when its apply starts.
fn take_plan(id: &str) {
    lock(plans()).retain(|(k, _)| k != id);
}

/// `resolutions` as a list of { id, pick } or an object id -> pick.
fn resolutions(v: &J) -> HashMap<String, Pick> {
    let mut out = HashMap::new();
    match v {
        J::Array(a) => {
            for x in a {
                if let (Some(id), Some(p)) = (x["id"].as_str(), x["pick"].as_str().and_then(Pick::parse)) {
                    out.insert(id.to_string(), p);
                }
            }
        }
        J::Object(o) => {
            for (k, x) in o {
                if let Some(p) = x.as_str().and_then(Pick::parse) {
                    out.insert(k.clone(), p);
                }
            }
        }
        _ => {}
    }
    out
}

fn cfg_of(b: &J) -> Result<SyncCfg, Fail> {
    let cfg = SyncCfg::from_json(&b["config"]);
    cfg.check()?;
    record(&cfg.source.conn)?;
    record(&cfg.target.conn)?;
    Ok(cfg)
}

async fn preview(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = cfg_of(&b)?;
        Ok(work_start("sync", &format!("Sync preview: {}", cfg.label()), Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let p = engine::plan(&cfg, &cancel, &mut |m| w.log(m))?;
            let mut out = engine::plan_json(&p, 200);
            let (script, sscript) = engine::plan_script(&p, &HashMap::new())?;
            out["script"] = json!(script);
            out["sourceScript"] = json!(sscript);
            out["planId"] = json!(w.id);
            keep_plan(&w.id, p);
            Ok(out)
        }))
    })
    .await?;
    started(id)
}

async fn script(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let p = plan_of(&s(&b, "planId")).ok_or_else(|| Fail::new(410, "That preview is no longer known: preview again."))?;
        let (script, sscript) = engine::plan_script(&p, &resolutions(&b["resolutions"]))?;
        Ok(json!({ "script": script, "sourceScript": sscript }))
    })
    .await?;
    ok(v)
}

async fn apply(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let opts = ApplyOpts { confirm: s(&b, "confirm"), resolutions: resolutions(&b["resolutions"]), label: s(&b, "label"), ..Default::default() };
        let pid = s(&b, "planId");
        let planned = if pid.is_empty() { None } else { Some(plan_of(&pid).ok_or_else(|| Fail::new(410, "That preview is no longer known: preview again."))?) };
        let cfg = match &planned {
            Some(p) => p.cfg.clone().ok_or_else(|| Fail::bad("The preview has no configuration."))?,
            None => cfg_of(&b)?,
        };
        if let Some(p) = &planned {
            // the typed confirmation is checked before anything starts
            if let Err(e) = engine::check_confirm(&cfg, &p.impact(), &opts) {
                return Err(Fail(StatusCode::CONFLICT, json!({ "error": e.message, "confirmWord": e.detail })));
            }
        }
        if planned.is_some() {
            take_plan(&pid);
        }
        Ok(work_start("sync", &format!("Sync: {}", cfg.label()), Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let p = match planned {
                Some(p) => (*p).clone(),
                None => engine::plan(&cfg, &cancel, &mut |m| w.log(m))?,
            };
            let s = engine::apply(&p, &opts, &cancel, &mut |m| w.log(m))?;
            Ok(s.to_json())
        }))
    })
    .await?;
    started(id)
}

async fn continuous_list() -> Out {
    fresh(blocking(|| Ok(J::Array(continuous::list().iter().map(|i| i.to_json()).collect()))).await?)
}

async fn continuous_start(Path(tid): Path<String>) -> Out {
    let v = blocking(move || {
        continuous::start(&tid)?;
        Ok(continuous::info(&tid).map(|i| i.to_json()).unwrap_or(J::Null))
    })
    .await?;
    ok(v)
}

async fn continuous_stop(Path(tid): Path<String>) -> Out {
    let v = blocking(move || {
        continuous::stop(&tid);
        Ok(continuous::info(&tid).map(|i| i.to_json()).unwrap_or(J::Null))
    })
    .await?;
    ok(v)
}

async fn continuous_log(Path(tid): Path<String>) -> Out {
    let v = blocking(move || Ok(continuous::log_tail(&tid))).await?;
    fresh(json!({ "log": v }))
}

async fn task_report(Path(tid): Path<String>) -> Out {
    let v = blocking(move || Ok(engine::last_report(&tid).unwrap_or(J::Null))).await?;
    fresh(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_sync_api_resolutions() {
        let a = resolutions(&json!([{ "id": "t|1", "pick": "target" }, { "id": "t|2", "pick": "nope" }]));
        assert_eq!(a.len(), 1);
        assert_eq!(a["t|1"], Pick::Target);
        let o = resolutions(&json!({ "t|1": "skip", "t|3": "source" }));
        assert_eq!((o["t|1"], o["t|3"]), (Pick::Skip, Pick::Source));
    }
}
