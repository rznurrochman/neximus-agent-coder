//! Agents: a folder with an AI coding CLI (Claude Code, Codex, Gemini, agy, OpenCode, a shell or a custom command),
//! started in a login shell in a pseudo-terminal. The same rules as legacy/server/agents.js.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::store::{home, Store};
use crate::term::{Launch, Session};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

pub struct AgentType {
    pub key: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    pub color: &'static str,
    pub resume: &'static str,
}

pub const TYPES: &[AgentType] = &[
    AgentType { key: "claude", label: "Claude Code", command: "claude", color: "#d97757", resume: "--continue" },
    AgentType { key: "agy", label: "agy", command: "agy", color: "#4285f4", resume: "--continue" },
    AgentType { key: "gemini", label: "Gemini CLI", command: "gemini", color: "#a78bfa", resume: "--resume latest" },
    AgentType { key: "codex", label: "Codex CLI", command: "codex", color: "#10b981", resume: "resume --last" },
    AgentType { key: "opencode", label: "OpenCode", command: "opencode", color: "#22d3ee", resume: "--continue" },
    AgentType { key: "none", label: "No CLI (choose when starting)", command: "", color: "#94a3b8", resume: "" },
    AgentType { key: "terminal", label: "Terminal (shell only)", command: "", color: "#64748b", resume: "" },
    AgentType { key: "custom", label: "Custom command", command: "", color: "#94a3b8", resume: "" },
];

/// The types an agent of type `none` can be started as.
pub const START_TYPES: &[&str] = &["claude", "codex", "gemini", "agy", "opencode", "terminal"];

pub fn agent_type(key: &str) -> Option<&'static AgentType> {
    TYPES.iter().find(|t| t.key == key)
}

pub struct Shell {
    pub key: &'static str,
    pub label: &'static str,
    pub exe: &'static str,
}

#[cfg(not(windows))]
pub const SHELLS: &[Shell] = &[
    Shell { key: "bash", label: "Bash", exe: "bash" },
    Shell { key: "zsh", label: "Zsh", exe: "zsh" },
    Shell { key: "fish", label: "fish", exe: "fish" },
    Shell { key: "sh", label: "sh", exe: "sh" },
    Shell { key: "pwsh", label: "PowerShell 7 (pwsh)", exe: "pwsh" },
];

/// Windows: its own shells first (Windows PowerShell is always there), then Git Bash's bash when it is installed.
#[cfg(windows)]
pub const SHELLS: &[Shell] = &[
    Shell { key: "powershell", label: "Windows PowerShell", exe: "powershell" },
    Shell { key: "pwsh", label: "PowerShell 7 (pwsh)", exe: "pwsh" },
    Shell { key: "cmd", label: "Command Prompt (cmd)", exe: "cmd" },
    Shell { key: "bash", label: "Bash (Git Bash)", exe: "bash" },
];

/// The shell of Settings when none was chosen: bash; Windows PowerShell on Windows.
pub const DEFAULT_SHELL: &str = if cfg!(windows) { "powershell" } else { "bash" };

#[cfg(not(windows))]
pub fn which(name: &str) -> Option<String> {
    if name.contains('/') {
        return Path::new(name).nx_exists().then(|| name.to_string());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let extra = [home().join(".local/bin"), home().join(".cargo/bin"), home().join(".bun/bin"), home().join(".npm-global/bin")];
    let candidates: Vec<std::path::PathBuf> = path.split(':').filter(|d| !d.is_empty()).map(std::path::PathBuf::from).chain(extra).map(|d| d.join(name)).collect();
    crate::os::first_file(&candidates, true).map(|p| p.to_string_lossy().into_owned())
}

/// A program along PATH (";"-separated) with the extensions of PATHEXT (.COM, .EXE, .BAT, .CMD...), as cmd finds it.
#[cfg(windows)]
pub fn which(name: &str) -> Option<String> {
    if name.contains('/') || name.contains('\\') {
        return Path::new(name).nx_exists().then(|| name.to_string());
    }
    let exts: Vec<String> = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').filter(|e| !e.is_empty()).map(|e| e.to_ascii_lowercase()).collect();
    let has_ext = Path::new(name).extension().is_some_and(|e| exts.contains(&format!(".{}", e.to_string_lossy().to_ascii_lowercase())));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extra = [home().join(".cargo\\bin"), home().join(".bun\\bin"), home().join("AppData\\Roaming\\npm")];
    let candidates: Vec<std::path::PathBuf> = std::env::split_paths(&path)
        .filter(|d| !d.as_os_str().is_empty())
        .chain(extra)
        .flat_map(|d| {
            let plain = has_ext.then(|| d.join(name));
            plain.into_iter().chain(exts.iter().map(move |e| d.join(format!("{name}{e}"))))
        })
        .collect();
    crate::os::first_file(&candidates, false).map(|p| p.to_string_lossy().into_owned())
}

/// An agent as saved (the JSON of the Electron app, kept whole so nothing it holds is lost when saved again).
#[derive(Clone, Debug)]
pub struct Agent(pub Value);

impl Agent {
    fn s(&self, key: &str) -> String {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
    }
    pub fn id(&self) -> String {
        self.s("id")
    }
    pub fn name(&self) -> String {
        self.s("name")
    }
    pub fn folder(&self) -> String {
        self.s("folder")
    }
    pub fn kind(&self) -> String {
        self.s("type")
    }
    pub fn command(&self) -> String {
        self.s("command")
    }
    pub fn args(&self) -> String {
        self.s("args")
    }
    pub fn shell(&self) -> String {
        self.s("shell")
    }
    pub fn run_as(&self) -> String {
        self.s("runAs")
    }
    pub fn resume(&self) -> bool {
        self.0.get("resume").and_then(Value::as_bool).unwrap_or(true)
    }
    pub fn auto_start(&self) -> bool {
        self.0.get("autoStart").and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn type_label(&self) -> &'static str {
        agent_type(&self.kind()).map(|t| t.label).unwrap_or("Custom command")
    }
    /// The colour of the agent: its look's accent, its shirt, or its type's.
    pub fn color(&self) -> String {
        let look = self.0.get("look");
        look.and_then(|l| l.get("accent")).and_then(Value::as_str)
            .or_else(|| look.and_then(|l| l.get("shirt")).and_then(Value::as_str))
            .map(String::from)
            .unwrap_or_else(|| agent_type(&self.kind()).map(|t| t.color).unwrap_or("#94a3b8").to_string())
    }
}

fn has_claude_session(folder: &str) -> bool {
    let key: String = folder.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    crate::os::fs::read_dir(home().join(".claude/projects").join(key))
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".jsonl")))
        .unwrap_or(false)
}

fn has_opencode_session(folder: &str) -> bool {
    let db = home().join(".local/share/opencode/opencode.db");
    let Ok(conn) = crate::os::db::Db::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return false };
    conn.query_row("SELECT 1 FROM session WHERE directory = ?1 LIMIT 1", &[&folder], |_| Ok(())).is_ok()
}

/// The command line of the agent's CLI: its command, the resume flag when there is a chat to resume, its arguments.
pub fn build_command(agent: &Agent, kind: &str, force_resume: bool) -> String {
    let t = agent_type(kind);
    let base = if agent.command().is_empty() { t.map(|t| t.command).unwrap_or("").to_string() } else { agent.command() };
    let can_resume = match kind {
        "claude" => has_claude_session(&agent.folder()),
        "opencode" => agent.run_as().is_empty() && has_opencode_session(&agent.folder()),
        _ => true,
    };
    let resume = t.map(|t| t.resume).unwrap_or("");
    let resume = if (agent.resume() || force_resume) && !resume.is_empty() && can_resume { resume } else { "" };
    [base.as_str(), resume, agent.args().as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ").trim().to_string()
}

fn shq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// Coloured segments, as the banner of the Electron app (Powerline arrows).
fn powerline(segments: &[(&str, String)]) -> String {
    let rgb = |hex: &str| {
        let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
        ((v >> 16) & 255, (v >> 8) & 255, v & 255)
    };
    let mut out = String::new();
    for (i, (color, text)) in segments.iter().enumerate() {
        let (r, g, b) = rgb(color);
        out += &format!("\x1b[48;2;{r};{g};{b}m\x1b[38;2;255;255;255m{text}");
        let next = segments.get(i + 1).map(|s| rgb(s.0));
        match next {
            Some((nr, ng, nb)) => out += &format!("\x1b[48;2;{nr};{ng};{nb}m\x1b[38;2;{r};{g};{b}m\u{e0b0}"),
            None => out += &format!("\x1b[49m\x1b[38;2;{r};{g};{b}m\u{e0b0}\x1b[0m"),
        }
    }
    out
}

pub struct Manager {
    pub sessions: HashMap<String, Arc<Session>>,
    /// the CLI an agent of type `none` was started with
    pub started_as: HashMap<String, String>,
}

impl Manager {
    pub fn new() -> Manager {
        Manager { sessions: HashMap::new(), started_as: HashMap::new() }
    }

    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.get(id).cloned()
    }

    pub fn is_live(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.is_live())
    }

    /// Starts the agent's CLI in its shell. `as_kind`: the CLI for an agent of type `none`.
    pub fn start(&mut self, store: &Store, agent: &Agent, as_kind: Option<&str>, force_resume: bool) -> Result<Arc<Session>, String> {
        let id = agent.id();
        if let Some(s) = self.session(&id).filter(|s| s.is_live()) {
            return Ok(s);
        }
        let mut kind = agent.kind();
        if kind == "none" {
            let k = as_kind.filter(|k| START_TYPES.contains(k)).ok_or("Choose which CLI to start this agent with.")?;
            kind = k.to_string();
            self.started_as.insert(id.clone(), kind.clone());
        }
        let folder = agent.folder();
        if !Path::new(&folder).nx_is_dir() {
            return Err(format!("Folder does not exist: {folder}"));
        }
        let settings_shell = store.setting("defaultShell").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| DEFAULT_SHELL.into());
        let key = if SHELLS.iter().any(|s| s.key == agent.shell()) { agent.shell() } else { settings_shell };
        let shell = SHELLS.iter().find(|s| s.key == key).unwrap_or(&SHELLS[0]);
        let exe = which(shell.exe).ok_or(format!("{} was not found on this machine. Choose another shell in Settings or on the agent.", shell.label))?;
        let command = build_command(agent, &kind, force_resume);
        // the account the CLI runs with (Accounts): its profile folder through env and a prefix
        let login = if command.is_empty() || kind == "custom" || !agent.run_as().is_empty() {
            None
        } else {
            crate::views::settings::local::accounts::agent_login(store, &agent.0, &kind)
        };
        let run_line = match &login { Some(l) => format!("{}{command}", l.prefix), None => command.clone() };
        let color = agent.color();
        let style = store.setting("promptStyle").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "neximus".into());

        let mut env: Vec<(String, String)> = vec![
            ("NEXIMUS_AGENT_ID".into(), id.clone()),
            ("NEXIMUS_AGENT_NAME".into(), agent.name()),
            ("NEXIMUS_AGENT_COLOR".into(), color.clone()),
        ];
        if let Some(l) = &login {
            env.extend(l.env.iter().cloned());
        }
        // git in the agent's terminal trusts the agents' folders, as Neximus does (see git_trust_env)
        env.extend(git_trust_env());
        // build sizes for this machine now (Monitor > Guard), before the project's own variables
        env.extend(crate::guard::agent_env(store));
        // the project's encrypted .env vault (Tools > .env)
        env.extend(crate::views::tools::tools_core::agent_env(store, &folder));
        // nx-vault: the agent asks the Vault for a value, the user allows it (not for an agent run as another
        // user: it cannot reach this user's socket)
        if agent.run_as().is_empty() {
            env.extend(crate::vault::access::agent_env(&id));
        }
        let rcfile = crate::ui_dir().join("../shell/neximus-prompt.sh");
        let rcfile = if rcfile.nx_exists() { rcfile } else { std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shell/neximus-prompt.sh") };
        let use_rc = shell.key == "bash" && (style == "neximus" || style == "ohmyposh");
        if use_rc {
            env.push(("NEXIMUS_PROMPT".into(), style.clone()));
            if style == "ohmyposh" {
                let cfg = store.setting("ohMyPoshConfig").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                env.push(("NEXIMUS_OMP_CONFIG".into(), cfg));
            }
        }
        // a login + interactive shell, so ~/.profile and ~/.bashrc (PATH, nvm, aliases) apply; the shell stays open
        // after the CLI exits
        let line = if run_line.is_empty() { String::new() } else { format!("{run_line}\n") };
        let args: Vec<String> = match shell.key {
            "bash" => vec!["-l".into(), "-i".into(), "-c".into(), format!("{line}exec bash{} -i", if use_rc { format!(" --rcfile {}", shq(&rcfile.to_string_lossy())) } else { String::new() })],
            "zsh" => if command.is_empty() { vec!["-l".into(), "-i".into()] } else { vec!["-l".into(), "-i".into(), "-c".into(), format!("{line}exec zsh -i")] },
            "fish" => if command.is_empty() { vec!["-l".into(), "-i".into()] } else { vec!["-l".into(), "-i".into(), "-c".into(), format!("{run_line}; exec fish -i")] },
            "sh" => if command.is_empty() { vec![] } else { vec!["-c".into(), format!("{line}exec sh")] },
            "cmd" => if command.is_empty() { vec![] } else { vec!["/K".into(), run_line.clone()] },
            _ => if command.is_empty() { vec!["-NoLogo".into(), "-NoExit".into()] } else { vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), run_line.clone()] },
        };
        let (program, args) = match agent.run_as().as_str() {
            "" => (exe, args),
            user => {
                // sudo gives a clean environment. Ours is handed over by name (--preserve-env=NAMES, the values are in
                // sudo's own environment): written as `env K=V ...` arguments, the secrets of the project's .env
                // vault were readable by every user in `ps`, and written to the journal by sudo
                let mut a = vec!["-H".into(), "-u".into(), user.to_string()];
                if sudo_keeps_env(user) {
                    let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).filter(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).collect();
                    if !names.is_empty() {
                        a.push(format!("--preserve-env={}", names.join(",")));
                    }
                    a.extend(["env".into(), "TERM=xterm-256color".into()]);
                } else {
                    // a sudoers rule that does not allow it: as before (the values are arguments of `env`)
                    a.extend(["env".into(), "TERM=xterm-256color".into()]);
                    a.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
                }
                a.push(exe);
                a.extend(args);
                ("sudo".to_string(), a)
            }
        };
        let mut segments = vec![(color.as_str(), format!(" ◆ {} ", agent.name())), ("#334155", format!(" {} ", shell.label))];
        let run_as = agent.run_as();
        if !run_as.is_empty() {
            segments.push(("#b91c1c", format!(" as {run_as} ")));
        }
        let account_name = login
            .as_ref()
            .and_then(|l| crate::views::settings::local::accounts::get(store, &l.account_id))
            .filter(|a| !crate::views::settings::local::accounts::is_builtin(a))
            .and_then(|a| a["name"].as_str().map(String::from));
        if let Some(n) = &account_name {
            segments.push(("#7c3aed", format!(" {n} ")));
        }
        segments.push(("#1e293b", format!(" {} ", if command.is_empty() { "(shell only)".to_string() } else { command.clone() })));
        let banner = format!("{}\x1b[90m  {}\x1b[0m\r\n", powerline(&segments), folder);
        let (cols, rows) = (120, 32);
        let mut launch = Launch { program, args, cwd: folder, env, banner };
        // in the agent's own cgroup (Monitor > Guard: limits per agent)
        crate::guard::wrap_launch(store, &id, "cli", &mut launch);
        // in the terminal daemon when it runs, so the CLI keeps running when the app closes
        let session = if crate::term::remote::available() {
            crate::term::remote::spawn(&format!("agent:{id}"), &launch, cols, rows, serde_json::json!({"agentId": id, "command": command, "kind": kind}))?
        } else {
            Session::spawn(launch, cols, rows)?
        };
        // every session of an agent is recorded (Search history, Recordings)
        // (not from the phone: the server records its agents itself)
        if !crate::os::remote() {
            let file = crate::history::new_recording_path(&id);
            session.start_recording(&file, &agent.name());
        }
        self.sessions.insert(id, session.clone());
        Ok(session)
    }

    pub fn stop(&mut self, id: &str) {
        if let Some(s) = self.sessions.get(id) {
            s.stop();
        }
    }
}

/// A new agent's JSON, as the Electron app makes it (legacy/server/agents.js normalizeAgent).
pub fn new_agent(name: &str, folder: &str, kind: &str) -> Value {
    json!({
        "id": uuid(),
        "name": name,
        "folder": folder,
        "type": kind,
        "command": "",
        "args": "",
        "shell": "default",
        "runAs": "",
        "resume": true,
        "autoStart": false,
        "createdAt": chrono_now(),
    })
}

pub fn uuid() -> String {
    let mut b = [0u8; 16];
    let _ = crate::os::urandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// The current time as an ISO 8601 string (UTC), as JavaScript's toISOString().
pub fn chrono_now() -> String {
    let ms = crate::term::session::now_ms();
    iso(ms)
}

// ---------- git: the folders of the agents are trusted ----------
//
// Git refuses a repository whose files belong to another user ("detected dubious ownership"). On a disk without
// owners of its own (NTFS, exFAT: every file shows as root's) that is every project, although they are the user's.
// A folder the user made an agent of is one they chose to work in, so it is trusted: for the git commands Neximus
// runs itself, and in the terminal of the agent. Only there: the user's git configuration is not touched.

static TRUSTED: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// The top of the git repository `folder` is in (the first folder upwards with a `.git`), when there is one.
fn repo_top(folder: &str) -> Option<String> {
    let candidates: Vec<std::path::PathBuf> = Path::new(folder).ancestors().map(|d| d.join(".git")).collect();
    let found = crate::os::first_existing(&candidates)?;
    found.parent().map(|d| d.to_string_lossy().into_owned())
}

/// Sets the folders git trusts: the agents' folders and the repositories they are in.
pub fn trust_folders(folders: impl IntoIterator<Item = String>) {
    let mut list: Vec<String> = Vec::new();
    for f in folders {
        let f = f.trim_end_matches('/').to_string();
        if f.is_empty() || !f.starts_with('/') {
            continue;
        }
        for path in [repo_top(&f), Some(f)].into_iter().flatten() {
            if !list.contains(&path) {
                list.push(path);
            }
        }
    }
    *TRUSTED.write().unwrap_or_else(|e| e.into_inner()) = list;
}

/// The environment that makes git trust those folders (safe.directory, as "command" configuration: after what the
/// environment of Neximus holds already).
pub fn git_trust_env() -> Vec<(String, String)> {
    let list = TRUSTED.read().unwrap_or_else(|e| e.into_inner()).clone();
    if list.is_empty() {
        return Vec::new();
    }
    let base: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), (base + list.len()).to_string())];
    for (i, path) in list.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{}", base + i), "safe.directory".to_string()));
        env.push((format!("GIT_CONFIG_VALUE_{}", base + i), path));
    }
    env
}

/// Whether sudo lets this user hand variables over by name (the SETENV right, which a rule for ALL commands has).
/// Only a clear "not allowed" says no: when sudo first wants the password, the answer is not known yet and the safe
/// way is tried.
fn sudo_keeps_env(user: &str) -> bool {
    let out = crate::os::process::Command::new("sudo")
        .args(["-n", "-u", user, "--preserve-env=NEXIMUS_AGENT_ID", "true"])
        .env("NEXIMUS_AGENT_ID", "probe")
        .env("LC_ALL", "C")
        .stdin(crate::os::process::Stdio::null())
        .output();
    match out {
        Ok(o) => !String::from_utf8_lossy(&o.stderr).contains("not allowed to preserve the environment"),
        Err(_) => true,
    }
}

pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60, ms.rem_euclid(1000))
}

/// A terminal tab of an agent (besides its CLI): the agent's shell, login + interactive, in `dir`, with the same
/// prompt and NEXIMUS_* variables as the agent's CLI.
pub fn shell_launch(store: &Store, agent: &Agent, dir: &str) -> Result<Launch, String> {
    let settings_shell = store.setting("defaultShell").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| DEFAULT_SHELL.into());
    let key = if SHELLS.iter().any(|s| s.key == agent.shell()) { agent.shell() } else { settings_shell };
    let shell = SHELLS.iter().find(|s| s.key == key).unwrap_or(&SHELLS[0]);
    let exe = which(shell.exe).ok_or(format!("{} was not found on this machine.", shell.label))?;
    let style = store.setting("promptStyle").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "neximus".into());
    let mut env: Vec<(String, String)> = vec![
        ("NEXIMUS_AGENT_ID".into(), agent.id()),
        ("NEXIMUS_AGENT_NAME".into(), agent.name()),
        ("NEXIMUS_AGENT_COLOR".into(), agent.color()),
    ];
    if agent.run_as().is_empty() {
        env.extend(crate::vault::access::agent_env(&agent.id()));
    }
    let rcfile = crate::ui_dir().join("../shell/neximus-prompt.sh");
    let rcfile = if rcfile.nx_exists() { rcfile } else { std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shell/neximus-prompt.sh") };
    let use_rc = shell.key == "bash" && (style == "neximus" || style == "ohmyposh");
    if use_rc {
        env.push(("NEXIMUS_PROMPT".into(), style.clone()));
    }
    env.extend(git_trust_env());
    env.extend(crate::guard::agent_env(store));
    let args: Vec<String> = match shell.key {
        "bash" if use_rc => vec!["--rcfile".into(), rcfile.to_string_lossy().into_owned(), "-i".into()],
        "bash" | "zsh" | "fish" => vec!["-l".into(), "-i".into()],
        "pwsh" | "powershell" => vec!["-NoLogo".into()],
        _ => vec![],
    };
    let mut launch = Launch { program: exe, args, cwd: dir.to_string(), env, banner: String::new() };
    crate::guard::wrap_launch(store, &agent.id(), "sh", &mut launch);
    Ok(launch)
}

#[cfg(test)]
mod tests {

    /// Git trusts the folder of an agent whose files belong to someone else (a disk without owners), in the
    /// commands Neximus runs and in the agent's terminal; no other folder, and not without the variables.
    #[test]
    fn git_trusts_the_folders_of_agents() {
        let dir = std::env::temp_dir().join(format!("nx-git-trust-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("repo/sub/deep")).unwrap();
        crate::os::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        let repo = dir.join("repo").to_string_lossy().into_owned();
        assert_eq!(super::repo_top(&format!("{repo}/sub/deep")).as_deref(), Some(repo.as_str()));
        assert_eq!(super::repo_top("/proc/1"), None);
        super::trust_folders([format!("{repo}/sub/"), "relative".to_string(), String::new()]);
        let env = super::git_trust_env();
        let get = |k: &str| env.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let base: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        assert_eq!(get("GIT_CONFIG_COUNT"), Some((base + 2).to_string()));
        assert_eq!(get(&format!("GIT_CONFIG_KEY_{base}")).as_deref(), Some("safe.directory"));
        assert_eq!(get(&format!("GIT_CONFIG_VALUE_{base}")), Some(repo.clone()));
        assert_eq!(get(&format!("GIT_CONFIG_VALUE_{}", base + 1)), Some(format!("{repo}/sub")));
        // git itself reads them as its safe.directory list
        if let Some(git) = super::which("git") {
            let out = crate::os::process::Command::new(git).args(["config", "--get-all", "safe.directory"]).envs(env).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").output().unwrap();
            // (after the ones this test's own environment holds: it may run in a terminal of Neximus)
            let all = String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect::<Vec<_>>();
            assert_eq!(all[all.len().saturating_sub(2)..], [repo.clone(), format!("{repo}/sub")], "{all:?}");
            assert_eq!(all.len(), base + 2);
        }
        super::trust_folders(Vec::<String>::new());
        assert!(super::git_trust_env().is_empty());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    use super::*;
    use std::time::{Duration, Instant};

    fn wait(secs: u64, f: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        f()
    }

    /// Workspace: a custom-command agent starts in its folder with its environment, its session is recorded, and
    /// Stop ends it (outside the terminal daemon, which tests never connect to).
    #[test]
    fn custom_agent_starts_records_and_stops() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-agent-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("proj")).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        store.set_setting("defaultShell", &json!("sh"));
        let folder = dir.join("proj").to_string_lossy().into_owned();
        let mut a = new_agent("Audit", &folder, "custom");
        a["command"] = json!("echo nx-agent-$((2+3))-$NEXIMUS_AGENT_NAME");
        a["shell"] = json!("sh");
        let agent = Agent(a);
        let mut m = Manager::new();
        let s = m.start(&store, &agent, None, false).expect("start");
        assert!(m.is_live(&agent.id()));
        assert!(wait(10, || s.text(50).contains("nx-agent-5-Audit")), "output: {}", s.text(50));
        s.write(b"pwd\n");
        assert!(wait(10, || s.text(50).contains(&folder)), "output: {}", s.text(50));
        m.stop(&agent.id());
        assert!(wait(10, || !m.is_live(&agent.id())));
        let recs = crate::history::dir().join(agent.id());
        assert!(crate::os::fs::read_dir(&recs).map(|d| d.count()).unwrap_or(0) >= 1, "no recording in {}", recs.display());
        // a missing folder is refused
        let mut b = new_agent("Gone", &dir.join("nope").to_string_lossy(), "custom");
        b["shell"] = json!("sh");
        assert!(m.start(&store, &Agent(b), None, false).err().unwrap_or_default().contains("Folder does not exist"));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
