//! The Background tasks menu (ui/tasks.xml), the indicator of the top bar and its popover. The list is
//! crate::tasks (one adapter per registry); this file draws it, refreshes it every second while it shows (the rows
//! are rebuilt when what they are changes, else their numbers are updated in place), and runs the actions: Log,
//! Open the menu it came from, Retry, Cancel / Stop (confirmed), Stop one process of an agent.
//!
//! Bulk selection (the shared src/views/bulk.rs, list "tasks.items"): a checkbox on every row that can be stopped or
//! retried, the bar in `tasks.bulkbar`, "Retry" and "Cancel / Stop" for the selection (`register_bulk`).
use crate::app;
use crate::rt;
use crate::tasks::{self, Kind, State, Task};
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::collections::HashSet;

/// (key, title, what an empty section says)
const SECTIONS: [(&str, &str, &str); 5] = [
    ("job", "Long jobs", "No long job runs now. Image pulls, file transfers, downloads, installs, backups and flow runs show here while they run."),
    ("service", "Services", "No background service of Neximus runs now."),
    ("agent", "AI agents", "No agent runs now."),
    ("scheduled", "Scheduled", "Nothing of Neximus runs on a schedule (Publish flows with a Schedule trigger, SQL tasks and Build cleaner presets with a timer). The system's crontab is in Cron Jobs."),
    ("history", "History (24 h)", "Nothing finished in the last 24 hours."),
];

#[derive(Default)]
struct St {
    root: Rid,
    query: String,
    /// 0 everything, 1.. one section
    show: usize,
    collapsed: HashSet<&'static str>,
    sig: String,
    /// row number -> task id (the names of the rows' widgets)
    rows: Vec<String>,
    /// when the user last looked at the failures (the indicator is red for newer ones)
    seen_ms: i64,
    popup: Rid,
    popup_sig: String,
    spin: usize,
    totals_sig: String,
    bound: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn root() -> Rid {
    let r = st(|s| s.root);
    if r != R_INVALID_ID && unsafe { Rwidget_is_valid(r) } != 0 {
        r
    } else {
        R_INVALID_ID
    }
}

fn w(name: &str) -> Rid {
    let r = root();
    if r == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(r, name)
}

fn visible_now() -> bool {
    root() != R_INVALID_ID && app::with(|a| a.view == "tasks")
}

/// The top-bar indicator, the actions and the timers (once, from views::init).
pub fn init() {
    if st(|s| std::mem::replace(&mut s.bound, true)) {
        return;
    }
    let serve = std::env::args().any(|a| a == "--serve");
    rt::on("tasks.popover", toggle_popover);
    rt::on("tasks.pop.open", || {
        close_popover();
        crate::show_view("tasks");
    });
    rt::on("tasks.refresh", || render(true));
    rt::on("tasks.clear", clear_finished);
    rt::on("tasks.show", || {
        let i = unsafe { Rcombo_box_get_selected(w("tasks.show")) }.max(0) as usize;
        st(|s| s.show = i);
        render(true);
    });
    rt::on_arg("tasks.section", |key, _| {
        let k = SECTIONS.iter().map(|s| s.0).find(|k| *k == key);
        if let Some(k) = k {
            st(|s| {
                if !s.collapsed.remove(k) {
                    s.collapsed.insert(k);
                }
            });
            render(true);
        }
    });
    rt::on_arg("tasks.log", |id, _| show_log(id));
    rt::on_arg("tasks.open", |id, _| {
        close_popover();
        open_item(id)
    });
    rt::on_arg("tasks.retry", |id, _| retry(id));
    rt::on_arg("tasks.cancel", |id, _| cancel(id));
    rt::on_arg("tasks.kill", |arg, _| kill_child(arg));
    rt::on_arg("tasks.focus", |what, _| focus(what));
    rt::on("tasks.log.close", || super::close_dialog(0));
    register_bulk();
    // the indicator follows every 2 s; the history and the notifications too (on the app's thread)
    rt::every(2.0, move || {
        tasks::tick(!serve);
        update_indicator();
        true
    });
    // the menu and the popover, every second while they show; the spinner of the indicator
    rt::every(1.0, || {
        if visible_now() {
            render(false);
        }
        if popover_open() {
            render_popover(false);
        }
        true
    });
    rt::every(0.25, || {
        spin_indicator();
        true
    });
    super::responsive::on_width(|_| {
        if visible_now() {
            render(true);
        }
    });
    update_indicator();
}

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        let r = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("tasks.xml").to_string_lossy()).as_ptr()) };
        unsafe { Rwidget_add_child(host, r) };
        st(|s| {
            s.root = r;
            s.sig.clear();
            s.totals_sig.clear();
        });
        ui::on_text_changed(w("tasks.q"), |q| {
            st(|s| s.query = q.trim().to_lowercase());
            render(true);
        });
        let cb = w("tasks.notify");
        unsafe { Rcheckbox_set_checked(cb, tasks::notify_enabled() as i32) };
        ui::on_check(cb, |on| {
            tasks::set_notify(on);
            super::toast(if on { "Background tasks: a notification when a long job ends." } else { "Background tasks: no notifications." });
        });
        // Ctrl+A, Esc and Delete of the bulk selection while the list has the focus
        super::bulk::keys(BULK, w("tasks.scroll"));
    }
    st(|s| s.seen_ms = tasks::now_ms());
    render(true);
    update_indicator();
}

/// The "+" button of the top bar has nothing to add here.
pub fn action() {}

// ---------- words ----------

fn icon(t: &Task) -> &'static str {
    match t.source.as_str() {
        "pull" => "\u{f308}",
        "transfer" if t.source_label == "Upload" => "\u{f093}",
        "transfer" => "\u{f019}",
        "vmimage" => "\u{f108}",
        "avd" => "\u{f17b}",
        "deps" | "depsweb" => "\u{f1b2}",
        "sqldump" | "sqltask" => "\u{f1c0}",
        "sqlsync" => "\u{f021}",
        "proxy" => "\u{f0ec}",
        "flow" | "flowsched" => "\u{f135}",
        "cleaner" => "\u{f00e2}",
        "agent" => "\u{f06a9}",
        "proc" => "\u{f085}",
        "svc" => match t.id.as_str() {
            "svc:web" => "\u{f0ac}",
            "svc:notify" => "\u{f0f3}",
            "svc:vault" => "\u{f023}",
            "svc:ptyd" => "\u{f120}",
            "svc:sync" => "\u{f021}",
            "svc:guard" => "\u{f132}",
            id if id.starts_with("svc:files.") => "\u{f07b}",
            id if id.starts_with("svc:term.") => "\u{f120}",
            _ => "\u{f233}",
        },
        _ => "\u{f0ae}",
    }
}

fn state_class(s: State) -> &'static str {
    match s {
        State::Running => "run",
        State::Done => "good",
        State::Failed => "bad",
        State::Queued => "warn",
        State::Cancelled | State::Stopped => "muted",
    }
}

/// The state as the section says it: a scheduled item waits, a service that ended is stopped.
fn state_text(t: &Task) -> String {
    match (t.kind, t.state) {
        (Kind::Scheduled, State::Queued) => "Waiting".into(),
        (Kind::Scheduled, State::Stopped) => "Off".into(),
        (Kind::Agent, _) => t.status.clone(),
        _ => t.state.label().into(),
    }
}

/// The second line: what it does, how fast, how long still, since when; for the scheduled: when it runs next.
fn line2(t: &Task, now: i64) -> String {
    let mut parts: Vec<String> = Vec::new();
    if t.kind == Kind::Scheduled {
        if let Some(n) = t.next_run_ms {
            parts.push(format!("Next run {} ({})", tasks::until(n, now), tasks::clock(n, now)));
        }
        if !t.schedule.is_empty() {
            parts.push(format!("schedule {}", t.schedule));
        }
        if !t.status.is_empty() {
            parts.push(t.status.clone());
        }
        return parts.join(" · ");
    }
    if !t.status.is_empty() && t.kind != Kind::Agent {
        parts.push(t.status.clone());
    }
    if t.state.active() {
        if let (Some(d), Some(total)) = (t.done_bytes, t.total_bytes) {
            if t.rate_unit == "B" {
                parts.push(format!("{} of {}", tasks::fmt_bytes(d), tasks::fmt_bytes(total)));
            }
        } else if let Some(d) = t.done_bytes.filter(|d| *d > 0) {
            parts.push(tasks::fmt_bytes(d));
        }
        if let Some(r) = t.rate.filter(|r| *r > 0.0) {
            parts.push(tasks::fmt_rate(r, t.rate_unit));
        }
        if let Some(e) = t.eta_secs {
            parts.push(format!("{} left", tasks::fmt_duration(e)));
        }
    }
    match (t.kind, t.started_ms, t.finished_ms) {
        (_, Some(s), Some(f)) if !t.state.active() => parts.push(format!("ended {} · took {}", tasks::ago(f, now), tasks::fmt_duration((f - s) / 1000))),
        (_, None, Some(f)) if !t.state.active() => parts.push(format!("ended {}", tasks::ago(f, now))),
        (Kind::Job, Some(s), _) => parts.push(format!("started {} ({})", tasks::clock(s, now), tasks::fmt_duration((now - s) / 1000))),
        (_, Some(s), _) => parts.push(format!("since {} ({})", tasks::clock(s, now), tasks::fmt_duration((now - s) / 1000))),
        _ => {}
    }
    parts.join(" · ")
}

/// "CPU 12% · RAM 340 MB" (with the children for an agent), "" before the first sample.
fn resources(t: &Task) -> String {
    match (t.cpu, t.rss) {
        (Some(c), Some(r)) => {
            let kids = if t.kind == Kind::Agent && !t.children.is_empty() { format!(" · {} processes", t.children.len() + 1) } else { String::new() };
            format!("CPU {c:.0}% · RAM {}{kids}", tasks::fmt_bytes(r))
        }
        _ => String::new(),
    }
}

fn pct(t: &Task) -> String {
    t.progress.map(|p| format!("{:.0}%", p * 100.0)).unwrap_or_default()
}

fn matches(t: &Task, q: &str) -> bool {
    q.is_empty() || [&t.title, &t.subtitle, &t.target, &t.source_label, &t.status, &t.state.label().to_string(), &t.error.clone().unwrap_or_default()].iter().any(|f| f.to_lowercase().contains(q))
}

// ---------- the menu ----------

/// The items of each section, filtered.
fn sections(tasks: &[Task], history: &[Task], q: &str, show: usize) -> Vec<(&'static str, &'static str, &'static str, Vec<Task>)> {
    let mut out = Vec::new();
    for (i, (key, title, empty)) in SECTIONS.iter().enumerate() {
        if show != 0 && show != i + 1 {
            continue;
        }
        let items: Vec<Task> = match *key {
            "job" => tasks.iter().filter(|t| t.kind == Kind::Job && t.state.active()).cloned().collect(),
            "service" => tasks.iter().filter(|t| t.kind == Kind::Service).cloned().collect(),
            "agent" => tasks.iter().filter(|t| t.kind == Kind::Agent).cloned().collect(),
            "scheduled" => tasks.iter().filter(|t| t.kind == Kind::Scheduled).cloned().collect(),
            _ => history.to_vec(),
        };
        out.push((*key, *title, *empty, items.into_iter().filter(|t| matches(t, q)).collect()));
    }
    out
}

/// The history entries with the actions their source still offers (Retry of a failed transfer, its log).
fn history_rows(live: &[Task]) -> Vec<Task> {
    tasks::history::list()
        .into_iter()
        .map(|mut h| {
            let src = live.iter().find(|t| t.id == h.id && !t.state.active());
            h.can_retry = src.is_some_and(|t| t.can_retry);
            h.has_log = src.is_some_and(|t| t.has_log) || h.error.is_some();
            h.can_cancel = false;
            h
        })
        .collect()
}

/// How the rows are laid out at this width: 0 phone (buttons under the row), 1 icons only, 2 icons and words.
fn layout() -> u8 {
    let wd = super::responsive::width();
    if wd < super::responsive::PHONE {
        0
    } else if wd < 1100.0 {
        1
    } else {
        2
    }
}

fn button(icon: &str, text: &str, tip: &str, action: &str, danger: bool, mode: u8) -> String {
    let label = if mode == 2 { format!("{icon}  {text}") } else { icon.to_string() };
    format!(r#"<Button Text="{}" Style="Flat"{} Tooltip="{}" OnClicked="{}" Slot.VAlign="Center"/>"#, esc(&label), if danger { r#" Class="danger""# } else { "" }, esc(tip), esc(action))
}

fn buttons(t: &Task, mode: u8) -> String {
    let id = &t.id;
    let mut b = String::new();
    if t.has_log {
        b.push_str(&button("\u{f15c}", "Log", "The log / last output", &format!("tasks.log:{id}"), false, mode));
    }
    if let Some(o) = &t.open {
        b.push_str(&button("\u{f08e}", "Open", &format!("Open {}", o.label), &format!("tasks.open:{id}"), false, mode));
    }
    if t.can_retry {
        b.push_str(&button("\u{f01e}", "Retry", "Run it again", &format!("tasks.retry:{id}"), false, mode));
    }
    if t.can_cancel {
        let icon = if t.kind == Kind::Job { "\u{f00d}" } else { "\u{f04d}" };
        b.push_str(&button(icon, t.stop_label, &format!("{} (asks first)", t.stop_label), &format!("tasks.cancel:{id}"), true, mode));
    }
    b
}

/// One row. `k` names its widgets (tasks.k<N>.*), so a refresh can change its numbers without building it again.
fn row_xml(t: &Task, k: usize, mode: u8, now: i64, selectable: bool) -> String {
    let n = format!("tasks.k{k}");
    let cls = state_class(t.state);
    let title_size = if t.kind == Kind::Agent { "15" } else { "14" };
    let mut meta: Vec<String> = Vec::new();
    if !t.source_label.is_empty() {
        meta.push(t.source_label.clone());
    }
    if !t.target.is_empty() {
        meta.push(t.target.clone());
    }
    let sub = if t.subtitle.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(&t.subtitle)) };
    let bar = if t.state.active() && t.kind == Kind::Job {
        match t.progress {
            Some(p) => format!(r#"<HBox Spacing="8"><ProgressBar Name="{n}.bar" Value="{p:.3}" Height="6" Slot.VAlign="Center" Slot.Fill="1"/><Label Name="{n}.pct" Class="mono" Text="{}" Width="44" TextAlign="Right" Slot.VAlign="Center"/></HBox>"#, pct(t)),
            None => r#"<ProgressBar Indeterminate="true" Height="6"/>"#.to_string(),
        }
    } else {
        String::new()
    };
    let err = match &t.error {
        Some(e) if !e.is_empty() => format!(r#"<Label Class="bad" Text="{}" Wrap="true"/>"#, esc(&e.chars().take(400).collect::<String>())),
        _ => String::new(),
    };
    let res = resources(t);
    let res_xml = if t.pids.is_empty() { String::new() } else { format!(r#"<Label Name="{n}.res" Class="mono" Text="{}"/>"#, esc(&res)) };
    let line = line2(t, now);
    let runs = if t.last_runs.is_empty() {
        String::new()
    } else {
        let cells: String = t
            .last_runs
            .iter()
            .map(|r| format!(r#"<Label Class="{}" Text="{} {}" Tooltip="{}"/>"#, if r.ok { "good" } else { "bad" }, if r.ok { "\u{f00c}" } else { "\u{f00d}" }, esc(&tasks::ago(r.at, now)), esc(&r.text)))
            .collect();
        format!(r#"<WrapBox Spacing="10"><Label Class="muted" Text="Last runs"/>{cells}</WrapBox>"#)
    };
    let kids = if t.kind == Kind::Agent && !t.children.is_empty() {
        let mut x = String::from(r#"<VBox Spacing="2" Slot.Padding="22,2,0,0">"#);
        for (j, c) in t.children.iter().take(24).enumerate() {
            let cpu = c.cpu.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "–".into());
            let cmd = if c.cmd.is_empty() { c.name.clone() } else { c.cmd.clone() };
            let stop = format!(r#"<Button Text="&#xf04d;" Style="Flat" Class="danger" Tooltip="Stop this process (asks first)" OnClicked="tasks.kill:{}|{}" Slot.VAlign="Center"/>"#, esc(&t.id), c.pid);
            x.push_str(&format!(
                r#"<HBox Spacing="8"><Label Class="mono" Text="{}" Width="58" Slot.VAlign="Center"/><Label Text="{}" Slot.Fill="1" Slot.VAlign="Center" Tooltip="{}"/><Label Name="{n}.c{j}" Class="mono" Text="{}" Width="{}" TextAlign="Right" Slot.VAlign="Center"/>{stop}</HBox>"#,
                c.pid,
                esc(&cmd.chars().take(if mode == 0 { 34 } else { 90 }).collect::<String>()),
                esc(&cmd),
                esc(&format!("{cpu} · {}", tasks::fmt_bytes(c.rss))),
                if mode == 0 { 110 } else { 130 }
            ));
        }
        if t.children.len() > 24 {
            x.push_str(&format!(r#"<Label Class="muted" Text="… {} more"/>"#, t.children.len() - 24));
        }
        x.push_str("</VBox>");
        x
    } else {
        String::new()
    };
    // the shared row checkbox (src/views/bulk.rs) on what can be stopped or retried
    let lead = if selectable { format!(r#"<VBox Slot.VAlign="Top">{}</VBox>"#, super::bulk::check_xml(BULK, &t.id)) } else { String::new() };
    let head = format!(
        r#"<HBox Spacing="10">{lead}<Label Text="{}" TextSize="16" Class="{cls}" Width="22" TextAlign="Center" Slot.VAlign="Top"/><VBox Spacing="2" Slot.Fill="1"><WrapBox Spacing="8"><Label Text="{}" TextSize="{title_size}" Slot.VAlign="Center"/><Label Name="{n}.state" Class="{cls}" Text="{}" Slot.VAlign="Center"/></WrapBox><Label Class="dim" Text="{}" Wrap="true"/></VBox>{}</HBox>"#,
        icon(t),
        esc(&t.title),
        esc(&state_text(t)),
        esc(&meta.join(" · ")),
        if mode == 0 { String::new() } else { format!(r#"<HBox Spacing="2" Slot.VAlign="Top">{}</HBox>"#, buttons(t, mode)) }
    );
    let below = if mode == 0 {
        let b = buttons(t, 2);
        if b.is_empty() {
            String::new()
        } else {
            format!(r#"<WrapBox Spacing="4">{b}</WrapBox>"#)
        }
    } else {
        String::new()
    };
    format!(
        r#"<Border Name="{n}.card" Class="{}" Padding="12,10"><VBox Spacing="5">{head}{sub}{bar}<Label Name="{n}.line" Class="dim" Text="{}" Wrap="true"/>{res_xml}{err}{runs}{kids}{below}</VBox></Border>"#,
        super::bulk::card_class(BULK, &t.id),
        esc(&line)
    )
}

fn section_head(key: &str, title: &str, count: usize, collapsed: bool) -> String {
    format!(
        r#"<HBox Spacing="8" Slot.Padding="0,6,0,0"><Button Text="{}  {}" Style="Flat" Metric.FontSize="15" Tooltip="Fold / unfold" OnClicked="tasks.section:{key}" Slot.VAlign="Center"/><Border Class="chip" Padding="8,1" Slot.VAlign="Center"><Label Class="mono" Text="{count}"/></Border><Spacer Slot.Fill="1"/></HBox>"#,
        if collapsed { "\u{f054}" } else { "\u{f078}" },
        esc(title)
    )
}

/// What makes the rows what they are (a change rebuilds them; the rest is updated in place).
fn structure(secs: &[(&'static str, &'static str, &'static str, Vec<Task>)], collapsed: &HashSet<&'static str>, mode: u8) -> String {
    let mut s = format!("{mode}|{}|", ui::app_is_dark());
    for (key, _, _, items) in secs {
        s.push_str(&format!("[{key}:{}:{}]", collapsed.contains(key), items.len()));
        if collapsed.contains(key) {
            continue;
        }
        for t in items {
            s.push_str(&format!(
                "{}:{}:{}{}{}{}:{}:{}:{}:{}:{};",
                t.id,
                state_text(t),
                t.can_cancel as u8,
                t.can_retry as u8,
                t.has_log as u8,
                t.open.is_some() as u8,
                t.progress.is_some(),
                t.error.as_deref().unwrap_or(""),
                t.children.iter().map(|c| c.pid.to_string()).collect::<Vec<_>>().join(","),
                t.last_runs.len(),
                t.pids.is_empty() as u8
            ));
            if t.kind == Kind::Scheduled || !t.state.active() {
                // their texts change rarely: part of the structure
                s.push_str(&t.title);
                s.push_str(&t.subtitle);
            }
        }
    }
    s
}

fn chip(text: &str, cls: &str, tip: &str) -> String {
    format!(r#"<Border Class="chip" Padding="10,3" Tooltip="{}"><Label Class="{cls}" Text="{}"/></Border>"#, esc(tip), esc(text))
}

fn render_totals(list: &[Task], history: &[Task]) {
    let t = tasks::totals(list);
    let n = |k: &str| t[k].as_u64().unwrap_or(0);
    let failed = history.iter().filter(|h| h.state == State::Failed).count();
    let mut chips: Vec<String> = Vec::new();
    chips.push(chip(&format!("\u{f110}  {} job{} running", n("jobs"), if n("jobs") == 1 { "" } else { "s" }), if n("jobs") > 0 { "run" } else { "dim" }, "Long jobs queued or running"));
    chips.push(chip(&format!("\u{f233}  {} service{}", n("services"), if n("services") == 1 { "" } else { "s" }), "dim", "Background services and helper processes of Neximus"));
    chips.push(chip(&format!("\u{f06a9}  {} agent{}", n("agents"), if n("agents") == 1 { "" } else { "s" }), if n("agents") > 0 { "good" } else { "dim" }, "AI agents running"));
    chips.push(chip(&format!("\u{f017}  {} scheduled", n("scheduled")), "dim", "Neximus's own schedules"));
    if failed > 0 {
        chips.push(chip(&format!("\u{f00d}  {failed} failed (24 h)"), "bad", "Failed in the last 24 hours (History)"));
    }
    let res = match (t["cpu"].as_f64(), t["rss"].as_u64()) {
        (Some(c), Some(r)) => format!("CPU {c:.0}%  ·  RAM {}  ·  {} processes", tasks::fmt_bytes(r), n("processes")),
        _ => "CPU / RAM: measuring…".into(),
    };
    chips.push(chip(&res, "mono", "CPU (100% = one core) and memory of every process listed here, each counted once"));
    let xml = chips.concat();
    if st(|s| s.totals_sig == xml) {
        return;
    }
    let host = w("tasks.totals");
    ui::clear(host);
    // one chip at a time: the host WrapBox wraps them at the width of the menu
    for c in chips {
        ui::add_xml(host, &c);
    }
    st(|s| s.totals_sig = xml);
}

/// Draws the menu: rebuilds the rows when what they are changed (`force`: always), else updates their numbers.
fn render(force: bool) {
    let body = w("tasks.body");
    if body == R_INVALID_ID {
        return;
    }
    tasks::watch();
    let now = tasks::now_ms();
    let list = tasks::snapshot();
    let history = history_rows(&list);
    let (q, show, collapsed) = st(|s| (s.query.clone(), s.show, s.collapsed.clone()));
    let secs = sections(&list, &history, &q, show);
    let mode = layout();
    render_totals(&list, &history);
    ui::set_text(w("tasks.updated"), &format!("· updated {}", tasks::clock(now, now)));
    // the bulk selection: the rows that can be stopped or retried (what is selected is part of the structure)
    let sel_rows: Vec<&Task> = secs.iter().filter(|s| !collapsed.contains(s.0)).flat_map(|s| s.3.iter()).filter(|t| selectable(t)).collect();
    super::bulk::update(BULK, sel_rows.iter().map(|t| (t.id.clone(), t.title.clone())).collect(), sel_rows.iter().map(|t| t.id.clone()).collect());
    let sig = format!("{}|{:?}", structure(&secs, &collapsed, mode), super::bulk::selected(BULK));
    let same = st(|s| s.sig == sig) && !force;
    if same {
        // the numbers only
        let rows = st(|s| s.rows.clone());
        for (k, id) in rows.iter().enumerate() {
            let Some(t) = secs.iter().flat_map(|s| s.3.iter()).find(|t| &t.id == id) else { continue };
            let n = format!("tasks.k{k}");
            ui::set_text(find(body, &format!("{n}.line")), &line2(t, now));
            let res = find(body, &format!("{n}.res"));
            if res != R_INVALID_ID {
                ui::set_text(res, &resources(t));
            }
            let bar = find(body, &format!("{n}.bar"));
            if bar != R_INVALID_ID {
                unsafe { Rprogress_bar_set_value(bar, t.progress.unwrap_or(0.0)) };
                ui::set_text(find(body, &format!("{n}.pct")), &pct(t));
            }
            if t.kind == Kind::Agent {
                ui::set_text(find(body, &format!("{n}.state")), &state_text(t));
                for (j, c) in t.children.iter().take(24).enumerate() {
                    let cpu = c.cpu.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "–".into());
                    ui::set_text(find(body, &format!("{n}.c{j}")), &format!("{cpu} · {}", tasks::fmt_bytes(c.rss)));
                }
            }
        }
        return;
    }
    // (the scroll position stays where it was)
    let scroll = w("tasks.scroll");
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    unsafe { Rscroll_box_get_offset(scroll, &mut sx, &mut sy) };
    ui::clear(body);
    let mut rows = Vec::new();
    let mut picks = Vec::new();
    let mut xml = String::new();
    for (key, title, empty, items) in &secs {
        let folded = collapsed.contains(key);
        xml.push_str(&section_head(key, title, items.len(), folded));
        if folded {
            continue;
        }
        if items.is_empty() {
            let text = if q.is_empty() { empty.to_string() } else { "Nothing matches the search.".into() };
            xml.push_str(&format!(r#"<Label Class="muted" Text="{}" Wrap="true" Slot.Padding="6,0,6,4"/>"#, esc(&text)));
            continue;
        }
        for t in items {
            if selectable(t) {
                picks.push(rows.len());
            }
            xml.push_str(&row_xml(t, rows.len(), mode, now, selectable(t)));
            rows.push(t.id.clone());
        }
    }
    ui::add_xml(body, &format!(r#"<VBox Spacing="8">{xml}</VBox>"#));
    // a click on a selectable row toggles it while something is selected (Ctrl+click always)
    for k in picks {
        let card = find(body, &format!("tasks.k{k}.card"));
        if card == R_INVALID_ID {
            continue;
        }
        let click = super::bulk::card_click(BULK, &rows[k]);
        crate::remote::lively::on_event(card, move |e| {
            if e.type_ != R_EVENT_MOUSE_DOWN || e.button != R_MOUSE_LEFT || e.clicks >= 2 || on_control(e.target, card) {
                return false;
            }
            click(e)
        });
    }
    super::bulk::draw_bar(BULK, w("tasks.bulkbar"));
    unsafe { Rscroll_box_set_offset_now(scroll, sx, sy) };
    st(|s| {
        s.sig = sig;
        s.rows = rows;
    });
}

// ---------- bulk: Retry and Cancel / Stop for the selection ----------

const BULK: &str = "tasks.items";

fn selectable(t: &Task) -> bool {
    t.can_cancel || t.can_retry
}

/// A button, a checkbox… of the card was pressed (its own action, not a click on the row).
fn on_control(target: Rid, card: Rid) -> bool {
    let mut w = target;
    for _ in 0..24 {
        if w == R_INVALID_ID || w == card {
            return false;
        }
        let t = unsafe { Rwidget_get_type(w) };
        if t == R_WIDGET_BUTTON || t == R_WIDGET_CHECKBOX || t == R_WIDGET_TEXT_INPUT || t == R_WIDGET_COMBO_BOX {
            return true;
        }
        w = unsafe { Rwidget_get_parent(w) };
    }
    false
}

/// Runs `f` on the UI thread (the registries are the menus' state) and waits for its answer: the bulk worker runs on
/// a thread of its own.
fn on_ui(f: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<String, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    rt::post(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(r) => r.map(|_| String::new()),
        Err(_) => Err("The app did not answer in time.".into()),
    }
}

/// The item as its source lists it now (a history entry: its source's item, for Retry).
fn find_live(id: &str) -> Option<Task> {
    tasks::current(1500).into_iter().find(|t| t.id == id)
}

fn register_bulk() {
    use super::bulk::{Action, List};
    super::bulk::register(
        BULK,
        List::new("item", "items")
            .action(
                Action::new("retry", "Retry")
                    .verb("Starting again")
                    .applies(|id, _| match find_live(id) {
                        Some(t) if t.can_retry => Ok(()),
                        Some(_) => Err("cannot be run again".into()),
                        None => Err("gone".into()),
                    })
                    .each(|id, _| {
                        let id = id.to_string();
                        on_ui(move || tasks::retry(&id))
                    }),
            )
            .action(
                Action::new("cancel", "Cancel / Stop")
                    .danger()
                    .verb("Stopping")
                    .subtitle("Jobs are cancelled (what they did so far may stay); services, agents and processes are stopped.")
                    .applies(|id, _| match find_live(id) {
                        Some(t) if t.can_cancel => Ok(()),
                        Some(_) => Err("not running".into()),
                        None => Err("gone".into()),
                    })
                    .detail(|id, _| find_live(id).map(|t| format!("{} · {}", t.source_label, if t.target.is_empty() { t.state.label().to_string() } else { t.target.clone() })))
                    .warn(|id, _| match find_live(id).map(|t| t.kind) {
                        Some(Kind::Agent) => Some("an agent: its CLI and everything it started stop".into()),
                        _ => None,
                    })
                    .each(|id, _| {
                        let id = id.to_string();
                        on_ui(move || tasks::cancel(&id))
                    }),
            )
            .redraw(|| render(true))
            .done(|_| render(true)),
    );
}

// ---------- actions ----------

fn find_task(id: &str) -> Option<Task> {
    tasks::current(1500).into_iter().find(|t| t.id == id).or_else(|| tasks::history::find(id))
}

fn cancel(id: &str) {
    let Some(t) = find_task(id) else { return super::toast_error("This item is gone.") };
    let (title, what) = match t.kind {
        Kind::Job => (format!("Cancel {}?", t.title), format!("{} · {}\n\nThe job stops; what it did so far may stay.", t.source_label, t.target)),
        Kind::Agent => (format!("Stop the agent {}?", t.title), "Its CLI and everything it started (builds, tests, servers) are stopped.".to_string()),
        Kind::Scheduled => (format!("Cancel the run of {}?", t.title), "The run in progress stops; the schedule stays.".to_string()),
        Kind::Service => (format!("{} {}?", t.stop_label, t.title), format!("{} · {}", t.source_label, if t.subtitle.is_empty() { &t.target } else { &t.subtitle })),
    };
    if !ui::confirm(app::window(), &title, &what) {
        return;
    }
    match tasks::cancel(id) {
        Ok(()) => super::toast(&format!("{}: {}", t.title, if t.kind == Kind::Job { "cancelling…" } else { "stopping…" })),
        Err(e) => super::toast_error(&e),
    }
    render(true);
}

fn retry(id: &str) {
    match tasks::retry(id) {
        Ok(()) => super::toast("Started again."),
        Err(e) => super::toast_error(&e),
    }
    render(true);
}

fn kill_child(arg: &str) {
    let Some((id, pid)) = arg.rsplit_once('|') else { return };
    let Ok(pid) = pid.parse::<u32>() else { return };
    let agent = id.strip_prefix("agent:").unwrap_or(id).to_string();
    let what = find_task(id).and_then(|t| t.children.iter().find(|c| c.pid == pid).map(|c| if c.cmd.is_empty() { c.name.clone() } else { c.cmd.clone() })).unwrap_or_default();
    if !ui::confirm(app::window(), &format!("Stop process {pid}?"), &format!("{what}\n\nIt gets SIGTERM, as from the terminal. The agent keeps running.")) {
        return;
    }
    match tasks::sources::agents::stop_child(&agent, pid) {
        Ok(()) => super::toast(&format!("Process {pid} stopped.")),
        Err(e) => super::toast_error(&e),
    }
    render(true);
}

fn clear_finished() {
    if !ui::confirm(app::window(), "Clear finished?", "Empties the history and forgets the finished jobs the menus keep (finished transfers, pulls, backups…). What runs is not touched.") {
        return;
    }
    tasks::clear_finished();
    render(true);
    update_indicator();
}

fn open_item(id: &str) {
    let Some(o) = tasks::open_target(id) else { return super::toast_error("This item has no menu to open.") };
    if o.action == "tasks.focus:deps" {
        return super::help::open("deps");
    }
    crate::show_view(&o.view);
    if !o.action.is_empty() {
        let action = o.action.clone();
        rt::later(0.05, move || unsafe { Raction_fire(cstr(&action).as_ptr(), R_INVALID_ID) });
    }
}

/// Puts the menu that was opened on the item ("tasks.focus:WHAT").
fn focus(what: &str) {
    if let Some(key) = what.strip_prefix("images-") {
        let key = if key == "podman" { "podman" } else { "docker" };
        super::docker::containers::menu::set_section(key, 1, true);
    } else if let Some(rest) = what.strip_prefix("files-") {
        let (id, dir) = rest.split_once('|').unwrap_or((rest, ""));
        if !id.is_empty() {
            super::files::open_server(id, dir);
        }
    } else if what == "avd" {
        unsafe { Raction_fire(cstr("vms.mode:avd").as_ptr(), R_INVALID_ID) };
    } else if what == "sync" {
        crate::sync::ui::open_tab();
    } else if what == "guard" {
        super::monitor::open_guard();
    }
}

fn show_log(id: &str) {
    let title = find_task(id).map(|t| format!("{} · {}", t.source_label, t.title)).unwrap_or_else(|| "Log".into());
    let text = tasks::log(id).unwrap_or_else(|e| e);
    let width = (super::responsive::width() - 40.0).clamp(300.0, 820.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{width:.0}">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="15" Wrap="true"/>
    <TextEditor Name="tasks.log.text" ReadOnly="true" LineNumbers="false" Wrap="true" Height="420"/>
    <HBox Spacing="8"><Button Name="tasks.log.copy" Text="&#xf0c5;  Copy" Style="Flat"/><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="tasks.log.close"/></HBox>
  </VBox>
</Border>"#,
        esc(&title)
    );
    let content = widget_from_xml(&xml);
    let editor = find(content, "tasks.log.text");
    ui::set_editor_text(editor, &text);
    let copy = text.clone();
    let copy_btn = find(content, "tasks.log.copy");
    rt::on("tasks.log.copy", move || {
        ui::clipboard_set(&copy);
        super::toast("Copied.");
    });
    unsafe { Rwidget_set_action(copy_btn, cstr("tasks.log.copy").as_ptr()) };
    super::run_dialog_widget(content);
    unsafe { Rwidget_destroy(content) };
}

// ---------- the indicator and its popover ----------

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

fn role(r: RColorRole) -> String {
    let (mut a, mut b, mut c, mut d) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rtheme_get_color(r, &mut a, &mut b, &mut c, &mut d) };
    format!("#{:02X}{:02X}{:02X}", (a * 255.0).round() as u8, (b * 255.0).round() as u8, (c * 255.0).round() as u8)
}

/// The count of running jobs (spinning), red when something failed since the user last looked.
pub fn update_indicator() {
    let chip = find(app::window(), "tasks.chip");
    let list = tasks::current(2500);
    let seen = st(|s| s.seen_ms);
    let s = tasks::summary(&list, seen);
    let mut tip = format!("Background tasks: {} job{} running", s.running, if s.running == 1 { "" } else { "s" });
    if s.failed > 0 {
        tip.push_str(&format!(", {} failed recently", s.failed));
    }
    tip.push_str(". Click: the running items and the latest failures");
    if chip != R_INVALID_ID {
        let glyph = if s.running > 0 { SPIN[st(|x| x.spin) % SPIN.len()] } else { "\u{f0ae}" };
        let text = match (s.running, s.failed) {
            (0, 0) => glyph.to_string(),
            (0, f) => format!("\u{f00d} {f}"),
            (r, 0) => format!("{glyph} {r}"),
            (r, f) => format!("{glyph} {r}  \u{f00d} {f}"),
        };
        ui::set_text(chip, &text);
        ui::set_attr_changed(chip, "Tooltip", &tip);
        let color = if s.failed > 0 { role(R_COLOR_DANGER) } else if s.running > 0 { role(R_COLOR_ACCENT) } else { role(R_COLOR_TEXT_DISABLED) };
        ui::set_attr_changed(chip, "Color.Text", &color);
    }
    // the rail's badge
    let (text, color) = if s.failed > 0 {
        ("!".to_string(), (1.0, 0.33, 0.44))
    } else if s.running > 0 {
        (s.running.to_string(), (0.184, 0.42, 1.0))
    } else {
        (String::new(), (0.0, 0.0, 0.0))
    };
    super::rail::set_badge("tasks", &text, color);
}

fn spin_indicator() {
    let running = tasks::current(2500).iter().any(|t| t.kind == Kind::Job && t.state.active());
    if !running {
        return;
    }
    st(|s| s.spin = s.spin.wrapping_add(1));
    let chip = find(app::window(), "tasks.chip");
    if chip == R_INVALID_ID {
        return;
    }
    let text = ui::text_of(chip);
    let mut chars = text.chars();
    if let Some(first) = chars.next() {
        if SPIN.iter().any(|s| s.starts_with(first)) {
            ui::set_text(chip, &format!("{}{}", SPIN[st(|s| s.spin) % SPIN.len()], chars.as_str()));
        }
    }
}

fn popover_open() -> bool {
    let p = st(|s| s.popup);
    p != R_INVALID_ID && unsafe { Rwidget_is_valid(p) } != 0 && unsafe { Rpopup_is_open(p) } != 0
}

fn close_popover() {
    let p = st(|s| s.popup);
    if popover_open() {
        unsafe { Rpopup_close(p, 0) };
    }
}

fn toggle_popover() {
    if popover_open() {
        return close_popover();
    }
    let width = (super::responsive::width() - 24.0).min(380.0);
    let p = st(|s| s.popup);
    let content = if p != R_INVALID_ID && unsafe { Rwidget_is_valid(p) } != 0 {
        ui::set_attr(p, "Width", &format!("{width:.0}"));
        p
    } else {
        let xml = format!(
            r#"<Border Class="card" Material="Solid" Shadow="20,0,6" Padding="12" Width="{width:.0}">
  <VBox Spacing="8">
    <HBox Spacing="8"><Label Text="&#xf0ae;" Class="title" TextSize="15" Slot.VAlign="Center"/><Label Text="Background tasks" TextSize="15" Slot.VAlign="Center"/></HBox>
    <Label Name="tasks.pop.sum" Class="muted" Text="" Wrap="true"/>
    <VBox Name="tasks.pop.body" Spacing="6"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Open Background tasks" Style="Primary" OnClicked="tasks.pop.open"/></HBox>
  </VBox>
</Border>"#
        );
        let c = widget_from_xml(&xml);
        st(|s| s.popup = c);
        c
    };
    st(|s| {
        s.popup_sig.clear();
        s.seen_ms = tasks::now_ms();
    });
    tasks::watch();
    render_popover(true);
    let chip = find(app::window(), "tasks.chip");
    let (mut x, mut y, mut cw, mut ch) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rwidget_get_rect(chip, &mut x, &mut y, &mut cw, &mut ch) };
    let px = (x + cw - width).max(8.0);
    unsafe { Rpopup_open(app::window(), content, px, y + ch + 6.0, None, std::ptr::null_mut()) };
    update_indicator();
}

fn render_popover(force: bool) {
    let p = st(|s| s.popup);
    if p == R_INVALID_ID {
        return;
    }
    tasks::watch();
    let now = tasks::now_ms();
    let list = tasks::current(900);
    let running: Vec<&Task> = list.iter().filter(|t| t.kind == Kind::Job && t.state.active()).collect();
    let failed: Vec<Task> = tasks::history::list().into_iter().filter(|h| h.state == State::Failed).take(3).collect();
    let services = list.iter().filter(|t| t.kind == Kind::Service && t.state.active()).count();
    let agents = list.iter().filter(|t| t.kind == Kind::Agent).count();
    ui::set_text(find(p, "tasks.pop.sum"), &format!("{} running · {services} services · {agents} agents", running.len()));
    let mut xml = String::new();
    if running.is_empty() {
        xml.push_str(r#"<Label Class="muted" Text="No long job runs now." Wrap="true"/>"#);
    }
    for t in running.iter().take(5) {
        let bar = match t.progress {
            Some(v) => format!(r#"<ProgressBar Value="{v:.3}" Height="5"/>"#),
            None => r#"<ProgressBar Indeterminate="true" Height="5"/>"#.into(),
        };
        let mut info = vec![t.source_label.clone()];
        if let Some(v) = t.progress {
            info.push(format!("{:.0}%", v * 100.0));
        }
        if let Some(r) = t.rate.filter(|r| *r > 0.0) {
            info.push(tasks::fmt_rate(r, t.rate_unit));
        }
        if let Some(e) = t.eta_secs {
            info.push(format!("{} left", tasks::fmt_duration(e)));
        }
        xml.push_str(&format!(
            r#"<Border Class="panel" Padding="10,8"><VBox Spacing="4"><HBox Spacing="6"><Label Text="{}" Class="run" Slot.VAlign="Center"/><Label Text="{}" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf08e;" Style="Flat" Tooltip="Open" OnClicked="tasks.open:{}" Slot.VAlign="Center"/></HBox>{bar}<Label Class="dim" Text="{}"/></VBox></Border>"#,
            icon(t),
            esc(&t.title.chars().take(60).collect::<String>()),
            esc(&t.id),
            esc(&info.join(" · "))
        ));
    }
    if running.len() > 5 {
        xml.push_str(&format!(r#"<Label Class="muted" Text="… and {} more"/>"#, running.len() - 5));
    }
    if !failed.is_empty() {
        xml.push_str(r#"<Label Text="Latest failures" Class="dim" Slot.Padding="0,4,0,0"/>"#);
        for h in &failed {
            xml.push_str(&format!(
                r#"<HBox Spacing="6"><Label Text="&#xf00d;" Class="bad" Slot.VAlign="Top"/><VBox Spacing="1" Slot.Fill="1"><Label Text="{}" Wrap="true"/><Label Class="muted" Text="{}" Wrap="true"/></VBox></HBox>"#,
                esc(&format!("{}: {}", h.source_label, h.title)),
                esc(&format!("{} · {}", h.error.clone().unwrap_or_default().chars().take(140).collect::<String>(), h.finished_ms.map(|f| tasks::ago(f, now)).unwrap_or_default()))
            ));
        }
    }
    if !force && st(|s| s.popup_sig == xml) {
        return;
    }
    let body = find(p, "tasks.pop.body");
    ui::clear(body);
    ui::add_xml(body, &format!(r#"<VBox Spacing="6">{xml}</VBox>"#));
    st(|s| s.popup_sig = xml);
}
