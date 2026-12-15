//! Background tasks: one list of the work Neximus does in the background, for the "Background tasks" menu, its
//! indicator in the top bar and the web page (docs/background-tasks/BRIEF.md).
//!
//! Pull-based: the job registries of the menus stay as they are; `sources` holds one small adapter per registry
//! that turns its items into `Task`s when asked, and passes cancel / retry / log on to it. Four kinds:
//! - long jobs (image pulls, file transfers, VM image downloads, AVD installs, Dependencies runs, SQL backups and
//!   transfers, Proxy / Let's Encrypt jobs, Publish flow runs, and work tracked with `adhoc::track`);
//! - Neximus's own services (the web server, the Vault agent, the terminal daemon, sync, the guard, Files sessions,
//!   Docker / Podman event watchers, and the helper processes it started: tunnels, port forwards...);
//! - the AI agents with their process trees;
//! - what Neximus runs on a schedule (Publish flows, SQL tasks).
//!
//! `snapshot()` runs on the UI thread (some registries are the menus' own state); the web server calls it through
//! `on_ui`. CPU / RAM come from `procs` (a sampler thread that runs only while someone looks). `tick()` (every two
//! seconds) diffs the snapshots: what leaves Running goes to `history` (24 h, kept in a file) and a long job that
//! ends is told (a desktop notification and the phones' "tasks" event).
use crate::os::posix::libc;
pub mod adhoc;
pub mod history;
pub mod procs;
pub mod sources;

use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Job,
    Service,
    Agent,
    Scheduled,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Job => "job",
            Kind::Service => "service",
            Kind::Agent => "agent",
            Kind::Scheduled => "scheduled",
        }
    }
    pub fn from_key(k: &str) -> Kind {
        match k {
            "service" => Kind::Service,
            "agent" => Kind::Agent,
            "scheduled" => Kind::Scheduled,
            _ => Kind::Job,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Stopped,
}

impl State {
    pub fn key(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Running => "running",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
            State::Stopped => "stopped",
        }
    }
    pub fn from_key(k: &str) -> State {
        match k {
            "queued" => State::Queued,
            "running" => State::Running,
            "failed" => State::Failed,
            "cancelled" => State::Cancelled,
            "stopped" => State::Stopped,
            _ => State::Done,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            State::Queued => "Queued",
            State::Running => "Running",
            State::Done => "Done",
            State::Failed => "Failed",
            State::Cancelled => "Cancelled",
            State::Stopped => "Stopped",
        }
    }
    /// Queued or running: what the Long jobs section and the indicator count.
    pub fn active(self) -> bool {
        matches!(self, State::Queued | State::Running)
    }
}

/// Where "Open" leads: the desktop menu (and an action fired once it shows, to focus the item), and the page of
/// the web version (its view key; "" when the web has no such page).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpenTarget {
    pub view: String,
    pub action: String,
    pub web: String,
    /// "Docker › Images", for the button's tooltip
    pub label: String,
}

impl OpenTarget {
    pub fn new(view: &str, action: &str, web: &str, label: &str) -> Option<OpenTarget> {
        Some(OpenTarget { view: view.into(), action: action.into(), web: web.into(), label: label.into() })
    }
}

/// A process of an agent's tree (its build, its tests...).
#[derive(Clone, Debug, Default)]
pub struct Child {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub cmd: String,
    pub cpu: Option<f32>,
    pub rss: u64,
}

/// One of the last runs of a scheduled item.
#[derive(Clone, Debug, Default)]
pub struct RunResult {
    pub at: i64,
    pub ok: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Task {
    /// "source:local-id"
    pub id: String,
    pub kind: Kind,
    /// the adapter's key ("pull", "transfer"...) and what the user calls it ("Docker pull")
    pub source: String,
    pub source_label: String,
    pub title: String,
    pub subtitle: String,
    /// the host / server / connection it acts on
    pub target: String,
    pub state: State,
    /// what it does now ("Downloading layer 3 of 7")
    pub status: String,
    /// 0..1 when known
    pub progress: Option<f32>,
    pub done_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// per second, in `rate_unit` ("B" or "rows")
    pub rate: Option<f64>,
    pub rate_unit: &'static str,
    pub eta_secs: Option<i64>,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub error: Option<String>,
    /// the processes of the item (an agent: its CLI; a service: its helper)
    pub pids: Vec<u32>,
    pub cpu: Option<f32>,
    pub rss: Option<u64>,
    pub children: Vec<Child>,
    pub can_cancel: bool,
    pub can_retry: bool,
    pub has_log: bool,
    /// "Cancel" for a job, "Stop" for a service or an agent
    pub stop_label: &'static str,
    pub open: Option<OpenTarget>,
    /// scheduled items: when it runs next, the schedule as written, the last runs (newest first)
    pub next_run_ms: Option<i64>,
    pub schedule: String,
    pub last_runs: Vec<RunResult>,
}

impl Default for Task {
    fn default() -> Task {
        Task {
            id: String::new(),
            kind: Kind::Job,
            source: String::new(),
            source_label: String::new(),
            title: String::new(),
            subtitle: String::new(),
            target: String::new(),
            state: State::Running,
            status: String::new(),
            progress: None,
            done_bytes: None,
            total_bytes: None,
            rate: None,
            rate_unit: "B",
            eta_secs: None,
            started_ms: None,
            finished_ms: None,
            error: None,
            pids: Vec::new(),
            cpu: None,
            rss: None,
            children: Vec::new(),
            can_cancel: false,
            can_retry: false,
            has_log: false,
            stop_label: "Cancel",
            open: None,
            next_run_ms: None,
            schedule: String::new(),
            last_runs: Vec::new(),
        }
    }
}

impl Task {
    pub fn new(kind: Kind, source: &str, local: &str, source_label: &str, title: &str) -> Task {
        Task { id: format!("{source}:{local}"), kind, source: source.into(), source_label: source_label.into(), title: title.into(), stop_label: if kind == Kind::Job { "Cancel" } else { "Stop" }, ..Task::default() }
    }

    /// How long it ran (or runs), in ms.
    pub fn duration_ms(&self, now: i64) -> Option<i64> {
        let start = self.started_ms?;
        Some((self.finished_ms.unwrap_or(now) - start).max(0))
    }

    pub fn to_json(&self) -> Value {
        let open = self.open.as_ref().map(|o| json!({ "view": o.view, "action": o.action, "web": o.web, "label": o.label }));
        let children: Vec<Value> = self.children.iter().map(|c| json!({ "pid": c.pid, "ppid": c.ppid, "name": c.name, "cmd": c.cmd, "cpu": c.cpu, "rss": c.rss })).collect();
        let runs: Vec<Value> = self.last_runs.iter().map(|r| json!({ "at": r.at, "ok": r.ok, "text": r.text })).collect();
        json!({
            "id": self.id, "kind": self.kind.key(), "source": self.source, "sourceLabel": self.source_label,
            "title": self.title, "subtitle": self.subtitle, "target": self.target, "state": self.state.key(), "status": self.status,
            "progress": self.progress, "doneBytes": self.done_bytes, "totalBytes": self.total_bytes, "rate": self.rate, "rateUnit": self.rate_unit,
            "eta": self.eta_secs, "startedMs": self.started_ms, "finishedMs": self.finished_ms, "error": self.error,
            "pids": self.pids, "cpu": self.cpu, "rss": self.rss, "children": children,
            "canCancel": self.can_cancel, "canRetry": self.can_retry, "hasLog": self.has_log, "stopLabel": self.stop_label,
            "open": open, "nextRunMs": self.next_run_ms, "schedule": self.schedule, "lastRuns": runs,
        })
    }

    /// The fields the history keeps (actions are looked up again when it is shown).
    pub fn from_json(v: &Value) -> Task {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let open = v["open"].as_object().map(|o| OpenTarget {
            view: o.get("view").and_then(|x| x.as_str()).unwrap_or("").into(),
            action: o.get("action").and_then(|x| x.as_str()).unwrap_or("").into(),
            web: o.get("web").and_then(|x| x.as_str()).unwrap_or("").into(),
            label: o.get("label").and_then(|x| x.as_str()).unwrap_or("").into(),
        });
        let kind = Kind::from_key(v["kind"].as_str().unwrap_or(""));
        Task {
            id: s("id"),
            kind,
            source: s("source"),
            source_label: s("sourceLabel"),
            title: s("title"),
            subtitle: s("subtitle"),
            target: s("target"),
            state: State::from_key(v["state"].as_str().unwrap_or("")),
            status: s("status"),
            progress: v["progress"].as_f64().map(|p| p as f32),
            done_bytes: v["doneBytes"].as_u64(),
            total_bytes: v["totalBytes"].as_u64(),
            started_ms: v["startedMs"].as_i64(),
            finished_ms: v["finishedMs"].as_i64(),
            error: v["error"].as_str().map(String::from),
            stop_label: if kind == Kind::Job { "Cancel" } else { "Stop" },
            open,
            ..Task::default()
        }
    }
}

/// An adapter of one registry. `list` is called on the UI thread; the ids it gives are `key():local`.
pub trait Source: Sync {
    fn key(&self) -> &'static str;
    fn list(&self, out: &mut Vec<Task>);
    fn cancel(&self, _local: &str) -> Result<(), String> {
        Err("This item cannot be stopped from here.".into())
    }
    fn retry(&self, _local: &str) -> Result<(), String> {
        Err("This item cannot be run again from here.".into())
    }
    /// The end of its log or output ("" when it has none).
    fn log(&self, _local: &str) -> Option<String> {
        None
    }
    /// Forgets the finished items it keeps (the "Clear finished" of the menu).
    fn clear_finished(&self) {}
}

fn source_of(id: &str) -> Option<(&'static dyn Source, String)> {
    let (key, local) = id.split_once(':')?;
    sources::all().iter().copied().find(|s| s.key() == key).map(|s| (s, local.to_string()))
}

// ---------- speeds ----------

thread_local! {
    /// id -> (when, bytes, the speed so far): the speed of items whose source gives bytes but no speed
    static RATES: RefCell<HashMap<String, (i64, u64, Option<f64>)>> = RefCell::new(HashMap::new());
    static CACHE: RefCell<Option<(i64, Vec<Task>)>> = const { RefCell::new(None) };
}

fn fill_rates(tasks: &mut [Task], now: i64) {
    RATES.with(|r| {
        let mut r = r.borrow_mut();
        let mut live = HashSet::new();
        for t in tasks.iter_mut() {
            if !t.state.active() {
                continue;
            }
            live.insert(t.id.clone());
            if t.rate.is_none() {
                if let Some(done) = t.done_bytes {
                    let e = r.entry(t.id.clone()).or_insert((now, done, None));
                    let dt = (now - e.0) as f64 / 1000.0;
                    if dt >= 0.8 {
                        let inst = done.saturating_sub(e.1) as f64 / dt;
                        // a smoothed speed: one jump does not make the time left swing
                        let s = match e.2 {
                            Some(old) => old * 0.6 + inst * 0.4,
                            None => inst,
                        };
                        *e = (now, done, Some(s));
                    }
                    t.rate = e.2;
                }
            }
            if t.eta_secs.is_none() {
                if let (Some(done), Some(total), Some(rate)) = (t.done_bytes, t.total_bytes, t.rate) {
                    if rate > 1.0 && total > done {
                        t.eta_secs = Some(((total - done) as f64 / rate).ceil() as i64);
                    }
                }
            }
            if t.progress.is_none() {
                if let (Some(done), Some(total)) = (t.done_bytes, t.total_bytes) {
                    if total > 0 {
                        t.progress = Some((done as f64 / total as f64).clamp(0.0, 1.0) as f32);
                    }
                }
            }
        }
        r.retain(|k, _| live.contains(k));
    });
}

/// CPU / RAM of each item's processes (and the tree of an agent) from the last sample.
fn fill_procs(tasks: &mut [Task]) {
    if !procs::fresh() {
        return;
    }
    for t in tasks.iter_mut() {
        if t.pids.is_empty() {
            continue;
        }
        let mut cpu = 0.0f32;
        let mut rss = 0u64;
        let mut any = false;
        for pid in &t.pids {
            if let Some(p) = procs::get(*pid) {
                any = true;
                cpu += p.cpu.unwrap_or(0.0);
                rss += p.rss;
            }
        }
        if t.kind == Kind::Agent {
            if let Some(root) = t.pids.first() {
                t.children = procs::descendants(*root).into_iter().map(|p| Child { pid: p.pid, ppid: p.ppid, name: p.comm, cmd: p.cmd, cpu: p.cpu, rss: p.rss }).collect();
                for c in &t.children {
                    cpu += c.cpu.unwrap_or(0.0);
                    rss += c.rss;
                }
            }
        }
        if any {
            t.cpu = Some(cpu);
            t.rss = Some(rss);
        }
    }
}

/// Every source's items now (UI thread), with speeds, times left and, while someone looks, CPU / RAM.
pub fn snapshot() -> Vec<Task> {
    let now = now_ms();
    let mut out = Vec::new();
    for s in sources::all() {
        s.list(&mut out);
    }
    fill_rates(&mut out, now);
    fill_procs(&mut out);
    CACHE.with(|c| *c.borrow_mut() = Some((now, out.clone())));
    out
}

/// The last snapshot when it is younger than `max_age_ms`, else a new one.
pub fn current(max_age_ms: i64) -> Vec<Task> {
    let now = now_ms();
    if let Some(v) = CACHE.with(|c| c.borrow().as_ref().filter(|(at, _)| now - at <= max_age_ms).map(|(_, v)| v.clone())) {
        return v;
    }
    snapshot()
}

/// The CPU / RAM numbers are wanted for a few seconds (the menu, the popover, a web page): starts the sampler.
pub fn watch() {
    procs::watch();
}

// ---------- actions ----------

pub fn cancel(id: &str) -> Result<(), String> {
    let (s, local) = source_of(id).ok_or("This item is gone.")?;
    s.cancel(&local)
}

pub fn retry(id: &str) -> Result<(), String> {
    let (s, local) = source_of(id).ok_or("This item is gone.")?;
    s.retry(&local)
}

/// The end of an item's log or output; for an item of the history whose source forgot it, what the history kept.
pub fn log(id: &str) -> Result<String, String> {
    if let Some((s, local)) = source_of(id) {
        if let Some(text) = s.log(&local) {
            return Ok(tail(&text, 64 * 1024));
        }
    }
    if let Some(h) = history::find(id) {
        return Ok(h.error.clone().map(|e| format!("{e}\n")).unwrap_or_else(|| "(no output was kept)".into()));
    }
    Err("This item has no log.".into())
}

pub fn open_target(id: &str) -> Option<OpenTarget> {
    current(2000).into_iter().find(|t| t.id == id).and_then(|t| t.open).or_else(|| history::find(id).and_then(|t| t.open))
}

/// "Clear finished": the history, and the finished items the registries keep.
pub fn clear_finished() {
    history::clear();
    for s in sources::all() {
        s.clear_finished();
    }
    CACHE.with(|c| *c.borrow_mut() = None);
}

/// The last `max` bytes of a text (cut at a line start when it can).
pub fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut cut = text.len() - max;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    let rest = &text[cut..];
    match rest.find('\n') {
        Some(i) if i < 400 => rest[i + 1..].to_string(),
        _ => rest.to_string(),
    }
}

// ---------- the indicator, totals, the JSON of the web ----------

/// What the top-bar indicator shows: the items running, and the failures newer than `seen` (ms) of the last hour.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub running: usize,
    pub failed: usize,
    pub jobs: usize,
}

pub fn summary(tasks: &[Task], seen: i64) -> Summary {
    let jobs = tasks.iter().filter(|t| t.kind == Kind::Job && t.state.active()).count();
    let failed = history::failed_since(seen.max(now_ms() - 3_600_000));
    Summary { running: jobs, failed, jobs }
}

/// The totals at the top of the menu: what runs, and the CPU / RAM of everything listed (each process once).
pub fn totals(tasks: &[Task]) -> Value {
    let mut seen = HashSet::new();
    let (mut cpu, mut rss) = (0.0f32, 0u64);
    let mut sampled = false;
    for t in tasks {
        for pid in &t.pids {
            if seen.insert(*pid) {
                if let Some(p) = procs::get(*pid) {
                    sampled = true;
                    cpu += p.cpu.unwrap_or(0.0);
                    rss += p.rss;
                }
            }
        }
        for c in &t.children {
            if seen.insert(c.pid) {
                sampled = true;
                cpu += c.cpu.unwrap_or(0.0);
                rss += c.rss;
            }
        }
    }
    let count = |k: Kind, active: bool| tasks.iter().filter(|t| t.kind == k && (!active || t.state.active())).count();
    json!({
        "jobs": count(Kind::Job, true),
        "services": count(Kind::Service, true),
        "servicesAll": count(Kind::Service, false),
        "agents": count(Kind::Agent, true),
        "scheduled": count(Kind::Scheduled, false),
        // (nothing to measure: 0, not "measuring" for ever)
        "cpu": if sampled || seen.is_empty() { Some(cpu) } else { None },
        "rss": if sampled || seen.is_empty() { Some(rss) } else { None },
        "processes": seen.len(),
    })
}

/// GET /api/tasks: the items now (the Long jobs section shows the active jobs; a finished one is in the history),
/// the history, the totals and the indicator.
pub fn state_json(seen: i64) -> Value {
    let tasks = current(900);
    let live: HashMap<String, &Task> = tasks.iter().map(|t| (t.id.clone(), t)).collect();
    let items: Vec<Value> = tasks.iter().filter(|t| t.kind != Kind::Job || t.state.active()).map(|t| t.to_json()).collect();
    let hist: Vec<Value> = history::list()
        .into_iter()
        .map(|h| {
            let mut v = h.to_json();
            // the source still has it: its actions (Retry of a failed transfer, its log)
            match live.get(&h.id).filter(|t| !t.state.active()) {
                Some(t) => {
                    v["canRetry"] = json!(t.can_retry);
                    v["hasLog"] = json!(t.has_log || h.error.is_some());
                }
                None => {
                    v["canRetry"] = json!(false);
                    v["hasLog"] = json!(h.error.is_some());
                }
            }
            v["canCancel"] = json!(false);
            v
        })
        .collect();
    let s = summary(&tasks, seen);
    json!({
        "at": now_ms(),
        "items": items,
        "history": hist,
        "totals": totals(&tasks),
        "indicator": { "running": s.running, "failed": s.failed },
        "notify": notify_enabled(),
    })
}

/// The light list of /ws/events (every page's indicator): the running jobs and the failures of the last hour.
pub fn events_json() -> Value {
    let tasks = current(900);
    let running: Vec<Value> = tasks
        .iter()
        .filter(|t| t.kind == Kind::Job && t.state.active())
        .take(8)
        .map(|t| json!({ "id": t.id, "title": t.title, "sourceLabel": t.source_label, "target": t.target, "state": t.state.key(), "progress": t.progress, "rate": t.rate, "rateUnit": t.rate_unit, "eta": t.eta_secs }))
        .collect();
    let failed: Vec<Value> = history::list()
        .into_iter()
        .filter(|h| h.state == State::Failed && h.finished_ms.unwrap_or(0) > now_ms() - 3_600_000)
        .take(5)
        .map(|h| json!({ "id": h.id, "title": h.title, "sourceLabel": h.source_label, "error": h.error, "finishedMs": h.finished_ms }))
        .collect();
    json!({ "running": tasks.iter().filter(|t| t.kind == Kind::Job && t.state.active()).count(), "jobs": running, "failed": failed })
}

// ---------- the tick: history and notifications ----------

/// Jobs shorter than this are not told when they end.
pub const NOTIFY_MIN_MS: i64 = 5000;

/// The setting "tasksNotify" (default on): a desktop notification and the phones' event when a long job ends.
pub fn notify_enabled() -> bool {
    crate::app::with(|a| a.store.setting("tasksNotify").and_then(|v| v.as_bool()).unwrap_or(true))
}

pub fn set_notify(on: bool) {
    crate::app::with(|a| a.store.set_setting("tasksNotify", &json!(on)));
}

/// Diffs the items with the last look: what ended goes to the history, and a long job that ended is told.
/// `desktop`: also show a desktop notification (not in the web version, which has no desktop).
pub fn tick(desktop: bool) {
    let tasks = current(900);
    let ended = history::observe(&tasks, now_ms());
    if ended.is_empty() {
        return;
    }
    let notify = notify_enabled();
    let now = now_ms();
    for t in ended {
        if t.kind != Kind::Job || !notify || t.duration_ms(now).unwrap_or(0) < NOTIFY_MIN_MS {
            continue;
        }
        let (title, body) = notice(&t);
        crate::server::notify::push("tasks", &title, &body, json!({ "id": t.id, "state": t.state.key(), "source": t.source }));
        if desktop {
            crate::tray::notify(&title, &body);
        }
    }
}

/// The words of the notification of an ended job.
pub fn notice(t: &Task) -> (String, String) {
    let what = if t.source_label.is_empty() { "Background task".to_string() } else { t.source_label.clone() };
    let title = match t.state {
        State::Failed => format!("{what} failed: {}", t.title),
        State::Cancelled => format!("{what} cancelled: {}", t.title),
        _ => format!("{what} finished: {}", t.title),
    };
    let body = match (&t.error, t.state) {
        (Some(e), State::Failed) => e.clone(),
        _ => {
            let mut parts = Vec::new();
            if !t.target.is_empty() {
                parts.push(t.target.clone());
            }
            if let Some(d) = t.duration_ms(now_ms()) {
                parts.push(format!("took {}", fmt_duration(d / 1000)));
            }
            parts.join(" · ")
        }
    };
    (title, body)
}

// ---------- words ----------

pub fn fmt_bytes(b: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}

pub fn fmt_rate(rate: f64, unit: &str) -> String {
    if unit == "B" {
        format!("{}/s", fmt_bytes(rate.max(0.0) as u64))
    } else if rate >= 1000.0 {
        format!("{:.1}k {unit}/s", rate / 1000.0)
    } else {
        format!("{rate:.0} {unit}/s")
    }
}

/// "45 s", "3 min", "1 h 05 min", "2 d 3 h".
pub fn fmt_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else if s < 86_400 {
        format!("{} h {:02} min", s / 3600, s / 60 % 60)
    } else {
        format!("{} d {} h", s / 86_400, s / 3600 % 24)
    }
}

/// "just now", "5 min ago", "3 h ago", "2 d ago".
pub fn ago(ms: i64, now: i64) -> String {
    let s = ((now - ms) / 1000).max(0);
    if s < 10 {
        "just now".into()
    } else if s < 60 {
        format!("{s} s ago")
    } else if s < 3600 {
        format!("{} min ago", s / 60)
    } else if s < 86_400 {
        format!("{} h ago", s / 3600)
    } else {
        format!("{} d ago", s / 86_400)
    }
}

/// "in 5 min", "in 3 h 10 min", "in 2 d".
pub fn until(ms: i64, now: i64) -> String {
    let s = ((ms - now) / 1000).max(0);
    if s < 60 {
        "in less than a minute".into()
    } else if s < 3600 {
        format!("in {} min", s / 60)
    } else if s < 86_400 {
        format!("in {} h {:02} min", s / 3600, s / 60 % 60)
    } else {
        format!("in {} d {} h", s / 86_400, s / 3600 % 24)
    }
}

/// A local clock time of a moment: "14:05" today, "Mon 14:05" within a week, else "2026-11-29 14:05".
pub fn clock(ms: i64, now: i64) -> String {
    let off = local_offset_secs();
    let local = ms / 1000 + off;
    let today = (now / 1000 + off).div_euclid(86_400);
    let day = local.div_euclid(86_400);
    let hm = format!("{:02}:{:02}", local.rem_euclid(86_400) / 3600, local.rem_euclid(3600) / 60);
    if day == today {
        hm
    } else if (day - today).abs() < 7 {
        let names = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        format!("{} {hm}", names[day.rem_euclid(7) as usize])
    } else {
        let (y, m, d) = civil(day);
        format!("{y:04}-{m:02}-{d:02} {hm}")
    }
}

fn local_offset_secs() -> i64 {
    let now = now_ms() / 1000;
    let t = now as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm.tm_gmtoff
}

/// Days since 1970 -> (year, month, day).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { era * 400 + yoe + 1 } else { era * 400 + yoe }, m, d)
}

/// An ISO time ("2026-11-29T10:20:30.123Z", or with an offset) in ms.
pub fn parse_iso(text: &str) -> Option<i64> {
    let t = text.trim();
    if t.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| t.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, s) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = if mo > 2 { mo - 3 } else { mo + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut ms = ((days * 24 + h) * 60 + mi) * 60_000 + s * 1000;
    let rest = &t[19..];
    let rest = if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 3 {
            ms += digits[..3].parse::<i64>().unwrap_or(0);
        }
        &frac[digits.len()..]
    } else {
        rest
    };
    if let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
        let hh = rest.get(1..3).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let mm = rest.get(4..6).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let off = (hh * 60 + mm) * 60_000;
        ms -= if sign == '+' { off } else { -off };
    }
    Some(ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(300 * 1024 * 1024), "300 MB");
        assert_eq!(fmt_duration(42), "42 s");
        assert_eq!(fmt_duration(3 * 3600 + 5 * 60), "3 h 05 min");
        assert_eq!(ago(1_000_000, 1_000_000 + 5 * 60_000), "5 min ago");
        assert_eq!(until(10 * 60_000, 0), "in 10 min");
        assert_eq!(fmt_rate(2048.0, "B"), "2.0 KB/s");
        assert_eq!(fmt_rate(2500.0, "rows"), "2.5k rows/s");
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso("1970-01-02T00:00:01Z"), Some(86_401_000));
        assert_eq!(parse_iso("2024-01-01T02:00:00+02:00"), parse_iso("2024-01-01T00:00:00Z"));
        assert_eq!(parse_iso("2024-01-01T00:00:00.250Z").unwrap() % 1000, 250);
        assert_eq!(civil(0), (1970, 1, 1));
    }

    #[test]
    fn task_json_round_trip() {
        let mut t = Task::new(Kind::Job, "pull", "x1", "Docker pull", "nginx:latest");
        t.state = State::Failed;
        t.error = Some("manifest unknown".into());
        t.started_ms = Some(1000);
        t.finished_ms = Some(9000);
        t.open = OpenTarget::new("docker", "", "docker", "Docker › Images");
        let back = Task::from_json(&t.to_json());
        assert_eq!(back.id, "pull:x1");
        assert_eq!(back.state, State::Failed);
        assert_eq!(back.duration_ms(0), Some(8000));
        assert_eq!(back.open, t.open);
        let (title, body) = notice(&back);
        assert_eq!(title, "Docker pull failed: nginx:latest");
        assert_eq!(body, "manifest unknown");
    }

    #[test]
    fn rates_and_eta() {
        let mut a = Task::new(Kind::Job, "t", "1", "", "a");
        a.done_bytes = Some(0);
        a.total_bytes = Some(10_000);
        fill_rates(std::slice::from_mut(&mut a), 1000);
        assert_eq!(a.progress, Some(0.0));
        let mut b = a.clone();
        b.done_bytes = Some(2000);
        b.progress = None;
        fill_rates(std::slice::from_mut(&mut b), 2000);
        assert_eq!(b.rate, Some(2000.0));
        assert_eq!(b.eta_secs, Some(4));
        assert_eq!(b.progress, Some(0.2));
    }

    #[test]
    fn tails() {
        let text = format!("{}\nlast line", "x".repeat(100));
        assert_eq!(tail(&text, 20), "last line");
        assert_eq!(tail("short", 20), "short");
    }
}
