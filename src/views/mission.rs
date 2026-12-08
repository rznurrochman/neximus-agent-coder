//! What the Workspace dashboard's agent cards show besides their state: the last line a CLI printed, the git branch
//! and changed files of its folder (git runs in a thread, at most every 20 s per folder), how long it has been
//! working or waiting, and the reply box of an agent that waits for you.
use crate::app;
use crate::rt;
use crate::term::{Activity, State};
use crate::ui::{self, find};
use raven::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mood {
    Waiting,
    Working,
    Idle,
    Crashed,
    Off,
}

#[derive(Clone, Debug, Default)]
pub struct Git {
    pub branch: String,
    pub changed: usize,
}

#[derive(Default)]
struct St {
    /// when an agent started working / waiting (for "working 4m", "waits 2m")
    since: HashMap<String, (Mood, Instant)>,
    git: HashMap<String, (Git, Instant)>,
    git_pending: HashSet<String>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn mood(id: &str) -> Mood {
    app::with(|a| match a.manager.session(id) {
        Some(s) if s.state() == State::Running || s.state() == State::Stopping => match s.activity() {
            Some(Activity::Working) => Mood::Working,
            Some(Activity::Waiting) => Mood::Waiting,
            _ => Mood::Idle,
        },
        Some(s) if s.state() == State::Exited && s.exit_code.lock().is_some_and(|c| c != 0) => Mood::Crashed,
        _ => Mood::Off,
    })
}

/// The last line a CLI printed that says something: not a frame of its interface (box lines, the prompt, hints).
pub fn last_line(id: &str) -> String {
    let Some(s) = app::with(|a| a.manager.session(id)) else { return String::new() };
    let text = s.text(60);
    pick_line(&text)
}

fn pick_line(text: &str) -> String {
    let frame = |c: char| "─│╭╮╰╯┌┐└┘├┤┬┴┼═║╔╗╚╝▌▐█▀▄░▒▓━┃ ".contains(c);
    for line in text.lines().rev() {
        let t = line.trim_matches(|c: char| frame(c) || c.is_whitespace());
        if t.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
            continue;
        }
        let lower = t.to_lowercase();
        if lower.starts_with("? for shortcuts") || lower.contains("esc to interrupt") || lower.starts_with('>') && t.len() < 3 {
            continue;
        }
        let t: String = t.chars().take(160).collect();
        return t;
    }
    String::new()
}

pub fn git(folder: &str) -> Option<Git> {
    if folder.is_empty() {
        return None;
    }
    let (cached, stale) = st(|s| {
        let c = s.git.get(folder).cloned();
        let stale = c.as_ref().is_none_or(|(_, t)| t.elapsed() > Duration::from_secs(20)) && !s.git_pending.contains(folder);
        if stale {
            s.git_pending.insert(folder.to_string());
        }
        (c.map(|c| c.0), stale)
    });
    if stale {
        let f = folder.to_string();
        std::thread::spawn(move || {
            let run = |args: &[&str]| {
                // (reading only: a folder owned by another user, e.g. root, is read anyway)
                crate::os::process::Command::new("git").envs(crate::agents::git_trust_env())
                    .args(["-c", "safe.directory=*"])
                    .arg("-C")
                    .arg(&f)
                    .args(args)
                    .stdin(crate::os::process::Stdio::null())
                    .stderr(crate::os::process::Stdio::null())
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            };
            let branch = run(&["symbolic-ref", "--short", "-q", "HEAD"]).or_else(|| run(&["rev-parse", "--short", "HEAD"])).map(|s| s.trim().to_string()).unwrap_or_default();
            let changed = if branch.is_empty() { 0 } else { run(&["status", "--porcelain", "--untracked-files=normal"]).map(|s| s.lines().count()).unwrap_or(0) };
            rt::post(move || {
                st(|s| {
                    s.git_pending.remove(&f);
                    s.git.insert(f, (Git { branch, changed }, Instant::now()));
                })
            });
        });
    }
    cached
}

fn ago(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else {
        format!("{}h {}m", s / 3600, s / 60 % 60)
    }
}

pub fn init() {
    rt::on_arg("mission.reply", |id, _| reply(id));
}

pub fn reply(id: &str) {
    let input = w(&format!("mission.reply.{id}"));
    let text = ui::input_text(input);
    if text.trim().is_empty() {
        return;
    }
    let Some(s) = app::with(|a| a.manager.session(id)).filter(|s| s.is_live()) else {
        return crate::views::toast_error("The agent is not running any more.");
    };
    s.write(format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).as_bytes());
    let s2 = s.clone();
    rt::later(0.15, move || s2.write(b"\r"));
    ui::set_input_text(input, "");
    crate::views::toast("Sent");
}

/// How long an agent has been in its state ("waits 2m", "working 14m").
pub fn since(id: &str) -> String {
    let m = mood(id);
    let now = Instant::now();
    let d = st(|s| {
        let e = s.since.entry(id.to_string()).or_insert((m, now));
        if e.0 != m {
            *e = (m, now);
        }
        now.duration_since(e.1)
    });
    ago(d)
}

#[cfg(test)]
mod tests {
    #[test]
    fn last_meaningful_line() {
        let screen = "Do you want to run the migrations?\n╭──────────────╮\n│ >            │\n╰──────────────╯\n  ? for shortcuts\n";
        assert_eq!(super::pick_line(screen), "Do you want to run the migrations?");
        assert_eq!(super::pick_line("\n\n"), "");
        assert_eq!(super::pick_line("│ Running tests… 42 passed │"), "Running tests… 42 passed");
    }
}
