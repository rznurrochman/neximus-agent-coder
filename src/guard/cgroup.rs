//! Agents in their own cgroup: each agent has a systemd user slice (`neximus-agent-<id>.slice`, under
//! neximus.slice), and each of its terminals (the CLI, the shell tabs) a scope inside it, started with
//! `systemd-run --user --scope`. The limits (CPUQuota, MemoryHigh, MemoryMax, IOWeight) are set on the slice with
//! `systemctl --user set-property --runtime`, so they hold for the agent as a whole and change live.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::Limits;
use super::procfs;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The id as a unit name may hold it: letters and digits only (a dash in a slice name means a parent slice).
pub fn unit_id(agent_id: &str) -> String {
    let s: String = agent_id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if s.is_empty() {
        "x".into()
    } else {
        s.chars().take(48).collect()
    }
}

pub fn slice_name(agent_id: &str) -> String {
    format!("neximus-agent-{}.slice", unit_id(agent_id))
}

/// The properties of `systemctl set-property` for these limits; an empty limit resets the property.
pub fn properties(l: &Limits, cores: usize) -> Vec<String> {
    let cpu = if l.cpu == 0 { "CPUQuota=".to_string() } else { format!("CPUQuota={}%", (l.cpu.min(100) as usize * cores.max(1)).max(1)) };
    let mb = |v: u64| if v == 0 { "infinity".to_string() } else { format!("{}M", v.max(16)) };
    let io = if l.io == 0 { "IOWeight=".to_string() } else { format!("IOWeight={}", l.io.clamp(1, 10_000)) };
    vec![cpu, format!("MemoryHigh={}", mb(l.mem_high)), format!("MemoryMax={}", mb(l.mem_max)), io]
}

pub fn set_property_args(agent_id: &str, l: &Limits, cores: usize) -> Vec<String> {
    let mut a = vec!["--user".to_string(), "set-property".into(), "--runtime".into(), slice_name(agent_id)];
    a.extend(properties(l, cores));
    a
}

/// `systemd-run` arguments that start `program args` in a new scope of the agent's slice. `tag`: what the terminal
/// is (cli, sh); the name gets a random end so several shells of one agent each have their own scope.
pub fn wrap_args(agent_id: &str, tag: &str, nonce: &str, program: &str, args: &[String]) -> Vec<String> {
    let tag: String = tag.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let nonce: String = nonce.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
    let mut a = vec![
        "--user".to_string(),
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        format!("--slice={}", slice_name(agent_id)),
        format!("--unit=neximus-{}-{tag}-{nonce}.scope", unit_id(agent_id)),
        "--".into(),
        program.to_string(),
    ];
    a.extend(args.iter().cloned());
    a
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Support {
    pub ok: bool,
    /// controllers delegated to the user's systemd (cpu, memory, io...)
    pub controllers: Vec<String>,
    pub note: String,
}

/// The user's systemd instance: its cgroup (user@UID.service) from our own, else the usual path.
pub fn user_root() -> PathBuf {
    let uid = procfs::uid();
    let mine = procfs::read("/proc/self/cgroup").and_then(|t| procfs::parse_cgroup(&t)).unwrap_or_default();
    let marker = format!("user@{uid}.service");
    if let Some(i) = mine.find(&marker) {
        return PathBuf::from(format!("/sys/fs/cgroup{}", &mine[..i + marker.len()]));
    }
    PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"))
}

pub fn check_support(controllers: Option<&str>, has_run: bool, has_bus: bool) -> Support {
    let list: Vec<String> = controllers.unwrap_or("").split_whitespace().map(String::from).collect();
    let missing: Vec<&str> = ["cpu", "memory", "io"].into_iter().filter(|c| !list.iter().any(|x| x == c)).collect();
    let (ok, note) = if !has_run {
        (false, "systemd-run was not found: agents run without their own cgroup.".to_string())
    } else if !has_bus {
        (false, "The user's systemd did not start a scope (no user bus?): agents run without their own cgroup.".to_string())
    } else if controllers.is_none() {
        (false, "cgroup v2 of the user's systemd was not found: agents run without their own cgroup.".to_string())
    } else if missing.len() == 3 {
        (false, "No cpu, memory or io controller is delegated to the user's systemd: limits cannot work.".to_string())
    } else if !missing.is_empty() {
        (true, format!("Not delegated: {} (those limits have no effect).", missing.join(", ")))
    } else {
        (true, "cpu, memory and io are delegated to your systemd: limits work.".to_string())
    };
    Support { ok, controllers: list, note }
}

/// Checked once (cheap: two files and PATH).
pub fn support() -> &'static Support {
    static S: OnceLock<Support> = OnceLock::new();
    S.get_or_init(|| {
        let root = user_root();
        let ctl = procfs::read(root.join("cgroup.controllers"));
        let has_run = crate::agents::which("systemd-run").is_some() && crate::agents::which("systemctl").is_some();
        let rt = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", procfs::uid())));
        // a real try: a terminal that systemd-run cannot start would end at once
        let has_bus = (rt.join("bus").nx_exists() || rt.join("systemd/private").nx_exists())
            && has_run
            && crate::os::process::Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", "--collect", "true"])
                .stdin(crate::os::process::Stdio::null())
                .stdout(crate::os::process::Stdio::null())
                .stderr(crate::os::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        check_support(ctl.as_deref(), has_run, has_bus)
    })
}

/// The agent's slice in the cgroup tree.
pub fn slice_dir(agent_id: &str) -> PathBuf {
    user_root().join("neximus.slice/neximus-agent.slice").join(slice_name(agent_id))
}

/// usage_usec, memory.current, (read, written) bytes of an agent's slice; None when it does not run.
pub fn usage(agent_id: &str) -> Option<(u64, u64, (u64, u64))> {
    let d = slice_dir(agent_id);
    let cpu = procfs::parse_cpu_usage(&procfs::read(d.join("cpu.stat"))?)?;
    let mem = procfs::read(d.join("memory.current")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let io = procfs::read(d.join("io.stat")).map(|t| procfs::parse_io_stat(&t)).unwrap_or((0, 0));
    Some((cpu, mem, io))
}

/// The agent slices that exist now (their unit ids).
pub fn running_slices() -> Vec<String> {
    let d = user_root().join("neximus.slice/neximus-agent.slice");
    crate::os::fs::read_dir(d)
        .map(|r| r.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_prefix("neximus-agent-")).and_then(|n| n.strip_suffix(".slice")).map(String::from)).collect())
        .unwrap_or_default()
}

/// Applies limits to an agent's slice (now, and to the next scopes started in it).
pub fn apply_limits(agent_id: &str, l: &Limits) -> Result<(), String> {
    if !support().ok {
        return Err(support().note.clone());
    }
    let out = crate::os::process::Command::new("systemctl")
        .args(set_property_args(agent_id, l, procfs::cores()))
        .stdin(crate::os::process::Stdio::null())
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Freezes (true) or thaws a cgroup of the user's (cgroup.freeze).
pub fn freeze(cgroup: &str, on: bool) -> bool {
    if cgroup.contains("..") {
        return false;
    }
    let path = PathBuf::from(format!("/sys/fs/cgroup{cgroup}/cgroup.freeze"));
    crate::os::fs::write(path, if on { "1" } else { "0" }).is_ok()
}

/// The processes of a cgroup.
pub fn procs_of(cgroup: &str) -> Vec<u32> {
    procfs::read(format!("/sys/fs/cgroup{cgroup}/cgroup.procs")).map(|t| t.lines().filter_map(|l| l.trim().parse().ok()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(unit_id("3f2a9c1e-77b0-4c1d-9e0f-aa11bb22cc33"), "3f2a9c1e77b04c1d9e0faa11bb22cc33");
        assert_eq!(unit_id("../evil;rm -rf"), "evilrmrf");
        assert_eq!(unit_id("---"), "x");
        assert_eq!(slice_name("a-b"), "neximus-agent-ab.slice");
    }

    #[test]
    fn run_args() {
        let a = wrap_args("a-1", "cli", "Zx9!", "/bin/bash", &["-l".into(), "-c".into(), "claude\nexec bash".into()]);
        assert_eq!(
            a,
            vec!["--user", "--scope", "--quiet", "--collect", "--slice=neximus-agent-a1.slice", "--unit=neximus-a1-cli-Zx9.scope", "--", "/bin/bash", "-l", "-c", "claude\nexec bash"]
        );
        // the program's own arguments come after --, so a "-p" of theirs is not one of systemd-run's
        let a = wrap_args("x", "sh", "1", "evil", &["-p".into(), "MemoryMax=1".into()]);
        let dd = a.iter().position(|s| s == "--").unwrap();
        assert!(a[..dd].iter().all(|s| !s.starts_with("-p")));
    }

    #[test]
    fn limit_properties() {
        let l = Limits { cpu: 50, mem_high: 4096, mem_max: 6144, io: 50 };
        assert_eq!(properties(&l, 14), vec!["CPUQuota=700%", "MemoryHigh=4096M", "MemoryMax=6144M", "IOWeight=50"]);
        assert_eq!(properties(&Limits::default(), 14), vec!["CPUQuota=", "MemoryHigh=infinity", "MemoryMax=infinity", "IOWeight="]);
        let l = Limits { cpu: 500, mem_high: 1, mem_max: 0, io: 99_999 };
        assert_eq!(properties(&l, 2), vec!["CPUQuota=200%", "MemoryHigh=16M", "MemoryMax=infinity", "IOWeight=10000"]);
        let a = set_property_args("ab", &Limits::default(), 4);
        assert_eq!(&a[..4], &["--user", "set-property", "--runtime", "neximus-agent-ab.slice"]);
    }

    /// Live: a throwaway `sleep` in a scope of a test slice, limits put on and changed, usage read, then reverted.
    /// `cargo test -- --ignored live_scope` (needs the user's systemd).
    #[test]
    #[ignore]
    fn live_scope() {
        if !support().ok {
            return;
        }
        let id = "guardselftest";
        let l = Limits { cpu: 10, mem_high: 64, mem_max: 128, io: 20 };
        apply_limits(id, &l).unwrap();
        let args = wrap_args(id, "cli", "t1", "sleep", &["4".into()]);
        let mut child = crate::os::process::Command::new("systemd-run").args(&args).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(800));
        let pid = child.id();
        let cg = procfs::parse_cgroup(&procfs::read(format!("/proc/{pid}/cgroup")).unwrap()).unwrap();
        assert!(cg.ends_with("/neximus.slice/neximus-agent.slice/neximus-agent-guardselftest.slice/neximus-guardselftest-cli-t1.scope"), "{cg}");
        assert_eq!(procfs::agent_of_cgroup(&cg).as_deref(), Some(id));
        let d = slice_dir(id);
        assert_eq!(procfs::read(d.join("memory.high")).unwrap().trim(), (64 * 1024 * 1024).to_string());
        assert_eq!(procfs::read(d.join("memory.max")).unwrap().trim(), (128 * 1024 * 1024).to_string());
        let quota = procfs::read(d.join("cpu.max")).unwrap();
        assert!(quota.starts_with(&format!("{} ", 10 * procfs::cores() * 1000)), "{quota}");
        assert!(running_slices().contains(&id.to_string()));
        assert!(usage(id).is_some());
        // changed live
        apply_limits(id, &Limits { mem_high: 96, ..l.clone() }).unwrap();
        assert_eq!(procfs::read(d.join("memory.high")).unwrap().trim(), (96 * 1024 * 1024).to_string());
        apply_limits(id, &Limits::default()).unwrap();
        assert_eq!(procfs::read(d.join("memory.high")).unwrap().trim(), "max");
        child.wait().unwrap();
        let _ = crate::os::process::Command::new("systemctl").args(["--user", "revert", &slice_name(id)]).output();
    }

    #[test]
    fn support_degrades() {
        assert!(check_support(Some("cpuset cpu io memory pids"), true, true).ok);
        let s = check_support(Some("cpu pids"), true, true);
        assert!(s.ok && s.note.contains("memory, io"));
        assert!(!check_support(Some("pids"), true, true).ok);
        assert!(!check_support(None, true, true).ok);
        assert!(!check_support(Some("cpu memory io"), false, true).ok);
        assert!(!check_support(Some("cpu memory io"), true, false).ok);
    }
}
