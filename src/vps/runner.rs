//! The live run: its state (saved in "vps_runs" after every change, so it survives a restart), the script of a step,
//! and the blocking work a worker thread does: detect the distro, send a step's script (over a libssh2 connection,
//! never typed), start it in the terminal of Neximus (where the user can answer sudo), wait for its end marker,
//! and test a new login before a lock-down.
use super::distro::{self, Family, OsRelease};
use super::plan::PlannedStep;
use super::template::{self, StepKind};
use crate::remote::ssh::{self, ConnectError, Login};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    #[default]
    Pending,
    Running,
    Done,
    /// its check said it was already done
    AlreadyDone,
    Skipped,
    Failed,
}

impl Status {
    pub fn icon(self) -> &'static str {
        match self {
            Status::Pending => "○",
            Status::Running => "◐",
            Status::Done => "✓",
            Status::AlreadyDone => "✓",
            Status::Skipped => "⤼",
            Status::Failed => "✗",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Running => "running",
            Status::Done => "done",
            Status::AlreadyDone => "already done",
            Status::Skipped => "skipped",
            Status::Failed => "failed",
        }
    }
    /// The tone of its colour (see panel::tone).
    pub fn tone(self) -> &'static str {
        match self {
            Status::Done | Status::AlreadyDone => "good",
            Status::Failed => "bad",
            Status::Running => "warn",
            Status::Skipped => "dim",
            Status::Pending => "muted",
        }
    }
    pub fn finished(self) -> bool {
        matches!(self, Status::Done | Status::AlreadyDone | Status::Skipped)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunStep {
    #[serde(flatten)]
    pub step: PlannedStep,
    #[serde(default)]
    pub status: Status,
    /// the output of its last attempt, secrets masked
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
}

/// How Neximus logs in (before the lock-down: as given; after: the new user, port and key).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Target {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub identity_file: String,
    #[serde(default)]
    pub password_enc: String,
    #[serde(default)]
    pub known_host_key: String,
}

impl Target {
    /// As a server of the "servers" collection (what remote::ssh connects to).
    pub fn server_json(&self) -> Value {
        json!({"id": self.server_id, "name": self.name, "protocol": "ssh", "host": self.host, "port": self.port, "username": self.user,
            "identityFile": self.identity_file, "passwordEnc": self.password_enc, "knownHostKey": self.known_host_key, "args": "", "remoteCommand": ""})
    }
    pub fn label(&self) -> String {
        format!("{}@{}{}", self.user, self.host, if self.port == 22 { String::new() } else { format!(":{}", self.port) })
    }
}

/// The login the lock-down leaves.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NewLogin {
    pub user: String,
    pub port: u16,
    /// the private key of this machine that matches the user's public key (empty: ssh-agent / default keys)
    #[serde(default)]
    pub private_key: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunStatus {
    #[default]
    Ready,
    Running,
    Paused,
    Failed,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub created_at: String,
    pub updated_at: String,
    pub title: String,
    pub template_names: Vec<String>,
    #[serde(default)]
    pub template_ids: Vec<String>,
    pub family: Option<Family>,
    #[serde(default)]
    pub distro: String,
    pub target: Target,
    /// the target as it was before the run (for the report)
    #[serde(default)]
    pub original: Target,
    #[serde(default)]
    pub new_login: Option<NewLogin>,
    /// the values of the form (no secrets)
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    /// secret key -> encrypted value ("nx1:...", crate::secrets)
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// secret key -> its label
    #[serde(default)]
    pub secret_labels: BTreeMap<String, String>,
    pub steps: Vec<RunStep>,
    #[serde(default)]
    pub status: RunStatus,
    #[serde(default)]
    pub message: String,
    /// what was done after the run (server saved, monitor...)
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub finished_at: String,
}

impl Run {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    pub fn from_json(v: &Value) -> Option<Run> {
        let mut r: Run = serde_json::from_value(v.clone()).ok()?;
        // a step that was running when Neximus closed starts over (its check skips it when it finished)
        for s in &mut r.steps {
            if s.status == Status::Running {
                s.status = Status::Pending;
                s.error = "Neximus closed while it ran.".into();
            }
        }
        if r.status == RunStatus::Running {
            r.status = RunStatus::Paused;
        }
        Some(r)
    }
    pub fn secret_keys(&self) -> BTreeSet<String> {
        self.secrets.keys().cloned().collect()
    }
    /// The first step that still has to run.
    pub fn next_index(&self) -> Option<usize> {
        self.steps.iter().position(|s| !s.status.finished())
    }
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let c = |f: &dyn Fn(Status) -> bool| self.steps.iter().filter(|s| f(s.status)).count();
        (c(&|s| matches!(s, Status::Done | Status::AlreadyDone)), c(&|s| s == Status::Failed), c(&|s| s == Status::Skipped), c(&|s| matches!(s, Status::Pending | Status::Running)))
    }
    /// Has a test-login step passed (the lock-down may run)?
    pub fn login_tested(&self, before: usize) -> bool {
        self.steps[..before].iter().any(|s| s.step.kind == StepKind::TestLogin && s.status == Status::Done)
    }
    /// The ports the finished steps opened.
    pub fn open_ports(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in self.steps.iter().filter(|s| matches!(s.status, Status::Done | Status::AlreadyDone)) {
            for p in &s.step.ports {
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        // a lock-down that moved SSH closes the old port
        if let Some(l) = self.steps.iter().find(|s| s.step.id == "ssh-lockdown" && matches!(s.status, Status::Done | Status::AlreadyDone)) {
            let cur = format!("{}/tcp", self.values.get("current_ssh_port").cloned().unwrap_or_default());
            if !l.step.ports.contains(&cur) {
                out.retain(|p| *p != cur);
            }
        }
        out
    }
    pub fn uses(&self, template: &str) -> bool {
        self.steps.iter().any(|s| s.step.template == template && matches!(s.status, Status::Done | Status::AlreadyDone))
    }
}

// ---------- the script of a step ----------

/// A short random id (for markers and file names).
pub fn nonce() -> String {
    crate::agents::uuid().replace('-', "").chars().take(10).collect()
}

/// The script sent for a step: it prints a START marker, runs the check (and stops with SKIP when the step is
/// already done), then the commands with `set -eo pipefail`, and an RC marker with their exit code. It deletes
/// itself. The markers are printed with printf arguments, so the script's text never contains them whole.
pub fn step_script(nonce: &str, index: usize, name: &str, cmd: &str, check: &str) -> String {
    let tag = format!("{nonce}:{index}");
    let check_block = if check.trim().is_empty() {
        String::new()
    } else {
        format!("nx_check() {{\n:\n{check}\n}}\nif ( nx_check ) >/dev/null 2>&1; then\n  printf '\\n__NX:%s:SKIP__\\n' '{tag}'\n  exit 0\nfi\n")
    };
    format!(
        "#!/bin/bash\n# Neximus VPS setup, step {n}: {name}\ntrap 'rm -f \"$0\"' EXIT\nexport DEBIAN_FRONTEND=noninteractive\nexport PATH=\"$PATH:/usr/local/sbin:/usr/sbin:/sbin\"\nprintf '\\n__NX:%s:START__\\n' '{tag}'\n{check_block}(\nset -eo pipefail\n{cmd}\n)\nrc=$?\nprintf '\\n__NX:%s:RC=%d__\\n' '{tag}' \"$rc\"\nexit $rc\n",
        n = index + 1,
        name = name.replace('\n', " "),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Code(i32),
    Skip,
}

/// The end marker of a step in the terminal's text.
pub fn find_outcome(text: &str, nonce: &str, index: usize) -> Option<Outcome> {
    let tag = format!("__NX:{nonce}:{index}:");
    let mut found = None;
    for line in text.lines() {
        let Some(at) = line.find(&tag) else { continue };
        let rest = &line[at + tag.len()..];
        if rest.starts_with("SKIP__") {
            found = Some(Outcome::Skip);
        } else if let Some(r) = rest.strip_prefix("RC=") {
            if let Some(code) = r.split("__").next().and_then(|c| c.trim().parse().ok()) {
                found = Some(Outcome::Code(code));
            }
        }
    }
    found
}

/// The output between a step's START and its end marker (the last 400 lines).
pub fn extract_log(text: &str, nonce: &str, index: usize) -> String {
    let tag = format!("__NX:{nonce}:{index}:");
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().rposition(|l| l.contains(&format!("{tag}START__"))).map(|i| i + 1).unwrap_or(0);
    let end = lines.iter().rposition(|l| l.contains(&tag) && !l.contains("START__")).unwrap_or(lines.len());
    let body = if start <= end { &lines[start..end] } else { &lines[..0] };
    let body: Vec<&str> = body.iter().rev().take(400).rev().copied().collect();
    body.join("\n").trim_matches('\n').to_string()
}

// ---------- the blocking work (worker threads) ----------

/// What a step runs in: the terminal session of the run.
pub trait Terminal: Send + Sync {
    fn write(&self, data: &[u8]);
    fn text(&self, lines: usize) -> String;
    fn alive(&self) -> bool;
}

impl Terminal for crate::term::Session {
    fn write(&self, data: &[u8]) {
        crate::term::Session::write(self, data)
    }
    fn text(&self, lines: usize) -> String {
        crate::term::Session::text(self, lines)
    }
    fn alive(&self) -> bool {
        self.is_live()
    }
}

/// Logs in to the run's target (its host key was confirmed when the distro was detected).
pub fn connect(target: &Target) -> Result<ssh::Conn, ConnectError> {
    let server = target.server_json();
    let login = Login::saved(&server, None).map_err(ConnectError::Failed)?;
    ssh::connect(&server, &login)
}

#[derive(Clone, Debug)]
pub struct Detected {
    pub os: OsRelease,
    pub family: Result<Family, String>,
    pub fingerprint: String,
    pub user: String,
    pub uid: String,
    pub sudo: bool,
}

/// Reads /etc/os-release over SSH. `trust`: a host key fingerprint the user just confirmed.
pub fn detect(target: &Target, trust: Option<String>) -> Result<Detected, ConnectError> {
    let server = target.server_json();
    let login = Login::saved(&server, trust).map_err(ConnectError::Failed)?;
    let c = ssh::connect(&server, &login)?;
    let fp = c.session.host_key().map(|(b, _)| crate::remote::hash::fingerprint(b)).unwrap_or_default();
    let out = c.exec("sh -c 'cat /etc/os-release 2>/dev/null || cat /usr/lib/os-release 2>/dev/null; echo __NXSPLIT__; id -un; id -u; command -v sudo >/dev/null && echo sudo'", Duration::from_secs(20)).map_err(ConnectError::Failed)?;
    let (os_text, rest) = out.stdout.split_once("__NXSPLIT__").unwrap_or((&out.stdout, ""));
    let mut it = rest.lines().map(str::trim).filter(|l| !l.is_empty());
    let user = it.next().unwrap_or("").to_string();
    let uid = it.next().unwrap_or("").to_string();
    let sudo = it.next() == Some("sudo");
    let os = distro::parse_os_release(os_text);
    let family = if os.id.is_empty() { Err("The server has no /etc/os-release: its distro cannot be detected.".to_string()) } else { distro::family_of(&os) };
    Ok(Detected { os, family, fingerprint: fp, user, uid, sudo })
}

/// Sends a step's script to ~/.neximus-vps (mode 0700 folder, 0600 file). Returns its path.
pub fn upload(target: &Target, file: &str, script: &str) -> Result<String, String> {
    let c = connect(target).map_err(|e| e.to_string())?;
    // through sh, whatever the login shell (fish, zsh...)
    let out = c.exec_input(&format!("sh -c 'umask 077; mkdir -p \"$HOME/.neximus-vps\" && cat > \"$HOME/.neximus-vps/{file}\" && echo \"$HOME\"'"), Some(script.as_bytes()), Duration::from_secs(30))?;
    if out.code != 0 {
        return Err(format!("Could not send the step's script: {}", out.stderr.trim()));
    }
    let home = out.stdout.trim().lines().last().unwrap_or("").trim().to_string();
    if !home.starts_with('/') {
        return Err("Could not find the home folder on the server.".into());
    }
    Ok(format!("{}/.neximus-vps/{file}", home.trim_end_matches('/')))
}

/// Runs an uploaded script in the terminal and waits for its end marker. Returns the outcome and the log.
pub fn run_in_terminal(term: &dyn Terminal, path: &str, as_root: bool, nonce: &str, index: usize, cancel: &AtomicBool) -> Result<(Outcome, String), String> {
    let line = format!(" {}bash {}\r", if as_root { "" } else { "sudo " }, path);
    term.write(line.as_bytes());
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let text = term.text(6000);
        if let Some(o) = find_outcome(&text, nonce, index) {
            return Ok((o, extract_log(&text, nonce, index)));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped from Neximus (the command may still run in the terminal).".into());
        }
        if !term.alive() {
            return Err("The terminal session ended.".into());
        }
    }
}

/// Opens a NEW connection as the new user (key, or the user's password) on the new port: the safety check before
/// a lock-down. Returns what the server said.
pub fn test_login(target: &Target, new: &NewLogin, password: Option<String>) -> Result<String, String> {
    let t = Target { server_id: String::new(), name: String::new(), host: target.host.clone(), port: new.port, user: new.user.clone(), identity_file: String::new(), password_enc: String::new(), known_host_key: target.known_host_key.clone() };
    let server = t.server_json();
    let login = if !new.private_key.is_empty() {
        Login { key_only: Some((crate::remote::server::expand_home(&new.private_key), None)), ..Default::default() }
    } else {
        Login { password: password.unwrap_or_default(), ..Default::default() }
    };
    let c = match ssh::connect(&server, &login) {
        Ok(c) => c,
        Err(ConnectError::HostKey(k)) => return Err(format!("The server answered on port {} with another host key ({}): not locking down.", new.port, k.fingerprint)),
        Err(e) => return Err(format!("A new login as {}@{} on port {} failed: {e}", new.user, target.host, new.port)),
    };
    let out = c.exec("id -un; id -nG", Duration::from_secs(15))?;
    let mut lines = out.stdout.lines();
    let who = lines.next().unwrap_or("").trim().to_string();
    let groups = lines.next().unwrap_or("").trim().to_string();
    if who != new.user {
        return Err(format!("The new login answered as \"{who}\", not {}.", new.user));
    }
    if !groups.split_whitespace().any(|g| g == "sudo" || g == "wheel") {
        return Err(format!("{who} logs in, but is not in the sudo / wheel group ({groups}): not locking down."));
    }
    Ok(format!("Logged in as {who} on port {} with {} (groups: {groups}).", new.port, if new.private_key.is_empty() { "the password / ssh-agent".to_string() } else { new.private_key.clone() }))
}

/// A step's command and check with the secrets filled in, and the secret values (to mask in logs).
pub fn fill(step: &PlannedStep, secrets: &BTreeMap<String, String>) -> (String, String, Vec<String>) {
    let keys: BTreeSet<String> = secrets.keys().cloned().collect();
    let f = |k: &str| secrets.get(k).cloned().unwrap_or_default();
    let values: Vec<String> = secrets.values().cloned().collect();
    (template::fill_secrets(&step.cmd, &keys, &f), template::fill_secrets(&step.check, &keys, &f), values)
}

/// A generated password: 24 letters and digits.
pub fn generate_password() -> String {
    let mut b = [0u8; 64];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    b.iter().filter(|x| (**x as usize) < 256 - 256 % A.len()).take(24).map(|x| A[*x as usize % A.len()] as char).collect()
}
