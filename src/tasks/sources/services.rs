//! Neximus's own background services (the web server and its phone notifications, the Vault agent, the terminal
//! daemon and the sessions it holds, sync, the guard, Files sessions, Docker / Podman event watchers), and the
//! helper processes the app started itself (Cloudflare tunnels, SSH port forwards, socat, kubectl port-forward…).
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{Kind, OpenTarget, Source, State, Task};
use super::server_name;
use std::cell::RefCell;

pub struct Services;

/// The web version runs (`neximus --serve`): (address, since).
fn serving() -> Option<String> {
    if !std::env::args().any(|a| a == "--serve") {
        return None;
    }
    let after = |flag: &str| std::env::args().skip_while(|a| a != flag).nth(1);
    let port = after("--port").or_else(|| std::env::var("NEXIMUS_PORT").ok()).unwrap_or_else(|| "4777".into());
    let bind = after("--bind").or_else(|| std::env::var("NEXIMUS_BIND").ok()).unwrap_or_else(|| "127.0.0.1".into());
    Some(format!("http://{bind}:{port}"))
}

/// When this process started (ms since 1970), from /proc.
fn process_started_ms() -> Option<i64> {
    let stat = crate::os::fs::read_to_string("/proc/self/stat").ok()?;
    let rest: Vec<&str> = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().collect();
    let start_ticks: f64 = rest.get(19)?.parse().ok()?;
    let tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let boot = crate::os::fs::read_to_string("/proc/stat").ok()?.lines().find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse::<i64>().ok()))?;
    Some(boot * 1000 + (start_ticks / tck.max(1.0) * 1000.0) as i64)
}

/// What is costly to look at (files, a socket) is read again every 10 s.
#[derive(Default, Clone)]
struct Slow {
    at: i64,
    sync: Option<(String, bool, String, String)>,
    guard: bool,
}

thread_local! {
    static SLOW: RefCell<Slow> = RefCell::new(Slow::default());
}

fn slow() -> Slow {
    let now = super::super::now_ms();
    if let Some(s) = SLOW.with(|s| (now - s.borrow().at < 10_000).then(|| s.borrow().clone())) {
        return s;
    }
    let cfg = crate::sync::config::Config::load();
    let sync = cfg.configured().then(|| {
        let st = crate::sync::config::State::load();
        (cfg.target_label(), st.last_ok || st.last_at.is_empty(), st.last_at.clone(), st.last_text.clone())
    });
    let guard = crate::guard::ipc::shared().is_some() || crate::guard::ipc::engine_running();
    let s = Slow { at: now, sync, guard };
    SLOW.with(|x| *x.borrow_mut() = s.clone());
    s
}

fn service(local: &str, label: &str, title: &str) -> Task {
    let mut t = Task::new(Kind::Service, "svc", local, label, title);
    t.state = State::Running;
    t
}

impl Source for Services {
    fn key(&self) -> &'static str {
        "svc"
    }
    fn list(&self, out: &mut Vec<Task>) {
        let me = std::process::id();
        let since = process_started_ms();
        if let Some(addr) = serving() {
            let mut t = service("web", "Web server", "Neximus web version");
            t.target = addr;
            t.subtitle = "The pages and the API of this server (neximus --serve)".into();
            t.started_ms = since;
            t.pids = vec![me];
            out.push(t);
            let mut n = service("notify", "Notify hub", "Phone notifications");
            let phones = crate::server::notify::listeners();
            n.subtitle = format!("{phones} phone{} listening on /ws/notify", if phones == 1 { "" } else { "s" });
            n.started_ms = since;
            out.push(n);
        }
        if let Some(addr) = crate::server::desktop::running() {
            let mut t = service("phone", "Phone server", "Server for paired phones");
            t.target = format!("http://{addr}");
            let phones = crate::server::notify::listeners();
            t.subtitle = format!("Settings > Phone: {phones} phone{} listening for notifications", if phones == 1 { "" } else { "s" });
            match crate::server::desktop_tunnel::state() {
                crate::server::desktop_tunnel::State::Ready(u) => t.status = format!("Cloudflare Tunnel: {u}"),
                crate::server::desktop_tunnel::State::Failed(e) => t.status = format!("Cloudflare Tunnel: {e}"),
                crate::server::desktop_tunnel::State::Starting => t.status = "Cloudflare Tunnel: starting…".into(),
                crate::server::desktop_tunnel::State::Off => {}
            }
            t.started_ms = since;
            t.pids = vec![me];
            t.open = OpenTarget::new("settings", "", "settings", "Settings");
            out.push(t);
        }
        if crate::vault::access::socket_path().nx_exists() {
            let mut t = service("vault", "Vault agent", "Vault requests of agents (nx-vault)");
            let waiting = crate::vault::access::pending().len();
            t.subtitle = crate::vault::access::socket_path().to_string_lossy().into_owned();
            t.status = if waiting > 0 { format!("{waiting} request{} waiting for you", if waiting == 1 { "" } else { "s" }) } else { String::new() };
            t.started_ms = since;
            t.open = OpenTarget::new("vault", "", "vault", "Vault");
            out.push(t);
        }
        if crate::term::remote::available() {
            let sessions = crate::term::remote::sessions();
            let live = sessions.iter().filter(|(_, s)| s.is_live()).count();
            let mut t = service("ptyd", "Terminal daemon", "Terminal daemon");
            t.subtitle = format!("Keeps agents and shells running while the app is closed · {live} session{}", if live == 1 { "" } else { "s" });
            t.target = crate::term::daemon::socket_path().to_string_lossy().into_owned();
            out.push(t);
            for (id, s) in sessions {
                // the agents have their own section
                if id.starts_with("agent:") || !s.is_live() {
                    continue;
                }
                let mut t = service(&format!("term.{id}"), "Terminal session", &short_cmd(&s.command));
                t.subtitle = id.clone();
                t.started_ms = Some(s.started_at);
                t.pids = s.pid().into_iter().collect();
                t.can_cancel = true;
                t.has_log = true;
                out.push(t);
            }
        }
        let sl = slow();
        if let Some((target, ok, last_at, last_text)) = sl.sync {
            let mut t = service("sync", "Sync", "Sync between machines");
            t.target = target;
            t.state = if ok { State::Running } else { State::Failed };
            t.status = if last_at.is_empty() { "Not run yet".into() } else { format!("Last run {}: {}", super::super::parse_iso(&last_at).map(|ms| super::super::ago(ms, super::super::now_ms())).unwrap_or(last_at.clone()), if last_text.is_empty() { if ok { "ok" } else { "failed" } } else { &last_text }) };
            if !ok {
                t.error = Some(last_text);
            }
            t.open = OpenTarget::new("settings", "tasks.focus:sync", "", "Settings › Sync");
            out.push(t);
        }
        if sl.guard {
            let mut t = service("guard", "Guard", "Resource guard");
            t.subtitle = "Keeps the machine, its terminals and Neximus alive while agents run heavy builds".into();
            t.open = OpenTarget::new("monitor", "tasks.focus:guard", "guard", "Monitor › Guard");
            out.push(t);
        }
        // Files sessions (SFTP / FTP connections of the Files menu)
        for (id, server) in crate::remote::sessions::list() {
            let name = server["name"].as_str().unwrap_or("").to_string();
            let mut t = service(&format!("files.{id}"), "Files session", &if name.is_empty() { server_name(&id) } else { name });
            t.target = format!("{}@{}", server["username"].as_str().unwrap_or(""), server["host"].as_str().unwrap_or(""));
            t.subtitle = crate::remote::server::protocol(&server).to_uppercase();
            t.can_cancel = true;
            t.stop_label = "Disconnect";
            t.open = OpenTarget::new("files", &format!("tasks.focus:files-{id}|"), "files", "Files");
            out.push(t);
        }
        // Docker / Podman event watchers: the desktop menus' connected hosts, the web's
        for key in ["docker", "podman"] {
            let label = if key == "podman" { "Podman" } else { "Docker" };
            let mut hosts: Vec<(String, String)> = crate::views::docker::containers::menu::with(key, |m| m.hosts.values().filter(|h| h.alive.load(std::sync::atomic::Ordering::Relaxed)).map(|h| (h.id.clone(), h.via.clone())).collect()).unwrap_or_default();
            if serving().is_some() {
                if let Some(map) = crate::server::api_system::container_state(key)["hosts"].as_object() {
                    for (id, h) in map {
                        if h["connected"].as_bool() == Some(true) && !hosts.iter().any(|x| &x.0 == id) {
                            hosts.push((id.clone(), h["via"].as_str().unwrap_or("").to_string()));
                        }
                    }
                }
            }
            for (id, via) in hosts {
                let mut t = service(&format!("{key}ev.{id}"), &format!("{label} events"), &format!("{label} event watcher"));
                t.target = server_name(&id);
                t.subtitle = via;
                t.open = OpenTarget::new(key, "", key, label);
                out.push(t);
            }
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        if let Some(id) = local.strip_prefix("term.") {
            let s = crate::term::remote::sessions().into_iter().find(|(k, _)| k == id).map(|(_, s)| s).ok_or("This session is gone.")?;
            s.stop();
            return Ok(());
        }
        if let Some(id) = local.strip_prefix("files.") {
            crate::remote::transfers::cancel_server(id);
            crate::remote::sessions::disconnect(id);
            return Ok(());
        }
        Err("Stop this service where it is set up.".into())
    }
    fn log(&self, local: &str) -> Option<String> {
        let id = local.strip_prefix("term.")?;
        crate::term::remote::sessions().into_iter().find(|(k, _)| k == id).map(|(_, s)| s.text(300))
    }
}

fn short_cmd(cmd: &str) -> String {
    let c: String = cmd.chars().take(80).collect();
    if c.is_empty() {
        "shell".into()
    } else {
        c
    }
}

// ---------- the helper processes this app started ----------

/// The direct children of this process (from /proc/self/task/*/children).
pub fn children_of_me() -> Vec<u32> {
    // (the Android app: the server's helpers, its children listed there in one call)
    if crate::os::remote() {
        return crate::os::calls::call("procs.children", serde_json::json!({})).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    let mut out = Vec::new();
    if let Ok(rd) = crate::os::fs::read_dir("/proc/self/task") {
        for t in rd.flatten() {
            if let Ok(text) = crate::os::fs::read_to_string(t.path().join("children")) {
                out.extend(text.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn comm_of(pid: u32) -> String {
    crate::os::fs::read_to_string(format!("/proc/{pid}/comm")).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn cmdline_of(pid: u32) -> Vec<String> {
    crate::os::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default().split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect()
}

/// What a helper is, from its command line: (label, title), or None for what is not a helper worth listing.
pub fn classify(comm: &str, argv: &[String]) -> Option<(String, String)> {
    let base = argv.first().map(|a| a.rsplit('/').next().unwrap_or(a).to_string()).unwrap_or_else(|| comm.to_string());
    let has = |f: &str| argv.iter().any(|a| a == f || a.starts_with(f));
    let after = |f: &str| argv.iter().position(|a| a == f).and_then(|i| argv.get(i + 1)).cloned();
    match base.as_str() {
        b if b.starts_with("cloudflared") => {
            let what = if has("access") { "Cloudflare Access" } else { "Cloudflare tunnel" };
            let host = after("--hostname").or_else(|| after("--url")).or_else(|| argv.iter().skip(1).find(|a| !a.starts_with('-') && *a != "tunnel" && *a != "run" && *a != "access" && *a != "tcp" && *a != "rdp").cloned()).unwrap_or_else(|| "quick tunnel".into());
            Some((what.into(), host))
        }
        "ssh" => {
            let fwd = ["-L", "-R", "-D"].iter().find_map(|f| argv.iter().position(|a| a.starts_with(f)).map(|i| (*f, if argv[i].len() > 2 { argv[i][2..].to_string() } else { argv.get(i + 1).cloned().unwrap_or_default() })));
            let dest = argv.iter().skip(1).rev().find(|a| !a.starts_with('-')).cloned().unwrap_or_default();
            match fwd {
                Some((f, spec)) => Some(("SSH port forward".into(), format!("{} {spec} via {dest}", match f { "-L" => "local", "-R" => "remote", _ => "SOCKS" }))),
                None => Some(("SSH connection".into(), dest)),
            }
        }
        "kubectl" if has("port-forward") => Some(("Kubernetes port-forward".into(), argv.iter().skip_while(|a| *a != "port-forward").skip(1).cloned().collect::<Vec<_>>().join(" "))),
        "socat" => Some(("Socket forward".into(), argv[1..].join(" "))),
        "rsync" => Some(("rsync".into(), argv[1..].join(" "))),
        "qemu-system-x86_64" | "qemu-system-aarch64" | "emulator" | "qemu-system-x86_64-headless" => Some(("Virtual machine".into(), after("-name").or_else(|| after("-avd")).unwrap_or_else(|| base.clone()))),
        "sh" | "bash" | "zsh" | "fish" | "dash" => None,
        "neximus" | "notify-send" | "zenity" | "kdialog" | "xdg-open" | "gsettings" => None,
        _ if comm.is_empty() => None,
        _ => Some(("Helper process".into(), argv.join(" ").chars().take(120).collect())),
    }
}

pub struct Helpers;

thread_local! {
    static HELPERS: RefCell<(i64, Vec<Task>)> = const { RefCell::new((0, Vec::new())) };
}

impl Source for Helpers {
    fn key(&self) -> &'static str {
        "proc"
    }
    fn list(&self, out: &mut Vec<Task>) {
        let now = super::super::now_ms();
        let cached = HELPERS.with(|h| (now - h.borrow().0 < 1500).then(|| h.borrow().1.clone()));
        let list = match cached {
            Some(l) => l,
            None => {
                // what other sections already show (an agent's CLI, an install's terminal) is not a helper
                let claimed: std::collections::HashSet<u32> = crate::app::with(|a| a.manager.sessions.values().filter_map(|s| s.pid()).collect());
                let mut l = Vec::new();
                for pid in children_of_me() {
                    if claimed.contains(&pid) {
                        continue;
                    }
                    // what runs a moment only (a version probe, a git call) is not a background helper
                    let started = started_of(pid);
                    if started.is_some_and(|s| now - s < 5000) {
                        continue;
                    }
                    let comm = comm_of(pid);
                    let argv = cmdline_of(pid);
                    let Some((label, title)) = classify(&comm, &argv) else { continue };
                    let mut t = Task::new(Kind::Service, "proc", &format!("{pid}.{comm}"), &label, &title);
                    t.state = State::Running;
                    t.subtitle = argv.join(" ").chars().take(240).collect();
                    t.target = format!("pid {pid}");
                    t.pids = vec![pid];
                    t.can_cancel = true;
                    t.started_ms = started;
                    t.open = match label.as_str() {
                        "Cloudflare tunnel" | "Cloudflare Access" => OpenTarget::new("access", "", "access", "Remote Access"),
                        "Kubernetes port-forward" => OpenTarget::new("k8s", "", "k8s", "Kubernetes"),
                        "Virtual machine" => OpenTarget::new("vms", "", "vms", "Virtual machines"),
                        _ => None,
                    };
                    l.push(t);
                }
                HELPERS.with(|h| *h.borrow_mut() = (now, l.clone()));
                l
            }
        };
        out.extend(list);
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let (pid, comm) = local.split_once('.').ok_or("This process is gone.")?;
        let pid: u32 = pid.parse().map_err(|_| "This process is gone.")?;
        // still our child, still the same program (a pid is reused once it ended)
        if !children_of_me().contains(&pid) || comm_of(pid) != comm {
            return Err("This process has ended already.".into());
        }
        unsafe { crate::os::kill(pid as i32, libc::SIGTERM) };
        HELPERS.with(|h| h.borrow_mut().0 = 0);
        Ok(())
    }
}

/// When a process started (ms since 1970).
pub fn started_of(pid: u32) -> Option<i64> {
    let stat = crate::os::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest: Vec<&str> = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().collect();
    let start_ticks: f64 = rest.get(19)?.parse().ok()?;
    let tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let boot = boot_ms()?;
    Some(boot + (start_ticks / tck.max(1.0) * 1000.0) as i64)
}

fn boot_ms() -> Option<i64> {
    static B: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
    *B.get_or_init(|| crate::os::fs::read_to_string("/proc/stat").ok()?.lines().find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse::<i64>().ok())).map(|s| s * 1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn helpers_are_named() {
        assert_eq!(classify("cloudflared", &argv("/usr/bin/cloudflared access tcp --hostname db.example.com --url localhost:5432")).unwrap(), ("Cloudflare Access".into(), "db.example.com".into()));
        assert_eq!(classify("cloudflared", &argv("cloudflared tunnel --url http://127.0.0.1:8080")).unwrap().0, "Cloudflare tunnel");
        assert_eq!(classify("ssh", &argv("ssh -N -L 5433:127.0.0.1:5432 deploy@web1")).unwrap(), ("SSH port forward".into(), "local 5433:127.0.0.1:5432 via deploy@web1".into()));
        assert_eq!(classify("ssh", &argv("ssh -o BatchMode=yes web1")).unwrap().0, "SSH connection");
        assert_eq!(classify("kubectl", &argv("kubectl -n web port-forward svc/api 8080:80")).unwrap().1, "svc/api 8080:80");
        assert!(classify("bash", &argv("bash -l")).is_none());
        assert!(classify("sleep", &argv("sleep 100")).is_some());
    }

    #[test]
    fn own_start_time() {
        let a = process_started_ms().unwrap();
        let b = started_of(std::process::id()).unwrap();
        assert!((a - b).abs() < 1000 && a <= super::super::super::now_ms());
    }
}
