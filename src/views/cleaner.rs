//! The Build cleaner menu (ui/cleaner.xml; the work is crate::cleaner): presets (saved settings, the last used
//! opens again, a schedule each), the settings (folders, days, kinds, extras), Scan on a thread, then what was found
//! as lists with a tick on every folder - by project or by kind, with the global caches, Docker and system logs in
//! sections of their own and what was skipped with the reason - filters, sorting, and the total of what is ticked.
//!
//! Ticks are the shared bulk selection (src/views/bulk.rs, list "cleaner.items"); a project's, a section's or a
//! kind's own checkbox ticks all its rows. Delete opens the bulk confirmation, which needs HAPUS typed, shows the
//! count and the total, runs the items one after the other with Cancel between them and sums up; the run's log
//! (every path with its size, every partial failure) is saved under the data folder and "Open log" shows it.
use crate::app;
use crate::cleaner::{self, delete, presets::Preset, schedule, Found, Item, Section, KINDS};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::bulk;
use crate::views::sql::sqlui::kit::{self, Step};
use raven::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const BULK: &str = "cleaner.items";
/// rows drawn at most (the filter narrows the rest)
const MAX_ROWS: usize = 400;

#[derive(Default)]
struct St {
    root: Rid,
    bound: bool,
    presets: Vec<Preset>,
    /// the preset being edited (the form below the presets bar)
    preset: Preset,
    found: Option<Found>,
    scanning: Option<Arc<AtomicBool>>,
    query: String,
    kind_filter: String,
    kind_options: Vec<String>,
    by_name: bool,
    by_kind: bool,
    /// group key -> expanded (set by a click; else the default)
    expanded: HashMap<String, bool>,
    /// the rows of each drawn group / kind (their own checkbox ticks them)
    groups: Vec<Vec<String>>,
    /// the end of the last deletion: (what it did, the log)
    result: Option<(String, String, bool)>,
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
        R_INVALID_ID
    } else {
        find(r, name)
    }
}

/// The run of a deletion in progress: its log and what it freed so far (the worker's thread writes them).
struct Run {
    log: Arc<delete::RunLog>,
    freed: Arc<AtomicU64>,
    partly: Arc<AtomicU64>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

fn bind() {
    if st(|s| std::mem::replace(&mut s.bound, true)) {
        return;
    }
    kit::init();
    rt::on("cl.scan", scan);
    rt::on("cl.stop", || {
        if let Some(c) = st(|s| s.scanning.clone()) {
            c.store(true, Ordering::Relaxed);
        }
    });
    rt::on("cl.addroot", || {
        let text = ui::input_text(w("cl.rootin"));
        add_root(&text);
    });
    rt::on("cl.browse", || {
        let start = st(|s| s.preset.roots.last().cloned()).unwrap_or_else(|| crate::store::home().to_string_lossy().into_owned());
        if let Some(p) = super::pick_folder("Folder of projects", &start) {
            add_root(&p);
        }
    });
    rt::on_arg("cl.rmroot", |i, _| {
        if let Ok(i) = i.parse::<usize>() {
            st(|s| {
                if i < s.preset.roots.len() {
                    s.preset.roots.remove(i);
                }
            });
            render_roots();
        }
    });
    rt::on("cl.save", save_current);
    rt::on("cl.saveas", save_as);
    rt::on("cl.delpreset", delete_preset);
    rt::on("cl.schedule", schedule_dialog);
    rt::on_arg("cl.gtick", |i, sender| {
        let on = sender == R_INVALID_ID || unsafe { Rcheckbox_is_checked(sender) } != 0;
        let ids = st(|s| s.groups.get(i.parse::<usize>().unwrap_or(usize::MAX)).cloned()).unwrap_or_default();
        bulk::set_many(BULK, &ids, on, true);
    });
    rt::on_arg("cl.gfold", |key, _| {
        let open = is_expanded(key);
        st(|s| s.expanded.insert(key.to_string(), !open));
        render_list();
    });
    rt::on("cl.openlog", open_log);
    rt::on("cl.sudo", || {
        if crate::sudo::ask("Docker on this machine is root's: type your sudo password to reach it.") {
            scan();
        }
    });
    register_bulk();
    super::responsive::on_width(|_| {
        if root() != R_INVALID_ID && app::with(|a| a.view == "cleaner") {
            render_list();
        }
    });
}

pub fn show(host: Rid) {
    bind();
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        let r = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("cleaner.xml").to_string_lossy()).as_ptr()) };
        unsafe { Rwidget_add_child(host, r) };
        st(|s| s.root = r);
        load_presets();
        kit::on_combo(w("cl.preset"), |i| {
            let p = st(|s| s.presets.get(i.max(0) as usize).cloned());
            if let Some(p) = p {
                cleaner::presets::set_last_used(&p.id);
                st(|s| s.preset = p);
                fill_form();
            }
        });
        ui::on_text_committed(w("cl.rootin"), |t| add_root(&t));
        ui::on_text_changed(w("cl.q"), |q| {
            st(|s| s.query = q.trim().to_lowercase());
            render_list();
        });
        kit::on_combo(w("cl.kindf"), |i| {
            st(|s| s.kind_filter = s.kind_options.get(i.max(0) as usize).cloned().unwrap_or_default());
            render_list();
        });
        kit::on_combo(w("cl.sort"), |i| {
            st(|s| s.by_name = i == 1);
            render_list();
        });
        kit::on_combo(w("cl.group"), |i| {
            st(|s| s.by_kind = i == 1);
            render_list();
        });
        bulk::keys(BULK, w("cl.scroll"));
        fill_form();
    }
    render_list();
}

/// The top bar's "+ New preset".
pub fn action() {
    let Some(name) = super::prompt("New preset", "Its name (the settings start from the defaults).", "") else { return };
    let p = Preset { name: name.trim().to_string(), ..Preset::default() };
    match cleaner::presets::save(&p) {
        Ok(p) => {
            cleaner::presets::set_last_used(&p.id);
            st(|s| s.preset = p);
            load_presets();
            fill_form();
        }
        Err(e) => super::toast_error(&e),
    }
}

// ---------- presets and the form ----------

fn load_presets() {
    let mut list = cleaner::presets::list();
    if list.is_empty() {
        if let Ok(p) = cleaner::presets::save(&Preset::default()) {
            list.push(p);
        }
    }
    let current = st(|s| s.preset.id.clone());
    let want = if current.is_empty() { cleaner::presets::last_used().unwrap_or_default() } else { current };
    let idx = list.iter().position(|p| p.id == want).unwrap_or(0);
    let names: Vec<String> = list.iter().map(|p| if p.schedule.trim().is_empty() { p.name.clone() } else { format!("{}  \u{f017}", p.name) }).collect();
    let chosen = list.get(idx).cloned().unwrap_or_default();
    let fresh = st(|s| s.preset.id != chosen.id);
    st(|s| {
        s.presets = list;
        if fresh {
            s.preset = chosen;
        }
    });
    let combo = w("cl.preset");
    if combo != R_INVALID_ID {
        kit::fill_combo(combo, &names, idx as i32);
    }
}

/// The preset into the form.
fn fill_form() {
    let p = st(|s| s.preset.clone());
    if root() == R_INVALID_ID {
        return;
    }
    ui::set_input_text(w("cl.days"), &p.days.to_string());
    let set = |n: &str, on: bool| unsafe { Rcheckbox_set_checked(w(n), on as i32) };
    set("cl.incr", p.incremental);
    set("cl.caches", p.caches);
    set("cl.docker", p.docker);
    set("cl.dunused", p.docker_unused);
    set("cl.logs", p.logs);
    unsafe { Rcombo_box_set_selected(w("cl.jmode"), if p.journal_mode == "time" { 1 } else { 0 }) };
    ui::set_input_text(w("cl.jval"), &p.journal_value);
    set("cl.t.tmp", p.temp.tmp);
    set("cl.t.root", p.temp.tmp_root);
    set("cl.t.app", p.temp.app_cache);
    set("cl.t.trash", p.temp.trash);
    set("cl.t.pkg", p.temp.packages);
    set("cl.t.dev", p.temp.dev);
    ui::set_input_text(w("cl.t.days"), &p.temp.tmp_days.to_string());
    let kinds = w("cl.kinds");
    ui::clear(kinds);
    let mut xml = String::new();
    for k in KINDS {
        xml.push_str(&format!(
            r#"<Checkbox Name="cl.k:{}" Text="{}" Checked="{}" Tooltip="{}" MinHeight="32"/>"#,
            k.key(),
            esc(k.label()),
            p.kinds.iter().any(|x| x == k.key()),
            esc(&format!("{} · rebuild: {}", k.key(), k.rebuild()))
        ));
    }
    ui::add_xml(kinds, &format!(r#"<WrapBox Spacing="10">{xml}</WrapBox>"#));
    render_roots();
    update_status();
}

/// The form into the preset (the folders are kept as they are edited).
fn read_form() -> Preset {
    let mut p = st(|s| s.preset.clone());
    if root() == R_INVALID_ID {
        return p;
    }
    let checked = |n: &str| unsafe { Rcheckbox_is_checked(w(n)) } != 0;
    p.days = ui::input_text(w("cl.days")).trim().parse().unwrap_or(0);
    p.incremental = checked("cl.incr");
    p.caches = checked("cl.caches");
    p.docker = checked("cl.docker");
    p.docker_unused = checked("cl.dunused");
    p.logs = checked("cl.logs");
    p.journal_mode = if unsafe { Rcombo_box_get_selected(w("cl.jmode")) } == 1 { "time".into() } else { "size".into() };
    p.journal_value = ui::input_text(w("cl.jval")).trim().to_string();
    p.temp.tmp = checked("cl.t.tmp");
    p.temp.tmp_root = checked("cl.t.root");
    p.temp.app_cache = checked("cl.t.app");
    p.temp.trash = checked("cl.t.trash");
    p.temp.packages = checked("cl.t.pkg");
    p.temp.dev = checked("cl.t.dev");
    p.temp.tmp_days = ui::input_text(w("cl.t.days")).trim().parse().unwrap_or(p.temp.tmp_days);
    p.kinds = KINDS.iter().filter(|k| checked(&format!("cl.k:{}", k.key()))).map(|k| k.key().to_string()).collect();
    st(|s| s.preset = p.clone());
    p
}

fn render_roots() {
    let host = w("cl.roots");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    let roots = st(|s| s.preset.roots.clone());
    if roots.is_empty() {
        ui::add_xml(host, r#"<Label Class="muted" Wrap="true" Text="No folder yet: add the folder that holds your projects. Each folder in it is a project; folders whose name starts with _ are left alone."/>"#);
    }
    for (i, r) in roots.iter().enumerate() {
        ui::add_xml(
            host,
            &format!(r#"<HBox Spacing="6"><Label Text="&#xf07b;" Class="dim" Slot.VAlign="Center"/><Label Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="✕" Style="Flat" Tooltip="Remove this folder from the preset" OnClicked="cl.rmroot:{i}"/></HBox>"#, esc(r)),
        );
    }
}

fn add_root(text: &str) {
    let t = text.trim();
    if t.is_empty() {
        return;
    }
    let path = cleaner::presets::expand(t);
    if let Err(e) = cleaner::scan::check_root(std::path::Path::new(&path), &crate::store::home()) {
        super::toast_error(&e);
        return;
    }
    let real = std::fs::canonicalize(&path).map(|p| p.to_string_lossy().into_owned()).unwrap_or(path);
    st(|s| {
        if !s.preset.roots.contains(&real) {
            s.preset.roots.push(real);
        }
    });
    ui::set_input_text(w("cl.rootin"), "");
    render_roots();
}

fn update_status() {
    let p = st(|s| s.preset.clone());
    let sched = if p.schedule.trim().is_empty() {
        String::new()
    } else {
        let last = cleaner::presets::last_run(&p.id).and_then(|r| r["message"].as_str().map(|m| format!(" · last: {m}"))).unwrap_or_default();
        format!("\u{f017} {}, {}{last}", schedule::describe(&p.schedule), if p.schedule_delete { "deletes" } else { "preview only" })
    };
    ui::set_text(w("cl.sched"), &sched);
}

fn save_current() {
    let p = read_form();
    match cleaner::presets::save(&p) {
        Ok(p) => {
            cleaner::presets::set_last_used(&p.id);
            st(|s| s.preset = p);
            load_presets();
            super::toast("Preset saved.");
        }
        Err(e) => super::toast_error(&e),
    }
}

fn save_as() {
    let p = read_form();
    let Some(name) = super::prompt("Save as a new preset", "Its name.", &format!("{} (copy)", p.name)) else { return };
    let p = Preset { id: String::new(), name: name.trim().to_string(), schedule: String::new(), schedule_delete: false, schedule_caches: false, schedule_docker: false, schedule_logs: false, ..p };
    match cleaner::presets::save(&p) {
        Ok(p) => {
            cleaner::presets::set_last_used(&p.id);
            st(|s| s.preset = p);
            load_presets();
            fill_form();
            super::toast("Preset saved.");
        }
        Err(e) => super::toast_error(&e),
    }
}

fn delete_preset() {
    let p = st(|s| s.preset.clone());
    if !ui::confirm(app::window(), "Delete preset", &format!("Delete the preset \"{}\"{}? Nothing on the disk is touched.", p.name, if p.schedule.is_empty() { "" } else { " and its schedule" })) {
        return;
    }
    if let Err(e) = schedule::remove(&crate::views::sql::sqlcore::tasks::systemd::Units::user(), &p.id) {
        super::toast_error(&e);
    }
    cleaner::presets::delete(&p.id);
    st(|s| s.preset = Preset::default());
    load_presets();
    fill_form();
}

// ---------- the schedule ----------

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WHEN: [&str; 4] = ["Not scheduled", "Every day at", "Every week on", "Custom (systemd OnCalendar)"];

fn schedule_dialog() {
    use crate::views::sql::sqlcore::tasks::systemd;
    let p = read_form();
    if let Err(e) = p.check() {
        super::toast_error(&e);
        return;
    }
    let (preset, time, day) = systemd::parse_preset(&p.schedule);
    let when = if p.schedule.trim().is_empty() {
        0
    } else {
        match preset.as_str() {
            "daily" => 1,
            "weekly" => 2,
            _ => 3,
        }
    };
    let extra = |name: &str, text: &str, on: bool, allowed: bool, why: &str| {
        format!(
            r#"<HBox Spacing="4"><Checkbox Name="{name}" Text="" Checked="{}" Enabled="{allowed}" Tooltip="{}" MinHeight="32"/><Label Class="{}" Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>"#,
            on && allowed,
            esc(why),
            if allowed { "" } else { "muted" },
            esc(text)
        )
    };
    let body = format!(
        r#"<Label Class="muted" Wrap="true" Text="{}"/>
<WrapBox Spacing="10">{}<VBox Name="clsd.time-box" Spacing="3"><Label Class="dim" Text="Time (HH:MM)"/><TextInput Name="clsd.time" Text="{}" Width="90"/></VBox><VBox Name="clsd.day-box" Spacing="3"><Label Class="dim" Text="Day"/>{}</VBox></WrapBox>
<VBox Name="clsd.raw-box" Spacing="3"><Label Class="dim" Text="OnCalendar (e.g. Sun *-*-* 03:00:00)"/><TextInput Name="clsd.raw" Text="{}" Width="300"/></VBox>
<Label Text="What the scheduled run does" TextSize="14"/>
<HBox Spacing="4"><Checkbox Name="clsd.delete" Text="" Checked="{}" MinHeight="32"/><Label Text="Delete what it finds (deleting is permanent)" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>
<VBox Spacing="3"><Label Class="dim" Wrap="true" Text="To let it delete, type HAPUS. Without it, every run only writes a report of what it would delete."/><TextInput Name="clsd.word" Placeholder="HAPUS" Width="160"/></VBox>
{}{}{}{}
<Label Class="muted" Wrap="true" Text="A systemd --user timer runs it (Persistent: a run missed while the computer was off happens at the next start). Each run saves a report and sends a desktop notification; Background tasks shows the last one. Docker, system logs and global caches are deleted only when ticked here; system logs only where sudo needs no password."/>"#,
        esc(&format!("Preset \"{}\" · {}", p.name, if p.roots.is_empty() { "no folders".to_string() } else { p.roots.join(", ") })),
        kit::field("When", &kit::combo_xml("clsd.when", &WHEN, when, r#"Width="230""#)),
        esc(&time),
        kit::combo_xml("clsd.day", &DAYS, DAYS.iter().position(|d| *d == day).unwrap_or(6), r#"Width="90""#),
        esc(if when == 3 { &p.schedule } else { "" }),
        p.schedule_delete,
        extra("clsd.caches", "Also delete the global caches", p.schedule_caches, p.caches, "Only when the preset includes the global caches"),
        extra("clsd.docker", "Also delete Docker / Podman images and build cache", p.schedule_docker, p.docker, "Only when the preset includes Docker"),
        extra("clsd.logs", "Also vacuum the journal and delete old log files", p.schedule_logs, p.logs, "Only when the preset includes system logs"),
        extra("clsd.tempsudo", "Also delete root's temp files and package caches", p.schedule_temp_sudo, p.temp.tmp_root || p.temp.packages, "Only when the preset includes them; where sudo needs no password"),
    );
    fn sync(c: Rid) {
        let w = kit::combo(c, "clsd.when");
        ui::visible(find(c, "clsd.time-box"), w == 1 || w == 2);
        ui::visible(find(c, "clsd.day-box"), w == 2);
        ui::visible(find(c, "clsd.raw-box"), w == 3);
    }
    let base = p.clone();
    let saved: std::rc::Rc<RefCell<Option<Preset>>> = std::rc::Rc::new(RefCell::new(None));
    let out = saved.clone();
    let width = (super::responsive::width() - 24.0).clamp(300.0, 520.0) as u32;
    kit::dialog(
        "Schedule",
        width,
        &body,
        &[("ok", "Save", "primary")],
        "Cancel",
        |c| {
            sync(c);
            kit::on_combo(find(c, "clsd.when"), move |_| sync(c));
        },
        move |_, c| {
            let time = kit::text_of(c, "clsd.time");
            let day = DAYS[kit::combo(c, "clsd.day").clamp(0, 6) as usize];
            let schedule = match kit::combo(c, "clsd.when") {
                1 => systemd::preset("daily", time.trim(), ""),
                2 => systemd::preset("weekly", time.trim(), day),
                3 => kit::text_of(c, "clsd.raw").trim().to_string(),
                _ => String::new(),
            };
            if !schedule.is_empty() {
                if let Err(e) = systemd::check_calendar(&schedule) {
                    return Step::Stay(Some(e));
                }
            }
            let delete = kit::checked(c, "clsd.delete");
            if delete && kit::text_of(c, "clsd.word").trim() != "HAPUS" {
                return Step::Stay(Some("Type HAPUS to let the scheduled run delete (or untick Delete: it then only reports).".into()));
            }
            *out.borrow_mut() = Some(Preset {
                schedule,
                schedule_delete: delete,
                schedule_caches: delete && kit::checked(c, "clsd.caches"),
                schedule_docker: delete && kit::checked(c, "clsd.docker"),
                schedule_logs: delete && kit::checked(c, "clsd.logs"),
                schedule_temp_sudo: delete && kit::checked(c, "clsd.tempsudo"),
                ..base.clone()
            });
            Step::Close(1)
        },
    );
    let Some(p) = saved.borrow_mut().take() else { return };
    let p = match cleaner::presets::save(&p) {
        Ok(p) => p,
        Err(e) => return super::toast_error(&e),
    };
    st(|s| s.preset = p.clone());
    load_presets();
    update_status();
    let msg = if p.schedule.is_empty() { "Schedule removed.".to_string() } else { format!("Scheduled: {}, {}.", schedule::describe(&p.schedule), if p.schedule_delete { "deletes" } else { "report only" }) };
    // systemctl on a thread (it may wait for the user's systemd)
    std::thread::spawn(move || {
        let r = schedule::apply(&p);
        rt::post(move || match r {
            Ok(()) => super::toast(&msg),
            Err(e) => super::toast_error(&format!("The preset is saved, but its timer could not be set: {e}")),
        });
    });
}

// ---------- scanning ----------

fn scan() {
    if st(|s| s.scanning.is_some()) {
        return;
    }
    let p = read_form();
    if let Err(e) = p.check() {
        super::toast_error(&e);
        return;
    }
    if p.roots.is_empty() && !p.caches && !p.docker && !p.logs && !p.temp_on() {
        super::toast_error("Add a folder of projects (or tick an extra) first.");
        return;
    }
    if !p.id.is_empty() {
        cleaner::presets::set_last_used(&p.id);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    st(|s| {
        s.scanning = Some(cancel.clone());
        s.result = None;
    });
    scanning_ui(true, "Scanning…");
    let tracked = crate::tasks::adhoc::track("Build cleaner scan", &p.name, &p.roots.join(", "), crate::tasks::OpenTarget::new("cleaner", "", "", "Build cleaner"), true);
    std::thread::spawn(move || {
        let mut last = std::time::Instant::now();
        let found = cleaner::collect(&p, &cancel, &mut |what| {
            if tracked.cancelled() {
                cancel.store(true, Ordering::Relaxed);
            }
            if last.elapsed().as_millis() > 120 {
                last = std::time::Instant::now();
                tracked.status(what, None, "B");
                let t = what.to_string();
                rt::post(move || ui::set_text(w("cl.progress"), &t));
            }
        });
        let stopped = cancel.load(Ordering::Relaxed);
        tracked.finish(if stopped { Err("Stopped".into()) } else { Ok(()) });
        rt::post(move || scanned(found, stopped));
    });
}

fn scanning_ui(on: bool, text: &str) {
    ui::visible(w("cl.stop"), on);
    ui::visible(w("cl.bar"), on);
    unsafe { Rwidget_set_enabled(w("cl.scanbtn"), (!on) as i32) };
    ui::set_text(w("cl.progress"), text);
}

fn scanned(found: Found, stopped: bool) {
    st(|s| s.scanning = None);
    let total: u64 = found.items.iter().map(|i| i.size).sum();
    scanning_ui(false, &if stopped { format!("Stopped: {} items so far", found.items.len()) } else { format!("Found {} items, {}", found.items.len(), cleaner::fmt_size(total)) });
    // project folders start ticked (as the script deletes them all); the extras are ticked one by one
    let all: Vec<(String, String)> = found.items.iter().map(|i| (i.id.clone(), i.label.clone())).collect();
    let ids: Vec<String> = all.iter().map(|a| a.0.clone()).collect();
    bulk::update(BULK, all, ids.clone());
    bulk::set_many(BULK, &ids, false, false);
    let projects: Vec<String> = found.items.iter().filter(|i| i.section == Some(Section::Project)).map(|i| i.id.clone()).collect();
    bulk::set_many(BULK, &projects, true, false);
    // the kinds in the filter
    let mut options = vec![String::new()];
    let mut labels = vec!["All kinds".to_string()];
    for k in KINDS {
        if found.items.iter().any(|i| i.kind == k.key() && i.section == Some(Section::Project)) {
            options.push(k.key().into());
            labels.push(k.label().into());
        }
    }
    for (sec, label) in [(Section::Cache, "Global caches"), (Section::Temp, "Temp & caches"), (Section::Docker, "Docker"), (Section::Log, "System logs")] {
        if found.items.iter().any(|i| i.section == Some(sec)) {
            options.push(format!("#{}", sec.key()));
            labels.push(label.into());
        }
    }
    kit::fill_combo(w("cl.kindf"), &labels, 0);
    st(|s| {
        s.found = Some(found);
        s.kind_options = options;
        s.kind_filter.clear();
        s.expanded.clear();
    });
    // on a phone the settings fold away to show the results
    if super::responsive::narrow() {
        unsafe { Rexpander_set_expanded(w("cl.settings"), 0) };
    }
    render_list();
}

// ---------- the lists ----------

fn matches(i: &Item, q: &str, kind: &str) -> bool {
    let kind_ok = kind.is_empty() || (kind.starts_with('#') && i.section.map(|s| s.key()) == Some(&kind[1..])) || (i.kind == kind && i.section == Some(Section::Project));
    kind_ok && (q.is_empty() || [&i.label, &i.project, &i.kind, &i.path, &i.note].iter().any(|t| t.to_lowercase().contains(q)))
}

fn is_expanded(key: &str) -> bool {
    st(|s| s.expanded.get(key).copied()).unwrap_or(true)
}

/// One group: its key, title, subtitle and rows.
struct Group {
    key: String,
    title: String,
    sub: String,
    rows: Vec<Item>,
}

fn groups_of(items: &[Item], by_kind: bool, by_name: bool) -> Vec<Group> {
    let mut map: BTreeMap<String, Group> = BTreeMap::new();
    let roots: HashSet<&str> = items.iter().filter(|i| i.section == Some(Section::Project)).map(|i| i.root.as_str()).collect();
    for i in items {
        let (key, title, sub) = match i.section {
            Some(Section::Project) if by_kind => {
                let k = i.kind_enum();
                (format!("k:{}", i.kind), k.map(|k| k.label().to_string()).unwrap_or_else(|| i.kind.clone()), k.map(|k| format!("rebuild: {}", k.rebuild())).unwrap_or_default())
            }
            Some(Section::Project) => (format!("p:{}\u{1}{}", i.root, i.project), i.project.clone(), if roots.len() > 1 { i.root.clone() } else { String::new() }),
            Some(Section::Cache) => ("s:cache".into(), "Global caches".into(), "rebuilt automatically by their tools when needed".into()),
            Some(Section::Temp) => {
                let (title, sub) = temp_kind(&i.kind);
                (format!("s:t:{}", i.kind), title.to_string(), sub.to_string())
            }
            Some(Section::Docker) => ("s:docker".into(), "Docker & Podman".into(), "deleted through the engine; pulled or built again when needed".into()),
            Some(Section::Log) => ("s:log".into(), "System logs".into(), "needs the sudo password".into()),
            None => continue,
        };
        map.entry(key.clone()).or_insert(Group { key, title, sub, rows: Vec::new() }).rows.push(i.clone());
    }
    let mut v: Vec<Group> = map.into_values().collect();
    for g in v.iter_mut() {
        if by_name {
            g.rows.sort_by(|a, b| a.label.cmp(&b.label));
        } else {
            g.rows.sort_by(|a, b| b.size.cmp(&a.size).then(a.label.cmp(&b.label)));
        }
    }
    // projects first, then the sections
    v.sort_by(|a, b| {
        let sa = a.key.starts_with("s:");
        let sb = b.key.starts_with("s:");
        let size = |g: &Group| g.rows.iter().map(|i| i.size).sum::<u64>();
        sa.cmp(&sb).then_with(|| if sa { a.key.cmp(&b.key) } else if by_name { a.title.to_lowercase().cmp(&b.title.to_lowercase()) } else { size(b).cmp(&size(a)) })
    });
    v
}

/// The title and the word under it of a group of temp items (src/cleaner/temp.rs's kinds).
fn temp_kind(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "tmp" => ("Temp files", "your old files in /tmp and /var/tmp that no process has open"),
        "tmp-root" => ("Root's temp files", "needs the sudo password"),
        "appcache" => ("Application caches", "made again by each application when needed"),
        "trash" => ("Trash", "deleted for good"),
        "pkgcache" => ("Package caches", "downloaded packages; needs the sudo password"),
        "devcache" => ("Developer tool caches", "made again by the tools when needed"),
        _ => ("Temp & caches", ""),
    }
}

fn row_xml(i: &Item) -> String {
    let files = match i.files {
        0 => String::new(),
        1 => "1 file".to_string(),
        n => format!("{} files", cleaner::fmt_count(n)),
    };
    let what = match i.section {
        Some(Section::Project) => format!("{} · {}", i.kind, i.note),
        _ => i.note.clone(),
    };
    format!(
        r#"<HBox Spacing="8" Slot.Padding="0,2">{check}<VBox Spacing="1" Slot.Fill="1" Slot.VAlign="Center"><Label Text="{label}" Wrap="true" Tooltip="{path}"/><Label Class="muted" Text="{what}" Wrap="true"/></VBox><VBox Spacing="1" Slot.VAlign="Center"><Label Text="{size}" Slot.HAlign="Right"/><Label Class="muted" Text="{files}" Slot.HAlign="Right"/></VBox></HBox>"#,
        check = bulk::check_xml(BULK, &i.id),
        label = esc(&i.label),
        path = esc(&i.path),
        what = esc(&what),
        size = esc(&cleaner::fmt_size(i.size)),
        files = esc(&files),
    )
}

fn render_list() {
    let host = w("cl.list");
    if host == R_INVALID_ID {
        return;
    }
    let (found, query, kind, by_kind, by_name, result, scanning) = st(|s| (s.found.clone(), s.query.clone(), s.kind_filter.clone(), s.by_kind, s.by_name, s.result.clone(), s.scanning.is_some()));
    ui::clear(host);
    let mut x = String::new();
    if let Some((text, log, ok)) = &result {
        x.push_str(&format!(
            r#"<Border Class="card" Padding="12"><VBox Spacing="6"><Label Class="{}" Text="{}" Wrap="true"/><WrapBox Spacing="8"><Button Text="&#xf15c;  Open log" OnClicked="cl.openlog"/><Label Class="muted" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox></VBox></Border>"#,
            if *ok { "good" } else { "warn" },
            esc(text),
            esc(log)
        ));
    }
    let Some(found) = found else {
        ui::visible(w("cl.summary"), false);
        if !scanning {
            x.push_str(r#"<Label Class="muted" Wrap="true" Text="Choose the folders of your projects, the kinds and the extras, then Scan. Nothing is deleted before you tick it, press Delete and type HAPUS."/>"#);
        }
        ui::add_xml(host, &format!(r#"<VBox Spacing="10">{x}</VBox>"#));
        return;
    };
    ui::visible(w("cl.summary"), true);
    for n in &found.notes {
        if let Some(m) = n.strip_prefix("sudo:") {
            x.push_str(&format!(r#"<WrapBox Spacing="8"><Label Class="warn" Wrap="true" Text="{}"/><Button Text="Type the sudo password" OnClicked="cl.sudo"/></WrapBox>"#, esc(&format!("⚠ {m}"))));
        } else {
            x.push_str(&format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("⚠ {n}"))));
        }
    }
    let shown: Vec<Item> = found.items.iter().filter(|i| matches(i, &query, &kind)).cloned().collect();
    bulk::update(BULK, found.items.iter().map(|i| (i.id.clone(), i.label.clone())).collect(), shown.iter().map(|i| i.id.clone()).collect());
    // totals of what is ticked
    let ticked: HashSet<String> = bulk::selected(BULK).into_iter().collect();
    let sel: Vec<&Item> = found.items.iter().filter(|i| ticked.contains(&i.id)).collect();
    ui::set_text(
        w("cl.totals"),
        &format!(
            "Ticked: {} of {} · {} · {} files",
            sel.len(),
            found.items.len(),
            cleaner::fmt_size(sel.iter().map(|i| i.size).sum()),
            cleaner::fmt_count(sel.iter().map(|i| i.files).sum())
        ),
    );
    bulk::draw_bar(BULK, w("cl.bulkbar"));
    let mut groups_ids: Vec<Vec<String>> = Vec::new();
    // by kind: count, size, how to rebuild, and a tick for all of the kind
    let projects: Vec<&Item> = shown.iter().filter(|i| i.section == Some(Section::Project)).collect();
    if !projects.is_empty() {
        let mut rows = String::new();
        for k in KINDS {
            let of: Vec<&&Item> = projects.iter().filter(|i| i.kind == k.key()).collect();
            if of.is_empty() {
                continue;
            }
            let ids: Vec<String> = of.iter().map(|i| i.id.clone()).collect();
            let all = ids.iter().all(|i| ticked.contains(i));
            let gi = groups_ids.len();
            groups_ids.push(ids);
            rows.push_str(&format!(
                r#"<HBox Spacing="8"><Checkbox Name="cl.kt:{gi}" Text="" Checked="{all}" Tooltip="Tick every {} folder shown" OnClicked="cl.gtick:{gi}"/><VBox Spacing="1" Slot.Fill="1" Slot.VAlign="Center"><Label Text="{}" Wrap="true"/><Label Class="muted" Text="{}" Wrap="true"/></VBox><Label Text="{}" Slot.VAlign="Center"/></HBox>"#,
                esc(k.label()),
                esc(&format!("{} · {} folder{}", k.label(), of.len(), if of.len() == 1 { "" } else { "s" })),
                esc(&format!("rebuild: {}", k.rebuild())),
                esc(&cleaner::fmt_size(of.iter().map(|i| i.size).sum())),
            ));
        }
        x.push_str(&format!(r#"<Border Class="card" Padding="12"><VBox Spacing="6"><Label Class="dim" Text="By kind"/>{rows}</VBox></Border>"#));
    }
    // the groups
    let groups = groups_of(&shown, by_kind, by_name);
    let mut drawn = 0usize;
    let many = shown.len() > 60;
    for g in &groups {
        let ids: Vec<String> = g.rows.iter().map(|i| i.id.clone()).collect();
        let all = !ids.is_empty() && ids.iter().all(|i| ticked.contains(i));
        let n_ticked = ids.iter().filter(|i| ticked.contains(*i)).count();
        let gi = groups_ids.len();
        groups_ids.push(ids);
        let open = st(|s| s.expanded.get(&g.key).copied()).unwrap_or(!many || g.rows.len() <= 3);
        let size: u64 = g.rows.iter().map(|i| i.size).sum();
        let mut rows = String::new();
        if open {
            for i in &g.rows {
                if drawn >= MAX_ROWS {
                    break;
                }
                rows.push_str(&row_xml(i));
                drawn += 1;
            }
        }
        let sub = if g.sub.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(&g.sub)) };
        x.push_str(&format!(
            r#"<Border Class="card" Padding="12"><VBox Spacing="6"><HBox Spacing="8"><Checkbox Name="cl.gt:{gi}" Text="" Checked="{all}" Tooltip="Tick all of it" OnClicked="cl.gtick:{gi}"/><VBox Spacing="1" Slot.Fill="1"><Button Text="{}" Style="Flat" Tooltip="Show or hide its folders" OnClicked="cl.gfold:{}" Slot.HAlign="Left"/>{sub}</VBox><VBox Spacing="1" Slot.VAlign="Center"><Label Text="{}" TextSize="15" Slot.HAlign="Right"/><Label Class="muted" Text="{}" Slot.HAlign="Right"/></VBox></HBox>{}</VBox></Border>"#,
            esc(&format!("{}  {}", if open { "\u{f0d7}" } else { "\u{f0da}" }, g.title)),
            esc(&g.key),
            esc(&cleaner::fmt_size(size)),
            esc(&format!("{n_ticked} / {} ticked", g.rows.len())),
            if rows.is_empty() { String::new() } else { format!(r#"<VBox Spacing="4" Slot.Padding="6,0,0,0">{rows}</VBox>"#) },
        ));
    }
    if drawn >= MAX_ROWS {
        x.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Only the first {MAX_ROWS} rows are drawn: use the filter to see the others (the ticks and the totals count them all)."))));
    }
    if shown.is_empty() {
        x.push_str(r#"<Label Class="muted" Wrap="true" Text="Nothing to show: the scan found nothing here, or the filter hides it."/>"#);
    }
    // skipped, by reason
    if !found.skipped.is_empty() {
        let mut by: BTreeMap<&str, Vec<&cleaner::Skipped>> = BTreeMap::new();
        for s in &found.skipped {
            by.entry(s.reason.as_str()).or_default().push(s);
        }
        let mut body = String::new();
        for (why, list) in by {
            body.push_str(&format!(r#"<Label Class="dim" Text="{}" Wrap="true" Slot.Padding="0,4,0,0"/>"#, esc(&format!("{why} ({})", list.len()))));
            for s in list.iter().take(40) {
                let detail = if s.detail.is_empty() { String::new() } else { format!(" ({})", s.detail) };
                body.push_str(&format!(r#"<Label Class="muted" Text="{}" Wrap="true" Slot.Padding="12,0,0,0"/>"#, esc(&format!("{}{detail}", s.path))));
            }
            if list.len() > 40 {
                body.push_str(&format!(r#"<Label Class="muted" Text="and {} more" Slot.Padding="12,0,0,0"/>"#, list.len() - 40));
            }
        }
        x.push_str(&format!(r#"<Expander Name="cl.skipped" Title="{}" Expanded="false"><VBox Spacing="2" Slot.Padding="8,6,0,0">{body}</VBox></Expander>"#, esc(&format!("Skipped ({}): left alone, with the reason", found.skipped.len()))));
    }
    ui::add_xml(host, &format!(r#"<VBox Spacing="10">{x}</VBox>"#));
    st(|s| s.groups = groups_ids);
}

// ---------- deleting ----------

fn item_of(id: &str) -> Option<Item> {
    st(|s| s.found.as_ref().and_then(|f| f.items.iter().find(|i| i.id == id).cloned()))
}

fn register_bulk() {
    let delete_action = bulk::Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Permanent: nothing goes to a trash. Folders are built again by their tools (see By kind), caches and images come back when needed.")
        .typed(|_| "HAPUS".into())
        .detail(|id, _| item_of(id).map(|i| cleaner::fmt_size(i.size)))
        .notes(|ids, _| {
            let items: Vec<Item> = ids.iter().filter_map(|id| item_of(id)).collect();
            let mut v = vec![format!("{} items, {} in total, deleted for good.", items.len(), cleaner::fmt_size(items.iter().map(|i| i.size).sum()))];
            if items.iter().any(|i| i.section == Some(Section::Log) || (i.section == Some(Section::Temp) && cleaner::temp::needs_sudo(i))) {
                v.push("System logs, root's temp files and package caches are deleted as root (sudo).".into());
            }
            v
        })
        .before(|ids| {
            let logs = ids.iter().any(|id| id.starts_with("l:") || item_of(id).is_some_and(|i| i.section == Some(Section::Temp) && cleaner::temp::needs_sudo(&i)));
            if logs && !crate::sudo::is_root() && !crate::sudo::typed() {
                return crate::sudo::ask("Some of the ticked items (system logs, root's temp files, package caches) need root: type your sudo password.");
            }
            true
        })
        .run(|_| {
            let (preset, items) = st(|s| (s.preset.clone(), s.found.as_ref().map(|f| f.items.clone()).unwrap_or_default()));
            let map: HashMap<String, Item> = items.into_iter().map(|i| (i.id.clone(), i)).collect();
            let header = format!("preset: {}\nroots: {}\n", preset.name, preset.roots.join(", "));
            let log = Arc::new(delete::RunLog::create(&delete::logs_dir(), &header));
            let freed = Arc::new(AtomicU64::new(0));
            let partly = Arc::new(AtomicU64::new(0));
            *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run { log: log.clone(), freed: freed.clone(), partly: partly.clone() });
            let tracked = crate::tasks::adhoc::track("Build cleaner", "Deleting the ticked items", &preset.roots.join(", "), crate::tasks::OpenTarget::new("cleaner", "", "", "Build cleaner"), false);
            let worker: bulk::Worker = Box::new(move |id: &str, _: &bulk::Opts| {
                let Some(item) = map.get(id) else { return Err("not in the scan any more".into()) };
                tracked.status(&item.path, None, "B");
                match cleaner::delete_item(item, &preset, &log) {
                    delete::Gone::All(n) => {
                        freed.fetch_add(n, Ordering::Relaxed);
                        Ok(format!("{} freed", cleaner::fmt_size(n)))
                    }
                    delete::Gone::Partly(errs) => {
                        partly.fetch_add(1, Ordering::Relaxed);
                        Err(format!("deleted only partly: {} could not be removed (see the log)", errs.len()))
                    }
                    delete::Gone::Skipped(why) => Err(format!("skipped: {why}")),
                    delete::Gone::Failed(e) => Err(e),
                }
            });
            Ok(worker)
        });
    bulk::register(BULK, bulk::List::new("item", "items").action(delete_action).redraw(render_list).done(finished));
}

/// After a deletion: the totals into the log, the deleted items out of the lists, the result card.
fn finished(summary: &bulk::Summary) {
    let Some(run) = RUN.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let partly = run.partly.load(Ordering::Relaxed) as usize;
    let totals = delete::Totals {
        freed: run.freed.load(Ordering::Relaxed),
        deleted: summary.ok(),
        partly,
        failed: summary.failed().len().saturating_sub(partly),
        skipped: 0,
        not_run: summary.not_run.len(),
    };
    for o in summary.outcomes.iter().filter(|o| !o.ok) {
        run.log.line(&format!("NOT DONE {} ({})", o.id, o.text));
    }
    run.log.line(&totals.text());
    let gone: HashSet<String> = summary.outcomes.iter().filter(|o| o.ok).map(|o| o.id.clone()).collect();
    let ok = totals.partly == 0 && totals.failed == 0;
    st(|s| {
        if let Some(f) = s.found.as_mut() {
            f.items.retain(|i| !gone.contains(&i.id));
        }
        s.result = Some((totals.text(), run.log.path.to_string_lossy().into_owned(), ok));
    });
}

fn open_log() {
    let Some((_, path, _)) = st(|s| s.result.clone()) else { return };
    match std::fs::read_to_string(&path) {
        Ok(t) => kit::show_text(&format!("Log · {path}"), &t),
        Err(e) => super::toast_error(&format!("Cannot read {path}: {e}")),
    }
}
