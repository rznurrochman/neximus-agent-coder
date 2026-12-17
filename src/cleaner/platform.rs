//! What the cleaner asks of the operating system, in one place (a Windows port replaces these): the running
//! processes with their working folder and name.
use std::path::PathBuf;

/// A running process: its id, its name (comm) and its working folder (None when it cannot be read: another user's).
#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub cwd: Option<PathBuf>,
}

/// The processes of this machine, without this one (Linux: /proc).
pub fn processes() -> Vec<Proc> {
    let me = std::process::id();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == me {
            continue;
        }
        let base = e.path();
        let Ok(name) = std::fs::read_to_string(base.join("comm")) else { continue };
        let cwd = std::fs::read_link(base.join("cwd")).ok();
        out.push(Proc { pid, name: name.trim().to_string(), cwd });
    }
    out
}

/// bersihkan-build.py's busy_projects: the top folders under `root` that are the working folder of a running
/// process (only processes whose folder can be read: the user's own), with the processes' names.
pub fn busy_projects(root: &std::path::Path, procs: &[Proc]) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut busy: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = std::collections::BTreeMap::new();
    for p in procs {
        let Some(cwd) = &p.cwd else { continue };
        // (a strict prefix: the root itself is no project)
        if let Ok(rest) = cwd.strip_prefix(root) {
            if let Some(top) = rest.components().next() {
                busy.entry(top.as_os_str().to_string_lossy().into_owned()).or_default().insert(p.name.clone());
            }
        }
    }
    busy
}

/// The running processes whose name is one of `names` (a tool that uses a global cache): "cargo (pid 123)".
pub fn running_named(procs: &[Proc], names: &[&str]) -> Vec<String> {
    procs.iter().filter(|p| names.contains(&p.name.as_str())).map(|p| format!("{} (pid {})", p.name, p.pid)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn cleaner_busy_projects_from_process_list() {
        let procs = vec![
            Proc { pid: 1, name: "vim".into(), cwd: Some("/r/alpha/src".into()) },
            Proc { pid: 2, name: "cargo".into(), cwd: Some("/r/alpha".into()) },
            Proc { pid: 3, name: "bash".into(), cwd: Some("/r".into()) },
            Proc { pid: 4, name: "x".into(), cwd: Some("/rr/beta".into()) },
            Proc { pid: 5, name: "y".into(), cwd: None },
        ];
        let b = busy_projects(Path::new("/r"), &procs);
        assert_eq!(b.len(), 1);
        assert_eq!(b["alpha"].iter().cloned().collect::<Vec<_>>(), vec!["cargo".to_string(), "vim".to_string()]);
        assert_eq!(running_named(&procs, &["cargo", "rustc"]), vec!["cargo (pid 2)".to_string()]);
    }

    /// The real /proc: a process started here, in a folder of its own, is seen there.
    #[test]
    fn cleaner_processes_see_a_child() {
        let dir = std::env::temp_dir().join(format!("nx-clean-proc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("proj")).unwrap();
        let mut child = std::process::Command::new("sleep").arg("30").current_dir(dir.join("proj")).spawn().unwrap();
        let procs = processes();
        let b = busy_projects(&dir.canonicalize().unwrap(), &procs);
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(b.get("proj").is_some_and(|n| n.contains("sleep")), "{b:?}");
    }
}
