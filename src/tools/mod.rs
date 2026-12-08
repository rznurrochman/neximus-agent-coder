//! The Tools menu without its screens: listening ports, project tasks, the HTTP client and .env files, plus what
//! they keep in the store ("taskRuns", "httpRequests", "envVault").
pub mod env;
pub mod http;
pub mod lively;
pub mod ports;
pub mod tasks;

use crate::store::Store;
use serde_json::{json, Value};

/// How many runs are kept per project.
pub const RUNS_KEPT: usize = 30;

/// A folder as it is compared: no trailing slash.
pub fn norm(folder: &str) -> String {
    let f = folder.trim();
    if f.len() > 1 { f.trim_end_matches('/').to_string() } else { f.to_string() }
}

fn same_folder(doc: &Value, folder: &str) -> bool {
    doc["folder"].as_str().map(norm).as_deref() == Some(norm(folder).as_str())
}

/// The runs of a project, newest first.
pub fn runs(store: &Store, folder: &str) -> Vec<Value> {
    let mut v: Vec<Value> = store.items("taskRuns").into_iter().filter(|r| same_folder(r, folder)).collect();
    v.sort_by_key(|r| std::cmp::Reverse(r["startedMs"].as_i64().unwrap_or(0)));
    v
}

/// Saves a finished run and drops the oldest ones of the project beyond RUNS_KEPT.
pub fn record_run(store: &Store, run: &Value) {
    let id = run["id"].as_str().unwrap_or_default().to_string();
    store.put("taskRuns", &id, run);
    let folder = run["folder"].as_str().unwrap_or_default().to_string();
    for old in runs(store, &folder).into_iter().skip(RUNS_KEPT) {
        if let Some(oid) = old["id"].as_str() {
            store.delete("taskRuns", oid);
        }
    }
}

/// The JSON of a run ("taskRuns").
#[allow(clippy::too_many_arguments)]
pub fn run_doc(id: &str, folder: &str, task: &tasks::Task, started_ms: i64, duration_ms: i64, exit_code: Option<i32>, stopped: bool) -> Value {
    json!({
        "id": id,
        "folder": norm(folder),
        "task": task.name,
        "command": task.command,
        "source": task.source,
        "startedMs": started_ms,
        "startedAt": crate::agents::iso(started_ms),
        "durationMs": duration_ms,
        "exitCode": exit_code,
        "stopped": stopped,
        "passed": !stopped && exit_code == Some(0),
    })
}

/// The last run of a project: (task name, passed).
pub fn last_status(store: &Store, folder: &str) -> Option<(String, bool)> {
    runs(store, folder).into_iter().next().map(|r| (r["task"].as_str().unwrap_or_default().to_string(), r["passed"].as_bool().unwrap_or(false)))
}

/// The vault entries of a project ("envVault": {id, folder, key, value (encrypted), createdAt, updatedAt}), by key.
pub fn vault(store: &Store, folder: &str) -> Vec<Value> {
    let mut v: Vec<Value> = store.items("envVault").into_iter().filter(|d| same_folder(d, folder)).collect();
    v.sort_by(|a, b| a["key"].as_str().unwrap_or("").cmp(b["key"].as_str().unwrap_or("")));
    v
}

/// Saves a vault value (encrypted with crate::secrets), replacing the one of the same key.
pub fn vault_put(store: &Store, folder: &str, key: &str, value: &str) -> Result<(), String> {
    let blob = crate::secrets::protect(value)?;
    let now = crate::agents::chrono_now();
    let existing = vault(store, folder).into_iter().find(|d| d["key"].as_str() == Some(key));
    let doc = match existing {
        Some(mut d) => {
            d["value"] = json!(blob);
            d["updatedAt"] = json!(now);
            d
        }
        None => json!({"id": crate::agents::uuid(), "folder": norm(folder), "key": key, "value": blob, "createdAt": now, "updatedAt": now}),
    };
    store.put("envVault", doc["id"].as_str().unwrap_or_default(), &doc);
    Ok(())
}

/// The decrypted vault values of a folder (those that cannot be decrypted are left out).
pub fn agent_env(store: &Store, folder: &str) -> Vec<(String, String)> {
    vault(store, folder)
        .into_iter()
        .filter_map(|d| {
            let key = d["key"].as_str()?.to_string();
            let value = crate::secrets::unprotect(d["value"].as_str()?).ok()?;
            // a value may be a Vault reference ({{vault:name.field}}); one that names nothing stays as it is
            let value = crate::vault::expand(store, &value).unwrap_or(value);
            Some((key, value))
        })
        .collect()
}

/// The saved requests of a project ("httpRequests"), in the order they were made.
pub fn requests(store: &Store, folder: &str) -> Vec<Value> {
    store.items("httpRequests").into_iter().filter(|d| same_folder(d, folder)).collect()
}
