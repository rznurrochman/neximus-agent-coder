//! The Kubernetes page: kubectl and helm against a context of a kubeconfig (src/k8s/: the command lines in cli.rs,
//! what they print read in model.rs). The page holds the choice (kubeconfig, context, namespace) and sends it with
//! every call (`kc` = the id of an added kubeconfig, "" = $KUBECONFIG or ~/.kube/config; `ctx` = a context, "" =
//! the current one); the user's kubeconfig is never changed. Shells are terminal sessions (`/ws/k8s/term`), logs a
//! stream of lines (`/ws/k8s/logs`), port-forwards kubectl processes kept here until stopped or Neximus quits.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{blocking, now_ms, str_of};
use crate::app;
use crate::server::{on_ui, ApiError, ApiResult};
use crate::term::{Launch, Session};
use crate::views::k8s::kube::cli::{self, Chart, Cli, LogOpts, Source, Target};
use crate::views::k8s::kube::model::{self, Res, Tone};
use crate::views::k8s::kube::{browser, bulk as kbulk, state};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use crate::os::process::Child;
use std::sync::{Arc, LazyLock};

pub fn routes() -> Router {
    Router::new()
        .route("/api/k8s/status", get(status))
        .route("/api/k8s/prefs", put(prefs))
        .route("/api/k8s/kubeconfigs", post(kc_add))
        .route("/api/k8s/kubeconfigs/restore", post(kc_restore))
        .route("/api/k8s/kubeconfigs/{id}", delete(kc_remove))
        .route("/api/k8s/contexts", get(contexts))
        .route("/api/k8s/namespaces", get(namespaces))
        .route("/api/k8s/list", get(list))
        .route("/api/k8s/detail", post(detail))
        .route("/api/k8s/change", post(change))
        .route("/api/k8s/bulk", post(bulk))
        .route("/api/k8s/yaml", get(yaml_get))
        .route("/api/k8s/apply", post(apply))
        .route("/api/k8s/metrics", get(metrics))
        .route("/api/k8s/forward-targets", get(forward_targets))
        .route("/api/k8s/forwards", get(forwards).post(forward_start))
        .route("/api/k8s/forwards/{id}", delete(forward_stop))
        .route("/api/k8s/shells", get(shells).post(shell_open))
        .route("/api/k8s/shells/{id}", delete(shell_close))
        .route("/api/k8s/helm/releases", get(helm_releases))
        .route("/api/k8s/helm/show", get(helm_show))
        .route("/api/k8s/helm/change", post(helm_change))
        .route("/api/k8s/helm/repos", get(helm_repos).post(helm_repo_change))
        .route("/api/k8s/helm/search", get(helm_search))
        .route("/ws/k8s/term", get(term_ws))
        .route("/ws/k8s/logs", get(logs_ws))
}

// ---------- the cluster a call talks to ----------

#[derive(serde::Deserialize, Default, Clone)]
struct Scope {
    #[serde(default)]
    kc: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    ns: String,
}

fn scope_of(v: &Value) -> Scope {
    Scope { kc: str_of(v, "kc").into(), ctx: str_of(v, "ctx").into(), ns: str_of(v, "ns").into() }
}

/// The kubeconfig file of an added one ("" = the default, None for kubectl).
async fn kubeconfig_path(kc: &str) -> ApiResult<Option<String>> {
    if kc.is_empty() {
        return Ok(None);
    }
    let id = kc.to_string();
    let path = on_ui(move || state::load_configs().into_iter().find(|c| c.id == id).map(|c| c.path)).await?;
    path.map(Some).ok_or_else(|| ApiError::not_found("This kubeconfig is no longer in the list."))
}

async fn target(s: &Scope) -> ApiResult<Target> {
    Ok(Target { kubeconfig: kubeconfig_path(&s.kc).await?, context: (!s.ctx.is_empty()).then(|| s.ctx.clone()) })
}

async fn kubectl(s: &Scope) -> ApiResult<Cli> {
    let program = crate::agents::which("kubectl").ok_or_else(|| ApiError::bad(format!("kubectl is not installed. {}", state::install_line("kubectl"))))?;
    Ok(Cli { program, globals: target(s).await?.kubectl() })
}

async fn helm(s: &Scope) -> ApiResult<Cli> {
    let program = crate::agents::which("helm").ok_or_else(|| ApiError::bad(format!("helm is not installed. {}", state::install_line("helm"))))?;
    Ok(Cli { program, globals: target(s).await?.helm() })
}

/// Runs a command and gives stdout, or its readable error.
async fn text(k: Cli, args: Vec<String>) -> ApiResult<String> {
    blocking(move || k.text(&args)).await?.map_err(ApiError::bad)
}

fn parse_json(t: &str, what: &str) -> ApiResult<Value> {
    serde_json::from_str(t).map_err(|e| ApiError::bad(format!("{what} gave no JSON: {e}")))
}

// ---------- tools, kubeconfigs, contexts, namespaces ----------

async fn status() -> ApiResult<Json<Value>> {
    let (configs, prefs) = on_ui(|| (state::load_configs(), app::with(|a| a.store.setting(state::PREF_KEY)).filter(|p| p.is_object()).unwrap_or(json!({})))).await?;
    let (path, exists) = state::default_kubeconfig();
    let kinds: Vec<Value> = model::KINDS.iter().map(|k| json!({ "resource": k.0, "kind": k.1, "label": k.2, "namespaced": k.3, "group": k.4 })).collect();
    Ok(Json(json!({
        "kubectl": crate::agents::which("kubectl"), "helm": crate::agents::which("helm"),
        "kubectlHint": crate::views::help::install_hint("kubectl"), "helmHint": crate::views::help::install_hint("helm"),
        "defaultKubeconfig": path.replace(&crate::store::home().to_string_lossy().to_string(), "~"), "defaultExists": exists,
        "configs": configs.iter().map(|c| json!({ "id": c.id, "name": c.name, "path": c.path })).collect::<Vec<_>>(),
        "prefs": prefs, "kinds": kinds, "metricsMissing": cli::METRICS_MISSING,
    })))
}

/// The choices the page remembers for next time (the setting the desktop menu uses: kubeconfig, namespace,
/// kind, auto-refresh, the context of each kubeconfig).
async fn prefs(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let Value::Object(m) = b else { return Err(ApiError::bad("An object of choices.")) };
    on_ui(move || {
        app::with(|a| {
            let mut p = a.store.setting(state::PREF_KEY).filter(|p| p.is_object()).unwrap_or(json!({}));
            for (k, v) in m {
                p[k] = v;
            }
            a.store.set_setting(state::PREF_KEY, &p);
        })
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

/// Adds a kubeconfig file of the Neximus server to the list (the file stays where it is).
async fn kc_add(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let path = str_of(&b, "path").trim().to_string();
    let p2 = path.clone();
    let text = blocking(move || crate::os::fs::read_to_string(&p2)).await?.map_err(|e| ApiError::bad(format!("{path}: {e}")))?;
    if !(text.contains("clusters") || text.contains("contexts")) {
        return Err(ApiError::bad(format!("{path} has no clusters or contexts: it does not look like a kubeconfig file.")));
    }
    let file = std::path::Path::new(&path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
    let name = str_of(&b, "name").trim().to_string();
    let doc = json!({ "id": crate::agents::uuid(), "name": if name.is_empty() { file } else { name }, "path": path, "addedAt": now_ms() });
    let d2 = doc.clone();
    on_ui(move || app::with(|a| a.store.put(state::KC_COLLECTION, d2["id"].as_str().unwrap_or(""), &d2))).await?;
    Ok(Json(doc))
}

/// Takes a kubeconfig out of the list (the file stays); the answer is the saved entry, for Undo.
async fn kc_remove(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let saved = on_ui(move || {
        app::with(|a| {
            let saved = a.store.items(state::KC_COLLECTION).into_iter().find(|x| x["id"].as_str() == Some(id.as_str()));
            if saved.is_some() {
                a.store.delete(state::KC_COLLECTION, &id);
            }
            saved
        })
    })
    .await?
    .ok_or_else(|| ApiError::not_found("No such kubeconfig."))?;
    Ok(Json(json!({ "ok": true, "removed": saved })))
}

async fn kc_restore(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let doc = b["doc"].clone();
    let id = doc["id"].as_str().unwrap_or("").to_string();
    if id.is_empty() || doc["path"].as_str().unwrap_or("").is_empty() {
        return Err(ApiError::bad("Nothing to restore."));
    }
    on_ui(move || app::with(|a| a.store.put(state::KC_COLLECTION, &id, &doc))).await?;
    Ok(Json(json!({ "ok": true })))
}

/// The contexts of a kubeconfig (by name, natural order) and its current one.
async fn contexts(Query(q): Query<Scope>) -> ApiResult<Json<Value>> {
    let k = kubectl(&Scope { ctx: String::new(), ..q }).await?;
    let cfg = parse_json(&text(k, cli::config_view()).await?, "kubectl config view")?;
    let (mut list, current) = model::contexts(&cfg);
    list.sort_by(|a, b| crate::views::sort::natural_cmp(&a.name, &b.name));
    let out: Vec<Value> = list.iter().map(|c| json!({ "name": c.name, "cluster": c.cluster, "user": c.user, "namespace": c.namespace })).collect();
    Ok(Json(json!({ "contexts": out, "current": current, "error": if list.is_empty() { Some("This kubeconfig has no context.") } else { None } })))
}

async fn namespaces(Query(q): Query<Scope>) -> ApiResult<Json<Value>> {
    let k = kubectl(&q).await?;
    let list = parse_json(&text(k, cli::namespaces()).await?, "kubectl")?;
    Ok(Json(json!({ "namespaces": model::namespace_names(&list) })))
}

// ---------- the cluster browser ----------

#[derive(serde::Deserialize, Default)]
struct ListQ {
    #[serde(default)]
    kc: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    resource: String,
    /// a custom resource (plural.group) browsed from the CRDs: its Kind and scope
    #[serde(default)]
    kind: String,
    #[serde(default)]
    namespaced: Option<String>,
    #[serde(default)]
    metrics: Option<String>,
}

fn res_of(resource: &str, kind: &str, namespaced: Option<bool>) -> ApiResult<Res> {
    if let Some(r) = Res::builtin(resource) {
        return Ok(r);
    }
    if resource.is_empty() || !resource.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err(ApiError::bad("Which kind?"));
    }
    Ok(Res { resource: resource.into(), kind: if kind.is_empty() { resource.split('.').next().unwrap_or("").into() } else { kind.into() }, label: kind.into(), namespaced: namespaced.unwrap_or(true) })
}

fn tone_name(t: Tone) -> &'static str {
    match t {
        Tone::Good => "good",
        Tone::Warn => "warn",
        Tone::Bad => "bad",
        Tone::Muted => "muted",
    }
}

/// The table of a kind (`kubectl get -o json`, with `kubectl top` in the CPU / Memory columns of pods and nodes
/// when asked), and what the actions of each row need (containers, ports, replicas, a CRD's kind).
async fn list(Query(q): Query<ListQ>) -> ApiResult<Json<Value>> {
    let res = res_of(&q.resource, &q.kind, q.namespaced.as_deref().map(|v| v != "0" && v != "false"))?;
    let scope = Scope { kc: q.kc.clone(), ctx: q.ctx.clone(), ns: q.ns.clone() };
    let k = kubectl(&scope).await?;
    let ns = q.ns.clone();
    let want_top = q.metrics.as_deref() != Some("0") && (res.is("pods") || res.is("nodes"));
    let r2 = res.clone();
    let (list, fetched) = blocking(move || {
        let list = k.text(&cli::get_list(&r2.resource, &ns, r2.namespaced)).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| format!("kubectl gave no JSON: {e}")));
        let fetched = want_top.then(|| browser::fetch_metrics(&k, &ns, r2.is("pods"), r2.is("nodes")));
        (list, fetched)
    })
    .await?;
    let list = list.map_err(ApiError::bad)?;
    let mut metrics = model::Metrics::default();
    let mut metrics_error = None;
    if let Some(f) = fetched {
        metrics.pods = f.pods;
        metrics.nodes = f.nodes;
        metrics_error = f.error;
    }
    let all = q.ns.is_empty();
    let rows = model::rows(&res, &list, all, &metrics, model::now());
    let columns: Vec<Value> = model::columns(&res, all).iter().map(|c| json!({ "title": c.0, "width": c.1, "right": c.3 > 0.5 })).collect();
    let rows: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut extra = json!({});
            match res.resource.as_str() {
                "pods" => {
                    let info = model::pod_info(&r.raw);
                    extra = json!({ "containers": info.containers, "status": info.status, "ports": model::ports_of(&r.raw) });
                }
                "services" => extra = json!({ "ports": model::ports_of(&r.raw) }),
                "deployments" | "statefulsets" | "replicasets" => extra = json!({ "replicas": r.raw["spec"]["replicas"].as_i64().unwrap_or(1) }),
                "customresourcedefinitions" => {
                    let spec = &r.raw["spec"];
                    extra = json!({ "crd": {
                        "resource": format!("{}.{}", spec["names"]["plural"].as_str().unwrap_or(""), spec["group"].as_str().unwrap_or("")),
                        "kind": spec["names"]["kind"], "namespaced": spec["scope"].as_str() == Some("Namespaced"),
                    } });
                }
                "events" => {
                    let e = model::event_info(&r.raw, model::now());
                    extra = json!({ "text": format!("{} {} on {}\n\n{}\n\nSeen {} time(s), last {} ago.", e.typ, e.reason, e.object, r.raw["message"].as_str().unwrap_or(""), e.count, e.last) });
                }
                "configmaps" => extra = json!({ "text": model::configmap_text(&r.raw) }),
                _ => {}
            }
            // for the bulk actions' dialog (web/js/k8s.js)
            if let Some(o) = kbulk::owner(&r.raw) {
                extra["owner"] = json!(o);
            }
            if r.raw["metadata"]["deletionTimestamp"].is_string() {
                extra["deleting"] = json!(true);
            }
            if r.raw["spec"]["paused"].as_bool() == Some(true) {
                extra["paused"] = json!(true);
            }
            json!({ "name": r.name, "namespace": r.namespace, "cells": r.cells, "tones": r.tones.iter().map(|(c, t)| json!([c, tone_name(*t)])).collect::<Vec<_>>(), "extra": extra })
        })
        .collect();
    Ok(Json(json!({ "resource": res.resource, "kind": res.kind, "namespaced": res.namespaced, "columns": columns, "rows": rows, "metricsError": metrics_error })))
}

/// What the detail pane shows for an object: describe, its events, rollout status / history, a secret's or a
/// config map's data.
async fn detail(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let res = res_of(str_of(&b, "resource"), str_of(&b, "kind"), b["namespaced"].as_bool())?;
    let (name, ns) = (str_of(&b, "name").to_string(), str_of(&b, "namespace").to_string());
    let k = kubectl(&s).await?;
    let t = match str_of(&b, "what") {
        "describe" => text(k, cli::describe(&res.resource, &name, &ns)).await?,
        "events" => model::events_text(&parse_json(&text(k, cli::object_events(&res.kind, &name, &ns)).await?, "kubectl")?, model::now()),
        "rstatus" => text(k, cli::rollout("status", &res.resource, &name, &ns, 0)).await?,
        "rhistory" => text(k, cli::rollout("history", &res.resource, &name, &ns, 0)).await?,
        "data" | "secret" => {
            let mut args = vec!["get".to_string(), res.resource.clone(), name.clone(), "-o".into(), "json".into(), cli::TIMEOUT.into()];
            if !ns.is_empty() {
                args.push(format!("--namespace={ns}"));
            }
            let raw = parse_json(&text(k, args).await?, "kubectl")?;
            if res.is("secrets") {
                model::secret_text(&raw, b["reveal"].as_bool().unwrap_or(false))
            } else {
                model::configmap_text(&raw)
            }
        }
        _ => return Err(ApiError::bad("describe, events, rstatus, rhistory or data")),
    };
    Ok(Json(json!({ "text": t })))
}

/// A change of an object: delete, scale, rollout restart / undo (the page asks first).
async fn change(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let res = res_of(str_of(&b, "resource"), str_of(&b, "kind"), b["namespaced"].as_bool())?;
    let (name, ns) = (str_of(&b, "name").to_string(), str_of(&b, "namespace").to_string());
    let args = match str_of(&b, "act") {
        "delete" => cli::delete(&res.resource, &name, &ns),
        "scale" => {
            let n = b["replicas"].as_u64().or_else(|| b["replicas"].as_str().and_then(|x| x.trim().parse().ok())).ok_or_else(|| ApiError::bad("The number of replicas must be a whole number, 0 or more."))?;
            cli::scale(&res.resource, &name, &ns, n as u32)
        }
        "restart" => cli::rollout("restart", &res.resource, &name, &ns, 0),
        "undo" => cli::rollout("undo", &res.resource, &name, &ns, b["revision"].as_u64().unwrap_or(0) as u32),
        _ => return Err(ApiError::bad("delete, scale, restart or undo")),
    };
    let out = text(kubectl(&s).await?, args).await?;
    Ok(Json(json!({ "ok": true, "message": out.lines().find(|l| !l.trim().is_empty()).unwrap_or("Done").trim() })))
}

const BULK_MAX: usize = 500;

/// Bulk delete / rollout restart / scale (web/js/bulk.js): each id ("namespace/name", or "name" for a cluster-wide
/// object) runs the kubectl command of its own button (src/k8s/bulk.rs), one after the other.
async fn bulk(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let res = res_of(str_of(&b, "resource"), str_of(&b, "kind"), b["namespaced"].as_bool())?;
    let action = str_of(&b, "action").to_string();
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(ApiError::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    let replicas = b["replicas"].as_u64().or_else(|| b["replicas"].as_str().and_then(|x| x.trim().parse().ok())).map(|n| n.min(u32::MAX as u64) as u32);
    // an action this kind has not (or scale without a number) is refused before anything runs
    kbulk::args(&res, &action, "", "probe", replicas).map_err(ApiError::bad)?;
    let k = kubectl(&s).await?;
    let results = blocking(move || {
        ids.iter()
            .map(|id| {
                let (ns, name) = kbulk::split_id(id);
                match kbulk::args(&res, &action, &ns, &name, replicas).and_then(|a| k.text(&a)) {
                    Ok(out) => json!({ "id": id, "ok": true, "detail": kbulk::first_line(&out) }),
                    Err(e) => json!({ "id": id, "ok": false, "error": e }),
                }
            })
            .collect::<Vec<_>>()
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

// ---------- YAML ----------

#[derive(serde::Deserialize, Default)]
struct ObjQ {
    #[serde(default)]
    kc: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    resource: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: String,
}

async fn yaml_get(Query(q): Query<ObjQ>) -> ApiResult<Json<Value>> {
    let s = Scope { kc: q.kc.clone(), ctx: q.ctx.clone(), ns: String::new() };
    let y = text(kubectl(&s).await?, cli::get_yaml(&q.resource, &q.name, &q.namespace)).await?;
    Ok(Json(json!({ "yaml": model::strip_managed_fields(&y) })))
}

/// Diff, dry run or apply of the editor's YAML (`yaml`) or of a file / folder / kustomization of the server (`path`).
async fn apply(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let k = kubectl(&s).await?;
    let mode = str_of(&b, "mode").to_string();
    let mut temp = None;
    let (src, what) = if let Some(y) = b["yaml"].as_str() {
        if y.trim().is_empty() {
            return Err(ApiError::bad("The editor is empty."));
        }
        if let Err(e) = model::check_yaml(y) {
            return Ok(Json(json!({ "ok": false, "title": "YAML error", "text": format!("The YAML does not parse: {e}") })));
        }
        let p = state::write_temp(&format!("edit-{}.yaml", crate::agents::uuid()), y)?;
        temp = Some(p.clone());
        (Source::File(p), "the editor".to_string())
    } else {
        let path = str_of(&b, "path").trim().to_string();
        if path.is_empty() {
            return Err(ApiError::bad("Type a file or a folder first."));
        }
        let p = std::path::Path::new(&path);
        if !p.nx_exists() {
            return Err(ApiError::bad(format!("{path} does not exist.")));
        }
        if b["kustomize"].as_bool().unwrap_or(false) {
            if !p.nx_is_dir() {
                return Err(ApiError::bad("Kustomize needs a folder with a kustomization.yaml."));
            }
            (Source::Kustomize(path.clone()), format!("{path} (kustomize)"))
        } else if p.nx_is_dir() {
            let recursive = b["recursive"].as_bool().unwrap_or(false);
            (Source::Dir { path: path.clone(), recursive }, format!("{path}{}", if recursive { " (with subfolders)" } else { "" }))
        } else {
            (Source::File(path.clone()), path)
        }
    };
    let args = match mode.as_str() {
        "diff" => cli::diff(&src),
        "dry" => cli::apply(&src, true),
        "apply" => cli::apply(&src, false),
        _ => return Err(ApiError::bad("diff, dry or apply")),
    };
    let r = blocking(move || k.run(&args)).await?;
    if let Some(t) = temp {
        let _ = crate::os::fs::remove_file(t);
    }
    let (ok, title, text) = match (mode.as_str(), r) {
        // kubectl diff: 0 no differences, 1 differences, more: an error
        ("diff", Ok(o)) if o.code == 0 => (true, "Diff".to_string(), format!("No differences: the cluster already matches {what}.")),
        ("diff", Ok(o)) if o.code == 1 => (true, format!("Diff of {what} (- in the cluster, + after apply)"), o.stdout),
        ("diff", Ok(o)) => (false, "Diff failed".into(), cli::friendly_error(&o.message())),
        (m, Ok(o)) => {
            let title = if m == "dry" { "Dry run (server): nothing was saved" } else { "Apply" };
            if o.ok() {
                (true, title.to_string(), format!("{}{}", o.stdout, o.stderr))
            } else {
                (false, format!("{title}: failed"), cli::friendly_error(&o.message()))
            }
        }
        (_, Err(e)) => (false, "Failed".into(), e),
    };
    Ok(Json(json!({ "ok": ok, "title": title, "text": text })))
}

// ---------- metrics ----------

async fn metrics(Query(q): Query<Scope>) -> ApiResult<Json<Value>> {
    let k = kubectl(&q).await?;
    let ns = q.ns.clone();
    let f = blocking(move || browser::fetch_metrics(&k, &ns, true, true)).await?;
    let mut nodes: Vec<Value> = f.nodes.iter().map(|(n, u)| json!({ "name": n, "cpuM": u.cpu_m, "cpuPct": u.cpu_pct, "cpu": model::fmt_cpu(u.cpu_m), "mem": model::fmt_bytes(u.mem), "memPct": u.mem_pct })).collect();
    nodes.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let mut pods: Vec<Value> = f.pods.iter().map(|((ns, n), (c, m))| json!({ "namespace": ns, "name": n, "cpuM": c, "cpu": model::fmt_cpu(*c), "memBytes": m, "mem": model::fmt_bytes(*m) })).collect();
    pods.sort_by(|a, b| b["cpuM"].as_u64().cmp(&a["cpuM"].as_u64()));
    Ok(Json(json!({ "nodes": nodes, "pods": pods, "error": f.error })))
}

// ---------- port-forwards ----------

struct Fwd {
    id: String,
    target: String,
    ns: String,
    local: u16,
    remote: u16,
    child: Option<Child>,
    /// what kubectl printed (the last lines)
    log: Arc<std::sync::Mutex<Vec<String>>>,
    ended: Option<String>,
    started: i64,
}

static FWD: LazyLock<Mutex<Vec<Fwd>>> = LazyLock::new(|| Mutex::new(Vec::new()));

async fn forward_targets(Query(q): Query<Scope>) -> ApiResult<Json<Value>> {
    let list = parse_json(&text(kubectl(&q).await?, cli::forward_targets(&q.ns)).await?, "kubectl")?;
    let t: Vec<Value> = model::forward_targets(&list).iter().map(|x| json!({ "kind": x.kind, "name": x.name, "namespace": x.namespace, "ports": x.ports, "label": x.label(q.ns.is_empty()) })).collect();
    Ok(Json(json!({ "targets": t })))
}

/// The forwards, with the ones whose kubectl ended saying why (as the desktop tab's timer does).
fn forwards_json() -> Value {
    let mut f = FWD.lock();
    for x in f.iter_mut() {
        if let Some(c) = x.child.as_mut() {
            if let Ok(Some(status)) = c.try_wait() {
                let last = x.log.lock().unwrap().iter().rev().find(|l| l.to_lowercase().contains("error")).cloned();
                x.ended = Some(match last {
                    Some(l) => cli::friendly_error(&l),
                    None => format!("kubectl port-forward ended ({status})"),
                });
                x.child = None;
            }
        }
    }
    Value::Array(
        f.iter()
            .map(|x| {
                let log = x.log.lock().unwrap().clone();
                let ready = log.iter().any(|l| model::forwarding_port(l).is_some());
                json!({ "id": x.id, "target": x.target, "namespace": x.ns, "local": x.local, "remote": x.remote, "ready": ready, "ended": x.ended, "started": x.started, "log": log })
            })
            .collect(),
    )
}

async fn forwards() -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "forwards": forwards_json() })))
}

async fn forward_start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let target = str_of(&b, "target").to_string();
    if !(target.starts_with("pod/") || target.starts_with("service/")) {
        return Err(ApiError::bad("Pick a service or a pod first."));
    }
    let port = |k: &str| b[k].as_u64().or_else(|| b[k].as_str().and_then(|x| x.trim().parse().ok())).filter(|p| (1..=65535).contains(p)).map(|p| p as u16);
    let remote = port("remote").ok_or_else(|| ApiError::bad("Type the port in the cluster (1-65535)."))?;
    let local = match b.get("local") {
        None | Some(Value::Null) => model::default_local_port(remote),
        Some(Value::String(x)) if x.trim().is_empty() => model::default_local_port(remote),
        _ => port("local").ok_or_else(|| ApiError::bad("The local port must be 1-65535."))?,
    };
    if FWD.lock().iter().any(|x| x.local == local && x.ended.is_none()) || std::net::TcpListener::bind(("127.0.0.1", local)).is_err() {
        return Err(ApiError::bad(format!("Local port {local} is already in use: pick another one.")));
    }
    if local < 1024 {
        return Err(ApiError::bad("Ports below 1024 need root: pick a local port of 1024 or more."));
    }
    let k = kubectl(&s).await?;
    let args = cli::port_forward(&target, &s.ns, local, remote);
    // spawned on the app's thread: its parent-death signal ends it with Neximus
    let mut child = on_ui(move || k.spawn(&args)).await?.map_err(ApiError::bad)?;
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
        let l = log.clone();
        std::thread::spawn(move || {
            cli::read_lines(stream, |line| {
                if line.trim().is_empty() || line.starts_with("Handling connection") {
                    return;
                }
                let mut l = l.lock().unwrap();
                l.push(line.to_string());
                if l.len() > 30 {
                    l.remove(0);
                }
            })
        });
    }
    let id = crate::agents::uuid();
    FWD.lock().push(Fwd { id: id.clone(), target: target.clone(), ns: s.ns.clone(), local, remote, child: Some(child), log, ended: None, started: now_ms() });
    Ok(Json(json!({ "ok": true, "id": id, "message": format!("Forwarding 127.0.0.1:{local} of the Neximus server → {target}:{remote}") })))
}

async fn forward_stop(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let child = {
        let mut f = FWD.lock();
        let i = f.iter().position(|x| x.id == id).ok_or_else(|| ApiError::not_found("No such port-forward."))?;
        f.remove(i).child
    };
    if let Some(mut c) = child {
        let _ = blocking(move || {
            let _ = c.kill();
            let _ = c.wait();
        })
        .await;
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------- shells ----------

struct Shell {
    id: String,
    title: String,
    command: String,
    session: Arc<Session>,
}

static SHELLS: LazyLock<Mutex<Vec<Shell>>> = LazyLock::new(|| Mutex::new(Vec::new()));

async fn shells() -> ApiResult<Json<Value>> {
    let list: Vec<Value> = SHELLS.lock().iter().map(|s| json!({ "id": s.id, "title": s.title, "command": s.command, "live": s.session.is_live() })).collect();
    Ok(Json(json!({ "shells": list })))
}

/// A shell in a container of a pod (bash when it is there, sh otherwise, or the command given).
async fn shell_open(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let (pod, ns, container, command) = (str_of(&b, "pod").to_string(), str_of(&b, "namespace").to_string(), str_of(&b, "container").to_string(), str_of(&b, "command").to_string());
    if pod.is_empty() {
        return Err(ApiError::bad("Which pod?"));
    }
    let k = kubectl(&s).await?;
    let argv = k.argv(&cli::exec(&pod, &ns, &container, &command));
    let launch = Launch {
        program: argv[0].clone(),
        args: argv[1..].to_vec(),
        cwd: crate::store::home().to_string_lossy().into_owned(),
        env: Vec::new(),
        banner: format!("\x1b[2m$ {}\x1b[0m\r\n", cli::shell_line(&argv)),
    };
    let session = blocking(move || Session::spawn(launch, 120, 32)).await??;
    let id = crate::agents::uuid();
    let title = if container.is_empty() { pod.clone() } else { format!("{pod} ({container})") };
    SHELLS.lock().push(Shell { id: id.clone(), title: title.clone(), command: if command.trim().is_empty() { "bash (or sh)".into() } else { command.trim().to_string() }, session });
    Ok(Json(json!({ "ok": true, "id": id, "title": title })))
}

async fn shell_close(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let s = {
        let mut list = SHELLS.lock();
        let i = list.iter().position(|x| x.id == id).ok_or_else(|| ApiError::not_found("No such shell."))?;
        list.remove(i)
    };
    s.session.stop();
    Ok(Json(json!({ "ok": true })))
}

async fn term_ws(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    let session = SHELLS.lock().iter().find(|s| s.id == id).map(|s| s.session.clone());
    ws.on_upgrade(move |socket| crate::server::ws::terminal(socket, session))
}

// ---------- logs: kubectl logs, lines as they come ----------

#[derive(serde::Deserialize, Default)]
struct LogQ {
    #[serde(default)]
    kc: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    pod: String,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    follow: Option<String>,
    #[serde(default)]
    previous: Option<String>,
    #[serde(default)]
    timestamps: Option<String>,
    #[serde(default)]
    tail: Option<String>,
}

/// `{t:"lines", d:[...]}` as kubectl prints them (batched), then `{t:"end", d: why}`. The stream ends when the
/// page closes the socket (kubectl is killed).
async fn logs_ws(ws: WebSocketUpgrade, Query(q): Query<LogQ>) -> Response {
    let on = |v: &Option<String>| v.as_deref().is_some_and(|x| x == "1" || x == "true");
    let o = LogOpts { container: q.container.clone(), follow: on(&q.follow), previous: on(&q.previous), timestamps: on(&q.timestamps), tail: q.tail.as_deref().and_then(|t| t.trim().parse().ok()) };
    let k = kubectl(&Scope { kc: q.kc.clone(), ctx: q.ctx.clone(), ns: String::new() }).await;
    let (pod, ns) = (q.pod.clone(), q.namespace.clone());
    ws.on_upgrade(move |socket| stream_logs(socket, k, pod, ns, o))
}

fn end_msg(why: String) -> Message {
    Message::Text(json!({ "t": "end", "d": why }).to_string().into())
}

async fn stream_logs(mut socket: WebSocket, k: ApiResult<Cli>, pod: String, ns: String, o: LogOpts) {
    let k = match k {
        Ok(k) => k,
        Err(e) => {
            let _ = socket.send(end_msg(e.1)).await;
            return;
        }
    };
    if pod.is_empty() {
        let _ = socket.send(end_msg("Pick a pod first: Logs on a pod in the Cluster tab.".into())).await;
        return;
    }
    let args = cli::logs(&pod, &ns, &o);
    // spawned on the app's thread: its parent-death signal ends it with Neximus
    let mut child = match on_ui(move || k.spawn(&args)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            let _ = socket.send(end_msg(e)).await;
            return;
        }
        Err(e) => {
            let _ = socket.send(end_msg(e.1)).await;
            return;
        }
    };
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<String, String>>();
    std::thread::spawn(move || {
        if let Some(out) = out {
            cli::read_lines(out, |line| {
                let _ = tx.send(Ok(line.to_string()));
            });
        }
        let mut msg = String::new();
        if let Some(mut e) = err {
            use std::io::Read;
            let _ = e.read_to_string(&mut msg);
        }
        let _ = tx.send(Err(if msg.trim().is_empty() { "ended".into() } else { cli::friendly_error(&msg) }));
    });
    loop {
        tokio::select! {
            got = rx.recv() => match got {
                Some(Ok(first)) => {
                    let mut batch = vec![first];
                    let mut end = None;
                    while batch.len() < 2000 {
                        match rx.try_recv() {
                            Ok(Ok(l)) => batch.push(l),
                            Ok(Err(e)) => {
                                end = Some(e);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    if socket.send(Message::Text(json!({ "t": "lines", "d": batch }).to_string().into())).await.is_err() {
                        break;
                    }
                    if let Some(e) = end {
                        let _ = socket.send(end_msg(e)).await;
                        break;
                    }
                }
                Some(Err(e)) => {
                    let _ = socket.send(end_msg(e)).await;
                    break;
                }
                None => break,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = tokio::task::spawn_blocking(move || {
        let _ = child.kill();
        let _ = child.wait();
    })
    .await;
}

// ---------- Helm ----------

#[derive(serde::Deserialize, Default)]
struct HelmQ {
    #[serde(default)]
    kc: String,
    #[serde(default)]
    ctx: String,
    #[serde(default)]
    ns: String,
    #[serde(default)]
    all: Option<String>,
    #[serde(default)]
    release: String,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    what: String,
    #[serde(default)]
    q: String,
}

impl HelmQ {
    fn scope(&self) -> Scope {
        Scope { kc: self.kc.clone(), ctx: self.ctx.clone(), ns: self.ns.clone() }
    }
}

async fn helm_releases(Query(q): Query<HelmQ>) -> ApiResult<Json<Value>> {
    let h = helm(&q.scope()).await?;
    let ns = if q.all.as_deref() == Some("1") { String::new() } else { q.ns.clone() };
    let t = text(h, cli::helm_list(&ns)).await?;
    let rel = model::parse_releases(&t).map_err(ApiError::bad)?;
    let out: Vec<Value> = rel
        .iter()
        .map(|r| json!({ "name": r.name, "namespace": r.namespace, "revision": r.revision, "updated": r.updated, "status": r.status, "chart": r.chart, "chartName": r.chart_name(), "appVersion": r.app_version, "tone": tone_name(r.tone()) }))
        .collect();
    Ok(Json(json!({ "releases": out })))
}

/// Status, values, all values or the history of a release (the output pane of the Helm tab).
async fn helm_show(Query(q): Query<HelmQ>) -> ApiResult<Json<Value>> {
    let h = helm(&q.scope()).await?;
    let (rel, ns) = (q.release.as_str(), q.namespace.as_str());
    let out = match q.what.as_str() {
        "status" => text(h, cli::helm_status(rel, ns)).await?,
        "values" | "allvalues" | "rawvalues" => {
            let t = text(h, cli::helm_values(rel, ns, q.what == "allvalues")).await?;
            if q.what == "rawvalues" {
                return Ok(Json(json!({ "text": if t.trim() == "null" { String::new() } else { t } })));
            }
            if t.trim().is_empty() || t.trim() == "null" {
                "No values were given (the chart's defaults are used): All values shows them.".into()
            } else {
                t
            }
        }
        "history" => {
            let revs = model::parse_history(&text(h, cli::helm_history(rel, ns)).await?).map_err(ApiError::bad)?;
            let list: Vec<Value> = revs.iter().map(|r| json!({ "revision": r.revision, "updated": r.updated, "status": r.status, "chart": r.chart, "appVersion": r.app_version, "description": r.description })).collect();
            return Ok(Json(json!({ "text": model::history_text(&revs), "revisions": list })));
        }
        _ => return Err(ApiError::bad("status, values, allvalues or history")),
    };
    Ok(Json(json!({ "text": out })))
}

/// Upgrade, install, rollback, uninstall: the output of helm (the page asks first).
async fn helm_change(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s = scope_of(&b);
    let h = helm(&s).await?;
    let (rel, ns) = (str_of(&b, "release").trim().to_string(), str_of(&b, "namespace").trim().to_string());
    let mut temp = None;
    let args = match str_of(&b, "act") {
        "uninstall" => cli::helm_uninstall(&rel, &ns),
        "rollback" => cli::helm_rollback(&rel, &ns, b["revision"].as_u64().filter(|r| *r > 0).ok_or_else(|| ApiError::bad("Pick the revision to go back to."))? as u32),
        a @ ("install" | "upgrade") => {
            let chart = str_of(&b, "chart").trim().to_string();
            if a == "install" && !model::valid_name(&rel) {
                return Err(ApiError::bad("The release name must be lowercase letters, digits, '-' or '.', at most 53 characters."));
            }
            if chart.is_empty() || ns.is_empty() {
                return Err(ApiError::bad("Type the chart and the namespace."));
            }
            // the values: the file given, then the inline YAML in a private temp file
            let mut values = Vec::new();
            let file = str_of(&b, "file").trim().to_string();
            if !file.is_empty() {
                if !std::path::Path::new(&file).nx_is_file() {
                    return Err(ApiError::bad(format!("{file} does not exist.")));
                }
                values.push(file);
            }
            let inline_raw = str_of(&b, "values");
            let inline = inline_raw.lines().filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n");
            if !inline.trim().is_empty() {
                model::check_yaml(inline_raw).map_err(|e| ApiError::bad(format!("The values do not parse as YAML: {e}")))?;
                let p = state::write_temp(&format!("values-{}.yaml", crate::agents::uuid()), inline_raw)?;
                temp = Some(p.clone());
                values.push(p);
            }
            let c = Chart {
                release: rel.clone(),
                chart,
                namespace: ns.clone(),
                version: str_of(&b, "version").into(),
                values,
                reuse_values: a == "upgrade" && b["reuse"].as_bool().unwrap_or(false),
                create_namespace: a == "install" && b["createNamespace"].as_bool().unwrap_or(false),
            };
            if a == "install" {
                cli::helm_install(&c)
            } else {
                cli::helm_upgrade(&c)
            }
        }
        _ => return Err(ApiError::bad("install, upgrade, rollback or uninstall")),
    };
    let r = blocking(move || h.text(&args)).await?;
    if let Some(t) = temp {
        let _ = crate::os::fs::remove_file(t);
    }
    Ok(Json(match r {
        Ok(t) => json!({ "ok": true, "text": t }),
        Err(e) => json!({ "ok": false, "text": e }),
    }))
}

async fn helm_repos(Query(q): Query<Scope>) -> ApiResult<Json<Value>> {
    let t = text(helm(&q).await?, cli::helm_repo_list()).await.unwrap_or_default();
    let repos: Vec<Value> = model::parse_repos(&t).into_iter().map(|(n, u)| json!({ "name": n, "url": u })).collect();
    Ok(Json(json!({ "repos": repos })))
}

async fn helm_repo_change(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let h = helm(&scope_of(&b)).await?;
    let (name, url) = (str_of(&b, "name").trim().to_string(), str_of(&b, "url").trim().to_string());
    let args = match str_of(&b, "act") {
        "add" => {
            if !model::valid_name(&name) || !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("oci://")) {
                return Err(ApiError::bad("Give a name (lowercase letters, digits, '-') and an http(s):// URL."));
            }
            cli::helm_repo_add(&name, &url)
        }
        "update" => cli::helm_repo_update(),
        "remove" => cli::helm_repo_remove(&name),
        _ => return Err(ApiError::bad("add, update or remove")),
    };
    let t = text(h, args).await?;
    Ok(Json(json!({ "ok": true, "text": t.trim() })))
}

async fn helm_search(Query(q): Query<HelmQ>) -> ApiResult<Json<Value>> {
    let term = q.q.rsplit('/').next().unwrap_or("").to_string();
    let t = text(helm(&q.scope()).await?, cli::helm_search(&term)).await?;
    let hits: Vec<Value> = model::parse_search(&t).into_iter().map(|(n, v, a, d)| json!({ "name": n, "version": v, "appVersion": a, "description": d })).collect();
    Ok(Json(json!({ "charts": hits })))
}
