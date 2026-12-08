//! Long jobs: image pulls, file transfers, VM image downloads, AVD installs, Dependencies runs (desktop and web),
//! SQL backups / restores, Proxy and Let's Encrypt jobs, Publish flow runs.
use super::super::{Kind, OpenTarget, Source, State, Task};
use super::{seen, server_name};
use crate::term::session::State as TermState;
use crate::term::Session;
use std::sync::Arc;

// ---------- Docker / Podman image pulls (containers/engine.rs `pulls`) ----------

pub struct Pulls;

const ENGINES: [&str; 2] = ["docker", "podman"];

fn engine_label(key: &str) -> &'static str {
    if key == "podman" {
        "Podman"
    } else {
        "Docker"
    }
}

impl Source for Pulls {
    fn key(&self) -> &'static str {
        "pull"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::docker::containers::engine;
        for key in ENGINES {
            let list: Vec<engine::Pull> = engine::pulls(engine::engine(key)).lock().unwrap_or_else(|e| e.into_inner()).iter().map(|j| j.data.lock().unwrap_or_else(|e| e.into_inner()).clone()).collect();
            for p in list {
                let local = format!("{key}.{}", p.id);
                let label = format!("{} pull", engine_label(key));
                let mut t = Task::new(Kind::Job, "pull", &local, &label, &p.image);
                t.state = match p.state.as_str() {
                    "running" => State::Running,
                    "done" => State::Done,
                    "cancelled" => State::Cancelled,
                    _ => State::Failed,
                };
                let (start, end) = seen(&t.id, t.state.active());
                t.started_ms = start;
                t.finished_ms = end;
                t.target = server_name(&p.host_id);
                t.status = if p.layer_count > 0 { format!("{} · {} of {} layers", p.status, p.layers_done, p.layer_count) } else { p.status.clone() };
                if p.total > 0 {
                    t.done_bytes = Some(p.current);
                    t.total_bytes = Some(p.total);
                }
                t.error = p.error.clone().filter(|_| t.state == State::Failed);
                t.can_cancel = t.state.active();
                t.has_log = true;
                t.open = OpenTarget::new(key, &format!("tasks.focus:images-{key}"), key, &format!("{} › Images", engine_label(key)));
                out.push(t);
            }
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        use crate::views::docker::containers::engine;
        let (key, id) = local.split_once('.').ok_or("This pull is gone.")?;
        let list = engine::pulls(engine::engine(key)).lock().unwrap_or_else(|e| e.into_inner());
        let job = list.iter().find(|j| j.data.lock().unwrap_or_else(|e| e.into_inner()).id == id).ok_or("This pull is gone.")?;
        job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        use crate::views::docker::containers::engine;
        let (key, id) = local.split_once('.')?;
        let list = engine::pulls(engine::engine(key)).lock().unwrap_or_else(|e| e.into_inner());
        let p = list.iter().map(|j| j.data.lock().unwrap_or_else(|e| e.into_inner()).clone()).find(|p| p.id == id)?;
        let mut text = format!("{} pull of {} on {}\nStatus: {}\n", engine_label(key), p.image, server_name(&p.host_id), p.status);
        if p.total > 0 {
            text.push_str(&format!("{} of {} ({} of {} layers)\n", super::super::fmt_bytes(p.current), super::super::fmt_bytes(p.total), p.layers_done, p.layer_count));
        }
        let mut layers: Vec<(&String, &(u64, u64, bool))> = p.layers.iter().collect();
        layers.sort_by(|a, b| a.0.cmp(b.0));
        for (id, (c, t, done)) in layers {
            text.push_str(&format!("  {id}: {}{}\n", if *done { "complete".to_string() } else if *t > 0 { format!("{} of {}", super::super::fmt_bytes(*c), super::super::fmt_bytes(*t)) } else { "waiting".into() }, ""));
        }
        if let Some(e) = &p.error {
            text.push_str(&format!("Error: {e}\n"));
        }
        Some(text)
    }
    fn clear_finished(&self) {
        use crate::views::docker::containers::engine;
        for key in ENGINES {
            engine::pulls(engine::engine(key)).lock().unwrap_or_else(|e| e.into_inner()).retain(|j| j.data.lock().unwrap_or_else(|e| e.into_inner()).state == "running");
        }
    }
}

// ---------- file transfers of the Files menu (remote/transfers.rs) ----------

pub struct Transfers;

impl Source for Transfers {
    fn key(&self) -> &'static str {
        "transfer"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::remote::transfers::{self, Direction, JobState};
        for j in transfers::list() {
            let up = j.direction == Direction::Upload;
            let mut t = Task::new(Kind::Job, "transfer", &j.id, if up { "Upload" } else { "Download" }, &format!("{}{}", j.name, if j.dir { "/" } else { "" }));
            t.state = match j.state {
                JobState::Queued => State::Queued,
                JobState::Running => State::Running,
                JobState::Done => State::Done,
                JobState::Error => State::Failed,
                JobState::Cancelled => State::Cancelled,
            };
            t.target = j.server_name.clone();
            t.subtitle = if up { format!("{} → {}", j.local, j.remote) } else { format!("{} → {}", j.remote, j.local) };
            let mut status = Vec::new();
            if !j.method.is_empty() {
                status.push(j.method.clone());
            }
            if j.dir && j.files > 0 {
                status.push(format!("{} of {} files", j.files_done, j.files));
            }
            if j.state == JobState::Queued {
                status.push("waiting for a free slot".into());
            }
            t.status = status.join(" · ");
            t.done_bytes = Some(j.bytes);
            t.total_bytes = j.total;
            if j.state == JobState::Running && j.speed > 0.0 {
                t.rate = Some(j.speed);
            }
            t.started_ms = j.started_at.or(Some(j.created_at));
            t.finished_ms = j.ended_at;
            t.error = j.error.clone();
            t.can_cancel = j.state.active();
            t.can_retry = matches!(j.state, JobState::Error | JobState::Cancelled);
            t.has_log = true;
            let dir = if up { j.remote.rsplit_once('/').map(|(d, _)| if d.is_empty() { "/" } else { d }).unwrap_or("/").to_string() } else { String::new() };
            t.open = OpenTarget::new("files", &format!("tasks.focus:files-{}|{dir}", j.server_id), "files", &format!("Files › {}", j.server_name));
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        crate::remote::transfers::cancel(local);
        Ok(())
    }
    fn retry(&self, local: &str) -> Result<(), String> {
        crate::remote::transfers::retry(local)
    }
    fn log(&self, local: &str) -> Option<String> {
        let j = crate::remote::transfers::list().into_iter().find(|j| j.id == local)?;
        let mut text = format!("{} {} ({})\nFrom: {}\nTo:   {}\n", if j.direction == crate::remote::transfers::Direction::Upload { "Upload to" } else { "Download from" }, j.server_name, if j.method.is_empty() { "not started" } else { &j.method }, if j.direction == crate::remote::transfers::Direction::Upload { &j.local } else { &j.remote }, if j.direction == crate::remote::transfers::Direction::Upload { &j.remote } else { &j.local });
        text.push_str(&format!("Moved: {}{}\n", super::super::fmt_bytes(j.bytes), j.total.map(|t| format!(" of {}", super::super::fmt_bytes(t))).unwrap_or_default()));
        if j.dir {
            text.push_str(&format!("Files: {} of {}\n", j.files_done, j.files));
        }
        if let Some(e) = &j.error {
            text.push_str(&format!("Error: {e}\n"));
        }
        Some(text)
    }
    fn clear_finished(&self) {
        crate::remote::transfers::clear_finished();
    }
}

// ---------- VM image downloads (vms/templates.rs) ----------

pub struct VmDownloads;

impl Source for VmDownloads {
    fn key(&self) -> &'static str {
        "vmimage"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::vms::vmcore::templates;
        for (started, d) in templates::downloads() {
            let s = d.snapshot();
            let mut t = Task::new(Kind::Job, "vmimage", &format!("{started}.{}", d.key), "VM image download", &d.name);
            t.state = if s.cancelled {
                State::Cancelled
            } else if s.error.is_some() {
                State::Failed
            } else if s.finished {
                State::Done
            } else {
                State::Running
            };
            t.target = server_name(&d.host_id());
            t.subtitle = s.dest.clone();
            t.status = if s.total == 0 && s.done == 0 { "Starting…".into() } else { String::new() };
            t.done_bytes = Some(s.done);
            t.total_bytes = (s.total > 0).then_some(s.total);
            t.rate = (s.bps > 0.0 && t.state.active()).then_some(s.bps);
            t.started_ms = Some(started);
            t.finished_ms = seen(&t.id, t.state.active()).1;
            t.error = s.error.clone();
            t.can_cancel = t.state.active();
            t.has_log = true;
            t.open = OpenTarget::new("vms", "", "vms", "Virtual machines");
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let d = find_download(local).ok_or("This download is gone.")?;
        d.cancel();
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        let d = find_download(local)?;
        let s = d.snapshot();
        Some(format!("{}\nFrom: {}\nTo:   {}\n{} of {}\n{}", d.name, s.url, s.dest, super::super::fmt_bytes(s.done), if s.total > 0 { super::super::fmt_bytes(s.total) } else { "?".into() }, s.error.map(|e| format!("Error: {e}\n")).unwrap_or_default()))
    }
}

fn find_download(local: &str) -> Option<Arc<crate::views::vms::vmcore::templates::Download>> {
    let (started, key) = local.split_once('.')?;
    crate::views::vms::vmcore::templates::downloads().into_iter().find(|(at, d)| at.to_string() == started && d.key == key).map(|(_, d)| d)
}

// ---------- AVD system images and APK installs (vms/avd/jobs.rs) ----------

pub struct Avd;

impl Source for Avd {
    fn key(&self) -> &'static str {
        "avd"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::vms::vmcore::avd::jobs;
        for j in jobs::list() {
            let label = match j.kind.as_str() {
                k if k.starts_with("image-install") => "System image install",
                k if k.starts_with("image-uninstall") => "System image removal",
                k if k.starts_with("apk") => "APK install",
                _ => "Android job",
            };
            let mut t = Task::new(Kind::Job, "avd", &j.id, label, &j.title);
            t.state = match (j.done, j.ok, j.cancelled) {
                (false, _, _) => State::Running,
                (true, _, true) => State::Cancelled,
                (true, true, _) => State::Done,
                _ => State::Failed,
            };
            t.target = "This machine".into();
            t.subtitle = j.target.clone();
            t.status = j.text.clone();
            t.progress = j.percent.map(|p| p as f32 / 100.0);
            t.started_ms = Some(j.started as i64 * 1000);
            t.finished_ms = j.finished.map(|f| f as i64 * 1000);
            t.error = j.error.clone().filter(|_| !j.cancelled);
            t.can_cancel = !j.done;
            t.has_log = true;
            t.open = OpenTarget::new("vms", "tasks.focus:avd", "vms", "Virtual machines › Android (AVD)");
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        if crate::views::vms::vmcore::avd::jobs::cancel(local) {
            Ok(())
        } else {
            Err("This job is not running any more.".into())
        }
    }
    fn log(&self, local: &str) -> Option<String> {
        let j = crate::views::vms::vmcore::avd::jobs::get(local)?;
        Some(format!("{}\n{}\n{}{}", j.title, j.target, j.text, j.error.map(|e| format!("\nError: {e}")).unwrap_or_default()))
    }
    fn clear_finished(&self) {
        use crate::views::vms::vmcore::avd::jobs;
        for j in jobs::list().into_iter().filter(|j| j.done) {
            jobs::close(&j.id);
        }
    }
}

// ---------- Dependencies runs: Help › Dependencies (desktop) and the Dependencies page (web) ----------

fn session_state(s: &Session) -> State {
    match s.state() {
        TermState::Running | TermState::Stopping => State::Running,
        TermState::Stopped => State::Cancelled,
        TermState::Exited => match *s.exit_code.lock() {
            Some(0) => State::Done,
            _ => State::Failed,
        },
    }
}

fn deps_task(source: &str, local: &str, title: &str, steps: &str, s: &Session, open: Option<OpenTarget>) -> Task {
    let mut t = Task::new(Kind::Job, source, local, "Dependencies install", title);
    t.state = session_state(s);
    t.target = "This machine".into();
    t.subtitle = steps.to_string();
    t.status = s.text(1).lines().last().unwrap_or("").trim().chars().take(160).collect();
    t.started_ms = Some(s.started_at);
    t.finished_ms = seen(&t.id, t.state.active()).1;
    if t.state == State::Failed {
        t.error = Some(match *s.exit_code.lock() {
            Some(c) => format!("The install ended with exit code {c}."),
            None => "The install ended with an error.".into(),
        });
    }
    if let Some(pid) = s.pid() {
        t.pids = vec![pid];
    }
    t.can_cancel = t.state.active();
    t.has_log = true;
    t.open = open;
    t
}

pub struct DepsDesktop;

impl Source for DepsDesktop {
    fn key(&self) -> &'static str {
        "deps"
    }
    fn list(&self, out: &mut Vec<Task>) {
        for (id, title, keys, s) in crate::views::help::dep_runs() {
            out.push(deps_task("deps", &id, if title.is_empty() { "Install" } else { &title }, &keys.join(", "), &s, OpenTarget::new("help", "tasks.focus:deps", "deps", "Help › Dependencies")));
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let s = crate::views::help::dep_runs().into_iter().find(|r| r.0 == local).map(|r| r.3).ok_or("This install is gone.")?;
        s.stop();
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        crate::views::help::dep_runs().into_iter().find(|r| r.0 == local).map(|r| r.3.text(400))
    }
}

pub struct DepsWeb;

impl Source for DepsWeb {
    fn key(&self) -> &'static str {
        "depsweb"
    }
    fn list(&self, out: &mut Vec<Task>) {
        if let Some((id, steps, s)) = crate::server::api_system::deps_run() {
            let title = format!("{} item{}", steps.len(), if steps.len() == 1 { "" } else { "s" });
            out.push(deps_task("depsweb", &id, &title, &steps.join(", "), &s, OpenTarget::new("help", "tasks.focus:deps", "deps", "Dependencies")));
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        match crate::server::api_system::deps_run() {
            Some((id, _, s)) if id == local => {
                s.stop();
                Ok(())
            }
            _ => Err("This install is gone.".into()),
        }
    }
    fn log(&self, local: &str) -> Option<String> {
        crate::server::api_system::deps_run().filter(|r| r.0 == local).map(|r| r.2.text(400))
    }
}

// ---------- SQL backups and restores (sql/dump.rs) ----------

pub struct SqlDump;

impl Source for SqlDump {
    fn key(&self) -> &'static str {
        "sqldump"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::sql::sqlcore::dump;
        for j in dump::list() {
            let label = if j.action == "restore" { "SQL restore" } else { "SQL backup" };
            let title = if j.db.is_empty() { j.file.rsplit('/').next().unwrap_or(&j.file).to_string() } else { j.db.clone() };
            let mut t = Task::new(Kind::Job, "sqldump", &j.id, label, &title);
            t.state = match j.state.as_str() {
                "running" => State::Running,
                "done" => State::Done,
                "cancelled" => State::Cancelled,
                _ => State::Failed,
            };
            t.target = j.conn_name.clone();
            t.subtitle = if j.file.is_empty() { j.outputs.first().cloned().unwrap_or_default() } else { j.file.clone() };
            t.status = j.log.trim_end().lines().last().unwrap_or("").chars().take(160).collect();
            t.progress = j.progress;
            t.started_ms = Some(j.started_at);
            t.finished_ms = j.ended_at;
            t.error = j.error.clone();
            t.can_cancel = t.state.active();
            t.has_log = true;
            t.open = OpenTarget::new("sql", "", "sql", "SQL");
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        crate::views::sql::sqlcore::dump::cancel(local);
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        crate::views::sql::sqlcore::dump::job(local).map(|j| j.log)
    }
    fn clear_finished(&self) {
        crate::views::sql::sqlcore::dump::clear();
    }
}

// ---------- Proxy, Sites and Let's Encrypt jobs (netops/proxy.rs) ----------

pub struct Proxy;

impl Source for Proxy {
    fn key(&self) -> &'static str {
        "proxy"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::firewall::netops::proxy;
        let mut list = proxy::jobs_list();
        list.sort_by_key(|j| j.started_at);
        for j in list {
            let cert = j.title.to_lowercase().contains("certificate") || j.command.contains("certbot") || j.command.contains("acme");
            let mut t = Task::new(Kind::Job, "proxy", &j.id, if cert { "Let's Encrypt" } else { "Proxy job" }, &j.title);
            t.state = match j.state.as_str() {
                "running" => State::Running,
                "done" => State::Done,
                _ => State::Failed,
            };
            t.target = server_name(&j.host);
            t.subtitle = j.command.chars().take(200).collect();
            t.status = j.output.trim_end().lines().last().unwrap_or("").chars().take(160).collect();
            t.started_ms = Some(j.started_at);
            t.finished_ms = j.ended_at;
            t.error = (!j.error.is_empty()).then(|| j.error.clone());
            t.has_log = true;
            t.open = OpenTarget::new("proxy", "", "proxy", "Proxy");
            out.push(t);
        }
    }
    fn log(&self, local: &str) -> Option<String> {
        let j = crate::views::firewall::netops::proxy::job(local)?;
        Some(format!("$ {}\n{}{}", j.command, j.output, if j.error.is_empty() { String::new() } else { format!("\nError: {}", j.error) }))
    }
}

// ---------- Publish flow runs (publish/manager.rs, on the UI thread) ----------

pub struct FlowRuns;

fn flow_state(s: &str) -> State {
    match s {
        "running" => State::Running,
        "success" | "done" => State::Done,
        "cancelled" => State::Cancelled,
        _ => State::Failed,
    }
}

/// The flows (read again every 5 s: they come from the store).
pub fn flows_cached() -> Vec<serde_json::Value> {
    use std::cell::RefCell;
    thread_local! {
        static F: RefCell<(i64, Vec<serde_json::Value>)> = const { RefCell::new((0, Vec::new())) };
    }
    let now = super::super::now_ms();
    F.with(|f| {
        let mut f = f.borrow_mut();
        if now - f.0 > 5000 {
            f.1 = crate::views::publish::kit::manager::flows();
            f.0 = now;
        }
        f.1.clone()
    })
}

fn run_task(run: &serde_json::Value) -> Task {
    let flow_id = run["flowId"].as_str().unwrap_or("");
    let mut t = Task::new(Kind::Job, "flow", &format!("{flow_id}.{}", run["id"].as_str().unwrap_or("")), "Publish flow", run["flowName"].as_str().unwrap_or("Flow"));
    t.state = flow_state(run["state"].as_str().unwrap_or(""));
    t.target = format!("{} trigger", run["trigger"]["type"].as_str().unwrap_or("manual"));
    let nodes = run["nodes"].as_object();
    let total = nodes.map(|n| n.len()).unwrap_or(0);
    let done = nodes.map(|n| n.values().filter(|v| matches!(v["state"].as_str(), Some("success") | Some("done") | Some("skipped"))).count()).unwrap_or(0);
    let running: Vec<String> = run["snapshot"]["nodes"].as_array().map(|a| a.iter().filter(|n| run["nodes"][n["id"].as_str().unwrap_or("")]["state"] == "running").map(|n| n["name"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
    t.status = if running.is_empty() { String::new() } else { format!("Running: {}", running.join(", ")) };
    if t.state.active() && total > 0 {
        t.progress = Some(done as f32 / total as f32);
    }
    t.started_ms = run["startedAt"].as_i64();
    t.finished_ms = run["endedAt"].as_i64();
    t.error = run["error"].as_str().map(String::from);
    t.can_cancel = t.state.active();
    t.has_log = true;
    t.open = OpenTarget::new("publish", &format!("publish.open:{flow_id}"), "publish", "Publish");
    t
}

impl Source for FlowRuns {
    fn key(&self) -> &'static str {
        "flow"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::publish::kit::manager;
        let cut = super::super::now_ms() - super::super::history::KEEP_MS;
        for f in flows_cached() {
            let fid = f["id"].as_str().unwrap_or("");
            if let Some(live) = manager::live_of(fid) {
                out.push(run_task(&live.snapshot()));
            } else if let Some(last) = manager::last_run(fid).filter(|r| r["endedAt"].as_i64().unwrap_or(0) > cut) {
                // the run that just ended, with its end state (it goes to the history from here)
                out.push(run_task(&last));
            }
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let (fid, _) = local.split_once('.').ok_or("This run is gone.")?;
        crate::views::publish::kit::manager::cancel(fid);
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        let (fid, rid) = local.split_once('.')?;
        let run = crate::views::publish::kit::manager::get_run(fid, rid)?;
        let mut text = String::new();
        for n in run["snapshot"]["nodes"].as_array().cloned().unwrap_or_default() {
            let st = &run["nodes"][n["id"].as_str().unwrap_or("")];
            let log = st["log"].as_str().unwrap_or("");
            if log.is_empty() && st["error"].is_null() {
                continue;
            }
            text.push_str(&format!("── {} ({})\n{}", n["name"].as_str().unwrap_or(""), st["state"].as_str().unwrap_or(""), log));
            if !log.ends_with('\n') && !log.is_empty() {
                text.push('\n');
            }
            if let Some(e) = st["error"].as_str() {
                text.push_str(&format!("Error: {e}\n"));
            }
        }
        Some(text)
    }
}
