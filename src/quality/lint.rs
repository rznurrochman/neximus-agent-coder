//! Linters, type checkers and test runners of a project, detected from its files and run one after the other:
//! cargo clippy / cargo test, eslint / tsc / the npm test script, ruff / mypy / pytest, go vet / golangci-lint /
//! go test, phpstan / phpunit. Their outputs become issues (file, line, severity, message, rule) grouped per file by
//! the menu; the raw output is kept too. The last run of a folder is saved (a local collection of the store).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{rel_to, run, which};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Sev {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub tool: String,
    /// relative to the project
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub severity: Sev,
    pub message: String,
    /// the rule or error code ("clippy::needless_return", "TS2322", "F401")
    pub code: String,
}

/// A tool the project can run.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub key: &'static str,
    pub label: &'static str,
    /// lint, types, test
    pub kind: &'static str,
    pub program: String,
    pub args: Vec<String>,
    /// not installed: how to install it (and Help's dependency key)
    pub missing: Option<(String, Option<&'static str>)>,
}

impl Plan {
    pub fn command(&self) -> String {
        let prog = Path::new(&self.program).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or(self.program.clone());
        std::iter::once(prog).chain(self.args.iter().cloned()).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolRun {
    pub key: String,
    pub label: String,
    pub command: String,
    /// passed, failed, error, missing, stopped
    pub status: String,
    pub code: Option<i32>,
    pub ms: u64,
    /// one line: "3 errors, 2 warnings", "12 passed, 1 failed"
    pub summary: String,
    pub raw: String,
    pub issues: Vec<Issue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LintRun {
    pub folder: String,
    /// ms since the epoch
    pub at: i64,
    pub runs: Vec<ToolRun>,
}

fn plan(key: &'static str, label: &'static str, kind: &'static str, program: Option<String>, args: &[&str], hint: &str, dep: Option<&'static str>) -> Plan {
    let missing = program.is_none().then(|| (hint.to_string(), dep));
    Plan { key, label, kind, program: program.unwrap_or_default(), args: args.iter().map(|s| s.to_string()).collect(), missing }
}

/// A program of the project (node_modules/.bin, vendor/bin, the venv), else of the system.
fn local_or_path(dir: &Path, local: &[&str], name: &str) -> Option<String> {
    for l in local {
        let p = dir.join(l).join(name);
        if super::is_exec(&p) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    which(name)
}

/// The tools that apply to the folder, installed or not.
pub fn detect(dir: &Path) -> Vec<Plan> {
    let has = |f: &str| dir.join(f).nx_exists();
    let mut v = Vec::new();
    if has("Cargo.toml") {
        let clippy = which("cargo-clippy").and(which("cargo"));
        v.push(plan("clippy", "cargo clippy", "lint", clippy, &["clippy", "--all-targets", "--message-format=json"], "rustup component add clippy", None));
        v.push(plan("cargo-test", "cargo test", "test", which("cargo"), &["test", "--no-fail-fast", "--color", "never"], "install Rust (https://rustup.rs)", None));
    }
    if has("package.json") {
        let pkg: Value = serde_json::from_str(&crate::os::fs::read_to_string(dir.join("package.json")).unwrap_or_default()).unwrap_or_default();
        let deps = |n: &str| pkg["dependencies"].get(n).is_some() || pkg["devDependencies"].get(n).is_some();
        let bins = ["node_modules/.bin"];
        let eslint_config = ["eslint.config.js", "eslint.config.mjs", "eslint.config.cjs", "eslint.config.ts", ".eslintrc", ".eslintrc.js", ".eslintrc.cjs", ".eslintrc.json", ".eslintrc.yml", ".eslintrc.yaml"].iter().any(|f| has(f)) || pkg.get("eslintConfig").is_some();
        if eslint_config || deps("eslint") {
            v.push(plan("eslint", "eslint", "lint", local_or_path(dir, &bins, "eslint"), &["-f", "json", "."], "npm install --save-dev eslint", None));
        }
        if has("tsconfig.json") {
            v.push(plan("tsc", "tsc --noEmit", "types", local_or_path(dir, &bins, "tsc"), &["--noEmit", "--pretty", "false"], "npm install --save-dev typescript", None));
        }
        let test = pkg["scripts"]["test"].as_str().unwrap_or("");
        if !test.is_empty() && !test.contains("no test specified") {
            let pm = if has("pnpm-lock.yaml") { "pnpm" } else if has("yarn.lock") && !has("package-lock.json") { "yarn" } else { "npm" };
            v.push(plan("npm-test", "npm test", "test", which(pm), &["test"], "install Node.js", Some("node")));
        }
    }
    let py_root = crate::os::fs::read_dir(dir).map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".py"))).unwrap_or(false);
    if has("pyproject.toml") || has("setup.py") || has("setup.cfg") || has("requirements.txt") || py_root {
        let venv = [".venv/bin", "venv/bin", "env/bin"];
        let pyproject = crate::os::fs::read_to_string(dir.join("pyproject.toml")).unwrap_or_default();
        v.push(plan("ruff", "ruff check", "lint", local_or_path(dir, &venv, "ruff"), &["check", "--output-format", "json", "--no-cache", "."], "pipx install ruff", Some("ruff")));
        let mypy_conf = has("mypy.ini") || has(".mypy.ini") || pyproject.contains("[tool.mypy]") || crate::os::fs::read_to_string(dir.join("setup.cfg")).unwrap_or_default().contains("[mypy");
        if mypy_conf {
            v.push(plan("mypy", "mypy", "types", local_or_path(dir, &venv, "mypy"), &[".", "--show-column-numbers", "--no-error-summary", "--no-color-output", "--no-pretty"], "pipx install mypy (or pip install mypy in the venv)", None));
        }
        let tests = has("tests") || has("test") || has("pytest.ini") || has("conftest.py") || pyproject.contains("[tool.pytest");
        if tests {
            v.push(plan("pytest", "pytest", "test", local_or_path(dir, &venv, "pytest"), &["-q", "-rfE", "--tb=short", "--color=no", "-p", "no:cacheprovider"], "pip install pytest (in the project's venv)", None));
        }
    }
    if has("go.mod") {
        v.push(plan("go-vet", "go vet", "lint", which("go"), &["vet", "./..."], "install Go (https://go.dev/dl)", None));
        let gl = which("golangci-lint");
        let v2 = gl.as_ref().map(|g| run("/", g, &["--version"], &[], Duration::from_secs(10), None).map(|o| o.both().contains("version 2.")).unwrap_or(false)).unwrap_or(false);
        let args: &[&str] = if v2 { &["run", "--output.json.path=stdout", "--output.text.path=stderr", "--show-stats=false"] } else { &["run", "--out-format", "json"] };
        if gl.is_some() || has(".golangci.yml") || has(".golangci.yaml") || has(".golangci.toml") {
            v.push(plan("golangci-lint", "golangci-lint", "lint", gl, args, "see https://golangci-lint.run/welcome/install/", Some("golangci-lint")));
        }
        v.push(plan("go-test", "go test", "test", which("go"), &["test", "-json", "./..."], "install Go (https://go.dev/dl)", None));
    }
    if has("composer.json") {
        let bins = ["vendor/bin"];
        let conf = has("phpstan.neon") || has("phpstan.neon.dist") || has("phpstan.dist.neon");
        let stan = local_or_path(dir, &bins, "phpstan");
        if conf || stan.is_some() {
            let mut args = vec!["analyse", "--error-format=json", "--no-progress", "--no-interaction"];
            if !conf {
                args.push(if has("src") { "src" } else { "." });
            }
            v.push(plan("phpstan", "phpstan", "types", stan, &args, "composer require --dev phpstan/phpstan", None));
        }
        if let Some(pu) = local_or_path(dir, &bins, "phpunit").filter(|_| has("phpunit.xml") || has("phpunit.xml.dist") || has("tests")) {
            v.push(plan("phpunit", "phpunit", "test", Some(pu), &["--colors=never"], "", None));
        }
    }
    v
}

// ---------- parsers ----------

fn issue(tool: &str, root: &str, file: &str, line: usize, col: usize, severity: Sev, message: &str, code: &str) -> Issue {
    Issue { tool: tool.into(), file: rel_to(root, file), line, col, severity, message: message.trim().to_string(), code: code.into() }
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

/// `cargo clippy --message-format=json` (and `cargo build`): the compiler messages with a primary span.
pub fn parse_clippy(text: &str, root: &str) -> Vec<Issue> {
    let mut out: Vec<Issue> = Vec::new();
    for l in text.lines() {
        let Ok(j) = serde_json::from_str::<Value>(l) else { continue };
        if j["reason"] != "compiler-message" {
            continue;
        }
        let m = &j["message"];
        let severity = match m["level"].as_str().unwrap_or("") {
            "error" | "error: internal compiler error" => Sev::Error,
            "warning" => Sev::Warning,
            _ => Sev::Info,
        };
        let spans = m["spans"].as_array().cloned().unwrap_or_default();
        let Some(span) = spans.iter().find(|s| s["is_primary"].as_bool().unwrap_or(false)).or(spans.first()) else { continue };
        // the manifest folder of the package is where cargo gives the paths from
        let pkg_dir = j["manifest_path"].as_str().and_then(|p| Path::new(p).parent()).map(|p| p.to_string_lossy().into_owned()).unwrap_or(root.to_string());
        let f = span["file_name"].as_str().unwrap_or("");
        let full = if Path::new(f).is_absolute() { f.to_string() } else { format!("{pkg_dir}/{f}") };
        let i = issue("clippy", root, &full, span["line_start"].as_u64().unwrap_or(0) as usize, span["column_start"].as_u64().unwrap_or(0) as usize, severity, m["message"].as_str().unwrap_or(""), m["code"]["code"].as_str().unwrap_or(""));
        // the same message of a file reported for several targets (lib and tests) once
        if !out.iter().any(|x| x.file == i.file && x.line == i.line && x.message == i.message) {
            out.push(i);
        }
    }
    out
}

/// Errors and warnings of rustc's text output ("error[E0308]: …" then " --> src/lib.rs:3:5").
fn parse_rustc_text(text: &str, root: &str, tool: &str) -> Vec<Issue> {
    static HEAD: OnceLock<Regex> = OnceLock::new();
    static AT: OnceLock<Regex> = OnceLock::new();
    let head = re(&HEAD, r"^(error|warning)(?:\[([A-Za-z0-9_:]+)\])?: (.+)$");
    let at = re(&AT, r"^\s*--> (.+?):(\d+):(\d+)");
    let mut out = Vec::new();
    let mut pending: Option<(Sev, String, String)> = None;
    for l in text.lines() {
        if let Some(c) = head.captures(l) {
            let msg = c[3].to_string();
            if msg.starts_with("aborting due to") || msg.starts_with("could not compile") || msg.contains("generated ") && msg.contains(" warning") {
                pending = None;
                continue;
            }
            pending = Some((if &c[1] == "error" { Sev::Error } else { Sev::Warning }, c.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(), msg));
        } else if let Some(c) = at.captures(l) {
            if let Some((sev, code, msg)) = pending.take() {
                out.push(issue(tool, root, &c[1], c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0), sev, &msg, &code));
            }
        }
    }
    out
}

/// `cargo test`: the failed tests (where they panicked) and the compile errors; (issues, passed, failed).
pub fn parse_cargo_test(text: &str, root: &str) -> (Vec<Issue>, usize, usize) {
    static RESULT: OnceLock<Regex> = OnceLock::new();
    static PANIC: OnceLock<Regex> = OnceLock::new();
    static SECTION: OnceLock<Regex> = OnceLock::new();
    let result = re(&RESULT, r"test result: \w+\. (\d+) passed; (\d+) failed");
    let panic = re(&PANIC, r"panicked at (?:'.*', )?([^:\s]+\.rs):(\d+):(\d+)");
    let section = re(&SECTION, r"^---- (\S+) stdout ----$");
    let (mut passed, mut failed) = (0, 0);
    for c in result.captures_iter(text) {
        passed += c[1].parse::<usize>().unwrap_or(0);
        failed += c[2].parse::<usize>().unwrap_or(0);
    }
    // the compile errors (the warnings of the build are clippy's business)
    let mut out: Vec<Issue> = parse_rustc_text(text, root, "cargo-test").into_iter().filter(|i| i.severity == Sev::Error).collect();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if let Some(c) = section.captures(lines[i]) {
            let name = c[1].to_string();
            let mut j = i + 1;
            let mut place: Option<(String, usize, usize)> = None;
            let mut msg = String::new();
            while j < lines.len() && !section.is_match(lines[j]) && !lines[j].starts_with("failures:") {
                if let Some(p) = panic.captures(lines[j]) {
                    place = Some((p[1].to_string(), p[2].parse().unwrap_or(0), p[3].parse().unwrap_or(0)));
                    // the message follows the place (Rust 1.73+) or is in the quotes before it
                    let after = lines[j].split_once(&format!("{}:{}:{}", &p[1], &p[2], &p[3])).map(|x| x.1.trim_start_matches(':').trim()).unwrap_or("");
                    msg = if !after.is_empty() { after.to_string() } else { lines.get(j + 1).map(|s| s.trim().to_string()).unwrap_or_default() };
                    if msg.starts_with("note:") {
                        msg.clear();
                    }
                }
                j += 1;
            }
            let (file, line, col) = place.unwrap_or_default();
            out.push(issue("cargo-test", root, &file, line, col, Sev::Error, &format!("{name} failed{}", if msg.is_empty() { String::new() } else { format!(": {msg}") }), "test"));
            i = j;
            continue;
        }
        i += 1;
    }
    (out, passed, failed)
}

/// `eslint -f json`.
pub fn parse_eslint(json: &str, root: &str) -> Vec<Issue> {
    let Ok(Value::Array(files)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    let mut out = Vec::new();
    for f in files {
        let path = f["filePath"].as_str().unwrap_or("");
        for m in f["messages"].as_array().cloned().unwrap_or_default() {
            let sev = if m["severity"].as_u64() == Some(2) || m["fatal"].as_bool() == Some(true) { Sev::Error } else { Sev::Warning };
            out.push(issue("eslint", root, path, m["line"].as_u64().unwrap_or(0) as usize, m["column"].as_u64().unwrap_or(0) as usize, sev, m["message"].as_str().unwrap_or(""), m["ruleId"].as_str().unwrap_or("")));
        }
    }
    out
}

/// `tsc --noEmit --pretty false`: "src/a.ts(3,7): error TS2322: …" (indented lines continue the message).
pub fn parse_tsc(text: &str, root: &str) -> Vec<Issue> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"^(.+?)\((\d+),(\d+)\): (error|warning|message) (TS\d+): (.*)$");
    let mut out: Vec<Issue> = Vec::new();
    for l in text.lines() {
        if let Some(c) = r.captures(l) {
            let sev = match &c[4] {
                "error" => Sev::Error,
                "warning" => Sev::Warning,
                _ => Sev::Info,
            };
            out.push(issue("tsc", root, &c[1], c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0), sev, &c[6], &c[5]));
        } else if l.starts_with(' ') && !l.trim().is_empty() {
            if let Some(last) = out.last_mut() {
                last.message.push(' ');
                last.message.push_str(l.trim());
            }
        }
    }
    out
}

/// `ruff check --output-format json`.
pub fn parse_ruff(json: &str, root: &str) -> Vec<Issue> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json.trim()) else { return Vec::new() };
    a.iter()
        .map(|m| {
            let code = m["code"].as_str().unwrap_or("");
            // no code: a syntax error
            let sev = if code.is_empty() || code.starts_with("E9") || code == "F821" || code == "F822" { Sev::Error } else { Sev::Warning };
            issue("ruff", root, m["filename"].as_str().unwrap_or(""), m["location"]["row"].as_u64().unwrap_or(0) as usize, m["location"]["column"].as_u64().unwrap_or(0) as usize, sev, m["message"].as_str().unwrap_or(""), code)
        })
        .collect()
}

/// mypy: "pkg/a.py:12:5: error: Incompatible types …  [assignment]".
pub fn parse_mypy(text: &str, root: &str) -> Vec<Issue> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"^(.+?\.pyi?):(\d+):(?:(\d+):)? (error|warning|note): (.*?)(?:  \[([\w-]+)\])?$");
    text.lines()
        .filter_map(|l| r.captures(l))
        .map(|c| {
            let sev = match &c[4] {
                "error" => Sev::Error,
                "warning" => Sev::Warning,
                _ => Sev::Info,
            };
            issue("mypy", root, &c[1], c[2].parse().unwrap_or(0), c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0), sev, &c[5], c.get(6).map(|m| m.as_str()).unwrap_or(""))
        })
        .collect()
}

/// pytest -q -rfE --tb=short: the FAILED / ERROR lines of the summary, placed by their traceback; (issues, passed,
/// failed).
pub fn parse_pytest(text: &str, root: &str) -> (Vec<Issue>, usize, usize) {
    static SUM: OnceLock<Regex> = OnceLock::new();
    static SEC: OnceLock<Regex> = OnceLock::new();
    static LOC: OnceLock<Regex> = OnceLock::new();
    let sum = re(&SUM, r"(\d+) (passed|failed|errors?)\b");
    let sec = re(&SEC, r"^_{3,} (?:ERROR collecting )?(.+?) _{3,}$");
    let loc = re(&LOC, r"^(\S+\.py):(\d+): ");
    let (mut passed, mut failed) = (0, 0);
    // the last summary line ("1 failed, 2 passed in 0.1s")
    if let Some(l) = text.lines().rev().find(|l| (l.contains(" passed") || l.contains(" failed") || l.contains(" error")) && l.contains(" in ")) {
        for c in sum.captures_iter(l) {
            let n: usize = c[1].parse().unwrap_or(0);
            if &c[2] == "passed" { passed += n } else { failed += n }
        }
    }
    // where each section's traceback ended
    let mut places: Vec<(String, String, usize)> = Vec::new();
    let mut current: Option<String> = None;
    for l in text.lines() {
        if let Some(c) = sec.captures(l) {
            current = Some(c[1].to_string());
            continue;
        }
        if let (Some(name), Some(c)) = (&current, loc.captures(l)) {
            let line: usize = c[2].parse().unwrap_or(0);
            match places.iter_mut().find(|p| p.0 == *name) {
                Some(p) => {
                    p.1 = c[1].to_string();
                    p.2 = line;
                }
                None => places.push((name.clone(), c[1].to_string(), line)),
            }
        }
    }
    let mut out = Vec::new();
    for l in text.lines() {
        let (kind, rest) = if let Some(r) = l.strip_prefix("FAILED ") {
            ("failed", r)
        } else if let Some(r) = l.strip_prefix("ERROR ") {
            ("error", r)
        } else {
            continue;
        };
        let (node, msg) = rest.split_once(" - ").unwrap_or((rest, ""));
        let file = node.split("::").next().unwrap_or(node);
        let test = node.split("::").skip(1).collect::<Vec<_>>().join(".");
        let key = if test.is_empty() { file.to_string() } else { test.clone() };
        let (f, line) = places.iter().find(|p| p.0 == key || p.0.ends_with(&format!(".{key}"))).map(|p| (p.1.clone(), p.2)).unwrap_or((file.to_string(), 0));
        let what = if test.is_empty() { format!("{file}: {kind}") } else { format!("{test} {kind}") };
        out.push(issue("pytest", root, &f, line, 0, Sev::Error, &if msg.is_empty() { what } else { format!("{what}: {msg}") }, "test"));
    }
    (out, passed, failed)
}

/// go vet (and Go build errors): "./pkg/a.go:12:5: message" (vet may prefix "vet: ").
pub fn parse_go_vet(text: &str, root: &str) -> Vec<Issue> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"^(?:vet: )?(\S+?\.go):(\d+):(?:(\d+):)? (.*)$");
    text.lines()
        .filter_map(|l| r.captures(l.trim_start()))
        .map(|c| issue("go-vet", root, &c[1], c[2].parse().unwrap_or(0), c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0), Sev::Warning, &c[4], ""))
        .collect()
}

/// golangci-lint's JSON (v1 --out-format json, v2 --output.json.path=stdout).
pub fn parse_golangci(text: &str, root: &str) -> Vec<Issue> {
    let Some(j) = serde_json::Deserializer::from_str(text.trim_start()).into_iter::<Value>().next().and_then(|r| r.ok()) else { return Vec::new() };
    j["Issues"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|i| {
            let sev = match i["Severity"].as_str().unwrap_or("") {
                "error" => Sev::Error,
                "info" => Sev::Info,
                _ => Sev::Warning,
            };
            let p = &i["Pos"];
            issue("golangci-lint", root, p["Filename"].as_str().unwrap_or(""), p["Line"].as_u64().unwrap_or(0) as usize, p["Column"].as_u64().unwrap_or(0) as usize, sev, i["Text"].as_str().unwrap_or(""), i["FromLinter"].as_str().unwrap_or(""))
        })
        .collect()
}

/// `go test -json ./...`: failed tests placed by their "x_test.go:12: message" line, build errors; (issues,
/// passed, failed). `module` is the module path of go.mod (packages are mapped to their folders with it).
pub fn parse_go_test(text: &str, root: &str, module: &str) -> (Vec<Issue>, usize, usize) {
    static LOC: OnceLock<Regex> = OnceLock::new();
    let loc = re(&LOC, r"^\s+(\S+?\.go):(\d+): (.*)$");
    let (mut passed, mut failed) = (0, 0);
    let mut outputs: Vec<((String, String), String)> = Vec::new();
    let mut out = Vec::new();
    let mut plain = String::new();
    let pkg_dir = |pkg: &str| -> String {
        let rel = pkg.strip_prefix(module).unwrap_or(pkg).trim_start_matches('/');
        if rel.is_empty() { String::new() } else { format!("{rel}/") }
    };
    for l in text.lines() {
        let Ok(j) = serde_json::from_str::<Value>(l) else {
            plain.push_str(l);
            plain.push('\n');
            continue;
        };
        let pkg = j["Package"].as_str().unwrap_or("").to_string();
        let test = j["Test"].as_str().unwrap_or("").to_string();
        match j["Action"].as_str().unwrap_or("") {
            "output" | "build-output" => {
                let o = j["Output"].as_str().unwrap_or("");
                if test.is_empty() && (j["Action"] == "build-output" || o.contains(".go:")) {
                    plain.push_str(o);
                }
                let key = (pkg, test);
                match outputs.iter_mut().find(|x| x.0 == key) {
                    Some(x) => x.1.push_str(o),
                    None => outputs.push((key, o.to_string())),
                }
            }
            "pass" if !test.is_empty() => passed += 1,
            "fail" if !test.is_empty() => {
                failed += 1;
                let text = outputs.iter().find(|x| x.0 .0 == pkg && x.0 .1 == test).map(|x| x.1.clone()).unwrap_or_default();
                let (file, line, msg) = text.lines().find_map(|l| loc.captures(l).map(|c| (format!("{}{}", pkg_dir(&pkg), &c[1]), c[2].parse().unwrap_or(0), c[3].to_string()))).unwrap_or_default();
                out.push(issue("go-test", root, &file, line, 0, Sev::Error, &format!("{test} failed{}", if msg.is_empty() { String::new() } else { format!(": {msg}") }), "test"));
            }
            _ => {}
        }
    }
    for mut i in parse_go_vet(&plain, root) {
        i.tool = "go-test".into();
        i.severity = Sev::Error;
        out.push(i);
    }
    (out, passed, failed)
}

/// `phpstan analyse --error-format=json`.
pub fn parse_phpstan(json: &str, root: &str) -> Vec<Issue> {
    let Some(j) = serde_json::Deserializer::from_str(json.trim_start()).into_iter::<Value>().next().and_then(|r| r.ok()) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(files) = j["files"].as_object() {
        for (path, f) in files {
            for m in f["messages"].as_array().cloned().unwrap_or_default() {
                out.push(issue("phpstan", root, path, m["line"].as_u64().unwrap_or(0) as usize, 0, Sev::Error, m["message"].as_str().unwrap_or(""), m["identifier"].as_str().unwrap_or("")));
            }
        }
    }
    for e in j["errors"].as_array().cloned().unwrap_or_default() {
        out.push(issue("phpstan", root, "", 0, 0, Sev::Error, e.as_str().unwrap_or(""), ""));
    }
    out
}

fn counts(issues: &[Issue]) -> String {
    let e = issues.iter().filter(|i| i.severity == Sev::Error).count();
    let w = issues.iter().filter(|i| i.severity == Sev::Warning).count();
    let n = issues.len() - e - w;
    let mut parts = Vec::new();
    if e > 0 {
        parts.push(format!("{e} error{}", if e == 1 { "" } else { "s" }));
    }
    if w > 0 {
        parts.push(format!("{w} warning{}", if w == 1 { "" } else { "s" }));
    }
    if n > 0 {
        parts.push(format!("{n} note{}", if n == 1 { "" } else { "s" }));
    }
    if parts.is_empty() { "no problems".into() } else { parts.join(", ") }
}

/// The module path of go.mod.
fn go_module(dir: &Path) -> String {
    crate::os::fs::read_to_string(dir.join("go.mod")).unwrap_or_default().lines().find_map(|l| l.strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string())).unwrap_or_default()
}

/// Makes a run of a tool's output (separate from running it, for the tests).
pub fn interpret(p: &Plan, dir: &Path, code: Option<i32>, stdout: &str, stderr: &str) -> ToolRun {
    let root = dir.to_string_lossy().into_owned();
    let both = if stderr.trim().is_empty() { stdout.to_string() } else if stdout.trim().is_empty() { stderr.to_string() } else { format!("{stdout}\n{stderr}") };
    let mut tests: Option<(usize, usize)> = None;
    let issues = match p.key {
        "clippy" => {
            let mut v = parse_clippy(stdout, &root);
            if v.is_empty() {
                v = parse_rustc_text(stderr, &root, "clippy");
            }
            v
        }
        "cargo-test" => {
            let (v, pa, fa) = parse_cargo_test(&both, &root);
            tests = Some((pa, fa));
            v
        }
        "eslint" => parse_eslint(stdout, &root),
        "tsc" => parse_tsc(&both, &root),
        "ruff" => parse_ruff(stdout, &root),
        "mypy" => parse_mypy(&both, &root),
        "pytest" => {
            let (v, pa, fa) = parse_pytest(&both, &root);
            tests = Some((pa, fa));
            v
        }
        "go-vet" => parse_go_vet(stderr, &root),
        "golangci-lint" => parse_golangci(stdout, &root),
        "go-test" => {
            let (mut v, pa, fa) = parse_go_test(stdout, &root, &go_module(dir));
            for mut i in parse_go_vet(stderr, &root) {
                i.tool = "go-test".into();
                i.severity = Sev::Error;
                if !v.contains(&i) {
                    v.push(i);
                }
            }
            tests = Some((pa, fa));
            v
        }
        "phpstan" => parse_phpstan(stdout, &root),
        _ => Vec::new(),
    };
    let errors = issues.iter().any(|i| i.severity == Sev::Error);
    let ok = code == Some(0);
    let status = if ok && !errors { "passed" } else { "failed" };
    let summary = match tests {
        Some((pa, fa)) if pa + fa > 0 => {
            let mut s = format!("{pa} passed, {fa} failed");
            let build = issues.iter().filter(|i| i.code != "test").count();
            if build > 0 {
                s.push_str(&format!(", {build} build problem{}", if build == 1 { "" } else { "s" }));
            }
            s
        }
        _ if issues.is_empty() && !ok => both.lines().map(str::trim).rfind(|l| !l.is_empty()).map(|l| super::cap(l, 200)).unwrap_or_else(|| format!("exit {}", code.map(|c| c.to_string()).unwrap_or("?".into()))),
        _ if p.kind == "test" && issues.is_empty() => if ok { "passed".into() } else { "failed".into() },
        _ => counts(&issues),
    };
    ToolRun { key: p.key.into(), label: p.label.into(), command: p.command(), status: status.into(), code, ms: 0, summary, raw: super::cap(&both, 400 * 1024), issues }
}

/// Runs one tool (blocking; `cancel` stops it).
pub fn run_plan(p: &Plan, dir: &Path, cancel: &AtomicBool) -> ToolRun {
    if let Some((hint, _)) = &p.missing {
        return ToolRun { key: p.key.into(), label: p.label.into(), command: p.command(), status: "missing".into(), summary: format!("not installed: {hint}"), ..Default::default() };
    }
    let start = Instant::now();
    let args: Vec<&str> = p.args.iter().map(String::as_str).collect();
    let d = dir.to_string_lossy();
    let mut r = match run(&d, &p.program, &args, &[], Duration::from_secs(1800), Some(cancel)) {
        Ok(o) if o.cancelled => ToolRun { key: p.key.into(), label: p.label.into(), command: p.command(), status: "stopped".into(), summary: "stopped".into(), raw: super::cap(&o.both(), 400 * 1024), ..Default::default() },
        Ok(o) if o.timed_out => ToolRun { key: p.key.into(), label: p.label.into(), command: p.command(), status: "error".into(), summary: "timed out after 30 minutes".into(), raw: super::cap(&o.both(), 400 * 1024), ..Default::default() },
        Ok(o) => interpret(p, dir, o.code, &o.stdout, &o.stderr),
        Err(e) => ToolRun { key: p.key.into(), label: p.label.into(), command: p.command(), status: "error".into(), summary: e, ..Default::default() },
    };
    r.ms = start.elapsed().as_millis() as u64;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/p/app";

    #[test]
    fn clippy_json() {
        let t = r#"{"reason":"compiler-artifact","package_id":"x"}
{"reason":"compiler-message","package_id":"app 0.1.0","manifest_path":"/p/app/Cargo.toml","target":{"kind":["lib"]},"message":{"rendered":"warning: unneeded `return` statement","$message_type":"diagnostic","children":[],"code":{"code":"clippy::needless_return","explanation":null},"level":"warning","message":"unneeded `return` statement","spans":[{"byte_end":40,"byte_start":30,"column_end":13,"column_start":5,"file_name":"src/lib.rs","is_primary":true,"line_end":3,"line_start":3,"text":[]}]}}
{"reason":"compiler-message","package_id":"app 0.1.0","manifest_path":"/p/app/Cargo.toml","target":{"kind":["test"]},"message":{"rendered":"","code":{"code":"clippy::needless_return"},"level":"warning","message":"unneeded `return` statement","spans":[{"column_start":5,"file_name":"src/lib.rs","is_primary":true,"line_start":3}]}}
{"reason":"compiler-message","package_id":"app 0.1.0","manifest_path":"/p/app/crates/core/Cargo.toml","message":{"code":{"code":"E0308"},"level":"error","message":"mismatched types","spans":[{"column_start":9,"file_name":"src/main.rs","is_primary":false,"line_start":1},{"column_start":18,"file_name":"src/main.rs","is_primary":true,"line_start":2}]}}
{"reason":"compiler-message","message":{"code":null,"level":"error","message":"aborting due to 1 previous error","spans":[]}}
{"reason":"build-finished","success":false}"#;
        let v = parse_clippy(t, ROOT);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].col, v[0].severity), ("src/lib.rs", 3, 5, Sev::Warning));
        assert_eq!(v[0].code, "clippy::needless_return");
        assert_eq!((v[1].file.as_str(), v[1].line, v[1].severity), ("crates/core/src/main.rs", 2, Sev::Error));
    }

    #[test]
    fn cargo_test_output() {
        let t = "   Compiling app v0.1.0 (/p/app)\n    Finished test profile\n     Running unittests src/lib.rs\n\nrunning 3 tests\ntest tests::a ... ok\ntest tests::b ... FAILED\ntest tests::c ... ok\n\nfailures:\n\n---- tests::b stdout ----\n\nthread 'tests::b' panicked at src/lib.rs:12:9:\nassertion `left == right` failed\n  left: 1\n right: 2\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n\nfailures:\n    tests::b\n\ntest result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n     Running tests/it.rs\n\nrunning 1 test\ntest it_works ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n";
        let (v, pa, fa) = parse_cargo_test(t, ROOT);
        assert_eq!((pa, fa), (3, 1));
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].col), ("src/lib.rs", 12, 9));
        assert_eq!(v[0].message, "tests::b failed: assertion `left == right` failed");
        // an older panic message, and a compile error
        let old = "---- t stdout ----\nthread 't' panicked at 'boom', src/x.rs:4:5\n\nfailures:\n    t\n\nerror[E0425]: cannot find value `y` in this scope\n --> tests/it.rs:3:13\n  |\nerror: could not compile `app` (test \"it\") due to 1 previous error\n";
        let (v, _, _) = parse_cargo_test(old, ROOT);
        assert_eq!(v.len(), 2);
        assert!(v.iter().any(|i| i.file == "src/x.rs" && i.line == 4));
        assert!(v.iter().any(|i| i.code == "E0425" && i.file == "tests/it.rs" && i.line == 3));
    }

    #[test]
    fn eslint_and_tsc() {
        let e = r#"[{"filePath":"/p/app/src/a.js","messages":[{"ruleId":"no-unused-vars","severity":2,"message":"'x' is defined but never used.","line":1,"column":7},{"ruleId":"semi","severity":1,"message":"Missing semicolon.","line":2,"column":10}],"errorCount":1,"warningCount":1},{"filePath":"/p/app/src/b.js","messages":[]}]"#;
        let v = parse_eslint(e, ROOT);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].file.as_str(), v[0].severity, v[0].code.as_str()), ("src/a.js", Sev::Error, "no-unused-vars"));
        assert_eq!(v[1].severity, Sev::Warning);
        let t = "src/a.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.\nsrc/b.ts(10,1): error TS2345: Argument of type\n  'x' is not assignable.\n";
        let v = parse_tsc(t, ROOT);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].line, v[0].col, v[0].code.as_str()), (3, 7, "TS2322"));
        assert_eq!(v[1].message, "Argument of type 'x' is not assignable.");
    }

    #[test]
    fn ruff_mypy_pytest() {
        let r = r#"[{"cell":null,"code":"F401","end_location":{"column":10,"row":1},"filename":"/p/app/pkg/a.py","fix":{"applicability":"safe"},"location":{"column":8,"row":1},"message":"`os` imported but unused","noqa_row":1,"url":"https://docs.astral.sh/ruff/rules/unused-import"},{"code":null,"filename":"/p/app/b.py","location":{"column":1,"row":3},"message":"SyntaxError: Expected an expression"}]"#;
        let v = parse_ruff(r, ROOT);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].col, v[0].severity), ("pkg/a.py", 1, 8, Sev::Warning));
        assert_eq!(v[1].severity, Sev::Error);
        let m = "pkg/a.py:12:5: error: Incompatible types in assignment (expression has type \"str\", variable has type \"int\")  [assignment]\npkg/a.py:13: note: See https://mypy.rtfd.io\nSuccess: no issues found\n";
        let v = parse_mypy(m, ROOT);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].line, v[0].col, v[0].code.as_str()), (12, 5, "assignment"));
        assert!(v[0].message.ends_with("type \"int\")"));
        assert_eq!(v[1].severity, Sev::Info);
        let p = "..F.E\n=================================== FAILURES ===================================\n_________________________________ test_b _________________________________\n\n    def test_b():\n>       assert add(1, 1) == 3\nE       assert 2 == 3\n\ntests/test_math.py:9: AssertionError\n____________________________ TestX.test_c _____________________________\ntests/test_math.py:20: in test_c\n    helper()\ntests/helpers.py:4: in helper\n    raise ValueError('bad')\nE   ValueError: bad\n=========================== short test summary info ============================\nFAILED tests/test_math.py::test_b - assert 2 == 3\nFAILED tests/test_math.py::TestX::test_c - ValueError: bad\nERROR tests/test_io.py - ImportError: no module\n2 failed, 3 passed, 1 error in 0.12s\n";
        let (v, pa, fa) = parse_pytest(p, ROOT);
        assert_eq!((pa, fa), (3, 3));
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].file.as_str(), v[0].line), ("tests/test_math.py", 9));
        assert_eq!(v[0].message, "test_b failed: assert 2 == 3");
        assert_eq!((v[1].file.as_str(), v[1].line), ("tests/helpers.py", 4));
        assert_eq!((v[2].file.as_str(), v[2].line), ("tests/test_io.py", 0));
    }

    #[test]
    fn go_outputs() {
        let vet = "# example.com/app/pkg\nvet: ./pkg/a.go:7:2: fmt.Printf format %d has arg s of wrong type string\npkg/b.go:3:1: unreachable code\n";
        let v = parse_go_vet(vet, ROOT);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].col), ("pkg/a.go", 7, 2));
        let gl = r#"{"Issues":[{"FromLinter":"errcheck","Text":"Error return value is not checked","Severity":"","SourceLines":["x()"],"Pos":{"Filename":"main.go","Offset":10,"Line":5,"Column":3}}],"Report":{}}
0 issues."#;
        let v = parse_golangci(gl, ROOT);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].code.as_str(), v[0].severity), ("main.go", 5, "errcheck", Sev::Warning));
        let t = r#"{"Action":"run","Package":"example.com/app/pkg","Test":"TestAdd"}
{"Action":"output","Package":"example.com/app/pkg","Test":"TestAdd","Output":"=== RUN   TestAdd\n"}
{"Action":"output","Package":"example.com/app/pkg","Test":"TestAdd","Output":"    add_test.go:9: got 2, want 3\n"}
{"Action":"output","Package":"example.com/app/pkg","Test":"TestAdd","Output":"--- FAIL: TestAdd (0.00s)\n"}
{"Action":"fail","Package":"example.com/app/pkg","Test":"TestAdd","Elapsed":0}
{"Action":"pass","Package":"example.com/app/pkg","Test":"TestSub","Elapsed":0}
{"Action":"pass","Package":"example.com/app","Test":"TestMain2","Elapsed":0}
{"Action":"fail","Package":"example.com/app/pkg","Elapsed":0.01}"#;
        let (v, pa, fa) = parse_go_test(t, ROOT, "example.com/app");
        assert_eq!((pa, fa), (2, 1));
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].file.as_str(), v[0].line), ("pkg/add_test.go", 9));
        assert_eq!(v[0].message, "TestAdd failed: got 2, want 3");
    }

    #[test]
    fn phpstan_json() {
        let j = r#"{"totals":{"errors":0,"file_errors":2},"files":{"/p/app/src/A.php":{"errors":2,"messages":[{"message":"Undefined variable: $x","line":10,"ignorable":true,"identifier":"variable.undefined"},{"message":"Method A::f() should return int but returns string.","line":14,"ignorable":true}]}},"errors":["Config error"]}"#;
        let v = parse_phpstan(j, ROOT);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].code.as_str()), ("src/A.php", 10, "variable.undefined"));
    }

    #[test]
    fn interpreting_runs() {
        let p = Plan { key: "eslint", label: "eslint", kind: "lint", program: "/x/node_modules/.bin/eslint".into(), args: vec!["-f".into(), "json".into(), ".".into()], missing: None };
        assert_eq!(p.command(), "eslint -f json .");
        let r = interpret(&p, Path::new(ROOT), Some(1), r#"[{"filePath":"/p/app/a.js","messages":[{"ruleId":"x","severity":2,"message":"m","line":1,"column":1}]}]"#, "");
        assert_eq!((r.status.as_str(), r.summary.as_str()), ("failed", "1 error"));
        let r = interpret(&p, Path::new(ROOT), Some(0), "[]", "");
        assert_eq!((r.status.as_str(), r.summary.as_str()), ("passed", "no problems"));
        let r = interpret(&p, Path::new(ROOT), Some(2), "", "Oops! Something went wrong!\nNo config\n");
        assert_eq!((r.status.as_str(), r.summary.as_str()), ("failed", "No config"));
        let missing = Plan { missing: Some(("npm i -D eslint".into(), None)), ..p };
        let r = run_plan(&missing, Path::new("/tmp"), &AtomicBool::new(false));
        assert_eq!(r.status, "missing");
        let stored = serde_json::to_value(LintRun { folder: "/p".into(), at: 1, runs: vec![r.clone()] }).unwrap();
        let back: LintRun = serde_json::from_value(stored).unwrap();
        assert_eq!(back.runs[0], r);
    }

    #[test]
    fn detection() {
        let d = std::env::temp_dir().join(format!("nxq-lint-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&d);
        crate::os::fs::create_dir_all(d.join("tests")).unwrap();
        crate::os::fs::write(d.join("package.json"), r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"},"devDependencies":{"eslint":"^9"}}"#).unwrap();
        crate::os::fs::write(d.join("tsconfig.json"), "{}").unwrap();
        crate::os::fs::write(d.join("pyproject.toml"), "[tool.mypy]\nstrict = true\n").unwrap();
        crate::os::fs::write(d.join("go.mod"), "module example.com/x\n\ngo 1.22\n").unwrap();
        let keys: Vec<&str> = detect(&d).iter().map(|p| p.key).collect();
        for k in ["eslint", "tsc", "ruff", "mypy", "pytest", "go-vet", "go-test"] {
            assert!(keys.contains(&k), "{k} in {keys:?}");
        }
        assert!(!keys.contains(&"npm-test"));
        assert!(!keys.contains(&"clippy"));
        assert_eq!(go_module(&d), "example.com/x");
        crate::os::fs::remove_dir_all(&d).unwrap();
    }
}
