//! The three places a bundle can be, behind one trait: a folder that something else keeps in step between the
//! machines (Syncthing, Dropbox, Nextcloud), a Git repository (a working copy in <data>/sync/git, pulled before and
//! pushed after a run) and a server of the SSH menu (SFTP, or FTP / FTPS, in a folder on it).
//!
//! Names are relative paths with "/" ("manifest.nxs", "items/ab12....nxs"). Blocking: call from a thread.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::remote::fs::RemoteFs;
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A push that lost a race with another machine: the run starts again from the new state.
pub const RETRY: &str = "retry: the bundle changed while syncing";

pub trait Transport {
    /// Before reading: fetch (Git).
    fn begin(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// None when the file is not there.
    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, String>;
    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), String>;
    fn remove(&mut self, name: &str) -> Result<(), String>;
    /// After writing: commit and push (Git). Err(RETRY) when another machine pushed first.
    fn finish(&mut self, _message: &str) -> Result<(), String> {
        Ok(())
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(format!("Bad file name in the bundle: {name}"));
    }
    Ok(())
}

// ---------- a folder ----------

pub struct Folder {
    pub root: PathBuf,
}

impl Folder {
    pub fn new(root: impl Into<PathBuf>) -> Result<Folder, String> {
        let root: PathBuf = root.into();
        let text = root.to_string_lossy().to_string();
        let root = if let Some(rest) = text.strip_prefix("~/") { crate::store::home().join(rest) } else { root };
        if !root.is_absolute() {
            return Err("Give the full path of the folder (starting with / or ~/).".into());
        }
        crate::os::fs::create_dir_all(&root).map_err(|e| format!("The folder {} cannot be made: {e}", root.display()))?;
        Ok(Folder { root })
    }
}

impl Transport for Folder {
    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        check_name(name)?;
        match crate::os::fs::read(self.root.join(name)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{name}: {e}")),
        }
    }

    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        check_name(name)?;
        let path = self.root.join(name);
        if let Some(dir) = path.parent() {
            crate::os::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // written next to it, then renamed: a sync tool never sees half a file
        let tmp = path.with_file_name(format!(".{}.part", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        crate::os::fs::write(&tmp, data).map_err(|e| format!("{}: {e}", tmp.display()))?;
        crate::os::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        check_name(name)?;
        match crate::os::fs::remove_file(self.root.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{name}: {e}")),
            _ => Ok(()),
        }
    }
}

// ---------- a Git repository ----------

pub struct Git {
    pub url: String,
    pub branch: String,
    pub work: Folder,
}

/// Runs git with a time limit, never asking for anything on a terminal.
pub fn git(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", std::env::var("GIT_SSH_COMMAND").unwrap_or_else(|_| "ssh -o BatchMode=yes -o ConnectTimeout=20".into()))
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git could not start (install git): {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {} took too long.", args.first().unwrap_or(&"")));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { stdout } else { err })
    }
}

const NET: Duration = Duration::from_secs(180);
const QUICK: Duration = Duration::from_secs(30);

impl Git {
    /// The working copy of `url` in `dir`.
    pub fn new(url: &str, branch: &str, dir: PathBuf) -> Result<Git, String> {
        if url.trim().is_empty() {
            return Err("Give the address of the Git repository.".into());
        }
        let branch = if branch.trim().is_empty() { "main" } else { branch.trim() };
        if branch.starts_with('-') || branch.contains("..") || branch.contains([' ', '\t', ':', '~', '^', '?', '*', '[', '\\']) {
            return Err("That is not a branch name.".into());
        }
        Ok(Git { url: url.trim().to_string(), branch: branch.to_string(), work: Folder::new(dir)? })
    }

    fn dir(&self) -> &Path {
        &self.work.root
    }
}

impl Transport for Git {
    fn begin(&mut self) -> Result<(), String> {
        let dir = self.dir().to_path_buf();
        if !dir.join(".git").nx_exists() {
            git(&dir, &["init", "-q"], QUICK)?;
            git(&dir, &["remote", "add", "origin", &self.url], QUICK)?;
        } else {
            git(&dir, &["remote", "set-url", "origin", &self.url], QUICK)?;
        }
        git(&dir, &["fetch", "-q", "origin"], NET).map_err(|e| format!("git fetch: {e}"))?;
        let remote_ref = format!("origin/{}", self.branch);
        let has_remote = git(&dir, &["rev-parse", "--verify", "-q", &remote_ref], QUICK).is_ok();
        if has_remote {
            // the bundle as the repository has it: whatever a failed run left here is dropped
            git(&dir, &["checkout", "-q", "-B", &self.branch, &remote_ref], QUICK)?;
            git(&dir, &["reset", "-q", "--hard", &remote_ref], QUICK)?;
            git(&dir, &["clean", "-q", "-fd"], QUICK)?;
        } else {
            // an empty repository (or a new branch): start one
            let _ = git(&dir, &["checkout", "-q", "--orphan", &self.branch], QUICK);
        }
        Ok(())
    }

    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.work.read(name)
    }

    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        self.work.write(name, data)
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        self.work.remove(name)
    }

    fn finish(&mut self, message: &str) -> Result<(), String> {
        let dir = self.dir().to_path_buf();
        git(&dir, &["add", "-A"], QUICK)?;
        if git(&dir, &["status", "--porcelain"], QUICK)?.is_empty() {
            return Ok(());
        }
        git(&dir, &["-c", "user.name=Neximus", "-c", "user.email=sync@neximus.invalid", "-c", "commit.gpgsign=false", "commit", "-q", "-m", message], QUICK)?;
        match git(&dir, &["push", "-q", "origin", &format!("HEAD:refs/heads/{}", self.branch)], NET) {
            Ok(_) => Ok(()),
            Err(e) if ["rejected", "non-fast-forward", "fetch first", "stale info"].iter().any(|w| e.contains(w)) => Err(RETRY.into()),
            Err(e) => Err(format!("git push: {e}")),
        }
    }
}

// ---------- a server (SFTP, FTP) ----------

pub struct Server {
    pub fs: Box<dyn RemoteFs>,
    pub dir: String,
    /// the SSH connection the SFTP channel lives on (dropped last)
    pub _conn: Option<crate::remote::ssh::Conn>,
}

impl Server {
    pub fn new(fs: Box<dyn RemoteFs>, dir: &str, conn: Option<crate::remote::ssh::Conn>) -> Result<Server, String> {
        let mut s = Server { fs, dir: String::new(), _conn: conn };
        let d = dir.trim().trim_end_matches('/');
        let d = if d.is_empty() { "neximus-sync" } else { d };
        s.dir = if d.starts_with('/') {
            d.to_string()
        } else {
            let home = s.fs.home().unwrap_or_else(|_| "/".into());
            format!("{}/{}", home.trim_end_matches('/'), d.trim_start_matches("~/"))
        };
        Ok(s)
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.dir)
    }

    /// mkdir -p
    fn make_dirs(&mut self, dir: &str) -> Result<(), String> {
        let mut at = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            at.push('/');
            at.push_str(part);
            match self.fs.stat(&at) {
                Some((true, _)) => {}
                Some((false, _)) => return Err(format!("{at} is a file, not a folder.")),
                None => self.fs.mkdir(&at)?,
            }
        }
        Ok(())
    }
}

impl Transport for Server {
    fn begin(&mut self) -> Result<(), String> {
        let d = self.dir.clone();
        self.make_dirs(&d)
    }

    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        check_name(name)?;
        let p = self.path(name);
        match self.fs.stat(&p) {
            None => Ok(None),
            Some((true, _)) => Err(format!("{p} is a folder.")),
            Some((false, _)) => self.fs.read(&p, 512 * 1024 * 1024).map(Some),
        }
    }

    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        check_name(name)?;
        let p = self.path(name);
        if let Some((dir, _)) = p.rsplit_once('/') {
            if self.fs.stat(dir).is_none() {
                let d = dir.to_string();
                self.make_dirs(&d)?;
            }
        }
        let tmp = format!("{p}.part");
        self.fs.write(&tmp, data)?;
        if self.fs.stat(&p).is_some() {
            let _ = self.fs.remove_file(&p);
        }
        self.fs.rename(&tmp, &p)
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        check_name(name)?;
        let p = self.path(name);
        if self.fs.stat(&p).is_some() {
            self.fs.remove_file(&p)?;
        }
        Ok(())
    }
}
