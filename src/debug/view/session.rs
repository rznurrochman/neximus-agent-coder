//! A debug session: starting an adapter for a launch configuration (its variables, a preLaunchTask, a process to
//! pick), the configuration sequence (breakpoints, exception filters, configurationDone), the events (stopped,
//! continued, output, breakpoint, terminated), the controls (continue, pause, steps, restart, stop), the reverse
//! requests (runInTerminal, startDebugging for js-debug's child sessions) and what is asked when the program stops
//! (threads, call stack, scopes, variables, exception, watches).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::debugcore::adapters::{self, Missing};
use super::super::debugcore::dap::{initialize_args, Client, Incoming, Transport};
use super::super::debugcore::launch::{self, Ctx};
use super::super::debugcore::prompt;
use super::{panes, st, w};
use crate::rt;
use crate::ui;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Run {
    Starting,
    Running,
    Stopped,
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub line: u32,
    pub hint: String,
}

/// A variable (or a scope) of the tree.
#[derive(Clone, Debug, Default)]
pub struct VNode {
    pub name: String,
    pub value: String,
    pub ty: String,
    pub var_ref: i64,
    /// the variablesReference of the container (for setVariable)
    pub container: i64,
    pub eval: String,
    pub expanded: bool,
    pub children: Option<Vec<VNode>>,
    pub scope: bool,
    pub expensive: bool,
    pub key: String,
}

pub struct Sess {
    pub gen: u64,
    /// the client requests go to (js-debug: the child session once there is one)
    pub client: Arc<Client>,
    /// the adapter we started
    pub root: Arc<Client>,
    pub adapter: &'static str,
    pub name: String,
    pub request: String,
    /// the configuration with its variables replaced (for restart)
    pub cfg: Value,
    pub args: Value,
    pub state: Run,
    pub reason: String,
    pub desc: String,
    pub exception: String,
    pub thread: i64,
    pub threads: Vec<(i64, String)>,
    pub frames: Vec<Frame>,
    pub frame: usize,
    pub vars: Vec<VNode>,
    /// (filter, label, on)
    pub exc_filters: Vec<(String, String, bool)>,
    /// breakpoint id → its place, and what the adapter said of each place (verified, message)
    pub bp_ids: HashMap<i64, (String, u32)>,
    pub verified: HashMap<(String, u32), (bool, String)>,
    pub restart_after: bool,
    pub stopping: bool,
}

thread_local! {
    /// the number of a session being started (before its Sess exists)
    static STARTING: Cell<u64> = const { Cell::new(0) };
    /// a session whose adapter said "initialized" before its Sess existed (gdb says it right after initialize)
    static EARLY_INIT: Cell<u64> = const { Cell::new(0) };
}

pub fn has_session() -> bool {
    st(|s| s.sess.is_some()) || STARTING.with(|x| x.get()) != 0
}

pub fn state() -> Option<Run> {
    st(|s| s.sess.as_ref().map(|x| x.state))
}

fn client() -> Option<Arc<Client>> {
    st(|s| s.sess.as_ref().map(|x| x.client.clone()))
}

fn gen() -> u64 {
    st(|s| s.gen)
}

/// A request whose answer comes back on the UI thread (dropped when the session changed meanwhile).
pub fn req(c: &Arc<Client>, command: &str, args: Value, f: impl FnOnce(Result<Value, String>) + Send + 'static) {
    let g = gen();
    c.request(command, args, move |r| {
        rt::post(move || {
            if gen() == g {
                f(r)
            }
        })
    });
}

pub fn console(kind: u8, text: &str) {
    panes::console_add(kind, text);
}

fn set_status(text: &str) {
    ui::set_text(w("debug.status"), text);
}

pub fn update_controls() {
    let (sess, run) = st(|s| (s.sess.is_some(), s.sess.as_ref().map(|x| x.state)));
    let starting = STARTING.with(|x| x.get()) != 0;
    let stopped = run == Some(Run::Stopped);
    super::enable(w("debug.start"), !sess && !starting);
    super::enable(w("debug.b.cont"), stopped);
    super::enable(w("debug.b.over"), stopped);
    super::enable(w("debug.b.into"), stopped);
    super::enable(w("debug.b.out"), stopped);
    super::enable(w("debug.b.pause"), run == Some(Run::Running));
    super::enable(w("debug.b.restart"), sess);
    super::enable(w("debug.b.stop"), sess || starting);
    if !sess && !starting {
        set_status("Not running");
    }
}

pub fn bind() {
    rt::on("debug.start", start_picked);
    rt::on("debug.continue", || control("continue"));
    rt::on("debug.next", || control("next"));
    rt::on("debug.stepin", || control("stepIn"));
    rt::on("debug.stepout", || control("stepOut"));
    rt::on("debug.pause", pause);
    rt::on("debug.stop", stop);
    rt::on("debug.restart", restart);
    rt::on("debug.ask", ask_agent);
}

// ---------- starting ----------

/// Starts the configuration picked in the dropdown.
pub fn start_picked() {
    if has_session() {
        return super::toast("A session is running: stop it first (or restart it)");
    }
    let Some((_, cfg)) = super::picked_config() else {
        return super::toast("No launch configuration: make one with ⚙ → New configuration");
    };
    let project = st(|s| s.project.clone());
    crate::views::sort::touch_setting(super::SORT_KEY, &super::used_key(&project, cfg["name"].as_str().unwrap_or("")));
    start_config(cfg);
}

/// Starts a configuration of launch.json (or one made by the attach dialog).
pub fn start_config(cfg: Value) {
    if has_session() {
        return super::toast("A session is running: stop it first");
    }
    let (project, file, line) = st(|s| (s.project.clone(), s.src.path.clone(), s.src.sel.unwrap_or(0) as usize));
    if project.is_empty() {
        return super::toast("Choose a project folder first");
    }
    super::hide_hint("debug.hint");
    let cfg = launch::platform(&cfg);
    let adapter = match adapters::for_config(&cfg) {
        Ok(a) => a,
        Err(e) => return super::show_hint("debug.hint", "", &format!("{}: {e}", cfg["name"].as_str().unwrap_or("configuration"))),
    };
    let mut ctx = Ctx::new(&project, &file);
    ctx.line = line;
    if serde_json::to_string(&cfg).unwrap_or_default().contains("${file") && file.is_empty() {
        return super::toast("This configuration uses ${file}: open a file in the source pane first");
    }
    let mut unresolved = Vec::new();
    let mut cfg = launch::substitute(&cfg, &ctx, &mut unresolved);
    // a process to pick
    if unresolved.iter().any(|u| u.eq_ignore_ascii_case("command:pickProcess") || u == "command:pickMyProcess") {
        let Some(pid) = super::dialogs::pick_process() else { return };
        cfg = replace_pick(&cfg, pid);
        unresolved.retain(|u| !u.to_lowercase().contains("pickprocess") && u != "command:pickMyProcess");
    }
    if !unresolved.is_empty() {
        let list = unresolved.iter().map(|u| format!("${{{u}}}")).collect::<Vec<_>>().join(", ");
        return super::show_hint("debug.hint", "", &format!("This configuration uses {list}, which Neximus cannot fill in. Replace it with a value in launch.json."));
    }
    let name = cfg["name"].as_str().unwrap_or("session").to_string();
    st(|s| s.proj.last_config = name.clone());
    super::save_project();
    if let Some(task) = cfg["preLaunchTask"].as_str().filter(|t| !t.is_empty()).map(String::from) {
        match launch::find_task(&project, &task, &ctx) {
            Ok((line, cwd)) => return run_task(&task, &line, &cwd, move || launch_adapter(adapter, cfg)),
            Err(e) => {
                console(3, &format!("preLaunchTask: {e} — starting without it"));
            }
        }
    }
    launch_adapter(adapter, cfg);
}

fn replace_pick(v: &Value, pid: u32) -> Value {
    match v {
        Value::String(s) if s.to_lowercase().contains("${command:pickprocess}") || s.contains("${command:pickMyProcess}") => json!(pid),
        Value::Array(a) => Value::Array(a.iter().map(|x| replace_pick(x, pid)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), replace_pick(x, pid))).collect()),
        o => o.clone(),
    }
}

/// Runs a preLaunchTask in the project; its output goes to the console; `then` runs when it succeeds.
fn run_task(label: &str, line: &str, cwd: &str, then: impl FnOnce() + 'static) {
    let g = st(|s| {
        s.gen += 1;
        s.gen
    });
    STARTING.with(|x| x.set(g));
    update_controls();
    set_status(&format!("Running the task {label}…"));
    console(6, &format!("▶ preLaunchTask \"{label}\": {line}"));
    let (line, cwd) = (line.to_string(), cwd.to_string());
    let then: std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnOnce()>>>> = std::rc::Rc::new(std::cell::RefCell::new(Some(Box::new(then))));
    // `then` stays on the UI thread; the thread only says how it ended
    let slot = then.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        use crate::os::process::{Command, Stdio};
        let child = Command::new("sh").args(["-c", &format!("{line} 2>&1")]).current_dir(&cwd).stdout(Stdio::piped()).stdin(Stdio::null()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
                return;
            }
        };
        if let Some(out) = child.stdout.take() {
            for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                rt::post(move || {
                    if gen() == g {
                        console(2, &l)
                    }
                });
            }
        }
        let r = match child.wait() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("the task failed ({s})")),
            Err(e) => Err(e.to_string()),
        };
        let _ = tx.send(r);
    });
    rt::every(0.1, move || match rx.try_recv() {
        Ok(r) => {
            if STARTING.with(|x| x.get()) != g {
                return false; // stopped meanwhile
            }
            STARTING.with(|x| x.set(0));
            match r {
                Ok(()) => {
                    if let Some(f) = slot.borrow_mut().take() {
                        f();
                    }
                }
                Err(e) => {
                    console(7, &format!("preLaunchTask: {e}. The session was not started."));
                    update_controls();
                }
            }
            false
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => true,
        Err(_) => false,
    });
    drop(then);
}

fn handler(g: u64, child: bool) -> impl Fn(Incoming) + Send + Sync + 'static {
    move |m: Incoming| rt::post(move || on_incoming(g, child, m))
}

/// Starts the adapter (in a thread), initializes it and sends launch / attach.
pub fn launch_adapter(adapter: &'static str, cfg: Value) {
    let project = st(|s| s.project.clone());
    let g = st(|s| {
        s.gen += 1;
        s.gen
    });
    STARTING.with(|x| x.set(g));
    update_controls();
    let name = cfg["name"].as_str().unwrap_or("session").to_string();
    let label = adapters::adapter(adapter).map(|a| a.label).unwrap_or(adapter);
    set_status(&format!("Starting {name}…"));
    console(6, &format!("▶ {name} — {label}"));
    let request = cfg["request"].as_str().unwrap_or("launch").to_string();
    let args = adapters::request_args(adapter, &cfg, &project);
    // a "connect" of an attach goes straight to a listening adapter (debugpy --listen)
    let direct = (request == "attach").then(|| cfg["connect"].clone()).filter(|c| c.is_object()).map(|c| format!("{}:{}", c["host"].as_str().unwrap_or("127.0.0.1"), c["port"].as_u64().unwrap_or(5678)));
    std::thread::spawn(move || {
        let t = match direct {
            Some(addr) => Ok(Transport::Tcp { addr }),
            None => adapters::transport(adapter, &project, &cfg),
        };
        let t = match t {
            Ok(t) => t,
            Err(m) => return rt::post(move || start_failed(g, Some(m), "")),
        };
        let client = match Client::start(t, handler(g, false)) {
            Ok(c) => c,
            Err(e) => return rt::post(move || start_failed(g, None, &e)),
        };
        let caps = match client.request_wait("initialize", initialize_args(adapters::adapter_id(adapter)), Duration::from_secs(20)) {
            Ok(c) => c,
            Err(e) => {
                client.kill();
                return rt::post(move || start_failed(g, None, &format!("initialize: {e}")));
            }
        };
        if let Ok(mut c) = client.caps.lock() {
            *c = caps.clone();
        }
        rt::post(move || started(g, client, adapter, name, request, cfg, args, caps));
    });
}

fn start_failed(g: u64, missing: Option<Missing>, error: &str) {
    if STARTING.with(|x| x.get()) != g {
        return;
    }
    STARTING.with(|x| x.set(0));
    match missing {
        Some(m) => {
            console(7, &m.text);
            super::show_hint("debug.hint", &m.dep, &m.text);
        }
        None => {
            console(7, &format!("Could not start: {error}"));
            super::toast_error(&format!("Could not start: {error}"));
        }
    }
    update_controls();
}

#[allow(clippy::too_many_arguments)]
fn started(g: u64, client: Arc<Client>, adapter: &'static str, name: String, request: String, cfg: Value, args: Value, caps: Value) {
    if STARTING.with(|x| x.get()) != g {
        client.kill();
        return;
    }
    STARTING.with(|x| x.set(0));
    let exc_filters: Vec<(String, String, bool)> = caps["exceptionBreakpointFilters"]
        .as_array()
        .map(|a| a.iter().map(|f| (f["filter"].as_str().unwrap_or("").to_string(), f["label"].as_str().unwrap_or("").to_string(), f["default"].as_bool().unwrap_or(false))).collect())
        .unwrap_or_default();
    st(|s| {
        s.sess = Some(Sess {
            gen: g,
            client: client.clone(),
            root: client.clone(),
            adapter,
            name: name.clone(),
            request: request.clone(),
            cfg,
            args: args.clone(),
            state: Run::Starting,
            reason: String::new(),
            desc: String::new(),
            exception: String::new(),
            thread: 0,
            threads: vec![],
            frames: vec![],
            frame: 0,
            vars: vec![],
            exc_filters,
            bp_ids: HashMap::new(),
            verified: HashMap::new(),
            restart_after: false,
            stopping: false,
        })
    });
    set_status(&format!("{name}: starting"));
    update_controls();
    panes::render_bps();
    let rq = request.clone();
    req(&client, &rq, args, move |r| {
        match r {
            Ok(_) => {
                if state() == Some(Run::Starting) {
                    st(|s| {
                        if let Some(x) = s.sess.as_mut() {
                            x.state = Run::Running;
                        }
                    });
                    set_status(&format!("{name}: running"));
                    update_controls();
                }
            }
            Err(e) => {
                if st(|s| s.sess.as_ref().is_some_and(|x| x.stopping)) {
                    return;
                }
                console(7, &format!("{request} failed: {e}"));
                super::toast_error(&format!("{request} failed: {e}"));
                end_session(&format!("{request} failed"));
            }
        }
    });
    if EARLY_INIT.with(|x| x.replace(0)) == g {
        configure(&client);
    }
}

/// The configuration sequence of a client: breakpoints of every file, exception filters, configurationDone.
fn configure(c: &Arc<Client>) {
    let files = st(|s| s.proj.by_file());
    for (path, bps) in files {
        send_file_bps_to(c, &path, &bps);
    }
    send_exception_filters(c);
    if c.cap("supportsConfigurationDoneRequest") {
        req(c, "configurationDone", Value::Null, |r| {
            if let Err(e) = r {
                console(7, &format!("configurationDone: {e}"));
            }
        });
    }
}

fn send_file_bps_to(c: &Arc<Client>, path: &str, bps: &[super::super::debugcore::project::Bp]) {
    let args = json!({
        "source": {"path": path, "name": std::path::Path::new(path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()},
        "breakpoints": bps.iter().map(|b| b.to_dap()).collect::<Vec<_>>(),
        "lines": bps.iter().map(|b| b.line).collect::<Vec<_>>(),
        "sourceModified": false
    });
    let lines: Vec<u32> = bps.iter().map(|b| b.line).collect();
    let path = path.to_string();
    req(c, "setBreakpoints", args, move |r| match r {
        Ok(body) => {
            let got = body["breakpoints"].as_array().cloned().unwrap_or_default();
            st(|s| {
                if let Some(x) = s.sess.as_mut() {
                    x.verified.retain(|(p, _), _| *p != path);
                    for (i, b) in got.iter().enumerate() {
                        let Some(&line) = lines.get(i) else { continue };
                        if let Some(id) = b["id"].as_i64() {
                            x.bp_ids.insert(id, (path.clone(), line));
                        }
                        x.verified.insert((path.clone(), line), (b["verified"].as_bool().unwrap_or(false), b["message"].as_str().or(b["reason"].as_str()).unwrap_or("").to_string()));
                    }
                }
            });
            panes::render_bps();
            panes::render_src();
        }
        Err(e) => console(7, &format!("setBreakpoints {path}: {e}")),
    });
}

/// Sends the breakpoints of one file again (after a change while a session runs).
pub fn send_file_bps(path: &str) {
    let Some(c) = client() else { return };
    let bps = st(|s| s.proj.by_file().remove(path).unwrap_or_default());
    send_file_bps_to(&c, path, &bps);
}

pub fn send_exception_filters(c: &Arc<Client>) {
    let filters: Vec<String> = st(|s| s.sess.as_ref().map(|x| x.exc_filters.iter().filter(|f| f.2).map(|f| f.0.clone()).collect()).unwrap_or_default());
    req(c, "setExceptionBreakpoints", json!({"filters": filters}), |r| {
        if let Err(e) = r {
            console(7, &format!("setExceptionBreakpoints: {e}"));
        }
    });
}

/// Turns an exception filter on or off.
pub fn toggle_exc_filter(i: usize) {
    st(|s| {
        if let Some(f) = s.sess.as_mut().and_then(|x| x.exc_filters.get_mut(i)) {
            f.2 = !f.2;
        }
    });
    if let Some(c) = client() {
        send_exception_filters(&c);
    }
    panes::render_bps();
}

// ---------- what comes from the adapter ----------

fn on_incoming(g: u64, child: bool, m: Incoming) {
    if g != gen() {
        return;
    }
    match m {
        Incoming::Event(name, body) => on_event(child, &name, &body),
        Incoming::Request(r) => on_reverse(child, r),
        Incoming::Stderr(line) => {
            if !line.trim().is_empty() {
                console(2, &line);
            }
        }
        Incoming::Closed(why) => {
            if child {
                // the child of js-debug ended: the parent says the rest
                return;
            }
            if st(|s| s.sess.is_some()) {
                end_session(&why);
            } else if STARTING.with(|x| x.get()) == g {
                start_failed(g, None, &why);
            }
        }
    }
}

fn on_event(child: bool, name: &str, body: &Value) {
    let from = st(|s| s.sess.as_ref().map(|x| if child { x.client.clone() } else { x.root.clone() }));
    match name {
        "initialized" => match from {
            Some(c) => configure(&c),
            None => EARLY_INIT.with(|x| x.set(gen())),
        },
        "output" => {
            let cat = body["category"].as_str().unwrap_or("console");
            if cat == "telemetry" {
                return;
            }
            let kind = match cat {
                "stdout" => 0,
                "stderr" => 1,
                "important" => 3,
                _ => 2,
            };
            let text = body["output"].as_str().unwrap_or("");
            let text = text.strip_suffix('\n').unwrap_or(text);
            for l in text.split('\n') {
                console(kind, l.trim_end_matches('\r'));
            }
        }
        "stopped" => on_stopped(body),
        "continued" => {
            set_running();
        }
        "exited" => console(6, &format!("Program exited with code {}", body["exitCode"].as_i64().unwrap_or(0))),
        "terminated" => {
            if child {
                return;
            }
            if body["restart"].is_null() || body["restart"] == false {
                end_session("terminated");
            }
        }
        "process" => {
            let pid = body["systemProcessId"].as_i64().map(|p| format!(" (pid {p})")).unwrap_or_default();
            console(6, &format!("Process {}{pid}", body["name"].as_str().unwrap_or("")));
        }
        "breakpoint" => {
            let b = &body["breakpoint"];
            if let Some(id) = b["id"].as_i64() {
                st(|s| {
                    if let Some(x) = s.sess.as_mut() {
                        if let Some(place) = x.bp_ids.get(&id).cloned() {
                            x.verified.insert(place, (b["verified"].as_bool().unwrap_or(false), b["message"].as_str().unwrap_or("").to_string()));
                        }
                    }
                });
                panes::render_bps();
                panes::render_src();
            }
        }
        "capabilities" => {
            if let (Some(c), Some(m)) = (from, body["capabilities"].as_object()) {
                if let Ok(mut caps) = c.caps.lock() {
                    if let Some(cm) = caps.as_object_mut() {
                        for (k, v) in m {
                            cm.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
        "thread" => {
            if state() == Some(Run::Stopped) {
                load_threads(false);
            }
        }
        "invalidated" => {
            if state() == Some(Run::Stopped) {
                let f = st(|s| s.sess.as_ref().map(|x| x.frame).unwrap_or(0));
                select_frame(f);
            }
        }
        _ => {}
    }
}

fn on_reverse(child: bool, r: Value) {
    let Some((c, root)) = st(|s| s.sess.as_ref().map(|x| (if child { x.client.clone() } else { x.root.clone() }, x.root.clone()))) else { return };
    match r["command"].as_str().unwrap_or("") {
        "runInTerminal" => {
            let a = &r["arguments"];
            let argv: Vec<String> = a["args"].as_array().map(|x| x.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
            if argv.is_empty() {
                return c.respond(&r, false, Value::Null, "no command");
            }
            let mut cmd = crate::os::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]).stdin(crate::os::process::Stdio::null()).stdout(crate::os::process::Stdio::piped()).stderr(crate::os::process::Stdio::piped());
            if let Some(cwd) = a["cwd"].as_str().filter(|d| std::path::Path::new(d).nx_is_dir()) {
                cmd.current_dir(cwd);
            }
            if let Some(env) = a["env"].as_object() {
                for (k, v) in env {
                    match v.as_str() {
                        Some(v) => cmd.env(k, v),
                        None => cmd.env_remove(k),
                    };
                }
            }
            match cmd.spawn() {
                Ok(mut ch) => {
                    let g = gen();
                    let pid = ch.id();
                    console(6, &format!("Started in the console: {} (pid {pid})", argv.join(" ")));
                    for (pipe, kind) in [(ch.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), 0u8), (ch.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), 1u8)] {
                        if let Some(p) = pipe {
                            std::thread::spawn(move || {
                                use std::io::BufRead;
                                for l in std::io::BufReader::new(p).lines().map_while(Result::ok) {
                                    rt::post(move || {
                                        if gen() == g {
                                            console(kind, &l)
                                        }
                                    });
                                }
                            });
                        }
                    }
                    std::thread::spawn(move || {
                        let _ = ch.wait();
                    });
                    c.respond(&r, true, json!({"processId": pid}), "");
                }
                Err(e) => c.respond(&r, false, Value::Null, &e.to_string()),
            }
        }
        "startDebugging" => {
            let Some(addr) = root.addr.clone() else {
                return c.respond(&r, false, Value::Null, "child sessions need an adapter reached over TCP");
            };
            let a = r["arguments"].clone();
            let request = a["request"].as_str().unwrap_or("launch").to_string();
            let conf = a["configuration"].clone();
            let g = gen();
            let adapter = st(|s| s.sess.as_ref().map(|x| x.adapter).unwrap_or("jsdebug"));
            c.respond(&r, true, Value::Null, "");
            std::thread::spawn(move || {
                let child = match Client::start(Transport::Tcp { addr }, handler(g, true)) {
                    Ok(c) => c,
                    Err(e) => return rt::post(move || console(7, &format!("child session: {e}"))),
                };
                match child.request_wait("initialize", initialize_args(adapters::adapter_id(adapter)), Duration::from_secs(20)) {
                    Ok(caps) => {
                        if let Ok(mut cc) = child.caps.lock() {
                            *cc = caps;
                        }
                    }
                    Err(e) => return rt::post(move || console(7, &format!("child session: {e}"))),
                }
                rt::post(move || {
                    if gen() != g {
                        child.kill();
                        return;
                    }
                    st(|s| {
                        if let Some(x) = s.sess.as_mut() {
                            x.client = child.clone();
                        }
                    });
                    console(6, "Child session started");
                    req(&child, &request, conf, |r| {
                        if let Err(e) = r {
                            console(7, &format!("child session: {e}"));
                        }
                    });
                });
            });
        }
        other => c.respond(&r, false, Value::Null, &format!("{other} is not supported by Neximus")),
    }
}

fn set_running() {
    st(|s| {
        if let Some(x) = s.sess.as_mut() {
            x.state = Run::Running;
            x.frames.clear();
            x.vars.clear();
            x.exception.clear();
        }
        s.src.current = None;
    });
    let name = st(|s| s.sess.as_ref().map(|x| x.name.clone()).unwrap_or_default());
    set_status(&format!("{name}: running"));
    update_controls();
    panes::render_all();
}

fn on_stopped(body: &Value) {
    let reason = body["reason"].as_str().unwrap_or("paused").to_string();
    let desc = body["description"].as_str().or(body["text"].as_str()).unwrap_or("").to_string();
    let thread = body["threadId"].as_i64();
    st(|s| {
        if let Some(x) = s.sess.as_mut() {
            x.state = Run::Stopped;
            x.reason = reason.clone();
            x.desc = desc.clone();
            x.exception.clear();
            if let Some(t) = thread {
                x.thread = t;
            }
        }
    });
    let name = st(|s| s.sess.as_ref().map(|x| x.name.clone()).unwrap_or_default());
    let what = match reason.as_str() {
        "breakpoint" | "function breakpoint" | "data breakpoint" | "instruction breakpoint" => "paused on a breakpoint".to_string(),
        "exception" => "paused on an exception".to_string(),
        "step" => "paused after a step".to_string(),
        "entry" => "paused at the entry".to_string(),
        "pause" => "paused".to_string(),
        other => format!("paused ({other})"),
    };
    set_status(&format!("{name}: {what}{}", if desc.is_empty() || desc == reason { String::new() } else { format!(" — {desc}") }));
    update_controls();
    if reason == "exception" {
        let c = client();
        if let (Some(c), Some(t)) = (c.clone(), thread) {
            if c.cap("supportsExceptionInfoRequest") {
                req(&c, "exceptionInfo", json!({"threadId": t}), |r| {
                    if let Ok(b) = r {
                        let mut text = format!("{}: {}", b["exceptionId"].as_str().unwrap_or("exception"), b["description"].as_str().unwrap_or(""));
                        if let Some(stk) = b["details"]["stackTrace"].as_str() {
                            text.push('\n');
                            text.push_str(stk);
                        }
                        console(7, &text);
                        st(|s| {
                            if let Some(x) = s.sess.as_mut() {
                                x.exception = text.clone();
                            }
                        });
                    }
                });
            }
        }
        if !desc.is_empty() {
            st(|s| {
                if let Some(x) = s.sess.as_mut() {
                    if x.exception.is_empty() {
                        x.exception = desc.clone();
                    }
                }
            });
        }
    }
    load_threads(true);
}

/// Asks for the threads (and then the stack of the current one).
fn load_threads(then_stack: bool) {
    let Some(c) = client() else { return };
    req(&c, "threads", Value::Null, move |r| {
        let threads: Vec<(i64, String)> = r
            .ok()
            .and_then(|b| b["threads"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|t| (t["id"].as_i64().unwrap_or(0), t["name"].as_str().unwrap_or("").to_string()))
            .collect();
        let cur = st(|s| {
            let x = s.sess.as_mut()?;
            x.threads = threads.clone();
            if !threads.iter().any(|t| t.0 == x.thread) {
                x.thread = threads.first().map(|t| t.0).unwrap_or(x.thread);
            }
            Some(x.thread)
        });
        let names: Vec<String> = threads.iter().map(|t| format!("#{} {}", t.0, t.1)).collect();
        let sel = threads.iter().position(|t| Some(t.0) == cur).unwrap_or(0) as i32;
        super::combo_fill(w("debug.threads"), &names, sel);
        if then_stack {
            if let Some(t) = cur {
                load_stack(t);
            }
        }
    });
}

/// Asks for the call stack of a thread and selects its first frame that has a source.
pub fn load_stack(thread: i64) {
    let Some(c) = client() else { return };
    st(|s| {
        if let Some(x) = s.sess.as_mut() {
            x.thread = thread;
        }
    });
    req(&c, "stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": 200}), move |r| {
        let frames: Vec<Frame> = match r {
            Ok(b) => b["stackFrames"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|f| Frame {
                    id: f["id"].as_i64().unwrap_or(0),
                    name: f["name"].as_str().unwrap_or("?").to_string(),
                    path: f["source"]["path"].as_str().unwrap_or("").to_string(),
                    line: f["line"].as_u64().unwrap_or(0) as u32,
                    hint: f["presentationHint"].as_str().unwrap_or("").to_string(),
                })
                .collect(),
            Err(e) => {
                console(7, &format!("stackTrace: {e}"));
                vec![]
            }
        };
        let first = frames.iter().position(|f| !f.path.is_empty() && std::path::Path::new(&f.path).nx_exists() && f.hint != "subtle").unwrap_or(0);
        st(|s| {
            if let Some(x) = s.sess.as_mut() {
                x.frames = frames;
            }
        });
        select_frame(first);
    });
}

/// Shows a frame: its source line, its scopes and variables, the watches in it.
pub fn select_frame(i: usize) {
    let Some(f) = st(|s| s.sess.as_ref().and_then(|x| x.frames.get(i).cloned())) else {
        panes::render_all();
        return;
    };
    st(|s| {
        if let Some(x) = s.sess.as_mut() {
            x.frame = i;
            x.vars.clear();
        }
    });
    if !f.path.is_empty() {
        panes::open_source(&f.path, Some(f.line));
    }
    panes::render_stack();
    load_scopes(f.id);
    panes::eval_watches();
}

pub fn frame_id() -> Option<i64> {
    st(|s| s.sess.as_ref().filter(|x| x.state == Run::Stopped).and_then(|x| x.frames.get(x.frame).map(|f| f.id)))
}

fn load_scopes(frame_id: i64) {
    let Some(c) = client() else { return };
    req(&c, "scopes", json!({"frameId": frame_id}), move |r| {
        if frame_id_now() != Some(frame_id) {
            return;
        }
        let scopes = r.ok().and_then(|b| b["scopes"].as_array().cloned()).unwrap_or_default();
        let open = st(|s| s.expanded.clone());
        let nodes: Vec<VNode> = scopes
            .iter()
            .enumerate()
            .map(|(i, sc)| {
                let name = sc["name"].as_str().unwrap_or("Scope").to_string();
                let expensive = sc["expensive"].as_bool().unwrap_or(false);
                let key = name.clone();
                // the first scopes are open unless the user closed them; expensive ones (globals, registers) closed
                let expanded = if open.contains(&format!("-{key}")) { false } else { (!expensive && i < 2) || open.contains(&key) };
                VNode { name, var_ref: sc["variablesReference"].as_i64().unwrap_or(0), scope: true, expensive, expanded, key, ..Default::default() }
            })
            .collect();
        let to_load: Vec<Vec<usize>> = nodes.iter().enumerate().filter(|(_, n)| n.expanded && n.var_ref > 0).map(|(i, _)| vec![i]).collect();
        st(|s| {
            if let Some(x) = s.sess.as_mut() {
                x.vars = nodes;
            }
        });
        panes::render_vars();
        for p in to_load {
            load_children(p);
        }
    });
}

fn frame_id_now() -> Option<i64> {
    frame_id()
}

pub fn node_at<'a>(vars: &'a mut [VNode], path: &[usize]) -> Option<&'a mut VNode> {
    let (first, rest) = path.split_first()?;
    let n = vars.get_mut(*first)?;
    if rest.is_empty() {
        return Some(n);
    }
    node_at(n.children.as_mut()?, rest)
}

/// Asks for the children of the node at `path` and opens the ones that were open before.
pub fn load_children(path: Vec<usize>) {
    let Some(c) = client() else { return };
    let Some((var_ref, key)) = st(|s| s.sess.as_mut().and_then(|x| node_at(&mut x.vars, &path).map(|n| (n.var_ref, n.key.clone())))) else { return };
    if var_ref <= 0 {
        return;
    }
    let frame = frame_id();
    req(&c, "variables", json!({"variablesReference": var_ref}), move |r| {
        if frame_id() != frame {
            return;
        }
        let vars = match r {
            Ok(b) => b["variables"].as_array().cloned().unwrap_or_default(),
            Err(e) => vec![json!({"name": "(error)", "value": e, "variablesReference": 0})],
        };
        let open = st(|s| s.expanded.clone());
        let kids: Vec<VNode> = vars
            .iter()
            .map(|v| {
                let name = v["name"].as_str().unwrap_or("").to_string();
                let k = format!("{key}/{name}");
                let vr = v["variablesReference"].as_i64().unwrap_or(0);
                VNode {
                    value: v["value"].as_str().unwrap_or("").to_string(),
                    ty: v["type"].as_str().unwrap_or("").to_string(),
                    var_ref: vr,
                    container: var_ref,
                    eval: v["evaluateName"].as_str().unwrap_or("").to_string(),
                    expanded: vr > 0 && open.contains(&k),
                    key: k,
                    name,
                    ..Default::default()
                }
            })
            .collect();
        let reopen: Vec<Vec<usize>> = kids.iter().enumerate().filter(|(_, n)| n.expanded).map(|(i, _)| {
            let mut p = path.clone();
            p.push(i);
            p
        }).collect();
        let ok = st(|s| {
            let Some(x) = s.sess.as_mut() else { return false };
            match node_at(&mut x.vars, &path) {
                Some(n) if n.var_ref == var_ref => {
                    n.children = Some(kids);
                    n.expanded = true;
                    true
                }
                _ => false,
            }
        });
        if ok {
            panes::render_vars();
            for p in reopen {
                load_children(p);
            }
        }
    });
}

/// Opens or closes a node of the variables tree.
pub fn toggle_node(path: Vec<usize>) {
    let r = st(|s| {
        let x = s.sess.as_mut()?;
        let n = node_at(&mut x.vars, &path)?;
        if n.var_ref <= 0 {
            return None;
        }
        n.expanded = !n.expanded;
        let (e, k, loaded) = (n.expanded, n.key.clone(), n.children.is_some());
        if e {
            s.expanded.insert(k.clone());
            s.expanded.remove(&format!("-{k}"));
        } else {
            s.expanded.remove(&k);
            s.expanded.insert(format!("-{k}"));
        }
        Some((e, loaded))
    });
    match r {
        Some((true, false)) => load_children(path),
        Some(_) => panes::render_vars(),
        None => {}
    }
}

/// Sets the value of a variable (setVariable, else setExpression).
pub fn set_value(path: Vec<usize>, value: String) {
    let Some(c) = client() else { return };
    let Some(n) = st(|s| s.sess.as_mut().and_then(|x| node_at(&mut x.vars, &path).cloned())) else { return };
    let after = move |r: Result<Value, String>| match r {
        Ok(_) => {
            // other values may depend on it: ask again
            let f = st(|s| s.sess.as_ref().map(|x| x.frame).unwrap_or(0));
            select_frame(f);
        }
        Err(e) => super::toast_error(&format!("Could not set {}: {e}", "the value")),
    };
    if c.cap("supportsSetVariable") && n.container > 0 {
        req(&c, "setVariable", json!({"variablesReference": n.container, "name": n.name, "value": value}), after);
    } else if c.cap("supportsSetExpression") && !n.eval.is_empty() {
        req(&c, "setExpression", json!({"expression": n.eval, "value": value, "frameId": frame_id()}), after);
    } else {
        super::toast("This debugger cannot change values");
    }
}

/// Evaluates an expression in the selected frame; `f` gets (result, is error).
pub fn evaluate(expr: &str, context: &'static str, f: impl FnOnce(String, bool) + Send + 'static) {
    let Some(c) = client() else { return f("no session".into(), true) };
    let mut args = json!({"expression": expr, "context": context});
    if let Some(fid) = frame_id() {
        args["frameId"] = json!(fid);
    }
    let adapter = st(|s| s.sess.as_ref().map(|x| x.adapter).unwrap_or(""));
    let (c2, args2) = (c.clone(), args.clone());
    req(&c, "evaluate", args, move |r| match r {
        Ok(b) => f(b["result"].as_str().unwrap_or("").to_string(), false),
        Err(e) if context == "repl" && adapters::repl_retry_as_watch(adapter, &e) => {
            let mut a = args2;
            a["context"] = json!("watch");
            req(&c2, "evaluate", a, move |r| match r {
                Ok(b) => f(b["result"].as_str().unwrap_or("").to_string(), false),
                Err(e) => f(e, true),
            });
        }
        Err(e) => f(e, true),
    });
}

// ---------- controls ----------

fn control(command: &'static str) {
    let Some((c, t, run)) = st(|s| s.sess.as_ref().map(|x| (x.client.clone(), x.thread, x.state))) else { return };
    if run != Run::Stopped {
        return;
    }
    let name = st(|s| s.sess.as_ref().map(|x| x.name.clone()).unwrap_or_default());
    set_running();
    if command != "continue" {
        set_status(&format!("{name}: stepping…"));
    }
    req(&c, command, json!({"threadId": t}), move |r| {
        if let Err(e) = r {
            console(7, &format!("{command}: {e}"));
        }
    });
}

/// F5 in the source: continue when paused, else start.
pub fn continue_or_start() {
    match state() {
        Some(Run::Stopped) => control("continue"),
        None if !has_session() => start_picked(),
        _ => {}
    }
}

pub fn step(command: &'static str) {
    control(command);
}

pub fn pause() {
    let Some((c, t, threads)) = st(|s| s.sess.as_ref().map(|x| (x.client.clone(), x.thread, x.threads.clone()))) else { return };
    let t = if t != 0 { t } else { threads.first().map(|x| x.0).unwrap_or(1) };
    req(&c, "pause", json!({"threadId": t}), |r| {
        if let Err(e) = r {
            console(7, &format!("pause: {e}"));
        }
    });
}

/// Stops the session: the debuggee of a launch ends, an attached one is left running.
pub fn stop() {
    if STARTING.with(|x| x.get()) != 0 && st(|s| s.sess.is_none()) {
        STARTING.with(|x| x.set(0));
        st(|s| s.gen += 1);
        console(6, "■ Start cancelled");
        update_controls();
        return;
    }
    let Some((c, root, request, g)) = st(|s| s.sess.as_mut().map(|x| {
        x.stopping = true;
        (x.client.clone(), x.root.clone(), x.request.clone(), x.gen)
    })) else { return };
    set_status("Stopping…");
    let attach = request == "attach";
    let disconnect = move || {
        root.request("disconnect", json!({"terminateDebuggee": !attach, "restart": false}), |_| {});
    };
    if !attach && c.cap("supportsTerminateRequest") {
        let d = disconnect.clone();
        c.request("terminate", json!({}), move |_| d());
    } else {
        disconnect();
    }
    // an adapter that does not end by itself is ended
    rt::later(4.0, move || {
        if st(|s| s.sess.as_ref().is_some_and(|x| x.gen == g)) {
            end_session("stopped");
        }
    });
}

pub fn restart() {
    let Some((c, args, run)) = st(|s| s.sess.as_ref().map(|x| (x.client.clone(), x.args.clone(), x.state))) else { return };
    let _ = run;
    if c.cap("supportsRestartRequest") {
        console(6, "↻ Restart");
        req(&c, "restart", json!({"arguments": args}), |r| {
            if let Err(e) = r {
                console(7, &format!("restart: {e}"));
            }
        });
        set_running();
        return;
    }
    st(|s| {
        if let Some(x) = s.sess.as_mut() {
            x.restart_after = true;
        }
    });
    stop();
}

/// The session is over: the adapter is ended and the panes cleared. A restart starts it again.
pub fn end_session(why: &str) {
    let Some(sess) = st(|s| {
        s.src.current = None;
        s.sess.take()
    }) else { return };
    st(|s| s.gen += 1);
    let (root, client) = (sess.root.clone(), sess.client.clone());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        client.kill();
        root.kill();
    });
    console(6, &format!("■ Session ended ({why})"));
    super::combo_fill(w("debug.threads"), &[], 0);
    update_controls();
    panes::render_all();
    if sess.restart_after {
        let (adapter, cfg) = (sess.adapter, sess.cfg.clone());
        rt::later(0.3, move || launch_adapter(adapter, cfg));
    }
}

/// Ends the adapter when the app quits (its process group).
#[allow(dead_code)]
pub fn kill_all() {
    if let Some(s) = st(|s| s.sess.take()) {
        s.client.kill();
        s.root.kill();
    }
}

// ---------- ask an agent ----------

/// What the session shows, for an agent.
pub fn stopped_prompt() -> Option<String> {
    let (project, src_text) = st(|s| (s.project.clone(), s.src.lines.join("\n")));
    let out: Vec<String> = st(|s| s.console.iter().filter(|c| c.0 <= 1).rev().take(40).map(|c| c.1.clone()).collect::<Vec<_>>().into_iter().rev().collect());
    st(|s| {
        let x = s.sess.as_ref().filter(|x| x.state == Run::Stopped)?;
        let f = x.frames.get(x.frame);
        let mut locals = Vec::new();
        for sc in x.vars.iter().filter(|v| !v.expensive) {
            for v in sc.children.iter().flatten() {
                locals.push((sc.name.clone(), v.name.clone(), v.ty.clone(), v.value.clone()));
            }
        }
        let p = prompt::Stopped {
            project,
            config: x.name.clone(),
            adapter: x.adapter.to_string(),
            reason: x.reason.clone(),
            description: x.desc.clone(),
            exception: x.exception.clone(),
            frames: x.frames.iter().map(|f| if f.path.is_empty() { f.name.clone() } else { format!("{} ({}:{})", f.name, f.path, f.line) }).collect(),
            locals,
            location: f.filter(|f| !f.path.is_empty()).map(|f| format!("{}:{}", f.path, f.line)).unwrap_or_default(),
            snippet: f.filter(|f| s.src.path == f.path).map(|f| prompt::snippet(&src_text, f.line as usize, 6)).unwrap_or_default(),
            output: out,
        };
        Some(prompt::stopped(&p, ""))
    })
}

fn ask_agent() {
    if let Some(p) = stopped_prompt() {
        return super::dialogs::ask_agent(&p);
    }
    let (project, lines) = st(|s| (s.project.clone(), s.console.iter().rev().take(120).map(|c| c.1.clone()).collect::<Vec<_>>()));
    if lines.is_empty() {
        return super::toast("Nothing to send yet: start a session (the stopped state is sent) or have some output in the console");
    }
    let lines: Vec<String> = lines.into_iter().rev().collect();
    super::dialogs::ask_agent(&prompt::log_lines(&project, &lines, "Help me debug this. Here is the debug console of my program (its output and the debugger's messages); explain what went wrong and how to fix it."));
}
