//! The SSH menu: saved servers on the left (cards, search), their terminal sessions as tabs on the right. Each
//! session is the system's `ssh` in a pseudo-terminal (crate::term); a saved password is given at ssh's own login
//! prompt by an askpass helper, and host-key questions are answered in the terminal. Sessions keep running when
//! another menu shows. Ported from legacy/public/js/ssh.js and legacy/server/ssh.js.
//!
//! The servers ("servers" collection) are shared with the Files menu (SFTP / FTP / FTPS) and the SSH Keys menu; the
//! plumbing that reaches them is in src/remote/ (declared here until src/main.rs declares it).
pub(crate) use crate::remote;
#[path = "vps.rs"]
pub mod vps;

use crate::app;
use crate::rt;
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use crate::views::bulk::{self, Action, List};
use crate::views::sort::{self, Mode};
use raven::*;
use remote::dialogs;
use remote::lively::{self, CardHooks};
use remote::server::{self, PROTOCOLS};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Default)]
struct St {
    built: bool,
    sessions: HashMap<String, Arc<Session>>,
    /// server ids, in tab order
    tabs: Vec<String>,
    active: Option<String>,
    /// the session shown in the terminal
    attached: Option<String>,
    term: Option<Rc<TermView>>,
    query: String,
    /// a delete that waits for its second click
    armed: Option<(String, u64)>,
    arm_seq: u64,
    pending: HashSet<String>,
    sig: String,
    max: bool,
    narrow: Option<bool>,
    /// the shares of the servers and of the sessions in the splitter (stacked: more for the servers when no session)
    fills: Option<(f32, f32)>,
    popouts: HashMap<String, (Rid, Rc<TermView>)>,
    /// the "Setup VPS" tab is shown (src/views/vps.rs)
    vps: bool,
    /// the Help panel is under the terminal (narrow window), not beside it
    help_stacked: Option<bool>,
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

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

// ---------- the state of a session ----------

/// (label, class, live) of a server's session, worded as a connection.
fn status(id: &str) -> (String, &'static str, bool) {
    match st(|s| s.sessions.get(id).cloned()) {
        None => ("not connected".into(), "muted", false),
        Some(sess) => match sess.state() {
            State::Running => ("connected".into(), "good", true),
            State::Stopping => ("disconnecting...".into(), "dim", true),
            State::Stopped => ("not connected".into(), "muted", false),
            State::Exited => match *sess.exit_code.lock() {
                Some(0) => ("disconnected".into(), "muted", false),
                code => (format!("failed ({})", code.unwrap_or(-1)), "bad", false),
            },
        },
    }
}

fn is_live(id: &str) -> bool {
    st(|s| s.sessions.get(id).map(|x| x.is_live())).unwrap_or(false)
}

fn session_command(id: &str) -> Option<String> {
    st(|s| s.sessions.get(id).filter(|x| x.is_live()).map(|x| x.command.clone()))
}

// ---------- rendering ----------

fn matches(s: &Value, query: &str) -> bool {
    let hay = format!("{} {} {} {} {}", server::name(s), server::target(s), server::s(s, "remoteCommand"), status(&server::id(s)).0, server::file_protocol_label(s)).to_lowercase();
    query.to_lowercase().split_whitespace().all(|t| hay.contains(t))
}

fn card(s: &Value, active: Option<&str>, armed: Option<&str>) -> String {
    let id = server::id(s);
    let eid = esc(&id);
    let selected = if active == Some(id.as_str()) || bulk::is_selected(BULK, &id) { " selected" } else { "" };
    let check = bulk::check_xml(BULK, &id);
    let sure = armed == Some(id.as_str());
    // the actions are icons (their names in the tooltips); Delete asks once more in words
    let icon = |glyph: &str, tip: &str, action: &str| {
        // the Test button has a name: it spins while the test runs (src/remote/lively.rs)
        let name = if action == "ssh.test" { format!(r#" Name="ssh.test-btn:{eid}""#) } else { String::new() };
        format!(r#"<Button{name} Text="{glyph}" Style="Flat" Metric.FontSize="15" Metric.PaddingX="9" Tooltip="{tip}" OnClicked="{action}:{eid}"/>"#)
    };
    let delete = if sure {
        format!(r#"<Button Text="&#xf1f8;  Sure?" Style="Primary" Class="danger" Tooltip="Click again: its session ends and the saved server is removed" OnClicked="ssh.delete:{eid}"/>"#)
    } else {
        icon("&#xf1f8;", "Delete: remove this saved server (Undo puts it back)", "ssh.delete")
    };
    let pw = if server::has_password(s) { icon("&#xf084;", "Copy the saved password to the clipboard", "ssh.copy-password") } else { String::new() };
    let color = server::color(s);
    let common = |status_label: &str, status_class: &str, pill: &str, cmd: &str, actions: &str| {
        format!(
            r#"<Border Name="ssh.card:{eid}" Class="card{selected}" Padding="12" Tooltip="{tip}">
  <VBox Spacing="5">
    <HBox Spacing="8">
      {check}<Label Text="●" Color="{color}" Slot.VAlign="Center"/>
      <Label Name="ssh.name:{eid}" Text="{name}" TextSize="15" Slot.Fill="1" Slot.VAlign="Center"/>
      {pill}
      <Label Text="{status_label}" Class="{status_class}" Slot.VAlign="Center"/>
    </HBox>
    <Label Class="dim" Text="{target}"/>
    <Label Class="mono muted" Text="{cmd}" Clip="true"/>
    <HBox Spacing="3">{actions}{pw}<Spacer Slot.Fill="1"/>{delete}</HBox>
  </VBox>
</Border>"#,
            name = esc(&server::name(s)),
            target = esc(&server::target(s)),
            cmd = esc(cmd),
            tip = "Double-click the name to rename · right-click for more · drag to reorder",
        )
    };
    if !server::is_ssh(s) {
        let on = remote::sessions::is_connected(&id);
        let pill = format!(r#"<Label Class="dim" Text="[{}]" Slot.VAlign="Center"/>"#, if server::protocol(s) == "ftp" { "FTP" } else { "FTPS" });
        let actions = format!(
            r#"<Button Text="&#xf07c;  Open files" Style="Primary" OnClicked="ssh.files:{eid}"/>{}{}{}"#,
            icon("&#xf0e7;", "Test: log in once to check the settings", "ssh.test"),
            icon("&#xf040;", "Edit", "ssh.edit"),
            icon("&#xf24d;", "Duplicate", "ssh.duplicate"),
        );
        return common(if on { "connected" } else { "not connected" }, if on { "good" } else { "muted" }, &pill, &server::describe(s), &actions);
    }
    let (label, class, live) = status(&id);
    let busy = st(|x| x.pending.contains(&id)) || label == "disconnecting...";
    let has_ssh = server::find_ssh().is_some();
    let connect = if live {
        format!(r#"<Button Text="&#xf120;  Open" Style="Primary" Tooltip="Show the terminal" OnClicked="ssh.open:{eid}"/><Button Text="&#xf011;" Style="Flat" Metric.FontSize="15" Metric.PaddingX="9" Enabled="{}" Tooltip="Disconnect" OnClicked="ssh.disconnect:{eid}"/>"#, !busy)
    } else {
        format!(r#"<Button Text="&#xf1e6;  Connect" Style="Primary" Enabled="{}" OnClicked="ssh.connect:{eid}"/>"#, !busy && has_ssh)
    };
    let actions = format!(
        "{connect}{}{}{}{}{}",
        icon("&#xf0ad;", "Setup VPS: prepare this server from templates", "ssh.vps-setup"),
        icon("&#xf07b;", "Files: browse and transfer files over SFTP", "ssh.files"),
        icon("&#xf0e7;", "Test: log in once (SFTP) to check the settings", "ssh.test"),
        icon("&#xf040;", "Edit", "ssh.edit"),
        icon("&#xf24d;", "Duplicate", "ssh.duplicate"),
    );
    let cmd = session_command(&id).unwrap_or_else(|| server::describe(s));
    common(&label, class, "", &cmd, &actions)
}

fn render() {
    if !st(|s| s.built) {
        return;
    }
    let servers = remote::servers();
    let ids: HashSet<String> = servers.iter().filter(|s| server::is_ssh(s)).map(server::id).collect();
    st(|s| {
        s.tabs.retain(|t| ids.contains(t));
        if s.active.as_ref().is_none_or(|a| !s.tabs.contains(a)) {
            s.active = s.tabs.last().cloned();
        }
    });
    ui::visible(w("ssh.missing"), server::find_ssh().is_none());
    render_list(&servers);
    render_tabs(&servers);
    render_pane(&servers);
    let sig = signature(&servers);
    st(|s| s.sig = sig);
}

fn render_list(servers: &[Value]) {
    let (query, active, armed) = st(|s| (s.query.clone(), s.active.clone(), s.armed.as_ref().map(|a| a.0.clone())));
    let list = w("ssh.list");
    ui::clear(list);
    let mut ordered = servers.to_vec();
    sort_servers(&mut ordered);
    let shown: Vec<&Value> = ordered.iter().filter(|s| matches(s, &query)).collect();
    ui::set_text(w("ssh.count"), &if !query.is_empty() { format!("{}/{}", shown.len(), servers.len()) } else if servers.is_empty() { String::new() } else { servers.len().to_string() });
    if shown.is_empty() {
        bulk::update(BULK, ordered.iter().map(|s| (server::id(s), server::name(s))).collect(), Vec::new());
        bulk::draw_bar(BULK, w("ssh.bulk"));
    }
    if servers.is_empty() {
        ui::add_xml(list, r#"<VBox Spacing="4" Slot.Padding="8"><Label Class="dim" Text="No servers yet." Slot.HAlign="Center"/><Label Class="muted" Wrap="true" TextAlign="Center" Text="Click + Add server to save one." Slot.HAlign="Center"/></VBox>"#);
        return;
    }
    if shown.is_empty() {
        ui::add_xml(list, &format!(r#"<Label Class="dim" Wrap="true" Text="No servers match &quot;{}&quot;." Slot.Padding="8"/>"#, esc(&query)));
        return;
    }
    let ids: Vec<String> = shown.iter().map(|s| server::id(s)).collect();
    // the bulk bar: every saved server, the ones the search shows
    bulk::update(BULK, ordered.iter().map(|s| (server::id(s), server::name(s))).collect(), ids.clone());
    bulk::draw_bar(BULK, w("ssh.bulk"));
    for s in shown {
        let c = ui::add_xml(list, &card(s, active.as_deref(), armed.as_deref()));
        hook_card(c, s, &ids);
    }
    lively::apply_busy();
}

/// The saved order of the server cards (dragged into place), a setting of the native app.
pub const ORDER: &str = "nativeServerOrder";

/// The list key of the sort dropdown (src/views/sort.rs) and the orders it offers.
pub const SORT_KEY: &str = "ssh.servers";
pub const SORT_MODES: [Mode; 8] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind, Mode::Manual];

/// Sorts the saved servers as the dropdown says (the Files menu shows them in the same order).
pub fn sort_servers(servers: &mut Vec<Value>) {
    let keys = sort::Keys::json("name")
        .status(|s: &Value| if is_live(&server::id(s)) { "0".into() } else { "1".into() })
        .kind(|s: &Value| server::file_protocol_label(s).to_string())
        .manual(ORDER, server::id);
    sort::apply(servers, sort::mode(SORT_KEY, &SORT_MODES), &keys);
}

/// Right click: the card's menu; double click on the name: rename it in place; drag: reorder.
fn hook_card(c: Rid, s: &Value, shown: &[String]) {
    let id = server::id(s);
    let i2 = id.clone();
    let i3 = id.clone();
    lively::card(
        c,
        CardHooks::new()
            .click(bulk::card_click(BULK, &id))
            .menu(move |x, y| card_menu(&i2, x, y))
            .double(move |target| {
                if lively::named_ancestor(target, "ssh.name:", target).is_some() || lively::named_ancestor(target, "ssh.card:", target).is_some() {
                    rename_inline(&i3);
                }
            })
            .drag("nx-server", &id, &server::name(s)),
    );
    let ids = shown.to_vec();
    lively::on_drop(c, move |d| {
        if d.kind != "nx-server" || d.text == id {
            return false;
        }
        if d.dropped() {
            let (mut _x, mut _y, mut _w, mut h) = (0.0, 0.0, 0.0, 0.0);
            unsafe { Rwidget_get_rect(c, &mut _x, &mut _y, &mut _w, &mut h) };
            // dragging sorts the list by hand from now on (the order shown is the start)
            sort::dragged(SORT_KEY);
            lively::move_in_order(ORDER, &ids, &d.text, &id, d.local_y > h / 2.0);
            rt::later(0.0, render);
        }
        true
    });
}

/// Renames a saved server in place (the label of its card becomes a text input).
fn rename_inline(id: &str) {
    let Some(s) = remote::find_server(id) else { return };
    let label = w(&format!("ssh.name:{id}"));
    let id = id.to_string();
    lively::rename_label(label, &server::name(&s), move |name| {
        if let Some(mut cur) = remote::find_server(&id) {
            cur["name"] = json!(name.chars().take(40).collect::<String>());
            app::with(|a| a.store.put("servers", &id, &cur));
            crate::views::motion::toast_ok(&format!("Renamed to {}", server::name(&cur)));
        }
        render();
    });
}

/// The menu of a server card: the same actions as its buttons, and a few more.
fn card_menu(id: &str, x: f32, y: f32) {
    let Some(s) = remote::find_server(id) else { return };
    let e = esc(id);
    let ssh = server::is_ssh(&s);
    let live = is_live(id);
    let mut items: Vec<(&str, String)> = Vec::new();
    if ssh {
        if live {
            items.push(("Open terminal", format!("ssh.open:{e}")));
            items.push(("Disconnect", format!("ssh.disconnect:{e}")));
        } else {
            items.push(("Connect", if server::find_ssh().is_some() { format!("ssh.connect:{e}") } else { String::new() }));
        }
        items.push(("Files (SFTP)", format!("ssh.files:{e}")));
        items.push(("Setup VPS…", format!("ssh.vps-setup:{e}")));
    } else {
        items.push(("Open files", format!("ssh.files:{e}")));
    }
    items.push(("Test login", format!("ssh.test:{e}")));
    items.push(("-", String::new()));
    items.push(("Rename", format!("ssh.rename:{e}")));
    items.push(("Edit…", format!("ssh.edit:{e}")));
    items.push(("Duplicate", format!("ssh.duplicate:{e}")));
    if ssh {
        items.push(("Copy ssh command", format!("ssh.copy-command:{e}")));
    }
    if server::has_password(&s) {
        items.push(("Copy password", format!("ssh.copy-password:{e}")));
    }
    items.push(("-", String::new()));
    items.push(("Delete", format!("ssh.delete:{e}")));
    ui::context_menu(app::window(), x, y, &items);
}

/// The menu of a session tab.
fn tab_menu(id: &str, x: f32, y: f32) {
    let e = esc(id);
    let live = is_live(id);
    let items: Vec<(&str, String)> = vec![
        (if live { "Disconnect" } else { "Connect" }, if live { format!("ssh.disconnect:{e}") } else { format!("ssh.connect:{e}") }),
        ("Pop out in a window", if live { format!("ssh.popout-tab:{e}") } else { String::new() }),
        ("Files (SFTP)", format!("ssh.files:{e}")),
        ("-", String::new()),
        ("Close tab", format!("ssh.tab-close:{e}")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

fn render_tabs(servers: &[Value]) {
    let (tabs, active) = st(|s| (s.tabs.clone(), s.active.clone()));
    let bar = w("ssh.tabs");
    ui::clear(bar);
    let vps = st(|s| s.vps);
    ui::add_xml(bar, &format!(r#"<Border Class="card{}" Padding="2,0" Tooltip="Prepare a fresh VPS from templates: live over SSH or as a script, cloud-init or Ansible"><Button Text="&#xf0ad; Setup VPS" Style="Flat" OnClicked="ssh.vps"/></Border>"#, if vps { " selected" } else { "" }));
    ui::add_xml(bar, &format!(r#"<Border Class="card{}" Padding="2,0" Tooltip="Help: commands, scripts, runbooks, health check, several servers, AI (F1)"><Button Text="&#xf059; Help" Style="Flat" OnClicked="sshhelp.toggle"/></Border>"#, if crate::views::sshhelp::shown() { " selected" } else { "" }));
    for id in &tabs {
        let Some(s) = servers.iter().find(|x| server::id(x) == *id) else { continue };
        let (label, _, live) = status(id);
        let e = esc(id);
        let tab = ui::add_xml(
            bar,
            &format!(
                r#"<Border Class="card{sel}" Padding="2,0" HitTestable="true" Tooltip="{tip}"><HBox Spacing="0">
  <Label Text="●" Color="{color}" Slot.VAlign="Center" Slot.Padding="6,0,0,0" Opacity="{op}"/>
  <Button Text="{name}" Style="Flat" OnClicked="ssh.tab:{e}"/>
  <Button Text="✕" Style="Flat" Tooltip="Close tab{stays}" OnClicked="ssh.tab-close:{e}"/>
</HBox></Border>"#,
                sel = if !vps && active.as_deref() == Some(id.as_str()) { " selected" } else { "" },
                tip = esc(&format!("{} - {label} · right-click for more, middle-click closes", server::name(s))),
                color = server::color(s),
                op = if live { "1" } else { "0.4" },
                name = esc(&server::name(s)),
                stays = if live { " (stays connected)" } else { "" },
            ),
        );
        let (i2, i3) = (id.clone(), id.clone());
        lively::on_event(tab, move |ev| {
            if ev.type_ != R_EVENT_MOUSE_DOWN {
                return false;
            }
            let (x, y) = (ev.x, ev.y);
            match ev.button {
                R_MOUSE_RIGHT => {
                    let i = i2.clone();
                    rt::later(0.0, move || tab_menu(&i, x, y));
                    true
                }
                R_MOUSE_MIDDLE => {
                    let i = i3.clone();
                    rt::later(0.0, move || close_tab(&i));
                    true
                }
                _ => false,
            }
        });
    }
}

fn render_pane(servers: &[Value]) {
    let (active, vps) = st(|s| (s.active.clone(), s.vps));
    ui::visible(w("ssh.vps"), vps);
    let server = active.as_ref().and_then(|id| servers.iter().find(|x| server::id(x) == *id)).filter(|_| !vps);
    ui::visible(w("ssh.pane"), server.is_some());
    ui::visible(w("ssh.empty"), server.is_none() && !vps);
    let Some(s) = server else {
        attach(None);
        crate::views::sshhelp::set_server(None, false);
        return;
    };
    let id = server::id(s);
    attach(Some(&id));
    let (label, class, live) = status(&id);
    crate::views::sshhelp::set_server(Some(&id), live);
    ui::set_attr(w("ssh.dot"), "Color", &server::color(s));
    ui::set_text(w("ssh.title"), &server::name(s));
    ui::set_text(w("ssh.status"), &label);
    ui::set_attr(w("ssh.status"), "Class", class);
    ui::set_text(w("ssh.cmd"), &session_command(&id).unwrap_or_else(|| server::describe(s)));
    let has = st(|x| x.sessions.contains_key(&id));
    let toggle = if live { "\u{f011}  Disconnect" } else if has && label != "not connected" { "\u{f021}  Reconnect" } else { "\u{f1e6}  Connect" };
    let b = w("ssh.toggle");
    ui::set_text(b, toggle);
    ui::set_attr(b, "Style", if live { "Default" } else { "Primary" });
    dialogs::enable(b, !(st(|x| x.pending.contains(&id)) || label == "disconnecting..."));
    ui::visible(w("ssh.term-empty"), !has);
    ui::set_text(w("ssh.term-empty-text"), &format!("{} is not connected.", server::name(s)));
}

/// Shows a server's session in the terminal.
fn attach(id: Option<&str>) {
    let Some(term) = st(|s| s.term.clone()) else { return };
    let session = id.and_then(|id| st(|s| s.sessions.get(id).cloned()));
    let key = session.as_ref().and(id.map(String::from));
    if st(|s| s.attached != key) || (key.is_some() && term.session().is_none()) {
        term.attach(session);
        st(|s| s.attached = key);
    }
}

fn signature(servers: &[Value]) -> String {
    let mut sig = String::new();
    for s in servers {
        let id = server::id(s);
        sig.push_str(&format!("{}|{}|{}|{}|{}|{};", id, server::name(s), server::describe(s), server::has_password(s), status(&id).0, remote::sessions::is_connected(&id)));
    }
    st(|x| sig.push_str(&format!("{:?}{:?}{:?}{:?}{}", x.tabs, x.active, x.armed, x.pending, x.vps)));
    sig
}

/// Twice a second while the menu shows: redraws what changed, and stacks the two parts on a narrow window.
fn tick() {
    if app::with(|a| a.view != "ssh") || !st(|s| s.built) {
        return;
    }
    let narrow = dialogs::window_width() < 900.0;
    if st(|s| s.narrow != Some(narrow)) {
        st(|s| s.narrow = Some(narrow));
        ui::set_attr(w("ssh.split"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
    }
    // the Help panel goes under the terminal when the window is not wide enough for both side by side
    let stacked = dialogs::window_width() < 1250.0;
    if st(|s| s.help_stacked != Some(stacked)) {
        st(|s| s.help_stacked = Some(stacked));
        ui::set_attr(w("ssh.hsplit"), "Orientation", if stacked { "Vertical" } else { "Horizontal" });
        ui::set_attr(w("ssh.content"), "Slot.Fill", if stacked { "0.42" } else { "0.62" });
        ui::set_attr(w("ssh.help"), "Slot.Fill", if stacked { "0.58" } else { "0.38" });
    }
    // stacked: the servers get most of the height while no session (nor Setup VPS) is shown below them
    let busy = st(|s| !s.tabs.is_empty() || s.vps);
    // with the Help panel open the servers give up most of their room (terminal and Help share the rest)
    let help = crate::views::sshhelp::shown();
    let fills = if !narrow { (0.32, 0.68) } else if help { (0.14, 0.86) } else if busy { (0.42, 0.58) } else { (0.72, 0.28) };
    if st(|s| s.fills.replace(fills)) != Some(fills) {
        ui::set_attr(w("ssh.side"), "Slot.Fill", &fills.0.to_string());
        ui::set_attr(w("ssh.main"), "Slot.Fill", &fills.1.to_string());
    }
    let servers = remote::servers();
    if st(|s| s.sig.clone()) != signature(&servers) && !lively::editing() {
        render();
    }
    if st(|s| s.vps) {
        vps::tick();
    }
}

/// Shows the "Setup VPS" tab (built the first time).
fn open_vps() {
    st(|s| s.vps = true);
    render();
    vps::show(w("ssh.vps"));
}

// ---------- actions ----------

fn open_tab(id: &str) {
    // a popped-out session comes back into the tab
    if let Some((win, _)) = st(|s| s.popouts.remove(id)) {
        unsafe { Rwindow_destroy(win) };
        st(|s| s.attached = None);
    }
    st(|s| {
        if !s.tabs.iter().any(|t| t == id) {
            s.tabs.push(id.to_string());
        }
        s.active = Some(id.to_string());
        s.vps = false;
    });
    render();
    if let Some(t) = st(|s| s.term.clone()) {
        t.focus();
    }
}

fn close_tab(id: &str) {
    st(|s| {
        if let Some(i) = s.tabs.iter().position(|t| t == id) {
            s.tabs.remove(i);
            if s.active.as_deref() == Some(id) {
                s.active = s.tabs.get(i.min(s.tabs.len().saturating_sub(1))).cloned();
            }
        }
    });
    render();
}

/// Opens a server's session in a tab (the system's ssh in a terminal).
pub fn connect(id: &str) {
    let Some(server) = remote::find_server(id) else { return };
    if !server::is_ssh(&server) {
        return toast_error(&format!("{} is an FTP server: open it in the Files menu.", server::name(&server)));
    }
    if is_live(id) {
        return open_tab(id);
    }
    sort::touch("servers", id);
    open_tab(id); // attach first, so the terminal shows the connection from its first line
    match start_session(id) {
        Ok(Some(w)) => toast_error(&w),
        Ok(None) => {}
        Err(e) => toast_error(&e),
    }
    render();
    if let Some(t) = st(|s| s.term.clone()) {
        t.focus();
    }
}

/// Starts a server's session without touching the menu (also for the web version): Ok(a warning to show, e.g. a
/// saved password that cannot be decrypted), or why it could not start. A live session is left as it is.
pub fn start_session(id: &str) -> Result<Option<String>, String> {
    let server = remote::find_server(id).ok_or("Server not found.")?;
    if !server::is_ssh(&server) {
        return Err(format!("{} is an FTP server: open it in the Files menu.", server::name(&server)));
    }
    if is_live(id) {
        return Ok(None);
    }
    let mut warning = None;
    let password = if server::has_password(&server) {
        match server::reveal_password(&server) {
            Ok(p) => Some(p),
            Err(e) => {
                warning = Some(format!("{e} Type it in the terminal for now."));
                None
            }
        }
    } else {
        None
    };
    let (program, args, env) = remote::ssh::terminal_launch(&server, password.as_deref())?;
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env, banner: String::new() };
    let sess = Session::spawn(launch, 120, 32)?;
    st(|s| {
        s.sessions.insert(id.to_string(), sess);
        s.attached = None;
    });
    Ok(warning)
}

/// A server's terminal session, live or ended (the web version shows it in the browser).
pub fn session(id: &str) -> Option<Arc<Session>> {
    st(|s| s.sessions.get(id).cloned())
}

/// Stops a server's session and forgets it (its saved server is being removed).
pub fn end_session(id: &str) {
    if let Some(s) = st(|s| s.sessions.remove(id)) {
        s.stop();
    }
    render();
}

pub fn disconnect(id: &str) {
    if let Some(s) = st(|s| s.sessions.get(id).cloned()) {
        s.stop();
    }
    render();
}

fn copy_password(id: &str) {
    let Some(s) = remote::find_server(id) else { return };
    match server::reveal_password(&s) {
        Ok(p) => {
            ui::clipboard_set(&p);
            toast(&format!("Password of {} copied", server::name(&s)));
        }
        Err(e) => toast_error(&e),
    }
}

/// Removes a saved server, its session and its Files session. Undo puts the saved server back (at its place); a
/// server with a live session asks once more (a second click within 3 seconds), as the session cannot come back.
fn delete(id: &str) {
    let armed = st(|s| s.armed.as_ref().map(|a| a.0 == id).unwrap_or(false));
    let live = is_live(id) || remote::sessions::is_connected(id);
    if live && !armed {
        let seq = st(|s| {
            s.arm_seq += 1;
            s.armed = Some((id.to_string(), s.arm_seq));
            s.arm_seq
        });
        rt::later(3.0, move || {
            if st(|s| s.armed.as_ref().is_some_and(|a| a.1 == seq)) {
                st(|s| s.armed = None);
                render();
            }
        });
        return render();
    }
    st(|s| s.armed = None);
    if let Some(s) = st(|s| s.sessions.remove(id)) {
        s.stop();
    }
    remote::transfers::cancel_server(id);
    remote::sessions::disconnect(id);
    let Some(saved) = remote::find_server(id) else { return };
    let name = server::name(&saved);
    app::with(|a| a.store.delete("servers", id));
    close_tab(id);
    let idc = id.to_string();
    crate::views::motion::toast_undo(&format!("{name} removed"), move || {
        app::with(|a| a.store.put("servers", &idc, &saved));
        render();
        crate::views::motion::toast_ok(&format!("{} is back", server::name(&saved)));
    });
}

// ---------- bulk: Delete the selected saved servers ----------

const BULK: &str = "ssh.servers";

fn register_bulk() {
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The saved servers are removed (Undo in the toast puts them back). Their key files stay.")
        .applies(|id, _| if remote::find_server(id).is_some() { Ok(()) } else { Err("gone".into()) })
        .warn(|id, _| {
            let mut w = Vec::new();
            if is_live(id) || remote::sessions::is_connected(id) {
                w.push("connected: its session ends".to_string());
            }
            // the Remote Access menu's PCs and connections that go through it (src/access/mod.rs PCS, CONNS)
            let pcs: Vec<String> = app::with(|a| [a.store.items("access_pcs"), a.store.items("access_conns")].concat()).into_iter().filter(|p| server::s(p, "sshServerId") == id || server::s(p, "serverId") == id).map(|p| server::name(&p)).collect();
            if !pcs.is_empty() {
                w.push(format!("used by Remote Access: {}", pcs.join(", ")));
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(|id, _| remote::find_server(id).map(|s| server::target(&s)))
        .run(|_| {
            let removed = DELETED.with(|d| d.clone());
            Ok(Box::new(move |id: &str, _: &bulk::Opts| {
                let id = id.to_string();
                let removed = removed.clone();
                // the store and the sessions live on the UI thread
                bulk::on_ui(move || {
                    let saved = remote::find_server(&id).ok_or("gone")?;
                    if let Some(s) = st(|s| s.sessions.remove(&id)) {
                        s.stop();
                    }
                    remote::transfers::cancel_server(&id);
                    remote::sessions::disconnect(&id);
                    app::with(|a| a.store.delete("servers", &id));
                    close_tab(&id);
                    removed.lock().map_err(|_| "busy")?.push(saved);
                    Ok::<String, &str>(String::new())
                })?
                .map_err(String::from)
            }) as bulk::Worker)
        });
    bulk::register(
        BULK,
        List::new("server", "servers").action(delete).redraw(render).done(|_| {
            // one Undo for the whole run
            let saved: Vec<Value> = DELETED.with(|d| d.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default());
            if !saved.is_empty() {
                let n = saved.len();
                crate::views::motion::toast_undo(&format!("{n} server{} removed", if n == 1 { "" } else { "s" }), move || {
                    for s in &saved {
                        app::with(|a| a.store.put("servers", &server::id(s), s));
                    }
                    render();
                    crate::views::motion::toast_ok("Servers are back");
                });
            }
            render();
        }),
    );
}

thread_local! {
    static DELETED: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
}

fn duplicate(id: &str) {
    let Some(s) = remote::find_server(id) else { return };
    let names: Vec<String> = remote::servers().iter().map(server::name).collect();
    let copy = server::duplicate(&s, &names);
    let cid = server::id(&copy);
    app::with(|a| a.store.put("servers", &cid, &copy));
    render();
    toast(&format!("{} added", server::name(&copy)));
    server_dialog(Some(copy));
}

/// Logs in once (SFTP for SSH servers, FTP otherwise) to check the settings; asks about an unknown host key.
pub fn test(id: &str) {
    test_with(id.to_string(), None);
}

fn test_with(id: String, trust: Option<String>) {
    let Some(s) = remote::find_server(&id) else { return };
    if lively::is_busy(&format!("ssh.test-btn:{id}")) {
        return;
    }
    lively::busy_named(&format!("ssh.test-btn:{id}"), "", render);
    st(|x| x.pending.insert(id.clone()));
    let srv = s.clone();
    remote::background(
        move || -> Result<String, remote::ssh::ConnectError> {
            if server::is_ssh(&srv) {
                let login = remote::ssh::Login::saved(&srv, trust).map_err(remote::ssh::ConnectError::Failed)?;
                let c = remote::ssh::connect(&srv, &login)?;
                let who = c.exec("whoami 2>/dev/null || id -un", std::time::Duration::from_secs(10)).map(|o| o.stdout.trim().to_string()).unwrap_or_default();
                if let Some(t) = &c.trusted {
                    let (sid, t) = (server::id(&srv), t.clone());
                    rt::post(move || remote::ssh::remember_host_key(&sid, &t));
                }
                Ok(if who.is_empty() { c.target.username.clone() } else { who })
            } else {
                let pw = if server::has_password(&srv) { server::reveal_password(&srv).map_err(remote::ssh::ConnectError::Failed)? } else { String::new() };
                let mut f = remote::fs::open_ftp(&srv, &pw).map_err(remote::ssh::ConnectError::Failed)?;
                let home = f.home().unwrap_or_else(|_| "/".into());
                Ok(format!("{} (in {home})", if server::s(&srv, "username").is_empty() { "anonymous" } else { server::s(&srv, "username") }))
            }
        },
        move |r| {
            st(|x| x.pending.remove(&id));
            lively::busy_done(&format!("ssh.test-btn:{id}"), r.is_ok());
            let name = server::name(&s);
            match r {
                Ok(user) => crate::views::motion::toast_ok(&format!("It works: {name} accepted the login as {user}.")),
                Err(remote::ssh::ConnectError::HostKey(k)) => {
                    if dialogs::confirm_host_key(&k) {
                        test_with(id, Some(k.fingerprint));
                    }
                }
                Err(remote::ssh::ConnectError::Auth { message, trusted }) => {
                    if let Some(t) = trusted {
                        remote::ssh::remember_host_key(&id, &t);
                    }
                    toast_error(&message);
                }
                Err(e) => toast_error(&e.to_string()),
            }
            render();
        },
    );
}

// ---------- pop out ----------

unsafe extern "C" fn popout_closed(_win: Rid, data: *mut c_void) -> std::os::raw::c_int {
    let id = *Box::from_raw(data as *mut String);
    st(|s| {
        s.popouts.remove(&id);
    });
    rt::later(0.0, render);
    1
}

/// The active session in a window of its own (the tab closes; opening the tab again brings it back).
fn popout() {
    let Some(id) = st(|s| s.active.clone()) else { return };
    let Some(session) = st(|s| s.sessions.get(&id).cloned()) else { return toast("Connect first: there is no session to pop out.") };
    let name = remote::find_server(&id).map(|s| server::name(&s)).unwrap_or_default();
    unsafe {
        let win = Rwindow_create(cstr(&format!("{name} - SSH - Neximus")).as_ptr(), 1100, 700, R_WINDOW_DEFAULT as u32);
        if win == R_INVALID_ID {
            return toast_error("Could not open a window.");
        }
        let content = widget_from_xml(r#"<Border Padding="0"><Custom Name="ssh.popout-term" Clip="true"/></Border>"#);
        Rwindow_set_content(win, content);
        let view = TermView::new(find(content, "ssh.popout-term"));
        view.attach(Some(session));
        Rwindow_set_close_callback(win, Some(popout_closed), Box::into_raw(Box::new(id.clone())) as *mut c_void);
        Rwindow_show(win);
        view.focus();
        st(|s| {
            s.popouts.insert(id.clone(), (win, view));
            s.attached = None;
        });
    }
    close_tab(&id);
}

// ---------- add / edit a server ----------

fn key_choices() -> Vec<remote::keys::KeyInfo> {
    remote::keys::list(&[]).unwrap_or_default().into_iter().filter(|k| k.has_private).collect()
}

/// The dialog of a server: add (None) or edit.
pub fn server_dialog(existing: Option<Value>) {
    server_dialog_inner(existing, false);
}

fn server_dialog_inner(existing: Option<Value>, check_only: bool) {
    let ex = existing.as_ref();
    let v = |k: &str| ex.map(|e| server::s(e, k).to_string()).unwrap_or_default();
    let protocol = ex.map(|e| server::protocol(e).to_string()).unwrap_or_else(|| "ssh".into());
    let pindex = PROTOCOLS.iter().position(|p| p.0 == protocol).unwrap_or(0);
    let hosts = if ex.is_none() { server::config_hosts() } else { Vec::new() };
    let keys = key_choices();
    let has_pw = ex.is_some_and(server::has_password);
    let host_items = std::iter::once("Choose a host...".to_string())
        .chain(hosts.iter().map(|h| {
            let details = format!("{}{}{}", if h.user.is_empty() { String::new() } else { format!("{}@", h.user) }, if h.host_name.is_empty() { &h.alias } else { &h.host_name }, if h.port.is_empty() { String::new() } else { format!(":{}", h.port) });
            if details == h.alias { h.alias.clone() } else { format!("{} - {details}", h.alias) }
        }))
        .map(|s| s.replace('|', "/"))
        .collect::<Vec<_>>()
        .join("|");
    let key_items = std::iter::once(if keys.is_empty() { "No keys in ~/.ssh (SSH Keys menu)".to_string() } else { "Pick one of your keys...".to_string() })
        .chain(keys.iter().map(|k| format!("{}{} · {}", k.label, k.bits.map(|b| format!(" {b}")).unwrap_or_default(), if k.comment.is_empty() { &k.name } else { &k.comment }).replace('|', "/")))
        .collect::<Vec<_>>()
        .join("|");
    let no_ssh = ex.is_none() && server::find_ssh().is_none();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}">
 <ScrollBox MaxHeight="{height}">
  <VBox Spacing="8" Slot.Padding="0,0,10,0">
    <Label Text="{title}" TextSize="18"/>
    <VBox Spacing="3"><Label Class="dim" Text="Protocol"/><ComboBox Name="sd.protocol" Items="{protocols}" Selected="{pindex}"/></VBox>
    <VBox Name="sd.import-row" Spacing="3" Visibility="{import_vis}"><Label Class="dim" Text="Fill in from ~/.ssh/config"/><ComboBox Name="sd.import" Items="{host_items}" Selected="0"/></VBox>
    <WrapBox Spacing="8">
      <VBox Spacing="3" MinWidth="220"><Label Class="dim" Text="Host"/><TextInput Name="sd.host" Text="{host}" Placeholder="example.com, 10.0.0.5 or a ~/.ssh/config alias"/></VBox>
      <VBox Spacing="3" Width="110"><Label Class="dim" Text="Port"/><TextInput Name="sd.port" Text="{port}" Placeholder="22"/></VBox>
    </WrapBox>
    <WrapBox Spacing="8">
      <VBox Spacing="3" MinWidth="160"><Label Class="dim" Text="Username"/><TextInput Name="sd.username" Text="{username}" Placeholder="e.g. root"/></VBox>
      <VBox Spacing="3" MinWidth="200">
        <Label Class="dim" Text="Password (optional)"/>
        <HBox Spacing="4"><TextInput Name="sd.password" Password="true" Placeholder="{pw_placeholder}" Slot.Fill="1"/><Button Name="sd.pwshow" Text="Show" OnClicked="rd:pwshow"/></HBox>
        <Checkbox Name="sd.clearpw" Text="Remove the saved password" Visibility="{clear_vis}"/>
      </VBox>
    </WrapBox>
    {vault_row}
    <VBox Spacing="3"><Label Class="dim" Text="Name"/><HBox Spacing="6"><TextInput Name="sd.name" Text="{name}" MaxLength="40" Placeholder="Defaults to user@host" Slot.Fill="1"/><ColorPicker Name="sd.color" Popup="true" Alpha="false" Color="{color}" Tooltip="Colour"/></HBox></VBox>
    <VBox Name="sd.sshonly" Spacing="8">
      <VBox Spacing="3">
        <Label Class="dim" Wrap="true" Text="Private key file (optional; pick one of your keys, or ssh uses ~/.ssh/id_* and ssh-agent; manage them in SSH Keys)"/>
        <HBox Spacing="4"><TextInput Name="sd.identity" Text="{identity}" Placeholder="~/.ssh/id_ed25519" Slot.Fill="1"/><Button Text="&#xf07c;  Browse…" OnClicked="rd:browse"/></HBox>
        <ComboBox Name="sd.keys" Items="{key_items}" Selected="0"/>
      </VBox>
      <VBox Spacing="3"><Label Class="dim" Text="Extra ssh options"/><TextInput Name="sd.args" Text="{args}" Placeholder="e.g. -J bastion -L 8080:localhost:80 -o ServerAliveInterval=30"/></VBox>
      <VBox Spacing="3"><Label Class="dim" Text="Remote command (optional, runs instead of the login shell)"/><TextInput Name="sd.remote" Text="{remote}" Placeholder="e.g. tmux new -A -s main"/></VBox>
    </VBox>
    <VBox Spacing="3"><Label Class="dim" Text="Start folder for Files (optional, e.g. /var/www; otherwise the login folder)"/><TextInput Name="sd.path" Text="{path}" Placeholder="/"/></VBox>
    <Checkbox Name="sd.insecure" Text="Accept a self-signed TLS certificate" Checked="{insecure}"/>
    <Label Class="muted" Wrap="true" Text="A saved password is encrypted so that only your account on this machine can read it (a key in ~/.config/neximus), and is typed in at ssh's login prompt. Leave it empty to type it in the terminal yourself. A key or ssh-agent is safer than a password."/>
    <Label Name="sd.preview" Class="mono" Wrap="true" Text=""/>
    <Label Name="sd.error" Class="bad" Wrap="true" Text="{error}"/>
    <WrapBox Spacing="8" Slot.HAlign="Right">
      <Button Text="&#xf00d;  Cancel" OnClicked="rd:"/>
      <Button Text="&#xf0c7;  Save" Style="Primary" OnClicked="rd:save"/>
      <Button Name="sd.save-connect" Text="Save &amp; connect" Style="Primary" OnClicked="rd:connect"/>
    </WrapBox>
  </VBox>
 </ScrollBox>
</Border>"#,
        width = dialogs::width(600.0),
        height = dialogs::height(760.0),
        title = if ex.is_some() { "Edit server" } else { "Add server" },
        protocols = PROTOCOLS.iter().map(|p| p.1).collect::<Vec<_>>().join("|"),
        import_vis = if hosts.is_empty() { "Collapsed" } else { "Visible" },
        host_items = esc(&host_items),
        host = esc(&v("host")),
        port = ex.and_then(server::port).map(|p| p.to_string()).unwrap_or_default(),
        username = esc(&v("username")),
        pw_placeholder = if has_pw { "Saved (empty = keep)" } else { "Not saved" },
        clear_vis = if has_pw { "Visible" } else { "Collapsed" },
        vault_row = crate::views::vault::link_row_xml("sd"),
        name = esc(&v("name")),
        color = ex.map(server::color).unwrap_or_else(|| server::DEFAULT_COLOR.to_string()),
        identity = esc(&v("identityFile")),
        key_items = esc(&key_items),
        args = esc(&v("args")),
        remote = esc(&v("remoteCommand")),
        path = esc(&v("remotePath")),
        insecure = ex.and_then(|e| e.get("ftpInsecure")).and_then(Value::as_bool).unwrap_or(false),
        error = if no_ssh { "No SSH client was found on this machine. You can save servers, but not connect yet." } else { "" },
    );
    let content = widget_from_xml(&xml);
    if check_only {
        unsafe { Rwidget_destroy(content) };
        return;
    }
    // the login may come from a Vault item (and follow it)
    crate::views::vault::link_wire(content, "sd", "sd.username", "sd.password", &v("vaultRef"));
    let f = move |n: &str| find(content, n);
    let sync = move || sync_form(content);
    for n in ["sd.host", "sd.port", "sd.username", "sd.identity", "sd.args", "sd.remote", "sd.path"] {
        ui::on_text_changed(f(n), move |_| sync());
    }
    dialogs::on_combo(f("sd.protocol"), move |_| sync());
    let hosts2 = hosts.clone();
    dialogs::on_combo(f("sd.import"), move |i| {
        let Some(h) = (i > 0).then(|| hosts2.get(i as usize - 1)).flatten() else { return };
        // keep the alias as the host so ssh applies everything else in that block (ProxyJump, keys, ...)
        ui::set_input_text(f("sd.host"), &h.alias);
        ui::set_input_text(f("sd.name"), &h.alias);
        ui::set_input_text(f("sd.username"), &h.user);
        ui::set_input_text(f("sd.port"), &h.port);
        sync();
    });
    let paths: Vec<String> = keys.iter().map(|k| k.path.clone()).collect();
    dialogs::on_combo(f("sd.keys"), move |i| {
        if let Some(p) = (i > 0).then(|| paths.get(i as usize - 1)).flatten() {
            ui::set_input_text(f("sd.identity"), p);
            sync();
        }
    });
    sync_form(content);
    let saved: Rc<RefCell<Option<(Value, bool)>>> = Rc::new(RefCell::new(None));
    let out = saved.clone();
    let existing2 = existing.clone();
    dialogs::run_content(content, move |value, c| match value {
        "" => dialogs::close(c, 0),
        "pwshow" => {
            let input = f("sd.password");
            let hidden = unsafe { Rtext_input_is_password(input) } != 0;
            unsafe { Rtext_input_set_password(input, (!hidden) as i32) };
            ui::set_text(f("sd.pwshow"), if hidden { "Hide" } else { "Show" });
        }
        "browse" => {
            let start = server::ssh_dir().to_string_lossy().into_owned();
            if let Some(p) = dialogs::open_file("Private key file", &start, true) {
                ui::set_input_text(f("sd.identity"), &p);
                sync_form(c);
            }
        }
        "save" | "connect" => match save_form(c, existing2.as_ref()) {
            Ok(v) => {
                ui::set_input_text(f("sd.password"), "");
                *out.borrow_mut() = Some((v, value == "connect"));
                dialogs::close(c, 1);
            }
            Err(e) => ui::set_text(f("sd.error"), &e),
        },
        _ => {}
    });
    let Some((v, and_connect)) = saved.borrow_mut().take() else { return };
    let id = server::id(&v);
    toast(&if existing.is_some() { format!("Saved {}", server::name(&v)) } else { format!("{} added", server::name(&v)) });
    render();
    let live = is_live(&id);
    if and_connect {
        if !server::is_ssh(&v) {
            crate::views::files::open_server(&id, "");
        } else if live {
            open_tab(&id);
        } else {
            connect(&id);
        }
    }
    if existing.is_some() && live {
        toast(&format!("{} is still connected with the old settings. Reconnect to use the new ones.", server::name(&v)));
    }
}

/// Shows the fields of the protocol and the command line (or URL) the form gives.
fn sync_form(c: Rid) {
    let f = |n: &str| find(c, n);
    let val = |n: &str| ui::input_text(f(n)).trim().to_string();
    let protocol = PROTOCOLS.get(dialogs::combo_selected(f("sd.protocol")).max(0) as usize).map(|p| p.0).unwrap_or("ssh");
    let ssh = protocol == "ssh";
    ui::visible(f("sd.sshonly"), ssh);
    let import = f("sd.import");
    ui::visible(f("sd.import-row"), ssh && unsafe { Rcombo_box_get_item_count(import) } > 1);
    ui::visible(f("sd.insecure"), protocol.starts_with("ftps"));
    ui::set_attr(f("sd.port"), "Placeholder", match protocol { "ftp" | "ftps" => "21", "ftps-implicit" => "990", _ => "22" });
    ui::set_text(f("sd.save-connect"), if ssh { "Save & connect" } else { "Save & open files" });
    let preview = if !ssh {
        let scheme = if protocol == "ftp" { "ftp" } else { "ftps" };
        format!("{scheme}://{}{}{}{}", if val("sd.username").is_empty() { String::new() } else { format!("{}@", val("sd.username")) }, if val("sd.host").is_empty() { "<host>".into() } else { val("sd.host") }, if val("sd.port").is_empty() { String::new() } else { format!(":{}", val("sd.port")) }, if val("sd.path").is_empty() { "/".into() } else { val("sd.path") })
    } else {
        let args = val("sd.args");
        let remote = val("sd.remote");
        let tty = !remote.is_empty() && !server::split_args(&args).iter().any(|a| a == "-T" || (a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c == 't')));
        let mut parts = vec!["ssh".to_string()];
        if !val("sd.port").is_empty() {
            parts.push(format!("-p {}", val("sd.port")));
        }
        if !val("sd.identity").is_empty() {
            parts.push(format!("-i {}", server::quote(&val("sd.identity"))));
        }
        if !val("sd.username").is_empty() {
            parts.push(format!("-l {}", server::quote(&val("sd.username"))));
        }
        if tty {
            parts.push("-t".into());
        }
        if !args.is_empty() {
            parts.push(args);
        }
        parts.push(if val("sd.host").is_empty() { "<host>".into() } else { val("sd.host") });
        if !remote.is_empty() {
            parts.push(server::quote(&remote));
        }
        parts.join(" ")
    };
    ui::set_text(f("sd.preview"), &format!("Runs: {preview}"));
}

/// Checks the form and saves the server. Returns it as saved.
fn save_form(c: Rid, existing: Option<&Value>) -> Result<Value, String> {
    let f = |n: &str| find(c, n);
    let val = |n: &str| ui::input_text(f(n));
    let protocol = PROTOCOLS.get(dialogs::combo_selected(f("sd.protocol")).max(0) as usize).map(|p| p.0).unwrap_or("ssh");
    let color = unsafe { text(Rcolor_picker_get_hex(f("sd.color"))) };
    let color: String = color.chars().take(7).collect::<String>().to_lowercase();
    let input = json!({
        "protocol": protocol,
        "name": val("sd.name"),
        "host": val("sd.host"),
        "port": val("sd.port"),
        "username": val("sd.username"),
        "identityFile": val("sd.identity"),
        "args": val("sd.args"),
        "remoteCommand": val("sd.remote"),
        "remotePath": val("sd.path"),
        "color": color,
        "ftpInsecure": dialogs::checked(f("sd.insecure")),
    });
    // the record as it is now (it may have changed since the dialog opened), so nothing else is lost
    let current = existing.and_then(|e| remote::find_server(&server::id(e))).or_else(|| existing.cloned());
    if existing.is_some() && current.is_none() {
        return Err("Server not found.".into());
    }
    let mut v = server::normalize(&input, current.as_ref())?;
    v = server::set_password(v, &val("sd.password"), dialogs::checked(f("sd.clearpw")))?;
    // fields of the legacy record this dialog does not know are kept
    if let (Some(Value::Object(old)), Value::Object(new)) = (current.as_ref(), &mut v) {
        for (k, x) in old {
            new.entry(k.clone()).or_insert_with(|| x.clone());
        }
    }
    // "From the Vault…": the item's login copied in (vaultRef), or typed here (no vaultRef)
    crate::views::vault::link_apply("sd", "servers", &mut v)?;
    let id = server::id(&v);
    app::with(|a| a.store.put("servers", &id, &v));
    Ok(v)
}

// ---------- wiring ----------

fn build(host: Rid) {
    remote::lively::test_actions();
    let dir = crate::ui_dir();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("ssh.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let term = TermView::new(w("ssh.term"));
    st(|s| {
        s.term = Some(term);
        s.built = true;
    });
    crate::views::sshhelp::build(w("ssh.help"));
    crate::views::sshhelp::restore();
    register_bulk();
    bulk::keys(BULK, w("ssh.side"));
    let tools = w("ssh.tools");
    sort::add_to_with(tools, SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last connected"), (Mode::Kind, "Protocol")], render);
    ui::on_text_changed(w("ssh.search"), |t| {
        st(|s| s.query = t.trim().to_string());
        render();
    });
    ui::on_text_committed(w("ssh.search"), |_| {
        let q = st(|s| s.query.clone());
        if let Some(first) = remote::servers().into_iter().find(|s| matches(s, &q)) {
            let id = server::id(&first);
            if !server::is_ssh(&first) {
                crate::views::files::open_server(&id, "");
            } else if is_live(&id) {
                open_tab(&id);
            } else {
                connect(&id);
            }
        }
    });
    rt::on_arg("ssh.connect", |id, _| connect(id));
    rt::on_arg("ssh.open", |id, _| open_tab(id));
    rt::on_arg("ssh.disconnect", |id, _| disconnect(id));
    rt::on_arg("ssh.copy-password", |id, _| copy_password(id));
    rt::on_arg("ssh.files", |id, _| {
        sort::touch("servers", id);
        crate::views::files::open_server(id, "");
    });
    rt::on_arg("ssh.edit", |id, _| {
        if let Some(s) = remote::find_server(id) {
            server_dialog(Some(s));
        }
    });
    rt::on_arg("ssh.duplicate", |id, _| duplicate(id));
    rt::on_arg("ssh.test", |id, _| test(id));
    rt::on_arg("ssh.delete", |id, _| delete(id));
    rt::on_arg("ssh.tab", |id, _| open_tab(id));
    rt::on_arg("ssh.tab-close", |id, _| close_tab(id));
    rt::on_arg("ssh.rename", |id, _| rename_inline(id));
    rt::on_arg("ssh.copy-command", |id, _| {
        if let Some(s) = remote::find_server(id) {
            ui::clipboard_set(&server::ssh_command_line(&s));
            toast("ssh command copied");
        }
    });
    rt::on_arg("ssh.popout-tab", |id, _| {
        open_tab(id);
        popout();
    });
    rt::on("ssh.refresh", render);
    rt::on("ssh.toggle", || {
        let Some(id) = st(|s| s.active.clone()) else { return };
        if is_live(&id) {
            disconnect(&id)
        } else {
            connect(&id)
        }
    });
    rt::on("ssh.copy", || {
        if let Some(t) = st(|s| s.term.clone()) {
            if t.copy() {
                toast("Copied");
            }
        }
    });
    rt::on("ssh.paste", || {
        if let Some(t) = st(|s| s.term.clone()) {
            t.paste(&ui::clipboard_get());
            t.focus();
        }
    });
    rt::on("ssh.files-active", || {
        if let Some(id) = st(|s| s.active.clone()) {
            crate::views::files::open_server(&id, "");
        }
    });
    rt::on("ssh.popout", popout);
    rt::on("ssh.vps", open_vps);
    rt::on_arg("ssh.vps-setup", |id, _| {
        open_vps();
        vps::select_server(id);
    });
    rt::on("ssh.max", || {
        let max = st(|s| {
            s.max = !s.max;
            s.max
        });
        ui::visible(w("ssh.side"), !max);
    });
    rt::every(0.5, || {
        tick();
        true
    });
    // `NEXIMUS_CHECK_XML=1 --test`: builds the dialogs once (not shown), so their XML warnings show
    if std::env::var("NEXIMUS_CHECK_XML").is_ok() {
        server_dialog_inner(None, true);
        if let Some(s) = remote::servers().into_iter().next() {
            server_dialog_inner(Some(s), true);
        }
        let _ = dialogs::width(400.0);
    }
    if vps::selftest_requested() {
        open_vps();
        vps::selftest();
    }
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        build(host);
    }
    st(|s| {
        s.narrow = None;
        s.fills = None;
        s.help_stacked = None;
    });
    render();
    tick();
    if st(|s| s.vps) {
        vps::show(w("ssh.vps"));
        return;
    }
    if let Some(t) = st(|s| s.term.clone()) {
        t.repaint();
        if st(|s| s.active.is_some()) {
            t.focus();
        }
    }
}

/// Types a command into the active session's terminal as a paste, without Enter (the Help panel). Returns the
/// server's id; an error when no live session is shown.
pub fn send_to_active(text: &str) -> Result<String, String> {
    let id = st(|s| s.active.clone()).filter(|_| !st(|s| s.vps)).ok_or("No server tab is open: connect a server first.")?;
    if !is_live(&id) {
        return Err(format!("{} is not connected: connect it first.", remote::find_server(&id).map(|s| server::name(&s)).unwrap_or_default()));
    }
    let term = st(|s| s.term.clone()).ok_or("No terminal.")?;
    if term.session().is_none() {
        return Err("No terminal.".into());
    }
    term.paste(text);
    term.focus();
    Ok(id)
}

/// The last `lines` lines of a server's session (screen and scrollback), for a note.
pub fn terminal_text(id: &str, lines: usize) -> Option<String> {
    st(|s| s.sessions.get(id).cloned()).map(|sess| sess.text(lines))
}

/// The Help panel was opened or closed: the chip of the tab bar follows, the terminal is laid out again.
pub fn help_changed() {
    if !st(|s| s.built) {
        return;
    }
    let servers = remote::servers();
    render_tabs(&servers);
    if let Some(t) = st(|s| s.term.clone()) {
        t.repaint();
    }
}

/// "+ Add server".
pub fn action() {
    server_dialog(None);
}
