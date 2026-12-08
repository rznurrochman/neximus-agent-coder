//! Whole-database migration over the API (the phone app, the web): the engine of the desktop's Migration tab
//! (src/sql/migration). Long work is a "work" the client polls at GET /api/sql/work/{id} (state, progress, status,
//! log, result) and stops with POST /api/sql/work/{id}/cancel.
//!
//! A migration configuration (`config` below) is the JSON of `MigrationCfg`:
//!   { source: {conn, db, schema}, target: {conn, db, schema}, newDatabase: bool,
//!     tables: [ "name" | { source, target, columns: [{ source, sourceType, target, type, include }] } ]
//!             (empty: every table of the source; columns empty: the mapped types),
//!     objects: { data, indexes, foreignKeys, checks, views, routines, triggers, sequences } (all true by default),
//!     skip: ["view:v_x", "index:orders.by_customer", "trigger:trg", ...], batch: 1000,
//!     backup: true (back up a non-empty target first), replaceExisting: false, verify: true,
//!     catchup: [{ table, column }] (column "" = by key), taskAction: "migrate" | "catchup" | "verify" }
//!
//! Endpoints:
//! - POST /api/sql/migration/target   { config } -> { exists, empty, tables: [name], objects: n, canCreate: bool }
//! - POST /api/sql/migration/plan     { config } -> 201 { id }. Result: the plan: { from, to, fromLabel, toLabel,
//!   targetExists, targetEmpty, targetTables, conflicts, tables: [{ source, target, rows, exists, notes, key,
//!   timeColumns, columns: [{ source, sourceType, target, type, include, note }] }], items: [item], summary, notes }
//! - POST /api/sql/migration/run      { config, dryRun: bool } -> 201 { id }. Result: the report (below).
//!   While it runs, the work's `result` already holds { tables: [{ source, target, rows, total, ok }], items: [item] }.
//! - POST /api/sql/migration/verify   { source, target, tables: ["t" | {source, target}], samples } -> 201 { id }.
//!   Result: { tables: [check], equal: bool }. A check: { table, targetTable, sourceRows, targetRows, sourceSum,
//!   targetSum, equal, different, onlySource, onlyTarget, samples: ["id=5 differs"], keyed, notes, error, line }
//! - POST /api/sql/migration/lag      { config } -> { tables: [lag], total } (no copy). A lag: { table, target, mode
//!   ("key" | column), copied, lag, mark, error }
//! - POST /api/sql/migration/catchup  { config, untilLag: 0, rounds: 1, pauseSec: 5 } -> 201 { id }. Result:
//!   { tables: [lag], total }; while it runs `result` holds the lag of the last run.
//! - POST /api/sql/migration/cutover  { config, readOnlySource: bool } -> 201 { id }. Result: { lag, verify,
//!   readOnly (what was made read-only), undo (the statement that undoes it), ready, message }
//! - GET  /api/sql/migration/runs                 -> [{ id, dry, ok, error, started, ended, sourceLabel,
//!   targetLabel, from, to, summary, summaryLine, rolledBack, canRollback }] (newest first)
//! - GET  /api/sql/migration/runs/{rid}           -> the report: { id, dry, ok, error, started, ended, source,
//!   target, sourceLabel, targetLabel, from, to, dryPlace, tables, items: [item], summary, summaryLine,
//!   verify: [check], notes, journal: { container, backup, replaced, created: [{kind, name, table, drop}],
//!   rolledBack }, cfg, canRollback }
//! - GET  /api/sql/migration/runs/{rid}/export    -> text/plain download: the objects not converted / failed with
//!   their original DDL (.sql)
//! - POST /api/sql/migration/runs/{rid}/rollback  { useBackup: bool } -> 201 { id }. Result: the report.
//! - DELETE /api/sql/migration/runs/{rid}         -> 204 (the report and its backup file)
//!
//! An item: { kind (table | index | foreign key | check | view | procedure | function | trigger | sequence |
//! identity), name, table, status (pending | created | notes | not_converted | failed | skipped), statusLabel,
//! sql: [statement], original, notes: [text], error, rows }.
//! Saved migration tasks are the generic /api/sql/tasks with kind "migration" and the config above (taskAction
//! says what a run does); schedules: /api/sql/tasks/{tid}/schedule as for the other kinds.
use super::*;
use crate::views::sql::sqlcore::migration::{self as engine, catchup, plan, run, verify, MigrationCfg};

pub fn routes() -> Router {
    Router::new()
        .route("/api/sql/migration/target", post(target))
        .route("/api/sql/migration/plan", post(plan_start))
        .route("/api/sql/migration/run", post(run_start))
        .route("/api/sql/migration/verify", post(verify_start))
        .route("/api/sql/migration/lag", post(lag))
        .route("/api/sql/migration/catchup", post(catchup_start))
        .route("/api/sql/migration/cutover", post(cutover_start))
        .route("/api/sql/migration/runs", get(runs))
        .route("/api/sql/migration/runs/{rid}", get(run_get).delete(run_delete))
        .route("/api/sql/migration/runs/{rid}/export", get(run_export))
        .route("/api/sql/migration/runs/{rid}/rollback", post(run_rollback))
}

fn cfg_of(b: &J) -> Result<MigrationCfg, Fail> {
    let c = if b["config"].is_object() { &b["config"] } else { b };
    let cfg = MigrationCfg::from_json(c);
    if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
        return Err(Fail::bad("Pick the source and the target connection."));
    }
    Ok(cfg)
}

fn title(cfg: &MigrationCfg, what: &str) -> String {
    format!("{what} {} → {}", engine::place_label(&cfg.source), engine::place_label(&cfg.target))
}

/// Progress and log of a running migration go to its work.
fn report_ev(w: &WorkCtx, e: run::MEv) {
    match e {
        run::MEv::Log(s) => w.log(&s),
        run::MEv::Phase(s, p) => w.progress(Some(p as f64), &s),
        _ => {}
    }
}

async fn target(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let cfg = cfg_of(&b)?;
        let live = manager::live(&cfg.target.conn)?;
        let (exists, tables, objects) = plan::target_state(&cfg, live.kind)?;
        let d = live.dialect();
        let can_create = d.create_database_sql("x").is_some() || d.create_schema_sql("x").is_some();
        Ok(json!({ "exists": exists, "empty": tables.is_empty() && objects == 0, "tables": tables, "objects": objects, "canCreate": can_create, "readOnly": live.read_only() }))
    })
    .await?;
    fresh(v)
}

async fn plan_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = cfg_of(&b)?;
        manager::live(&cfg.source.conn)?;
        manager::live(&cfg.target.conn)?;
        let t = title(&cfg, "Migration plan");
        Ok(work_start("migration-plan", &t, Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let p = plan::plan(&cfg, &cancel, &mut |s| w.progress(None, s))?;
            Ok(p.to_json())
        }))
    })
    .await?;
    started(id)
}

async fn run_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = cfg_of(&b)?;
        let dry = flag(&b, "dryRun", false);
        manager::live(&cfg.source.conn)?;
        if !dry {
            manager::ensure_writable(&cfg.target.conn, "Migrating into it")?;
        }
        let t = title(&cfg, if dry { "Dry run of a migration" } else { "Migration" });
        Ok(work_start("migration", &t, Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let mut tables: Vec<J> = Vec::new();
            let mut items: Vec<J> = Vec::new();
            let rep = run::migrate(&cfg, dry, &cancel, &mut |e| {
                match &e {
                    run::MEv::Table { index, rows, total, .. } => {
                        while tables.len() <= *index {
                            tables.push(json!({ "rows": 0 }));
                        }
                        tables[*index]["rows"] = json!(rows);
                        tables[*index]["total"] = json!(total);
                    }
                    run::MEv::TableDone { index, ok } => {
                        while tables.len() <= *index {
                            tables.push(json!({ "rows": 0 }));
                        }
                        tables[*index]["ok"] = json!(ok);
                    }
                    run::MEv::Item(it) => items.push(it.to_json()),
                    _ => {}
                }
                if matches!(e, run::MEv::Table { .. } | run::MEv::TableDone { .. } | run::MEv::Item(_)) {
                    let live = json!({ "tables": tables, "items": items });
                    w.with(|x| x.result = live);
                }
                report_ev(w, e);
            })?;
            if !rep.ok {
                // the report is kept: the client reads it at /api/sql/migration/runs/{id}
                w.log(&format!("Report: /api/sql/migration/runs/{}", rep.id));
                return Err(SqlError::bad(rep.error.clone().unwrap_or_else(|| "Some objects failed: see the report.".into())));
            }
            Ok(rep.to_json())
        }))
    })
    .await?;
    started(id)
}

async fn verify_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let vcfg = verify::VerifyCfg::from_json(if b["config"].is_object() { &b["config"] } else { &b });
        if vcfg.source.conn.is_empty() || vcfg.target.conn.is_empty() {
            return Err(Fail::bad("Pick the source and the target connection."));
        }
        manager::live(&vcfg.source.conn)?;
        manager::live(&vcfg.target.conn)?;
        let t = format!("Verify {} → {}", engine::place_label(&vcfg.source), engine::place_label(&vcfg.target));
        Ok(work_start("migration-verify", &t, Some(vcfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let checks = verify::verify(&vcfg, &cancel, &mut |s| w.progress(None, s))?;
            for c in &checks {
                w.log(&c.line());
            }
            Ok(json!({ "tables": checks.iter().map(verify::TableCheck::to_json).collect::<Vec<_>>(), "equal": checks.iter().all(|c| c.equal) }))
        }))
    })
    .await?;
    started(id)
}

fn lag_json(l: &[catchup::Lag]) -> J {
    json!({ "tables": l.iter().map(catchup::Lag::to_json).collect::<Vec<_>>(), "total": l.iter().map(|x| x.lag).sum::<u64>() })
}

async fn lag(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let cfg = cfg_of(&b)?;
        let l = catchup::lag(&cfg, &AtomicBool::new(false))?;
        Ok(lag_json(&l))
    })
    .await?;
    fresh(v)
}

async fn catchup_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = cfg_of(&b)?;
        manager::ensure_writable(&cfg.target.conn, "Catching up")?;
        let until = b["untilLag"].as_u64().unwrap_or(0);
        let rounds = b["rounds"].as_u64().unwrap_or(1).clamp(1, 10_000) as u32;
        let pause = b["pauseSec"].as_u64().unwrap_or(5).clamp(0, 3600);
        let t = title(&cfg, "Catch-up");
        Ok(work_start("migration-catchup", &t, Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let mut last = Vec::new();
            for round in 1..=rounds {
                last = catchup::catch_up(&cfg, &cancel, &mut |e| report_ev(w, e))?;
                let total: u64 = last.iter().map(|l| l.lag).sum();
                let live = lag_json(&last);
                w.with(|x| x.result = live);
                w.log(&format!("Run {round}: lag {total} rows."));
                if total <= until || round == rounds {
                    break;
                }
                for _ in 0..pause * 10 {
                    if w.stopped() {
                        return Err(SqlError::new(499, "Stopped."));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            Ok(lag_json(&last))
        }))
    })
    .await?;
    started(id)
}

async fn cutover_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let id = blocking(move || {
        let cfg = cfg_of(&b)?;
        manager::ensure_writable(&cfg.target.conn, "Cutting over")?;
        let ro = flag(&b, "readOnlySource", false);
        let t = title(&cfg, "Cutover");
        Ok(work_start("migration-cutover", &t, Some(cfg.target.conn.clone()), move |w| {
            let cancel = w.cancel.clone();
            let c = catchup::cutover(&cfg, ro, &cancel, &mut |e| report_ev(w, e))?;
            Ok(c.to_json())
        }))
    })
    .await?;
    started(id)
}

async fn runs() -> Out {
    fresh(blocking(|| Ok(J::Array(run::reports()))).await?)
}

async fn run_get(Path(rid): Path<String>) -> Out {
    let v = blocking(move || run::report(&rid).map(|r| r.to_json()).ok_or_else(|| Fail::new(404, "That migration is no longer known."))).await?;
    fresh(v)
}

async fn run_delete(Path(rid): Path<String>) -> Out {
    blocking(move || {
        run::delete_report(&rid);
        Ok(())
    })
    .await?;
    no_content()
}

async fn run_export(Path(rid): Path<String>) -> Out {
    let (text, name) = blocking(move || {
        let r = run::report(&rid).ok_or_else(|| Fail::new(404, "That migration is no longer known."))?;
        let text = engine::export_not_converted(&r.items, &r.source_label, &r.target_label);
        Ok((text, format!("migration-{}-to-fix.sql", rid.chars().take(8).collect::<String>())))
    })
    .await?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(text))
        .unwrap_or_default())
}

async fn run_rollback(Path(rid): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b).unwrap_or(J::Null);
    let use_backup = flag(&b, "useBackup", false);
    let id = blocking(move || {
        let r = run::report(&rid).ok_or_else(|| Fail::new(404, "That migration is no longer known."))?;
        manager::ensure_writable(&r.target.conn, "Rolling back")?;
        let t = format!("Rollback of the migration to {}", r.target_label);
        Ok(work_start("migration-rollback", &t, Some(r.target.conn.clone()), move |w| {
            let rep = run::rollback(&rid, use_backup, &mut |s| w.log(s))?;
            Ok(rep.to_json())
        }))
    })
    .await?;
    started(id)
}
