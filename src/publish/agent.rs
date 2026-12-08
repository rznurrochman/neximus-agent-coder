//! "Publish with the agent" (Workspace cards): what the user answers before an agent writes a flow, the prompts that
//! ask an agent CLI to write, change or fix a flow, reading the flow out of an agent's answer, the flow linked to an
//! agent, the limit of automatic fixes and the "After a commit" trigger. No UI here: src/views/ws_publish.rs.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::io;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Automatic fixes in a row (a dry run or a run that fails again) before Neximus stops asking the agent.
pub const MAX_AUTO_FIX: u32 = 3;

/// How the files reach the server.
pub const METHODS: &[(&str, &str)] = &[
    ("auto", "Let the agent decide"),
    ("upload", "Upload files (rsync / tar + zstd)"),
    ("build", "Build locally, then upload"),
    ("compose", "Docker Compose on the server"),
    ("git", "git pull on the server"),
];

/// What starts the flow.
pub const TRIGGERS: &[(&str, &str)] = &[("manual", "Manual (Publish now)"), ("watch", "On file change"), ("schedule", "Schedule (cron)"), ("commit", "After a commit")];

/// What is restarted after the deploy.
pub const RESTARTS: &[(&str, &str)] = &[("none", "Nothing"), ("service", "A systemd service"), ("container", "A Docker container"), ("pm2", "A PM2 app")];

/// The answers of the dialog, kept per agent (setting "publishAgentAnswers") for the next time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Answers {
    /// "cli": typed into the agent's CLI; "background": one run of an agent CLI without a terminal
    pub mode: String,
    /// background: claude, codex or gemini
    pub cli: String,
    /// a saved SSH server (its id); empty: the agent leaves a placeholder
    pub server: String,
    pub target: String,
    pub method: String,
    pub trigger: String,
    pub cron: String,
    pub branch: String,
    pub restart: String,
    pub restart_name: String,
    pub health_url: String,
    pub notify: bool,
    pub rollback: bool,
}

impl Default for Answers {
    fn default() -> Self {
        Answers {
            mode: "cli".into(),
            cli: String::new(),
            server: String::new(),
            target: String::new(),
            method: "auto".into(),
            trigger: "manual".into(),
            cron: "0 2 * * *".into(),
            branch: String::new(),
            restart: "none".into(),
            restart_name: String::new(),
            health_url: String::new(),
            notify: true,
            rollback: true,
        }
    }
}

impl Answers {
    pub fn background(&self) -> bool {
        self.mode == "background"
    }
}

// ---------- git: the "After a commit" trigger ----------

/// The git folder of a project: `.git`, or the folder a `.git` file points at (a worktree).
pub fn git_dir(folder: &str) -> Option<PathBuf> {
    let dot = Path::new(folder).join(".git");
    if dot.nx_is_dir() {
        return Some(dot);
    }
    let text = crate::os::fs::read_to_string(&dot).ok()?;
    let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let p = Path::new(target);
    Some(if p.is_absolute() { p.to_path_buf() } else { Path::new(folder).join(p) })
}

/// Where the branches are (`refs/heads`): in the main repository for a worktree.
pub fn refs_dir(folder: &str) -> Option<PathBuf> {
    let dir = git_dir(folder)?;
    let common = crate::os::fs::read_to_string(dir.join("commondir")).ok().map(|c| {
        let p = PathBuf::from(c.trim());
        if p.is_absolute() {
            p
        } else {
            dir.join(p)
        }
    });
    Some(common.unwrap_or(dir).join("refs").join("heads"))
}

/// The branch checked out in the project ("" when it is not a git repository or HEAD is detached).
pub fn current_branch(folder: &str) -> String {
    git_dir(folder)
        .and_then(|d| crate::os::fs::read_to_string(d.join("HEAD")).ok())
        .and_then(|h| h.trim().strip_prefix("ref: refs/heads/").map(String::from))
        .unwrap_or_default()
}

/// The trigger node of the answers, as the agent must write it. "After a commit" is a File change trigger on the
/// branch's ref file (`.git/refs/heads/<branch>`): a commit rewrites it.
pub fn trigger_node(a: &Answers, folder: &str) -> Value {
    match a.trigger.as_str() {
        "watch" => json!({"id": "start", "type": "trigger.watch", "name": "On file change", "config": {
            "folder": folder,
            "exclude": format!("node_modules\n.git\ndist\nbuild\n{}\n{}", io::AGENT_FLOW_FILE, io::AGENT_GUIDE_FILE),
            "debounce": 5
        }}),
        "schedule" => json!({"id": "start", "type": "trigger.schedule", "name": "Schedule", "config": {"cron": if a.cron.trim().is_empty() { "0 2 * * *" } else { a.cron.trim() }}}),
        "commit" => {
            let branch = if a.branch.trim().is_empty() { current_branch(folder) } else { a.branch.trim().to_string() };
            let branch = if branch.is_empty() { "main".to_string() } else { branch };
            let refs = refs_dir(folder).unwrap_or_else(|| Path::new(folder).join(".git/refs/heads"));
            json!({"id": "start", "type": "trigger.watch", "name": "After a commit", "config": {
                "folder": refs.to_string_lossy(), "include": format!("/{branch}"), "exclude": "", "debounce": 3
            }})
        }
        _ => json!({"id": "start", "type": "trigger.manual", "name": "Publish now"}),
    }
}

// ---------- prompts ----------

fn server_name(id: &str, servers: &[Value]) -> Option<String> {
    servers.iter().find(|s| s["id"].as_str() == Some(id)).and_then(|s| s["name"].as_str()).map(String::from)
}

/// What the user wants, as a list for the agent.
pub fn wishes(a: &Answers, folder: &str, servers: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    match server_name(&a.server, servers) {
        Some(name) => out.push(format!("Server: the saved SSH server `{name}` (id `{}`): put \"server\": \"{name}\" in every node that needs a server.", a.server)),
        None => out.push("Server: none picked yet. Use \"server\": \"my-server\" as a placeholder; I pick the real one in Publish.".into()),
    }
    out.push(if a.target.trim().is_empty() {
        "Target folder on the server: not given; choose a sensible one (e.g. /var/www/<project>) and tell me which.".into()
    } else {
        format!("Target folder on the server: `{}`.", a.target.trim())
    });
    out.push(match a.method.as_str() {
        "upload" => "Deploy method: upload the files with a `deploy.upload` node (the project folder, or its build output when it is built already; strategy \"releases\", keep 5; \"skipSame\": true so rsync sends only the changes; leave out node_modules, .git, .env).".into(),
        "build" => "Deploy method: build on this machine with a `local.command` node (the project's own build, e.g. npm ci && npm run build), then upload the build output (e.g. dist/) with a `deploy.upload` node (strategy \"releases\", keep 5, \"skipSame\": true).".into(),
        "compose" => "Deploy method: Docker Compose on the server: upload the project with a `deploy.upload` node (strategy \"direct\" into the target folder: the compose project is named after its folder, so keep one folder), then a `deploy.docker` node with mode \"compose\", dir = the target folder and the project's compose file (build true, pull true).".into(),
        "git" => format!(
            "Deploy method: git pull on the server with a `deploy.git` node (via \"server\", repo = this project's remote: run `git remote get-url origin`; branch `{}`; strategy \"direct\" pulls in place, \"releases\" makes a new clone per release). Add an `ssh.command` after it for install / build steps the project needs on the server.",
            if a.branch.trim().is_empty() { current_branch(folder) } else { a.branch.trim().to_string() }
        ),
        _ => "Deploy method: choose what fits the project: upload files (`deploy.upload`), build here then upload (`local.command` + `deploy.upload`), Docker Compose on the server (`deploy.upload` + `deploy.docker` mode compose) or git pull on the server (`deploy.git`). Say why.".into(),
    });
    let trigger = trigger_node(a, folder);
    let what = TRIGGERS.iter().find(|(k, _)| *k == a.trigger).map(|(_, l)| *l).unwrap_or("Manual");
    let extra = match a.trigger.as_str() {
        "watch" => " Add the folders your build writes to its \"exclude\", or every build starts the flow again.",
        "commit" => " (a commit rewrites that ref file; the flow runs once the user switches it on)",
        _ => "",
    };
    out.push(format!("Trigger: {what}. Use exactly this trigger node:{extra}\n  {trigger}"));
    let name = a.restart_name.trim();
    match a.restart.as_str() {
        "service" => out.push(format!("After the deploy: restart the systemd service `{}` with an `ssh.command` node (`sudo -n systemctl restart {0}`, or `systemctl --user restart {0}` for a user service).", if name.is_empty() { "my-app" } else { name })),
        "container" => out.push(format!("After the deploy: restart the Docker container `{}` with an `ssh.command` node (`docker restart {0}`).", if name.is_empty() { "my-app" } else { name })),
        "pm2" => out.push(format!("After the deploy: reload the PM2 app `{}` with an `ssh.command` node (`pm2 reload {0}`, cwd {{{{release.path}}}} when releases are used).", if name.is_empty() { "my-app" } else { name })),
        _ => {}
    }
    if !a.health_url.trim().is_empty() {
        out.push(format!("Health check: an `http.check` node on `{}` that expects \"200-299\", after the deploy (and the restart).", a.health_url.trim()));
    }
    if a.notify {
        out.push("Notification: a `notify.desktop` node at the end of the success path (\"Published {{flow.name}}\"), and one on the error path (\"Publish failed\").".into());
    }
    if a.rollback {
        out.push("Rollback when it fails: wire the `error` port of the nodes after the upload (restart, health check) to a `deploy.rollback` node: mode \"previous\" with the releases strategy (it switches `current` back and deletes the failed release), else mode \"command\" with commands that bring the previous version back.".into());
    }
    out
}

fn rules(agent: &str) -> String {
    format!(
        "Rules: use only the node types and config keys of the guide; one flow named \"Publish {agent}\"; no passwords, tokens or keys in the file; do not deploy, and do not run the flow or any command that changes the server yourself."
    )
}

/// Asks the agent to write (or, with `current`, to change) the flow. `guide`: the whole guide for a background run
/// (it has no file to read); empty when typed into the CLI (NEXIMUS-PUBLISH.md is in its folder).
pub fn create_prompt(agent: &str, folder: &str, a: &Answers, servers: &[Value], current: Option<&str>, guide: &str) -> String {
    let file = io::AGENT_FLOW_FILE;
    let list = wishes(a, folder, servers).iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n");
    let task = if current.is_some() { "Change the Neximus Publish flow below (it deploys this project) to match what I want" } else { "Write a Neximus Publish flow that deploys (publishes) this project" };
    let look = "Look at the project first (build scripts, Dockerfile or compose file, deploy notes) to pick the commands.";
    if a.background() {
        let cur = current.map(|c| format!("\n\nThe flow as it is now:\n```json\n{c}\n```")).unwrap_or_default();
        format!(
            "{task}. You run in the project folder ({folder}). {look}\n\nWhat I want:\n{list}\n\n{}\n\nAnswer with the whole flow file (format \"{}\") in one ```json block. Do not write or change any file; you may read the project's files.{cur}\n\nThe format of the file and every node type:\n\n{guide}",
            rules(agent),
            io::FORMAT
        )
    } else {
        let cur = if current.is_some() { format!(" The flow as it is now is in `{file}`.") } else { String::new() };
        format!(
            "{task}.{cur} Read `{}` in this folder first: it lists the file format, every node type and its config keys. {look}\n\nWhat I want:\n{list}\n\n{}\n\nWrite the whole flow file as `{file}` in this folder ({folder}), only JSON. Neximus watches that file: once it is written and valid it shows me a preview and a dry run. If something important is missing, ask me here before writing it.",
            io::AGENT_GUIDE_FILE,
            rules(agent)
        )
    }
}

/// Asks the agent to fix a flow that failed (a dry run or a run): what failed, its output, the attempt.
pub fn fix_prompt(name: &str, flow_json: &str, why: &str, dry: bool, attempt: u32, background: bool, guide: &str) -> String {
    let when = if dry { "in a dry run (Neximus checked every node and changed nothing)" } else { "when it ran" };
    let head = format!("The Neximus Publish flow \"{name}\" failed {when}. Automatic fix {attempt} of {MAX_AUTO_FIX}.\n\n{}\n", why.trim_end());
    let advice = "Fix the flow. If the flow is right and the server or the project must change instead (a missing program, a folder, a permission), keep the flow as it is and tell me what to change.";
    if background {
        format!(
            "{head}\n{advice} You run in the project folder; you may read its files.\n\nThe flow:\n```json\n{flow_json}\n```\n\nAnswer with the whole corrected flow file (format \"{}\") in one ```json block. Do not write or change any file.\n\nThe format of the file and every node type:\n\n{guide}",
            io::FORMAT
        )
    } else {
        format!("{head}\n{advice} The flow is in `{f}` (the format: `{}`). Write the whole corrected flow to `{f}` again; Neximus picks it up and tests it.", io::AGENT_GUIDE_FILE, f = io::AGENT_FLOW_FILE)
    }
}

// ---------- the answer of a background run ----------

fn ansi() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap())
}

fn looks_like_flows(v: &Value) -> bool {
    v["flows"].is_array() || v["nodes"].is_array() || v.as_array().is_some_and(|a| a.first().is_some_and(|f| f["nodes"].is_array()))
}

/// The outermost {...} and [...] of a text (strings and escapes respected), in order.
fn balanced(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut start, mut in_str, mut esc) = (0usize, 0usize, false, false);
    for (i, &c) in bytes.iter().enumerate() {
        if in_str {
            match c {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' if depth > 0 => in_str = true,
            b'{' | b'[' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            b'}' | b']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push(&text[start..=i]);
                }
            }
            _ => {}
        }
    }
    out
}

/// The flow file in an agent's answer: a ```json block (or any fenced block), else the first JSON object or list
/// that holds flows. Pretty-printed.
pub fn extract_flow_json(answer: &str) -> Result<String, String> {
    let text = ansi().replace_all(answer, "").replace("\r\n", "\n");
    let mut fenced: Vec<(bool, String)> = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if let Some(lang) = l.trim_start().strip_prefix("```") {
            let json = lang.trim().eq_ignore_ascii_case("json");
            let body: Vec<&str> = lines.by_ref().take_while(|b| !b.trim_start().starts_with("```")).collect();
            fenced.push((json, body.join("\n")));
        }
    }
    fenced.sort_by_key(|(json, _)| !json);
    let candidates = fenced.iter().map(|(_, b)| b.as_str()).chain(balanced(&text));
    for c in candidates {
        if let Ok(v) = serde_json::from_str::<Value>(c.trim()) {
            if looks_like_flows(&v) {
                return Ok(serde_json::to_string_pretty(&v).unwrap_or_else(|_| c.trim().to_string()));
            }
        }
    }
    let shown: String = text.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
    Err(format!("The agent's answer holds no flow file (a JSON object with \"flows\" or \"nodes\"). It ended with: {shown}"))
}

// ---------- runs ----------

fn tail(text: &str, lines: usize, chars: usize) -> String {
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let t = all[all.len().saturating_sub(lines)..].join("\n");
    if t.chars().count() > chars {
        format!("...{}", t.chars().rev().take(chars).collect::<Vec<_>>().into_iter().rev().collect::<String>())
    } else {
        t
    }
}

/// What failed in a run, for the agent: each failed node, its type, its error and the end of its output.
pub fn failure_summary(run: &Value) -> String {
    let empty = vec![];
    let nodes = run["snapshot"]["nodes"].as_array().unwrap_or(&empty);
    let mut out: Vec<String> = Vec::new();
    for n in nodes {
        let id = n["id"].as_str().unwrap_or("");
        let st = &run["nodes"][id];
        if st["state"] != "failed" {
            continue;
        }
        let log = tail(st["log"].as_str().unwrap_or(""), 30, 3000);
        out.push(format!(
            "Failed node \"{}\" ({}): {}\nIts output (last lines):\n{}",
            n["name"].as_str().unwrap_or(""),
            n["type"].as_str().unwrap_or(""),
            st["error"].as_str().unwrap_or("failed"),
            if log.is_empty() { "(none)".into() } else { log }
        ));
    }
    if out.is_empty() {
        if let Some(e) = run["error"].as_str() {
            out.push(format!("Error: {e}"));
        }
    }
    out.join("\n\n")
}

/// Each node of a (dry) run in the order it ran: (name, state, what it said).
pub fn run_lines(run: &Value) -> Vec<(String, String, String)> {
    let empty = vec![];
    let mut nodes: Vec<&Value> = run["snapshot"]["nodes"].as_array().unwrap_or(&empty).iter().collect();
    let started = |n: &&Value| run["nodes"][n["id"].as_str().unwrap_or("")]["startedAt"].as_i64().unwrap_or(i64::MAX);
    nodes.sort_by_key(started);
    nodes
        .iter()
        .map(|n| {
            let st = &run["nodes"][n["id"].as_str().unwrap_or("")];
            let state = st["state"].as_str().unwrap_or("idle").to_string();
            let note = match st["error"].as_str() {
                Some(e) => e.to_string(),
                None => st["log"].as_str().unwrap_or("").lines().map(|l| l.trim_start_matches("✓ ").trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" "),
            };
            (n["name"].as_str().unwrap_or("").to_string(), state, note)
        })
        .collect()
}

/// Automatic fixes in a row, per agent (its flow): reset when a run or a dry run succeeds, or the user asks again.
#[derive(Default, Debug)]
pub struct Attempts(HashMap<String, u32>);

impl Attempts {
    /// The number of the next automatic fix, None once MAX_AUTO_FIX were made in a row.
    pub fn next(&mut self, key: &str) -> Option<u32> {
        let n = self.0.entry(key.to_string()).or_insert(0);
        if *n >= MAX_AUTO_FIX {
            return None;
        }
        *n += 1;
        Some(*n)
    }
    pub fn count(&self, key: &str) -> u32 {
        self.0.get(key).copied().unwrap_or(0)
    }
    pub fn reset(&mut self, key: &str) {
        self.0.remove(key);
    }
}

// ---------- the flow of an agent ----------

/// The flow linked to an agent (the newest when there are several).
pub fn linked_flow(flows: &[Value], agent_id: &str) -> Option<Value> {
    flows.iter().filter(|f| f["agentId"].as_str() == Some(agent_id)).max_by(|a, b| a["updatedAt"].as_str().unwrap_or("").cmp(b["updatedAt"].as_str().unwrap_or(""))).cloned()
}

/// Does the agent fix this flow when it fails? (on unless switched off)
pub fn auto_fix_on(flow: &Value) -> bool {
    flow["autoFix"].as_bool().unwrap_or(true)
}

/// A flow of the preview made ready to save: inactive, linked to the agent; `replace`: the linked flow it updates
/// (its id and creation time are kept).
pub fn prepare_save(imported: &Value, agent_id: &str, auto_fix: bool, replace: Option<&Value>) -> Value {
    let mut f = imported.clone();
    f["active"] = json!(false);
    f["agentId"] = json!(agent_id);
    f["autoFix"] = json!(auto_fix);
    if let Some(r) = replace {
        f["id"] = r["id"].clone();
        f["createdAt"] = r["createdAt"].clone();
    }
    f
}

/// Was the flow file written after the request (milliseconds)?
pub fn fresh(mtime_ms: i64, requested_ms: i64) -> bool {
    mtime_ms > requested_ms
}

/// "3 min ago" (from milliseconds).
pub fn ago(ms: i64, now: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let s = (now - ms).max(0) / 1000;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86_400),
    }
}

/// The publish state of an agent's card: (state for the colour: running, success, failed, cancelled, idle; text).
pub fn card_state(last: Option<&Value>, running: bool, now: i64) -> (&'static str, String) {
    if running {
        return ("running", "publishing…".into());
    }
    let Some(r) = last else { return ("idle", "never published".into()) };
    let when = ago(r["endedAt"].as_i64().or(r["startedAt"].as_i64()).unwrap_or(0), now);
    match r["state"].as_str().unwrap_or("") {
        "success" => ("success", format!("published · {when}")),
        "failed" => ("failed", format!("failed · {when}")),
        "cancelled" => ("cancelled", format!("cancelled · {when}")),
        other => ("idle", format!("{other} · {when}")),
    }
}

/// The agent CLI of a background run: the agent's own when it is installed, else the first installed one.
pub fn background_cli(kind: &str, installed: &[String], saved: &str) -> Option<String> {
    [saved, kind].iter().find(|k| !k.is_empty() && installed.iter().any(|i| i == *k)).map(|k| k.to_string()).or_else(|| installed.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn servers() -> Vec<Value> {
        vec![json!({"id": "s1", "name": "Prod", "host": "1.2.3.4", "protocol": "ssh"})]
    }

    #[test]
    fn publish_agent_prompts() {
        let mut a = Answers { server: "s1".into(), target: "/var/www/app".into(), method: "build".into(), restart: "service".into(), restart_name: "web".into(), health_url: "https://x.dev/health".into(), ..Default::default() };
        let p = create_prompt("Coder", "/p", &a, &servers(), None, "");
        assert!(p.contains("NEXIMUS-PUBLISH.md") && p.contains("neximus-flows.json") && p.contains("(/p)"));
        assert!(p.contains("\"server\": \"Prod\"") && p.contains("id `s1`") && p.contains("`/var/www/app`"));
        assert!(p.contains("`local.command`") && p.contains("`deploy.upload`"));
        assert!(p.contains("systemctl restart web") && p.contains("https://x.dev/health") && p.contains("\"200-299\""));
        assert!(p.contains("`notify.desktop`") && p.contains("`deploy.rollback`"));
        assert!(p.contains("\"type\":\"trigger.manual\""));
        assert!(p.contains("Publish Coder"));
        // background: print, no file, the guide inline; a flow to change
        a.mode = "background".into();
        a.notify = false;
        a.rollback = false;
        a.server = String::new();
        let p = create_prompt("Coder", "/p", &a, &servers(), Some("{\"flows\":[]}"), "GUIDE-TEXT");
        assert!(p.contains("```json block") && p.contains("Do not write") && p.ends_with("GUIDE-TEXT"));
        assert!(p.contains("my-server") && p.contains("{\"flows\":[]}") && p.starts_with("Change"));
        assert!(!p.contains("notify.desktop") && !p.contains("deploy.rollback"));
        // fixes
        let f = fix_prompt("Publish Coder", "{}", "Failed node \"Upload\"", true, 2, false, "");
        assert!(f.contains("dry run") && f.contains("2 of 3") && f.contains("neximus-flows.json") && f.contains("\"Upload\""));
        let f = fix_prompt("P", "{\"x\":1}", "boom", false, 1, true, "G");
        assert!(f.contains("when it ran") && f.contains("{\"x\":1}") && f.ends_with("G"));
    }

    #[test]
    fn publish_agent_triggers() {
        let dir = std::env::temp_dir().join(format!("nx-pubagent-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
        crate::os::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/develop\n").unwrap();
        let folder = dir.to_string_lossy().to_string();
        assert_eq!(current_branch(&folder), "develop");
        let mut a = Answers { trigger: "commit".into(), ..Default::default() };
        let t = trigger_node(&a, &folder);
        assert_eq!(t["type"], "trigger.watch");
        assert_eq!(t["config"]["include"], "/develop");
        assert!(t["config"]["folder"].as_str().unwrap().ends_with(".git/refs/heads"));
        // the include pattern matches the branch's ref file only
        let m = super::super::nodes::glob_matcher(t["config"]["include"].as_str().unwrap()).unwrap();
        assert!(m.is_match("develop") && !m.is_match("feature/develop"));
        // a worktree: .git is a file, the refs are in the main repository
        let wt = dir.join("wt");
        crate::os::fs::create_dir_all(dir.join(".git/worktrees/wt")).unwrap();
        crate::os::fs::write(dir.join(".git/worktrees/wt/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        crate::os::fs::write(dir.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
        crate::os::fs::create_dir_all(&wt).unwrap();
        crate::os::fs::write(wt.join(".git"), format!("gitdir: {}\n", dir.join(".git/worktrees/wt").display())).unwrap();
        let wf = wt.to_string_lossy().to_string();
        assert_eq!(current_branch(&wf), "feature/x");
        assert_eq!(refs_dir(&wf).unwrap().canonicalize().unwrap(), dir.join(".git/refs/heads").canonicalize().unwrap());
        a.trigger = "schedule".into();
        a.cron = " ".into();
        assert_eq!(trigger_node(&a, &folder)["config"]["cron"], "0 2 * * *");
        a.trigger = "watch".into();
        assert_eq!(trigger_node(&a, &folder)["config"]["folder"], folder.as_str());
        a.trigger = "manual".into();
        assert_eq!(trigger_node(&a, &folder)["type"], "trigger.manual");
        // every trigger node imports
        for k in ["manual", "watch", "schedule", "commit"] {
            a.trigger = k.into();
            let file = json!({"format": io::FORMAT, "version": 1, "flows": [{"name": "T", "nodes": [trigger_node(&a, &folder)], "edges": []}]});
            assert!(io::parse_import(&file.to_string(), &servers()).is_ok(), "{k}");
        }
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_agent_extract() {
        let flow = r#"{"format":"neximus.flows","version":1,"flows":[{"name":"P","nodes":[{"type":"trigger.manual"}],"edges":[]}]}"#;
        let answer = format!("Here is the flow:\n\n```json\n{flow}\n```\n\nFill in the server.");
        assert!(extract_flow_json(&answer).unwrap().contains("\"flows\""));
        // no fence, colour codes, a JSON example first that is not a flow
        let answer = format!("\x1b[1mDone.\x1b[0m Config {{\"a\": 1}} then {flow} and \"}}\" end");
        let got: Value = serde_json::from_str(&extract_flow_json(&answer).unwrap()).unwrap();
        assert_eq!(got["flows"][0]["name"], "P");
        // a fence without a language, one flow only
        let one = "```\n{\"name\":\"x\",\"nodes\":[],\"edges\":[]}\n```";
        assert!(extract_flow_json(one).unwrap().contains("\"nodes\""));
        // braces inside strings do not cut the object
        let tricky = r#"text {"name":"a { b","nodes":[{"type":"ssh.command","config":{"script":"echo \"}\""}}]} tail"#;
        assert!(extract_flow_json(tricky).unwrap().contains("echo"));
        assert!(extract_flow_json("I could not write it.").unwrap_err().contains("no flow file"));
    }

    #[test]
    fn publish_agent_runs_and_limits() {
        let run = json!({"state": "failed", "error": "Upload: boom",
            "snapshot": {"nodes": [{"id": "t", "name": "Go", "type": "trigger.manual"}, {"id": "u", "name": "Upload", "type": "deploy.upload"}, {"id": "c", "name": "Check", "type": "http.check"}]},
            "nodes": {"t": {"state": "success", "log": "✓ Starts\n", "startedAt": 1}, "u": {"state": "failed", "error": "boom", "log": "line1\n\nline2\n✗ boom\n", "startedAt": 2}, "c": {"state": "skipped", "log": "Skipped (dry run). x\n", "startedAt": 3}}});
        let s = failure_summary(&run);
        assert!(s.contains("\"Upload\" (deploy.upload): boom") && s.contains("line2") && !s.contains("Check"));
        let lines = run_lines(&run);
        assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Go", "Upload", "Check"]);
        assert_eq!(lines[0].2, "Starts");
        assert_eq!(lines[1], ("Upload".to_string(), "failed".to_string(), "boom".to_string()));
        assert_eq!(failure_summary(&json!({"error": "x", "snapshot": {"nodes": []}, "nodes": {}})), "Error: x");
        let mut at = Attempts::default();
        assert_eq!((at.next("a"), at.next("a"), at.next("a"), at.next("a")), (Some(1), Some(2), Some(3), None));
        assert_eq!((at.count("a"), at.next("b")), (3, Some(1)));
        at.reset("a");
        assert_eq!(at.next("a"), Some(1));
        assert!(fresh(2000, 1000) && !fresh(1000, 1000));
        assert_eq!(background_cli("claude", &["codex".into(), "claude".into()], ""), Some("claude".into()));
        assert_eq!(background_cli("terminal", &["gemini".into()], ""), Some("gemini".into()));
        assert_eq!(background_cli("claude", &["codex".into(), "claude".into()], "codex"), Some("codex".into()));
        assert_eq!(background_cli("claude", &[], ""), None);
    }

    #[test]
    fn publish_agent_linkage() {
        let flows = vec![
            json!({"id": "f1", "agentId": "a", "updatedAt": "2026-11-01T00:00:00.000Z"}),
            json!({"id": "f2", "agentId": "a", "updatedAt": "2026-11-02T00:00:00.000Z", "autoFix": false}),
            json!({"id": "f3", "agentId": "b", "updatedAt": "2026-11-03T00:00:00.000Z"}),
            json!({"id": "f4"}),
        ];
        let f = linked_flow(&flows, "a").unwrap();
        assert_eq!(f["id"], "f2");
        assert!(!auto_fix_on(&f) && auto_fix_on(&flows[0]));
        assert!(linked_flow(&flows, "z").is_none());
        let imported = json!({"name": "P", "active": true, "nodes": [], "edges": []});
        let saved = prepare_save(&imported, "a", true, None);
        assert_eq!((saved["active"].as_bool(), saved["agentId"].as_str(), saved["autoFix"].as_bool()), (Some(false), Some("a"), Some(true)));
        assert!(saved.get("id").is_none());
        let replaced = prepare_save(&imported, "a", false, Some(&json!({"id": "f2", "createdAt": "c"})));
        assert_eq!((replaced["id"].as_str(), replaced["createdAt"].as_str()), (Some("f2"), Some("c")));
        // saved through the flow normalizer, the link stays
        let n = super::super::flow::normalize_flow(&saved, None);
        assert_eq!((n["agentId"].as_str(), n["active"].as_bool()), (Some("a"), Some(false)));
        let now = 10_000_000;
        assert_eq!(card_state(None, false, now).0, "idle");
        assert_eq!(card_state(None, true, now).0, "running");
        let (st, label) = card_state(Some(&json!({"state": "failed", "endedAt": now - 180_000})), false, now);
        assert_eq!((st, label.as_str()), ("failed", "failed · 3 min ago"));
        assert_eq!(card_state(Some(&json!({"state": "success", "endedAt": now - 1000})), false, now).1, "published · just now");
    }
}
