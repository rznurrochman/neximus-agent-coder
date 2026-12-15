//! The sync's own files, in <data>/sync/ (never synced, never in backups, so a copy of the data restored elsewhere
//! does not take this machine's id along):
//! - config.json: where, what, the passphrase (encrypted for this machine with crate::secrets), this machine
//! - state.json: the base (hashes agreed with the bundle at the last sync), the last run, the history of runs
//! - conflicts.json: the conflicts of the last run, with previews (secrets masked)
//! - missing.json: agents whose project folder does not exist on this machine
//! - backups/: the automatic backup made before a pull changes anything
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    crate::store::data_dir().join("sync")
}

fn read<T: for<'de> Deserialize<'de> + Default>(name: &str) -> T {
    crate::os::fs::read_to_string(dir().join(name)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write<T: Serialize>(name: &str, value: &T) -> Result<(), String> {
    use crate::os::posix::fs::{DirBuilderExt, OpenOptionsExt};
    let d = dir();
    let _ = crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&d);
    let tmp = d.join(format!(".{name}.tmp"));
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    {
        use std::io::Write;
        let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    crate::os::fs::rename(&tmp, d.join(name)).map_err(|e| e.to_string())
}

/// The four groups of what is synced (the user's choice: all four).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Group {
    /// agents, settings, layouts, shortcuts, snippets, flows, plugins
    Core,
    /// servers, SQL / API / remote-access connections, .env vault, the secrets in them
    Conn,
    /// notes, todos, saved queries, SQL scripts, history (and recordings when switched on)
    Notes,
    /// the CLI agents' accounts (their login files) and their usage
    Accounts,
}

impl Group {
    pub fn key(self) -> &'static str {
        match self {
            Group::Core => "core",
            Group::Conn => "conn",
            Group::Notes => "notes",
            Group::Accounts => "accounts",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Groups {
    pub core: bool,
    pub conn: bool,
    pub notes: bool,
    pub accounts: bool,
    /// the recordings of the agents' sessions (can be big): off unless switched on
    pub recordings: bool,
}

impl Default for Groups {
    fn default() -> Self {
        Groups { core: true, conn: true, notes: true, accounts: true, recordings: false }
    }
}

impl Groups {
    pub fn on(&self, g: Group) -> bool {
        match g {
            Group::Core => self.core,
            Group::Conn => self.conn,
            Group::Notes => self.notes,
            Group::Accounts => self.accounts,
        }
    }
    pub fn set(&mut self, g: Group, on: bool) {
        match g {
            Group::Core => self.core = on,
            Group::Conn => self.conn = on,
            Group::Notes => self.notes = on,
            Group::Accounts => self.accounts = on,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    /// "folder", "git" or "server" ("" = not set up)
    pub transport: String,
    pub folder: String,
    pub git_url: String,
    pub git_branch: String,
    /// a server of the SSH menu (SFTP, or FTP / FTPS)
    pub server_id: String,
    pub remote_dir: String,
    pub groups: Groups,
    /// the passphrase, encrypted for this machine (crate::secrets "nx1:")
    pub passphrase: String,
    pub machine_id: String,
    pub machine_name: String,
    /// project folders: the path an agent has in the bundle (another machine's) → the folder on this machine
    pub path_map: BTreeMap<String, String>,
    /// the projects folders of this machine, by name ("work" -> /home/me/Work): an agent's folder inside one travels as
    /// "@projects/<name>/<path in it>", so each machine finds it in its own folder of that name (the desktop's folders
    /// of choice, the server's /srv/neximus/...). Every agent's folder lives in one of them.
    pub projects: BTreeMap<String, String>,
    /// the same names on the server of the web version (for the Workspace files): name -> folder there
    pub files_remote: BTreeMap<String, String>,
    /// Workspace files: the saved SSH server they are sent to and got from (the web version's server), and what is
    /// never sent (one pattern per line, .gitignore style)
    pub files_server_id: String,
    pub files_ignore: String,
    /// (before named folders: one folder, now the one named "projects")
    #[serde(skip_serializing)]
    pub projects_root: String,
}

/// The bundle's name of a folder inside a projects folder of a machine: "@projects/<name>/<path in it>".
pub const PROJECTS_PREFIX: &str = "@projects/";

/// The name of the one projects folder of a setup without names.
pub const DEFAULT_PROJECTS_NAME: &str = "projects";

/// A name of a projects folder: letters, digits, "-" and "_" (it is a part of the paths in the bundle).
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 40 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// "work=/srv/work;home=/srv/home" (or one path: named "projects") into name -> folder.
pub fn parse_projects_env(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, path) = match part.split_once('=') {
            Some((n, p)) => (n.trim().to_string(), p.trim()),
            None => (DEFAULT_PROJECTS_NAME.to_string(), part),
        };
        if valid_name(&name) && path.starts_with('/') {
            out.insert(name, path.trim_end_matches('/').to_string());
        }
    }
    out
}

/// What is never sent with the Workspace files unless the list is changed: what is made again from the sources, or
/// belongs to one machine. A project's own .gitignore is honoured as well.
pub const DEFAULT_FILES_IGNORE: &str = "node_modules/\ntarget/\ndist/\nbuild/\n.venv/\nvenv/\n__pycache__/\n.next/\n.nuxt/\n.cache/\n.gradle/\n.idea/\n*.log\n.DS_Store\n.neximus-sync-history/";

pub fn hostname() -> String {
    crate::os::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "this machine".into())
}

impl Config {
    /// The saved config, with this machine's id made the first time.
    pub fn load() -> Config {
        let mut c: Config = read("config.json");
        if c.machine_id.is_empty() {
            c.machine_id = crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::random(8));
            if c.machine_name.is_empty() {
                c.machine_name = hostname();
            }
            let _ = c.save();
        }
        // the single projects folder of before becomes the one named "projects" (it is not saved any more)
        if c.projects.is_empty() && !c.projects_root.trim().is_empty() {
            c.projects.insert(DEFAULT_PROJECTS_NAME.into(), c.projects_root.trim().trim_end_matches('/').to_string());
        }
        if c.git_branch.is_empty() {
            c.git_branch = "main".into();
        }
        if c.remote_dir.is_empty() {
            c.remote_dir = "neximus-sync".into();
        }
        c
    }

    pub fn save(&self) -> Result<(), String> {
        write("config.json", self)
    }

    pub fn configured(&self) -> bool {
        match self.transport.as_str() {
            "folder" => !self.folder.trim().is_empty(),
            "git" => !self.git_url.trim().is_empty(),
            "server" => !self.server_id.is_empty(),
            _ => false,
        }
    }

    /// Where the bundle is, as one string: the base belongs to one place (another place starts from nothing).
    pub fn target(&self) -> String {
        match self.transport.as_str() {
            "folder" => format!("folder:{}", self.folder.trim()),
            "git" => format!("git:{}#{}", self.git_url.trim(), self.git_branch.trim()),
            "server" => format!("server:{}:{}", self.server_id, self.remote_dir.trim()),
            _ => String::new(),
        }
    }

    pub fn target_label(&self) -> String {
        match self.transport.as_str() {
            "folder" => format!("folder {}", self.folder.trim()),
            "git" => format!("Git {} ({})", self.git_url.trim(), self.git_branch.trim()),
            "server" => format!("server {}", self.remote_dir.trim()),
            _ => "not set up".into(),
        }
    }

    pub fn passphrase_text(&self) -> Option<String> {
        if self.passphrase.is_empty() {
            return None;
        }
        crate::secrets::unprotect(&self.passphrase).ok()
    }

    pub fn set_passphrase(&mut self, text: &str) -> Result<(), String> {
        if text.chars().count() < 8 {
            return Err("Use a passphrase of at least 8 characters.".into());
        }
        self.passphrase = crate::secrets::protect(text)?;
        Ok(())
    }

    /// A folder of another machine as this machine knows it.
    pub fn local_path(&self, bundle_path: &str) -> String {
        if let Some(rest) = bundle_path.strip_prefix(PROJECTS_PREFIX) {
            let (name, rel) = rest.split_once('/').unwrap_or((rest, ""));
            if let Some(root) = self.projects().get(name) {
                return if rel.is_empty() { root.clone() } else { format!("{root}/{rel}") };
            }
        }
        self.path_map.get(bundle_path).cloned().unwrap_or_else(|| bundle_path.to_string())
    }

    /// A folder of this machine as the bundle names it: "@projects/..." inside the projects folder, else the other
    /// machine's path when it was mapped, else as it is.
    pub fn bundle_path(&self, local: &str) -> String {
        if let Some((name, rel)) = self.in_projects(local) {
            return if rel.is_empty() { format!("{PROJECTS_PREFIX}{name}") } else { format!("{PROJECTS_PREFIX}{name}/{rel}") };
        }
        self.path_map.iter().find(|(_, l)| l.as_str() == local).map(|(b, _)| b.clone()).unwrap_or_else(|| local.to_string())
    }

    /// The projects folders of this machine, by name: the ones set (Settings > Sync, or the web version's Settings),
    /// else the server's from its service (NEXIMUS_PROJECTS="name=/path;name2=/path2", or one path, named "projects").
    pub fn projects(&self) -> BTreeMap<String, String> {
        let clean = |p: &str| p.trim().trim_end_matches('/').to_string();
        let mut out: BTreeMap<String, String> = self.projects.iter().filter(|(n, p)| valid_name(n) && !p.trim().is_empty()).map(|(n, p)| (n.clone(), clean(p))).collect();
        if out.is_empty() && !self.projects_root.trim().is_empty() {
            out.insert(DEFAULT_PROJECTS_NAME.into(), clean(&self.projects_root));
        }
        if out.is_empty() {
            out = parse_projects_env(&std::env::var("NEXIMUS_PROJECTS").unwrap_or_default());
        }
        out
    }

    /// (name, path inside it, "" for the folder itself) of `folder`, None when it is in no projects folder. The
    /// deepest folder wins when one lies inside another.
    pub fn in_projects(&self, folder: &str) -> Option<(String, String)> {
        let f = folder.trim_end_matches('/');
        let mut best: Option<(String, String, usize)> = None;
        for (name, root) in self.projects() {
            let rel = if f == root {
                Some(String::new())
            } else {
                f.strip_prefix(&format!("{root}/")).filter(|r| !r.split('/').any(|p| p.is_empty() || p == "." || p == "..")).map(String::from)
            };
            if let Some(rel) = rel {
                if best.as_ref().is_none_or(|b| root.len() > b.2) {
                    best = Some((name, rel, root.len()));
                }
            }
        }
        best.map(|(n, r, _)| (n, r))
    }

    /// The server's folder of a projects folder name (for the Workspace files).
    pub fn files_remote(&self, name: &str) -> Option<String> {
        self.files_remote.get(name).map(|p| p.trim().trim_end_matches('/').to_string()).filter(|p| p.starts_with('/'))
    }

    /// The ignore list of the Workspace files (the default one until it was changed).
    pub fn files_ignore(&self) -> String {
        if self.files_ignore.trim().is_empty() {
            DEFAULT_FILES_IGNORE.to_string()
        } else {
            self.files_ignore.clone()
        }
    }

}

/// One run, for the history list.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Run {
    pub at: String,
    pub mode: String,
    pub ok: bool,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub target: String,
    /// key → hash agreed with the bundle
    pub base: BTreeMap<String, String>,
    pub last_at: String,
    pub last_ok: bool,
    pub last_text: String,
    pub history: Vec<Run>,
}

impl State {
    pub fn load() -> State {
        read("state.json")
    }
    pub fn save(&self) -> Result<(), String> {
        write("state.json", self)
    }
    pub fn add_run(&mut self, run: Run) {
        self.last_at = run.at.clone();
        self.last_ok = run.ok;
        self.last_text = run.text.clone();
        self.history.insert(0, run);
        self.history.truncate(50);
    }
}

/// A conflict waiting for the user's choice.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Conflict {
    pub key: String,
    pub label: String,
    /// the machine that wrote the bundle's version, and when
    pub by: String,
    pub at: String,
    /// previews (pretty JSON or a file's size), secrets masked; "" = deleted on that side
    pub local: String,
    pub remote: String,
    /// "keep both" makes sense (an item of a collection: the other one becomes a copy)
    pub both: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Conflicts {
    pub items: Vec<Conflict>,
}

impl Conflicts {
    pub fn load() -> Conflicts {
        read("conflicts.json")
    }
    pub fn save(&self) -> Result<(), String> {
        write("conflicts.json", self)
    }
}

/// An agent whose project folder (as another machine has it) does not exist here.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Missing {
    pub agent_id: String,
    pub name: String,
    pub path: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct MissingPaths {
    pub items: Vec<Missing>,
}

impl MissingPaths {
    pub fn load() -> MissingPaths {
        read("missing.json")
    }
    pub fn save(&self) -> Result<(), String> {
        write("missing.json", self)
    }
}
