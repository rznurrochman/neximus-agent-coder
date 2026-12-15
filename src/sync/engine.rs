//! One run: read the bundle, merge it item by item with this machine, take what changed there, upload what changed
//! here. Blocking (scrypt, files, network): call it on a thread.
//!
//! The bundle:
//! - `neximus-sync.json`: { format, version, salt, check } in clear: the salt of the key and a check that the
//!   passphrase is the right one (the word "neximus-sync" sealed with the key)
//! - `manifest.nxs`: sealed { items: { key: { h: hash ("" = deleted), f: file, g: group, by: machine id, at } },
//!   machines: { id: { name, at } } }
//! - `items/<hash of the key>.nxs`: sealed { k: key, v: value }
//!
//! Sealing is the backups' AES-256-GCM with a key from the passphrase (scrypt N=2^15, r=8, p=1).
use super::config::{self, Conflict, Config, Conflicts, Group, MissingPaths, Run, State};
use super::items::{self, Applied};
use super::merge::{self, Act, Choice};
use super::transport::{self, Transport};
use crate::views::settings::local::{backup, crypto};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const HEADER: &str = "neximus-sync.json";
pub const MANIFEST: &str = "manifest.nxs";
const CHECK: &str = "neximus-sync";
const FORMAT: &str = "neximus-sync";
/// automatic backups made before a pull, kept
const KEEP_BACKUPS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// pull, merge, push
    Sync,
    Pull,
    Push,
}

impl Mode {
    pub fn key(self) -> &'static str {
        match self {
            Mode::Sync => "sync",
            Mode::Pull => "pull",
            Mode::Push => "push",
        }
    }
}

#[derive(Debug, Clone)]
pub enum RunError {
    /// the server's host key is unknown or changed: ask, then run again with `trust` = the fingerprint
    HostKey { fingerprint: String, key_type: String, changed: bool },
    Msg(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::HostKey { changed, .. } => f.write_str(if *changed { "The server's host key has CHANGED." } else { "The server's host key is not known yet." }),
            RunError::Msg(m) => f.write_str(m),
        }
    }
}

impl From<String> for RunError {
    fn from(s: String) -> Self {
        RunError::Msg(s)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Header {
    format: String,
    version: u32,
    salt: String,
    check: String,
    created_at: String,
    created_by: String,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct Entry {
    pub h: String,
    pub f: String,
    pub g: String,
    pub by: String,
    pub at: String,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct MachineInfo {
    pub name: String,
    pub at: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Manifest {
    pub generation: u64,
    pub items: BTreeMap<String, Entry>,
    pub machines: BTreeMap<String, MachineInfo>,
}

#[derive(Default, Debug)]
pub struct Outcome {
    pub pulled: usize,
    pub pushed: usize,
    pub deleted_here: usize,
    pub deleted_there: usize,
    pub conflicts: Vec<Conflict>,
    pub missing_paths: Vec<config::Missing>,
    pub backup: Option<String>,
    pub unreadable_secrets: usize,
    pub big_files: usize,
    pub applied: Applied,
    /// the bundle was made by this run
    pub created: bool,
    /// nothing there yet (a pull from an empty place)
    pub empty: bool,
    /// a host key the user trusted on the way: save it with the server
    pub trusted: Option<(String, String)>,
    pub errors: Vec<String>,
}

impl Outcome {
    pub fn summary(&self) -> String {
        if self.empty {
            return "Nothing to pull yet: the sync place is empty. Push from a machine first.".into();
        }
        let mut parts = Vec::new();
        if self.pulled > 0 {
            parts.push(format!("{} in", self.pulled));
        }
        if self.pushed > 0 {
            parts.push(format!("{} out", self.pushed));
        }
        if self.deleted_here > 0 {
            parts.push(format!("{} deleted here", self.deleted_here));
        }
        if self.deleted_there > 0 {
            parts.push(format!("{} deleted there", self.deleted_there));
        }
        if !self.conflicts.is_empty() {
            parts.push(backup::plural(self.conflicts.len(), "conflict"));
        }
        if self.applied.history_rows > 0 {
            parts.push(backup::plural(self.applied.history_rows, "history row") + " in");
        }
        if !self.errors.is_empty() {
            parts.push(backup::plural(self.errors.len(), "error"));
        }
        let mut text = if parts.is_empty() { "Everything is up to date".to_string() } else { parts.join(", ") };
        if self.created {
            text = format!("Sync place set up. {text}");
        }
        text
    }
}

pub fn seal_bytes(key: &[u8], text: &str) -> Result<Vec<u8>, String> {
    Ok(crypto::seal(key, text)?.into_bytes())
}

pub fn unseal_bytes(key: &[u8], bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "A damaged file in the bundle.".to_string())?;
    crypto::unseal(key, text.trim()).map_err(|e| if e == "wrong key" { "The bundle cannot be decrypted with this passphrase.".to_string() } else { format!("A damaged file in the bundle ({e}).") })
}

fn now() -> String {
    crate::agents::chrono_now()
}

/// The place of the config, opened (a server is logged in to).
pub fn open_transport(cfg: &Config, trust: Option<String>, trusted: &mut Option<(String, String)>) -> Result<Box<dyn Transport>, RunError> {
    match cfg.transport.as_str() {
        "folder" => Ok(Box::new(transport::Folder::new(cfg.folder.trim())?)),
        "git" => {
            let dir = config::dir().join("git").join(&items::sha_hex(cfg.target().as_bytes())[..12]);
            Ok(Box::new(transport::Git::new(&cfg.git_url, &cfg.git_branch, dir)?))
        }
        "server" => {
            use crate::remote::{fs, server, ssh};
            let db = items::open_db()?;
            let text: Option<String> = db
                .query_row("SELECT data FROM items WHERE collection = 'servers' AND id = ?1", &[&cfg.server_id], |r| r.get(0))
                .ok();
            let v: Value = text.and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| RunError::Msg("The server of the sync is no longer in the SSH menu: choose another.".into()))?;
            if server::is_ssh(&v) {
                let login = ssh::Login::saved(&v, trust)?;
                let conn = ssh::connect(&v, &login).map_err(|e| match e {
                    ssh::ConnectError::HostKey(k) => RunError::HostKey { fingerprint: k.fingerprint, key_type: k.key_type, changed: k.changed },
                    other => RunError::Msg(format!("{}: {other}", server::name(&v))),
                })?;
                if let Some(fp) = conn.trusted.clone() {
                    *trusted = Some((cfg.server_id.clone(), fp));
                }
                let sftp = conn.sftp()?;
                Ok(Box::new(transport::Server::new(Box::new(fs::SftpFs::new(sftp)), &cfg.remote_dir, Some(conn))?))
            } else {
                let password = if server::has_password(&v) { server::reveal_password(&v)? } else { String::new() };
                let f = fs::open_ftp(&v, &password)?;
                Ok(Box::new(transport::Server::new(f, &cfg.remote_dir, None)?))
            }
        }
        _ => Err(RunError::Msg("Choose where to sync first.".into())),
    }
}

fn read_item(t: &mut dyn Transport, key_bytes: &[u8], key: &str, e: &Entry) -> Result<Value, String> {
    let bytes = t.read(&e.f)?.ok_or_else(|| format!("{} is missing from the bundle.", items::label(key, None)))?;
    let doc: Value = serde_json::from_str(&unseal_bytes(key_bytes, &bytes)?).map_err(|_| "A damaged item in the bundle.".to_string())?;
    if doc.get("k").and_then(Value::as_str) != Some(key) {
        return Err("An item of the bundle is not what the manifest says.".into());
    }
    Ok(doc.get("v").cloned().unwrap_or(Value::Null))
}

fn save_backup(pass: &str) -> Result<String, String> {
    let bytes = backup::create(pass, true)?;
    let dir = config::dir().join("backups");
    crate::os::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = backup::file_name().replace("neximus-backup-", "before-sync-");
    let path = dir.join(&name);
    {
        use std::io::Write;
        use crate::os::posix::fs::OpenOptionsExt;
        let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let mut old: Vec<_> = crate::os::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("before-sync-")).map(|e| e.path()).collect();
    old.sort();
    while old.len() > KEEP_BACKUPS {
        let _ = crate::os::fs::remove_file(old.remove(0));
    }
    Ok(path.to_string_lossy().into_owned())
}

fn group_of_entry(key: &str, e: &Entry) -> Option<Group> {
    let g = match e.g.as_str() {
        "core" => Some(Group::Core),
        "conn" => Some(Group::Conn),
        "notes" => Some(Group::Notes),
        "accounts" => Some(Group::Accounts),
        _ => None,
    };
    // what this machine never syncs stays out, whatever the other machine thought
    items::group_of(key).and(g.or_else(|| items::group_of(key)))
}

/// A run, retried when another machine pushed to the Git repository at the same moment. `choices` settle
/// conflicts of the last run (they apply whatever the mode). The history of runs is kept.
pub fn run(mode: Mode, choices: &BTreeMap<String, Choice>, trust: Option<String>) -> Result<Outcome, RunError> {
    let mut last = Err(RunError::Msg("not run".into()));
    for _ in 0..3 {
        last = run_once(mode, choices, trust.clone());
        match &last {
            Err(RunError::Msg(m)) if m == transport::RETRY => continue,
            _ => break,
        }
    }
    if let Err(e) = &last {
        if !matches!(e, RunError::HostKey { .. }) {
            let mut st = State::load();
            st.add_run(Run { at: now(), mode: mode.key().into(), ok: false, text: e.to_string() });
            let _ = st.save();
        }
    }
    last
}

fn run_once(mode: Mode, choices: &BTreeMap<String, Choice>, trust: Option<String>) -> Result<Outcome, RunError> {
    let cfg = Config::load();
    if !cfg.configured() {
        return Err(RunError::Msg("Choose where to sync first.".into()));
    }
    let pass = cfg.passphrase_text().ok_or_else(|| RunError::Msg("Type the sync passphrase first (the same on every machine).".into()))?;
    let me = cfg.machine_id.clone();
    let mut out = Outcome::default();
    let mut t = open_transport(&cfg, trust, &mut out.trusted)?;
    t.begin()?;

    // the key
    let (key, header, created) = match t.read(HEADER)? {
        Some(bytes) => {
            let h: Header = serde_json::from_slice(&bytes).map_err(|_| "The sync place holds a damaged neximus-sync.json.".to_string())?;
            if h.format != FORMAT {
                return Err(RunError::Msg("The sync place holds something else than a Neximus sync.".into()));
            }
            let salt = base64::engine::general_purpose::STANDARD.decode(&h.salt).map_err(|_| "Damaged neximus-sync.json.".to_string())?;
            let key = crypto::backup_key(&pass, &salt);
            if crypto::unseal(&key, &h.check).ok().as_deref() != Some(CHECK) {
                return Err(RunError::Msg("Wrong passphrase: this sync place was set up with another one. Type the passphrase of your other machines.".into()));
            }
            (key, h, false)
        }
        None => {
            if mode == Mode::Pull {
                out.empty = true;
                return Ok(out);
            }
            let salt = crypto::random(16);
            let key = crypto::backup_key(&pass, &salt);
            let h = Header {
                format: FORMAT.into(),
                version: 1,
                salt: base64::engine::general_purpose::STANDARD.encode(&salt),
                check: crypto::seal(&key, CHECK)?,
                created_at: now(),
                created_by: cfg.machine_name.clone(),
            };
            (key, h, true)
        }
    };
    out.created = created;
    let mut fresh_bundle = created;
    let mut manifest: Manifest = match t.read(MANIFEST)? {
        Some(bytes) => serde_json::from_str(&unseal_bytes(&key, &bytes)?).map_err(|_| "The manifest of the bundle is damaged.".to_string())?,
        None => {
            fresh_bundle = true;
            Manifest::default()
        }
    };

    let db = items::open_db()?;
    let mut state = State::load();
    // a sync place without a bundle (a new one, or the folder of a drive that is not mounted, a wiped server folder):
    // what this machine remembers of the last sync says nothing about it, and must not turn every item into
    // "deleted on the other side"
    let base_all = if state.target == cfg.target() && !fresh_bundle { std::mem::take(&mut state.base) } else { BTreeMap::new() };
    let (local_items, skipped) = items::collect(&db, &cfg, false);
    out.unreadable_secrets = skipped.unreadable_secrets;
    out.big_files = skipped.big_files;

    // the three sides, of the groups this machine syncs
    let mut local: BTreeMap<String, String> = local_items.iter().map(|(k, it)| (k.clone(), it.hash.clone())).collect();
    let mut remote: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (k, e) in &manifest.items {
        let Some(g) = group_of_entry(k, e) else { continue };
        if !items::wanted(&cfg, k, g) {
            continue;
        }
        remote.insert(k.clone(), (!e.h.is_empty()).then(|| e.h.clone()));
    }
    let base: BTreeMap<String, String> = base_all
        .iter()
        .filter(|(k, _)| local.contains_key(*k) || remote.contains_key(*k) || items::group_of(k).is_some_and(|g| items::wanted(&cfg, k, g)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // the history of the other machines is only added to here: as far as this machine goes it never changes
    for k in remote.keys() {
        if k.starts_with("h/") && !k.ends_with(&format!("/{me}")) {
            if let Some(b) = base.get(k) {
                local.insert(k.clone(), b.clone());
            }
        }
    }

    let mut plan = merge::plan(&base, &local, &remote);
    // the user's choices for conflicts, and what the mode leaves out
    let mut both: Vec<String> = Vec::new();
    let mut skipped_keys: Vec<String> = Vec::new();
    for (k, act) in plan.iter_mut() {
        if *act == Act::Conflict {
            if let Some(c) = choices.get(k) {
                let l = local.get(k).map(String::as_str);
                let r = remote.get(k).and_then(|h| h.as_deref());
                *act = merge::resolve(l, r, *c);
                if *act == Act::Conflict && *c == Choice::Both {
                    if k.starts_with("c/") {
                        both.push(k.clone());
                    } else {
                        // keeping both of a setting or a file: this machine's wins, the other stays in the backup
                        *act = Act::Push;
                    }
                }
                continue;
            }
        }
        let resolved = choices.contains_key(k);
        let left_out = match mode {
            Mode::Pull => matches!(act, Act::Push | Act::DeleteRemote),
            Mode::Push => matches!(act, Act::Pull | Act::DeleteLocal),
            Mode::Sync => false,
        };
        if left_out && !resolved {
            skipped_keys.push(k.clone());
        }
    }
    let skipped_set: std::collections::BTreeSet<&String> = skipped_keys.iter().collect();
    let acts: Vec<(String, Act)> = plan.iter().filter(|(k, _)| !skipped_set.contains(k)).cloned().collect();

    // the bundle's versions this run needs: to take in, to keep twice, to show in a conflict
    let mut incoming: BTreeMap<String, Value> = BTreeMap::new();
    for (k, act) in &acts {
        let need = matches!(act, Act::Pull) || both.contains(k) || (*act == Act::Conflict && remote.get(k).is_some_and(Option::is_some));
        if need {
            let e = manifest.items.get(k).cloned().unwrap_or_default();
            match read_item(t.as_mut(), &key, k, &e) {
                Ok(v) => {
                    incoming.insert(k.clone(), v);
                }
                Err(err) => out.errors.push(format!("{}: {err}", items::label(k, None))),
            }
        }
    }

    // a backup before this machine's data changes
    let changes_here = acts.iter().any(|(k, a)| (matches!(a, Act::Pull) && incoming.contains_key(k)) || matches!(a, Act::DeleteLocal)) || !both.is_empty();
    if changes_here {
        out.backup = Some(save_backup(&pass).map_err(|e| RunError::Msg(format!("The backup before syncing failed, nothing was changed: {e}")))?);
    }

    let machine_name = |id: &str| manifest.machines.get(id).map(|m| m.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
    let mut new_base = base_all.clone();
    let mut copies: Vec<(String, Value)> = Vec::new();
    let mut conflicts = Vec::new();
    {
        db.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
        let tx = &db;
        for (k, act) in &acts {
            match act {
                Act::Pull => {
                    let Some(v) = incoming.get(k) else { continue };
                    match items::apply(tx, &cfg, k, v, &mut out.applied) {
                        Ok(()) => {
                            // history counts by its rows (Applied::history_rows)
                            out.pulled += usize::from(!k.starts_with("h/"));
                            if let Some(Some(h)) = remote.get(k) {
                                new_base.insert(k.clone(), h.clone());
                            }
                        }
                        Err(e) => out.errors.push(format!("{}: {e}", items::label(k, Some(v)))),
                    }
                }
                Act::DeleteLocal => match items::remove(tx, k, &mut out.applied) {
                    Ok(()) => {
                        out.deleted_here += 1;
                        new_base.remove(k);
                    }
                    Err(e) => out.errors.push(format!("{}: {e}", items::label(k, None))),
                },
                Act::Conflict if both.contains(k) => {
                    let Some(v) = incoming.get(k) else { continue };
                    let by = machine_name(&manifest.items.get(k).map(|e| e.by.clone()).unwrap_or_default());
                    match items::apply_copy(&tx, &cfg, k, v, &by, &mut out.applied) {
                        Ok(copy) => {
                            out.pulled += 1;
                            copies.push(copy);
                        }
                        Err(e) => out.errors.push(format!("{}: {e}", items::label(k, Some(v)))),
                    }
                }
                Act::Conflict => {
                    let e = manifest.items.get(k).cloned().unwrap_or_default();
                    let lv = local_items.get(k).map(|i| &i.value);
                    let (local_text, remote_text) = items::previews(k, lv, incoming.get(k));
                    conflicts.push(Conflict {
                        key: k.clone(),
                        label: items::label(k, lv.or(incoming.get(k))),
                        by: machine_name(&e.by),
                        at: e.at.clone(),
                        local: local_text,
                        remote: remote_text,
                        both: k.starts_with("c/") && lv.is_some() && incoming.contains_key(k),
                    });
                }
                Act::Same => {
                    match local.get(k) {
                        Some(h) => new_base.insert(k.clone(), h.clone()),
                        None => new_base.remove(k),
                    };
                }
                _ => {}
            }
        }
        db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    }

    // upload
    let stamp = now();
    let mut wrote = false;
    let upload = |t: &mut dyn Transport, manifest: &mut Manifest, k: &str, v: &Value, h: &str, g: Group| -> Result<(), String> {
        let f = items::file_of(k);
        let doc = json!({ "k": k, "v": v });
        t.write(&f, &seal_bytes(&key, &items::canonical(&doc))?)?;
        manifest.items.insert(k.to_string(), Entry { h: h.to_string(), f, g: g.key().into(), by: me.clone(), at: stamp.clone() });
        Ok(())
    };
    for (k, act) in &acts {
        let push = matches!(act, Act::Push) || both.contains(k);
        if push {
            let Some(it) = local_items.get(k) else { continue };
            match upload(t.as_mut(), &mut manifest, k, &it.value, &it.hash, it.group) {
                Ok(()) => {
                    wrote = true;
                    out.pushed += 1;
                    new_base.insert(k.clone(), it.hash.clone());
                }
                Err(e) => return Err(RunError::Msg(format!("Uploading {} failed: {e}", items::label(k, Some(&it.value))))),
            }
        } else if *act == Act::DeleteRemote {
            let f = manifest.items.get(k).map(|e| e.f.clone()).unwrap_or_default();
            if !f.is_empty() {
                t.remove(&f)?;
            }
            let g = local_items.get(k).map(|i| i.group).or_else(|| items::group_of(k)).unwrap_or(Group::Core);
            manifest.items.insert(k.clone(), Entry { h: String::new(), f: String::new(), g: g.key().into(), by: me.clone(), at: stamp.clone() });
            wrote = true;
            out.deleted_there += 1;
            new_base.remove(k);
        }
    }
    for (k, v) in &copies {
        let h = items::hash(v);
        let g = items::group_of(k).unwrap_or(Group::Core);
        upload(t.as_mut(), &mut manifest, k, v, &h, g)?;
        wrote = true;
        new_base.insert(k.clone(), h);
    }
    if wrote || created {
        manifest.generation += 1;
        manifest.machines.insert(me.clone(), MachineInfo { name: cfg.machine_name.clone(), at: stamp.clone() });
        if created {
            t.write(HEADER, serde_json::to_string_pretty(&header).map_err(|e| e.to_string())?.as_bytes())?;
        }
        t.write(MANIFEST, &seal_bytes(&key, &serde_json::to_string(&manifest).map_err(|e| e.to_string())?)?)?;
        t.finish(&format!("Neximus sync from {} ({})", cfg.machine_name, stamp))?;
    }

    // what this machine now agrees on, the conflicts left, the folders to map
    state.target = cfg.target();
    state.base = new_base;
    out.conflicts = conflicts.clone();
    let mut missing = MissingPaths::load();
    for m in &out.applied.missing {
        missing.items.retain(|x| x.agent_id != m.agent_id);
        missing.items.push(m.clone());
    }
    missing.items.retain(|m| !out.applied.gone_agents.contains(&m.agent_id));
    out.missing_paths = out.applied.missing.clone();
    let _ = missing.save();
    let mut kept = Conflicts::load();
    // a conflict of a group this run did not look at stays; the others are what this run found
    kept.items.retain(|c| !plan.iter().any(|(k, _)| k == &c.key));
    kept.items.extend(conflicts);
    let _ = kept.save();
    state.add_run(Run { at: stamp, mode: mode.key().into(), ok: out.errors.is_empty(), text: out.summary() });
    state.save()?;
    Ok(out)
}
