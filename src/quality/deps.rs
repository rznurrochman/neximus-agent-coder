//! Dependencies of a project: which package managers it uses, what is outdated (current / wanted / latest) and the
//! advisories against what is installed, from each ecosystem's own tools:
//! - Cargo: `cargo outdated --format json` when installed, else Cargo.toml + Cargo.lock compared with the crates.io
//!   sparse index; `cargo audit --json` (severity from the CVSS vector of the advisory);
//! - npm / pnpm / yarn: `<pm> outdated --json`, `<pm> audit --json`;
//! - Python: `pip list --outdated --format json` with the project's venv (else the declared packages only),
//!   `pip-audit -f json`;
//! - Composer: `composer outdated --format json`, `composer audit --format json`;
//! - Go: `go list -m -u -json all`, `govulncheck -json ./...`.
//! The parsers are pure functions over the tools' outputs (tested with fixtures below).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::semver::{self, Kind};
use super::{run, which, Out};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Eco {
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    Python,
    Composer,
    Go,
}

impl Eco {
    pub fn label(self) -> &'static str {
        match self {
            Eco::Cargo => "Cargo",
            Eco::Npm => "npm",
            Eco::Pnpm => "pnpm",
            Eco::Yarn => "yarn",
            Eco::Python => "Python",
            Eco::Composer => "Composer",
            Eco::Go => "Go",
        }
    }
    /// the program that runs it
    pub fn program(self) -> &'static str {
        match self {
            Eco::Cargo => "cargo",
            Eco::Npm => "npm",
            Eco::Pnpm => "pnpm",
            Eco::Yarn => "yarn",
            Eco::Python => "python3",
            Eco::Composer => "composer",
            Eco::Go => "go",
        }
    }
}

/// The package managers of the project folder (its top level).
pub fn detect(dir: &Path) -> Vec<Eco> {
    let has = |f: &str| dir.join(f).nx_exists();
    let mut v = Vec::new();
    if has("Cargo.toml") {
        v.push(Eco::Cargo);
    }
    if has("package.json") {
        v.push(if has("pnpm-lock.yaml") {
            Eco::Pnpm
        } else if has("yarn.lock") && !has("package-lock.json") {
            Eco::Yarn
        } else {
            Eco::Npm
        });
    }
    let req_txt = crate::os::fs::read_dir(dir).map(|rd| rd.flatten().any(|e| {
        let n = e.file_name().to_string_lossy().to_lowercase();
        n.starts_with("requirements") && n.ends_with(".txt")
    }));
    if has("pyproject.toml") || has("setup.py") || has("setup.cfg") || has("Pipfile") || req_txt.unwrap_or(false) || venv_python(dir).is_some() {
        v.push(Eco::Python);
    }
    if has("composer.json") {
        v.push(Eco::Composer);
    }
    if has("go.mod") {
        v.push(Eco::Go);
    }
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Severity {
    Critical,
    High,
    Moderate,
    Low,
    #[default]
    Unknown,
}

impl Severity {
    pub fn parse(s: &str) -> Severity {
        match s.trim().to_lowercase().as_str() {
            "critical" => Severity::Critical,
            "high" => Severity::High,
            "moderate" | "medium" => Severity::Moderate,
            "low" | "info" | "informational" => Severity::Low,
            _ => Severity::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Severity::Critical => "critical",
            Severity::High => "high",
            Severity::Moderate => "moderate",
            Severity::Low => "low",
            Severity::Unknown => "unrated",
        }
    }
    /// From a CVSS base score.
    pub fn of_score(score: f64) -> Severity {
        if score >= 9.0 {
            Severity::Critical
        } else if score >= 7.0 {
            Severity::High
        } else if score >= 4.0 {
            Severity::Moderate
        } else if score > 0.0 {
            Severity::Low
        } else {
            Severity::Unknown
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Advisory {
    pub id: String,
    pub package: String,
    /// the installed version it was found in ("" when the tool does not say)
    pub version: String,
    pub title: String,
    pub severity: Severity,
    pub url: String,
    /// versions that fix it ("" unknown)
    pub fixed: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pkg {
    pub eco: Eco,
    pub name: String,
    pub current: String,
    /// the newest version the manifest accepts ("" when the ecosystem has no such notion or it is unknown)
    pub wanted: String,
    pub latest: String,
    pub kind: Kind,
    /// a dependency of the manifest (false: indirect / transitive)
    pub direct: bool,
    pub dev: bool,
    pub advisories: Vec<Advisory>,
}

impl Pkg {
    pub fn new(eco: Eco, name: &str, current: &str, wanted: &str, latest: &str) -> Pkg {
        let kind = semver::kind(current, if latest.is_empty() { wanted } else { latest });
        Pkg { eco, name: name.into(), current: current.into(), wanted: wanted.into(), latest: latest.into(), kind, direct: true, dev: false, advisories: Vec::new() }
    }
    /// An update the manifest already allows.
    pub fn compatible_update(&self) -> bool {
        !self.wanted.is_empty() && semver::kind(&self.current, &self.wanted) != Kind::None
    }
    pub fn outdated(&self) -> bool {
        self.kind != Kind::None || self.compatible_update()
    }
    pub fn worst(&self) -> Option<Severity> {
        self.advisories.iter().map(|a| a.severity).min()
    }
}

/// Something to tell next to the table: a tool that is missing (with its key in Help's dependency checker), an
/// error of a tool, or a note.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub eco: Eco,
    pub text: String,
    /// a dependency of Help (crate::views::help) that installs what is missing
    pub dep: Option<&'static str>,
    /// how to install it, when Help has no entry
    pub hint: String,
    pub error: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub ecos: Vec<Eco>,
    pub pkgs: Vec<Pkg>,
    pub notes: Vec<Note>,
    /// the python of the project's venv, when it has one (for the update commands)
    pub python: Option<String>,
}

/// Adds advisories to the packages they are about; a vulnerable package that is not outdated gets a row too.
pub fn merge(eco: Eco, pkgs: &mut Vec<Pkg>, advisories: Vec<Advisory>, installed: &HashMap<String, String>) {
    for a in advisories {
        let key = canon(eco, &a.package);
        if let Some(p) = pkgs.iter_mut().find(|p| p.eco == eco && canon(eco, &p.name) == key) {
            if !p.advisories.iter().any(|x| x.id == a.id) {
                p.advisories.push(a);
            }
            continue;
        }
        let version = if a.version.is_empty() { installed.get(&key).cloned().unwrap_or_default() } else { a.version.clone() };
        let mut p = Pkg::new(eco, &a.package, &version, "", "");
        p.direct = false;
        p.advisories.push(a);
        pkgs.push(p);
    }
    for p in pkgs.iter_mut() {
        p.advisories.sort_by_key(|a| a.severity);
    }
}

/// A package name as the ecosystem compares them (Python: case and -_. do not matter).
pub fn canon(eco: Eco, name: &str) -> String {
    match eco {
        Eco::Python => name.to_lowercase().replace(['_', '.'], "-"),
        Eco::Composer => name.to_lowercase(),
        _ => name.to_string(),
    }
}

// ---------- npm / pnpm / yarn ----------

/// `npm outdated --json` and `pnpm outdated --format json`: {name: {current, wanted, latest, type|dependencyType}}.
pub fn parse_npm_outdated(eco: Eco, json: &str) -> Vec<Pkg> {
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut v = Vec::new();
    for (name, info) in m {
        // npm gives an array when a package is installed at several places
        let info = if let Some(a) = info.as_array() { a.first().cloned().unwrap_or_default() } else { info };
        let s = |k: &str| info[k].as_str().unwrap_or("").to_string();
        let current = s("current");
        let mut p = Pkg::new(eco, &name, &current, &s("wanted"), &s("latest"));
        let ty = if info["type"].is_string() { s("type") } else { s("dependencyType") };
        p.dev = ty.starts_with("dev");
        v.push(p);
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// `yarn outdated --json` (yarn 1): lines of JSON, one of type "table" with the rows.
pub fn parse_yarn_outdated(text: &str) -> Vec<Pkg> {
    let mut v = Vec::new();
    for line in text.lines() {
        let Ok(j) = serde_json::from_str::<Value>(line) else { continue };
        if j["type"] != "table" {
            continue;
        }
        let head: Vec<String> = j["data"]["head"].as_array().map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_lowercase()).collect()).unwrap_or_default();
        let col = |name: &str| head.iter().position(|h| h == name);
        for row in j["data"]["body"].as_array().cloned().unwrap_or_default() {
            let cell = |i: Option<usize>| i.and_then(|i| row.get(i)).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut p = Pkg::new(Eco::Yarn, &cell(col("package")), &cell(col("current")), &cell(col("wanted")), &cell(col("latest")));
            p.dev = cell(col("package type")).starts_with("dev");
            v.push(p);
        }
    }
    v
}

/// `npm audit --json` (npm 7+: "vulnerabilities"; npm 6 and pnpm: "advisories").
pub fn parse_npm_audit(json: &str) -> Vec<Advisory> {
    let Ok(j) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(vulns) = j["vulnerabilities"].as_object() {
        for (name, info) in vulns {
            let fixed = match &info["fixAvailable"] {
                Value::Bool(true) => "fix available".to_string(),
                Value::Object(o) => format!("{}@{}{}", o.get("name").and_then(|x| x.as_str()).unwrap_or(name), o.get("version").and_then(|x| x.as_str()).unwrap_or(""), if o.get("isSemVerMajor").and_then(|x| x.as_bool()).unwrap_or(false) { " (major)" } else { "" }),
                _ => String::new(),
            };
            let mut any = false;
            for via in info["via"].as_array().cloned().unwrap_or_default() {
                // a string names another vulnerable package this one depends on: that one has its own entry
                let Some(o) = via.as_object() else { continue };
                any = true;
                let url = o.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let id = url.rsplit('/').next().filter(|s| !s.is_empty()).map(String::from).or_else(|| o.get("source").map(|s| s.to_string())).unwrap_or_default();
                out.push(Advisory {
                    id,
                    package: name.clone(),
                    version: String::new(),
                    title: o.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    severity: Severity::parse(o.get("severity").and_then(|x| x.as_str()).unwrap_or(info["severity"].as_str().unwrap_or(""))),
                    url,
                    fixed: fixed.clone(),
                });
            }
            if !any {
                let through: Vec<String> = info["via"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                out.push(Advisory {
                    id: format!("via {}", through.join(", ")),
                    package: name.clone(),
                    version: String::new(),
                    title: format!("Depends on a vulnerable package: {}", through.join(", ")),
                    severity: Severity::parse(info["severity"].as_str().unwrap_or("")),
                    url: String::new(),
                    fixed,
                });
            }
        }
    } else if let Some(advs) = j["advisories"].as_object() {
        for (_, a) in advs {
            let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
            let id = a["github_advisory_id"].as_str().map(String::from).unwrap_or_else(|| a["id"].to_string());
            let version = a["findings"].as_array().and_then(|f| f.first()).and_then(|f| f["version"].as_str()).unwrap_or("").to_string();
            out.push(Advisory { id, package: s("module_name"), version, title: s("title"), severity: Severity::parse(&s("severity")), url: s("url"), fixed: s("patched_versions") });
        }
    }
    out.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.package.cmp(&b.package)));
    out
}

/// `yarn audit --json` (yarn 1): lines of JSON, "auditAdvisory" ones.
pub fn parse_yarn_audit(text: &str) -> Vec<Advisory> {
    let mut out: Vec<Advisory> = Vec::new();
    for line in text.lines() {
        let Ok(j) = serde_json::from_str::<Value>(line) else { continue };
        if j["type"] != "auditAdvisory" {
            continue;
        }
        let a = &j["data"]["advisory"];
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let id = a["github_advisory_id"].as_str().map(String::from).unwrap_or_else(|| a["id"].to_string());
        if out.iter().any(|x| x.id == id) {
            continue;
        }
        let version = a["findings"].as_array().and_then(|f| f.first()).and_then(|f| f["version"].as_str()).unwrap_or("").to_string();
        out.push(Advisory { id, package: s("module_name"), version, title: s("title"), severity: Severity::parse(&s("severity")), url: s("url"), fixed: s("patched_versions") });
    }
    out
}

// ---------- Cargo ----------

/// `cargo outdated --format json`: one JSON document per crate of the workspace.
pub fn parse_cargo_outdated(text: &str) -> Vec<Pkg> {
    let mut v: Vec<Pkg> = Vec::new();
    let stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    for doc in stream.flatten() {
        for d in doc["dependencies"].as_array().cloned().unwrap_or_default() {
            let s = |k: &str| d[k].as_str().unwrap_or("").to_string();
            let name = s("name");
            if v.iter().any(|p| p.name == name) {
                continue;
            }
            let clean = |x: String| if x == "---" || x == "Removed" { String::new() } else { x };
            let current = s("project");
            let wanted = clean(s("compat"));
            let mut p = Pkg::new(Eco::Cargo, &name, &current, &wanted, &clean(s("latest")));
            p.dev = s("kind") == "Development";
            v.push(p);
        }
    }
    v
}

/// `cargo audit --json`: the vulnerabilities, and the warnings (unmaintained, yanked, unsound) as unrated ones.
pub fn parse_cargo_audit(json: &str) -> Vec<Advisory> {
    let Ok(j) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |item: &Value, warning: Option<&str>| {
        let a = &item["advisory"];
        if a.is_null() {
            // a yanked crate has no advisory
            if let Some(kind) = warning {
                let name = item["package"]["name"].as_str().unwrap_or("").to_string();
                out.push(Advisory { id: kind.to_string(), package: name, version: item["package"]["version"].as_str().unwrap_or("").into(), title: format!("{kind} crate"), severity: Severity::Low, url: String::new(), fixed: String::new() });
            }
            return;
        }
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let id = s("id");
        let severity = match a["cvss"].as_str().and_then(cvss3_score) {
            Some(score) => Severity::of_score(score),
            None if warning.is_some() => Severity::Low,
            None => Severity::Unknown,
        };
        let url = if s("url").is_empty() { format!("https://rustsec.org/advisories/{id}") } else { s("url") };
        let fixed = item["versions"]["patched"].as_array().map(|p| p.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let title = match warning {
            Some(k) => format!("{} ({k})", s("title")),
            None => s("title"),
        };
        out.push(Advisory {
            id,
            package: item["package"]["name"].as_str().map(String::from).unwrap_or_else(|| s("package")),
            version: item["package"]["version"].as_str().unwrap_or("").to_string(),
            title,
            severity,
            url,
            fixed,
        });
    };
    for item in j["vulnerabilities"]["list"].as_array().cloned().unwrap_or_default() {
        add(&item, None);
    }
    if let Some(w) = j["warnings"].as_object() {
        for (kind, items) in w {
            for item in items.as_array().cloned().unwrap_or_default() {
                add(&item, Some(kind.as_str()));
            }
        }
    }
    out
}

/// The CVSS v3 base score of a vector ("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H" is 9.8).
pub fn cvss3_score(vector: &str) -> Option<f64> {
    if !vector.starts_with("CVSS:3") {
        return None;
    }
    let m: HashMap<&str, &str> = vector.split('/').skip(1).filter_map(|p| p.split_once(':')).collect();
    let changed = *m.get("S")? == "C";
    let av = match *m.get("AV")? {
        "N" => 0.85,
        "A" => 0.62,
        "L" => 0.55,
        "P" => 0.2,
        _ => return None,
    };
    let ac = match *m.get("AC")? {
        "L" => 0.77,
        "H" => 0.44,
        _ => return None,
    };
    let pr = match (*m.get("PR")?, changed) {
        ("N", _) => 0.85,
        ("L", false) => 0.62,
        ("L", true) => 0.68,
        ("H", false) => 0.27,
        ("H", true) => 0.5,
        _ => return None,
    };
    let ui = match *m.get("UI")? {
        "N" => 0.85,
        "R" => 0.62,
        _ => return None,
    };
    let cia = |k: &str| -> Option<f64> {
        Some(match *m.get(k)? {
            "H" => 0.56,
            "L" => 0.22,
            "N" => 0.0,
            _ => return None,
        })
    };
    let iss = 1.0 - (1.0 - cia("C")?) * (1.0 - cia("I")?) * (1.0 - cia("A")?);
    let impact = if changed { 7.52 * (iss - 0.029) - 3.25 * (iss - 0.02f64).powi(15) } else { 6.42 * iss };
    let expl = 8.22 * av * ac * pr * ui;
    if impact <= 0.0 {
        return Some(0.0);
    }
    let base = if changed { (1.08 * (impact + expl)).min(10.0) } else { (impact + expl).min(10.0) };
    // "round up" of the specification: to one decimal, without float noise
    let i = (base * 100_000.0).round() as i64;
    Some(if i % 10_000 == 0 { i as f64 / 100_000.0 } else { ((i / 10_000) + 1) as f64 / 10.0 })
}

/// (name, version) of the packages of Cargo.lock.
pub fn parse_cargo_lock(text: &str) -> Vec<(String, String)> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    doc.get("package")
        .and_then(|p| p.as_array())
        .map(|a| a.iter().filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), p.get("version")?.as_str()?.to_string()))).collect())
        .unwrap_or_default()
}

/// A dependency of a Cargo.toml that comes from crates.io: (crate name, requirement, dev).
#[derive(Clone, Debug, PartialEq)]
pub struct CargoDep {
    pub name: String,
    pub req: String,
    pub dev: bool,
}

/// The crates.io dependencies of a Cargo.toml (renamed ones by their real name; path and git ones left out;
/// `workspace = true` resolved with `workspace_deps`, the [workspace.dependencies] of the root).
pub fn parse_cargo_toml(text: &str, workspace_deps: &BTreeMap<String, String>) -> Vec<CargoDep> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    let mut out: Vec<CargoDep> = Vec::new();
    let mut tables: Vec<(&toml::Table, bool)> = Vec::new();
    for (key, dev) in [("dependencies", false), ("dev-dependencies", true), ("build-dependencies", false)] {
        if let Some(t) = doc.get(key).and_then(|t| t.as_table()) {
            tables.push((t, dev));
        }
    }
    if let Some(targets) = doc.get("target").and_then(|t| t.as_table()) {
        for (_, t) in targets {
            for (key, dev) in [("dependencies", false), ("dev-dependencies", true), ("build-dependencies", false)] {
                if let Some(t) = t.get(key).and_then(|t| t.as_table()) {
                    tables.push((t, dev));
                }
            }
        }
    }
    for (t, dev) in tables {
        for (key, val) in t {
            let (name, req) = match val {
                toml::Value::String(s) => (key.clone(), s.clone()),
                toml::Value::Table(d) => {
                    if d.contains_key("path") || d.contains_key("git") {
                        continue;
                    }
                    let name = d.get("package").and_then(|x| x.as_str()).unwrap_or(key).to_string();
                    if d.get("workspace").and_then(|x| x.as_bool()) == Some(true) {
                        match workspace_deps.get(&name).or_else(|| workspace_deps.get(key)) {
                            Some(r) => (name, r.clone()),
                            None => continue,
                        }
                    } else {
                        match d.get("version").and_then(|x| x.as_str()) {
                            Some(r) => (name, r.to_string()),
                            None => continue,
                        }
                    }
                }
                _ => continue,
            };
            if let Some(e) = out.iter_mut().find(|d| d.name == name) {
                e.dev &= dev;
                continue;
            }
            out.push(CargoDep { name, req, dev });
        }
    }
    out
}

/// The [workspace.dependencies] of a root Cargo.toml (crates.io ones): name → requirement.
pub fn workspace_deps(text: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let Ok(doc) = text.parse::<toml::Table>() else { return m };
    if let Some(t) = doc.get("workspace").and_then(|w| w.get("dependencies")).and_then(|d| d.as_table()) {
        for (k, v) in t {
            match v {
                toml::Value::String(s) => {
                    m.insert(k.clone(), s.clone());
                }
                toml::Value::Table(d) if !d.contains_key("path") && !d.contains_key("git") => {
                    if let Some(r) = d.get("version").and_then(|x| x.as_str()) {
                        let name = d.get("package").and_then(|x| x.as_str()).unwrap_or(k);
                        m.insert(name.to_string(), r.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    m
}

/// The members of a workspace root (globs of one `*` level expanded), as folders.
pub fn workspace_members(root: &Path, text: &str) -> Vec<PathBuf> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    let mut out = Vec::new();
    let members = doc.get("workspace").and_then(|w| w.get("members")).and_then(|m| m.as_array()).cloned().unwrap_or_default();
    for m in members.iter().filter_map(|m| m.as_str()) {
        if let Some(prefix) = m.strip_suffix("/*") {
            if let Ok(rd) = crate::os::fs::read_dir(root.join(prefix)) {
                for e in rd.flatten() {
                    if e.path().join("Cargo.toml").nx_exists() {
                        out.push(e.path());
                    }
                }
            }
        } else if root.join(m).join("Cargo.toml").nx_exists() {
            out.push(root.join(m));
        }
    }
    out
}

/// The path of a crate in the crates.io sparse index.
pub fn index_path(name: &str) -> String {
    let n = name.to_lowercase();
    match n.len() {
        1 => format!("1/{n}"),
        2 => format!("2/{n}"),
        3 => format!("3/{}/{n}", &n[..1]),
        _ => format!("{}/{}/{n}", &n[..2], &n[2..4]),
    }
}

/// The versions of a crate in its sparse index file (one JSON per line), yanked ones left out.
pub fn parse_index(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|j| !j["yanked"].as_bool().unwrap_or(false))
        .filter_map(|j| j["vers"].as_str().map(String::from))
        .collect()
}

/// Outdated crates from the manifests, the lock file and the index versions (`versions`: name → versions).
pub fn cargo_compare(deps: &[CargoDep], lock: &[(String, String)], versions: &HashMap<String, Vec<String>>) -> Vec<Pkg> {
    let mut out = Vec::new();
    for d in deps {
        let Some(all) = versions.get(&d.name) else { continue };
        let req = semver::Req::parse(&d.req);
        // the locked version the requirement takes (several versions of a crate may be locked)
        let locked: Vec<&String> = lock.iter().filter(|(n, _)| *n == d.name).map(|(_, v)| v).collect();
        let current = locked
            .iter()
            .filter(|v| req.as_ref().zip(semver::Version::parse(v)).is_some_and(|(r, v)| r.matches(&v)))
            .max_by(|a, b| semver::Version::parse(a).cmp(&semver::Version::parse(b)))
            .or(locked.first())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let wanted = semver::newest_matching(&d.req, all.iter().map(|s| s.as_str())).unwrap_or_default();
        let latest = semver::newest(all.iter().map(|s| s.as_str())).unwrap_or_default();
        if current.is_empty() {
            continue;
        }
        let mut p = Pkg::new(Eco::Cargo, &d.name, &current, &wanted, &latest);
        p.dev = d.dev;
        if p.outdated() {
            out.push(p);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ---------- Python ----------

/// `pip list --outdated --format json`: [{name, version, latest_version}].
pub fn parse_pip_outdated(json: &str) -> Vec<Pkg> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    a.iter()
        .map(|p| {
            let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
            Pkg::new(Eco::Python, &s("name"), &s("version"), "", &s("latest_version"))
        })
        .collect()
}

/// `pip-audit -f json`: {dependencies: [{name, version, vulns: [{id, fix_versions, aliases, description}]}]} (old
/// versions print the list alone).
pub fn parse_pip_audit(json: &str) -> Vec<Advisory> {
    let Ok(j) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let deps = if j.is_array() { j.as_array().cloned().unwrap_or_default() } else { j["dependencies"].as_array().cloned().unwrap_or_default() };
    let mut out = Vec::new();
    for d in deps {
        for v in d["vulns"].as_array().cloned().unwrap_or_default() {
            let id = v["id"].as_str().unwrap_or("").to_string();
            let aliases: Vec<String> = v["aliases"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let ghsa = std::iter::once(&id).chain(aliases.iter()).find(|x| x.starts_with("GHSA-")).cloned();
            let url = match &ghsa {
                Some(g) => format!("https://github.com/advisories/{g}"),
                None => format!("https://osv.dev/vulnerability/{id}"),
            };
            let desc = v["description"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
            let title = if desc.is_empty() { aliases.join(", ") } else { desc };
            out.push(Advisory {
                id,
                package: d["name"].as_str().unwrap_or("").to_string(),
                version: d["version"].as_str().unwrap_or("").to_string(),
                title,
                severity: Severity::Unknown,
                url,
                fixed: v["fix_versions"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
            });
        }
    }
    out
}

/// The python of the project's virtual environment (.venv, venv, env), when there is one.
pub fn venv_python(dir: &Path) -> Option<PathBuf> {
    for v in [".venv", "venv", "env", ".env"] {
        let d = dir.join(v);
        if d.join("pyvenv.cfg").nx_exists() {
            for p in ["bin/python", "bin/python3"] {
                if d.join(p).nx_exists() {
                    return Some(d.join(p));
                }
            }
        }
    }
    None
}

/// The names of the packages a Python project declares (requirements*.txt, pyproject.toml, Pipfile), canonical.
pub fn python_declared(dir: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let name_of = |spec: &str| -> Option<String> {
        let s = spec.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with('-') || s.contains("://") {
            return None;
        }
        let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')).unwrap_or(s.len());
        (end > 0).then(|| canon(Eco::Python, &s[..end]))
    };
    if let Ok(rd) = crate::os::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("requirements") && n.ends_with(".txt") {
                for l in crate::os::fs::read_to_string(e.path()).unwrap_or_default().lines() {
                    out.extend(name_of(l));
                }
            }
        }
    }
    if let Ok(doc) = crate::os::fs::read_to_string(dir.join("pyproject.toml")).unwrap_or_default().parse::<toml::Table>() {
        let arr = |v: Option<&toml::Value>| v.and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let project = doc.get("project");
        for x in arr(project.and_then(|p| p.get("dependencies"))) {
            out.extend(x.as_str().and_then(name_of));
        }
        if let Some(opt) = project.and_then(|p| p.get("optional-dependencies")).and_then(|o| o.as_table()) {
            for (_, list) in opt {
                for x in list.as_array().cloned().unwrap_or_default() {
                    out.extend(x.as_str().and_then(name_of));
                }
            }
        }
        if let Some(groups) = doc.get("dependency-groups").and_then(|o| o.as_table()) {
            for (_, list) in groups {
                for x in list.as_array().cloned().unwrap_or_default() {
                    out.extend(x.as_str().and_then(name_of));
                }
            }
        }
        let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
        for key in ["dependencies", "dev-dependencies"] {
            if let Some(t) = poetry.and_then(|p| p.get(key)).and_then(|d| d.as_table()) {
                out.extend(t.keys().filter(|k| *k != "python").map(|k| canon(Eco::Python, k)));
            }
        }
    }
    if let Ok(doc) = crate::os::fs::read_to_string(dir.join("Pipfile")).unwrap_or_default().parse::<toml::Table>() {
        for key in ["packages", "dev-packages"] {
            if let Some(t) = doc.get(key).and_then(|d| d.as_table()) {
                out.extend(t.keys().map(|k| canon(Eco::Python, k)));
            }
        }
    }
    out
}

// ---------- Composer ----------

/// `composer outdated --format json`: {installed: [{name, version, latest, latest-status}]}.
pub fn parse_composer_outdated(json: &str) -> Vec<Pkg> {
    let Ok(j) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut v = Vec::new();
    for p in j["installed"].as_array().cloned().unwrap_or_default() {
        let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
        let status = s("latest-status");
        if status == "up-to-date" {
            continue;
        }
        let current = s("version");
        let latest = s("latest");
        // "semver-safe-update": the constraint of composer.json allows the latest
        let wanted = if status == "semver-safe-update" { latest.clone() } else { current.clone() };
        let mut pk = Pkg::new(Eco::Composer, &s("name"), &current, &wanted, &latest);
        if let Some(d) = p["direct-dependency"].as_bool() {
            pk.direct = d;
        }
        v.push(pk);
    }
    v
}

/// `composer audit --format json`: {advisories: {"vendor/pkg": [{advisoryId, title, cve, link, severity,
/// affectedVersions}]}} (an empty one is printed as [] by PHP).
pub fn parse_composer_audit(json: &str) -> Vec<Advisory> {
    let Ok(j) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut out = Vec::new();
    let Some(m) = j["advisories"].as_object() else { return out };
    for (pkg, list) in m {
        // a list, or an object keyed by index
        let items: Vec<Value> = match list {
            Value::Array(a) => a.clone(),
            Value::Object(o) => o.values().cloned().collect(),
            _ => Vec::new(),
        };
        for a in items {
            let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
            let id = if s("cve").is_empty() { s("advisoryId") } else { s("cve") };
            out.push(Advisory { id, package: pkg.clone(), version: String::new(), title: s("title"), severity: Severity::parse(&s("severity")), url: s("link"), fixed: if s("affectedVersions").is_empty() { String::new() } else { format!("versions outside {}", s("affectedVersions")) } });
        }
    }
    out
}

// ---------- Go ----------

/// `go list -m -u -json all`: a stream of modules; those with an Update.
pub fn parse_go_list(text: &str) -> (Vec<Pkg>, HashMap<String, String>) {
    let mut v = Vec::new();
    let mut installed = HashMap::new();
    for m in serde_json::Deserializer::from_str(text).into_iter::<Value>().flatten() {
        if m["Main"].as_bool().unwrap_or(false) {
            continue;
        }
        let path = m["Path"].as_str().unwrap_or("").to_string();
        let version = m["Version"].as_str().unwrap_or("").to_string();
        installed.insert(path.clone(), version.clone());
        let Some(update) = m["Update"]["Version"].as_str() else { continue };
        // Go's modules keep their major version in their path: what `go list -u` offers is a compatible update
        let mut p = Pkg::new(Eco::Go, &path, &version, update, update);
        p.direct = !m["Indirect"].as_bool().unwrap_or(false);
        v.push(p);
    }
    v.sort_by(|a, b| b.direct.cmp(&a.direct).then(a.name.cmp(&b.name)));
    (v, installed)
}

/// `govulncheck -json ./...`: the "osv" entries described, the "finding" entries tell the module and the fix.
pub fn parse_govulncheck(text: &str, installed: &HashMap<String, String>) -> Vec<Advisory> {
    let mut osv: HashMap<String, (String, String)> = HashMap::new();
    let mut found: Vec<(String, String, String)> = Vec::new();
    for j in serde_json::Deserializer::from_str(text).into_iter::<Value>().flatten() {
        if let Some(o) = j.get("osv") {
            let id = o["id"].as_str().unwrap_or("").to_string();
            let summary = o["summary"].as_str().or(o["details"].as_str()).unwrap_or("").lines().next().unwrap_or("").to_string();
            let url = o["database_specific"]["url"].as_str().map(String::from).unwrap_or_else(|| format!("https://pkg.go.dev/vuln/{id}"));
            osv.insert(id, (summary, url));
        }
        if let Some(f) = j.get("finding") {
            let id = f["osv"].as_str().unwrap_or("").to_string();
            let module = f["trace"].as_array().and_then(|t| t.first()).and_then(|t| t["module"].as_str()).unwrap_or("").to_string();
            let fixed = f["fixed_version"].as_str().unwrap_or("").to_string();
            if !found.iter().any(|(i, m, _)| *i == id && *m == module) {
                found.push((id, module, fixed));
            }
        }
    }
    found
        .into_iter()
        .map(|(id, module, fixed)| {
            let (title, url) = osv.get(&id).cloned().unwrap_or_else(|| (String::new(), format!("https://pkg.go.dev/vuln/{id}")));
            let version = installed.get(&module).cloned().unwrap_or_default();
            Advisory { id, package: module, version, title, severity: Severity::Unknown, url, fixed }
        })
        .collect()
}

// ---------- update commands ----------

/// The command that updates one package: to the version the manifest allows, or `latest` (a major update rewrites
/// the manifest).
pub fn update_cmd(p: &Pkg, to_latest: bool, python: Option<&str>) -> String {
    let n = shell_word(&p.name);
    let target = if to_latest || p.wanted.is_empty() { &p.latest } else { &p.wanted };
    let t = shell_word(target.trim_start_matches('v'));
    match p.eco {
        Eco::Cargo if to_latest => format!("cargo add {n}@{t}{}", if p.dev { " --dev" } else { "" }),
        Eco::Cargo => format!("cargo update -p {n}"),
        Eco::Npm => format!("npm install {n}@{}{}", if to_latest { "latest".to_string() } else { t }, if p.dev { " --save-dev" } else { "" }),
        Eco::Pnpm => if to_latest { format!("pnpm add {n}@latest{}", if p.dev { " -D" } else { "" }) } else { format!("pnpm update {n}") },
        Eco::Yarn => if to_latest { format!("yarn upgrade {n} --latest") } else { format!("yarn upgrade {n}") },
        Eco::Python => format!("{} -m pip install --upgrade {n}", python.map(shell_word).unwrap_or_else(|| "python3".into())),
        Eco::Composer => if to_latest { format!("composer require {n}:^{t}") } else { format!("composer update {n}") },
        Eco::Go => format!("go get {n}@{} && go mod tidy", shell_word(target)),
    }
}

/// The command that takes every update the manifests allow.
pub fn update_all_cmd(eco: Eco, pkgs: &[Pkg], python: Option<&str>) -> String {
    match eco {
        Eco::Cargo => "cargo update".into(),
        Eco::Npm => "npm update".into(),
        Eco::Pnpm => "pnpm update".into(),
        Eco::Yarn => "yarn upgrade".into(),
        Eco::Python => {
            let names: Vec<String> = pkgs.iter().filter(|p| p.eco == Eco::Python && p.outdated()).map(|p| shell_word(&p.name)).collect();
            if names.is_empty() {
                return String::new();
            }
            format!("{} -m pip install --upgrade {}", python.map(shell_word).unwrap_or_else(|| "python3".into()), names.join(" "))
        }
        Eco::Composer => "composer update".into(),
        Eco::Go => "go get -u ./... && go mod tidy".into(),
    }
}

/// The command that applies the fixes of the advisories, where the ecosystem has one.
pub fn audit_fix_cmd(eco: Eco) -> Option<&'static str> {
    match eco {
        Eco::Npm => Some("npm audit fix"),
        Eco::Pnpm => Some("pnpm audit --fix && pnpm install"),
        _ => None,
    }
}

/// A word quoted for sh when it needs it.
pub fn shell_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./@:^~=+,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

// ---------- running the tools ----------

const T_FAST: Duration = Duration::from_secs(120);
const T_SLOW: Duration = Duration::from_secs(600);

fn note(eco: Eco, text: impl Into<String>, dep: Option<&'static str>, hint: &str, error: bool) -> Note {
    Note { eco, text: text.into(), dep, hint: hint.into(), error }
}

fn tool_error(eco: Eco, what: &str, o: &Out) -> Note {
    // the last line that names an error (a Python traceback ends with it), else the last line
    let lines: Vec<&str> = o.stderr.lines().chain(o.stdout.lines()).map(str::trim).filter(|l| !l.is_empty()).collect();
    let msg = lines.iter().rev().find(|l| l.to_lowercase().contains("error") && !l.ends_with("Exception:")).or(lines.last()).copied().unwrap_or("no output");
    let state = if o.timed_out { "timed out".to_string() } else { format!("exit {}", o.code.map(|c| c.to_string()).unwrap_or("?".into())) };
    note(eco, format!("{what} failed ({state}): {}", super::cap(msg, 300)), None, "", true)
}

/// Fetches the index versions of crates (a few at a time).
fn crates_index(names: &[String]) -> HashMap<String, Vec<String>> {
    use crate::views::tools::tools_core::http;
    let names = std::sync::Arc::new(std::sync::Mutex::new(names.to_vec()));
    let out = std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    let mut threads = Vec::new();
    for _ in 0..6 {
        let names = names.clone();
        let out = out.clone();
        threads.push(std::thread::spawn(move || loop {
            let Some(n) = names.lock().unwrap().pop() else { break };
            let req = http::Request {
                method: "GET".into(),
                url: format!("https://index.crates.io/{}", index_path(&n)),
                headers: vec![("User-Agent".into(), "neximus-quality (dependency check)".into())],
                body: String::new(),
                follow: true,
                insecure: false,
            };
            if let Ok(r) = http::send(&req) {
                if r.status == 200 {
                    out.lock().unwrap().insert(n, parse_index(&String::from_utf8_lossy(&r.body)));
                }
            }
        }));
    }
    for t in threads {
        let _ = t.join();
    }
    let m = out.lock().unwrap().clone();
    m
}

fn cargo_check(dir: &Path, cancel: &AtomicBool) -> (Vec<Pkg>, Vec<Advisory>, Vec<Note>, HashMap<String, String>) {
    let d = dir.to_string_lossy();
    let mut notes = Vec::new();
    let lock_text = crate::os::fs::read_to_string(dir.join("Cargo.lock")).unwrap_or_default();
    let lock = parse_cargo_lock(&lock_text);
    let installed: HashMap<String, String> = lock.iter().cloned().collect();
    let mut pkgs = Vec::new();
    let mut done = false;
    if which("cargo-outdated").is_some() {
        match run(&d, "cargo", &["outdated", "--format", "json", "--root-deps-only", "--workspace"], &[], T_SLOW, Some(cancel)) {
            Ok(o) if o.ok() => {
                pkgs = parse_cargo_outdated(&o.stdout);
                done = true;
            }
            Ok(o) => notes.push(tool_error(Eco::Cargo, "cargo outdated", &o)),
            Err(e) => notes.push(note(Eco::Cargo, e, None, "", true)),
        }
    }
    if !done {
        if lock.is_empty() {
            notes.push(note(Eco::Cargo, "No Cargo.lock: run `cargo generate-lockfile` (or a build) to compare the locked versions.", None, "", false));
        } else {
            let root_text = crate::os::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
            let ws = workspace_deps(&root_text);
            let mut deps = parse_cargo_toml(&root_text, &ws);
            for m in workspace_members(dir, &root_text) {
                for x in parse_cargo_toml(&crate::os::fs::read_to_string(m.join("Cargo.toml")).unwrap_or_default(), &ws) {
                    if !deps.iter().any(|d| d.name == x.name) {
                        deps.push(x);
                    }
                }
            }
            let names: Vec<String> = deps.iter().map(|d| d.name.clone()).collect();
            let versions = crates_index(&names);
            if versions.is_empty() && !names.is_empty() {
                notes.push(note(Eco::Cargo, "Could not reach the crates.io index (index.crates.io).", None, "", true));
            }
            pkgs = cargo_compare(&deps, &lock, &versions);
            notes.push(note(Eco::Cargo, "Compared Cargo.lock with the crates.io index (cargo-outdated is not installed).", Some("cargo-outdated"), "cargo install cargo-outdated --locked", false));
        }
    }
    let mut advs = Vec::new();
    if which("cargo-audit").is_some() {
        match run(&d, "cargo", &["audit", "--json"], &[], T_SLOW, Some(cancel)) {
            // exit 1 when vulnerabilities are found
            Ok(o) if o.stdout.trim_start().starts_with('{') => advs = parse_cargo_audit(&o.stdout),
            Ok(o) => notes.push(tool_error(Eco::Cargo, "cargo audit", &o)),
            Err(e) => notes.push(note(Eco::Cargo, e, None, "", true)),
        }
    } else {
        notes.push(note(Eco::Cargo, "cargo-audit is not installed: no advisories for the crates.", Some("cargo-audit"), "cargo install cargo-audit --locked", false));
    }
    (pkgs, advs, notes, installed)
}

fn node_check(dir: &Path, eco: Eco, cancel: &AtomicBool) -> (Vec<Pkg>, Vec<Advisory>, Vec<Note>, HashMap<String, String>) {
    let d = dir.to_string_lossy();
    let mut notes = Vec::new();
    let pm = eco.program();
    if which(pm).is_none() {
        let hint = match eco {
            Eco::Pnpm => "npm install -g pnpm",
            Eco::Yarn => "npm install -g yarn",
            _ => "install Node.js (it brings npm)",
        };
        notes.push(note(eco, format!("{pm} is not installed."), if eco == Eco::Npm { Some("node") } else { None }, hint, true));
        return (Vec::new(), Vec::new(), notes, HashMap::new());
    }
    if !dir.join("node_modules").nx_exists() {
        notes.push(note(eco, format!("node_modules is missing: `{pm} install` first, else \"current\" is empty."), None, "", false));
    }
    let outdated_args: &[&str] = match eco {
        Eco::Pnpm => &["outdated", "--format", "json"],
        _ => &["outdated", "--json"],
    };
    let mut pkgs = Vec::new();
    match run(&d, pm, outdated_args, &[], T_FAST, Some(cancel)) {
        // exit 1 when something is outdated
        Ok(o) => {
            pkgs = if eco == Eco::Yarn { parse_yarn_outdated(&o.stdout) } else { parse_npm_outdated(eco, &o.stdout) };
            if pkgs.is_empty() && !o.ok() && !o.stdout.trim_start().starts_with('{') && eco != Eco::Yarn {
                notes.push(tool_error(eco, &format!("{pm} outdated"), &o));
            }
        }
        Err(e) => notes.push(note(eco, e, None, "", true)),
    }
    let mut advs = Vec::new();
    match run(&d, pm, &["audit", "--json"], &[], T_FAST, Some(cancel)) {
        Ok(o) => {
            advs = if eco == Eco::Yarn { parse_yarn_audit(&o.stdout) } else { parse_npm_audit(&o.stdout) };
            if advs.is_empty() && !o.stdout.trim_start().starts_with('{') && eco != Eco::Yarn {
                notes.push(tool_error(eco, &format!("{pm} audit"), &o));
            }
        }
        Err(e) => notes.push(note(eco, e, None, "", true)),
    }
    // npm audit names packages without their version: the installed ones from package-lock.json
    let mut installed = HashMap::new();
    if let Ok(j) = serde_json::from_str::<Value>(&crate::os::fs::read_to_string(dir.join("package-lock.json")).unwrap_or_default()) {
        if let Some(p) = j["packages"].as_object() {
            for (k, v) in p {
                if let Some(name) = k.rsplit("node_modules/").next().filter(|_| k.contains("node_modules/")) {
                    if let Some(ver) = v["version"].as_str() {
                        installed.entry(name.to_string()).or_insert(ver.to_string());
                    }
                }
            }
        }
    }
    (pkgs, advs, notes, installed)
}

fn python_check(dir: &Path, cancel: &AtomicBool) -> (Vec<Pkg>, Vec<Advisory>, Vec<Note>, HashMap<String, String>, Option<String>) {
    let d = dir.to_string_lossy();
    let mut notes = Vec::new();
    let venv = venv_python(dir).map(|p| p.to_string_lossy().into_owned());
    let py = venv.clone().or_else(|| which("python3")).unwrap_or_default();
    if py.is_empty() {
        notes.push(note(Eco::Python, "python3 is not installed.", None, "install python3 with your package manager", true));
        return (Vec::new(), Vec::new(), notes, HashMap::new(), None);
    }
    let declared = python_declared(dir);
    let mut pkgs = Vec::new();
    match run(&d, &py, &["-m", "pip", "list", "--outdated", "--format", "json", "--disable-pip-version-check"], &[], T_FAST, Some(cancel)) {
        Ok(o) if o.ok() => {
            pkgs = parse_pip_outdated(&o.stdout);
            if venv.is_none() {
                // the system's or the user's Python: only what the project declares
                pkgs.retain(|p| declared.contains(&canon(Eco::Python, &p.name)));
                notes.push(note(Eco::Python, "No virtual environment (.venv / venv) in the project: the packages the project declares, as installed for python3.", None, "", false));
            }
            for p in pkgs.iter_mut() {
                p.direct = declared.is_empty() || declared.contains(&canon(Eco::Python, &p.name));
            }
        }
        Ok(o) => notes.push(tool_error(Eco::Python, "pip list", &o)),
        Err(e) => notes.push(note(Eco::Python, e, None, "", true)),
    }
    let mut advs = Vec::new();
    if which("pip-audit").is_some() {
        let mut args = vec!["-f", "json", "--progress-spinner", "off"];
        let req = dir.join("requirements.txt");
        let req_s = req.to_string_lossy().into_owned();
        let env: Vec<(&str, &str)> = match &venv {
            Some(v) => vec![("PIPAPI_PYTHON_LOCATION", v.as_str())],
            None => Vec::new(),
        };
        if venv.is_none() && req.nx_exists() {
            args.push("-r");
            args.push(req_s.as_str());
        }
        match run(&d, "pip-audit", &args, &env, T_SLOW, Some(cancel)) {
            Ok(o) if o.stdout.trim_start().starts_with(['{', '[']) => advs = parse_pip_audit(&o.stdout),
            Ok(o) => notes.push(tool_error(Eco::Python, "pip-audit", &o)),
            Err(e) => notes.push(note(Eco::Python, e, None, "", true)),
        }
    } else {
        notes.push(note(Eco::Python, "pip-audit is not installed: no advisories for the Python packages.", Some("pip-audit"), "pipx install pip-audit", false));
    }
    (pkgs, advs, notes, HashMap::new(), venv)
}

fn composer_check(dir: &Path, cancel: &AtomicBool) -> (Vec<Pkg>, Vec<Advisory>, Vec<Note>, HashMap<String, String>) {
    let d = dir.to_string_lossy();
    let mut notes = Vec::new();
    if which("composer").is_none() {
        notes.push(note(Eco::Composer, "composer is not installed.", Some("composer"), "", true));
        return (Vec::new(), Vec::new(), notes, HashMap::new());
    }
    let mut pkgs = Vec::new();
    match run(&d, "composer", &["outdated", "--format=json", "--no-interaction"], &[], T_FAST, Some(cancel)) {
        Ok(o) if o.stdout.trim_start().starts_with('{') => pkgs = parse_composer_outdated(&o.stdout),
        Ok(o) => notes.push(tool_error(Eco::Composer, "composer outdated", &o)),
        Err(e) => notes.push(note(Eco::Composer, e, None, "", true)),
    }
    let mut advs = Vec::new();
    match run(&d, "composer", &["audit", "--format=json", "--no-interaction"], &[], T_FAST, Some(cancel)) {
        Ok(o) if o.stdout.trim_start().starts_with('{') => advs = parse_composer_audit(&o.stdout),
        Ok(o) => notes.push(tool_error(Eco::Composer, "composer audit", &o)),
        Err(e) => notes.push(note(Eco::Composer, e, None, "", true)),
    }
    (pkgs, advs, notes, HashMap::new())
}

fn go_check(dir: &Path, cancel: &AtomicBool) -> (Vec<Pkg>, Vec<Advisory>, Vec<Note>, HashMap<String, String>) {
    let d = dir.to_string_lossy();
    let mut notes = Vec::new();
    if which("go").is_none() {
        notes.push(note(Eco::Go, "go is not installed.", None, "install Go (https://go.dev/dl) or your distro's golang package", true));
        return (Vec::new(), Vec::new(), notes, HashMap::new());
    }
    let (mut pkgs, mut installed) = (Vec::new(), HashMap::new());
    match run(&d, "go", &["list", "-m", "-u", "-json", "all"], &[], T_SLOW, Some(cancel)) {
        Ok(o) if o.ok() => (pkgs, installed) = parse_go_list(&o.stdout),
        Ok(o) => notes.push(tool_error(Eco::Go, "go list", &o)),
        Err(e) => notes.push(note(Eco::Go, e, None, "", true)),
    }
    let mut advs = Vec::new();
    if which("govulncheck").is_some() {
        match run(&d, "govulncheck", &["-json", "./..."], &[], T_SLOW, Some(cancel)) {
            Ok(o) if o.stdout.trim_start().starts_with('{') => advs = parse_govulncheck(&o.stdout, &installed),
            Ok(o) => notes.push(tool_error(Eco::Go, "govulncheck", &o)),
            Err(e) => notes.push(note(Eco::Go, e, None, "", true)),
        }
    } else {
        notes.push(note(Eco::Go, "govulncheck is not installed: no advisories for the Go modules.", Some("govulncheck"), "go install golang.org/x/vuln/cmd/govulncheck@latest", false));
    }
    (pkgs, advs, notes, installed)
}

/// Checks every ecosystem of the folder (blocking: call it from a thread). `progress` gets the ecosystem being
/// checked.
pub fn check(dir: &Path, cancel: &AtomicBool, progress: impl Fn(Eco)) -> Report {
    let mut r = Report { ecos: detect(dir), ..Default::default() };
    for eco in r.ecos.clone() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        progress(eco);
        let (mut pkgs, advs, notes, installed) = match eco {
            Eco::Cargo => cargo_check(dir, cancel),
            Eco::Npm | Eco::Pnpm | Eco::Yarn => node_check(dir, eco, cancel),
            Eco::Python => {
                let (p, a, n, i, py) = python_check(dir, cancel);
                r.python = py;
                (p, a, n, i)
            }
            Eco::Composer => composer_check(dir, cancel),
            Eco::Go => go_check(dir, cancel),
        };
        merge(eco, &mut pkgs, advs, &installed);
        r.pkgs.extend(pkgs);
        r.notes.extend(notes);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const NPM_OUTDATED: &str = r#"{
  "chalk": {"current": "4.1.0", "wanted": "4.1.2", "latest": "5.3.0", "dependent": "app", "location": "node_modules/chalk"},
  "eslint": {"current": "8.50.0", "wanted": "8.57.0", "latest": "9.1.0", "type": "devDependencies"},
  "left-pad": [{"current": "1.1.0", "wanted": "1.3.0", "latest": "1.3.0"}]
}"#;

    #[test]
    fn npm_outdated() {
        let v = parse_npm_outdated(Eco::Npm, NPM_OUTDATED);
        assert_eq!(v.len(), 3);
        let chalk = &v[0];
        assert_eq!((chalk.name.as_str(), chalk.current.as_str(), chalk.wanted.as_str(), chalk.latest.as_str()), ("chalk", "4.1.0", "4.1.2", "5.3.0"));
        assert_eq!(chalk.kind, Kind::Major);
        assert!(chalk.compatible_update());
        assert!(v[1].dev);
        assert_eq!(v[2].kind, Kind::Minor);
        assert!(parse_npm_outdated(Eco::Npm, "").is_empty());
        // pnpm
        let p = parse_npm_outdated(Eco::Pnpm, r#"{"zod":{"current":"3.22.0","latest":"3.23.8","wanted":"3.22.0","isDeprecated":false,"dependencyType":"devDependencies"}}"#);
        assert_eq!(p[0].kind, Kind::Minor);
        assert!(p[0].dev && !p[0].compatible_update());
    }

    #[test]
    fn yarn_outdated_and_audit() {
        let t = r#"{"type":"info","data":"Color legend"}
{"type":"table","data":{"head":["Package","Current","Wanted","Latest","Package Type","URL"],"body":[["react","17.0.1","17.0.2","18.3.1","dependencies","https://react.dev"],["jest","29.0.0","29.7.0","29.7.0","devDependencies",""]]}}"#;
        let v = parse_yarn_outdated(t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind, Kind::Major);
        assert!(v[1].dev);
        let a = r#"{"type":"auditAdvisory","data":{"resolution":{"id":1},"advisory":{"id":1179,"github_advisory_id":"GHSA-p6mc-m468-83gw","module_name":"lodash","severity":"high","title":"Prototype Pollution","url":"https://github.com/advisories/GHSA-p6mc-m468-83gw","patched_versions":">=4.17.19","findings":[{"version":"4.17.15"}]}}}
{"type":"auditSummary","data":{}}"#;
        let adv = parse_yarn_audit(a);
        assert_eq!(adv.len(), 1);
        assert_eq!(adv[0].severity, Severity::High);
        assert_eq!(adv[0].version, "4.17.15");
    }

    const NPM_AUDIT: &str = r#"{
  "auditReportVersion": 2,
  "vulnerabilities": {
    "minimist": {
      "name": "minimist", "severity": "critical", "isDirect": false,
      "via": [{"source": 1096575, "name": "minimist", "dependency": "minimist", "title": "Prototype Pollution in minimist",
               "url": "https://github.com/advisories/GHSA-xvch-5gv4-984h", "severity": "critical", "range": "<0.2.4"}],
      "effects": ["mkdirp"], "range": "<0.2.4", "nodes": ["node_modules/minimist"], "fixAvailable": true
    },
    "mkdirp": {
      "name": "mkdirp", "severity": "critical", "isDirect": true, "via": ["minimist"], "effects": [],
      "range": "0.4.1 - 0.5.1", "nodes": ["node_modules/mkdirp"],
      "fixAvailable": {"name": "mkdirp", "version": "3.0.1", "isSemVerMajor": true}
    }
  },
  "metadata": {"vulnerabilities": {"critical": 2, "total": 2}}
}"#;

    #[test]
    fn npm_audit() {
        let v = parse_npm_audit(NPM_AUDIT);
        assert_eq!(v.len(), 2);
        let m = v.iter().find(|a| a.package == "minimist").unwrap();
        assert_eq!(m.id, "GHSA-xvch-5gv4-984h");
        assert_eq!(m.severity, Severity::Critical);
        assert_eq!(m.fixed, "fix available");
        let k = v.iter().find(|a| a.package == "mkdirp").unwrap();
        assert!(k.title.contains("minimist"));
        assert_eq!(k.fixed, "mkdirp@3.0.1 (major)");
        // npm 6 / pnpm format
        let old = r#"{"advisories":{"1065":{"id":1065,"module_name":"lodash","severity":"moderate","title":"Prototype Pollution","url":"https://npmjs.com/advisories/1065","patched_versions":">=4.17.12","findings":[{"version":"4.17.11","paths":["lodash"]}]}}}"#;
        let v = parse_npm_audit(old);
        assert_eq!(v[0].package, "lodash");
        assert_eq!(v[0].severity, Severity::Moderate);
        assert_eq!(v[0].version, "4.17.11");
        assert!(parse_npm_audit("not json").is_empty());
    }

    #[test]
    fn merging_advisories() {
        let mut pkgs = parse_npm_outdated(Eco::Npm, NPM_OUTDATED);
        let mut installed = HashMap::new();
        installed.insert("minimist".to_string(), "0.0.8".to_string());
        let mut advs = parse_npm_audit(NPM_AUDIT);
        advs.push(Advisory { id: "X-1".into(), package: "chalk".into(), severity: Severity::Low, ..Default::default() });
        merge(Eco::Npm, &mut pkgs, advs, &installed);
        let chalk = pkgs.iter().find(|p| p.name == "chalk").unwrap();
        assert_eq!(chalk.advisories.len(), 1);
        let m = pkgs.iter().find(|p| p.name == "minimist").unwrap();
        assert_eq!(m.current, "0.0.8");
        assert!(!m.direct);
        assert_eq!(m.worst(), Some(Severity::Critical));
        assert!(pkgs.iter().any(|p| p.name == "mkdirp"));
    }

    const CARGO_AUDIT: &str = r#"{
  "database": {"advisory-count": 600},
  "lockfile": {"dependency-count": 120},
  "vulnerabilities": {"found": true, "count": 1, "list": [{
     "advisory": {"id": "RUSTSEC-2020-0071", "package": "time", "title": "Potential segfault in the time crate",
        "date": "2020-11-18", "url": "https://github.com/time-rs/time/issues/293",
        "cvss": "CVSS:3.1/AV:N/AC:H/PR:N/UI:N/S:U/C:N/I:N/A:H"},
     "versions": {"patched": [">=0.2.23"], "unaffected": ["=0.2.0"]},
     "package": {"name": "time", "version": "0.1.45"}
  }]},
  "warnings": {
    "unmaintained": [{"kind": "unmaintained", "package": {"name": "ansi_term", "version": "0.12.1"},
       "advisory": {"id": "RUSTSEC-2021-0139", "package": "ansi_term", "title": "ansi_term is Unmaintained", "url": null, "cvss": null},
       "versions": {"patched": []}}],
    "yanked": [{"kind": "yanked", "package": {"name": "foo", "version": "1.0.1"}, "advisory": null}]
  }
}"#;

    #[test]
    fn cargo_audit() {
        let v = parse_cargo_audit(CARGO_AUDIT);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].id, "RUSTSEC-2020-0071");
        assert_eq!(v[0].version, "0.1.45");
        assert_eq!(v[0].severity, Severity::Moderate); // 5.9
        assert_eq!(v[0].fixed, ">=0.2.23");
        let u = v.iter().find(|a| a.package == "ansi_term").unwrap();
        assert_eq!(u.url, "https://rustsec.org/advisories/RUSTSEC-2021-0139");
        assert!(u.title.contains("unmaintained"));
        assert!(v.iter().any(|a| a.package == "foo" && a.id == "yanked"));
    }

    #[test]
    fn cvss_scores() {
        assert_eq!(cvss3_score("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"), Some(9.8));
        assert_eq!(cvss3_score("CVSS:3.1/AV:N/AC:H/PR:N/UI:N/S:U/C:N/I:N/A:H"), Some(5.9));
        assert_eq!(cvss3_score("CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:C/C:L/I:L/A:N"), Some(6.1));
        assert_eq!(cvss3_score("CVSS:3.0/AV:L/AC:L/PR:L/UI:N/S:U/C:N/I:N/A:N"), Some(0.0));
        assert_eq!(cvss3_score("CVSS:4.0/AV:N"), None);
        assert_eq!(Severity::of_score(9.8), Severity::Critical);
        assert_eq!(Severity::of_score(7.5), Severity::High);
    }

    #[test]
    fn cargo_outdated_json() {
        let t = r#"{"crate_name":"app","dependencies":[{"name":"serde","project":"1.0.100","compat":"1.0.200","latest":"1.0.200","kind":"Normal","platform":null},{"name":"rand","project":"0.7.3","compat":"---","latest":"0.8.5","kind":"Development","platform":null}]}
{"crate_name":"lib","dependencies":[{"name":"serde","project":"1.0.100","compat":"1.0.200","latest":"1.0.200","kind":"Normal","platform":null}]}"#;
        let v = parse_cargo_outdated(t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind, Kind::Patch);
        assert!(v[0].compatible_update());
        assert_eq!(v[1].wanted, "");
        assert_eq!(v[1].kind, Kind::Major);
        assert!(v[1].dev);
    }

    #[test]
    fn cargo_manifest_lock_and_index() {
        let root = r#"
[package]
name = "app"
version = "0.1.0"
[dependencies]
serde = "1.0"
json = { package = "serde_json", version = "1" }
local = { path = "../local" }
gitdep = { git = "https://example.com/x" }
shared = { workspace = true }
[dev-dependencies]
rand = "0.7"
[target.'cfg(unix)'.dependencies]
libc = "0.2"
[workspace.dependencies]
shared = { version = "2.1", package = "shared" }
"#;
        let ws = workspace_deps(root);
        assert_eq!(ws.get("shared").map(String::as_str), Some("2.1"));
        let deps = parse_cargo_toml(root, &ws);
        let names: Vec<&str> = deps.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["serde", "serde_json", "shared", "rand", "libc"]);
        assert!(deps.iter().find(|d| d.name == "rand").unwrap().dev);
        let lock = parse_cargo_lock(
            r#"version = 3
[[package]]
name = "serde"
version = "1.0.100"
[[package]]
name = "rand"
version = "0.7.3"
[[package]]
name = "rand"
version = "0.8.5"
[[package]]
name = "libc"
version = "0.2.150"
"#,
        );
        assert_eq!(lock.len(), 4);
        let mut versions = HashMap::new();
        versions.insert("serde".to_string(), parse_index("{\"name\":\"serde\",\"vers\":\"1.0.100\",\"yanked\":false}\n{\"name\":\"serde\",\"vers\":\"1.0.210\",\"yanked\":false}\n{\"name\":\"serde\",\"vers\":\"1.0.211\",\"yanked\":true}\n{\"name\":\"serde\",\"vers\":\"2.0.0-rc.1\",\"yanked\":false}"));
        versions.insert("rand".to_string(), vec!["0.7.3".into(), "0.8.5".into(), "0.9.0".into()]);
        versions.insert("libc".to_string(), vec!["0.2.150".into()]);
        let out = cargo_compare(&deps, &lock, &versions);
        assert_eq!(out.len(), 2);
        let serde = out.iter().find(|p| p.name == "serde").unwrap();
        assert_eq!((serde.current.as_str(), serde.wanted.as_str(), serde.latest.as_str()), ("1.0.100", "1.0.210", "1.0.210"));
        assert_eq!(serde.kind, Kind::Patch);
        let rand = out.iter().find(|p| p.name == "rand").unwrap();
        // the 0.7 requirement takes the locked 0.7.3, not the 0.8.5 another crate uses
        assert_eq!((rand.current.as_str(), rand.wanted.as_str(), rand.latest.as_str()), ("0.7.3", "0.7.3", "0.9.0"));
        assert_eq!(rand.kind, Kind::Major);
        assert_eq!(index_path("a"), "1/a");
        assert_eq!(index_path("ab"), "2/ab");
        assert_eq!(index_path("abc"), "3/a/abc");
        assert_eq!(index_path("Serde"), "se/rd/serde");
    }

    #[test]
    fn pip() {
        let v = parse_pip_outdated(r#"[{"name": "requests", "version": "2.25.0", "latest_version": "2.32.3", "latest_filetype": "wheel"}, {"name": "Django", "version": "3.2.0", "latest_version": "5.0.6", "latest_filetype": "wheel"}]"#);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind, Kind::Minor);
        assert_eq!(v[1].kind, Kind::Major);
        let a = parse_pip_audit(r#"{"dependencies": [{"name": "jinja2", "version": "2.11.2", "vulns": [{"id": "PYSEC-2021-66", "fix_versions": ["2.11.3"], "aliases": ["CVE-2020-28493", "GHSA-g3rq-g295-4j3m"], "description": "This affects the package jinja2 from 0.0.0 and before 2.11.3.\nMore."}]}, {"name": "idna", "version": "3.7", "vulns": []}], "fixes": []}"#);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].url, "https://github.com/advisories/GHSA-g3rq-g295-4j3m");
        assert_eq!(a[0].fixed, "2.11.3");
        assert!(a[0].title.starts_with("This affects"));
        let old = parse_pip_audit(r#"[{"name": "flask", "version": "0.5", "vulns": [{"id": "PYSEC-2019-179", "fix_versions": ["1.0"], "aliases": [], "description": ""}]}]"#);
        assert_eq!(old[0].url, "https://osv.dev/vulnerability/PYSEC-2019-179");
        assert_eq!(canon(Eco::Python, "Foo_Bar.baz"), "foo-bar-baz");
    }

    #[test]
    fn python_project_files() {
        let d = std::env::temp_dir().join(format!("nxq-py-{}", std::process::id()));
        crate::os::fs::create_dir_all(d.join(".venv/bin")).unwrap();
        crate::os::fs::write(d.join("requirements.txt"), "requests>=2.0  # http\n# comment\nDjango==3.2\n-r other.txt\nfoo_bar[extra]~=1.0\n").unwrap();
        crate::os::fs::write(d.join("pyproject.toml"), "[project]\ndependencies = [\"httpx>=0.27\"]\n[project.optional-dependencies]\ndev = [\"pytest\"]\n[tool.poetry.dependencies]\npython = \"^3.11\"\nrich = \"*\"\n").unwrap();
        let names = python_declared(&d);
        for n in ["requests", "django", "foo-bar", "httpx", "pytest", "rich"] {
            assert!(names.contains(n), "{n} in {names:?}");
        }
        assert!(!names.contains("python"));
        assert!(venv_python(&d).is_none());
        crate::os::fs::write(d.join(".venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        crate::os::fs::write(d.join(".venv/bin/python"), "").unwrap();
        assert!(venv_python(&d).is_some());
        assert_eq!(detect(&d), vec![Eco::Python]);
        crate::os::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn composer() {
        let o = parse_composer_outdated(r#"{"installed": [
            {"name": "monolog/monolog", "direct-dependency": true, "version": "2.9.1", "latest": "3.7.0", "latest-status": "update-possible", "description": "Logging"},
            {"name": "symfony/console", "direct-dependency": false, "version": "v6.4.1", "latest": "v6.4.8", "latest-status": "semver-safe-update"},
            {"name": "psr/log", "version": "3.0.0", "latest": "3.0.0", "latest-status": "up-to-date"}]}"#);
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].kind, Kind::Major);
        assert!(!o[0].compatible_update());
        assert_eq!(o[1].kind, Kind::Patch);
        assert!(o[1].compatible_update() && !o[1].direct);
        let a = parse_composer_audit(r#"{"advisories": {"guzzlehttp/psr7": [{"advisoryId": "PKSA-1", "packageName": "guzzlehttp/psr7", "affectedVersions": ">=2,<2.4.5", "title": "Improper header validation", "cve": "CVE-2023-29197", "link": "https://github.com/advisories/GHSA-wxmh-65f7-jcvw", "severity": "high"}]}, "abandoned": []}"#);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].id, "CVE-2023-29197");
        assert_eq!(a[0].severity, Severity::High);
        assert!(parse_composer_audit(r#"{"advisories": [], "abandoned": []}"#).is_empty());
    }

    #[test]
    fn go() {
        let t = r#"{"Path": "example.com/app", "Main": true, "Dir": "/x"}
{"Path": "github.com/pkg/errors", "Version": "v0.8.1", "Update": {"Path": "github.com/pkg/errors", "Version": "v0.9.1"}}
{"Path": "golang.org/x/text", "Version": "v0.3.0", "Indirect": true, "Update": {"Path": "golang.org/x/text", "Version": "v0.3.8"}}
{"Path": "golang.org/x/net", "Version": "v0.20.0", "Indirect": true}"#;
        let (v, installed) = parse_go_list(t);
        assert_eq!(v.len(), 2);
        assert!(v[0].direct && v[0].name == "github.com/pkg/errors");
        assert_eq!(v[0].kind, Kind::Major); // 0.8 → 0.9
        assert!(!v[1].direct);
        assert_eq!(installed.get("golang.org/x/net").map(String::as_str), Some("v0.20.0"));
        let g = r#"{"config": {"protocol_version": "v1.0.0"}}
{"osv": {"id": "GO-2022-1059", "summary": "Denial of service via crafted Accept-Language header", "database_specific": {"url": "https://pkg.go.dev/vuln/GO-2022-1059"}}}
{"finding": {"osv": "GO-2022-1059", "fixed_version": "v0.3.8", "trace": [{"module": "golang.org/x/text", "version": "v0.3.0"}]}}
{"finding": {"osv": "GO-2022-1059", "fixed_version": "v0.3.8", "trace": [{"module": "golang.org/x/text", "version": "v0.3.0", "package": "golang.org/x/text/language"}]}}"#;
        let a = parse_govulncheck(g, &installed);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].package, "golang.org/x/text");
        assert_eq!(a[0].fixed, "v0.3.8");
        assert!(a[0].title.contains("Accept-Language"));
    }

    #[test]
    fn commands() {
        let mut p = Pkg::new(Eco::Cargo, "serde", "1.0.1", "1.0.9", "2.0.0");
        assert_eq!(update_cmd(&p, false, None), "cargo update -p serde");
        assert_eq!(update_cmd(&p, true, None), "cargo add serde@2.0.0");
        p.eco = Eco::Npm;
        assert_eq!(update_cmd(&p, false, None), "npm install serde@1.0.9");
        assert_eq!(update_cmd(&p, true, None), "npm install serde@latest");
        let py = Pkg::new(Eco::Python, "requests", "2.0", "", "2.32");
        assert_eq!(update_cmd(&py, false, Some("/p/.venv/bin/python")), "/p/.venv/bin/python -m pip install --upgrade requests");
        assert_eq!(update_all_cmd(Eco::Python, &[py], None), "python3 -m pip install --upgrade requests");
        let g = Pkg::new(Eco::Go, "golang.org/x/text", "v0.3.0", "v0.3.8", "v0.3.8");
        assert_eq!(update_cmd(&g, false, None), "go get golang.org/x/text@v0.3.8 && go mod tidy");
        assert_eq!(shell_word("a b"), "'a b'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
        assert_eq!(update_all_cmd(Eco::Cargo, &[], None), "cargo update");
        assert_eq!(audit_fix_cmd(Eco::Npm), Some("npm audit fix"));
    }
}
