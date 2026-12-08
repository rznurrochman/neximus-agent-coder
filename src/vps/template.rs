//! Templates: a list of steps (a command per distro family, a check that says "already done", a rollback) and the
//! variables their commands use (`{{user}}`, `{{domain}}`, `{{ssh_port}}`). Saved as JSON in "vps_templates".
use super::distro::Family;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// A text for each family. Empty: the step does not apply to that family.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PerFamily {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub debian: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rhel: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arch: String,
}

impl PerFamily {
    pub fn all(text: &str) -> PerFamily {
        PerFamily { debian: text.into(), rhel: text.into(), arch: text.into() }
    }
    pub fn of(debian: &str, rhel: &str, arch: &str) -> PerFamily {
        PerFamily { debian: debian.into(), rhel: rhel.into(), arch: arch.into() }
    }
    pub fn get(&self, f: Family) -> &str {
        match f {
            Family::Debian => &self.debian,
            Family::Rhel => &self.rhel,
            Family::Arch => &self.arch,
        }
    }
    pub fn set(&mut self, f: Family, text: String) {
        match f {
            Family::Debian => self.debian = text,
            Family::Rhel => self.rhel = text,
            Family::Arch => self.arch = text,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.debian.is_empty() && self.rhel.is_empty() && self.arch.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VarKind {
    #[default]
    Text,
    Number,
    Bool,
    Choice,
    /// a password: generated when empty, stored encrypted, masked everywhere
    Secret,
    /// one item per line, fields split by spaces (a site per domain: "example.com php")
    Lines,
    /// an SSH public key line (picked from ~/.ssh or the SSH Keys menu)
    Key,
    /// a file of this machine (its content is sent: `{{name_b64}}`)
    File,
}

pub const VAR_KINDS: &[(&str, VarKind)] = &[("text", VarKind::Text), ("number", VarKind::Number), ("bool", VarKind::Bool), ("choice", VarKind::Choice), ("secret", VarKind::Secret), ("lines", VarKind::Lines), ("key", VarKind::Key), ("file", VarKind::File)];

impl VarKind {
    pub fn key(self) -> &'static str {
        VAR_KINDS.iter().find(|k| k.1 == self).map(|k| k.0).unwrap_or("text")
    }
    pub fn from_key(k: &str) -> Option<VarKind> {
        VAR_KINDS.iter().find(|x| x.0 == k).map(|x| x.1)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Var {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: VarKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    /// the choices of a `choice`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// the field names of each line of a `lines` (the first is required)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// what the value must look like: user, domain, port, ports, email, number, timezone, locale, hostname, path
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    /// shown only when this condition holds (same syntax as a step's `when`)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub when: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StepKind {
    /// commands run on the server
    #[default]
    Shell,
    /// Neximus opens a NEW SSH connection with the new user + key (+ port) before any lock-down
    TestLogin,
    /// commands that can lock you out: they only run after a TestLogin step passed in this run
    Lockdown,
}

pub const STEP_KINDS: &[(&str, StepKind)] = &[("shell", StepKind::Shell), ("test-login", StepKind::TestLogin), ("lockdown", StepKind::Lockdown)];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub name: String,
    /// steps of all chosen templates run sorted by it (hardening's SSH lock-down is last)
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub kind: StepKind,
    /// a condition on the variables: `x`, `!x`, `x == v`, `x != v`, `x has v`, joined with && and ||
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub when: String,
    /// a `lines` variable: the step runs once per line, with its fields as variables
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub foreach: String,
    #[serde(default)]
    pub cmd: PerFamily,
    /// exits 0 when the step is already done (it is skipped)
    #[serde(default)]
    pub check: PerFamily,
    #[serde(default)]
    pub rollback: PerFamily,
    /// ports this step opens in the firewall ("80/tcp 443/tcp"), for the report
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ports: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Ansible tasks (YAML) equivalent to the commands; empty: shell tasks made from the commands
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ansible: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub builtin: bool,
    /// the built-in template it was duplicated from
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub based_on: String,
    #[serde(default)]
    pub vars: Vec<Var>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
}

impl Template {
    pub fn var(&self, key: &str) -> Option<&Var> {
        self.vars.iter().find(|v| v.key == key)
    }

    /// The variables the commands use that the template does not declare (derived ones are known).
    pub fn undeclared(&self) -> Vec<String> {
        let mut used = BTreeSet::new();
        for s in &self.steps {
            for t in [&s.cmd, &s.check, &s.rollback] {
                for f in super::distro::FAMILIES {
                    for k in var_names(t.get(f)) {
                        used.insert(k);
                    }
                }
            }
            for k in var_names(&s.name).into_iter().chain(var_names(&s.ports)) {
                used.insert(k);
            }
        }
        let fields: BTreeSet<String> = self.vars.iter().flat_map(|v| v.fields.iter().cloned()).collect();
        used.into_iter().filter(|k| self.var(k).is_none() && !fields.contains(k) && !is_derived(k) && !k.ends_with("_b64") && !k.contains('.')).collect()
    }
}

/// Variables Neximus fills in itself.
pub const DERIVED: &[(&str, &str)] = &[
    ("host", "the server's address"),
    ("current_ssh_port", "the SSH port Neximus connects to now"),
    ("ssh_ports", "the current and the new SSH port, comma separated"),
    ("sudo_group", "sudo (Debian/Ubuntu) or wheel"),
    ("family", "debian, rhel or arch"),
    ("login_user", "the user Neximus logs in as"),
];

pub fn is_derived(k: &str) -> bool {
    DERIVED.iter().any(|d| d.0 == k)
}

// ---------- JSON ----------

/// A template as a JSON file to share.
pub fn to_json(t: &Template) -> String {
    let mut v = serde_json::to_value(t).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.remove("builtin");
        o.insert("neximusVpsTemplate".into(), serde_json::json!(1));
    }
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// Reads one template or a list of them; imported templates are never built-in.
pub fn from_json(text: &str) -> Result<Vec<Template>, String> {
    let v: serde_json::Value = serde_json::from_str(text.trim()).map_err(|e| format!("Not JSON: {e}"))?;
    let items = match v {
        serde_json::Value::Array(a) => a,
        o => vec![o],
    };
    let mut out = Vec::new();
    for mut it in items {
        if let Some(o) = it.as_object_mut() {
            o.remove("neximusVpsTemplate");
        }
        let mut t: Template = serde_json::from_value(it).map_err(|e| format!("Not a VPS template: {e}"))?;
        t.builtin = false;
        if t.name.trim().is_empty() {
            return Err("The template has no name.".into());
        }
        validate(&t)?;
        out.push(t);
    }
    if out.is_empty() {
        return Err("No template in the file.".into());
    }
    Ok(out)
}

/// Checks a template's shape (keys, ids, conditions).
pub fn validate(t: &Template) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for v in &t.vars {
        if !is_ident(&v.key) {
            return Err(format!("Variable \"{}\": use letters, digits and _ (starting with a letter).", v.key));
        }
        if v.kind == VarKind::Choice && v.options.is_empty() {
            return Err(format!("Variable \"{}\" is a choice without options.", v.key));
        }
    }
    for s in &t.steps {
        if s.id.trim().is_empty() || s.id.contains(char::is_whitespace) {
            return Err(format!("Step \"{}\" needs an id without spaces.", s.name));
        }
        if !ids.insert(s.id.clone()) {
            return Err(format!("Two steps have the id \"{}\".", s.id));
        }
        if s.name.trim().is_empty() {
            return Err(format!("Step {} has no name.", s.id));
        }
        parse_when(&s.when).map_err(|e| format!("Step \"{}\": {e}", s.name))?;
    }
    Ok(())
}

pub fn is_ident(k: &str) -> bool {
    let mut c = k.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic()) && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

// ---------- substitution ----------

fn var_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*\}\}").unwrap())
}

/// The variables named in a text.
pub fn var_names(text: &str) -> Vec<String> {
    var_re().captures_iter(text).map(|c| c[1].to_string()).collect()
}

/// What a secret becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretMode {
    /// left as `{{key}}` (the plan saved in vps_runs)
    Keep,
    /// `••••••••` (previews)
    Mask,
}

pub const MASK: &str = "••••••••";

/// Replaces `{{name}}` with its value. Secrets (`secrets`) follow `mode`; unknown names are left as they are and
/// returned in `missing`.
pub fn subst(text: &str, values: &BTreeMap<String, String>, secrets: &BTreeSet<String>, mode: SecretMode, missing: &mut BTreeSet<String>) -> String {
    var_re()
        .replace_all(text, |c: &regex::Captures| {
            let k = &c[1];
            if secrets.contains(k) {
                return match mode {
                    SecretMode::Keep => format!("{{{{{k}}}}}"),
                    SecretMode::Mask => MASK.to_string(),
                };
            }
            match values.get(k) {
                Some(v) => v.clone(),
                None => {
                    missing.insert(k.to_string());
                    c[0].to_string()
                }
            }
        })
        .into_owned()
}

/// Fills the secret placeholders left by `SecretMode::Keep` with `f(key)` (their values, or `${NX_KEY}` in a script).
pub fn fill_secrets(text: &str, secrets: &BTreeSet<String>, f: &dyn Fn(&str) -> String) -> String {
    var_re().replace_all(text, |c: &regex::Captures| if secrets.contains(&c[1]) { f(&c[1]) } else { c[0].to_string() }).into_owned()
}

/// Hides the values of secrets in a text (a log).
pub fn mask_values(text: &str, values: &[String]) -> String {
    let mut out = text.to_string();
    let mut vals: Vec<&String> = values.iter().filter(|v| v.len() >= 4).collect();
    vals.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in vals {
        out = out.replace(v.as_str(), MASK);
    }
    out
}

// ---------- conditions ----------

#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    Truthy(String, bool),
    Cmp(String, String, String),
}

/// `a && b || c`: a list of OR groups of AND terms.
pub fn parse_when(text: &str) -> Result<Vec<Vec<Cond>>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut groups = Vec::new();
    for g in text.split("||") {
        let mut terms = Vec::new();
        for t in g.split("&&") {
            let t = t.trim();
            if t.is_empty() {
                return Err(format!("empty term in \"{text}\""));
            }
            let mut found = None;
            for op in ["==", "!=", " has "] {
                if let Some((a, b)) = t.split_once(op) {
                    // the right side: a value, or another variable written {{name}}
                    found = Some(Cond::Cmp(a.trim().to_string(), op.trim().to_string(), b.trim().trim_matches('"').trim_matches('\'').to_string()));
                    break;
                }
            }
            let c = match found {
                Some(c) => c,
                None => match t.strip_prefix('!') {
                    Some(k) => Cond::Truthy(k.trim().to_string(), false),
                    None => Cond::Truthy(t.to_string(), true),
                },
            };
            let key = match &c {
                Cond::Truthy(k, _) | Cond::Cmp(k, _, _) => k,
            };
            if !key.chars().all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '.') || key.is_empty() {
                return Err(format!("\"{key}\" is not a variable name"));
            }
            terms.push(c);
        }
        groups.push(terms);
    }
    Ok(groups)
}

pub fn truthy(v: &str) -> bool {
    let v = v.trim();
    !(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("none"))
}

/// Evaluates a condition (an invalid one is false).
pub fn eval_when(text: &str, values: &BTreeMap<String, String>) -> bool {
    let Ok(groups) = parse_when(text) else { return false };
    if groups.is_empty() {
        return true;
    }
    let get = |k: &str| values.get(k).cloned().unwrap_or_default();
    groups.iter().any(|g| {
        g.iter().all(|c| match c {
            Cond::Truthy(k, want) => truthy(&get(k)) == *want,
            Cond::Cmp(k, op, v) => {
                let val = get(k);
                let v = &match v.strip_prefix("{{").and_then(|x| x.strip_suffix("}}")) {
                    Some(name) => get(name.trim()),
                    None => v.clone(),
                };
                match op.as_str() {
                    "==" => val == *v,
                    "!=" => val != *v,
                    _ => val.split_whitespace().any(|x| x == v),
                }
            }
        })
    })
}

// ---------- the variables in a text format (the template editor) ----------

/// One variable per line: `key | kind | label | default | options or fields | check | help`.
pub fn vars_to_text(vars: &[Var]) -> String {
    vars.iter()
        .map(|v| {
            let extra = if v.kind == VarKind::Choice { v.options.join(",") } else { v.fields.join(",") };
            let mut parts = vec![v.key.clone(), v.kind.key().to_string(), v.label.clone(), v.default.replace('\n', "\\n"), extra, v.check.clone(), v.help.clone()];
            while parts.len() > 2 && parts.last().is_some_and(|p| p.is_empty()) {
                parts.pop();
            }
            parts.join(" | ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn vars_from_text(text: &str, old: &[Var]) -> Result<Vec<Var>, String> {
    let mut out: Vec<Var> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p: Vec<String> = line.split('|').map(|s| s.trim().to_string()).collect();
        let g = |i: usize| p.get(i).cloned().unwrap_or_default();
        let key = g(0);
        if !is_ident(&key) {
            return Err(format!("Line {}: \"{key}\" is not a variable name.", n + 1));
        }
        if out.iter().any(|v| v.key == key) {
            return Err(format!("Line {}: {key} is there twice.", n + 1));
        }
        let kind = if g(1).is_empty() { VarKind::Text } else { VarKind::from_key(&g(1).to_lowercase()).ok_or_else(|| format!("Line {}: kind \"{}\" is not one of {}.", n + 1, g(1), VAR_KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")))? };
        let list: Vec<String> = g(4).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let prev = old.iter().find(|v| v.key == key);
        let v = Var {
            key: key.clone(),
            kind,
            label: if g(2).is_empty() { key.clone() } else { g(2) },
            default: g(3).replace("\\n", "\n"),
            options: if kind == VarKind::Choice { list.clone() } else { Vec::new() },
            fields: if kind == VarKind::Lines { list } else { Vec::new() },
            check: g(5),
            help: g(6),
            when: prev.map(|p| p.when.clone()).unwrap_or_default(),
        };
        if v.kind == VarKind::Choice && v.options.is_empty() {
            return Err(format!("Line {}: a choice needs its options (a,b,c) in the 5th column.", n + 1));
        }
        out.push(v);
    }
    Ok(out)
}
