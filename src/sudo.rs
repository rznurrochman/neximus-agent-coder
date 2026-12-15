//! Root on this machine, as legacy/server/local-sudo.ts: the sudo password is typed in the app, checked once and
//! kept in memory only. sudo reads it from an askpass helper (never stdin), so stdin stays free for the program.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use parking_lot::Mutex;
use std::io::Write;
use crate::os::process::{Command, Stdio};
use std::sync::OnceLock;

static PASSWORD: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn password() -> &'static Mutex<Option<String>> {
    PASSWORD.get_or_init(|| Mutex::new(None))
}

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Why a sudo command did not run.
#[derive(Debug)]
pub enum SudoError {
    /// the password is needed (or was wrong): ask for it, then try again
    NeedsPassword(String),
    Failed(String),
}

impl std::fmt::Display for SudoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SudoError::NeedsPassword(m) | SudoError::Failed(m) => f.write_str(m),
        }
    }
}

pub fn user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "user".into())
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn has_sudo() -> bool {
    crate::agents::which("sudo").is_some()
}

pub fn typed() -> bool {
    password().lock().is_some()
}

pub fn forget() {
    *password().lock() = None;
}

/// An askpass script that prints the password from the environment (the file holds no secret). It lives in the
/// user's own runtime folder (0700), never in /tmp under a name anyone can guess: a file another user put there
/// first would be run by sudo with the password in its environment. One that is not exactly ours is replaced.
pub fn askpass() -> std::path::PathBuf {
    use std::io::Write;
    use crate::os::posix::fs::{MetadataExt, OpenOptionsExt};
    const SCRIPT: &str = "#!/bin/sh\nprintf '%s\\n' \"$NEXIMUS_SUDO_PASSWORD\"\n";
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|d| d.nx_is_dir()).unwrap_or_else(|| crate::store::home().join(".cache/neximus"));
    let _ = crate::os::fs::create_dir_all(&dir);
    let path = dir.join("neximus-askpass");
    let ours = crate::os::fs::symlink_metadata(&path).is_ok_and(|m| m.nx_is_file() && m.uid() == crate::os::uid() && m.mode() & 0o777 == 0o700)
        && crate::os::fs::read_to_string(&path).is_ok_and(|t| t == SCRIPT);
    if !ours {
        let _ = crate::os::fs::remove_file(&path);
        if let Ok(mut f) = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(&path) {
            let _ = f.write_all(SCRIPT.as_bytes());
        }
    }
    path
}

/// Checks a password with `sudo -v` and keeps it when it is right.
pub fn set_password(pw: &str) -> Result<(), String> {
    let out = Command::new("sudo")
        .args(["-k", "-A", "-v"])
        .env("SUDO_ASKPASS", askpass())
        .env("NEXIMUS_SUDO_PASSWORD", pw)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("sudo: {e}"))?;
    if out.status.success() {
        *password().lock() = Some(pw.to_string());
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("not in the sudoers") || err.contains("may not run sudo") {
            Err(format!("{} may not use sudo on this machine.", user()))
        } else {
            Err("Wrong password.".into())
        }
    }
}

/// Runs `program args` as root (or as `as_user`), with `stdin` fed to it. Blocks: call it off the UI thread.
pub fn run(program: &str, args: &[&str], stdin: Option<&str>, as_user: Option<&str>) -> Result<Output, SudoError> {
    let mut cmd = if is_root() && as_user.is_none() {
        Command::new(program)
    } else {
        let mut c = Command::new("sudo");
        // Without a typed password, -n: sudo fails at once when it needs one. With -A the askpass helper would hand
        // sudo an empty password, and each such try counts as a failed login (pam_faillock locks the account after
        // a few: the background probes of the Firewall, Proxy and Sites pages did exactly that).
        c.arg(if typed() { "-A" } else { "-n" });
        if let Some(u) = as_user {
            c.args(["-u", u]);
        }
        c.arg("--").arg(program);
        c.env("SUDO_ASKPASS", askpass());
        if let Some(pw) = password().lock().clone() {
            c.env("NEXIMUS_SUDO_PASSWORD", pw);
        }
        c
    };
    if is_root() && as_user.is_none() {
        cmd.args(args);
    } else {
        cmd.args(args);
    }
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| SudoError::Failed(format!("{program}: {e}")))?;
    if let (Some(text), Some(mut s)) = (stdin, child.stdin.take()) {
        let _ = s.write_all(text.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| SudoError::Failed(e.to_string()))?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let cleaned: String = stderr.lines().filter(|l| !l.starts_with("sudo: unable to resolve host")).collect::<Vec<_>>().join("\n");
    if !out.status.success() && (cleaned.contains("a password is required") || cleaned.contains("incorrect password") || cleaned.contains("no askpass program") || cleaned.contains("Sorry, try again") || (cleaned.starts_with("sudo: ") && !typed())) {
        return Err(SudoError::NeedsPassword(format!("This needs the sudo password of {}.", user())));
    }
    Ok(Output { code: out.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: cleaned })
}

/// Asks for the sudo password in a dialog (UI thread). True when it was typed and is right.
pub fn ask(reason: &str) -> bool {
    loop {
        let Some(pw) = crate::views::prompt_password("sudo password", reason) else { return false };
        match set_password(&pw) {
            Ok(()) => return true,
            Err(e) => crate::views::toast_error(&e),
        }
    }
}

/// The typed password, for a program that runs sudo itself (a bridge, a terminal).
pub fn password_typed() -> Option<String> {
    password().lock().clone()
}
