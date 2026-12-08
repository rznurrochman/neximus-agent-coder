//! What the Kubernetes menu reads from kubectl and helm: the kinds of the side list, the rows of their tables (from
//! `kubectl get -o json`), contexts, `kubectl top`, helm releases, history and repositories, secrets, YAML.
use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;

/// A kind of resource the browser lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Res {
    /// for kubectl get (plural, or plural.group for a custom resource)
    pub resource: String,
    /// the Kind of its objects (events' involvedObject.kind)
    pub kind: String,
    pub label: String,
    pub namespaced: bool,
}

/// (resource, Kind, label, namespaced, group of the side list)
pub const KINDS: &[(&str, &str, &str, bool, &str)] = &[
    ("pods", "Pod", "Pods", true, "Workloads"),
    ("deployments", "Deployment", "Deployments", true, "Workloads"),
    ("statefulsets", "StatefulSet", "StatefulSets", true, "Workloads"),
    ("daemonsets", "DaemonSet", "DaemonSets", true, "Workloads"),
    ("replicasets", "ReplicaSet", "ReplicaSets", true, "Workloads"),
    ("jobs", "Job", "Jobs", true, "Workloads"),
    ("cronjobs", "CronJob", "CronJobs", true, "Workloads"),
    ("services", "Service", "Services", true, "Network"),
    ("ingresses", "Ingress", "Ingresses", true, "Network"),
    ("configmaps", "ConfigMap", "ConfigMaps", true, "Config"),
    ("secrets", "Secret", "Secrets", true, "Config"),
    ("persistentvolumeclaims", "PersistentVolumeClaim", "PVCs", true, "Storage"),
    ("persistentvolumes", "PersistentVolume", "PVs", false, "Storage"),
    ("nodes", "Node", "Nodes", false, "Cluster"),
    ("namespaces", "Namespace", "Namespaces", false, "Cluster"),
    ("events", "Event", "Events", true, "Cluster"),
    ("customresourcedefinitions", "CustomResourceDefinition", "CRDs", false, "Cluster"),
];

impl Res {
    pub fn builtin(resource: &str) -> Option<Res> {
        KINDS.iter().find(|k| k.0 == resource).map(|k| Res { resource: k.0.into(), kind: k.1.into(), label: k.2.into(), namespaced: k.3 })
    }

    pub fn is(&self, resource: &str) -> bool {
        self.resource == resource
    }

    pub fn custom(&self) -> bool {
        Res::builtin(&self.resource).is_none()
    }
}

/// How a cell reads: its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Muted,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub name: String,
    pub namespace: String,
    pub cells: Vec<String>,
    /// coloured cells: (column, tone)
    pub tones: Vec<(usize, Tone)>,
    pub raw: Value,
}

impl Row {
    pub fn key(&self) -> (String, String) {
        (self.namespace.clone(), self.name.clone())
    }

    #[cfg(test)]
    pub fn tone(&self, col: usize) -> Option<Tone> {
        self.tones.iter().find(|t| t.0 == col).map(|t| t.1)
    }

    /// The text the filter looks in.
    pub fn haystack(&self) -> String {
        self.cells.join(" ").to_lowercase()
    }
}

// ---------- small readers ----------

fn st(v: &Value, path: &[&str]) -> String {
    let mut c = v;
    for p in path {
        c = &c[*p];
    }
    match c {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn num(v: &Value, path: &[&str]) -> i64 {
    let mut c = v;
    for p in path {
        c = &c[*p];
    }
    c.as_i64().or_else(|| c.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn arr<'a>(v: &'a Value, path: &[&str]) -> &'a [Value] {
    let mut c = v;
    for p in path {
        c = &c[*p];
    }
    c.as_array().map(|a| a.as_slice()).unwrap_or(&[])
}

fn or_none(s: String) -> String {
    if s.is_empty() {
        "<none>".into()
    } else {
        s
    }
}

// ---------- time ----------

/// Seconds since 1970 of an RFC 3339 time ("2026-11-15T10:00:00Z", with fractions or an offset).
pub fn parse_time(t: &str) -> Option<i64> {
    let t = t.trim();
    if t.len() < 19 {
        return None;
    }
    let n = |a: usize, b: usize| t.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, s) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    let mut rest = &t[19..];
    if let Some(r) = rest.strip_prefix('.') {
        let digits = r.chars().take_while(|c| c.is_ascii_digit()).count();
        rest = &r[digits..];
    }
    let rest = rest.trim();
    let offset = if rest.is_empty() || rest == "Z" || rest.starts_with("UTC") || rest.starts_with("+0000") {
        0
    } else if rest.len() >= 5 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let hh: i64 = rest.get(1..3)?.parse().ok()?;
        let mm: i64 = rest.get(rest.len() - 2..)?.parse().ok()?;
        sign * (hh * 3600 + mm * 60)
    } else {
        0
    };
    // days from civil (Howard Hinnant)
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + s - offset)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A duration as kubectl writes ages (its HumanDuration): 45s, 3m20s, 25m, 5h12m, 20h, 3d4h, 120d, 3y20d.
pub fn human(secs: i64) -> String {
    let s = secs.max(0);
    if s < 120 {
        return format!("{s}s");
    }
    let m = s / 60;
    if m < 10 {
        return if s % 60 == 0 { format!("{m}m") } else { format!("{m}m{}s", s % 60) };
    }
    if m < 180 {
        return format!("{m}m");
    }
    let h = m / 60;
    if h < 8 {
        return if m % 60 == 0 { format!("{h}h") } else { format!("{h}h{}m", m % 60) };
    }
    if h < 48 {
        return format!("{h}h");
    }
    let d = h / 24;
    if h < 24 * 8 {
        return if h % 24 == 0 { format!("{d}d") } else { format!("{d}d{}h", h % 24) };
    }
    if d < 365 * 2 {
        return format!("{d}d");
    }
    let y = d / 365;
    if d < 365 * 8 {
        return if d % 365 == 0 { format!("{y}y") } else { format!("{y}y{}d", d % 365) };
    }
    format!("{y}y")
}

/// The age of a timestamp at `now`, or "" when there is none.
pub fn age(ts: &str, now: i64) -> String {
    parse_time(ts).map(|t| human(now - t)).unwrap_or_default()
}

// ---------- tables ----------

/// The columns of a kind's table: (header, width, fill share, align). `all_ns` adds the Namespace column.
pub fn columns(res: &Res, all_ns: bool) -> Vec<(&'static str, f32, f32, f32)> {
    let mut c: Vec<(&'static str, f32, f32, f32)> = vec![("Name", 220.0, 1.0, 0.0)];
    if res.namespaced && all_ns {
        c.push(("Namespace", 130.0, 0.0, 0.0));
    }
    let rest: &[(&'static str, f32, f32, f32)] = match res.resource.as_str() {
        "pods" => &[("Ready", 60.0, 0.0, 0.0), ("Status", 140.0, 0.0, 0.0), ("Restarts", 110.0, 0.0, 0.0), ("CPU", 110.0, 0.0, 0.0), ("Memory", 120.0, 0.0, 0.0), ("Node", 130.0, 0.0, 0.0), ("IP", 110.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "deployments" => &[("Ready", 70.0, 0.0, 0.0), ("Up-to-date", 80.0, 0.0, 1.0), ("Available", 80.0, 0.0, 1.0), ("Images", 220.0, 0.6, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "statefulsets" => &[("Ready", 70.0, 0.0, 0.0), ("Images", 220.0, 0.6, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "daemonsets" => &[("Desired", 70.0, 0.0, 1.0), ("Current", 70.0, 0.0, 1.0), ("Ready", 60.0, 0.0, 1.0), ("Up-to-date", 80.0, 0.0, 1.0), ("Available", 80.0, 0.0, 1.0), ("Age", 60.0, 0.0, 1.0)],
        "replicasets" => &[("Desired", 70.0, 0.0, 1.0), ("Current", 70.0, 0.0, 1.0), ("Ready", 60.0, 0.0, 1.0), ("Owner", 180.0, 0.4, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "jobs" => &[("Status", 90.0, 0.0, 0.0), ("Completions", 90.0, 0.0, 0.0), ("Duration", 80.0, 0.0, 1.0), ("Age", 60.0, 0.0, 1.0)],
        "cronjobs" => &[("Schedule", 120.0, 0.0, 0.0), ("Suspend", 70.0, 0.0, 0.0), ("Active", 60.0, 0.0, 1.0), ("Last schedule", 100.0, 0.0, 1.0), ("Age", 60.0, 0.0, 1.0)],
        "services" => &[("Type", 100.0, 0.0, 0.0), ("Cluster IP", 120.0, 0.0, 0.0), ("External IP", 130.0, 0.0, 0.0), ("Ports", 180.0, 0.5, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "ingresses" => &[("Class", 90.0, 0.0, 0.0), ("Hosts", 220.0, 0.6, 0.0), ("Address", 130.0, 0.0, 0.0), ("Ports", 70.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "configmaps" => &[("Data", 60.0, 0.0, 1.0), ("Age", 60.0, 0.0, 1.0)],
        "secrets" => &[("Type", 240.0, 0.4, 0.0), ("Data", 60.0, 0.0, 1.0), ("Age", 60.0, 0.0, 1.0)],
        "persistentvolumeclaims" => &[("Status", 80.0, 0.0, 0.0), ("Volume", 200.0, 0.4, 0.0), ("Capacity", 80.0, 0.0, 1.0), ("Access", 80.0, 0.0, 0.0), ("Storage class", 120.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "persistentvolumes" => &[("Capacity", 80.0, 0.0, 1.0), ("Access", 80.0, 0.0, 0.0), ("Reclaim", 80.0, 0.0, 0.0), ("Status", 80.0, 0.0, 0.0), ("Claim", 200.0, 0.4, 0.0), ("Storage class", 120.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "nodes" => &[("Status", 120.0, 0.0, 0.0), ("Roles", 120.0, 0.0, 0.0), ("CPU", 130.0, 0.0, 0.0), ("Memory", 130.0, 0.0, 0.0), ("Version", 100.0, 0.0, 0.0), ("Internal IP", 120.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "namespaces" => &[("Status", 100.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        "events" => &[("Type", 70.0, 0.0, 0.0), ("Reason", 130.0, 0.0, 0.0), ("Object", 200.0, 0.0, 0.0), ("Message", 300.0, 1.2, 0.0), ("Count", 50.0, 0.0, 1.0), ("Last seen", 70.0, 0.0, 1.0)],
        "customresourcedefinitions" => &[("Group", 180.0, 0.4, 0.0), ("Kind", 140.0, 0.0, 0.0), ("Scope", 90.0, 0.0, 0.0), ("Versions", 100.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
        _ => &[("Status", 120.0, 0.0, 0.0), ("Age", 60.0, 0.0, 1.0)],
    };
    c.extend_from_slice(rest);
    // room for the header (a right-aligned one is cut on its left otherwise)
    for col in c.iter_mut() {
        col.1 = col.1.max(col.0.chars().count() as f32 * 8.5 + 30.0);
    }
    c
}

/// Pod and node usage from `kubectl top`, to fill the CPU / Memory columns.
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// (namespace, pod) -> (millicores, bytes)
    pub pods: HashMap<(String, String), (u64, u64)>,
    pub nodes: HashMap<String, NodeUse>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeUse {
    pub cpu_m: u64,
    pub cpu_pct: u32,
    pub mem: u64,
    pub mem_pct: u32,
}

/// A bar of `n` cells for a share 0..1.
pub fn bar(frac: f64, n: usize) -> String {
    let f = frac.clamp(0.0, 1.0);
    let full = (f * n as f64).round() as usize;
    format!("{}{}", "█".repeat(full), "░".repeat(n - full))
}

pub fn fmt_cpu(m: u64) -> String {
    if m >= 1000 {
        format!("{:.2}", m as f64 / 1000.0).trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        format!("{m}m")
    }
}

pub fn fmt_bytes(b: u64) -> String {
    let units = ["B", "Ki", "Mi", "Gi", "Ti"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b}B")
    } else if v >= 100.0 {
        format!("{v:.0}{}", units[i])
    } else {
        format!("{v:.1}{}", units[i]).replace(".0", "")
    }
}

/// The rows of a `kubectl get -o json` list for its kind. `metrics` fills the CPU / Memory columns of pods and nodes.
pub fn rows(res: &Res, list: &Value, all_ns: bool, metrics: &Metrics, now: i64) -> Vec<Row> {
    let items = arr(list, &["items"]);
    // pods' bars are relative to the busiest pod of the list
    let (max_cpu, max_mem) = metrics.pods.values().fold((1u64, 1u64), |a, (c, m)| (a.0.max(*c), a.1.max(*m)));
    let mut out: Vec<Row> = items
        .iter()
        .map(|it| {
            let name = st(it, &["metadata", "name"]);
            let ns = st(it, &["metadata", "namespace"]);
            let created = st(it, &["metadata", "creationTimestamp"]);
            let mut cells = vec![name.clone()];
            let base = if res.namespaced && all_ns {
                cells.push(ns.clone());
                2
            } else {
                1
            };
            let mut tones: Vec<(usize, Tone)> = Vec::new();
            let a = age(&created, now);
            match res.resource.as_str() {
                "pods" => {
                    let p = pod_info(it);
                    let tone = pod_tone(&p.status);
                    tones.push((base + 1, tone));
                    if p.restarts > 0 {
                        tones.push((base + 2, if p.restarts >= 5 { Tone::Bad } else { Tone::Warn }));
                    }
                    let (cpu, mem) = match metrics.pods.get(&(ns.clone(), name.clone())) {
                        // millicores (as kubectl top writes them), so that the column sorts as numbers
                        Some((c, m)) => (format!("{} {c}m", bar(*c as f64 / max_cpu as f64, 5)), format!("{} {}", bar(*m as f64 / max_mem as f64, 5), fmt_bytes(*m))),
                        None => (String::new(), String::new()),
                    };
                    let restarts = if p.restarts > 0 && !p.last_restart.is_empty() { format!("{} ({} ago)", p.restarts, age(&p.last_restart, now)) } else { p.restarts.to_string() };
                    cells.extend([format!("{}/{}", p.ready, p.total), p.status, restarts, cpu, mem, or_none(st(it, &["spec", "nodeName"])), or_none(st(it, &["status", "podIP"])), a]);
                }
                "deployments" => {
                    let want = if it["spec"]["replicas"].is_null() { 1 } else { num(it, &["spec", "replicas"]) };
                    let ready = num(it, &["status", "readyReplicas"]);
                    tones.push((base, ready_tone(ready, want)));
                    cells.extend([format!("{ready}/{want}"), num(it, &["status", "updatedReplicas"]).to_string(), num(it, &["status", "availableReplicas"]).to_string(), images(it, &["spec", "template", "spec"]), a]);
                }
                "statefulsets" => {
                    let want = if it["spec"]["replicas"].is_null() { 1 } else { num(it, &["spec", "replicas"]) };
                    let ready = num(it, &["status", "readyReplicas"]);
                    tones.push((base, ready_tone(ready, want)));
                    cells.extend([format!("{ready}/{want}"), images(it, &["spec", "template", "spec"]), a]);
                }
                "daemonsets" => {
                    let want = num(it, &["status", "desiredNumberScheduled"]);
                    let ready = num(it, &["status", "numberReady"]);
                    tones.push((base + 2, ready_tone(ready, want)));
                    cells.extend([want.to_string(), num(it, &["status", "currentNumberScheduled"]).to_string(), ready.to_string(), num(it, &["status", "updatedNumberScheduled"]).to_string(), num(it, &["status", "numberAvailable"]).to_string(), a]);
                }
                "replicasets" => {
                    let want = num(it, &["spec", "replicas"]);
                    let ready = num(it, &["status", "readyReplicas"]);
                    if want > 0 {
                        tones.push((base + 2, ready_tone(ready, want)));
                    }
                    let owner = arr(it, &["metadata", "ownerReferences"]).first().map(|o| format!("{}/{}", st(o, &["kind"]).to_lowercase(), st(o, &["name"]))).unwrap_or_default();
                    cells.extend([want.to_string(), num(it, &["status", "replicas"]).to_string(), ready.to_string(), or_none(owner), a]);
                }
                "jobs" => {
                    let (status, tone) = job_status(it);
                    tones.push((base, tone));
                    let comps = if it["spec"]["completions"].is_null() { 1 } else { num(it, &["spec", "completions"]) };
                    let start = parse_time(&st(it, &["status", "startTime"]));
                    let end = parse_time(&st(it, &["status", "completionTime"]));
                    let dur = match (start, end) {
                        (Some(s), Some(e)) => human(e - s),
                        (Some(s), None) => human(now - s),
                        _ => String::new(),
                    };
                    cells.extend([status, format!("{}/{}", num(it, &["status", "succeeded"]), comps), dur, a]);
                }
                "cronjobs" => {
                    let suspend = it["spec"]["suspend"].as_bool().unwrap_or(false);
                    if suspend {
                        tones.push((base + 1, Tone::Warn));
                    }
                    let last = st(it, &["status", "lastScheduleTime"]);
                    cells.extend([st(it, &["spec", "schedule"]), if suspend { "True".into() } else { "False".into() }, arr(it, &["status", "active"]).len().to_string(), if last.is_empty() { "<none>".into() } else { age(&last, now) }, a]);
                }
                "services" => {
                    let ports: Vec<String> = arr(it, &["spec", "ports"])
                        .iter()
                        .map(|p| {
                            let np = num(p, &["nodePort"]);
                            let proto = st(p, &["protocol"]);
                            format!("{}{}/{}", num(p, &["port"]), if np > 0 { format!(":{np}") } else { String::new() }, if proto.is_empty() { "TCP".into() } else { proto })
                        })
                        .collect();
                    let mut ext: Vec<String> = arr(it, &["status", "loadBalancer", "ingress"]).iter().map(|i| { let ip = st(i, &["ip"]); if ip.is_empty() { st(i, &["hostname"]) } else { ip } }).collect();
                    ext.extend(arr(it, &["spec", "externalIPs"]).iter().filter_map(|x| x.as_str().map(String::from)));
                    let typ = st(it, &["spec", "type"]);
                    let ext_s = if !ext.is_empty() {
                        ext.join(",")
                    } else if typ == "LoadBalancer" {
                        tones.push((base + 2, Tone::Warn));
                        "<pending>".into()
                    } else if typ == "ExternalName" {
                        st(it, &["spec", "externalName"])
                    } else {
                        "<none>".into()
                    };
                    cells.extend([typ, or_none(st(it, &["spec", "clusterIP"])), ext_s, or_none(ports.join(",")), a]);
                }
                "ingresses" => {
                    let hosts: Vec<String> = arr(it, &["spec", "rules"]).iter().map(|r| { let h = st(r, &["host"]); if h.is_empty() { "*".into() } else { h } }).collect();
                    let addr: Vec<String> = arr(it, &["status", "loadBalancer", "ingress"]).iter().map(|i| { let ip = st(i, &["ip"]); if ip.is_empty() { st(i, &["hostname"]) } else { ip } }).collect();
                    let ports = if arr(it, &["spec", "tls"]).is_empty() { "80" } else { "80, 443" };
                    cells.extend([or_none(st(it, &["spec", "ingressClassName"])), or_none(hosts.join(",")), addr.join(","), ports.into(), a]);
                }
                "configmaps" => {
                    let n = it["data"].as_object().map(|o| o.len()).unwrap_or(0) + it["binaryData"].as_object().map(|o| o.len()).unwrap_or(0);
                    cells.extend([n.to_string(), a]);
                }
                "secrets" => {
                    let n = it["data"].as_object().map(|o| o.len()).unwrap_or(0);
                    cells.extend([st(it, &["type"]), n.to_string(), a]);
                }
                "persistentvolumeclaims" => {
                    let phase = st(it, &["status", "phase"]);
                    tones.push((base, phase_tone(&phase)));
                    cells.extend([phase, st(it, &["spec", "volumeName"]), st(it, &["status", "capacity", "storage"]), access_modes(it, &["status", "accessModes"]), st(it, &["spec", "storageClassName"]), a]);
                }
                "persistentvolumes" => {
                    let phase = st(it, &["status", "phase"]);
                    tones.push((base + 3, phase_tone(&phase)));
                    let claim = if it["spec"]["claimRef"].is_object() { format!("{}/{}", st(it, &["spec", "claimRef", "namespace"]), st(it, &["spec", "claimRef", "name"])) } else { String::new() };
                    cells.extend([st(it, &["spec", "capacity", "storage"]), access_modes(it, &["spec", "accessModes"]), st(it, &["spec", "persistentVolumeReclaimPolicy"]), phase, claim, st(it, &["spec", "storageClassName"]), a]);
                }
                "nodes" => {
                    let (status, tone) = node_status(it);
                    tones.push((base, tone));
                    let mut roles: Vec<String> = it["metadata"]["labels"].as_object().map(|l| l.keys().filter_map(|k| k.strip_prefix("node-role.kubernetes.io/")).map(String::from).collect()).unwrap_or_default();
                    roles.sort();
                    let ip = arr(it, &["status", "addresses"]).iter().find(|x| st(x, &["type"]) == "InternalIP").map(|x| st(x, &["address"])).unwrap_or_default();
                    let (cpu, mem) = match metrics.nodes.get(&name) {
                        Some(u) => {
                            tones.push((base + 2, pct_tone(u.cpu_pct)));
                            tones.push((base + 3, pct_tone(u.mem_pct)));
                            (format!("{} {}%", bar(u.cpu_pct as f64 / 100.0, 5), u.cpu_pct), format!("{} {}%", bar(u.mem_pct as f64 / 100.0, 5), u.mem_pct))
                        }
                        None => (String::new(), String::new()),
                    };
                    cells.extend([status, or_none(roles.join(",")), cpu, mem, st(it, &["status", "nodeInfo", "kubeletVersion"]), ip, a]);
                }
                "namespaces" => {
                    let phase = st(it, &["status", "phase"]);
                    tones.push((base, if phase == "Active" { Tone::Good } else { Tone::Warn }));
                    cells.extend([phase, a]);
                }
                "events" => {
                    let ev = event_info(it, now);
                    tones.push((base, if ev.typ == "Warning" { Tone::Warn } else { Tone::Muted }));
                    cells.extend([ev.typ, ev.reason, ev.object, ev.message, ev.count.to_string(), ev.last]);
                }
                "customresourcedefinitions" => {
                    let versions: Vec<String> = arr(it, &["spec", "versions"]).iter().filter(|v| v["served"].as_bool().unwrap_or(true)).map(|v| st(v, &["name"])).collect();
                    cells.extend([st(it, &["spec", "group"]), st(it, &["spec", "names", "kind"]), st(it, &["spec", "scope"]), versions.join(","), a]);
                }
                _ => {
                    // a custom resource: the Ready condition when it has one
                    let cond = arr(it, &["status", "conditions"]).iter().find(|c| st(c, &["type"]) == "Ready").map(|c| (st(c, &["status"]), st(c, &["reason"])));
                    let status = match cond {
                        Some((s, r)) => {
                            tones.push((base, if s == "True" { Tone::Good } else if s == "False" { Tone::Bad } else { Tone::Warn }));
                            if r.is_empty() { format!("Ready={s}") } else { format!("Ready={s} ({r})") }
                        }
                        None => st(it, &["status", "phase"]),
                    };
                    cells.extend([status, a]);
                }
            }
            Row { name, namespace: ns, cells, tones, raw: it.clone() }
        })
        .collect();
    if res.is("events") {
        // the newest first
        out.sort_by_key(|r| std::cmp::Reverse(event_time(&r.raw)));
    }
    out
}

fn images(it: &Value, spec: &[&str]) -> String {
    let mut p = spec.to_vec();
    p.push("containers");
    arr(it, &p).iter().map(|c| st(c, &["image"])).collect::<Vec<_>>().join(", ")
}

fn access_modes(it: &Value, path: &[&str]) -> String {
    arr(it, path)
        .iter()
        .filter_map(|m| m.as_str())
        .map(|m| match m {
            "ReadWriteOnce" => "RWO",
            "ReadOnlyMany" => "ROX",
            "ReadWriteMany" => "RWX",
            "ReadWriteOncePod" => "RWOP",
            x => x,
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn ready_tone(ready: i64, want: i64) -> Tone {
    if want == 0 {
        Tone::Muted
    } else if ready >= want {
        Tone::Good
    } else if ready == 0 {
        Tone::Bad
    } else {
        Tone::Warn
    }
}

fn phase_tone(phase: &str) -> Tone {
    match phase {
        "Bound" | "Available" => Tone::Good,
        "Pending" | "Released" => Tone::Warn,
        "Lost" | "Failed" => Tone::Bad,
        _ => Tone::Muted,
    }
}

fn pct_tone(p: u32) -> Tone {
    if p >= 90 {
        Tone::Bad
    } else if p >= 75 {
        Tone::Warn
    } else {
        Tone::Good
    }
}

pub fn pod_tone(status: &str) -> Tone {
    match status {
        "Running" => Tone::Good,
        "Completed" | "Succeeded" => Tone::Muted,
        "Pending" | "ContainerCreating" | "PodInitializing" | "Terminating" | "Unknown" => Tone::Warn,
        s if s.starts_with("Init:") && !s.contains("Error") && !s.contains("BackOff") => Tone::Warn,
        _ => Tone::Bad,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodInfo {
    pub ready: usize,
    pub total: usize,
    pub status: String,
    pub restarts: i64,
    /// when the last restarted container ended
    pub last_restart: String,
    pub containers: Vec<String>,
    /// container ports: (container, port, name)
    pub ports: Vec<(String, u16, String)>,
}

/// Ready, status (as kubectl get pods writes it), restarts, containers of a pod.
pub fn pod_info(p: &Value) -> PodInfo {
    let spec_containers = arr(p, &["spec", "containers"]);
    let containers: Vec<String> = spec_containers.iter().map(|c| st(c, &["name"])).collect();
    let mut ports = Vec::new();
    for c in spec_containers {
        for port in arr(c, &["ports"]) {
            let n = num(port, &["containerPort"]);
            if n > 0 && n < 65536 {
                ports.push((st(c, &["name"]), n as u16, st(port, &["name"])));
            }
        }
    }
    let statuses = arr(p, &["status", "containerStatuses"]);
    let total = containers.len().max(statuses.len());
    let ready = statuses.iter().filter(|c| c["ready"].as_bool().unwrap_or(false)).count();
    let mut restarts = 0;
    let mut last_restart = String::new();
    let mut reason = st(p, &["status", "reason"]);
    if reason.is_empty() {
        reason = st(p, &["status", "phase"]);
    }
    // init containers
    let inits = arr(p, &["status", "initContainerStatuses"]);
    let n_init = arr(p, &["spec", "initContainers"]).len().max(inits.len());
    let mut initializing = false;
    for (i, c) in inits.iter().enumerate() {
        restarts += num(c, &["restartCount"]);
        let term = &c["state"]["terminated"];
        let wait = &c["state"]["waiting"];
        if term.is_object() && num(term, &["exitCode"]) == 0 {
            continue;
        }
        initializing = true;
        reason = if term.is_object() {
            let r = st(term, &["reason"]);
            if r.is_empty() { format!("Init:ExitCode:{}", num(term, &["exitCode"])) } else { format!("Init:{r}") }
        } else if wait.is_object() && !st(wait, &["reason"]).is_empty() && st(wait, &["reason"]) != "PodInitializing" {
            format!("Init:{}", st(wait, &["reason"]))
        } else {
            format!("Init:{i}/{n_init}")
        };
        break;
    }
    if !initializing {
        let mut has_running = false;
        for c in statuses.iter().rev() {
            restarts += num(c, &["restartCount"]);
            let t = st(c, &["lastState", "terminated", "finishedAt"]);
            if !t.is_empty() && parse_time(&t) > parse_time(&last_restart) {
                last_restart = t;
            }
            let wait = &c["state"]["waiting"];
            let term = &c["state"]["terminated"];
            if wait.is_object() && !st(wait, &["reason"]).is_empty() {
                reason = st(wait, &["reason"]);
            } else if term.is_object() {
                let r = st(term, &["reason"]);
                reason = if !r.is_empty() {
                    r
                } else if num(term, &["signal"]) != 0 {
                    format!("Signal:{}", num(term, &["signal"]))
                } else {
                    format!("ExitCode:{}", num(term, &["exitCode"]))
                };
            } else if c["ready"].as_bool().unwrap_or(false) && c["state"]["running"].is_object() {
                has_running = true;
            }
        }
        if reason == "Completed" && has_running {
            reason = "Running".into();
        }
    }
    if !p["metadata"]["deletionTimestamp"].is_null() {
        reason = if st(p, &["status", "reason"]) == "NodeLost" { "Unknown".into() } else { "Terminating".into() };
    }
    PodInfo { ready, total, status: reason, restarts, last_restart, containers, ports }
}

fn job_status(j: &Value) -> (String, Tone) {
    for c in arr(j, &["status", "conditions"]) {
        if st(c, &["status"]) != "True" {
            continue;
        }
        match st(c, &["type"]).as_str() {
            "Complete" => return ("Complete".into(), Tone::Good),
            "Failed" => return ("Failed".into(), Tone::Bad),
            "Suspended" => return ("Suspended".into(), Tone::Warn),
            _ => {}
        }
    }
    if num(j, &["status", "active"]) > 0 {
        ("Running".into(), Tone::Warn)
    } else {
        ("Pending".into(), Tone::Muted)
    }
}

fn node_status(n: &Value) -> (String, Tone) {
    let ready = arr(n, &["status", "conditions"]).iter().find(|c| st(c, &["type"]) == "Ready").map(|c| st(c, &["status"]));
    let mut s = match ready.as_deref() {
        Some("True") => "Ready".to_string(),
        Some(_) => "NotReady".to_string(),
        None => "Unknown".to_string(),
    };
    let cordoned = n["spec"]["unschedulable"].as_bool().unwrap_or(false);
    if cordoned {
        s.push_str(",SchedulingDisabled");
    }
    let tone = if s.starts_with("Ready") {
        if cordoned { Tone::Warn } else { Tone::Good }
    } else {
        Tone::Bad
    };
    (s, tone)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventInfo {
    pub typ: String,
    pub reason: String,
    pub object: String,
    pub message: String,
    pub count: i64,
    pub last: String,
}

fn event_time(e: &Value) -> i64 {
    for k in ["lastTimestamp", "eventTime", "firstTimestamp"] {
        if let Some(t) = parse_time(&st(e, &[k])) {
            return t;
        }
    }
    parse_time(&st(e, &["metadata", "creationTimestamp"])).unwrap_or(0)
}

pub fn event_info(e: &Value, now: i64) -> EventInfo {
    let count = num(e, &["count"]).max(num(e, &["series", "count"])).max(1);
    let t = event_time(e);
    EventInfo {
        typ: st(e, &["type"]),
        reason: st(e, &["reason"]),
        object: format!("{}/{}", st(e, &["involvedObject", "kind"]).to_lowercase(), st(e, &["involvedObject", "name"])),
        message: st(e, &["message"]).replace('\n', " "),
        count,
        last: if t > 0 { human(now - t) } else { String::new() },
    }
}

/// The events of an object as a small text table (newest last, as kubectl describe shows them).
pub fn events_text(list: &Value, now: i64) -> String {
    let mut items: Vec<&Value> = arr(list, &["items"]).iter().collect();
    if items.is_empty() {
        return "No events for this object (events are kept about an hour).".into();
    }
    items.sort_by_key(|e| event_time(e));
    let mut out = format!("{:<8} {:<22} {:>5} {:>8}  {}\n", "TYPE", "REASON", "COUNT", "AGE", "MESSAGE");
    for e in items {
        let ev = event_info(e, now);
        out.push_str(&format!("{:<8} {:<22} {:>5} {:>8}  {}\n", ev.typ, ev.reason, ev.count, ev.last, ev.message));
    }
    out
}

// ---------- contexts ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    pub name: String,
    pub cluster: String,
    pub user: String,
    pub namespace: String,
}

/// The contexts of `kubectl config view -o json` and the current one.
pub fn contexts(cfg: &Value) -> (Vec<Context>, String) {
    let list = arr(cfg, &["contexts"])
        .iter()
        .map(|c| Context { name: st(c, &["name"]), cluster: st(c, &["context", "cluster"]), user: st(c, &["context", "user"]), namespace: st(c, &["context", "namespace"]) })
        .filter(|c| !c.name.is_empty())
        .collect();
    (list, st(cfg, &["current-context"]))
}

pub fn namespace_names(list: &Value) -> Vec<String> {
    let mut v: Vec<String> = arr(list, &["items"]).iter().map(|n| st(n, &["metadata", "name"])).filter(|n| !n.is_empty()).collect();
    v.sort();
    v
}

// ---------- kubectl top ----------

/// "250m" -> 250, "1" -> 1000, "1500000n" -> 1, "2u" -> 0.
pub fn parse_cpu(s: &str) -> u64 {
    let s = s.trim();
    if let Some(n) = s.strip_suffix('m') {
        return n.parse::<f64>().map(|x| x as u64).unwrap_or(0);
    }
    if let Some(n) = s.strip_suffix('n') {
        return n.parse::<f64>().map(|x| (x / 1_000_000.0) as u64).unwrap_or(0);
    }
    if let Some(n) = s.strip_suffix('u') {
        return n.parse::<f64>().map(|x| (x / 1000.0) as u64).unwrap_or(0);
    }
    s.parse::<f64>().map(|x| (x * 1000.0) as u64).unwrap_or(0)
}

/// "245Mi" -> bytes; also Ki Gi Ti, k M G, and plain bytes.
pub fn parse_mem(s: &str) -> u64 {
    let s = s.trim();
    let units: [(&str, f64); 9] = [("Ki", 1024.0), ("Mi", 1048576.0), ("Gi", 1073741824.0), ("Ti", 1099511627776.0), ("k", 1e3), ("K", 1e3), ("M", 1e6), ("G", 1e9), ("T", 1e12)];
    for (u, f) in units {
        if let Some(n) = s.strip_suffix(u) {
            return n.parse::<f64>().map(|x| (x * f) as u64).unwrap_or(0);
        }
    }
    s.parse::<f64>().map(|x| x as u64).unwrap_or(0)
}

/// `kubectl top pods --no-headers` (with --all-namespaces the first column is the namespace).
pub fn parse_top_pods(text: &str, all_ns: bool, ns: &str) -> HashMap<(String, String), (u64, u64)> {
    let mut m = HashMap::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        let (pns, name, cpu, mem) = match (all_ns, f.len()) {
            (true, n) if n >= 4 => (f[0].to_string(), f[1], f[2], f[3]),
            (false, n) if n >= 3 => (ns.to_string(), f[0], f[1], f[2]),
            _ => continue,
        };
        m.insert((pns, name.to_string()), (parse_cpu(cpu), parse_mem(mem)));
    }
    m
}

/// `kubectl top nodes --no-headers`: NAME CPU CPU% MEMORY MEMORY%.
pub fn parse_top_nodes(text: &str) -> HashMap<String, NodeUse> {
    let mut m = HashMap::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 5 {
            continue;
        }
        let pct = |s: &str| s.trim_end_matches('%').parse::<u32>().unwrap_or(0);
        m.insert(f[0].to_string(), NodeUse { cpu_m: parse_cpu(f[1]), cpu_pct: pct(f[2]), mem: parse_mem(f[3]), mem_pct: pct(f[4]) });
    }
    m
}

// ---------- secrets and config maps ----------

/// The keys of a secret with their decoded values (a value that is not text is shown as its size).
pub fn secret_values(secret: &Value) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = secret["data"]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, x)| {
                    let raw = x.as_str().unwrap_or("");
                    let text = match base64::engine::general_purpose::STANDARD.decode(raw.trim()) {
                        Ok(bytes) => match String::from_utf8(bytes.clone()) {
                            Ok(t) => t,
                            Err(_) => format!("<binary, {} bytes>", bytes.len()),
                        },
                        Err(_) => "<not base64>".to_string(),
                    };
                    (k.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// A secret's data as text: values masked unless `reveal`.
pub fn secret_text(secret: &Value, reveal: bool) -> String {
    let vals = secret_values(secret);
    if vals.is_empty() {
        return "This secret has no data.".into();
    }
    let mut out = format!("Type: {}\n\n", st(secret, &["type"]));
    for (k, v) in vals {
        if reveal {
            if v.contains('\n') {
                out.push_str(&format!("{k}:\n{}\n\n", v.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n")));
            } else {
                out.push_str(&format!("{k}: {v}\n"));
            }
        } else {
            out.push_str(&format!("{k}: •••••••• ({} bytes)\n", v.len()));
        }
    }
    out
}

pub fn configmap_text(cm: &Value) -> String {
    let mut out = String::new();
    if let Some(o) = cm["data"].as_object() {
        let mut keys: Vec<&String> = o.keys().collect();
        keys.sort();
        for k in keys {
            let v = o[k].as_str().unwrap_or("");
            if v.contains('\n') {
                out.push_str(&format!("{k}:\n{}\n\n", v.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n")));
            } else {
                out.push_str(&format!("{k}: {v}\n"));
            }
        }
    }
    if let Some(o) = cm["binaryData"].as_object() {
        for k in o.keys() {
            out.push_str(&format!("{k}: <binary>\n"));
        }
    }
    if out.is_empty() {
        "This config map has no data.".into()
    } else {
        out
    }
}

// ---------- YAML ----------

/// Removes `metadata.managedFields` from a resource's YAML (older kubectl versions print it), keeping the rest as it
/// is written.
pub fn strip_managed_fields(yaml: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skip: Option<usize> = None;
    for line in yaml.lines() {
        let indent = line.len() - line.trim_start().len();
        let t = line.trim_start();
        if let Some(n) = skip {
            if t.is_empty() || indent > n || (indent == n && t.starts_with("- ")) {
                continue;
            }
            skip = None;
        }
        if t.starts_with("managedFields:") && indent > 0 {
            skip = Some(indent);
            continue;
        }
        out.push(line);
    }
    let mut s = out.join("\n");
    if yaml.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// The documents a YAML text holds and whether it parses: (count, error).
pub fn check_yaml(text: &str) -> Result<usize, String> {
    use serde::Deserialize;
    let mut n = 0;
    for doc in serde_yaml::Deserializer::from_str(text) {
        let v = serde_yaml::Value::deserialize(doc).map_err(|e| e.to_string())?;
        if !v.is_null() {
            n += 1;
        }
    }
    Ok(n)
}

// ---------- port-forward targets ----------

#[derive(Clone, Debug, PartialEq)]
pub struct FwdTarget {
    /// "pod" or "service"
    pub kind: String,
    pub name: String,
    pub namespace: String,
    pub ports: Vec<u16>,
}

impl FwdTarget {
    pub fn label(&self, all_ns: bool) -> String {
        let ports = self.ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(",");
        let ns = if all_ns { format!("{}/", self.namespace) } else { String::new() };
        if ports.is_empty() {
            format!("{} {ns}{}", self.kind, self.name)
        } else {
            format!("{} {ns}{}  ({ports})", self.kind, self.name)
        }
    }
}

/// The ports a pod's containers or a service expose.
pub fn ports_of(item: &Value) -> Vec<u16> {
    let mut v: Vec<u16> = if st(item, &["kind"]) == "Service" || item["spec"]["ports"].is_array() {
        arr(item, &["spec", "ports"]).iter().map(|p| num(p, &["port"])).filter(|n| *n > 0 && *n < 65536).map(|n| n as u16).collect()
    } else {
        pod_info(item).ports.iter().map(|p| p.1).collect()
    };
    v.dedup();
    v
}

/// Pods (running ones) and services of a `kubectl get pods,services -o json` list.
pub fn forward_targets(list: &Value) -> Vec<FwdTarget> {
    let mut out = Vec::new();
    for it in arr(list, &["items"]) {
        let kind = st(it, &["kind"]);
        if kind == "Pod" && st(it, &["status", "phase"]) != "Running" {
            continue;
        }
        if kind != "Pod" && kind != "Service" {
            continue;
        }
        out.push(FwdTarget { kind: kind.to_lowercase(), name: st(it, &["metadata", "name"]), namespace: st(it, &["metadata", "namespace"]), ports: ports_of(it) });
    }
    // services first (they outlive their pods), then the pods
    out.sort_by(|a, b| (a.kind != "service", &a.namespace, &a.name).cmp(&(b.kind != "service", &b.namespace, &b.name)));
    out
}

/// A local port for a remote one: the same when it is not privileged, else 8000 + it (80 -> 8080).
pub fn default_local_port(remote: u16) -> u16 {
    if remote >= 1024 {
        remote
    } else {
        8000 + remote
    }
}

/// "Forwarding from 127.0.0.1:8080 -> 80" -> 8080
pub fn forwarding_port(line: &str) -> Option<u16> {
    let rest = line.trim().strip_prefix("Forwarding from ")?;
    let addr = rest.split(" -> ").next()?;
    addr.rsplit(':').next()?.parse().ok()
}

// ---------- helm ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub name: String,
    pub namespace: String,
    pub revision: u32,
    pub updated: String,
    pub status: String,
    pub chart: String,
    pub app_version: String,
}

impl Release {
    pub fn tone(&self) -> Tone {
        match self.status.as_str() {
            "deployed" => Tone::Good,
            "failed" => Tone::Bad,
            "superseded" | "uninstalled" => Tone::Muted,
            _ => Tone::Warn,
        }
    }

    /// The chart's name without its version ("nginx-15.1.0" -> "nginx").
    pub fn chart_name(&self) -> String {
        match self.chart.rfind('-') {
            Some(i) if self.chart[i + 1..].starts_with(|c: char| c.is_ascii_digit()) => self.chart[..i].to_string(),
            _ => self.chart.clone(),
        }
    }
}

/// `helm list -o json`.
pub fn parse_releases(text: &str) -> Result<Vec<Release>, String> {
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("helm list gave no JSON: {e}"))?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|r| Release {
                    name: st(r, &["name"]),
                    namespace: st(r, &["namespace"]),
                    revision: num(r, &["revision"]) as u32,
                    updated: helm_time(&st(r, &["updated"])),
                    status: st(r, &["status"]),
                    chart: st(r, &["chart"]),
                    app_version: st(r, &["app_version"]),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// "2026-11-10 10:00:00.123456 +0000 UTC" or RFC 3339 -> "2026-11-10 10:00".
pub fn helm_time(t: &str) -> String {
    let t = t.trim();
    if t.len() >= 16 {
        t[..16].replace('T', " ")
    } else {
        t.to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Revision {
    pub revision: u32,
    pub updated: String,
    pub status: String,
    pub chart: String,
    pub app_version: String,
    pub description: String,
}

/// `helm history -o json`.
pub fn parse_history(text: &str) -> Result<Vec<Revision>, String> {
    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("helm history gave no JSON: {e}"))?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|r| Revision {
                    revision: num(r, &["revision"]) as u32,
                    updated: helm_time(&st(r, &["updated"])),
                    status: st(r, &["status"]),
                    chart: st(r, &["chart"]),
                    app_version: st(r, &["app_version"]),
                    description: st(r, &["description"]),
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn history_text(revs: &[Revision]) -> String {
    let mut out = format!("{:>4}  {:<16}  {:<11}  {:<28}  {:<12}  {}\n", "REV", "UPDATED", "STATUS", "CHART", "APP VERSION", "DESCRIPTION");
    for r in revs {
        out.push_str(&format!("{:>4}  {:<16}  {:<11}  {:<28}  {:<12}  {}\n", r.revision, r.updated, r.status, r.chart, r.app_version, r.description));
    }
    out
}

/// `helm repo list -o json`: (name, url). helm prints an error, not "[]", when there are none.
pub fn parse_repos(text: &str) -> Vec<(String, String)> {
    serde_json::from_str::<Value>(text.trim()).ok().and_then(|v| v.as_array().map(|a| a.iter().map(|r| (st(r, &["name"]), st(r, &["url"]))).collect())).unwrap_or_default()
}

/// `helm search repo -o json`: (name, chart version, app version, description).
pub fn parse_search(text: &str) -> Vec<(String, String, String, String)> {
    serde_json::from_str::<Value>(text.trim())
        .ok()
        .and_then(|v| v.as_array().map(|a| a.iter().map(|r| (st(r, &["name"]), st(r, &["version"]), st(r, &["app_version"]), st(r, &["description"]))).collect()))
        .unwrap_or_default()
}

/// A release or repository name helm accepts (lowercase letters, digits, '-', '.').
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 53 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.') && n.starts_with(|c: char| c.is_ascii_alphanumeric())
}
