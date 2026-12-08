//! The Sync tab of Settings (ui/sync.xml), the chip of the top bar (last sync, conflicts) and the actions
//! `sync.now` / `sync.open` of the palette. Runs go to a thread; the result comes back with rt::post.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::{Config, Conflicts, Group, MissingPaths, State};
use super::engine::{self, Mode, Outcome, RunError};
use super::items;
use super::merge::Choice;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::settings::local::widgets as wg;
use raven::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

#[derive(Default)]
struct St {
    built: bool,
    busy: bool,
    /// choices for the conflicts shown (by key)
    choices: BTreeMap<String, Choice>,
    /// the conflicts shown, in order (the buttons name them by index)
    shown: Vec<super::config::Conflict>,
    missing: Vec<super::config::Missing>,
    mapped: Vec<(String, String)>,
    /// server ids of the combo
    servers: Vec<String>,
    /// server ids of the Workspace files' combo (SSH servers only: the files go through SSH)
    files_servers: Vec<String>,
    /// agents whose files are being sent or got now
    files_busy: std::collections::HashSet<String>,
    filling: bool,
    narrow: Option<bool>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

/// Once at start: the actions the palette and the chip use, and the chip.
pub fn init() {
    rt::on("sync.now", || run(Mode::Sync, BTreeMap::new(), None));
    rt::on("sync.pull", || run(Mode::Pull, BTreeMap::new(), None));
    rt::on("sync.push", || run(Mode::Push, BTreeMap::new(), None));
    rt::on("sync.open", open_tab);
    let bar = w("sync.chips");
    if bar != R_INVALID_ID {
        ui::add_xml(bar, r#"<Button Name="sync.chip" Style="Flat" Text="" Metric.FontSize="12" Tooltip="Sync between machines" OnClicked="sync.open" Visibility="Collapsed"/>"#);
    }
    update_chip();
    rt::every(30.0, || {
        update_chip();
        true
    });
    crate::views::responsive::on_width(|_| {
        update_chip();
        if st(|s| s.built) {
            let narrow = crate::views::responsive::narrow();
            if st(|s| s.narrow) != Some(narrow) {
                st(|s| s.narrow = Some(narrow));
                render_conflicts();
            }
        }
    });
}

/// Settings, on its Sync tab.
pub fn open_tab() {
    crate::show_view("settings");
    let tabs = w("set.tabs");
    if tabs != R_INVALID_ID {
        ui::select_tab(tabs, 1);
    }
}

/// "5 min ago", "2 h ago", "3 days ago" from an ISO time.
pub fn ago(iso: &str) -> String {
    let Some(ms) = parse_iso(iso) else { return "never".into() };
    let secs = (crate::term::session::now_ms() - ms).max(0) / 1000;
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

fn short_ago(iso: &str) -> String {
    let Some(ms) = parse_iso(iso) else { return "–".into() };
    let secs = (crate::term::session::now_ms() - ms).max(0) / 1000;
    match secs {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// Milliseconds of "2026-11-16T06:38:05.123Z".
pub fn parse_iso(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| iso.get(r).and_then(|s| s.parse::<i64>().ok());
    let (y, mo, d, h, mi, s) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let ms = if b.len() >= 23 && b[19] == b'.' { n(20..23).unwrap_or(0) } else { 0 };
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + h * 3600 + mi * 60 + s) * 1000) + ms)
}

fn update_chip() {
    let chip = w("sync.chip");
    if chip == R_INVALID_ID {
        return;
    }
    let cfg = Config::load();
    let conflicts = Conflicts::load().items.len();
    let state = State::load();
    let busy = st(|s| s.busy);
    let failed = !state.last_ok && !state.last_at.is_empty();
    // the top bar stays clean: the chip shows only while a sync runs, with conflicts to settle, or after a failure
    // (the time of the last sync is in Settings > Sync)
    let shown = cfg.configured() && (conflicts > 0 || busy || failed);
    ui::visible(chip, shown);
    if !shown {
        return;
    }
    let (text, tip) = if busy {
        ("\u{f021} …".to_string(), "Syncing…".to_string())
    } else if conflicts > 0 {
        (format!("\u{f071} {conflicts}"), format!("{} to settle. Click: Settings > Sync", crate::views::settings::local::backup::plural(conflicts, "sync conflict")))
    } else if failed {
        ("\u{f021} !".to_string(), format!("The last sync failed: {}. Click: Settings > Sync", state.last_text))
    } else {
        (format!("\u{f021} {}", short_ago(&state.last_at)), format!("Last sync {} ({}). Click: Settings > Sync", ago(&state.last_at), cfg.target_label()))
    };
    ui::set_text(chip, &text);
    ui::set_attr(chip, "Tooltip", &tip);
}

// ---------- the tab ----------

/// Builds the tab into `host` (Settings builds it the first time it shows).
pub fn build(host: Rid) {
    if host == R_INVALID_ID || st(|s| s.built) {
        return;
    }
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("sync.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.built = true);
    rt::on("sync.transport", || {
        if !st(|s| s.filling) {
            transport_rows();
        }
    });
    rt::on("sync.browse", || {
        let start = ui::input_text(w("sync.folder"));
        if let Some(p) = crate::views::pick_folder("Folder to sync through", &start) {
            ui::set_input_text(w("sync.folder"), &p);
        }
    });
    rt::on("sync.save", save_form);
    rt::on("sync.files-save", save_files_form);
    rt::on("sync.projects-add", || {
        let mut rows = read_project_rows();
        rows.push((String::new(), String::new(), String::new()));
        render_project_rows(&rows);
    });
    rt::on_arg("sync.projects-del", |i, _| {
        let mut rows = read_project_rows();
        if let Some(i) = i.parse::<usize>().ok().filter(|i| *i < rows.len()) {
            rows.remove(i);
        }
        render_project_rows(&rows);
    });
    rt::on_arg("sync.projects-browse", |i, _| {
        let field = w(&format!("sync.p-local:{i}"));
        if let Some(dir) = crate::views::pick_folder("Projects folder on this machine", &ui::input_text(field)) {
            ui::set_input_text(field, &dir);
        }
    });
    rt::on("sync.files-ignore-default", || ui::set_editor_text(w("sync.files-ignore"), super::config::DEFAULT_FILES_IGNORE));
    rt::on("sync.revert", || {
        load_form();
        crate::views::toast("Sync settings put back as saved");
    });
    rt::on("sync.groups", || {
        if !st(|s| s.filling) {
            save_groups();
        }
    });
    rt::on_arg("sync.pick", |arg, _| {
        let Some((i, c)) = arg.split_once(':') else { return };
        let (Ok(i), Some(c)) = (i.parse::<usize>(), Choice::parse(c)) else { return };
        if let Some(k) = st(|s| s.shown.get(i).map(|c| c.key.clone())) {
            st(|s| s.choices.insert(k, c));
            render_conflicts();
        }
    });
    rt::on_arg("sync.all", |c, _| {
        let Some(c) = Choice::parse(c) else { return };
        st(|s| {
            let keys: Vec<String> = s.shown.iter().map(|x| x.key.clone()).collect();
            for k in keys {
                s.choices.insert(k, c);
            }
        });
        render_conflicts();
    });
    rt::on("sync.apply", || {
        let choices = st(|s| s.choices.clone());
        if !choices.is_empty() {
            run(Mode::Sync, choices, None);
        }
    });
    rt::on_arg("sync.map", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        let Some(m) = st(|s| s.missing.get(i).cloned()) else { return };
        let Some(dir) = crate::views::pick_folder(&format!("Project folder of {} on this machine", m.name), &crate::store::home().to_string_lossy()) else { return };
        map_folder(&m, &dir);
    });
    rt::on_arg("sync.unmap", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        let Some((from, _)) = st(|s| s.mapped.get(i).cloned()) else { return };
        let mut cfg = Config::load();
        cfg.path_map.remove(&from);
        let _ = cfg.save();
        render_folders();
    });
    rt::on_arg("sync.dismiss", |i, _| {
        let Ok(i) = i.parse::<usize>() else { return };
        let Some(m) = st(|s| s.missing.get(i).cloned()) else { return };
        let mut missing = MissingPaths::load();
        missing.items.retain(|x| x.agent_id != m.agent_id);
        let _ = missing.save();
        render_folders();
    });
    // development hooks for scripted screenshots: open the tab, scroll it down (pixels)
    if std::env::var("NEXIMUS_SYNC_TAB").is_ok() {
        rt::later(0.2, open_tab);
        if let Some(y) = std::env::var("NEXIMUS_SYNC_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
            rt::later(1.0, move || unsafe { Rscroll_box_set_offset(w("sync.scroll"), 0.0, y) });
        }
    }
}

/// Fills the tab (each time Settings shows).
pub fn refresh() {
    if !st(|s| s.built) {
        return;
    }
    load_form();
    render_status();
    render_conflicts();
    render_folders();
    render_history();
    counts();
}

fn load_form() {
    let cfg = Config::load();
    st(|s| s.filling = true);
    let t = if cfg.transport.is_empty() { "folder" } else { cfg.transport.as_str() };
    for k in ["folder", "git", "server"] {
        unsafe { Rcheckbox_set_checked(w(&format!("sync.t-{k}")), (k == t) as i32) };
    }
    ui::set_input_text(w("sync.folder"), &cfg.folder);
    ui::set_input_text(w("sync.git-url"), &cfg.git_url);
    ui::set_input_text(w("sync.git-branch"), &cfg.git_branch);
    ui::set_input_text(w("sync.remote-dir"), &cfg.remote_dir);
    ui::set_input_text(w("sync.machine"), &cfg.machine_name);
    ui::set_input_text(w("sync.pass"), "");
    ui::set_input_text(w("sync.pass2"), "");
    // the servers of the SSH menu that have files (SFTP, FTP)
    let servers = crate::remote::servers();
    let mut labels = vec!["Choose a server…".to_string()];
    let mut ids = vec![String::new()];
    for v in &servers {
        let proto = crate::remote::server::protocol(v);
        if !["ssh", "sftp", "ftp", "ftps"].contains(&proto) && !crate::remote::server::is_ssh(v) {
            continue;
        }
        ids.push(crate::remote::server::id(v));
        labels.push(format!("{}  ({})", crate::remote::server::name(v), crate::remote::server::describe(v)));
    }
    let selected = ids.iter().position(|i| !i.is_empty() && *i == cfg.server_id).unwrap_or(0);
    let combo = w("sync.server");
    unsafe {
        Rcombo_box_clear_items(combo);
        for l in &labels {
            Rcombo_box_add_item(combo, cstr(l).as_ptr());
        }
    }
    wg::set_combo(combo, selected as i32);
    ui::set_text(
        w("sync.server-note"),
        if ids.len() == 1 { "No server yet: add one in the SSH menu (with its password or key), then come back." } else { "SFTP for SSH servers, FTP / FTPS for the others. The login of the SSH menu is used." },
    );
    st(|s| s.servers = ids);
    let g = &cfg.groups;
    for (name, on) in [("sync.g-core", g.core), ("sync.g-conn", g.conn), ("sync.g-notes", g.notes), ("sync.g-rec", g.recordings), ("sync.g-accounts", g.accounts)] {
        unsafe { Rcheckbox_set_checked(w(name), on as i32) };
    }
    wg::enable(w("sync.g-rec"), g.notes);
    st(|s| s.filling = false);
    ui::set_text(
        w("sync.pass-state"),
        if cfg.passphrase.is_empty() {
            "No passphrase yet: type one below. Use the same on all your machines."
        } else if cfg.passphrase_text().is_none() {
            "The saved passphrase cannot be read on this machine (its key changed): type it again."
        } else {
            "A passphrase is saved for this machine (encrypted with its key). Type a new one only to change it: every machine must then use the new one."
        },
    );
    ui::set_text(w("sync.form-error"), "");
    transport_rows();
    load_files_form(&cfg);
}

// ---------- Workspace files ----------

fn load_files_form(cfg: &Config) {
    let projects = cfg.projects();
    let mut rows: Vec<(String, String, String)> = projects.iter().map(|(n, p)| (n.clone(), p.clone(), cfg.files_remote(n).unwrap_or_default())).collect();
    for (n, r) in &cfg.files_remote {
        if !projects.contains_key(n) {
            rows.push((n.clone(), String::new(), r.clone()));
        }
    }
    if rows.is_empty() {
        rows.push((super::config::DEFAULT_PROJECTS_NAME.into(), String::new(), "/srv/neximus/projects".into()));
    }
    render_project_rows(&rows);
    ui::set_editor_text(w("sync.files-ignore"), &cfg.files_ignore());
    let mut labels = vec!["Choose a server…".to_string()];
    let mut ids = vec![String::new()];
    for v in crate::remote::servers().iter().filter(|v| crate::remote::server::is_ssh(v)) {
        ids.push(crate::remote::server::id(v));
        labels.push(format!("{}  ({})", crate::remote::server::name(v), crate::remote::server::describe(v)));
    }
    let combo = w("sync.files-server");
    unsafe {
        Rcombo_box_clear_items(combo);
        for l in &labels {
            Rcombo_box_add_item(combo, cstr(l).as_ptr());
        }
    }
    wg::set_combo(combo, ids.iter().position(|i| !i.is_empty() && *i == cfg.files_server_id).unwrap_or(0) as i32);
    st(|s| s.files_servers = ids);
    ui::set_text(w("sync.files-error"), "");
}

/// The rows of the projects folders: (name, folder here, folder on the server).
fn render_project_rows(rows: &[(String, String, String)]) {
    let list = w("sync.projects-list");
    ui::clear(list);
    for (i, (name, local, remote)) in rows.iter().enumerate() {
        ui::add_xml(
            list,
            &format!(
                r#"<WrapBox Spacing="6"><TextInput Name="sync.p-name:{i}" Text="{}" Placeholder="name" Width="120" Tooltip="Letters, digits, - and _: the same name on every machine"/><TextInput Name="sync.p-local:{i}" Text="{}" Placeholder="/home/me/Projects (this machine)" MinWidth="220" Slot.Fill="1"/><Button Text="Browse…" OnClicked="sync.projects-browse:{i}"/><TextInput Name="sync.p-remote:{i}" Text="{}" Placeholder="/srv/neximus/projects (the server)" MinWidth="200" Slot.Fill="1"/><Button Text="✕" Style="Flat" Tooltip="Remove this projects folder (its files stay)" OnClicked="sync.projects-del:{i}"/></WrapBox>"#,
                esc(name),
                esc(local),
                esc(remote)
            ),
        );
    }
}

fn read_project_rows() -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    let mut i = 0;
    while w(&format!("sync.p-name:{i}")) != R_INVALID_ID {
        let get = |k: &str| ui::input_text(w(&format!("sync.p-{k}:{i}"))).trim().trim_end_matches('/').to_string();
        rows.push((get("name"), get("local"), get("remote")));
        i += 1;
    }
    rows
}

fn save_files_form() {
    let err = |m: &str| ui::set_text(w("sync.files-error"), m);
    let mut projects = BTreeMap::new();
    let mut remotes = BTreeMap::new();
    for (name, local, remote) in read_project_rows() {
        if name.is_empty() && local.is_empty() && remote.is_empty() {
            continue;
        }
        if !super::config::valid_name(&name) {
            return err(&format!("\"{name}\" is not a name: use letters, digits, - and _."));
        }
        if projects.contains_key(&name) || remotes.contains_key(&name) {
            return err(&format!("The name \"{name}\" is there twice."));
        }
        if !local.is_empty() {
            if !local.starts_with('/') || !std::path::Path::new(&local).nx_is_dir() {
                return err(&format!("{name}: the folder {local} does not exist on this machine (give its full path)."));
            }
            projects.insert(name.clone(), local);
        }
        if !remote.is_empty() {
            if !remote.starts_with('/') {
                return err(&format!("{name}: give the full path of the server's folder."));
            }
            remotes.insert(name, remote);
        }
    }
    let server = st(|s| s.files_servers.get(wg::combo_selected(w("sync.files-server")).max(0) as usize).cloned()).unwrap_or_default();
    let ignore = ui::editor_text(w("sync.files-ignore"));
    let mut cfg = Config::load();
    cfg.projects = projects;
    cfg.projects_root = String::new();
    cfg.files_server_id = server;
    cfg.files_remote = remotes;
    // (the default list is saved as "the default": a newer default then applies)
    cfg.files_ignore = if ignore.trim() == super::config::DEFAULT_FILES_IGNORE.trim() { String::new() } else { ignore };
    if let Err(e) = cfg.save() {
        return err(&e);
    }
    load_files_form(&cfg);
    crate::views::toast("Workspace files settings saved");
}

/// Send files / Get files of an agent (its card's menu): a look at what would be copied first, then the copy.
pub fn agent_files(agent_id: &str, send: bool) {
    use super::files::{self, Direction};
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    if st(|s| s.files_busy.contains(agent_id)) {
        return crate::views::toast("The files of this agent are being copied already.");
    }
    let cfg = Config::load();
    let folder = agent.folder();
    if let Err(e) = files::folders(&cfg, &folder) {
        return ui::alert(app::window(), "Workspace files", &e);
    }
    // the agent's own ignore list (starts as the one of Settings > Sync)
    let ignore = agent.0.get("syncIgnore").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from).unwrap_or_else(|| cfg.files_ignore());
    let dir = if send { Direction::Send } else { Direction::Get };
    let (what, other) = if send { ("Send files to the server", "the server") } else { ("Get files from the server", "this machine") };
    let remote = files::folders(&cfg, &folder).map(|p| p.remote).unwrap_or_default();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="560">
  <VBox Spacing="10">
    <Label Text="{title}: {name}" TextSize="16"/>
    <Label Class="mono muted" Wrap="true" Text="{from}  →  {to}"/>
    <Label Name="sf.plan" Class="dim" Wrap="true" Text="Looking at both sides…"/>
    <Label Text="Never sent for this agent (one pattern per line; empty: the list of Settings &gt; Sync)"/>
    <TextEditor Name="sf.ignore" Height="140" LineNumbers="false" TextSize="12" Text="{ignore}"/>
    <HBox Spacing="8"><Button Text="Look again" Tooltip="With the list above" OnClicked="sf.look"/><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Name="sf.go" Text="{verb}" Style="Primary" Enabled="false" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        title = esc(what),
        name = esc(&agent.name()),
        from = esc(if send { &folder } else { &remote }),
        to = esc(if send { &remote } else { &folder }),
        ignore = esc(&ignore),
        verb = if send { "Send" } else { "Get" },
    );
    let content = widget_from_xml(&xml);
    // the plan, worked out on a thread (it connects to the server and lists both sides)
    let look = {
        let (cfg, folder) = (cfg.clone(), folder.clone());
        move |ignore: String| {
            ui::set_text(find(content, "sf.plan"), "Looking at both sides…");
            unsafe { Rwidget_set_enabled(find(content, "sf.go"), 0) };
            let (cfg, folder) = (cfg.clone(), folder.clone());
            std::thread::spawn(move || {
                let r = files::preview(&cfg, &folder, &ignore, dir, &std::sync::atomic::AtomicBool::new(false));
                rt::post(move || {
                    if unsafe { Rwidget_is_valid(content) } == 0 {
                        return;
                    }
                    let text = match &r {
                        Ok(p) if p.copy.is_empty() => format!("Nothing to copy: {} files are the same{}.", p.same, newer_note(p.newer_there.len(), other)),
                        Ok(p) => format!(
                            "{} files ({}) will be copied, {} of them replacing an older one (kept in the history first). {} are the same{}.",
                            p.copy.len(),
                            human_size(p.bytes),
                            p.replace.len(),
                            p.same,
                            newer_note(p.newer_there.len(), other)
                        ),
                        Err(e) => e.clone(),
                    };
                    ui::set_text(find(content, "sf.plan"), &text);
                    unsafe { Rwidget_set_enabled(find(content, "sf.go"), r.as_ref().is_ok_and(|p| !p.copy.is_empty()) as i32) };
                });
            });
        }
    };
    look(ignore.clone());
    {
        let look = look.clone();
        rt::on("sf.look", move || look(ui::editor_text(find(content, "sf.ignore"))));
    }
    if crate::views::run_dialog_widget(content) != 1 {
        return;
    }
    // the agent's list is kept (empty: back to the one of Settings)
    let list = ui::editor_text(find(content, "sf.ignore"));
    let list = if list.trim() == cfg.files_ignore().trim() { String::new() } else { list };
    let mut data = agent.0.clone();
    data["syncIgnore"] = serde_json::json!(list);
    app::with(|a| {
        a.store.put("agents", agent_id, &data);
        a.reload_agents();
    });
    let ignore = if list.trim().is_empty() { cfg.files_ignore() } else { list };
    let (id, name) = (agent_id.to_string(), agent.name());
    st(|s| s.files_busy.insert(id.clone()));
    crate::views::toast(&format!("{name}: {}…", if send { "sending the files" } else { "getting the files" }));
    std::thread::spawn(move || {
        let r = files::sync(&cfg, &folder, &ignore, dir, &std::sync::atomic::AtomicBool::new(false), &mut |_, _| {});
        rt::post(move || {
            st(|s| s.files_busy.remove(&id));
            match r {
                Ok(o) => {
                    let mut text = if o.copied == 0 { format!("{name}: nothing to copy") } else { format!("{name}: {} files ({}) {}", o.copied, human_size(o.bytes), if send { "sent" } else { "got" }) };
                    if !o.newer_there.is_empty() {
                        text += &format!("; {} newer on {other} left alone", o.newer_there.len());
                    }
                    crate::views::motion::toast_ok(&text);
                }
                Err(e) => ui::alert(app::window(), "Workspace files", &format!("{name}: {e}")),
            }
        });
    });
}

fn newer_note(n: usize, other: &str) -> String {
    if n == 0 { String::new() } else { format!("; {n} are newer on {other} and stay as they are") }
}

fn chosen_transport() -> String {
    for k in ["folder", "git", "server"] {
        if wg::checked(w(&format!("sync.t-{k}"))) {
            return k.to_string();
        }
    }
    "folder".into()
}

fn transport_rows() {
    let t = chosen_transport();
    ui::visible(w("sync.row-folder"), t == "folder");
    ui::visible(w("sync.row-git"), t == "git");
    ui::visible(w("sync.row-server"), t == "server");
}

fn save_form() {
    let mut cfg = Config::load();
    let before = cfg.target();
    let t = chosen_transport();
    let err = |m: &str| ui::set_text(w("sync.form-error"), m);
    let folder = ui::input_text(w("sync.folder")).trim().to_string();
    let url = ui::input_text(w("sync.git-url")).trim().to_string();
    let branch = ui::input_text(w("sync.git-branch")).trim().to_string();
    let server = st(|s| s.servers.get(wg::combo_selected(w("sync.server")).max(0) as usize).cloned()).unwrap_or_default();
    match t.as_str() {
        "folder" if folder.is_empty() => return err("Choose the folder to sync through."),
        "folder" if !(folder.starts_with('/') || folder.starts_with("~/")) => return err("Give the full path of the folder (starting with / or ~/)."),
        "git" if url.is_empty() => return err("Type the address of the Git repository."),
        "server" if server.is_empty() => return err("Choose a server."),
        _ => {}
    }
    let name = ui::input_text(w("sync.machine")).trim().to_string();
    if name.is_empty() {
        return err("Give this machine a name.");
    }
    let (p1, p2) = (ui::input_text(w("sync.pass")), ui::input_text(w("sync.pass2")));
    if !p1.is_empty() || !p2.is_empty() {
        if p1 != p2 {
            return err("The two passphrases are not the same.");
        }
        if let Err(e) = cfg.set_passphrase(&p1) {
            return err(&e);
        }
    } else if cfg.passphrase_text().is_none() {
        return err("Type a passphrase (twice): the same on all your machines.");
    }
    cfg.transport = t;
    cfg.folder = folder;
    cfg.git_url = url;
    cfg.git_branch = if branch.is_empty() { "main".into() } else { branch };
    cfg.server_id = server;
    let dir = ui::input_text(w("sync.remote-dir")).trim().to_string();
    cfg.remote_dir = if dir.is_empty() { "neximus-sync".into() } else { dir };
    cfg.machine_name = name;
    if let Err(e) = cfg.save() {
        return err(&e);
    }
    let moved = !before.is_empty() && before != cfg.target() && !State::load().base.is_empty();
    load_form();
    render_status();
    update_chip();
    crate::views::toast(if moved {
        "Sync settings saved. A new place: the first sync compares everything (what differs becomes a conflict)."
    } else {
        "Sync settings saved"
    });
}

fn save_groups() {
    let mut cfg = Config::load();
    for (g, name) in [(Group::Core, "sync.g-core"), (Group::Conn, "sync.g-conn"), (Group::Notes, "sync.g-notes"), (Group::Accounts, "sync.g-accounts")] {
        cfg.groups.set(g, wg::checked(w(name)));
    }
    cfg.groups.recordings = wg::checked(w("sync.g-rec"));
    wg::enable(w("sync.g-rec"), cfg.groups.notes);
    let _ = cfg.save();
}

fn render_status() {
    let cfg = Config::load();
    let state = State::load();
    let busy = st(|s| s.busy);
    let text = if !cfg.configured() {
        "Not set up yet: choose where to sync and a passphrase below, then Save.".to_string()
    } else if busy {
        format!("Syncing with {}…", cfg.target_label())
    } else if state.last_at.is_empty() {
        format!("This machine is “{}”. It has not synced with {} yet.", cfg.machine_name, cfg.target_label())
    } else {
        format!("This machine is “{}”. Last sync {} with {}: {}.", cfg.machine_name, ago(&state.last_at), cfg.target_label(), state.last_text.trim_end_matches('.'))
    };
    ui::set_text(w("sync.status"), &text);
    for b in ["sync.btn-now", "sync.btn-pull", "sync.btn-push"] {
        wg::enable(w(b), cfg.configured() && !busy);
    }
    wg::enable(w("sync.apply"), !busy && !st(|s| s.choices.is_empty()));
}

fn render_conflicts() {
    let list = w("sync.conflicts");
    if list == R_INVALID_ID {
        return;
    }
    let conflicts = Conflicts::load().items;
    ui::visible(w("sync.conflicts-card"), !conflicts.is_empty());
    st(|s| {
        s.choices.retain(|k, _| conflicts.iter().any(|c| &c.key == k));
        s.shown = conflicts.clone();
    });
    ui::clear(list);
    ui::set_text(w("sync.conflicts-title"), &format!("Conflicts ({})", conflicts.len()));
    let narrow = crate::views::responsive::narrow();
    let choices = st(|s| s.choices.clone());
    for (i, c) in conflicts.iter().enumerate().take(100) {
        let pick = choices.get(&c.key).copied();
        let side = |title: &str, text: &str| {
            format!(
                r#"<VBox Spacing="4"{fill}><Label Class="dim" Text="{t}"/><Border Class="card" Padding="8"><Label Class="mono" Wrap="true" Text="{x}"/></Border></VBox>"#,
                fill = if narrow { "" } else { r#" Slot.Fill="1""# },
                t = esc(title),
                x = esc(if text.is_empty() { "(deleted)" } else { text })
            )
        };
        let button = |choice: Choice, text: &str| {
            format!(
                r#"<Button Text="{}{}"{} OnClicked="sync.pick:{i}:{}"/>"#,
                if pick == Some(choice) { "\u{f00c}  " } else { "" },
                esc(text),
                if pick == Some(choice) { r#" Style="Primary""# } else { "" },
                choice.key()
            )
        };
        let mut buttons = button(Choice::Local, "Keep this machine's") + &button(Choice::Remote, &format!("Take {}'s", c.by));
        if c.both {
            buttons += &button(Choice::Both, "Keep both");
        }
        let when = if c.at.is_empty() { String::new() } else { format!(", {}", ago(&c.at)) };
        let sides = format!("{}{}", side("This machine", &c.local), side(&format!("{}{when}", c.by), &c.remote));
        let xml = format!(
            r#"<Border Class="card" Padding="10"><VBox Spacing="8">
                <Label Text="{label}" Wrap="true"/>
                {sides_box}
                <WrapBox Spacing="6">{buttons}</WrapBox>
            </VBox></Border>"#,
            label = esc(&c.label),
            sides_box = if narrow { format!(r#"<VBox Spacing="8">{sides}</VBox>"#) } else { format!(r#"<HBox Spacing="10">{sides}</HBox>"#) },
        );
        ui::add_xml(list, &xml);
    }
    if conflicts.len() > 100 {
        ui::add_xml(list, &format!(r#"<Label Class="muted" Text="… and {} more (the buttons for all settle them too)."/>"#, conflicts.len() - 100));
    }
    let n = choices.len();
    ui::set_text(w("sync.choice-count"), &if n == 0 { "Nothing chosen yet".to_string() } else { format!("{n} of {} chosen", conflicts.len()) });
    wg::enable(w("sync.apply"), n > 0 && !st(|s| s.busy));
}

fn render_folders() {
    let cfg = Config::load();
    // the folders that now exist (made, or mapped) are no longer missing
    let mut missing = MissingPaths::load();
    let before = missing.items.len();
    missing.items.retain(|m| !std::path::Path::new(&cfg.local_path(&m.path)).nx_is_dir() && !cfg.path_map.contains_key(&m.path));
    if missing.items.len() != before {
        let _ = missing.save();
    }
    let mapped: Vec<(String, String)> = cfg.path_map.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
    ui::visible(w("sync.folders-card"), !missing.items.is_empty() || !mapped.is_empty());
    let list = w("sync.missing");
    ui::clear(list);
    for (i, m) in missing.items.iter().enumerate() {
        ui::add_xml(
            list,
            &format!(
                r#"<WrapBox Spacing="8"><Label Text="{}" Slot.VAlign="Center"/><Label Class="mono bad" Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="is not on this machine" Slot.VAlign="Center"/><Button Text="Choose folder…" Style="Primary" OnClicked="sync.map:{i}"/><Button Text="Later" Style="Flat" Tooltip="Hide this until the next sync" OnClicked="sync.dismiss:{i}"/></WrapBox>"#,
                esc(&m.name),
                esc(&m.path)
            ),
        );
    }
    let list = w("sync.mapped");
    ui::clear(list);
    for (i, (from, to)) in mapped.iter().enumerate() {
        ui::add_xml(
            list,
            &format!(
                r#"<WrapBox Spacing="8"><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="→" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Button Text="&#xf00d;" Style="Flat" Tooltip="Forget this mapping" OnClicked="sync.unmap:{i}"/></WrapBox>"#,
                esc(from),
                esc(to)
            ),
        );
    }
    st(|s| {
        s.missing = missing.items.clone();
        s.mapped = mapped;
    });
}

fn render_history() {
    let list = w("sync.history");
    ui::clear(list);
    let state = State::load();
    if state.history.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Text="No sync yet."/>"#);
    }
    for r in state.history.iter().take(20) {
        let when = r.at.get(..16).unwrap_or(&r.at).replace('T', " ");
        ui::add_xml(
            list,
            &format!(
                r#"<WrapBox Spacing="8"><Label Class="mono dim" Text="{} UTC" Slot.VAlign="Center"/><Label Class="{}" Text="{}" Slot.VAlign="Center"/><Label Wrap="true" Text="{}" Slot.VAlign="Center"/></WrapBox>"#,
                esc(&when),
                if r.ok { "good" } else { "bad" },
                esc(match r.mode.as_str() {
                    "pull" => "Pull",
                    "push" => "Push",
                    _ => "Sync",
                }),
                esc(&r.text)
            ),
        );
    }
}

/// How much each group holds (read on a thread: the files are hashed).
fn counts() {
    std::thread::spawn(|| {
        let r = items::open_db().map(|db| items::counts(&db, &Config::load()));
        rt::post(move || {
            let Ok((by, rec)) = r else { return };
            // (the window may be gone: a headless check quits before the count comes back)
            if unsafe { raven::Rwindow_is_valid(app::window()) } == 0 {
                return;
            }
            let n = |g: Group| by.get(&g).copied().unwrap_or(0);
            let base = [
                ("sync.g-core-text", Group::Core, "Agents (their project folders are mapped per machine), settings, theme, layouts, snippets, flows and plugins."),
                ("sync.g-conn-text", Group::Conn, "SSH servers, SQL connections, API collections and environments, Remote Access, the .env vault, and the saved passwords in them (encrypted end to end)."),
                ("sync.g-notes-text", Group::Notes, "Notes and their files, todos, saved queries, SQL scripts, the history of flow runs, SQL and notes."),
                ("sync.g-accounts-text", Group::Accounts, "The accounts of the Accounts menu, their login files and their usage."),
            ];
            for (name, g, text) in base {
                ui::set_text(w(name), &format!("{text} Now: {}.", crate::views::settings::local::backup::plural(n(g), "item")));
            }
            ui::set_text(w("sync.g-rec-text"), &format!("Every recorded session of the agents ({} on this machine). Off by default: they can be big.", human_size(rec)));
        });
    });
}

pub fn human_size(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} B"),
        1024..=1048575 => format!("{:.0} KB", b as f64 / 1024.0),
        1048576..=1073741823 => format!("{:.1} MB", b as f64 / 1048576.0),
        _ => format!("{:.1} GB", b as f64 / 1073741824.0),
    }
}

fn map_folder(m: &super::config::Missing, dir: &str) {
    let mut cfg = Config::load();
    cfg.path_map.insert(m.path.clone(), dir.to_string());
    let _ = cfg.save();
    // the agent works in that folder here
    let id = m.agent_id.clone();
    let dir = dir.to_string();
    app::with(|a| {
        if let Some(mut v) = a.store.items("agents").into_iter().find(|v| v.get("id").and_then(|x| x.as_str()) == Some(id.as_str())) {
            v["folder"] = serde_json::json!(dir);
            a.store.put("agents", &id, &v);
        }
        a.reload_agents();
    });
    crate::views::workspace::render_list();
    let mut missing = MissingPaths::load();
    missing.items.retain(|x| x.agent_id != m.agent_id);
    let _ = missing.save();
    render_folders();
    crate::views::toast(&format!("{} works in {} on this machine", m.name, dir_name(&m.path)));
}

fn dir_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string())
}

// ---------- runs ----------

/// Starts a run on a thread (one at a time).
pub fn run(mode: Mode, choices: BTreeMap<String, Choice>, trust: Option<String>) {
    if st(|s| s.busy) {
        crate::views::toast("A sync is already running");
        return;
    }
    let cfg = Config::load();
    if !cfg.configured() || cfg.passphrase_text().is_none() {
        crate::views::toast("Set up Sync first: where to sync and a passphrase");
        open_tab();
        return;
    }
    st(|s| s.busy = true);
    if st(|s| s.built) {
        ui::set_text(w("sync.error"), "");
        render_status();
    }
    update_chip();
    crate::views::toast(match mode {
        Mode::Sync => "Syncing…",
        Mode::Pull => "Pulling…",
        Mode::Push => "Pushing…",
    });
    std::thread::spawn(move || {
        let r = engine::run(mode, &choices, trust);
        rt::post(move || {
            st(|s| s.busy = false);
            match r {
                Ok(o) => {
                    if !choices.is_empty() {
                        st(|s| s.choices.clear());
                    }
                    after_run(o);
                }
                Err(RunError::HostKey { fingerprint, key_type, changed, .. }) => {
                    let msg = if changed {
                        format!("The host key of the sync server has CHANGED since you last connected:\n{key_type} {fingerprint}\n\nThis can mean someone is in between. Trust the new key only if you know why it changed.")
                    } else {
                        format!("This is the first connection to the sync server. Its host key is:\n{key_type} {fingerprint}\n\nTrust it and sync?")
                    };
                    if ui::confirm(app::window(), if changed { "Host key changed" } else { "Unknown host key" }, &msg) {
                        run(mode, choices, Some(fingerprint));
                    } else {
                        finish_error("Not synced: the server's host key was not trusted.");
                    }
                }
                Err(RunError::Msg(m)) => finish_error(&m),
            }
        });
    });
}

fn finish_error(m: &str) {
    crate::views::toast_error(&format!("Sync failed: {m}"));
    if st(|s| s.built) {
        ui::set_text(w("sync.error"), m);
        render_status();
        render_history();
    }
    update_chip();
}

fn after_run(o: Outcome) {
    if let Some((id, fp)) = &o.trusted {
        crate::remote::ssh::remember_host_key(id, fp);
    }
    if o.applied.agents || o.applied.settings {
        crate::views::settings::after_sync(&o.applied.gone_agents, o.applied.settings);
    }
    let mut text = o.summary();
    if o.unreadable_secrets > 0 {
        text += &format!(". {} of this machine could not be read and stayed out", crate::views::settings::local::backup::plural(o.unreadable_secrets, "saved password"));
    }
    if !o.missing_paths.is_empty() {
        text += &format!(". {} to choose here", crate::views::settings::local::backup::plural(o.missing_paths.len(), "project folder"));
    }
    if o.errors.is_empty() {
        crate::views::toast(&text);
    } else {
        crate::views::toast_error(&format!("{text}: {}", o.errors.first().cloned().unwrap_or_default()));
    }
    if st(|s| s.built) {
        ui::set_text(w("sync.error"), &o.errors.join("\n"));
        refresh();
    }
    update_chip();
    if !o.conflicts.is_empty() && app::with(|a| a.view != "settings") {
        open_tab();
    }
}
