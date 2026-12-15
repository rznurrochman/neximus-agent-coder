//! The programs of this machine: the agent CLIs Neximus installs (legacy/server/agent-clis.js) and everything the
//! Konsole menu offers (legacy/server/konsole.js), found as a login shell finds them.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::agents::{which, SHELLS};
use crate::store::home;
use std::collections::HashMap;
use std::path::PathBuf;
use crate::os::process::{Command, Stdio};

const NPM_CHECK: &str = r#"command -v npm >/dev/null || { echo "npm was not found: install Node.js 20+ first (e.g. from your package manager or nvm)."; exit 1; }"#;

fn npm(pkg: &str) -> String {
    format!(
        "{NPM_CHECK}\nprefix=$(npm config get prefix)\nif [ -w \"$prefix\" ]; then set -- ; else echo \"npm's global folder ($prefix) is not writable: installing into ~/.local instead.\"; set -- --prefix \"$HOME/.local\"; fi\nnpm install -g \"$@\" {pkg}"
    )
}

pub struct AgentCli {
    pub key: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    pub docs: &'static str,
    /// the npm package, or None for the vendor's own script
    npm: Option<&'static str>,
    script: &'static str,
}

/// In the order of legacy AGENT_CLIS.
pub const AGENT_CLIS: &[AgentCli] = &[
    AgentCli { key: "claude", label: "Claude Code", command: "claude", docs: "https://docs.claude.com/en/docs/claude-code/setup", npm: None, script: "curl -fsSL https://claude.ai/install.sh | bash" },
    AgentCli { key: "codex", label: "Codex CLI", command: "codex", docs: "https://github.com/openai/codex", npm: Some("@openai/codex@latest"), script: "" },
    AgentCli { key: "gemini", label: "Gemini CLI", command: "gemini", docs: "https://github.com/google-gemini/gemini-cli", npm: Some("@google/gemini-cli@latest"), script: "" },
    AgentCli { key: "opencode", label: "OpenCode", command: "opencode", docs: "https://opencode.ai/docs", npm: None, script: "curl -fsSL https://opencode.ai/install | bash" },
    AgentCli { key: "agy", label: "agy (Antigravity CLI)", command: "agy", docs: "https://antigravity.google", npm: None, script: "curl -fsSL https://antigravity.google/cli/install.sh | bash" },
];

impl AgentCli {
    /// What the installer runs (in `bash -l -c`).
    pub fn script(&self) -> String {
        match self.npm {
            Some(pkg) => npm(pkg),
            None => self.script.to_string(),
        }
    }
    /// What the page shows of it.
    pub fn shown(&self) -> String {
        match self.npm {
            Some(pkg) => format!("npm install -g {pkg}"),
            None => self.script.to_string(),
        }
    }
}

pub fn agent_cli(key: &str) -> Option<&'static AgentCli> {
    AGENT_CLIS.iter().find(|c| c.key == key)
}

/// Where installers put these CLIs, for when the app's PATH lacks them.
fn extra_dirs() -> Vec<PathBuf> {
    let h = home();
    vec![h.join(".local/bin"), h.join(".opencode/bin"), h.join(".claude/local"), h.join(".npm-global/bin"), h.join(".bun/bin"), "/usr/local/bin".into(), "/usr/bin".into()]
}

fn find_in(dirs: &[PathBuf], command: &str) -> Option<String> {
    dirs.iter().map(|d| d.join(command)).find(|f| f.nx_is_file()).map(|f| f.to_string_lossy().into_owned())
}

/// The paths a login shell finds for `names` (nvm and ~/.local/bin are set up in ~/.profile).
pub fn login_shell_paths(names: &[&str]) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let Some(bash) = which("bash") else { return found };
    let script = format!("for c in {}; do p=$(command -v \"$c\") && printf '%s\\t%s\\n' \"$c\" \"$p\"; done; true", names.join(" "));
    let mut cmd = Command::new(bash);
    cmd.args(["-lc", &script]).stdin(Stdio::null()).stderr(Stdio::null()).env("NO_COLOR", "1");
    super::env::clean_command(&mut cmd);
    cmd.env("NO_COLOR", "1");
    let Some(out) = run_with_timeout(cmd, 15) else { return found };
    for line in out.lines() {
        if let Some((name, file)) = line.split_once('\t') {
            if file.trim().starts_with('/') {
                found.insert(name.to_string(), file.trim().to_string());
            }
        }
    }
    found
}

/// The standard output of a command, or None when it fails to start or takes longer than `secs`.
fn run_with_timeout(mut cmd: Command, secs: u64) -> Option<String> {
    cmd.stdout(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed().as_secs() >= secs => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn version_of(file: &str) -> String {
    let mut cmd = Command::new(file);
    cmd.arg("--version").stdin(Stdio::null()).stderr(Stdio::piped());
    super::env::clean_command(&mut cmd);
    cmd.env("NO_COLOR", "1");
    let out = run_with_timeout(cmd, 15).unwrap_or_default();
    let line = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let re = regex::Regex::new("\x1b\\[[0-9;]*m").unwrap();
    re.replace_all(line, "").chars().take(80).collect()
}

#[derive(Clone, Default)]
pub struct Found {
    pub path: Option<String>,
    pub version: String,
}

/// Which agent CLIs are installed, their path and version. Blocks (runs a login shell and `--version`).
pub fn detect_agent_clis() -> HashMap<String, Found> {
    let names: Vec<&str> = AGENT_CLIS.iter().map(|c| c.command).collect();
    let login = login_shell_paths(&names);
    let extra = extra_dirs();
    AGENT_CLIS
        .iter()
        .map(|c| {
            let path = login.get(c.command).cloned().or_else(|| which(c.command)).or_else(|| find_in(&extra, c.command));
            let version = path.as_deref().map(version_of).unwrap_or_default();
            (c.key.to_string(), Found { path, version })
        })
        .collect()
}

// ---------- Konsole: every program the list can show ----------

const AGENTS_EXTRA: &[(&str, &str)] = &[("aider", "Aider"), ("qwen", "Qwen Code"), ("copilot", "GitHub Copilot CLI"), ("cursor-agent", "Cursor Agent"), ("crush", "Crush"), ("amp", "Amp"), ("goose", "Goose"), ("kiro-cli", "Kiro CLI")];

/// (command, label, kind, default args)
const TOOLS: &[(&str, &str, &str, &str)] = &[
    ("python3", "Python 3", "repl", ""),
    ("python", "Python", "repl", ""),
    ("ipython", "IPython", "repl", ""),
    ("node", "Node.js", "repl", ""),
    ("bun", "Bun", "repl", "repl"),
    ("deno", "Deno", "repl", ""),
    ("php", "PHP (interactive)", "repl", "-a"),
    ("irb", "Ruby (irb)", "repl", ""),
    ("ghci", "Haskell (ghci)", "repl", ""),
    ("lua", "Lua", "repl", ""),
    ("R", "R", "repl", ""),
    ("julia", "Julia", "repl", ""),
    ("mysql", "MySQL client", "db", ""),
    ("mariadb", "MariaDB client", "db", ""),
    ("psql", "PostgreSQL (psql)", "db", ""),
    ("pgcli", "pgcli", "db", ""),
    ("mycli", "mycli", "db", ""),
    ("sqlite3", "SQLite", "db", ""),
    ("litecli", "litecli", "db", ""),
    ("redis-cli", "Redis CLI", "db", ""),
    ("mongosh", "MongoDB Shell", "db", ""),
    ("btop", "btop", "system", ""),
    ("htop", "htop", "system", ""),
    ("top", "top", "system", ""),
    ("glances", "Glances", "system", ""),
    ("nvtop", "nvtop", "system", ""),
    ("ncdu", "ncdu (disk usage)", "system", ""),
    ("mc", "Midnight Commander", "files", ""),
    ("ranger", "ranger", "files", ""),
    ("yazi", "Yazi", "files", ""),
    ("nnn", "nnn", "files", ""),
    ("lf", "lf", "files", ""),
    ("nvim", "Neovim", "editor", ""),
    ("vim", "Vim", "editor", ""),
    ("nano", "nano", "editor", ""),
    ("micro", "micro", "editor", ""),
    ("hx", "Helix", "editor", ""),
    ("emacs", "Emacs (terminal)", "editor", "-nw"),
    ("lazygit", "lazygit", "dev", ""),
    ("gitui", "GitUI", "dev", ""),
    ("tig", "tig", "dev", ""),
    ("lazydocker", "lazydocker", "dev", ""),
    ("k9s", "k9s", "dev", ""),
    ("ctop", "ctop", "dev", ""),
    ("tmux", "tmux", "dev", ""),
    ("zellij", "Zellij", "dev", ""),
    ("screen", "GNU screen", "dev", ""),
    ("ollama", "Ollama", "dev", ""),
];

pub const TOOL_KINDS: &[(&str, &str)] = &[("repl", "Languages"), ("db", "Databases"), ("system", "System"), ("files", "Files"), ("editor", "Editors"), ("dev", "Dev tools")];

pub fn kind_label(kind: &str) -> &'static str {
    TOOL_KINDS.iter().find(|k| k.0 == kind).map(|k| k.1).unwrap_or("")
}

#[derive(Clone, Debug)]
pub struct KonsoleCli {
    pub key: String,
    pub label: String,
    /// shell | agent | tool
    pub group: &'static str,
    pub kind: &'static str,
    pub command: String,
    pub args: String,
}

/// Every program the Konsole can show, by key (shell keys are SHELLS' own, the others their command), in the order of
/// legacy KONSOLE_CLIS.
pub fn konsole_clis() -> Vec<KonsoleCli> {
    let mut out: Vec<KonsoleCli> = Vec::new();
    let mut add = |c: KonsoleCli| {
        if !out.iter().any(|x| x.key == c.key) {
            out.push(c);
        }
    };
    for s in SHELLS {
        add(KonsoleCli { key: s.key.into(), label: s.label.into(), group: "shell", kind: "", command: s.exe.into(), args: String::new() });
    }
    for c in AGENT_CLIS {
        add(KonsoleCli { key: c.command.into(), label: c.label.into(), group: "agent", kind: "", command: c.command.into(), args: String::new() });
    }
    for (command, label) in AGENTS_EXTRA {
        add(KonsoleCli { key: (*command).into(), label: (*label).into(), group: "agent", kind: "", command: (*command).into(), args: String::new() });
    }
    for (command, label, kind, args) in TOOLS {
        add(KonsoleCli { key: (*command).into(), label: (*label).into(), group: "tool", kind, command: (*command).into(), args: (*args).into() });
    }
    out
}

/// Where each Konsole program is (key -> path): a login shell first, then this process's PATH. Blocks.
pub fn detect_konsole_clis() -> HashMap<String, String> {
    let defs = konsole_clis();
    let names: Vec<&str> = defs.iter().filter(|d| d.group != "shell").map(|d| d.command.as_str()).collect();
    let login = login_shell_paths(&names);
    let mut found = HashMap::new();
    for d in &defs {
        let file = if d.group == "shell" { which(&d.command) } else { login.get(&d.command).cloned().or_else(|| which(&d.command)) };
        if let Some(f) = file {
            found.insert(d.key.clone(), f);
        }
    }
    found
}

/// The shells of this machine: key -> path.
pub fn detect_shells() -> HashMap<&'static str, String> {
    SHELLS.iter().filter_map(|s| which(s.exe).map(|p| (s.key, p))).collect()
}

/// The shell arguments of legacy UNIX_SHELLS[key].args(cmd): a login + interactive shell that runs `cmd` and stays.
pub fn shell_args(key: &str, cmd: &str) -> Vec<String> {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match key {
        "bash" => vec!["-l".into(), "-i".into(), "-c".into(), format!("{}exec bash -i", if cmd.is_empty() { String::new() } else { format!("{cmd}\n") })],
        "zsh" => if cmd.is_empty() { v(&["-l", "-i"]) } else { vec!["-l".into(), "-i".into(), "-c".into(), format!("{cmd}\nexec zsh -i")] },
        "fish" => if cmd.is_empty() { v(&["-l", "-i"]) } else { vec!["-l".into(), "-i".into(), "-c".into(), format!("{cmd}; exec fish -i")] },
        "sh" => if cmd.is_empty() { vec![] } else { vec!["-c".into(), format!("{cmd}\nexec sh")] },
        "cmd" => if cmd.is_empty() { vec![] } else { vec!["/K".into(), cmd.into()] },
        _ => if cmd.is_empty() { v(&["-NoLogo", "-NoExit"]) } else { vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), cmd.into()] },
    }
}

/// Runs `cmd` once in the shell `key` and ends with it (legacy oneShot).
pub fn one_shot(key: &str, cmd: &str) -> Vec<String> {
    match key {
        "pwsh" => vec!["-NoLogo".into(), "-Command".into(), cmd.into()],
        "sh" => vec!["-c".into(), cmd.into()],
        _ => vec!["-l".into(), "-i".into(), "-c".into(), cmd.into()],
    }
}

/// Oh My Posh, when installed.
pub fn oh_my_posh() -> Option<String> {
    which("oh-my-posh")
}
