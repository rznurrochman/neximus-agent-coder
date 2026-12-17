//! Saved presets: the roots, the days, the kinds, "incremental only", the extras (global caches, Docker, system
//! logs) and an optional schedule - the "cleanerPresets" collection of the Neximus store; the preset used last is
//! the "cleanerLast" setting, the last run of each scheduled preset is in "cleanerRuns". The store is opened here
//! (not through crate::app): the headless `--clean-job` has no app, and scans run on threads.
use super::scan::Params;
use super::Kind;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const COLLECTION: &str = "cleanerPresets";
pub const RUNS: &str = "cleanerRuns";
pub const LAST: &str = "cleanerLast";

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub roots: Vec<String>,
    pub days: u32,
    /// Kind keys
    pub kinds: Vec<String>,
    pub incremental: bool,
    /// the extras: global caches, Docker images (+ the unused ones), system logs (journal kept by "size" / "time")
    pub caches: bool,
    pub docker: bool,
    pub docker_unused: bool,
    pub logs: bool,
    pub journal_mode: String,
    pub journal_value: String,
    /// a systemd OnCalendar ("" = not scheduled)
    pub schedule: String,
    /// the scheduled run deletes (HAPUS was typed when it was saved); else it only reports
    pub schedule_delete: bool,
    /// and these extras too (each ticked on purpose when it was saved)
    pub schedule_caches: bool,
    pub schedule_docker: bool,
    pub schedule_logs: bool,
    /// temp files and caches (src/cleaner/temp.rs)
    pub temp: super::temp::TempOptions,
    /// and the temp items that need root (each ticked on purpose when it was saved)
    pub schedule_temp_sudo: bool,
}

impl Default for Preset {
    fn default() -> Preset {
        Preset {
            id: String::new(),
            name: "Default".into(),
            roots: Vec::new(),
            days: 0,
            kinds: super::KINDS.iter().map(|k| k.key().to_string()).collect(),
            incremental: false,
            caches: false,
            docker: false,
            docker_unused: false,
            logs: false,
            journal_mode: "size".into(),
            journal_value: "500M".into(),
            schedule: String::new(),
            schedule_delete: false,
            schedule_caches: false,
            schedule_docker: false,
            schedule_logs: false,
            temp: super::temp::TempOptions { tmp_days: 7, ..Default::default() },
            schedule_temp_sudo: false,
        }
    }
}

impl Preset {
    pub fn from_json(v: &Value) -> Preset {
        let d = Preset::default();
        let s = |k: &str, def: &str| v[k].as_str().map(String::from).unwrap_or_else(|| def.to_string());
        let b = |k: &str| v[k].as_bool().unwrap_or(false);
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
        Preset {
            id: s("id", ""),
            name: s("name", &d.name),
            roots: list("roots").unwrap_or_default(),
            days: v["days"].as_u64().unwrap_or(0).min(36500) as u32,
            kinds: list("kinds").unwrap_or(d.kinds),
            incremental: b("incremental"),
            caches: b("caches"),
            docker: b("docker"),
            docker_unused: b("dockerUnused"),
            logs: b("logs"),
            journal_mode: s("journalMode", &d.journal_mode),
            journal_value: s("journalValue", &d.journal_value),
            schedule: s("schedule", ""),
            schedule_delete: b("scheduleDelete"),
            schedule_caches: b("scheduleCaches"),
            schedule_docker: b("scheduleDocker"),
            schedule_logs: b("scheduleLogs"),
            temp: if v["temp"].is_object() { serde_json::from_value(v["temp"].clone()).unwrap_or_default() } else { d.temp },
            schedule_temp_sudo: b("scheduleTempSudo"),
        }
    }
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "roots": self.roots, "days": self.days, "kinds": self.kinds,
            "incremental": self.incremental, "caches": self.caches, "docker": self.docker, "dockerUnused": self.docker_unused,
            "logs": self.logs, "journalMode": self.journal_mode, "journalValue": self.journal_value, "schedule": self.schedule,
            "scheduleDelete": self.schedule_delete, "scheduleCaches": self.schedule_caches, "scheduleDocker": self.schedule_docker,
            "scheduleLogs": self.schedule_logs, "temp": serde_json::to_value(&self.temp).unwrap_or_default(),
            "scheduleTempSudo": self.schedule_temp_sudo,
        })
    }
    /// Some temp files or caches are looked for.
    pub fn temp_on(&self) -> bool {
        let t = &self.temp;
        t.tmp || t.tmp_root || t.app_cache || t.trash || t.packages || t.dev
    }
    pub fn kind_set(&self) -> std::collections::BTreeSet<Kind> {
        self.kinds.iter().filter_map(|k| Kind::from_key(k)).collect()
    }
    /// What the scan of the project folders needs.
    pub fn params(&self) -> Params {
        Params { roots: self.roots.iter().filter(|r| !r.trim().is_empty()).map(|r| PathBuf::from(expand(r.trim()))).collect(), days: self.days, kinds: self.kind_set(), incremental: self.incremental && self.days > 0 }
    }
    /// The checks before saving or scanning.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the preset a name.".into());
        }
        if self.incremental && self.days == 0 {
            return Err("\"Incremental only\" works together with days (more than 0).".into());
        }
        if let Some(k) = self.kinds.iter().find(|k| Kind::from_key(k).is_none()) {
            return Err(format!("Unknown kind: {k}"));
        }
        if self.logs {
            super::logs::vacuum_args(&self.journal_mode, &self.journal_value)?;
        }
        if self.roots.iter().all(|r| r.trim().is_empty()) && self.kinds.is_empty() && !self.caches && !self.docker && !self.logs && !self.temp_on() {
            return Err("Nothing to look for: add a root folder or tick an extra.".into());
        }
        Ok(())
    }
}

/// "~/x" -> the home folder's x.
pub fn expand(path: &str) -> String {
    if path == "~" {
        return crate::store::home().to_string_lossy().into_owned();
    }
    match path.strip_prefix("~/") {
        Some(rest) => crate::store::home().join(rest).to_string_lossy().into_owned(),
        None => path.to_string(),
    }
}

// ---------- the store, on any thread ----------

fn store() -> &'static Mutex<Option<crate::store::Store>> {
    static S: OnceLock<Mutex<Option<crate::store::Store>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

fn with_store<T>(f: impl FnOnce(&crate::store::Store) -> T, fallback: T) -> T {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = crate::store::Store::open().ok();
    }
    match g.as_ref() {
        Some(s) => f(s),
        None => fallback,
    }
}

/// The saved presets, by name.
pub fn list() -> Vec<Preset> {
    let mut v: Vec<Preset> = with_store(|s| s.items(COLLECTION), Vec::new()).iter().map(Preset::from_json).collect();
    v.sort_by_key(|p| p.name.to_lowercase());
    v
}

pub fn get(id: &str) -> Option<Preset> {
    list().into_iter().find(|p| p.id == id)
}

/// Saves a preset (a new id when it has none); returns it as saved.
pub fn save(p: &Preset) -> Result<Preset, String> {
    p.check()?;
    let mut p = p.clone();
    if p.id.is_empty() {
        p.id = crate::agents::uuid();
    }
    with_store(|s| s.put(COLLECTION, &p.id, &p.to_json()), ());
    Ok(p)
}

pub fn delete(id: &str) {
    with_store(
        |s| {
            s.delete(COLLECTION, id);
            s.delete(RUNS, id);
        },
        (),
    );
}

pub fn last_used() -> Option<String> {
    with_store(|s| s.setting(LAST), None).and_then(|v| v.as_str().map(String::from))
}

pub fn set_last_used(id: &str) {
    with_store(|s| s.set_setting(LAST, &json!(id)), ());
}

/// The last run of a scheduled preset: { at, ok, deleted, freed, found, message, log }.
pub fn last_run(id: &str) -> Option<Value> {
    with_store(|s| s.items(RUNS), Vec::new()).into_iter().find(|r| r["id"].as_str() == Some(id))
}

pub fn remember_run(id: &str, run: &Value) {
    let mut r = run.clone();
    r["id"] = json!(id);
    with_store(|s| s.put(RUNS, id, &r), ());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_preset_json_and_checks() {
        let temp = super::super::temp::TempOptions { tmp: true, tmp_days: 3, trash: true, ..Default::default() };
        let p = Preset { id: "a1".into(), name: "Weekly".into(), roots: vec!["/x/y".into(), " ".into()], days: 7, incremental: true, docker: true, schedule: "Sun *-*-* 03:00:00".into(), schedule_delete: true, temp, schedule_temp_sudo: true, ..Default::default() };
        let back = Preset::from_json(&p.to_json());
        assert_eq!(back, p);
        assert!(p.check().is_ok());
        let params = p.params();
        assert_eq!(params.roots, vec![PathBuf::from("/x/y")]);
        assert!(params.incremental && params.days == 7 && params.kinds.len() == 10);
        // defaults of a document from an older version
        let d = Preset::from_json(&json!({ "id": "b", "name": "Old" }));
        assert_eq!(d.kinds.len(), 10);
        assert_eq!((d.journal_mode.as_str(), d.journal_value.as_str()), ("size", "500M"));
        assert!(!d.schedule_delete && !d.schedule_docker && !d.schedule_logs && !d.schedule_temp_sudo);
        assert!(!d.temp_on() && d.temp.tmp_days == 7);
        // only temp files: enough to look for
        assert!(Preset { roots: vec![], kinds: vec![], temp: super::super::temp::TempOptions { trash: true, ..Default::default() }, ..Default::default() }.check().is_ok());
        // checks
        assert!(Preset { incremental: true, days: 0, ..p.clone() }.check().is_err());
        assert!(Preset { name: " ".into(), ..p.clone() }.check().is_err());
        assert!(Preset { kinds: vec!["cobol".into()], ..p.clone() }.check().is_err());
        assert!(Preset { logs: true, journal_value: "1G; reboot".into(), ..p.clone() }.check().is_err());
        assert!(Preset { roots: vec![], kinds: vec![], ..Default::default() }.check().is_err());
    }
}
