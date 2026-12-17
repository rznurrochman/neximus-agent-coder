//! The adapters, one per registry. Each reads the registry's own pub functions and turns its items into Tasks.
//! Registries without one got the smallest additive accessor (listed in docs/background-tasks/BRIEF.md).
pub mod agents;
pub mod cleaner;
pub mod jobs;
pub mod scheduled;
pub mod services;
pub mod sqlsync;

use super::Source;
use std::cell::RefCell;
use std::collections::HashMap;

/// Every source, in the order of the menu.
pub fn all() -> &'static [&'static dyn Source] {
    &[
        &jobs::Pulls,
        &jobs::Transfers,
        &jobs::VmDownloads,
        &jobs::Avd,
        &jobs::DepsDesktop,
        &jobs::DepsWeb,
        &jobs::SqlDump,
        &jobs::Proxy,
        &jobs::FlowRuns,
        &super::adhoc::Adhoc,
        &services::Services,
        &services::Helpers,
        &agents::Agents,
        &scheduled::Flows,
        &scheduled::SqlTasks,
        &sqlsync::SqlSync,
        &cleaner::Cleaner,
    ]
}

thread_local! {
    static SERVERS: RefCell<(i64, HashMap<String, String>)> = RefCell::new((0, HashMap::new()));
    /// id -> (first seen running, first seen ended): the times of registries that keep none
    static SEEN: RefCell<HashMap<String, (Option<i64>, Option<i64>)>> = RefCell::new(HashMap::new());
}

/// The name of a saved server ("This machine" for the local host), read again every 10 s.
pub fn server_name(id: &str) -> String {
    if id.is_empty() || id == "local" {
        return "This machine".into();
    }
    let now = super::now_ms();
    SERVERS.with(|s| {
        let mut s = s.borrow_mut();
        if now - s.0 > 10_000 {
            let items = crate::app::with(|a| a.store.items("servers"));
            s.1 = items.iter().map(|v| (v["id"].as_str().unwrap_or("").to_string(), v["name"].as_str().unwrap_or("").to_string())).collect();
            s.0 = now;
        }
        s.1.get(id).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| id.to_string())
    })
}

/// When an item was first seen running and first seen ended (for registries that keep no times).
pub fn seen(id: &str, active: bool) -> (Option<i64>, Option<i64>) {
    let now = super::now_ms();
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        let e = s.entry(id.to_string()).or_insert((if active { Some(now) } else { None }, None));
        if active {
            e.1 = None;
            if e.0.is_none() {
                e.0 = Some(now);
            }
        } else if e.1.is_none() {
            e.1 = Some(now);
        }
        if s.len() > 2000 {
            s.clear();
        }
        *s.get(id).unwrap_or(&(None, None))
    })
}

