//! Flows as files (legacy/server/publish-io.js): export with the secrets left out, import with every problem
//! listed, and the guide that tells an AI agent how to write such a file. Derived from the node types, so a new
//! field shows up everywhere by itself.
use super::flow::{self, uuid};
use super::nodes::{self, Kind, NodeType, MACHINE};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const FORMAT: &str = "neximus.flows";
pub const FORMAT_VERSION: i64 = 1;
pub const AGENT_GUIDE_FILE: &str = "NEXIMUS-PUBLISH.md";
pub const AGENT_FLOW_FILE: &str = "neximus-flows.json";
const GUIDE_MARK: &str = "<!-- neximus-publish-guide -->";
const MAX_FLOWS: usize = 50;
const MAX_NODES: usize = 200;
const MAX_EDGES: usize = 1000;

/// The templates nodes can use in their text fields.
pub const TEMPLATE_VARIABLES: &[(&str, &str)] = &[
    ("release.path", "folder of the release this run created (Upload folder / Git deploy with the Releases strategy)"),
    ("release.name", "its name (a time stamp)"),
    ("release.base", "the target folder that holds releases/ and current"),
    ("release.previous", "the release that was live before"),
    ("git.commit", "commit deployed by Git deploy"),
    ("git.message", "its message"),
    ("trigger.type", "manual, schedule or watch"),
    ("trigger.files", "changed files, one per line (File change trigger)"),
    ("trigger.count", "how many files changed"),
    ("flow.name", "this flow"),
    ("run.id", "this run"),
    ("date.date", "YYYY-MM-DD"),
    ("date.time", "HH:MM"),
    ("nodes[\"Node name\"].output", "what an earlier node printed (last 32 KB); also .exitCode, .status"),
];

fn quote(v: &str) -> String {
    Value::String(v.to_string()).to_string()
}

fn quote_value(v: &Value) -> String {
    match v {
        Value::String(s) => quote(s),
        other => quote(&other.to_string()),
    }
}

// ---------- secrets: never written into an export ----------

fn strip_url_credentials(text: &str) -> (String, bool) {
    let re = Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^\s/@:]+)(?::([^\s/@]+))?@").unwrap();
    let token = Regex::new(r"^[A-Za-z0-9_-]{20,}$").unwrap();
    let mut removed = false;
    let out = re
        .replace_all(text, |c: &regex::Captures| {
            let scheme = &c[1];
            let user = &c[2];
            if c.get(3).is_some() {
                removed = true;
                format!("{scheme}{user}@")
            } else if token.is_match(user) {
                removed = true;
                scheme.to_string()
            } else {
                c[0].to_string()
            }
        })
        .into_owned();
    (out, removed)
}

fn redact_env_lines(text: &str) -> (String, bool) {
    let line_re = Regex::new(r"^(\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=)(.+)$").unwrap();
    let secret = Regex::new(r"(?i)pass|secret|token|api[_-]?key|private[_-]?key|credential|auth").unwrap();
    let mut removed = false;
    let out: Vec<String> = text
        .split('\n')
        .map(|line| match line_re.captures(line) {
            Some(m) if secret.is_match(&m[2]) && !m[3].trim().is_empty() => {
                removed = true;
                m[1].to_string()
            }
            _ => line.to_string(),
        })
        .collect();
    (out.join("\n"), removed)
}

// ---------- export ----------

/// The export file of these flows; servers are written by name.
pub fn export_flows(flows: &[Value], servers: &[Value]) -> Value {
    let mut warnings: Vec<String> = Vec::new();
    let server_name = |id: &str| servers.iter().find(|s| s["id"].as_str() == Some(id)).and_then(|s| s["name"].as_str()).unwrap_or("").to_string();
    let out: Vec<Value> = flows
        .iter()
        .map(|fl| {
            let fname = fl["name"].as_str().unwrap_or("");
            let empty = vec![];
            let fnodes = fl["nodes"].as_array().unwrap_or(&empty);
            let refs: HashMap<String, String> = fnodes.iter().enumerate().map(|(i, n)| (n["id"].as_str().unwrap_or("").to_string(), format!("n{}", i + 1))).collect();
            let nodes_out: Vec<Value> = fnodes
                .iter()
                .map(|n| {
                    let nname = n["name"].as_str().unwrap_or("");
                    let mut config = Map::new();
                    if let Some(t) = nodes::node_type(n["type"].as_str().unwrap_or("")) {
                        for f in &t.fields {
                            let v = &n["config"][f.key];
                            if v.is_null() {
                                continue;
                            }
                            let value = if f.kind == Kind::Server {
                                let id = v.as_str().unwrap_or("");
                                let name = server_name(id);
                                if !id.is_empty() && name.is_empty() {
                                    warnings.push(format!("{fname} / {nname}: its server was deleted; the export leaves \"{}\" empty.", f.label));
                                }
                                json!(name)
                            } else if let Some(s) = v.as_str() {
                                let (text, urls) = strip_url_credentials(s);
                                let (text, env) = if f.key == "env" { redact_env_lines(&text) } else { (text, false) };
                                if urls {
                                    warnings.push(format!("{fname} / {nname}: removed a password or token from a URL in \"{}\".", f.label));
                                }
                                if env {
                                    warnings.push(format!("{fname} / {nname}: removed secret values from \"{}\"; fill them in again after importing.", f.label));
                                }
                                json!(text)
                            } else {
                                v.clone()
                            };
                            config.insert(f.key.to_string(), value);
                        }
                    }
                    let mut node = json!({"id": refs.get(n["id"].as_str().unwrap_or("")), "type": n["type"], "name": n["name"], "x": n["x"], "y": n["y"]});
                    if flow::truthy(&n["disabled"]) {
                        node["disabled"] = json!(true);
                    }
                    node["config"] = Value::Object(config);
                    node
                })
                .collect();
            let edges: Vec<Value> = fl["edges"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .map(|e| json!({"from": refs.get(e["from"].as_str().unwrap_or("")), "port": e["port"], "to": refs.get(e["to"].as_str().unwrap_or(""))}))
                .collect();
            json!({"name": fl["name"], "nodes": nodes_out, "edges": edges})
        })
        .collect();
    let mut file = json!({"format": FORMAT, "version": FORMAT_VERSION, "exportedAt": flow::now_iso(), "flows": out});
    if !warnings.is_empty() {
        file["warnings"] = json!(warnings);
    }
    file
}

/// "My flow!" -> "My-flow" for the file name of an export.
pub fn export_file_name(name: &str) -> String {
    let re = Regex::new(r"[^\w.-]+").unwrap();
    let s = re.replace_all(name, "-").trim_matches('-').to_string();
    format!("{}.neximus-flow.json", if s.is_empty() { "flow" } else { &s })
}

// ---------- import ----------

#[derive(Debug)]
pub struct Imported {
    pub flows: Vec<Value>,
    pub warnings: Vec<String>,
}

fn resolve_server(value: &Value, servers: &[Value]) -> Option<String> {
    let v = flow::as_text(value).trim().to_string();
    if v.is_empty() {
        return Some(String::new());
    }
    let ssh: Vec<&Value> = servers.iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect();
    let lower = v.to_lowercase();
    let hit = ssh
        .iter()
        .find(|s| s["id"].as_str() == Some(&v))
        .or_else(|| ssh.iter().find(|s| s["name"].as_str().map(|n| n.to_lowercase()) == Some(lower.clone())))
        .or_else(|| {
            ssh.iter().find(|s| {
                let user = s["username"].as_str().unwrap_or("");
                let host = s["host"].as_str().unwrap_or("");
                let full = if user.is_empty() { host.to_string() } else { format!("{user}@{host}") };
                full.to_lowercase() == lower
            })
        })
        .or_else(|| ssh.iter().find(|s| s["host"].as_str().map(|h| h.to_lowercase()) == Some(lower.clone())));
    hit.and_then(|s| s["id"].as_str().map(String::from))
}

struct Ctx<'a> {
    servers: &'a [Value],
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn read_config(raw: &Value, t: &NodeType, at: &str, ctx: &mut Ctx) -> Value {
    let mut config = Map::new();
    if raw.is_null() {
        return Value::Object(config);
    }
    let Some(obj) = raw.as_object() else {
        ctx.errors.push(format!("{at}.config must be an object of field values."));
        return Value::Object(config);
    };
    let known: Vec<&str> = t.fields.iter().map(|f| f.key).collect();
    let unknown: Vec<&String> = obj.keys().filter(|k| !known.contains(&k.as_str())).collect();
    if !unknown.is_empty() {
        let known_list = if known.is_empty() { "none".to_string() } else { known.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", ") };
        ctx.warnings.push(format!(
            "{at}: ignored unknown config field{} {} ({} has {known_list}).",
            if unknown.len() > 1 { "s" } else { "" },
            unknown.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", "),
            t.label
        ));
    }
    for f in &t.fields {
        let Some(v) = obj.get(f.key).filter(|v| !v.is_null()) else { continue };
        let where_ = format!("{at}.config.{}", f.key);
        match f.kind {
            Kind::Checkbox => {
                let b = match v {
                    Value::Bool(b) => Some(*b),
                    Value::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
                    Value::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
                    _ => None,
                };
                match b {
                    Some(b) => {
                        config.insert(f.key.into(), json!(b));
                    }
                    None => ctx.errors.push(format!("{where_} must be true or false.")),
                }
            }
            Kind::Number => {
                if v.as_str() == Some("") {
                    continue;
                }
                let n = match v {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                };
                match n {
                    Some(n) if n.is_finite() && n >= 0.0 => {
                        config.insert(f.key.into(), if n.fract() == 0.0 { json!(n as i64) } else { json!(n) });
                    }
                    _ => ctx.errors.push(format!("{where_} must be a number of 0 or more, not {v}.")),
                }
            }
            Kind::Select => {
                let s = flow::as_text(v);
                if f.options.iter().any(|(o, _)| *o == s) {
                    config.insert(f.key.into(), json!(s));
                } else if f.key == "shell" {
                    ctx.warnings.push(format!("{where_}: no shell {} on {MACHINE}; the default shell is used.", quote_value(v)));
                } else {
                    ctx.errors.push(format!("{where_} is {}; use one of {}.", quote_value(v), f.options.iter().map(|(o, _)| quote(o)).collect::<Vec<_>>().join(", ")));
                }
            }
            Kind::Server => match resolve_server(v, ctx.servers) {
                Some(id) if !id.is_empty() => {
                    config.insert(f.key.into(), json!(id));
                }
                _ => {
                    if !flow::as_text(v).trim().is_empty() {
                        ctx.warnings.push(format!("{where_}: no saved SSH server named {}; pick the server in the node after importing.", quote_value(v)));
                    }
                }
            },
            _ => match v {
                Value::String(s) => {
                    config.insert(f.key.into(), json!(s));
                }
                Value::Number(n) => {
                    config.insert(f.key.into(), json!(n.to_string()));
                }
                _ => ctx.errors.push(format!("{where_} must be text.")),
            },
        }
    }
    Value::Object(config)
}

fn read_flow(raw: &Value, where_: &str, ctx: &mut Ctx) -> Option<Value> {
    if !raw.is_object() {
        ctx.errors.push(format!("{where_} must be an object with \"name\", \"nodes\" and \"edges\"."));
        return None;
    }
    let name: String = flow::as_text(&raw["name"]).trim().chars().take(60).collect();
    let name = if name.is_empty() { "Imported flow".to_string() } else { name };
    let label = format!("{where_} ({})", quote(&name));
    let Some(raw_nodes) = raw["nodes"].as_array().filter(|a| !a.is_empty()) else {
        ctx.errors.push(format!("{label}.nodes must be a list with at least one node (start with a trigger, e.g. {{\"type\": \"trigger.manual\"}})."));
        return None;
    };
    if raw_nodes.len() > MAX_NODES {
        ctx.errors.push(format!("{label} has {} nodes; at most {MAX_NODES}.", raw_nodes.len()));
    }
    if !raw["edges"].is_null() && !raw["edges"].is_array() {
        ctx.errors.push(format!("{label}.edges must be a list."));
    }
    let empty = vec![];
    let raw_edges = raw["edges"].as_array().unwrap_or(&empty);
    if raw_edges.len() > MAX_EDGES {
        ctx.errors.push(format!("{label} has {} edges; at most {MAX_EDGES}.", raw_edges.len()));
    }
    if raw["active"] == json!(true) {
        ctx.warnings.push(format!("{label}: imported as inactive; switch it on in Publish once its settings are checked."));
    }
    let mut nodes_out: Vec<Value> = Vec::new();
    let mut by_ref: HashMap<String, usize> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let pos = |v: &Value| -> Value {
        match v {
            Value::Number(n) => n.as_f64().map(|f| json!(f.round() as i64)).unwrap_or(Value::Null),
            Value::String(s) if !s.trim().is_empty() => s.trim().parse::<f64>().ok().map(|f| json!(f.round() as i64)).unwrap_or(Value::Null),
            _ => Value::Null,
        }
    };
    for (j, n) in raw_nodes.iter().take(MAX_NODES).enumerate() {
        let at = format!("{label}.nodes[{j}]");
        if !n.is_object() {
            ctx.errors.push(format!("{at} must be an object."));
            continue;
        }
        let Some(t) = n["type"].as_str().and_then(nodes::node_type) else {
            let what = if n["type"].is_null() { "is missing".to_string() } else { format!("{} is not a node type", quote_value(&n["type"])) };
            ctx.errors.push(format!("{at}.type {what}; use one of {}.", nodes::types().iter().map(|t| quote(t.key)).collect::<Vec<_>>().join(", ")));
            continue;
        };
        let nname: String = flow::as_text(&n["name"]).trim().chars().take(60).collect();
        let nname = if nname.is_empty() { t.label.clone() } else { nname };
        let mut unique = nname.clone();
        let mut k = 2;
        while by_name.contains_key(&unique.to_lowercase()) {
            unique = format!("{nname} {k}");
            k += 1;
        }
        if unique != nname && !n["name"].is_null() {
            ctx.warnings.push(format!("{at}: renamed {} to {}; node names must be unique (templates refer to them).", quote(&nname), quote(&unique)));
        }
        let config = read_config(&n["config"], t, &at, ctx);
        let node = json!({"id": uuid(), "type": t.key, "name": unique, "x": pos(&n["x"]), "y": pos(&n["y"]), "disabled": n["disabled"] == json!(true), "config": config});
        let idx = nodes_out.len();
        if !n["id"].is_null() && n["id"].as_str() != Some("") {
            let r = flow::as_text(&n["id"]);
            if by_ref.contains_key(&r) {
                ctx.errors.push(format!("{at}.id {} is used by another node too.", quote(&r)));
            } else {
                by_ref.insert(r, idx);
            }
        }
        by_name.insert(unique.to_lowercase(), idx);
        for f in &t.fields {
            if !f.required || !nodes::field_visible(f, &node["config"], t) {
                continue;
            }
            let v = nodes::raw_value(&node["config"], f.key).map(flow::as_text).unwrap_or_else(|| f.default_text());
            if v.trim().is_empty() {
                ctx.warnings.push(format!("{label} / {unique}: \"{}\" is empty; fill it in before running.", f.label));
            }
        }
        nodes_out.push(node);
    }
    let find = |r: &Value| -> Option<usize> {
        if r.is_null() {
            return None;
        }
        let s = flow::as_text(r);
        by_ref.get(&s).copied().or_else(|| by_name.get(&s.to_lowercase()).copied())
    };
    let mut edges: Vec<Value> = Vec::new();
    for (j, e) in raw_edges.iter().take(MAX_EDGES).enumerate() {
        let at = format!("{label}.edges[{j}]");
        if !e.is_object() {
            ctx.errors.push(format!("{at} must be an object {{\"from\", \"port\", \"to\"}}."));
            continue;
        }
        let Some(from) = find(&e["from"]) else {
            ctx.errors.push(format!("{at}.from {} is not the id or name of a node in this flow.", quote(&flow::as_text(&e["from"]))));
            continue;
        };
        let Some(to) = find(&e["to"]) else {
            ctx.errors.push(format!("{at}.to {} is not the id or name of a node in this flow.", quote(&flow::as_text(&e["to"]))));
            continue;
        };
        let (fnode, tnode) = (&nodes_out[from], &nodes_out[to]);
        if from == to {
            ctx.errors.push(format!("{at} wires {} to itself.", quote_value(&fnode["name"])));
            continue;
        }
        let tt = nodes::node_type(tnode["type"].as_str().unwrap_or("")).unwrap();
        if tt.is_trigger() {
            ctx.errors.push(format!("{at} goes into the trigger {}; triggers only start a flow, nothing can wire into them.", quote_value(&tnode["name"])));
            continue;
        }
        let ft = nodes::node_type(fnode["type"].as_str().unwrap_or("")).unwrap();
        let port = match &e["port"] {
            Value::Null => ft.outputs[0].to_string(),
            Value::String(s) if s.is_empty() => ft.outputs[0].to_string(),
            v => flow::as_text(v),
        };
        if !ft.outputs.contains(&port.as_str()) {
            ctx.errors.push(format!(
                "{at}.port {}: {} ({}) has the outputs {}.",
                quote(&port),
                quote_value(&fnode["name"]),
                ft.key,
                ft.outputs.iter().map(|o| quote(o)).collect::<Vec<_>>().join(", ")
            ));
            continue;
        }
        if edges.iter().any(|x| x["from"] == fnode["id"] && x["port"] == port.as_str() && x["to"] == tnode["id"]) {
            continue;
        }
        edges.push(json!({"id": uuid(), "from": fnode["id"], "port": port, "to": tnode["id"]}));
    }
    if !nodes_out.is_empty() && !nodes_out.iter().any(|n| nodes::node_type(n["type"].as_str().unwrap_or("")).is_some_and(|t| t.is_trigger())) {
        ctx.warnings.push(format!("{label} has no trigger, so it cannot run; add a Manual trigger."));
    }
    layout(&mut nodes_out, &edges);
    Some(json!({"name": name, "active": false, "nodes": nodes_out, "edges": edges}))
}

/// Nodes without a position: left to right by their distance from a trigger, top to bottom within a column.
fn layout(nodes_out: &mut [Value], edges: &[Value]) {
    if nodes_out.iter().all(|n| !n["x"].is_null() && !n["y"].is_null()) {
        return;
    }
    let mut depth: HashMap<String, i64> = HashMap::new();
    let mut queue: Vec<String> = Vec::new();
    for n in nodes_out.iter() {
        if nodes::node_type(n["type"].as_str().unwrap_or("")).is_some_and(|t| t.is_trigger()) {
            let id = n["id"].as_str().unwrap_or("").to_string();
            depth.insert(id.clone(), 0);
            queue.push(id);
        }
    }
    let mut qi = 0;
    while qi < queue.len() {
        let id = queue[qi].clone();
        qi += 1;
        for e in edges {
            let to = e["to"].as_str().unwrap_or("").to_string();
            if e["from"].as_str() != Some(&id) || depth.contains_key(&to) {
                continue;
            }
            depth.insert(to.clone(), depth[&id] + 1);
            queue.push(to);
        }
    }
    let max_depth = depth.values().copied().max().unwrap_or(0).max(0);
    let mut rows: HashMap<i64, i64> = HashMap::new();
    for n in nodes_out.iter_mut() {
        let d = depth.get(n["id"].as_str().unwrap_or("")).copied().unwrap_or(max_depth + 1);
        let row = *rows.get(&d).unwrap_or(&0);
        rows.insert(d, row + 1);
        if n["x"].is_null() {
            n["x"] = json!(80 + d * 280);
        }
        if n["y"].is_null() {
            n["y"] = json!(80 + row * 120);
        }
    }
}

/// The flows of an import file (text): `{"format": "neximus.flows", "flows": [...]}`, a list of flows, or one flow.
/// Err lists every problem.
pub fn parse_import(input: &str, servers: &[Value]) -> Result<Imported, String> {
    let text = input.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Err("The file is empty.".into());
    }
    let data: Value = serde_json::from_str(text).map_err(|e| format!("This is not valid JSON: {e}"))?;
    let list: Vec<Value> = if let Some(a) = data.as_array() {
        a.clone()
    } else if data.is_object() && data["flows"].is_array() {
        if !data["format"].is_null() && data["format"].as_str() != Some(FORMAT) {
            return Err(format!("\"format\" is {}; a Neximus flow file has \"format\": \"{FORMAT}\".", quote_value(&data["format"])));
        }
        let version = match &data["version"] {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => s.parse().unwrap_or(0.0),
            _ => 0.0,
        };
        if version > FORMAT_VERSION as f64 {
            return Err(format!("The file is version {}; this Neximus reads version {FORMAT_VERSION}. Update Neximus.", data["version"]));
        }
        data["flows"].as_array().cloned().unwrap_or_default()
    } else if data.is_object() && data["nodes"].is_array() {
        vec![data.clone()]
    } else {
        return Err(format!("Expected {{\"format\": \"{FORMAT}\", \"flows\": [...]}}, a list of flows, or one flow with \"name\", \"nodes\" and \"edges\"."));
    };
    if list.is_empty() {
        return Err("The file has no flows.".into());
    }
    if list.len() > MAX_FLOWS {
        return Err(format!("The file has {} flows; import at most {MAX_FLOWS} at a time.", list.len()));
    }
    let mut ctx = Ctx { servers, errors: Vec::new(), warnings: Vec::new() };
    let many = list.len() > 1;
    let flows: Vec<Value> = list.iter().enumerate().filter_map(|(i, raw)| read_flow(raw, &if many { format!("flows[{i}]") } else { "flow".into() }, &mut ctx)).collect();
    if !ctx.errors.is_empty() {
        let n = ctx.errors.len();
        let shown: Vec<&String> = ctx.errors.iter().take(40).collect();
        let more = if n > shown.len() { format!("\n- ... and {} more", n - shown.len()) } else { String::new() };
        return Err(format!(
            "The file has {}:\n- {}{more}",
            if n == 1 { "a problem".to_string() } else { format!("{n} problems") },
            shown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n- ")
        ));
    }
    Ok(Imported { flows, warnings: ctx.warnings })
}

/// "Deploy" -> "Deploy (imported)", "Deploy (imported 2)", ... when a flow of that name exists.
pub fn imported_name(name: &str, taken: &HashSet<String>) -> String {
    let names: HashSet<String> = taken.iter().map(|n| n.to_lowercase()).collect();
    if !names.contains(&name.to_lowercase()) {
        return name.to_string();
    }
    let head: String = name.chars().take(44).collect();
    let mut i = 1;
    loop {
        let candidate = format!("{head} (imported{})", if i > 1 { format!(" {i}") } else { String::new() });
        if !names.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        i += 1;
    }
}

// ---------- the guide for an AI agent ----------

pub fn example_file(folder: &str, server_name: &str) -> Value {
    let project = if folder.is_empty() { "/home/me/projects/my-app".to_string() } else { folder.to_string() };
    let dist = format!("{project}/dist");
    json!({
        "format": FORMAT, "version": FORMAT_VERSION,
        "flows": [{
            "name": "Publish my-app",
            "nodes": [
                {"id": "start", "type": "trigger.manual", "name": "Run by hand"},
                {"id": "build", "type": "local.command", "name": "Build", "config": {"folder": project, "command": "npm ci\nnpm run build", "timeout": 15}},
                {"id": "upload", "type": "deploy.upload", "name": "Upload", "config": {"folder": dist, "server": server_name, "target": "/var/www/my-app", "strategy": "releases", "keep": 5}},
                {"id": "restart", "type": "ssh.command", "name": "Restart", "config": {"server": server_name, "cwd": "{{release.path}}", "script": "npm ci --omit=dev\npm2 reload my-app"}},
                {"id": "check", "type": "http.check", "name": "Health check", "config": {"url": "https://example.com/health", "expect": "200-399", "retries": 10}},
                {"id": "rollback", "type": "deploy.rollback", "name": "Roll back", "config": {"server": server_name, "mode": "previous"}}
            ],
            "edges": [
                {"from": "start", "port": "success", "to": "build"},
                {"from": "build", "port": "success", "to": "upload"},
                {"from": "upload", "port": "success", "to": "restart"},
                {"from": "restart", "port": "success", "to": "check"},
                {"from": "check", "port": "error", "to": "rollback"}
            ]
        }]
    })
}

fn md(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn field_row(f: &nodes::Field) -> String {
    let kind = match f.kind {
        Kind::Select => format!("one of {}", f.options.iter().map(|(v, _)| format!("`{v}`")).collect::<Vec<_>>().join(", ")),
        Kind::Checkbox => "true / false".into(),
        Kind::Server => "SSH server name".into(),
        Kind::Folder => format!("folder on {MACHINE} (absolute path)"),
        Kind::RemoteFolder => "folder on the server".into(),
        Kind::RemoteFile => "file on the server".into(),
        Kind::Code => "shell commands (lines)".into(),
        Kind::Textarea => "text (lines)".into(),
        Kind::Tree => "paths to leave out, one per line (usually omit)".into(),
        k => k.name().into(),
    };
    let when = if f.show_if.is_empty() {
        String::new()
    } else {
        format!(
            " Only when {}.",
            f.show_if.iter().map(|(k, v)| format!("`{k}` is {}", v.iter().map(|x| format!("`{x}`")).collect::<Vec<_>>().join(" or "))).collect::<Vec<_>>().join(" and ")
        )
    };
    let def = match &f.default {
        Value::Null => String::new(),
        Value::String(s) if s.is_empty() => String::new(),
        v => format!("`{}`", md(&v.to_string())),
    };
    let help = if f.help.is_empty() { String::new() } else { format!(" {}", md(&f.help)) };
    format!("| `{}` | {} | {} | {def} | {}.{help}{} |", f.key, md(&kind), if f.required { "yes" } else { "" }, md(&f.label), md(&when))
}

/// Markdown that tells a coding agent how to write a flow file this Neximus imports.
pub fn agent_guide(servers: &[Value], folder: &str) -> String {
    let names: Vec<String> = servers.iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").filter_map(|s| s["name"].as_str().map(String::from)).collect();
    let groups = [("trigger", "Triggers (start a flow)"), ("action", "Actions"), ("deploy", "Deploy"), ("logic", "Logic")];
    let sections: Vec<String> = groups
        .iter()
        .filter_map(|(group, title)| {
            let list: Vec<&NodeType> = nodes::types().iter().filter(|t| t.group == *group).collect();
            if list.is_empty() {
                return None;
            }
            let body: Vec<String> = list
                .iter()
                .map(|t| {
                    let head = format!("#### `{}` - {}\n\n{} Outputs: {}.", t.key, t.label, t.description, t.outputs.iter().map(|o| format!("`{o}`")).collect::<Vec<_>>().join(", "));
                    if t.fields.is_empty() {
                        format!("{head} No config.")
                    } else {
                        format!("{head}\n\n| config key | value | required | default | meaning |\n|---|---|---|---|---|\n{}", t.fields.iter().map(field_row).collect::<Vec<_>>().join("\n"))
                    }
                })
                .collect();
            Some(format!("### {title}\n\n{}", body.join("\n\n")))
        })
        .collect();
    let example = serde_json::to_string_pretty(&example_file(folder, names.first().map(String::as_str).unwrap_or("my-server"))).unwrap_or_default();
    let servers_line = if names.is_empty() {
        "There are no saved servers yet: use a placeholder name; the user picks the server after importing.".to_string()
    } else {
        format!("Saved servers: {}.", names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", "))
    };
    let vars = TEMPLATE_VARIABLES.iter().map(|(k, v)| format!("| `{{{{{k}}}}}` | {} |", md(v))).collect::<Vec<_>>().join("\n");
    format!(
        r#"{GUIDE_MARK}
# Neximus Publish: writing a flow file

Neximus Agent Coder runs on {MACHINE} (Linux). Its **Publish** menu runs *flows*: a trigger starts the flow, then nodes run one after another along the wires; a node's output port (`success` / `error`, or `true` / `false` for If) picks the next node. The user imports a flow file in **Publish > Import**.

Write the file as `{AGENT_FLOW_FILE}` in the project folder{folder_note}. Write only JSON, no comments.

## File format

```json
{{ "format": "{FORMAT}", "version": {FORMAT_VERSION}, "flows": [ {{ "name": "...", "nodes": [ ... ], "edges": [ ... ] }} ] }}
```

- **node**: `{{"id", "type", "name", "config", "x", "y", "disabled"}}`. `type` is one of the node types below. `id` is any short string, unique in the flow; edges use it (Neximus gives every node a new id on import). `name` must be unique in the flow; templates refer to it. Leave out `x` / `y` and the flow is laid out from left to right. Leave out config keys you don't need: their default applies.
- **edge**: `{{"from": "<node id or name>", "port": "success", "to": "<node id or name>"}}`. Nothing can wire *into* a trigger. Wire an `error` port to a rollback or notification node, or leave it unwired (the flow then stops as failed).
- A flow needs a trigger node, usually `trigger.manual`. Imported flows are inactive: schedules and file watchers start only after the user switches the flow on.
- **SSH servers**: a `server` field takes the *name* of a server saved in Neximus's SSH menu. {servers_line} Never put passwords, tokens or keys into the file.
- **Paths**: `folder` fields are absolute paths on {MACHINE}; remote folders are paths on the server.
- Commands in `code` fields run in a shell (bash on this machine; bash on the server); a non-zero exit code fails the node.

## Templates

Text fields can use `{{{{ ... }}}}`, filled in when the flow runs:

| template | value |
|---|---|
{vars}

## Node types

{sections}

## Example

```json
{example}
```


Ask the user for anything you cannot find in the project (server, target folder, health-check URL) instead of guessing, and tell them to import `{AGENT_FLOW_FILE}` in Publish > Import.
"#,
        folder_note = if folder.is_empty() { String::new() } else { format!(" (`{folder}`)") },
        sections = sections.join("\n\n"),
    )
}

pub fn is_guide_file(text: &str) -> bool {
    text.starts_with(GUIDE_MARK)
}

/// Writes the guide into an agent's folder; a file of that name Neximus did not write stays.
pub fn write_guide(folder: &str, text: &str) -> Result<String, String> {
    let file = Path::new(folder).join(AGENT_GUIDE_FILE);
    match crate::os::fs::read_to_string(&file) {
        Ok(existing) if !is_guide_file(&existing) => return Err(format!("{} exists and was not written by Neximus, so it was left alone.", file.display())),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Cannot read {}: {e}", file.display())),
        _ => {}
    }
    crate::os::fs::write(&file, text).map_err(|e| format!("Cannot write {}: {e}", file.display()))?;
    Ok(file.to_string_lossy().into_owned())
}

/// The flow file an agent wrote into its folder: (path, text).
pub fn read_agent_flow_file(folder: &str, agent_name: &str) -> Result<(String, String), String> {
    let file = Path::new(folder).join(AGENT_FLOW_FILE);
    match crate::os::fs::metadata(&file) {
        Ok(m) if m.len() > 8 * 1024 * 1024 => Err(format!("{} is larger than 8 MB.", file.display())),
        Ok(_) => crate::os::fs::read_to_string(&file).map(|t| (file.to_string_lossy().into_owned(), t)).map_err(|e| format!("Cannot read {}: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!("{agent_name} has not written {AGENT_FLOW_FILE} yet (looked in {folder}).")),
        Err(e) => Err(format!("Cannot read {}: {e}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn servers() -> Vec<Value> {
        vec![json!({"id": "s1", "name": "Prod", "host": "1.2.3.4", "username": "root", "protocol": "ssh"}), json!({"id": "f1", "name": "Ftp", "host": "ftp.x", "protocol": "ftp"})]
    }

    #[test]
    fn export_strips_secrets() {
        let flow = json!({"name": "Web", "nodes": [
            {"id": "a", "type": "trigger.manual", "name": "Go", "x": 0, "y": 0, "config": {}},
            {"id": "b", "type": "deploy.git", "name": "Git", "x": 1, "y": 2, "config": {"server": "s1", "repo": "https://bob:hunter2@github.com/x/y.git"}},
            {"id": "c", "type": "deploy.docker", "name": "Run", "x": 1, "y": 2, "config": {"server": "gone", "mode": "run", "env": "DB_PASSWORD=abc\nPORT=80\nAPI_TOKEN=\nexport GH_TOKEN=zz", "image": "https://ghp_abcdefghijklmnopqrstuvwxyz@ghcr.io"}}
        ], "edges": [{"id": "e", "from": "a", "port": "success", "to": "b"}]});
        let out = export_flows(&[flow], &servers());
        let f = &out["flows"][0];
        assert_eq!(out["format"], FORMAT);
        assert_eq!(f["nodes"][1]["config"]["server"], "Prod");
        assert_eq!(f["nodes"][1]["config"]["repo"], "https://bob@github.com/x/y.git");
        assert_eq!(f["nodes"][2]["config"]["env"], "DB_PASSWORD=\nPORT=80\nAPI_TOKEN=\nexport GH_TOKEN=");
        assert_eq!(f["nodes"][2]["config"]["image"], "https://ghcr.io");
        assert_eq!(f["edges"][0]["from"], "n1");
        let warnings = out["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 4);
        assert_eq!(export_file_name("My flow!"), "My-flow.neximus-flow.json");
    }

    #[test]
    fn import_checks() {
        let ok = parse_import(
            r#"{"format":"neximus.flows","version":1,"flows":[{"name":"A","active":true,"nodes":[
                {"id":"s","type":"trigger.manual"},
                {"id":"u","type":"deploy.upload","config":{"server":"root@1.2.3.4","folder":"/x","strategy":"releases","keep":"3","skipSame":"true","bogus":1}},
                {"type":"ssh.command","name":"Restart","config":{"server":"Nobody"}}
            ],"edges":[{"from":"s","to":"u"},{"from":"u","port":"error","to":"Restart"}]}]}"#,
            &servers(),
        )
        .unwrap();
        let f = &ok.flows[0];
        assert_eq!(f["active"], false);
        assert_eq!(f["nodes"][1]["config"]["server"], "s1");
        assert_eq!(f["nodes"][1]["config"]["keep"], 3);
        assert_eq!(f["nodes"][1]["config"]["skipSame"], true);
        assert_eq!(f["edges"].as_array().unwrap().len(), 2);
        assert_eq!(f["edges"][0]["port"], "success");
        assert!(f["nodes"][2]["x"].is_i64());
        assert!(ok.warnings.iter().any(|w| w.contains("imported as inactive")));
        assert!(ok.warnings.iter().any(|w| w.contains("Nobody")));
        assert!(ok.warnings.iter().any(|w| w.contains("\"bogus\"")));
        assert!(ok.warnings.iter().any(|w| w.contains("\"Commands\" is empty")));

        let bad = parse_import(
            r#"[{"name":"B","nodes":[{"id":"a","type":"trigger.manual"},{"id":"b","type":"nope"},{"id":"c","type":"logic.if","config":{"op":"maybe"}}],
                "edges":[{"from":"c","to":"a"},{"from":"c","port":"success","to":"zz"},{"from":"a","port":"error","to":"c"}]}]"#,
            &servers(),
        )
        .unwrap_err();
        assert!(bad.contains("5 problems"), "{bad}");
        assert!(bad.contains("\"nope\" is not a node type"));
        assert!(bad.contains("\"maybe\"; use one of"));
        assert!(bad.contains("goes into the trigger"));
        assert!(bad.contains("\"zz\" is not the id or name"));
        assert!(bad.contains(".port \"error\""));
        assert!(parse_import("{", &[]).unwrap_err().starts_with("This is not valid JSON"));
        assert_eq!(parse_import("", &[]).err().unwrap(), "The file is empty.");
        assert!(parse_import(r#"{"format":"x","flows":[]}"#, &[]).unwrap_err().contains("\"format\" is \"x\""));
    }

    #[test]
    fn names() {
        let taken: HashSet<String> = ["Deploy".to_string(), "deploy (imported)".to_string()].into_iter().collect();
        assert_eq!(imported_name("Other", &taken), "Other");
        assert_eq!(imported_name("Deploy", &taken), "Deploy (imported 2)");
    }

    #[test]
    fn guide_and_example() {
        let g = agent_guide(&servers(), "/p");
        assert!(is_guide_file(&g));
        assert!(g.contains("`deploy.upload`") && g.contains("`Prod`") && g.contains("{{release.path}}"));
        // the example imports cleanly against its own server name
        let ex = example_file("/p", "Prod").to_string();
        let r = parse_import(&ex, &servers()).unwrap();
        assert_eq!(r.flows[0]["nodes"].as_array().unwrap().len(), 6);
    }
}
