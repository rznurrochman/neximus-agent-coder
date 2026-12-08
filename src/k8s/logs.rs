//! The Logs tab: `kubectl logs` of a pod's container (follow, previous, timestamps, tail), its lines kept here
//! (the last 20 000) and shown in a read-only editor, filtered by the search.
use super::cli::{self, LogOpts};
use super::menu::{self, T_LOGS};
use super::model::{self, Row};
use super::state::{self, w};
use crate::rt;
use crate::ui;
use std::cell::RefCell;
use crate::os::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const MAX_LINES: usize = 20_000;

#[derive(Default)]
struct Buf {
    lines: std::collections::VecDeque<String>,
    /// how many lines came in total (the editor is redrawn when it changes)
    seq: u64,
    ended: Option<String>,
}

#[derive(Default)]
struct Logs {
    pod: String,
    ns: String,
    containers: Vec<String>,
    child: Option<Child>,
    buf: Arc<Mutex<Buf>>,
    running: Arc<AtomicBool>,
    shown: u64,
    query: String,
    gen: Arc<AtomicU64>,
}

thread_local! {
    static L: RefCell<Logs> = RefCell::new(Logs::default());
}

fn l<R>(f: impl FnOnce(&mut Logs) -> R) -> R {
    L.with(|x| f(&mut x.borrow_mut()))
}

pub fn build() {
    rt::on_arg("k8s.l", |a, _| match a {
        "start" => start(),
        "stop" => {
            stop();
            ui::set_text(w("l-status"), "stopped");
        }
        "copy" => {
            ui::clipboard_set(&ui::editor_text(w("l-text")));
            crate::views::toast("Copied the lines shown");
        }
        "clear" => {
            l(|x| {
                let mut b = x.buf.lock().unwrap();
                b.lines.clear();
                b.seq += 1;
            });
        }
        _ => {}
    });
    ui::on_text_changed(w("l-search"), |q| {
        l(|x| {
            x.query = q.to_lowercase();
            x.shown = u64::MAX;
        });
    });
    ui::on_text_committed(w("l-tail"), |_| start());
    render_head();
}

/// Opens the logs of a pod (from the Cluster tab) and starts them.
pub fn open(pod: &Row) {
    let info = model::pod_info(&pod.raw);
    l(|x| {
        x.pod = pod.name.clone();
        x.ns = pod.namespace.clone();
        x.containers = info.containers.clone();
    });
    state::combo_set(w("l-container"), &info.containers, 0);
    // a pod that restarted: its previous logs are often what is wanted, but the current ones come first
    crate::views::services::linux::widgets::set_checked(w("l-previous"), false);
    menu::select_tab(T_LOGS);
    start();
}

fn render_head() {
    let (pod, ns) = l(|x| (x.pod.clone(), x.ns.clone()));
    ui::set_text(w("l-title"), &if pod.is_empty() { "No pod chosen: Logs on a pod in the Cluster tab".to_string() } else { format!("{ns}/{pod}") });
}

fn opts() -> LogOpts {
    let containers = l(|x| x.containers.clone());
    let i = state::combo_get(w("l-container"));
    let tail = ui::input_text(w("l-tail")).trim().parse::<u32>().ok();
    LogOpts {
        container: containers.get(i.max(0) as usize).cloned().unwrap_or_default(),
        follow: state::checked(w("l-follow")),
        previous: state::checked(w("l-previous")),
        timestamps: state::checked(w("l-ts")),
        tail,
    }
}

pub fn start() {
    let (pod, ns) = l(|x| (x.pod.clone(), x.ns.clone()));
    render_head();
    if pod.is_empty() {
        crate::views::toast_error("Pick a pod first: Logs on a pod in the Cluster tab.");
        return;
    }
    let Some(k) = state::kubectl() else { return };
    stop();
    let o = opts();
    let args = cli::logs(&pod, &ns, &o);
    // spawned on the UI thread: its parent-death signal ends it with Neximus
    let mut child = match k.spawn(&args) {
        Ok(c) => c,
        Err(e) => {
            crate::views::toast_error(&e);
            return;
        }
    };
    let buf = Arc::new(Mutex::new(Buf::default()));
    let running = Arc::new(AtomicBool::new(true));
    let gen = l(|x| {
        x.gen.fetch_add(1, Ordering::Relaxed);
        x.gen.clone()
    });
    let my = gen.load(Ordering::Relaxed);
    if let Some(out) = child.stdout.take() {
        let b = buf.clone();
        let r = running.clone();
        let err = child.stderr.take();
        let g = gen.clone();
        std::thread::spawn(move || {
            cli::read_lines(out, |line| {
                let mut b = b.lock().unwrap();
                b.lines.push_back(line.to_string());
                if b.lines.len() > MAX_LINES {
                    b.lines.pop_front();
                }
                b.seq += 1;
            });
            let mut msg = String::new();
            if let Some(mut e) = err {
                use std::io::Read;
                let _ = e.read_to_string(&mut msg);
            }
            if g.load(Ordering::Relaxed) == my {
                let mut b = b.lock().unwrap();
                b.ended = Some(if msg.trim().is_empty() { "ended".into() } else { cli::friendly_error(&msg) });
                b.seq += 1;
                r.store(false, Ordering::Relaxed);
            }
        });
    }
    l(|x| {
        x.child = Some(child);
        x.buf = buf;
        x.running = running;
        x.shown = u64::MAX;
    });
    let what = format!("{}{}", if o.previous { "previous logs" } else if o.follow { "following" } else { "loaded" }, if o.container.is_empty() { String::new() } else { format!(" · {}", o.container) });
    ui::set_text(w("l-status"), &what);
}

/// Ends the log stream (when there is one).
pub fn stop() {
    let child = L.try_with(|x| x.try_borrow_mut().ok().and_then(|mut x| {
        x.running.store(false, Ordering::Relaxed);
        x.child.take()
    }));
    if let Ok(Some(mut c)) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Every 0.3 s: new lines go to the editor (filtered), and the end of the stream shows.
pub fn tick() {
    let (seq, shown) = l(|x| (x.buf.lock().unwrap().seq, x.shown));
    if seq == shown {
        return;
    }
    let (text, n, total, ended, query) = l(|x| {
        x.shown = seq;
        let b = x.buf.lock().unwrap();
        let q = x.query.clone();
        let lines: Vec<&str> = b.lines.iter().map(|s| s.as_str()).filter(|s| q.is_empty() || s.to_lowercase().contains(&q)).collect();
        (lines.join("\n"), lines.len(), b.lines.len(), b.ended.clone(), q)
    });
    let follow = state::checked(w("l-follow"));
    state::set_editor(w("l-text"), &text, follow);
    let mut status = if query.is_empty() { format!("{total} lines") } else { format!("{n} of {total} lines match") };
    if let Some(e) = ended {
        // reap the process
        l(|x| {
            if let Some(mut c) = x.child.take() {
                let _ = c.wait();
            }
        });
        status = if e == "ended" { format!("{status} · ended") } else { format!("{status} · {e}") };
    } else if l(|x| x.running.load(Ordering::Relaxed)) && follow {
        status = format!("{status} · following");
    }
    ui::set_text(w("l-status"), &status);
}
