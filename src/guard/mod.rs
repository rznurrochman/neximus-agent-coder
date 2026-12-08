//! Guard: keeps the desktop, the terminal and Neximus alive while agents run heavy builds.
//!
//! - engine.rs, in the terminal daemon (`neximus --pty-daemon`, so it works with the window closed): samples CPU,
//!   memory, swap, PSI and disk IO; gives builds nice 19, ionice idle and oom_score_adj 1000 (rules.rs); protects
//!   the desktop's apps from the OOM killer through a root helper (helper.rs, install.rs); pauses the youngest build
//!   tree when memory is critical and resumes oldest first (levels.rs, tree.rs); notifies and logs.
//! - cgroup.rs: each agent and its shell tabs in their own systemd user scope, with limits per agent.
//! - tellenv.rs: build sizes for new agent sessions (CARGO_BUILD_JOBS, MAKEFLAGS, NODE_OPTIONS...).
//! - view.rs: the Guard tab of the Monitor menu and the status chips of the top bar.
pub mod act;
pub mod autostart;
pub mod cgroup;
pub mod config;
pub mod engine;
pub mod helper;
pub mod install;
pub mod ipc;
pub mod levels;
pub mod notify;
pub mod procfs;
pub mod rules;
pub mod tellenv;
pub mod tree;
pub mod view;

use crate::store::Store;
use crate::term::Launch;

/// `neximus --guard-helper set-oom PID VALUE` (run by pkexec): the root helper, nothing else of the app starts.
pub fn helper_main() -> i32 {
    helper::run()
}

/// Starts the engine in the terminal daemon. `session_pids`: the programs of its terminals (never paused).
pub fn start_in_daemon(session_pids: Box<dyn Fn() -> Vec<u32> + Send>) {
    engine::start("daemon", session_pids);
}

/// The daemon stays while the guard is on (it is what keeps watching with the window closed).
pub fn keeps_daemon_alive() -> bool {
    engine::keeps_alive()
}

/// The level now, from /proc directly (for the variables of a new session; the engine may not run).
fn level_now(cfg: &config::Config) -> (levels::Level, u64) {
    let mem = procfs::meminfo();
    let psi = procfs::psi("memory");
    let r = levels::Reading { ram: mem.ram_pct(), swap: mem.swap_pct(), psi_full: psi.full10 };
    let t = cfg.thresholds.sane();
    let level = if levels::is_critical(&t, &r) {
        levels::Level::Critical
    } else if levels::is_warn(&t, &r) {
        levels::Level::Warn
    } else {
        levels::Level::Ok
    };
    (level, mem.available)
}

/// "Tell the agent": the variables a new agent session gets (none when it is off).
pub fn agent_env(store: &Store) -> Vec<(String, String)> {
    let cfg = config::Config::load(store);
    if !cfg.enabled || !cfg.tell_env {
        return Vec::new();
    }
    let (level, avail) = level_now(&cfg);
    let jobs = tellenv::jobs(procfs::cores(), avail, level);
    let node = std::env::var("NODE_OPTIONS").ok();
    tellenv::vars(jobs, tellenv::node_heap_mb(avail), node.as_deref())
}

/// The variable that asks the terminal daemon to start a terminal in an agent's scope: `<agent id> <tag>`.
pub const SCOPE_VAR: &str = "NEXIMUS_GUARD_SCOPE";

/// Runs the terminal of an agent in a scope of the agent's slice (`tag`: cli or sh), when the user's systemd can.
/// In the terminal daemon, the daemon wraps it (so the command shown stays the agent's own); here, systemd-run is
/// put in front. The limits of the agent are put on the slice first (in a thread; they are usually there already).
pub fn wrap_launch(store: &Store, agent_id: &str, tag: &str, launch: &mut Launch) {
    let cfg = config::Config::load(store);
    if !cfg.enabled || !cfg.cgroups || agent_id.is_empty() || !cgroup::support().ok {
        return;
    }
    if let Some(l) = cfg.limits.get(agent_id).filter(|l| !l.is_empty()).cloned() {
        let id = agent_id.to_string();
        std::thread::spawn(move || {
            let _ = cgroup::apply_limits(&id, &l);
        });
    }
    if crate::term::remote::available() {
        launch.env.push((SCOPE_VAR.into(), format!("{agent_id} {tag}")));
        return;
    }
    let (program, args) = scoped(agent_id, tag, &launch.program, &launch.args);
    launch.program = program;
    launch.args = args;
}

fn scoped(agent_id: &str, tag: &str, program: &str, args: &[String]) -> (String, Vec<String>) {
    match crate::agents::which("systemd-run") {
        Some(run) if cgroup::support().ok => {
            let nonce: String = crate::agents::uuid().chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
            (run, cgroup::wrap_args(agent_id, tag, &nonce, program, args))
        }
        _ => (program.to_string(), args.to_vec()),
    }
}

/// The program and arguments the terminal daemon starts for a SPAWN request: in the agent's scope when the request
/// carries NEXIMUS_GUARD_SCOPE (and the user's systemd can), else as asked.
pub fn daemon_command(v: &serde_json::Value) -> (String, Vec<String>) {
    let program = v["program"].as_str().unwrap_or("sh").to_string();
    let args: Vec<String> = v["args"].as_array().into_iter().flatten().map(|a| a.as_str().unwrap_or("").to_string()).collect();
    let spec = v["env"].as_array().into_iter().flatten().find(|p| p[0].as_str() == Some(SCOPE_VAR)).and_then(|p| p[1].as_str().map(String::from));
    match spec.as_deref().and_then(|s| s.split_once(' ')) {
        Some((id, tag)) if !id.is_empty() => scoped(id, tag, &program, &args),
        _ => (program, args),
    }
}

/// The limits of every agent put on its slice (at start: systemd forgets runtime properties at logout).
pub fn apply_all_limits(store: &Store) {
    let cfg = config::Config::load(store);
    if !cfg.enabled || !cfg.cgroups || !cgroup::support().ok {
        return;
    }
    let limits: Vec<(String, config::Limits)> = cfg.limits.into_iter().filter(|(_, l)| !l.is_empty()).collect();
    if limits.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for (id, l) in limits {
            let _ = cgroup::apply_limits(&id, &l);
        }
    });
}

/// The app ends: an engine it ran itself (the daemon could not) continues what it paused.
pub fn on_app_exit() {
    if let Some(e) = ipc::shared() {
        let mut e = e.lock();
        if e.host == "app" {
            e.resume_all(": Neximus closed");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn daemon_command_wraps_only_when_asked() {
        let plain = json!({"program": "bash", "args": ["-l", "-i"], "env": [["A", "1"]]});
        assert_eq!(super::daemon_command(&plain), ("bash".to_string(), vec!["-l".to_string(), "-i".to_string()]));
        let bad = json!({"program": "bash", "args": [], "env": [[super::SCOPE_VAR, "noTag"]]});
        assert_eq!(super::daemon_command(&bad).0, "bash");
        let asked = json!({"program": "bash", "args": ["-l"], "env": [[super::SCOPE_VAR, "ab-12 cli"]]});
        let (prog, args) = super::daemon_command(&asked);
        if super::cgroup::support().ok {
            assert!(prog.ends_with("systemd-run"));
            assert!(args.contains(&"--slice=neximus-agent-ab12.slice".to_string()));
            assert_eq!(&args[args.len() - 3..], &["--", "bash", "-l"]);
        } else {
            assert_eq!((prog, args), ("bash".to_string(), vec!["-l".to_string()]));
        }
    }
}
