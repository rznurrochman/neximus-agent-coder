//! The Accounts menu: several logins per agent CLI (Claude Code, Codex, Gemini, agy, OpenCode), each other than a
//! CLI's default with its own profile folder (legacy/public/js/accounts.js, legacy/server/accounts.js). Logging in runs
//! the CLI's own login in a terminal here; the links it prints become buttons, a code can be pasted. The rotation order
//! decides which account an agent goes on with when its CLI hits a usage limit: the watcher of this module ([`init`])
//! marks the account limited and starts the agent again with the next one.
use super::settings::local::accounts::{self as acc, str_of, CLI_ORDER};
use super::settings::local::{env, time, usage, widgets as wg};
use crate::app;
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::workspace::lively::{self, Row as LiveRow};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

const IGNORE_MS: i64 = 20_000; // what a resumed CLI prints first is the old chat
const QUIET_MS: i64 = 4000; // the CLI stopped after the line: it really is waiting
const GIVE_UP_MS: i64 = 120_000;

struct Pending {
    line: String,
    at: i64,
    until: Option<i64>,
}

/// The limit watcher of one running agent.
struct Watch {
    started_at: i64,
    seen: HashSet<String>,
    last_hash: u64,
    last_out: i64,
    pending: Option<Pending>,
}

/// An automatic switch waiting to type the "go on" text: (started, last text hash, last output, text).
type Typing = (i64, u64, i64, String);

#[derive(Default)]
struct St {
    built: bool,
    inited: bool,
    sessions: HashMap<String, Arc<Session>>,
    shown: Option<String>,
    term: Option<Rc<TermView>>,
    links: Vec<String>,
    armed: Option<String>,
    sig: String,
    watches: HashMap<String, Watch>,
    typing: HashMap<String, Typing>,
    /// (agent id, account id): told that the quota of the agent's default account was reset
    noticed: HashSet<(String, String)>,
    /// the accounts whose usage is being read by their CLI now
    fetching: HashSet<String>,
    ticks: u64,
    /// who is signed in to an account, as read a moment ago (for the cards of the Workspace, drawn again often)
    status_cache: HashMap<String, (i64, acc::LoginStatus)>,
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

fn now() -> i64 {
    time::now_ms()
}

fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    init();
    if !st(|s| s.built) {
        build(host);
    }
    let text = app::with(|a| a.setting_str("accountContinue", "continue"));
    ui::set_input_text(w("acc.continue"), &text);
    render();
    load_usage();
}

/// "+ Add account": asks which CLI (each section also has its own button).
pub fn action() {
    let items: Vec<(&str, String)> = CLI_ORDER.iter().filter_map(|c| acc::spec(c)).map(|s| (s.label, format!("acc.add:{}", s.key))).collect();
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    ui::context_menu(app::window(), x, y + 8.0, &items);
}

/// The terminals of this menu with the current colours.
pub fn repaint() {
    if let Some(t) = st(|s| s.term.clone()) {
        t.repaint();
    }
}

fn build(host: Rid) {
    st(|s| s.built = true);
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("accounts.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let term = TermView::new(w("acc.term-view"));
    st(|s| s.term = Some(term));
    ui::set_text(w("acc.root"), &env::profile_root().to_string_lossy());
    register_bulk();
    crate::views::bulk::keys(BULK, w("acc.scroll"));
    sort::add_to_with(w("acc.tools"), SORT_KEY, &SORT_MODES, &[(Mode::Manual, "Rotation order")], render);

    rt::on("acc.refresh", || {
        render();
        // the button turns while the usage logs are read again
        let b = crate::views::motion::busy(w("acc.refresh-btn"), "Reading…");
        if env::headless() {
            return b.done(true);
        }
        usage::refresh(move |_| {
            b.done(true);
            if app::with(|a| a.view == "accounts") {
                render();
            }
        });
    });
    rt::on_arg("acc.menu", |id, _| {
        let (x, y) = lively::mouse();
        account_menu(id, x, y);
    });
    rt::on("acc.continue-save", save_continue);
    ui::on_text_committed(w("acc.continue"), |_| save_continue());
    rt::on_arg("acc.add", |cli, _| add(cli));
    rt::on_arg("acc.login", |id, _| login(id, true));
    rt::on_arg("acc.logout", |id, _| login(id, false));
    rt::on_arg("acc.show", |id, _| show_terminal(id));
    rt::on_arg("acc.stop", |id, _| stop(id));
    rt::on("acc.term-stop", || {
        if let Some(id) = st(|s| s.shown.clone()) {
            stop(&id);
        }
    });
    rt::on("acc.close", close_terminal);
    rt::on_arg("acc.up", |id, _| moved(id, -1));
    rt::on_arg("acc.down", |id, _| moved(id, 1));
    rt::on_arg("acc.default", |id, _| {
        if let Some(a) = app::with(|x| acc::set_default(&x.store, id)) {
            let label = acc::spec(str_of(&a, "cli")).map(|s| s.label).unwrap_or("");
            crate::views::toast(&format!("{} is the default account of {label}: agents without an account of their own use it, and come back to it after its quota was reset.", str_of(&a, "name")));
        }
        crate::views::workspace::render_list();
        render();
    });
    rt::on_arg("acc.reset", |id, _| reset_dialog(id));
    rt::on_arg("acc.usage", |id, _| fetch_usage(vec![id.to_string()]));
    rt::on("acc.usage-all", || {
        let ids: Vec<String> = app::with(|a| acc::list(&a.store, None)).iter().filter(|a| acc::can_fetch_usage(a) && acc::login_status(a).logged_in != Some(false)).map(|a| str_of(a, "id").to_string()).collect();
        if ids.is_empty() {
            return crate::views::toast("No signed-in account whose CLI can tell its usage.");
        }
        fetch_usage(ids);
    });
    rt::on_arg("acc.clear", |id, _| {
        app::with(|a| {
            if let Some(mut x) = acc::get(&a.store, id) {
                x["limitedUntil"] = Value::Null;
                x["limitNote"] = json!("");
                acc::put(&a.store, &x);
            }
        });
        render();
    });
    rt::on_arg("acc.rotate", |id, sender| {
        let on = wg::checked(sender);
        app::with(|a| {
            if let Some(mut x) = acc::get(&a.store, id) {
                x["rotate"] = json!(on);
                acc::put(&a.store, &x);
            }
        });
        render();
    });
    rt::on_arg("acc.copy", |id, _| {
        if let Some(x) = app::with(|a| acc::get(&a.store, id)) {
            ui::clipboard_set(&acc::shell_command(&x));
            crate::views::toast("Copied");
        }
    });
    rt::on_arg("acc.rename", |id, _| rename(id));
    rt::on_arg("acc.rotate-toggle", |id, _| {
        app::with(|a| {
            if let Some(mut x) = acc::get(&a.store, id) {
                let on = x.get("rotate").and_then(Value::as_bool).unwrap_or(true);
                x["rotate"] = json!(!on);
                acc::put(&a.store, &x);
            }
        });
        render();
    });
    rt::on_arg("acc.delete", |id, _| delete(id));
    rt::on_arg("acc.open-link", |i, _| {
        let url = st(|s| s.links.get(i.parse::<usize>().unwrap_or(99)).cloned());
        if let Some(u) = url {
            if let Err(e) = crate::desktop::open_external(&u) {
                crate::views::toast_error(&e);
            }
        }
    });
    rt::on_arg("acc.copy-link", |i, _| {
        if let Some(u) = st(|s| s.links.get(i.parse::<usize>().unwrap_or(99)).cloned()) {
            ui::clipboard_set(&u);
            crate::views::toast("Copied");
        }
    });
    rt::on("acc.send", send_code);
    ui::on_text_committed(w("acc.code"), |_| send_code());

    // the open view follows the logins, the terminals and the agents
    rt::every(2.0, || {
        if app::with(|a| a.view == "accounts") {
            let sig = signature();
            if st(|s| s.sig != sig) && !lively::editing() {
                render();
            }
            find_links();
        }
        true
    });
    rt::every(60.0, || {
        if app::with(|a| a.view == "accounts") {
            load_usage();
        }
        true
    });
}

fn save_continue() {
    let text: String = ui::input_text(w("acc.continue")).chars().take(500).collect();
    app::with(|a| a.store.set_setting("accountContinue", &json!(text)));
    crate::views::toast("Saved");
}

fn load_usage() {
    if env::headless() {
        return;
    }
    usage::refresh(|_| {
        if app::with(|a| a.view == "accounts") {
            render();
        }
    });
}

// ---------- what is shown ----------

/// The account an agent runs with now, or will run with: (account id, running).
fn agent_account(store: &crate::store::Store, agent: &crate::agents::Agent, manager: &crate::agents::Manager) -> Option<(String, bool)> {
    if !agent.run_as().is_empty() {
        return None;
    }
    let live = manager.is_live(&agent.id());
    if let Some(id) = acc::running_account(&agent.id()).filter(|_| live) {
        return Some((id, true));
    }
    let kind = agent.kind();
    let cli = if kind == "none" { manager.started_as.get(&agent.id()).cloned()? } else { kind };
    let a = acc::for_agent(store, &agent.0, &cli)?;
    Some((str_of(&a, "id").to_string(), live))
}

fn signature() -> String {
    let (accounts, agents) = app::with(|a| {
        let list = acc::list(&a.store, None);
        let agents: Vec<String> = a.agents.iter().map(|g| format!("{}:{}:{:?}", g.id(), g.name(), agent_account(&a.store, g, &a.manager))).collect();
        (list, agents)
    });
    let mut parts: Vec<String> = accounts.iter().map(|x| format!("{x}|{:?}", acc::login_status(x).logged_in)).collect();
    parts.extend(agents);
    let sessions = st(|s| s.sessions.iter().map(|(k, v)| format!("{k}:{}", v.is_live())).collect::<Vec<_>>().join(","));
    parts.push(sessions);
    parts.push(st(|s| format!("{:?}{:?}", s.armed, s.shown)));
    parts.join("\n")
}

fn status_xml(s: &acc::LoginStatus) -> String {
    match s.logged_in {
        Some(true) => {
            let who = [s.email.as_str(), s.plan.as_str()].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            format!(r#"<Label Class="good" Text="{}" Tooltip="Signed in"/>"#, esc(&if who.is_empty() { "● Signed in".to_string() } else { format!("● Signed in  {who}") }))
        }
        Some(false) => r#"<Label Class="muted" Text="○ Not signed in"/>"#.into(),
        None => r#"<Label Class="muted" Text="? Sign-in not known" Tooltip="This CLI keeps no readable sign of the login: open it to see"/>"#.into(),
    }
}

fn usage_xml(a: &Value, status: &acc::LoginStatus) -> String {
    let id = str_of(a, "id");
    let u = usage::last().and_then(|v| v.by_account.get(id).cloned());
    let mut out = String::new();
    if let Some(u) = &u {
        for (label, w) in [("5h", &u.h5), ("today", &u.today), ("7 days", &u.d7)] {
            out += &format!(
                r#"<Border Class="card" Padding="6,3" Tooltip="{tip}"><VBox Spacing="0"><Label Class="muted" Text="{label}" TextSize="10"/><Label Text="{value}"/></VBox></Border>"#,
                tip = esc(&usage::plain_tip(label, w)),
                value = esc(&usage::fmt_tokens(w.total))
            );
        }
    }
    let limits = status.limits.clone().unwrap_or_default();
    let mut bars = String::new();
    for l in limits.list.iter().take(3) {
        let pct = l.percent.clamp(0.0, 100.0);
        let reset = l.resets_at.map(|r| format!(" · resets {}", time::short_when(r))).unwrap_or_default();
        bars += &format!(
            r#"<HBox Spacing="6" Tooltip="{tip}"><Label Class="muted" Text="{kind}" TextSize="11" Slot.VAlign="Center"/><ProgressBar Value="{v}" Width="90" Slot.VAlign="Center"/><Label Class="{cls}" Text="{pct}%" Slot.VAlign="Center"/></HBox>"#,
            tip = esc(&format!("{}: {pct}% used{reset}", l.kind)),
            kind = esc(&l.kind.replace('_', " ").to_uppercase()),
            v = pct / 100.0,
            cls = if pct >= 90.0 { "bad" } else { "dim" },
        );
    }
    if out.is_empty() && bars.is_empty() {
        return String::new();
    }
    let at = if bars.is_empty() {
        String::new()
    } else {
        limits.at.map(|t| format!(r#"<Label Class="muted" Text="as of {}" Tooltip="Claude Code updates these numbers while it runs with this account" Slot.VAlign="Center"/>"#, esc(&time::ago(Some(t))))).unwrap_or_default()
    };
    format!(r#"<WrapBox Spacing="6">{out}{bars}{at}</WrapBox>"#)
}

struct Row<'a> {
    a: &'a Value,
    index: usize,
    count: usize,
    used_by: Vec<(String, bool)>,
    in_use: bool,
    methods: &'static [(&'static str, &'static str)],
}

fn account_xml(r: &Row) -> String {
    let a = r.a;
    let id = str_of(a, "id");
    let status = acc::login_status(a);
    let limited = acc::is_limited(a, &status, now());
    let rotate = a.get("rotate").and_then(Value::as_bool).unwrap_or(true);
    let builtin = acc::is_builtin(a);
    let (live, shown, armed) = st(|s| (s.sessions.get(id).is_some_and(|x| x.is_live()), s.shown.as_deref() == Some(id), s.armed.as_deref() == Some(id)));
    let signed = status.logged_in == Some(true);
    // (a CLI's built-in login is never deleted: no checkbox)
    let check = if builtin { String::new() } else { crate::views::bulk::check_xml(BULK, id) };
    let mut top = format!(
        r#"{check}<Border Class="card" Padding="6,1" Tooltip="Place in the rotation (drag the account to change it)"><Label Class="muted" Text="{}"/></Border><Label Name="acc.name:{id}" Text="{}" TextSize="14"/>"#,
        r.index + 1,
        esc(str_of(a, "name"))
    );
    let is_default = app::with(|x| acc::is_default(&x.store, a));
    if is_default {
        top += r#"<Label Class="good" Text="★ default" Tooltip="Agents of this CLI without an account of their own use it, and an agent moved off it at a usage limit comes back to it once its quota was reset"/>"#;
    }
    if builtin {
        top += r#"<Label Class="muted" Text="built-in" Tooltip="The CLI's normal login and folder"/>"#;
    }
    if r.in_use {
        top += r#"<Label Class="good" Text="in use"/>"#;
    }
    top += &status_xml(&status);
    if limited {
        let until = acc::limited_until(a).filter(|u| *u > now());
        let when = until.map(time::short_when).unwrap_or_else(|| "its reset".into());
        let note = str_of(a, "limitNote");
        top += &format!(r#"<Label Class="bad" Text="Limited until {}" Tooltip="{}"/>"#, esc(&when), esc(if note.is_empty() { "Usage limit reached" } else { note }));
        if until.is_some() {
            top += &format!(r#"<Button Text="Clear" Tooltip="Use it again now" OnClicked="acc.clear:{id}"/>"#);
        }
    }
    let used = if r.used_by.is_empty() {
        String::new()
    } else {
        let names: String = r
            .used_by
            .iter()
            .map(|(n, live)| format!(r#"<Label Class="{}" Text="{}" Tooltip="{}"/>"#, if *live { "good" } else { "dim" }, esc(n), if *live { "Running with this account" } else { "Starts with this account" }))
            .collect();
        format!(r#"<WrapBox Spacing="6"><Label Class="muted" Text="Agents:"/>{names}</WrapBox>"#)
    };
    // the reset of its quota, as set here
    let schedule = match acc::reset_of(a) {
        Some(r) => {
            let next = acc::next_reset(&r, now()).map(|t| format!(" · next {}", time::long_when(t))).unwrap_or_default();
            format!(
                r#"<WrapBox Spacing="6"><Label Class="muted" Text="Quota resets"/><Label Class="dim" Text="{}{}" Tooltip="An account that hit its limit is free again at this time, or at the time its CLI named, whichever is earlier"/></WrapBox>"#,
                esc(&acc::reset_text(&r)),
                esc(&next)
            )
        }
        None => String::new(),
    };
    let mut actions = String::new();
    if acc::can_fetch_usage(a) {
        let busy = st(|s| s.fetching.contains(id));
        actions += &format!(
            r#"<Button Text="{}" Enabled="{}" Tooltip="Runs the CLI with this account for a moment to read its usage and reset times again (no request to a model)" OnClicked="acc.usage:{id}"/>"#,
            if busy { "Reading usage…" } else { "Get usage" },
            !busy && status.logged_in != Some(false)
        );
    }
    if live {
        actions += &format!(r#"<Button Text="{}" OnClicked="acc.show:{id}"/><Button Text="Stop" Class="danger" OnClicked="acc.stop:{id}"/>"#, if shown { "Terminal" } else { "Show terminal" });
    } else {
        if !r.methods.is_empty() {
            actions += &format!(r#"<ComboBox Name="acc.method:{id}" Items="{}" Selected="0" Tooltip="Login method"/>"#, esc(&r.methods.iter().map(|m| m.1).collect::<Vec<_>>().join("|")));
        }
        actions += &format!(r#"<Button Text="{}" Style="{}" OnClicked="acc.login:{id}"/>"#, if signed { "Log in again" } else { "Log in" }, if signed { "Default" } else { "Primary" });
        actions += &format!(r#"<Button Text="Log out" Enabled="{}" OnClicked="acc.logout:{id}"/>"#, status.logged_in != Some(false));
    }
    actions += &format!(r#"<Button Text="Reset time…" Tooltip="When the quota of this account comes back: every day, week or month at a time" OnClicked="acc.reset:{id}"/>"#);
    if !is_default {
        actions += &format!(r#"<Button Text="Set as default" Tooltip="The account agents of this CLI use unless they have their own, and come back to after its quota was reset" OnClicked="acc.default:{id}"/>"#);
    }
    actions += &format!(r#"<Checkbox Text="In rotation" Checked="{rotate}" Tooltip="When an agent of this CLI hits its limit, it may go on with this account" OnChanged="acc.rotate:{id}"/>"#);
    actions += &format!(
        r#"<Button Text="↑" Tooltip="Earlier in the rotation" Enabled="{}" OnClicked="acc.up:{id}"/><Button Text="↓" Tooltip="Later in the rotation" Enabled="{}" OnClicked="acc.down:{id}"/>"#,
        r.index > 0,
        r.index + 1 < r.count
    );
    actions += &format!(r#"<Button Text="Copy command" Tooltip="{}" OnClicked="acc.copy:{id}"/><Button Text="Rename" Tooltip="Rename (or double-click the name)" OnClicked="acc.rename:{id}"/>"#, esc(&acc::shell_command(a)));
    if !builtin {
        actions += &format!(
            r#"<Button Text="{}" Class="danger" Style="{}" Enabled="{}" Tooltip="{}" OnClicked="acc.delete:{id}"/>"#,
            if armed { "Sure? Delete" } else { "Delete" },
            if armed { "Primary" } else { "Default" },
            !r.in_use,
            if r.in_use { "An agent runs with it" } else { "Delete this account and its profile folder (Undo for a few seconds)" }
        );
    }
    actions += &format!(r#"<Button Text="&#x22ef;" Style="Flat" Tooltip="More (or right-click the account)" OnClicked="acc.menu:{id}"/>"#);
    format!(
        r#"<Border Name="acc.card:{id}" Class="{class}" Padding="10" HitTestable="true"{opacity}><VBox Spacing="6"><WrapBox Spacing="8">{top}</WrapBox>{usage}{schedule}{used}<WrapBox Spacing="6">{actions}</WrapBox></VBox></Border>"#,
        opacity = if rotate { "" } else { r#" Opacity="0.72""# },
        usage = usage_xml(a, &status),
        class = crate::views::bulk::card_class(BULK, id),
    )
}

/// The sort dropdown of the accounts (src/views/sort.rs): within each CLI; Manual is the rotation order (dragging
/// an account changes the rotation and shows it).
const SORT_KEY: &str = "accounts.list";
const SORT_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Manual];

/// The accounts of one CLI (in rotation order) as the dropdown sorts them.
fn sorted(list: &[Value]) -> Vec<Value> {
    let mut v = list.to_vec();
    let keys = sort::Keys::json("name").status(|a: &Value| {
        let status = acc::login_status(a);
        // signed in first, then the limited ones, then those not signed in
        let rank = if acc::is_limited(a, &status, now()) { 1 } else if status.logged_in == Some(true) { 0 } else { 2 };
        rank.to_string()
    });
    // the list comes in rotation order: Manual keeps it
    sort::apply(&mut v, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    v
}

fn render() {
    let body = w("acc.body");
    if body == R_INVALID_ID {
        return;
    }
    let sig = signature();
    st(|s| s.sig = sig);
    let (lists, agents) = app::with(|a| {
        let lists: Vec<(String, Vec<Value>)> = CLI_ORDER.iter().map(|c| (c.to_string(), acc::list(&a.store, Some(c)))).collect();
        let agents: Vec<(String, Option<(String, bool)>)> = a.agents.iter().map(|g| (g.name(), agent_account(&a.store, g, &a.manager))).collect();
        (lists, agents)
    });
    let installed = usage::installed_clis();
    // the bulk selection: every account but the CLIs' own logins, in the order shown
    let all: Vec<(String, String)> = lists
        .iter()
        .flat_map(|(cli, list)| {
            let label = acc::spec(cli).map(|s| s.label).unwrap_or("");
            sorted(list).into_iter().filter(|a| !acc::is_builtin(a)).map(move |a| (str_of(&a, "id").to_string(), format!("{} · {label}", str_of(&a, "name"))))
        })
        .collect();
    let shown_ids: Vec<String> = all.iter().map(|a| a.0.clone()).collect();
    crate::views::bulk::update(BULK, all, shown_ids);
    crate::views::bulk::draw_bar(BULK, w("acc.bulk"));
    ui::clear(body);
    for (cli, list) in &lists {
        let Some(spec) = acc::spec(cli) else { continue };
        let color = crate::agents::agent_type(cli).map(|t| t.color).unwrap_or("#94a3b8");
        let mut xml = format!(
            r#"<Border Class="card" Padding="0"><VBox Spacing="0"><HBox Spacing="8" Slot.Padding="12,8"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Text="{label}" TextSize="15" Slot.VAlign="Center"/><Label Class="muted" Text="{n}" Slot.VAlign="Center"/>{missing}<Spacer Slot.Fill="1"/><Button Text="+ Add account" Style="Primary" OnClicked="acc.add:{cli}"/></HBox><VBox Spacing="8" Slot.Padding="10,0,10,10">"#,
            label = esc(spec.label),
            n = super::settings::local::backup::plural(list.len(), "account"),
            missing = if installed.get(cli.as_str()) == Some(&false) { r#"<Label Class="muted" Text="not installed" Slot.VAlign="Center"/>"# } else { "" },
        );
        let shown = sorted(list);
        for a in shown.iter() {
            // its place in the rotation, whatever the order shown
            let i = list.iter().position(|x| str_of(x, "id") == str_of(a, "id")).unwrap_or(0);
            let id = str_of(a, "id");
            let used_by: Vec<(String, bool)> = agents.iter().filter(|(_, x)| x.as_ref().is_some_and(|(aid, _)| aid == id)).map(|(n, x)| (n.clone(), x.as_ref().is_some_and(|x| x.1))).collect();
            let in_use = used_by.iter().any(|u| u.1);
            xml += &account_xml(&Row { a, index: i, count: list.len(), used_by, in_use, methods: spec.login_methods });
        }
        xml += "</VBox></VBox></Border>";
        ui::add_xml(body, &xml);
        for a in list {
            let id = str_of(a, "id").to_string();
            let (i1, i2, i3, cli) = (id.clone(), id.clone(), id.clone(), cli.clone());
            let pick = crate::views::bulk::card_click(BULK, &id);
            LiveRow::new(w(&format!("acc.card:{id}")), "nx-account", &id, &format!("\u{f0c0}  {}", str_of(a, "name")))
                .menu(move |x, y| account_menu(&i1, x, y))
                // while accounts are selected, a click on a card selects it too (Ctrl+click: always)
                .click(move || {
                    let mut e: REvent = unsafe { std::mem::zeroed() };
                    unsafe { e.modifiers = Rwindow_get_modifiers(app::window()) };
                    pick(&e);
                })
                .reorder(move |dragged, after| reorder(&cli, &dragged, &i2, after))
                .double(move |x, y| {
                    if !lively::hit(w(&format!("acc.name:{i3}")), x, y) {
                        return false;
                    }
                    let i = i3.clone();
                    rt::later(0.0, move || rename(&i));
                    true
                })
                .build();
        }
    }
    let live = st(|s| s.shown.as_ref().and_then(|id| s.sessions.get(id)).is_some_and(|x| x.is_live()));
    ui::visible(w("acc.term-stop"), live);
}

// ---------- actions ----------

fn add(cli: &str) {
    let r = app::with(|a| {
        let n = acc::list(&a.store, Some(cli)).len() + 1;
        acc::create(&a.store, cli, &format!("Account {n}"))
    });
    match r {
        Ok(a) => {
            crate::views::toast(&format!("Added {}: log in to it next", str_of(&a, "name")));
            render();
            // the name first, as the Electron app opened it for editing
            let id = str_of(&a, "id").to_string();
            rt::later(0.05, move || rename(&id));
        }
        Err(e) => crate::views::toast_error(&e),
    }
}

/// Renames an account in place (its name becomes a text box), else with a dialog.
fn rename(id: &str) {
    let Some(mut x) = app::with(|a| acc::get(&a.store, id)) else { return };
    let old = str_of(&x, "name").to_string();
    let label = w(&format!("acc.name:{id}"));
    if label != R_INVALID_ID {
        let idc = id.to_string();
        lively::rename_in_place(label, &old, r#"Width="220""#, move |name| {
            let name: String = name.trim().chars().take(40).collect();
            app::with(|a| {
                if let Some(mut x) = acc::get(&a.store, &idc) {
                    x["name"] = json!(name);
                    acc::put(&a.store, &x);
                }
            });
            render();
        });
        return;
    }
    let Some(name) = crate::views::prompt("Rename account", "", &old) else { return };
    let name: String = name.trim().chars().take(40).collect();
    x["name"] = json!(if name.is_empty() { old } else { name });
    app::with(|a| acc::put(&a.store, &x));
    render();
}

fn moved(id: &str, dir: i32) {
    app::with(|a| acc::move_by(&a.store, id, dir));
    render();
}

/// An account dragged before or after another of its CLI: its new place in the rotation.
fn reorder(cli: &str, dragged: &str, over: &str, after: bool) {
    // dragging shows the rotation order from now on
    sort::dragged(SORT_KEY);
    app::with(|a| {
        let list = acc::list(&a.store, Some(cli));
        if !list.iter().any(|x| str_of(x, "id") == dragged) {
            return; // (an account of another CLI)
        }
        let ids: Vec<String> = list.iter().map(|x| str_of(x, "id").to_string()).collect();
        for (i, id) in lively::moved(&ids, dragged, over, after).iter().enumerate() {
            if let Some(mut x) = list.iter().find(|x| str_of(x, "id") == id).cloned() {
                if x.get("order").and_then(Value::as_i64) != Some(i as i64) {
                    x["order"] = json!(i);
                    acc::put(&a.store, &x);
                }
            }
        }
    });
    render();
}

/// The right-click menu of an account: the same actions as its buttons.
fn account_menu(id: &str, x: f32, y: f32) {
    let Some(a) = app::with(|s| acc::get(&s.store, id)) else { return };
    let status = acc::login_status(&a);
    let live = st(|s| s.sessions.get(id).is_some_and(|x| x.is_live()));
    let rotate = a.get("rotate").and_then(Value::as_bool).unwrap_or(true);
    let e = esc(id);
    let mut items: Vec<(&str, String)> = Vec::new();
    if live {
        items.push(("Show the terminal", format!("acc.show:{e}")));
        items.push(("Stop the login", format!("acc.stop:{e}")));
    } else {
        items.push((if status.logged_in == Some(true) { "Log in again" } else { "Log in" }, format!("acc.login:{e}")));
        items.push(("Log out", if status.logged_in != Some(false) { format!("acc.logout:{e}") } else { String::new() }));
    }
    items.push(("-", String::new()));
    if acc::can_fetch_usage(&a) {
        items.push(("Get usage", if status.logged_in != Some(false) { format!("acc.usage:{e}") } else { String::new() }));
    }
    items.push(("Reset time…", format!("acc.reset:{e}")));
    items.push(("Set as default", if app::with(|s| acc::is_default(&s.store, &a)) { String::new() } else { format!("acc.default:{e}") }));
    items.push(("-", String::new()));
    items.push((if rotate { "Take out of the rotation" } else { "Put in the rotation" }, format!("acc.rotate-toggle:{e}")));
    items.push(("Earlier in the rotation", format!("acc.up:{e}")));
    items.push(("Later in the rotation", format!("acc.down:{e}")));
    items.push(("-", String::new()));
    items.push(("Copy command", format!("acc.copy:{e}")));
    items.push(("Rename", format!("acc.rename:{e}")));
    if !acc::is_builtin(&a) {
        items.push(("-", String::new()));
        items.push(("Delete", if in_use(id) { String::new() } else { format!("acc.delete:{e}") }));
    }
    ui::context_menu(app::window(), x, y, &items);
}

// ---------- bulk delete (src/views/bulk.rs) ----------

/// The bulk key of the accounts list (every CLI's accounts but their built-in logins).
const BULK: &str = "accounts.list";

/// The agents tied to an account (it runs with it now or starts with it): (name, running).
fn users_of(id: &str) -> Vec<(String, bool)> {
    app::with(|a| a.agents.iter().filter_map(|g| agent_account(&a.store, g, &a.manager).filter(|(x, _)| x == id).map(|(_, live)| (g.name(), live))).collect())
}

fn names(list: &[String]) -> String {
    let mut s = list.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > 3 {
        s.push_str(&format!(" +{}", list.len() - 3));
    }
    s
}

fn register_bulk() {
    use crate::views::bulk::{self, Action, List, Worker};
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Each account's login and profile folder are deleted (no Undo); the chats stay in the CLI's own folder.")
        .applies(|id, _| {
            let Some(a) = app::with(|x| acc::get(&x.store, id)) else { return Err("gone".into()) };
            if acc::is_builtin(&a) {
                return Err(String::new());
            }
            let running: Vec<String> = users_of(id).into_iter().filter(|u| u.1).map(|u| u.0).collect();
            if running.is_empty() {
                Ok(())
            } else {
                Err(format!("in use by running {}: stop it or switch it to another account first", names(&running)))
            }
        })
        .warn(|id, _| {
            let mut w = Vec::new();
            let later: Vec<String> = users_of(id).into_iter().map(|u| u.0).collect();
            if !later.is_empty() {
                w.push(format!("{} start{} with it: from now on with the CLI's default account", names(&later), if later.len() == 1 { "s" } else { "" }));
            }
            if st(|s| s.sessions.get(id).is_some_and(|x| x.is_live())) {
                w.push("its login terminal is stopped".to_string());
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(|id, _| {
            let a = app::with(|x| acc::get(&x.store, id))?;
            let email = acc::login_status(&a).email;
            // (its profile folder by name: the whole path is in the header of the menu)
            Some(if email.is_empty() { acc::dir_of(&a).and_then(|d| d.file_name().map(|n| format!("folder {}", n.to_string_lossy()))).unwrap_or_default() } else { email })
        })
        .notes(|ids, _| {
            let default: Vec<String> = app::with(|x| ids.iter().filter_map(|i| acc::get(&x.store, i)).filter(|a| acc::is_default(&x.store, a)).map(|a| str_of(&a, "name").to_string()).collect());
            if default.is_empty() {
                Vec::new()
            } else {
                vec![format!("{} {} the default of its CLI: the CLI's own login becomes the default again.", names(&default), if default.len() == 1 { "is" } else { "are" })]
            }
        })
        // the store lives on the app's thread: each id is deleted there, the run's thread waits for it
        .run(|_| {
            Ok(Box::new(|id: &str, _o: &crate::views::bulk::Opts| {
                let id = id.to_string();
                bulk::on_ui(move || web::delete_quiet(&id))?.map(|_| String::new())
            }) as Worker)
        });
    bulk::register(
        BULK,
        List::new("account", "accounts").action(delete).redraw(render).done(|_| {
            render();
            crate::views::workspace::render_list();
        }),
    );
}

/// Whether an agent runs with this account now.
fn in_use(id: &str) -> bool {
    app::with(|a| a.agents.iter().any(|g| agent_account(&a.store, g, &a.manager).is_some_and(|(x, live)| live && x == id)))
}

/// Deletes an account: Undo brings it back (and the agents that used it) for a few seconds; its profile folder
/// is removed after that.
fn delete(id: &str) {
    st(|s| s.armed = None);
    if in_use(id) {
        return crate::views::toast_error("An agent is running with this account: stop it or switch it to another account first.");
    }
    let Some(a) = app::with(|x| acc::get(&x.store, id)) else { return };
    if acc::is_builtin(&a) {
        return crate::views::toast_error("The default account of a CLI cannot be removed.");
    }
    if st(|s| s.shown.as_deref() == Some(id)) {
        close_terminal();
    }
    if let Some(s) = st(|s| s.sessions.remove(id)) {
        s.stop();
    }
    // the agents that started with it start with the CLI's default account from now on
    let users: Vec<String> = app::with(|x| {
        let users: Vec<String> = x.store.items("agents").into_iter().filter(|g| str_of(g, "account") == id).map(|g| str_of(&g, "id").to_string()).collect();
        x.store.delete("accounts", id);
        for gid in &users {
            if let Some(mut g) = x.store.items("agents").into_iter().find(|g| str_of(g, "id") == gid) {
                g["account"] = json!("");
                x.store.put("agents", gid, &g);
            }
        }
        x.reload_agents();
        users
    });
    render();
    let idc = id.to_string();
    let a2 = a.clone();
    lively::undoable(
        &format!("Account \"{}\" deleted", str_of(&a, "name")),
        move || {
            app::with(|x| {
                acc::put(&x.store, &a2);
                for gid in &users {
                    if let Some(mut g) = x.store.items("agents").into_iter().find(|g| str_of(g, "id") == gid) {
                        g["account"] = json!(idc);
                        x.store.put("agents", gid, &g);
                    }
                }
                x.reload_agents();
            });
            render();
            crate::views::motion::toast_ok("Account restored");
        },
        move || {
            // its profile folder (the links to the CLI's folders and the login), unless it came back meanwhile
            let id = str_of(&a, "id").to_string();
            if app::with(|x| acc::get(&x.store, &id)).is_some() {
                return;
            }
            // (the removal of the accounts module: it finds the account, then removes it with its folder)
            app::with(|x| {
                acc::put(&x.store, &a);
                let _ = acc::remove(&x.store, &id);
            });
        },
    );
}

/// The CLI's own login (or logout) in a terminal of the account.
fn login(id: &str, log_in: bool) {
    st(|s| s.armed = None);
    let Some(a) = app::with(|x| acc::get(&x.store, id)) else { return };
    let Some(spec) = acc::spec(str_of(&a, "cli")) else { return };
    if st(|s| s.sessions.get(id).is_some_and(|x| x.is_live())) {
        return show_terminal(id);
    }
    let Some(bash) = crate::agents::which("bash") else { return crate::views::toast_error("bash was not found.") };
    let method = {
        let c = w(&format!("acc.method:{id}"));
        if c == R_INVALID_ID {
            String::new()
        } else {
            spec.login_methods.get(wg::combo_selected(c).max(0) as usize).map(|m| m.0.to_string()).unwrap_or_default()
        }
    };
    let (command, hint) = if log_in { (spec.login(&method), spec.login_hint) } else { (spec.logout(), spec.logout_hint) };
    let login = acc::launch_for(&a, in_use(id));
    let line = format!("{}{command}", login.prefix);
    let banner = format!(
        "\x1b[1m{} · {}\x1b[0m\r\n\x1b[90m$ {command}\x1b[0m\r\n{}\r\n",
        spec.label,
        str_of(&a, "name"),
        if hint.is_empty() { String::new() } else { format!("\x1b[33m{hint}\x1b[0m\r\n") }
    );
    let (program, args) = env::clean_launch(&bash, vec!["-l".into(), "-c".into(), line]);
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: login.env, banner };
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            let old = st(|x| x.sessions.insert(id.to_string(), s));
            if let Some(old) = old {
                old.stop();
            }
            // a new session: the view attaches it again
            st(|x| {
                if x.shown.as_deref() == Some(id) {
                    x.shown = None;
                }
            });
            show_terminal(id);
        }
        Err(e) => crate::views::toast_error(&format!("Could not start the {} login: {e}", spec.label)),
    }
}

fn stop(id: &str) {
    if let Some(s) = st(|s| s.sessions.get(id).cloned()) {
        s.stop();
    }
    render();
}

fn show_terminal(id: &str) {
    let Some(a) = app::with(|x| acc::get(&x.store, id)) else { return };
    let label = acc::spec(str_of(&a, "cli")).map(|s| s.label).unwrap_or("");
    ui::visible(w("acc.term"), true);
    ui::set_text(w("acc.term-title"), &format!("{label} · {}", str_of(&a, "name")));
    let (term, session, same) = st(|s| {
        let same = s.shown.as_deref() == Some(id);
        s.shown = Some(id.to_string());
        if !same {
            s.links.clear();
        }
        (s.term.clone(), s.sessions.get(id).cloned(), same)
    });
    if let Some(t) = term {
        if !same {
            t.attach(session);
        }
        t.focus();
    }
    render_links();
    render();
}

fn close_terminal() {
    st(|s| {
        s.shown = None;
        s.links.clear();
    });
    if let Some(t) = st(|s| s.term.clone()) {
        t.attach(None);
    }
    ui::visible(w("acc.term"), false);
    render();
}

/// The sign-in links the CLI prints, as buttons (a long link wraps in the terminal and is hard to copy).
fn find_links() {
    let Some(session) = st(|s| s.shown.as_ref().and_then(|id| s.sessions.get(id).cloned())) else { return };
    let text = session.text(400);
    let re = regex::Regex::new(r#"https?://[^\s'"<>]+"#).unwrap();
    let want = regex::Regex::new("(?i)auth|login|oauth|device|code|accounts|signin").unwrap();
    let mut found: Vec<String> = Vec::new();
    for m in re.find_iter(&text) {
        let u = m.as_str().to_string();
        if want.is_match(&u) && !found.contains(&u) {
            found.push(u);
        }
    }
    let skip = found.len().saturating_sub(3);
    let found: Vec<String> = found.into_iter().skip(skip).collect();
    if st(|s| s.links != found) {
        st(|s| s.links = found);
        render_links();
    }
}

fn render_links() {
    let host = w("acc.links");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    for (i, u) in st(|s| s.links.clone()).iter().enumerate() {
        ui::add_xml(
            host,
            &format!(
                r#"<HBox Spacing="6"><Button Text="Open login link" Style="Primary" OnClicked="acc.open-link:{i}"/><Label Class="mono" Text="{u}" Tooltip="{u}" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Copy" OnClicked="acc.copy-link:{i}"/></HBox>"#,
                u = esc(u)
            ),
        );
    }
}

fn send_code() {
    let code = ui::input_text(w("acc.code")).trim().to_string();
    let Some(t) = st(|s| s.term.clone()) else { return };
    let Some(s) = t.session().filter(|s| s.is_live()) else { return };
    if code.is_empty() {
        return;
    }
    t.paste(&code);
    rt::later(0.15, move || s.write(b"\r"));
    ui::set_input_text(w("acc.code"), "");
    t.focus();
}

// ---------- the reset time of an account, its usage read again ----------

/// "19:00", "7:5", "19" -> (hour, minute)
fn parse_time(text: &str) -> Option<(u32, u32)> {
    let t = text.trim();
    let (h, m) = t.split_once([':', '.']).unwrap_or((t, "0"));
    let (h, m) = (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// The dialog of an account's quota reset: none, or every day, week or month at a time.
fn reset_dialog(id: &str) {
    let Some(mut a) = app::with(|x| acc::get(&x.store, id)) else { return };
    let now_set = acc::reset_of(&a);
    let r = now_set.clone().unwrap_or(acc::Reset { kind: String::new(), hour: 0, minute: 0, weekday: 0, day: 1 });
    let kind_i = ["", "daily", "weekly", "monthly"].iter().position(|k| *k == r.kind).unwrap_or(0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="460">
  <VBox Spacing="10">
    <Label Text="Quota reset of {name}" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="When the quota of this account comes back, in this machine's time. An account that hit its limit counts as free again at this time, or at the time its CLI named, whichever is earlier."/>
    <HBox Spacing="8"><Label Text="Resets" Width="80" Slot.VAlign="Center"/><ComboBox Name="accr.kind" Items="No schedule|Every day|Every week|Every month" Selected="{kind_i}" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Time" Width="80" Slot.VAlign="Center"/><TextInput Name="accr.time" Text="{time}" Placeholder="HH:MM" Width="100"/><Label Class="muted" Text="24 hours, e.g. 19:00" Slot.VAlign="Center"/></HBox>
    <HBox Spacing="8"><Label Text="Weekday" Width="80" Slot.VAlign="Center"/><ComboBox Name="accr.weekday" Items="{days}" Selected="{weekday}" Slot.Fill="1"/><Label Class="muted" Text="for every week" Slot.VAlign="Center"/></HBox>
    <HBox Spacing="8"><Label Text="Day" Width="80" Slot.VAlign="Center"/><TextInput Name="accr.day" Text="{day}" Width="100"/><Label Class="muted" Text="for every month (1-31; the last day of a shorter month)" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Save" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        name = esc(str_of(&a, "name")),
        time = format!("{:02}:{:02}", r.hour, r.minute),
        days = acc::WEEKDAYS.join("|"),
        weekday = r.weekday,
        day = r.day,
    );
    let (res, c) = crate::views::run_dialog(&xml);
    if res != 1 {
        return;
    }
    let kind = ["", "daily", "weekly", "monthly"][unsafe { Rcombo_box_get_selected(find(c, "accr.kind")) }.clamp(0, 3) as usize];
    let new = if kind.is_empty() {
        None
    } else {
        let Some((hour, minute)) = parse_time(&ui::input_text(find(c, "accr.time"))) else {
            return crate::views::toast_error("The time is not one: write it as HH:MM, e.g. 19:00.");
        };
        let day = match ui::input_text(find(c, "accr.day")).trim().parse::<u32>() {
            Ok(d) if (1..=31).contains(&d) => d,
            _ if kind != "monthly" => 1,
            _ => return crate::views::toast_error("The day of the month is a number from 1 to 31."),
        };
        Some(acc::Reset { kind: kind.to_string(), hour, minute, weekday: unsafe { Rcombo_box_get_selected(find(c, "accr.weekday")) }.clamp(0, 6) as u32, day })
    };
    if new == now_set {
        return;
    }
    acc::set_reset(&mut a, new.as_ref());
    app::with(|x| acc::put(&x.store, &a));
    match &new {
        Some(r) => crate::views::toast(&format!("{}: its quota resets {}", str_of(&a, "name"), acc::reset_text(r))),
        None => crate::views::toast(&format!("{}: no reset schedule", str_of(&a, "name"))),
    }
    crate::views::workspace::render_list();
    render();
}

/// The lines of what `/usage` printed that tell how much of the plan is used ("Current week (all models): 12% used
/// · resets ...").
fn usage_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| l.contains("% used")).map(|l| l.chars().take(120).collect()).collect()
}

/// Asks the CLI of each account for its usage, one after the other, off the window's thread.
fn fetch_usage(ids: Vec<String>) {
    let accounts: Vec<Value> = app::with(|a| ids.iter().filter_map(|id| acc::get(&a.store, id)).collect());
    let accounts: Vec<Value> = accounts.into_iter().filter(|a| st(|s| s.fetching.insert(str_of(a, "id").to_string()))).collect();
    if accounts.is_empty() {
        return;
    }
    render();
    let many = accounts.len() > 1;
    std::thread::spawn(move || {
        for a in accounts {
            let r = acc::fetch_usage(&a);
            rt::post(move || {
                let (id, name) = (str_of(&a, "id").to_string(), str_of(&a, "name").to_string());
                st(|s| s.fetching.remove(&id));
                match r {
                    Ok(text) => {
                        let freed = app::with(|x| acc::clear_if_free(&x.store, &id));
                        let lines = usage_lines(&text);
                        let what = if lines.is_empty() { "its usage was read again".to_string() } else { lines.join(" · ") };
                        crate::views::toast(&format!("{name}: {what}{}", if freed { " (no longer limited)" } else { "" }));
                    }
                    Err(e) if many => crate::views::toast_error(&format!("{name}: {e}")),
                    Err(e) => ui::alert(app::window(), &format!("Usage of {name}"), &e),
                }
                crate::views::workspace::render_list();
                render();
            });
        }
    });
}

// ---------- for the Workspace: the account of an agent ----------

/// The account an agent runs with now, or starts with.
pub struct AccountNote {
    pub name: String,
    /// "Runs with the account X (mail, plan)" / "Starts with ..."
    pub detail: String,
    pub running: bool,
    pub limited: bool,
}

pub fn account_note(agent: &crate::agents::Agent) -> Option<AccountNote> {
    let (id, running) = app::with(|a| agent_account(&a.store, agent, &a.manager))?;
    let a = app::with(|x| acc::get(&x.store, &id))?;
    // (a CLI keeps its login in a file that can be large: read at most every five seconds for each account)
    let t = now();
    let status = match st(|s| s.status_cache.get(&id).filter(|(at, _)| t - at < 5000).map(|(_, x)| x.clone())) {
        Some(x) => x,
        None => {
            let x = acc::login_status(&a);
            st(|s| s.status_cache.insert(id.clone(), (t, x.clone())));
            x
        }
    };
    let name = str_of(&a, "name").to_string();
    let limited = acc::is_limited(&a, &status, t);
    let who: Vec<&str> = [status.email.as_str(), status.plan.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
    let mut detail = format!("{} the account {name}", if running { "Runs with" } else { "Starts with" });
    if !who.is_empty() {
        detail += &format!(" ({})", who.join(", "));
    }
    if app::with(|x| acc::is_default(&x.store, &a)) {
        detail += " · the default of its CLI";
    }
    if limited {
        let until = acc::limited_until(&a).filter(|u| *u > t).map(|u| format!(" until {}", time::long_when(u))).unwrap_or_default();
        detail += &format!(" · at its usage limit{until}");
    }
    let cli = cli_of(&agent.id());
    let home = app::with(|x| acc::home_of(&x.store, &agent.0, &cli));
    let moved = home.as_ref().is_some_and(|h| str_of(h, "id") != id);
    if moved {
        detail += &format!(" · moved here at a usage limit: it goes back to {} once that is free", home.as_ref().map(|h| str_of(h, "name")).unwrap_or("its account"));
    } else if acc::follows_default(&agent.0) {
        detail += " · it follows the default account";
    } else {
        detail += " · tied to this account";
    }
    detail += " · click to change";
    Some(AccountNote { name, detail, running, limited })
}

/// The accounts an agent of CLI `cli` can use, for a list to pick from: (account id, text). The first entry (id "")
/// is "Follow the default account".
pub fn account_choices(cli: &str) -> Vec<(String, String)> {
    if acc::spec(cli).is_none() {
        return Vec::new();
    }
    let (list, default) = app::with(|a| (acc::list(&a.store, Some(cli)), acc::default_of(&a.store, cli)));
    let default_name = default.as_ref().map(|d| str_of(d, "name")).unwrap_or("none");
    let mut out = vec![(String::new(), format!("Follow the default account ({default_name})"))];
    let t = now();
    for a in &list {
        let status = acc::login_status(a);
        let mut text = str_of(a, "name").to_string();
        if !status.email.is_empty() {
            text += &format!("  ·  {}", status.email);
        }
        if status.logged_in == Some(false) {
            text += "  ·  not signed in";
        } else if acc::is_limited(a, &status, t) {
            text += "  ·  at its limit";
        }
        out.push((str_of(a, "id").to_string(), text));
    }
    out
}

/// The menu of an agent's account (its card): follow the default, or tie it to one account.
pub fn agent_account_menu(agent_id: &str, x: f32, y: f32) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    if !agent.run_as().is_empty() {
        return crate::views::toast(&format!("{} runs as {}: it uses that user's own login.", agent.name(), agent.run_as()));
    }
    let cli = cli_of(agent_id);
    let choices = account_choices(&cli);
    if choices.is_empty() {
        return crate::views::toast(&format!("{} does not run an agent CLI with accounts.", agent.name()));
    }
    let home = if acc::follows_default(&agent.0) { String::new() } else { agent.0.get("account").and_then(Value::as_str).unwrap_or("").to_string() };
    let e = esc(agent_id);
    let mut items: Vec<(String, String)> = choices.iter().map(|(id, text)| (format!("{}{text}", if *id == home { "✓  " } else { "     " }), format!("agent.account-set:{e}|{}", esc(id)))).collect();
    if let Some(back) = return_offer(&agent) {
        items.push(("-".into(), String::new()));
        items.push((format!("Back to {back} now"), format!("agent.back-default:{e}")));
    }
    items.push(("-".into(), String::new()));
    items.push(("Accounts…".into(), "agent.accounts-menu".into()));
    let refs: Vec<(&str, String)> = items.iter().map(|(t, a)| (t.as_str(), a.clone())).collect();
    ui::context_menu(app::window(), x, y, &refs);
}

/// From that menu, or Edit agent: "" = follow the default account, else tied to the account.
pub fn set_agent_account(agent_id: &str, account_id: &str) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    let r = if account_id.is_empty() { change_account(agent_id, Choice::FollowDefault, false) } else { change_account(agent_id, Choice::Tied(account_id), false) };
    match r {
        Ok(()) => {
            let cli = cli_of(agent_id);
            let now_on = app::with(|a| a.agent(agent_id).and_then(|g| acc::for_agent(&a.store, &g.0, &cli))).map(|a| str_of(&a, "name").to_string()).unwrap_or_default();
            crate::views::toast(&if account_id.is_empty() { format!("{} follows the default account ({now_on}).", agent.name()) } else { format!("{} is tied to the account {now_on}.", agent.name()) });
        }
        Err(e) => crate::views::toast_error(&e),
    }
    render();
}

// ---------- back to the default account once its quota was reset ----------

/// The default account a running agent can go back to (for its card): its name. None for an agent that is not
/// running, was not moved off the default at a limit, or whose default is still limited.
pub fn return_offer(agent: &crate::agents::Agent) -> Option<String> {
    if agent.0.get("accountNow").and_then(Value::as_str).is_none_or(str::is_empty) {
        return None;
    }
    let id = agent.id();
    if !app::with(|a| a.manager.is_live(&id)) {
        return None;
    }
    let cli = cli_of(&id);
    app::with(|a| acc::return_target(&a.store, &agent.0, &cli)).map(|d| str_of(&d, "name").to_string())
}

/// The agent's card: "Back to default". The running agent is started again with the default account and resumes
/// its chat.
pub fn back_to_default(agent_id: &str) {
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    let cli = cli_of(agent_id);
    let Some(default) = app::with(|a| acc::return_target(&a.store, &agent.0, &cli)) else {
        crate::views::workspace::render_list();
        return crate::views::toast(&format!("{}: its default account is not free (any more).", agent.name()));
    };
    match change_account(agent_id, Choice::Home, false) {
        Ok(()) => crate::views::toast(&format!("{}: back on {}.", agent.name(), str_of(&default, "name"))),
        Err(e) => crate::views::toast_error(&format!("{}: {e}", agent.name())),
    }
    render();
}

/// Every second: the agents that went back to their default account at their start are shown with it; every ten
/// seconds: a running agent whose default account is free again is told about, once.
fn return_tick() {
    let back = acc::take_returned();
    if !back.is_empty() {
        app::with(|a| a.reload_agents());
        for (agent_id, account) in &back {
            let name = app::with(|a| a.agent(agent_id).map(|g| g.name())).unwrap_or_default();
            crate::views::toast(&format!("{name}: the quota of {account} was reset, so it runs with it again."));
        }
        crate::views::workspace::render_list();
        render();
    }
    if st(|s| {
        s.ticks += 1;
        s.ticks % 10 != 0
    }) {
        return;
    }
    let moved: Vec<crate::agents::Agent> = app::with(|a| a.agents.iter().filter(|g| g.0.get("accountNow").and_then(Value::as_str).is_some_and(|x| !x.is_empty())).cloned().collect());
    let mut offers: HashSet<(String, String)> = HashSet::new();
    let mut fresh: Vec<(String, String, String)> = Vec::new();
    for g in &moved {
        let Some(account) = return_offer(g) else { continue };
        let key = (g.id(), account.clone());
        if st(|s| s.noticed.insert(key.clone())) {
            fresh.push((g.name(), account, g.id()));
        }
        offers.insert(key);
    }
    // an offer that ended (the agent stopped, went back or the default is limited again) may be told again later
    st(|s| s.noticed.retain(|k| offers.contains(k)));
    if fresh.is_empty() {
        return;
    }
    for (agent, account, agent_id) in &fresh {
        let text = format!("{agent}: the quota of {account} was reset. Press \"Back to {account}\" on its card, or it goes back at its next start.");
        crate::views::toast(&text);
        crate::tray::notify("Neximus: quota reset", &text);
        crate::server::notify::push("agent.limit", "Neximus: quota reset", &text, json!({ "agentId": agent_id, "reset": true }));
    }
    crate::views::workspace::render_list();
}

// ---------- at the usage limit ----------

/// Starts the limit watcher (once). src/main.rs should call it at start; the menus of this port call it too.
pub fn init() {
    if st(|s| std::mem::replace(&mut s.inited, true)) || env::headless() {
        return;
    }
    rt::on_arg("agent.back-default", |id, _| back_to_default(id));
    rt::on_arg("agent.account", |id, _| {
        let (x, y) = lively::mouse();
        agent_account_menu(id, x, y);
    });
    rt::on_arg("agent.account-set", |arg, _| {
        let (agent, account) = arg.split_once('|').unwrap_or((arg, ""));
        set_agent_account(agent, account);
    });
    rt::on("agent.accounts-menu", || crate::show_view("accounts"));
    rt::every(1.0, || {
        watch_tick();
        typing_tick();
        return_tick();
        true
    });
}

fn cli_of(agent_id: &str) -> String {
    app::with(|a| a.agent(agent_id).map(|g| if g.kind() == "none" { a.manager.started_as.get(agent_id).cloned().unwrap_or_default() } else { g.kind() })).unwrap_or_default()
}

fn watch_tick() {
    // (agent id, account id, session) of the agents that run with an account
    let running: Vec<(String, String, Arc<Session>)> = app::with(|a| {
        a.agents
            .iter()
            .filter_map(|g| {
                let id = g.id();
                let s = a.manager.session(&id).filter(|s| s.is_live())?;
                Some((id.clone(), acc::running_account(&id)?, s))
            })
            .collect()
    });
    // agents that ended: their use of the account ends
    let ended: Vec<String> = app::with(|a| a.agents.iter().map(|g| g.id()).filter(|id| acc::running_account(id).is_some() && !a.manager.is_live(id)).collect());
    for id in ended {
        acc::agent_stopped(&id);
    }
    let live: HashSet<String> = running.iter().map(|r| r.0.clone()).collect();
    st(|s| s.watches.retain(|k, _| live.contains(k)));
    let t = now();
    let mut fire: Vec<(String, String, Pending)> = Vec::new();
    for (agent, account, session) in running {
        let Some(spec) = acc::spec(&cli_of(&agent)) else { continue };
        let text = session.text(80);
        let h = hash(&text);
        let lines = acc::limit_lines(&text);
        let done = st(|s| {
            let fresh = || Watch { started_at: session.started_at, seen: HashSet::new(), last_hash: 0, last_out: t, pending: None };
            let w = s.watches.entry(agent.clone()).or_insert_with(fresh);
            if w.started_at != session.started_at {
                *w = fresh();
            }
            if w.last_hash != h {
                w.last_hash = h;
                w.last_out = t;
            }
            if t - w.started_at < IGNORE_MS {
                w.seen.extend(lines.iter().cloned());
                return None;
            }
            for line in &lines {
                let new = w.seen.insert(line.clone());
                if let Some(p) = &mut w.pending {
                    if new && p.until.is_none() {
                        p.until = spec.reset_in(line).and_then(|r| acc::parse_reset(&r, t));
                    }
                    continue;
                }
                if new && spec.is_limit_line(line) {
                    let until = spec.reset_in(line).and_then(|r| acc::parse_reset(&r, t));
                    w.pending = Some(Pending { line: line.chars().take(200).collect(), at: t, until });
                }
            }
            let p = w.pending.as_ref()?;
            if t - w.last_out >= QUIET_MS {
                return w.pending.take();
            }
            if t - p.at > GIVE_UP_MS {
                w.pending = None;
            }
            None
        });
        if let Some(p) = done {
            fire.push((agent, account, p));
        }
    }
    for (agent, account, p) in fire {
        on_limit(&agent, &account, p);
    }
}

fn on_limit(agent_id: &str, account_id: &str, p: Pending) {
    let Some(account) = app::with(|a| acc::mark_limited(&a.store, account_id, p.until, &p.line)) else { return };
    let Some(agent) = app::with(|a| a.agent(agent_id)) else { return };
    if acc::running_account(agent_id).as_deref() != Some(account_id) {
        return;
    }
    let label = acc::spec(str_of(&account, "cli")).map(|s| s.label).unwrap_or("");
    let name = str_of(&account, "name").to_string();
    let when = acc::limited_until(&account).map(|u| format!(" (until {})", time::long_when(u))).unwrap_or_default();
    crate::server::notify::push(
        "agent.limit",
        &format!("{}: usage limit", agent.name()),
        &format!("{label} account {name} hit its usage limit{when}."),
        json!({ "agentId": agent_id, "accountId": account_id }),
    );
    if agent.0.get("autoSwitch").and_then(Value::as_bool) == Some(false) {
        crate::views::toast(&format!("{}: {label} account {name} hit its usage limit{when}.", agent.name()));
        render();
        return;
    }
    let next = app::with(|a| acc::next(&a.store, account_id));
    let Some(next) = next else {
        crate::views::toast_error(&format!("{}: {label} account {name} hit its usage limit{when}, and no other account of {label} is free.", agent.name()));
        if let Some(s) = app::with(|a| a.manager.session(agent_id)) {
            s.feed(format!("\r\n[neximus] {name} hit its limit; no other {label} account is free.\r\n").as_bytes());
        }
        render();
        return;
    };
    crate::views::toast(&format!("{}: {name} hit its usage limit{when}; going on with {}.", agent.name(), str_of(&next, "name")));
    if let Err(e) = switch_agent(agent_id, str_of(&next, "id"), true) {
        crate::views::toast_error(&format!("{}: switching to {} failed: {e}", agent.name(), str_of(&next, "name")));
    }
    render();
}

/// What the account of an agent becomes.
#[derive(Clone, Copy)]
pub enum Choice<'a> {
    /// moved to this account at a usage limit: for now, until its home account is free again
    Moved(&'a str),
    /// tied to this account by the user: its home from now on
    Tied(&'a str),
    /// follows the default account of its CLI
    FollowDefault,
    /// back to its home account (the move at a usage limit ends)
    Home,
}

/// Puts an agent on another account of its CLI at a usage limit (auto), or ties it to one (by the user).
pub fn switch_agent(agent_id: &str, account_id: &str, auto: bool) -> Result<(), String> {
    change_account(agent_id, if auto { Choice::Moved(account_id) } else { Choice::Tied(account_id) }, auto)
}

/// Changes the account of an agent (for the Workspace: the agent's card, its menu and Edit agent). A running agent
/// whose account changes is started again with the new one and resumes its chat; after an automatic switch the
/// "go on" text of this menu is typed in once the CLI is ready.
pub fn change_account(agent_id: &str, choice: Choice, auto: bool) -> Result<(), String> {
    let agent = app::with(|a| a.agent(agent_id)).ok_or("Agent not found.")?;
    let kind = agent.kind();
    let as_kind = if kind == "none" { app::with(|a| a.manager.started_as.get(agent_id).cloned()) } else { None };
    let cli = as_kind.clone().unwrap_or(kind.clone());
    let label = |c: &str| acc::spec(c).map(|s| s.label).unwrap_or("").to_string();
    if acc::spec(&cli).is_none() {
        return Err(format!("{} does not run an agent CLI with accounts.", agent.name()));
    }
    if let Choice::Moved(account_id) | Choice::Tied(account_id) = choice {
        let target = app::with(|a| acc::get(&a.store, account_id)).ok_or("Account not found.")?;
        if str_of(&target, "cli") != cli {
            return Err(format!("{} is an account of {}, not of {}.", str_of(&target, "name"), label(str_of(&target, "cli")), label(&cli)));
        }
    }
    if !agent.run_as().is_empty() {
        return Err(format!("{} runs as {}: it uses that user's own login.", agent.name(), agent.run_as()));
    }
    let id_of = |a: Option<Value>| a.map(|a| str_of(&a, "id").to_string());
    let was = app::with(|a| id_of(acc::for_agent(&a.store, &agent.0, &cli)));
    let mut data = agent.0.clone();
    match choice {
        Choice::Moved(account_id) => {
            // (moved to its home itself: no move at all)
            let home = app::with(|a| id_of(acc::home_of(&a.store, &agent.0, &cli)));
            data["accountNow"] = json!(if home.as_deref() == Some(account_id) { "" } else { account_id });
        }
        Choice::Tied(account_id) => {
            data["account"] = json!(account_id);
            data["accountNow"] = json!("");
        }
        Choice::FollowDefault => {
            data["account"] = json!("");
            data["accountNow"] = json!("");
        }
        Choice::Home => data["accountNow"] = json!(""),
    }
    app::with(|a| {
        a.store.put("agents", agent_id, &data);
        a.reload_agents();
    });
    crate::views::workspace::render_list();
    let target = app::with(|a| acc::for_agent(&a.store, &data, &cli)).ok_or("Account not found.")?;
    let account_id = str_of(&target, "id").to_string();
    let live = app::with(|a| a.manager.is_live(agent_id));
    // (an agent that kept running while the app was closed: it runs with the account it was on)
    if !live || acc::running_account(agent_id).or(was).as_deref() == Some(account_id.as_str()) {
        return Ok(());
    }
    if let Some(s) = app::with(|a| a.manager.session(agent_id)) {
        s.feed(format!("\r\n[neximus] switching to the account {}...\r\n", str_of(&target, "name")).as_bytes());
    }
    app::with(|a| a.manager.stop(agent_id));
    let id = agent_id.to_string();
    let started = now();
    rt::every(0.1, move || {
        if app::with(|a| a.manager.is_live(&id)) {
            if now() - started > 10_000 {
                crate::views::toast_error("The agent did not stop: switch again once it has.");
                return false;
            }
            return true;
        }
        acc::agent_stopped(&id);
        crate::views::workspace::start(&id, as_kind.as_deref());
        crate::views::workspace::render_list();
        if auto {
            let text = app::with(|a| a.setting_str("accountContinue", "continue"));
            if !text.trim().is_empty() {
                st(|s| s.typing.insert(id.clone(), (now(), 0, now(), text)));
            }
        }
        false
    });
    Ok(())
}

/// Types the "go on" text into an agent's CLI once it has been quiet for a moment (it is waiting for input).
fn typing_tick() {
    let list: Vec<String> = st(|s| s.typing.keys().cloned().collect());
    for id in list {
        let Some(s) = app::with(|a| a.manager.session(&id)).filter(|s| s.is_live()) else {
            st(|x| x.typing.remove(&id));
            continue;
        };
        let h = hash(&s.text(40));
        let t = now();
        let ready = st(|x| {
            let e = x.typing.get_mut(&id)?;
            if e.1 != h {
                e.1 = h;
                e.2 = t;
            }
            let age = t - e.0;
            if age > 120_000 {
                x.typing.remove(&id);
                return None;
            }
            if age < 8000 || t - e.2 < 3000 {
                return None;
            }
            x.typing.remove(&id).map(|e| e.3)
        });
        if let Some(text) = ready {
            s.write(text.as_bytes());
            let s2 = s.clone();
            rt::later(0.3, move || s2.write(b"\r"));
        }
    }
}

/// For the web version (src/server/api_workspace.rs): the login terminals of this menu and what its rows show,
/// without its widgets. Call on the app's thread.
pub mod web {
    use super::*;

    /// The login (or logout) terminal of an account, when one was started.
    pub fn session(id: &str) -> Option<Arc<Session>> {
        st(|s| s.sessions.get(id).cloned())
    }

    /// Whether a running agent uses the account.
    pub fn in_use(id: &str) -> bool {
        super::in_use(id)
    }

    pub fn fetching(id: &str) -> bool {
        st(|s| s.fetching.contains(id))
    }

    /// Marks the accounts whose usage is read now (false: already being read).
    pub fn begin_fetch(id: &str) -> bool {
        st(|s| s.fetching.insert(id.to_string()))
    }

    pub fn end_fetch(id: &str) {
        st(|s| s.fetching.remove(id));
        if st(|s| s.built) {
            render();
        }
    }

    /// The CLI's own login (or logout) in a terminal of the account, as the menu's Log in button.
    pub fn login(id: &str, log_in: bool, method: &str) -> Result<(), String> {
        let a = app::with(|x| acc::get(&x.store, id)).ok_or("Account not found.")?;
        let spec = acc::spec(str_of(&a, "cli")).ok_or("Unknown CLI.")?;
        if session(id).is_some_and(|x| x.is_live()) {
            return Ok(());
        }
        let bash = crate::agents::which("bash").ok_or("bash was not found.")?;
        let methods = spec.web_login_methods();
        let method = methods.iter().find(|m| m.0 == method).map(|m| m.0).unwrap_or_else(|| methods.first().map(|m| m.0).unwrap_or(""));
        let (command, hint) = if log_in { (spec.login(method), spec.login_hint) } else { (spec.logout(), spec.logout_hint) };
        let login = acc::launch_for(&a, in_use(id));
        let line = format!("{}{command}", login.prefix);
        let banner = format!(
            "\x1b[1m{} · {}\x1b[0m\r\n\x1b[90m$ {command}\x1b[0m\r\n{}\r\n",
            spec.label,
            str_of(&a, "name"),
            if hint.is_empty() { String::new() } else { format!("\x1b[33m{hint}\x1b[0m\r\n") }
        );
        let (program, args) = env::clean_launch(&bash, vec!["-l".into(), "-c".into(), line]);
        let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: login.env, banner };
        let s = Session::spawn(launch, 120, 32).map_err(|e| format!("Could not start the {} login: {e}", spec.label))?;
        if let Some(old) = st(|x| x.sessions.insert(id.to_string(), s)) {
            old.stop();
        }
        // the desktop menu (when it was built) attaches the new session again
        st(|x| {
            if x.shown.as_deref() == Some(id) {
                x.shown = None;
            }
        });
        if st(|s| s.built) {
            render();
        }
        Ok(())
    }

    pub fn stop(id: &str) {
        super::stop(id);
    }

    /// Deletes an account at once (the page asks first): its profile folder goes, the agents tied to it follow the
    /// default of their CLI.
    pub fn delete(id: &str) -> Result<(), String> {
        delete_quiet(id)?;
        if st(|s| s.built) {
            render();
        }
        crate::views::workspace::render_list();
        Ok(())
    }

    /// `delete` without drawing the lists again (a bulk run draws them once at its end).
    pub fn delete_quiet(id: &str) -> Result<(), String> {
        if in_use(id) {
            return Err("An agent is running with this account: stop it or switch it to another account first.".into());
        }
        if let Some(s) = st(|s| s.sessions.remove(id)) {
            s.stop();
        }
        app::with(|x| {
            acc::remove(&x.store, id)?;
            x.reload_agents();
            Ok::<(), String>(())
        })?;
        Ok(())
    }

    /// The desktop menu and the agents' cards show a change made from the web.
    pub fn changed() {
        if st(|s| s.built) {
            render();
        }
        crate::views::workspace::render_list();
    }
}
