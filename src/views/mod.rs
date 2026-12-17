//! The menus (one module each) and what they share: toasts, a text prompt, file search.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod accounts;
pub mod agent_dialog;
pub mod bulk;
pub mod cleaner;
pub mod cron;
pub mod docker;
pub mod editor_cmds;
pub mod editors;
pub mod mission;
pub mod motion;
pub mod tints;
pub mod files;
pub mod firewall;
pub mod git;
pub mod gitmenu;
pub mod hints;
pub mod history;
pub mod keys;
pub mod konsole;
pub mod monitor;
pub mod notes;
pub mod palette;
pub mod pet;
pub mod phone;
pub mod plugins;
pub mod podman;
pub mod popout;
pub mod proxy;
pub mod publish;
pub mod rail;
pub mod responsive;
pub mod review;
pub mod rowfx;
pub mod sort;
pub mod services;
pub mod settings;
pub mod sites;
pub mod sql;
pub mod tasks;
pub mod tools;
pub mod vms;
pub mod access;
pub mod ssh;
pub mod sshhelp;
pub mod help;
pub mod api;
pub mod code;
pub mod debug;
pub mod quality;
pub mod k8s;
pub mod devtoys;
pub mod nosql;
pub mod vault;
pub mod workspace;

use crate::app;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::Cell;
use std::ffi::c_void;
use std::os::raw::c_int;

thread_local! {
    static DIALOG: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

/// Every toast is also written to `<data>/toasts.log` with the time and the place in the code that showed it: a
/// toast stays a few seconds and a long one is cut, so this file tells later what it said in full and where it came
/// from. Kept under 512 KB (the older half goes to toasts.log.old).
#[track_caller]
fn log_toast(kind: &str, text: &str) {
    use std::io::Write;
    let at = std::panic::Location::caller();
    let file = crate::store::data_dir().join("toasts.log");
    if crate::os::fs::metadata(&file).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = crate::os::fs::rename(&file, file.with_extension("log.old"));
    }
    if let Ok(mut f) = crate::os::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let _ = writeln!(f, "{} {kind} [{}:{}] {}", crate::agents::iso(now), at.file(), at.line(), text.replace('\n', " | "));
    }
}

/// A short message at the bottom of the window.
#[track_caller]
pub fn toast(text: &str) {
    log_toast("info ", text);
    let t = find(app::window(), "toast");
    if t != R_INVALID_ID {
        unsafe {
            Rtoast_set_action_text(t, std::ptr::null());
            Rtoast_show(t, cstr(text).as_ptr(), 2.6)
        };
    }
}

#[track_caller]
pub fn toast_error(text: &str) {
    log_toast("ERROR", text);
    let t = find(app::window(), "toast");
    if t != R_INVALID_ID {
        unsafe { Rtoast_show_kind(t, cstr(text).as_ptr(), R_TOAST_ERROR, 5.0) };
    }
}

/// Shows a dialog made of `xml` and waits: its OK button (action `dialog.ok`) gives 1, Cancel or Escape 0.
pub fn run_dialog(xml: &str) -> (i32, Rid) {
    let content = widget_from_xml(xml);
    DIALOG.with(|d| d.set(content));
    let result = unsafe { Rdialog_run(app::window(), content) };
    DIALOG.with(|d| d.set(R_INVALID_ID));
    (result, content)
}

pub fn close_dialog(result: i32) {
    let d = DIALOG.with(|d| d.get());
    if d != R_INVALID_ID {
        unsafe { Rdialog_close(d, result) };
    }
}

/// Shows an already built dialog and waits (see run_dialog).
pub fn run_dialog_widget(content: Rid) -> i32 {
    DIALOG.with(|d| d.set(content));
    let result = unsafe { Rdialog_run(app::window(), content) };
    DIALOG.with(|d| d.set(R_INVALID_ID));
    result
}

/// Asks for one line of text. None when cancelled.
pub fn prompt(title: &str, detail: &str, value: &str) -> Option<String> {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="420">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <Label Class="dim" Text="{}"/>
    <TextInput Name="prompt.value" Text="{}"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="OK" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(title),
        esc(detail),
        esc(value)
    );
    let content = widget_from_xml(&xml);
    let input = find(content, "prompt.value");
    ui::on_text_committed(input, |_| close_dialog(1));
    DIALOG.with(|d| d.set(content));
    unsafe { Rwidget_focus(input) };
    let result = unsafe { Rdialog_run(app::window(), content) };
    DIALOG.with(|d| d.set(R_INVALID_ID));
    let text = ui::input_text(input);
    (result == 1).then_some(text)
}

/// A folder picked with the desktop's own dialog.
pub fn pick_folder(title: &str, start: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let s = cstr(start);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = s.as_ptr();
        let r = crate::os::dialog::Rfile_dialog_select_folder(&desc);
        let path = text(r);
        (!path.is_empty()).then_some(path)
    }
}

/// The first file under `root` whose path contains all the letters of `query` in order (a fuzzy Ctrl+P),
/// shortest first, skipping heavy folders and what is hidden.
pub fn find_file(root: &str, query: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    let mut stack = vec![std::path::PathBuf::from(root)];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = crate::os::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 60_000 {
                break;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            if p.nx_is_dir() {
                if !name.starts_with('.') && !["node_modules", "target", "dist", "build", "vendor", "__pycache__"].contains(&name.as_str()) {
                    stack.push(p);
                }
                continue;
            }
            let rel = p.strip_prefix(root).map(|r| r.to_string_lossy().into_owned()).unwrap_or(name.clone());
            let lower = rel.to_lowercase();
            let mut it = lower.chars();
            if query.chars().all(|q| it.any(|c| c == q)) {
                let score = if name.to_lowercase().contains(query) { rel.len() } else { rel.len() + 1000 };
                if best.as_ref().is_none_or(|b| score < b.0) {
                    best = Some((score, rel));
                }
            }
        }
    }
    best.map(|b| b.1)
}

type ListFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn list_cb(_l: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ListFn))(index)
}
pub fn on_list_select(list: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ListFn)) as *mut c_void;
    unsafe { Rlist_view_set_selection_changed_callback(list, Some(list_cb), data) };
}
pub fn on_list_activate(list: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ListFn)) as *mut c_void;
    unsafe { Rlist_view_set_activated_callback(list, Some(list_cb), data) };
}

/// The agents panel on the right of the Workspace; hidden while the agent window is maximized.
pub fn set_side_panel(shown: bool) {
    ui::visible(find(app::window(), "agents.panel"), shown);
}

pub fn init() {
    crate::rt::on("dialog.ok", || close_dialog(1));
    crate::rt::on("dialog.cancel", || close_dialog(0));
    editors::init();
    editor_cmds::init();
    tints::init();
    motion::init();
    sshhelp::init_actions();
    // the CPU / RAM / swap / IO chips of the top bar (Monitor > Guard)
    crate::guard::view::init_topbar();
    // Background tasks: the indicator of the top bar, the history and the notifications of long jobs
    tasks::init();
}

/// A waiting state: what is happening and a bar that sweeps while it lasts (SQL, lists that load).
pub fn loading_xml(text: &str) -> String {
    format!(
        r#"<VBox Spacing="8" Slot.Padding="14,12" Slot.HAlign="Left"><Label Class="dim" Text="{}"/><ProgressBar Indeterminate="true" Width="220" Height="4"/></VBox>"#,
        esc(text)
    )
}

/// Shows a menu: its host in the Switcher, built by its module.
pub fn show_menu(key: &str) {
    let host = find(app::window(), &format!("view.{key}"));
    match key {
        "konsole" => konsole::show(host),
        "accounts" => accounts::show(host),
        "ssh" => ssh::show(host),
        "keys" => keys::show(host),
        "files" => files::show(host),
        "docker" => docker::show(host),
        "podman" => podman::show(host),
        "publish" => publish::show(host),
        "sql" => sql::show(host),
        "git" => gitmenu::show(host),
        "notes" => notes::show(host),
        "services" => services::show(host),
        "cron" => cron::show(host),
        "firewall" => firewall::show(host),
        "proxy" => proxy::show(host),
        "sites" => sites::show(host),
        "monitor" => monitor::show(host),
        "settings" => settings::show(host),
        "tools" => tools::show(host),
        "vms" => vms::show(host),
        "nosql" => nosql::show(host),
        "devtoys" => devtoys::show(host),
        "k8s" => k8s::show(host),
        "quality" => quality::show(host),
        "debug" => debug::show(host),
        "code" => code::show(host),
        "api" => api::show(host),
        "help" => help::show(host),
        "access" => access::show(host),
        "vault" => vault::show(host),
        "tasks" => tasks::show(host),
        "cleaner" => cleaner::show(host),
        _ => {}
    }
    // the cards of the menu arrive one after the other
    let root = if key == "agents" { find(app::window(), "agents.grid") } else { host };
    motion::stagger(root);
}

/// The "+ ..." button of the top bar.
pub fn menu_action(key: &str) {
    match key {
        "agents" => agent_dialog::open(None),
        "konsole" => konsole::action(),
        "accounts" => accounts::action(),
        "ssh" => ssh::action(),
        "keys" => keys::action(),
        "files" => files::action(),
        "docker" => docker::action(),
        "podman" => podman::action(),
        "publish" => publish::action(),
        "sql" => sql::action(),
        "git" => gitmenu::action(),
        "notes" => notes::action(),
        "services" => services::action(),
        "cron" => cron::action(),
        "firewall" => firewall::action(),
        "proxy" => proxy::action(),
        "sites" => sites::action(),
        "monitor" => monitor::action(),
        "settings" => settings::action(),
        "tools" => tools::action(),
        "vms" => vms::action(),
        "nosql" => nosql::action(),
        "devtoys" => devtoys::action(),
        "k8s" => k8s::action(),
        "quality" => quality::action(),
        "debug" => debug::action(),
        "code" => code::action(),
        "api" => api::action(),
        "help" => help::action(),
        "access" => access::action(),
        "vault" => vault::action(),
        "tasks" => tasks::action(),
        "cleaner" => cleaner::action(),
        _ => {}
    }
}

/// Asks for a password (hidden as it is typed). None when cancelled.
pub fn prompt_password(title: &str, detail: &str) -> Option<String> {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="420">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <Label Class="dim" Text="{}" Wrap="true"/>
    <TextInput Name="prompt.value" Password="true"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="OK" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(title),
        esc(detail)
    );
    let content = widget_from_xml(&xml);
    let input = find(content, "prompt.value");
    ui::on_text_committed(input, |_| close_dialog(1));
    DIALOG.with(|d| d.set(content));
    unsafe { Rwidget_focus(input) };
    let result = unsafe { Rdialog_run(app::window(), content) };
    DIALOG.with(|d| d.set(R_INVALID_ID));
    let text = ui::input_text(input);
    ui::set_input_text(input, "");
    (result == 1).then_some(text)
}
