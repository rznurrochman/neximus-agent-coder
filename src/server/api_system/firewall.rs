//! The Firewall menu (legacy/server/firewall.js): ufw, firewalld and iptables / ip6tables on the machine picked in
//! the bar, every change behind the server's safety net unless the page switches it off (netops::firewall).
use super::linux::netops_ready;
use super::{blocking, body_of, no_store, Fail, Res};
use crate::views::firewall::netops::firewall as fw;
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn routes() -> Router {
    Router::new()
        .route("/api/linux/{host}/firewall", get(overview))
        .route("/api/linux/{host}/firewall/ufw", get(ufw))
        .route("/api/linux/{host}/firewall/firewalld", get(firewalld))
        .route("/api/linux/{host}/firewall/iptables", get(iptables))
        .route("/api/linux/{host}/firewall/{tool}/{op}", post(change))
}

/// Runs `f` on the machine's netops connection, off the async threads.
async fn on<T: Send + 'static>(id: String, f: impl FnOnce(&str) -> crate::views::firewall::netops::R<T> + Send + 'static) -> Res<T> {
    netops_ready(&id).await?;
    blocking(move || Ok(f(&id)?)).await
}

async fn overview(Path(id): Path<String>) -> Result<Response, Fail> {
    let o = on(id, fw::overview).await?;
    Ok(no_store(json!({
        "ufw": { "installed": o.ufw, "active": o.ufw_active },
        "firewalld": { "installed": o.firewalld, "running": o.firewalld_running },
        "iptables": { "installed": o.iptables, "version": o.iptables_version, "ipv6": o.ipv6, "nft": o.iptables_nft },
        "nft": o.nft,
        "persist": o.persist,
    })))
}

async fn ufw(Path(id): Path<String>) -> Result<Response, Fail> {
    let u = on(id, fw::ufw).await?;
    Ok(no_store(json!({
        "active": u.active,
        "defaults": { "incoming": u.incoming, "outgoing": u.outgoing, "routed": u.routed },
        "logging": u.logging,
        "rules": u.rules.iter().map(|r| json!({ "index": r.index, "text": r.text })).collect::<Vec<_>>(),
        "apps": u.apps,
    })))
}

async fn firewalld(Path(id): Path<String>) -> Result<Response, Fail> {
    let f = on(id, fw::firewalld).await?;
    let zones: Vec<Value> = f
        .zones
        .iter()
        .map(|z| {
            json!({
                "name": z.name, "active": z.active, "isDefault": z.is_default, "target": z.target, "interfaces": z.interfaces,
                "sources": z.sources, "services": z.services, "ports": z.ports, "protocols": z.protocols,
                "forwardPorts": z.forward_ports, "richRules": z.rich_rules, "masquerade": z.masquerade,
            })
        })
        .collect();
    Ok(no_store(json!({ "running": f.running, "state": f.state, "defaultZone": f.default_zone, "zones": zones, "services": f.services })))
}

async fn iptables(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Result<Response, Fail> {
    let family = q.get("family").cloned().unwrap_or_else(|| "4".into());
    let table = q.get("table").cloned().unwrap_or_else(|| "filter".into());
    let t = on(id, move |h| fw::iptables(h, &family, &table)).await?;
    let chains: Vec<Value> = t
        .chains
        .iter()
        .map(|c| {
            json!({
                "name": c.name, "policy": c.policy, "builtin": c.builtin,
                "rules": c.rules.iter().map(|r| json!({ "num": r.num, "line": r.line, "spec": r.spec, "target": r.target })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(no_store(json!({
        "family": t.family, "table": t.table, "chains": chains,
        "saved": { "file": t.saved.file, "exists": t.saved.exists, "persist": t.saved.persist, "differs": t.saved.differs },
    })))
}

/// A number of the page's body, sent as a number or as text.
fn num(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

const BULK_MAX: usize = 500;

/// Bulk delete (web/js/bulk.js; `POST .../firewall/{tool}/bulk {action: "delete", ids, zone | family + table, safety}`):
/// the rules are read again, each id becomes the body of its single delete (`resolve_*`, checked by `plan` as the
/// single route checks it), and all of them run as one change behind one safety net (`change_batch`).
async fn bulk(id: String, tool: String, b: Value) -> Res {
    if b["action"].as_str() != Some("delete") {
        return Err(Fail::bad("Unknown action: only delete."));
    }
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(Fail::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(Fail::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    let safety = b["safety"].as_bool() != Some(false);
    let (zone, family, table) = (text(&b["zone"]), text(&b["family"]), text(&b["table"]));
    let (outcome, results) = on(id, move |h| {
        let resolved = match tool.as_str() {
            "ufw" => fw::resolve_ufw(&fw::ufw(h)?, &ids),
            "firewalld" => fw::resolve_firewalld(&fw::firewalld(h)?, &zone, &ids),
            "iptables" => fw::resolve_iptables(&fw::iptables(h, if family.is_empty() { "4" } else { &family }, if table.is_empty() { "filter" } else { &table })?, &ids),
            _ => return Err(crate::views::firewall::netops::Fail::Msg(format!("Unknown firewall \"{tool}\"."))),
        };
        let mut gone = Vec::new();
        let mut items = Vec::new();
        for (k, r) in resolved {
            match r {
                Ok(body) => items.push((k, body)),
                Err(e) => gone.push((k, Err(e))),
            }
        }
        let (outcome, mut res) = fw::change_batch(h, &tool, items, safety)?;
        res.extend(gone);
        Ok((outcome, res))
    })
    .await?;
    let by: HashMap<String, Result<String, String>> = results.into_iter().collect();
    let results: Vec<Value> = by
        .iter()
        .map(|(k, r)| match r {
            Ok(d) => json!({ "id": k, "ok": true, "detail": d }),
            Err(e) => json!({ "id": k, "ok": false, "error": e }),
        })
        .collect();
    Ok(Json(json!({ "results": results, "check": outcome.check, "message": outcome.message })))
}

async fn change(Path((id, tool, op)): Path<(String, String, String)>, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    if op == "bulk" {
        return bulk(id, tool, b).await;
    }
    let body = fw::Body {
        text: text(&b["text"]),
        old: text(&b["old"]),
        position: num(&b["position"]),
        direction: text(&b["direction"]),
        policy: text(&b["policy"]),
        zone: text(&b["zone"]),
        kind: text(&b["kind"]),
        value: text(&b["value"]),
        on: b["on"].as_bool().unwrap_or(false),
        family: text(&b["family"]),
        table: text(&b["table"]),
        chain: text(&b["chain"]),
        num: num(&b["num"]).unwrap_or(0),
        spec: text(&b["spec"]),
    };
    let safety = b["safety"].as_bool() != Some(false);
    let out = on(id, move |h| fw::change(h, &tool, &op, &body, safety)).await.map_err(|e| {
        // a firewall changed meanwhile: 409, as the old server
        if e.message().contains("changed on the server meanwhile") {
            Fail::conflict(e.message())
        } else {
            e
        }
    })?;
    let mut v = json!({ "check": out.check });
    if !out.message.is_empty() {
        v["message"] = json!(out.message);
    }
    Ok(Json(v))
}
