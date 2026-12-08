//! The Port-forwards tab (`kubectl port-forward` to pods and services, on 127.0.0.1, stopped when Neximus quits) and
//! the Metrics tab (`kubectl top` of nodes and pods, as bars).
use super::browser;
use super::cli;
use super::menu::{self, T_PF};
use super::model::{self, FwdTarget, Res, Row};
use super::state::{self, st, w};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::services::linux::widgets as lw;
use std::cell::RefCell;
use crate::os::process::Child;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct Fwd {
    id: String,
    target: String,
    ns: String,
    local: u16,
    remote: u16,
    child: Option<Child>,
    /// what kubectl printed (the last lines)
    log: Arc<Mutex<Vec<String>>>,
    ended: Option<String>,
    started: Instant,
}

impl Fwd {
    fn ready(&self) -> bool {
        self.log.lock().unwrap().iter().any(|l| model::forwarding_port(l).is_some())
    }
}

thread_local! {
    static FWD: RefCell<Vec<Fwd>> = const { RefCell::new(Vec::new()) };
    static TARGETS: RefCell<Vec<FwdTarget>> = const { RefCell::new(Vec::new()) };
    static SIG: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn build() {
    rt::on_arg("k8s.pf", |a, _| match a {
        "start" => start_from_form(),
        "targets" => load_targets(true),
        _ => {}
    });
    rt::on_arg("k8s.pf-stop", |id, _| stop(id));
    rt::on_arg("k8s.pf-open", |id, _| {
        if let Some(p) = FWD.with(|f| f.borrow().iter().find(|x| x.id == id).map(|x| x.local)) {
            if let Err(e) = crate::desktop::open_external(&format!("http://localhost:{p}")) {
                crate::views::toast_error(&e);
            }
        }
    });
    rt::on_arg("k8s.pf-copy", |id, _| {
        if let Some(p) = FWD.with(|f| f.borrow().iter().find(|x| x.id == id).map(|x| x.local)) {
            ui::clipboard_set(&format!("localhost:{p}"));
            crate::views::toast(&format!("Copied localhost:{p}"));
        }
    });
    rt::on("k8s.m:refresh", load_metrics);
    // for scripted checks (NEXIMUS_ACTIONS)
    rt::on_arg("k8s.pf-local", |p, _| ui::set_input_text(w("pf-local"), p));
    lw::on_combo(w("pf-target"), |i| {
        if let Some(p) = TARGETS.with(|t| t.borrow().get(i.max(0) as usize).and_then(|x| x.ports.first().copied())) {
            ui::set_input_text(w("pf-remote"), &p.to_string());
            ui::set_input_text(w("pf-local"), "");
        }
    });
    render();
}

/// The services and running pods of the namespace, for the form.
pub fn load_targets(force: bool) {
    if !force && TARGETS.with(|t| !t.borrow().is_empty()) {
        return;
    }
    let ns = st(|s| s.ns.clone());
    state::run_kubectl(cli::forward_targets(&ns), move |r| {
        let list = r.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string()));
        match list {
            Ok(v) => {
                let t = model::forward_targets(&v);
                let labels: Vec<String> = t.iter().map(|x| x.label(ns.is_empty())).collect();
                state::combo_set(w("pf-target"), &labels, 0);
                if let Some(p) = t.first().and_then(|x| x.ports.first()) {
                    ui::set_input_text(w("pf-remote"), &p.to_string());
                }
                TARGETS.with(|x| *x.borrow_mut() = t);
            }
            Err(e) => crate::views::toast_error(&e),
        }
    });
}

fn parse_port(s: &str) -> Option<u16> {
    s.trim().parse::<u16>().ok().filter(|p| *p > 0)
}

fn start_from_form() {
    let i = state::combo_get(w("pf-target"));
    let Some(t) = TARGETS.with(|t| t.borrow().get(i.max(0) as usize).cloned()) else {
        crate::views::toast_error("Pick a service or a pod first (the list loads with this tab; ↻ loads it again).");
        return;
    };
    let Some(remote) = parse_port(&ui::input_text(w("pf-remote"))) else {
        crate::views::toast_error("Type the port in the cluster (1-65535).");
        return;
    };
    let local_text = ui::input_text(w("pf-local"));
    let local = if local_text.trim().is_empty() {
        model::default_local_port(remote)
    } else {
        match parse_port(&local_text) {
            Some(p) => p,
            None => {
                crate::views::toast_error("The local port must be 1-65535.");
                return;
            }
        }
    };
    start(&format!("{}/{}", t.kind, t.name), &t.namespace, local, remote);
}

/// Asks for the ports of a forward to the selected pod or service, then starts it.
pub fn ask(res: &Res, row: &Row) {
    let kind = if res.is("services") { "service" } else { "pod" };
    let ports = model::ports_of(&row.raw);
    let remote = ports.first().copied();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}">
  <VBox Spacing="10">
    <Label Text="Port-forward to {kind} {}" TextSize="16" Wrap="true"/>
    <Label Class="dim" Wrap="true" Text="{}"/>
    <Label Class="dim" Text="Port in the cluster"/>
    <TextInput Name="k8s.pfd-remote" Text="{}"/>
    <Label Class="dim" Text="Local port (on 127.0.0.1)"/>
    <TextInput Name="k8s.pfd-local" Text="{}"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="k8s.pfd-cancel" Text="Cancel"/><Button Name="k8s.pfd-ok" Text="Start" Style="Primary"/></HBox>
  </VBox>
</Border>"#,
        lw::fit_width(420.0),
        esc(&row.name),
        esc(&if ports.is_empty() { "It declares no port: type the one its program listens on.".to_string() } else { format!("Its ports: {}", ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")) }),
        remote.map(|p| p.to_string()).unwrap_or_default(),
        remote.map(|p| model::default_local_port(p).to_string()).unwrap_or_default(),
    );
    let got: Rc<RefCell<Option<(String, String)>>> = Rc::new(RefCell::new(None));
    let g = got.clone();
    lw::run(&xml, move |c| {
        lw::on_click(find(c, "k8s.pfd-cancel"), move || lw::close(c, 0));
        lw::on_click(find(c, "k8s.pfd-ok"), move || {
            *g.borrow_mut() = Some((ui::input_text(find(c, "k8s.pfd-remote")), ui::input_text(find(c, "k8s.pfd-local"))));
            lw::close(c, 1);
        });
    });
    let Some((r, l)) = got.borrow().clone() else { return };
    let (Some(remote), Some(local)) = (parse_port(&r), parse_port(&l)) else {
        crate::views::toast_error("Ports are numbers from 1 to 65535.");
        return;
    };
    start(&format!("{kind}/{}", row.name), &row.namespace, local, remote);
}

/// Whether a local port is free on 127.0.0.1.
fn port_free(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
}

pub fn start(target: &str, ns: &str, local: u16, remote: u16) {
    if FWD.with(|f| f.borrow().iter().any(|x| x.local == local && x.ended.is_none())) || !port_free(local) {
        crate::views::toast_error(&format!("Local port {local} is already in use: pick another one."));
        return;
    }
    if local < 1024 {
        crate::views::toast_error("Ports below 1024 need root: pick a local port of 1024 or more.");
        return;
    }
    let Some(k) = state::kubectl() else { return };
    // spawned on the UI thread: its parent-death signal ends it with Neximus
    let mut child = match k.spawn(&cli::port_forward(target, ns, local, remote)) {
        Ok(c) => c,
        Err(e) => {
            crate::views::toast_error(&e);
            return;
        }
    };
    let log = Arc::new(Mutex::new(Vec::new()));
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
        let l = log.clone();
        std::thread::spawn(move || {
            cli::read_lines(stream, |line| {
                if line.trim().is_empty() || line.starts_with("Handling connection") {
                    return;
                }
                let mut l = l.lock().unwrap();
                l.push(line.to_string());
                if l.len() > 30 {
                    l.remove(0);
                }
            })
        });
    }
    FWD.with(|f| f.borrow_mut().push(Fwd { id: crate::agents::uuid(), target: target.to_string(), ns: ns.to_string(), local, remote, child: Some(child), log, ended: None, started: Instant::now() }));
    crate::views::toast(&format!("Forwarding localhost:{local} → {target}:{remote}"));
    menu::select_tab(T_PF);
    render();
}

fn stop(id: &str) {
    let child = FWD.with(|f| {
        let mut f = f.borrow_mut();
        let i = f.iter().position(|x| x.id == id)?;
        let mut x = f.remove(i);
        x.child.take()
    });
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    render();
}

/// Ends every forward (Neximus quits).
pub fn stop_all() {
    let children: Vec<Child> = FWD.with(|f| f.borrow_mut().iter_mut().filter_map(|x| x.child.take()).collect());
    for mut c in children {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Every second: forwards whose kubectl ended (pod gone, connection lost) say so.
pub fn tick() {
    let changed = FWD.with(|f| {
        let mut changed = false;
        for x in f.borrow_mut().iter_mut() {
            if let Some(c) = x.child.as_mut() {
                if let Ok(Some(status)) = c.try_wait() {
                    let last = x.log.lock().unwrap().iter().rev().find(|l| l.to_lowercase().contains("error")).cloned();
                    x.ended = Some(match last {
                        Some(l) => cli::friendly_error(&l),
                        None => format!("kubectl port-forward ended ({status})"),
                    });
                    x.child = None;
                    changed = true;
                }
            }
        }
        changed
    });
    let sig = FWD.with(|f| f.borrow().iter().map(|x| format!("{}{}{}", x.id, x.ready(), x.ended.is_some())).collect::<String>());
    if changed || SIG.with(|s| *s.borrow() != sig) {
        SIG.with(|s| *s.borrow_mut() = sig);
        render();
    }
}

fn render() {
    let list = w("pf-list");
    if list == raven::R_INVALID_ID {
        return;
    }
    ui::clear(list);
    let items: Vec<String> = FWD.with(|f| {
        f.borrow()
            .iter()
            .map(|x| {
                let (dot, state) = match (&x.ended, x.ready()) {
                    (Some(e), _) => ("bad", e.clone()),
                    (None, true) => ("good", format!("running for {}", model::human(x.started.elapsed().as_secs() as i64))),
                    (None, false) => ("muted", "starting…".to_string()),
                };
                let ns = if x.ns.is_empty() { String::new() } else { format!(" in {}", x.ns) };
                format!(
                    r#"<Border Class="card" Padding="10,8"><WrapBox Spacing="8">
  <Label Class="{dot}" Text="●" Slot.VAlign="Center"/>
  <Label Class="mono" Text="localhost:{}" TextSize="14" Slot.VAlign="Center"/>
  <Label Text="→ {}:{}{}" Slot.VAlign="Center"/>
  <Label Class="{}" Text="{}" Wrap="true" MaxWidth="520" Slot.VAlign="Center"/>
  <Button Text="&#xf08e; Open" Tooltip="http://localhost:{} in the browser" OnClicked="k8s.pf-open:{}"/>
  <Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy localhost:PORT" OnClicked="k8s.pf-copy:{}"/>
  <Button Text="{}" OnClicked="k8s.pf-stop:{}"/>
</WrapBox></Border>"#,
                    x.local,
                    esc(&x.target),
                    x.remote,
                    esc(&ns),
                    if x.ended.is_some() { "bad" } else { "muted" },
                    esc(&state),
                    x.local,
                    x.id,
                    x.id,
                    if x.ended.is_some() { "Remove" } else { "\u{f04d} Stop" },
                    x.id
                )
            })
            .collect()
    });
    ui::visible(w("pf-empty"), items.is_empty());
    let ids: Vec<(String, u16, bool)> = FWD.with(|f| f.borrow().iter().map(|x| (x.id.clone(), x.local, x.ended.is_some())).collect());
    for (i, (id, local, ended)) in items.into_iter().zip(ids) {
        let card = ui::add_xml(list, &i);
        crate::remote::lively::card(
            card,
            crate::remote::lively::CardHooks::new().menu(move |x, y| {
                let items: Vec<(&str, String)> = vec![
                    ("Open in the browser", if ended { String::new() } else { format!("k8s.pf-open:{id}") }),
                    ("Copy localhost:PORT", format!("k8s.pf-copy:{id}")),
                    ("Copy the URL", format!("k8s.copy:http://localhost:{local}")),
                    ("-", String::new()),
                    (if ended { "Remove" } else { "Stop" }, format!("k8s.pf-stop:{id}")),
                ];
                ui::context_menu(crate::app::window(), x, y, &items);
            }),
        );
    }
}

// ---------- metrics ----------

/// `kubectl top` of the nodes and of the pods of the namespace, as bars (and in the tables of the Cluster tab).
pub fn load_metrics() {
    let Some(k) = state::kubectl() else { return };
    let ns = st(|s| s.ns.clone());
    ui::set_text(w("m-status"), "loading…");
    st(|s| s.metrics_at = Some(Instant::now()));
    state::job(move || browser::fetch_metrics(&k, &ns, true, true), |f| {
        st(|s| {
            s.metrics.pods = f.pods;
            s.metrics.nodes = f.nodes;
            s.metrics.error = f.error;
            s.metrics_at = Some(Instant::now());
        });
        render_metrics();
        browser::render();
    });
}

/// A labelled bar; `class` is a theme class, or "warn" (no theme class: the status colour of the legacy pages).
fn bar_xml(label: &str, label_width: u32, frac: f64, value: &str, class: &str) -> String {
    let look = if class == "warn" { format!(r#"Color="{}""#, lw::status_hex("warn")) } else { format!(r#"Class="{class}""#) };
    format!(
        r#"<HBox Spacing="8"><Label Class="dim" Text="{}" Width="{label_width}" Slot.VAlign="Center"/><ProgressBar Value="{:.3}" Slot.Fill="1" Slot.VAlign="Center"/><Label {look} Text="{}" Width="120" Slot.VAlign="Center"/></HBox>"#,
        esc(label),
        frac.clamp(0.0, 1.0),
        esc(value)
    )
}

fn pct_class(p: u32) -> &'static str {
    if p >= 90 {
        "bad"
    } else if p >= 75 {
        "warn"
    } else {
        "good"
    }
}

pub fn render_metrics() {
    let (m, ns, narrow) = st(|s| (s.metrics.clone(), s.ns.clone(), s.narrow));
    let list = w("m-list");
    ui::clear(list);
    let err = w("m-error");
    ui::visible(err, m.error.is_some());
    ui::set_text(err, m.error.as_deref().unwrap_or(""));
    ui::set_text(w("m-status"), &if m.error.is_some() { String::new() } else { format!("{} nodes · {} pods", m.nodes.len(), m.pods.len()) });
    if !m.nodes.is_empty() {
        let mut nodes: Vec<(&String, &model::NodeUse)> = m.nodes.iter().collect();
        nodes.sort_by(|a, b| a.0.cmp(b.0));
        let mut xml = String::from(r#"<Border Class="card" Padding="12"><VBox Spacing="8"><Label Text="Nodes" TextSize="15"/>"#);
        for (name, u) in nodes {
            xml += &format!(r#"<Label Text="{}" Class="mono"/>"#, esc(name));
            xml += &bar_xml("CPU", 70, u.cpu_pct as f64 / 100.0, &format!("{} · {}%", model::fmt_cpu(u.cpu_m), u.cpu_pct), pct_class(u.cpu_pct));
            xml += &bar_xml("Memory", 70, u.mem_pct as f64 / 100.0, &format!("{} · {}%", model::fmt_bytes(u.mem), u.mem_pct), pct_class(u.mem_pct));
        }
        xml += "</VBox></Border>";
        ui::add_xml(list, &xml);
    }
    if !m.pods.is_empty() {
        let max_cpu = m.pods.values().map(|v| v.0).max().unwrap_or(1).max(1);
        let max_mem = m.pods.values().map(|v| v.1).max().unwrap_or(1).max(1);
        for (title, by_cpu) in [("Pods by CPU", true), ("Pods by memory", false)] {
            let mut pods: Vec<(&(String, String), &(u64, u64))> = m.pods.iter().collect();
            pods.sort_by_key(|p| std::cmp::Reverse(if by_cpu { p.1 .0 } else { p.1 .1 }));
            let mut xml = format!(r#"<Border Class="card" Padding="12"><VBox Spacing="6"><Label Text="{title}{}" TextSize="15"/><Label Class="muted" Text="The 15 busiest; bars are relative to the busiest pod."/>"#, if ns.is_empty() { String::new() } else { format!(" in {ns}") });
            for ((pns, name), (cpu, mem)) in pods.into_iter().take(15) {
                let label = if ns.is_empty() { format!("{pns}/{name}") } else { name.clone() };
                // a phone has no room for the name beside the bar
                let (name, width) = if narrow {
                    xml += &format!(r#"<Label Text="{}" Class="mono"/>"#, esc(&label));
                    (if by_cpu { "CPU".to_string() } else { "Memory".to_string() }, 70)
                } else {
                    (label, 300)
                };
                xml += &if by_cpu { bar_xml(&name, width, *cpu as f64 / max_cpu as f64, &model::fmt_cpu(*cpu), "dim") } else { bar_xml(&name, width, *mem as f64 / max_mem as f64, &model::fmt_bytes(*mem), "dim") };
            }
            xml += "</VBox></Border>";
            ui::add_xml(list, &xml);
        }
    }
    if m.error.is_none() && m.nodes.is_empty() && m.pods.is_empty() {
        ui::add_xml(list, r#"<Label Class="dim" Text="No metrics yet." />"#);
    }
}
