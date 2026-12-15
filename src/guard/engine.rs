//! The guard's engine: samples the machine every ~1.5 s from /proc and /sys, gives the builds of the rules a low
//! priority and the OOM killer's first place, protects the desktop's apps (root helper), pauses the youngest build
//! tree when memory is critical and resumes the paused ones oldest first when it is safe again, tells the user
//! (notifications) and logs what happened (the `guard_events` collection). It runs in the terminal daemon, so it
//! keeps working with the window closed; the app asks it for its state over a socket (ipc.rs).
use crate::os::posix::libc;
use super::config::{Config, AGENT_CLIS};
use super::levels::{Decision, Gate, Level, Reading};
use super::{act, cgroup, install, procfs, rules, tree};
use crate::store::Store;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const EVENTS: &str = "guard_events";
const HISTORY: usize = 480;
const NOTIFY_AGAIN_MS: i64 = 5 * 60_000;
const MAX_EVENTS: usize = 3000;

pub fn now_ms() -> i64 {
    crate::term::session::now_ms()
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub at: i64,
    pub cpu: f64,
    pub iowait: f64,
    pub ram: f64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub swap: f64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub psi_cpu: f64,
    pub psi_mem: f64,
    pub psi_mem_full: f64,
    pub psi_io: f64,
    pub psi_io_full: f64,
    /// bytes per second of the whole disks
    pub disk_r: f64,
    pub disk_w: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub start: u64,
    pub ppid: u32,
    pub name: String,
    pub prog: String,
    pub cmd: String,
    pub own: bool,
    pub rule: Option<usize>,
    pub pausable: bool,
    pub protected: bool,
    pub cli: bool,
    /// the agent's unit id, when known; checked once
    pub agent: Option<String>,
    agent_checked: bool,
    pub project: Option<String>,
    ticks: u64,
    pub cpu: f64,
    pub rss: u64,
    io: Option<(u64, u64)>,
    pub io_r: f64,
    pub io_w: f64,
    pub nice: i64,
    pub state: char,
    prio_done: bool,
    protect_done: bool,
    seen: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Paused {
    pub pid: u32,
    pub start: u64,
    pub name: String,
    pub agent: Option<String>,
    pub members: Vec<(u32, u64)>,
    /// frozen through its own cgroup instead of stopped
    pub cgroup: Option<String>,
    pub at: i64,
    pub auto: bool,
    pub rss: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUse {
    pub unit: String,
    pub id: String,
    pub name: String,
    pub folder: String,
    pub running: bool,
    pub cpu: f64,
    pub mem: u64,
    pub io_r: f64,
    pub io_w: f64,
    #[serde(skip)]
    prev: Option<(u64, (u64, u64), Instant)>,
}

#[derive(Default)]
struct ProtectWork {
    busy: bool,
    done: Vec<(u32, u64, Result<(), String>)>,
}

pub struct Engine {
    pub cfg: Config,
    store: Option<Store>,
    /// only watches (the app's view when no engine runs): never acts, never logs
    observer: bool,
    /// acts only on processes below this pid (live checks)
    sandbox: Option<u32>,
    procs: HashMap<u32, Proc>,
    generation: u64,
    prev_cpu: Option<procfs::CpuTimes>,
    prev_disk: Option<((u64, u64), Instant)>,
    prev_at: Option<Instant>,
    disks: Vec<String>,
    hz: f64,
    page: u64,
    cores: usize,
    uid: u32,
    gate: Gate,
    pub level: Level,
    pub now: Sample,
    history: VecDeque<Sample>,
    pub paused: Vec<Paused>,
    agents: HashMap<String, (String, String, String)>,
    agents_at: Option<Instant>,
    usage: HashMap<String, AgentUse>,
    session_pids: Box<dyn Fn() -> Vec<u32> + Send>,
    last_notify: Option<(Level, i64)>,
    protect: Arc<Mutex<ProtectWork>>,
    protect_error: Option<String>,
    protect_until: i64,
    helper: install::Status,
    helper_at: Option<Instant>,
    recent: VecDeque<Value>,
    self_prev: Option<(u64, Instant)>,
    self_cpu: f64,
    started: i64,
    cfg_at: Instant,
    ticks: u64,
    purge_at: Option<Instant>,
    pub host: &'static str,
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

pub fn fmt_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", b / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

impl Engine {
    pub fn new(cfg: Config, store: Option<Store>, observer: bool, session_pids: Box<dyn Fn() -> Vec<u32> + Send>) -> Engine {
        let sandbox = std::env::var("NEXIMUS_GUARD_SANDBOX").ok().and_then(|v| v.parse().ok());
        Engine {
            cfg,
            store,
            observer,
            sandbox,
            procs: HashMap::new(),
            generation: 0,
            prev_cpu: None,
            prev_disk: None,
            prev_at: None,
            disks: procfs::whole_disks(),
            hz: procfs::clock_ticks(),
            page: procfs::page_size(),
            cores: procfs::cores(),
            uid: procfs::uid(),
            gate: Gate::default(),
            level: Level::Ok,
            now: Sample::default(),
            history: VecDeque::new(),
            paused: Vec::new(),
            agents: HashMap::new(),
            agents_at: None,
            usage: HashMap::new(),
            session_pids,
            last_notify: None,
            protect: Arc::new(Mutex::new(ProtectWork::default())),
            protect_error: None,
            protect_until: 0,
            helper: install::Status::Missing,
            helper_at: None,
            recent: VecDeque::new(),
            self_prev: None,
            self_cpu: 0.0,
            started: now_ms(),
            cfg_at: Instant::now(),
            ticks: 0,
            purge_at: None,
            host: "daemon",
        }
    }

    fn acts(&self) -> bool {
        !self.observer && self.cfg.enabled
    }

    fn in_sandbox(&self, pid: u32) -> bool {
        let Some(root) = self.sandbox else { return true };
        let mut p = pid;
        for _ in 0..64 {
            if p == root {
                return true;
            }
            match self.procs.get(&p) {
                Some(n) if n.ppid > 1 => p = n.ppid,
                _ => return false,
            }
        }
        false
    }

    pub fn reload(&mut self) {
        if let Some(s) = &self.store {
            let cfg = Config::load(s);
            let rules_changed = cfg.rules != self.cfg.rules || cfg.protect_extra != self.cfg.protect_extra;
            self.cfg = cfg;
            if rules_changed {
                // matched again on the next sample
                self.procs.clear();
            }
        }
        self.cfg_at = Instant::now();
        self.agents_at = None;
    }

    fn load_agents(&mut self) {
        if self.agents_at.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        self.agents_at = Some(Instant::now());
        let Some(s) = &self.store else { return };
        self.agents = s
            .items("agents")
            .into_iter()
            .filter_map(|a| {
                let id = a["id"].as_str()?.to_string();
                Some((cgroup::unit_id(&id), (id, a["name"].as_str().unwrap_or("").to_string(), a["folder"].as_str().unwrap_or("").to_string())))
            })
            .collect();
    }

    /// The agent's name for a unit id (or the id when it is not saved).
    pub fn agent_name(&self, unit: &str) -> String {
        self.agents.get(unit).map(|a| a.1.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| unit.to_string())
    }

    // ---------- sampling ----------

    fn sample_system(&mut self, at: Instant) {
        let stat = procfs::read("/proc/stat").and_then(|t| procfs::parse_stat_cpu(&t));
        let (cpu, iowait) = match (&self.prev_cpu, &stat) {
            (Some(a), Some(b)) => procfs::cpu_percent(a, b),
            _ => (0.0, 0.0),
        };
        self.prev_cpu = stat;
        let mem = procfs::meminfo();
        let (pc, pm, pi) = (procfs::psi("cpu"), procfs::psi("memory"), procfs::psi("io"));
        let disks = self.disks.clone();
        let sectors = procfs::read("/proc/diskstats").map(|t| procfs::parse_diskstats(&t, |n| disks.iter().any(|d| d == n))).unwrap_or((0, 0));
        let (dr, dw) = match &self.prev_disk {
            Some((p, t)) => {
                let secs = at.duration_since(*t).as_secs_f64().max(0.001);
                (sectors.0.saturating_sub(p.0) as f64 * 512.0 / secs, sectors.1.saturating_sub(p.1) as f64 * 512.0 / secs)
            }
            None => (0.0, 0.0),
        };
        self.prev_disk = Some((sectors, at));
        self.now = Sample {
            at: now_ms(),
            cpu,
            iowait,
            ram: mem.ram_pct(),
            ram_used: mem.used(),
            ram_total: mem.total,
            swap: mem.swap_pct(),
            swap_used: mem.swap_used(),
            swap_total: mem.swap_total,
            psi_cpu: pc.some10,
            psi_mem: pm.some10,
            psi_mem_full: pm.full10,
            psi_io: pi.some10,
            psi_io_full: pi.full10,
            disk_r: dr,
            disk_w: dw,
        };
    }

    fn new_proc(&self, st: &procfs::PidStat, sessions: &HashSet<u32>) -> Proc {
        let own = act::owner(st.pid) == Some(self.uid);
        let mut p = Proc { pid: st.pid, start: st.start, ppid: st.ppid, name: st.comm.clone(), own, ticks: st.utime + st.stime, ..Default::default() };
        if own {
            let argv = crate::os::fs::read(format!("/proc/{}/cmdline", st.pid)).map(|b| procfs::parse_cmdline(&b)).unwrap_or_default();
            p.prog = rules::program_name(&argv);
            // comm holds 15 letters: the program file has the whole name
            if p.name.len() == 15 && p.prog.len() > 15 && p.prog.starts_with(&p.name) {
                p.name = p.prog.clone();
            }
            p.cmd = short(&argv.join(" "), 300);
            p.rule = rules::find(&self.cfg.rules, &p.name, &argv);
            p.pausable = p.rule.is_some_and(|i| self.cfg.rules[i].pause);
            p.protected = self.cfg.is_protected_name(&p.name) || (!p.prog.is_empty() && self.cfg.is_protected_name(&p.prog)) || st.pid == std::process::id();
            let line = p.cmd.to_lowercase();
            p.cli = AGENT_CLIS.contains(&p.name.as_str()) || AGENT_CLIS.contains(&p.prog.as_str()) || line.contains("@anthropic-ai/claude-code") || line.contains("@openai/codex") || line.contains("@google/gemini-cli") || sessions.contains(&st.pid);
            if p.pausable && (p.protected || p.cli) {
                p.pausable = false;
            }
        } else {
            p.protected = self.cfg.is_protected_name(&p.name);
        }
        p
    }

    /// The agent and project of a process (read once, when it is shown or blamed).
    fn resolve_agent(&mut self, pid: u32) {
        let Some(p) = self.procs.get(&pid) else { return };
        if p.agent_checked {
            return;
        }
        let own = p.own;
        let mut agent = procfs::read(format!("/proc/{pid}/cgroup")).and_then(|t| procfs::parse_cgroup(&t)).and_then(|c| procfs::agent_of_cgroup(&c));
        if agent.is_none() && own {
            agent = crate::os::fs::read(format!("/proc/{pid}/environ")).ok().and_then(|b| procfs::environ_var(&b, "NEXIMUS_AGENT_ID")).map(|id| cgroup::unit_id(&id));
        }
        let project = match agent.as_ref().and_then(|a| self.agents.get(a)) {
            Some((_, _, folder)) if !folder.is_empty() => Some(folder.rsplit('/').next().unwrap_or(folder).to_string()),
            _ if own => crate::os::fs::read_link(format!("/proc/{pid}/cwd")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
            _ => None,
        };
        if let Some(p) = self.procs.get_mut(&pid) {
            p.agent = agent;
            p.project = project;
            p.agent_checked = true;
        }
    }

    fn sample_procs(&mut self, at: Instant) {
        self.generation += 1;
        let gen = self.generation;
        let secs = self.prev_at.map(|t| at.duration_since(t).as_secs_f64()).unwrap_or(0.0).max(0.001);
        let first = self.prev_at.is_none();
        let sessions: HashSet<u32> = (self.session_pids)().into_iter().collect();
        let Ok(dir) = crate::os::fs::read_dir("/proc") else { return };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Some(st) = procfs::pid_stat(pid) else { continue };
            let known = self.procs.get(&pid).is_some_and(|p| p.start == st.start);
            if !known {
                let p = self.new_proc(&st, &sessions);
                self.procs.insert(pid, p);
            }
            let page = self.page;
            let hz = self.hz;
            let Some(p) = self.procs.get_mut(&pid) else { continue };
            let ticks = st.utime + st.stime;
            p.cpu = if known && !first { ticks.saturating_sub(p.ticks) as f64 * 100.0 / hz / secs } else { 0.0 };
            p.ticks = ticks;
            p.rss = st.rss_pages * page;
            p.ppid = st.ppid;
            p.nice = st.nice;
            p.state = st.state;
            p.seen = gen;
            // the disk use of the user's busy or big processes (others' are not readable)
            if p.own && (p.cpu > 0.5 || p.rss > 64 * 1024 * 1024 || p.rule.is_some()) {
                if let Some(io) = procfs::read(format!("/proc/{pid}/io")).map(|t| procfs::parse_pid_io(&t)) {
                    if let Some(prev) = p.io {
                        p.io_r = io.0.saturating_sub(prev.0) as f64 / secs;
                        p.io_w = io.1.saturating_sub(prev.1) as f64 / secs;
                    }
                    p.io = Some(io);
                }
            } else {
                p.io_r = 0.0;
                p.io_w = 0.0;
            }
        }
        self.procs.retain(|_, p| p.seen == gen);
        self.prev_at = Some(at);
    }

    fn sample_self(&mut self, at: Instant) {
        if let Some(st) = procfs::pid_stat(std::process::id()) {
            let t = st.utime + st.stime;
            if let Some((pt, pa)) = self.self_prev {
                let secs = at.duration_since(pa).as_secs_f64().max(0.001);
                self.self_cpu = t.saturating_sub(pt) as f64 * 100.0 / self.hz / secs;
            }
            self.self_prev = Some((t, at));
        }
    }

    fn sample_agents(&mut self, at: Instant) {
        let running = cgroup::running_slices();
        let mut units: HashSet<String> = running.iter().cloned().collect();
        units.extend(self.agents.keys().cloned());
        let cores = self.cores as f64;
        let mut next = HashMap::new();
        for unit in units {
            let (id, name, folder) = self.agents.get(&unit).cloned().unwrap_or_else(|| (unit.clone(), unit.clone(), String::new()));
            let mut u = self.usage.remove(&unit).unwrap_or_default();
            u.unit = unit.clone();
            u.id = id;
            u.name = if name.is_empty() { unit.clone() } else { name };
            u.folder = folder;
            match cgroup::usage(&unit) {
                Some((cpu, mem, io)) => {
                    u.running = true;
                    u.mem = mem;
                    if let Some((pc, pio, pt)) = u.prev {
                        let secs = at.duration_since(pt).as_secs_f64().max(0.001);
                        u.cpu = cpu.saturating_sub(pc) as f64 / 1e6 / secs / cores * 100.0;
                        u.io_r = io.0.saturating_sub(pio.0) as f64 / secs;
                        u.io_w = io.1.saturating_sub(pio.1) as f64 / secs;
                    }
                    u.prev = Some((cpu, io, at));
                }
                None => {
                    u = AgentUse { unit: u.unit, id: u.id, name: u.name, folder: u.folder, ..Default::default() };
                }
            }
            next.insert(unit, u);
        }
        self.usage = next;
    }

    // ---------- acting ----------

    fn apply_priority(&mut self) {
        if !self.acts() || !self.cfg.auto_priority {
            return;
        }
        let todo: Vec<(u32, u64, usize)> = self.procs.values().filter(|p| p.own && !p.prio_done && !p.protected && !p.cli).filter_map(|p| p.rule.map(|r| (p.pid, p.start, r))).collect();
        for (pid, start, r) in todo {
            if !self.in_sandbox(pid) {
                continue;
            }
            let rule = self.cfg.rules[r].clone();
            if rule.nice {
                act::renice(pid, start, 19);
            }
            if rule.ionice {
                act::ionice_idle(pid, start);
            }
            if rule.oom {
                act::raise_oom(pid, start, 1000);
            }
            if let Some(p) = self.procs.get_mut(&pid) {
                p.prio_done = true;
            }
        }
    }

    fn helper_status(&mut self) -> install::Status {
        if self.helper_at.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) {
            self.helper = install::status();
            self.helper_at = Some(Instant::now());
        }
        self.helper.clone()
    }

    fn apply_protection(&mut self) {
        // results of the last round
        let done: Vec<(u32, u64, Result<(), String>)> = std::mem::take(&mut self.protect.lock().done);
        let mut failed = None;
        for (pid, start, r) in done {
            if let Some(p) = self.procs.get_mut(&pid).filter(|p| p.start == start) {
                p.protect_done = true;
            }
            if let Err(e) = r {
                if e != "the process is gone" {
                    failed = Some(e);
                }
            }
        }
        if let Some(e) = failed {
            // do not ask polkit again for half an hour (it may show a password dialog each time)
            self.protect_until = now_ms() + 30 * 60_000;
            if self.protect_error.as_deref() != Some(&e) {
                self.log("error", &format!("Protecting apps failed: {e}"), None, "none");
            }
            self.protect_error = Some(e);
        }
        if !self.acts() || !self.cfg.protect || now_ms() < self.protect_until || self.helper_status() != install::Status::Installed {
            return;
        }
        if self.protect.lock().busy {
            return;
        }
        let value = self.cfg.protect_value;
        let todo: Vec<(u32, u64)> = self
            .procs
            .values()
            .filter(|p| p.own && p.protected && !p.protect_done && self.in_sandbox(p.pid))
            .filter(|p| procfs::oom_score_adj(p.pid).is_some_and(|v| v > value))
            .map(|p| (p.pid, p.start))
            .take(8)
            .collect();
        // the ones already low enough count as done
        for p in self.procs.values_mut().filter(|p| p.own && p.protected && !p.protect_done) {
            if procfs::oom_score_adj(p.pid).is_some_and(|v| v <= value) {
                p.protect_done = true;
            }
        }
        if todo.is_empty() {
            return;
        }
        self.protect.lock().busy = true;
        let work = self.protect.clone();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            for (pid, start) in todo {
                if !act::same(pid, start) {
                    continue;
                }
                let r = install::set_oom(pid, value, Duration::from_secs(5));
                let stop = r.as_ref().is_err_and(|e| e != "the process is gone");
                out.push((pid, start, r));
                if stop {
                    break;
                }
            }
            let mut w = work.lock();
            w.done.extend(out);
            w.busy = false;
        });
    }

    fn table(&self) -> tree::Table {
        self.procs
            .values()
            .map(|p| {
                let keep = p.protected || p.cli || !self.in_sandbox(p.pid);
                (p.pid, tree::Node { pid: p.pid, ppid: p.ppid, start: p.start, own: p.own, pausable: p.pausable, keep, rss: p.rss })
            })
            .collect()
    }

    /// The process (and what it runs) the memory is blamed on: the biggest build tree, else the biggest process.
    fn culprit(&mut self) -> Option<(u32, String, u64, Option<String>)> {
        let t = self.table();
        let kids = tree::children(&t);
        let best = tree::roots(&t).into_iter().map(|r| (r, tree::tree_rss(&t, &tree::descendants(&kids, r)))).max_by_key(|x| x.1);
        let (pid, rss) = match best {
            Some(b) => b,
            None => self.procs.values().filter(|p| p.own).max_by_key(|p| p.rss).map(|p| (p.pid, p.rss))?,
        };
        self.resolve_agent(pid);
        let p = self.procs.get(&pid)?;
        let agent = p.agent.clone();
        Some((pid, p.name.clone(), rss, agent))
    }

    fn blame_text(&mut self) -> (String, Value) {
        match self.culprit() {
            Some((pid, name, rss, agent)) => {
                let who = agent.as_ref().map(|a| format!(" in agent {}", self.agent_name(a))).unwrap_or_default();
                (format!("{name}{who} uses {}", fmt_bytes(rss)), json!({"pid": pid, "name": name, "rss": rss, "agent": agent, "agentName": agent.as_ref().map(|a| self.agent_name(a))}))
            }
            None => (String::new(), Value::Null),
        }
    }

    fn members_of(&self, root: u32) -> Vec<(u32, u64)> {
        let t = self.table();
        let kids = tree::children(&t);
        tree::descendants(&kids, root).into_iter().filter_map(|p| self.procs.get(&p).map(|x| (x.pid, x.start))).collect()
    }

    /// Stops a tree (or freezes its cgroup when the cgroup holds that tree and nothing else).
    fn stop_tree(&mut self, root: u32, auto: bool) -> Result<String, String> {
        let t = self.table();
        let kids = tree::children(&t);
        let members_pids = tree::descendants(&kids, root);
        if !tree::tree_ok(&t, &members_pids) {
            return Err("it holds an agent's CLI, a protected app or another user's process".into());
        }
        let root_p = self.procs.get(&root).cloned().ok_or("the process is gone")?;
        if self.paused.iter().any(|p| p.pid == root && p.start == root_p.start) {
            return Err("already paused".into());
        }
        let members: Vec<(u32, u64)> = members_pids.iter().filter_map(|p| self.procs.get(p).map(|x| (x.pid, x.start))).collect();
        let cg = procfs::read(format!("/proc/{root}/cgroup")).and_then(|c| procfs::parse_cgroup(&c));
        let mut frozen = None;
        // a cgroup of the user's systemd that holds this tree and nothing else (a build started with systemd-run)
        if let Some(cg) = cg.filter(|c| c.contains(&format!("/user@{}.service/", self.uid)) && c.ends_with(".scope")) {
            let inside = cgroup::procs_of(&cg);
            let set: HashSet<u32> = members_pids.iter().copied().collect();
            if !inside.is_empty() && inside.iter().all(|p| set.contains(p)) && cgroup::freeze(&cg, true) {
                frozen = Some(cg);
            }
        }
        if frozen.is_none() {
            for (pid, start) in &members {
                act::signal(*pid, *start, libc::SIGSTOP);
            }
        }
        self.resolve_agent(root);
        let rss = tree::tree_rss(&t, &members_pids);
        let agent = self.procs.get(&root).and_then(|p| p.agent.clone());
        self.paused.push(Paused { pid: root, start: root_p.start, name: root_p.name.clone(), agent, members, cgroup: frozen, at: now_ms(), auto, rss });
        self.save_paused();
        Ok(root_p.name)
    }

    /// Pauses again what a paused tree started before it stopped (and forgets trees that ended).
    fn keep_paused(&mut self) {
        if self.paused.is_empty() {
            return;
        }
        let mut changed = false;
        let t = self.table();
        let kids = tree::children(&t);
        for i in 0..self.paused.len() {
            let (root, start) = (self.paused[i].pid, self.paused[i].start);
            if !self.procs.get(&root).is_some_and(|p| p.start == start) {
                continue;
            }
            if self.paused[i].cgroup.is_some() {
                continue;
            }
            for pid in tree::descendants(&kids, root) {
                let Some(p) = self.procs.get(&pid) else { continue };
                if p.own && !p.protected && !p.cli && p.state != 'T' && p.state != 't' && p.state != 'Z' {
                    if act::signal(pid, p.start, libc::SIGSTOP) && !self.paused[i].members.contains(&(pid, p.start)) {
                        self.paused[i].members.push((pid, p.start));
                        changed = true;
                    }
                }
            }
        }
        let before = self.paused.len();
        let procs = &self.procs;
        self.paused.retain(|p| p.members.iter().any(|(pid, st)| procs.get(pid).is_some_and(|x| x.start == *st)));
        if changed || before != self.paused.len() {
            self.save_paused();
        }
    }

    fn continue_tree(p: &Paused) {
        if let Some(cg) = &p.cgroup {
            cgroup::freeze(cg, false);
        }
        // the children first, the root last (it may wait for them)
        for (pid, start) in p.members.iter().rev() {
            act::signal(*pid, *start, libc::SIGCONT);
        }
    }

    fn resume_index(&mut self, i: usize, why: &str) -> String {
        let p = self.paused.remove(i);
        Engine::continue_tree(&p);
        self.save_paused();
        let msg = format!("Resumed {} (pid {}){why}", p.name, p.pid);
        self.log("resume", &msg, Some(json!({"pid": p.pid, "name": p.name, "agent": p.agent})), "resume");
        msg
    }

    /// Resumes everything held (the guard is turned off or ends).
    pub fn resume_all(&mut self, why: &str) {
        while !self.paused.is_empty() {
            self.resume_index(0, why);
        }
    }

    fn paused_file() -> std::path::PathBuf {
        super::ipc::runtime_dir().join("neximus-guard-paused.json")
    }

    fn save_paused(&self) {
        if self.observer {
            return;
        }
        let _ = crate::os::fs::write(Engine::paused_file(), serde_json::to_string(&self.paused).unwrap_or_default());
    }

    /// Trees a previous engine stopped and did not resume (it was ended): continued at start.
    fn resume_leftovers(&mut self) {
        let Ok(text) = crate::os::fs::read_to_string(Engine::paused_file()) else { return };
        let list: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        for v in list {
            for m in v["members"].as_array().into_iter().flatten() {
                if let (Some(pid), Some(start)) = (m[0].as_u64(), m[1].as_u64()) {
                    act::signal(pid as u32, start, libc::SIGCONT);
                }
            }
            if let Some(cg) = v["cgroup"].as_str() {
                cgroup::freeze(cg, false);
            }
        }
        let _ = crate::os::fs::remove_file(Engine::paused_file());
    }

    fn decide(&mut self) {
        let r = Reading { ram: self.now.ram, swap: self.now.swap, psi_full: self.now.psi_mem_full };
        let t = self.cfg.thresholds.sane();
        let auto = self.acts() && self.cfg.auto_pause;
        let held = self.paused.iter().filter(|p| p.auto).count();
        let (level, decision) = self.gate.step(&t, &r, now_ms(), held, auto);
        let before = self.level;
        self.level = level;
        if self.observer {
            return;
        }
        if level > before {
            let (blame, culprit) = self.blame_text();
            let head = format!("RAM {:.0}% · swap {:.0}%", self.now.ram, self.now.swap);
            let msg = if blame.is_empty() { head.clone() } else { format!("{head}: {blame}") };
            self.log(level.name(), &msg, Some(culprit.clone()), "none");
            self.alert(level, &msg, culprit);
        }
        match decision {
            Decision::Pause => {
                let paused: HashSet<(u32, u64)> = self.paused.iter().map(|p| (p.pid, p.start)).collect();
                if let Some((root, _)) = tree::youngest(&self.table(), &paused) {
                    if let Ok(name) = self.stop_tree(root, true) {
                        let p = self.paused.last().cloned();
                        let who = p.as_ref().and_then(|p| p.agent.clone()).map(|a| format!(" in agent {}", self.agent_name(&a))).unwrap_or_default();
                        let msg = format!("Paused {name}{who} (pid {root}, {}): RAM {:.0}%, swap {:.0}%, memory stall {:.0}%", fmt_bytes(p.as_ref().map(|p| p.rss).unwrap_or(0)), self.now.ram, self.now.swap, self.now.psi_mem_full);
                        self.log("pause", &msg, p.as_ref().map(|p| json!({"pid": p.pid, "name": p.name, "agent": p.agent, "agentName": p.agent.as_ref().map(|a| self.agent_name(a)), "rss": p.rss})), "pause");
                        if self.cfg.notify {
                            super::notify::send("Neximus Guard paused a build", &msg, true, &[], |_| {});
                        }
                    }
                }
            }
            Decision::Resume => {
                if let Some(i) = self.paused.iter().enumerate().filter(|(_, p)| p.auto).min_by_key(|(_, p)| p.start).map(|(i, _)| i) {
                    let msg = self.resume_index(i, ": memory is safe again");
                    if self.cfg.notify {
                        super::notify::send("Neximus Guard", &msg, false, &[], |_| {});
                    }
                }
            }
            Decision::None => {}
        }
    }

    /// A notification for a higher level, with Pause / Lower priority / Kill (kill asks again).
    fn alert(&mut self, level: Level, msg: &str, culprit: Value) {
        if !self.cfg.notify || level == Level::Ok {
            return;
        }
        let now = now_ms();
        if let Some((l, at)) = self.last_notify {
            if l >= level && now - at < NOTIFY_AGAIN_MS {
                return;
            }
        }
        self.last_notify = Some((level, now));
        let Some(engine) = super::ipc::shared() else {
            super::notify::send("Neximus Guard", msg, level == Level::Critical, &[], |_| {});
            return;
        };
        let pid = culprit["pid"].as_u64().unwrap_or(0) as u32;
        let start = self.procs.get(&pid).map(|p| p.start).unwrap_or(0);
        let name = culprit["name"].as_str().unwrap_or("").to_string();
        let title = if level == Level::Critical { "Memory is critical" } else { "Memory is running out" };
        let actions: &[(&str, &str)] = if pid > 0 { &[("pause", "Pause"), ("lower", "Lower priority"), ("kill", "Kill…")] } else { &[] };
        super::notify::send(title, msg, level == Level::Critical, actions, move |key| {
            match key {
                "pause" | "lower" => {
                    let r = engine.lock().command(&json!({"cmd": key, "pid": pid, "start": start}));
                    let _ = r;
                }
                "kill" => {
                    let e2 = engine.clone();
                    super::notify::send("Kill this build?", &format!("{name} (pid {pid}) and everything it started will be ended. Unsaved work in it is lost."), true, &[("kill", "Yes, kill it")], move |k| {
                        if k == "kill" {
                            let _ = e2.lock().command(&json!({"cmd": "kill", "pid": pid, "start": start}));
                        }
                    });
                }
                _ => {}
            }
        });
    }

    // ---------- the log ----------

    pub fn log(&mut self, kind: &str, message: &str, culprit: Option<Value>, action: &str) {
        let at = now_ms();
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{at}-{:x}-{n}", std::process::id());
        let ev = json!({
            "id": id, "at": at, "kind": kind, "level": self.level.name(), "message": message, "action": action,
            "ram": (self.now.ram * 10.0).round() / 10.0, "swap": (self.now.swap * 10.0).round() / 10.0,
            "psi": self.now.psi_mem_full, "culprit": culprit.unwrap_or(Value::Null),
        });
        if !self.observer {
            if let Some(s) = &self.store {
                s.put(EVENTS, &id, &ev);
            }
        }
        self.recent.push_front(ev);
        self.recent.truncate(30);
    }

    fn purge(&mut self) {
        if self.purge_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) || self.observer {
            return;
        }
        self.purge_at = Some(Instant::now());
        let Some(s) = &self.store else { return };
        let cutoff = now_ms() - self.cfg.retention_days as i64 * 86_400_000;
        let items = s.items(EVENTS);
        let n = items.len();
        for (i, e) in items.iter().enumerate() {
            let old = e["at"].as_i64().unwrap_or(0) < cutoff;
            if old || n - i > MAX_EVENTS {
                if let Some(id) = e["id"].as_str() {
                    s.delete(EVENTS, id);
                }
            }
        }
    }

    // ---------- one round ----------

    pub fn tick(&mut self) {
        let at = Instant::now();
        if self.cfg_at.elapsed() > Duration::from_secs(30) {
            self.reload();
        }
        self.load_agents();
        self.sample_system(at);
        // the processes (most of the guard's own cost: the kernel writes /proc/<pid>/stat for each) every other
        // round while the machine is calm, every round when memory gets close to the lines or trees are held
        self.ticks += 1;
        let t = self.cfg.thresholds.sane();
        let close = self.level != Level::Ok || !self.paused.is_empty() || self.now.ram >= t.resume_ram - 5.0 || self.now.swap >= t.resume_swap - 5.0 || self.now.psi_mem_full > t.pause_psi / 4.0;
        if close || self.ticks % 2 == 1 || self.observer {
            self.sample_procs(at);
        }
        self.sample_self(at);
        self.sample_agents(at);
        self.history.push_back(self.now);
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
        if !self.acts() {
            if !self.paused.is_empty() && !self.observer {
                self.resume_all(": the guard was turned off");
            }
            self.decide();
            return;
        }
        self.apply_priority();
        self.apply_protection();
        self.keep_paused();
        self.decide();
        self.purge();
    }

    // ---------- commands from the app and the notifications ----------

    fn find_tree_pid(&self, v: &Value) -> Result<(u32, u64), String> {
        let pid = v["pid"].as_u64().ok_or("no pid")? as u32;
        let start = v["start"].as_u64().unwrap_or(0);
        let p = self.procs.get(&pid).ok_or("the process is gone")?;
        if start != 0 && p.start != start {
            return Err("the process is gone".into());
        }
        if !p.own {
            return Err("it is another user's process".into());
        }
        if !self.in_sandbox(pid) {
            return Err("outside the sandbox".into());
        }
        Ok((pid, p.start))
    }

    pub fn command(&mut self, v: &Value) -> Value {
        let r: Result<String, String> = (|| match v["cmd"].as_str().unwrap_or("") {
            "reload" => {
                self.reload();
                Ok("reloaded".into())
            }
            "pause" => {
                if self.observer {
                    return Err("the guard is not running".into());
                }
                let (pid, _) = self.find_tree_pid(v)?;
                if self.procs.get(&pid).is_some_and(|p| p.protected || p.cli) {
                    return Err("an agent's CLI or a protected app is never paused".into());
                }
                let name = self.stop_tree(pid, false)?;
                let msg = format!("Paused {name} (pid {pid}) by hand");
                self.log("pause", &msg, Some(json!({"pid": pid, "name": name})), "pause");
                Ok(msg)
            }
            "resume" => {
                let pid = v["pid"].as_u64().unwrap_or(0) as u32;
                let i = self.paused.iter().position(|p| p.pid == pid).ok_or("it is not paused")?;
                Ok(self.resume_index(i, " by hand"))
            }
            "resumeAll" => {
                self.resume_all(" by hand");
                Ok("resumed".into())
            }
            "lower" => {
                if self.observer {
                    return Err("the guard is not running".into());
                }
                let (pid, _) = self.find_tree_pid(v)?;
                let members = self.members_of(pid);
                for (p, s) in &members {
                    if self.procs.get(p).is_some_and(|x| x.protected || x.cli) {
                        continue;
                    }
                    act::renice(*p, *s, 19);
                    act::ionice_idle(*p, *s);
                    act::raise_oom(*p, *s, 1000);
                }
                let name = self.procs.get(&pid).map(|p| p.name.clone()).unwrap_or_default();
                let msg = format!("Lowered the priority of {name} (pid {pid}) and {} more", members.len().saturating_sub(1));
                self.log("lower", &msg, Some(json!({"pid": pid, "name": name})), "lower");
                Ok(msg)
            }
            "kill" => {
                if self.observer {
                    return Err("the guard is not running".into());
                }
                let (pid, _) = self.find_tree_pid(v)?;
                if self.procs.get(&pid).is_some_and(|p| p.protected || p.cli) {
                    return Err("an agent's CLI or a protected app is not killed from here".into());
                }
                let members = self.members_of(pid);
                let name = self.procs.get(&pid).map(|p| p.name.clone()).unwrap_or_default();
                self.paused.retain(|p| p.pid != pid);
                self.save_paused();
                for (p, s) in &members {
                    act::signal(*p, *s, libc::SIGTERM);
                    act::signal(*p, *s, libc::SIGCONT);
                }
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(5));
                    for (p, s) in members {
                        act::signal(p, s, libc::SIGKILL);
                    }
                });
                let msg = format!("Killed {name} (pid {pid}) and what it started, after you confirmed");
                self.log("kill", &msg, Some(json!({"pid": pid, "name": name})), "kill");
                Ok(msg)
            }
            "status" => Ok(String::new()),
            other => Err(format!("unknown command {other}")),
        })();
        match r {
            Ok(m) if v["cmd"] == "status" => {
                let _ = m;
                self.status(v["since"].as_i64().unwrap_or(0))
            }
            Ok(m) => json!({"ok": true, "message": m}),
            Err(e) => json!({"ok": false, "error": e}),
        }
    }

    /// Everything the Guard tab shows. `since`: history after this time only.
    pub fn status(&mut self, since: i64) -> Value {
        // the top processes by CPU and by memory
        let mut by_cpu: Vec<u32> = self.procs.values().filter(|p| p.cpu > 0.0).map(|p| p.pid).collect();
        by_cpu.sort_by(|a, b| self.procs[b].cpu.total_cmp(&self.procs[a].cpu));
        let mut by_mem: Vec<u32> = self.procs.keys().copied().collect();
        by_mem.sort_by_key(|p| std::cmp::Reverse(self.procs[p].rss));
        let mut top: Vec<u32> = Vec::new();
        for p in by_cpu.iter().take(10).chain(by_mem.iter().take(10)) {
            if !top.contains(p) {
                top.push(*p);
            }
        }
        for p in &top {
            self.resolve_agent(*p);
        }
        let paused: HashSet<u32> = self.paused.iter().flat_map(|p| p.members.iter().map(|m| m.0)).collect();
        let top_json: Vec<Value> = top
            .iter()
            .filter_map(|pid| self.procs.get(pid))
            .map(|p| {
                json!({
                    "pid": p.pid, "start": p.start, "name": p.name, "cmd": p.cmd, "own": p.own,
                    "agent": p.agent, "agentName": p.agent.as_ref().map(|a| self.agent_name(a)), "project": p.project,
                    "cpu": (p.cpu * 10.0).round() / 10.0, "rss": p.rss, "ioR": p.io_r, "ioW": p.io_w, "nice": p.nice,
                    "oom": if p.own { procfs::oom_score_adj(p.pid) } else { None }, "state": p.state.to_string(),
                    "rule": p.rule.map(|r| self.cfg.rules.get(r).map(|x| x.pattern.clone()).unwrap_or_default()),
                    "protected": p.protected, "cli": p.cli, "paused": paused.contains(&p.pid),
                })
            })
            .collect();
        let protected: Vec<Value> = self
            .procs
            .values()
            .filter(|p| p.own && p.protected)
            .map(|p| json!({"pid": p.pid, "name": p.name, "oom": procfs::oom_score_adj(p.pid), "rss": p.rss}))
            .collect();
        let heavy = self.procs.values().filter(|p| p.own && p.rule.is_some()).count();
        let helper = self.helper_status();
        let history: Vec<&Sample> = self.history.iter().filter(|s| s.at > since).collect();
        let mut agents: Vec<&AgentUse> = self.usage.values().collect();
        agents.sort_by(|a, b| (!a.running, a.name.to_lowercase()).cmp(&(!b.running, b.name.to_lowercase())));
        let rss = procfs::read("/proc/self/status").and_then(|t| t.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())).unwrap_or(0) * 1024;
        let mem_avail = self.now.ram_total.saturating_sub(self.now.ram_used);
        json!({
            "ok": true,
            "engine": {"host": self.host, "pid": std::process::id(), "since": self.started, "cpu": self.self_cpu, "rss": rss, "interval": self.cfg.interval,
                       "observer": self.observer, "enabled": self.cfg.enabled, "sandbox": self.sandbox, "procs": self.procs.len(), "heavy": heavy},
            "level": self.level.name(),
            "now": self.now,
            "history": history,
            "top": top_json,
            "paused": self.paused,
            "agents": agents,
            "protected": protected,
            "helper": helper,
            "helperLabel": helper.label(),
            "protectError": self.protect_error,
            "cgroups": cgroup::support(),
            "jobs": super::tellenv::jobs(self.cores, mem_avail, self.level),
            "cores": self.cores,
            "events": self.recent,
        })
    }
}

/// The engine of this process, when it runs one.
pub fn start(host: &'static str, session_pids: Box<dyn Fn() -> Vec<u32> + Send>) -> bool {
    if super::ipc::engine_running() {
        return false;
    }
    let store = Store::open().ok();
    let cfg = store.as_ref().map(Config::load).unwrap_or_default();
    let mut engine = Engine::new(cfg, store, false, session_pids);
    engine.host = host;
    engine.resume_leftovers();
    let shared = Arc::new(Mutex::new(engine));
    if !super::ipc::serve(shared.clone()) {
        return false;
    }
    ENABLED.store(shared.lock().cfg.enabled, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("neximus-guard".into())
        .spawn(move || loop {
            let interval = {
                let mut e = shared.lock();
                e.tick();
                ENABLED.store(e.cfg.enabled, Ordering::Relaxed);
                if e.cfg.enabled {
                    e.cfg.interval
                } else {
                    5.0
                }
            };
            std::thread::sleep(Duration::from_secs_f64(interval));
        })
        .is_ok()
}

static ENABLED: AtomicBool = AtomicBool::new(false);

/// The terminal daemon stays while the guard is on, even with no terminal and no window.
pub fn keeps_alive() -> bool {
    ENABLED.load(Ordering::Relaxed)
}
