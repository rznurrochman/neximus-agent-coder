//! The bulk actions of the cluster browser (src/views/bulk.rs is the shared component): Delete for every kind,
//! Rollout restart for Deployments / StatefulSets / DaemonSets, Scale to N for the kinds that scale. One list,
//! `k8s.res`, registered again with the actions of the kind shown. Each object runs the very kubectl command of its
//! own button (cli.rs), the web version's `POST /api/k8s/bulk` too (`args`).
use super::browser;
use super::cli;
use super::model::{Res, Row};
use super::state::st;
use crate::views::bulk::{self, Action, List, Worker};
use std::cell::Cell;

pub const KEY: &str = "k8s.res";

/// The id of an object in the list: "namespace/name", or "name" for a cluster-wide one.
pub fn id_of(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}/{name}")
    }
}

/// (namespace, name) of an id.
pub fn split_id(id: &str) -> (String, String) {
    match id.split_once('/') {
        Some((ns, name)) => (ns.to_string(), name.to_string()),
        None => (String::new(), id.to_string()),
    }
}

/// The kinds the browser offers bulk actions on (events are records, not objects to change).
pub fn has_bulk(res: &Res) -> bool {
    !res.is("events")
}

pub fn restartable(res: &Res) -> bool {
    ["deployments", "statefulsets", "daemonsets"].contains(&res.resource.as_str())
}

pub fn scalable(res: &Res) -> bool {
    ["deployments", "statefulsets", "replicasets"].contains(&res.resource.as_str())
}

/// Namespaces the API server refuses to delete.
pub fn protected_namespace(name: &str) -> bool {
    ["default", "kube-system", "kube-public", "kube-node-lease"].contains(&name)
}

/// What owns an object ("ReplicaSet web-7d9"), from its first owner reference.
pub fn owner(raw: &serde_json::Value) -> Option<String> {
    let o = raw["metadata"]["ownerReferences"].as_array()?.first()?;
    Some(format!("{} {}", o["kind"].as_str()?, o["name"].as_str()?))
}

/// A name that can only be a name on kubectl's command line (never a flag such as `--all`).
pub fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 253 && !n.starts_with('-') && n.chars().all(|c| c.is_ascii_alphanumeric() || "-._:@".contains(c))
}

/// The kubectl command of a bulk action on one object: the same as its own button.
pub fn args(res: &Res, action: &str, ns: &str, name: &str, replicas: Option<u32>) -> Result<Vec<String>, String> {
    if !safe_name(name) || !(ns.is_empty() || safe_name(ns)) {
        return Err(format!("\"{}\" is not a name of an object.", id_of(ns, name)));
    }
    match action {
        "delete" if has_bulk(res) => Ok(cli::delete(&res.resource, name, ns)),
        "restart" if restartable(res) => Ok(cli::rollout("restart", &res.resource, name, ns, 0)),
        "scale" if scalable(res) => Ok(cli::scale(&res.resource, name, ns, replicas.ok_or("The number of replicas must be a whole number, 0 or more.")?)),
        "delete" | "restart" | "scale" => Err(format!("{} cannot be {}.", res.label, if action == "scale" { "scaled" } else if action == "restart" { "restarted" } else { "deleted here" })),
        _ => Err(format!("Unknown action \"{action}\".")),
    }
}

/// Whole-run warnings of a delete, by kind.
pub fn delete_notes(res: &Res) -> Vec<String> {
    match res.resource.as_str() {
        "namespaces" => vec!["Everything in these namespaces is deleted with them.".into()],
        "persistentvolumeclaims" | "persistentvolumes" => vec!["Their data may be deleted too (reclaim policy Delete).".into()],
        "nodes" => vec!["Deleting a node only removes it from the cluster; its pods are scheduled elsewhere.".into()],
        "customresourcedefinitions" => vec!["Every object of these kinds is deleted with them.".into()],
        _ => Vec::new(),
    }
}

/// The first non-empty line kubectl printed ("deployment.apps/web scaled").
pub fn first_line(out: &str) -> String {
    out.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

thread_local! {
    /// the replicas the last "Scale…" asked for
    static REPLICAS: Cell<u32> = const { Cell::new(1) };
    /// "Scale…" asked (until a run ends): before that, the bar counts every object that scales
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

fn row(id: &str) -> Option<Row> {
    let (ns, name) = split_id(id);
    st(|s| s.rows.iter().find(|r| r.namespace == ns && r.name == name).cloned())
}

fn replicas_of(r: &Row) -> i64 {
    r.raw["spec"]["replicas"].as_i64().unwrap_or(1)
}

/// kubectl is taken on the UI thread (the chosen kubeconfig and context); each id runs its command in the run.
fn worker(res: Res, action: &'static str) -> Result<Worker, String> {
    let k = st(|s| s.kubectl_cli()).ok_or_else(|| format!("kubectl is not installed. {}", super::state::install_line("kubectl")))?;
    Ok(Box::new(move |id: &str, _o: &bulk::Opts| {
        let (ns, name) = split_id(id);
        let replicas = (action == "scale").then(|| REPLICAS.with(|r| r.get()));
        let a = args(&res, action, &ns, &name, replicas)?;
        k.text(&a).map(|out| first_line(&out))
    }))
}

/// Registers the list with the actions of the kind shown (again when the kind changes; the selection is kept).
pub fn register(res: &Res) {
    let mut list = List::new(&res.kind.to_lowercase(), &res.label.to_lowercase());
    if has_bulk(res) {
        if restartable(res) {
            let r2 = res.clone();
            list = list.action(
                Action::new("restart", "Restart")
                    .verb("Restarting")
                    .subtitle("kubectl rollout restart: the pods of each are replaced one after the other.")
                    .applies(|id, _| match row(id) {
                        None => Err("gone".into()),
                        Some(r) if r.raw["spec"]["paused"].as_bool() == Some(true) => Err("its rollout is paused".into()),
                        Some(_) => Ok(()),
                    })
                    .run(move |_| worker(r2.clone(), "restart")),
            );
        }
        if scalable(res) {
            let r2 = res.clone();
            let kind = res.label.to_lowercase();
            list = list.action(
                Action::new("scale", "Scale")
                    .verb("Scaling")
                    .before(move |ids| {
                        // the current number when they all have the same, else 1
                        let now: Vec<i64> = ids.iter().filter_map(|i| row(i)).map(|r| replicas_of(&r)).collect();
                        let cur = if !now.is_empty() && now.iter().all(|n| *n == now[0]) { now[0] } else { 1 };
                        let Some(v) = crate::views::prompt(&format!("Scale {} {kind}", ids.len()), "Number of replicas for each (0 stops every pod)", &cur.to_string()) else { return false };
                        match v.trim().parse::<u32>() {
                            Ok(n) => {
                                REPLICAS.with(|r| r.set(n));
                                ASKED.with(|a| a.set(true));
                                true
                            }
                            Err(_) => {
                                crate::views::toast_error("The number of replicas must be a whole number, 0 or more.");
                                false
                            }
                        }
                    })
                    .applies(move |id, _| match row(id) {
                        None => Err("gone".into()),
                        Some(r) if ASKED.with(|a| a.get()) && replicas_of(&r) == REPLICAS.with(|n| n.get()) as i64 => Err(format!("already at {} replicas", replicas_of(&r))),
                        Some(r) => match owner(&r.raw) {
                            Some(o) if r2.is("replicasets") => Err(format!("owned by {o}: scale that instead")),
                            _ => Ok(()),
                        },
                    })
                    .detail(|id, _| row(id).map(|r| format!("{} → {} replicas", replicas_of(&r), REPLICAS.with(|n| n.get()))))
                    .notes(|ids, _| if !ids.is_empty() && REPLICAS.with(|n| n.get()) == 0 { vec!["Scaled to 0: every pod of them stops.".into()] } else { Vec::new() })
                    .run({
                        let r3 = res.clone();
                        move |_| worker(r3.clone(), "scale")
                    }),
            );
        }
        let r2 = res.clone();
        let r3 = res.clone();
        let r4 = res.clone();
        list = list.action(
            Action::new("delete", "Delete")
                .danger()
                .verb("Deleting")
                .subtitle("kubectl delete: deleted objects cannot be brought back.")
                .applies(move |id, _| match row(id) {
                    None => Err("gone".into()),
                    Some(r) if r2.is("namespaces") && protected_namespace(&r.name) => Err("a system namespace: Kubernetes refuses to delete it".into()),
                    Some(r) if r.raw["metadata"]["deletionTimestamp"].is_string() => Err("already being deleted".into()),
                    Some(_) => Ok(()),
                })
                .warn(move |id, _| {
                    let r = row(id)?;
                    match owner(&r.raw) {
                        Some(o) if r3.is("pods") || r3.is("replicasets") || r3.is("jobs") => Some(format!("owned by {o}: a new one takes its place")),
                        _ => None,
                    }
                })
                .notes(move |_, _| delete_notes(&r4))
                .run({
                    let r5 = res.clone();
                    move |_| worker(r5.clone(), "delete")
                }),
        );
    }
    bulk::register(
        KEY,
        list.redraw(browser::render).done(|_| {
            ASKED.with(|a| a.set(false));
            browser::refresh();
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_commands() {
        assert_eq!(id_of("web", "api"), "web/api");
        assert_eq!(id_of("", "node-1"), "node-1");
        assert_eq!(split_id("web/api"), ("web".to_string(), "api".to_string()));
        assert_eq!(split_id("node-1"), (String::new(), "node-1".to_string()));
        let dep = Res::builtin("deployments").unwrap();
        let pods = Res::builtin("pods").unwrap();
        let ev = Res::builtin("events").unwrap();
        assert_eq!(args(&dep, "scale", "web", "api", Some(0)).unwrap(), cli::scale("deployments", "api", "web", 0));
        assert_eq!(args(&dep, "restart", "web", "api", None).unwrap(), cli::rollout("restart", "deployments", "api", "web", 0));
        assert_eq!(args(&pods, "delete", "web", "p", None).unwrap(), cli::delete("pods", "p", "web"));
        assert!(args(&pods, "scale", "web", "p", Some(2)).is_err());
        assert!(args(&pods, "restart", "web", "p", None).is_err());
        assert!(args(&dep, "scale", "web", "api", None).is_err());
        assert!(args(&ev, "delete", "web", "e", None).is_err());
        assert!(args(&dep, "drop", "web", "api", None).is_err());
        // a name that kubectl would read as a flag never gets there
        assert!(args(&pods, "delete", "web", "--all", None).is_err());
        assert!(args(&pods, "delete", "-A", "p", None).is_err());
        assert!(args(&pods, "delete", "web", "a b", None).is_err());
        assert!(safe_name("system:node-1") && !safe_name(""));
        assert!(protected_namespace("kube-system") && !protected_namespace("web"));
        assert_eq!(owner(&serde_json::json!({"metadata": {"ownerReferences": [{"kind": "ReplicaSet", "name": "api-7d9"}]}})), Some("ReplicaSet api-7d9".into()));
        assert_eq!(first_line("\n deployment.apps/api scaled\n"), "deployment.apps/api scaled");
    }
}
