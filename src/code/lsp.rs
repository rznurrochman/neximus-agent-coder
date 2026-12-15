//! Language servers for the editors of the agent window: one server per (server, project root), spoken to in
//! JSON-RPC over its stdio from two threads (a writer and a reader; what the reader gets is handled on the UI
//! thread). Each attached editor is a document of its server (full text sync): diagnostics become Raven markers,
//! completion feeds Raven's proposals, Ctrl + pointer rest (or Alt+H) shows the hover text, F12 / Ctrl+click goes
//! to the definition, F2 renames a symbol and Shift+Alt+F formats the document.
//!
//! The workspace calls `attach` when a file opens in an editor, `changed` after each change, `saved` and `detach`.
//! Every editor is attached (even without a server): the Code menu uses that to apply replacements to the text of
//! open editors instead of the file on disk.
use crate::os::posix::libc;
use super::{edits, jsonrpc, pos, servers, uri};
use crate::rt;
use crate::ui;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{c_void, CString};
use std::io::{BufRead, Read, Write};
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Opens `rel` of `folder` at a 1-based line in the agent window (wired by the workspace).
pub type OpenFn = fn(&str, &str, usize);

type Reply = Box<dyn FnOnce(Result<Value, String>)>;

struct Server {
    name: &'static str,
    root: PathBuf,
    /// the project folder of the first document (to name the files of its diagnostics)
    folder: String,
    tx: Option<mpsc::Sender<Vec<u8>>>,
    pid: u32,
    exited: Arc<std::sync::atomic::AtomicBool>,
    next_id: i64,
    ready: bool,
    stopping: bool,
    queue: Vec<Value>,
    caps: Value,
    pending: HashMap<i64, Reply>,
    progress: BTreeMap<String, String>,
    stderr: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct Completion {
    line: i32,
    start: i32,
    prefix: Option<String>,
    items: Vec<(String, String, String)>,
}

struct Doc {
    folder: String,
    rel: String,
    path: PathBuf,
    uri: String,
    lang: &'static str,
    server: Option<u32>,
    version: i64,
    sent: String,
    dirty_at: Option<Instant>,
    /// (line, from byte, to byte, text) of the last hover answer
    hover: Option<(i32, i32, i32, CString)>,
    completion: Option<Completion>,
    completing: Option<(i32, i32)>,
}

#[derive(Clone, Debug)]
pub struct Diag {
    /// 0-based, LSP positions
    pub start: (u32, u32),
    pub end: (u32, u32),
    /// 1 error, 2 warning, 3 information, 4 hint
    pub severity: u8,
    pub message: String,
    pub source: String,
}

struct FileDiags {
    path: PathBuf,
    server: u32,
    diags: Vec<Diag>,
}

#[derive(Default)]
struct Pointer {
    editor: Rid,
    line: i32,
    col: i32,
    since: Option<Instant>,
    ctrl: bool,
    x: f32,
    y: f32,
    asked: bool,
    ctrl_click: bool,
}

#[derive(Default)]
struct St {
    servers: HashMap<u32, Server>,
    by_key: HashMap<(&'static str, PathBuf), u32>,
    next_server: u32,
    docs: HashMap<Rid, Doc>,
    diags: BTreeMap<String, FileDiags>,
    told_missing: HashSet<&'static str>,
    ticking: bool,
    ticks: u64,
    open: Option<OpenFn>,
    listener: Option<std::rc::Rc<dyn Fn()>>,
    pointer: Pointer,
    popup: Rid,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static COMMANDS: std::cell::Cell<Option<CommandFn>> = const { std::cell::Cell::new(None) };
    static EXTRA: std::cell::Cell<Option<ExtraFn>> = const { std::cell::Cell::new(None) };
}

/// Runs an editor command that is not the language server's alone (src/views/editor_cmds.rs): "menu" (a right
/// click at x, y of the window), "format", "format-selection", "occurrences", "symbols", "quickfix", "ai",
/// "references", "peek", "palette".
pub type CommandFn = fn(Rid, &str, f32, f32);
/// Proposals of the project itself for a completion (the index of its symbols, its patterns, the snippets):
/// (editor, typed prefix, project folder, file relative to it, the line before the cursor) → (label, detail, insert).
pub type ExtraFn = fn(Rid, &str, &str, &str, &str) -> Vec<(String, String, String)>;

pub fn set_command_handler(f: CommandFn) {
    COMMANDS.with(|c| c.set(Some(f)));
}

pub fn set_extra_completion(f: ExtraFn) {
    EXTRA.with(|c| c.set(Some(f)));
}

fn command(editor: Rid, name: &'static str, x: f32, y: f32) {
    if let Some(f) = COMMANDS.with(|c| c.get()) {
        rt::later(0.0, move || f(editor, name, x, y));
    }
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

fn notify() {
    if let Some(f) = st(|s| s.listener.clone()) {
        f();
    }
}

// ---------- the public API ----------

#[allow(dead_code)] // called by the workspace
pub fn set_open_handler(f: OpenFn) {
    st(|s| s.open = Some(f));
}

/// Called when diagnostics or the state of a server change (the Problems tab).
pub fn set_listener(f: impl Fn() + 'static) {
    st(|s| s.listener = Some(std::rc::Rc::new(f)));
}

/// Opens a place in the agent window through the handler of the workspace. False when none is wired.
pub fn open_location(folder: &str, rel: &str, line: usize) -> bool {
    match st(|s| s.open) {
        Some(f) => {
            f(folder, rel, line);
            true
        }
        None => false,
    }
}

/// A file opened in `editor`: `root` is the agent's folder, `rel` the file in it.
pub fn attach(editor: Rid, root: &str, rel: &str) {
    if st(|s| s.docs.contains_key(&editor)) {
        detach(editor);
    }
    let path = if rel.starts_with('/') { PathBuf::from(rel) } else { Path::new(root).join(rel) };
    let mut doc = Doc {
        folder: root.trim_end_matches('/').to_string(),
        rel: rel.to_string(),
        uri: uri::from_path(&path),
        path: path.clone(),
        lang: "",
        server: None,
        version: 1,
        sent: String::new(),
        dirty_at: None,
        hover: None,
        completion: None,
        completing: None,
    };
    // the same file in a second editor gets its markers but no document of its own (one didOpen per file)
    let twice = st(|s| s.docs.values().any(|d| d.uri == doc.uri && d.server.is_some()));
    let lang = servers::language_of(rel).filter(|_| !twice && path.is_absolute());
    let server = lang.and_then(|(_, spec)| server_for(spec, Path::new(root), &path));
    if let (Some((lang, _)), Some(sid)) = (lang, server) {
        doc.lang = lang;
        doc.server = Some(sid);
        doc.sent = ui::editor_text(editor);
        let open = jsonrpc::notification("textDocument/didOpen", json!({ "textDocument": { "uri": doc.uri, "languageId": lang, "version": 1, "text": doc.sent } }));
        st(|s| {
            if let Some(sv) = s.servers.get_mut(&sid) {
                if sv.folder.is_empty() {
                    sv.folder = doc.folder.clone();
                }
            }
        });
        send(sid, open);
    }
    // every editor: the right-click menu, the commands' keys and the project's own proposals work without a server
    hook_editor(editor);
    // the index of the project's symbols (built once per folder, in the background)
    if path.is_absolute() && !root.is_empty() {
        let _ = super::index::for_root(Path::new(root));
    }
    let uri = doc.uri.clone();
    st(|s| s.docs.insert(editor, doc));
    // diagnostics that came before the file was opened
    apply_markers_for(&uri);
    ensure_ticking();
}

/// The text of `editor` changed (the didChange goes out a moment later).
#[allow(dead_code)] // called by the workspace
pub fn changed(editor: Rid) {
    let Some(sid) = st(|s| {
        let d = s.docs.get_mut(&editor)?;
        d.dirty_at = Some(Instant::now());
        d.hover = None;
        d.server
    }) else {
        return;
    };
    let (line, col) = cursor(editor);
    let text = line_text(editor, line);
    let (start, _) = word_at(&text, col.max(0) as usize);
    let chars: Vec<String> = st(|s| {
        if let Some(d) = s.docs.get_mut(&editor) {
            if d.completion.as_ref().is_some_and(|c| c.line != line || c.start != start as i32) {
                d.completion = None;
            }
        }
        s.servers.get(&sid).and_then(|sv| sv.caps.pointer("/completionProvider/triggerCharacters")?.as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect())).unwrap_or_default()
    });
    let before = text.get(..col.max(0) as usize).and_then(|t| t.chars().last());
    if let Some(c) = before {
        if chars.iter().any(|t| t.chars().last() == Some(c)) {
            request_completion(editor, line, col, None);
        }
    }
}

#[allow(dead_code)] // called by the workspace
pub fn saved(editor: Rid) {
    // the project index follows the saved file (its proposals and patterns)
    if let Some((folder, path)) = st(|s| s.docs.get(&editor).map(|d| (d.folder.clone(), d.path.clone()))) {
        if let Some(ix) = super::index::existing(Path::new(&folder)) {
            let text = ui::editor_text(editor);
            std::thread::spawn(move || ix.update_file(&path, &text));
        }
    }
    flush(editor);
    let Some((sid, uri, text)) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.server?, d.uri.clone(), d.sent.clone())))) else { return };
    let include = st(|s| s.servers.get(&sid).map(|sv| sv.caps.pointer("/textDocumentSync/save/includeText").and_then(Value::as_bool).unwrap_or(false)).unwrap_or(false));
    let mut params = json!({ "textDocument": { "uri": uri } });
    if include {
        params["text"] = json!(text);
    }
    send(sid, jsonrpc::notification("textDocument/didSave", params));
}

pub fn detach(editor: Rid) {
    let Some(doc) = st(|s| s.docs.remove(&editor)) else { return };
    if let Some(sid) = doc.server {
        send(sid, jsonrpc::notification("textDocument/didClose", json!({ "textDocument": { "uri": doc.uri } })));
    }
    notify();
}

/// The editors open in the agent window with the file each shows.
#[allow(dead_code)] // called by the workspace
pub fn open_editors() -> Vec<(Rid, PathBuf)> {
    st(|s| s.docs.iter().map(|(e, d)| (*e, d.path.clone())).collect())
}

pub fn editor_for(path: &Path) -> Option<Rid> {
    st(|s| s.docs.iter().find(|(_, d)| d.path == path).map(|(e, _)| *e)).filter(|e| unsafe { Rwidget_is_valid(*e) } != 0)
}

/// Replaces the text of an editor as an edit of the user (it can be undone, the workspace sees the change).
pub fn replace_editor_text(editor: Rid, text: &str) {
    let (line, col) = cursor(editor);
    unsafe {
        Rtext_editor_select_all(editor);
        Rtext_editor_insert_text(editor, cstr(text).as_ptr());
        Rtext_editor_set_cursor(editor, line, col);
        Rtext_editor_scroll_to_line(editor, line);
    }
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub folder: String,
    pub rel: String,
    pub path: String,
    /// 1-based
    pub line: usize,
    pub col: usize,
    pub severity: u8,
    pub message: String,
    pub source: String,
    pub open: bool,
}

/// Every diagnostic the servers published (hints left out), errors first per file.
pub fn problems() -> Vec<Problem> {
    st(|s| {
        let mut out = Vec::new();
        for f in s.diags.values() {
            let open = s.docs.values().find(|d| d.path == f.path);
            let folder = open.map(|d| d.folder.clone()).or_else(|| s.servers.get(&f.server).map(|sv| sv.folder.clone())).unwrap_or_default();
            let (folder, rel) = split_folder(&folder, &f.path);
            for d in &f.diags {
                if d.severity >= 4 {
                    continue;
                }
                out.push(Problem {
                    folder: folder.clone(),
                    rel: rel.clone(),
                    path: f.path.to_string_lossy().into_owned(),
                    line: d.start.0 as usize + 1,
                    col: d.start.1 as usize + 1,
                    severity: d.severity,
                    message: d.message.clone(),
                    source: d.source.clone(),
                    open: open.is_some(),
                });
            }
        }
        out.sort_by(|a, b| b.open.cmp(&a.open).then(a.path.cmp(&b.path)).then(a.severity.cmp(&b.severity)).then(a.line.cmp(&b.line)));
        out
    })
}

/// (server, project root, state) of the servers running.
pub fn servers_state() -> Vec<(String, String, String)> {
    st(|s| {
        let mut v: Vec<(String, String, String)> = s
            .servers
            .iter()
            .map(|(id, sv)| {
                let state = if !sv.ready {
                    "starting…".to_string()
                } else if let Some(p) = sv.progress.values().next_back() {
                    p.clone()
                } else {
                    let n = s.docs.values().filter(|d| d.server == Some(*id)).count();
                    format!("ready · {n} open file{}", if n == 1 { "" } else { "s" })
                };
                (sv.name.to_string(), sv.root.to_string_lossy().into_owned(), state)
            })
            .collect();
        v.sort();
        v
    })
}

/// The servers that serve the files of this app, with whether each is installed and how to install it.
pub fn installed() -> Vec<(&'static str, Option<String>, &'static str)> {
    servers::ALL.iter().map(|s| (s.name, servers::find_command(s).map(|c| c.0), s.install)).collect()
}

/// Stops every server and starts them again for the open editors.
pub fn restart() {
    let ids: Vec<u32> = st(|s| s.servers.keys().copied().collect());
    for id in ids {
        stop(id);
    }
    let docs: Vec<(Rid, String, String)> = st(|s| s.docs.iter().map(|(e, d)| (*e, d.folder.clone(), d.rel.clone())).collect());
    st(|s| s.told_missing.clear());
    for (e, folder, rel) in docs {
        if unsafe { Rwidget_is_valid(e) } != 0 {
            attach(e, &folder, &rel);
        }
    }
    notify();
}

/// Asks every server to quit (when the app quits).
#[allow(dead_code)]
pub fn shutdown() {
    let ids: Vec<u32> = st(|s| s.servers.keys().copied().collect());
    for id in ids {
        stop(id);
    }
}

// ---------- servers ----------

fn server_for(spec: &'static servers::Spec, folder: &Path, file: &Path) -> Option<u32> {
    let root = servers::project_root(folder, file, spec.markers);
    if let Some(id) = st(|s| s.by_key.get(&(spec.name, root.clone())).copied()) {
        return Some(id);
    }
    let Some((prog, args)) = servers::find_command(spec) else {
        if st(|s| s.told_missing.insert(spec.name)) {
            // the Dependencies item that installs it (Help opens at it, with its Install button)
            match servers::dep_key(spec.name) {
                Some(key) => crate::views::motion::toast_action(&format!("{} is not installed", spec.name), "Install…", 8.0, move || {
                    unsafe { Raction_fire(cstr(&format!("help.open:dep:{key}")).as_ptr(), R_INVALID_ID) };
                }),
                None => toast_error(&format!("{} is not installed — see Help", spec.name)),
            }
        }
        return None;
    };
    match spawn(spec.name, &prog, &args, &root) {
        Ok(id) => Some(id),
        Err(e) => {
            if st(|s| s.told_missing.insert(spec.name)) {
                toast_error(&format!("{} could not start: {e}", spec.name));
            }
            None
        }
    }
}

fn spawn(name: &'static str, prog: &str, args: &[String], root: &Path) -> Result<u32, String> {
    use crate::os::process::CommandExt;
    let mut cmd = crate::os::process::Command::new(prog);
    cmd.args(args).current_dir(root).stdin(crate::os::process::Stdio::piped()).stdout(crate::os::process::Stdio::piped()).stderr(crate::os::process::Stdio::piped());
    // the server goes away with the app
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exited2 = exited.clone();
    let id = st(|s| {
        s.next_server += 1;
        s.next_server
    });
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        for msg in rx {
            if stdin.write_all(&msg).and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    });
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let l2 = lines.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
            let mut v = l2.lock().unwrap();
            v.push(line);
            if v.len() > 40 {
                v.remove(0);
            }
        }
    });
    std::thread::spawn(move || {
        let mut dec = jsonrpc::Decoder::default();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    dec.push(&buf[..n]);
                    while let Some(m) = dec.next_message() {
                        if let Ok(v) = m {
                            rt::post(move || on_message(id, v));
                        }
                    }
                }
            }
        }
        let status = child.wait().ok().and_then(|s| s.code());
        exited2.store(true, std::sync::atomic::Ordering::SeqCst);
        rt::post(move || on_exit(id, status));
    });
    let root_uri = uri::from_path(root);
    let folder_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "root".into());
    st(|s| {
        s.servers.insert(
            id,
            Server {
                name,
                root: root.to_path_buf(),
                folder: String::new(),
                tx: Some(tx),
                pid,
                exited,
                next_id: 1,
                ready: false,
                stopping: false,
                queue: Vec::new(),
                caps: Value::Null,
                pending: HashMap::new(),
                progress: BTreeMap::new(),
                stderr: lines,
            },
        );
        s.by_key.insert((name, root.to_path_buf()), id);
    });
    let params = json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "Neximus Agent Coder", "version": env!("CARGO_PKG_VERSION") },
        "rootPath": root.to_string_lossy(),
        "rootUri": root_uri,
        "workspaceFolders": [{ "uri": root_uri, "name": folder_name }],
        "capabilities": {
            "general": { "positionEncodings": ["utf-16"] },
            "window": { "workDoneProgress": true, "showMessage": {} },
            "workspace": { "workspaceFolders": true, "configuration": true, "applyEdit": true, "workspaceEdit": { "documentChanges": true } },
            "textDocument": {
                "synchronization": { "didSave": true, "willSave": false, "dynamicRegistration": false },
                "completion": { "completionItem": { "snippetSupport": false, "documentationFormat": ["plaintext", "markdown"] }, "contextSupport": true },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": true },
                "rename": { "prepareSupport": false },
                "formatting": {},
                "publishDiagnostics": { "relatedInformation": false, "versionSupport": false }
            }
        },
        "initializationOptions": null
    });
    let req_id = st(|s| {
        let sv = s.servers.get_mut(&id).unwrap();
        let n = sv.next_id;
        sv.next_id += 1;
        sv.pending.insert(n, Box::new(move |r: Result<Value, String>| initialized(id, r)));
        n
    });
    write(id, &jsonrpc::request(req_id, "initialize", params));
    Ok(id)
}

fn initialized(id: u32, r: Result<Value, String>) {
    match r {
        Ok(v) => {
            let queue = st(|s| {
                let sv = s.servers.get_mut(&id)?;
                sv.caps = v.get("capabilities").cloned().unwrap_or(Value::Null);
                sv.ready = true;
                Some(std::mem::take(&mut sv.queue))
            });
            write(id, &jsonrpc::notification("initialized", json!({})));
            for m in queue.unwrap_or_default() {
                write(id, &m);
            }
        }
        Err(e) => {
            let name = st(|s| s.servers.get(&id).map(|s| s.name)).unwrap_or("The language server");
            toast_error(&format!("{name} did not start: {e}"));
            stop(id);
        }
    }
    notify();
}

fn write(id: u32, msg: &Value) {
    let bytes = jsonrpc::encode(msg);
    st(|s| {
        if let Some(tx) = s.servers.get(&id).and_then(|sv| sv.tx.as_ref()) {
            let _ = tx.send(bytes);
        }
    });
}

/// A notification, sent once the server is initialized.
fn send(id: u32, msg: Value) {
    let ready = st(|s| match s.servers.get_mut(&id) {
        Some(sv) if !sv.ready => {
            sv.queue.push(msg.clone());
            false
        }
        Some(_) => true,
        None => false,
    });
    if ready {
        write(id, &msg);
    }
}

fn request(id: u32, method: &str, params: Value, reply: impl FnOnce(Result<Value, String>) + 'static) {
    let n = st(|s| {
        let sv = s.servers.get_mut(&id)?;
        let n = sv.next_id;
        sv.next_id += 1;
        sv.pending.insert(n, Box::new(reply));
        Some(n)
    });
    match n {
        Some(n) => send(id, jsonrpc::request(n, method, params)),
        None => {}
    }
}

fn stop(id: u32) {
    let Some(sv) = st(|s| {
        let sv = s.servers.get_mut(&id)?;
        sv.stopping = true;
        Some((sv.ready, sv.pid))
    }) else {
        return;
    };
    if sv.0 {
        let n = st(|s| {
            let sv = s.servers.get_mut(&id).unwrap();
            let n = sv.next_id;
            sv.next_id += 1;
            n
        });
        write(id, &jsonrpc::request(n, "shutdown", Value::Null));
        write(id, &jsonrpc::notification("exit", Value::Null));
    }
    // the writer thread ends when the channel closes: stdin closes and the server quits
    let removed = st(|s| {
        let sv = s.servers.remove(&id)?;
        s.by_key.retain(|_, v| *v != id);
        for d in s.docs.values_mut() {
            if d.server == Some(id) {
                d.server = None;
            }
        }
        s.diags.retain(|_, f| f.server != id);
        Some(sv)
    });
    if let Some(mut sv) = removed {
        let tx = sv.tx.take();
        let (pid, exited) = (sv.pid, sv.exited.clone());
        rt::later(1.5, move || drop(tx));
        // a server that does not quit by itself
        rt::later(4.0, move || {
            if !exited.load(std::sync::atomic::Ordering::SeqCst) && pid > 0 {
                unsafe { crate::os::kill(pid as i32, libc::SIGTERM) };
            }
        });
        for (_, cb) in sv.pending.drain() {
            cb(Err("the server stopped".into()));
        }
    }
    clear_all_markers();
    notify();
}

fn on_exit(id: u32, code: Option<i32>) {
    let Some((name, stopping, last)) = st(|s| s.servers.get(&id).map(|sv| (sv.name, sv.stopping, sv.stderr.lock().map(|l| l.last().cloned().unwrap_or_default()).unwrap_or_default()))) else { return };
    if !stopping {
        let code = code.map(|c| format!(" (exit {c})")).unwrap_or_default();
        toast_error(&format!("{name} stopped{code}{}", if last.is_empty() { String::new() } else { format!(": {}", last.chars().take(160).collect::<String>()) }));
    }
    stop(id);
}

fn on_message(id: u32, msg: Value) {
    match jsonrpc::classify(msg) {
        jsonrpc::Kind::Response(n, r) => {
            if let Some(cb) = st(|s| s.servers.get_mut(&id).and_then(|sv| sv.pending.remove(&n))) {
                cb(r);
            }
        }
        jsonrpc::Kind::Request(rid, method, params) => {
            let result = match method.as_str() {
                "workspace/configuration" => Ok(Value::Array(vec![Value::Null; params["items"].as_array().map(|a| a.len()).unwrap_or(0)])),
                "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create" => Ok(Value::Null),
                "window/showMessageRequest" | "window/showDocument" => {
                    if let Some(m) = params["message"].as_str() {
                        toast(m);
                    }
                    Ok(Value::Null)
                }
                "workspace/workspaceFolders" => {
                    let root = st(|s| s.servers.get(&id).map(|sv| sv.root.clone())).unwrap_or_default();
                    Ok(json!([{ "uri": uri::from_path(&root), "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }]))
                }
                "workspace/applyEdit" => {
                    let r = apply_workspace_edit(&params["edit"], false);
                    Ok(json!({ "applied": r.is_ok(), "failureReason": r.err() }))
                }
                _ => Err(()),
            };
            let reply = match result {
                Ok(v) => jsonrpc::response(&rid, v),
                Err(()) => jsonrpc::error_response(&rid, -32601, &format!("{method} is not handled")),
            };
            write(id, &reply);
        }
        jsonrpc::Kind::Notification(method, params) => match method.as_str() {
            "textDocument/publishDiagnostics" => diagnostics(id, &params),
            "window/showMessage" => {
                let name = st(|s| s.servers.get(&id).map(|s| s.name)).unwrap_or("");
                let text = format!("{name}: {}", params["message"].as_str().unwrap_or(""));
                match params["type"].as_i64() {
                    Some(1) => toast_error(&text),
                    Some(2) => toast(&text),
                    _ => {}
                }
            }
            "$/progress" => {
                let token = params["token"].to_string();
                let v = &params["value"];
                st(|s| {
                    let Some(sv) = s.servers.get_mut(&id) else { return };
                    match v["kind"].as_str() {
                        Some("end") => {
                            sv.progress.remove(&token);
                        }
                        Some(k) => {
                            let prev = sv.progress.get(&token).cloned().unwrap_or_default();
                            let title = v["title"].as_str().map(String::from).unwrap_or_else(|| prev.split(" · ").next().unwrap_or("").to_string());
                            let mut text = title;
                            if let Some(m) = v["message"].as_str() {
                                text = format!("{text} · {m}");
                            }
                            if let Some(p) = v["percentage"].as_u64() {
                                text = format!("{text} {p}%");
                            }
                            if k == "begin" || k == "report" {
                                sv.progress.insert(token, text);
                            }
                        }
                        None => {}
                    }
                });
                notify();
            }
            _ => {}
        },
        jsonrpc::Kind::Invalid => {}
    }
}

// ---------- documents ----------

fn ensure_ticking() {
    if st(|s| std::mem::replace(&mut s.ticking, true)) {
        return;
    }
    rt::every(0.1, || {
        tick();
        true
    });
}

fn tick() {
    // editors destroyed without a detach (their tab closed with the agent window): close their documents
    let gone: Vec<Rid> = st(|s| {
        s.ticks += 1;
        if s.ticks % 10 != 0 {
            return Vec::new();
        }
        s.docs.keys().copied().filter(|e| unsafe { Rwidget_is_valid(*e) } == 0).collect()
    });
    for e in gone {
        detach(e);
    }
    let due: Vec<Rid> = st(|s| s.docs.iter().filter(|(_, d)| d.dirty_at.is_some_and(|t| t.elapsed() > Duration::from_millis(300))).map(|(e, _)| *e).collect());
    for e in due {
        flush(e);
    }
    // Ctrl and the pointer resting on a word: ask what it is
    let ask = st(|s| {
        let p = &mut s.pointer;
        if p.ctrl && !p.asked && p.since.is_some_and(|t| t.elapsed() > Duration::from_millis(450)) && p.line >= 0 {
            p.asked = true;
            Some((p.editor, p.line, p.col))
        } else {
            None
        }
    });
    if let Some((e, l, c)) = ask {
        hover_at(e, l, c, true);
    }
}

/// Sends the text of an editor if it changed since it was last sent.
fn flush(editor: Rid) {
    if unsafe { Rwidget_is_valid(editor) } == 0 {
        return detach(editor);
    }
    let Some(sid) = st(|s| {
        let d = s.docs.get_mut(&editor)?;
        d.dirty_at = None;
        d.server
    }) else {
        return;
    };
    let text = ui::editor_text(editor);
    let msg = st(|s| {
        let d = s.docs.get_mut(&editor)?;
        if d.sent == text {
            return None;
        }
        d.version += 1;
        d.sent = text;
        Some(jsonrpc::notification("textDocument/didChange", json!({ "textDocument": { "uri": d.uri, "version": d.version }, "contentChanges": [{ "text": d.sent }] })))
    });
    if let Some(m) = msg {
        send(sid, m);
    }
}

fn cursor(editor: Rid) -> (i32, i32) {
    let (mut l, mut c) = (0, 0);
    unsafe { Rtext_editor_get_cursor(editor, &mut l, &mut c) };
    (l, c)
}

fn line_text(editor: Rid, line: i32) -> String {
    let p = unsafe { Rtext_editor_get_line(editor, line) };
    if p.is_null() {
        String::new()
    } else {
        unsafe { text(p) }
    }
}

/// (uri, server, LSP position) of a place of an editor, after its text was sent.
fn place(editor: Rid, line: i32, col: i32) -> Option<(String, u32, Value)> {
    flush(editor);
    let (uri, sid) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.uri.clone(), d.server?))))?;
    let lt = line_text(editor, line);
    let ch = pos::byte_to_utf16(&lt, col.max(0) as usize);
    Some((uri.clone(), sid, json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": ch } })))
}

fn has_cap(sid: u32, cap: &str) -> bool {
    st(|s| s.servers.get(&sid).map(|sv| sv.caps.get(cap).is_some_and(|v| !v.is_null() && v != &Value::Bool(false))).unwrap_or(false))
}

fn server_name(sid: u32) -> &'static str {
    st(|s| s.servers.get(&sid).map(|sv| sv.name)).unwrap_or("The language server")
}

/// The word around a byte column: (from, to).
fn word_at(line: &str, col: usize) -> (usize, usize) {
    let is_w = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let col = col.min(line.len());
    let mut a = col;
    while a > 0 {
        let Some(c) = line[..a].chars().last() else { break };
        if !is_w(c) {
            break;
        }
        a -= c.len_utf8();
    }
    let mut b = col;
    while b < line.len() {
        let Some(c) = line[b..].chars().next() else { break };
        if !is_w(c) {
            break;
        }
        b += c.len_utf8();
    }
    (a, b)
}

// ---------- diagnostics ----------

fn diagnostics(sid: u32, params: &Value) {
    let Some(u) = params["uri"].as_str() else { return };
    let Some(path) = uri::to_path(u) else { return };
    let list: Vec<Diag> = params["diagnostics"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    let (start, end) = edits::range(&d["range"])?;
                    Some(Diag {
                        start,
                        end,
                        severity: d["severity"].as_u64().unwrap_or(1) as u8,
                        message: d["message"].as_str().unwrap_or("").to_string(),
                        source: match (d["source"].as_str(), d["code"].as_str().map(String::from).or_else(|| d["code"].as_i64().map(|c| c.to_string()))) {
                            (Some(s), Some(c)) => format!("{s} {c}"),
                            (Some(s), None) => s.to_string(),
                            (None, Some(c)) => c,
                            _ => String::new(),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // the URI the server uses may differ from ours in its escapes: key by our form of the path
    let key = uri::from_path(&path);
    st(|s| {
        if list.is_empty() {
            s.diags.remove(&key);
        } else {
            s.diags.insert(key.clone(), FileDiags { path, server: sid, diags: list });
        }
    });
    apply_markers_for(&key);
    notify();
}

fn apply_markers_for(uri: &str) {
    let editors: Vec<Rid> = st(|s| s.docs.iter().filter(|(_, d)| d.uri == uri).map(|(e, _)| *e).collect());
    let diags = st(|s| s.diags.get(uri).map(|f| f.diags.clone())).unwrap_or_default();
    for e in editors {
        if unsafe { Rwidget_is_valid(e) } == 0 {
            continue;
        }
        unsafe { Rtext_editor_clear_markers(e) };
        for d in &diags {
            let kind = match d.severity {
                1 => R_MARKER_ERROR,
                2 => R_MARKER_WARNING,
                3 => R_MARKER_INFO,
                _ => continue,
            };
            let lt = line_text(e, d.start.0 as i32);
            let from = pos::utf16_to_byte(&lt, d.start.1);
            let mut to = if d.end.0 == d.start.0 { pos::utf16_to_byte(&lt, d.end.1) as i32 } else { -1 };
            if to >= 0 && to as usize <= from {
                // an empty range: the word there, else the next character, else the end of the line
                let (a, b) = word_at(&lt, from);
                to = if b > from && a <= from { b as i32 } else { lt[from..].chars().next().map(|c| (from + c.len_utf8()) as i32).unwrap_or(-1) };
            }
            let msg = if d.source.is_empty() { d.message.clone() } else { format!("{}  ({})", d.message, d.source) };
            unsafe { Rtext_editor_add_marker(e, d.start.0 as i32, from as i32, to, kind, cstr(&msg).as_ptr()) };
        }
    }
}

fn clear_all_markers() {
    let editors: Vec<Rid> = st(|s| s.docs.keys().copied().collect());
    for e in editors {
        if unsafe { Rwidget_is_valid(e) } != 0 {
            unsafe { Rtext_editor_clear_markers(e) };
        }
    }
}

// ---------- the editor's callbacks ----------

fn hook_editor(editor: Rid) {
    unsafe {
        Rtext_editor_set_completion_callback(editor, Some(completion_cb), std::ptr::null_mut());
        Rtext_editor_set_hover_callback(editor, Some(hover_cb), std::ptr::null_mut());
        Rwidget_set_event_callback(editor, Some(event_cb), std::ptr::null_mut());
    }
}

unsafe extern "C" fn completion_cb(editor: Rid, prefix: *const c_char, _d: *mut c_void) {
    let prefix = text(prefix);
    let (line, col) = cursor(editor);
    let start = col - prefix.len() as i32;
    if let Some(extra) = EXTRA.with(|c| c.get()) {
        let lt = line_text(editor, line);
        let before = lt.get(..(col.max(0) as usize).min(lt.len())).unwrap_or("").to_string();
        let (folder, rel) = st(|s| s.docs.get(&editor).map(|d| (d.folder.clone(), d.rel.clone()))).unwrap_or_default();
        for (t, detail, insert) in extra(editor, &prefix, &folder, &rel, &before) {
            add_proposal(editor, &t, &detail, &insert);
        }
    }
    let cached = st(|s| {
        let d = s.docs.get(&editor)?;
        let c = d.completion.as_ref()?;
        (c.line == line && c.start == start && c.prefix.as_ref().is_none_or(|p| *p == prefix)).then(|| c.items.clone())
    });
    match cached {
        Some(items) => {
            for (t, detail, insert) in items {
                add_proposal(editor, &t, &detail, &insert);
            }
        }
        None => {
            // not known yet: ask, and show the list again when the answer comes
            if !prefix.is_empty() {
                rt::later(0.0, move || request_completion(editor, line, col, Some(prefix)));
            }
        }
    }
}

/// One proposal of a completion (the C strings live until Raven has copied them).
unsafe fn add_proposal(editor: Rid, label: &str, detail: &str, insert: &str) {
    let (l, d, i) = (cstr(label), cstr(detail), cstr(insert));
    Rtext_editor_add_completion_insert(editor, l.as_ptr(), if detail.is_empty() { std::ptr::null() } else { d.as_ptr() }, i.as_ptr());
}

const KINDS: &[&str] = &[
    "", "text", "method", "function", "constructor", "field", "variable", "class", "interface", "module", "property", "unit", "value", "enum", "keyword", "snippet", "color", "file", "reference", "folder",
    "enum member", "constant", "struct", "event", "operator", "type parameter",
];

fn request_completion(editor: Rid, line: i32, col: i32, typed: Option<String>) {
    let lt = line_text(editor, line);
    let (start, _) = word_at(&lt, col.max(0) as usize);
    let start = start as i32;
    let busy = st(|s| {
        let d = s.docs.get_mut(&editor)?;
        if d.completing == Some((line, start)) {
            return Some(true);
        }
        d.completing = Some((line, start));
        Some(false)
    });
    if busy != Some(false) {
        return;
    }
    let Some((_, sid, params)) = place(editor, line, col) else { return };
    if !has_cap(sid, "completionProvider") {
        return;
    }
    request(sid, "textDocument/completion", params, move |r| {
        st(|s| {
            if let Some(d) = s.docs.get_mut(&editor) {
                d.completing = None;
            }
        });
        let Ok(v) = r else { return };
        let incomplete = v["isIncomplete"].as_bool().unwrap_or(false);
        let arr = if v.is_array() { v.as_array().cloned() } else { v["items"].as_array().cloned() }.unwrap_or_default();
        let mut items: Vec<(String, String, String, String)> = arr
            .iter()
            .filter_map(|it| {
                let label = it["label"].as_str()?.trim().to_string();
                let filter = it["filterText"].as_str().map(|f| f.trim().to_string()).unwrap_or_else(|| label.clone());
                let mut insert = it["textEdit"]["newText"].as_str().or(it["insertText"].as_str()).unwrap_or(&label).to_string();
                if it["insertTextFormat"].as_i64() == Some(2) {
                    insert = super::snippets::expand(&insert, &BTreeMap::new(), &|_| None);
                }
                let shown = if label.starts_with(&filter) { label.clone() } else { filter.clone() };
                let kind = it["kind"].as_u64().and_then(|k| KINDS.get(k as usize)).copied().unwrap_or("");
                let detail = it["detail"].as_str().map(|d| d.lines().next().unwrap_or("").chars().take(60).collect::<String>()).filter(|d| !d.is_empty()).unwrap_or_else(|| kind.to_string());
                let sort = it["sortText"].as_str().unwrap_or(&label).to_string();
                Some((sort, shown, detail, insert))
            })
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.truncate(300);
        if items.is_empty() {
            return;
        }
        let (l2, c2) = cursor(editor);
        st(|s| {
            if let Some(d) = s.docs.get_mut(&editor) {
                d.completion = Some(Completion { line, start, prefix: if incomplete { typed.clone() } else { None }, items: items.into_iter().map(|i| (i.1, i.2, i.3)).collect() });
            }
        });
        if l2 == line && c2 >= start && unsafe { Rwidget_is_valid(editor) } != 0 {
            unsafe { Rtext_editor_show_completions(editor) };
        }
    });
}

unsafe extern "C" fn hover_cb(editor: Rid, line: c_int, column: c_int, _d: *mut c_void) -> *const c_char {
    let ptr = st(|s| {
        let p = &mut s.pointer;
        if p.editor != editor || p.line != line || p.col != column {
            p.editor = editor;
            p.line = line;
            p.col = column;
            p.since = Some(Instant::now());
            p.asked = false;
        }
        let d = s.docs.get(&editor)?;
        let (l, a, b, t) = d.hover.as_ref()?;
        (*l == line && column >= *a && column < *b).then(|| t.as_ptr())
    });
    ptr.unwrap_or(std::ptr::null())
}

unsafe extern "C" fn event_cb(editor: Rid, e: *const REvent, _d: *mut c_void) -> c_int {
    let e = &*e;
    let m = e.modifiers;
    let ctrl = m & R_MOD_CTRL as u32 != 0;
    let shift = m & R_MOD_SHIFT as u32 != 0;
    let alt = m & R_MOD_ALT as u32 != 0;
    match e.type_ {
        R_EVENT_MOUSE_MOVE => st(|s| {
            s.pointer.x = e.x;
            s.pointer.y = e.y;
            if s.pointer.ctrl != ctrl {
                s.pointer.ctrl = ctrl;
                s.pointer.since = Some(Instant::now());
                s.pointer.asked = false;
            }
        }),
        R_EVENT_MOUSE_LEAVE => st(|s| s.pointer.line = -1),
        R_EVENT_KEY_DOWN => {
            if e.key == R_KEY_LEFT_CTRL || e.key == R_KEY_RIGHT_CTRL {
                st(|s| {
                    s.pointer.ctrl = true;
                    s.pointer.since = Some(Instant::now());
                    s.pointer.asked = false;
                });
                return 0;
            }
            if e.key == R_KEY_F12 && !ctrl && !alt && !shift {
                rt::later(0.0, move || definition(editor));
                return 1;
            }
            if e.key == R_KEY_F12 && alt && !ctrl && !shift {
                command(editor, "peek", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_F12 && shift && !ctrl && !alt {
                command(editor, "references", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_F2 && !ctrl && !alt && !shift {
                rt::later(0.0, move || rename(editor));
                return 1;
            }
            if e.key == R_KEY_F2 && ctrl && !alt && !shift {
                command(editor, "occurrences", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_F && shift && alt && !ctrl {
                command(editor, "format", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_O && ctrl && shift && !alt {
                command(editor, "symbols", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_P && ctrl && shift && !alt {
                command(editor, "palette", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_PERIOD && ctrl && !shift && !alt {
                command(editor, "quickfix", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_BACKSLASH && alt && !ctrl && !shift {
                command(editor, "ai", 0.0, 0.0);
                return 1;
            }
            if e.key == R_KEY_H && alt && !ctrl && !shift {
                let (l, c) = cursor(editor);
                rt::later(0.0, move || hover_at(editor, l, c, false));
                return 1;
            }
            if e.key == R_KEY_ESCAPE {
                close_popup();
            }
        }
        R_EVENT_KEY_UP if e.key == R_KEY_LEFT_CTRL || e.key == R_KEY_RIGHT_CTRL => st(|s| s.pointer.ctrl = false),
        R_EVENT_MOUSE_DOWN => {
            close_popup();
            st(|s| s.pointer.ctrl_click = ctrl && e.button == R_MOUSE_LEFT && e.clicks == 1);
        }
        R_EVENT_MOUSE_UP if e.button == R_MOUSE_RIGHT => {
            // the press placed the caret (outside the selection); the menu opens at the release, as in VS Code
            command(editor, "menu", e.x, e.y);
        }
        R_EVENT_MOUSE_UP => {
            if st(|s| std::mem::take(&mut s.pointer.ctrl_click)) && e.button == R_MOUSE_LEFT {
                // the click placed the cursor on the name
                rt::later(0.0, move || definition(editor));
            }
        }
        _ => {}
    }
    0
}

// ---------- hover ----------

/// The text of a hover answer, as Markdown.
pub fn hover_text(v: &Value) -> String {
    let one = |c: &Value| -> String {
        match c {
            Value::String(s) => s.clone(),
            Value::Object(o) => {
                let val = o.get("value").and_then(Value::as_str).unwrap_or("");
                match o.get("language").and_then(Value::as_str) {
                    Some(lang) => format!("```{lang}\n{val}\n```"),
                    None => val.to_string(),
                }
            }
            _ => String::new(),
        }
    };
    let c = &v["contents"];
    let t = match c {
        Value::Array(a) => a.iter().map(one).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
        _ => one(c),
    };
    t.trim().to_string()
}

fn hover_at(editor: Rid, line: i32, col: i32, from_pointer: bool) {
    let Some((_, sid, params)) = place(editor, line, col) else { return };
    if !has_cap(sid, "hoverProvider") {
        if !from_pointer {
            toast(&format!("{} gives no hover information", server_name(sid)));
        }
        return;
    }
    request(sid, "textDocument/hover", params, move |r| {
        let v = match r {
            Ok(v) if !v.is_null() => v,
            _ => {
                if !from_pointer {
                    toast("Nothing known about this");
                }
                return;
            }
        };
        let md = hover_text(&v);
        if md.is_empty() {
            return;
        }
        let lt = line_text(editor, line);
        let (a, b) = match edits::range(&v["range"]) {
            Some((s, e)) if s.0 as i32 == line => (pos::utf16_to_byte(&lt, s.1), if e.0 == s.0 { pos::utf16_to_byte(&lt, e.1) } else { lt.len() }),
            _ => word_at(&lt, col.max(0) as usize),
        };
        let plain: String = md.lines().filter(|l| !l.starts_with("```")).collect::<Vec<_>>().join("\n");
        let tip = cstr(&plain.chars().take(1500).collect::<String>());
        st(|s| {
            if let Some(d) = s.docs.get_mut(&editor) {
                d.hover = Some((line, a as i32, (b.max(a + 1)) as i32, tip));
            }
        });
        // still resting there (or asked with a key): show it
        let (still, x, y) = st(|s| (s.pointer.editor == editor && s.pointer.line == line && s.pointer.ctrl, s.pointer.x, s.pointer.y));
        if from_pointer && !still {
            return;
        }
        let (x, y) = if from_pointer || st(|s| s.pointer.editor == editor && s.pointer.line >= 0) {
            (x + 8.0, y + 18.0)
        } else {
            let (mut ex, mut ey, mut ew, mut eh) = (0.0, 0.0, 0.0, 0.0);
            unsafe { Rwidget_get_rect(editor, &mut ex, &mut ey, &mut ew, &mut eh) };
            (ex + 48.0, ey + 32.0)
        };
        show_popup(&md, x, y);
    });
}

pub fn show_popup(md: &str, x: f32, y: f32) {
    close_popup();
    let xml = r#"<Border Class="card" Padding="10" MaxWidth="560" MaxHeight="320"><ScrollBox><Label Name="lsp.hover" Wrap="true" Selectable="true" MaxWidth="530"/></ScrollBox></Border>"#;
    let content = widget_from_xml(xml);
    let label = ui::find(content, "lsp.hover");
    let md: String = md.chars().take(6000).collect();
    unsafe {
        Rlabel_set_markdown(label, 1);
        Rlabel_set_text(label, cstr(&md).as_ptr());
        Rpopup_open(crate::app::window(), content, x, y, Some(popup_closed), std::ptr::null_mut());
    }
    st(|s| s.popup = content);
}

unsafe extern "C" fn popup_closed(w: Rid, _r: c_int, _d: *mut c_void) {
    st(|s| {
        if s.popup == w {
            s.popup = R_INVALID_ID;
        }
    });
    rt::later(0.0, move || unsafe {
        if Rwidget_is_valid(w) != 0 {
            Rwidget_destroy(w);
        }
    });
}

fn close_popup() {
    let p = st(|s| s.popup);
    if p != R_INVALID_ID && p != 0 && unsafe { Rwidget_is_valid(p) } != 0 && unsafe { Rpopup_is_open(p) } != 0 {
        unsafe { Rpopup_close(p, 0) };
    }
}

// ---------- definition, rename, format ----------

/// (folder, rel) to give the open handler for a path: inside the folder of the document, else its own folder.
fn split_folder(folder: &str, path: &Path) -> (String, String) {
    if !folder.is_empty() {
        if let Ok(rel) = path.strip_prefix(folder) {
            return (folder.to_string(), rel.to_string_lossy().into_owned());
        }
    }
    let dir = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    (dir, path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

fn definition(editor: Rid) {
    let (line, col) = cursor(editor);
    let Some((_, sid, params)) = place(editor, line, col) else { return };
    if !has_cap(sid, "definitionProvider") {
        return toast(&format!("{} cannot find definitions", server_name(sid)));
    }
    let folder = st(|s| s.docs.get(&editor).map(|d| d.folder.clone())).unwrap_or_default();
    request(sid, "textDocument/definition", params, move |r| {
        let v = match r {
            Ok(v) => v,
            Err(e) => return toast_error(&e),
        };
        let first = if v.is_array() { v.get(0).cloned() } else { Some(v) }.filter(|x| !x.is_null());
        let Some(loc) = first else { return toast("No definition found") };
        let target = loc["targetUri"].as_str().or(loc["uri"].as_str()).unwrap_or("").to_string();
        let range = if loc.get("targetSelectionRange").is_some() { &loc["targetSelectionRange"] } else if loc.get("targetRange").is_some() { &loc["targetRange"] } else { &loc["range"] };
        let Some(path) = uri::to_path(&target) else { return toast("No definition found") };
        let (l, c) = edits::range(range).map(|r| r.0).unwrap_or((0, 0));
        let (f, rel) = split_folder(&folder, &path);
        if let Some(e) = editor_for(&path) {
            if e == editor {
                return goto(e, l, c);
            }
        }
        if !open_location(&f, &rel, l as usize + 1) {
            return toast(&format!("Definition: {}:{}", path.display(), l + 1));
        }
        if let Some(e) = editor_for(&path) {
            goto(e, l, c);
        }
    });
}

fn goto(editor: Rid, line: u32, ch: u32) {
    let lt = line_text(editor, line as i32);
    let col = pos::utf16_to_byte(&lt, ch) as i32;
    unsafe {
        Rtext_editor_set_cursor(editor, line as i32, col);
        Rtext_editor_scroll_to_line(editor, line as i32);
        Rwidget_focus(editor);
    }
}

fn rename(editor: Rid) {
    let (line, col) = cursor(editor);
    let lt = line_text(editor, line);
    let (a, b) = word_at(&lt, col.max(0) as usize);
    let old = lt[a..b].to_string();
    let Some(sid) = st(|s| s.docs.get(&editor).and_then(|d| d.server)) else { return };
    if !has_cap(sid, "renameProvider") {
        return toast(&format!("{} cannot rename", server_name(sid)));
    }
    if old.is_empty() {
        return toast("Put the cursor on a name to rename it");
    }
    let Some(new) = crate::views::prompt("Rename symbol", &format!("Every use of “{old}” in the project is renamed."), &old) else { return };
    let new = new.trim().to_string();
    if new.is_empty() || new == old {
        return;
    }
    let Some((_, sid, mut params)) = place(editor, line, a as i32) else { return };
    params["newName"] = json!(new);
    request(sid, "textDocument/rename", params, move |r| match r {
        Ok(v) if !v.is_null() => match apply_workspace_edit(&v, true) {
            Ok((files, n)) => toast(&format!("Renamed to {new}: {n} change{} in {files} file{}", if n == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" })),
            Err(e) => {
                if !e.is_empty() {
                    toast_error(&e)
                }
            }
        },
        Ok(_) => toast("Nothing to rename here"),
        Err(e) => toast_error(&format!("Rename: {e}")),
    });
}

fn format(editor: Rid) {
    let Some((uri, sid)) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.uri.clone(), d.server?)))) else { return };
    if !has_cap(sid, "documentFormattingProvider") {
        return toast(&format!("{} cannot format this file", server_name(sid)));
    }
    flush(editor);
    let text = ui::editor_text(editor);
    let tabs = text.lines().any(|l| l.starts_with('\t'));
    let params = json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": !tabs, "trimTrailingWhitespace": true, "insertFinalNewline": true } });
    request(sid, "textDocument/formatting", params, move |r| match r {
        Ok(v) => {
            let list = edits::parse_edits(&v);
            if list.is_empty() {
                return toast("Already formatted");
            }
            let now = ui::editor_text(editor);
            if now != text {
                return toast("The text changed meanwhile: format again");
            }
            let out = edits::apply(&now, &list);
            if out != now {
                replace_editor_text(editor, &out);
                toast("Formatted");
            }
        }
        Err(e) => toast_error(&format!("Format: {e}")),
    });
}

// ---------- the commands of the editor's menu (src/views/editor_cmds.rs shows their results) ----------

/// A place of a file the server answered (references, symbols, definitions).
#[derive(Clone, Debug)]
pub struct Place {
    pub path: PathBuf,
    /// 0-based line, byte column in that line (when the file is open or readable; else UTF-16 = bytes for ASCII)
    pub line: u32,
    pub col: u32,
    /// what is shown: the name of a symbol, or the text of the line
    pub label: String,
    pub detail: String,
}

/// The project folder and the file of an editor, and whether a language server serves it.
pub fn doc_of(editor: Rid) -> Option<(String, String, PathBuf, bool)> {
    st(|s| s.docs.get(&editor).map(|d| (d.folder.clone(), d.rel.clone(), d.path.clone(), d.server.is_some())))
}

/// Whether the server of an editor can do `cap` (e.g. "referencesProvider"), and its name.
pub fn can(editor: Rid, cap: &str) -> Option<&'static str> {
    let sid = st(|s| s.docs.get(&editor).and_then(|d| d.server))?;
    has_cap(sid, cap).then(|| server_name(sid))
}

pub fn go_to_definition(editor: Rid) {
    if st(|s| s.docs.get(&editor).and_then(|d| d.server)).is_none() {
        return toast("No language server for this file: Go to Definition needs one (see Help › Code)");
    }
    definition(editor);
}

pub fn rename_symbol(editor: Rid) {
    if st(|s| s.docs.get(&editor).and_then(|d| d.server)).is_none() {
        return toast("No language server for this file: use Change All Occurrences (Ctrl+F2) to rename in this file");
    }
    rename(editor);
}

/// Opens a place (in its editor when the file is open, else through the workspace).
pub fn open_place(from: Rid, p: &Place) {
    let folder = st(|s| s.docs.get(&from).map(|d| d.folder.clone())).unwrap_or_default();
    if let Some(e) = editor_for(&p.path) {
        return goto_byte(e, p.line as i32, p.col as i32);
    }
    let (f, rel) = split_folder(&folder, &p.path);
    if open_location(&f, &rel, p.line as usize + 1) {
        if let Some(e) = editor_for(&p.path) {
            goto_byte(e, p.line as i32, p.col as i32);
        }
    }
}

fn goto_byte(editor: Rid, line: i32, col: i32) {
    unsafe {
        Rtext_editor_set_cursor(editor, line, col);
        Rtext_editor_scroll_to_line(editor, line);
        Rwidget_focus(editor);
    }
}

/// The text of a line of a file: from its open editor, else from the disk.
fn file_line(path: &Path, line: u32, cache: &mut HashMap<PathBuf, Vec<String>>) -> String {
    if let Some(e) = editor_for(path) {
        return line_text(e, line as i32);
    }
    let lines = cache.entry(path.to_path_buf()).or_insert_with(|| crate::os::fs::read_to_string(path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default());
    lines.get(line as usize).cloned().unwrap_or_default()
}

/// Places of a list of LSP Locations / LocationLinks, with the text of their line.
fn places_of(v: &Value) -> Vec<Place> {
    let arr = if v.is_array() { v.as_array().cloned().unwrap_or_default() } else if v.is_null() { Vec::new() } else { vec![v.clone()] };
    let mut cache = HashMap::new();
    let mut out = Vec::new();
    for loc in arr {
        let target = loc["targetUri"].as_str().or(loc["uri"].as_str()).unwrap_or("");
        let range = if loc.get("targetSelectionRange").is_some() { &loc["targetSelectionRange"] } else if loc.get("targetRange").is_some() { &loc["targetRange"] } else { &loc["range"] };
        let Some(path) = uri::to_path(target) else { continue };
        let (l, c) = edits::range(range).map(|r| r.0).unwrap_or((0, 0));
        let text = file_line(&path, l, &mut cache);
        let col = pos::utf16_to_byte(&text, c) as u32;
        out.push(Place { path, line: l, col, label: text.trim().chars().take(120).collect(), detail: String::new() });
    }
    out
}

/// Find All References: the places that use the name under the cursor (with its declaration).
pub fn references(editor: Rid, done: impl FnOnce(Result<Vec<Place>, String>) + 'static) {
    let (line, col) = cursor(editor);
    let Some((_, sid, mut params)) = place(editor, line, col) else { return done(Err("No language server for this file".into())) };
    if !has_cap(sid, "referencesProvider") {
        return done(Err(format!("{} cannot find references", server_name(sid))));
    }
    params["context"] = json!({ "includeDeclaration": true });
    request(sid, "textDocument/references", params, move |r| done(r.map(|v| places_of(&v))));
}

/// The definition of the name under the cursor, without going there (Peek Definition).
pub fn definition_places(editor: Rid, done: impl FnOnce(Result<Vec<Place>, String>) + 'static) {
    let (line, col) = cursor(editor);
    let Some((_, sid, params)) = place(editor, line, col) else { return done(Err("No language server for this file".into())) };
    if !has_cap(sid, "definitionProvider") {
        return done(Err(format!("{} cannot find definitions", server_name(sid))));
    }
    request(sid, "textDocument/definition", params, move |r| done(r.map(|v| places_of(&v))));
}

/// The symbols of the file (Go to Symbol in File), flattened with their parents in the detail. Err when the
/// server cannot tell (the caller falls back on the project index).
pub fn document_symbols(editor: Rid, done: impl FnOnce(Result<Vec<Place>, String>) + 'static) {
    let Some((uri, sid)) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.uri.clone(), d.server?)))) else { return done(Err("no server".into())) };
    if !has_cap(sid, "documentSymbolProvider") {
        return done(Err("no symbols".into()));
    }
    flush(editor);
    let path = st(|s| s.docs.get(&editor).map(|d| d.path.clone())).unwrap_or_default();
    request(sid, "textDocument/documentSymbol", json!({ "textDocument": { "uri": uri } }), move |r| {
        let v = match r {
            Ok(v) => v,
            Err(e) => return done(Err(e)),
        };
        let mut out = Vec::new();
        fn walk(v: &Value, parent: &str, path: &Path, editor: Rid, out: &mut Vec<Place>) {
            for it in v.as_array().into_iter().flatten() {
                let name = it["name"].as_str().unwrap_or("").to_string();
                let kind = it["kind"].as_u64().map(|k| SYMBOL_KINDS.get(k as usize).copied().unwrap_or("")).unwrap_or("");
                let range = if it.get("selectionRange").is_some() { &it["selectionRange"] } else { &it["location"]["range"] };
                let (l, c) = edits::range(range).map(|r| r.0).unwrap_or((0, 0));
                let lt = line_text(editor, l as i32);
                let detail = if parent.is_empty() { kind.to_string() } else { format!("{kind} · in {parent}") };
                out.push(Place { path: path.to_path_buf(), line: l, col: pos::utf16_to_byte(&lt, c) as u32, label: name.clone(), detail });
                if let Some(ch) = it.get("children") {
                    walk(ch, &name, path, editor, out);
                }
            }
        }
        walk(&v, "", &path, editor, &mut out);
        out.sort_by_key(|p| (p.line, p.col));
        done(Ok(out))
    });
}

const SYMBOL_KINDS: &[&str] = &[
    "", "file", "module", "namespace", "package", "class", "method", "property", "field", "constructor", "enum", "interface", "function", "variable", "constant", "string", "number", "boolean",
    "array", "object", "key", "null", "enum member", "struct", "event", "operator", "type parameter",
];

/// The code actions at the cursor or the selection (Quick Fix / Refactor): (title, kind, the action itself).
pub fn code_actions(editor: Rid, done: impl FnOnce(Result<Vec<(String, String, Value)>, String>) + 'static) {
    let Some((uri, sid)) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.uri.clone(), d.server?)))) else { return done(Err("No language server for this file".into())) };
    if !has_cap(sid, "codeActionProvider") {
        return done(Err(format!("{} has no quick fixes", server_name(sid))));
    }
    flush(editor);
    let (mut l1, mut c1, mut l2, mut c2) = (0, 0, 0, 0);
    let has_sel = unsafe { Rtext_editor_get_selection(editor, &mut l1, &mut c1, &mut l2, &mut c2) } != 0;
    if !has_sel {
        (l1, c1) = cursor(editor);
        (l2, c2) = (l1, c1);
    }
    let p1 = json!({ "line": l1, "character": pos::byte_to_utf16(&line_text(editor, l1), c1.max(0) as usize) });
    let p2 = json!({ "line": l2, "character": pos::byte_to_utf16(&line_text(editor, l2), c2.max(0) as usize) });
    // the diagnostics that touch these lines: the server proposes their fixes
    let diags: Vec<Value> = st(|s| {
        s.diags
            .get(&uri)
            .map(|f| {
                f.diags
                    .iter()
                    .filter(|d| d.start.0 as i32 <= l2 && d.end.0 as i32 >= l1)
                    .map(|d| json!({ "range": { "start": { "line": d.start.0, "character": d.start.1 }, "end": { "line": d.end.0, "character": d.end.1 } }, "severity": d.severity, "message": d.message, "source": d.source }))
                    .collect()
            })
            .unwrap_or_default()
    });
    let params = json!({ "textDocument": { "uri": uri }, "range": { "start": p1, "end": p2 }, "context": { "diagnostics": diags, "triggerKind": 1 } });
    request(sid, "textDocument/codeAction", params, move |r| {
        done(r.map(|v| {
            v.as_array()
                .into_iter()
                .flatten()
                .filter(|a| a["disabled"].is_null())
                .map(|a| (a["title"].as_str().unwrap_or("").to_string(), a["kind"].as_str().unwrap_or("").to_string(), a.clone()))
                .filter(|a| !a.0.is_empty())
                .collect()
        }))
    });
}

/// Runs a chosen code action: its edit, then its command (resolving it first when the server wants that).
pub fn run_code_action(editor: Rid, action: Value) {
    let Some(sid) = st(|s| s.docs.get(&editor).and_then(|d| d.server)) else { return };
    let resolve = action.get("edit").is_none() && action.get("command").is_none_or(|c| c.is_null()) && st(|s| s.servers.get(&sid).is_some_and(|sv| sv.caps.pointer("/codeActionProvider/resolveProvider").and_then(Value::as_bool).unwrap_or(false)));
    let run = move |a: Value| {
        if let Some(e) = a.get("edit").filter(|e| !e.is_null()) {
            match apply_workspace_edit(e, true) {
                Ok(_) => {}
                Err(e) if e.is_empty() => return,
                Err(e) => toast_error(&e),
            }
        }
        // a bare Command, or the command of a CodeAction
        let cmd = if a["command"].is_string() { a.clone() } else { a["command"].clone() };
        if let Some(name) = cmd["command"].as_str() {
            let args = cmd.get("arguments").cloned().unwrap_or(json!([]));
            request(sid, "workspace/executeCommand", json!({ "command": name, "arguments": args }), |r| {
                if let Err(e) = r {
                    toast_error(&e);
                }
            });
        }
    };
    if resolve {
        request(sid, "codeAction/resolve", action, move |r| match r {
            Ok(a) => run(a),
            Err(e) => toast_error(&e),
        });
    } else {
        run(action);
    }
}

/// Formats the document, or a range of it (lines and byte columns), with the language server. `done(false)`
/// when the server cannot (the caller says so).
pub fn format_lsp(editor: Rid, range: Option<(i32, i32, i32, i32)>, done: impl FnOnce(Result<bool, String>) + 'static) {
    let Some((uri, sid)) = st(|s| s.docs.get(&editor).and_then(|d| Some((d.uri.clone(), d.server?)))) else { return done(Ok(false)) };
    let cap = if range.is_some() { "documentRangeFormattingProvider" } else { "documentFormattingProvider" };
    if !has_cap(sid, cap) {
        return done(Ok(false));
    }
    flush(editor);
    let text = ui::editor_text(editor);
    let tabs = text.lines().any(|l| l.starts_with('\t'));
    let mut params = json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": !tabs, "trimTrailingWhitespace": true, "insertFinalNewline": true } });
    let method = match range {
        Some((l1, c1, l2, c2)) => {
            params["range"] = json!({ "start": { "line": l1, "character": pos::byte_to_utf16(&line_text(editor, l1), c1.max(0) as usize) }, "end": { "line": l2, "character": pos::byte_to_utf16(&line_text(editor, l2), c2.max(0) as usize) } });
            "textDocument/rangeFormatting"
        }
        None => "textDocument/formatting",
    };
    request(sid, method, params, move |r| match r {
        Ok(v) => {
            let list = edits::parse_edits(&v);
            let now = ui::editor_text(editor);
            if now != text {
                return done(Err("The text changed meanwhile: format again".into()));
            }
            let out = edits::apply(&now, &list);
            if out != now {
                replace_editor_text(editor, &out);
            }
            done(Ok(true))
        }
        Err(e) => done(Err(e)),
    });
}

/// Applies a WorkspaceEdit: open editors get the change in their text (unsaved), other files are written.
/// `ask`: confirm first when files that are not open would be written. Ok((files, edits)).
pub fn apply_workspace_edit(v: &Value, ask: bool) -> Result<(usize, usize), String> {
    let we = edits::workspace_edit(v);
    if we.files.is_empty() {
        return Err("Nothing to change".into());
    }
    let mut on_disk = Vec::new();
    for (u, _) in &we.files {
        let p = uri::to_path(u).ok_or_else(|| format!("Not a file: {u}"))?;
        if editor_for(&p).is_none() {
            on_disk.push(p);
        }
    }
    let total: usize = we.files.iter().map(|f| f.1.len()).sum();
    if ask && !on_disk.is_empty() {
        let list: Vec<String> = on_disk.iter().take(12).map(|p| format!("• {}", p.display())).collect();
        let more = if on_disk.len() > 12 { format!("\n… and {} more", on_disk.len() - 12) } else { String::new() };
        let msg = format!("{total} changes in {} files. These files are not open and will be written now:\n{}{more}", we.files.len(), list.join("\n"));
        if !ui::confirm(crate::app::window(), "Apply the changes?", &msg) {
            return Err(String::new());
        }
    }
    let mut failed = Vec::new();
    for (u, list) in &we.files {
        let p = uri::to_path(u).unwrap();
        match editor_for(&p) {
            Some(e) => {
                let now = ui::editor_text(e);
                let out = edits::apply(&now, list);
                if out != now {
                    replace_editor_text(e, &out);
                }
            }
            None => {
                let r = crate::os::fs::read_to_string(&p).and_then(|t| crate::os::fs::write(&p, edits::apply(&t, list)));
                if let Err(e) = r {
                    failed.push(format!("{}: {e}", p.display()));
                }
            }
        }
    }
    if !we.skipped_ops.is_empty() {
        toast(&format!("Not done (file operations): {}", we.skipped_ops.join(", ")));
    }
    if !failed.is_empty() {
        return Err(failed.join("\n"));
    }
    Ok((we.files.len(), total))
}

/// A request at a place of an attached editor (line from 0, byte column), with its raw answer: for editors that
/// are not Raven's (the web version's CodeMirror, through a hidden editor holding its text).
pub fn request_at(editor: Rid, method: &str, line: i32, col: i32, extra: Value, done: impl FnOnce(Result<Value, String>) + 'static) {
    let Some((_, sid, mut params)) = place(editor, line, col) else { return done(Err("No language server for this file.".into())) };
    if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            p.insert(k.clone(), v.clone());
        }
    }
    request(sid, method, params, done);
}

/// The diagnostics published for the file of an editor (LSP positions), and the name of its server (None: no
/// server for this file).
pub fn diagnostics_of(editor: Rid) -> (Vec<Diag>, Option<&'static str>, bool) {
    st(|s| {
        let Some(d) = s.docs.get(&editor) else { return (Vec::new(), None, false) };
        let server = d.server.and_then(|id| s.servers.get(&id));
        (s.diags.get(&d.uri).map(|f| f.diags.clone()).unwrap_or_default(), server.map(|sv| sv.name), server.is_some_and(|sv| sv.ready))
    })
}

/// For the self-test of the Code menu (debug builds): a request at a place of an editor, with its raw answer.
#[cfg(debug_assertions)]
pub fn probe(editor: Rid, method: &str, line: i32, col: i32, extra: Value, done: impl FnOnce(Result<Value, String>) + 'static) {
    let Some((_, sid, mut params)) = place(editor, line, col) else { return done(Err("not attached".into())) };
    if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            p.insert(k.clone(), v.clone());
        }
    }
    request(sid, method, params, done);
}

/// Whether the server of an editor answered its initialize (debug builds).
#[cfg(debug_assertions)]
pub fn ready(editor: Rid) -> bool {
    st(|s| s.docs.get(&editor).and_then(|d| d.server).and_then(|id| s.servers.get(&id)).is_some_and(|sv| sv.ready))
}

/// Runs the formatting of an editor (debug builds).
#[cfg(debug_assertions)]
pub fn format_editor(editor: Rid) {
    format(editor);
}

/// Shows the hover popup with a text, then closes it (debug builds).
#[cfg(debug_assertions)]
pub fn popup_test(md: &str) {
    show_popup(md, 40.0, 40.0);
    close_popup();
}

/// The markers of an editor (debug builds).
#[cfg(debug_assertions)]
pub fn marker_count(editor: Rid) -> i32 {
    unsafe { Rtext_editor_get_marker_count(editor) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_hover() {
        assert_eq!(word_at("let foo_bar = 1;", 6), (4, 11));
        assert_eq!(word_at("let foo_bar = 1;", 11), (4, 11));
        assert_eq!(word_at("a.b", 1), (0, 1));
        assert_eq!(word_at("é x", 0), (0, 2));
        assert_eq!(hover_text(&json!({"contents": {"kind": "markdown", "value": "```rust\nfn f()\n```"}})), "```rust\nfn f()\n```");
        assert_eq!(hover_text(&json!({"contents": [{"language": "c", "value": "int x"}, "doc"]})), "```c\nint x\n```\n\ndoc");
        assert_eq!(split_folder("/p", Path::new("/p/src/a.rs")), ("/p".into(), "src/a.rs".into()));
        assert_eq!(split_folder("/p", Path::new("/usr/include/stdio.h")), ("/usr/include".into(), "stdio.h".into()));
    }
}
