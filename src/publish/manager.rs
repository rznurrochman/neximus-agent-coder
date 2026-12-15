//! The flows and their runs, on the UI thread (legacy PublishManager minus the engine): the "flows" collection of
//! the store, the runs in progress, the run history, the queue of automatic triggers, the Schedule tick and the
//! File change watcher.
use super::engine::{self, Live, RunEnv, WatchShared};
use super::flow::{self, truthy};
use super::nodes;
use crate::app;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Mgr {
    inited: bool,
    active: Vec<Arc<Live>>,
    queued: HashMap<String, Value>,
    history: HashMap<String, Vec<Value>>,
    last_minute: i64,
    watch: Arc<Mutex<WatchShared>>,
    listeners: Vec<fn()>,
    finished: Vec<fn(&Value)>,
}

thread_local! {
    static MGR: RefCell<Mgr> = RefCell::new(Mgr::default());
}

fn mgr<R>(f: impl FnOnce(&mut Mgr) -> R) -> R {
    MGR.with(|m| f(&mut m.borrow_mut()))
}

/// Starts the triggers (Schedule, File change) and the bookkeeping of runs. Called once.
pub fn init() {
    if mgr(|m| std::mem::replace(&mut m.inited, true)) {
        return;
    }
    let shared = mgr(|m| m.watch.clone());
    engine::start_watcher(shared);
    sync_watchers();
    mgr(|m| m.last_minute = flow::now_ms() / 60_000);
    crate::rt::every(0.5, || {
        tick();
        true
    });
}

/// Called after something changed (a run started, moved on or ended).
pub fn listen(f: fn()) {
    mgr(|m| m.listeners.push(f));
}

/// Called with each run that ended (from the UI thread), e.g. to let the agent of a flow fix it.
pub fn on_finished(f: fn(&Value)) {
    mgr(|m| m.finished.push(f));
}

fn changed() {
    let list = mgr(|m| m.listeners.clone());
    for f in list {
        f();
    }
}

// ---------- flows ----------

pub fn flows() -> Vec<Value> {
    app::with(|a| a.store.items("flows"))
}

pub fn get_flow(id: &str) -> Option<Value> {
    flows().into_iter().find(|f| f["id"].as_str() == Some(id))
}

pub fn servers() -> Vec<Value> {
    app::with(|a| a.store.items("servers"))
}

pub fn ssh_servers() -> Vec<Value> {
    servers().into_iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect()
}

fn put(flow: &Value) {
    let id = flow["id"].as_str().unwrap_or("").to_string();
    app::with(|a| a.store.put("flows", &id, flow));
}

/// Saves what the editor holds: normalized as legacy does it (unique names, valid wires).
pub fn update_flow(input: &Value) -> Option<Value> {
    let id = input["id"].as_str()?;
    let existing = get_flow(id)?;
    let saved = flow::normalize_flow(input, Some(&existing));
    put(&saved);
    sync_watchers();
    Some(saved)
}

pub fn create_flow(name: &str) -> Value {
    let f = flow::new_flow(name);
    put(&f);
    sync_watchers();
    f
}

pub fn duplicate_flow(id: &str) -> Option<Value> {
    let mut source = get_flow(id)?;
    let name: String = format!("{} (copy)", source["name"].as_str().unwrap_or("")).chars().take(60).collect();
    source["name"] = json!(name);
    source["active"] = json!(false);
    // a copy is not the agent's flow
    if let Some(o) = source.as_object_mut() {
        o.remove("agentId");
    }
    let f = flow::normalize_flow(&source, None);
    put(&f);
    sync_watchers();
    Some(f)
}

/// flows: parse_import()'s flows; a name that is taken gets "(imported)".
pub fn import_flows(list: &[Value]) -> Vec<Value> {
    let mut taken: HashSet<String> = flows().iter().filter_map(|f| f["name"].as_str().map(String::from)).collect();
    let created: Vec<Value> = list
        .iter()
        .map(|input| {
            let name = super::io::imported_name(input["name"].as_str().unwrap_or("Imported flow"), &taken);
            taken.insert(name.clone());
            let mut i = input.clone();
            i["name"] = json!(name);
            i["active"] = json!(false);
            let f = flow::normalize_flow(&i, None);
            put(&f);
            f
        })
        .collect();
    sync_watchers();
    created
}

pub fn delete_flow(id: &str) {
    if let Some(live) = live_of(id) {
        live.cancel.store(true, Ordering::SeqCst);
    }
    mgr(|m| {
        m.queued.remove(id);
        m.history.remove(id);
    });
    app::with(|a| a.store.delete("flows", id));
    engine::delete_runs(id);
    sync_watchers();
    changed();
}

/// Puts back a deleted flow with its run history (Undo).
pub fn restore_flow(flow: &Value, runs: &[Value]) {
    put(flow);
    engine::restore_runs(runs);
    sync_watchers();
    changed();
}

// ---------- runs ----------

pub fn live_of(flow_id: &str) -> Option<Arc<Live>> {
    mgr(|m| m.active.iter().find(|l| l.flow_id() == flow_id && !l.done.load(Ordering::SeqCst)).cloned())
}

pub fn running_count() -> usize {
    mgr(|m| m.active.len())
}

fn history(flow_id: &str) -> Vec<Value> {
    if let Some(h) = mgr(|m| m.history.get(flow_id).cloned()) {
        return h;
    }
    let h = engine::list_runs(flow_id, engine::KEEP_RUNS);
    mgr(|m| m.history.insert(flow_id.to_string(), h.clone()));
    h
}

/// The runs of a flow, the running one first, newest first.
pub fn runs(flow_id: &str) -> Vec<Value> {
    let mut list: Vec<Value> = mgr(|m| m.active.iter().filter(|l| l.flow_id() == flow_id).map(|l| l.snapshot()).collect());
    list.extend(history(flow_id));
    list
}

pub fn last_run(flow_id: &str) -> Option<Value> {
    history(flow_id).into_iter().next()
}

pub fn get_run(flow_id: &str, run_id: &str) -> Option<Value> {
    if let Some(l) = mgr(|m| m.active.iter().find(|l| l.id() == run_id).cloned()) {
        return Some(l.snapshot());
    }
    history(flow_id).into_iter().find(|r| r["id"].as_str() == Some(run_id))
}

pub fn clear_runs(flow_id: &str) {
    mgr(|m| m.history.insert(flow_id.to_string(), Vec::new()));
    engine::delete_runs(flow_id);
    changed();
}

/// trigger: {"type": "manual" | "schedule" | "watch", "nodeId"?, "files"?}. Ok(None): queued after the run in
/// progress (automatic triggers only).
pub fn start(flow_id: &str, trigger: Value) -> Result<Option<Arc<Live>>, String> {
    let flow = get_flow(flow_id).ok_or("Flow not found.")?;
    let empty = vec![];
    let nodes_list = flow["nodes"].as_array().unwrap_or(&empty);
    let start = match trigger["nodeId"].as_str() {
        Some(id) => nodes_list.iter().find(|n| n["id"].as_str() == Some(id)),
        None => nodes_list.iter().find(|n| n["type"] == "trigger.manual" && !truthy(&n["disabled"])),
    }
    .cloned()
    .ok_or("This flow has no Manual trigger. Add one to run it by hand.")?;
    if live_of(flow_id).is_some() {
        if trigger["type"] == "manual" {
            return Err(format!("{} is already running.", flow["name"].as_str().unwrap_or("")));
        }
        mgr(|m| m.queued.insert(flow_id.to_string(), trigger));
        return Ok(None);
    }
    let env = RunEnv { servers: servers(), default_shell: app::with(|a| a.setting_str("defaultShell", crate::agents::DEFAULT_SHELL)), dry: false };
    let live = engine::spawn_run(&flow, &trigger, &start, env);
    mgr(|m| m.active.push(live.clone()));
    changed();
    Ok(Some(live))
}

fn auto_start(flow_id: &str, trigger: Value) {
    let Some(flow) = get_flow(flow_id) else { return };
    if !truthy(&flow["active"]) {
        return;
    }
    if let Err(e) = start(flow_id, trigger) {
        eprintln!("[publish] {}: {e}", flow["name"].as_str().unwrap_or(""));
    }
}

pub fn cancel(flow_id: &str) {
    if let Some(l) = live_of(flow_id) {
        l.cancel.store(true, Ordering::SeqCst);
        changed();
    }
}

/// Twice a second: runs that ended go to the history (and a queued trigger starts), the Schedule triggers fire on
/// a new minute, the File change triggers that the watcher saw fire.
fn tick() {
    let finished: Vec<Arc<Live>> = mgr(|m| {
        let (done, running): (Vec<_>, Vec<_>) = m.active.drain(..).partition(|l| l.done.load(Ordering::SeqCst));
        m.active = running;
        done
    });
    let mut any = !finished.is_empty() || running_count() > 0;
    for l in finished {
        let run = l.snapshot();
        let fid = run["flowId"].as_str().unwrap_or("").to_string();
        if get_flow(&fid).is_some() {
            let mut h = history(&fid);
            h.insert(0, run);
            h.truncate(engine::KEEP_RUNS);
            mgr(|m| m.history.insert(fid.clone(), h));
        }
        if let Some(q) = mgr(|m| m.queued.remove(&fid)) {
            auto_start(&fid, q);
        }
        let hooks = mgr(|m| m.finished.clone());
        for f in hooks {
            f(&l.snapshot());
        }
    }
    // schedules: once per minute
    let minute = flow::now_ms() / 60_000;
    if mgr(|m| std::mem::replace(&mut m.last_minute, minute)) != minute {
        let now = flow::local(minute * 60);
        let default = nodes::node_type("trigger.schedule").map(|t| t.fields[0].default_text()).unwrap_or_default();
        for f in flows() {
            if !truthy(&f["active"]) {
                continue;
            }
            for n in f["nodes"].as_array().cloned().unwrap_or_default() {
                if n["type"] != "trigger.schedule" || truthy(&n["disabled"]) {
                    continue;
                }
                let expr = n["config"]["cron"].as_str().filter(|s| !s.trim().is_empty()).map(String::from).unwrap_or_else(|| default.clone());
                if flow::parse_cron(&expr).map(|c| c.matches(&now)).unwrap_or(false) {
                    auto_start(f["id"].as_str().unwrap_or(""), json!({"type": "schedule", "nodeId": n["id"]}));
                    any = true;
                }
            }
        }
    }
    let fired = mgr(|m| std::mem::take(&mut m.watch.lock().unwrap().fired));
    for (fid, nid, files) in fired {
        auto_start(&fid, json!({"type": "watch", "nodeId": nid, "files": files}));
        any = true;
    }
    if any {
        changed();
    }
}

pub fn sync_watchers() {
    let specs = engine::watch_specs(&flows());
    mgr(|m| {
        let mut w = m.watch.lock().unwrap();
        let keys: HashSet<String> = specs.iter().map(|s| s.key.clone()).collect();
        w.errors.retain(|k, _| keys.contains(k));
        w.specs = specs;
    });
}

/// The first File change error of a flow (a folder that does not exist...).
pub fn watch_error(flow_id: &str) -> Option<String> {
    let prefix = format!("{flow_id}:");
    mgr(|m| m.watch.lock().unwrap().errors.iter().find(|(k, _)| k.starts_with(&prefix)).map(|(_, v)| v.clone()))
}

/// The triggers of a flow (for its card).
pub fn triggers(flow: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in flow["nodes"].as_array().cloned().unwrap_or_default() {
        let t = n["type"].as_str().unwrap_or("").to_string();
        if nodes::node_type(&t).is_some_and(|x| x.is_trigger()) && !truthy(&n["disabled"]) && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}
