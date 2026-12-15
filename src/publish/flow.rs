//! Flows (legacy/server/publish.js): normalizing what the editor saves, the {{ templates }}, the settings of a node
//! with defaults filled in, cron expressions and the local time they use.
use crate::os::posix::libc;
use super::nodes::{self, Kind, NodeType};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub fn uuid() -> String {
    crate::agents::uuid()
}

pub fn now_iso() -> String {
    crate::agents::chrono_now()
}

pub fn now_ms() -> i64 {
    crate::term::session::now_ms()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn clamp(v: &Value, min: f64, max: f64) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(*b as i32 as f64),
        _ => None,
    }?;
    n.is_finite().then(|| n.clamp(min, max))
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// What the editor or an import hands in, made safe to keep: known node types, unique node names (templates
/// refer to them), settings of known fields only, wires between existing nodes on real ports, never into a trigger.
pub fn normalize_flow(input: &Value, existing: Option<&Value>) -> Value {
    let mut merged = existing.cloned().unwrap_or_else(|| json!({}));
    if let (Some(m), Some(i)) = (merged.as_object_mut(), input.as_object()) {
        for (k, v) in i {
            m.insert(k.clone(), v.clone());
        }
    }
    let name = truncate(merged["name"].as_str().unwrap_or("").trim(), 60);
    let name = if name.is_empty() { "Untitled flow".to_string() } else { name };
    let mut nodes: Vec<Value> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    for raw in merged["nodes"].as_array().cloned().unwrap_or_default().iter().take(200) {
        let Some(t) = raw["type"].as_str().and_then(nodes::node_type) else { continue };
        let rid = raw["id"].as_str().unwrap_or("");
        let id = if valid_id(rid) && !nodes.iter().any(|n| n["id"] == rid) { rid.to_string() } else { uuid() };
        let base = truncate(raw["name"].as_str().unwrap_or("").trim(), 60);
        let base = if base.is_empty() { t.label.clone() } else { base };
        let mut node_name = base.clone();
        let mut i = 2;
        while names.contains(&node_name.to_lowercase()) {
            node_name = format!("{base} {i}");
            i += 1;
        }
        names.insert(node_name.to_lowercase());
        let mut config = Map::new();
        for f in &t.fields {
            let v = &raw["config"][f.key];
            if v.is_null() {
                continue;
            }
            let val = match f.kind {
                Kind::Checkbox => Value::Bool(truthy(v)),
                Kind::Number => {
                    if v.as_str() == Some("") {
                        json!("")
                    } else {
                        clamp(v, 0.0, 1e6).map(num).unwrap_or(json!(""))
                    }
                }
                _ => {
                    let s = match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    json!(truncate(&s, if f.kind == Kind::Tree { 200_000 } else { 20_000 }))
                }
            };
            config.insert(f.key.to_string(), val);
        }
        nodes.push(json!({
            "id": id, "type": t.key, "name": node_name,
            "x": clamp(&raw["x"], -20000.0, 20000.0).unwrap_or(0.0).round() as i64,
            "y": clamp(&raw["y"], -20000.0, 20000.0).unwrap_or(0.0).round() as i64,
            "disabled": truthy(&raw["disabled"]),
            "config": Value::Object(config),
        }));
    }
    let by_id: HashMap<String, &Value> = nodes.iter().map(|n| (n["id"].as_str().unwrap_or("").to_string(), n)).collect();
    let mut edges: Vec<Value> = Vec::new();
    for raw in merged["edges"].as_array().cloned().unwrap_or_default().iter().take(1000) {
        let (Some(from), Some(to)) = (raw["from"].as_str().and_then(|k| by_id.get(k)), raw["to"].as_str().and_then(|k| by_id.get(k))) else { continue };
        if from["id"] == to["id"] {
            continue;
        }
        let (Some(ft), Some(tt)) = (nodes::node_type(from["type"].as_str().unwrap_or("")), nodes::node_type(to["type"].as_str().unwrap_or(""))) else { continue };
        if tt.is_trigger() {
            continue;
        }
        let port = raw["port"].as_str().unwrap_or("");
        if !ft.outputs.contains(&port) {
            continue;
        }
        if edges.iter().any(|e| e["from"] == from["id"] && e["port"] == port && e["to"] == to["id"]) {
            continue;
        }
        let rid = raw["id"].as_str().unwrap_or("");
        edges.push(json!({"id": if valid_id(rid) { rid.to_string() } else { uuid() }, "from": from["id"], "port": port, "to": to["id"]}));
    }
    let ex = existing.cloned().unwrap_or(Value::Null);
    let mut out = json!({
        "id": ex["id"].as_str().map(String::from).unwrap_or_else(uuid),
        "name": name,
        "active": truthy(&merged["active"]),
        "nodes": nodes,
        "edges": edges,
        "createdAt": ex["createdAt"].as_str().map(String::from).unwrap_or_else(now_iso),
        "updatedAt": now_iso(),
    });
    // the agent that wrote the flow (Workspace > Publish with the agent) and whether it fixes failed runs
    if let Some(agent) = merged["agentId"].as_str().filter(|a| valid_id(a)) {
        out["agentId"] = json!(agent);
        out["autoFix"] = json!(merged["autoFix"].as_bool().unwrap_or(true));
    }
    out
}

fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        _ => true,
    }
}

/// A new flow starts with a Manual trigger.
pub fn new_flow(name: &str) -> Value {
    normalize_flow(&json!({"name": name, "nodes": [{"type": "trigger.manual", "name": "Run by hand", "x": 80, "y": 200}], "edges": []}), None)
}

// ---------- templates: {{ trigger.files }}, {{ release.path }}, {{ nodes["Build"].output }} ----------

fn lookup<'a>(context: &'a Value, expr: &str) -> Option<&'a Value> {
    let mut value = context;
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < chars.len() && chars[*i].is_whitespace() {
            *i += 1;
        }
    };
    let mut first = true;
    loop {
        skip_ws(&mut i);
        if i >= chars.len() {
            break;
        }
        let key: String;
        if chars[i] == '[' {
            i += 1;
            skip_ws(&mut i);
            let q = *chars.get(i)?;
            if q != '"' && q != '\'' {
                return None;
            }
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != q {
                i += 1;
            }
            if i >= chars.len() {
                return None;
            }
            key = chars[start..i].iter().collect();
            i += 1;
            skip_ws(&mut i);
            if chars.get(i) != Some(&']') {
                return None;
            }
            i += 1;
        } else {
            if chars[i] == '.' {
                if first {
                    return None;
                }
                i += 1;
                skip_ws(&mut i);
            } else if !first {
                return None;
            }
            let start = i;
            if i < chars.len() && (chars[i].is_alphabetic() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$' || chars[i] == '-') {
                    i += 1;
                }
            } else {
                return None;
            }
            key = chars[start..i].iter().collect();
        }
        first = false;
        value = value.get(&key)?;
    }
    if first {
        return None;
    }
    Some(value)
}

pub fn expand_template(text: &str, context: &Value) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        let expr = &after[..end];
        if expr.contains('{') || expr.contains('}') || expr.trim().is_empty() {
            out.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..start]);
        // {{vault:name.field}}: a value of the Vault (left as it is when there is no such value, so the step
        // fails on it instead of running with an empty password)
        if expr.trim().starts_with("vault:") {
            match crate::vault::lookup_ref(expr) {
                Some(v) => out.push_str(&v),
                None => out.push_str(&rest[start..start + 2 + end + 2]),
            }
            rest = &after[end + 2..];
            continue;
        }
        match lookup(context, expr.trim()) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => out.push_str(s),
            Some(v @ (Value::Object(_) | Value::Array(_))) => out.push_str(&v.to_string()),
            Some(v) => out.push_str(&v.to_string()),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// A node's settings with defaults filled in and templates expanded; an empty required field is an error.
pub fn resolve_config(t: &NodeType, config: &Value, expand: &dyn Fn(&str) -> String) -> Result<Value, String> {
    let mut cfg = Map::new();
    for f in &t.fields {
        let mut v = nodes::raw_value(config, f.key).cloned().unwrap_or(Value::Null);
        if v.is_null() {
            v = if f.default.is_null() {
                if f.kind == Kind::Checkbox {
                    json!(false)
                } else {
                    json!("")
                }
            } else {
                f.default.clone()
            };
        }
        let v = match f.kind {
            Kind::Number => {
                let n = clamp(&v, f64::MIN, f64::MAX).filter(|n| *n != 0.0).or_else(|| clamp(&f.default, f64::MIN, f64::MAX)).unwrap_or(0.0);
                num(n)
            }
            Kind::Checkbox => Value::Bool(truthy(&v)),
            Kind::Server | Kind::Select | Kind::Tree => json!(as_text(&v)),
            _ if f.late => json!(as_text(&v)),
            _ => json!(expand(&as_text(&v))),
        };
        cfg.insert(f.key.to_string(), v);
    }
    let cfg = Value::Object(cfg);
    for f in &t.fields {
        if f.required && nodes::field_visible(f, &cfg, t) && as_text(&cfg[f.key]).trim().is_empty() {
            return Err(format!("\"{}\" is empty.", f.label));
        }
    }
    Ok(cfg)
}

pub fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

// ---------- local time ----------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Local {
    pub year: i32,
    pub month: u32, // 1-12
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub weekday: u32, // 0 = Sunday
}

pub fn local(epoch_secs: i64) -> Local {
    unsafe {
        let t: libc::time_t = epoch_secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        Local {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec as u32,
            weekday: tm.tm_wday as u32,
        }
    }
}

/// "2026-11-15 14:03:09" in local time, from milliseconds.
pub fn local_stamp(ms: i64) -> String {
    let l = local(ms.div_euclid(1000));
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second)
}

/// The release name of a run: 20261110-214941 (local time).
pub fn release_stamp(ms: i64) -> String {
    let l = local(ms.div_euclid(1000));
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second)
}

// ---------- cron ----------

pub struct Cron {
    minute: HashSet<u32>,
    hour: HashSet<u32>,
    dom: HashSet<u32>,
    month: HashSet<u32>,
    dow: HashSet<u32>,
    dom_any: bool,
    dow_any: bool,
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn cron_field(text: &str, min: u32, max: u32, names: Option<&[&str]>, offset: u32) -> Result<HashSet<u32>, String> {
    let re = regex::Regex::new(r"^(?:(\*)|([a-z0-9]+)(?:-([a-z0-9]+))?)(?:/(\d+))?$").unwrap();
    let mut set = HashSet::new();
    for part in text.to_lowercase().split(',') {
        let m = re.captures(part).ok_or_else(|| format!("\"{part}\" is not a valid cron value."))?;
        let value = |v: &str| -> Result<u32, String> {
            let named = names.and_then(|n| n.iter().position(|x| *x == v));
            let n = match named {
                Some(i) => Some(i as u32 + offset),
                None => v.parse::<u32>().ok(),
            };
            match n {
                Some(n) if n >= min && n <= max => Ok(n),
                _ => Err(format!("\"{v}\" is out of range ({min}-{max}).")),
            }
        };
        let step: u32 = m.get(4).map(|s| s.as_str().parse().unwrap_or(0)).unwrap_or(1);
        if step == 0 {
            return Err("A cron step cannot be 0.".into());
        }
        let star = m.get(1).is_some();
        let a = if star { min } else { value(m.get(2).unwrap().as_str())? };
        let b = if star {
            max
        } else if let Some(b) = m.get(3) {
            value(b.as_str())?
        } else if m.get(4).is_some() {
            max
        } else {
            a
        };
        if a > b {
            return Err(format!("\"{part}\" is an empty range."));
        }
        let mut v = a;
        while v <= b {
            set.insert(v);
            v += step;
        }
    }
    Ok(set)
}

pub fn parse_cron(expr: &str) -> Result<Cron, String> {
    let e = expr.trim();
    let text = match e.to_lowercase().as_str() {
        "@hourly" => "0 * * * *".to_string(),
        "@daily" | "@midnight" => "0 0 * * *".to_string(),
        "@weekly" => "0 0 * * 0".to_string(),
        "@monthly" => "0 0 1 * *".to_string(),
        "@yearly" | "@annually" => "0 0 1 1 *".to_string(),
        _ => e.to_string(),
    };
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 {
        return Err("A cron expression has 5 fields: minute hour day month weekday.".into());
    }
    let mut dow = cron_field(parts[4], 0, 7, Some(&DAYS), 0)?;
    if dow.contains(&7) {
        dow.insert(0);
    }
    Ok(Cron {
        minute: cron_field(parts[0], 0, 59, None, 0)?,
        hour: cron_field(parts[1], 0, 23, None, 0)?,
        dom: cron_field(parts[2], 1, 31, None, 0)?,
        month: cron_field(parts[3], 1, 12, Some(&MONTHS), 1)?,
        dow,
        dom_any: parts[2] == "*",
        dow_any: parts[4] == "*",
    })
}

impl Cron {
    pub fn matches(&self, d: &Local) -> bool {
        if !self.minute.contains(&d.minute) || !self.hour.contains(&d.hour) || !self.month.contains(&d.month) {
            return false;
        }
        let dom = self.dom.contains(&d.day);
        let dow = self.dow.contains(&d.weekday);
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            _ => dom || dow, // like cron: either day field may match
        }
    }
}

/// The next `count` times (epoch seconds) the expression fires after `from`.
pub fn next_cron_runs(expr: &str, count: usize, from_secs: i64) -> Result<Vec<i64>, String> {
    let c = parse_cron(expr)?;
    let mut out = Vec::new();
    let mut t = from_secs - from_secs.rem_euclid(60);
    let mut i = 0;
    while i < 2 * 366 * 24 * 60 && out.len() < count {
        i += 1;
        t += 60;
        let d = local(t);
        if !c.hour.contains(&d.hour) {
            t += (59 - d.minute as i64) * 60; // skip the rest of this hour
            continue;
        }
        if c.matches(&d) {
            out.push(t);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        let ctx = json!({"release": {"path": "/srv/r/1"}, "nodes": {"Build": {"output": "ok", "exitCode": 0}}, "trigger": {"count": 3}});
        assert_eq!(expand_template("cd {{release.path}} && {{ nodes[\"Build\"].output }}", &ctx), "cd /srv/r/1 && ok");
        assert_eq!(expand_template("{{nodes.Build.exitCode}}/{{trigger.count}}", &ctx), "0/3");
        assert_eq!(expand_template("{{missing.x}}|{{nodes['Build'].output}}", &ctx), "|ok");
        assert_eq!(expand_template("{{release}}", &ctx), "{\"path\":\"/srv/r/1\"}");
        assert_eq!(expand_template("a {{ b", &ctx), "a {{ b");
        assert_eq!(expand_template("{{nodes.Build.output junk}}", &ctx), "");
    }

    #[test]
    fn cron() {
        assert!(parse_cron("0 2 * * *").is_ok());
        assert!(parse_cron("*/15 * * * mon-fri").is_ok());
        assert!(parse_cron("@daily").is_ok());
        assert!(parse_cron("61 * * * *").is_err());
        assert!(parse_cron("* * *").is_err());
        assert!(parse_cron("*/0 * * * *").is_err());
        let c = parse_cron("30 14 * * *").unwrap();
        assert!(c.matches(&Local { year: 2026, month: 3, day: 2, hour: 14, minute: 30, second: 0, weekday: 1 }));
        assert!(!c.matches(&Local { year: 2026, month: 3, day: 2, hour: 14, minute: 31, second: 0, weekday: 1 }));
        // day of month or weekday, like cron
        let both = parse_cron("0 0 1 * 0").unwrap();
        assert!(both.matches(&Local { year: 2026, month: 3, day: 8, hour: 0, minute: 0, second: 0, weekday: 0 }));
        assert!(both.matches(&Local { year: 2026, month: 3, day: 1, hour: 0, minute: 0, second: 0, weekday: 3 }));
        let now = 1_800_000_000;
        let next = next_cron_runs("*/15 * * * *", 3, now).unwrap();
        assert_eq!(next.len(), 3);
        assert!(next.iter().all(|t| local(*t).minute % 15 == 0 && *t > now));
        assert_eq!(next[1] - next[0], 900);
        assert!(next_cron_runs("0 0 31 2 *", 3, now).unwrap().is_empty());
    }

    #[test]
    fn normalize() {
        let f = normalize_flow(
            &json!({"name": "  ", "nodes": [
                {"id": "a", "type": "trigger.manual", "name": "Go"},
                {"id": "b", "type": "local.command", "name": "Go", "config": {"folder": "/x", "timeout": "12", "bogus": 1}},
                {"id": "c", "type": "nope"}
            ], "edges": [
                {"from": "a", "port": "success", "to": "b"},
                {"from": "b", "port": "success", "to": "a"},
                {"from": "b", "port": "weird", "to": "b"},
                {"from": "a", "port": "success", "to": "b"}
            ]}),
            None,
        );
        assert_eq!(f["name"], "Untitled flow");
        assert_eq!(f["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(f["nodes"][1]["name"], "Go 2");
        assert_eq!(f["nodes"][1]["config"]["timeout"], 12);
        assert!(f["nodes"][1]["config"].get("bogus").is_none());
        assert_eq!(f["edges"].as_array().unwrap().len(), 1);
        assert!(f.get("agentId").is_none());
        // the agent link is kept (and saved again by the editor)
        let linked = normalize_flow(&json!({"name": "P", "agentId": "a-1", "autoFix": false, "nodes": []}), None);
        assert_eq!(linked["agentId"], "a-1");
        assert_eq!(linked["autoFix"], false);
        let again = normalize_flow(&json!({"name": "P2"}), Some(&linked));
        assert_eq!((again["agentId"].as_str(), again["autoFix"].as_bool()), (Some("a-1"), Some(false)));
        assert!(normalize_flow(&json!({"agentId": "bad id!"}), None).get("agentId").is_none());
    }

    #[test]
    fn config_defaults() {
        let t = nodes::node_type("ssh.command").unwrap();
        let err = resolve_config(t, &json!({"server": "s"}), &|s| s.to_string()).unwrap_err();
        assert!(err.contains("Commands"));
        let cfg = resolve_config(t, &json!({"server": "s", "script": "ls {{x}}", "timeout": ""}), &|s| s.replace("{{x}}", "/")).unwrap();
        assert_eq!(cfg["script"], "ls /");
        assert_eq!(cfg["timeout"], 30);
        assert_eq!(cfg["setE"], true);
    }
}
