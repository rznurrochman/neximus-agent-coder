//! Several logins of one agent CLI (accounts), as legacy/server/accounts.js.
//!
//! Every CLI keeps its login next to its chats. An account other than a CLI's default gets a profile folder of its
//! own (under `env::profile_root()`) that the CLI is pointed at, in which everything except the login is a symlink to
//! the CLI's normal folder: the chats, memory, settings, skills and plugins are shared, only the login differs.
//!
//!   Claude Code  CLAUDE_CONFIG_DIR=<profile>            private: .credentials.json, .claude.json, ...
//!   Codex CLI    CODEX_HOME=<profile>                   private: auth.json
//!   Gemini CLI   GEMINI_CLI_HOME=<profile> (+ .gemini)  private: oauth_creds.json, google_accounts.json, ...
//!                GEMINI_FORCE_FILE_STORAGE=true
//!   OpenCode     XDG_DATA_HOME=<profile> (+ opencode)   private: auth.json
//!   agy          HOME=<profile>, no D-Bus               its token goes to a file there then
//!
//! The accounts are the "accounts" collection (same JSON as the Electron app); which account an agent ran with when
//! is `account-use.json` next to the database (for the usage per account).
//!
//! For the agents (src/agents.rs, Manager::start) this module offers [`agent_login`]: the variables and the command
//! prefix that run an agent's CLI with its account, and [`agent_stopped`] when it ends.
use crate::os::posix::libc;
use super::env::{data_home, own_env, profile_root, shq};
use crate::store::{home, Store};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const CLI_ORDER: &[&str] = &["claude", "codex", "gemini", "agy", "opencode"];

/// Names that may hold a login: never moved into the shared folder.
fn sensitive(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new("(?i)auth|cred|token|oauth|account|secret|passw|keychain|keyring").unwrap()).is_match(name)
}

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(&crate::os::fs::read_to_string(file).ok()?).ok()
}

fn exists(p: &Path) -> bool {
    crate::os::fs::symlink_metadata(p).is_ok()
}

fn claude_dir() -> PathBuf {
    own_env("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".claude"))
}
fn claude_json() -> PathBuf {
    if own_env("CLAUDE_CONFIG_DIR").is_some() { claude_dir().join(".claude.json") } else { home().join(".claude.json") }
}
fn codex_dir() -> PathBuf {
    own_env("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex"))
}
fn gemini_dir() -> PathBuf {
    own_env("GEMINI_CLI_HOME").map(PathBuf::from).unwrap_or_else(home).join(".gemini")
}
fn opencode_dir() -> PathBuf {
    data_home().join("opencode")
}

/// The claims of a JWT, without checking its signature.
fn jwt_claims(token: &str) -> Option<Value> {
    use base64::Engine;
    let part = token.split('.').nth(1)?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&raw).ok()
}

// ---------- profile folders ----------

struct Layer {
    real: PathBuf,
    profile: PathBuf,
    /// only the `share` entries are shared (else everything but `private` and `dirs`)
    only: bool,
    share: &'static [&'static str],
    private: &'static [&'static str],
    dirs: &'static [&'static str],
    ensure: &'static [&'static str],
}

impl Layer {
    fn all(real: PathBuf, profile: PathBuf, private: &'static [&'static str], dirs: &'static [&'static str], ensure: &'static [&'static str]) -> Layer {
        Layer { real, profile, only: false, share: &[], private, dirs, ensure }
    }
    fn shared(&self, name: &str) -> bool {
        if self.only {
            self.share.contains(&name)
        } else {
            !self.private.contains(&name) && !self.dirs.contains(&name) && !name.ends_with(".lock") && !name.ends_with(".tmp")
        }
    }
}

fn overlay(layer: &Layer, busy: bool) -> std::io::Result<()> {
    use crate::os::posix::fs::DirBuilderExt;
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&layer.profile)?;
    crate::os::fs::create_dir_all(&layer.real)?;
    for name in layer.ensure {
        crate::os::fs::create_dir_all(layer.real.join(name))?;
    }
    // what the profile made itself that belongs in the shared folder: moved there, unless it may be a login or the
    // profile is in use
    for e in crate::os::fs::read_dir(&layer.profile)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let mine = e.path();
        let real = layer.real.join(&name);
        let Ok(meta) = crate::os::fs::symlink_metadata(&mine) else { continue };
        if meta.file_type().is_symlink() {
            if !exists(&real) || crate::os::fs::read_link(&mine).ok().as_deref() != Some(real.as_path()) {
                let _ = crate::os::fs::remove_file(&mine);
            }
            continue;
        }
        if busy || !layer.shared(&name) || sensitive(&name) || exists(&real) {
            continue;
        }
        let _ = crate::os::fs::rename(&mine, &real);
    }
    for e in crate::os::fs::read_dir(&layer.real)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !layer.shared(&name) {
            continue;
        }
        let mine = layer.profile.join(&name);
        if !exists(&mine) {
            let _ = crate::os::posix::fs::symlink(layer.real.join(&name), &mine);
        }
    }
    Ok(())
}

const CLAUDE_SHARED_KEYS: &[&str] = &["hasCompletedOnboarding", "lastOnboardingVersion", "lastReleaseNotesSeen", "theme", "editorMode", "mcpServers", "githubRepoPaths", "autoUpdates"];

/// A new Claude Code profile gets the settings of the default one, and later the folders trusted there.
fn seed_claude(dir: &Path) {
    let source = read_json(&claude_json()).unwrap_or_else(|| json!({}));
    let file = dir.join(".claude.json");
    let mut mine = read_json(&file).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let mut changed = !exists(&file);
    for key in CLAUDE_SHARED_KEYS {
        if mine.get(key).is_none() {
            if let Some(v) = source.get(key) {
                mine[*key] = v.clone();
                changed = true;
            }
        }
    }
    if !mine.get("hasCompletedOnboarding").and_then(Value::as_bool).unwrap_or(false) {
        mine["hasCompletedOnboarding"] = json!(true);
        changed = true;
    }
    if !mine.get("projects").is_some_and(Value::is_object) {
        mine["projects"] = json!({});
    }
    if let Some(projects) = source.get("projects").and_then(Value::as_object) {
        for (folder, p) in projects {
            let trusted = p.get("hasTrustDialogAccepted").and_then(Value::as_bool).unwrap_or(false);
            let mine_trusted = mine["projects"].get(folder).and_then(|x| x.get("hasTrustDialogAccepted")).and_then(Value::as_bool).unwrap_or(false);
            if !trusted || mine_trusted {
                continue;
            }
            let mut entry = mine["projects"].get(folder).cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
            entry["hasTrustDialogAccepted"] = json!(true);
            mine["projects"][folder] = entry;
            changed = true;
        }
    }
    if changed {
        use crate::os::posix::fs::OpenOptionsExt;
        let text = serde_json::to_string_pretty(&mine).unwrap_or_default();
        if let Ok(mut f) = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file) {
            use std::io::Write;
            let _ = f.write_all(text.as_bytes());
        }
    }
}

// ---------- the CLIs ----------

#[derive(Clone, Debug, Default)]
pub struct PlanLimit {
    pub kind: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct Limits {
    pub at: Option<i64>,
    pub list: Vec<PlanLimit>,
}

/// Who is signed in to an account: `logged_in` None when the CLI keeps no readable sign.
#[derive(Clone, Debug, Default)]
pub struct LoginStatus {
    pub logged_in: Option<bool>,
    pub email: String,
    pub plan: String,
    pub limits: Option<Limits>,
}

pub struct Spec {
    pub key: &'static str,
    pub label: &'static str,
    pub command: &'static str,
    /// HOME is the profile (agy), XDG_DATA_HOME is the profile (OpenCode)
    home: bool,
    xdg_data: bool,
    pub login_methods: &'static [(&'static str, &'static str)],
    pub login_hint: &'static str,
    pub logout_hint: &'static str,
    limit: &'static str,
    reset: &'static str,
}

pub const SPECS: &[Spec] = &[
    Spec {
        key: "claude",
        label: "Claude Code",
        command: "claude",
        home: false,
        xdg_data: false,
        login_methods: &[],
        login_hint: "",
        logout_hint: "",
        limit: r"(?i)^(?:you['’]ve hit your [\w' -]{0,40}limit|(?:claude )?(?:ai )?usage limit reached|(?:5-hour|weekly|opus|sonnet|session) limit reached)",
        reset: r"(?i)resets?\s+(?:at\s+)?([^·•|]{2,60})",
    },
    Spec {
        key: "codex",
        label: "Codex CLI",
        command: "codex",
        home: false,
        xdg_data: false,
        login_methods: &[("browser", "Browser (this machine)"), ("device", "Device code (any browser)")],
        login_hint: "",
        logout_hint: "",
        limit: r"(?i)^you['’]ve hit your usage limit",
        reset: r"(?i)try again\s+((?:in|at)\s+[^.\n]{2,60})",
    },
    Spec {
        key: "gemini",
        label: "Gemini CLI",
        command: "gemini",
        home: false,
        xdg_data: false,
        login_methods: &[],
        login_hint: "Choose \"Login with Google\", finish in the browser, then type /quit.",
        logout_hint: "Type /logout, then /quit.",
        limit: r"(?i)^(?:usage limit reached|you have exhausted your [\w ]{0,20}quota|you have reached your [\w ]{0,20}limit|quota exceeded)",
        reset: r"(?i)(?:reset(?:s)?|retry|try again)\s+((?:in|after|at)\s+[^.\n]{2,40})",
    },
    Spec {
        key: "agy",
        label: "agy (Antigravity CLI)",
        command: "agy",
        home: true,
        xdg_data: false,
        login_methods: &[],
        login_hint: "Choose \"Google OAuth\", open the link, paste the code back here, then quit agy (Ctrl+C).",
        logout_hint: "Type /logout, then quit agy (Ctrl+C).",
        limit: r"(?i)^(?:you['’]ve (?:hit|reached) your [\w ]{0,30}(?:limit|quota)|usage limit reached|quota exceeded|resource.?exhausted)|out of quota",
        reset: r"(?i)(?:reset(?:s)?|retry|try again)\s+((?:in|after|at)\s+[^.\n]{2,40})",
    },
    Spec {
        key: "opencode",
        label: "OpenCode",
        command: "opencode",
        home: false,
        xdg_data: true,
        login_methods: &[],
        login_hint: "",
        logout_hint: "",
        limit: r"(?i)^(?:you['’]ve hit your [\w ]{0,30}limit|usage limit reached)|(?:rate limit|quota) (?:exceeded|reached)|insufficient_quota|exceed your account's rate limit",
        reset: r"(?i)(?:resets?|retry|try again)\s+((?:in|after|at)\s+[^.\n]{2,40})",
    },
];

pub fn spec(cli: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == cli)
}

fn regex_of(pattern: &'static str) -> Regex {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    cache.lock().entry(pattern).or_insert_with(|| Regex::new(pattern).unwrap()).clone()
}

impl Spec {
    /// The variables that point the CLI at a profile folder.
    pub fn env(&self, dir: &Path) -> Vec<(String, String)> {
        let d = dir.to_string_lossy().into_owned();
        match self.key {
            "claude" => vec![("CLAUDE_CONFIG_DIR".into(), d)],
            "codex" => vec![("CODEX_HOME".into(), d)],
            "gemini" => vec![("GEMINI_CLI_HOME".into(), d), ("GEMINI_FORCE_FILE_STORAGE".into(), "true".into())],
            _ => vec![],
        }
    }

    fn layers(&self, dir: &Path) -> Vec<Layer> {
        match self.key {
            "claude" => vec![Layer::all(
                claude_dir(),
                dir.to_path_buf(),
                &[".credentials.json", ".claude.json", ".claude.json.backup", "backups", "sessions", "session-env", "shell-snapshots", "statsig", "telemetry", "cache", "ide", "state", "debug", ".last-cleanup", "mcp-needs-auth-cache.json"],
                &[],
                &["projects", "file-history", "todos"],
            )],
            "codex" => vec![Layer::all(codex_dir(), dir.to_path_buf(), &["auth.json", ".credentials.json", "log", "tmp"], &[], &["sessions"])],
            "gemini" => vec![Layer::all(
                gemini_dir(),
                dir.join(".gemini"),
                &["oauth_creds.json", "google_accounts.json", "gemini-credentials.json", "mcp-oauth-tokens.json", "mcp-oauth-tokens-v2.json", "installation_id", "user_id"],
                &[],
                &["tmp", "history"],
            )],
            "agy" => vec![
                Layer::all(home(), dir.to_path_buf(), &[], &[".gemini"], &[]),
                Layer::all(gemini_dir(), dir.join(".gemini"), &[], &["antigravity-cli"], &[]),
                Layer {
                    real: gemini_dir().join("antigravity-cli"),
                    profile: dir.join(".gemini/antigravity-cli"),
                    only: true,
                    share: &["conversations", "conversation_summaries.db", "conversation_summaries.db-wal", "conversation_summaries.db-shm", "brain", "settings.json", "keybindings.json"],
                    private: &[],
                    dirs: &[],
                    ensure: &["conversations", "brain"],
                },
            ],
            "opencode" => vec![
                Layer::all(data_home(), dir.to_path_buf(), &[], &["opencode"], &[]),
                Layer::all(opencode_dir(), dir.join("opencode"), &["auth.json", "log"], &[], &["storage"]),
            ],
            _ => vec![],
        }
    }

    /// The login methods offered by the web page. The browser runs on another machine there, so a login that waits
    /// for the browser on localhost (Codex's normal login) cannot finish: the device code comes first and is the default.
    pub fn web_login_methods(&self) -> Vec<(&'static str, &'static str)> {
        match self.key {
            "codex" => vec![("device", "Device code (works from any browser)"), ("browser", "Browser on the server itself")],
            _ => self.login_methods.to_vec(),
        }
    }

    pub fn login(&self, method: &str) -> String {
        match self.key {
            "claude" => "claude auth login".into(),
            "codex" => if method == "device" { "codex login --device-auth".into() } else { "codex login".into() },
            "opencode" => "opencode auth login".into(),
            k => k.into(),
        }
    }

    pub fn logout(&self) -> String {
        match self.key {
            "claude" => "claude auth logout".into(),
            "codex" => "codex logout".into(),
            "opencode" => "opencode auth logout".into(),
            k => k.into(),
        }
    }

    pub fn status(&self, dir: Option<&Path>) -> LoginStatus {
        let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_string();
        match self.key {
            "claude" => {
                let json = read_json(&dir.map(|d| d.join(".claude.json")).unwrap_or_else(claude_json));
                let acc = json.as_ref().and_then(|j| j.get("oauthAccount")).filter(|a| !a.is_null());
                let creds = exists(&dir.map(Path::to_path_buf).unwrap_or_else(claude_dir).join(".credentials.json"));
                let plan = s(acc.and_then(|a| a.get("planDisplayName")));
                LoginStatus {
                    logged_in: Some(acc.is_some() && creds),
                    email: s(acc.and_then(|a| a.get("emailAddress"))),
                    plan: if plan.is_empty() { s(acc.and_then(|a| a.get("organizationType"))) } else { plan },
                    limits: json.as_ref().and_then(|j| j.get("cachedUsageUtilization")).and_then(claude_limits),
                }
            }
            "codex" => {
                let auth = read_json(&dir.map(Path::to_path_buf).unwrap_or_else(codex_dir).join("auth.json"));
                let claims = auth.as_ref().and_then(|a| a.pointer("/tokens/id_token")).and_then(Value::as_str).and_then(jwt_claims);
                let plan = s(claims.as_ref().and_then(|c| c.get("https://api.openai.com/auth")).and_then(|x| x.get("chatgpt_plan_type")));
                let key = auth.as_ref().and_then(|a| a.get("OPENAI_API_KEY")).is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
                let tokens = auth.as_ref().and_then(|a| a.get("tokens")).is_some_and(|v| !v.is_null());
                LoginStatus {
                    logged_in: Some(tokens || key),
                    email: s(claims.as_ref().and_then(|c| c.get("email"))),
                    plan: if !plan.is_empty() { plan } else if key { "API key".into() } else { String::new() },
                    limits: None,
                }
            }
            "gemini" => {
                let base = dir.map(|d| d.join(".gemini")).unwrap_or_else(gemini_dir);
                let active = s(read_json(&base.join("google_accounts.json")).as_ref().and_then(|j| j.get("active")));
                let file = ["oauth_creds.json", "gemini-credentials.json"].iter().any(|f| exists(&base.join(f)));
                LoginStatus { logged_in: Some(!active.is_empty() || file), email: active, plan: String::new(), limits: None }
            }
            "agy" => {
                let Some(dir) = dir else { return LoginStatus::default() };
                let own = dir.join(".gemini/antigravity-cli");
                let any = crate::os::fs::read_dir(&own)
                    .map(|d| d.flatten().any(|e| sensitive(&e.file_name().to_string_lossy()) && !e.file_type().map(|t| t.is_symlink()).unwrap_or(false)))
                    .unwrap_or(false);
                LoginStatus { logged_in: any.then_some(true), ..Default::default() }
            }
            "opencode" => {
                let base = dir.map(|d| d.join("opencode")).unwrap_or_else(opencode_dir);
                let providers: Vec<String> = read_json(&base.join("auth.json")).and_then(|j| j.as_object().map(|m| m.keys().cloned().collect())).unwrap_or_default();
                LoginStatus { logged_in: Some(!providers.is_empty()), email: String::new(), plan: providers.join(", "), limits: None }
            }
            _ => LoginStatus::default(),
        }
    }

    /// Whether a line of the CLI's output says the usage limit is reached.
    pub fn is_limit_line(&self, line: &str) -> bool {
        if !regex_of(self.limit).is_match(line) {
            return false;
        }
        // Claude Code's "You've hit your fast mode limit" is not the plan's limit
        !(self.key == "claude" && regex_of(r"(?i)^you['’]ve hit your fast\b").is_match(line))
    }

    /// The reset time of a limit line (or a line after it), as text.
    pub fn reset_in(&self, line: &str) -> Option<String> {
        regex_of(self.reset).captures(line).and_then(|c| c.get(1)).map(|m| m.as_str().to_string())
    }
}

fn claude_limits(cache: &Value) -> Option<Limits> {
    let limits = cache.pointer("/utilization/limits")?.as_array()?;
    Some(Limits {
        at: cache.get("fetchedAtMs").and_then(Value::as_f64).map(|v| v as i64),
        list: limits
            .iter()
            .filter(|l| l.get("is_active").and_then(Value::as_bool) != Some(false))
            .filter_map(|l| {
                let p = l.get("percent").and_then(|p| p.as_f64().or_else(|| p.as_str().and_then(|s| s.parse().ok())))?;
                let kind = l.get("kind").or_else(|| l.get("group")).and_then(Value::as_str).unwrap_or("").to_string();
                let resets_at = l.get("resets_at").and_then(Value::as_str).and_then(super::time::parse_iso);
                Some(PlanLimit { kind, percent: p, resets_at })
            })
            .collect(),
    })
}

// ---------- reset times: "3pm (Asia/Jakarta)", "Nov 20, 3:05 PM", "in 2 days 3 hours 5 minutes", "in 45m" ----------

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

pub fn parse_reset(text: &str, now: i64) -> Option<i64> {
    let s = text.to_lowercase();
    let span = Regex::new(r"\b(?:in|after)\s+((?:\d+\s*(?:days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)\b[\s,]*(?:and\s+)?)+)").unwrap();
    if let Some(c) = span.captures(&s) {
        let mut ms = 0i64;
        for m in Regex::new(r"(\d+)\s*([dhms])").unwrap().captures_iter(&c[1]) {
            let n: i64 = m[1].parse().unwrap_or(0);
            ms += n * match &m[2] {
                "d" => 86_400_000,
                "h" => 3_600_000,
                "m" => 60_000,
                _ => 1000,
            };
        }
        if ms > 0 {
            return Some(now + ms);
        }
    }
    let ampm = Regex::new(r"\b(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b").unwrap();
    let clock = Regex::new(r"\b(\d{1,2}):(\d{2})\b").unwrap();
    let (hour_raw, minute, suffix) = if let Some(c) = ampm.captures(&s) {
        (c[1].parse::<i32>().ok()?, c.get(2).map(|m| m.as_str().parse::<i32>().unwrap_or(0)).unwrap_or(0), Some(c[3].to_string()))
    } else if let Some(c) = clock.captures(&s) {
        (c[1].parse::<i32>().ok()?, c[2].parse::<i32>().ok()?, None)
    } else {
        return None;
    };
    let mut hour = hour_raw % if suffix.is_some() { 12 } else { 24 };
    if suffix.as_deref() == Some("pm") {
        hour += 12;
    }
    if hour > 23 || minute > 59 {
        return None;
    }
    let (y, mo, d, ..) = super::time::local_fields(now);
    let date = Regex::new(&format!(r"\b({})[a-z]*\.?\s+(\d{{1,2}})(?:st|nd|rd|th)?(?:,?\s+(\d{{4}}))?", MONTHS.join("|"))).unwrap();
    if let Some(c) = date.captures(&s) {
        let month = MONTHS.iter().position(|m| *m == &c[1]).unwrap_or(0) as i32 + 1;
        let day: i32 = c[2].parse().unwrap_or(1);
        let year: i32 = c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(y);
        let mut t = super::time::local_ms(year, month, day, hour, minute);
        if c.get(3).is_none() && t < now - 86_400_000 {
            t = super::time::local_ms(year + 1, month, day, hour, minute);
        }
        return Some(t);
    }
    let mut t = super::time::local_ms(y, mo, d, hour, minute);
    if t <= now {
        t = super::time::local_ms(y, mo, d + 1, hour, minute);
    }
    Some(t)
}

/// The lines of a terminal's text as the limit watcher reads them: leading symbols and "Error:" removed.
pub fn limit_lines(text: &str) -> Vec<String> {
    static LEADING: OnceLock<Regex> = OnceLock::new();
    static ERR: OnceLock<Regex> = OnceLock::new();
    let leading = LEADING.get_or_init(|| Regex::new(r"^[\s│┃|>⎿●○■□▪⚠✕✗✖×!•·*─━╭╰╮╯┌└▶►›»\-–—\[\]]+").unwrap());
    let err = ERR.get_or_init(|| Regex::new(r"(?i)^(?:api error:|error:)\s*").unwrap());
    text.split('\n').map(|l| err.replace(&leading.replace(l, ""), "").trim().to_string()).filter(|l| !l.is_empty()).collect()
}

// ---------- the accounts ----------

pub const DEFAULT_LIMIT_MS: i64 = 60 * 60 * 1000;

pub fn str_of<'a>(a: &'a Value, k: &str) -> &'a str {
    a.get(k).and_then(Value::as_str).unwrap_or("")
}

pub fn is_builtin(a: &Value) -> bool {
    a.get("builtin").and_then(Value::as_bool).unwrap_or(false)
}

fn order_of(a: &Value) -> i64 {
    a.get("order").and_then(Value::as_f64).unwrap_or(0.0) as i64
}

/// Every CLI has a default account (its normal login), made when first asked for.
pub fn ensure_defaults(store: &Store) {
    let all = store.items("accounts");
    for cli in CLI_ORDER {
        let id = format!("default-{cli}");
        if !all.iter().any(|a| str_of(a, "id") == id) {
            store.put(
                "accounts",
                &id,
                &json!({ "id": id, "cli": cli, "name": "Default", "builtin": true, "order": 0, "rotate": true, "limitedUntil": null, "limitNote": "", "createdAt": crate::agents::chrono_now() }),
            );
        }
    }
}

/// The accounts (of one CLI), in rotation order.
pub fn list(store: &Store, cli: Option<&str>) -> Vec<Value> {
    ensure_defaults(store);
    let mut v: Vec<Value> = store.items("accounts").into_iter().filter(|a| cli.is_none_or(|c| str_of(a, "cli") == c)).collect();
    v.sort_by(|a, b| order_of(a).cmp(&order_of(b)).then_with(|| str_of(a, "createdAt").cmp(str_of(b, "createdAt"))));
    v
}

pub fn get(store: &Store, id: &str) -> Option<Value> {
    ensure_defaults(store);
    store.items("accounts").into_iter().find(|a| str_of(a, "id") == id)
}

pub fn dir_of(a: &Value) -> Option<PathBuf> {
    if is_builtin(a) {
        return None;
    }
    Some(profile_root().join(str_of(a, "cli")).join(str_of(a, "id")))
}

// An agent has a *home* account: the default of its CLI ("account" empty: it follows whichever account is the default),
// or one account it is tied to ("account": its id). At a usage limit it is moved to another account for a while
// ("accountNow"), and goes back home once that is free again.

fn field<'a>(agent: &'a Value, key: &str) -> Option<&'a str> {
    agent.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether an agent follows the default account of its CLI (it is not tied to one account).
pub fn follows_default(agent: &Value) -> bool {
    field(agent, "account").is_none()
}

/// The home account of an agent of CLI `cli`: the one it is tied to when that is one of this CLI, else the CLI's
/// default.
pub fn home_of(store: &Store, agent: &Value, cli: &str) -> Option<Value> {
    spec(cli)?;
    field(agent, "account").and_then(|id| get(store, id)).filter(|a| str_of(a, "cli") == cli).or_else(|| default_of(store, cli))
}

/// The account an agent of CLI `cli` uses now: the one it was moved to at a usage limit, else its home account.
pub fn for_agent(store: &Store, agent: &Value, cli: &str) -> Option<Value> {
    spec(cli)?;
    field(agent, "accountNow").and_then(|id| get(store, id)).filter(|a| str_of(a, "cli") == cli).or_else(|| home_of(store, agent, cli))
}

/// Once, for the agents of before home accounts: an account an agent was on becomes the one it is on "for now", and
/// the agent follows the default of its CLI. Until then an agent moved at a usage limit stayed on that account for
/// good, although its default was free again long since.
pub fn migrate_agent_accounts(store: &Store) {
    const DONE: &str = "agentAccountsHome";
    if store.setting(DONE).and_then(|v| v.as_bool()) == Some(true) {
        return;
    }
    for mut agent in store.items("agents") {
        let had_flag = agent.as_object_mut().is_some_and(|m| m.remove("autoSwitched").is_some());
        let on = field(&agent, "account").map(String::from);
        if on.is_none() && !had_flag {
            continue;
        }
        if let Some(on) = on {
            agent["accountNow"] = json!(on);
            agent["account"] = json!("");
        }
        let id = str_of(&agent, "id").to_string();
        store.put("agents", &id, &agent);
    }
    store.set_setting(DONE, &json!(true));
}

fn hex3() -> String {
    super::crypto::hex(&super::crypto::random(3))
}

pub fn create(store: &Store, cli: &str, name: &str) -> Result<Value, String> {
    let spec = spec(cli).ok_or(format!("Unknown CLI: {cli}"))?;
    let _ = spec;
    let list = list(store, Some(cli));
    let label: String = name.trim().chars().take(40).collect();
    let label = if label.is_empty() { format!("Account {}", list.len() + 1) } else { label };
    let lower = label.to_lowercase();
    let slug = Regex::new("[^a-z0-9-]+").unwrap().replace_all(&lower, "-").trim_matches('-').chars().take(24).collect::<String>();
    let slug = if slug.is_empty() { "account".to_string() } else { slug };
    let id = format!("{cli}-{slug}-{}", hex3());
    let order = list.iter().map(order_of).max().unwrap_or(0).max(0) + 1;
    let account = json!({ "id": id, "cli": cli, "name": label, "builtin": false, "order": order, "rotate": true, "limitedUntil": null, "limitNote": "", "createdAt": crate::agents::chrono_now() });
    prepare(&account, false).map_err(|e| format!("The profile folder could not be made: {e}"))?;
    store.put("accounts", &id, &account);
    Ok(account)
}

pub fn put(store: &Store, a: &Value) {
    store.put("accounts", str_of(a, "id"), a);
}

/// One step up (-1) or down (+1) in the rotation of its CLI.
pub fn move_by(store: &Store, id: &str, dir: i32) {
    let Some(a) = get(store, id) else { return };
    let mut list = list(store, Some(str_of(&a, "cli")));
    let Some(i) = list.iter().position(|x| str_of(x, "id") == id) else { return };
    let j = i as i64 + if dir < 0 { -1 } else { 1 };
    if j < 0 || j as usize >= list.len() {
        return;
    }
    list.swap(i, j as usize);
    for (order, mut x) in list.into_iter().enumerate() {
        if order_of(&x) != order as i64 {
            x["order"] = json!(order);
            put(store, &x);
        }
    }
}

/// Removes an account and its profile folder (the links in it, not what they point to).
pub fn remove(store: &Store, id: &str) -> Result<(), String> {
    let a = get(store, id).ok_or("Account not found.")?;
    if is_builtin(&a) {
        return Err(format!("The default account of {} cannot be removed.", spec(str_of(&a, "cli")).map(|s| s.label).unwrap_or("")));
    }
    if let Some(dir) = dir_of(&a) {
        if dir.starts_with(profile_root()) && dir != profile_root() {
            let _ = crate::os::fs::remove_dir_all(&dir);
        }
    }
    store.delete("accounts", id);
    for mut agent in store.items("agents").into_iter().filter(|g| str_of(g, "account") == id) {
        agent["account"] = json!("");
        store.put("agents", str_of(&agent, "id").to_string().as_str(), &agent);
    }
    Ok(())
}

/// Makes (or refreshes) the profile folder of an account: new entries of the real folders are linked in.
pub fn prepare(a: &Value, busy: bool) -> std::io::Result<Option<PathBuf>> {
    let Some(dir) = dir_of(a) else { return Ok(None) };
    let Some(spec) = spec(str_of(a, "cli")) else { return Ok(None) };
    for layer in spec.layers(&dir) {
        overlay(&layer, busy)?;
    }
    if spec.key == "claude" {
        seed_claude(&dir);
    }
    Ok(Some(dir))
}

/// What a CLI started with this account needs: variables for the shell it runs in, and a prefix for the CLI command
/// itself (HOME and XDG_DATA_HOME must not change for the shell).
pub struct Login {
    #[allow(dead_code)]
    pub account_id: String,
    pub env: Vec<(String, String)>,
    pub prefix: String,
}

pub fn launch_for(a: &Value, busy: bool) -> Login {
    let id = str_of(a, "id").to_string();
    let spec = spec(str_of(a, "cli"));
    let dir = prepare(a, busy).ok().flatten();
    let (Some(spec), Some(dir)) = (spec, dir) else { return Login { account_id: id, env: vec![], prefix: String::new() } };
    let d = shq(&dir.to_string_lossy());
    let prefix = if spec.home {
        format!("env -u DBUS_SESSION_BUS_ADDRESS HOME={d} ")
    } else if spec.xdg_data {
        format!("env XDG_DATA_HOME={d} ")
    } else {
        String::new()
    };
    Login { account_id: id, env: spec.env(&dir), prefix }
}

/// The command line to use an account in any terminal.
pub fn shell_command(a: &Value) -> String {
    let Some(spec) = spec(str_of(a, "cli")) else { return String::new() };
    let Some(dir) = dir_of(a) else { return spec.command.to_string() };
    let d = shq(&dir.to_string_lossy());
    if spec.home {
        return format!("env -u DBUS_SESSION_BUS_ADDRESS HOME={d} {}", spec.command);
    }
    if spec.xdg_data {
        return format!("env XDG_DATA_HOME={d} {}", spec.command);
    }
    let env: Vec<String> = spec.env(&dir).iter().map(|(k, v)| format!("{k}={}", shq(v))).collect();
    format!("{} {}", env.join(" "), spec.command)
}

pub fn login_status(a: &Value) -> LoginStatus {
    spec(str_of(a, "cli")).map(|s| s.status(dir_of(a).as_deref())).unwrap_or_default()
}

pub fn mark_limited(store: &Store, id: &str, until: Option<i64>, note: &str) -> Option<Value> {
    let mut a = get(store, id)?;
    let now = super::time::now_ms();
    a["limitedUntil"] = json!(until.unwrap_or(now + DEFAULT_LIMIT_MS));
    // when it was hit, and whether the CLI itself said when it ends (see limited_until)
    a["limitedAt"] = json!(now);
    a["limitReported"] = json!(until.is_some());
    a["limitNote"] = json!(note.chars().take(200).collect::<String>());
    put(store, &a);
    Some(a)
}

/// Until when an account that hit its limit is limited: the earlier of what the CLI said and of the next reset of
/// the account's own schedule (the schedule alone when the CLI said nothing; what the CLI said, or an hour, without
/// a schedule).
pub fn limited_until(a: &Value) -> Option<i64> {
    let raw = a.get("limitedUntil").and_then(Value::as_f64).map(|v| v as i64)?;
    let at = a.get("limitedAt").and_then(Value::as_f64).map(|v| v as i64);
    let scheduled = reset_of(a).zip(at).and_then(|(r, at)| next_reset(&r, at));
    Some(match scheduled {
        Some(s) if a.get("limitReported").and_then(Value::as_bool) == Some(false) => s,
        Some(s) => raw.min(s),
        None => raw,
    })
}

pub fn is_limited(a: &Value, status: &LoginStatus, at: i64) -> bool {
    if limited_until(a).is_some_and(|u| u > at) {
        return true;
    }
    // what the CLI last read of the plan: a window at 100 % until its reset, or until the account's own schedule
    // says the quota is back, whichever comes first
    let schedule = reset_of(a);
    status.limits.as_ref().is_some_and(|l| {
        let scheduled = schedule.as_ref().zip(l.at).and_then(|(r, read)| next_reset(r, read));
        l.list.iter().any(|x| x.percent >= 100.0 && x.resets_at.is_some_and(|r| scheduled.map_or(r, |s| r.min(s)) > at))
    })
}

// ---------- the reset of an account's quota: every day, week or month at a time ----------

/// When the quota of an account comes back, as set in the Accounts menu (local time).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reset {
    /// daily | weekly | monthly
    pub kind: String,
    pub hour: u32,
    pub minute: u32,
    /// weekly: 0 = Monday ... 6 = Sunday
    pub weekday: u32,
    /// monthly: 1 ... 31 (the last day of a shorter month)
    pub day: u32,
}

pub const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// The schedule of an account (None: not set).
pub fn reset_of(a: &Value) -> Option<Reset> {
    let r = a.get("reset")?;
    let kind = r.get("kind").and_then(Value::as_str).filter(|k| matches!(*k, "daily" | "weekly" | "monthly"))?.to_string();
    let n = |k: &str, max: u64| r.get(k).and_then(Value::as_u64).unwrap_or(0).min(max) as u32;
    Some(Reset { kind, hour: n("hour", 23), minute: n("minute", 59), weekday: n("weekday", 6), day: n("day", 31).max(1) })
}

pub fn set_reset(a: &mut Value, r: Option<&Reset>) {
    a["reset"] = match r {
        Some(r) => json!({ "kind": r.kind, "hour": r.hour, "minute": r.minute, "weekday": r.weekday, "day": r.day }),
        None => Value::Null,
    };
}

fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 { 29 } else { 28 },
        _ => 31,
    }
}

/// The first reset after `after` (ms).
pub fn next_reset(r: &Reset, after: i64) -> Option<i64> {
    use super::time::{local_fields, local_ms};
    let (h, mi) = (r.hour as i32, r.minute as i32);
    let (year, month, day, ..) = local_fields(after);
    match r.kind.as_str() {
        // today's, tomorrow's... (local_ms takes a day past the end of the month as the next month's)
        "daily" => (0..3).map(|d| local_ms(year, month, day + d, h, mi)).find(|t| *t > after),
        "weekly" => (0..9).map(|d| local_ms(year, month, day + d, h, mi)).find(|t| *t > after && weekday_of(*t) == r.weekday),
        "monthly" => (0..3)
            .map(|k| {
                let (y, m) = if month + k > 12 { (year + 1, month + k - 12) } else { (year, month + k) };
                local_ms(y, m, (r.day as i32).min(days_in_month(y, m)), h, mi)
            })
            .find(|t| *t > after),
        _ => None,
    }
}

/// 0 = Monday ... 6 = Sunday, in local time.
fn weekday_of(ms: i64) -> u32 {
    let t = ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    ((tm.tm_wday + 6) % 7) as u32
}

/// "every day at 19:00", "every Monday at 19:00", "on day 28 of every month at 19:00"
pub fn reset_text(r: &Reset) -> String {
    let at = format!("{:02}:{:02}", r.hour, r.minute);
    match r.kind.as_str() {
        "daily" => format!("every day at {at}"),
        "weekly" => format!("every {} at {at}", WEEKDAYS[r.weekday.min(6) as usize]),
        _ => format!("on day {} of every month at {at}", r.day),
    }
}

// ---------- the default account of a CLI ----------

/// The account the agents of a CLI use unless they have one of their own, and the one they come back to after its
/// quota was reset: the one chosen in the Accounts menu, else the CLI's own login.
pub fn default_of(store: &Store, cli: &str) -> Option<Value> {
    let all = list(store, Some(cli));
    all.iter().find(|a| a.get("default").and_then(Value::as_bool) == Some(true)).or_else(|| all.iter().find(|a| is_builtin(a))).cloned()
}

pub fn is_default(store: &Store, a: &Value) -> bool {
    default_of(store, str_of(a, "cli")).is_some_and(|d| str_of(&d, "id") == str_of(a, "id"))
}

/// Makes an account the default of its CLI.
pub fn set_default(store: &Store, id: &str) -> Option<Value> {
    let chosen = get(store, id)?;
    for mut a in list(store, Some(str_of(&chosen, "cli"))) {
        let on = str_of(&a, "id") == id;
        if a.get("default").and_then(Value::as_bool).unwrap_or(false) != on {
            a["default"] = json!(on);
            put(store, &a);
        }
    }
    get(store, id)
}

// ---------- back to the default account once its quota was reset ----------

/// The home account an agent can go back to now: Some when the agent was moved off it at a usage limit and it is
/// signed in and no longer limited.
pub fn return_target(store: &Store, agent: &Value, cli: &str) -> Option<Value> {
    let now = field(agent, "accountNow")?;
    let home = home_of(store, agent, cli)?;
    if str_of(&home, "id") == now {
        return None;
    }
    let status = login_status(&home);
    (status.logged_in != Some(false) && !is_limited(&home, &status, super::time::now_ms())).then_some(home)
}

fn returned() -> &'static Mutex<Vec<(String, String)>> {
    static R: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Vec::new()))
}

/// The agents put back on their default account at their start since the last call: (agent id, account name), for
/// the window to say so and to show the agent with its account again.
pub fn take_returned() -> Vec<(String, String)> {
    std::mem::take(&mut *returned().lock())
}

// ---------- asking a CLI for the usage of an account ----------

/// Whether the CLI of an account can be asked for its usage without spending any of it.
pub fn can_fetch_usage(a: &Value) -> bool {
    str_of(a, "cli") == "claude"
}

/// Runs the account's CLI for a moment to read its usage again (blocking: call it from a thread). Claude Code's
/// `/usage` in print mode asks the plan's numbers and writes them where `login_status` reads them, without a
/// request to a model. Returns what the CLI printed.
pub fn fetch_usage(a: &Value) -> Result<String, String> {
    let cli = str_of(a, "cli");
    let spec = spec(cli).ok_or("Unknown CLI.")?;
    if !can_fetch_usage(a) {
        return Err(format!("{} has no command that tells the usage of an account without spending some of it. Its numbers here come from what it logged while it ran.", spec.label));
    }
    let exe = crate::agents::which(spec.command).ok_or_else(|| format!("{} is not installed.", spec.label))?;
    let login = launch_for(a, false);
    // in a folder of its own: nothing of a project is read, and no project gets a session
    let cwd = profile_root().join(".usage");
    crate::os::fs::create_dir_all(&cwd).map_err(|e| format!("{}: {e}", cwd.display()))?;
    let mut cmd = crate::os::process::Command::new(exe);
    cmd.args(["-p", "/usage"]).current_dir(&cwd).stdin(crate::os::process::Stdio::null()).stdout(crate::os::process::Stdio::piped()).stderr(crate::os::process::Stdio::piped());
    // (not the login of the CLI this app may itself have been started from)
    for k in ["CLAUDE_CONFIG_DIR", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"] {
        cmd.env_remove(k);
    }
    cmd.envs(login.env.iter().cloned());
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", spec.command))?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > std::time::Duration::from_secs(60) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} did not answer within a minute.", spec.label));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if !err.is_empty() { err } else if !text.is_empty() { text } else { format!("{} gave no answer (is the account signed in?).", spec.label) });
    }
    Ok(text)
}

/// After the usage was read again: an account marked limited whose plan now shows room in every window is free
/// again (its limit ended earlier than was known).
pub fn clear_if_free(store: &Store, id: &str) -> bool {
    let Some(mut a) = get(store, id) else { return false };
    let Some(limits) = login_status(&a).limits else { return false };
    let fresh = a.get("limitedAt").and_then(Value::as_f64).zip(limits.at).is_some_and(|(hit, read)| read as f64 > hit);
    if a.get("limitedUntil").is_none_or(Value::is_null) || !fresh || limits.list.is_empty() || limits.list.iter().any(|l| l.percent >= 100.0) {
        return false;
    }
    a["limitedUntil"] = Value::Null;
    a["limitNote"] = json!("");
    put(store, &a);
    true
}

/// The account to go on with after `from_id`: the next one of the CLI that is in the rotation, signed in (or of
/// unknown state) and not limited.
pub fn next(store: &Store, from_id: &str) -> Option<Value> {
    let from = get(store, from_id)?;
    let list = list(store, Some(str_of(&from, "cli")));
    let i = list.iter().position(|a| str_of(a, "id") == from_id)?;
    let now = super::time::now_ms();
    for step in 1..list.len() {
        let a = &list[(i + step) % list.len()];
        let status = login_status(a);
        if !a.get("rotate").and_then(Value::as_bool).unwrap_or(true) || is_limited(a, &status, now) {
            continue;
        }
        if status.logged_in == Some(false) {
            continue;
        }
        return Some(a.clone());
    }
    None
}

// ---------- which account an agent runs with now, and used when ----------

fn running() -> &'static Mutex<HashMap<String, String>> {
    static R: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The account an agent runs with now (when the agent's start went through [`agent_login`]).
pub fn running_account(agent_id: &str) -> Option<String> {
    running().lock().get(agent_id).cloned()
}

/// For src/agents.rs Manager::start: the login an agent's CLI `cli` starts with. None when the CLI has no accounts,
/// the agent runs as another user, or there is no command. `env` goes into the shell's environment, `prefix` before
/// the CLI's command line. Records the use (usage per account) and what [`running_account`] answers.
#[allow(dead_code)]
pub fn agent_login(store: &Store, agent: &Value, cli: &str) -> Option<Login> {
    if !str_of(agent, "runAs").is_empty() || str_of(agent, "type") == "custom" {
        return None;
    }
    // an agent moved off its home account at a usage limit goes back to it once its quota was reset
    let mut agent = agent.clone();
    if let Some(home) = return_target(store, &agent, cli) {
        agent["accountNow"] = json!("");
        store.put("agents", str_of(&agent, "id"), &agent);
        returned().lock().push((str_of(&agent, "id").to_string(), str_of(&home, "name").to_string()));
    }
    let agent = &agent;
    let account = for_agent(store, agent, cli)?;
    let login = launch_for(&account, true);
    let id = str_of(agent, "id").to_string();
    running().lock().insert(id.clone(), login.account_id.clone());
    start_use(&id, cli, &login.account_id, str_of(agent, "folder"));
    Some(login)
}

/// An agent that kept running while the app was closed (the terminal daemon held its CLI): it runs with the account
/// it was on. Without this nothing knew its account: its usage limit was not watched for, and no other account
/// taken over.
pub fn agent_adopted(store: &Store, agent: &Value, cli: &str) {
    if !str_of(agent, "runAs").is_empty() || str_of(agent, "type") == "custom" {
        return;
    }
    if let Some(account) = for_agent(store, agent, cli) {
        running().lock().entry(str_of(agent, "id").to_string()).or_insert_with(|| str_of(&account, "id").to_string());
    }
}

/// The agent's CLI ended.
pub fn agent_stopped(agent_id: &str) {
    running().lock().remove(agent_id);
    end_use(agent_id);
}

#[derive(Clone, Debug)]
pub struct Use {
    pub agent_id: String,
    pub cli: String,
    pub account: String,
    pub folder: String,
    pub from: i64,
    pub to: Option<i64>,
}

fn use_file() -> PathBuf {
    crate::store::data_dir().join("account-use.json")
}

fn uses_store() -> &'static Mutex<Vec<Use>> {
    static U: OnceLock<Mutex<Vec<Use>>> = OnceLock::new();
    U.get_or_init(|| {
        let saved: Vec<Value> = crate::os::fs::read_to_string(use_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let list = saved
            .iter()
            .filter(|u| u.get("account").and_then(Value::as_str).is_some())
            .map(|u| {
                let n = |k: &str| u.get(k).and_then(Value::as_f64).map(|v| v as i64);
                let from = n("from").unwrap_or(0);
                Use {
                    agent_id: str_of(u, "agentId").into(),
                    cli: str_of(u, "cli").into(),
                    account: str_of(u, "account").into(),
                    folder: str_of(u, "folder").into(),
                    from,
                    // a session still open when Neximus stopped ended then
                    to: Some(n("to").or(n("last")).unwrap_or(from)),
                }
            })
            .collect();
        Mutex::new(list)
    })
}

fn save_uses(list: &mut Vec<Use>) {
    let now = super::time::now_ms();
    let cutoff = now - 31 * 86_400_000;
    list.retain(|u| u.to.unwrap_or(now) >= cutoff);
    if list.len() > 5000 {
        let drop = list.len() - 5000;
        list.drain(..drop);
    }
    let rows: Vec<Value> = list
        .iter()
        .map(|u| {
            let mut v = json!({ "agentId": u.agent_id, "cli": u.cli, "account": u.account, "folder": u.folder, "from": u.from, "to": u.to });
            if u.to.is_none() {
                v["last"] = json!(now);
            }
            v
        })
        .collect();
    let _ = crate::os::fs::write(use_file(), serde_json::to_string(&rows).unwrap_or_default());
}

#[allow(dead_code)]
pub fn start_use(agent_id: &str, cli: &str, account: &str, folder: &str) {
    end_use(agent_id);
    let mut list = uses_store().lock();
    let folder = crate::os::fs::canonicalize(folder).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| folder.to_string());
    list.push(Use { agent_id: agent_id.into(), cli: cli.into(), account: account.into(), folder, from: super::time::now_ms(), to: None });
    save_uses(&mut list);
}

pub fn end_use(agent_id: &str) {
    let mut list = uses_store().lock();
    let now = super::time::now_ms();
    let mut changed = false;
    for u in list.iter_mut().filter(|u| u.agent_id == agent_id && u.to.is_none()) {
        u.to = Some(now);
        changed = true;
    }
    if changed {
        save_uses(&mut list);
    }
}

pub fn uses() -> Vec<Use> {
    uses_store().lock().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_login_defaults_to_device_code_for_codex() {
        let x = spec("codex").unwrap();
        let m = x.web_login_methods();
        assert_eq!(m.first().map(|m| m.0), Some("device"));
        assert_eq!(x.login(m[0].0), "codex login --device-auth");
        assert!(m.iter().any(|m| m.0 == "browser"));
        // the desktop menu keeps its own order (the browser is on that machine)
        assert_eq!(x.login_methods.first().map(|m| m.0), Some("browser"));
        assert_eq!(spec("claude").unwrap().web_login_methods(), Vec::new());
    }

    #[test]
    fn limits() {
        let c = spec("claude").unwrap();
        assert!(c.is_limit_line("You've hit your limit · resets 3pm (Asia/Jakarta)"));
        assert!(!c.is_limit_line("You've hit your fast mode limit"));
        assert!(c.is_limit_line("Claude usage limit reached. Your limit will reset at 5pm"));
        assert_eq!(c.reset_in("You've hit your limit · resets 3pm (Asia/Jakarta)").as_deref(), Some("3pm (Asia/Jakarta)"));
        let x = spec("codex").unwrap();
        assert!(x.is_limit_line("You’ve hit your usage limit. Upgrade to Pro, or try again in 2 days 3 hours 5 minutes."));
        assert_eq!(x.reset_in("try again in 2 days 3 hours.").as_deref(), Some("in 2 days 3 hours"));
        let now = 1_700_000_000_000;
        assert_eq!(parse_reset("in 2 days 3 hours 5 minutes", now), Some(now + 2 * 86_400_000 + 3 * 3_600_000 + 5 * 60_000));
        assert_eq!(parse_reset("in 45m", now), Some(now + 45 * 60_000));
        assert!(parse_reset("3pm (Asia/Jakarta)", now).is_some_and(|t| t > now && t <= now + 86_400_000));
        assert_eq!(limit_lines("  ⎿  Error: quota exceeded\n\n"), vec!["quota exceeded".to_string()]);
    }

    fn at(y: i32, m: i32, d: i32, h: i32, mi: i32) -> i64 {
        super::super::time::local_ms(y, m, d, h, mi)
    }

    #[test]
    fn reset_schedules() {
        let r = |kind: &str, hour, minute, weekday, day| Reset { kind: kind.into(), hour, minute, weekday, day };
        // every day at 19:00: today's when it is still to come, else tomorrow's (also over the end of a month)
        assert_eq!(next_reset(&r("daily", 19, 0, 0, 1), at(2026, 11, 21, 10, 0)), Some(at(2026, 11, 21, 19, 0)));
        assert_eq!(next_reset(&r("daily", 19, 0, 0, 1), at(2026, 11, 21, 19, 0)), Some(at(2026, 11, 22, 19, 0)));
        assert_eq!(next_reset(&r("daily", 7, 30, 0, 1), at(2026, 11, 30, 8, 0)), Some(at(2026, 12, 1, 7, 30)));
        // every Saturday (5) at 19:00; 2026-11-21 is a Saturday
        assert_eq!(weekday_of(at(2026, 11, 21, 12, 0)), 5);
        assert_eq!(next_reset(&r("weekly", 19, 0, 5, 1), at(2026, 11, 21, 10, 0)), Some(at(2026, 11, 21, 19, 0)));
        assert_eq!(next_reset(&r("weekly", 19, 0, 5, 1), at(2026, 11, 21, 20, 0)), Some(at(2026, 11, 28, 19, 0)));
        assert_eq!(next_reset(&r("weekly", 9, 0, 0, 1), at(2026, 11, 21, 20, 0)), Some(at(2026, 11, 23, 9, 0)));
        // every month on a day; the 31st is the last day of a shorter month, and December leads into January
        assert_eq!(next_reset(&r("monthly", 0, 0, 0, 28), at(2026, 11, 21, 10, 0)), Some(at(2026, 11, 28, 0, 0)));
        assert_eq!(next_reset(&r("monthly", 0, 0, 0, 1), at(2026, 12, 5, 10, 0)), Some(at(2027, 1, 1, 0, 0)));
        assert_eq!(next_reset(&r("monthly", 6, 0, 0, 31), at(2027, 2, 1, 10, 0)), Some(at(2027, 2, 28, 6, 0)));
        assert_eq!(next_reset(&r("monthly", 6, 0, 0, 31), at(2028, 2, 1, 10, 0)), Some(at(2028, 2, 29, 6, 0)));
        assert_eq!(reset_text(&r("weekly", 19, 5, 0, 1)), "every Monday at 19:05");
        // as saved with an account, and read back
        let mut a = json!({"id": "x"});
        assert_eq!(reset_of(&a), None);
        set_reset(&mut a, Some(&r("monthly", 23, 59, 0, 15)));
        assert_eq!(reset_of(&a), Some(r("monthly", 23, 59, 0, 15)));
        set_reset(&mut a, None);
        assert_eq!(reset_of(&a), None);
    }

    /// Until when an account is limited: the earlier of what the CLI said and of its own schedule.
    #[test]
    fn limit_ends_at_the_earlier_time() {
        let hit = at(2026, 11, 21, 10, 0);
        let daily = json!({"kind": "daily", "hour": 19, "minute": 0});
        let base = |until: i64, reported: bool, reset: Value| json!({"id": "a", "limitedUntil": until, "limitedAt": hit, "limitReported": reported, "reset": reset});
        // no schedule: what the CLI said
        assert_eq!(limited_until(&base(at(2026, 11, 23, 9, 0), true, Value::Null)), Some(at(2026, 11, 23, 9, 0)));
        // the schedule is earlier than the CLI's time, and the other way round
        assert_eq!(limited_until(&base(at(2026, 11, 23, 9, 0), true, daily.clone())), Some(at(2026, 11, 21, 19, 0)));
        assert_eq!(limited_until(&base(at(2026, 11, 21, 15, 0), true, daily.clone())), Some(at(2026, 11, 21, 15, 0)));
        // the CLI named no time (an hour was assumed): the schedule alone
        assert_eq!(limited_until(&base(hit + DEFAULT_LIMIT_MS, false, daily.clone())), Some(at(2026, 11, 21, 19, 0)));
        // an account limited before schedules existed (no "limitedAt"): as it was
        assert_eq!(limited_until(&json!({"limitedUntil": 5, "reset": daily})), Some(5));
        assert_eq!(limited_until(&json!({"limitedUntil": null})), None);
        // the plan as the CLI last read it: full until its reset, or until the schedule after that reading
        let status = |read: i64, resets: i64| LoginStatus { limits: Some(Limits { at: Some(read), list: vec![PlanLimit { kind: "weekly".into(), percent: 100.0, resets_at: Some(resets) }] }), ..Default::default() };
        let plain = json!({"id": "a"});
        let scheduled = json!({"id": "a", "reset": {"kind": "daily", "hour": 19, "minute": 0}});
        let s = status(hit, at(2026, 11, 23, 9, 0));
        assert!(is_limited(&plain, &s, at(2026, 11, 22, 9, 0)));
        assert!(!is_limited(&plain, &s, at(2026, 11, 23, 9, 1)));
        assert!(is_limited(&scheduled, &s, at(2026, 11, 21, 18, 59)));
        assert!(!is_limited(&scheduled, &s, at(2026, 11, 21, 19, 1)));
    }
}

#[cfg(test)]
mod profile {
    /// A profile folder in a scratch HOME: `NX_HOME=/tmp/x cargo test -- --ignored profile_overlay`.
    #[test]
    #[ignore]
    fn profile_overlay() {
        let home = std::path::PathBuf::from(std::env::var("NX_HOME").unwrap());
        std::env::set_var("HOME", &home);
        std::env::set_var("NEXIMUS_ACCOUNTS_DIR", home.join("accounts"));
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        crate::os::fs::create_dir_all(home.join(".claude/projects")).unwrap();
        crate::os::fs::write(home.join(".claude/settings.json"), "{}").unwrap();
        crate::os::fs::write(home.join(".claude/.credentials.json"), "secret").unwrap();
        crate::os::fs::write(home.join(".claude.json"), r#"{"hasCompletedOnboarding":true,"theme":"dark","oauthAccount":{"emailAddress":"a@b"},"projects":{"/p":{"hasTrustDialogAccepted":true}}}"#).unwrap();
        let a = serde_json::json!({ "id": "claude-work-abc", "cli": "claude", "name": "Work", "builtin": false });
        let dir = super::prepare(&a, false).unwrap().unwrap();
        let link = crate::os::fs::read_link(dir.join("settings.json")).unwrap();
        assert_eq!(link, home.join(".claude/settings.json"));
        assert!(crate::os::fs::symlink_metadata(dir.join(".credentials.json")).is_err());
        let seeded: serde_json::Value = serde_json::from_str(&crate::os::fs::read_to_string(dir.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(seeded["theme"], "dark");
        assert!(seeded.get("oauthAccount").is_none());
        assert_eq!(seeded["projects"]["/p"]["hasTrustDialogAccepted"], true);
        assert_eq!(super::login_status(&a).logged_in, Some(false));
        println!("{}", super::shell_command(&a));
        let agy = serde_json::json!({ "id": "agy-x-1", "cli": "agy", "name": "X", "builtin": false });
        let l = super::launch_for(&agy, false);
        println!("agy prefix: {}", l.prefix);
        assert!(crate::os::fs::read_link(home.join("accounts/agy/agy-x-1/.claude")).is_ok());
    }
}

#[cfg(test)]
mod default_account {
    use super::*;

    /// The default account of a CLI, and an agent that was moved off it at a usage limit going back to it at its
    /// start once it is free again (in a data folder of its own).
    #[test]
    fn default_and_back_to_it() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-accounts-default-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let store = Store::open().unwrap();
        // agy: its built-in account has no readable login state, so nothing of this machine's logins is read. Only
        // the built-in account is ever started here: starting another one would make its profile folder (links to
        // the real home)
        ensure_defaults(&store);
        put(&store, &json!({"id": "agy-b", "cli": "agy", "name": "B", "builtin": false, "order": 1, "rotate": true, "createdAt": "2026-01-01"}));
        let id_of = |a: Option<Value>| a.map(|a| str_of(&a, "id").to_string());
        assert_eq!(id_of(default_of(&store, "agy")).as_deref(), Some("default-agy"));
        // another account is made the default, and an agent without an account of its own follows
        set_default(&store, "agy-b");
        assert_eq!(id_of(default_of(&store, "agy")).as_deref(), Some("agy-b"));
        assert!(is_default(&store, &get(&store, "agy-b").unwrap()) && !is_default(&store, &get(&store, "default-agy").unwrap()));
        assert_eq!(id_of(for_agent(&store, &json!({"id": "g0", "type": "agy"}), "agy")).as_deref(), Some("agy-b"));
        assert_eq!(id_of(default_of(&store, "codex")).as_deref(), Some("default-codex"), "each CLI has its own");
        set_default(&store, "default-agy");
        assert_eq!(id_of(default_of(&store, "agy")).as_deref(), Some("default-agy"));

        // moved to B at a limit: back to the default when it is free, not while it is limited
        let moved = json!({"id": "g1", "type": "agy", "folder": "/tmp", "account": "", "accountNow": "agy-b"});
        let by_hand = json!({"id": "g2", "type": "agy", "folder": "/tmp", "account": "agy-b"});
        let on_default = json!({"id": "g3", "type": "agy", "folder": "/tmp"});
        assert!(follows_default(&moved) && !follows_default(&by_hand));
        assert_eq!(id_of(home_of(&store, &moved, "agy")).as_deref(), Some("default-agy"));
        assert_eq!(id_of(for_agent(&store, &moved, "agy")).as_deref(), Some("agy-b"), "where it was moved to, for now");
        assert_eq!(id_of(home_of(&store, &by_hand, "agy")).as_deref(), Some("agy-b"));
        mark_limited(&store, "default-agy", Some(super::super::time::now_ms() + 3_600_000), "limit");
        assert!(return_target(&store, &moved, "agy").is_none(), "the default is still limited");
        let mut d = get(&store, "default-agy").unwrap();
        d["limitedUntil"] = json!(super::super::time::now_ms() - 1000);
        put(&store, &d);
        assert_eq!(id_of(return_target(&store, &moved, "agy")).as_deref(), Some("default-agy"));
        assert!(return_target(&store, &by_hand, "agy").is_none(), "it is on its own account");
        assert!(return_target(&store, &on_default, "agy").is_none(), "it is on the default already");
        // an agent tied to B and moved to the default at B's limit goes back to B, its home
        let tied = json!({"id": "g4", "type": "agy", "folder": "/tmp", "account": "agy-b", "accountNow": "default-agy"});
        assert_eq!(id_of(return_target(&store, &tied, "agy")).as_deref(), Some("agy-b"));

        // at its start the agent is put back, and that is told once
        store.put("agents", "g1", &moved);
        let login = agent_login(&store, &moved, "agy").unwrap();
        assert_eq!(login.account_id, "default-agy");
        let saved = store.items("agents").into_iter().find(|a| str_of(a, "id") == "g1").unwrap();
        assert_eq!((str_of(&saved, "account"), str_of(&saved, "accountNow")), ("", ""));
        assert_eq!(take_returned(), vec![("g1".to_string(), "Default".to_string())]);
        assert!(take_returned().is_empty());
        assert_eq!(running_account("g1").as_deref(), Some("default-agy"));
        agent_stopped("g1");
        // the one chosen by hand would start with its own account
        assert_eq!(id_of(for_agent(&store, &by_hand, "agy")).as_deref(), Some("agy-b"));
        assert!(take_returned().is_empty());
        // the agents of before: the account they were on becomes "for now", and they follow the default
        store.put("agents", "old1", &json!({"id": "old1", "type": "agy", "account": "agy-b"}));
        store.put("agents", "old2", &json!({"id": "old2", "type": "agy", "account": "agy-b", "autoSwitched": true}));
        store.put("agents", "old3", &json!({"id": "old3", "type": "agy"}));
        migrate_agent_accounts(&store);
        let after = |id: &str| store.items("agents").into_iter().find(|a| str_of(a, "id") == id).unwrap();
        for id in ["old1", "old2"] {
            let a = after(id);
            assert_eq!((str_of(&a, "account"), str_of(&a, "accountNow"), a.get("autoSwitched")), ("", "agy-b", None), "{id}");
            assert_eq!(id_of(return_target(&store, &a, "agy")).as_deref(), Some("default-agy"));
        }
        assert!(after("old3").get("accountNow").is_none());
        // only once: an agent tied to an account afterwards stays tied
        store.put("agents", "new1", &json!({"id": "new1", "type": "agy", "account": "agy-b"}));
        migrate_agent_accounts(&store);
        assert_eq!(str_of(&after("new1"), "account"), "agy-b");
        drop(store);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
