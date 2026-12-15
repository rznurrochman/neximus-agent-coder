//! The engine that runs flows (legacy/server/publish.js PublishManager): one thread per run, nodes one at a time
//! along the wires, ✓ / ✗ ports, live logs, cancel; the run history in the `runs` table of the database; the
//! Schedule and File change triggers while the app is open.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::flow::{self, as_text, now_ms, truthy};
use super::nodes::{self, shq, NodeType, MACHINE};
use super::ssh;
use crate::remote::xfer;
use regex::Regex;
use crate::os::db::{params, Db as Connection};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use crate::os::process::CommandExt;
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const KEEP_RUNS: usize = 30;
const LOG_LIMIT: usize = 192 * 1024;
const OUTPUT_LIMIT: usize = 32 * 1024;

// ---------- the run history ----------

fn db() -> Option<Connection> {
    let c = Connection::open(crate::store::machine_data_dir().join("neximus.db")).ok()?;
    let _ = c.busy_timeout(Duration::from_secs(5));
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, flow_id TEXT NOT NULL, started_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT '', data TEXT NOT NULL) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS runs_by_flow ON runs (flow_id, started_at DESC);",
    )
    .ok()?;
    Some(c)
}

pub fn list_runs(flow_id: &str, limit: usize) -> Vec<Value> {
    let Some(c) = db() else { return Vec::new() };
    let rows = c.query_map("SELECT data FROM runs WHERE flow_id = ?1 ORDER BY started_at DESC, id DESC LIMIT ?2", params![flow_id, limit as i64], |r| r.get::<String>(0));
    rows.map(|r| r.filter_map(Result::ok).filter_map(|s| serde_json::from_str(&s).ok()).collect()).unwrap_or_default()
}

fn save_run(run: &Value) {
    let Some(tx) = db() else { return };
    if tx.execute_batch("BEGIN IMMEDIATE").is_err() {
        return;
    }
    let flow_id = run["flowId"].as_str().unwrap_or("");
    let _ = tx.execute(
        "INSERT INTO runs (id, flow_id, started_at, state, data) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET flow_id = excluded.flow_id, started_at = excluded.started_at, state = excluded.state, data = excluded.data",
        params![run["id"].as_str().unwrap_or(""), flow_id, run["startedAt"].as_i64().unwrap_or(0), run["state"].as_str().unwrap_or(""), run.to_string()],
    );
    let _ = tx.execute(
        "DELETE FROM runs WHERE flow_id = ?1 AND id NOT IN (SELECT id FROM runs WHERE flow_id = ?1 ORDER BY started_at DESC, id DESC LIMIT ?2)",
        params![flow_id, KEEP_RUNS as i64],
    );
    let _ = tx.execute_batch("COMMIT");
}

/// Stores runs again (the Undo of a deleted flow).
pub fn restore_runs(runs: &[Value]) {
    for r in runs {
        save_run(r);
    }
}

pub fn delete_runs(flow_id: &str) {
    if let Some(c) = db() {
        let _ = c.execute("DELETE FROM runs WHERE flow_id = ?1", params![flow_id]);
    }
}

#[cfg(test)]
pub fn summary(run: &Value) -> Value {
    json!({
        "id": run["id"], "flowId": run["flowId"], "flowName": run["flowName"], "state": run["state"], "trigger": run["trigger"],
        "startedAt": run["startedAt"], "endedAt": run["endedAt"], "error": run["error"], "handled": truthy(&run["handled"]),
        "release": run["vars"]["release"]["name"],
    })
}

// ---------- a running run ----------

pub struct Live {
    pub run: Mutex<Value>,
    outputs: Mutex<Map<String, Value>>,
    pub cancel: AtomicBool,
    pub done: AtomicBool,
}

impl Live {
    pub fn id(&self) -> String {
        self.run.lock().unwrap()["id"].as_str().unwrap_or("").to_string()
    }
    pub fn flow_id(&self) -> String {
        self.run.lock().unwrap()["flowId"].as_str().unwrap_or("").to_string()
    }
    pub fn snapshot(&self) -> Value {
        self.run.lock().unwrap().clone()
    }
}

fn control_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]").unwrap())
}

fn log_to(live: &Live, node_id: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    // (the escape sequences are only looked for where there is an ESC, and the text is cleaned before the run is
    // locked; the log is added to in place: copying all of it for every chunk of output held the run for that long)
    let clean = if text.contains('\x1b') { control_re().replace_all(text, "").into_owned() } else { text.to_string() };
    let clean = if clean.contains('\r') { clean.replace("\r\n", "\n").replace('\r', "\n") } else { clean };
    let mut run = live.run.lock().unwrap();
    let Some(st) = run["nodes"].get_mut(node_id) else { return };
    if !st["log"].is_string() {
        st["log"] = json!("");
    }
    let Some(Value::String(log)) = st.get_mut("log") else { return };
    log.push_str(&clean);
    if log.len() > LOG_LIMIT {
        let mut cut = log.len() - LOG_LIMIT + 40;
        while !log.is_char_boundary(cut) {
            cut += 1;
        }
        *log = format!("[... earlier output cut ...]\n{}", &log[cut..]);
    }
}

/// "$ first line" (+ how many more) for the log.
fn script_preview(script: &str) -> String {
    let all: Vec<&str> = script.split('\n').filter(|l| !l.trim().is_empty()).collect();
    let head = all.iter().take(6).copied().collect::<Vec<_>>().join("\n  ");
    let more = if all.len() > 6 { format!("\n  ... ({} more lines)", all.len() - 6) } else { String::new() };
    format!("$ {head}{more}\n")
}

fn pad2(n: u32) -> String {
    format!("{n:02}")
}

/// What {{ templates }} see.
fn context(run: &Value, outputs: &Map<String, Value>) -> Value {
    let started = run["startedAt"].as_i64().unwrap_or(0);
    let l = flow::local(started.div_euclid(1000));
    let files: Vec<String> = run["trigger"]["files"].as_array().map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default();
    json!({
        "flow": {"id": run["flowId"], "name": run["flowName"]},
        "run": {"id": run["id"], "startedAt": crate::agents::iso(started), "release": run["releaseName"]},
        "trigger": {"type": run["trigger"]["type"], "node": run["trigger"]["node"], "files": files.join("\n"), "count": files.len()},
        "release": if run["vars"]["release"].is_object() { run["vars"]["release"].clone() } else { json!({}) },
        "git": if run["vars"]["git"].is_object() { run["vars"]["git"].clone() } else { json!({}) },
        "nodes": Value::Object(outputs.clone()),
        "date": {"iso": crate::agents::iso(started), "date": format!("{:04}-{}-{}", l.year, pad2(l.month), pad2(l.day)), "time": format!("{}:{}", pad2(l.hour), pad2(l.minute))},
    })
}

pub struct RunEnv {
    pub servers: Vec<Value>,
    pub default_shell: String,
    /// a dry run (Test): every node checks what it would need and changes nothing; not kept in the history
    pub dry: bool,
}

#[derive(Default)]
struct RemoteOpts<'a> {
    stdin: Option<&'a mut dyn Read>,
    set_e: bool,
    login: bool,
    quiet: bool,
    max_out: usize,
    timeout_min: f64,
    /// a POSIX sh script: run by sh, whatever the login shell of the user is (fish, csh)
    posix: bool,
}

struct Ctx<'a> {
    live: &'a Live,
    node_id: String,
    env: &'a RunEnv,
    ssh: &'a mut HashMap<String, ssh::Conn>,
    work_dir: PathBuf,
}

impl Ctx<'_> {
    fn log(&self, text: &str) {
        log_to(self.live, &self.node_id, text);
    }
    fn cancelled(&self) -> bool {
        self.live.cancel.load(Ordering::Relaxed)
    }
    fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err("Cancelled.".into())
        } else {
            Ok(())
        }
    }
    fn sleep(&self, secs: f64) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs_f64(secs.max(0.0));
        while Instant::now() < end {
            self.check()?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
    fn release_name(&self) -> String {
        self.live.run.lock().unwrap()["releaseName"].as_str().unwrap_or("").to_string()
    }
    fn release(&self) -> Value {
        self.live.run.lock().unwrap()["vars"]["release"].clone()
    }
    fn set_var(&self, key: &str, v: Value) {
        self.live.run.lock().unwrap()["vars"][key] = v;
    }
    fn expand(&self, text: &str) -> String {
        let ctx = context(&self.live.run.lock().unwrap(), &self.live.outputs.lock().unwrap());
        flow::expand_template(text, &ctx)
    }

    fn conn(&mut self, server_id: &str) -> Result<&ssh::Conn, String> {
        if !self.ssh.contains_key(server_id) {
            let server = self.env.servers.iter().find(|s| s["id"].as_str() == Some(server_id)).cloned().ok_or("The server of this node was deleted. Pick another one.")?;
            let name = server["name"].as_str().unwrap_or("").to_string();
            if server["protocol"].as_str().unwrap_or("ssh") != "ssh" {
                return Err(format!("{name} is an FTP server; this node needs an SSH server."));
            }
            let password = ssh::password_of(&server)?;
            self.log(&format!("Connecting to {name}...\n"));
            let conn = match ssh::connect(&server, &password, None) {
                Ok((c, _)) => c,
                Err(ssh::ConnectError::HostKey(_)) => return Err(format!("The host key of {name} is not trusted yet. Open this node and click \"Test connection\" to check and trust it.")),
                Err(ssh::ConnectError::Other(e)) => return Err(e),
            };
            self.ssh.insert(server_id.to_string(), conn);
        }
        Ok(&self.ssh[server_id])
    }

    /// Forgets the connection to a server (after it dropped): the next command connects again.
    fn drop_conn(&mut self, server_id: &str) {
        self.ssh.remove(server_id);
    }

    /// Runs a script on a server: (exit code, output when quiet).
    fn remote(&mut self, server_id: &str, script: &str, o: RemoteOpts) -> Result<(i32, String), String> {
        self.check()?;
        let mut command = if o.set_e { format!("set -e\n{script}") } else { script.to_string() };
        if o.login {
            command = format!("exec \"${{SHELL:-/bin/sh}}\" -lc {}", shq(&command));
        }
        if o.posix && !o.login {
            command = xfer::sh(&command);
        }
        if !o.quiet {
            self.log(&script_preview(script));
        }
        let timeout = Duration::from_secs_f64(if o.timeout_min > 0.0 { o.timeout_min * 60.0 } else { 30.0 * 60.0 });
        let max = if o.max_out > 0 { o.max_out } else { 1024 * 1024 };
        let live = self.live;
        let node = self.node_id.clone();
        let quiet = o.quiet;
        let mut stdin = o.stdin;
        let conn = self.conn(server_id)?;
        let mut text = String::new();
        let code = ssh::exec(
            conn,
            &command,
            stdin.take(),
            &mut |s, err| {
                if quiet {
                    if !err {
                        text.push_str(s);
                        if text.len() > max * 2 {
                            let mut cut = text.len() - max;
                            while !text.is_char_boundary(cut) {
                                cut += 1;
                            }
                            text.drain(..cut);
                        }
                    }
                } else {
                    log_to(live, &node, s);
                }
            },
            &live.cancel,
            timeout,
        )?;
        Ok((code, text))
    }

    fn spawn(&self, mut cmd: Command, quiet: bool, timeout: Duration, max_out: usize, name: &str, missing: Option<String>) -> Result<(i32, String), String> {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        let mut child = cmd.spawn().map_err(|e| match (&missing, e.kind()) {
            (Some(m), std::io::ErrorKind::NotFound) => m.clone(),
            _ => format!("Could not start {name}: {e}"),
        })?;
        let pid = child.id() as i32;
        let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
        for (err, mut pipe) in [(false, Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>), (true, Box::new(child.stderr.take().unwrap()) as Box<dyn Read + Send>)] {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 16 * 1024];
                while let Ok(n) = pipe.read(&mut buf) {
                    if n == 0 || tx.send((err, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let started = Instant::now();
        let (mut o, mut e) = (ssh::Utf8Buf::default(), ssh::Utf8Buf::default());
        let mut stdout = String::new();
        let mut failure: Option<String> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((err, bytes)) => {
                    let text = if err { e.push(&bytes) } else { o.push(&bytes) };
                    if quiet {
                        if !err {
                            stdout.push_str(&text);
                            if stdout.len() > max_out * 2 {
                                let mut cut = stdout.len() - max_out;
                                while !stdout.is_char_boundary(cut) {
                                    cut += 1;
                                }
                                stdout.drain(..cut);
                            }
                        }
                    } else {
                        self.log(&text);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if failure.is_none() {
                if self.cancelled() {
                    failure = Some("Cancelled.".into());
                } else if started.elapsed() > timeout {
                    failure = Some(format!("Timed out after {} minutes.", (timeout.as_secs() + 30) / 60));
                }
                if failure.is_some() {
                    unsafe { crate::os::kill(-pid, libc::SIGKILL) };
                }
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if let Some(f) = failure {
            return Err(f);
        }
        Ok((status.code().unwrap_or(1), stdout))
    }

    /// The shell of a node ("default": the one of Settings): its key and its program.
    fn shell_of(&self, shell: &str) -> Result<(String, String), String> {
        let key = if shell.is_empty() || shell == "default" { self.env.default_shell.clone() } else { shell.to_string() };
        let key = if key.is_empty() || key == "default" { "bash".to_string() } else { key };
        let exe_name = crate::agents::SHELLS.iter().find(|s| s.key == key).map(|s| s.exe).unwrap_or(key.as_str());
        let exe = crate::agents::which(exe_name).ok_or_else(|| format!("The shell \"{key}\" was not found on {MACHINE}."))?;
        Ok((key, exe))
    }

    /// A command on this machine in a shell, stopping at the first failing command.
    fn local(&self, folder: &str, command: &str, shell: &str, timeout_min: f64) -> Result<i32, String> {
        if !Path::new(folder).nx_is_dir() {
            return Err(format!("Folder not found on {MACHINE}: {folder}"));
        }
        let (key, exe) = self.shell_of(shell)?;
        let mut cmd = Command::new(exe);
        match key.as_str() {
            "pwsh" | "powershell" => {
                let script = format!("$ErrorActionPreference = 'Stop'\n$PSNativeCommandUseErrorActionPreference = $true\n{command}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}");
                let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
                use base64::Engine;
                cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &base64::engine::general_purpose::STANDARD.encode(bytes)]);
            }
            "fish" => {
                cmd.args(["-l", "-c", command]);
            }
            _ => {
                cmd.args(["-lc", &format!("set -e\n{command}")]);
            }
        }
        cmd.current_dir(folder).env("CI", "1");
        self.log(&format!("{folder}\n{}", script_preview(command)));
        let t = Duration::from_secs_f64(if timeout_min > 0.0 { timeout_min * 60.0 } else { 30.0 * 60.0 });
        self.spawn(cmd, false, t, OUTPUT_LIMIT, &key, None).map(|(c, _)| c)
    }

    /// A program of this machine without a shell (git). quiet: not logged, the output is returned.
    fn exec(&self, file: &str, args: &[&str], cwd: &Path, quiet: bool) -> Result<(i32, String), String> {
        self.check()?;
        if !quiet {
            let shown: Vec<String> = args.iter().map(|a| if a.contains(' ') || a.contains('"') { format!("{a:?}") } else { a.to_string() }).collect();
            self.log(&format!("$ {file} {}\n", shown.join(" ")));
        }
        let mut cmd = Command::new(file);
        cmd.args(args).current_dir(cwd).env("GIT_TERMINAL_PROMPT", "0");
        self.spawn(cmd, quiet, Duration::from_secs(30 * 60), OUTPUT_LIMIT, file, Some(format!("{file} is not installed on {MACHINE} (or not on PATH).")))
    }
}

fn s<'a>(cfg: &'a Value, k: &str) -> &'a str {
    cfg[k].as_str().unwrap_or("")
}
fn n(cfg: &Value, k: &str) -> f64 {
    cfg[k].as_f64().unwrap_or(0.0)
}
fn b(cfg: &Value, k: &str) -> bool {
    truthy(&cfg[k])
}

// ---------- the deploy helpers ----------

struct LocalEntry {
    rel: String,
    dir: bool,
    size: u64,
    mtime: i64, // whole seconds
}

/// Every file and folder under `root`, minus the excluded ones (patterns and unticked paths). Links are left out.
fn collect(root: &Path, exclude: &str, untick: &str) -> Vec<LocalEntry> {
    let skip = nodes::glob_matcher(exclude);
    let unticked = nodes::unticked_set(untick);
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = crate::os::fs::read_dir(&dir) else { continue };
        let mut list: Vec<_> = rd.flatten().collect();
        list.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in list {
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if skip.as_ref().is_some_and(|m| m.is_match(&r)) || nodes::is_unticked(&r, &unticked) {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            let Ok(meta) = e.metadata() else { continue };
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            if ft.nx_is_dir() {
                out.push(LocalEntry { rel: r.clone(), dir: true, size: 0, mtime });
                subdirs.push((e.path(), r));
            } else if ft.nx_is_file() {
                out.push(LocalEntry { rel: r, dir: false, size: meta.len(), mtime });
            }
        }
        for d in subdirs.into_iter().rev() {
            stack.push(d);
        }
    }
    out
}

/// Counts what goes through, for the progress lines of an upload.
struct Counting<'a, R: Read> {
    inner: R,
    sent: u64,
    last: Instant,
    log: &'a dyn Fn(&str),
    /// "compressed, tar+zstd -3" or "tar, no compression"
    tag: String,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.sent += n as u64;
        if self.last.elapsed() > Duration::from_secs(2) {
            self.last = Instant::now();
            (self.log)(&format!("  uploaded {} ({})\n", nodes::format_size(self.sent), self.tag));
        }
        Ok(n)
    }
}

/// target/releases/<name> (or the target itself), filled by `fill`, then switched and pruned.
fn deploy_into(ctx: &mut Ctx, cfg: &Value, fill: &mut dyn FnMut(&mut Ctx, &str) -> Result<(), String>) -> Result<Value, String> {
    let target = s(cfg, "target").trim_end_matches('/').to_string();
    if !target.starts_with('/') {
        return Err("Target folder must be an absolute path on the server, e.g. /var/www/app.".into());
    }
    let server = s(cfg, "server").to_string();
    if s(cfg, "strategy") != "releases" {
        fill(ctx, &target)?;
        return Ok(json!({}));
    }
    let name = ctx.release_name();
    let dest = format!("{target}/releases/{name}");
    let (_, prev) = ctx.remote(&server, &format!("readlink {} 2>/dev/null || true", shq(&format!("{target}/current"))), RemoteOpts { quiet: true, ..Default::default() })?;
    let prev = prev.trim();
    let previous = if prev.is_empty() { String::new() } else { prev.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string() };
    ctx.set_var("release", json!({"name": name, "path": dest, "base": target, "previous": previous}));
    fill(ctx, &dest)?;
    if b(cfg, "activate") {
        let (code, _) = ctx.remote(&server, &nodes::switch_script(&target, &name), RemoteOpts { posix: true, ..Default::default() })?;
        if code != 0 {
            return Err("Could not switch the release.".into());
        }
        ctx.remote(&server, &nodes::prune_script(&target, n(cfg, "keep")), RemoteOpts { posix: true, ..Default::default() })?;
    } else {
        ctx.log(&format!("Release {name} is ready in {dest}; \"current\" was not switched.\n"));
    }
    Ok(json!({"release": name}))
}

/// tests: compare and send a tar stream even where rsync would work
#[cfg(test)]
static NO_RSYNC: AtomicBool = AtomicBool::new(false);

/// The programs of a server (tar, zstd, gzip, rsync, hashes), asked once in a while.
fn server_tools(ctx: &mut Ctx, server: &str) -> xfer::Tools {
    xfer::remote_tools(server, |cmd| ctx.remote(server, cmd, RemoteOpts { quiet: true, max_out: 16 * 1024, ..Default::default() }).map(|(_, out)| out))
}

/// The speed of the link to a server (a timed probe, remembered for a while).
fn server_speed(ctx: &mut Ctx, server: &str) -> Option<f64> {
    if let Some(s) = xfer::known_speed(server) {
        return Some(s);
    }
    let cmd = xfer::sink_command();
    let speed = xfer::measure(&mut |data: &[u8]| {
        let mut r: &[u8] = data;
        let (code, _) = ctx.remote(server, &cmd, RemoteOpts { stdin: Some(&mut r), quiet: true, ..Default::default() })?;
        if code == 0 { Ok(()) } else { Err(format!("exit code {code}")) }
    })?;
    xfer::remember_speed(server, speed);
    Some(speed)
}

/// rsync to a server through the system ssh, when a login with it works (the host key is the one this run's
/// connection checked).
fn server_rsync(ctx: &mut Ctx, server: &str) -> Option<xfer::Rsync> {
    let srv = ctx.env.servers.iter().find(|s| s["id"].as_str() == Some(server))?.clone();
    let password = ssh::password_of(&srv).ok()?;
    let blob = ctx.conn(server).ok()?.sess.host_key()?.0.to_vec();
    let kind = crate::remote::ssh::blob_type(&blob);
    let r = xfer::rsync_for(&srv, &password, Some((&kind, &blob))).ok()?;
    r.works(server).then_some(r)
}

fn speed_text(speed: f64) -> String {
    format!("about {}/s", nodes::format_size(speed as u64))
}

/// Sends a folder of this machine to the server: one tar stream (made by the system's tar, compressed with zstd or gzip
/// as the link needs), or rsync when only the changes are wanted and it can reach the server.
fn upload_folder(ctx: &mut Ctx, cfg: &Value, folder: &str, exclude: &str, untick: &str) -> Result<Value, String> {
    let root = PathBuf::from(folder);
    if !root.nx_is_dir() {
        return Err(format!("Folder not found on {MACHINE}: {folder}"));
    }
    let mut entries = collect(&root, exclude, untick);
    let files: Vec<&LocalEntry> = entries.iter().filter(|e| !e.dir).collect();
    ctx.log(&format!("{} files, {} from {folder}\n", files.len(), nodes::format_size(files.iter().map(|f| f.size).sum())));
    let local_tools = xfer::local_tools();
    if !local_tools.tar {
        return Err(format!("tar is not installed on {MACHINE}."));
    }
    let server = s(cfg, "server").to_string();
    let tools = server_tools(ctx, &server);
    // the compression: none on a LAN or for files that are compressed already, stronger as the link is slower
    let packed = xfer::mostly_packed(files.iter().map(|f| (f.rel.as_str(), f.size)));
    let can = (local_tools.zstd && tools.zstd) || (local_tools.gzip && tools.gzip);
    let speed = if packed || !can { None } else { server_speed(ctx, &server) };
    let codec = xfer::choose_codec(speed, packed, &local_tools, &tools);
    ctx.log(&match (packed, speed) {
        (true, _) => "Most of the bytes are compressed files already: no compression.\n".to_string(),
        (_, Some(sp)) if codec.is_none() && sp >= xfer::FAST_LINK => format!("Fast link ({}): no compression.\n", speed_text(sp)),
        (_, Some(sp)) => format!("Link to the server: {}, compression: {}.\n", speed_text(sp), codec.label()),
        (_, None) if !can => "zstd and gzip are not on both sides: no compression.\n".to_string(),
        (_, None) => format!("Compression: {}.\n", codec.label()),
    });
    let target = s(cfg, "target").trim_end_matches('/').to_string();
    let releases = s(cfg, "strategy") == "releases";
    // only the changes: rsync, when both sides have it and the system ssh logs in by itself
    #[cfg(test)]
    let no_rsync = NO_RSYNC.load(Ordering::Relaxed);
    #[cfg(not(test))]
    let no_rsync = false;
    // archive first: one file uploaded (resumable, checked), then extracted; the changes are found by comparing
    let archive = s(cfg, "transfer") == "archive";
    if b(cfg, "skipSame") && target.starts_with('/') && local_tools.rsync && tools.rsync && !no_rsync && !archive {
        if let Some(r) = server_rsync(ctx, &server) {
            return rsync_upload(ctx, cfg, &r, folder, &entries, !codec.is_none());
        }
        ctx.log("rsync is on both sides, but the system ssh cannot log in to the server by itself: comparing the files and sending a tar stream.\n");
    }
    let mut kept: Vec<String> = Vec::new();
    if b(cfg, "skipSame") {
        let base = if releases { format!("{target}/current") } else { target.clone() };
        if target.starts_with('/') {
            let (code, out) = ctx.remote(&server, &nodes::remote_list_script(&base), RemoteOpts { posix: true, quiet: true, max_out: 64 * 1024 * 1024, ..Default::default() })?;
            if code == 3 {
                ctx.log(&format!("Nothing to compare with yet in {base}: uploading every file.\n"));
            } else if code != 0 {
                ctx.log(&format!("Could not list the files in {base} on the server (exit code {code}): uploading every file.\n"));
            } else {
                let remote = nodes::parse_remote_list(&out);
                let mut other_time: Vec<String> = Vec::new();
                for f in &files {
                    match remote.get(&f.rel) {
                        Some((size, mt)) if *size == f.size && *mt == f.mtime => kept.push(f.rel.clone()),
                        Some((size, _)) if *size == f.size => other_time.push(f.rel.clone()),
                        _ => {}
                    }
                }
                let where_ = if releases { "the live release".to_string() } else { base.clone() };
                ctx.log(&format!("{} files have the same time and size in {where_}: {}.\n", kept.len(), if kept.is_empty() { "uploading them all" } else { "not uploading them" }));
                // the same size but another time: the same content is not sent either
                if !other_time.is_empty() {
                    if let Some(kind) = xfer::choose_hash(&local_tools, &tools) {
                        let list = xfer::nul_list(&other_time);
                        let mut reader: &[u8] = &list;
                        let (_, out) = ctx.remote(&server, &xfer::remote_hash_script(&base, kind), RemoteOpts { stdin: Some(&mut reader), quiet: true, max_out: 64 * 1024 * 1024, ..Default::default() })?;
                        let theirs = xfer::parse_sums(&out);
                        let ours = xfer::local_sums(&root, &other_time, kind).unwrap_or_default();
                        let same: Vec<String> = other_time.iter().filter(|r| ours.get(*r).is_some_and(|h| theirs.get(*r) == Some(h))).cloned().collect();
                        ctx.log(&format!(
                            "{} of {} files with the same size but another time have the same content ({}): {}.\n",
                            same.len(),
                            other_time.len(),
                            kind.label(),
                            if same.is_empty() { "uploading them" } else { "not uploading them" }
                        ));
                        kept.extend(same);
                    }
                }
                let skip: HashSet<&String> = kept.iter().collect();
                entries.retain(|e| e.dir || !skip.contains(&e.rel));
            }
        }
    }
    let sending: Vec<String> = entries.iter().map(|e| e.rel.clone()).collect();
    let send_files = entries.iter().filter(|e| !e.dir).count();
    let total: u64 = entries.iter().filter(|e| !e.dir).map(|e| e.size).sum();
    let strategy = s(cfg, "strategy").to_string();
    let target_base = target.clone();
    let method = if codec.is_none() { "tar".to_string() } else { format!("tar+{}", codec.label()) };
    if archive {
        return archive_upload(ctx, cfg, folder, &sending, kept, codec, &tools, send_files, total);
    }
    deploy_into(ctx, cfg, &mut |ctx: &mut Ctx, dest: &str| {
        if strategy == "releases" {
            copy_unchanged(ctx, &server, &target_base, dest, &kept)?;
        }
        // the system's tar makes the stream from the list of entries (folders without their content), a compressor
        // on every core squeezes it
        let mut packer = xfer::pack(xfer::Source::Tar { dir: Path::new(folder), names: xfer::nul_list(&sending), recursive: false }, codec)?;
        let live = ctx.live;
        let node = ctx.node_id.clone();
        let log = move |t: &str| log_to(live, &node, t);
        let tag = if codec.is_none() { "tar, no compression".to_string() } else { format!("compressed, {method}") };
        let mut counting = Counting { inner: packer.take(), sent: 0, last: Instant::now(), log: &log, tag };
        let unpack = if codec.is_none() {
            format!("mkdir -p {d} && tar -xf - -C {d} --no-same-owner", d = shq(dest))
        } else {
            format!("mkdir -p {d} && {} | tar -xf - -C {d} --no-same-owner", codec.decompress_sh(), d = shq(dest))
        };
        let res = ctx.remote(&server, &unpack, RemoteOpts { stdin: Some(&mut counting), ..Default::default() });
        let sent = counting.sent;
        drop(counting);
        if !matches!(res, Ok((0, _))) {
            packer.kill();
        }
        let packed = packer.finish();
        let (code, _) = res?;
        if code == 127 {
            return Err(if codec.is_none() { "tar is not installed on the server.".into() } else { format!("tar or {} is not installed on the server.", codec.name()) });
        }
        if code != 0 {
            return Err(format!("Unpacking on the server failed (exit code {code})."));
        }
        packed?;
        let how = if codec.is_none() { "sent as is".to_string() } else { format!("{} compressed", nodes::format_size(sent)) };
        ctx.log(&format!("Uploaded {send_files} files ({}, {how}) to {dest} via {method}\n", nodes::format_size(total)));
        Ok(())
    })
}

/// Copies the unchanged files of the live release (target/current) into a new release, on the server.
fn copy_unchanged(ctx: &mut Ctx, server: &str, target: &str, dest: &str, kept: &[String]) -> Result<(), String> {
    if kept.is_empty() {
        return Ok(());
    }
    // the names are data, never options: NUL-separated for GNU tar (which then takes "-x" or a name with a newline as
    // a name), and "./" in front of a leading "-" for the other tars
    let gnu = server_tools(ctx, server).gnu_tar;
    let (list, flag): (Vec<u8>, &str) = if gnu {
        (xfer::nul_list(kept), "--null ")
    } else {
        (kept.iter().map(|k| if k.starts_with('-') { format!("./{k}\n") } else { format!("{k}\n") }).collect::<String>().into_bytes(), "")
    };
    let mut reader: &[u8] = &list;
    let current = format!("{target}/current");
    let (code, _) = ctx.remote(
        server,
        &format!("mkdir -p {} && cd {} && tar -cf - {flag}-T - | tar -xf - -C {} --no-same-owner", shq(dest), shq(&current), shq(dest)),
        RemoteOpts { stdin: Some(&mut reader), quiet: true, posix: true, ..Default::default() },
    )?;
    if code != 0 {
        return Err(format!("Copying the unchanged files from the live release failed (exit code {code})."));
    }
    ctx.log(&format!("Copied {} unchanged files from the live release on the server\n", kept.len()));
    Ok(())
}

// ---------- upload: archive first ----------

/// The folder on the server where the archive of an "archive first" upload waits. It stays there after a failure, so
/// the next try (or the next run, when the files did not change) only sends the rest of it.
const ARCHIVE_DIR: &str = "\"$HOME/.cache/neximus-upload\"";

/// The archive `name` (hex and dots only) on the server, as a shell word.
fn remote_archive(name: &str) -> String {
    format!("\"$HOME/.cache/neximus-upload/{name}\"")
}

fn archive_ext(codec: xfer::Codec) -> &'static str {
    match codec {
        xfer::Codec::None => "tar",
        xfer::Codec::Zstd(_) => "tar.zst",
        xfer::Codec::Gzip(_) => "tar.gz",
    }
}

/// A file of this machine deleted when dropped.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = crate::os::fs::remove_file(&self.0);
    }
}

/// Packs `names` (relative to `folder`) into one archive file of this machine: (file, size, sha256 in hex). The file
/// goes to the data folder, not /tmp, which often lives in memory.
fn make_archive(ctx: &Ctx, folder: &str, names: &[String], codec: xfer::Codec) -> Result<(TempFile, u64, String), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let dir = crate::store::data_dir().join("work").join("upload");
    crate::os::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = TempFile(dir.join(format!("{}-{}-{}.{}", ctx.node_id.replace(|c: char| !c.is_ascii_alphanumeric(), "_"), std::process::id(), now_ms(), archive_ext(codec))));
    let mut file = std::io::BufWriter::with_capacity(1 << 20, crate::os::fs::File::create(&tmp.0).map_err(|e| format!("{}: {e}", tmp.0.display()))?);
    let mut packer = xfer::pack(xfer::Source::Tar { dir: Path::new(folder), names: xfer::nul_list(names), recursive: false }, codec)?;
    let mut from = packer.take();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut size = 0u64;
    let mut last = Instant::now();
    let res: Result<(), String> = loop {
        if ctx.cancelled() {
            break Err("Cancelled.".into());
        }
        let n = match from.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(format!("Packing the files failed: {e}")),
        };
        hasher.update(&buf[..n]);
        if let Err(e) = file.write_all(&buf[..n]) {
            break Err(format!("Writing the archive on {MACHINE} failed: {e}"));
        }
        size += n as u64;
        if last.elapsed() > Duration::from_secs(2) {
            last = Instant::now();
            ctx.log(&format!("  packed {}\n", nodes::format_size(size)));
        }
    };
    drop(from);
    if res.is_err() {
        packer.kill();
    }
    let packed = packer.finish();
    res?;
    packed?;
    file.flush().map_err(|e| format!("Writing the archive on {MACHINE} failed: {e}"))?;
    let sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((tmp, size, sha))
}

/// Why one try of sending the archive stopped.
enum SendError {
    /// the connection dropped: connect again and go on
    Link(String),
    /// the server refused (disk full, no permission...) or the run was cancelled: stop
    Stop(String),
}

/// One try: goes on from what the server already has of the archive.
fn send_archive_once(ctx: &mut Ctx, server: &str, local: &Path, size: u64, name: &str) -> Result<(), SendError> {
    use std::io::{Seek, SeekFrom};
    let link = |ctx: &Ctx, e: String| if ctx.cancelled() { SendError::Stop("Cancelled.".into()) } else { SendError::Link(e) };
    let rpath = remote_archive(name);
    // archives left by failed runs more than a week ago are deleted
    let prep = format!(
        "mkdir -p {d} || exit 1\nfind {d} -type f -mtime +7 -exec rm -f {{}} + 2>/dev/null\nif [ -f {rpath} ]; then wc -c < {rpath}; else echo 0; fi",
        d = ARCHIVE_DIR
    );
    let (code, out) = ctx.remote(server, &prep, RemoteOpts { quiet: true, posix: true, ..Default::default() }).map_err(|e| link(ctx, e))?;
    if code != 0 {
        return Err(SendError::Stop(format!("Could not make ~/.cache/neximus-upload on the server (exit code {code}).")));
    }
    let mut have: u64 = out.lines().rev().find_map(|l| l.trim().parse().ok()).unwrap_or(0);
    if have > size {
        have = 0; // another file under this name: written again from the start
    }
    if have == size {
        ctx.log("The whole archive is on the server already (an earlier try).\n");
        return Ok(());
    }
    if have > 0 {
        ctx.log(&format!("The server has {} of {} already: going on from there.\n", nodes::format_size(have), nodes::format_size(size)));
    }
    let mut file = crate::os::fs::File::open(local).map_err(|e| SendError::Stop(format!("{}: {e}", local.display())))?;
    file.seek(SeekFrom::Start(have)).map_err(|e| SendError::Stop(e.to_string()))?;
    let live = ctx.live;
    let node = ctx.node_id.clone();
    let log = move |t: &str| log_to(live, &node, t);
    let mut counting = Counting { inner: file, sent: have, last: Instant::now(), log: &log, tag: format!("archive of {}", nodes::format_size(size)) };
    let redirect = if have == 0 { ">" } else { ">>" };
    // a dead link is noticed by the socket (TCP_USER_TIMEOUT), so the time limit only stops endless uploads
    // (what cat says goes to its output, which is all that comes back from a quiet command)
    let res = ctx.remote(server, &format!("cat {redirect} {rpath} 2>&1"), RemoteOpts { stdin: Some(&mut counting), quiet: true, posix: true, timeout_min: 24.0 * 60.0, ..Default::default() });
    let sent = counting.sent;
    drop(counting);
    match res {
        Ok((0, _)) if sent == size => Ok(()),
        Ok((0, _)) => Err(SendError::Link(format!("only {} of {} arrived", nodes::format_size(sent), nodes::format_size(size)))),
        // cat itself failed and said why (disk full, quota, no permission): trying again would not help
        Ok((code, said)) if !said.trim().is_empty() => Err(SendError::Stop(format!("Writing the archive on the server failed (exit code {code}): {}", xfer::last_lines(&said, 2)))),
        // the session ended under the command: a link problem when bytes went through, else the server refused
        Ok((code, _)) if sent > have => Err(SendError::Link(format!("the upload stopped (exit code {code})"))),
        Ok((code, _)) => Err(SendError::Stop(format!("Writing the archive on the server failed (exit code {code}). Is the disk full?"))),
        Err(e) => Err(link(ctx, e)),
    }
}

/// How much of the archive `name` the server has (0 when it cannot be asked right now).
fn archive_on_server(ctx: &mut Ctx, server: &str, name: &str) -> u64 {
    let rpath = remote_archive(name);
    ctx.remote(server, &format!("wc -c < {rpath} 2>/dev/null || echo 0"), RemoteOpts { quiet: true, posix: true, ..Default::default() })
        .ok()
        .and_then(|(_, out)| out.lines().rev().find_map(|l| l.trim().parse().ok()))
        .unwrap_or(0)
}

/// Sends the archive to the server, connecting again and going on after a dropped connection, then checks its sha256
/// there (sent once more from the start when it does not match).
fn send_archive(ctx: &mut Ctx, server: &str, local: &Path, size: u64, sha: &str, name: &str, tools: &xfer::Tools) -> Result<(), String> {
    const TRIES: u32 = 6;
    let rpath = remote_archive(name);
    let mut fails = 0u32;
    let mut sent_again = false;
    // what the server had when the last try failed: a try that got further is progress, not one more failure
    let mut reached = 0u64;
    loop {
        let step = match send_archive_once(ctx, server, local, size, name) {
            Ok(()) if !tools.sha256 => {
                ctx.log("sha256sum is not on the server: only the size of the archive was checked.\n");
                return Ok(());
            }
            Ok(()) => match ctx.remote(server, &format!("sha256sum {rpath}"), RemoteOpts { quiet: true, posix: true, ..Default::default() }) {
                Ok((0, out)) => {
                    let theirs = out.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                    if theirs == sha {
                        ctx.log("sha256 checked on the server: the archive is complete.\n");
                        return Ok(());
                    }
                    if sent_again {
                        return Err("The archive on the server does not match (sha256) even after sending it again from the start.".into());
                    }
                    ctx.log("The archive on the server does not match (sha256): sending it again from the start.\n");
                    ctx.remote(server, &format!("rm -f {rpath}"), RemoteOpts { quiet: true, posix: true, ..Default::default() })?;
                    sent_again = true;
                    fails = 0;
                    continue;
                }
                Ok((code, _)) => return Err(format!("Checking the archive on the server failed (sha256sum exit code {code}).")),
                Err(e) if ctx.cancelled() => return Err(e),
                Err(e) => SendError::Link(e),
            },
            Err(e) => e,
        };
        match step {
            SendError::Stop(e) => return Err(e),
            SendError::Link(e) => {
                fails += 1;
                if fails >= TRIES {
                    return Err(format!("The upload kept failing ({e}). What arrived stays in ~/.cache/neximus-upload on the server: the next run goes on from there."));
                }
                let wait = 2u64 << fails.min(4); // 4, 8, 16, 32, 32 s
                ctx.log(&format!("Connection lost ({e}). Connecting again in {wait} s (try {} of {TRIES}) and going on from where it stopped...\n", fails + 1));
                ctx.drop_conn(server);
                ctx.sleep(wait as f64)?;
                // a large archive over a poor link is cut many times: the count starts again whenever more arrived
                let now_there = archive_on_server(ctx, server, name);
                if now_there > reached {
                    reached = now_there;
                    fails = 0;
                } else {
                    ctx.drop_conn(server);
                }
            }
        }
    }
}

/// Archive first: packs what is sent into one file here, uploads it (resumable, sha256-checked), then extracts it into
/// the target (or a new release, next to the unchanged files copied from the live one) and deletes it on both sides.
#[allow(clippy::too_many_arguments)]
fn archive_upload(ctx: &mut Ctx, cfg: &Value, folder: &str, sending: &[String], kept: Vec<String>, codec: xfer::Codec, tools: &xfer::Tools, send_files: usize, total: u64) -> Result<Value, String> {
    let server = s(cfg, "server").to_string();
    let target = s(cfg, "target").trim_end_matches('/').to_string();
    if !target.starts_with('/') {
        return Err("Target folder must be an absolute path on the server, e.g. /var/www/app.".into());
    }
    ctx.log(&format!("Packing {send_files} files ({}) into one archive on {MACHINE}...\n", nodes::format_size(total)));
    let (local, size, sha) = make_archive(ctx, folder, sending, codec)?;
    // named by its content: the same files give the same name, so a later run resumes what an earlier one left
    let name = format!("{}.{}", &sha[..32], archive_ext(codec));
    let how = if codec.is_none() { "tar, no compression".to_string() } else { format!("tar + {}", codec.label()) };
    ctx.log(&format!("Archive {name}: {} ({how}), sha256 {}…\n", nodes::format_size(size), &sha[..16]));
    send_archive(ctx, &server, &local.0, size, &sha, &name, tools)?;
    drop(local);
    let rpath = remote_archive(&name);
    let releases = s(cfg, "strategy") == "releases";
    deploy_into(ctx, cfg, &mut |ctx: &mut Ctx, dest: &str| {
        if releases {
            copy_unchanged(ctx, &server, &target, dest, &kept)?;
        }
        let d = shq(dest);
        let unpack = if codec.is_none() {
            format!("mkdir -p {d} && tar -xf {rpath} -C {d} --no-same-owner")
        } else {
            format!("mkdir -p {d} && {} < {rpath} | tar -xf - -C {d} --no-same-owner", codec.decompress_sh())
        };
        let (code, _) = ctx.remote(&server, &unpack, RemoteOpts { posix: true, ..Default::default() })?;
        if code == 127 {
            return Err(if codec.is_none() { "tar is not installed on the server.".into() } else { format!("tar or {} is not installed on the server.", codec.name()) });
        }
        if code != 0 {
            return Err(format!("Extracting the archive on the server failed (exit code {code}). It stays in ~/.cache/neximus-upload for the next try."));
        }
        ctx.remote(&server, &format!("rm -f {rpath}"), RemoteOpts { quiet: true, posix: true, ..Default::default() })?;
        ctx.log(&format!("Extracted {send_files} files ({}, {} uploaded) into {dest}; the archive was deleted on both sides.\n", nodes::format_size(total), nodes::format_size(size)));
        Ok(())
    })
}

/// Sends only what changed with rsync (into the target, or into a new release next to the live one: unchanged files
/// are copied there on the server and changed ones go as deltas against the live release).
fn rsync_upload(ctx: &mut Ctx, cfg: &Value, r: &xfer::Rsync, folder: &str, entries: &[LocalEntry], compress: bool) -> Result<Value, String> {
    let server = s(cfg, "server").to_string();
    let target = s(cfg, "target").trim_end_matches('/').to_string();
    let releases = s(cfg, "strategy") == "releases";
    let names: Vec<String> = entries.iter().map(|e| e.rel.clone()).collect();
    let list = xfer::nul_list(&names);
    let total: u64 = entries.iter().filter(|e| !e.dir).map(|e| e.size).sum();
    let method = if compress { "rsync -z" } else { "rsync" };
    deploy_into(ctx, cfg, &mut |ctx: &mut Ctx, dest: &str| {
        let mut args: Vec<std::ffi::OsString> = ["-s", "-lpt", "--partial", "--files-from=-", "--from0"].iter().map(Into::into).collect();
        if compress {
            args.push("-z".into());
        }
        let mut prep = format!("mkdir -p {}", shq(dest));
        if releases {
            let current = format!("{target}/current");
            prep.push_str(&format!(" && if [ -d {c} ]; then echo has-current; fi", c = shq(&current)));
        }
        let (code, out) = ctx.remote(&server, &xfer::sh(&prep), RemoteOpts { quiet: true, ..Default::default() })?;
        if code != 0 {
            return Err(format!("Could not make {dest} on the server (exit code {code})."));
        }
        if out.contains("has-current") {
            args.push(format!("--copy-dest={target}/current/").into());
            ctx.log("Comparing with the live release on the server: unchanged files are copied there, changed ones go as deltas.\n");
        }
        args.push(format!("{}/", folder.trim_end_matches('/')).into());
        args.push(r.remote(&format!("{}/", dest.trim_end_matches('/'))).into());
        ctx.log(&format!("Sending the changes to {dest} with {method}\n"));
        let live = ctx.live;
        let node = ctx.node_id.clone();
        let mut last = Instant::now();
        let stats = r.run(&args, Some(list.clone()), &mut |l| {
            if last.elapsed() > Duration::from_secs(2) {
                last = Instant::now();
                log_to(live, &node, &format!("  uploaded {} ({method}, delta)\n", nodes::format_size(l.bytes.load(Ordering::Relaxed))));
            }
            !live.cancel.load(Ordering::Relaxed)
        })?;
        ctx.log(&format!(
            "Uploaded {} changed files ({} of {}, {} sent) to {dest} via {method}\n",
            stats.files,
            nodes::format_size(stats.transferred),
            nodes::format_size(total),
            nodes::format_size(stats.sent)
        ));
        Ok(())
    })
}

/// Whether a program runs in `dir` (its working folder is in it, or it names it): a git of another run of the same
/// flow, or of the user.
fn busy_in(dir: &Path) -> bool {
    let me = std::process::id();
    let Ok(want) = dir.canonicalize() else { return false };
    let text = want.to_string_lossy().into_owned();
    crate::os::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { return false };
        if pid == me {
            return false;
        }
        let cwd = crate::os::fs::read_link(e.path().join("cwd")).ok();
        if cwd.is_some_and(|c| c.starts_with(&want)) {
            return true;
        }
        crate::os::fs::read(e.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains(text.as_str()))
    })
}

/// The lock files a git left in `git_dir` when it was stopped (a cancelled run kills it: it cannot clean up). Each
/// one makes every later git command of the clone fail with "Another git process seems to be running in this
/// repository". Removed only when no program runs in the clone. Returns their names.
fn remove_stale_locks(work: &Path) -> Vec<String> {
    let git_dir = work.join(".git");
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack = vec![git_dir.clone()];
    while let Some(d) = stack.pop() {
        for e in crate::os::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            match e.file_type() {
                // the folders where git keeps locks: the top, refs/ and logs/ (not the objects: there are many)
                Ok(t) if t.nx_is_dir() && (d == git_dir && (name == "refs" || name == "logs") || d.starts_with(git_dir.join("refs")) || d.starts_with(git_dir.join("logs"))) => stack.push(p),
                Ok(t) if t.nx_is_file() && name.ends_with(".lock") => found.push(p),
                _ => {}
            }
        }
    }
    if found.is_empty() || busy_in(work) {
        return Vec::new();
    }
    found.into_iter().filter(|p| crate::os::fs::remove_file(p).is_ok()).map(|p| p.strip_prefix(&git_dir).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default()).collect()
}

/// Clones cfg.repo (cfg.branch) into a folder of this machine, or brings an earlier clone up to date.
fn clone_locally(ctx: &mut Ctx, cfg: &Value) -> Result<PathBuf, String> {
    let own = s(cfg, "localFolder").trim().is_empty();
    let dir = if own { ctx.work_dir.clone() } else { PathBuf::from(s(cfg, "localFolder").trim()) };
    let repo = s(cfg, "repo").to_string();
    let branch = s(cfg, "branch").to_string();
    let git = |ctx: &Ctx, args: &[&str], quiet: bool| -> Result<String, String> {
        let (code, out) = ctx.exec("git", args, &dir, quiet)?;
        if code != 0 {
            return Err(format!("git {} failed (exit code {code}).", args[0]));
        }
        Ok(out)
    };
    let depth: Vec<&str> = if own { vec!["--depth", "1"] } else { vec![] };
    if dir.join(".git").nx_exists() {
        // what a git that was stopped (a cancelled run) left behind
        let removed = remove_stale_locks(&dir);
        if !removed.is_empty() {
            ctx.log(&format!("Removed lock files left by a git that was stopped (a cancelled run?): {}\n", removed.join(", ")));
        }
        // a clone that never got its first commit: a "git clone" that was stopped. Made again (in a folder of
        // Neximus, or in a folder that holds nothing else, as the clone was made in an empty one)
        let has_commit = ctx.exec("git", &["rev-parse", "--verify", "-q", "HEAD"], &dir, true).is_ok_and(|(code, _)| code == 0);
        let only_git = crate::os::fs::read_dir(&dir).map(|d| d.flatten().all(|e| e.file_name() == ".git")).unwrap_or(false);
        if !has_commit && (own || only_git) {
            ctx.log("The clone of an earlier run was not finished (it was cancelled or stopped): cloning again.\n");
            let gone = if own { crate::os::fs::remove_dir_all(&dir) } else { crate::os::fs::remove_dir_all(dir.join(".git")) };
            gone.map_err(|e| format!("Could not remove the unfinished clone in {}: {e}", dir.display()))?;
        }
    }
    if dir.join(".git").nx_exists() {
        if !own && !git(ctx, &["status", "--porcelain", "--untracked-files=no"], true)?.trim().is_empty() {
            return Err(format!("{} has uncommitted changes. Commit or stash them, or pick an empty folder for the clone.", dir.display()));
        }
        let mut fetch = vec!["fetch", "--prune"];
        fetch.extend(&depth);
        fetch.extend([repo.as_str(), branch.as_str()]);
        git(ctx, &fetch, false)?;
        git(ctx, &["checkout", "-q", "-B", &branch, "FETCH_HEAD"], false)?;
        git(ctx, &["reset", "--hard", "-q", "FETCH_HEAD"], false)?;
    } else {
        if dir.nx_exists() && crate::os::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
            return Err(format!("{} is not empty and not a git clone. Pick an empty folder, or leave the field empty.", dir.display()));
        }
        let made_dir = !dir.nx_exists();
        let parent = dir.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
        crate::os::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let d = dir.to_string_lossy().into_owned();
        let mut args = vec!["clone", "--branch", branch.as_str(), "--single-branch"];
        args.extend(&depth);
        args.extend([repo.as_str(), d.as_str()]);
        let result = ctx.exec("git", &args, &parent, false);
        if !matches!(result, Ok((0, _))) {
            // a clone that failed or was cancelled is not left half made: the next run would take it for a clone
            if made_dir || own {
                let _ = crate::os::fs::remove_dir_all(&dir);
            } else {
                // (the folder was empty: what is in it now, the clone made)
                for e in crate::os::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    let _ = if e.file_type().is_ok_and(|t| t.nx_is_dir()) { crate::os::fs::remove_dir_all(e.path()) } else { crate::os::fs::remove_file(e.path()) };
                }
            }
        }
        let (code, _) = result?;
        if code != 0 {
            return Err(format!("git clone failed (exit code {code})."));
        }
    }
    Ok(dir)
}

fn set_git_from(ctx: &Ctx, head: &str) {
    let head = head.trim();
    let (commit, message) = head.split_once(' ').unwrap_or((head, ""));
    ctx.set_var("git", json!({"commit": commit, "message": if message.is_empty() && !head.contains(' ') { head.to_string() } else { message.to_string() }}));
    ctx.log(&format!("At commit {head}\n"));
}

// ---------- the node types: how they run ----------

fn run_node(ctx: &mut Ctx, t: &NodeType, cfg: &Value) -> Result<Value, String> {
    let server = s(cfg, "server").to_string();
    match t.key {
        "trigger.manual" | "trigger.schedule" | "trigger.watch" => Ok(json!({})),
        "local.command" => {
            let code = ctx.local(s(cfg, "folder"), s(cfg, "command"), s(cfg, "shell"), n(cfg, "timeout"))?;
            if code != 0 {
                return Err(format!("Exited with code {code}."));
            }
            Ok(json!({"exitCode": code}))
        }
        "deploy.upload" => upload_folder(ctx, cfg, s(cfg, "folder"), s(cfg, "exclude"), s(cfg, "untick")),
        "deploy.git" => {
            if s(cfg, "via") == "local" {
                let dir = clone_locally(ctx, cfg)?;
                let (_, head) = ctx.exec("git", &["log", "-1", "--format=%h %s"], &dir, true)?;
                set_git_from(ctx, &head);
                let build = ctx.expand(s(cfg, "build"));
                if !build.trim().is_empty() {
                    let code = ctx.local(&dir.to_string_lossy(), &build, "default", 30.0)?;
                    if code != 0 {
                        return Err(format!("The command before upload exited with code {code}."));
                    }
                }
                let sub = s(cfg, "subfolder").trim();
                let folder = if sub.is_empty() { dir.clone() } else { dir.join(sub) };
                let canon_dir = dir.canonicalize().unwrap_or(dir.clone());
                let canon = folder.canonicalize().unwrap_or(folder.clone());
                if !canon.starts_with(&canon_dir) {
                    return Err("The subfolder must be inside the clone folder.".into());
                }
                return upload_folder(ctx, cfg, &folder.to_string_lossy(), s(cfg, "exclude"), "");
            }
            let repo = s(cfg, "repo").to_string();
            let branch = s(cfg, "branch").to_string();
            let strategy = s(cfg, "strategy").to_string();
            let srv = server.clone();
            deploy_into(ctx, cfg, &mut |ctx: &mut Ctx, dest: &str| {
                let script = if strategy == "releases" {
                    let parent = dest.rsplit_once('/').map(|(p, _)| p).unwrap_or("/");
                    format!("mkdir -p {}\ngit clone --depth 1 --branch {} {} {}", shq(parent), shq(&branch), shq(&repo), shq(dest))
                } else {
                    [
                        format!("D={}", shq(dest)),
                        "if [ -d \"$D/.git\" ]; then".into(),
                        "  cd \"$D\"".into(),
                        format!("  git fetch --prune origin {}", shq(&branch)),
                        format!("  git checkout -q -B {} FETCH_HEAD", shq(&branch)),
                        "  git reset --hard -q FETCH_HEAD".into(),
                        "else".into(),
                        "  mkdir -p \"$(dirname \"$D\")\"".into(),
                        format!("  git clone --branch {} {} \"$D\"", shq(&branch), shq(&repo)),
                        "fi".into(),
                    ]
                    .join("\n")
                };
                // (a POSIX script: run by sh, whatever the login shell of the user is)
                let (code, _) = ctx.remote(&srv, &script, RemoteOpts { set_e: true, posix: true, ..Default::default() })?;
                if code != 0 {
                    return Err(format!("git failed (exit code {code})."));
                }
                let (_, head) = ctx.remote(&srv, &format!("git -C {} log -1 --format='%h %s'", shq(dest)), RemoteOpts { quiet: true, ..Default::default() })?;
                set_git_from(ctx, &head);
                Ok(())
            })
        }
        "deploy.docker" | "deploy.podman" => {
            let cli = if t.key == "deploy.podman" { "podman" } else { "docker" };
            let env_file = s(cfg, "envFile").trim().to_string();
            let mode = s(cfg, "mode");
            let check_env: Vec<String> = if !env_file.is_empty() && mode != "build" {
                vec![format!("[ -f {} ] || {{ echo \"Env file not found: \"{} >&2; exit 1; }}", shq(&env_file), shq(&env_file))]
            } else {
                vec![]
            };
            let script = match mode {
                "compose" => {
                    let compose = if s(cfg, "composeFile").is_empty() { "docker-compose.yml" } else { s(cfg, "composeFile") };
                    let f = format!("-f {}{}", shq(compose), if env_file.is_empty() { String::new() } else { format!(" --env-file {}", shq(&env_file)) });
                    let mut v = vec![format!("cd {}", shq(s(cfg, "dir")))];
                    v.extend(check_env);
                    v.push(nodes::find_compose(cli).to_string());
                    if b(cfg, "pull") {
                        v.push(format!("$DC {f} pull --ignore-buildable 2>/dev/null || $DC {f} pull"));
                    }
                    v.push(format!("$DC {f} up -d --remove-orphans{}", if b(cfg, "build") { " --build" } else { "" }));
                    v.push(format!("$DC {f} ps"));
                    v.join("\n")
                }
                "build" => format!("cd {}\n{cli} build -t {} {} .", shq(s(cfg, "dir")), shq(s(cfg, "image")), s(cfg, "extra")),
                _ => {
                    let mut args = vec!["-d".to_string(), format!("--name {}", shq(s(cfg, "name"))), format!("--restart {}", shq(s(cfg, "restart")))];
                    if !env_file.is_empty() {
                        args.push(format!("--env-file {}", shq(&env_file)));
                    }
                    args.extend(s(cfg, "ports").split(|c: char| c.is_whitespace() || c == ',').filter(|p| !p.is_empty()).map(|p| format!("-p {}", shq(p))));
                    args.extend(nodes::lines(s(cfg, "env")).iter().map(|l| format!("-e {}", shq(l))));
                    args.extend(nodes::lines(s(cfg, "volumes")).iter().map(|l| format!("-v {}", shq(l))));
                    if !s(cfg, "extra").is_empty() {
                        args.push(s(cfg, "extra").to_string());
                    }
                    let mut v = check_env;
                    if b(cfg, "pull") {
                        v.push(format!("{cli} pull {}", shq(s(cfg, "image"))));
                    }
                    v.push(format!("{cli} rm -f {} >/dev/null 2>&1 || true", shq(s(cfg, "name"))));
                    v.push(format!("{cli} run {} {}", args.join(" "), shq(s(cfg, "image"))));
                    if cli == "podman" && b(cfg, "boot") && s(cfg, "restart") != "no" {
                        v.push(nodes::BOOT_SCRIPT.to_string());
                    }
                    v.join("\n")
                }
            };
            let (code, _) = ctx.remote(&server, &script, RemoteOpts { set_e: true, posix: true, timeout_min: 60.0, ..Default::default() })?;
            if code != 0 {
                return Err(format!("{cli} failed (exit code {code})."));
            }
            Ok(json!({"exitCode": code}))
        }
        "ssh.command" => {
            let script = if s(cfg, "cwd").is_empty() { s(cfg, "script").to_string() } else { format!("cd {}\n{}", shq(s(cfg, "cwd")), s(cfg, "script")) };
            let (code, _) = ctx.remote(&server, &script, RemoteOpts { set_e: b(cfg, "setE"), login: b(cfg, "login"), timeout_min: n(cfg, "timeout"), ..Default::default() })?;
            if code != 0 {
                return Err(format!("Exited with code {code}."));
            }
            Ok(json!({"exitCode": code}))
        }
        "http.check" => http_check(ctx, cfg),
        "notify.desktop" => {
            let (title, message) = (s(cfg, "title").to_string(), s(cfg, "message").to_string());
            ctx.log(&format!("Notification: {title}\n{message}\n"));
            crate::server::notify::push("publish", &title, &message, json!({ "flowId": ctx.live.flow_id() }));
            crate::rt::post(move || crate::tray::notify(&title, &message));
            Ok(json!({}))
        }
        "logic.if" => {
            let a = s(cfg, "left").to_string();
            let bb = s(cfg, "right").to_string();
            let op = s(cfg, "op");
            let num = |x: &str| x.trim().parse::<f64>().unwrap_or(f64::NAN);
            let result = match op {
                "notEquals" => a != bb,
                "contains" => a.contains(&bb),
                "notContains" => !a.contains(&bb),
                "matches" => Regex::new(&bb).map_err(|e| format!("Invalid regular expression: {e}"))?.is_match(&a),
                "empty" => a.trim().is_empty(),
                "notEmpty" => !a.trim().is_empty(),
                "gt" => num(&a) > num(&bb),
                "lt" => num(&a) < num(&bb),
                _ => a == bb,
            };
            let shown: String = if a.chars().count() > 200 { format!("{}...", a.chars().take(200).collect::<String>()) } else { a.clone() };
            ctx.log(&format!("\"{shown}\" {op} \"{bb}\" -> {result}\n"));
            Ok(json!({"port": if result { "true" } else { "false" }, "result": result}))
        }
        "deploy.switch" => {
            let (code, _) = ctx.remote(&server, &nodes::switch_script(s(cfg, "base"), s(cfg, "release")), RemoteOpts { posix: true, ..Default::default() })?;
            if code != 0 {
                return Err("Could not switch the release.".into());
            }
            ctx.remote(&server, &nodes::prune_script(s(cfg, "base"), n(cfg, "keep")), RemoteOpts { posix: true, ..Default::default() })?;
            Ok(json!({}))
        }
        "deploy.rollback" => {
            let mode = s(cfg, "mode").to_string();
            if mode != "command" {
                let release = ctx.release();
                let base = s(cfg, "base").to_string();
                let same = release["base"].as_str() == Some(base.as_str());
                let mut v = vec![
                    format!("B={}", shq(&base)),
                    format!("TARGET={}", shq(if same { release["previous"].as_str().unwrap_or("") } else { "" })),
                    format!("FAILED={}", shq(if same { release["name"].as_str().unwrap_or("") } else { "" })),
                    "CUR=$(basename \"$(readlink \"$B/current\" 2>/dev/null)\" 2>/dev/null)".to_string(),
                    "if [ -z \"$TARGET\" ]; then TARGET=$(ls -1 \"$B/releases\" | sort | awk -v c=\"$CUR\" '$0 == c { print p; exit } { p = $0 }'); FAILED=\"$CUR\"; fi".to_string(),
                    "[ -n \"$TARGET\" ] && [ -d \"$B/releases/$TARGET\" ] || { echo \"There is no previous release to roll back to.\" >&2; exit 1; }".to_string(),
                    "ln -sfn \"$B/releases/$TARGET\" \"$B/current\"".to_string(),
                    "echo \"current -> releases/$TARGET\"".to_string(),
                ];
                if b(cfg, "removeFailed") {
                    v.push("if [ -n \"$FAILED\" ] && [ \"$FAILED\" != \"$TARGET\" ] && [ -d \"$B/releases/$FAILED\" ]; then rm -rf -- \"$B/releases/$FAILED\"; echo \"deleted the failed release $FAILED\"; fi".to_string());
                }
                let (code, _) = ctx.remote(&server, &v.join("\n"), RemoteOpts { posix: true, ..Default::default() })?;
                if code != 0 {
                    return Err("Rollback failed.".into());
                }
            }
            if mode != "previous" {
                let script = if s(cfg, "cwd").is_empty() { s(cfg, "script").to_string() } else { format!("cd {}\n{}", shq(s(cfg, "cwd")), s(cfg, "script")) };
                let (code, _) = ctx.remote(&server, &script, RemoteOpts { set_e: true, login: true, ..Default::default() })?;
                if code != 0 {
                    return Err(format!("Rollback commands exited with code {code}."));
                }
            }
            Ok(json!({}))
        }
        "deploy.site" => Err("The Sites menu is not available in this version of the native app, so a site cannot be deployed from a flow yet.".into()),
        other => Err(format!("Unknown node type {other}.")),
    }
}

/// GET / HEAD / POST a URL until it answers as expected (curl does the request).
fn http_check(ctx: &mut Ctx, cfg: &Value) -> Result<Value, String> {
    let url = s(cfg, "url").to_string();
    let expect = if s(cfg, "expect").is_empty() { "200-399" } else { s(cfg, "expect") };
    let ok = nodes::status_tester(expect);
    let attempts = (n(cfg, "retries") as i64).clamp(1, 1000);
    let method = if s(cfg, "method").is_empty() { "GET" } else { s(cfg, "method") }.to_string();
    let contains = s(cfg, "contains").to_string();
    let rt = if n(cfg, "requestTimeout") > 0.0 { n(cfg, "requestTimeout") } else { 10.0 };
    let curl = crate::agents::which("curl").ok_or_else(|| format!("The health check needs curl, which is not installed on {MACHINE}."))?;
    const MARK: &str = "\n__NEXIMUS_STATUS__";
    let mut last = String::new();
    for i in 1..=attempts {
        ctx.check()?;
        let mut cmd = Command::new(&curl);
        cmd.args(["-sS", "-L", "--max-time", &format!("{rt}"), "-w", &format!("{MARK}%{{http_code}}")]);
        if method == "HEAD" {
            cmd.arg("--head");
        } else {
            cmd.args(["-X", &method]);
        }
        if contains.is_empty() || method == "HEAD" {
            cmd.args(["-o", "/dev/null"]);
        }
        cmd.arg(&url);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let out = cmd.output().map_err(|e| format!("Could not start curl: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let code = text.rfind(MARK).and_then(|p| text[p + MARK.len()..].trim().parse::<u32>().ok()).unwrap_or(0);
        let body = text.rfind(MARK).map(|p| &text[..p]).unwrap_or("");
        if code == 0 {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            last = if err.is_empty() { "no answer".into() } else { err };
            ctx.log(&format!("attempt {i}/{attempts}: {last}\n"));
        } else {
            let has = contains.is_empty() || method == "HEAD" || body.contains(&contains);
            last = format!("HTTP {code}{}", if !contains.is_empty() && method != "HEAD" && !body.contains(&contains) { format!(", body does not contain \"{contains}\"") } else { String::new() });
            ctx.log(&format!("attempt {i}/{attempts}: {last}\n"));
            if ok(code) && has {
                return Ok(json!({"status": code}));
            }
        }
        if i < attempts {
            ctx.sleep(if n(cfg, "interval") > 0.0 { n(cfg, "interval") } else { 3.0 })?;
        }
    }
    Err(format!("{url} did not pass the check ({last})."))
}

/// Runs the nodes reachable from the trigger, one at a time; a node runs at most once per run. A failed node goes
/// on along its ✗ wire; without one the run stops there.
fn execute(live: Arc<Live>, start_id: String, env: RunEnv) {
    if env.dry {
        return execute_dry(live, start_id, env);
    }
    let flow = live.run.lock().unwrap()["snapshot"].clone();
    let flow_id = flow["id"].as_str().unwrap_or("").to_string();
    let nodes_list = flow["nodes"].as_array().cloned().unwrap_or_default();
    let by_id: HashMap<String, Value> = nodes_list.iter().map(|n| (n["id"].as_str().unwrap_or("").to_string(), n.clone())).collect();
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    for e in flow["edges"].as_array().cloned().unwrap_or_default() {
        out.entry(e["from"].as_str().unwrap_or("").to_string()).or_default().push(e);
    }
    // wires leave in the order the targets sit on the canvas, top to bottom
    for list in out.values_mut() {
        list.sort_by_key(|e| by_id.get(e["to"].as_str().unwrap_or("")).and_then(|n| n["y"].as_i64()).unwrap_or(0));
    }
    let mut queue = std::collections::VecDeque::from([start_id]);
    let mut done: HashSet<String> = HashSet::new();
    let mut stopped_at: Option<(String, String)> = None;
    let mut conns: HashMap<String, ssh::Conn> = HashMap::new();
    let work_root = crate::store::data_dir().join("work");
    while let Some(id) = queue.pop_front() {
        if live.cancel.load(Ordering::Relaxed) {
            break;
        }
        if !done.insert(id.clone()) {
            continue;
        }
        let Some(node) = by_id.get(&id) else { continue };
        let Some(t) = nodes::node_type(node["type"].as_str().unwrap_or("")) else { continue };
        let node_name = node["name"].as_str().unwrap_or("").to_string();
        let started = now_ms();
        {
            let mut run = live.run.lock().unwrap();
            run["nodes"][&id]["state"] = json!("running");
            run["nodes"][&id]["startedAt"] = json!(started);
        }
        let mut port = t.outputs[0].to_string();
        let mut result = json!({});
        let mut state = "success";
        let mut error: Option<String> = None;
        if truthy(&node["disabled"]) {
            state = "skipped";
            log_to(&live, &id, "Disabled, skipped.\n");
        } else {
            let mut ctx = Ctx { live: &live, node_id: id.clone(), env: &env, ssh: &mut conns, work_dir: work_root.join(format!("{flow_id}-{id}")) };
            let expand = |s: &str| ctx.expand(s);
            let cfg = flow::resolve_config(t, &node["config"], &expand);
            let r = cfg.and_then(|cfg| run_node(&mut ctx, t, &cfg));
            match r {
                Ok(v) => {
                    if let Some(p) = v["port"].as_str() {
                        port = p.to_string();
                    }
                    result = v;
                }
                Err(e) => {
                    if live.cancel.load(Ordering::Relaxed) {
                        let mut run = live.run.lock().unwrap();
                        run["nodes"][&id]["state"] = json!("cancelled");
                        run["nodes"][&id]["error"] = json!("Cancelled.");
                        drop(run);
                        log_to(&live, &id, "\nCancelled.\n");
                        break;
                    }
                    state = "failed";
                    log_to(&live, &id, &format!("\n✗ {e}\n"));
                    error = Some(e);
                    port = "error".into();
                }
            }
        }
        let ended = now_ms();
        let log = {
            let mut run = live.run.lock().unwrap();
            let st = &mut run["nodes"][&id];
            st["state"] = json!(state);
            st["endedAt"] = json!(ended);
            st["error"] = error.clone().map(Value::String).unwrap_or(Value::Null);
            st["log"].as_str().unwrap_or("").to_string()
        };
        let mut output = Map::new();
        if let Some(m) = result.as_object() {
            for (k, v) in m {
                if !v.is_object() && !v.is_array() {
                    output.insert(k.clone(), v.clone());
                }
            }
        }
        let tail = if log.len() > OUTPUT_LIMIT {
            let mut c = log.len() - OUTPUT_LIMIT;
            while !log.is_char_boundary(c) {
                c += 1;
            }
            &log[c..]
        } else {
            &log[..]
        };
        output.insert("status".into(), json!(state));
        output.insert("error".into(), json!(error.clone().unwrap_or_default()));
        output.insert("output".into(), json!(tail.trim()));
        output.insert("duration".into(), json!(((ended - started) as f64 / 1000.0).round() as i64));
        live.outputs.lock().unwrap().insert(node_name.clone(), Value::Object(output));
        let next: Vec<String> = out.get(&id).map(|l| l.iter().filter(|e| e["port"].as_str() == Some(&port)).filter_map(|e| e["to"].as_str().map(String::from)).collect()).unwrap_or_default();
        if state == "failed" {
            if next.is_empty() {
                stopped_at = Some((node_name, error.unwrap_or_default()));
                break;
            }
            live.run.lock().unwrap()["handled"] = json!(true);
        }
        queue.extend(next);
    }
    drop(conns);
    let cancelled = live.cancel.load(Ordering::Relaxed);
    let stored = {
        let mut run = live.run.lock().unwrap();
        let failed = run["nodes"].as_object().map(|m| m.values().any(|n| n["state"] == "failed")).unwrap_or(false);
        run["state"] = json!(if cancelled { "cancelled" } else if failed { "failed" } else { "success" });
        if let Some((name, err)) = stopped_at {
            run["error"] = json!(format!("{name}: {err}"));
        }
        let now = now_ms();
        if let Some(m) = run["nodes"].as_object_mut() {
            for st in m.values_mut() {
                if st["state"] == "running" {
                    st["state"] = json!("cancelled");
                    st["endedAt"] = json!(now);
                }
            }
        }
        run["endedAt"] = json!(now);
        run.clone()
    };
    save_run(&stored);
    live.done.store(true, Ordering::SeqCst);
    crate::rt::post(|| {});
}

/// Starts a run in its own thread. `start_id`: the trigger node it starts from.
pub fn spawn_run(flow: &Value, trigger: &Value, start_node: &Value, env: RunEnv) -> Arc<Live> {
    let started = now_ms();
    let mut nodes_state = Map::new();
    for n in flow["nodes"].as_array().cloned().unwrap_or_default() {
        nodes_state.insert(n["id"].as_str().unwrap_or("").to_string(), json!({"state": "idle", "log": "", "startedAt": null, "endedAt": null, "error": null}));
    }
    let files: Vec<Value> = trigger["files"].as_array().map(|a| a.iter().take(200).cloned().collect()).unwrap_or_default();
    let run = json!({
        "id": flow::uuid(), "flowId": flow["id"], "flowName": flow["name"], "snapshot": flow,
        "trigger": {"type": trigger["type"], "node": start_node["name"], "files": files},
        "state": "running", "startedAt": started, "endedAt": null, "error": null,
        "releaseName": flow::release_stamp(started), "vars": {}, "nodes": nodes_state, "handled": false, "dryRun": env.dry,
    });
    let live = Arc::new(Live { run: Mutex::new(run), outputs: Mutex::new(Map::new()), cancel: AtomicBool::new(false), done: AtomicBool::new(false) });
    let l = live.clone();
    let start_id = start_node["id"].as_str().unwrap_or("").to_string();
    std::thread::spawn(move || execute(l, start_id, env));
    live
}

// ---------- dry runs (Test): every node checks what it needs, nothing is changed ----------

/// What a node of a dry run found: it would work (and what was checked), or it was not run because it changes
/// things (and what was still checked). A problem is an Err.
enum Dry {
    Pass(String),
    Skip(String),
}

/// Shell keywords and builtins: not programs to look for.
const SHELL_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "in", "function", "select", "{", "}", "[", "[[", "]]", "]", "!", ":", ".",
    "cd", "echo", "export", "set", "unset", "source", "true", "false", "test", "printf", "read", "local", "shift", "trap", "wait", "eval", "exec", "alias", "type",
    "command", "builtin", "let", "declare", "typeset", "ulimit", "umask", "pushd", "popd", "return", "exit", "break", "continue", "hash", "readonly", "getopts",
    "jobs", "fg", "bg", "kill", "disown", "shopt", "time", "end", "not", "and", "or", "begin",
];

/// The parts of a command line between ; && || | & ( ) outside quotes (a redirection like 2>&1 stays whole).
fn split_commands(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for (i, &c) in chars.iter().enumerate() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            cur.push(c);
            continue;
        }
        match c {
            '\'' | '"' | '`' => {
                quote = Some(c);
                cur.push(c);
            }
            '&' if i > 0 && matches!(chars[i - 1], '>' | '<') || chars.get(i + 1) == Some(&'>') => cur.push(c),
            ';' | '|' | '&' | '(' | ')' => out.push(std::mem::take(&mut cur)),
            '#' if cur.is_empty() || cur.ends_with(char::is_whitespace) => break,
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// The program a simple command starts: assignments and prefixes (sudo, env, nohup, timeout...) are skipped.
fn first_program(command: &str) -> Option<String> {
    let mut words = command.split_whitespace().peekable();
    let assignment = |w: &str| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit()));
    while let Some(w) = words.next() {
        if assignment(w) {
            continue;
        }
        match w {
            // a keyword before a command: the command after it counts
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "{" => continue,
            "sudo" | "doas" => {
                while let Some(f) = words.peek().copied().filter(|f| f.starts_with('-')) {
                    words.next();
                    if matches!(f, "-u" | "-g" | "-C" | "-h" | "-p" | "-U" | "-D" | "-r" | "-t") {
                        words.next();
                    }
                }
                continue;
            }
            "env" | "nohup" | "exec" | "time" | "builtin" | "stdbuf" | "!" => {
                while words.peek().is_some_and(|f| f.starts_with('-') || assignment(f)) {
                    words.next();
                }
                continue;
            }
            "nice" | "ionice" => {
                while let Some(f) = words.peek().copied().filter(|f| f.starts_with('-')) {
                    words.next();
                    if matches!(f, "-n" | "-c") {
                        words.next();
                    }
                }
                continue;
            }
            "timeout" => {
                while words.peek().is_some_and(|f| f.starts_with('-')) {
                    words.next();
                }
                words.next(); // the duration
                continue;
            }
            "command" if words.peek().is_some_and(|f| f.starts_with('-')) => return None,
            _ => {}
        }
        let name = w.trim_matches(|c| c == '"' || c == '\'');
        let odd = name.is_empty()
            || name.contains('$')
            || name.contains("{{")
            || name.contains('`')
            || name.contains('=')
            || name.starts_with('-')
            || name.starts_with(['>', '<'])
            || name.chars().next().is_some_and(|c| c.is_ascii_digit()) && name.contains('>')
            || SHELL_WORDS.contains(&name);
        return (!odd).then(|| name.to_string());
    }
    None
}

/// The programs a script calls (the first word of each command), for `command -v`; keywords, builtins, variables,
/// templates and here-documents are left out.
pub fn command_names(script: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut joined = String::new();
    for raw in script.lines() {
        if let Some(head) = raw.strip_suffix('\\') {
            joined.push_str(head);
            joined.push(' ');
            continue;
        }
        joined.push_str(raw);
        lines.push(std::mem::take(&mut joined));
    }
    if !joined.trim().is_empty() {
        lines.push(joined);
    }
    let mut out: Vec<String> = Vec::new();
    let mut heredoc: Option<String> = None;
    for line in lines {
        let t = line.trim();
        if let Some(end) = &heredoc {
            if t == end {
                heredoc = None;
            }
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(i) = t.find("<<").filter(|i| !t[*i..].starts_with("<<<")) {
            let rest = t[i + 2..].trim_start_matches(['-', '~']).trim_start();
            let word: String = rest.chars().take_while(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&' | ')')).collect();
            let word = word.trim_matches(|c| c == '\'' || c == '"').to_string();
            if !word.is_empty() {
                heredoc = Some(word);
            }
        }
        for part in split_commands(t) {
            if let Some(name) = first_program(&part) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// "missing:NAME" lines of a check.
fn missing_of(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.trim().strip_prefix("missing:").map(String::from)).filter(|n| !n.is_empty()).collect()
}

/// Is `path` there on the server, and can the SSH user write it (or make it: its nearest existing folder)? Changes
/// nothing.
pub fn writable_script(path: &str) -> String {
    format!(
        "P={}\nif [ -e \"$P\" ]; then echo exists; fi\nwhile [ ! -e \"$P\" ] && [ \"$P\" != / ] && [ -n \"$P\" ]; do P=$(dirname -- \"$P\"); done\nif [ -d \"$P\" ] && [ -w \"$P\" ]; then echo \"writable:$P\"; else echo \"readonly:$P\"; fi",
        shq(path)
    )
}

/// The programs of `names` that a login shell of the server does not find ("missing:NAME" lines).
pub fn remote_missing_script(cwd: &str, names: &[String]) -> String {
    let list = names.iter().map(|n| shq(n)).collect::<Vec<_>>().join(" ");
    let cd = if cwd.is_empty() { String::new() } else { format!("cd {} 2>/dev/null\n", shq(cwd)) };
    format!(
        "{cd}S=${{SHELL:-/bin/sh}}\ncase \"$S\" in *fish|*csh|*tcsh|*nu|*elvish|*xonsh) S=/bin/sh;; esac\nfor c in {list}; do \"$S\" -lc 'command -v \"$1\"' sh \"$c\" >/dev/null 2>&1 </dev/null || echo \"missing:$c\"; done"
    )
}

/// The order a dry run checks the nodes in: along the wires from the trigger (every port, so the error paths are
/// checked too), then the nodes no wire reaches (other triggers...), top to bottom.
pub fn dry_order(flow: &Value, start: &str) -> Vec<String> {
    let empty = vec![];
    let nodes_list = flow["nodes"].as_array().unwrap_or(&empty);
    let edges = flow["edges"].as_array().unwrap_or(&empty);
    let pos = |id: &str| nodes_list.iter().find(|n| n["id"].as_str() == Some(id)).map(|n| (n["y"].as_i64().unwrap_or(0), n["x"].as_i64().unwrap_or(0)));
    let mut order: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue = std::collections::VecDeque::from([start.to_string()]);
    while let Some(id) = queue.pop_front() {
        if pos(&id).is_none() || !seen.insert(id.clone()) {
            continue;
        }
        order.push(id.clone());
        let mut next: Vec<(bool, (i64, i64), String)> = edges
            .iter()
            .filter(|e| e["from"].as_str() == Some(id.as_str()))
            .filter_map(|e| {
                let to = e["to"].as_str()?.to_string();
                Some((matches!(e["port"].as_str(), Some("error" | "false")), pos(&to)?, to))
            })
            .collect();
        next.sort();
        queue.extend(next.into_iter().map(|(_, _, to)| to));
    }
    let mut rest: Vec<&Value> = nodes_list.iter().filter(|n| !seen.contains(n["id"].as_str().unwrap_or(""))).collect();
    rest.sort_by_key(|n| (n["y"].as_i64().unwrap_or(0), n["x"].as_i64().unwrap_or(0)));
    order.extend(rest.iter().filter_map(|n| n["id"].as_str().map(String::from)));
    order
}

impl Ctx<'_> {
    fn dry_remote(&mut self, server: &str, script: &str) -> Result<(i32, String), String> {
        self.remote(server, script, RemoteOpts { quiet: true, posix: true, max_out: 64 * 1024, timeout_min: 2.0, ..Default::default() })
    }

    /// Logs in to the server (the connection stays for the next nodes); its name.
    fn dry_reach(&mut self, server: &str) -> Result<String, String> {
        if server.is_empty() {
            return Err("No server is picked.".into());
        }
        self.conn(server)?;
        let name = self.env.servers.iter().find(|s| s["id"].as_str() == Some(server)).and_then(|s| s["name"].as_str()).unwrap_or(server).to_string();
        Ok(name)
    }

    /// (whether `path` exists, a note); Err when it cannot be written or made.
    fn dry_writable(&mut self, server: &str, path: &str) -> Result<(bool, String), String> {
        let (_, out) = self.dry_remote(server, &writable_script(path))?;
        let exists = out.lines().any(|l| l.trim() == "exists");
        if let Some(p) = out.lines().find_map(|l| l.trim().strip_prefix("readonly:")) {
            return Err(format!("{path} cannot be written by the SSH user (checked {p})."));
        }
        let near = out.lines().find_map(|l| l.trim().strip_prefix("writable:")).unwrap_or("").to_string();
        Ok((exists, if exists { format!("{path} exists and is writable.") } else { format!("{path} does not exist yet; {near} is writable, so it can be made.") }))
    }

    fn dry_exists(&mut self, server: &str, path: &str, dir: bool) -> Result<bool, String> {
        let (_, out) = self.dry_remote(server, &format!("[ -{} {} ] && echo yes || true", if dir { 'd' } else { 'f' }, shq(path)))?;
        Ok(out.trim() == "yes")
    }

    /// The programs of `script` a login shell of the server does not find.
    fn dry_missing_remote(&mut self, server: &str, cwd: &str, script: &str) -> Result<Vec<String>, String> {
        let names = command_names(script);
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let (_, out) = self.dry_remote(server, &remote_missing_script(cwd, &names))?;
        Ok(missing_of(&out))
    }

    /// The programs of `script` the node's shell does not find on this machine (`command -v` in a login shell).
    fn dry_missing_local(&self, folder: &str, shell: &str, script: &str) -> Result<Vec<String>, String> {
        let names = command_names(script);
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let (key, exe) = self.shell_of(shell)?;
        let list = names.iter().map(|n| shq(n)).collect::<Vec<_>>().join(" ");
        let mut cmd = Command::new(exe);
        match key.as_str() {
            "pwsh" | "powershell" => {
                let ps = names.iter().map(|n| format!("'{}'", n.replace('\'', "''"))).collect::<Vec<_>>().join(",");
                cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &format!("foreach ($c in @({ps})) {{ if (-not (Get-Command $c -ErrorAction SilentlyContinue)) {{ \"missing:$c\" }} }}")]);
            }
            "fish" => {
                cmd.args(["-l", "-c", &format!("for c in {list}; command -v $c >/dev/null 2>&1; or echo missing:$c; end")]);
            }
            _ => {
                cmd.args(["-lc", &format!("for c in {list}; do command -v \"$c\" >/dev/null 2>&1 || echo \"missing:$c\"; done")]);
            }
        }
        cmd.current_dir(folder).env("CI", "1");
        let (_, out) = self.spawn(cmd, true, Duration::from_secs(60), 64 * 1024, &key, None)?;
        Ok(missing_of(&out))
    }

    /// What the earlier nodes of a dry run would make: (a folder on the server, the folder of this machine it comes
    /// from), and folders of this machine a command probably builds.
    fn plan(&self, kind: &str, path: &str, from: &str) {
        let mut run = self.live.run.lock().unwrap();
        if !run["vars"]["planned"].is_array() {
            run["vars"]["planned"] = json!([]);
        }
        if let Some(a) = run["vars"]["planned"].as_array_mut() {
            a.push(json!([kind, path.trim_end_matches('/'), from]));
        }
    }

    /// The source of a folder an earlier node makes on the server (Some("") when it is not from this machine).
    fn planned_remote(&self, path: &str) -> Option<String> {
        let path = path.trim_end_matches('/');
        let run = self.live.run.lock().unwrap();
        run["vars"]["planned"].as_array()?.iter().find_map(|p| {
            let base = p[1].as_str()?;
            (p[0] == "remote" && !base.is_empty() && (path == base || path.starts_with(&format!("{base}/")) || base.starts_with(&format!("{path}/")))).then(|| p[2].as_str().unwrap_or("").to_string())
        })
    }

    /// Is this folder of this machine inside the folder of an earlier command (a build output, made when it runs)?
    fn built_locally(&self, folder: &str) -> bool {
        let run = self.live.run.lock().unwrap();
        let Some(list) = run["vars"]["planned"].as_array() else { return false };
        let folder = folder.trim_end_matches('/');
        list.iter().any(|p| p[0] == "local" && p[1].as_str().is_some_and(|base| !base.is_empty() && folder.starts_with(&format!("{base}/"))))
    }
}

/// `git ls-remote` of a branch, on this machine or the server: the commit it points at.
fn dry_ls_remote(ctx: &mut Ctx, server: Option<&str>, repo: &str, branch: &str) -> Result<String, String> {
    let args = format!("ls-remote --heads {} {}", shq(repo), shq(&format!("refs/heads/{branch}")));
    let (code, out) = match server {
        Some(srv) => {
            let (_, has) = ctx.dry_remote(srv, "command -v git >/dev/null 2>&1 && echo yes || true")?;
            if has.trim() != "yes" {
                return Err("git is not installed on the server.".into());
            }
            ctx.dry_remote(srv, &format!("GIT_TERMINAL_PROMPT=0 GIT_SSH_COMMAND='ssh -o BatchMode=yes' timeout 60 git {args} 2>&1"))?
        }
        None => {
            let git = crate::agents::which("git").ok_or_else(|| format!("git is not installed on {MACHINE}."))?;
            let mut cmd = Command::new(git);
            cmd.args(["ls-remote", "--heads", repo, &format!("refs/heads/{branch}")])
                .current_dir(std::env::temp_dir())
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
            ctx.spawn(cmd, true, Duration::from_secs(60), 64 * 1024, "git", None)?
        }
    };
    let where_ = if server.is_some() { "the server" } else { MACHINE };
    if code != 0 {
        return Err(format!("{where_} cannot read {repo} (git ls-remote exit code {code}). {}", xfer::last_lines(&out, 3)));
    }
    let commit = out.lines().find_map(|l| l.split_whitespace().next().filter(|h| h.len() >= 7 && h.chars().all(|c| c.is_ascii_hexdigit())));
    commit.map(|c| c.chars().take(7).collect()).ok_or_else(|| format!("The branch {branch} is not in {repo}."))
}

/// The release folder the next nodes would see (Releases strategy), as the real run names it.
fn dry_release(ctx: &mut Ctx, server: &str, target: &str) -> Result<String, String> {
    let name = ctx.release_name();
    let dest = format!("{target}/releases/{name}");
    let (_, prev) = ctx.dry_remote(server, &format!("readlink {} 2>/dev/null || true", shq(&format!("{target}/current"))))?;
    let previous = prev.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    ctx.set_var("release", json!({"name": name, "path": dest, "base": target, "previous": previous}));
    Ok(dest)
}

fn dry_upload(ctx: &mut Ctx, cfg: &Value, folder: &str, exclude: &str, untick: &str) -> Result<Dry, String> {
    let server = s(cfg, "server").to_string();
    let target = s(cfg, "target").trim_end_matches('/').to_string();
    if !target.starts_with('/') {
        return Err("Target folder must be an absolute path on the server, e.g. /var/www/app.".into());
    }
    let mut notes: Vec<String> = Vec::new();
    let root = PathBuf::from(folder);
    let entries = if root.nx_is_dir() {
        let e = collect(&root, exclude, untick);
        let files: Vec<&LocalEntry> = e.iter().filter(|x| !x.dir).collect();
        notes.push(format!("{} files, {} from {folder}.", files.len(), nodes::format_size(files.iter().map(|f| f.size).sum())));
        Some(e)
    } else if ctx.built_locally(folder) {
        notes.push(format!("{folder} does not exist yet: an earlier command makes it (not run in a dry run)."));
        None
    } else {
        return Err(format!("Folder not found on {MACHINE}: {folder}"));
    };
    let local_tools = xfer::local_tools();
    if !local_tools.tar {
        return Err(format!("tar is not installed on {MACHINE}."));
    }
    let name = ctx.dry_reach(&server)?;
    notes.push(format!("Logged in to {name}."));
    let tools = server_tools(ctx, &server);
    if !tools.tar {
        return Err("tar is not installed on the server.".into());
    }
    let (exists, note) = ctx.dry_writable(&server, &target)?;
    notes.push(note);
    let releases = s(cfg, "strategy") == "releases";
    let dest = if releases { dry_release(ctx, &server, &target)? } else { target.clone() };
    ctx.plan("remote", &dest, folder);
    // what rsync would send (only the changes), when it can reach the server by itself
    let compare = if releases { format!("{target}/current") } else { target.clone() };
    let archive = s(cfg, "transfer") == "archive";
    if archive {
        notes.push(format!(
            "Archive first: the files{} would be packed into one archive here, uploaded to ~/.cache/neximus-upload on the server (resumed after a dropped connection), {} and extracted; then the archive is deleted on both sides.",
            if b(cfg, "skipSame") { " that differ from the server" } else { "" },
            if tools.sha256 { "checked with sha256" } else { "checked by size (no sha256sum on the server)" }
        ));
    }
    match entries {
        _ if archive => {}
        Some(entries) if local_tools.rsync && tools.rsync && exists && ctx.dry_exists(&server, &compare, true)? => match server_rsync(ctx, &server) {
            Some(r) => {
                let names: Vec<String> = entries.iter().map(|e| e.rel.clone()).collect();
                let args: Vec<std::ffi::OsString> = vec![
                    "-s".into(),
                    "-lpt".into(),
                    "--dry-run".into(),
                    "--files-from=-".into(),
                    "--from0".into(),
                    format!("{}/", folder.trim_end_matches('/')).into(),
                    r.remote(&format!("{compare}/")).into(),
                ];
                let live = ctx.live;
                let stats = r.run(&args, Some(xfer::nul_list(&names)), &mut |_| !live.cancel.load(Ordering::Relaxed)).map_err(|e| format!("rsync --dry-run failed: {e}"))?;
                notes.push(format!("rsync --dry-run against {compare}: {} changed files ({}) would be sent.", stats.files, nodes::format_size(stats.transferred)));
            }
            None => notes.push("rsync is on both sides, but the system ssh cannot log in by itself: the files would go as one tar stream.".into()),
        },
        Some(_) if !exists || !local_tools.rsync || !tools.rsync => notes.push("Every file would be sent as one tar stream (nothing to compare with, or no rsync on both sides).".into()),
        Some(_) => notes.push(format!("Nothing in {compare} to compare with yet: every file would be sent.")),
        None => {}
    }
    notes.push(format!("Would upload into {dest}{}.", if releases { " and switch \"current\" to it" } else { "" }));
    Ok(Dry::Pass(notes.join("\n")))
}

fn dry_http(ctx: &mut Ctx, cfg: &Value) -> Result<Dry, String> {
    let url = s(cfg, "url").to_string();
    let expect = if s(cfg, "expect").is_empty() { "200-399" } else { s(cfg, "expect") }.to_string();
    let method = if s(cfg, "method").is_empty() { "GET" } else { s(cfg, "method") }.to_string();
    let rt = if n(cfg, "requestTimeout") > 0.0 { n(cfg, "requestTimeout").min(10.0) } else { 10.0 };
    let curl = crate::agents::which("curl").ok_or_else(|| format!("The health check needs curl, which is not installed on {MACHINE}."))?;
    ctx.check()?;
    let mut cmd = Command::new(&curl);
    cmd.args(["-sS", "-L", "--max-time", &format!("{rt}"), "-o", "/dev/null", "-w", "%{http_code}"]);
    if method == "HEAD" {
        cmd.arg("--head");
    } else {
        cmd.args(["-X", &method]);
    }
    cmd.arg(&url).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = cmd.output().map_err(|e| format!("Could not start curl: {e}"))?;
    let code: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0);
    if code == 0 {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{url} does not answer ({}).", if err.is_empty() { "no answer" } else { &err }));
    }
    Ok(Dry::Pass(if nodes::status_tester(&expect)(code) {
        format!("{url} answers HTTP {code} (expected {expect}).")
    } else {
        format!("{url} answers HTTP {code}; the check expects {expect} (the deploy may change that).")
    }))
}

/// Does a required field of the node take its value from a {{ template }}?
fn from_template(t: &NodeType, config: &Value) -> bool {
    t.fields.iter().any(|f| f.required && nodes::raw_value(config, f.key).map(as_text).unwrap_or_else(|| f.default_text()).contains("{{"))
}

/// One node of a dry run.
fn dry_node(ctx: &mut Ctx, t: &NodeType, cfg: &Value) -> Result<Dry, String> {
    let server = s(cfg, "server").to_string();
    match t.key {
        "trigger.manual" => Ok(Dry::Pass("Starts the flow when you click Run (or Publish now).".into())),
        "trigger.schedule" => {
            let expr = s(cfg, "cron");
            let next = flow::next_cron_runs(expr, 1, now_ms() / 1000)?;
            Ok(Dry::Pass(match next.first() {
                Some(t) => format!("\"{expr}\" is valid; next time: {} (while the flow is active).", flow::local_stamp(t * 1000)),
                None => format!("\"{expr}\" is valid but never comes in the next two years."),
            }))
        }
        "trigger.watch" => {
            let folder = s(cfg, "folder");
            if !Path::new(folder).nx_is_dir() {
                return Err(format!("Folder not found on {MACHINE}: {folder}"));
            }
            Ok(Dry::Pass(format!("Watches {folder} (while the flow is active).")))
        }
        "local.command" => {
            let folder = s(cfg, "folder");
            if !Path::new(folder).nx_is_dir() {
                return Err(format!("Folder not found on {MACHINE}: {folder}"));
            }
            let missing = ctx.dry_missing_local(folder, s(cfg, "shell"), s(cfg, "command"))?;
            if !missing.is_empty() {
                return Err(format!("Not found on {MACHINE} (command -v in a login shell): {}.", missing.join(", ")));
            }
            ctx.plan("local", folder, "");
            Ok(Dry::Pass(format!("{folder} exists and the programs it calls are installed. Not run in a dry run:\n{}", script_preview(s(cfg, "command")).trim_end())))
        }
        "deploy.upload" => dry_upload(ctx, cfg, s(cfg, "folder"), s(cfg, "exclude"), s(cfg, "untick")),
        "deploy.git" => {
            let (repo, branch) = (s(cfg, "repo").to_string(), s(cfg, "branch").to_string());
            let target = s(cfg, "target").trim_end_matches('/').to_string();
            if !target.starts_with('/') {
                return Err("Target folder must be an absolute path on the server, e.g. /var/www/app.".into());
            }
            let local = s(cfg, "via") == "local";
            let mut notes = Vec::new();
            if local {
                let commit = dry_ls_remote(ctx, None, &repo, &branch)?;
                notes.push(format!("{MACHINE} reads {repo}: {branch} is at {commit}."));
                ctx.set_var("git", json!({"commit": commit, "message": ""}));
                let dir = s(cfg, "localFolder").trim();
                let build = s(cfg, "build");
                if !build.trim().is_empty() && !dir.is_empty() && Path::new(dir).nx_is_dir() {
                    let missing = ctx.dry_missing_local(dir, "default", build)?;
                    if !missing.is_empty() {
                        return Err(format!("Not found on {MACHINE} for the command before upload: {}.", missing.join(", ")));
                    }
                }
            }
            let name = ctx.dry_reach(&server)?;
            notes.push(format!("Logged in to {name}."));
            if !local {
                let commit = dry_ls_remote(ctx, Some(&server), &repo, &branch)?;
                notes.push(format!("The server reads {repo}: {branch} is at {commit}."));
                ctx.set_var("git", json!({"commit": commit, "message": ""}));
            }
            let (_, note) = ctx.dry_writable(&server, &target)?;
            notes.push(note);
            let dest = if s(cfg, "strategy") == "releases" { dry_release(ctx, &server, &target)? } else { target.clone() };
            ctx.plan("remote", &dest, "");
            if local && s(cfg, "transfer") == "archive" {
                notes.push(
                    "Archive first: the clone (or its subfolder) would be packed into one archive here, uploaded to ~/.cache/neximus-upload on the server (resumed after a dropped connection), checked and extracted; then the archive is deleted on both sides."
                        .into(),
                );
            }
            Ok(Dry::Skip(format!("{}\nWould {} into {dest}.", notes.join("\n"), if local { "clone here and upload" } else { "clone or pull on the server" })))
        }
        "deploy.docker" | "deploy.podman" => {
            let cli = if t.key == "deploy.podman" { "podman" } else { "docker" };
            let name = ctx.dry_reach(&server)?;
            let (_, has) = ctx.dry_remote(&server, &format!("command -v {cli} >/dev/null 2>&1 && echo yes || true"))?;
            if has.trim() != "yes" {
                return Err(format!("{cli} is not installed on {name}."));
            }
            let env_file = s(cfg, "envFile").trim().to_string();
            match s(cfg, "mode") {
                "compose" => {
                    let dir = s(cfg, "dir").trim_end_matches('/').to_string();
                    let file = if s(cfg, "composeFile").is_empty() { "docker-compose.yml" } else { s(cfg, "composeFile") }.to_string();
                    if dir.is_empty() {
                        return Err("\"Folder on the server\" is empty (a template with no value in a dry run?).".into());
                    }
                    if ctx.dry_exists(&server, &dir, true)? {
                        let ef = if env_file.is_empty() { String::new() } else { format!(" --env-file {}", shq(&env_file)) };
                        let script = format!("cd {}\n{}\n$DC -f {}{ef} config -q 2>&1", shq(&dir), nodes::find_compose(cli), shq(&file));
                        let (code, out) = ctx.dry_remote(&server, &script)?;
                        if code != 0 {
                            return Err(format!("{cli} compose config failed in {dir} (exit code {code}): {}", xfer::last_lines(&out, 8)));
                        }
                        return Ok(Dry::Skip(format!("{cli} compose config: {dir}/{file} is valid. Would run {cli} compose up -d.")));
                    }
                    match ctx.planned_remote(&dir) {
                        Some(from) if !from.is_empty() => {
                            let local_file = Path::new(&from).join(&file);
                            if !local_file.nx_is_file() && !ctx.built_locally(&from) {
                                return Err(format!("{file} is not in {from}, the folder uploaded to {dir}."));
                            }
                            Ok(Dry::Skip(format!("{dir} is made by an earlier node from {from} ({file} is there). Would run {cli} compose up -d.")))
                        }
                        Some(_) => Ok(Dry::Skip(format!("{dir} is made by an earlier node. Would run {cli} compose up -d there."))),
                        None => Err(format!("Folder not found on {name}: {dir}")),
                    }
                }
                "build" => {
                    let dir = s(cfg, "dir").to_string();
                    if ctx.planned_remote(&dir).is_none() && !ctx.dry_exists(&server, &dir, true)? {
                        return Err(format!("Folder not found on {name}: {dir}"));
                    }
                    Ok(Dry::Skip(format!("Would build {} in {dir}.", s(cfg, "image"))))
                }
                _ => {
                    if !env_file.is_empty() && !ctx.dry_exists(&server, &env_file, false)? {
                        return Err(format!("Env file not found on {name}: {env_file}"));
                    }
                    Ok(Dry::Skip(format!("Would replace the container {} with {}.", s(cfg, "name"), s(cfg, "image"))))
                }
            }
        }
        "ssh.command" | "deploy.rollback" | "deploy.switch" => {
            let name = ctx.dry_reach(&server)?;
            let mut notes = vec![format!("Logged in to {name}.")];
            let mode = if t.key == "deploy.rollback" { s(cfg, "mode") } else { "" };
            if t.key == "deploy.switch" || mode == "previous" || mode == "both" {
                let base = s(cfg, "base").trim_end_matches('/').to_string();
                if base.is_empty() {
                    return Err("\"Target folder\" is empty: no earlier node made a release in this run.".into());
                }
                if ctx.planned_remote(&base).is_none() && !ctx.dry_exists(&server, &format!("{base}/releases"), true)? {
                    return Err(format!("{base}/releases is not on {name}: there is no release to switch to."));
                }
                notes.push(format!("{base} holds the releases."));
            }
            let script = s(cfg, "script");
            if !script.trim().is_empty() {
                let cwd = s(cfg, "cwd").to_string();
                let cwd_ok = cwd.is_empty() || ctx.dry_exists(&server, &cwd, true)?;
                if !cwd_ok && ctx.planned_remote(&cwd).is_none() {
                    return Err(format!("Folder not found on {name}: {cwd}"));
                }
                let missing = ctx.dry_missing_remote(&server, if cwd_ok { &cwd } else { "" }, script)?;
                if !missing.is_empty() {
                    return Err(format!("Not found on {name} (command -v in a login shell): {}.", missing.join(", ")));
                }
                notes.push(format!("The programs it calls are installed. Would run:\n{}", script_preview(script).trim_end()));
            }
            Ok(Dry::Skip(notes.join("\n")))
        }
        "http.check" => dry_http(ctx, cfg),
        "notify.desktop" => Ok(Dry::Skip(format!("Would show \"{}\".", s(cfg, "title")))),
        "logic.if" => run_node(ctx, t, cfg).map(|v| Dry::Pass(format!("Takes the {} path with the values of this dry run.", v["port"].as_str().unwrap_or("")))),
        _ => run_node(ctx, t, cfg).map(|_| Dry::Pass(String::new())),
    }
}

/// A dry run: every node (along every wire, then the others) checks what it would need; nothing is changed, and the
/// run is not kept in the history.
fn execute_dry(live: Arc<Live>, start_id: String, env: RunEnv) {
    let flow = live.run.lock().unwrap()["snapshot"].clone();
    let flow_id = flow["id"].as_str().unwrap_or("").to_string();
    let nodes_list = flow["nodes"].as_array().cloned().unwrap_or_default();
    let mut conns: HashMap<String, ssh::Conn> = HashMap::new();
    let work_root = crate::store::data_dir().join("work");
    let mut first_failure: Option<String> = None;
    for id in dry_order(&flow, &start_id) {
        if live.cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(node) = nodes_list.iter().find(|n| n["id"].as_str() == Some(id.as_str())) else { continue };
        let Some(t) = nodes::node_type(node["type"].as_str().unwrap_or("")) else { continue };
        let node_name = node["name"].as_str().unwrap_or("").to_string();
        let started = now_ms();
        {
            let mut run = live.run.lock().unwrap();
            run["nodes"][&id]["state"] = json!("running");
            run["nodes"][&id]["startedAt"] = json!(started);
        }
        let (state, error) = if truthy(&node["disabled"]) {
            log_to(&live, &id, "Disabled, skipped.\n");
            ("skipped", None)
        } else {
            let mut ctx = Ctx { live: &live, node_id: id.clone(), env: &env, ssh: &mut conns, work_dir: work_root.join(format!("{flow_id}-{id}")) };
            let expand = |s: &str| ctx.expand(s);
            let cfg = match flow::resolve_config(t, &node["config"], &expand) {
                // a field filled by a template of an earlier node ({{release.base}}) that did not get that far
                Err(e) if from_template(t, &node["config"]) => Ok(Err(e)),
                other => other.map(Ok),
            };
            let r = match cfg {
                Ok(Err(e)) => Ok(Dry::Skip(format!("{e} It comes from a template that an earlier node fills in, and that node did not get that far in this dry run."))),
                Ok(Ok(cfg)) => dry_node(&mut ctx, t, &cfg),
                Err(e) => Err(e),
            };
            match r {
                Ok(Dry::Pass(note)) => {
                    log_to(&live, &id, &format!("✓ {note}\n"));
                    ("success", None)
                }
                Ok(Dry::Skip(note)) => {
                    log_to(&live, &id, &format!("Skipped (dry run). {note}\n"));
                    ("skipped", None)
                }
                Err(_) if live.cancel.load(Ordering::Relaxed) => {
                    live.run.lock().unwrap()["nodes"][&id]["state"] = json!("cancelled");
                    break;
                }
                Err(e) => {
                    log_to(&live, &id, &format!("✗ {e}\n"));
                    first_failure.get_or_insert_with(|| format!("{node_name}: {e}"));
                    ("failed", Some(e))
                }
            }
        };
        let mut run = live.run.lock().unwrap();
        let st = &mut run["nodes"][&id];
        st["state"] = json!(state);
        st["endedAt"] = json!(now_ms());
        st["error"] = error.clone().map(Value::String).unwrap_or(Value::Null);
        drop(run);
        live.outputs.lock().unwrap().insert(node_name, json!({"status": state, "error": error.unwrap_or_default(), "output": "", "exitCode": 0, "duration": 0}));
    }
    drop(conns);
    let cancelled = live.cancel.load(Ordering::Relaxed);
    {
        let mut run = live.run.lock().unwrap();
        run["state"] = json!(if cancelled { "cancelled" } else if first_failure.is_some() { "failed" } else { "success" });
        if let Some(f) = first_failure {
            run["error"] = json!(f);
        }
        let now = now_ms();
        if let Some(m) = run["nodes"].as_object_mut() {
            for st in m.values_mut() {
                if st["state"] == "running" {
                    st["state"] = json!("cancelled");
                    st["endedAt"] = json!(now);
                }
            }
        }
        run["endedAt"] = json!(now);
    }
    live.done.store(true, Ordering::SeqCst);
    crate::rt::post(|| {});
}

// ---------- "Test connection" ----------

pub struct ServerInfo {
    pub system: String,
    pub user: String,
    pub tools: Vec<String>,
}

/// Logs in and asks which tools the server has. Ok also gives the fingerprint the user confirmed, to keep.
pub fn test_server(server: &Value, trust: Option<&str>) -> Result<(ServerInfo, Option<String>), ssh::ConnectError> {
    let password = ssh::password_of(server).unwrap_or_default();
    let (conn, trusted) = ssh::connect(server, &password, trust)?;
    let cancel = AtomicBool::new(false);
    let (_, text) = ssh::exec_quiet(&conn, "uname -srm 2>/dev/null; whoami; for t in tar git docker podman; do command -v \"$t\" >/dev/null 2>&1 && echo \"has:$t\"; done", &cancel, Duration::from_secs(60), 64 * 1024)
        .map_err(ssh::ConnectError::Other)?;
    let rows: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    Ok((
        ServerInfo {
            system: rows.first().map(|s| s.to_string()).unwrap_or_default(),
            user: rows.get(1).map(|s| s.to_string()).unwrap_or_default(),
            tools: rows.iter().filter_map(|r| r.strip_prefix("has:").map(String::from)).collect(),
        },
        trusted,
    ))
}

// ---------- File change triggers: the folders are scanned when the system says something changed in them ----------

#[derive(Clone, PartialEq)]
pub struct WatchSpec {
    pub key: String,
    pub flow_id: String,
    pub node_id: String,
    pub folder: String,
    pub include: String,
    pub exclude: String,
    pub untick: String,
    pub debounce: f64,
}

#[derive(Default)]
pub struct WatchShared {
    pub specs: Vec<WatchSpec>,
    pub errors: HashMap<String, String>,
    pub fired: Vec<(String, String, Vec<String>)>,
}

struct WatchState {
    spec: WatchSpec,
    files: HashMap<String, (i64, u64)>,
    pending: HashSet<String>,
    last_change: Instant,
    /// tells when something changed in the folders (None: the system gave no watch, so they are scanned every time)
    notify: Option<Notify>,
    last_scan: Instant,
    /// folders were added to the watch at the last scan: one more scan sees what was written before they were
    rescan: bool,
}

const WATCH_LIMIT: usize = 200_000;
/// A scan without a change reported, now and then: for a file system that reports none (a network share).
const SCAN_ANYWAY: Duration = Duration::from_secs(60);

/// The kernel's notice of changes in a set of folders (inotify). Walking a project of many thousand files every two
/// seconds, for as long as the app is open, kept a core and the disk busy for nothing: with this the walk only
/// happens after something changed.
struct Notify {
    #[cfg_attr(windows, allow(dead_code))]
    fd: i32,
    watched: HashSet<PathBuf>,
}

/// (no inotify on Windows: the folders are scanned every time; ReadDirectoryChangesW would be the notice there)
#[cfg(windows)]
impl Notify {
    fn new() -> Option<Notify> {
        None
    }
    fn watch(&mut self, _dirs: &[PathBuf]) -> Result<bool, ()> {
        Err(())
    }
    fn changed(&mut self) -> bool {
        true
    }
}

#[cfg(unix)]
impl Notify {
    fn new() -> Option<Notify> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        (fd >= 0).then(|| Notify { fd, watched: HashSet::new() })
    }

    /// Watches the folders that are not watched yet: Ok(whether any was added). Err: the system's limit of watches
    /// is reached (the caller goes back to scanning every time).
    fn watch(&mut self, dirs: &[PathBuf]) -> Result<bool, ()> {
        use crate::os::posix::ffi::OsStrExt;
        const MASK: u32 = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
        // a folder that is gone lost its watch: one of the same name made later is watched again
        let now: HashSet<&PathBuf> = dirs.iter().collect();
        self.watched.retain(|d| now.contains(d));
        let mut added = false;
        for d in dirs {
            if self.watched.contains(d) {
                continue;
            }
            let Ok(c) = std::ffi::CString::new(d.as_os_str().as_bytes()) else { continue };
            if unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK) } < 0 {
                match std::io::Error::last_os_error().raw_os_error() {
                    Some(libc::ENOENT) | Some(libc::ENOTDIR) | Some(libc::EACCES) => continue, // gone meanwhile, or not ours to read
                    _ => return Err(()),
                }
            }
            self.watched.insert(d.clone());
            added = true;
        }
        Ok(added)
    }

    /// Whether anything was reported since the last call (the reports themselves are not needed: the scan tells what).
    fn changed(&mut self) -> bool {
        let mut buf = [0u8; 16 * 1024];
        let mut any = false;
        while unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) } > 0 {
            any = true;
        }
        any
    }
}

#[cfg(unix)]
impl Drop for Notify {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// The files of a watched folder (name -> time and size), and its folders.
fn scan(spec: &WatchSpec) -> Result<(HashMap<String, (i64, u64)>, Vec<PathBuf>), String> {
    let root = Path::new(&spec.folder);
    if !root.nx_is_dir() {
        return Err(format!("Cannot watch {}: the folder does not exist", spec.folder));
    }
    let exclude = nodes::glob_matcher(&spec.exclude);
    let unticked = nodes::unticked_set(&spec.untick);
    let mut out = HashMap::new();
    let mut dirs = vec![root.to_path_buf()];
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = crate::os::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() { name } else { format!("{rel}/{}", e.file_name().to_string_lossy()) };
            if exclude.as_ref().is_some_and(|m| m.is_match(&r)) || nodes::is_unticked(&r, &unticked) {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.nx_is_dir() {
                dirs.push(e.path());
                stack.push((e.path(), r));
            } else if let Ok(m) = e.metadata() {
                let mt = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
                out.insert(r, (mt, m.len()));
                if out.len() > WATCH_LIMIT {
                    return Err(format!("Stopped watching {}: more than {WATCH_LIMIT} files; ignore more folders.", spec.folder));
                }
            }
        }
    }
    Ok((out, dirs))
}

/// The changes that waited long enough without another one go to the flows.
fn fire_when_quiet(st: &mut WatchState, shared: &Mutex<WatchShared>) {
    let wait = Duration::from_secs_f64(if st.spec.debounce >= 1.0 { st.spec.debounce } else { 5.0 });
    if !st.pending.is_empty() && st.last_change.elapsed() >= wait {
        let mut list: Vec<String> = st.pending.drain().collect();
        list.sort();
        shared.lock().unwrap().fired.push((st.spec.flow_id.clone(), st.spec.node_id.clone(), list));
        crate::rt::post(|| {});
    }
}

/// The watcher thread: started once, follows `shared.specs`.
pub fn start_watcher(shared: Arc<Mutex<WatchShared>>) {
    std::thread::spawn(move || {
        let mut states: HashMap<String, WatchState> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let specs = shared.lock().unwrap().specs.clone();
            states.retain(|k, s| specs.iter().any(|x| &x.key == k && *x == s.spec));
            for spec in specs {
                // nothing was reported in its folders and the last scan is recent: no walk of the tree
                if let Some(st) = states.get_mut(&spec.key) {
                    let reported = st.notify.as_mut().map(|n| n.changed());
                    if reported == Some(false) && !st.rescan && st.last_scan.elapsed() < SCAN_ANYWAY {
                        fire_when_quiet(st, &shared);
                        continue;
                    }
                }
                let result = scan(&spec);
                let mut sh = shared.lock().unwrap();
                let (files, dirs) = match result {
                    Ok(f) => {
                        sh.errors.remove(&spec.key);
                        f
                    }
                    Err(e) => {
                        sh.errors.insert(spec.key.clone(), e);
                        states.remove(&spec.key);
                        continue;
                    }
                };
                drop(sh);
                let Some(st) = states.get_mut(&spec.key) else {
                    let mut notify = Notify::new();
                    let rescan = match notify.as_mut().map(|n| n.watch(&dirs)) {
                        Some(Ok(added)) => added,
                        _ => {
                            notify = None;
                            false
                        }
                    };
                    states.insert(spec.key.clone(), WatchState { spec: spec.clone(), files, pending: HashSet::new(), last_change: Instant::now(), notify, last_scan: Instant::now(), rescan });
                    continue;
                };
                st.last_scan = Instant::now();
                st.rescan = match st.notify.as_mut().map(|n| n.watch(&dirs)) {
                    Some(Ok(added)) => added,
                    Some(Err(())) => {
                        st.notify = None;
                        false
                    }
                    None => false,
                };
                let include = nodes::glob_matcher(&spec.include);
                let mut changed: Vec<String> = Vec::new();
                for (k, v) in &files {
                    if st.files.get(k) != Some(v) {
                        changed.push(k.clone());
                    }
                }
                for k in st.files.keys() {
                    if !files.contains_key(k) {
                        changed.push(k.clone());
                    }
                }
                st.files = files;
                let changed: Vec<String> = changed.into_iter().filter(|r| include.as_ref().is_none_or(|m| m.is_match(r))).collect();
                if !changed.is_empty() {
                    st.pending.extend(changed);
                    st.last_change = Instant::now();
                }
                fire_when_quiet(st, &shared);
            }
        }
    });
}

/// What the active flows want watched.
pub fn watch_specs(flows: &[Value]) -> Vec<WatchSpec> {
    let t = nodes::node_type("trigger.watch").unwrap();
    let mut out = Vec::new();
    for f in flows {
        if !truthy(&f["active"]) {
            continue;
        }
        for n in f["nodes"].as_array().cloned().unwrap_or_default() {
            if n["type"] != "trigger.watch" || truthy(&n["disabled"]) {
                continue;
            }
            let v = |k: &str| nodes::value_or_default(t, &n["config"], k);
            let folder = v("folder");
            if folder.trim().is_empty() {
                continue;
            }
            out.push(WatchSpec {
                key: format!("{}:{}", f["id"].as_str().unwrap_or(""), n["id"].as_str().unwrap_or("")),
                flow_id: f["id"].as_str().unwrap_or("").to_string(),
                node_id: n["id"].as_str().unwrap_or("").to_string(),
                folder,
                include: v("include"),
                exclude: v("exclude"),
                untick: as_text(&n["config"]["untick"]),
                debounce: v("debounce").parse().unwrap_or(5.0),
            });
        }
    }
    out
}

/// Tests that point NEXIMUS_DATA at a throwaway folder take this first (the variable is the same for the whole
/// test process; the Notes tests take it too).
#[cfg(test)]
pub static DATA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_context() {
        assert_eq!(script_preview("a\n\nb"), "$ a\n  b\n");
        let p = script_preview("1\n2\n3\n4\n5\n6\n7\n8");
        assert!(p.ends_with("(2 more lines)\n"));
        let run = json!({"id": "r", "flowId": "f", "flowName": "F", "startedAt": 0, "releaseName": "x", "trigger": {"type": "watch", "node": "W", "files": ["a", "b"]}, "vars": {"release": {"path": "/p"}}});
        let ctx = context(&run, &Map::new());
        assert_eq!(flow::expand_template("{{trigger.files}}|{{trigger.count}}|{{release.path}}|{{flow.name}}", &ctx), "a\nb|2|/p|F");
    }

    #[test]
    fn local_run_end_to_end() {
        // a flow with a local command, run against a throwaway data folder
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-publish-test-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let flow = flow::normalize_flow(
            &json!({"name": "T", "nodes": [
                {"id": "t", "type": "trigger.manual", "name": "Go"},
                {"id": "c", "type": "local.command", "name": "Build", "y": 0, "config": {"folder": dir.to_string_lossy(), "command": "echo hello", "shell": "sh"}},
                {"id": "i", "type": "logic.if", "name": "Check", "config": {"left": "{{nodes.Build.output}}", "op": "contains", "right": "hello"}},
                {"id": "bad", "type": "local.command", "name": "Fail", "config": {"folder": dir.to_string_lossy(), "command": "exit 3", "shell": "sh"}},
                {"id": "ok", "type": "local.command", "name": "After", "config": {"folder": dir.to_string_lossy(), "command": "echo handled", "shell": "sh"}}
            ], "edges": [
                {"from": "t", "port": "success", "to": "c"}, {"from": "c", "port": "success", "to": "i"},
                {"from": "i", "port": "true", "to": "bad"}, {"from": "bad", "port": "error", "to": "ok"}
            ]}),
            None,
        );
        let start = flow["nodes"][0].clone();
        let live = spawn_run(&flow, &json!({"type": "manual"}), &start, RunEnv { servers: vec![], default_shell: "sh".into(), dry: false });
        let t0 = Instant::now();
        while !live.done.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let run = live.snapshot();
        assert_eq!(run["state"], "failed", "{run}");
        assert_eq!(run["handled"], true);
        assert_eq!(run["nodes"]["c"]["state"], "success");
        assert!(run["nodes"]["c"]["log"].as_str().unwrap().contains("hello"));
        assert_eq!(run["nodes"]["i"]["state"], "success");
        assert_eq!(run["nodes"]["bad"]["state"], "failed");
        assert!(run["nodes"]["ok"]["log"].as_str().unwrap().contains("handled"));
        let saved = list_runs(flow["id"].as_str().unwrap(), 10);
        assert_eq!(saved.len(), 1);
        assert_eq!(summary(&saved[0])["state"], "failed");
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// Upload folder against a throwaway sshd: a tar stream, rsync for the changes, content hashes for files with
    /// another time, releases. `NEXIMUS_SSHD_TEST=1 cargo test upload_to_sshd -- --nocapture`
    #[test]
    fn upload_to_sshd() {
        let Some(d) = crate::remote::tests::TestSshd::start("publish", 9) else { return };
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("NEXIMUS_DATA", d.tmp.join("state.json"));
        let srv = d.trusted();
        let site = d.tmp.join("site");
        crate::os::fs::create_dir_all(site.join("css")).unwrap();
        crate::os::fs::write(site.join("index.html"), "<h1>hello</h1>\n".repeat(1000)).unwrap();
        crate::os::fs::write(site.join("css/app.css"), "body { margin: 0 }\n".repeat(5000)).unwrap();
        crate::os::fs::write(site.join("app.log"), "2026-11-17 INFO served in 3 ms\n".repeat(80_000)).unwrap();
        crate::os::fs::create_dir_all(site.join("node_modules/x")).unwrap();
        crate::os::fs::write(site.join("node_modules/x/i.js"), "left out").unwrap();
        let www = d.tmp.join("www");
        let transfer = std::cell::Cell::new("stream");
        let target = std::cell::RefCell::new(www.clone());
        let expect_ok = std::cell::Cell::new(true);
        let run = |strategy: &str, skip: bool| -> Value {
            let www = target.borrow().clone();
            let flow = flow::normalize_flow(
                &json!({"name": "Up", "nodes": [
                    {"id": "t", "type": "trigger.manual", "name": "Go"},
                    {"id": "u", "type": "deploy.upload", "name": "Upload", "config": {"folder": site.to_string_lossy(), "server": srv["id"], "target": www.to_string_lossy(),
                        "strategy": strategy, "keep": 3, "activate": true, "skipSame": skip, "exclude": "node_modules", "transfer": transfer.get()}}
                ], "edges": [{"from": "t", "port": "success", "to": "u"}]}),
                None,
            );
            let start = flow["nodes"][0].clone();
            let live = spawn_run(&flow, &json!({"type": "manual"}), &start, RunEnv { servers: vec![srv.clone()], default_shell: "sh".into(), dry: false });
            let t0 = Instant::now();
            while !live.done.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(120) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let r = live.snapshot();
            println!("---- {strategy} skip={skip} {}\n{}", transfer.get(), r["nodes"]["u"]["log"].as_str().unwrap_or(""));
            if expect_ok.get() {
                assert_eq!(r["state"], "success", "{}", r["nodes"]["u"]);
            } else {
                assert_ne!(r["state"], "success", "{}", r["nodes"]["u"]);
            }
            r
        };
        let log = |r: &Value| r["nodes"]["u"]["log"].as_str().unwrap_or("").to_string();
        let same = |dir: &Path| {
            for f in ["index.html", "css/app.css", "app.log"] {
                assert_eq!(crate::os::fs::read(site.join(f)).unwrap(), crate::os::fs::read(dir.join(f)).unwrap(), "{f}");
            }
            assert!(!dir.join("node_modules").nx_exists());
        };
        let tools = xfer::local_tools();
        // straight into the target: one tar stream
        let r = run("direct", false);
        assert!(log(&r).contains("via tar"), "{}", log(&r));
        same(&www);
        // the same again with "skip": rsync sends only the changes
        crate::os::fs::write(site.join("index.html"), "<h1>changed</h1>\n").unwrap();
        let r = run("direct", true);
        if tools.rsync {
            assert!(log(&r).contains("via rsync"), "{}", log(&r));
            assert!(log(&r).contains("Uploaded 1 changed files"), "{}", log(&r));
        }
        same(&www);
        // without rsync: the list of the server, and a file with another time but the same content is not sent
        NO_RSYNC.store(true, Ordering::Relaxed);
        let old = std::time::SystemTime::now() - Duration::from_secs(86_400);
        crate::os::fs::File::options().write(true).open(site.join("css/app.css")).unwrap().set_modified(old).unwrap();
        let r = run("direct", true);
        NO_RSYNC.store(false, Ordering::Relaxed);
        if tools.sha256 || tools.xxh128 {
            assert!(log(&r).contains("1 of 1 files with the same size but another time have the same content"), "{}", log(&r));
            assert!(log(&r).contains("Uploaded 0 files"), "{}", log(&r));
        }
        same(&www);
        // releases: the first one gets everything, the next one copies unchanged files on the server
        run("releases", true);
        same(&www.join("current"));
        let r2 = run("releases", true);
        same(&www.join("current"));
        if tools.rsync {
            assert!(log(&r2).contains("Comparing with the live release"), "{}", log(&r2));
        }
        // archive first: one archive uploaded, checked and extracted, then deleted on both sides
        transfer.set("archive");
        // (the throwaway sshd runs as this user: the archives wait in this user's ~/.cache/neximus-upload)
        let arch_dir = PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/neximus-upload");
        let archives = || -> HashSet<PathBuf> { crate::os::fs::read_dir(&arch_dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default() };
        let before = archives();
        let r = run("direct", false);
        assert!(log(&r).contains("Extracted 3 files"), "{}", log(&r));
        if tools.sha256 {
            assert!(log(&r).contains("sha256 checked on the server"), "{}", log(&r));
        }
        same(&www);
        // a new release with only the changed file in the archive; the unchanged ones are copied from the live one
        crate::os::fs::write(site.join("index.html"), "<h1>archived</h1>\n").unwrap();
        let r = run("releases", true);
        assert!(log(&r).contains("Extracted 1 files"), "{}", log(&r));
        assert!(log(&r).contains("Copied 2 unchanged files"), "{}", log(&r));
        assert!(!log(&r).contains("via rsync"), "{}", log(&r));
        same(&www.join("current"));
        assert_eq!(archives(), before, "the archive is deleted after the extract");
        // the extract fails (the target is a file): the archive stays on the server...
        let blocked = d.tmp.join("blocked");
        crate::os::fs::write(&blocked, "a file, not a folder").unwrap();
        *target.borrow_mut() = blocked.clone();
        expect_ok.set(false);
        let r = run("direct", false);
        assert!(log(&r).contains("It stays in ~/.cache/neximus-upload"), "{}", log(&r));
        let left: Vec<PathBuf> = archives().difference(&before).cloned().collect();
        assert_eq!(left.len(), 1, "{left:?}");
        // ...cut to half of it, as after a dropped connection: the next run sends only the rest
        let full = crate::os::fs::metadata(&left[0]).unwrap().len();
        crate::os::fs::File::options().write(true).open(&left[0]).unwrap().set_len(full / 2).unwrap();
        crate::os::fs::remove_file(&blocked).unwrap();
        expect_ok.set(true);
        let r = run("direct", false);
        assert!(log(&r).contains("going on from there"), "{}", log(&r));
        assert!(log(&r).contains("Extracted 3 files"), "{}", log(&r));
        same(&blocked);
        assert_eq!(archives(), before, "the archive is deleted after the extract");
        transfer.set("stream");
        drop(d);
    }

    /// Git deploy on this machine with "Archive first": clone here, build, pack the build output into one archive,
    /// upload it, extract it in a new release; the next commit sends only what changed.
    /// `NEXIMUS_SSHD_TEST=1 cargo test git_local_archive -- --nocapture`
    #[test]
    fn git_local_archive_to_sshd() {
        let Some(d) = crate::remote::tests::TestSshd::start("publish-git", 12) else { return };
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("NEXIMUS_DATA", d.tmp.join("state.json"));
        let srv = d.trusted();
        let repo = d.tmp.join("repo");
        crate::os::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let st = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).current_dir(&repo).output().unwrap();
            assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
        };
        git(&["init", "-q"]);
        crate::os::fs::write(repo.join("index.html"), "<h1>one</h1>\n").unwrap();
        crate::os::fs::write(repo.join("style.css"), "body { margin: 0 }\n".repeat(2000)).unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        let www = d.tmp.join("www");
        let run = || -> String {
            let flow = flow::normalize_flow(
                &json!({"name": "Git", "nodes": [
                    {"id": "t", "type": "trigger.manual", "name": "Go"},
                    {"id": "g", "type": "deploy.git", "name": "Git", "config": {"via": "local", "server": srv["id"], "repo": repo.to_string_lossy(), "branch": "main",
                        "build": "mkdir -p dist && cp index.html style.css dist/", "subfolder": "dist", "target": www.to_string_lossy(),
                        "strategy": "releases", "keep": 3, "activate": true, "skipSame": true, "exclude": ".git", "transfer": "archive"}}
                ], "edges": [{"from": "t", "port": "success", "to": "g"}]}),
                None,
            );
            let start = flow["nodes"][0].clone();
            let live = spawn_run(&flow, &json!({"type": "manual"}), &start, RunEnv { servers: vec![srv.clone()], default_shell: "sh".into(), dry: false });
            let t0 = Instant::now();
            while !live.done.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(120) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let r = live.snapshot();
            let log = r["nodes"]["g"]["log"].as_str().unwrap_or("").to_string();
            println!("----\n{log}");
            assert_eq!(r["state"], "success", "{}", r["nodes"]["g"]);
            log
        };
        let log = run();
        assert!(log.contains("Packing 2 files"), "{log}");
        assert!(log.contains("Extracted 2 files"), "{log}");
        assert!(!log.contains("via rsync") && !log.contains("via tar"), "{log}");
        assert_eq!(crate::os::fs::read_to_string(www.join("current/index.html")).unwrap(), "<h1>one</h1>\n");
        // a new commit: only the changed file goes in the archive, the other one is copied from the live release
        crate::os::fs::write(repo.join("index.html"), "<h1>two</h1>\n").unwrap();
        git(&["commit", "-q", "-am", "second"]);
        let log = run();
        assert!(log.contains("At commit") && log.contains("second"), "{log}");
        assert!(log.contains("Extracted 1 files"), "{log}");
        assert!(log.contains("Copied 1 unchanged files"), "{log}");
        assert_eq!(crate::os::fs::read_to_string(www.join("current/index.html")).unwrap(), "<h1>two</h1>\n");
        assert_eq!(crate::os::fs::read(www.join("current/style.css")).unwrap(), crate::os::fs::read(repo.join("style.css")).unwrap());
        drop(d);
    }

    /// The kernel's notice that tells the file-change triggers when to scan.
    #[test]
    fn watch_notice_of_changes() {
        let dir = std::env::temp_dir().join(format!("nx-publish-notify-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("src")).unwrap();
        let Some(mut n) = Notify::new() else { return };
        assert_eq!(n.watch(&[dir.clone(), dir.join("src")]), Ok(true));
        assert_eq!(n.watch(&[dir.clone(), dir.join("src")]), Ok(false), "nothing new to watch");
        assert!(!n.changed(), "quiet: no scan is needed");
        crate::os::fs::write(dir.join("src/a.txt"), "x").unwrap();
        assert!(n.changed(), "a file was written");
        assert!(!n.changed(), "told once");
        // a new folder is reported, and watched from the next scan on
        crate::os::fs::create_dir_all(dir.join("src/new")).unwrap();
        assert!(n.changed());
        let spec = WatchSpec { key: "k".into(), flow_id: "f".into(), node_id: "n".into(), folder: dir.to_string_lossy().into_owned(), include: String::new(), exclude: String::new(), untick: String::new(), debounce: 1.0 };
        let (files, dirs) = scan(&spec).unwrap();
        assert!(files.contains_key("src/a.txt") && dirs.contains(&dir.join("src/new")), "{dirs:?}");
        assert_eq!(n.watch(&dirs), Ok(true));
        crate::os::fs::write(dir.join("src/new/b.txt"), "y").unwrap();
        assert!(n.changed());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// A Git deploy on this machine after a run that was cancelled during "git clone": the clone it left (a .git
    /// without a commit, and a shallow.lock) is made again, and lock files left in a finished clone are removed.
    #[test]
    fn git_local_recovers_from_a_stopped_clone() {
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("nx-publish-gitlock-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&tmp);
        crate::os::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("NEXIMUS_DATA", tmp.join("state.json"));
        let repo = tmp.join("repo");
        crate::os::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).current_dir(dir).output().unwrap();
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        git(&repo, &["init", "-q"]);
        crate::os::fs::write(repo.join("index.html"), "<h1>one</h1>\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let url = format!("file://{}", repo.display());
        let env = RunEnv { servers: vec![], default_shell: "sh".into(), dry: false };
        let live = Live { run: Mutex::new(json!({"id": "run", "nodes": {"g": {}}, "vars": {}})), outputs: Mutex::new(Map::new()), cancel: AtomicBool::new(false), done: AtomicBool::new(false) };
        let mut conns = HashMap::new();
        let work = tmp.join("work");
        let mut ctx = Ctx { live: &live, node_id: "g".into(), env: &env, ssh: &mut conns, work_dir: work.clone() };
        let cfg = json!({"repo": url, "branch": "main", "localFolder": ""});
        // what a "git clone --depth 1" that was killed leaves: a .git without a commit, and its shallow.lock
        crate::os::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q"]);
        crate::os::fs::write(work.join(".git/shallow.lock"), "edf43af418b299709d33c8d409195847bf280089\n").unwrap();
        let dir = clone_locally(&mut ctx, &cfg).expect("the stopped clone is made again");
        assert_eq!(crate::os::fs::read_to_string(dir.join("index.html")).unwrap(), "<h1>one</h1>\n");
        assert!(!dir.join(".git/shallow.lock").nx_exists());
        let log = live.run.lock().unwrap()["nodes"]["g"]["log"].as_str().unwrap_or("").to_string();
        assert!(log.contains("not finished") && log.contains("cloning again"), "{log}");
        // a finished clone with locks a stopped fetch left: they go, and the update works
        crate::os::fs::write(repo.join("index.html"), "<h1>two</h1>\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "second"]);
        crate::os::fs::write(work.join(".git/shallow.lock"), "x").unwrap();
        crate::os::fs::write(work.join(".git/index.lock"), "").unwrap();
        crate::os::fs::create_dir_all(work.join(".git/refs/heads")).unwrap();
        crate::os::fs::write(work.join(".git/refs/heads/main.lock"), "").unwrap();
        clone_locally(&mut ctx, &cfg).expect("the stale locks are removed");
        assert_eq!(crate::os::fs::read_to_string(work.join("index.html")).unwrap(), "<h1>two</h1>\n");
        let log = live.run.lock().unwrap()["nodes"]["g"]["log"].as_str().unwrap_or("").to_string();
        assert!(log.contains("Removed lock files") && log.contains("shallow.lock") && log.contains("index.lock") && log.contains("refs/heads/main.lock"), "{log}");
        // a lock while a program works in the clone is not touched
        crate::os::fs::write(work.join(".git/index.lock"), "").unwrap();
        let mut busy = Command::new("sleep").arg("30").current_dir(&work).spawn().unwrap();
        assert!(remove_stale_locks(&work).is_empty());
        assert!(work.join(".git/index.lock").nx_exists());
        let _ = busy.kill();
        let _ = busy.wait();
        assert_eq!(remove_stale_locks(&work), vec!["index.lock".to_string()]);
        // a clone that fails leaves nothing behind for the next run to take for a clone
        let bad = json!({"repo": format!("file://{}/missing", tmp.display()), "branch": "main", "localFolder": ""});
        crate::os::fs::remove_dir_all(&work).unwrap();
        assert!(clone_locally(&mut ctx, &bad).is_err());
        assert!(!work.nx_exists());
        let _ = crate::os::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dry_command_names() {
        let script = "npm ci\nNODE_ENV=production npm run build 2>&1 | tee build.log\ncd dist && sudo -u www-data php artisan migrate\n# a comment\nif [ -f x ]; then echo yes; fi\ncat <<EOF > a.txt\nnot-a-program here\nEOF\ntimeout 30 ./deploy.sh --fast \\\n  --more\n{{nodes.Build.output}}\n$HOME/bin/tool\nenv FOO=1 python3 -m http.server & wait\ncommand -v node || exit 1\npm2 reload app; systemctl --user restart web";
        assert_eq!(command_names(script), ["npm", "tee", "php", "cat", "./deploy.sh", "python3", "pm2", "systemctl"]);
        assert!(command_names("").is_empty());
        assert_eq!(command_names("echo \"a | b; c\" && ls -la"), ["ls"]);
        assert_eq!(command_names("docker compose up -d >/dev/null 2>&1"), ["docker"]);
    }

    #[test]
    fn dry_order_follows_every_wire() {
        let flow = json!({"nodes": [
            {"id": "t", "type": "trigger.manual", "x": 0, "y": 0},
            {"id": "a", "type": "local.command", "x": 1, "y": 0},
            {"id": "rb", "type": "deploy.rollback", "x": 2, "y": 0},
            {"id": "b", "type": "ssh.command", "x": 2, "y": 50},
            {"id": "lone", "type": "http.check", "x": 9, "y": 99},
            {"id": "s", "type": "trigger.schedule", "x": 0, "y": 10}
        ], "edges": [
            {"from": "t", "port": "success", "to": "a"},
            {"from": "a", "port": "error", "to": "rb"},
            {"from": "a", "port": "success", "to": "b"},
            {"from": "s", "port": "success", "to": "a"}
        ]});
        assert_eq!(dry_order(&flow, "t"), ["t", "a", "b", "rb", "s", "lone"]);
        assert_eq!(dry_order(&flow, "missing"), ["t", "a", "rb", "s", "b", "lone"]);
    }

    #[test]
    fn dry_scripts_run_in_sh() {
        let dir = std::env::temp_dir().join(format!("nx-dry-sh-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let sh = |script: &str| String::from_utf8_lossy(&Command::new("sh").arg("-c").arg(script).output().unwrap().stdout).into_owned();
        let out = sh(&writable_script(&dir.to_string_lossy()));
        assert!(out.contains("exists") && out.contains("writable:"), "{out}");
        let out = sh(&writable_script(&dir.join("a/b/c").to_string_lossy()));
        assert!(!out.contains("exists") && out.contains(&format!("writable:{}", dir.display())), "{out}");
        let out = sh(&writable_script("/proc/nx-dry/x"));
        assert!(out.contains("readonly:"), "{out}");
        let out = sh(&remote_missing_script("", &["sh".to_string(), "nx-no-such-program-42".to_string()]));
        assert_eq!(missing_of(&out), ["nx-no-such-program-42"]);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dry_run_changes_nothing() {
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-publish-dry-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let d = dir.to_string_lossy().to_string();
        let flow = flow::normalize_flow(
            &json!({"name": "Dry", "nodes": [
                {"id": "t", "type": "trigger.manual", "name": "Go", "y": 0},
                {"id": "ok", "type": "local.command", "name": "Build", "y": 0, "config": {"folder": d, "command": "touch made-by-build", "shell": "sh"}},
                {"id": "miss", "type": "local.command", "name": "Tests", "y": 10, "config": {"folder": d, "command": "nx-no-such-program-42 --all", "shell": "sh"}},
                {"id": "gone", "type": "local.command", "name": "Elsewhere", "y": 20, "config": {"folder": dir.join("nope").to_string_lossy(), "command": "ls", "shell": "sh"}},
                {"id": "srv", "type": "ssh.command", "name": "Restart", "y": 30, "config": {"server": "deleted-server", "script": "systemctl restart web"}},
                {"id": "http", "type": "http.check", "name": "Health check", "y": 40, "config": {"url": "http://127.0.0.1:9/health", "retries": 5}},
                {"id": "if", "type": "logic.if", "name": "If", "y": 50, "config": {"left": "a", "op": "equals", "right": "a"}},
                {"id": "bell", "type": "notify.desktop", "name": "Tell me", "y": 60},
                {"id": "cron", "type": "trigger.schedule", "name": "Nightly", "y": 70, "config": {"cron": "61 * * * *"}},
                {"id": "w", "type": "trigger.watch", "name": "Watch", "y": 80, "config": {"folder": d}},
                {"id": "rb", "type": "deploy.rollback", "name": "Undo", "y": 90, "config": {"server": "deleted-server", "mode": "previous"}}
            ], "edges": [
                {"from": "t", "port": "success", "to": "ok"}, {"from": "ok", "port": "success", "to": "miss"},
                {"from": "miss", "port": "error", "to": "gone"}, {"from": "ok", "port": "error", "to": "srv"},
                {"from": "srv", "port": "success", "to": "http"}, {"from": "http", "port": "success", "to": "if"},
                {"from": "if", "port": "true", "to": "bell"}
            ]}),
            None,
        );
        let start = flow["nodes"][0].clone();
        let live = spawn_run(&flow, &json!({"type": "manual"}), &start, RunEnv { servers: vec![], default_shell: "sh".into(), dry: true });
        let t0 = Instant::now();
        while !live.done.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let run = live.snapshot();
        let state = |id: &str| run["nodes"][id]["state"].as_str().unwrap_or("").to_string();
        let log = |id: &str| run["nodes"][id]["log"].as_str().unwrap_or("").to_string();
        assert_eq!(run["dryRun"], true);
        assert_eq!(run["state"], "failed");
        assert_eq!(state("t"), "success");
        assert_eq!(state("ok"), "success", "{}", log("ok"));
        assert!(!dir.join("made-by-build").nx_exists(), "a dry run must not run the command");
        assert_eq!(state("miss"), "failed");
        assert!(log("miss").contains("nx-no-such-program-42"), "{}", log("miss"));
        assert_eq!(state("gone"), "failed");
        assert!(log("gone").contains("Folder not found"));
        assert_eq!(state("srv"), "failed");
        assert!(log("srv").contains("deleted"), "{}", log("srv"));
        assert_eq!(state("http"), "failed");
        assert!(log("http").contains("does not answer"), "{}", log("http"));
        assert_eq!(state("if"), "success");
        assert_eq!(state("bell"), "skipped");
        assert!(log("bell").contains("Skipped (dry run)"));
        assert_eq!(state("cron"), "failed");
        assert_eq!(state("w"), "success");
        // its folder is {{release.base}}, set by an upload that is not in this flow
        assert_eq!(state("rb"), "skipped", "{}", log("rb"));
        assert!(log("rb").contains("template"));
        assert!(run["error"].as_str().unwrap_or("").starts_with("Tests: "), "{}", run["error"]);
        // not kept in the history
        assert!(list_runs(flow["id"].as_str().unwrap(), 10).is_empty());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// A dry run against a throwaway sshd: upload, server commands, nothing written.
    /// `NEXIMUS_SSHD_TEST=1 cargo test dry_run_on_sshd -- --nocapture`
    #[test]
    fn dry_run_on_sshd() {
        let Some(d) = crate::remote::tests::TestSshd::start("publish-dry-sshd", 15) else { return };
        let _data = DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("NEXIMUS_DATA", d.tmp.join("state.json"));
        let srv = d.trusted();
        let site = d.tmp.join("site");
        crate::os::fs::create_dir_all(&site).unwrap();
        crate::os::fs::write(site.join("index.html"), "<h1>hello</h1>").unwrap();
        let www = d.tmp.join("www");
        let flow = flow::normalize_flow(
            &json!({"name": "Dry", "nodes": [
                {"id": "t", "type": "trigger.manual", "name": "Go"},
                {"id": "u", "type": "deploy.upload", "name": "Upload", "config": {"folder": site.to_string_lossy(), "server": srv["id"], "target": www.to_string_lossy(), "strategy": "releases"}},
                {"id": "c", "type": "ssh.command", "name": "Restart", "y": 10, "config": {"server": srv["id"], "cwd": "{{release.path}}", "script": "ls\nnx-no-such-program-42 reload"}},
                {"id": "s", "type": "deploy.switch", "name": "Switch", "y": 20, "config": {"server": srv["id"]}}
            ], "edges": [{"from": "t", "port": "success", "to": "u"}, {"from": "u", "port": "success", "to": "c"}, {"from": "u", "port": "success", "to": "s"}]}),
            None,
        );
        let live = spawn_run(&flow, &json!({"type": "manual"}), &flow["nodes"][0].clone(), RunEnv { servers: vec![srv.clone()], default_shell: "sh".into(), dry: true });
        let t0 = Instant::now();
        while !live.done.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(120) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let run = live.snapshot();
        for id in ["u", "c", "s"] {
            println!("---- {id}: {}\n{}", run["nodes"][id]["state"], run["nodes"][id]["log"].as_str().unwrap_or(""));
        }
        assert_eq!(run["nodes"]["u"]["state"], "success");
        assert!(run["nodes"]["u"]["log"].as_str().unwrap().contains("can be made"));
        assert_eq!(run["nodes"]["c"]["state"], "failed");
        assert!(run["nodes"]["c"]["log"].as_str().unwrap().contains("nx-no-such-program-42"));
        assert_eq!(run["nodes"]["s"]["state"], "skipped");
        assert!(!www.nx_exists(), "a dry run must not write on the server");
        drop(d);
    }
}
