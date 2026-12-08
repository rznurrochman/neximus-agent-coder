//! Plugins: folders in <data>/plugins/<name>/ with a plugin.json, that add actions (to the command palette and the
//! agents' menus) and react to the agents' events. A command is any program line (sh, python, lua, node...), run in
//! the plugin's folder (or the agent's) with NEXIMUS_* variables; its output goes to a toast (or a terminal window
//! when "terminal": true).
//!
//! plugin.json:
//! {
//!   "name": "My tools",
//!   "actions": [
//!     { "label": "Lint", "command": "npm run lint", "scope": "agent", "terminal": true },
//!     { "label": "Backup notes", "command": "./backup.sh", "scope": "global" }
//!   ],
//!   "events": { "agent.waiting": "notify-send \"$NEXIMUS_AGENT_NAME waits\"", "agent.exited": "./on-exit.sh" }
//! }
//! Events: agent.started, agent.working, agent.waiting (your turn), agent.exited, agent.stopped.
use serde_json::Value;
use std::path::PathBuf;

pub struct Action {
    pub plugin: String,
    pub label: String,
    pub command: String,
    pub agent_scope: bool,
    pub terminal: bool,
    pub dir: PathBuf,
}

pub fn dir() -> PathBuf {
    crate::store::data_dir().join("plugins")
}

fn manifests() -> Vec<(PathBuf, Value)> {
    let mut out = Vec::new();
    for e in crate::os::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let m = e.path().join("plugin.json");
        if let Some(v) = crate::os::fs::read_to_string(&m).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            out.push((e.path(), v));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn actions() -> Vec<Action> {
    let mut out = Vec::new();
    for (path, v) in manifests() {
        let plugin = v["name"].as_str().map(String::from).unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        for a in v["actions"].as_array().into_iter().flatten() {
            if let (Some(label), Some(command)) = (a["label"].as_str(), a["command"].as_str()) {
                out.push(Action {
                    plugin: plugin.clone(),
                    label: label.to_string(),
                    command: command.to_string(),
                    agent_scope: a["scope"].as_str() == Some("agent"),
                    terminal: a["terminal"].as_bool().unwrap_or(false),
                    dir: path.clone(),
                });
            }
        }
    }
    out
}

impl Action {
    /// What names the action across runs (the order of the actions can change when plugins are added).
    pub fn key(&self) -> String {
        format!("{}/{}", self.plugin, self.label)
    }
}

fn env_of(agent: Option<&crate::agents::Agent>) -> Vec<(String, String)> {
    let mut env = vec![("NEXIMUS_DATA_DIR".into(), crate::store::data_dir().to_string_lossy().into_owned())];
    if let Some(a) = agent {
        env.push(("NEXIMUS_AGENT_ID".into(), a.id()));
        env.push(("NEXIMUS_AGENT_NAME".into(), a.name()));
        env.push(("NEXIMUS_AGENT_FOLDER".into(), a.folder()));
        env.push(("NEXIMUS_AGENT_TYPE".into(), a.kind()));
    }
    env
}

/// Runs a plugin action (UI thread): in a terminal window, or in the background with its output in a toast.
pub fn run(index: usize, agent_id: Option<&str>) {
    let Some(action) = actions().into_iter().nth(index) else { return };
    // for "Last used" in the plugins dialog (src/views/sort.rs)
    crate::views::sort::touch_setting(crate::views::plugins::SORT_KEY, &action.key());
    let agent = agent_id.and_then(|id| crate::app::with(|a| a.agent(id)));
    let cwd = agent.as_ref().map(|a| PathBuf::from(a.folder())).unwrap_or(action.dir.clone());
    let env = env_of(agent.as_ref());
    if action.terminal {
        crate::views::plugins::run_in_terminal(&action.label, &action.command, &cwd, env);
        return;
    }
    let label = action.label.clone();
    std::thread::spawn(move || {
        let out = crate::os::process::Command::new("sh").arg("-c").arg(&action.command).current_dir(&cwd).envs(env).output();
        let msg = match out {
            Ok(o) if o.status.success() => {
                let t = String::from_utf8_lossy(&o.stdout).trim().lines().last().unwrap_or("").to_string();
                format!("{label}: {}", if t.is_empty() { "done".into() } else { t })
            }
            Ok(o) => format!("{label} failed: {}", String::from_utf8_lossy(&o.stderr).trim().lines().last().unwrap_or("")),
            Err(e) => format!("{label}: {e}"),
        };
        crate::rt::post(move || crate::views::toast(&msg));
    });
}

/// Runs the plugins' commands for an event of an agent (in the background).
pub fn event(name: &str, agent_id: &str) {
    let agent = crate::app::with(|a| a.agent(agent_id));
    let list: Vec<(PathBuf, String)> = manifests().into_iter().filter_map(|(p, v)| v["events"][name].as_str().map(|c| (p, c.to_string()))).collect();
    if list.is_empty() {
        return;
    }
    let env = env_of(agent.as_ref());
    for (dir, command) in list {
        let env = env.clone();
        std::thread::spawn(move || {
            let _ = crate::os::process::Command::new("sh").arg("-c").arg(&command).current_dir(&dir).envs(env).output();
        });
    }
}
