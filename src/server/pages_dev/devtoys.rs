//! DevToys (web/js/devtoys.js): the tools of src/views/devtoys.rs and src/devtoys/, and the time per project.
//!
//! - `GET  /api/devtoys/tools`             the tools: groups, fields, how each runs
//! - `POST /api/devtoys/run`               {key, vals, input} -> {output} | {error, line?, col?}
//! - `POST /api/devtoys/file?key&name&vals` the file's bytes as the body -> {output} | {error}
//! - `POST /api/devtoys/stream`            {key, vals} -> {job} (ping, traceroute, ports, whois: poll the job)
//! - `POST /api/devtoys/regex|color|diff`  the tools with their own screen
//! - `GET  /api/devtoys/timelog?range&from&to&project`, `GET .../timelog/csv?...`, `POST /api/devtoys/timelog`
//!   (a manual entry), `DELETE /api/devtoys/timelog/{id}`
use super::super::{on_ui, ApiError, ApiResult};
use super::{blocking, download, s, start_job};
use crate::app;
use crate::views::devtoys::toyscore::{color, testers, timefmt, timelog};
use crate::views::devtoys::{web_file, web_run, web_stream, web_tools};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn routes() -> Router {
    Router::new()
        .route("/api/devtoys/tools", get(tools))
        .route("/api/devtoys/run", post(run))
        .route("/api/devtoys/file", post(file).layer(DefaultBodyLimit::max(64 << 20)))
        .route("/api/devtoys/stream", post(stream))
        .route("/api/devtoys/regex", post(regex))
        .route("/api/devtoys/color", post(colour))
        .route("/api/devtoys/diff", post(diff))
        .route("/api/devtoys/timelog", get(timelog_get).post(timelog_add))
        .route("/api/devtoys/timelog/csv", get(timelog_csv))
        .route("/api/devtoys/timelog/{id}", delete(timelog_delete))
}

async fn tools() -> Json<Value> {
    Json(web_tools())
}

/// The fields' values as the tools read them (a check is "1" or "0").
fn vals_of(v: &Value) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            let text = match x {
                Value::Bool(b) => (if *b { "1" } else { "0" }).to_string(),
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            m.insert(k.clone(), text);
        }
    }
    m
}

/// "Line 3, column 7: ..." at the start of an error: (line, column) from 1, for the page to mark it.
fn error_answer(e: String) -> Value {
    let pos = e.strip_prefix("Line ").and_then(|rest| {
        let (l, rest) = rest.split_once(", column ")?;
        let c = rest.split(':').next()?;
        Some((l.trim().parse::<u64>().ok()?, c.trim().parse::<u64>().ok()?))
    });
    match pos {
        Some((l, c)) => json!({ "error": e, "line": l, "col": c }),
        None => json!({ "error": e }),
    }
}

// (a tool's own error, as bad JSON, is an answer of the tool, not a failed request: 200 with "error")
async fn run(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let key = s(&b, "key");
    let vals = vals_of(&b["vals"]);
    let input = s(&b, "input");
    let r = blocking(move || Ok(web_run(&key, vals, &input))).await?;
    Ok(Json(match r {
        Ok(output) => json!({ "output": output }),
        Err(e) => error_answer(e),
    }))
}

/// A file of the browser, for the tools' file buttons (hash, hex dump, data URI): written to a private temporary
/// folder under its own name (the data URI reads its type from the name), read by the tool, then removed.
async fn file(Query(q): Query<HashMap<String, String>>, body: Bytes) -> ApiResult<Json<Value>> {
    let key = q.get("key").cloned().unwrap_or_default();
    let vals = vals_of(&serde_json::from_str(q.get("vals").map(String::as_str).unwrap_or("{}")).unwrap_or(Value::Null));
    let name: String = q.get("name").map(|n| n.rsplit(['/', '\\']).next().unwrap_or("").to_string()).filter(|n| !n.is_empty() && n != "." && n != "..").unwrap_or_else(|| "file".into());
    let r = blocking(move || {
        let dir = std::env::temp_dir().join(format!("neximus-devtoys-{}", crate::views::devtoys::toyscore::gen::uuid_v4()));
        crate::os::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use crate::os::posix::fs::PermissionsExt;
            let _ = crate::os::fs::set_permissions(&dir, crate::os::fs::Permissions::from_mode(0o700));
        }
        let path = dir.join(&name);
        let r = crate::os::fs::write(&path, &body).map_err(|e| e.to_string()).and_then(|_| web_file(&key, vals, &path.to_string_lossy()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        // (the temporary path means nothing to the page: its own name instead)
        Ok(r.map(|o| o.replace(&path.to_string_lossy().into_owned(), &name)))
    })
    .await?;
    Ok(Json(match r {
        Ok(output) => json!({ "output": output }),
        Err(e) => json!({ "error": e }),
    }))
}

async fn stream(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let key = s(&b, "key");
    let vals = vals_of(&b["vals"]);
    let id = start_job(move |job| {
        let emit = |t: String| job.emit(&t);
        web_stream(&key, vals, &emit, &job.cancel).map(|_| json!({ "stopped": job.stopped() }))
    });
    Ok(Json(json!({ "job": id })))
}

/// UTF-16 offsets of byte offsets (what the page's strings count in).
fn utf16_at(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].encode_utf16().count()
}

async fn regex(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let pattern = s(&b, "pattern");
        let text = s(&b, "text");
        let all = b["all"].as_bool().unwrap_or(true);
        if pattern.is_empty() {
            return Ok(Json(json!({ "matches": [], "count": 0, "replaced": "", "note": "Type a pattern (Rust regex syntax: as PCRE, without look-around and back-references)." })));
        }
        let re = match testers::build_regex(&pattern, &s(&b, "flags")) {
            Ok(r) => r,
            Err(e) => return Ok(Json(json!({ "error": e }))),
        };
        let matches = testers::regex_matches(&re, &text, all, 5000);
        let list: Vec<Value> = matches
            .iter()
            .map(|m| {
                let (l, c) = testers::line_col(&text, m.start);
                json!({ "start": utf16_at(&text, m.start), "end": utf16_at(&text, m.end), "line": l + 1, "col": c + 1, "text": m.text, "groups": m.groups })
            })
            .collect();
        let replaced = testers::regex_replace(&re, &text, &s(&b, "with"), all);
        Ok(Json(json!({ "matches": list, "count": matches.len(), "replaced": replaced })))
    })
    .await
}

async fn colour(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let fg_text = s(&b, "fg");
    let bg_text = s(&b, "bg");
    let fg = match color::parse(&fg_text) {
        Ok(c) => c,
        Err(e) => return Ok(Json(json!({ "error": e }))),
    };
    let formats: Vec<Value> = color::formats(&fg).into_iter().map(|(k, v)| json!([k, v])).collect();
    let mut out = json!({ "hex": color::hex(&fg), "alpha": fg.a, "formats": formats, "luminance": color::luminance(&fg), "report": color::report(&fg_text, &bg_text).unwrap_or_default() });
    match color::parse(&bg_text) {
        Ok(bg) => {
            // the contrast of the colour over the background, its opacity blended in (as the desktop screen)
            let blended = color::Rgba { r: fg.r * fg.a + bg.r * (1.0 - fg.a), g: fg.g * fg.a + bg.g * (1.0 - fg.a), b: fg.b * fg.a + bg.b * (1.0 - fg.a), a: 1.0 };
            let ratio = color::contrast(&blended, &bg);
            out["bgHex"] = json!(color::hex(&bg));
            out["contrast"] = json!(ratio);
            out["wcag"] = json!(color::wcag(ratio).into_iter().map(|(n, need, ok)| json!({ "name": n, "need": need, "ok": ok })).collect::<Vec<_>>());
        }
        Err(_) if !bg_text.trim().is_empty() => out["bgError"] = json!("The background is not a colour."),
        Err(_) => {}
    }
    Ok(Json(out))
}

async fn diff(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let d = testers::diff(&s(&b, "a"), &s(&b, "b"), b["ws"].as_bool().unwrap_or(false), b["case"].as_bool().unwrap_or(false));
        Ok(Json(json!({ "unified": d.unified, "added": d.added, "removed": d.removed })))
    })
    .await
}

// ---------- time per project ----------

/// The local days of a range, as the desktop screen's range box gives them.
fn range_days(q: &HashMap<String, String>) -> Result<Vec<(i64, i64)>, String> {
    let now = timefmt::now_ms();
    let day = 86_400_000;
    let (l, _) = timefmt::local(now);
    let get = |k: &str| q.get(k).cloned().unwrap_or_default();
    Ok(match get("range").as_str() {
        "Yesterday" => timelog::days_between(timefmt::local_midnight(now) - day / 2, timefmt::local_midnight(now) - day / 2),
        "This week" => timelog::days_between(timelog::week_start(now), now),
        "Last 7 days" => timelog::days_between(now - 6 * day, now),
        "This month" => timelog::days_between(timefmt::local_to_ms(l.y, l.mo, 1, 12, 0, 0), now),
        "Last 30 days" => timelog::days_between(now - 29 * day, now),
        "Date range" => {
            let from = timefmt::parse_datetime(&get("from"))?;
            let to = timefmt::parse_datetime(&get("to"))?;
            if to < from {
                return Err("The range ends before it starts.".into());
            }
            if to - from > 400 * day {
                return Err("The range is at most 400 days.".into());
            }
            timelog::days_between(from, to)
        }
        _ => timelog::days_between(now, now),
    })
}

fn short(folder: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    if !home.is_empty() && folder.starts_with(&home) {
        format!("~{}", &folder[home.len()..])
    } else if folder.is_empty() {
        "(no project)".into()
    } else {
        folder.to_string()
    }
}

fn totals_json(t: &timelog::Totals) -> Value {
    json!({ "working": t.working, "waiting": t.waiting, "running": t.running, "open": t.open, "manual": t.manual, "work": t.work(), "live": t.live() })
}

/// The spans and the agents (app's thread).
fn spans_and_agents() -> (Vec<timelog::Span>, Vec<(String, String, String)>) {
    app::with(|a| {
        let spans = a.store.items(timelog::COLLECTION).iter().filter_map(timelog::Span::from_json).collect();
        let agents = a.agents.iter().map(|x| (x.id(), x.name(), x.folder())).collect();
        (spans, agents)
    })
}

async fn timelog_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let (spans, agents) = on_ui(spans_and_agents).await?;
    let days = range_days(&q).map_err(ApiError::bad)?;
    let project = q.get("project").cloned().unwrap_or_default();
    let r = timelog::report(&spans, &days, &project);
    let mut projects: Vec<String> = agents.iter().map(|a| a.2.clone()).chain(spans.iter().map(|s| s.project.clone())).filter(|p| !p.is_empty()).collect();
    projects.sort();
    projects.dedup();
    let chart: Vec<Value> = r
        .days
        .iter()
        .map(|(ds, wk, op)| {
            let (l, _) = timefmt::local(*ds);
            let label = if days.len() <= 7 { format!("{} {}", &timefmt::weekday_name(l.wday)[..3], l.d) } else { format!("{:02}-{:02}", l.mo, l.d) };
            json!({ "label": label, "work": wk, "open": op })
        })
        .collect();
    let (from, to) = (days.first().map(|d| d.0).unwrap_or(0), days.last().map(|d| d.1).unwrap_or(0));
    let in_range = spans.iter().filter(|s| s.end > from && s.start < to).count();
    let mut manual: Vec<&timelog::Span> = spans.iter().filter(|s| s.manual && s.end > from && s.start < to && (project.is_empty() || s.project == project)).collect();
    manual.sort_by_key(|s| std::cmp::Reverse(s.start));
    Ok(Json(json!({
        "spans": in_range,
        "total": totals_json(&r.total),
        "days": chart,
        "projects": r.projects.iter().map(|(p, t)| json!({ "project": p, "short": short(p), "totals": totals_json(t) })).collect::<Vec<_>>(),
        "agents": r.agents.iter().map(|(id, n, p, t)| json!({ "id": id, "name": n, "project": p, "short": short(p), "totals": totals_json(t) })).collect::<Vec<_>>(),
        "manual": manual.iter().map(|s| json!({ "id": s.id, "date": timefmt::local_date(s.start), "time": &timefmt::local_str(s.start)[11..16], "ms": s.ms(), "project": s.project, "short": short(&s.project), "agentName": s.agent_name, "note": s.note })).collect::<Vec<_>>(),
        "projectList": projects.iter().map(|p| json!({ "path": p, "short": short(p) })).collect::<Vec<_>>(),
        "agentList": agents.iter().map(|(id, n, f)| json!({ "id": id, "name": n, "folder": f })).collect::<Vec<_>>(),
        "today": timefmt::local_date(timefmt::now_ms()),
        "hourAgo": timefmt::local_str(timefmt::now_ms() - 3_600_000),
    })))
}

async fn timelog_csv(Query(q): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let (spans, _) = on_ui(spans_and_agents).await?;
    let days = range_days(&q).map_err(ApiError::bad)?;
    let csv = timelog::csv(&spans, &days, q.get("project").map(String::as_str).unwrap_or(""));
    let name = match (days.first(), days.last()) {
        (Some(a), Some(b)) => format!("neximus-time-{}-{}.csv", timefmt::local_date(a.0), timefmt::local_date(b.1 - 1)),
        _ => "neximus-time.csv".into(),
    };
    Ok(download(&name, "text/csv; charset=utf-8", csv))
}

/// A manual entry: {agentId?, project?, date, start, minutes, note}, as the desktop dialog.
async fn timelog_add(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let agent_id = s(&b, "agentId");
        let agent = app::with(|a| a.agents.iter().find(|x| x.id() == agent_id).map(|x| (x.id(), x.name(), x.folder())));
        let mut project = s(&b, "project").trim().to_string();
        if project.is_empty() {
            project = agent.as_ref().map(|a| a.2.clone()).unwrap_or_default();
        }
        if project.is_empty() {
            return Err(ApiError::bad("Choose an agent or type the project folder."));
        }
        let minutes: f64 = s(&b, "minutes").trim().parse().unwrap_or(0.0);
        if !(minutes > 0.0 && minutes <= 24.0 * 60.0) {
            return Err(ApiError::bad("The minutes go from 1 to 1440."));
        }
        let begin = timefmt::parse_datetime(&format!("{} {}", s(&b, "date").trim(), s(&b, "start").trim())).map_err(ApiError::bad)?;
        let span = timelog::Span {
            id: format!("t{}", crate::views::devtoys::toyscore::gen::uuid_v7().replace('-', "")),
            agent_id: agent.as_ref().map(|a| a.0.clone()).unwrap_or_default(),
            agent_name: agent.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
            project,
            kind: "manual".into(),
            start: begin,
            end: begin + (minutes * 60_000.0) as i64,
            manual: true,
            note: s(&b, "note").trim().to_string(),
        };
        app::with(|a| a.store.put(timelog::COLLECTION, &span.id, &span.to_json()));
        crate::views::devtoys::toyscore::ui_time::forget_today();
        crate::views::devtoys::toyscore::ui_time::refresh();
        Ok(json!({ "ok": true, "added": timelog::hm(span.ms()) }))
    })
    .await?
    .map(Json)
}

async fn timelog_delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let manual = app::with(|a| a.store.items(timelog::COLLECTION).into_iter().filter_map(|v| timelog::Span::from_json(&v)).any(|s| s.id == id && s.manual));
        if !manual {
            return Err(ApiError::not_found("No manual entry with this id (recorded spans are not deleted)."));
        }
        app::with(|a| a.store.delete(timelog::COLLECTION, &id));
        crate::views::devtoys::toyscore::ui_time::forget_today();
        crate::views::devtoys::toyscore::ui_time::refresh();
        Ok(json!({ "ok": true }))
    })
    .await?
    .map(Json)
}
