//! Workspace files: an agent's folder sent to the web version's server, or got from it, by hand (Settings > Sync sets
//! the server and the two projects folders; every agent's folder lives inside the projects folder of its machine, so
//! `<local projects>/X` is `<server projects>/X`).
//!
//! Per file the newer side wins: a send copies what is new or newer here, a get what is new or newer there; a file
//! that is newer on the side it would go to is left alone and reported. The copy of a file that is about to be
//! replaced is kept first in `<projects folder>/.neximus-sync-history/<time>/` of that side. Nothing is deleted on the
//! other side. What the ignore list (and the project's own .gitignore) names is never sent.
//!
//! The files go as one tar stream through SSH (the server needs tar), with their times, so a second run finds them
//! the same.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::Config;
use crate::remote::xfer;
use crate::views::publish::kit::{nodes, ssh as pssh};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// this machine → the server
    Send,
    /// the server → this machine
    Get,
}

/// name → (size, modification time in whole seconds)
pub type Listing = BTreeMap<String, (u64, i64)>;

/// What a run does, worked out before it copies anything.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    /// copied: new on the receiving side, or older there
    pub copy: Vec<String>,
    /// of those, the ones that exist on the receiving side (their old copy goes to the history first)
    pub replace: Vec<String>,
    /// newer on the receiving side: left alone
    pub newer_there: Vec<String>,
    /// the same on both sides
    pub same: usize,
    pub bytes: u64,
}

/// Same size and time (to the second: FAT and some file systems keep two): nothing to copy.
fn same(a: (u64, i64), b: (u64, i64)) -> bool {
    a.0 == b.0 && (a.1 - b.1).abs() <= 1
}

/// The plan from the listing of the sending side (`from`) and of the receiving side (`to`).
pub fn plan(from: &Listing, to: &Listing) -> Plan {
    let mut p = Plan::default();
    for (name, &a) in from {
        match to.get(name) {
            None => {
                p.copy.push(name.clone());
                p.bytes += a.0;
            }
            Some(&b) if same(a, b) => p.same += 1,
            // (a file changed within the same second with another size is taken as newer)
            Some(&b) if a.1 > b.1 || (a.1 == b.1 && a.0 != b.0) => {
                p.copy.push(name.clone());
                p.replace.push(name.clone());
                p.bytes += a.0;
            }
            Some(_) => p.newer_there.push(name.clone()),
        }
    }
    p
}

/// What is never sent: the ignore list (.gitignore style) and the project's own .gitignore.
pub fn matcher(dir: &Path, list: &str) -> Gitignore {
    let mut b = GitignoreBuilder::new(dir);
    for line in list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let _ = b.add_line(None, line);
    }
    // (read through crate::os::fs: in the Android app the folder is the server's)
    if let Ok(own) = crate::os::fs::read_to_string(dir.join(".gitignore")) {
        for line in own.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let _ = b.add_line(None, line);
        }
    }
    // the version control's own folder never travels: git is the way to move history
    let _ = b.add_line(None, ".git/");
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

fn ignored(m: &Gitignore, rel: &str, dir: bool) -> bool {
    m.matched_path_or_any_parents(rel, dir).is_ignore()
}

/// The files of a folder of this machine that are not ignored (links are left out: they may point anywhere).
pub fn local_listing(dir: &Path, m: &Gitignore) -> Listing {
    let mut out = Listing::new();
    let mut walk = walkdir::WalkDir::new(dir).follow_links(false).min_depth(1).into_iter();
    while let Some(Ok(e)) = walk.next() {
        let Ok(rel) = e.path().strip_prefix(dir) else { continue };
        let rel = rel.to_string_lossy().into_owned();
        let is_dir = e.file_type().is_dir();
        if ignored(m, &rel, is_dir) {
            if is_dir {
                walk.skip_current_dir();
            }
            continue;
        }
        if !e.file_type().is_file() {
            continue;
        }
        if let Ok(md) = e.metadata() {
            let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            out.insert(rel, (md.len(), mtime));
        }
    }
    out
}

/// The listing of the server's folder, the same files left out.
pub fn remote_listing(text: &str, m: &Gitignore) -> Listing {
    nodes::parse_remote_list(text).into_iter().filter(|(rel, _)| !ignored(m, rel, false)).collect()
}

/// Where an agent's files are on both sides: here, on the server, the projects folders' name and the path in it.
#[derive(Debug)]
pub struct Place {
    pub local: PathBuf,
    pub remote: String,
    pub name: String,
    pub rel: String,
    /// the projects folders on both sides (their .neximus-sync-history keeps the replaced copies)
    pub local_root: String,
    pub remote_root: String,
}

pub fn folders(cfg: &Config, agent_folder: &str) -> Result<Place, String> {
    let projects = cfg.projects();
    if projects.is_empty() {
        return Err("Set the projects folders of this machine first (Settings > Sync > Workspace files).".into());
    }
    let Some((name, rel)) = cfg.in_projects(agent_folder) else {
        let list: Vec<String> = projects.iter().map(|(n, p)| format!("{n} ({p})")).collect();
        return Err(format!("The folder of this agent ({agent_folder}) is in none of the projects folders: {}. Only folders inside them are synced: move the project into one (or add its folder in Settings > Sync).", list.join(", ")));
    };
    if rel.is_empty() {
        return Err(format!("The agent's folder is the projects folder \"{name}\" itself: give the agent the folder of one project."));
    }
    let Some(remote_root) = cfg.files_remote(&name) else {
        return Err(format!("The server's folder of \"{name}\" is not set yet (Settings > Sync > Workspace files)."));
    };
    Ok(Place { local: PathBuf::from(agent_folder), remote: format!("{remote_root}/{rel}"), local_root: projects[&name].clone(), remote_root, name, rel })
}

/// "20261124-093015", local time: the history folder of one run.
fn stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&(t as libc::time_t), &mut tm) };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// The result of a run.
#[derive(Debug, Default, Clone)]
pub struct Outcome {
    pub copied: usize,
    pub bytes: u64,
    pub newer_there: Vec<String>,
    pub same: usize,
    /// where the copies of the replaced files went
    pub history: Option<String>,
}

/// The saved server the files go to, connected (with its saved password or keys).
fn connect(cfg: &Config) -> Result<(pssh::Conn, Value), String> {
    if cfg.files_server_id.trim().is_empty() {
        return Err("Choose the server of the Workspace files first (Settings > Sync > Workspace files).".into());
    }
    let servers = crate::store::Store::open().map_err(|e| e.to_string())?.items("servers");
    let server = servers.into_iter().find(|s| s["id"].as_str() == Some(cfg.files_server_id.as_str())).ok_or("The server of the Workspace files was deleted: choose another one in Settings > Sync.")?;
    let password = pssh::password_of(&server)?;
    match pssh::connect(&server, &password, None) {
        Ok((c, _)) => Ok((c, server)),
        Err(pssh::ConnectError::HostKey(_)) => Err(format!("The host key of {} is not trusted yet: connect to it once in the SSH menu.", server["name"].as_str().unwrap_or("the server"))),
        Err(pssh::ConnectError::Other(e)) => Err(e),
    }
}

/// Runs a command on the server: (exit code, its output).
fn run(conn: &pssh::Conn, cmd: &str, cancel: &AtomicBool) -> Result<(i32, String), String> {
    pssh::exec_quiet(conn, &xfer::sh(cmd), cancel, Duration::from_secs(300), 64 * 1024 * 1024)
}

/// Works out a run without copying anything: (plan, the server's listing was there at all).
pub fn preview(cfg: &Config, agent_folder: &str, ignore: &str, dir: Direction, cancel: &AtomicBool) -> Result<Plan, String> {
    let place = folders(cfg, agent_folder)?;
    let (conn, _) = connect(cfg)?;
    let (here, there) = listings(&conn, &place.local, &place.remote, ignore, cancel)?;
    Ok(match dir {
        Direction::Send => plan(&here, &there),
        Direction::Get => plan(&there, &here),
    })
}

fn listings(conn: &pssh::Conn, local: &Path, remote: &str, ignore: &str, cancel: &AtomicBool) -> Result<(Listing, Listing), String> {
    if !local.nx_is_dir() {
        crate::os::fs::create_dir_all(local).map_err(|e| format!("{}: {e}", local.display()))?;
    }
    let m = matcher(local, ignore);
    // (the Android app: the folder is the server's, walked there in one call)
    let here = if crate::os::remote() {
        let v = crate::os::calls::call("sync.listing", serde_json::json!({ "dir": local.to_string_lossy(), "ignore": ignore }))?;
        serde_json::from_value(v).map_err(|e| e.to_string())?
    } else {
        local_listing(local, &m)
    };
    let (code, out) = run(conn, &nodes::remote_list_script(remote), cancel)?;
    let there = match code {
        0 => remote_listing(&out, &m),
        3 => Listing::new(), // no such folder there yet
        c => return Err(format!("Could not list {remote} on the server (exit code {c}).")),
    };
    Ok((here, there))
}

/// Sends or gets the files of an agent's folder. `progress` gets (bytes so far, bytes in all).
pub fn sync(cfg: &Config, agent_folder: &str, ignore: &str, dir: Direction, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<Outcome, String> {
    let place = folders(cfg, agent_folder)?;
    let (local, remote) = (place.local.clone(), place.remote.clone());
    let (conn, _) = connect(cfg)?;
    let (here, there) = listings(&conn, &local, &remote, ignore, cancel)?;
    let p = match dir {
        Direction::Send => plan(&here, &there),
        Direction::Get => plan(&there, &here),
    };
    let mut out = Outcome { newer_there: p.newer_there.clone(), same: p.same, ..Default::default() };
    if p.copy.is_empty() {
        return Ok(out);
    }
    let when = stamp();
    let shq = xfer::shq;
    match dir {
        Direction::Send => {
            // the server's copies of what is replaced, first
            if !p.replace.is_empty() {
                let hist = format!("{}/.neximus-sync-history/{when}/{}", place.remote_root, place.rel);
                let list = xfer::nul_list(&p.replace);
                let mut r: &[u8] = &list;
                // (through tar: the copies keep their times and folders, and no `cp --parents` is needed)
                let cmd = format!("mkdir -p {h} && cd {d} && tar -cf - --null --no-recursion -T - | tar -xf - -C {h} --no-same-owner", h = shq(&hist), d = shq(&remote));
                let ended = xfer::pump(&conn.sess, &xfer::sh(&cmd), Some(&mut r), None, &mut || !cancel.load(std::sync::atomic::Ordering::Relaxed))?;
                if ended.code != 0 {
                    return Err(format!("Could not keep the server's copies of the replaced files: {}. Nothing was sent.", ended.why()));
                }
                out.history = Some(format!("{hist} (on the server)"));
            }
            let mut packer = xfer::pack(xfer::Source::Tar { dir: &local, names: xfer::nul_list(&p.copy), recursive: false }, xfer::Codec::None)?;
            let mut stream = packer.take();
            let total = p.bytes;
            let input = packer.input.clone();
            let mut tick = || {
                progress(input.load(std::sync::atomic::Ordering::Relaxed), total);
                !cancel.load(std::sync::atomic::Ordering::Relaxed)
            };
            let cmd = format!("mkdir -p {d} && tar -xf - -C {d} --no-same-owner", d = shq(&remote));
            let ended = xfer::pump(&conn.sess, &xfer::sh(&cmd), Some(&mut stream), None, &mut tick);
            drop(stream);
            if !matches!(ended, Ok(ref e) if e.code == 0) {
                packer.kill();
            }
            let packed = packer.finish();
            let ended = ended?;
            if ended.code != 0 {
                return Err(format!("Unpacking on the server failed: {}", ended.why()));
            }
            packed?;
        }
        Direction::Get => {
            if !p.replace.is_empty() {
                let hist = PathBuf::from(&place.local_root).join(".neximus-sync-history").join(&when).join(&place.rel);
                for rel in &p.replace {
                    let to = hist.join(rel);
                    if let Some(parent) = to.parent() {
                        crate::os::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    crate::os::fs::copy(local.join(rel), &to).map_err(|e| format!("Could not keep the copy of {rel}: {e}. Nothing was got."))?;
                    if let Ok(md) = crate::os::fs::metadata(local.join(rel)) {
                        if let Ok(t) = md.modified() {
                            let _ = crate::os::fs::File::options().write(true).open(&to).and_then(|f| f.set_modified(t));
                        }
                    }
                }
                out.history = Some(hist.to_string_lossy().into_owned());
            }
            let mut unpacker = xfer::unpack(xfer::Sink::Tar(&local), xfer::Codec::None)?;
            let list = xfer::nul_list(&p.copy);
            let mut names: &[u8] = &list;
            let total = p.bytes;
            let got = unpacker.input.clone();
            let mut tick = || {
                progress(got.load(std::sync::atomic::Ordering::Relaxed), total);
                !cancel.load(std::sync::atomic::Ordering::Relaxed)
            };
            let cmd = format!("cd {d} && tar -cf - --null --no-recursion -T -", d = shq(&remote));
            let ended = xfer::pump(&conn.sess, &xfer::sh(&cmd), Some(&mut names), Some(unpacker.writer()), &mut tick);
            if !matches!(ended, Ok(ref e) if e.code == 0) {
                unpacker.kill();
            }
            let unpacked = unpacker.finish();
            let ended = ended?;
            if ended.code != 0 {
                return Err(format!("Packing on the server failed: {}", ended.why()));
            }
            unpacked?;
        }
    }
    out.copied = p.copy.len();
    out.bytes = p.bytes;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: &[(&str, u64, i64)]) -> Listing {
        v.iter().map(|(n, s, t)| (n.to_string(), (*s, *t))).collect()
    }

    #[test]
    fn the_newer_side_wins() {
        let here = l(&[("new.txt", 5, 100), ("same.txt", 3, 50), ("newer-here.txt", 4, 200), ("newer-there.txt", 4, 100), ("one-second.txt", 9, 101)]);
        let there = l(&[("same.txt", 3, 50), ("newer-here.txt", 4, 150), ("newer-there.txt", 4, 300), ("one-second.txt", 9, 100), ("only-there.txt", 1, 1)]);
        let p = plan(&here, &there);
        assert_eq!(p.copy, vec!["new.txt".to_string(), "newer-here.txt".to_string()]);
        assert_eq!(p.replace, vec!["newer-here.txt".to_string()]);
        assert_eq!(p.newer_there, vec!["newer-there.txt".to_string()]);
        assert_eq!(p.same, 2, "same, and a second apart with the same size");
        assert_eq!(p.bytes, 9);
        // the other way round: nothing is deleted, what is only there comes here
        let back = plan(&there, &here);
        assert!(back.copy.contains(&"only-there.txt".to_string()) && back.copy.contains(&"newer-there.txt".to_string()));
    }

    #[test]
    fn ignored_files_stay() {
        let dir = std::env::temp_dir().join(format!("nx-sync-ignore-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        for f in ["src/main.rs", "node_modules/x/i.js", "target/debug/app", ".git/HEAD", "app.log", "keep/app.log.txt", "secret.key", "deep/node_modules/y.js"] {
            let p = dir.join(f);
            crate::os::fs::create_dir_all(p.parent().unwrap()).unwrap();
            crate::os::fs::write(p, "x").unwrap();
        }
        crate::os::fs::write(dir.join(".gitignore"), "*.key\n").unwrap();
        let m = matcher(&dir, super::super::config::DEFAULT_FILES_IGNORE);
        let names: Vec<String> = local_listing(&dir, &m).into_keys().collect();
        assert_eq!(names, vec![".gitignore".to_string(), "keep/app.log.txt".to_string(), "src/main.rs".to_string()]);
        // the server's listing is filtered the same way
        let remote = remote_listing("./src/main.rs|1|100.5\n./node_modules/z.js|1|1\n./b.key|1|1\n", &m);
        assert_eq!(remote.keys().cloned().collect::<Vec<_>>(), vec!["src/main.rs".to_string()]);
        // and a list the user shortened: the logs travel then
        let m2 = matcher(&dir, "node_modules/");
        assert!(local_listing(&dir, &m2).contains_key("app.log"));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// A send and a get through a throwaway sshd: new and newer files go, a file newer on the other side stays,
    /// the replaced copy is kept in the history, ignored files never travel, nothing is deleted.
    /// `NEXIMUS_SSHD_TEST=1 cargo test workspace_files_over_ssh -- --nocapture`
    #[test]
    fn workspace_files_over_ssh() {
        let Some(d) = crate::remote::tests::TestSshd::start("sync-files-sshd", 21) else { return };
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("NEXIMUS_DATA", d.tmp.join("state.json"));
        let srv = d.trusted();
        let store = crate::store::Store::open().unwrap();
        store.put("servers", srv["id"].as_str().unwrap(), &srv);
        let here_root = d.tmp.join("desktop-projects");
        let there_root = d.tmp.join("server-projects");
        let cfg = Config {
            projects: [("work".to_string(), here_root.to_string_lossy().into_owned())].into(),
            files_remote: [("work".to_string(), there_root.to_string_lossy().into_owned())].into(),
            files_server_id: srv["id"].as_str().unwrap().into(),
            ..Default::default()
        };
        let agent = here_root.join("shop");
        let w = |p: &Path, text: &str, age: u64| {
            crate::os::fs::create_dir_all(p.parent().unwrap()).unwrap();
            crate::os::fs::write(p, text).unwrap();
            let t = std::time::SystemTime::now() - Duration::from_secs(age);
            crate::os::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        w(&agent.join("index.html"), "v1 here", 600);
        w(&agent.join("src/app.js"), "app", 600);
        w(&agent.join("node_modules/x/i.js"), "dep", 600);
        let cancel = AtomicBool::new(false);
        let ignore = cfg.files_ignore();
        let folder = agent.to_string_lossy().into_owned();
        // first send: everything but the ignored
        let o = sync(&cfg, &folder, &ignore, Direction::Send, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(o.copied, 2, "{o:?}");
        assert_eq!(crate::os::fs::read_to_string(there_root.join("shop/index.html")).unwrap(), "v1 here");
        assert!(!there_root.join("shop/node_modules").nx_exists());
        // a second send finds them the same (the times travelled)
        assert_eq!(sync(&cfg, &folder, &ignore, Direction::Send, &cancel, &mut |_, _| {}).unwrap().copied, 0);
        // changed on the server (newer) and here (older): a send leaves the server's, a get brings it and keeps ours
        w(&there_root.join("shop/index.html"), "v2 server", 10);
        w(&agent.join("index.html"), "v1 edited here", 300);
        w(&there_root.join("shop/only-there.txt"), "s", 10);
        let o = sync(&cfg, &folder, &ignore, Direction::Send, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!((o.copied, o.newer_there.clone()), (0, vec!["index.html".to_string()]));
        assert_eq!(crate::os::fs::read_to_string(there_root.join("shop/index.html")).unwrap(), "v2 server");
        let o = sync(&cfg, &folder, &ignore, Direction::Get, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(o.copied, 2, "{o:?}");
        assert_eq!(crate::os::fs::read_to_string(agent.join("index.html")).unwrap(), "v2 server");
        assert!(agent.join("only-there.txt").nx_exists());
        let hist = PathBuf::from(o.history.clone().unwrap());
        assert_eq!(crate::os::fs::read_to_string(hist.join("index.html")).unwrap(), "v1 edited here", "the replaced copy is kept");
        // a send that replaces on the server keeps the server's copy there; nothing is deleted anywhere
        w(&agent.join("src/app.js"), "app v2", 1);
        let o = sync(&cfg, &folder, &ignore, Direction::Send, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(o.copied, 1);
        assert!(o.history.as_deref().is_some_and(|h| h.contains(".neximus-sync-history")));
        let kept: Vec<_> = walkdir::WalkDir::new(there_root.join(".neximus-sync-history")).into_iter().flatten().filter(|e| e.file_name() == "app.js").collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(crate::os::fs::read_to_string(kept[0].path()).unwrap(), "app");
        assert!(agent.join("node_modules/x/i.js").nx_exists());
        drop(d);
    }

    #[test]
    fn folders_inside_the_projects_folders() {
        let named = |v: &[(&str, &str)]| -> BTreeMap<String, String> { v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let cfg = Config {
            projects: named(&[("work", "/home/me/Work/"), ("home", "/home/me/Projects"), ("inner", "/home/me/Projects/clients")]),
            files_remote: named(&[("work", "/srv/neximus/work"), ("home", "/srv/neximus/home")]),
            ..Default::default()
        };
        let p = folders(&cfg, "/home/me/Work/shop/api").unwrap();
        assert_eq!((p.name.as_str(), p.rel.as_str(), p.remote.as_str(), p.remote_root.as_str()), ("work", "shop/api", "/srv/neximus/work/shop/api", "/srv/neximus/work"));
        assert!(folders(&cfg, "/home/me/Other/x").unwrap_err().contains("none of the projects folders"));
        assert!(folders(&cfg, "/home/me/Work").is_err());
        assert!(folders(&cfg, "/home/me/Work/../etc").is_err());
        // the deepest folder wins; one with no server folder says so
        assert!(folders(&cfg, "/home/me/Projects/clients/x").unwrap_err().contains("\"inner\" is not set"));
        assert!(folders(&Config::default(), "/x").unwrap_err().contains("Set the projects folders"));
        // the bundle names a folder by its projects folder's name, and each machine puts it in its own folder
        assert_eq!(cfg.bundle_path("/home/me/Work/shop"), "@projects/work/shop");
        assert_eq!(cfg.local_path("@projects/work/shop"), "/home/me/Work/shop");
        let server = Config { projects: named(&[("work", "/srv/neximus/work")]), ..Default::default() };
        assert_eq!(server.local_path(&cfg.bundle_path("/home/me/Work/shop/api")), "/srv/neximus/work/shop/api");
        // a name this machine does not have stays as the bundle says (the Missing list asks for a folder then)
        assert_eq!(server.local_path("@projects/home/x"), "@projects/home/x");
        assert_eq!(cfg.bundle_path("/elsewhere/x"), "/elsewhere/x");
        // the service's setting, and the single folder of before
        assert_eq!(super::super::config::parse_projects_env("work=/srv/w/; bad name=/x;home=/srv/h;rel=x"), named(&[("work", "/srv/w"), ("home", "/srv/h")]));
        assert_eq!(super::super::config::parse_projects_env("/srv/neximus/projects"), named(&[("projects", "/srv/neximus/projects")]));
        let old = Config { projects_root: "/home/me/Projects".into(), ..Default::default() };
        assert_eq!(old.projects(), named(&[("projects", "/home/me/Projects")]));
    }
}
