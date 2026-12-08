//! The Git menu, GitKraken-like (legacy/server/git.ts, git-kit.ts, github.ts and public/js/gitk/). This file runs
//! the system's own `git` in a repository (as the user the repository belongs to: an agent's "Run as") and reads
//! what it prints: the status, branches, tags, remotes and stashes, the log, commits, diffs, file history and blame.
//! Everything here blocks: the views call it from a thread and hand the result back with `rt::post`.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod bulk;
pub mod dialogs;
pub mod diff;
pub mod github;
pub mod overlay;
pub mod graph;
pub mod manage;
pub mod rows;
pub mod view;

use std::io::{Read, Write};
use crate::os::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const QUICK: Duration = Duration::from_secs(30);
pub const NETWORK: Duration = Duration::from_secs(300);
const MAX_FILES: usize = 3000;
const MAX_DIFF: usize = 600 * 1024;
pub const LOG_PAGE: usize = 400;
const RS: char = '\x1e';
const US: char = '\0';

/// Where git runs: the repository folder, and the user it belongs to when that is not us.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub folder: String,
    pub run_as: String,
}

/// Why a command failed.
#[derive(Clone, Debug)]
pub enum Fail {
    /// git runs as another user through sudo, and sudo wants the password
    Sudo(String),
    Msg(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Sudo(m) | Fail::Msg(m) => f.write_str(m),
        }
    }
}

impl From<String> for Fail {
    fn from(s: String) -> Fail {
        Fail::Msg(s)
    }
}

impl From<&str> for Fail {
    fn from(s: &str) -> Fail {
        Fail::Msg(s.to_string())
    }
}

pub type R<T> = Result<T, Fail>;

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Default)]
pub struct Opts<'a> {
    pub stdin: Option<&'a str>,
    pub timeout: Option<Duration>,
    pub env: Vec<(String, String)>,
}

pub fn find_git() -> Option<String> {
    crate::agents::which("git")
}

/// Runs a program with a time limit; stdout and stderr are read while it runs.
fn run_process(mut cmd: Command, stdin: Option<&str>, timeout: Duration) -> Result<Proc, String> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("git: {e}"))?;
    if let (Some(text), Some(mut s)) = (stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || {
            let _ = s.write_all(text.as_bytes());
        });
    }
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_end(&mut b);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_end(&mut b);
        }
        b
    });
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git took longer than {} s and was stopped.", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    Ok(Proc { code, stdout, stderr })
}

fn home_of(user: &str) -> Option<String> {
    let name = std::ffi::CString::new(user).ok()?;
    unsafe {
        let pw = libc::getpwnam(name.as_ptr());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned())
    }
}

/// Runs git in the target. A failing git is not an error here (see `ok`).
pub fn run(t: &Target, args: &[&str], o: &Opts) -> R<Proc> {
    let Some(git) = find_git() else {
        return Err(Fail::Msg("git was not found on this machine. Install it (and restart Neximus).".into()));
    };
    // no terminal to ask in; English messages, which hint() reads; no background index refresh under our feet
    let mut vars: Vec<(String, String)> = vec![("GIT_TERMINAL_PROMPT".into(), "0".into()), ("GIT_OPTIONAL_LOCKS".into(), "0".into()), ("LC_ALL".into(), "C".into()), ("LANGUAGE".into(), "C".into())];
    vars.extend(o.env.iter().cloned());
    // (the folders of the agents are trusted: see agents::git_trust_env)
    vars.extend(crate::agents::git_trust_env());
    let me = crate::sudo::user();
    let other = !t.run_as.is_empty() && t.run_as != me;
    let timeout = o.timeout.unwrap_or(QUICK);
    if !other {
        let mut cmd = Command::new(&git);
        cmd.args(args).current_dir(&t.folder);
        for (k, v) in &vars {
            cmd.env(k, v);
        }
        return run_process(cmd, o.stdin, timeout).map_err(Fail::Msg);
    }
    // sudo hands the program a clean environment: the variables go through env, with that user's HOME
    let mut list: Vec<String> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    if let Some(h) = home_of(&t.run_as) {
        list.push(format!("HOME={h}"));
    }
    list.push("git".into());
    list.push("-C".into());
    list.push(t.folder.clone());
    list.extend(args.iter().map(|a| a.to_string()));
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    match crate::sudo::run("env", &refs, o.stdin, Some(&t.run_as)) {
        Ok(out) => Ok(Proc { code: out.code, stdout: out.stdout, stderr: out.stderr }),
        Err(crate::sudo::SudoError::NeedsPassword(m)) => Err(Fail::Sudo(m)),
        Err(crate::sudo::SudoError::Failed(m)) => Err(Fail::Msg(m)),
    }
}

pub fn run0(t: &Target, args: &[&str]) -> R<Proc> {
    run(t, args, &Opts::default())
}

pub fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// What a failed git command most likely means, in the user's terms.
pub fn hint(stderr: &str) -> String {
    let s = stderr.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| s.contains(&w.to_lowercase()));
    if any(&["terminal prompts disabled", "could not read username", "could not read password", "authentication failed", "permission denied (publickey"]) {
        return "\n\nThe remote wants a login that git could not give by itself. Set up a credential helper or an SSH key (in ssh-agent, or without a passphrase) so that \"git push\" works in a terminal on this machine without asking, or connect GitHub, then try again.".into();
    }
    if any(&["host key verification failed"]) {
        return "\n\nThe SSH host key of the remote is not known yet. Connect to it once in a terminal (e.g. \"git fetch\") and accept the key.".into();
    }
    if any(&["dubious ownership"]) {
        return "\n\nThis folder belongs to another user. Set \"Run as\" on the agent to that user, or mark the folder as safe with the command git shows above.".into();
    }
    if any(&["please tell me who you are", "user.email", "empty ident"]) {
        return "\n\nGit does not know who you are yet. Run:  git config --global user.name \"Your Name\"  and  git config --global user.email you@example.com".into();
    }
    if any(&["non-fast-forward", "fetch first", "[rejected]"]) {
        return "\n\nThe remote has commits you do not have yet: pull first, then push.".into();
    }
    if any(&["not possible to fast-forward", "divergent branches", "need to specify how to reconcile"]) {
        return "\n\nYour branch and the remote both have new commits. Pull with \"Merge\" or \"Rebase\" instead of \"Fast-forward only\".".into();
    }
    if stderr.contains("CONFLICT") || any(&["automatic merge failed", "could not apply"]) {
        return "\n\nThere are conflicts. Resolve them in the files (or in the agent's terminal), then commit.".into();
    }
    if any(&["cannot do a partial commit during a merge"]) {
        return "\n\nA merge is in progress: tick all files to finish it with this commit.".into();
    }
    String::new()
}

/// Like `run`, but a failing command is an error with git's own words and a hint.
pub fn ok(t: &Target, args: &[&str], o: &Opts) -> R<String> {
    let res = run(t, args, o)?;
    let sep = if !res.stdout.is_empty() && !res.stdout.ends_with('\n') && !res.stderr.is_empty() { "\n" } else { "" };
    let output = format!("{}{sep}{}", res.stdout, res.stderr);
    if res.code != 0 {
        let lines = last_lines(&output, 12);
        let what = if lines.is_empty() { format!("git {} failed (exit code {}).", args.first().unwrap_or(&""), res.code) } else { lines };
        return Err(Fail::Msg(format!("{what}{}", hint(&output))));
    }
    Ok(output.trim().to_string())
}

pub fn ok0(t: &Target, args: &[&str]) -> R<String> {
    ok(t, args, &Opts::default())
}

fn ok_in(t: &Target, args: &[&str], stdin: &str) -> R<String> {
    ok(t, args, &Opts { stdin: Some(stdin), ..Default::default() })
}

fn fail_of(res: &Proc) -> Fail {
    Fail::Msg(format!("{}{}", last_lines(&res.stderr, 12), hint(&res.stderr)))
}

/// A path of the repository, whatever folder git runs in, with no wildcards.
pub fn spec(file: &str) -> String {
    format!(":(top,literal){file}")
}

// ---------- names the user typed or picked ----------

fn s_of(value: &str, what: &str) -> R<String> {
    let s = value.trim();
    if s.is_empty() || s.contains('\0') || s.contains('\n') || s.contains('\r') {
        return Err(format!("Which {what}?").into());
    }
    Ok(s.to_string())
}

/// A ref or commit name the user picked: never something git could read as an option.
pub fn ref_name(value: &str, what: &str) -> R<String> {
    let s = s_of(value, what)?;
    if s.starts_with('-') {
        return Err(format!("\"{s}\" is not a valid {what}.").into());
    }
    Ok(s)
}

/// A new branch or tag name, checked by git's own rules (check-ref-format).
pub fn new_name(value: &str, what: &str) -> R<String> {
    let s = s_of(value, what)?;
    let bad_char = s.chars().any(|c| c.is_whitespace() || "~^:?*[\\".contains(c));
    if s.starts_with('-') || bad_char || s.contains("..") || s.contains("@{") || s.contains("//") || s.starts_with('/') || s.ends_with('/') || s.ends_with(".lock") || s.ends_with('.') {
        return Err(format!("\"{s}\" is not a valid {what} name.").into());
    }
    Ok(s)
}

pub fn sha_of(value: &str) -> R<String> {
    let s = value.trim();
    if s.len() < 4 || s.len() > 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Which commit?".into());
    }
    Ok(s.to_string())
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

// ---------- status ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitFile {
    pub path: String,
    pub from: Option<String>,
    /// one letter each, as `git status --short`: M A D R C U, "?" untracked, "." unchanged
    pub index: char,
    pub worktree: char,
    pub untracked: bool,
    pub conflict: bool,
}

impl GitFile {
    pub fn letter(&self) -> char {
        if self.conflict {
            'U'
        } else if self.untracked {
            '?'
        } else if self.worktree != '.' {
            self.worktree
        } else {
            self.index
        }
    }
    pub fn is_unstaged(&self) -> bool {
        !self.conflict && (self.untracked || self.worktree != '.')
    }
    pub fn is_staged(&self) -> bool {
        !self.conflict && !self.untracked && self.index != '.' && self.index != '?'
    }
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub repo: bool,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub merging: bool,
    pub files: Vec<GitFile>,
    pub more: usize,
    pub remotes: Vec<String>,
    pub identity: bool,
}

/// `git status --porcelain=v2 --branch -z`
pub fn parse_status(out: &str, status: &mut Status) {
    let parts: Vec<&str> = out.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let line = parts[i];
        i += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(v) = line.strip_prefix("# branch.head ") {
            status.branch = if v == "(detached)" { None } else { Some(v.to_string()) };
        } else if let Some(v) = line.strip_prefix("# branch.oid ") {
            status.head = if v == "(initial)" { None } else { Some(v[..v.len().min(7)].to_string()) };
        } else if let Some(v) = line.strip_prefix("# branch.upstream ") {
            status.upstream = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("# branch.ab ") {
            for w in v.split(' ') {
                if let Some(n) = w.strip_prefix('+') {
                    status.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = w.strip_prefix('-') {
                    status.behind = n.parse().unwrap_or(0);
                }
            }
        } else if matches!(line.as_bytes()[0], b'1' | b'2' | b'u') {
            let kind = line.as_bytes()[0];
            let fields = match kind {
                b'1' => 8,
                b'2' => 9,
                _ => 10,
            };
            let words: Vec<&str> = line.split(' ').collect();
            let xy: Vec<char> = words.get(1).copied().unwrap_or("..").chars().collect();
            let mut f = GitFile {
                path: words.get(fields..).map(|w| w.join(" ")).unwrap_or_default(),
                index: xy.first().copied().unwrap_or('.'),
                worktree: xy.get(1).copied().unwrap_or('.'),
                untracked: false,
                conflict: kind == b'u',
                from: None,
            };
            if kind == b'2' {
                f.from = parts.get(i).map(|s| s.to_string());
                i += 1;
            }
            files.push(f);
        } else if let Some(p) = line.strip_prefix("? ") {
            files.push(GitFile { path: p.to_string(), index: '?', worktree: '?', untracked: true, conflict: false, from: None });
        }
    }
    status.more = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    status.files = files;
}

pub fn status(t: &Target) -> R<Status> {
    let top = run0(t, &["rev-parse", "--show-toplevel"])?;
    if top.code != 0 {
        if top.stderr.to_lowercase().contains("not a git repository") {
            return Ok(Status::default());
        }
        return Err(fail_of(&top));
    }
    let res = run0(t, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"])?;
    if res.code != 0 {
        return Err(fail_of(&res));
    }
    let mut st = Status { repo: true, ..Default::default() };
    parse_status(&res.stdout, &mut st);
    let remotes = run0(t, &["remote"])?;
    st.remotes = remotes.stdout.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    let name = run0(t, &["config", "user.name"])?;
    let email = run0(t, &["config", "user.email"])?;
    st.identity = !name.stdout.trim().is_empty() && !email.stdout.trim().is_empty();
    st.merging = run0(t, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.code == 0;
    Ok(st)
}

// ---------- the whole picture ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Branch {
    pub name: String,
    pub sha: String,
    pub upstream: Option<String>,
    pub gone: bool,
    pub ahead: u32,
    pub behind: u32,
    pub current: bool,
    pub date: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RemoteBranch {
    pub name: String,
    pub remote: String,
    pub branch: String,
    pub sha: String,
    pub date: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    pub name: String,
    pub sha: String,
    pub annotated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stash {
    pub r#ref: String,
    pub sha: String,
    pub date: i64,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Remote {
    pub name: String,
    pub fetch: String,
    pub push: String,
    pub github: Option<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub status: Status,
    pub head_sha: Option<String>,
    pub branches: Vec<Branch>,
    pub remote_branches: Vec<RemoteBranch>,
    pub tags: Vec<Tag>,
    pub stashes: Vec<Stash>,
    pub remotes: Vec<Remote>,
    pub operation: Option<String>,
}

impl State {
    /// What tells a change of the graph (legacy signature()).
    pub fn signature(&self) -> String {
        if !self.status.repo {
            return "none".into();
        }
        let mut s = format!("{:?}|", self.head_sha);
        for b in &self.branches {
            s += &format!("{}{} ", b.name, b.sha);
        }
        s += "|";
        for b in &self.remote_branches {
            s += &format!("{}{} ", b.name, b.sha);
        }
        s += "|";
        for b in &self.tags {
            s += &format!("{}{} ", b.name, b.sha);
        }
        s += "|";
        for b in &self.stashes {
            s += &b.sha;
        }
        s
    }

    pub fn default_remote(&self) -> Option<String> {
        self.remotes.iter().find(|r| r.name == "origin").or(self.remotes.first()).map(|r| r.name.clone())
    }

    pub fn has_github(&self) -> bool {
        self.remotes.iter().any(|r| r.github.is_some())
    }
}

/// `git for-each-ref` with our format: (branches, remote branches, tags).
pub fn parse_refs(out: &str) -> (Vec<Branch>, Vec<RemoteBranch>, Vec<Tag>) {
    let (mut branches, mut remotes, mut tags) = (Vec::new(), Vec::new(), Vec::new());
    for line in out.lines() {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\0').collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        let (name, obj, peeled, upstream, track, head, date) = (get(0), get(1), get(2), get(3), get(4), get(5), get(6));
        let target = if peeled.is_empty() { obj } else { peeled };
        if let Some(n) = name.strip_prefix("refs/heads/") {
            let num = |word: &str| track.split(", ").find_map(|p| p.strip_prefix(word)).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
            branches.push(Branch {
                name: n.into(),
                sha: target.into(),
                upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                gone: track == "gone",
                ahead: num("ahead "),
                behind: num("behind "),
                current: head == "*",
                date: date.parse().unwrap_or(0),
            });
        } else if let Some(short) = name.strip_prefix("refs/remotes/") {
            if short.ends_with("/HEAD") {
                continue;
            }
            let (remote, branch) = short.split_once('/').unwrap_or((short, ""));
            remotes.push(RemoteBranch { name: short.into(), remote: remote.into(), branch: branch.into(), sha: target.into(), date: date.parse().unwrap_or(0) });
        } else if let Some(n) = name.strip_prefix("refs/tags/") {
            tags.push(Tag { name: n.into(), sha: target.into(), annotated: !peeled.is_empty() });
        }
    }
    (branches, remotes, tags)
}

pub fn parse_remotes(out: &str) -> Vec<Remote> {
    let mut list: Vec<Remote> = Vec::new();
    for line in out.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() != 3 || !(w[2] == "(fetch)" || w[2] == "(push)") {
            continue;
        }
        let idx = match list.iter().position(|r| r.name == w[0]) {
            Some(i) => i,
            None => {
                list.push(Remote { name: w[0].into(), ..Default::default() });
                list.len() - 1
            }
        };
        if w[2] == "(fetch)" {
            list[idx].fetch = w[1].into();
            list[idx].github = github::slug(w[1]);
        } else {
            list[idx].push = w[1].into();
        }
    }
    list
}

pub fn state(t: &Target) -> R<State> {
    let status = status(t)?;
    if !status.repo {
        return Ok(State { status, ..Default::default() });
    }
    let refs = run0(t, &["for-each-ref", "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(HEAD)%00%(committerdate:unix)", "refs/heads", "refs/remotes", "refs/tags"])?;
    let stashes = run0(t, &["stash", "list", "--format=%gd%x00%H%x00%at%x00%gs"])?;
    let remotes = run0(t, &["remote", "-v"])?;
    let head = run0(t, &["rev-parse", "-q", "--verify", "HEAD"])?;
    let git_dir = run0(t, &["rev-parse", "--absolute-git-dir"])?;
    let (branches, remote_branches, tags) = parse_refs(&refs.stdout);
    let stashes = stashes
        .stdout
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\0').collect();
            Stash { r#ref: f[0].into(), sha: f.get(1).unwrap_or(&"").to_string(), date: f.get(2).and_then(|d| d.parse().ok()).unwrap_or(0), message: f.get(3).unwrap_or(&"").to_string() }
        })
        .collect();
    let dir = std::path::PathBuf::from(git_dir.stdout.trim());
    let mut operation = None;
    if !git_dir.stdout.trim().is_empty() {
        let has = |n: &str| dir.join(n).nx_exists();
        operation = if has("rebase-merge") || has("rebase-apply") {
            Some("rebase")
        } else if has("MERGE_HEAD") {
            Some("merge")
        } else if has("CHERRY_PICK_HEAD") {
            Some("cherry-pick")
        } else if has("REVERT_HEAD") {
            Some("revert")
        } else {
            None
        }
        .map(String::from);
    }
    Ok(State {
        status,
        head_sha: (head.code == 0).then(|| head.stdout.trim().to_string()),
        branches,
        remote_branches,
        tags,
        stashes,
        remotes: parse_remotes(&remotes.stdout),
        operation,
    })
}

// ---------- the graph ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogCommit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub date: i64,
    pub subject: String,
}

pub fn parse_log(out: &str) -> Vec<LogCommit> {
    out.split(RS)
        .filter(|r| !r.trim().is_empty())
        .map(|r| {
            let r = r.strip_suffix('\n').unwrap_or(r);
            let f: Vec<&str> = r.split(US).collect();
            let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
            let parents = get(1);
            LogCommit {
                sha: get(0),
                parents: if parents.is_empty() { Vec::new() } else { parents.split(' ').map(String::from).collect() },
                author: get(2),
                email: get(3),
                date: get(4).parse().unwrap_or(0),
                subject: get(5),
            }
        })
        .collect()
}

pub fn log(t: &Target, skip: usize, limit: usize) -> R<(Vec<LogCommit>, bool)> {
    let n = limit.clamp(1, 2000);
    let res = run0(t, &["log", "--exclude=refs/stash", "--all", "--date-order", &format!("-n{}", n + 1), &format!("--skip={skip}"), "--format=%x1e%H%x00%P%x00%an%x00%ae%x00%at%x00%s"])?;
    if res.code != 0 {
        let e = res.stderr.to_lowercase();
        if e.contains("does not have any commits") || e.contains("bad default revision") || e.contains("unknown revision") {
            return Ok((Vec::new(), false));
        }
        return Err(fail_of(&res));
    }
    let mut commits = parse_log(&res.stdout);
    let more = commits.len() > n;
    commits.truncate(n);
    Ok((commits, more))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub from: Option<String>,
    pub status: char,
    pub add: Option<u32>,
    pub del: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct CommitDetail {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub date: i64,
    pub committer: String,
    pub committer_date: i64,
    pub message: String,
    pub files: Vec<FileChange>,
}

/// `--name-status -z` and `--numstat -z` of the same diff, as one list of files.
pub fn merge_file_lists(names: &str, nums: &str) -> Vec<FileChange> {
    let mut files: Vec<FileChange> = Vec::new();
    let n: Vec<&str> = names.split('\0').collect();
    let mut i = 0;
    while i < n.len() {
        let code = n[i];
        if code.is_empty() {
            i += 1;
            continue;
        }
        let letter = code.chars().next().unwrap_or('M');
        if letter == 'R' || letter == 'C' {
            files.push(FileChange { status: letter, from: Some(n.get(i + 1).unwrap_or(&"").to_string()), path: n.get(i + 2).unwrap_or(&"").to_string(), add: None, del: None });
            i += 3;
        } else {
            files.push(FileChange { status: letter, from: None, path: n.get(i + 1).unwrap_or(&"").to_string(), add: None, del: None });
            i += 2;
        }
    }
    let parts: Vec<&str> = nums.split('\0').collect();
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        i += 1;
        if part.is_empty() {
            continue;
        }
        let mut f = part.splitn(3, '\t');
        let (Some(a), Some(d), Some(name)) = (f.next(), f.next(), f.next()) else { continue };
        let mut name = name.to_string();
        if name.is_empty() {
            // a rename: the old and new path follow
            name = parts.get(i + 1).unwrap_or(&"").to_string();
            i += 2;
        }
        if let Some(fc) = files.iter_mut().find(|x| x.path == name) {
            fc.add = a.parse().ok();
            fc.del = d.parse().ok();
        }
    }
    files
}

pub fn commit_detail(t: &Target, rev: &str) -> R<CommitDetail> {
    let id = ref_name(rev, "commit")?;
    let res = run0(t, &["show", "-s", "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%cn%x00%ce%x00%ct%x00%B", &id, "--"])?;
    if res.code != 0 {
        let e = last_lines(&res.stderr, 12);
        return Err(Fail::Msg(if e.is_empty() { "Commit not found.".into() } else { e }));
    }
    let f: Vec<&str> = res.stdout.split(US).collect();
    let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
    let hash = get(0);
    let parents: Vec<String> = if get(1).is_empty() { Vec::new() } else { get(1).split(' ').map(String::from).collect() };
    let message = f.get(8..).map(|b| b.join("\0")).unwrap_or_default().trim_end_matches('\n').to_string();
    let (names, nums) = if parents.is_empty() {
        (
            run0(t, &["diff-tree", "--root", "-r", "-M", "-z", "--no-commit-id", "--name-status", &hash, "--"])?,
            run0(t, &["diff-tree", "--root", "-r", "-M", "-z", "--no-commit-id", "--numstat", &hash, "--"])?,
        )
    } else {
        let p = format!("{hash}^1");
        (run0(t, &["diff", "-M", "-z", "--name-status", &p, &hash, "--"])?, run0(t, &["diff", "-M", "-z", "--numstat", &p, &hash, "--"])?)
    };
    Ok(CommitDetail {
        sha: hash,
        parents,
        author: get(2),
        email: get(3),
        date: get(4).parse().unwrap_or(0),
        committer: get(5),
        committer_date: get(7).parse().unwrap_or(0),
        message,
        files: merge_file_lists(&names.stdout, &nums.stdout),
    })
}

// ---------- diffs ----------

#[derive(Clone, Debug, Default)]
pub struct DiffQuery {
    pub path: String,
    pub from: Option<String>,
    pub sha: Option<String>,
    pub staged: bool,
    pub full: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DiffResult {
    pub diff: String,
    pub cut: bool,
    pub binary: bool,
    pub untracked: bool,
}

fn cut_text(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

fn root(t: &Target) -> R<String> {
    let res = run0(t, &["rev-parse", "--show-toplevel"])?;
    if res.code != 0 {
        return Err(if res.stderr.to_lowercase().contains("not a git repository") { "This folder is not a git repository.".into() } else { last_lines(&res.stderr, 12).into() });
    }
    Ok(res.stdout.trim().to_string())
}

fn inside(root: &str, file: &str) -> Option<std::path::PathBuf> {
    let full = std::path::Path::new(root).join(file);
    let mut clean = std::path::PathBuf::new();
    for c in full.components() {
        match c {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            other => clean.push(other),
        }
    }
    clean.starts_with(root).then_some(clean).filter(|c| c != std::path::Path::new(root))
}

/// An untracked file shown as new (as `git diff --no-index` against nothing would).
pub fn untracked_diff(file: &str, data: &[u8]) -> DiffResult {
    if data.iter().take(8000).any(|b| *b == 0) {
        return DiffResult { binary: true, untracked: true, ..Default::default() };
    }
    let text = String::from_utf8_lossy(&data[..data.len().min(MAX_DIFF)]).into_owned();
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let body: Vec<String> = lines.iter().map(|l| format!("+{l}")).collect();
    let tail = if text.ends_with('\n') || lines.is_empty() { "" } else { "\n\\ No newline at end of file" };
    let diff = format!("diff --git a/{file} b/{file}\nnew file mode 100644\n--- /dev/null\n+++ b/{file}\n@@ -0,0 +1,{} @@\n{}{tail}\n", lines.len(), body.join("\n"));
    DiffResult { diff, cut: data.len() > MAX_DIFF, untracked: true, ..Default::default() }
}

pub fn diff(t: &Target, q: &DiffQuery) -> R<DiffResult> {
    let file = q.path.clone();
    if file.is_empty() || file.contains('\0') {
        return Err("Which file?".into());
    }
    let ctx = format!("-U{}", if q.full { 100000 } else { 3 });
    let mut specs = vec![spec(&file)];
    if let Some(f) = q.from.as_ref().filter(|f| !f.is_empty()) {
        specs.push(spec(f));
    }
    let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
    let res = if let Some(sha) = q.sha.as_ref().filter(|s| !s.is_empty()) {
        let id = ref_name(sha, "commit")?;
        let parents = run0(t, &["rev-list", "--parents", "-n1", &id, "--"])?;
        let has_parent = parents.stdout.split_whitespace().count() > 1;
        if has_parent {
            let p = format!("{id}^1");
            let mut a = vec!["diff", "--no-color", "--no-ext-diff", "-M", &ctx, &p, &id, "--"];
            a.extend(&specs);
            run0(t, &a)?
        } else {
            let mut a = vec!["diff-tree", "-p", "--root", "--no-commit-id", "--no-color", "--no-ext-diff", "-M", &ctx, &id, "--"];
            a.extend(&specs);
            run0(t, &a)?
        }
    } else if q.staged {
        let mut a = vec!["diff", "--cached", "--no-color", "--no-ext-diff", "-M", &ctx, "--"];
        a.extend(&specs);
        run0(t, &a)?
    } else {
        let tracked = run0(t, &["ls-files", "--error-unmatch", "--", &spec(&file)])?;
        if tracked.code != 0 {
            let r = root(t)?;
            let Some(full) = inside(&r, &file) else { return Err("Which file?".into()) };
            return Ok(match crate::os::fs::read(&full) {
                Ok(data) => untracked_diff(&file, &data),
                Err(_) => DiffResult { untracked: true, ..Default::default() },
            });
        }
        let mut a = vec!["diff", "--no-color", "--no-ext-diff", &ctx, "--"];
        a.extend(&specs);
        run0(t, &a)?
    };
    if res.code != 0 {
        return Err(fail_of(&res));
    }
    let binary = res.stdout.lines().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"));
    let (text, cut) = cut_text(&res.stdout, MAX_DIFF);
    Ok(DiffResult { diff: text, cut, binary, ..Default::default() })
}

// ---------- staging ----------

fn specs_of(paths: &[String]) -> R<Vec<String>> {
    if paths.is_empty() || paths.iter().any(|p| p.is_empty() || p.contains('\0')) {
        return Err("Which files?".into());
    }
    Ok(paths.iter().map(|p| spec(p)).collect())
}

fn with(base: &[&str], extra: &[String]) -> Vec<String> {
    base.iter().map(|s| s.to_string()).chain(extra.iter().cloned()).collect()
}

fn okv(t: &Target, args: &[String]) -> R<String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    ok0(t, &refs)
}

fn has_head(t: &Target) -> R<bool> {
    Ok(run0(t, &["rev-parse", "-q", "--verify", "HEAD"])?.code == 0)
}

pub fn stage(t: &Target, paths: &[String]) -> R<String> {
    okv(t, &with(&["add", "-A", "--"], &specs_of(paths)?))
}

pub fn unstage(t: &Target, paths: &[String]) -> R<String> {
    let list = specs_of(paths)?;
    if has_head(t)? {
        okv(t, &with(&["reset", "-q", "HEAD", "--"], &list))
    } else {
        okv(t, &with(&["rm", "--cached", "-r", "-q", "--"], &list))
    }
}

pub fn stage_all(t: &Target) -> R<String> {
    ok0(t, &["add", "-A"])
}

pub fn unstage_all(t: &Target) -> R<String> {
    if has_head(t)? {
        ok0(t, &["reset", "-q"])
    } else {
        ok0(t, &["rm", "--cached", "-r", "-q", "--", "."])
    }
}

/// Throws away the changes in these files: tracked ones go back to the index, new ones are deleted.
pub fn discard(t: &Target, paths: &[String]) -> R<String> {
    specs_of(paths)?;
    let (mut tracked, mut untracked) = (Vec::new(), Vec::new());
    for p in paths {
        if run0(t, &["ls-files", "--error-unmatch", "--", &spec(p)])?.code == 0 {
            tracked.push(spec(p));
        } else {
            untracked.push(spec(p));
        }
    }
    if !tracked.is_empty() {
        okv(t, &with(&["checkout", "--"], &tracked))?;
    }
    if !untracked.is_empty() {
        okv(t, &with(&["clean", "-f", "-q", "--"], &untracked))?;
    }
    Ok(String::new())
}

pub fn discard_all(t: &Target) -> R<String> {
    if has_head(t)? {
        ok0(t, &["reset", "-q", "--hard", "HEAD"])?;
    }
    ok0(t, &["clean", "-f", "-d", "-q"])
}

/// Part of a file: stage (to the index), unstage (to the index in reverse) or discard (the working tree in reverse).
pub fn apply_patch(t: &Target, patch: &str, mode: &str) -> R<String> {
    if patch.trim().is_empty() || !patch.starts_with("diff --git ") {
        return Err("Nothing to apply.".into());
    }
    let how: &[&str] = match mode {
        "unstage" => &["--cached", "-R"],
        "discard" => &["-R"],
        _ => &["--cached"],
    };
    let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
    args.extend(how);
    args.push("-");
    let text = if patch.ends_with('\n') { patch.to_string() } else { format!("{patch}\n") };
    ok_in(t, &args, &text)
}

// ---------- commits ----------

pub fn commit_staged(t: &Target, message: &str, amend: bool) -> R<String> {
    let text = message.replace("\r\n", "\n").trim().to_string();
    if text.is_empty() {
        return Err("Write a commit message.".into());
    }
    if !amend {
        let staged = run0(t, &["diff", "--cached", "--quiet"])?;
        let merging = run0(t, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?;
        if staged.code == 0 && merging.code != 0 {
            return Err("Nothing is staged. Stage the changes to commit first.".into());
        }
    }
    let mut args = vec!["commit", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    ok_in(t, &args, &text)
}

pub fn head_message(t: &Target) -> R<String> {
    let res = run0(t, &["log", "-1", "--format=%B"])?;
    Ok(if res.code == 0 { res.stdout.trim_end_matches('\n').to_string() } else { String::new() })
}

pub fn init(t: &Target) -> R<String> {
    ok0(t, &["init"])
}

// ---------- branches and tags ----------

/// Switches to a branch, a tag / commit (detached), or a remote branch (makes the local branch that follows it).
pub fn checkout(t: &Target, name: &str, remote: Option<&str>, detach: bool) -> R<String> {
    let r = ref_name(name, "branch or commit")?;
    if let Some(remote) = remote {
        let full = ref_name(remote, "remote branch")?;
        let local = full.split_once('/').map(|x| x.1).unwrap_or(&full).to_string();
        if run0(t, &["rev-parse", "-q", "--verify", &format!("refs/heads/{local}")])?.code == 0 {
            return ok0(t, &["checkout", &local, "--"]);
        }
        return ok0(t, &["checkout", "-b", &local, "--track", &full, "--"]);
    }
    if detach {
        ok0(t, &["checkout", "--detach", &r, "--"])
    } else {
        ok0(t, &["checkout", &r, "--"])
    }
}

pub fn create_branch(t: &Target, name: &str, start: Option<&str>, checkout: bool) -> R<String> {
    let n = new_name(name, "branch")?;
    let from = match start.filter(|s| !s.is_empty()) {
        Some(s) => ref_name(s, "branch or commit")?,
        None => "HEAD".into(),
    };
    if checkout {
        ok0(t, &["checkout", "-b", &n, &from, "--"])
    } else {
        ok0(t, &["branch", &n, &from])
    }
}

pub fn delete_branch(t: &Target, name: &str, force: bool) -> R<String> {
    ok0(t, &["branch", if force { "-D" } else { "-d" }, &ref_name(name, "branch")?])
}

pub fn rename_branch(t: &Target, name: &str, to: &str) -> R<String> {
    ok0(t, &["branch", "-m", &ref_name(name, "branch")?, &new_name(to, "branch")?])
}

pub fn set_upstream(t: &Target, name: &str, upstream: Option<&str>) -> R<String> {
    match upstream.filter(|u| !u.is_empty()) {
        None => ok0(t, &["branch", "--unset-upstream", &ref_name(name, "branch")?]),
        Some(u) => ok0(t, &["branch", &format!("--set-upstream-to={}", ref_name(u, "remote branch")?), &ref_name(name, "branch")?]),
    }
}

pub fn create_tag(t: &Target, name: &str, at: Option<&str>, message: &str) -> R<String> {
    let n = new_name(name, "tag")?;
    let where_ = match at.filter(|s| !s.is_empty()) {
        Some(s) => ref_name(s, "branch or commit")?,
        None => "HEAD".into(),
    };
    let msg = message.trim();
    if msg.is_empty() {
        ok0(t, &["tag", &n, &where_])
    } else {
        ok_in(t, &["tag", "-a", &n, "-F", "-", &where_], msg)
    }
}

pub fn delete_tag(t: &Target, name: &str) -> R<String> {
    ok0(t, &["tag", "-d", &ref_name(name, "tag")?])
}

// ---------- remotes ----------

/// Network commands: with a GitHub token, git gets it from a one-off credential helper for github.com (in an
/// environment variable, never on the command line). Not when git runs as another user through sudo.
fn net(t: &Target, args: &[&str]) -> R<String> {
    let other = !t.run_as.is_empty() && t.run_as != crate::sudo::user();
    let token = github::token();
    match token.filter(|_| !other) {
        None => ok(t, args, &Opts { timeout: Some(NETWORK), ..Default::default() }),
        Some(token) => {
            let helper = "credential.https://github.com.helper=!f() { test \"$1\" = get && echo username=x-access-token && echo \"password=$NEXIMUS_GH_TOKEN\"; }; f";
            let mut a = vec!["-c", "credential.https://github.com.helper=", "-c", helper];
            a.extend(args);
            ok(t, &a, &Opts { timeout: Some(NETWORK), env: vec![("NEXIMUS_GH_TOKEN".into(), token)], ..Default::default() })
        }
    }
}

fn or(text: String, fallback: &str) -> String {
    if text.trim().is_empty() { fallback.to_string() } else { text }
}

pub fn fetch(t: &Target, remote: Option<&str>) -> R<String> {
    let out = match remote {
        Some(r) => net(t, &["fetch", "--prune", "--tags", &ref_name(r, "remote")?])?,
        None => net(t, &["fetch", "--all", "--prune", "--tags"])?,
    };
    Ok(or(out, "Fetched."))
}

pub fn pull(t: &Target, mode: &str) -> R<String> {
    let how: &[&str] = match mode {
        "merge" => &["--no-rebase", "--no-edit"],
        "rebase" => &["--rebase"],
        _ => &["--ff-only"],
    };
    let st = status(t)?;
    if st.upstream.is_none() {
        return Err(match st.branch {
            Some(b) => format!("\"{b}\" does not follow a remote branch yet. Push it first, or set its upstream."),
            None => "HEAD is detached: check out a branch to pull.".into(),
        }
        .into());
    }
    let mut a = vec!["pull"];
    a.extend(how);
    Ok(or(net(t, &a)?, "Already up to date."))
}

/// Pushes a branch (the current one by default) to its upstream, or publishes it on a remote.
pub fn push(t: &Target, branch: Option<&str>, remote: Option<&str>, force: bool) -> R<String> {
    let st = status(t)?;
    let name = match branch.filter(|b| !b.is_empty()) {
        Some(b) => ref_name(b, "branch")?,
        None => st.branch.clone().ok_or_else(|| Fail::Msg("HEAD is detached (not on a branch): check out a branch to push.".into()))?,
    };
    let up = run0(t, &["rev-parse", "--abbrev-ref", &format!("{name}@{{upstream}}")])?;
    let mut a: Vec<String> = vec!["push".into()];
    if force {
        a.push("--force-with-lease".into());
    }
    if up.code == 0 && remote.is_none() {
        let upstream = up.stdout.trim().to_string();
        let (r, b) = upstream.split_once('/').unwrap_or((&upstream, &name));
        a.push(r.to_string());
        a.push(format!("refs/heads/{name}:refs/heads/{b}"));
    } else {
        let target = match remote {
            Some(r) => ref_name(r, "remote")?,
            None => st.remotes.iter().find(|r| *r == "origin").or(st.remotes.first()).cloned().ok_or_else(|| Fail::Msg("This repository has no remote to push to. Add one first.".into()))?,
        };
        a.push("-u".into());
        a.push(target);
        a.push(format!("refs/heads/{name}:refs/heads/{name}"));
    }
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    Ok(or(net(t, &refs)?, "Pushed."))
}

pub fn delete_remote_branch(t: &Target, name: &str) -> R<String> {
    let full = ref_name(name, "remote branch")?;
    let Some((remote, branch)) = full.split_once('/').filter(|(r, _)| !r.is_empty()) else { return Err("Which remote branch?".into()) };
    Ok(or(net(t, &["push", remote, "--delete", &format!("refs/heads/{branch}")])?, "Deleted."))
}

pub fn push_tag(t: &Target, name: &str, remote: &str) -> R<String> {
    Ok(or(net(t, &["push", &ref_name(remote, "remote")?, &format!("refs/tags/{}", ref_name(name, "tag")?)])?, "Pushed."))
}

pub fn delete_remote_tag(t: &Target, name: &str, remote: &str) -> R<String> {
    Ok(or(net(t, &["push", &ref_name(remote, "remote")?, "--delete", &format!("refs/tags/{}", ref_name(name, "tag")?)])?, "Deleted."))
}

pub fn add_remote(t: &Target, name: &str, url: &str) -> R<String> {
    ok0(t, &["remote", "add", &new_name(name, "remote")?, &s_of(url, "URL")?])
}

pub fn remove_remote(t: &Target, name: &str) -> R<String> {
    ok0(t, &["remote", "remove", &ref_name(name, "remote")?])
}

/// A GitHub pull request: its branch when it comes from this repository, else pr/<number> from refs/pull.
pub fn checkout_pull(t: &Target, remote: &str, number: u64, head: &str, same_repo: bool) -> R<String> {
    let r = ref_name(remote, "remote")?;
    if number < 1 {
        return Err("Which pull request?".into());
    }
    if same_repo && !head.is_empty() {
        let branch = new_name(head, "branch")?;
        net(t, &["fetch", &r, &format!("refs/heads/{branch}:refs/remotes/{r}/{branch}")])?;
        return checkout(t, &branch, Some(&format!("{r}/{branch}")), false);
    }
    let local = format!("pr/{number}");
    net(t, &["fetch", "--force", &r, &format!("refs/pull/{number}/head:refs/heads/{local}")])?;
    ok0(t, &["checkout", &local, "--"])
}

// ---------- merge, rebase, cherry-pick, revert, reset ----------

/// The result of a command that can stop half way for conflicts (that is not an error: the view shows them).
#[derive(Clone, Debug, Default)]
pub struct Done {
    pub output: String,
    pub conflicts: bool,
}

impl From<String> for Done {
    fn from(output: String) -> Done {
        Done { output, conflicts: false }
    }
}

fn may_stop(t: &Target, args: &[&str], env: Vec<(String, String)>) -> R<Done> {
    let mut vars = vec![("GIT_EDITOR".to_string(), "true".to_string())];
    vars.extend(env);
    let res = run(t, args, &Opts { env: vars, timeout: Some(NETWORK), ..Default::default() })?;
    let output = format!("{}{}", res.stdout, res.stderr).trim().to_string();
    if res.code == 0 {
        return Ok(Done { output: or(output, "Done."), conflicts: false });
    }
    let l = output.to_lowercase();
    if output.contains("CONFLICT") || l.contains("could not apply") || l.contains("automatic merge failed") || l.contains("after resolving the conflicts") || l.contains("fix conflicts") {
        return Ok(Done { output, conflicts: true });
    }
    let lines = last_lines(&output, 12);
    Err(Fail::Msg(format!("{}{}", if lines.is_empty() { format!("git {} failed.", args[0]) } else { lines }, hint(&output))))
}

pub fn merge(t: &Target, name: &str, no_ff: bool, squash: bool) -> R<Done> {
    let n = ref_name(name, "branch or commit")?;
    let mut a = vec!["merge", "--no-edit"];
    if squash {
        a.push("--squash");
    } else if no_ff {
        a.push("--no-ff");
    }
    a.push(&n);
    may_stop(t, &a, Vec::new())
}

pub fn rebase(t: &Target, onto: &str) -> R<Done> {
    may_stop(t, &["rebase", &ref_name(onto, "branch or commit")?], Vec::new())
}

fn mainline(t: &Target, s: &str) -> R<bool> {
    Ok(run0(t, &["rev-list", "--parents", "-n1", s])?.stdout.split_whitespace().count() > 2)
}

pub fn cherry_pick(t: &Target, sha: &str) -> R<Done> {
    let s = sha_of(sha)?;
    if mainline(t, &s)? {
        may_stop(t, &["cherry-pick", "-m", "1", &s], Vec::new())
    } else {
        may_stop(t, &["cherry-pick", &s], Vec::new())
    }
}

pub fn revert(t: &Target, sha: &str) -> R<Done> {
    let s = sha_of(sha)?;
    if mainline(t, &s)? {
        may_stop(t, &["revert", "--no-edit", "-m", "1", &s], Vec::new())
    } else {
        may_stop(t, &["revert", "--no-edit", &s], Vec::new())
    }
}

pub fn reset(t: &Target, sha: &str, mode: &str) -> R<String> {
    if !["soft", "mixed", "hard"].contains(&mode) {
        return Err("Reset how: soft, mixed or hard?".into());
    }
    ok0(t, &["reset", &format!("--{mode}"), &ref_name(sha, "commit")?, "--"])
}

/// Continue, skip or abort the merge / rebase / cherry-pick / revert in progress.
pub fn operation(t: &Target, op: &str, action: &str) -> R<Done> {
    if !["merge", "rebase", "cherry-pick", "revert"].contains(&op) {
        return Err("Nothing is in progress.".into());
    }
    if !["continue", "abort", "skip"].contains(&action) {
        return Err("Continue, skip or abort?".into());
    }
    if op == "merge" && action == "skip" {
        return Err("A merge cannot be skipped.".into());
    }
    if op == "merge" && action == "continue" {
        let unmerged = run0(t, &["diff", "--name-only", "--diff-filter=U"])?;
        if !unmerged.stdout.trim().is_empty() {
            return Err("Resolve all conflicts (and stage the files) first.".into());
        }
        return may_stop(t, &["commit", "--no-edit"], Vec::new());
    }
    may_stop(t, &[op, &format!("--{action}")], Vec::new())
}

// ---------- stashes ----------

pub fn stash_save(t: &Target, message: &str, untracked: bool, keep_index: bool) -> R<String> {
    let mut a = vec!["stash", "push"];
    if untracked {
        a.push("--include-untracked");
    }
    if keep_index {
        a.push("--keep-index");
    }
    let msg = message.trim();
    if !msg.is_empty() {
        a.push("-m");
        a.push(msg);
    }
    Ok(or(ok0(t, &a)?, "Stashed."))
}

pub fn stash(t: &Target, action: &str, r: &str) -> R<Done> {
    let ok_ref = r.starts_with("stash@{") && r.ends_with('}') && r[7..r.len() - 1].chars().all(|c| c.is_ascii_digit()) && r.len() > 8;
    if !ok_ref {
        return Err("Which stash?".into());
    }
    match action {
        "drop" => Ok(ok0(t, &["stash", "drop", r])?.into()),
        "apply" | "pop" => may_stop(t, &["stash", action, "--index", r], Vec::new()).or_else(|_| may_stop(t, &["stash", action, r], Vec::new())),
        _ => Err("Apply, pop or drop?".into()),
    }
}

// ---------- conflicts ----------

#[derive(Clone, Debug, Default)]
pub struct Conflict {
    pub path: String,
    pub ours: Option<String>,
    pub theirs: Option<String>,
    pub working: Option<String>,
}

pub fn conflict(t: &Target, file: &str) -> R<Conflict> {
    let show = |stage: u8| -> R<Option<String>> {
        let res = run0(t, &["show", &format!(":{stage}:{file}")])?;
        Ok((res.code == 0).then_some(res.stdout))
    };
    let r = root(t)?;
    let full = inside(&r, file).ok_or_else(|| Fail::Msg("Which file?".into()))?;
    Ok(Conflict { path: file.into(), ours: show(2)?, theirs: show(3)?, working: crate::os::fs::read_to_string(full).ok() })
}

/// Saves the resolved text as the file and stages it, all through git (so it is written as the repository's user).
pub fn resolve(t: &Target, file: &str, content: Option<&str>, side: Option<&str>) -> R<String> {
    if file.is_empty() || file.contains('\0') {
        return Err("Which file?".into());
    }
    match side {
        Some(s @ ("ours" | "theirs")) => {
            ok0(t, &["checkout", &format!("--{s}"), "--", &spec(file)])?;
            return ok0(t, &["add", "--", &spec(file)]);
        }
        Some("delete") => return ok0(t, &["rm", "-q", "--", &spec(file)]),
        _ => {}
    }
    let text = content.unwrap_or("");
    let stages = run0(t, &["ls-files", "-s", "--", &spec(file)])?;
    let line = stages.stdout.lines().find(|l| l.contains(" 2\t")).unwrap_or(stages.stdout.as_str());
    let mode = line.split(' ').next().filter(|m| m.len() == 6 && m.chars().all(|c| c.is_ascii_digit())).unwrap_or("100644").to_string();
    let blob = ok_in(t, &["hash-object", "-w", "--stdin"], text)?.trim().to_string();
    let r = root(t)?;
    ok0(t, &["-C", &r, "update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{file}")])?;
    ok0(t, &["-C", &r, "checkout-index", "-f", "--", file])
}

// ---------- history and blame ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryEntry {
    pub sha: String,
    pub author: String,
    pub email: String,
    pub date: i64,
    pub subject: String,
    pub status: char,
    pub path: String,
    pub from: Option<String>,
}

pub fn parse_history(out: &str, file: &str) -> Vec<HistoryEntry> {
    let mut commits = Vec::new();
    for record in out.split(RS) {
        if record.trim().is_empty() {
            continue;
        }
        let (head, rest) = record.split_once('\n').unwrap_or((record, ""));
        let f: Vec<&str> = head.split(US).collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
        let rest: Vec<&str> = rest.split('\0').filter(|x| !x.is_empty()).collect();
        let letter = rest.first().and_then(|s| s.chars().next()).unwrap_or('M');
        let rc = letter == 'R' || letter == 'C';
        let path = if rc { rest.get(2) } else { rest.get(1) }.map(|s| s.to_string()).unwrap_or_else(|| file.to_string());
        commits.push(HistoryEntry { sha: get(0), author: get(1), email: get(2), date: get(3).parse().unwrap_or(0), subject: get(4), status: letter, path, from: if rc { rest.get(1).map(|s| s.to_string()) } else { None } });
    }
    commits
}

pub fn history(t: &Target, file: &str) -> R<Vec<HistoryEntry>> {
    let r = root(t)?;
    let res = run0(t, &["-C", &r, "log", "--follow", "-M", "-n300", "--format=%x1e%H%x00%an%x00%ae%x00%at%x00%s", "--name-status", "-z", "--", file])?;
    if res.code != 0 {
        return Err(last_lines(&res.stderr, 12).into());
    }
    Ok(parse_history(&res.stdout, file))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlameCommit {
    pub author: String,
    pub date: i64,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blame {
    pub commits: std::collections::HashMap<String, BlameCommit>,
    /// (sha, line number, text)
    pub lines: Vec<(String, u32, String)>,
}

pub fn parse_blame(out: &str) -> Blame {
    let mut b = Blame::default();
    let mut current = String::new();
    let mut line_no = 0;
    for raw in out.split('\n') {
        let w: Vec<&str> = raw.split(' ').collect();
        if w.len() >= 3 && w[0].len() == 40 && w[0].chars().all(|c| c.is_ascii_hexdigit()) && w[1].parse::<u32>().is_ok() {
            current = w[0].to_string();
            line_no = w[2].parse().unwrap_or(0);
            b.commits.entry(current.clone()).or_default();
            continue;
        }
        if let Some(text) = raw.strip_prefix('\t') {
            b.lines.push((current.clone(), line_no, text.to_string()));
            continue;
        }
        let Some(e) = b.commits.get_mut(&current) else { continue };
        if let Some(v) = raw.strip_prefix("author ") {
            e.author = v.to_string();
        } else if let Some(v) = raw.strip_prefix("author-time ") {
            e.date = v.parse().unwrap_or(0);
        } else if let Some(v) = raw.strip_prefix("summary ") {
            e.summary = v.to_string();
        }
    }
    b.lines.truncate(20000);
    b
}

pub fn blame(t: &Target, file: &str, rev: Option<&str>) -> R<Blame> {
    let r = root(t)?;
    let mut a = vec!["-C".to_string(), r, "blame".into(), "--porcelain".into()];
    if let Some(rev) = rev.filter(|s| !s.is_empty()) {
        a.push(ref_name(rev, "commit")?);
    }
    a.push("--".into());
    a.push(file.into());
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    let res = run0(t, &refs)?;
    if res.code != 0 {
        return Err(last_lines(&res.stderr, 12).into());
    }
    Ok(parse_blame(&res.stdout))
}

// ---------- new repositories ----------

/// The folder a clone of `url` gets when no name is given.
pub fn clone_folder_name(url: &str) -> String {
    let u = url.trim().trim_end_matches(['/', '\\']);
    let last = u.rsplit(['/', ':', '\\']).next().unwrap_or("");
    last.strip_suffix(".git").unwrap_or(last).to_string()
}

/// Clones `url` into a new folder `name` inside `parent`; returns the new folder.
pub fn clone(parent: &str, url: &str, name: &str) -> R<String> {
    let u = s_of(url, "repository URL")?;
    if u.starts_with('-') {
        return Err("That is not a repository URL.".into());
    }
    let folder = if name.trim().is_empty() { clone_folder_name(&u) } else { name.trim().to_string() };
    if folder.is_empty() || folder.contains('/') || folder.contains('\\') || folder == "." || folder == ".." || folder.starts_with('-') {
        return Err("Choose a name for the new folder.".into());
    }
    net(&Target { folder: parent.into(), run_as: String::new() }, &["clone", "--progress", &u, &folder])?;
    Ok(std::path::Path::new(parent).join(&folder).to_string_lossy().into_owned())
}

// ---------- interactive rebase ----------

#[derive(Clone, Debug, Default)]
pub struct RebaseCommit {
    pub sha: String,
    pub merge: bool,
    pub subject: String,
}

/// The commits an interactive rebase from `sha` would replay: (base, commits oldest first, any merges).
pub fn rebase_list(t: &Target, from: &str) -> R<(Option<String>, Vec<RebaseCommit>, bool)> {
    let s = sha_of(from)?;
    if run0(t, &["merge-base", "--is-ancestor", &s, "HEAD"])?.code != 0 {
        return Err("That commit is not on the current branch, so it cannot be rebased here.".into());
    }
    let is_root = run0(t, &["rev-list", "--parents", "-n1", &s])?.stdout.split_whitespace().count() == 1;
    let range = if is_root { "HEAD".to_string() } else { format!("{s}^..HEAD") };
    let res = run0(t, &["log", "--reverse", "--format=%x1e%H%x00%P%x00%s", &range, "--"])?;
    if res.code != 0 {
        return Err(last_lines(&res.stderr, 12).into());
    }
    let commits: Vec<RebaseCommit> = res
        .stdout
        .split(RS)
        .filter(|r| !r.trim().is_empty())
        .map(|r| {
            let r = r.strip_suffix('\n').unwrap_or(r);
            let f: Vec<&str> = r.split(US).collect();
            let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
            RebaseCommit { sha: get(0), merge: get(1).split(' ').count() > 1, subject: get(2) }
        })
        .collect();
    if commits.len() > 300 {
        return Err(format!("That is {} commits: too many to rebase here. Pick a more recent commit.", commits.len()).into());
    }
    let merges = commits.iter().any(|c| c.merge);
    Ok((if is_root { None } else { Some(format!("{s}^")) }, commits, merges))
}

#[derive(Clone, Debug)]
pub struct RebaseStep {
    pub sha: String,
    pub action: String,
    pub message: String,
}

fn shell_path(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

/// The todo list of `git rebase -i`. A reword is a pick followed by an amend with the new message (in a file).
pub fn rebase_todo(steps: &[RebaseStep], msg_file: &dyn Fn(usize) -> String) -> R<(Vec<String>, Vec<(String, String)>)> {
    let mut lines = Vec::new();
    let mut files = Vec::new();
    for (n, st) in steps.iter().enumerate() {
        if !["pick", "reword", "squash", "fixup", "drop"].contains(&st.action.as_str()) {
            return Err(format!("Unknown rebase step: {}", st.action).into());
        }
        let id = sha_of(&st.sha)?;
        if st.action == "reword" {
            let msg = st.message.trim();
            if msg.is_empty() {
                return Err("A reworded commit needs a message.".into());
            }
            let file = msg_file(n);
            lines.push(format!("pick {id}"));
            lines.push(format!("exec git commit --amend --allow-empty -q -F {}", shell_path(&file)));
            files.push((file, format!("{msg}\n")));
        } else {
            lines.push(format!("{} {id}", st.action));
        }
    }
    if lines.iter().all(|l| l.starts_with("drop ")) {
        return Err("Keep at least one commit.".into());
    }
    Ok((lines, files))
}

/// Runs `git rebase -i` with the todo list the view made: git's sequence editor just copies it in.
pub fn rebase_interactive(t: &Target, base: Option<&str>, steps: &[RebaseStep]) -> R<Done> {
    if steps.is_empty() {
        return Err("Nothing to rebase.".into());
    }
    let tmp = std::env::temp_dir().join(format!("neximus-rebase-{}-{:x}", std::process::id(), rand_u64()));
    crate::os::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    let _ = crate::os::fs::set_permissions(&tmp, crate::os::fs::Permissions::from_mode(0o755));
    let result = (|| {
        let (lines, files) = rebase_todo(steps, &|n| tmp.join(format!("msg-{n}.txt")).to_string_lossy().into_owned())?;
        for (f, text) in files {
            crate::os::fs::write(&f, text).map_err(|e| e.to_string())?;
            let _ = crate::os::fs::set_permissions(&f, crate::os::fs::Permissions::from_mode(0o644));
        }
        let todo = tmp.join("todo");
        crate::os::fs::write(&todo, format!("{}\n", lines.join("\n"))).map_err(|e| e.to_string())?;
        let _ = crate::os::fs::set_permissions(&todo, crate::os::fs::Permissions::from_mode(0o644));
        let onto = match base {
            Some(b) => ref_name(b, "commit")?,
            None => "--root".into(),
        };
        may_stop(t, &["rebase", "-i", "--autostash", &onto], vec![("GIT_SEQUENCE_EDITOR".into(), format!("cp {}", shell_path(&todo.to_string_lossy())))])
    })();
    // stopped on a conflict: the "exec git commit --amend -F <message file>" steps still to run read their files
    // when the rebase goes on, so the folder stays (in the temporary folder of the system) until then
    if !matches!(&result, Ok(d) if d.conflicts) {
        let _ = crate::os::fs::remove_dir_all(&tmp);
    }
    result
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    u64::from_le_bytes(b)
}

// ---------- times ----------

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// "3 h ago" (legacy ago()).
pub fn ago(seconds: i64) -> String {
    if seconds == 0 {
        return String::new();
    }
    let s = (now() - seconds).max(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ if s < 86400 * 30 => format!("{} d ago", s / 86400),
        _ if s < 86400 * 365 => format!("{} mo ago", s / (86400 * 30)),
        _ => format!("{} y ago", s / (86400 * 365)),
    }
}

/// A local date and time (as toLocaleString shows it, in the ISO order).
pub fn full_date(seconds: i64) -> String {
    if seconds == 0 {
        return String::new();
    }
    unsafe {
        let t: libc::time_t = seconds as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_v2() {
        let out = "# branch.oid 1234567890abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\01 .M N... 100644 100644 100644 aaa bbb src/a b.rs\02 R. N... 100644 100644 100644 aaa bbb R100 new.rs\0old.rs\0u UU N... 100644 100644 100644 100644 a b c conflict.txt\0? new file.txt\0";
        let mut st = Status::default();
        parse_status(out, &mut st);
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.head.as_deref(), Some("1234567"));
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        assert_eq!((st.ahead, st.behind), (2, 1));
        assert_eq!(st.files.len(), 4);
        assert_eq!(st.files[0].path, "src/a b.rs");
        assert!(st.files[0].is_unstaged() && !st.files[0].is_staged());
        assert_eq!(st.files[1].from.as_deref(), Some("old.rs"));
        assert!(st.files[1].is_staged());
        assert!(st.files[2].conflict);
        assert_eq!(st.files[2].letter(), 'U');
        assert!(st.files[3].untracked);
        assert_eq!(st.files[3].path, "new file.txt");
    }

    #[test]
    fn refs_and_remotes() {
        let out = "refs/heads/main\0aaa\0\0origin/main\0ahead 1, behind 2\0*\0100\nrefs/heads/old\0bbb\0\0origin/old\0gone\0 \050\nrefs/remotes/origin/HEAD\0aaa\0\0\0\0 \0100\nrefs/remotes/origin/main\0ccc\0\0\0\0 \0100\nrefs/tags/v1\0ddd\0eee\0\0\0 \0100\n";
        let (b, r, t) = parse_refs(out);
        assert_eq!(b[0], Branch { name: "main".into(), sha: "aaa".into(), upstream: Some("origin/main".into()), gone: false, ahead: 1, behind: 2, current: true, date: 100 });
        assert!(b[1].gone && !b[1].current);
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].remote.as_str(), r[0].branch.as_str()), ("origin", "main"));
        assert_eq!(t[0], Tag { name: "v1".into(), sha: "eee".into(), annotated: true });
        let rem = parse_remotes("origin\tgit@github.com:me/app.git (fetch)\norigin\tgit@github.com:me/app.git (push)\nlab\thttps://gitlab.com/x/y.git (fetch)\n");
        assert_eq!(rem[0].github, Some(("me".into(), "app".into())));
        assert_eq!(rem[1].github, None);
    }

    #[test]
    fn log_and_files() {
        let out = "\x1eaaa\0bbb ccc\0Ann\0a@x\0100\0Merge\n\x1ebbb\0\0Bob\0b@x\050\0First\n";
        let c = parse_log(out);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].parents, vec!["bbb", "ccc"]);
        assert!(c[1].parents.is_empty());
        let files = merge_file_lists("M\0a.rs\0R100\0old.rs\0new.rs\0", "1\t2\ta.rs\0");
        assert_eq!(files[0].add, Some(1));
        assert_eq!(files[1].from.as_deref(), Some("old.rs"));
        let files = merge_file_lists("R100\0old.rs\0new.rs\0", "3\t0\t\0old.rs\0new.rs\0");
        assert_eq!((files[0].add, files[0].del), (Some(3), Some(0)));
        let files = merge_file_lists("M\0img.png\0", "-\t-\timg.png\0");
        assert_eq!(files[0].add, None);
    }

    #[test]
    fn history_and_blame() {
        let h = parse_history("\x1eaaa\0Ann\0a@x\0100\0Rename\nR100\0old.rs\0new.rs\0\x1ebbb\0Bob\0b@x\050\0Add\nA\0old.rs\0", "new.rs");
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].status, h[0].path.as_str(), h[0].from.as_deref()), ('R', "new.rs", Some("old.rs")));
        assert_eq!(h[1].path, "old.rs");
        let sha = "0123456789012345678901234567890123456789";
        let b = parse_blame(&format!("{sha} 1 1 2\nauthor Ann\nauthor-time 100\nsummary First\n\tline one\n{sha} 2 2\n\tline two\n"));
        assert_eq!(b.lines.len(), 2);
        assert_eq!(b.lines[1], (sha.to_string(), 2, "line two".to_string()));
        assert_eq!(b.commits[sha].author, "Ann");
    }

    #[test]
    fn names() {
        assert!(new_name("feature/x", "branch").is_ok());
        for bad in ["-x", "a b", "a..b", "a/", "/a", "x.lock", "a~1", "a:b", "x."] {
            assert!(new_name(bad, "branch").is_err(), "{bad}");
        }
        assert!(ref_name("-f", "branch").is_err());
        assert!(sha_of("abc").is_err());
        assert!(sha_of("abcd1234").is_ok());
        assert_eq!(clone_folder_name("https://github.com/me/app.git"), "app");
        assert_eq!(clone_folder_name("git@github.com:me/app.git/"), "app");
        assert!(hint("fatal: Authentication failed for x").contains("login"));
        assert_eq!(spec("a b"), ":(top,literal)a b");
    }

    #[test]
    fn rebase_todo_lines() {
        let steps = vec![
            RebaseStep { sha: "aaaa1111".into(), action: "pick".into(), message: String::new() },
            RebaseStep { sha: "bbbb2222".into(), action: "reword".into(), message: "New".into() },
            RebaseStep { sha: "cccc3333".into(), action: "fixup".into(), message: String::new() },
        ];
        let (lines, files) = rebase_todo(&steps, &|n| format!("/tmp/m{n}")).unwrap();
        assert_eq!(lines, vec!["pick aaaa1111", "pick bbbb2222", "exec git commit --amend --allow-empty -q -F '/tmp/m1'", "fixup cccc3333"]);
        assert_eq!(files, vec![("/tmp/m1".to_string(), "New\n".to_string())]);
        let drops = vec![RebaseStep { sha: "aaaa1111".into(), action: "drop".into(), message: String::new() }];
        assert!(rebase_todo(&drops, &|_| String::new()).is_err());
    }

    #[test]
    fn untracked_as_new() {
        let d = untracked_diff("a.txt", b"x\ny\n");
        assert!(d.diff.contains("@@ -0,0 +1,2 @@\n+x\n+y\n"));
        assert!(untracked_diff("b", b"a\0b").binary);
    }

    #[test]
    fn real_repository() {
        if find_git().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nx-gitkit-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        let t = Target { folder: dir.to_string_lossy().into_owned(), run_as: String::new() };
        assert!(!status(&t).unwrap().repo || std::env::var("GIT_DIR").is_ok());
        ok0(&t, &["init", "-q", "-b", "main"]).unwrap();
        ok0(&t, &["config", "user.name", "Test"]).unwrap();
        ok0(&t, &["config", "user.email", "t@example.com"]).unwrap();
        crate::os::fs::write(dir.join("f.txt"), "a\nb\nc\nd\n").unwrap();
        stage_all(&t).unwrap();
        commit_staged(&t, "first", false).unwrap();
        crate::os::fs::write(dir.join("f.txt"), "a\nB\nc\nD\n").unwrap();
        // stage only the first change, through a patch
        let d = diff(&t, &DiffQuery { path: "f.txt".into(), ..Default::default() }).unwrap();
        let p = diff::parse_diff(&d.diff);
        let mut sel = diff::Selection::new();
        sel.insert(0, [1usize, 2].into_iter().collect());
        apply_patch(&t, &diff::build_patch(&p, &sel, false), "stage").unwrap();
        let staged = diff(&t, &DiffQuery { path: "f.txt".into(), staged: true, ..Default::default() }).unwrap();
        assert!(staged.diff.contains("+B") && !staged.diff.contains("+D"));
        commit_staged(&t, "second", false).unwrap();
        let st = state(&t).unwrap();
        assert_eq!(st.branches.len(), 1);
        assert!(st.status.files.iter().any(|f| f.path == "f.txt" && f.is_unstaged()));
        let (commits, more) = log(&t, 0, 10).unwrap();
        assert_eq!((commits.len(), more), (2, false));
        let det = commit_detail(&t, &commits[0].sha).unwrap();
        assert_eq!(det.message, "second");
        assert_eq!(det.files[0].add, Some(1));
        create_branch(&t, "feature", None, true).unwrap();
        stash_save(&t, "wip", true, false).unwrap();
        let st = state(&t).unwrap();
        assert_eq!(st.stashes.len(), 1);
        assert_eq!(st.status.branch.as_deref(), Some("feature"));
        stash(&t, "pop", &st.stashes[0].r#ref).unwrap();
        assert_eq!(history(&t, "f.txt").unwrap().len(), 2);
        assert_eq!(blame(&t, "f.txt", None).unwrap().lines.len(), 4);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
