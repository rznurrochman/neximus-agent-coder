//! The Monitor menu (legacy/server/monitor.js): an overview of every machine (the `monitor` list of /ws/events),
//! the live detail of one, its history, alert rules and their events, signals and nice of processes. The looking
//! itself is crate::views::services::linux::monitor (its scheduler runs on the app's thread).
use super::linux::status_json;
use super::{blocking, body_of, no_content, no_store, ui, Fail, Res};
use crate::views::services::linux::collect::{self, Sample};
use crate::views::services::linux::monitor as lm;
use crate::views::services::linux::{bar, host, mondb};
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

pub fn routes() -> Router {
    Router::new()
        .route("/api/monitor", get(overview))
        .route("/api/monitor/config", put(set_config))
        .route("/api/monitor/ping", post(ping))
        .route("/api/monitor/events", get(events).delete(clear_events))
        .route("/api/monitor/{id}/monitored", post(monitored))
        .route("/api/monitor/{id}/live", get(live))
        .route("/api/monitor/{id}/history", get(history))
        .route("/api/monitor/{id}/process/bulk", post(process_bulk))
        .route("/api/monitor/{id}/process/{pid}/signal", post(signal))
        .route("/api/monitor/{id}/process/{pid}/renice", post(renice))
}

/// The machines as the page lists them (legacy MonitorManager.machines). On the app's thread.
fn machines() -> Vec<Value> {
    bar::machines()
        .into_iter()
        .map(|m| {
            let mut v = json!({ "id": m.id, "name": m.name, "color": m.color, "local": m.local });
            if !m.local {
                v["target"] = json!(m.target);
            }
            v
        })
        .collect()
}

fn config_json(c: &lm::Config) -> Value {
    json!({ "targets": c.targets, "retentionDays": c.retention_days, "alerts": c.alerts.iter().map(lm::Rule::to_json).collect::<Vec<_>>() })
}

fn info_json(i: &lm::MonInfo, id: &str) -> Value {
    let s = host::status(id);
    let p = &i.probe;
    json!({
        "clkTck": p.clk_tck, "pageSize": p.page_size, "cores": p.cores, "kernel": p.kernel, "arch": p.arch, "model": p.model,
        "docker": p.docker, "gpu": p.gpu, "distro": i.distro, "hostname": i.hostname, "user": s.info.user, "root": s.info.root,
    })
}

/// A sample as legacy buildSample made it.
fn sample_json(s: &Sample) -> Value {
    json!({
        "at": s.at,
        "first": s.first,
        "uptime": s.uptime,
        "load": s.load,
        "tasks": { "running": s.tasks.0, "total": s.tasks.1 },
        "cpu": { "total": s.cpu_total, "cores": s.cores, "temp": s.cpu_temp },
        "temps": s.temps.iter().map(|t| json!({ "chip": t.chip, "label": t.label, "c": t.c })).collect::<Vec<_>>(),
        "mem": { "total": s.mem.total, "used": s.mem.used, "available": s.mem.available, "cached": s.mem.cached, "pct": s.mem.pct },
        "swap": { "total": s.swap.total, "used": s.swap.used, "pct": s.swap.pct },
        "net": {
            "rx": s.net.rx, "tx": s.net.tx,
            "ifaces": s.net.ifaces.iter().map(|i| json!({ "name": i.name, "rx": i.rx, "tx": i.tx, "rxTotal": i.rx_total, "txTotal": i.tx_total, "virtual": i.virtual_ })).collect::<Vec<_>>(),
        },
        "disk": {
            "read": s.disk.read, "write": s.disk.write,
            "devices": s.disk.devices.iter().map(|d| json!({ "name": d.name, "read": d.read, "write": d.write })).collect::<Vec<_>>(),
            "mounts": s.disk.mounts.iter().map(|m| json!({ "fs": m.fs, "mount": m.mount, "size": m.size, "used": m.used, "avail": (m.size - m.used).max(0.0), "pct": m.pct })).collect::<Vec<_>>(),
        },
        "gpus": s.gpus.iter().map(|g| json!({ "index": g.index, "name": g.name, "util": g.util, "memUsed": g.mem_used, "memTotal": g.mem_total, "memPct": g.mem_pct, "temp": g.temp, "power": g.power, "powerLimit": g.power_limit })).collect::<Vec<_>>(),
    })
}

/// The `monitor` list of /ws/events (legacy MonitorManager.view). On the app's thread; starts the looking.
pub fn state() -> Value {
    lm::start();
    let config = lm::config();
    let list = machines();
    let names: HashMap<String, String> = list.iter().map(|m| (m["id"].as_str().unwrap_or("").to_string(), m["name"].as_str().unwrap_or("").to_string())).collect();
    let machines: Vec<Value> = list
        .into_iter()
        .map(|mut m| {
            let id = m["id"].as_str().unwrap_or("").to_string();
            let h = lm::host_state(&id);
            let s = h.as_ref().and_then(|h| h.sample.as_ref());
            m["monitored"] = json!(config.targets.contains(&id));
            m["connected"] = json!(host::status(&id).connected);
            m["error"] = json!(h.as_ref().and_then(|h| h.error.clone()));
            m["hostKey"] = json!(h.as_ref().is_some_and(|h| h.host_key));
            m["info"] = h.as_ref().and_then(|h| h.info.as_ref()).map(|i| info_json(i, &id)).unwrap_or(Value::Null);
            m["at"] = json!(s.map(|s| s.at));
            m["summary"] = match s {
                Some(s) => json!({
                    "cpu": s.cpu_total, "cores": s.cores.len(), "temp": s.cpu_temp, "mem": s.mem.pct, "memUsed": s.mem.used,
                    "memTotal": s.mem.total, "swap": s.swap.pct, "disk": s.fullest_disk(), "rx": s.net.rx, "tx": s.net.tx,
                    "load": s.load, "uptime": s.uptime, "gpu": s.gpu_max(),
                }),
                None => Value::Null,
            };
            m["spark"] = json!(h.as_ref().map(|h| h.spark.iter().map(|p| json!({ "cpu": p.cpu })).collect::<Vec<_>>()).unwrap_or_default());
            m
        })
        .collect();
    let firing: Vec<Value> = lm::firing()
        .into_iter()
        .map(|(rule, host, metric, value, since)| {
            let threshold = config.alerts.iter().find(|r| r.id == rule).map(|r| r.threshold);
            json!({ "ruleId": rule, "hostName": names.get(&host).cloned().unwrap_or_else(|| host.clone()), "host": host, "metric": metric, "threshold": threshold, "value": value, "since": since })
        })
        .collect();
    let metrics: serde_json::Map<String, Value> = collect::ALERT_METRICS.iter().map(|(k, label, unit)| (k.to_string(), json!({ "label": label, "unit": unit }))).collect();
    json!({ "config": config_json(&config), "machines": machines, "firing": firing, "events": lm::events(), "metrics": metrics, "supported": true })
}

async fn overview() -> Result<Response, Fail> {
    Ok(no_store(ui(state).await?))
}

async fn ping() -> Res {
    ui(|| {
        lm::start();
        lm::overview_ping();
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

fn known(id: &str) -> bool {
    bar::machines().iter().any(|m| m.id == id)
}

async fn set_config(b: Option<Json<Value>>) -> Res {
    let input = body_of(b);
    let v = ui(move || -> Result<Value, Fail> {
        let mut next = lm::config();
        if !input["targets"].is_null() {
            let list = input["targets"].as_array().ok_or_else(|| Fail::bad("targets must be a list of server ids."))?;
            let mut t: Vec<String> = Vec::new();
            for id in list.iter().filter_map(|x| x.as_str()) {
                if known(id) && !t.iter().any(|x| x == id) {
                    t.push(id.to_string());
                }
            }
            next.targets = t;
        }
        if !input["retentionDays"].is_null() {
            let days = input["retentionDays"].as_f64().or_else(|| input["retentionDays"].as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0);
            if days.fract() != 0.0 || !(1.0..=90.0).contains(&days) {
                return Err(Fail::bad("Keep history for 1 to 90 days."));
            }
            next.retention_days = days as i64;
        }
        if !input["alerts"].is_null() {
            let list = input["alerts"].as_array().filter(|a| a.len() <= 100).ok_or_else(|| Fail::bad("alerts must be a list (at most 100)."))?;
            next.alerts = list.iter().map(lm::normalize_rule).collect::<Result<Vec<_>, String>>().map_err(Fail::bad)?;
            // rules that are gone or changed start over
            lm::rules_changed();
        }
        lm::save_config(&next);
        Ok(state())
    })
    .await??;
    Ok(Json(v))
}

async fn monitored(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let on = body_of(b)["on"].as_bool() != Some(false);
    let v = ui(move || -> Result<Value, Fail> {
        if !known(&id) {
            return Err(Fail::not_found("Server not found."));
        }
        lm::set_monitored(&id, on);
        Ok(state())
    })
    .await??;
    Ok(Json(v))
}

async fn events(Query(q): Query<HashMap<String, String>>) -> Result<Response, Fail> {
    let limit = q.get("limit").and_then(|l| l.parse::<i64>().ok()).unwrap_or(100).clamp(1, 500);
    let list = blocking(move || mondb::with(|db| mondb::events(db, limit)).map_err(Fail::bad)).await?;
    Ok(no_store(json!(list)))
}

async fn clear_events() -> Result<Response, Fail> {
    ui(lm::clear_events).await?;
    Ok(no_content())
}

/// The detail view: everything of one machine. Keeps it live for a few seconds; the first call waits for a look.
async fn live(Path(id): Path<String>) -> Result<Response, Fail> {
    let id2 = id.clone();
    let (name, monitored) = ui(move || -> Result<(String, bool), Fail> {
        lm::start();
        let m = bar::machines().into_iter().find(|m| m.id == id2).ok_or_else(|| Fail::not_found("Server not found."))?;
        Ok((m.name, lm::config().targets.contains(&id2)))
    })
    .await??;
    let fresh = lm::host_state(&id).is_none_or(|h| h.live_until < crate::views::services::linux::now_ms());
    lm::keep_live(&id);
    if fresh {
        // someone is looking: wait (a little) for a look that is not old
        for _ in 0..40 {
            let h = lm::host_state(&id);
            let recent = h.as_ref().and_then(|h| h.sample.as_ref()).is_some_and(|s| crate::views::services::linux::now_ms() - s.at < 5000);
            if recent || h.as_ref().is_some_and(|h| h.error.is_some() && h.sample.is_none()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    let h = lm::host_state(&id).unwrap_or_default();
    let procs = h.procs.as_ref().map(|p| {
        json!({
            "at": p.at, "first": p.first,
            "list": p.list.iter().map(|x| json!({ "pid": x.pid, "ppid": x.ppid, "name": x.name, "user": x.user, "cmd": x.cmd, "state": x.state, "nice": x.nice, "threads": x.threads, "cpu": x.cpu, "rss": x.rss, "mem": x.mem })).collect::<Vec<_>>(),
        })
    });
    let docker = h.docker.as_ref().map(|d| {
        json!({
            "containers": d.containers.iter().map(|c| json!({ "id": c.name, "name": c.name, "cpu": c.cpu, "memPct": c.mem_pct, "memUsed": c.mem_used, "memLimit": c.mem_limit, "netRx": c.net_rx, "netTx": c.net_tx, "blockRead": c.block_read, "blockWrite": c.block_write, "pids": c.pids })).collect::<Vec<_>>(),
            "error": d.error,
        })
    });
    Ok(no_store(json!({
        "id": id, "name": name, "monitored": monitored, "connected": host::status(&id).connected, "status": status_json(&id),
        "error": h.error, "hostKey": h.host_key, "info": h.info.as_ref().map(|i| info_json(i, &id)),
        "sample": h.sample.as_ref().map(sample_json), "procs": procs, "docker": docker,
        // the server's own pid on this machine (the bulk Terminate / Kill warns about it)
        "selfPid": (id == host::LOCAL).then(std::process::id),
    })))
}

async fn history(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Result<Response, Fail> {
    let id2 = id.clone();
    if !ui(move || known(&id2)).await? {
        return Err(Fail::not_found("Server not found."));
    }
    let range = q.get("range").map(String::as_str).filter(|r| ["1h", "6h", "24h", "7d"].contains(r)).unwrap_or("1h").to_string();
    let r2 = range.clone();
    let (bucket, rows) = blocking(move || lm::history(&id, &r2).map_err(Fail::bad)).await?;
    let rows: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut v = json!({ "at": r.at });
            for (i, f) in collect::HISTORY_FIELDS.iter().enumerate() {
                v[*f] = json!(r.v[i]);
            }
            v
        })
        .collect();
    Ok(no_store(json!({ "range": range, "bucketMs": bucket, "rows": rows })))
}

async fn process(id: String, command: Result<String, String>) -> Res {
    let command = command.map_err(Fail::bad)?;
    let id2 = id.clone();
    if !ui(move || known(&id2)).await? {
        return Err(Fail::not_found("Server not found."));
    }
    let root = blocking(move || {
        let h = host::get(&id).ok_or_else(|| Fail::conflict("Not connected."))?;
        let root = lm::as_owner_or_root(&h, &command)?;
        lm::procs_now(&id);
        Ok(root)
    })
    .await?;
    Ok(Json(json!({ "ok": true, "root": root })))
}

async fn signal(Path((id, pid)): Path<(String, i64)>, b: Option<Json<Value>>) -> Res {
    let sig = body_of(b)["signal"].as_str().unwrap_or("").to_string();
    process(id, lm::signal_command(pid, &sig)).await
}

const BULK_MAX: usize = 500;

/// Bulk Terminate / Kill (web/js/bulk.js): each pid is checked as the single route checks it, and gets the signal
/// only if it still runs the program the list showed (`signal_checked_command`), as the login user, else through
/// sudo. A first pid that needs the sudo password makes the call answer as the single route does (403 needsSudo).
async fn process_bulk(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let sig = match b["action"].as_str().unwrap_or("") {
        "term" | "TERM" => "TERM",
        "kill" | "KILL" => "KILL",
        a => return Err(Fail::bad(format!("Unknown action \"{a}\"."))),
    };
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from).or_else(|| x.as_i64().map(|n| n.to_string()))).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(Fail::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(Fail::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    let id2 = id.clone();
    if !ui(move || known(&id2)).await? {
        return Err(Fail::not_found("Server not found."));
    }
    let results = blocking(move || {
        let h = host::get(&id).ok_or_else(|| Fail::conflict("Not connected."))?;
        let names: HashMap<i64, String> = lm::host_state(&id).and_then(|x| x.procs).map(|p| p.list.into_iter().map(|p| (p.pid, p.name)).collect()).unwrap_or_default();
        let mut out: Vec<Value> = Vec::new();
        for (n, pid) in ids.iter().enumerate() {
            let cmd = pid.parse::<i64>().map_err(|_| "Not a process id.".to_string()).and_then(|p| lm::signal_checked_command(p, sig, names.get(&p).map(String::as_str).unwrap_or("")));
            let r = match cmd {
                Ok(c) => lm::as_owner_or_root(&h, &c),
                Err(e) => Err(host::Error::Msg(e)),
            };
            match r {
                Ok(root) => out.push(json!({ "id": pid, "ok": true, "detail": if root { "sent as root" } else { "" } })),
                Err(host::Error::NeedsSudo(m)) if n == 0 => return Err(Fail::from(host::Error::NeedsSudo(m))),
                Err(host::Error::NeedsSudo(_)) => {
                    for rest in &ids[n..] {
                        out.push(json!({ "id": rest, "ok": false, "error": "needs the sudo password: retry it" }));
                    }
                    break;
                }
                Err(e) => out.push(json!({ "id": pid, "ok": false, "error": e.to_string() })),
            }
        }
        lm::procs_now(&id);
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

async fn renice(Path((id, pid)): Path<(String, i64)>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let nice = b["nice"].as_f64().filter(|n| n.fract() == 0.0).map(|n| n as i64).unwrap_or(99);
    process(id, lm::renice_command(pid, nice)).await
}
