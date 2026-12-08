//! Desktop notifications of the guard with buttons (notify-send --action, libnotify 0.7.10+). The engine runs
//! without a window (in the terminal daemon), so it does not go through Raven. Each notification waits in its own
//! thread for the click; at most a few wait at once.
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static WAITING: AtomicUsize = AtomicUsize::new(0);
const MAX_WAITING: usize = 3;

pub fn available() -> bool {
    crate::agents::which("notify-send").is_some()
}

/// The arguments of notify-send (without the program).
pub fn args(summary: &str, body: &str, critical: bool, actions: &[(&str, &str)]) -> Vec<String> {
    let mut a = vec![
        "--app-name=Neximus Guard".to_string(),
        format!("--urgency={}", if critical { "critical" } else { "normal" }),
        "--icon=dialog-warning".into(),
        "--expire-time=60000".into(),
    ];
    if !actions.is_empty() {
        a.push("--wait".into());
        for (key, label) in actions {
            a.push(format!("--action={key}={label}"));
        }
    }
    a.push("--".into());
    a.push(summary.to_string());
    a.push(body.to_string());
    a
}

/// Shows a notification; `on_action` gets the key of the button clicked (never called when it is dismissed).
pub fn send(summary: &str, body: &str, critical: bool, actions: &[(&str, &str)], on_action: impl FnOnce(&str) + Send + 'static) {
    if !available() {
        return;
    }
    let a = args(summary, body, critical, actions);
    if actions.is_empty() {
        let _ = Command::new("notify-send").args(&a).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|mut c| std::thread::spawn(move || c.wait()));
        return;
    }
    if WAITING.load(Ordering::Relaxed) >= MAX_WAITING {
        let plain: Vec<String> = a.into_iter().filter(|x| x != "--wait" && !x.starts_with("--action=")).collect();
        let _ = Command::new("notify-send").args(&plain).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|mut c| std::thread::spawn(move || c.wait()));
        return;
    }
    WAITING.fetch_add(1, Ordering::Relaxed);
    std::thread::spawn(move || {
        let out = Command::new("notify-send").args(&a).stdin(Stdio::null()).stderr(Stdio::null()).output();
        WAITING.fetch_sub(1, Ordering::Relaxed);
        if let Ok(o) = out {
            let key = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !key.is_empty() {
                on_action(&key);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn arguments() {
        let a = super::args("RAM 96%", "-j99 cargo uses 6 GB", true, &[("pause", "Pause"), ("kill", "Kill…")]);
        assert!(a.contains(&"--wait".to_string()));
        assert!(a.contains(&"--action=pause=Pause".to_string()));
        assert!(a.contains(&"--urgency=critical".to_string()));
        // the texts come after --, so a body starting with a dash is not an option
        let dd = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(&a[dd + 1..], &["RAM 96%", "-j99 cargo uses 6 GB"]);
        assert!(!super::args("a", "b", false, &[]).contains(&"--wait".to_string()));
    }
}
