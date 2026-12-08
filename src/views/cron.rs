//! The Cron Jobs menu: the crontab of a user (yours, root's, another one's) or the system files (/etc/crontab and
//! /etc/cron.d) of this machine or a saved SSH server. Each job in words with its next runs on the server's clock;
//! add, edit (with a schedule builder), enable / disable, delete, run now, the cron log. Ported from
//! legacy/public/js/linux.js (cron) and legacy/server/linux.js.
use super::services::linux::cron::{self as cr, Job, JobInput};
use super::services::linux::host::{self, Host};
use super::services::linux::widgets::{self, Armed};
use super::services::linux::{bar, b64, shq};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use super::rowfx;
use crate::views::bulk::{self, Action, Commit, List, Worker};
use crate::views::sort::{self, Mode};
use raven::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct Data {
    pub users: Vec<String>,
    pub jobs: Vec<Job>,
    pub env: Vec<String>,
    pub unreadable: Vec<String>,
}

#[derive(Default)]
struct CronMenu {
    root: Rid,
    data: Option<Data>,
    /// "user:<name>" or "system"
    source: Option<String>,
    query: String,
    loaded: Option<String>,
    loading: bool,
    error: Option<String>,
    pending: HashSet<String>,
}

thread_local! {
    static C: RefCell<CronMenu> = RefCell::new(CronMenu::default());
    static ARMED: Armed = const { Armed::new() };
}

fn st<R>(f: impl FnOnce(&mut CronMenu) -> R) -> R {
    C.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(st(|s| s.root), name)
}

/// The source picked for the selected machine (each machine remembers its own).
fn source_now() -> String {
    if let Some(s) = st(|s| s.source.clone()) {
        return s;
    }
    let id = bar::selected();
    let saved = app::with(|a| a.store.setting(&format!("nativeCronSource.{id}"))).and_then(|v| v.as_str().map(String::from));
    saved.unwrap_or_else(|| format!("user:{}", bar::status().info.user))
}

fn is_system() -> bool {
    source_now() == "system"
}

fn key() -> String {
    format!("{}|{}", bar::selected(), source_now())
}

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    super::services::linux::monitor::start();
    if widgets::sync_mode() && !bar::connected() {
        bar::connect();
    }
    let k = key();
    if bar::connected() && st(|s| s.loaded.as_deref() != Some(&k)) {
        refresh();
    } else {
        render();
    }
}

/// "+ New job" of the top bar.
pub fn action() {
    if !bar::connected() {
        return crate::views::toast_error("Not connected. Click Connect first.");
    }
    if !bar::status().info.crontab {
        return;
    }
    dialog(None);
}

/// The sort dropdown of the jobs (src/views/sort.rs); "File order" is the order of the lines in the crontab.
const SORT_KEY: &str = "cron.jobs";
const SORT_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Status, Mode::Manual];

/// What "Last run" remembers of a job: the server and its command (its line moves when the file changes).
fn used_key(j: &Job) -> String {
    format!("{}|{}|{}", bar::selected(), j.user.clone().unwrap_or_default(), j.command)
}

/// The indexes of `jobs` in the order the dropdown says.
fn sorted_indexes(jobs: &[Job]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    let used = sort::used_map(SORT_KEY);
    let keys = sort::Keys::new(|i: &usize| {
        let j = &jobs[*i];
        if j.name.is_empty() { j.command.clone() } else { j.name.clone() }
    })
    .used(|i: &usize| used.get(&used_key(&jobs[*i])).copied())
    .status(|i: &usize| if jobs[*i].enabled { "0".into() } else { "1".into() });
    sort::apply(&mut order, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    order
}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("cron.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.root = root);
    sort::add_to_with(w("cron.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last run"), (Mode::Status, "Enabled first"), (Mode::Manual, "File order")], render);
    bar::register("cron", render, refresh, reset);
    bar::wire(root, "cron");
    widgets::on_combo(w("cron.source"), |i| {
        let options = source_options();
        if let Some((v, _)) = options.get(i as usize) {
            if *v != source_now() {
                let id = bar::selected();
                st(|s| s.source = Some(v.clone()));
                app::with(|a| a.store.set_setting(&format!("nativeCronSource.{id}"), &serde_json::json!(v)));
                st(|s| {
                    s.data = None;
                    s.loaded = None;
                    s.error = None;
                });
                refresh();
            }
        }
    });
    ui::on_text_changed(w("cron.search"), |t| {
        st(|s| s.query = t);
        render();
    });
    widgets::on_click(w("cron.refresh"), refresh);
    widgets::on_click(w("cron.log"), show_log);
    widgets::on_click(w("cron.new"), action);
    register_bulk();
    rowfx::row_click("cron.r:", |idx, e| {
        let key = st(|s| s.data.as_ref().and_then(|d| d.jobs.get(idx.parse::<usize>().unwrap_or(usize::MAX)).map(|j| j.key())));
        key.is_some_and(|k| bulk::card_click(BULK, &k)(e))
    });
    bulk::keys(BULK, w("cron.main"));
    rt::on_arg("cron.ctx", |idx, _| {
        if let Ok(i) = idx.parse::<usize>() {
            rowfx::menu_at_pointer(&row_menu(i));
        }
    });
    rt::on_arg("cron.act", |arg, _| {
        let Some((act, idx)) = arg.split_once('|') else { return };
        let job = st(|s| s.data.as_ref().and_then(|d| d.jobs.get(idx.parse::<usize>().unwrap_or(usize::MAX)).cloned()));
        if let Some(j) = job {
            // after the click: the cards (and the button) are drawn again
            let act = act.to_string();
            rt::later(0.0, move || job_action(&j, &act));
        }
    });
}

fn reset() {
    st(|s| {
        s.data = None;
        s.loaded = None;
        s.error = None;
        // each machine remembers its own
        s.source = None;
    });
}

// ---------- reading ----------

enum Src {
    User { user: String, me: bool },
    System,
}

fn parse_source(h: &Host, source: &str) -> host::Result<Src> {
    if source == "system" {
        return Ok(Src::System);
    }
    let user = source.strip_prefix("user:").map(String::from).unwrap_or_else(|| h.info.user.clone());
    if !cr::valid_user(&user) {
        return Err(format!("\"{user}\" is not a user name.").into());
    }
    let me = user == h.info.user;
    Ok(Src::User { user, me })
}

pub fn require_cron(h: &Host) -> host::Result<()> {
    if !h.info.crontab {
        return Err("This server has no crontab command. Install cron (e.g. apt install cron, or dnf install cronie).".into());
    }
    Ok(())
}

fn read_crontab(h: &Host, user: &str, me: bool) -> host::Result<String> {
    let res = h.sh(&if me { "crontab -l".to_string() } else { format!("crontab -l -u {}", shq(user)) }, !me, None, Duration::from_secs(60))?;
    if res.code != 0 {
        if res.stderr.to_lowercase().contains("no crontab for") {
            return Ok(String::new());
        }
        let e = res.stderr.trim();
        return Err(if e.is_empty() { "crontab -l failed.".to_string() } else { e.to_string() }.into());
    }
    Ok(res.stdout)
}

/// /etc/crontab and every file in /etc/cron.d: (file, text, unreadable).
fn read_system_files(h: &Host) -> host::Result<Vec<(String, String, bool)>> {
    let script = format!("for f in {} {}/*; do [ -f \"$f\" ] || continue; case \"$f\" in *~|*.dpkg-*|*.rpm*) continue;; esac; printf '@@FILE@@ %s\\n' \"$f\"; cat \"$f\" 2>/dev/null || echo '@@UNREADABLE@@'; done", cr::SYSTEM_FILE, cr::CRON_D);
    let mut res = h.sh(&script, false, None, Duration::from_secs(60))?;
    if res.stdout.contains("@@UNREADABLE@@") {
        if let Ok(r) = h.sh(&script, true, None, Duration::from_secs(60)) {
            res = r;
        }
    }
    let mut files = Vec::new();
    for chunk in res.stdout.split("@@FILE@@ ").skip(1) {
        let (file, text) = chunk.split_once('\n').unwrap_or((chunk, ""));
        files.push((file.trim().to_string(), text.to_string(), text.trim() == "@@UNREADABLE@@"));
    }
    Ok(files)
}

pub fn load(h: &Host, source: &str) -> host::Result<Data> {
    require_cron(h)?;
    let src = parse_source(h, source)?;
    let users_res = h.sh("awk -F: '($3 == 0 || ($3 >= 1000 && $3 < 60000)) && $7 !~ /(nologin|false)$/ {print $1}' /etc/passwd 2>/dev/null", false, None, Duration::from_secs(30))?;
    let mut users: Vec<String> = vec![h.info.user.clone(), "root".into()];
    for u in users_res.stdout.lines().map(str::trim).filter(|u| !u.is_empty()) {
        if !users.iter().any(|x| x == u) {
            users.push(u.to_string());
        }
    }
    users.dedup();
    match src {
        Src::System => {
            let files = read_system_files(h)?;
            let mut jobs = Vec::new();
            let mut env = Vec::new();
            for (file, text, unreadable) in &files {
                if *unreadable {
                    continue;
                }
                let (j, e) = cr::parse_file(text, file, true);
                jobs.extend(j);
                env.extend(e.into_iter().map(|x| format!("{file}: {x}")));
            }
            Ok(Data { users, jobs, env, unreadable: files.iter().filter(|f| f.2).map(|f| f.0.clone()).collect() })
        }
        Src::User { user, me } => {
            let text = read_crontab(h, &user, me)?;
            let (jobs, env) = cr::parse_file(&text, &format!("crontab:{user}"), false);
            Ok(Data { users, jobs, env, unreadable: Vec::new() })
        }
    }
}

fn refresh() {
    let status = bar::status();
    if !status.connected || !status.info.crontab {
        return render();
    }
    if st(|s| s.loading) {
        return;
    }
    st(|s| s.loading = true);
    rowfx::spin(st(|s| s.root), "cron.refresh", "");
    let k = key();
    let source = source_now();
    render();
    widgets::task(&bar::selected(), move |h| load(h, &source), move |r| {
        st(|s| s.loading = false);
        rowfx::spun("cron.refresh", r.is_ok());
        if key() != k {
            return render();
        }
        match r {
            Ok(d) => st(|s| {
                s.data = Some(d);
                s.loaded = Some(k);
                s.error = None;
            }),
            Err(e) => st(|s| {
                s.error = Some(e);
                s.data = None;
            }),
        }
        render();
    });
}

// ---------- drawing ----------

fn source_options() -> Vec<(String, String)> {
    let me = bar::status().info.user;
    let source = source_now();
    let users = st(|s| s.data.as_ref().map(|d| d.users.clone())).unwrap_or_else(|| vec![me.clone(), "root".into()]);
    let mut users = users;
    users.dedup();
    let mut out: Vec<(String, String)> = users.iter().map(|u| (format!("user:{u}"), format!("Crontab of {u}{}", if *u == me { " (you)" } else { "" }))).collect();
    if let Some(u) = source.strip_prefix("user:") {
        if !users.iter().any(|x| x == u) {
            out.push((source.clone(), format!("Crontab of {u}")));
        }
    }
    out.push(("system".into(), "System (/etc/crontab, /etc/cron.d)".into()));
    out
}

fn render() {
    let root = st(|s| s.root);
    if root == R_INVALID_ID {
        return;
    }
    let problem = "This server has no crontab command. Install cron first (e.g. sudo apt install cron, or sudo dnf install cronie).";
    if !bar::render(root, "cron", w("cron.main"), |i| i.crontab, problem) {
        return;
    }
    let status = bar::status();
    let source = source_now();
    let options = source_options();
    let labels: Vec<String> = options.iter().map(|o| o.1.clone()).collect();
    widgets::combo_set(w("cron.source"), &labels, options.iter().position(|o| o.0 == source).unwrap_or(0) as i32);
    let (data, error, loading, loaded, query) = st(|s| (s.data.clone(), s.error.clone(), s.loading, s.loaded.clone(), s.query.to_lowercase()));
    let mut notes = vec![format!("Times are the server's clock ({}).", cr::tz_label(&status.info.tz_name, status.info.tz_offset))];
    if let Some(d) = &data {
        if !d.env.is_empty() {
            notes.push(format!("Settings: {}", d.env.join(" · ")));
        }
        if !d.unreadable.is_empty() {
            notes.push(format!("Could not read: {}", d.unreadable.join(", ")));
        }
    }
    ui::set_text(w("cron.note"), &notes.join("  "));
    let list = w("cron.list");
    ui::clear(list);
    // the bulk bar: every job, and the ones the search shows (in their order)
    let jobs_now = data.as_ref().map(|d| d.jobs.clone()).unwrap_or_default();
    let terms_now: Vec<String> = query.split_whitespace().map(String::from).collect();
    let visible: Vec<String> = sorted_indexes(&jobs_now).into_iter().map(|i| &jobs_now[i]).filter(|j| job_matches(j, &terms_now)).map(|j| j.key()).collect();
    bulk::update(BULK, jobs_now.iter().map(|j| (j.key(), job_label(j))).collect(), visible);
    bulk::draw_bar(BULK, w("cron.bulk"));
    let empty = w("cron.empty");
    let set_empty = |m: &str| {
        ui::set_text(empty, m);
        ui::visible(empty, !m.is_empty());
    };
    if let (Some(e), None) = (&error, &data) {
        return set_empty(e);
    }
    let jobs = data.as_ref().map(|d| d.jobs.clone()).unwrap_or_default();
    if jobs.is_empty() {
        if loading || loaded.as_deref() != Some(&key()) {
            // shimmering cards while the crontab is read
            set_empty("");
            return crate::views::motion::skeleton(list, 3);
        }
        return set_empty("No cron jobs here yet. Click + New job to add one.");
    }
    let terms: Vec<&str> = query.split_whitespace().collect();
    let system = source == "system";
    let now = super::services::linux::now_ms();
    let mut shown = 0;
    for i in sorted_indexes(&jobs) {
        let j = &jobs[i];
        if !job_matches(j, &terms.iter().map(|t| t.to_string()).collect::<Vec<_>>()) {
            continue;
        }
        shown += 1;
        let busy = st(|s| s.pending.contains(&j.key()));
        let armed = ARMED.with(|a| a.is(&j.key()));
        let describe = cr::describe(&j.schedule);
        let next = if !j.enabled {
            "off".to_string()
        } else if j.schedule.eq_ignore_ascii_case("@reboot") {
            "at the next boot".to_string()
        } else {
            match cr::next_runs(&j.schedule, status.info.tz_offset, now, 1).first() {
                Some(t) => format!("{}  ({})", super::services::linux::clock_text(*t, status.info.tz_offset), cr::relative(*t, now)),
                None => "-".into(),
            }
        };
        let dot = widgets::status_hex(if j.enabled { "good" } else { "off" });
        let b = |act: &str, label: &str, style: &str, tip: &str| format!(r#"<Button Name="cron.b{act}:{i}" Text="{}" Style="{style}" Tooltip="{}" Enabled="{}" OnClicked="cron.act:{act}|{i}"/>"#, esc(label), esc(tip), !busy);
        let quick = rowfx::quick_xml(
            "cron.r:",
            &i.to_string(),
            &format!(
                "{}{}",
                rowfx::quick_button("\u{f0c5}", "Copy the command", &format!("cron.act:copy|{i}")),
                rowfx::quick_button("\u{22ef}", "More actions (or right-click the job)", &format!("cron.ctx:{i}"))
            ),
        );
        let toggle = if j.enabled { b("disable", "Disable", "Default", "Comment it out: it stays in the file but no longer runs") } else { b("enable", "Enable", "Primary", "Turn it back on") };
        let xml = format!(
            r#"<Border Name="cron.r:{i}" Class="{cls}" Padding="10"><VBox Spacing="4">
  <HBox Spacing="8"><WrapBox Spacing="8" Slot.Fill="1">
    {check}<Label Text="●" Color="{dot}" Slot.VAlign="Center"/>
    {name}
    {user}
    {busy_label}
  </WrapBox>{quick}</HBox>
  <Label Class="mono" Text="{cmd}" Wrap="true" Selectable="true"/>
  {file}
  <WrapBox Spacing="14">
    <Label Class="mono" Text="{sched}" Slot.VAlign="Center"/>
    <Label Class="dim" Text="{desc}" Slot.VAlign="Center"/>
    <Label Class="dim" Text="Next: {next}" Slot.VAlign="Center"/>
  </WrapBox>
  <WrapBox Spacing="4">{toggle}{run}{edit}{del}</WrapBox>
</VBox></Border>"#,
            cls = bulk::card_class(BULK, &j.key()),
            check = bulk::check_xml(BULK, &j.key()),
            name = if j.name.is_empty() { String::new() } else { format!(r#"<Label Text="{}" TextSize="14" Slot.VAlign="Center"/>"#, esc(&j.name)) },
            user = if system { format!(r#"<Label Class="dim" Text="as {}" Slot.VAlign="Center"/>"#, esc(j.user.as_deref().unwrap_or(""))) } else { String::new() },
            busy_label = if busy { r#"<Label Class="muted" Text="working..." Slot.VAlign="Center"/>"# } else { "" },
            cmd = esc(&j.command),
            file = if system { format!(r#"<Label Class="muted" Text="{}"/>"#, esc(&j.file)) } else { String::new() },
            sched = esc(&j.schedule),
            desc = esc(&describe),
            next = esc(&next),
            run = b("run", "\u{f04b} Run now", "Default", "Run the command once now, as its user"),
            edit = b("edit", "\u{f040} Edit", "Default", "Edit the job"),
            del = format!(r#"<Button Text="{}" Style="Flat" Class="danger" Enabled="{}" OnClicked="cron.act:delete|{i}"/>"#, if armed { "Sure?" } else { "\u{f1f8} Delete" }, !busy),
        );
        ui::add_xml(list, &xml);
    }
    rowfx::wire_rows(list, "cron.r:", |k| k.parse::<usize>().map(row_menu).unwrap_or_default());
    if widgets::sync_mode() {
        eprintln!("linux-test: cron {shown} jobs shown, source {source}");
    }
    set_empty(if shown == 0 { "No jobs match." } else { "" });
}

fn job_matches(j: &Job, terms: &[String]) -> bool {
    let hay = format!("{} {} {} {} {}", j.name, j.command, j.schedule, j.user.clone().unwrap_or_default(), j.file).to_lowercase();
    terms.iter().all(|t| hay.contains(t))
}

// ---------- bulk: Enable / Disable / Delete for the selected jobs, one write per file at the end ----------

const BULK: &str = "cron.jobs";

fn job_by_key(key: &str) -> Option<Job> {
    st(|s| s.data.as_ref().and_then(|d| d.jobs.iter().find(|j| j.key() == key).cloned()))
}

/// What the dialogs call a job: its name, else its command.
pub fn job_label(j: &Job) -> String {
    let t = if j.name.is_empty() { &j.command } else { &j.name };
    if t.chars().count() > 70 {
        format!("{}…", t.chars().take(69).collect::<String>())
    } else {
        t.clone()
    }
}

fn register_bulk() {
    let toggle = |name: &str, label: &str, verb: &str, on: bool| {
        Action::new(name, label)
            .verb(verb)
            .applies(move |k, _| match job_by_key(k) {
                None => Err("gone".into()),
                Some(j) if j.enabled == on => Err(if on { "already enabled".into() } else { "already disabled".into() }),
                _ => Ok(()),
            })
            .detail(|k, _| job_by_key(k).map(|j| j.schedule))
            .notes(|_, _| bulk_notes())
            .run_batch(move |_| batch(if on { cr::BulkOp::Enable } else { cr::BulkOp::Disable }))
    };
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The jobs (and their name comments) are removed from the file. This cannot be undone.")
        .applies(|k, _| if job_by_key(k).is_some() { Ok(()) } else { Err("gone".into()) })
        .detail(|k, _| job_by_key(k).map(|j| j.schedule))
        .warn(|k, _| job_by_key(k).filter(|j| j.schedule.eq_ignore_ascii_case("@reboot")).map(|_| "runs at every boot".to_string()))
        .notes(|_, _| bulk_notes())
        .run_batch(|_| batch(cr::BulkOp::Delete));
    let enable = toggle("enable", "Enable", "Enabling", true);
    let disable = toggle("disable", "Disable", "Disabling", false);
    let needs = Arc::new(AtomicBool::new(false));
    NEEDS_SUDO.with(|n| *n.borrow_mut() = needs.clone());
    bulk::register(
        BULK,
        List::new("job", "jobs").action(enable).action(disable).action(delete).redraw(render).done(move |s| {
            // the write needed root: ask for the password once, then Retry failed runs them again
            if needs.swap(false, Ordering::Relaxed) && !s.failed().is_empty() {
                let id = bar::selected();
                widgets::ask_sudo(&id, "These jobs need root to change.", |ok| {
                    if ok {
                        crate::views::toast("sudo password set: click Retry failed to run them again.");
                    }
                });
            }
            refresh();
        }),
    );
}

thread_local! {
    static NEEDS_SUDO: RefCell<Arc<AtomicBool>> = RefCell::new(Arc::new(AtomicBool::new(false)));
}

fn bulk_notes() -> Vec<String> {
    let mut out = vec!["The file is written once, at the end (one write per file).".to_string()];
    let source = source_now();
    if source == "system" || source.strip_prefix("user:").is_some_and(|u| u != bar::status().info.user) {
        out.push("This needs root: sudo is asked for once if needed.".into());
    }
    out
}

/// The worker stages each job (as the list read it), the commit writes each file once.
fn batch(op: cr::BulkOp) -> Result<(Worker, Commit), String> {
    if !bar::connected() {
        return Err("Not connected. Click Connect first.".into());
    }
    let jobs: HashMap<String, Job> = st(|s| s.data.as_ref().map(|d| d.jobs.iter().map(|j| (j.key(), j.clone())).collect())).unwrap_or_default();
    let (host_id, source) = (bar::selected(), source_now());
    let staged: Arc<Mutex<Vec<Job>>> = Arc::new(Mutex::new(Vec::new()));
    let st2 = staged.clone();
    let worker: Worker = Box::new(move |k: &str, _: &bulk::Opts| {
        let j = jobs.get(k).cloned().ok_or_else(|| "gone: refresh".to_string())?;
        st2.lock().map_err(|_| "busy".to_string())?.push(j);
        Ok(String::new())
    });
    let needs = NEEDS_SUDO.with(|n| n.borrow().clone());
    let commit: Commit = Box::new(move |s: &mut bulk::Summary| {
        let jobs = staged.lock().map(|v| v.clone()).unwrap_or_default();
        if jobs.is_empty() {
            return;
        }
        let res = host::require(&host_id).and_then(|h| bulk_change(&h, &source, &jobs, op));
        let mut by: HashMap<String, Result<(), String>> = HashMap::new();
        match res {
            Ok(list) => {
                for (j, r) in jobs.iter().zip(list) {
                    by.insert(j.key(), r);
                }
            }
            Err(e) => {
                if matches!(e, host::Error::NeedsSudo(_)) {
                    needs.store(true, Ordering::Relaxed);
                }
                for j in &jobs {
                    by.insert(j.key(), Err(e.to_string()));
                }
            }
        }
        for o in s.outcomes.iter_mut().filter(|o| o.ok) {
            if let Some(Err(e)) = by.get(&o.id) {
                o.ok = false;
                o.text = e.clone();
            }
        }
    });
    Ok((worker, commit))
}

/// The bulk change of several jobs (desktop and web): each file is read, changed for all its jobs (`cr::bulk`) and
/// written once. One result per job in the order given; a file that could not be written fails its jobs. sudo
/// wanted (NeedsSudo) ends it at once, so the caller can ask for the password and run it again.
pub fn bulk_change(h: &Host, source: &str, jobs: &[Job], op: cr::BulkOp) -> host::Result<Vec<Result<(), String>>> {
    const NOTHING: &str = "\u{0}nothing to write";
    let mut results: Vec<Result<(), String>> = vec![Err("not run".into()); jobs.len()];
    let mut files: Vec<String> = Vec::new();
    for j in jobs {
        if !files.contains(&j.file) {
            files.push(j.file.clone());
        }
    }
    for f in files {
        let idx: Vec<usize> = (0..jobs.len()).filter(|i| jobs[*i].file == f).collect();
        let group: Vec<Job> = idx.iter().map(|i| jobs[*i].clone()).collect();
        let got: Mutex<Vec<Result<(), String>>> = Mutex::new(Vec::new());
        let r = change(h, source, job_file(&group[0]).as_deref(), &|lines, _| {
            let (next, res) = cr::bulk(lines, &group, op);
            let any = res.iter().any(|r| r.is_ok());
            if let Ok(mut g) = got.lock() {
                *g = res;
            }
            if any {
                Ok(next)
            } else {
                Err(NOTHING.into())
            }
        });
        let got = got.into_inner().unwrap_or_default();
        match r {
            Ok(()) => {
                for (i, r) in idx.iter().zip(got) {
                    results[*i] = r;
                }
            }
            Err(host::Error::NeedsSudo(m)) => return Err(host::Error::NeedsSudo(m)),
            Err(e) if e.to_string() == NOTHING && got.len() == idx.len() => {
                for (i, r) in idx.iter().zip(got) {
                    results[*i] = r;
                }
            }
            Err(e) => {
                for i in &idx {
                    results[*i] = Err(e.to_string());
                }
            }
        }
    }
    Ok(results)
}

// ---------- actions ----------

/// Reads the file a change goes to, lets `edit` change its lines, and writes it back.
pub fn change(h: &Host, source: &str, file: Option<&str>, edit: &dyn Fn(&[String], bool) -> Result<Vec<String>, String>) -> host::Result<()> {
    require_cron(h)?;
    if !h.info.base64 {
        return Err("The server has no base64 command (coreutils), which is needed to write files.".into());
    }
    match parse_source(h, source)? {
        Src::User { user, me } => {
            let lines: Vec<String> = read_crontab(h, &user, me)?.split('\n').map(String::from).collect();
            let next = edit(&lines, false)?;
            let text = cr::crontab_text(&next);
            let install = if me { "crontab -".to_string() } else { format!("crontab -u {} -", shq(&user)) };
            h.sh_ok(&format!("printf %s {} | base64 -d | {install}", shq(&b64(&text))), !me, None, Duration::from_secs(60))?;
            Ok(())
        }
        Src::System => {
            let target = file.unwrap_or(cr::NEW_SYSTEM_FILE).to_string();
            let name_ok = target.strip_prefix(&format!("{}/", cr::CRON_D)).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
            if target != cr::SYSTEM_FILE && !name_ok {
                return Err(format!("{target} is not a system cron file.").into());
            }
            let existing = h.sh(&format!("[ -f {t} ] && cat {t}", t = shq(&target)), true, None, Duration::from_secs(60))?;
            let lines: Vec<String> = if existing.code == 0 { existing.stdout.split('\n').map(String::from).collect() } else { Vec::new() };
            let next = edit(&lines, true)?;
            let text = format!("{}\n", next.join("\n").trim_end_matches('\n'));
            // writing in place keeps the file's owner and mode; a new file gets root:root 0644, which cron requires
            let prefix = if existing.code == 0 { String::new() } else { format!("touch {t} && chmod 644 {t} && ", t = shq(&target)) };
            h.sh_ok(&format!("{prefix}{}", super::services::linux::write_file_cmd(&shq(&target), &text)), true, None, Duration::from_secs(60))?;
            Ok(())
        }
    }
}

fn job_file(j: &Job) -> Option<String> {
    (!j.file.starts_with("crontab:")).then(|| j.file.clone())
}

fn busy(key: &str, on: bool) {
    st(|s| {
        if on {
            s.pending.insert(key.to_string());
        } else {
            s.pending.remove(key);
        }
    });
    render();
}

fn job_action(j: &Job, act: &str) {
    let key = j.key();
    let source = source_now();
    match act {
        "edit" => dialog(Some(j.clone())),
        "duplicate" => dialog_seeded(None, Some(j.clone()), true),
        "copy" => {
            ui::clipboard_set(&j.command);
            crate::views::toast("Command copied");
        }
        "copy-line" => {
            ui::clipboard_set(j.raw.trim_start_matches('#').trim_start());
            crate::views::toast("Cron line copied");
        }
        "delete-ask" => {
            let what = if j.name.is_empty() { j.command.clone() } else { j.name.clone() };
            if widgets::confirm("Delete this cron job?", &format!("{what}\n\n{}  {}\n\nIt is removed from {}.", j.schedule, j.command, if j.file.starts_with("crontab:") { "the crontab" } else { &j.file })) {
                // (the button asks with a second click; the dialog has asked already)
                ARMED.with(|a| a.fire(&key));
                job_action(j, "delete");
            }
        }
        "run" => run_job(j),
        "enable" | "disable" => {
            let enabled = act == "enable";
            let job = j.clone();
            busy(&key, true);
            widgets::task(
                &bar::selected(),
                move |h| change(h, &source, job_file(&job).as_deref(), &|lines, _| cr::toggle(lines, &job, enabled)),
                move |r| {
                    busy(&key, false);
                    match r {
                        Ok(()) => crate::views::toast(if enabled { "Job enabled" } else { "Job disabled" }),
                        Err(e) => crate::views::toast_error(&e),
                    }
                    refresh();
                },
            );
        }
        "delete" => {
            if !ARMED.with(|a| a.fire(&key)) {
                render();
                rt::later(3.1, render);
                return;
            }
            let job = j.clone();
            busy(&key, true);
            widgets::task(
                &bar::selected(),
                move |h| change(h, &source, job_file(&job).as_deref(), &|lines, _| cr::delete(lines, &job)),
                move |r| {
                    busy(&key, false);
                    match r {
                        Ok(()) => crate::views::toast("Job deleted"),
                        Err(e) => crate::views::toast_error(&e),
                    }
                    refresh();
                },
            );
        }
        _ => {}
    }
}

/// The right-click menu of a job: the actions of its card, and a few more.
fn row_menu(i: usize) -> rowfx::Items {
    let Some(j) = st(|s| s.data.as_ref().and_then(|d| d.jobs.get(i).cloned())) else { return Vec::new() };
    let busy = st(|s| s.pending.contains(&j.key()));
    let a = |act: &str| if busy { String::new() } else { format!("cron.act:{act}|{i}") };
    let title = if j.name.is_empty() { j.schedule.clone() } else { j.name.clone() };
    vec![
        rowfx::item(&title, String::new()),
        rowfx::sep(),
        rowfx::item("\u{f04b}  Run now…", a("run")),
        rowfx::item("\u{f040}  Edit…", a("edit")),
        rowfx::item(if j.enabled { "Disable (comment it out)" } else { "Enable" }, a(if j.enabled { "disable" } else { "enable" })),
        rowfx::item("Duplicate…", a("duplicate")),
        rowfx::sep(),
        rowfx::item("Copy the command", format!("cron.act:copy|{i}")),
        rowfx::item("Copy the cron line", format!("cron.act:copy-line|{i}")),
        rowfx::sep(),
        rowfx::item("\u{f1f8}  Delete…", a("delete-ask")),
    ]
}

fn run_job(j: &Job) {
    let system = is_system();
    let user = if system { j.user.clone().unwrap_or_default() } else { source_now().trim_start_matches("user:").to_string() };
    let msg = format!("Runs once now as {user}, from its home folder:\n\n{}\n\ncron's own environment (its short PATH, MAILTO, ...) is not copied, so the result can differ from a scheduled run. Stops after 5 minutes.", j.command);
    if !widgets::confirm("Run this job now?", &msg) {
        return;
    }
    sort::touch_setting(SORT_KEY, &used_key(j));
    let key = j.key();
    let job = j.clone();
    busy(&key, true);
    let idx = st(|s| s.data.as_ref().and_then(|d| d.jobs.iter().position(|x| x.key() == key))).unwrap_or(usize::MAX);
    let button = format!("cron.brun:{idx}");
    rowfx::spin(st(|s| s.root), &button, "Running…");
    widgets::task(
        &bar::selected(),
        move |h| run_now(h, &user, &job.command),
        move |r| {
            busy(&key, false);
            rowfx::spun(&button, matches!(r, Ok((0, _, _))));
            match r {
                Ok((code, out, secs)) => {
                    let title = format!("{} in {:.1} s", if code == 0 { "Done".to_string() } else { format!("Failed (exit code {code})") }, secs);
                    widgets::show_text(&title, if out.is_empty() { "(no output)" } else { &out }, None, false);
                }
                Err(e) => crate::views::toast_error(&e),
            }
        },
    );
}

/// Runs a job's command once now as `user`, from its home folder: (exit code, output, seconds). Also for the web.
pub fn run_now(h: &Host, user: &str, job_command: &str) -> host::Result<(i32, String, f64)> {
    require_cron(h)?;
    if !cr::valid_user(&user) {
        return Err("Unknown user for this job.".into());
    }
    let (command, stdin) = cr::split_percent(job_command);
    if command.trim().is_empty() {
        return Err("This job has no command.".into());
    }
    let feed = stdin.map(|s| format!("printf %s {} | ", shq(&s))).unwrap_or_default();
    let started = std::time::Instant::now();
    let res = if user == h.info.user {
        h.sh(&format!("cd ~ 2>/dev/null; {feed}sh -c {}", shq(&command)), false, None, Duration::from_secs(300))?
    } else {
        h.sh(&format!("cd ~{user} 2>/dev/null || cd /; {feed}su -s /bin/sh {} -c {}", shq(&user), shq(&command)), true, None, Duration::from_secs(300))?
    };
    let mut out = res.stdout.clone();
    if !res.stderr.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&res.stderr);
    }
    Ok((res.code, out.trim_end().to_string(), started.elapsed().as_secs_f64()))
}

/// What cron logged lately: the journal of the cron unit, or the classic log files.
pub fn cron_log(h: &Host, n: u32) -> host::Result<String> {
    require_cron(h)?;
    let script = [
        format!("out=$(journalctl -u cron -u crond -u cronie -n {n} --no-pager -o short-iso 2>/dev/null | grep -v '^-- No entries --')"),
        "if [ -n \"$out\" ] && ! printf %s \"$out\" | grep -q \"not seeing messages\"; then printf \"%s\\n\" \"$out\"; exit 0; fi".into(),
        format!("for f in /var/log/cron /var/log/cron.log; do [ -r \"$f\" ] && {{ tail -n {n} \"$f\"; exit 0; }}; done"),
        format!("for f in /var/log/syslog /var/log/messages; do [ -r \"$f\" ] && {{ grep -i cron \"$f\" | tail -n {n}; exit 0; }}; done"),
        "printf \"%s\\n\" \"$out\"".into(),
    ]
    .join("\n");
    let mut res = h.sh(&script, false, None, Duration::from_secs(30))?;
    if res.stdout.trim().is_empty() || res.stdout.contains("not seeing messages") {
        if let Ok(r) = h.sh(&script, true, None, Duration::from_secs(30)) {
            res = r;
        }
    }
    let t = res.stdout.trim_end().to_string();
    Ok(if t.is_empty() { "Nothing logged by cron was found (no journal entries for cron, crond or cronie, and no readable /var/log/cron or syslog).".into() } else { t })
}

fn show_log() {
    if !bar::connected() {
        return;
    }
    rowfx::spin(st(|s| s.root), "cron.log", "Reading…");
    let id = bar::selected();
    widgets::task(&id.clone(), |h| cron_log(h, 300), move |r| {
        rowfx::spun("cron.log", r.is_ok());
        match r {
            Ok(text) => {
                let refresh: Arc<dyn Fn(Rid)> = Arc::new(move |editor| {
                    let follow = widgets::following();
                    widgets::task(&id, |h| cron_log(h, 300), move |r| match r {
                        Ok(t) => widgets::set_editor(editor, &t, follow),
                        Err(e) => crate::views::toast_error(&e),
                    });
                });
                widgets::show_text("Cron log", &text, Some(refresh), true);
            }
            Err(e) => crate::views::toast_error(&e),
        }
    });
}

// ---------- the New / Edit dialog ----------

struct Dlg {
    content: Rid,
    job: Option<Job>,
    users: Vec<String>,
    syncing: bool,
    saving: bool,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn d(name: &str) -> Rid {
    let c = DLG.with(|d| d.borrow().as_ref().map(|x| x.content)).unwrap_or(R_INVALID_ID);
    find(c, name)
}

fn syncing() -> bool {
    DLG.with(|d| d.borrow().as_ref().is_some_and(|x| x.syncing))
}

fn set_syncing(on: bool) {
    DLG.with(|d| {
        if let Some(x) = d.borrow_mut().as_mut() {
            x.syncing = on;
        }
    });
}

/// The builder's five fields from the schedule (empty for a @macro).
fn fields_from_schedule() {
    let s = ui::input_text(d("cd.schedule"));
    let parts: Vec<&str> = s.split_whitespace().collect();
    set_syncing(true);
    for i in 0..5 {
        let v = if parts.len() == 5 { parts[i] } else { "" };
        ui::set_input_text(d(&format!("cd.f{i}")), v);
    }
    set_syncing(false);
}

fn schedule_from_fields() {
    let parts: Vec<String> = (0..5).map(|i| ui::input_text(d(&format!("cd.f{i}"))).trim().to_string()).map(|v| if v.is_empty() { "*".into() } else { v.replace(' ', "") }).collect();
    set_syncing(true);
    ui::set_input_text(d("cd.schedule"), &parts.join(" "));
    set_syncing(false);
    preview();
}

fn preview() {
    let expr = ui::input_text(d("cd.schedule")).split_whitespace().collect::<Vec<_>>().join(" ");
    // the preset buttons: the one of this schedule is marked
    let presets = d("cd.presets");
    let n = unsafe { Rwidget_get_child_count(presets) };
    for i in 0..n {
        let b = unsafe { Rwidget_get_child(presets, i) };
        let on = cr::PRESETS.get(i as usize).is_some_and(|p| p.1 == expr);
        ui::set_attr(b, "Style", if on { "Primary" } else { "Flat" });
    }
    let el = d("cd.preview");
    if expr.is_empty() {
        ui::set_text(el, "");
        return;
    }
    let describe = cr::describe(&expr);
    let status = bar::status();
    let text = if expr.eq_ignore_ascii_case("@reboot") {
        Ok("runs when the server boots".to_string())
    } else {
        match cr::parse(&expr) {
            Err(e) => Err(e),
            Ok(_) => {
                let next = cr::next_runs(&expr, status.info.tz_offset, super::services::linux::now_ms(), 3);
                Ok(if next.is_empty() { "never runs".into() } else { format!("next: {}", next.iter().map(|t| super::services::linux::clock_text(*t, status.info.tz_offset)).collect::<Vec<_>>().join(", ")) })
            }
        }
    };
    match text {
        Ok(t) => {
            ui::set_attr(el, "Class", "");
            ui::set_text(el, &if describe.is_empty() { t } else { format!("{describe} · {t}") });
        }
        Err(e) => {
            ui::set_attr(el, "Class", "bad");
            ui::set_text(el, &e);
        }
    }
}

fn dialog(job: Option<Job>) {
    dialog_seeded(job, None, false)
}

/// Opens Cron Jobs on a machine (a saved server id) with a new job filled in: the SSH menu's Help panel ("Schedule
/// with cron"). It connects first when needed.
pub fn new_job_on(machine: &str, name: &str, command: &str) {
    crate::show_view("cron");
    bar::select(machine);
    let seed = Job { file: String::new(), line: 0, raw: String::new(), enabled: true, schedule: "0 2 * * *".into(), user: None, command: command.to_string(), name: name.chars().take(60).collect(), name_line: None };
    if bar::connected() {
        return dialog_seeded(None, Some(seed), false);
    }
    bar::connect_id(
        machine,
        None,
        Box::new(move |ok| {
            if ok {
                bar::render_all();
                refresh();
                if bar::status().info.crontab {
                    rt::later(0.0, move || dialog_seeded(None, Some(seed), false));
                } else {
                    crate::views::toast_error("This server has no crontab command. Install cron first (e.g. apt install cron, or dnf install cronie).");
                }
            }
        }),
    );
}

/// The dialog; `seed`: a new job filled from another one (Duplicate: `copy`, its name gets "(copy)") or from the SSH
/// Help panel.
fn dialog_seeded(job: Option<Job>, seed: Option<Job>, copy: bool) {
    let system = is_system();
    let fill = job.clone().or(seed.clone());
    let content = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("cron-dialog.xml").to_string_lossy()).as_ptr()) };
    let me = bar::status().info.user;
    let mut users: Vec<String> = Vec::new();
    if let Some(u) = job.as_ref().and_then(|j| j.user.clone()) {
        users.push(u);
    }
    for u in st(|s| s.data.as_ref().map(|d| d.users.clone())).unwrap_or_else(|| vec![me.clone(), "root".into()]) {
        if !users.contains(&u) {
            users.push(u);
        }
    }
    DLG.with(|x| *x.borrow_mut() = Some(Dlg { content, job: job.clone(), users: users.clone(), syncing: false, saving: false }));
    ui::set_attr(content, "Width", &widgets::fit_width(620.0).to_string());
    ui::set_attr(d("cd.scroll"), "Height", &(widgets::window_size().1 - 230.0).clamp(200.0, 560.0).to_string());
    ui::set_text(d("cd.title"), if job.is_some() { "Edit cron job" } else if seed.is_some() && copy { "New cron job (a copy)" } else { "New cron job" });
    ui::visible(d("cd.user.field"), system);
    let cur_user = fill.as_ref().and_then(|j| j.user.clone()).unwrap_or_else(|| "root".into());
    widgets::combo_set(d("cd.user"), &users, users.iter().position(|u| *u == cur_user).unwrap_or(0) as i32);
    let seed_name = seed.as_ref().map(|j| if j.name.is_empty() || !copy { j.name.clone() } else { format!("{} (copy)", j.name) });
    ui::set_input_text(d("cd.name"), &seed_name.unwrap_or_else(|| job.as_ref().map(|j| j.name.clone()).unwrap_or_default()));
    ui::set_input_text(d("cd.schedule"), fill.as_ref().map(|j| j.schedule.as_str()).unwrap_or("0 2 * * *"));
    ui::set_input_text(d("cd.command"), fill.as_ref().map(|j| j.command.as_str()).unwrap_or(""));
    widgets::set_checked(d("cd.enabled"), fill.as_ref().is_none_or(|j| j.enabled));
    let presets = d("cd.presets");
    for (label, expr) in cr::PRESETS {
        let b = ui::add_xml(presets, &format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}"/>"#, esc(label), esc(expr)));
        widgets::on_click(b, move || {
            set_syncing(true);
            ui::set_input_text(d("cd.schedule"), expr);
            set_syncing(false);
            fields_from_schedule();
            preview();
        });
    }
    let source = source_now();
    let target = if system { format!("Saved in {}.", job.as_ref().map(|j| j.file.clone()).unwrap_or_else(|| cr::NEW_SYSTEM_FILE.into())) } else { format!("Saved in the crontab of {}.", source.trim_start_matches("user:")) };
    ui::set_text(d("cd.target"), &target);
    fields_from_schedule();
    preview();
    ui::on_text_changed(d("cd.schedule"), |_| {
        if !syncing() {
            fields_from_schedule();
            preview();
        }
    });
    for i in 0..5 {
        ui::on_text_changed(d(&format!("cd.f{i}")), |_| {
            if !syncing() {
                schedule_from_fields();
            }
        });
    }
    widgets::on_click(d("cd.cancel"), move || widgets::close(content, 0));
    widgets::on_click(d("cd.save"), save);
    ui::on_text_committed(d("cd.command"), |_| save());
    unsafe { Rwidget_focus(if job.is_some() { d("cd.command") } else { d("cd.name") }) };
    unsafe { Rdialog_run(app::window(), content) };
    DLG.with(|x| *x.borrow_mut() = None);
}

fn save() {
    let Some((content, job, users, saving)) = DLG.with(|x| x.borrow().as_ref().map(|d| (d.content, d.job.clone(), d.users.clone(), d.saving))) else { return };
    if saving {
        return;
    }
    let system = is_system();
    let input = JobInput {
        name: ui::input_text(d("cd.name")),
        schedule: ui::input_text(d("cd.schedule")),
        command: ui::input_text(d("cd.command")),
        user: if system { users.get(widgets::combo_get(d("cd.user")).max(0) as usize).cloned() } else { None },
        enabled: widgets::checked(d("cd.enabled")),
    };
    // checked here first, so a mistake shows at once
    if let Err(e) = cr::job_line(&input.schedule, input.user.as_deref(), &input.command, system) {
        return ui::set_text(d("cd.error"), &e);
    }
    DLG.with(|x| {
        if let Some(dl) = x.borrow_mut().as_mut() {
            dl.saving = true;
        }
    });
    rowfx::spin(content, "cd.save", "Saving…");
    ui::set_text(d("cd.error"), "");
    let source = source_now();
    let editing = job.is_some();
    widgets::task(
        &bar::selected(),
        move |h| match &job {
            Some(j) => change(h, &source, job_file(j).as_deref(), &|lines, with_user| cr::update(lines, j, &input, with_user)),
            None => change(h, &source, None, &|lines, with_user| cr::add(lines, &input, with_user)),
        },
        move |r| {
            DLG.with(|x| {
                if let Some(dl) = x.borrow_mut().as_mut() {
                    dl.saving = false;
                }
            });
            rowfx::spun("cd.save", r.is_ok());
            match r {
                Ok(()) => {
                    widgets::close(content, 1);
                    crate::views::motion::toast_ok(if editing { "Job saved" } else { "Job added" });
                    refresh();
                }
                Err(e) => {
                    if DLG.with(|x| x.borrow().is_some()) {
                        ui::set_text(d("cd.error"), &e);
                    } else {
                        crate::views::toast_error(&e);
                    }
                }
            }
        },
    );
}
