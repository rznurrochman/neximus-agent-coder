//! The AI agents that run, with their CLI's process and (from the sampler) its tree: builds, tests, servers.
use crate::os::posix::libc;
use super::super::{Kind, OpenTarget, Source, State, Task};
use crate::term::session::{Activity, State as TermState};

pub struct Agents;

impl Source for Agents {
    fn key(&self) -> &'static str {
        "agent"
    }
    fn list(&self, out: &mut Vec<Task>) {
        let list: Vec<(crate::agents::Agent, std::sync::Arc<crate::term::Session>)> = crate::app::with(|a| a.agents.iter().filter_map(|g| a.manager.session(&g.id()).map(|s| (g.clone(), s))).collect());
        for (g, s) in list {
            if !s.is_live() {
                continue;
            }
            let mut t = Task::new(Kind::Agent, "agent", &g.id(), "AI agent", &g.name());
            t.state = State::Running;
            t.status = match (s.state(), s.activity()) {
                (TermState::Stopping, _) => "stopping".into(),
                (_, Some(Activity::Working)) => "working".into(),
                (_, Some(Activity::Waiting)) => "your turn".into(),
                _ => "idle".into(),
            };
            t.target = g.type_label().to_string();
            t.subtitle = g.folder();
            t.started_ms = Some(s.started_at);
            t.pids = s.pid().into_iter().collect();
            t.can_cancel = true;
            t.has_log = true;
            t.open = OpenTarget::new("agents", &format!("agent.open:{}", g.id()), "agents", "Workspace");
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let local = local.to_string();
        if !crate::app::with(|a| a.manager.is_live(&local)) {
            return Err("This agent is not running.".into());
        }
        crate::app::with(|a| a.manager.stop(&local));
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        crate::app::with(|a| a.manager.session(local)).map(|s| s.text(300))
    }
}

/// Stops one process of an agent's tree (a runaway build): SIGTERM, only when it still is in that agent's tree.
pub fn stop_child(agent_id: &str, pid: u32) -> Result<(), String> {
    let root = crate::app::with(|a| a.manager.session(agent_id).and_then(|s| s.pid())).ok_or("This agent is not running.")?;
    let in_tree = super::super::procs::descendants(root).iter().any(|p| p.pid == pid);
    if !in_tree || pid == root {
        return Err("This process is not part of the agent any more.".into());
    }
    if unsafe { crate::os::kill(pid as i32, libc::SIGTERM) } != 0 {
        return Err(format!("Could not stop process {pid}: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}
