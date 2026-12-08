//! The history of the agents: every session of an agent is recorded (asciicast v2, the format of asciinema) in
//! <data>/recordings/<agent id>/<start ms>.cast. Searching reads the recordings as plain text (escape sequences
//! removed) and returns the lines that match, with the moment they appeared, so a replay can start there.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::{Path, PathBuf};

pub fn dir() -> PathBuf {
    crate::store::data_dir().join("recordings")
}

pub fn new_recording_path(agent_id: &str) -> PathBuf {
    dir().join(agent_id.replace(['/', '\\', '.'], "_")).join(format!("{}.cast", crate::term::session::now_ms()))
}

#[derive(Clone)]
pub struct Recording {
    pub agent_id: String,
    pub path: PathBuf,
    pub started_ms: i64,
    pub size: u64,
}

/// The recordings, newest first (of one agent, or all).
pub fn recordings(agent_id: Option<&str>) -> Vec<Recording> {
    let mut out = Vec::new();
    let Ok(agents) = crate::os::fs::read_dir(dir()) else { return out };
    for a in agents.flatten() {
        let id = a.file_name().to_string_lossy().into_owned();
        if agent_id.is_some_and(|x| x != id) {
            continue;
        }
        for f in crate::os::fs::read_dir(a.path()).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if let Some(ms) = name.strip_suffix(".cast").and_then(|n| n.parse::<i64>().ok()) {
                out.push(Recording { agent_id: id.clone(), path: f.path(), started_ms: ms, size: f.metadata().map(|m| m.len()).unwrap_or(0) });
            }
        }
    }
    out.sort_by(|a, b| b.started_ms.cmp(&a.started_ms));
    out
}

impl Recording {
    /// The id of a recording in lists and the API: "<agent folder>/<start ms>" (the folder never has a '/').
    pub fn id(&self) -> String {
        format!("{}/{}", self.agent_id, self.started_ms)
    }
}

/// The file of a recording from its parts, checked as history.rs makes the names (the agent's id with / \ .
/// replaced, the start in ms), so no other path can be named through them.
pub fn recording_path(agent: &str, rec: &str) -> Result<PathBuf, String> {
    if agent.is_empty() || agent.contains(['/', '\\', '.']) || rec.is_empty() || !rec.bytes().all(|b| b.is_ascii_digit()) {
        return Err("No such recording.".into());
    }
    Ok(dir().join(agent).join(format!("{rec}.cast")))
}

/// The same from an id "<agent>/<start ms>".
pub fn path_of_id(id: &str) -> Result<PathBuf, String> {
    let (agent, rec) = id.split_once('/').ok_or("No such recording.")?;
    recording_path(agent, rec)
}

/// The recordings being written now: the newest one of each agent that runs (`live`). They are not deleted.
pub fn live_ids(recs: &[Recording], live: impl Fn(&str) -> bool) -> std::collections::HashSet<String> {
    let mut newest: std::collections::HashMap<&str, &Recording> = std::collections::HashMap::new();
    for r in recs {
        let e = newest.entry(r.agent_id.as_str()).or_insert(r);
        if r.started_ms > e.started_ms {
            *e = r;
        }
    }
    newest.into_values().filter(|r| live(&r.agent_id)).map(|r| r.id()).collect()
}

/// Deletes one recording (`busy`: the ids being written now, see [`live_ids`]); the agent's folder goes with its
/// last recording. Ok(the bytes freed).
pub fn delete_recording(id: &str, busy: &std::collections::HashSet<String>) -> Result<u64, String> {
    delete_at(&path_of_id(id)?, id, busy)
}

fn delete_at(path: &Path, id: &str, busy: &std::collections::HashSet<String>) -> Result<u64, String> {
    if busy.contains(id) {
        return Err("Its agent runs: this session is being recorded now.".into());
    }
    let size = crate::os::fs::metadata(path).map_err(|_| "No such recording (deleted already?).".to_string())?.len();
    crate::os::fs::remove_file(path).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        // (fails while other recordings are in it)
        let _ = crate::os::fs::remove_dir(parent);
    }
    Ok(size)
}

/// The output events of a recording: (seconds since its start, text).
pub fn events(path: &Path) -> Vec<(f64, String)> {
    let Ok(text) = crate::os::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .skip(1)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v[1].as_str() == Some("o"))
        .map(|v| (v[0].as_f64().unwrap_or(0.0), v[2].as_str().unwrap_or("").to_string()))
        .collect()
}

/// Text without terminal escape sequences.
pub fn plain(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][A-Za-z0-9]|\x1b[=>78DEHMNOZc]|\r").unwrap());
    re.replace_all(text, "").into_owned()
}

pub struct Hit {
    pub agent_id: String,
    pub path: PathBuf,
    pub started_ms: i64,
    pub at: f64,
    pub line: String,
}

/// The lines of the recordings that contain `query` (case-insensitive), at most `limit`, newest recordings first.
pub fn search(query: &str, agent_id: Option<&str>, limit: usize) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    if q.is_empty() {
        return hits;
    }
    for rec in recordings(agent_id) {
        let mut line = String::new();
        let mut line_start = 0.0;
        let mut last_hit = String::new();
        for (t, text) in events(&rec.path) {
            for ch in plain(&text).chars() {
                if line.is_empty() {
                    line_start = t;
                }
                if ch == '\n' {
                    let l = line.trim().to_string();
                    if l.to_lowercase().contains(&q) && l != last_hit {
                        hits.push(Hit { agent_id: rec.agent_id.clone(), path: rec.path.clone(), started_ms: rec.started_ms, at: line_start, line: l.chars().take(200).collect() });
                        last_hit = l;
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                    line.clear();
                } else if !ch.is_control() {
                    line.push(ch);
                }
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(agent: &str, ms: i64) -> Recording {
        Recording { agent_id: agent.into(), path: PathBuf::from(format!("/x/{agent}/{ms}.cast")), started_ms: ms, size: 1 }
    }

    #[test]
    fn recording_ids_are_checked() {
        assert!(path_of_id("abc_def/1700000000000").unwrap().ends_with("recordings/abc_def/1700000000000.cast"));
        for bad in ["", "abc", "../x/1", "a/../1", "a/1.cast", "a/1/2", "a.b/1", "a/", "/1", "a\\b/1"] {
            assert!(path_of_id(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn only_the_newest_recording_of_a_running_agent_is_live() {
        let recs = vec![rec("a", 3), rec("a", 9), rec("b", 5), rec("c", 7), rec("c", 2)];
        let live = live_ids(&recs, |id| id != "b");
        let mut v: Vec<String> = live.into_iter().collect();
        v.sort();
        assert_eq!(v, vec!["a/9".to_string(), "c/7".to_string()]);
    }

    #[test]
    fn delete_removes_the_file_and_refuses_live_ones() {
        let base = std::env::temp_dir().join(format!("nx-hist-{}", std::process::id()));
        let (one, two) = (base.join("ag/100.cast"), base.join("ag/200.cast"));
        crate::os::fs::create_dir_all(base.join("ag")).unwrap();
        crate::os::fs::write(&one, "{}\n").unwrap();
        crate::os::fs::write(&two, "{}\n[0.1,\"o\",\"hi\"]\n").unwrap();
        let busy: std::collections::HashSet<String> = ["ag/200".to_string()].into();
        assert!(delete_at(&two, "ag/200", &busy).unwrap_err().contains("being recorded"));
        assert!(two.nx_exists());
        assert_eq!(delete_at(&one, "ag/100", &busy), Ok(3));
        assert!(!one.nx_exists() && base.join("ag").nx_exists());
        assert!(delete_at(&one, "ag/100", &busy).unwrap_err().contains("No such"));
        // the folder goes with its last recording
        assert!(delete_at(&two, "ag/200", &Default::default()).is_ok());
        assert!(!base.join("ag").nx_exists());
        assert!(delete_recording("../ag/100", &Default::default()).is_err());
        let _ = crate::os::fs::remove_dir_all(&base);
    }

    #[test]
    fn strips_escapes() {
        assert_eq!(super::plain("\x1b[1;31mred\x1b[0m \x1b]0;title\x07ok\r"), "red ok");
    }
}

/// Milliseconds since 1970, for ids made on the phone (unique enough with a counter).
pub fn now_ms_for_ids() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}
