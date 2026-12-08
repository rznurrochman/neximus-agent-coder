//! Token usage of the agent CLIs, read from the logs they keep on this machine (nothing is sent anywhere), as
//! legacy/server/usage.js and legacy/public/js/usage.js:
//!
//!   Claude Code  ~/.claude/projects/**/*.jsonl          one line per API response, with message.usage
//!   Codex CLI    ~/.codex/sessions/YYYY/MM/DD/*.jsonl   token_count events, with the plan's rate limits
//!   Gemini CLI   ~/.gemini/tmp/<project>/chats/*.json   messages with tokens
//!   OpenCode     ~/.local/share/opencode/opencode.db    assistant messages with tokens (SQLite, read-only)
//!   agy keeps no readable usage log.
//!
//! # API (for the Workspace's usage panel, the agent cards and the agent's Info tab)
//!
//! ```ignore
//! use crate::views::settings::local::usage;
//! // on the UI thread: reads in a thread (at most every 20 s, files are read incrementally), calls back on the UI thread
//! usage::refresh(|view: std::rc::Rc<usage::UsageView>| {
//!     ui::clear(panel);
//!     ui::add_xml(panel, &usage::panel_xml(&view));          // the panel above the agent list (per CLI)
//!     let pill = usage::agent_pill(&view, &agent_id);          // "12.3k today" for a card, or None
//!     let rows = usage::agent_rows(&view, &agent_id);          // (label, value) rows for the Info tab
//! });
//! let last = usage::last();                                    // the last view read, if any (no reading)
//! ```
//!
//! `UsageView::tools` has one [`ToolUsage`] per CLI (claude, codex, gemini, opencode, agy) with its [`Summary`]
//! (5 hours, today, 7 and 30 days, last response, top models) and Codex's plan limits; `by_agent` the summary of
//! each agent's CLI in its folder; `by_account` the summary per account of the Accounts menu. [`fmt_tokens`] and
//! [`super::time::ago`] format them as the Electron app did. Poll it every 60 s while the panel is on screen.
// The panel, the pills and the Info rows are shown by the Workspace (not yet wired): their API is kept whole.
#![allow(dead_code)]
#[allow(unused_imports)]
use crate::os::NxPath;
use super::crypto::{hex, sha256};
use super::time::{local_midnight, now_ms, parse_iso};
use crate::store::home;
use parking_lot::Mutex;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

const DAY: i64 = 86_400_000;
const KEEP_MS: i64 = 31 * DAY;
const CACHE_MS: i64 = 20_000;

/// The CLIs, in the order of the panel.
pub const USAGE_TOOLS: &[&str] = &["claude", "codex", "gemini", "opencode", "agy"];

/// One response of a CLI.
#[derive(Clone, Debug)]
pub struct Event {
    pub t: i64,
    /// the folder (resolved path) or "sha256:<hex>" for old Gemini folders
    pub folder: Option<String>,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache: u64,
    pub total: u64,
    id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Window {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    pub cache: u64,
    pub requests: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub h5: Window,
    pub today: Window,
    pub d7: Window,
    pub d30: Window,
    pub last_at: Option<i64>,
    /// the top 3 models of the last 30 days
    pub top_models: Vec<(String, u64)>,
}

/// A plan limit of Codex (primary: 5 hours, secondary: a week).
#[derive(Clone, Debug)]
pub struct PlanWindow {
    pub used_percent: f64,
    pub window_minutes: Option<f64>,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct RateLimits {
    pub at: i64,
    pub primary: Option<PlanWindow>,
    pub secondary: Option<PlanWindow>,
}

#[derive(Clone, Debug, Default)]
pub struct ToolUsage {
    pub key: String,
    pub installed: bool,
    pub available: bool,
    pub note: String,
    pub summary: Summary,
    pub rate_limits: Option<RateLimits>,
}

#[derive(Clone, Debug, Default)]
pub struct UsageView {
    pub generated_at: i64,
    pub tools: Vec<ToolUsage>,
    /// agent id -> (its CLI, the usage of that CLI in its folder)
    pub by_agent: HashMap<String, (String, Summary)>,
    /// account id -> its usage
    pub by_account: HashMap<String, Summary>,
}

impl UsageView {
    pub fn tool(&self, key: &str) -> Option<&ToolUsage> {
        self.tools.iter().find(|t| t.key == key)
    }
}

// ---------- reading the logs ----------

pub fn folder_key(folder: &str) -> String {
    let p = absolute(folder);
    let s = p.trim_end_matches('/').to_string();
    if s.is_empty() { "/".into() } else { s }
}

/// path.resolve: absolute and normalized, without following links.
fn absolute(folder: &str) -> String {
    let base = if folder.starts_with('/') { PathBuf::new() } else { std::env::current_dir().unwrap_or_default() };
    let mut parts: Vec<String> = Vec::new();
    for c in base.join(folder).components() {
        match c {
            std::path::Component::Normal(x) => parts.push(x.to_string_lossy().into_owned()),
            std::path::Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    format!("/{}", parts.join("/"))
}

fn hashed(folder: &str) -> String {
    format!("sha256:{}", hex(&sha256(absolute(folder).as_bytes())))
}

struct FileEntry {
    file: PathBuf,
    size: u64,
    mtime: i64,
}

fn walk(dir: &Path, depth: usize, matches: &dyn Fn(&str) -> bool) -> Vec<FileEntry> {
    let mut out = Vec::new();
    let cutoff = now_ms() - KEEP_MS;
    fn visit(d: &Path, level: usize, depth: usize, cutoff: i64, matches: &dyn Fn(&str) -> bool, out: &mut Vec<FileEntry>) {
        let Ok(rd) = crate::os::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.nx_is_dir() {
                if level < depth {
                    visit(&p, level + 1, depth, cutoff, matches, out);
                }
            } else if ft.nx_is_file() && matches(&e.file_name().to_string_lossy()) {
                if let Ok(m) = e.metadata() {
                    let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
                    if mtime >= cutoff {
                        out.push(FileEntry { file: p, size: m.len(), mtime });
                    }
                }
            }
        }
    }
    visit(dir, 0, depth, cutoff, matches, &mut out);
    out
}

fn num(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite() && *f > 0.0).map(|f| f as u64).unwrap_or(0),
        Some(Value::String(s)) => s.parse::<f64>().ok().filter(|f| f.is_finite() && *f > 0.0).map(|f| f as u64).unwrap_or(0),
        _ => 0,
    }
}

fn claude_line(line: &str) -> Option<Event> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let d: Value = serde_json::from_str(line).ok()?;
    let m = d.get("message")?;
    let u = m.get("usage")?;
    if d.get("type").and_then(Value::as_str) != Some("assistant") || u.is_null() || m.get("model").and_then(Value::as_str) == Some("<synthetic>") {
        return None;
    }
    let t = parse_iso(d.get("timestamp")?.as_str()?)?;
    let input = num(u.get("input_tokens"));
    let output = num(u.get("output_tokens"));
    let cache = num(u.get("cache_creation_input_tokens")) + num(u.get("cache_read_input_tokens"));
    let s = |v: Option<&Value>| v.and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from);
    let mid = s(m.get("id"));
    let rid = s(d.get("requestId"));
    let id = match (&mid, &rid) {
        (Some(a), Some(b)) => Some(format!("{a}:{b}")),
        _ => mid.or_else(|| s(d.get("uuid"))),
    };
    Some(Event { t, folder: s(d.get("cwd")).map(|c| folder_key(&c)), model: s(m.get("model")).unwrap_or_default(), input, output, cache, total: input + output + cache, id })
}

#[derive(Default, Clone)]
struct CodexState {
    cwd: Option<String>,
    model: String,
    last_total: i64,
    rate_limits: Option<(i64, Value)>,
}

fn codex_line(line: &str, st: &mut CodexState) -> Option<Event> {
    if !line.contains("\"session_meta\"") && !line.contains("\"turn_context\"") && !line.contains("\"token_count\"") {
        return None;
    }
    let d: Value = serde_json::from_str(line).ok()?;
    let empty = Value::Null;
    let p = d.get("payload").unwrap_or(&empty);
    let ty = d.get("type").and_then(Value::as_str).unwrap_or("");
    if ty == "session_meta" || ty == "turn_context" {
        if let Some(c) = p.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            st.cwd = Some(folder_key(c));
        }
        if let Some(m) = p.get("model").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            st.model = m.to_string();
        }
        return None;
    }
    if p.get("type").and_then(Value::as_str) != Some("token_count") {
        return None;
    }
    let t = parse_iso(d.get("timestamp")?.as_str()?)?;
    if let Some(rl) = p.get("rate_limits").filter(|v| v.is_object()) {
        st.rate_limits = Some((t, rl.clone()));
    }
    let total = p.pointer("/info/total_token_usage").filter(|v| !v.is_null())?;
    let last = p.pointer("/info/last_token_usage").filter(|v| !v.is_null())?;
    let tt = num(total.get("total_tokens")) as i64;
    if tt == st.last_total {
        return None;
    }
    st.last_total = tt;
    let cache = num(last.get("cached_input_tokens"));
    let input = num(last.get("input_tokens")).saturating_sub(cache);
    let output = num(last.get("output_tokens"));
    let lt = num(last.get("total_tokens"));
    Some(Event { t, folder: st.cwd.clone(), model: st.model.clone(), input, output, cache, total: if lt > 0 { lt } else { input + cache + output }, id: None })
}

fn gemini_roots() -> HashMap<String, String> {
    let mut roots = HashMap::new();
    let Ok(text) = crate::os::fs::read_to_string(home().join(".gemini/projects.json")) else { return roots };
    let Ok(data) = serde_json::from_str::<Value>(&text) else { return roots };
    let map = data.get("projects").filter(|p| p.is_object()).unwrap_or(&data);
    if let Some(m) = map.as_object() {
        for (root, name) in m {
            if let Some(n) = name.as_str() {
                if root.starts_with('/') {
                    roots.insert(n.to_string(), folder_key(root));
                }
            }
        }
    }
    roots
}

fn gemini_file(text: &str, project_dir: &Path, roots: &HashMap<String, String>) -> Vec<Event> {
    let Ok(d) = serde_json::from_str::<Value>(text) else { return vec![] };
    let dir_name = project_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = roots.get(&dir_name).cloned().or_else(|| match crate::os::fs::read_to_string(project_dir.join(".project_root")) {
        Ok(t) => Some(folder_key(t.trim())),
        Err(_) => (dir_name.len() == 64 && dir_name.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())).then(|| format!("sha256:{dir_name}")),
    });
    let session = d.get("sessionId").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| "undefined".into());
    let mut events = Vec::new();
    for m in d.get("messages").and_then(Value::as_array).into_iter().flatten() {
        let Some(tk) = m.get("tokens").filter(|t| !t.is_null()) else { continue };
        if m.get("type").and_then(Value::as_str) != Some("gemini") {
            continue;
        }
        let Some(t) = m.get("timestamp").and_then(Value::as_str).and_then(parse_iso) else { continue };
        let input = num(tk.get("input")).saturating_sub(num(tk.get("cached")));
        let output = num(tk.get("output")) + num(tk.get("thoughts"));
        let cache = num(tk.get("cached"));
        let total = num(tk.get("total"));
        let id = m.get("id").and_then(|v| v.as_str().map(String::from).or_else(|| (!v.is_null()).then(|| v.to_string()))).map(|id| format!("{session}:{id}"));
        events.push(Event {
            t,
            folder: folder.clone(),
            model: m.get("model").and_then(Value::as_str).unwrap_or("").to_string(),
            input,
            output,
            cache,
            total: if total > 0 { total } else { input + output + cache + num(tk.get("tool")) },
            id,
        });
    }
    events
}

fn opencode_db() -> PathBuf {
    let data = super::env::data_home().join("opencode");
    match std::env::var("OPENCODE_DB") {
        Ok(o) if !o.is_empty() && o != ":memory:" => {
            if o.starts_with('/') { PathBuf::from(o) } else { data.join(o) }
        }
        _ => data.join("opencode.db"),
    }
}

/// OpenCode's assistant messages since `since`, None when the database is missing or of another layout.
fn opencode_events(since: i64) -> Option<Vec<Event>> {
    let file = opencode_db();
    if !file.nx_exists() {
        return None;
    }
    let db = crate::os::db::Db::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = db.busy_timeout(std::time::Duration::from_millis(1000));
    let rows = db
        .query_map("SELECT m.id AS id, m.time_created AS t, m.data AS data, s.directory AS directory FROM message m JOIN session s ON s.id = m.session_id WHERE m.time_created >= ?1 AND m.data LIKE '%\"assistant\"%'", &[&since], |r| {
            let id: String = r.get::<rusqlite::types::Value>(0).map(|v| match v {
                rusqlite::types::Value::Text(s) => s,
                rusqlite::types::Value::Integer(i) => i.to_string(),
                _ => String::new(),
            })?;
            let t: f64 = r.get::<Option<f64>>(1)?.unwrap_or(0.0);
            let data: String = r.get::<Option<String>>(2)?.unwrap_or_default();
            let dir: Option<String> = r.get(3)?;
            Ok((id, t as i64, data, dir))
        })
        .ok()?;
    let mut out = Vec::new();
    for (id, t, data, dir) in rows.flatten() {
        let Ok(d) = serde_json::from_str::<Value>(&data) else { continue };
        let Some(tk) = d.get("tokens").filter(|t| !t.is_null()) else { continue };
        if d.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let t = if t > 0 { t } else { num(d.pointer("/time/created")) as i64 };
        if t == 0 {
            continue;
        }
        let input = num(tk.get("input"));
        let output = num(tk.get("output")) + num(tk.get("reasoning"));
        let cache = num(tk.pointer("/cache/read")) + num(tk.pointer("/cache/write"));
        out.push(Event {
            t,
            folder: dir.filter(|d| !d.is_empty()).map(|d| folder_key(&d)),
            model: d.get("modelID").and_then(Value::as_str).unwrap_or("").to_string(),
            input,
            output,
            cache,
            total: input + output + cache,
            id: Some(format!("opencode:{id}")),
        });
    }
    Some(out)
}

struct Cached {
    size: u64,
    mtime: i64,
    events: Vec<Event>,
    rest: String,
    codex: CodexState,
}

#[derive(Clone, Default)]
pub struct Raw {
    pub generated_at: i64,
    /// tool -> (available, events, note, codex rate limits)
    tools: HashMap<String, (bool, Arc<Vec<Event>>, String, Option<RateLimits>)>,
}

impl Raw {
    pub fn events(&self, tool: &str) -> &[Event] {
        self.tools.get(tool).map(|t| t.1.as_slice()).unwrap_or(&[])
    }
}

#[derive(Default)]
struct Reader {
    files: HashMap<PathBuf, Cached>,
    last: Option<(i64, Raw)>,
    opencode: Option<(String, i64, bool, Arc<Vec<Event>>, String)>,
}

fn reader() -> &'static Mutex<Reader> {
    static R: OnceLock<Mutex<Reader>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Reader::default()))
}

fn stamp(f: &Path) -> String {
    crate::os::fs::metadata(f).map(|m| format!("{:?}:{}", m.modified().ok(), m.len())).unwrap_or_else(|_| "-".into())
}

impl Reader {
    /// Appends what was added to a .jsonl since the last read (a file that shrank is read again from the start).
    fn jsonl(&mut self, e: &FileEntry, codex: bool) -> &Cached {
        let fresh = match self.files.get(&e.file) {
            Some(c) if c.mtime == e.mtime && c.size == e.size => false,
            Some(c) if e.size < c.size => true,
            None => true,
            _ => false,
        };
        if fresh {
            self.files.insert(e.file.clone(), Cached { size: 0, mtime: 0, events: vec![], rest: String::new(), codex: CodexState { last_total: -1, ..Default::default() } });
        }
        let c = self.files.get_mut(&e.file).unwrap();
        if c.mtime == e.mtime && c.size == e.size {
            return c;
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut text = Vec::new();
        if let Ok(mut f) = crate::os::fs::File::open(&e.file) {
            if f.seek(SeekFrom::Start(c.size)).is_ok() {
                let _ = f.read_to_end(&mut text);
            }
        }
        let all = format!("{}{}", c.rest, String::from_utf8_lossy(&text));
        let mut lines: Vec<&str> = all.split('\n').collect();
        c.rest = lines.pop().unwrap_or("").to_string();
        for line in lines {
            let ev = if codex { codex_line(line, &mut c.codex) } else { claude_line(line) };
            if let Some(ev) = ev {
                c.events.push(ev);
            }
        }
        c.size += text.len() as u64;
        c.mtime = e.mtime;
        c
    }

    fn collect(&mut self) -> Raw {
        let mut tools = HashMap::new();
        let claude_root = super::env::own_env("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".claude"));
        let codex_root = super::env::own_env("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex"));
        let gemini_root = home().join(".gemini");

        let claude_files = walk(&claude_root.join("projects"), 4, &|n| n.ends_with(".jsonl"));
        let mut claude = Vec::new();
        for f in &claude_files {
            claude.extend(self.jsonl(f, false).events.iter().cloned());
        }
        tools.insert("claude".to_string(), (claude_root.join("projects").nx_exists(), claude, String::new(), None));

        let mut codex_files = walk(&codex_root.join("sessions"), 4, &|n| n.ends_with(".jsonl"));
        codex_files.extend(walk(&codex_root.join("archived_sessions"), 1, &|n| n.ends_with(".jsonl")));
        let mut codex = Vec::new();
        let mut rate: Option<(i64, Value)> = None;
        for f in &codex_files {
            let c = self.jsonl(f, true);
            codex.extend(c.events.iter().cloned());
            if let Some(rl) = &c.codex.rate_limits {
                if rate.as_ref().is_none_or(|r| rl.0 > r.0) {
                    rate = Some(rl.clone());
                }
            }
        }
        tools.insert("codex".to_string(), (codex_root.join("sessions").nx_exists(), codex, String::new(), rate.map(|(t, v)| codex_limits(t, &v))));

        let roots = gemini_roots();
        let gemini_files = walk(&gemini_root.join("tmp"), 2, &|n| n.ends_with(".json") && n.starts_with("session-"));
        let mut gemini = Vec::new();
        for f in &gemini_files {
            let stale = self.files.get(&f.file).is_none_or(|c| c.mtime != f.mtime || c.size != f.size);
            if stale {
                let Ok(text) = crate::os::fs::read_to_string(&f.file) else { continue };
                let project = f.file.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
                let events = gemini_file(&text, &project, &roots);
                self.files.insert(f.file.clone(), Cached { size: f.size, mtime: f.mtime, events, rest: String::new(), codex: CodexState::default() });
            }
            gemini.extend(self.files[&f.file].events.iter().cloned());
        }
        tools.insert("gemini".to_string(), (gemini_root.join("tmp").nx_exists(), gemini, String::new(), None));

        // OpenCode's database, read again only when it (or its write-ahead log) changed
        let db = opencode_db();
        let st = format!("{}|{}", stamp(&db), stamp(&PathBuf::from(format!("{}-wal", db.display()))));
        let oc = if st.starts_with('-') {
            (false, Arc::new(vec![]), String::new())
        } else {
            match &self.opencode {
                Some((s, at, avail, ev, note)) if *s == st && now_ms() - at < 10 * 60 * 1000 => (*avail, ev.clone(), note.clone()),
                _ => {
                    let v = match opencode_events(now_ms() - KEEP_MS) {
                        Some(ev) => (true, Arc::new(ev), String::new()),
                        None => (false, Arc::new(vec![]), "OpenCode's database could not be read (another OpenCode version?).".to_string()),
                    };
                    self.opencode = Some((st, now_ms(), v.0, v.1.clone(), v.2.clone()));
                    v
                }
            }
        };

        // forget files that are gone or too old
        let live: HashSet<PathBuf> = claude_files.iter().chain(&codex_files).chain(&gemini_files).map(|f| f.file.clone()).collect();
        self.files.retain(|k, _| live.contains(k));

        let mut seen: HashSet<String> = HashSet::new();
        let mut dedupe = |events: Vec<Event>| -> Vec<Event> {
            events
                .into_iter()
                .filter(|e| match &e.id {
                    None => true,
                    Some(id) => seen.insert(id.clone()),
                })
                .collect()
        };
        let mut raw = Raw { generated_at: now_ms(), tools: HashMap::new() };
        for key in ["claude", "codex", "gemini"] {
            if let Some((avail, ev, note, rl)) = tools.remove(key) {
                raw.tools.insert(key.to_string(), (avail, Arc::new(dedupe(ev)), note, rl));
            }
        }
        raw.tools.insert("opencode".into(), (oc.0, Arc::new(dedupe(oc.1.as_ref().clone())), oc.2, None));
        raw.tools.insert("agy".into(), (false, Arc::new(vec![]), "agy keeps no usage log that Neximus can read; use /usage or /stats in agy itself.".into(), None));
        raw
    }
}

fn codex_limits(t: i64, rl: &Value) -> RateLimits {
    let one = |w: Option<&Value>| -> Option<PlanWindow> {
        let w = w.filter(|w| w.is_object())?;
        w.get("used_percent")?;
        let resets_at = match w.get("resets_at").filter(|v| !v.is_null()) {
            Some(v) => {
                let n = num(Some(v)) as i64;
                Some(if n < 1_000_000_000_000 { n * 1000 } else { n })
            }
            None => w.get("resets_in_seconds").filter(|v| !v.is_null()).map(|v| t + num(Some(v)) as i64 * 1000),
        };
        let wm = num(w.get("window_minutes"));
        Some(PlanWindow { used_percent: w.get("used_percent").and_then(Value::as_f64).unwrap_or(0.0), window_minutes: (wm > 0).then_some(wm as f64), resets_at })
    };
    RateLimits { at: t, primary: one(rl.get("primary")), secondary: one(rl.get("secondary")) }
}

/// Reads the logs (at most every 20 s; files already read are only read on). Blocks: call it off the UI thread.
pub fn read_raw() -> Raw {
    let mut r = reader().lock();
    if let Some((at, raw)) = &r.last {
        if now_ms() - at < CACHE_MS {
            return raw.clone();
        }
    }
    let raw = r.collect();
    r.last = Some((now_ms(), raw.clone()));
    raw
}

/// Totals of `events` over the last 5 hours, today, 7 and 30 days.
pub fn summarize<'a>(events: impl IntoIterator<Item = &'a Event>, now: i64) -> Summary {
    let from = [now - 5 * 3_600_000, local_midnight(now), now - 7 * DAY, now - 30 * DAY];
    let mut w = [Window::default(); 4];
    let mut models: HashMap<String, u64> = HashMap::new();
    let mut last = 0;
    for e in events {
        last = last.max(e.t);
        for (i, f) in from.iter().enumerate() {
            if e.t < *f {
                continue;
            }
            w[i].total += e.total;
            w[i].input += e.input;
            w[i].output += e.output;
            w[i].cache += e.cache;
            w[i].requests += 1;
        }
        if e.t >= from[3] && !e.model.is_empty() {
            *models.entry(e.model.clone()).or_insert(0) += e.total;
        }
    }
    let mut top: Vec<(String, u64)> = models.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    top.truncate(3);
    Summary { h5: w[0], today: w[1], d7: w[2], d30: w[3], last_at: (last > 0).then_some(last), top_models: top }
}

/// An agent for [`view`]: its id, CLI (type) and folder.
pub struct AgentRef {
    pub id: String,
    pub cli: String,
    pub folder: String,
}

/// What the panel shows: per tool, per agent (its type's usage in its folder) and per account (from which account
/// each agent ran with in that folder at that time, else the CLI's default account).
pub fn view(raw: &Raw, agents: &[AgentRef], installed: &HashMap<String, bool>, uses: &[super::accounts::Use], accounts: &[(String, String)]) -> UsageView {
    let now = now_ms();
    let tools = USAGE_TOOLS
        .iter()
        .map(|k| {
            let (available, events, note, rl) = raw.tools.get(*k).cloned().unwrap_or((false, Arc::new(vec![]), String::new(), None));
            ToolUsage { key: k.to_string(), installed: installed.get(*k).copied().unwrap_or(false), available, note, summary: summarize(events.iter(), now), rate_limits: rl }
        })
        .collect();
    let mut by_agent = HashMap::new();
    for a in agents {
        let Some((true, events, ..)) = raw.tools.get(&a.cli) else { continue };
        let (key, hash) = (folder_key(&a.folder), hashed(&a.folder));
        let s = summarize(events.iter().filter(|e| e.folder.as_deref() == Some(key.as_str()) || e.folder.as_deref() == Some(hash.as_str())), now);
        by_agent.insert(a.id.clone(), (a.cli.clone(), s));
    }
    // per account
    let mut per: HashMap<String, Vec<&Event>> = accounts.iter().map(|(id, _)| (id.clone(), Vec::new())).collect();
    let clis: HashSet<&String> = accounts.iter().map(|(_, cli)| cli).collect();
    for cli in clis {
        let mut by_folder: HashMap<String, Vec<&super::accounts::Use>> = HashMap::new();
        for u in uses.iter().filter(|u| &u.cli == cli) {
            for k in [folder_key(&u.folder), hashed(&u.folder)] {
                by_folder.entry(k).or_default().push(u);
            }
        }
        let fallback = format!("default-{cli}");
        for e in raw.events(cli) {
            let found = e.folder.as_ref().and_then(|f| by_folder.get(f)).and_then(|list| list.iter().find(|u| e.t >= u.from && e.t <= u.to.unwrap_or(i64::MAX / 2) + 60_000));
            per.entry(found.map(|u| u.account.clone()).unwrap_or_else(|| fallback.clone())).or_default().push(e);
        }
    }
    let by_account = per.into_iter().map(|(id, list)| (id, summarize(list.into_iter(), now))).collect();
    UsageView { generated_at: raw.generated_at, tools, by_agent, by_account }
}

// ---------- on the UI thread ----------

type Done = Box<dyn FnOnce(Rc<UsageView>)>;

thread_local! {
    static WAITING: RefCell<Vec<Done>> = RefCell::new(Vec::new());
    static LAST: RefCell<Option<Rc<UsageView>>> = const { RefCell::new(None) };
}

/// The last usage read (None before the first [`refresh`] finished).
pub fn last() -> Option<Rc<UsageView>> {
    LAST.with(|l| l.borrow().clone())
}

/// Reads the usage in a thread and calls `done` on the UI thread. Call on the UI thread.
pub fn refresh(done: impl FnOnce(Rc<UsageView>) + 'static) {
    let first = WAITING.with(|w| {
        let mut w = w.borrow_mut();
        w.push(Box::new(done));
        w.len() == 1
    });
    if !first {
        return; // a read is on its way: it answers every waiting caller
    }
    let (agents, accounts) = crate::app::with(|a| {
        let agents: Vec<AgentRef> = a
            .agents
            .iter()
            .map(|g| {
                let kind = g.kind();
                let cli = if kind == "none" { a.manager.started_as.get(&g.id()).cloned().unwrap_or_default() } else { kind };
                AgentRef { id: g.id(), cli, folder: g.folder() }
            })
            .collect();
        let accounts: Vec<(String, String)> = super::accounts::list(&a.store, None).iter().map(|x| (super::accounts::str_of(x, "id").to_string(), super::accounts::str_of(x, "cli").to_string())).collect();
        (agents, accounts)
    });
    let installed = installed_clis();
    std::thread::spawn(move || {
        let raw = read_raw();
        let uses = super::accounts::uses();
        let v = view(&raw, &agents, &installed, &uses, &accounts);
        crate::rt::post(move || {
            let v = Rc::new(v);
            LAST.with(|l| *l.borrow_mut() = Some(v.clone()));
            let waiting = WAITING.with(|w| std::mem::take(&mut *w.borrow_mut()));
            for f in waiting {
                f(v.clone());
            }
        });
    });
}

/// Which CLIs are installed (as Settings > Agent CLIs last found them; else a PATH lookup).
pub fn installed_clis() -> HashMap<String, bool> {
    let known = crate::views::settings::found_clis();
    USAGE_TOOLS
        .iter()
        .map(|k| {
            let v = match known.as_ref().and_then(|m| m.get(*k)) {
                Some(f) => f.path.is_some(),
                None => crate::agents::which(k).is_some(),
            };
            (k.to_string(), v)
        })
        .collect()
}

// ---------- what it looks like ----------

/// 1234 -> "1.2k", 12_345_678 -> "12.3M" (legacy fmtTokens).
pub fn fmt_tokens(n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    if n < 1000 {
        return n.to_string();
    }
    let (div, unit) = if n >= 1_000_000_000 { (1e9, "B") } else if n >= 1_000_000 { (1e6, "M") } else { (1e3, "k") };
    let v = n as f64 / div;
    if v >= 100.0 {
        format!("{}{unit}", v.round())
    } else {
        let s = format!("{v:.1}");
        format!("{}{unit}", s.strip_suffix(".0").unwrap_or(&s))
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "12.3k tokens in 40 responses\ninput 1k · output 2k · cache 9k"
pub fn breakdown(w: &Window) -> String {
    format!("{} tokens in {} responses\ninput {} · output {} · cache {}", fmt_tokens(w.total), w.requests, fmt_tokens(w.input), fmt_tokens(w.output), fmt_tokens(w.cache))
}

/// One "label / value" cell, as Raven XML.
pub fn cell_xml(label: &str, w: &Window) -> String {
    let esc = crate::ui::esc;
    format!(
        r#"<Border Class="card" Padding="6,3" Tooltip="{tip}"><VBox Spacing="0"><Label Class="muted" Text="{label}" TextSize="10"/><Label Text="{value}" TextSize="13"/></VBox></Border>"#,
        tip = esc(&format!("{label}: {}", breakdown(w))),
        label = esc(label),
        value = esc(&fmt_tokens(w.total))
    )
}

/// The tooltip of a cell of the Accounts menu ("5h: 12,345 tokens in 3 responses").
pub fn plain_tip(label: &str, w: &Window) -> String {
    format!("{label}: {} tokens in {} responses", thousands(w.total), w.requests)
}

fn limit_bar_xml(label: &str, l: &Option<PlanWindow>) -> String {
    let Some(l) = l else { return String::new() };
    let esc = crate::ui::esc;
    let reset = l.resets_at.is_some_and(|r| r <= now_ms());
    let pct = if reset { 0.0 } else { l.used_percent.round().min(100.0) };
    let win = match l.window_minutes {
        Some(m) if m >= 1440.0 => format!("{}d", (m / 1440.0).round()),
        Some(m) => format!("{}h", (m / 60.0).round()),
        None => label.to_string(),
    };
    let when = if reset { "window has reset since".to_string() } else { l.resets_at.map(|r| format!("resets {}", super::time::long_when(r))).unwrap_or_default() };
    let tip = format!("Plan limit, {win} window: {pct}% used{}", if when.is_empty() { String::new() } else { format!(", {when}") });
    format!(
        r#"<HBox Spacing="6" Tooltip="{tip}"><Label Class="muted" Text="{win}" Width="28"/><ProgressBar Value="{v}" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="{cls}" Text="{txt}" Width="38"/></HBox>"#,
        tip = esc(&tip),
        win = esc(&win),
        v = pct / 100.0,
        cls = if pct >= 90.0 { "bad" } else { "dim" },
        txt = if reset { "–".to_string() } else { format!("{pct}%") }
    )
}

fn label_of(key: &str) -> (&'static str, &'static str) {
    crate::agents::agent_type(key).map(|t| (t.label, t.color)).unwrap_or(("", "#94a3b8"))
}

/// The usage panel (one row per CLI that is installed or has left usage logs), as Raven XML for a VBox.
pub fn panel_xml(v: &UsageView) -> String {
    let esc = crate::ui::esc;
    let rows: Vec<&ToolUsage> = v.tools.iter().filter(|t| t.installed || t.summary.last_at.is_some()).collect();
    if rows.is_empty() {
        return r#"<Label Class="muted" Text="No agent CLI is installed yet. Install one in Settings." Wrap="true"/>"#.into();
    }
    let mut out = String::from(r#"<VBox Spacing="10">"#);
    for t in rows {
        let (label, color) = label_of(&t.key);
        let label = if label.is_empty() { t.key.as_str() } else { label };
        out += &format!(
            r#"<VBox Spacing="4"><HBox Spacing="6"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Text="{label}" Slot.Fill="1"/><Label Class="muted" Text="{ago}" Tooltip="Last response logged"/></HBox>"#,
            label = esc(label),
            ago = if t.available { esc(&super::time::ago(t.summary.last_at)) } else { String::new() }
        );
        if !t.available {
            out += &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/></VBox>"#, esc(if t.note.is_empty() { "No usage log found yet." } else { &t.note }));
            continue;
        }
        let s = &t.summary;
        out += &format!(r#"<WrapBox Spacing="4">{}{}{}{}</WrapBox>"#, cell_xml("5h", &s.h5), cell_xml("today", &s.today), cell_xml("7d", &s.d7), cell_xml("30d", &s.d30));
        if let Some(rl) = &t.rate_limits {
            out += &limit_bar_xml("5h", &rl.primary);
            out += &limit_bar_xml("week", &rl.secondary);
        }
        if !s.top_models.is_empty() {
            let m = s.top_models.iter().map(|(m, n)| format!("{m} {}", fmt_tokens(*n))).collect::<Vec<_>>().join(" · ");
            out += &format!(r#"<Label Class="muted" Wrap="true" Text="{}" Tooltip="Top models, last 30 days"/>"#, esc(&m));
        }
        out += "</VBox>";
    }
    out += "</VBox>";
    out
}

/// The strip on top of the Workspace dashboard: one tile per CLI with usage (today, 5 h, 7 days) and its plan
/// limits as bars; the full panel (panel_xml) is behind its Details.
pub fn strip_xml(v: &UsageView) -> String {
    let esc = crate::ui::esc;
    let rows: Vec<&ToolUsage> = v.tools.iter().filter(|t| t.available && (t.installed || t.summary.last_at.is_some())).collect();
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from(r#"<WrapBox Spacing="10">"#);
    for t in rows {
        let (label, color) = label_of(&t.key);
        let label = if label.is_empty() { t.key.as_str() } else { label };
        let s = &t.summary;
        let mut bars = String::new();
        if let Some(rl) = &t.rate_limits {
            bars += &limit_bar_xml("5h", &rl.primary);
            bars += &limit_bar_xml("week", &rl.secondary);
        }
        out += &format!(
            r##"<Border Class="card" Padding="12,10" Width="300"><VBox Spacing="6">
  <HBox Spacing="8"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Text="{label}" TextSize="14" Slot.Fill="1"/><Label Class="muted" Text="{ago}" Tooltip="Last response logged"/></HBox>
  <HBox Spacing="14">
    <VBox Spacing="0" Tooltip="{t_today}"><Label Text="{today}" TextSize="18"/><Label Class="muted" Text="today" TextSize="10"/></VBox>
    <VBox Spacing="0" Tooltip="{t_h5}"><Label Text="{h5}" TextSize="18"/><Label Class="muted" Text="5 hours" TextSize="10"/></VBox>
    <VBox Spacing="0" Tooltip="{t_d7}"><Label Text="{d7}" TextSize="18"/><Label Class="muted" Text="7 days" TextSize="10"/></VBox>
  </HBox>
  {bars}
</VBox></Border>"##,
            label = esc(label),
            ago = esc(&super::time::ago(s.last_at)),
            today = esc(&fmt_tokens(s.today.total)),
            h5 = esc(&fmt_tokens(s.h5.total)),
            d7 = esc(&fmt_tokens(s.d7.total)),
            t_today = esc(&format!("today: {}", breakdown(&s.today))),
            t_h5 = esc(&format!("last 5 hours: {}", breakdown(&s.h5))),
            t_d7 = esc(&format!("7 days: {}", breakdown(&s.d7))),
        );
    }
    out += "</WrapBox>";
    out
}

/// A short pill for an agent card: today's tokens in its folder ("12.3k today"), with its tooltip.
pub fn agent_pill(v: &UsageView, agent_id: &str) -> Option<(String, String)> {
    let (_, s) = v.by_agent.get(agent_id)?;
    (s.today.total > 0).then(|| (format!("{} today", fmt_tokens(s.today.total)), format!("Today in this folder: {}", breakdown(&s.today))))
}

/// The Usage rows of an agent's Info tab: (label, value).
pub fn agent_rows(v: &UsageView, agent_id: &str, agent_type: &str) -> Vec<(String, String)> {
    let Some((_, u)) = v.by_agent.get(agent_id) else {
        return match v.tool(agent_type) {
            Some(t) if !t.available && !t.note.is_empty() => vec![("Usage".into(), t.note.clone())],
            _ => vec![],
        };
    };
    let w = |label: &str, x: &Window| (format!("Usage, {label}"), format!("{} tokens · {} responses (in {}, out {}, cache {})", fmt_tokens(x.total), x.requests, fmt_tokens(x.input), fmt_tokens(x.output), fmt_tokens(x.cache)));
    vec![
        w("last 5 hours", &u.h5),
        w("today", &u.today),
        w("7 days", &u.d7),
        w("30 days", &u.d30),
        ("Last used".into(), match u.last_at { Some(t) => format!("{} · {}", super::time::ago(Some(t)), super::time::long_when(t)), None => "not in the last 30 days".into() }),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn tokens() {
        assert_eq!(super::fmt_tokens(999), "999");
        assert_eq!(super::fmt_tokens(1000), "1k");
        assert_eq!(super::fmt_tokens(12_345), "12.3k");
        assert_eq!(super::fmt_tokens(123_456), "123k");
        assert_eq!(super::fmt_tokens(2_500_000), "2.5M");
    }
}

#[cfg(test)]
mod live {
    /// Reads this machine's logs (read-only) and prints the totals: `cargo test -- --ignored --nocapture usage_live`.
    #[test]
    #[ignore]
    fn usage_live() {
        let t0 = std::time::Instant::now();
        let raw = super::read_raw();
        let first = t0.elapsed();
        let v = super::view(&raw, &[], &Default::default(), &[], &[("default-claude".into(), "claude".into())]);
        for t in &v.tools {
            println!("{} available={} events={} today={} 30d={} last={:?} top={:?} limits={:?} {}", t.key, t.available, raw.events(&t.key).len(), t.summary.today.total, t.summary.d30.total, t.summary.last_at, t.summary.top_models, t.rate_limits.as_ref().map(|r| (r.primary.as_ref().map(|p| p.used_percent), r.secondary.as_ref().map(|p| p.used_percent))), t.note);
        }
        println!("by account: {:?}", v.by_account.get("default-claude").map(|s| s.today.total));
        let t1 = std::time::Instant::now();
        super::reader().lock().last = None;
        let _ = super::read_raw();
        println!("first read {first:?}, again {:?}", t1.elapsed());
    }
}
