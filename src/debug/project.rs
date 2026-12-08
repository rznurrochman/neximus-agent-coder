//! What the Debug menu keeps per project in the store (collection "debugProjects", one document per folder): the
//! breakpoints (file, line, condition, hit count, log message, on/off), the watch expressions and the last
//! configuration used.
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const COLLECTION: &str = "debugProjects";

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Bp {
    pub path: String,
    /// 1-based
    pub line: u32,
    pub condition: String,
    pub hit: String,
    pub log: String,
    pub enabled: bool,
}

impl Bp {
    pub fn new(path: &str, line: u32) -> Bp {
        Bp { path: path.into(), line, enabled: true, ..Default::default() }
    }

    fn to_json(&self) -> Value {
        json!({"path": self.path, "line": self.line, "condition": self.condition, "hitCondition": self.hit, "logMessage": self.log, "enabled": self.enabled})
    }

    fn from_json(v: &Value) -> Option<Bp> {
        Some(Bp {
            path: v["path"].as_str()?.to_string(),
            line: v["line"].as_u64()? as u32,
            condition: v["condition"].as_str().unwrap_or("").into(),
            hit: v["hitCondition"].as_str().unwrap_or("").into(),
            log: v["logMessage"].as_str().unwrap_or("").into(),
            enabled: v["enabled"].as_bool().unwrap_or(true),
        })
    }

    /// The DAP SourceBreakpoint.
    pub fn to_dap(&self) -> Value {
        let mut v = json!({"line": self.line});
        if !self.condition.trim().is_empty() {
            v["condition"] = json!(self.condition.trim());
        }
        if !self.hit.trim().is_empty() {
            v["hitCondition"] = json!(self.hit.trim());
        }
        if !self.log.trim().is_empty() {
            v["logMessage"] = json!(self.log.trim());
        }
        v
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    pub folder: String,
    pub breakpoints: Vec<Bp>,
    pub watches: Vec<String>,
    pub last_config: String,
}

/// The id of a folder's document: stable, short, made of the path.
pub fn doc_id(folder: &str) -> String {
    // FNV-1a, 64 bits
    let mut h: u64 = 0xcbf29ce484222325;
    for b in folder.trim_end_matches('/').bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("dbg-{h:016x}")
}

impl Project {
    pub fn new(folder: &str) -> Project {
        Project { folder: folder.trim_end_matches('/').to_string(), ..Default::default() }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": doc_id(&self.folder),
            "folder": self.folder,
            "breakpoints": self.breakpoints.iter().map(Bp::to_json).collect::<Vec<_>>(),
            "watches": self.watches,
            "lastConfig": self.last_config,
        })
    }

    pub fn from_json(v: &Value) -> Project {
        Project {
            folder: v["folder"].as_str().unwrap_or("").into(),
            breakpoints: v["breakpoints"].as_array().map(|a| a.iter().filter_map(Bp::from_json).collect()).unwrap_or_default(),
            watches: v["watches"].as_array().map(|a| a.iter().filter_map(|w| w.as_str().map(String::from)).collect()).unwrap_or_default(),
            last_config: v["lastConfig"].as_str().unwrap_or("").into(),
        }
    }

    pub fn find(&self, path: &str, line: u32) -> Option<usize> {
        self.breakpoints.iter().position(|b| b.path == path && b.line == line)
    }

    /// Adds a breakpoint, or removes the one that is there. Returns whether there is one now.
    pub fn toggle(&mut self, path: &str, line: u32) -> bool {
        match self.find(path, line) {
            Some(i) => {
                self.breakpoints.remove(i);
                false
            }
            None => {
                self.breakpoints.push(Bp::new(path, line));
                self.sort();
                true
            }
        }
    }

    pub fn sort(&mut self) {
        self.breakpoints.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
    }

    /// The enabled breakpoints by file, for setBreakpoints (a file whose breakpoints are all off is listed empty,
    /// so the adapter clears them).
    pub fn by_file(&self) -> BTreeMap<String, Vec<Bp>> {
        let mut m: BTreeMap<String, Vec<Bp>> = BTreeMap::new();
        for b in &self.breakpoints {
            let e = m.entry(b.path.clone()).or_default();
            if b.enabled {
                e.push(b.clone());
            }
        }
        m
    }

    pub fn in_file(&self, path: &str) -> Vec<&Bp> {
        self.breakpoints.iter().filter(|b| b.path == path).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_and_round_trip() {
        let mut p = Project::new("/p/");
        assert!(p.toggle("/p/b.c", 9));
        assert!(p.toggle("/p/a.c", 3));
        assert!(p.toggle("/p/a.c", 1));
        assert_eq!(p.breakpoints.iter().map(|b| (b.path.as_str(), b.line)).collect::<Vec<_>>(), vec![("/p/a.c", 1), ("/p/a.c", 3), ("/p/b.c", 9)]);
        assert!(!p.toggle("/p/a.c", 3));
        p.breakpoints[0].condition = "i == 2".into();
        p.breakpoints[1].enabled = false;
        p.watches = vec!["total".into()];
        p.last_config = "C".into();
        let back = Project::from_json(&p.to_json());
        assert_eq!(back, p);
        assert_eq!(p.to_json()["id"], doc_id("/p"));
        let by = p.by_file();
        assert_eq!(by["/p/a.c"][0].to_dap(), json!({"line": 1, "condition": "i == 2"}));
        assert!(by["/p/b.c"].is_empty(), "a file with only disabled breakpoints is sent empty");
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(doc_id("/a/b"), doc_id("/a/b/"));
        assert_ne!(doc_id("/a/b"), doc_id("/a/c"));
    }
}
