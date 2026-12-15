//! The projects folders of this machine, by name (Settings > Sync on the desktop, Settings of the web version, the
//! server's installer): changing them, and moving a folder's projects when its path changes. Every agent's folder
//! lives in one of them, so a move takes the agents along (their folders are changed to the new place).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::{valid_name, Config};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// A projects folder that moves.
#[derive(Debug, Clone, Serialize)]
pub struct Move {
    pub name: String,
    pub from: String,
    pub to: String,
    /// whether the old folder is there (else only the setting changes)
    pub exists: bool,
}

/// An agent whose folder moves with its projects folder.
#[derive(Debug, Clone, Serialize)]
pub struct AgentMove {
    pub id: String,
    pub name: String,
    pub from: String,
    pub to: String,
    /// filled in by the caller, who knows which agents run
    pub running: bool,
}

/// What a change of the projects folders does: shown first, done after a yes.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Change {
    /// the folders after the change
    pub folders: BTreeMap<String, String>,
    pub moves: Vec<Move>,
    pub agents: Vec<AgentMove>,
    /// names given up (no agent is in them; their files stay)
    pub removed: Vec<String>,
    /// folders that do not exist yet and are made
    pub created: Vec<String>,
}

/// A path as it is kept: absolute, no "." or ".." parts, no slash at the end.
fn clean_path(p: &str) -> Result<String, String> {
    let p = p.trim();
    if !p.starts_with('/') {
        return Err(format!("{p}: give the full path (starting with /)."));
    }
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|s| *s == "." || *s == "..") {
        return Err(format!("{p}: no . or .. in the path."));
    }
    if parts.is_empty() {
        return Err("/ cannot be a projects folder.".into());
    }
    Ok(format!("/{}", parts.join("/")))
}

fn inside(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

/// What changing the projects folders to `wanted` would do, or why it cannot be done. `agents` are the saved agents.
pub fn plan(cfg: &Config, wanted: &BTreeMap<String, String>, agents: &[Value]) -> Result<Change, String> {
    if wanted.is_empty() {
        return Err("Keep at least one projects folder.".into());
    }
    let mut folders = BTreeMap::new();
    for (name, path) in wanted {
        if !valid_name(name) {
            return Err(format!("\"{name}\" is not a name: use letters, digits, - and _ (at most 40)."));
        }
        folders.insert(name.clone(), clean_path(path)?);
    }
    // one folder for one name: none inside another (an agent's folder would belong to two)
    let list: Vec<(&String, &String)> = folders.iter().collect();
    for (i, (n1, p1)) in list.iter().enumerate() {
        for (n2, p2) in &list[i + 1..] {
            if inside(p1, p2) || inside(p2, p1) {
                return Err(format!("\"{n1}\" ({p1}) and \"{n2}\" ({p2}) overlap: one folder cannot be inside another."));
            }
        }
    }
    let old = cfg.projects();
    let folder_of = |a: &Value| a["folder"].as_str().unwrap_or("").trim_end_matches('/').to_string();
    let mut change = Change { folders: folders.clone(), ..Default::default() };
    for (name, from) in &old {
        let in_it: Vec<&Value> = agents.iter().filter(|a| cfg.in_projects(&folder_of(a)).is_some_and(|(n, _)| &n == name)).collect();
        match folders.get(name) {
            None => {
                if !in_it.is_empty() {
                    let names: Vec<&str> = in_it.iter().map(|a| a["name"].as_str().unwrap_or("?")).collect();
                    return Err(format!("\"{name}\" holds the folders of {}: keep it, or give it another path to move them.", names.join(", ")));
                }
                change.removed.push(name.clone());
            }
            Some(to) if to != from => {
                let exists = Path::new(from).nx_is_dir();
                if exists {
                    if inside(to, from) || inside(from, to) {
                        return Err(format!("{name}: {to} and {from} lie inside each other: choose a folder elsewhere."));
                    }
                    let target = Path::new(to);
                    if target.nx_exists() && (!target.nx_is_dir() || crate::os::fs::read_dir(target).map(|mut d| d.next().is_some()).unwrap_or(true)) {
                        return Err(format!("{name}: {to} exists and is not empty: choose a new or an empty folder (the projects of {from} move there)."));
                    }
                }
                for a in in_it {
                    let f = folder_of(a);
                    let rel = f.strip_prefix(from.as_str()).unwrap_or("");
                    change.agents.push(AgentMove {
                        id: a["id"].as_str().unwrap_or("").into(),
                        name: a["name"].as_str().unwrap_or("").into(),
                        to: format!("{to}{rel}"),
                        from: f,
                        running: false,
                    });
                }
                change.moves.push(Move { name: name.clone(), from: from.clone(), to: to.clone(), exists });
            }
            Some(_) => {}
        }
    }
    for (name, path) in &folders {
        let moved_there = change.moves.iter().any(|m| &m.name == name && m.exists);
        if !moved_there && !Path::new(path).nx_is_dir() {
            change.created.push(path.clone());
        }
    }
    Ok(change)
}

/// Moves one folder: a rename on the same disk, else `mv` (it copies across disks, keeping owners, modes and times).
fn move_folder(from: &str, to: &str) -> Result<(), String> {
    let target = Path::new(to);
    if let Some(parent) = target.parent() {
        crate::os::fs::create_dir_all(parent).map_err(|e| format!("Cannot make {}: {e}", parent.display()))?;
    }
    // an empty folder made beforehand is replaced
    if target.nx_is_dir() {
        crate::os::fs::remove_dir(target).map_err(|e| format!("{to}: {e}"))?;
    }
    match crate::os::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(18) => {
            let out = crate::os::process::Command::new("mv").arg("-T").arg("--").arg(from).arg(to).output().map_err(|e| format!("mv: {e}"))?;
            if out.status.success() {
                Ok(())
            } else {
                Err(format!("Moving {from} to {to} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
            }
        }
        Err(e) => Err(format!("Moving {from} to {to} failed: {e}")),
    }
}

/// A new projects folder: readable by its owner (the user Neximus runs as) only; root can read it anyway.
fn make_folder(path: &str) -> Result<(), String> {
    use crate::os::posix::fs::DirBuilderExt;
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o750).create(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!("Cannot make {path} (no permission). Make it as root, owned by the user Neximus runs as: sudo install -d -o $(whoami) -m 750 {path}")
        } else {
            format!("Cannot make {path}: {e}")
        }
    })
}

/// What `apply` did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Done {
    pub moved: Vec<String>,
    pub agents: usize,
    /// set when a step failed: the steps before it are kept (and saved), the rest is not done
    pub error: Option<String>,
}

/// Does a planned change (its agents stopped first by the caller): makes the new folders, moves the old ones one by
/// one, and after each move saves the agents' new folders and the setting, so a failure halfway leaves every
/// agent pointing at where its files really are.
pub fn apply(change: &Change) -> Done {
    let mut done = Done::default();
    let mut cfg = Config::load();
    let mut folders = cfg.projects();
    for name in &change.removed {
        folders.remove(name);
    }
    let store = crate::store::Store::open().ok();
    let save = |cfg: &mut Config, folders: &BTreeMap<String, String>| {
        cfg.projects = folders.clone();
        cfg.projects_root = String::new();
        cfg.save()
    };
    for path in &change.created {
        if let Err(e) = make_folder(path) {
            done.error = Some(e);
            return done;
        }
    }
    for m in &change.moves {
        if m.exists {
            if let Err(e) = move_folder(&m.from, &m.to) {
                done.error = Some(e);
                let _ = save(&mut cfg, &folders);
                return done;
            }
            done.moved.push(m.name.clone());
        }
        folders.insert(m.name.clone(), m.to.clone());
        if let Some(store) = &store {
            for a in change.agents.iter().filter(|a| inside(&a.from, &m.from)) {
                if let Some(mut saved) = store.items("agents").into_iter().find(|x| x["id"].as_str() == Some(a.id.as_str())) {
                    saved["folder"] = Value::String(a.to.clone());
                    store.put("agents", &a.id, &saved);
                    done.agents += 1;
                }
            }
        }
        if let Err(e) = save(&mut cfg, &folders) {
            done.error = Some(e);
            return done;
        }
    }
    // names added or given up, without a move
    for (name, path) in &change.folders {
        folders.insert(name.clone(), path.clone());
    }
    if let Err(e) = save(&mut cfg, &folders) {
        done.error = Some(e);
    }
    done
}

/// `neximus --projects "work=/srv/work;home=/srv/home"` (the server's installer): sets the projects folders when
/// no agent has to move; a move of agents' folders is done in the web version's Settings (it stops them first).
pub fn set_cli(spec: &str) -> i32 {
    let wanted = super::config::parse_projects_env(spec);
    if wanted.is_empty() {
        eprintln!("No projects folder in \"{spec}\": give name=/path;name2=/path2 (or one /path, named projects).");
        return 1;
    }
    let agents = crate::store::Store::open().map(|s| s.items("agents")).unwrap_or_default();
    let change = match plan(&Config::load(), &wanted, &agents) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if !change.agents.is_empty() {
        eprintln!("{} agent(s) have their folders in a projects folder that would move: change it in the web version (Settings > Projects folders), which stops them and moves their files.", change.agents.len());
        return 1;
    }
    let done = apply(&change);
    for m in &change.moves {
        eprintln!("{}: {} -> {}{}", m.name, m.from, m.to, if m.exists { " (moved)" } else { "" });
    }
    match done.error {
        Some(e) => {
            eprintln!("{e}");
            1
        }
        None => {
            let list: Vec<String> = change.folders.iter().map(|(n, p)| format!("{n}={p}")).collect();
            eprintln!("Projects folders: {}", list.join("; "));
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn named(v: &[(&str, &str)]) -> BTreeMap<String, String> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn planning_a_change() {
        let tmp = std::env::temp_dir().join(format!("nx-projects-plan-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&tmp);
        let t = tmp.to_string_lossy().to_string();
        crate::os::fs::create_dir_all(format!("{t}/work/shop")).unwrap();
        crate::os::fs::create_dir_all(format!("{t}/full/x")).unwrap();
        let cfg = Config { projects: named(&[("work", &format!("{t}/work")), ("old", &format!("{t}/old"))]), ..Default::default() };
        let agents = vec![json!({"id": "a1", "name": "Shop", "folder": format!("{t}/work/shop")}), json!({"id": "a2", "name": "Else", "folder": "/elsewhere"})];

        // a new path for "work": its projects and its agent move; "old" is given up (nothing in it); "new" is made
        let c = plan(&cfg, &named(&[("work", &format!("{t}/moved/work/")), ("new", &format!("{t}/new"))]), &agents).unwrap();
        assert_eq!(c.moves.len(), 1);
        assert!(c.moves[0].exists && c.moves[0].to == format!("{t}/moved/work"));
        assert_eq!((c.agents.len(), c.agents[0].to.as_str()), (1, format!("{t}/moved/work/shop").as_str()));
        assert_eq!(c.removed, vec!["old".to_string()]);
        assert_eq!(c.created, vec![format!("{t}/new")]);

        // refused: a folder that holds agents given up, a target with files, overlapping folders, bad names and paths
        assert!(plan(&cfg, &named(&[("new", "/srv/x")]), &agents).unwrap_err().contains("holds the folders of Shop"));
        assert!(plan(&cfg, &named(&[("work", &format!("{t}/full"))]), &agents).unwrap_err().contains("not empty"));
        assert!(plan(&cfg, &named(&[("work", &format!("{t}/work/inner"))]), &agents).unwrap_err().contains("inside each other"));
        assert!(plan(&cfg, &named(&[("work", &format!("{t}/work")), ("b", &format!("{t}/work/b"))]), &agents).unwrap_err().contains("overlap"));
        assert!(plan(&cfg, &named(&[("bad name", "/srv/x")]), &[]).is_err());
        assert!(plan(&cfg, &named(&[("w", "srv/x")]), &[]).is_err());
        assert!(plan(&cfg, &named(&[("w", "/srv/../etc")]), &[]).is_err());
        assert!(plan(&cfg, &BTreeMap::new(), &[]).is_err());
        let _ = crate::os::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn moving_a_folder() {
        let tmp = std::env::temp_dir().join(format!("nx-projects-move-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&tmp);
        let t = tmp.to_string_lossy().to_string();
        crate::os::fs::create_dir_all(format!("{t}/a/p")).unwrap();
        crate::os::fs::write(format!("{t}/a/p/f.txt"), "x").unwrap();
        crate::os::fs::create_dir_all(format!("{t}/b")).unwrap();
        // into an empty folder made beforehand, its parents made as needed
        move_folder(&format!("{t}/a"), &format!("{t}/b")).unwrap();
        assert_eq!(crate::os::fs::read_to_string(format!("{t}/b/p/f.txt")).unwrap(), "x");
        move_folder(&format!("{t}/b"), &format!("{t}/c/d/e")).unwrap();
        assert!(Path::new(&format!("{t}/c/d/e/p/f.txt")).nx_exists() && !Path::new(&format!("{t}/b")).nx_exists());
        make_folder(&format!("{t}/n/m")).unwrap();
        use crate::os::posix::fs::PermissionsExt;
        assert_eq!(crate::os::fs::metadata(format!("{t}/n/m")).unwrap().permissions().mode() & 0o777, 0o750);
        let _ = crate::os::fs::remove_dir_all(&tmp);
    }
}
