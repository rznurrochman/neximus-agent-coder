//! The Monitor menu's machinery (MonitorManager of legacy/server/monitor.js): how often each machine is looked at,
//! the process list and Docker stats of the machine whose detail is open, history in monitor.db for monitored
//! machines, and alert rules checked on every sample.
//!
//! How often a machine is looked at:
//!   - 1.5 s while its detail view is open (plus the process list every 2.5 s, docker every 5 s);
//!   - 3 s for monitored machines while the overview is open;
//!   - 10 s in the background for monitored machines (monitoring on: history and alerts);
//!   - never for the others.
use super::collect::{self, Container, Keep, Probe, Process, RuleState, Sample};
use super::host::{self, Target};
use super::mondb;
use crate::app;
use crate::rt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::time::Duration;

const LIVE_EVERY: i64 = 1500;
const OVERVIEW_EVERY: i64 = 3000;
const BACKGROUND_EVERY: i64 = 10_000;
const PROC_EVERY: i64 = 2500;
const DOCKER_EVERY: i64 = 5000;
pub const LIVE_LEASE: i64 = 8000;
const OVERVIEW_LEASE: i64 = 15_000;
const RETRY_AFTER: i64 = 30_000;
const STORE_EVERY: i64 = 10_000;
const SPARK_POINTS: usize = 40;
pub const SIGNALS: &[&str] = &["TERM", "KILL", "HUP", "INT", "STOP", "CONT", "USR1", "USR2"];

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: String,
    pub host: String,
    pub metric: String,
    pub threshold: f64,
    pub for_minutes: f64,
    pub enabled: bool,
}

impl Rule {
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "host": self.host, "metric": self.metric, "threshold": self.threshold, "forMinutes": self.for_minutes, "enabled": self.enabled})
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub targets: Vec<String>,
    pub retention_days: i64,
    pub alerts: Vec<Rule>,
}

fn default_rules() -> Vec<Rule> {
    let r = |id: &str, metric: &str, threshold: f64, for_minutes: f64| Rule { id: id.into(), host: "*".into(), metric: metric.into(), threshold, for_minutes, enabled: true };
    vec![r("default-cpu", "cpu", 90.0, 5.0), r("default-mem", "mem", 90.0, 5.0), r("default-disk", "disk", 90.0, 0.0), r("default-offline", "offline", 0.0, 2.0)]
}

/// One rule from the page or the settings, checked (normalizeRule).
pub fn normalize_rule(v: &Value) -> Result<Rule, String> {
    let metric = v["metric"].as_str().unwrap_or("").to_string();
    if !collect::ALERT_METRICS.iter().any(|m| m.0 == metric) {
        return Err(format!("Unknown metric: {}", if metric.is_empty() { "(none)" } else { &metric }));
    }
    let threshold = v["threshold"].as_f64().or_else(|| v["threshold"].as_str().and_then(|s| s.parse().ok()));
    if metric != "offline" && threshold.is_none_or(|t| !t.is_finite()) {
        return Err(format!("{}: the limit must be a number.", collect::metric(&metric).0));
    }
    let for_minutes = v["forMinutes"].as_f64().or_else(|| v["forMinutes"].as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0).clamp(0.0, 1440.0);
    let id = v["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 64 && i.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).map(String::from).unwrap_or_else(crate::agents::uuid);
    let host = v["host"].as_str().filter(|h| !h.is_empty()).map(|h| h.chars().take(64).collect()).unwrap_or_else(|| "*".to_string());
    Ok(Rule { id, host, threshold: if metric == "offline" { 0.0 } else { threshold.unwrap_or(0.0) }, metric, for_minutes, enabled: v["enabled"].as_bool() != Some(false) })
}

/// The configuration of the settings ("monitor": targets, retentionDays, alerts), as the legacy app saves it.
pub fn config() -> Config {
    let saved = app::with(|a| a.store.setting("monitor")).unwrap_or(Value::Null);
    let targets = saved["targets"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
    let days = saved["retentionDays"].as_f64().filter(|d| (1.0..=90.0).contains(d)).map(|d| d as i64).unwrap_or(7);
    let alerts = match saved["alerts"].as_array() {
        Some(a) => a.iter().filter_map(|r| normalize_rule(r).ok()).collect(),
        None => default_rules(),
    };
    Config { targets, retention_days: days, alerts }
}

pub fn save_config(c: &Config) {
    let v = json!({"targets": c.targets, "retentionDays": c.retention_days, "alerts": c.alerts.iter().map(Rule::to_json).collect::<Vec<_>>()});
    app::with(|a| a.store.set_setting("monitor", &v));
    MON.get_or_init(Default::default).lock().config = Some(c.clone());
}

/// Rules that are gone or changed start over.
pub fn rules_changed() {
    mon().alert_state.clear();
}

pub fn set_monitored(id: &str, on: bool) {
    let mut c = config();
    if c.targets.iter().any(|t| t == id) == on {
        return;
    }
    c.targets.retain(|t| t != id);
    if on {
        c.targets.push(id.to_string());
    }
    save_config(&c);
}

// ---------- the state of each machine ----------

#[derive(Debug, Clone, Default)]
pub struct MonInfo {
    pub probe: Probe,
    pub distro: String,
    pub hostname: String,
}

#[derive(Debug, Clone, Default)]
pub struct Spark {
    pub cpu: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Procs {
    pub at: i64,
    pub first: bool,
    pub list: Vec<Process>,
}

#[derive(Debug, Clone, Default)]
pub struct Docker {
    pub containers: Vec<Container>,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct HostMon {
    pub info: Option<MonInfo>,
    keep: Option<Keep>,
    pub sample: Option<Sample>,
    pub spark: VecDeque<Spark>,
    proc_keep: Option<(i64, HashMap<i64, f64>)>,
    pub procs: Option<Procs>,
    pub docker: Option<Docker>,
    pub error: Option<String>,
    pub host_key: bool,
    failing_since: Option<i64>,
    next_try: i64,
    busy: [bool; 3],
    last: [i64; 3],
    pub live_until: i64,
    last_stored: i64,
}

#[derive(Default)]
struct Mon {
    hosts: HashMap<String, HostMon>,
    overview_until: i64,
    /// `rule|host` -> (state, value)
    alert_state: HashMap<String, (RuleState, Option<f64>)>,
    events: Vec<Value>,
    config: Option<Config>,
    names: HashMap<String, String>,
    loaded: bool,
    /// the events of earlier runs are in `events`
    history_read: bool,
}

static MON: OnceLock<Mutex<Mon>> = OnceLock::new();

fn mon() -> parking_lot::MutexGuard<'static, Mon> {
    MON.get_or_init(Default::default).lock()
}

/// A copy of what is known about a machine.
pub fn host_state(id: &str) -> Option<HostMon> {
    mon().hosts.get(id).cloned()
}

/// A firing alert: (rule id, host, metric, value, since).
pub fn firing() -> Vec<(String, String, String, Option<f64>, i64)> {
    let m = mon();
    let rules = m.config.as_ref().map(|c| c.alerts.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for (key, (st, value)) in &m.alert_state {
        if !st.firing {
            continue;
        }
        let (rule, host) = key.split_once('|').unwrap_or((key, ""));
        if let Some(r) = rules.iter().find(|r| r.id == rule) {
            out.push((r.id.clone(), host.to_string(), r.metric.clone(), *value, st.since.unwrap_or(0)));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
    out
}

pub fn events() -> Vec<Value> {
    mon().events.clone()
}

#[allow(dead_code)]
pub fn clear_events() {
    mon().events.clear();
    std::thread::spawn(|| {
        let _ = mondb::with(mondb::clear_events);
    });
}

/// Takes the recent alerts off the screen (for an Undo): they stay in monitor.db until `forget_events`.
pub fn take_events() -> Vec<Value> {
    std::mem::take(&mut mon().events)
}

/// Puts back what `take_events` took (after the alerts that came meanwhile).
pub fn restore_events(back: Vec<Value>) {
    let mut m = mon();
    m.events.extend(back);
    m.events.truncate(50);
}

/// The alerts taken off leave monitor.db too: every one up to the newest of them (not those that came after).
pub fn forget_events(taken: &[Value]) {
    let Some(upto) = taken.iter().filter_map(|e| e["id"].as_i64()).max() else { return };
    std::thread::spawn(move || {
        let _ = mondb::with(|db| mondb::clear_events_upto(db, upto));
    });
}

/// Keeps a machine "live" (looked at every 1.5 s) for a few seconds: the detail view calls it on each poll.
pub fn keep_live(id: &str) {
    let now = super::now_ms();
    let mut m = mon();
    let h = m.hosts.entry(id.to_string()).or_default();
    if h.live_until < now {
        // someone is looking: try again now
        h.next_try = 0;
    }
    h.live_until = now + LIVE_LEASE;
}

pub fn overview_ping() {
    mon().overview_until = super::now_ms() + OVERVIEW_LEASE;
}

/// After a login the user helped with (a trusted host key): look again now.
pub fn retry_now(id: &str) {
    if let Some(h) = mon().hosts.get_mut(id) {
        h.next_try = 0;
        h.last[0] = 0;
    }
}

/// After a signal or a renice: show the change at once.
pub fn procs_now(id: &str) {
    if let Some(h) = mon().hosts.get_mut(id) {
        h.last[1] = 0;
    }
}

/// The alert events of earlier runs, and the alerts that were firing when the app stopped (so they are not
/// announced again).
fn load() {
    if mon().loaded {
        return;
    }
    mon().loaded = true;
    std::thread::spawn(|| {
        let evs = mondb::with(|db| mondb::events(db, 500)).unwrap_or_default();
        let mut latest: HashMap<String, Value> = HashMap::new();
        for e in evs.iter().rev() {
            latest.insert(format!("{}|{}", e["ruleId"].as_str().unwrap_or(""), e["host"].as_str().unwrap_or("")), e.clone());
        }
        let mut m = mon();
        for (k, e) in latest {
            if e["kind"].as_str() == Some("fire") {
                m.alert_state.insert(k, (RuleState { since: e["at"].as_i64(), firing: true }, e["value"].as_f64()));
            }
        }
        m.events = evs.into_iter().take(50).collect();
        m.history_read = true;
    });
}

thread_local! {
    static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SEEN: std::cell::Cell<i64> = const { std::cell::Cell::new(-1) };
}

/// Starts the scheduler (once): a tick every 0.5 s on the UI thread, compaction every 5 minutes.
pub fn start() {
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    load();
    let mut n = 0u64;
    rt::every(0.5, move || {
        n += 1;
        if n % 4 == 1 {
            let c = config();
            mon().config = Some(c);
        }
        if n % 20 == 0 {
            host::sweep();
        }
        if n % 600 == 2 {
            let days = mon().config.as_ref().map(|c| c.retention_days).unwrap_or(7);
            std::thread::spawn(move || {
                if let Err(e) = mondb::with(|db| mondb::compact(db, days, super::now_ms())) {
                    eprintln!("Monitor: compacting history failed: {e}");
                }
            });
        }
        tick();
        announce();
        true
    });
}

/// Toasts and desktop notifications for alert events that are new since the last look.
fn announce() {
    let (evs, read) = {
        let m = mon();
        (m.events.clone(), m.history_read)
    };
    let newest = evs.first().and_then(|e| e["id"].as_i64()).unwrap_or(0);
    let seen = SEEN.with(|s| s.get());
    if seen < 0 {
        // what happened before the app opened is in the list, not announced again
        if read {
            SEEN.with(|s| s.set(newest));
        }
        return;
    }
    if newest <= seen {
        return;
    }
    SEEN.with(|s| s.set(newest));
    for e in evs.iter().filter(|e| e["id"].as_i64().unwrap_or(0) > seen).rev() {
        let msg = e["message"].as_str().unwrap_or("");
        let fire = e["kind"].as_str() == Some("fire");
        if fire {
            crate::views::toast_error(msg);
        } else {
            crate::views::toast(msg);
        }
        crate::server::notify::push(
            "monitor",
            if fire { "Neximus alert" } else { "Neximus: resolved" },
            msg,
            json!({ "ruleId": e["ruleId"], "host": e["host"], "state": if fire { "firing" } else { "resolved" } }),
        );
        if app::with(|a| a.store.setting("nativeMonitorNotify")).and_then(|v| v.as_bool()).unwrap_or(false) {
            let title = if fire { "Neximus alert" } else { "Neximus: resolved" };
            unsafe { raven::Rnotification_show(raven::cstr(title).as_ptr(), raven::cstr(msg).as_ptr(), raven::R_NOTIFICATION_NORMAL) };
        }
    }
}

fn tick() {
    let now = super::now_ms();
    // the saved servers, read every two seconds: this runs twice a second for as long as the app is open, and each
    // read is a query of the database and a parse of every saved server
    thread_local! {
        static MACHINES: std::cell::RefCell<(i64, Vec<super::bar::Machine>)> = const { std::cell::RefCell::new((0, Vec::new())) };
    }
    let machines = MACHINES.with(|c| {
        let mut c = c.borrow_mut();
        if c.1.is_empty() || now - c.0 >= 2000 {
            *c = (now, super::bar::machines());
        }
        c.1.clone()
    });
    let cfg = mon().config.clone().unwrap_or_else(config);
    let mut jobs: Vec<(String, usize)> = Vec::new();
    {
        let mut m = mon();
        m.names = machines.iter().map(|x| (x.id.clone(), x.name.clone())).collect();
        let overview = m.overview_until > now;
        for mach in &machines {
            let targeted = cfg.targets.contains(&mach.id);
            if !m.hosts.contains_key(&mach.id) && !targeted {
                continue;
            }
            let h = m.hosts.entry(mach.id.clone()).or_default();
            let live = h.live_until > now;
            let every = if live { LIVE_EVERY } else if targeted { if overview { OVERVIEW_EVERY } else { BACKGROUND_EVERY } } else { continue };
            if now < h.next_try {
                continue;
            }
            if !h.busy[0] && now - h.last[0] >= every {
                h.busy[0] = true;
                h.last[0] = now;
                jobs.push((mach.id.clone(), 0));
            }
            if live && h.info.is_some() && !h.busy[1] && now - h.last[1] >= PROC_EVERY {
                h.busy[1] = true;
                h.last[1] = now;
                jobs.push((mach.id.clone(), 1));
            }
            if live && h.info.as_ref().is_some_and(|i| i.probe.docker) && !h.busy[2] && now - h.last[2] >= DOCKER_EVERY {
                h.busy[2] = true;
                h.last[2] = now;
                jobs.push((mach.id.clone(), 2));
            }
        }
        // machines that are gone
        let known: std::collections::HashSet<&String> = machines.iter().map(|x| &x.id).collect();
        m.hosts.retain(|k, _| known.contains(k));
    }
    for (id, kind) in jobs {
        // connecting needs the saved server (UI thread); only when it is not connected yet
        let target = if kind == 0 && !host::status(&id).connected { super::bar::target_of(&id) } else { None };
        let cfg = cfg.clone();
        std::thread::spawn(move || match kind {
            0 => fast(&id, target, &cfg),
            1 => procs(&id),
            _ => docker(&id),
        });
    }
}

fn name_of(id: &str) -> String {
    mon().names.get(id).cloned().unwrap_or_else(|| id.to_string())
}

fn ready(id: &str, target: Option<Target>) -> host::Result<std::sync::Arc<host::Host>> {
    let h = match host::get(id) {
        Some(h) => h,
        None => {
            let t = target.or_else(|| (id == host::LOCAL).then_some(Target::Local)).ok_or_else(|| host::Error::Msg("Server not found.".into()))?;
            host::connect(id, t, None)?.0
        }
    };
    let has_info = mon().hosts.get(id).is_some_and(|x| x.info.is_some());
    if !has_info {
        let res = h.sh(collect::PROBE_SCRIPT, false, None, Duration::from_secs(20))?;
        let info = MonInfo { probe: collect::parse_probe(&res.stdout), distro: h.info.distro.clone(), hostname: h.info.hostname.clone() };
        mon().hosts.entry(id.to_string()).or_default().info = Some(info);
    }
    Ok(h)
}

fn fast(id: &str, target: Option<Target>, cfg: &Config) {
    let result = (|| -> host::Result<()> {
        let h = ready(id, target)?;
        let gpu = mon().hosts.get(id).and_then(|x| x.info.as_ref()).is_some_and(|i| i.probe.gpu);
        // this machine: read here, without starting a process (see collect::local_fast)
        let text = if h.is_local() { collect::local_fast(gpu) } else { h.sh(&collect::fast_script(gpu), false, None, Duration::from_secs(15))?.stdout };
        let now = super::now_ms();
        let sections = collect::split_sections(&text);
        let mut m = mon();
        let hm = m.hosts.entry(id.to_string()).or_default();
        let (mut sample, keep) = collect::build_sample(&sections, hm.keep.as_ref(), now);
        // a reconnect or a reboot: counters went back, so this look has no rates
        if hm.keep.as_ref().is_some_and(|k| now - k.at > 5 * 60_000) {
            sample.first = true;
        }
        hm.keep = Some(keep);
        hm.error = None;
        hm.host_key = false;
        hm.failing_since = None;
        hm.next_try = 0;
        hm.busy[0] = false;
        let first = sample.first;
        hm.sample = Some(sample.clone());
        drop(m);
        if !first {
            record(id, &sample, cfg);
        }
        Ok(())
    })();
    if let Err(e) = result {
        failed(id, &e, cfg);
    }
}

fn failed(id: &str, err: &host::Error, cfg: &Config) {
    let now = super::now_ms();
    let connected = host::status(id).connected;
    {
        let mut m = mon();
        let h = m.hosts.entry(id.to_string()).or_default();
        h.busy[0] = false;
        h.error = Some(err.to_string());
        h.host_key = matches!(err, host::Error::HostKey(_));
        h.failing_since.get_or_insert(now);
        if !connected {
            h.info = None;
        }
        h.keep = None;
        let login = err.to_string().starts_with("Login failed");
        // an unknown host key or a refused login does not fix itself: wait until someone looks
        h.next_try = now + if h.host_key || login { 10 * 60_000 } else { RETRY_AFTER };
    }
    if cfg.targets.iter().any(|t| t == id) {
        check_alerts(id, None, true, cfg);
    }
}

fn record(id: &str, sample: &Sample, cfg: &Config) {
    let row = collect::history_row(sample);
    let store = {
        let mut m = mon();
        let h = m.hosts.entry(id.to_string()).or_default();
        h.spark.push_back(Spark { cpu: sample.cpu_total });
        while h.spark.len() > SPARK_POINTS {
            h.spark.pop_front();
        }
        if !cfg.targets.iter().any(|t| t == id) {
            return;
        }
        if row.at - h.last_stored >= STORE_EVERY - 500 {
            h.last_stored = row.at;
            true
        } else {
            false
        }
    };
    if store {
        if let Err(e) = mondb::with(|db| mondb::add(db, id, &row)) {
            eprintln!("Monitor: could not save a sample of {}: {e}", name_of(id));
        }
    }
    check_alerts(id, Some(&row), false, cfg);
}

fn alert_message(rule: &Rule, name: &str, value: Option<f64>, change: &str, error: Option<&str>) -> String {
    let (label, unit) = collect::metric(&rule.metric);
    let mins = if rule.for_minutes > 0.0 { format!(" for {} min", rule.for_minutes) } else { String::new() };
    if rule.metric == "offline" {
        return if change == "fire" { format!("{name} is unreachable{mins}{}", error.map(|e| format!(": {e}")).unwrap_or_default()) } else { format!("{name} is reachable again") };
    }
    let v = value.map(|v| format!("{}{unit}", (v * 10.0).round() / 10.0)).unwrap_or_else(|| "?".into());
    if change == "fire" {
        format!("{name}: {label} {v}, above {}{unit}{mins}", rule.threshold)
    } else {
        format!("{name}: {label} back to {v} (limit {}{unit})", rule.threshold)
    }
}

fn check_alerts(id: &str, row: Option<&collect::Row>, offline: bool, cfg: &Config) {
    let now = super::now_ms();
    let name = name_of(id);
    for rule in &cfg.alerts {
        if !rule.enabled || (rule.host != "*" && rule.host != id) {
            continue;
        }
        // no numbers while it is down
        if rule.metric != "offline" && offline {
            continue;
        }
        let key = format!("{}|{id}", rule.id);
        let value = if rule.metric == "offline" { None } else { row.and_then(|r| r.get(&rule.metric)) };
        let prev = mon().alert_state.get(&key).map(|s| s.0);
        let (state, change) = collect::check_rule(&rule.metric, rule.threshold, rule.for_minutes, value, offline, prev, now);
        mon().alert_state.insert(key, (state, value));
        let Some(change) = change else { continue };
        let error = mon().hosts.get(id).and_then(|h| h.error.clone());
        let mut event = json!({
            "at": now, "kind": change, "host": id, "hostName": name, "ruleId": rule.id, "metric": rule.metric,
            "threshold": rule.threshold, "forMinutes": rule.for_minutes, "value": value,
            "message": alert_message(rule, &name, value, change, error.as_deref()),
        });
        let eid = mondb::with(|db| mondb::add_event(db, &event)).unwrap_or(now);
        event["id"] = json!(eid);
        eprintln!("Monitor alert: {}", event["message"].as_str().unwrap_or(""));
        let mut m = mon();
        m.events.insert(0, event);
        m.events.truncate(50);
    }
}

fn procs(id: &str) {
    let r = (|| -> host::Result<()> {
        let h = host::require(id)?;
        let text = if h.is_local() { collect::local_procs() } else { h.sh(collect::PROC_SCRIPT, false, None, Duration::from_secs(15))?.stdout };
        let now = super::now_ms();
        let sec = collect::split_sections(&text);
        let stats = collect::parse_proc_stat(sec.get("PSTAT").map(String::as_str).unwrap_or(""));
        let ps = collect::parse_ps(sec.get("PS").map(String::as_str).unwrap_or(""));
        let mut m = mon();
        let hm = m.hosts.entry(id.to_string()).or_default();
        let dt = hm.proc_keep.as_ref().map(|k| (now - k.0) as f64 / 1000.0).unwrap_or(0.0);
        let (clk, page) = hm.info.as_ref().map(|i| (i.probe.clk_tck, i.probe.page_size)).unwrap_or((100.0, 4096.0));
        let total = hm.sample.as_ref().map(|s| s.mem.total).unwrap_or(0.0);
        let list = collect::process_list(hm.proc_keep.as_ref().map(|k| &k.1), &stats, &ps, dt, clk, page, total);
        hm.proc_keep = Some((now, collect::ticks_of(&stats)));
        hm.procs = Some(Procs { at: now, first: dt == 0.0, list });
        Ok(())
    })();
    let _ = r; // the next fast look reports what is wrong
    if let Some(h) = mon().hosts.get_mut(id) {
        h.busy[1] = false;
    }
}

fn docker(id: &str) {
    let r = (|| -> host::Result<Docker> {
        let h = host::require(id)?;
        let res = h.sh(collect::DOCKER_SCRIPT, false, None, Duration::from_secs(20))?;
        let (mut cs, mut err) = collect::parse_docker_stats(&res.stdout);
        // not in the docker group: through sudo when its password is known (never asked for just to look)
        if cs.is_empty() && err.to_lowercase().contains("permission denied") {
            if h.info.root || h.sudo_typed() {
                if let Ok(res2) = h.sh(collect::DOCKER_SCRIPT, true, None, Duration::from_secs(20)) {
                    let (c2, e2) = collect::parse_docker_stats(&res2.stdout);
                    cs = c2;
                    err = e2;
                }
            } else {
                err = format!("{err} ({} is not in the docker group: type the sudo password to read it as root)", h.info.user);
            }
        }
        Ok(Docker { containers: cs, error: err })
    })();
    let d = r.unwrap_or_else(|e| Docker { containers: Vec::new(), error: e.to_string() });
    let mut m = mon();
    let h = m.hosts.entry(id.to_string()).or_default();
    h.docker = Some(d);
    h.busy[2] = false;
}

/// Looks at a machine now, on this thread (the headless test mode).
pub fn look_now(id: &str) {
    let target = super::bar::target_of(id);
    let cfg = mon().config.clone().unwrap_or_else(config);
    fast(id, target, &cfg);
    procs(id);
    if mon().hosts.get(id).and_then(|h| h.info.as_ref()).is_some_and(|i| i.probe.docker) {
        docker(id);
    }
}

/// History of one machine for a range ("1h", "6h", "24h", "7d"): (bucket ms, rows). Blocks: off the UI thread.
pub fn history(id: &str, range: &str) -> Result<(i64, Vec<collect::Row>), String> {
    let span = match range {
        "6h" => 6 * 3_600_000,
        "24h" => 24 * 3_600_000,
        "7d" => 7 * 24 * 3_600_000,
        _ => 3_600_000,
    };
    let now = super::now_ms();
    mondb::with(|db| mondb::history(db, id, now - span, 360, now))
}

/// The command of a signal or a renice, checked.
pub fn signal_command(pid: i64, signal: &str) -> Result<String, String> {
    let sig = signal.to_uppercase();
    let sig = sig.trim_start_matches("SIG");
    if !SIGNALS.contains(&sig) {
        return Err(format!("Unknown signal: {signal}"));
    }
    if !(1..=4_194_304).contains(&pid) {
        return Err("Not a process id.".into());
    }
    Ok(format!("kill -{sig} {pid}"))
}

/// `signal_command` for a process of a list read a while ago (a bulk action): the signal goes only to the process
/// that still has that pid and the command name `comm` (a pid may have been given to another program meanwhile).
pub fn signal_checked_command(pid: i64, signal: &str, comm: &str) -> Result<String, String> {
    let kill = signal_command(pid, signal)?;
    if comm.is_empty() {
        return Ok(kill);
    }
    Ok(format!("[ \"$(cat /proc/{pid}/comm 2>/dev/null)\" = {} ] || {{ echo 'gone, or another program has its pid now' >&2; exit 3; }}\n{kill}", super::shq(comm)))
}

pub fn renice_command(pid: i64, nice: i64) -> Result<String, String> {
    if !(-20..=19).contains(&nice) {
        return Err("Nice must be a whole number from -20 to 19.".into());
    }
    if !(1..=4_194_304).contains(&pid) {
        return Err("Not a process id.".into());
    }
    Ok(format!("renice -n {nice} -p {pid}"))
}

/// As the login user first; when that is not allowed (another user's process, a lower nice), through sudo.
pub fn as_owner_or_root(h: &host::Host, command: &str) -> host::Result<bool> {
    let res = h.sh(command, false, None, Duration::from_secs(15))?;
    if res.code == 0 {
        return Ok(false);
    }
    let why = if res.stderr.trim().is_empty() { res.stdout.trim().to_string() } else { res.stderr.trim().to_string() };
    let low = why.to_lowercase();
    if !(low.contains("not permitted") || low.contains("permission denied")) {
        return Err(host::Error::Msg(if why.is_empty() { format!("Failed (exit code {}).", res.code) } else { why }));
    }
    let again = h.sh(command, true, None, Duration::from_secs(15))?;
    if again.code != 0 {
        let w = if again.stderr.trim().is_empty() { again.stdout.trim().to_string() } else { again.stderr.trim().to_string() };
        return Err(host::Error::Msg(if w.is_empty() { format!("Failed (exit code {}).", again.code) } else { w }));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rules_and_commands() {
        let r = super::normalize_rule(&serde_json::json!({"metric": "cpu", "threshold": 80, "forMinutes": 3})).unwrap();
        assert_eq!(r.host, "*");
        assert!(r.enabled);
        assert!(super::normalize_rule(&serde_json::json!({"metric": "x"})).is_err());
        assert!(super::normalize_rule(&serde_json::json!({"metric": "mem"})).is_err());
        let off = super::normalize_rule(&serde_json::json!({"metric": "offline", "forMinutes": 2})).unwrap();
        assert_eq!(off.threshold, 0.0);
        assert_eq!(super::signal_command(42, "sigterm").unwrap(), "kill -TERM 42");
        assert!(super::signal_command(0, "TERM").is_err());
        assert!(super::renice_command(42, 25).is_err());
        let c = super::signal_checked_command(42, "KILL", "sleep").unwrap();
        assert!(c.starts_with("[ \"$(cat /proc/42/comm 2>/dev/null)\" = 'sleep' ]") && c.ends_with("\nkill -KILL 42"), "{c}");
        assert!(super::signal_checked_command(42, "BOOM", "sleep").is_err());
        // a name with quotes stays one word
        assert!(super::signal_checked_command(7, "TERM", "a'b").unwrap().contains(&super::super::shq("a'b")));
    }
}
