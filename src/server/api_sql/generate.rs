//! The Generate data and Masked copy calls of the SQL menu (for the phone app and the web page): the plan of many
//! tables with their guessed column rules, a preview of one table under rules and a locale, the job that fills a
//! whole database (a "work" the page polls), presets, the AI estimate; the detected masking of tables and the
//! masked copy job. Saved tasks of kind "generate" / "mask" go through /api/sql/tasks like the others.
//!
//! - GET  /api/sql/generate/meta                      kinds, locales, AI provider, masking methods
//! - POST /api/sql/c/{id}/generate/plan               { db, schema, tables? } -> tables with columns, order, cycles
//! - POST /api/sql/c/{id}/generate/preview            { db, schema, table, locale, seed, count, columns } -> rows
//! - POST /api/sql/c/{id}/generate                    a GenCfg (without place: db, schema) -> 201 { id } (work)
//! - POST /api/sql/generate/estimate                  a GenCfg -> { aiRequests, provider }
//! - GET  /api/sql/generate/presets?scope=            presets
//! - POST /api/sql/generate/presets                   a preset -> { id }
//! - DELETE /api/sql/generate/presets/{pid}
//! - POST /api/sql/mask/plan                          { source, tables? } -> tables with detected methods
//! - POST /api/sql/mask/check                         a MaskCfg -> { methods, notes } or 400
//! - POST /api/sql/mask                               a MaskCfg -> 201 { id } (work; result: the report)
use super::{blocking, body_json, created, flag, fresh, no_content, ok, opt, row_json, s, started, strings, work_start, Fail, Out};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value as J};
use std::collections::HashMap;

use crate::views::sql::sqlcore as core;
use core::copy::{self, Place};
use core::fakegen::ai as genai;
use core::fakegen::locale::Locale;
use core::fakegen::rules::{self, ColRule, Preset};
use core::fakegen::whole::{self, GEv, GenCfg};
use core::fakegen::{self, Gen, Generator};
use core::mask::{self, MEv, MaskCfg};
use core::{manager, Ctx, SqlError};

pub fn routes() -> Router {
    Router::new()
        .route("/api/sql/generate/meta", get(meta))
        .route("/api/sql/c/{id}/generate/plan", post(plan))
        .route("/api/sql/c/{id}/generate/preview", post(preview))
        .route("/api/sql/c/{id}/generate", post(start))
        .route("/api/sql/generate/estimate", post(estimate))
        .route("/api/sql/generate/presets", get(presets_list).post(preset_save))
        .route("/api/sql/generate/presets/{pid}", delete(preset_delete))
        .route("/api/sql/mask/plan", post(mask_plan))
        .route("/api/sql/mask/check", post(mask_check))
        .route("/api/sql/mask", post(mask_start))
        .layer(DefaultBodyLimit::max(16 << 20))
}

async fn meta() -> Out {
    let provider = blocking(|| Ok(genai::provider_label())).await?;
    fresh(json!({
        "kinds": fakegen::KINDS,
        "locales": Locale::ALL.iter().map(|l| json!({ "id": l.as_str(), "label": l.label() })).collect::<Vec<_>>(),
        "ai": { "provider": provider, "on": provider != "off", "maxPerRequest": genai::MAX_PER_REQUEST, "maxRequests": genai::MAX_REQUESTS, "defaults": genai::AiOpts::default().to_json() },
        "maskMethods": mask::METHODS,
        "fakeKinds": mask::FAKE_KINDS,
        "filters": rules::FILTERS,
    }))
}

fn place_of(id: &str, b: &J) -> Place {
    Place { conn: id.to_string(), db: opt(b, "db"), schema: opt(b, "schema") }
}

/// The tables of a place (all of them when the body names none).
fn tables_of(place: &Place, b: &J) -> Result<Vec<String>, Fail> {
    let named = strings(&b["tables"]);
    if !named.is_empty() {
        return Ok(named);
    }
    let (live, c) = manager::main(&place.conn, place.db.as_deref())?;
    let objs = live.dialect().objects(&c, &place.base())?;
    Ok(objs.tables.unwrap_or_default().into_iter().map(|t| t.name).collect())
}

fn column_json(c: &fakegen::ColSpec, unique: &[Vec<String>]) -> J {
    json!({
        "name": c.name, "type": c.type_, "kind": c.gen.kind(), "params": if matches!(c.gen, Gen::Pick(_)) { String::new() } else { c.gen.params() },
        "parents": if let Gen::Pick(v) = &c.gen { v.len() } else { 0 },
        "nulls": c.nulls, "nullable": c.nullable, "unique": unique.iter().any(|g| g.len() == 1 && g[0] == c.name),
        "ai": genai::suitable(c), "maxLen": c.max_len,
    })
}

async fn plan(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let place = place_of(&id, &b);
        let names = tables_of(&place, &b)?;
        let (live, c) = manager::main(&id, place.db.as_deref())?;
        let d = live.dialect();
        let mut infos = Vec::new();
        let mut tables = Vec::new();
        for n in &names {
            let ctx = place.ctx(n);
            let info = copy::table_info(&c, d, &ctx)?;
            let p = fakegen::plan(&c, d, &ctx, 50)?;
            tables.push(json!({ "name": n, "columns": p.cols.iter().map(|col| column_json(col, &p.unique)).collect::<Vec<_>>(), "unique": p.unique, "notes": p.notes }));
            infos.push(info);
        }
        let o = whole::order_tables(&infos);
        Ok(json!({
            "tables": tables,
            "order": o.order.iter().map(|&i| names[i].clone()).collect::<Vec<_>>(),
            "deferred": o.deferred.iter().map(|x| json!({ "table": names[x.table], "columns": x.fk.columns, "references": x.fk.ref_table })).collect::<Vec<_>>(),
            "blocked": o.blocked.iter().map(|(i, why)| json!({ "table": names[*i], "reason": why })).collect::<Vec<_>>(),
            "env": live.env(), "readOnly": live.read_only(),
        }))
    })
    .await?;
    ok(v)
}

async fn preview(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let place = place_of(&id, &b);
        let table = s(&b, "table");
        if table.is_empty() {
            return Err(Fail::bad("Name the table."));
        }
        let ctx: Ctx = place.ctx(&table);
        let (live, c) = manager::main(&id, place.db.as_deref())?;
        let p = fakegen::plan(&c, live.dialect(), &ctx, whole::PARENTS)?;
        let (mut cols, mut unique) = (p.cols.clone(), p.unique.clone());
        rules::apply(&mut cols, &mut unique, &ColRule::list_from(&b["columns"])).map_err(Fail::bad)?;
        let mut g = Generator::new(cols, &unique, b["seed"].as_u64().unwrap_or(1)).with_locale(Locale::parse(&s(&b, "locale")));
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

/// The job's configuration from a body: the connection of the path, db / schema of the body.
fn gen_cfg(id: &str, b: &J) -> GenCfg {
    let mut v = b.clone();
    v["place"] = place_of(id, b).to_json();
    GenCfg::from_json(&v)
}

async fn start(Path(id): Path<String>, b: Bytes) -> Out {
    let b = body_json(&b)?;
    let wid = blocking(move || {
        let mut cfg = gen_cfg(&id, &b);
        if cfg.tables.is_empty() {
            let names = tables_of(&cfg.place, &json!({}))?;
            cfg.tables = names.into_iter().map(|name| whole::TableCfg { name, ..Default::default() }).collect();
        }
        manager::ensure_writable(&id, "Generating data")?;
        let live = manager::live(&id)?;
        if live.env() == "prod" && !flag(&b, "confirm", false) {
            return Err(Fail(axum::http::StatusCode::CONFLICT, json!({ "error": "This is a PRODUCTION connection: send again with \"confirm\": true to write fake rows into it.", "confirm": true })));
        }
        let provider = if cfg.ai { genai::load_provider() } else { None };
        let title = format!("Generate data: {} table{}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" });
        Ok(work_start("generate", &title, Some(id), move |w| {
            let cancel = w.cancel.clone();
            let n = cfg.tables.len().max(1) as f64;
            let mut finished = 0usize;
            let mut last = std::time::Instant::now();
            let sum = whole::run_generate(&cfg, provider, &cancel, &mut |e| match e {
                GEv::Log(s) => w.log(&s),
                GEv::Progress { table, rows, total, rate } => {
                    if last.elapsed().as_millis() > 200 || rows == total {
                        last = std::time::Instant::now();
                        let name = cfg.tables.get(table).map(|t| t.name.as_str()).unwrap_or("");
                        w.progress(Some((finished as f64 + rows as f64 / total.max(1) as f64) / n), &format!("{name}: {rows} of {total} rows · {} rows/s", rate as u64));
                    }
                }
                GEv::Done { .. } => finished += 1,
            })?;
            w.log(&sum.text());
            if sum.stopped {
                return Err(SqlError::new(499, "Stopped."));
            }
            Ok(sum.to_json())
        }))
    })
    .await?;
    started(wid)
}

async fn estimate(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let cfg = GenCfg::from_json(&b);
        Ok(json!({ "aiRequests": cfg.ai_requests(), "provider": genai::provider_label() }))
    })
    .await?;
    ok(v)
}

async fn presets_list(Query(q): Query<HashMap<String, String>>) -> Out {
    let v = blocking(move || Ok(J::Array(rules::presets(q.get("scope").map(|s| s.as_str()).filter(|s| !s.is_empty())).iter().map(|p| p.to_json()).collect()))).await?;
    fresh(v)
}

async fn preset_save(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let id = rules::save_preset(&Preset::from_json(&b))?;
        Ok(json!({ "id": id }))
    })
    .await?;
    created(v)
}

async fn preset_delete(Path(pid): Path<String>) -> Out {
    blocking(move || {
        rules::delete_preset(&pid);
        Ok(())
    })
    .await?;
    no_content()
}

// ---------- masking ----------

async fn mask_plan(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let place = Place::from_json(&b["source"]);
        if place.conn.is_empty() {
            return Err(Fail::bad("Pick the source connection."));
        }
        let names = tables_of(&place, &b)?;
        let (live, c) = manager::main(&place.conn, place.db.as_deref())?;
        let d = live.dialect();
        let mut tables = Vec::new();
        for n in &names {
            let info = copy::table_info(&c, d, &place.ctx(n))?;
            let keys: Vec<String> = info.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).chain(info.indexes.iter().filter(|i| i.unique).flat_map(|i| i.columns.clone())).chain(info.foreign_keys.iter().flat_map(|f| f.columns.clone())).collect();
            let cols: Vec<J> = mask::detect_table(&info).iter().map(|m| json!({ "name": m.name, "type": m.type_, "method": m.method.as_str(), "reason": m.reason, "key": keys.contains(&m.name) })).collect();
            tables.push(json!({ "name": n, "columns": cols, "masked": mask::detect_table(&info).iter().filter(|m| m.method != mask::Method::Keep).count() }));
        }
        Ok(json!({ "tables": tables, "methods": mask::METHODS, "fakeKinds": mask::FAKE_KINDS }))
    })
    .await?;
    ok(v)
}

fn mask_cfg(b: &J) -> Result<MaskCfg, Fail> {
    MaskCfg::from_json(b).map_err(Fail::bad)
}

async fn mask_check(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let v = blocking(move || {
        let cfg = mask_cfg(&b)?;
        if cfg.source == cfg.target {
            return Err(Fail::bad("The target is the source: masking never writes to the source."));
        }
        let (live, c) = manager::main(&cfg.source.conn, cfg.source.db.as_deref())?;
        let mut infos = Vec::new();
        for t in &cfg.tables {
            infos.push(copy::table_info(&c, live.dialect(), &cfg.source.ctx(&t.source))?);
        }
        let (methods, notes) = mask::resolve(&infos, &cfg.tables).map_err(Fail::bad)?;
        Ok(json!({
            "notes": notes,
            "tables": cfg.tables.iter().zip(&infos).zip(&methods).map(|((t, info), m)| json!({ "source": t.source, "columns": info.columns.iter().zip(m).map(|(c, m)| json!({ "name": c.name, "method": m.as_str() })).collect::<Vec<_>>() })).collect::<Vec<_>>(),
        }))
    })
    .await?;
    ok(v)
}

async fn mask_start(b: Bytes) -> Out {
    let b = body_json(&b)?;
    let wid = blocking(move || {
        let cfg = mask_cfg(&b)?;
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
            return Err(Fail::bad("Pick the source and the target."));
        }
        if cfg.source == cfg.target {
            return Err(Fail::bad("The target is the source: masking never writes to the source. Pick another connection, database or schema as the target."));
        }
        manager::ensure_writable(&cfg.target.conn, "A masked copy")?;
        let tlive = manager::live(&cfg.target.conn)?;
        if tlive.env() == "prod" && !flag(&b, "confirm", false) {
            return Err(Fail(axum::http::StatusCode::CONFLICT, json!({ "error": "The TARGET is a production connection: send again with \"confirm\": true to write into it.", "confirm": true })));
        }
        let title = format!("Masked copy: {} table{}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" });
        let conn = cfg.target.conn.clone();
        Ok(work_start("mask", &title, Some(conn), move |w| {
            let cancel = w.cancel.clone();
            let n = cfg.tables.len().max(1) as f64;
            let mut finished = 0usize;
            let mut last = std::time::Instant::now();
            let rep = mask::run_mask(&cfg, &cancel, &mut |e| match e {
                MEv::Log(s) => w.log(&s),
                MEv::Progress { table, rows, total, rate } => {
                    if last.elapsed().as_millis() > 200 {
                        last = std::time::Instant::now();
                        let part = total.filter(|t| *t > 0).map(|t| rows as f64 / t as f64).unwrap_or(0.0);
                        let name = cfg.tables.get(table).map(|t| t.target.as_str()).unwrap_or("");
                        w.progress(Some((finished as f64 + part.min(1.0)) / n), &format!("{name}: {rows} rows · {} rows/s", rate as u64));
                    }
                }
                MEv::Done { .. } => finished += 1,
            })?;
            w.log(&rep.text());
            if rep.stopped {
                return Err(SqlError::new(499, "Stopped."));
            }
            Ok(rep.to_json())
        }))
    })
    .await?;
    started(wid)
}

/// The id-less helpers the routes share are tested through the engine's own tests; this checks the request bodies.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_gen_api_bodies() {
        let b = json!({ "db": "shop", "schema": "public", "rows": 20, "locale": "id", "tables": [{ "name": "users", "rows": 5, "columns": [{ "name": "email", "kind": "template", "params": "{first_name}@x.io", "unique": true }] }], "ai": true, "aiOpts": { "perRequest": 99 } });
        let cfg = gen_cfg("conn1", &b);
        assert_eq!(cfg.place, Place { conn: "conn1".into(), db: Some("shop".into()), schema: Some("public".into()) });
        assert_eq!(cfg.locale, Locale::Id);
        assert_eq!(cfg.tables[0].rows, Some(5));
        assert_eq!(cfg.ai_opts.per_request, genai::MAX_PER_REQUEST, "capped");
        assert!(cfg.tables[0].rules[0].unique);
        let m = mask_cfg(&json!({ "source": { "conn": "a" }, "target": { "conn": "b", "db": "dev" }, "tables": [{ "source": "users", "columns": [{ "name": "email", "method": "fake:email" }] }], "mode": "truncate" })).unwrap();
        assert_eq!(m.tables[0].target, "users");
        assert_eq!(m.mode, copy::Mode::Truncate);
        assert!(mask_cfg(&json!({ "tables": [{ "source": "t", "columns": [{ "name": "x", "method": "fake:nope" }] }] })).is_err());
    }
}
