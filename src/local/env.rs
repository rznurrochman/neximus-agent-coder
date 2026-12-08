//! The environment of the programs Neximus starts (legacy/server/env.js): the folder of the accounts' profiles, and
//! the variables of whatever launched Neximus (an AI agent's shell, a no-colour CI shell) that must not reach them.
use std::path::{Path, PathBuf};

/// Where the profile folders of the accounts other than a CLI's default live: $NEXIMUS_ACCOUNTS_DIR, else
/// $XDG_DATA_HOME/neximus/accounts (~/.local/share/neximus/accounts).
pub fn profile_root() -> PathBuf {
    if let Some(d) = std::env::var_os("NEXIMUS_ACCOUNTS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    // next to the rest of the data: a run with its own NEXIMUS_DATA (a test, a second instance) keeps its account
    // profiles there too, never in the real ones
    crate::store::data_dir().join("accounts")
}

pub fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".local/share"))
}

pub fn in_profile(value: &str) -> bool {
    let root = profile_root();
    let p = Path::new(value);
    p.starts_with(&root) && p != root
}

/// The variables that point a CLI at an account's profile; inherited from an agent's shell they name a profile, not
/// the CLI's own folder, and are ignored.
pub const PROFILE_VARS: &[&str] = &["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GEMINI_CLI_HOME"];

/// A variable of this process, unless it is a profile variable pointing into the profiles.
pub fn own_env(name: &str) -> Option<String> {
    let v = std::env::var(name).ok().filter(|v| !v.is_empty())?;
    (!(PROFILE_VARS.contains(&name) && in_profile(&v))).then_some(v)
}

const LAUNCHER_ENV: &[&str] = &[
    "NO_COLOR",
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SSE_PORT",
    "WT_SESSION",
    "WT_PROFILE_ID",
];
/// Only removed when they hold these exact (session-injected) values.
const LAUNCHER_ENV_VALUES: &[(&str, &str)] = &[("GIT_EDITOR", "true"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", ""), ("TERM", "dumb")];

/// The variables of this process that cleanEnv() of the Electron app removes.
pub fn unwanted() -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in std::env::vars_os() {
        let (Some(k), v) = (k.to_str().map(String::from), v.to_string_lossy().into_owned()) else { continue };
        let upper = k.to_uppercase();
        if LAUNCHER_ENV.contains(&upper.as_str()) || LAUNCHER_ENV_VALUES.iter().any(|(n, val)| *n == upper && *val == v) {
            out.push(k.clone());
        }
        if PROFILE_VARS.contains(&k.as_str()) && in_profile(&v) {
            out.push(k.clone());
            if k == "GEMINI_CLI_HOME" {
                out.push("GEMINI_FORCE_FILE_STORAGE".into());
            }
        }
    }
    out
}

/// `program args` run through `env -u ...` so that it does not inherit the unwanted variables (a Session only adds
/// variables to this process's own environment). Returns the program and arguments to give a terminal Launch.
pub fn clean_launch(program: &str, args: Vec<String>) -> (String, Vec<String>) {
    let drop = unwanted();
    if drop.is_empty() {
        return (program.to_string(), args);
    }
    let env = crate::agents::which("env").unwrap_or_else(|| "/usr/bin/env".into());
    let mut a: Vec<String> = Vec::new();
    for k in drop {
        a.push("-u".into());
        a.push(k);
    }
    a.push(program.to_string());
    a.extend(args);
    (env, a)
}

/// The environment for crate::os::process::Command: the unwanted variables removed.
pub fn clean_command(cmd: &mut crate::os::process::Command) {
    for k in unwanted() {
        cmd.env_remove(k);
    }
}

/// Shell quoting with single quotes.
pub fn shq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

pub fn expand_home(dir: &str) -> String {
    let home = crate::store::home();
    if dir == "~" {
        return home.to_string_lossy().into_owned();
    }
    if let Some(rest) = dir.strip_prefix("~/") {
        return home.join(rest).to_string_lossy().into_owned();
    }
    dir.to_string()
}

/// True when the app runs its headless check (`--test`): nothing is detected or started then.
pub fn headless() -> bool {
    std::env::args().any(|a| a == "--test")
}
