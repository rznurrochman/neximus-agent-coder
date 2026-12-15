//! The Konsole menu: terminals without an agent (legacy/server/konsole.js, legacy/public/js/konsole.js). The list on
//! the left holds the CLIs found on this machine (shells, agent CLIs, REPLs, TUIs) and the favorite profiles; each tab
//! runs one of them, or a command of your own, in a folder. One or two panes (split) show tabs. Tabs are the
//! "konsole" collection, favorites "konsoleProfiles" (the JSON of the Electron app); their programs live as long as
//! the app.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::settings::local::clis::{self, KonsoleCli};
use super::settings::local::env::{self, expand_home, shq};
use super::settings::local::widgets as wg;
use crate::app;
use crate::rt;
use crate::term::{Activity, Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode as SortMode};
use crate::views::workspace::lively;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

const GROUPS: &[(&str, &str)] = &[("shell", "Shells"), ("agent", "Agent CLIs"), ("tool", "Tools")];
const CUSTOM_COLOR: &str = "#fbbf24";

fn group_color(group: &str) -> &'static str {
    match group {
        "shell" => "#4ade80",
        "agent" => "#a78bfa",
        "tool" => "#22d3ee",
        _ => "#94a3b8",
    }
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+Shift+T  /  Alt+Shift+T", "New tab"),
    ("Ctrl+Shift+W  /  Alt+Shift+W", "Close tab"),
    ("Ctrl+Shift+→  /  Ctrl+Tab", "Next tab"),
    ("Ctrl+Shift+←  /  Ctrl+Shift+Tab", "Previous tab"),
    ("Alt+1 … Alt+9", "Go to tab 1-9"),
    ("Ctrl+Shift+D", "Split / unsplit"),
    ("Ctrl+Shift+O", "Other pane"),
    ("Ctrl+Shift+R", "Restart the program"),
    ("Ctrl+Shift+C / V", "Copy / paste in the terminal"),
];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    New(usize),
    Edit,
    Profile,
}

#[derive(Default)]
struct Ko {
    built: bool,
    root: Rid,
    defs: Vec<KonsoleCli>,
    found: HashMap<String, String>,
    checking: bool,
    checked: bool,
    sessions: HashMap<String, Arc<Session>>,
    views: Vec<Rc<TermView>>,
    /// what each view shows: (tab id, the session's start time)
    mounted: [Option<(String, i64)>; 2],
    panes: [Option<String>; 2],
    split: bool,
    focus: usize,
    query: String,
    close_armed: Option<String>,
    profile_armed: Option<String>,
    pending: HashSet<String>,
    sig: String,
    max: Option<usize>,
    side_open: bool,
    narrow: bool,
    drag: Option<String>,
    filling: bool,
    theme_keys: Vec<String>,
    dialog: Option<(Mode, Option<String>)>,
    dialog_keys: Vec<String>,
    dialog_folders: Vec<String>,
    /// what responsive() last applied: (narrow, side shown, maximized, panes one over the other)
    applied: Option<(bool, bool, bool, bool)>,
}

thread_local! {
    static KO: RefCell<Ko> = RefCell::new(Ko::default());
    /// The tab last pressed, and when (double clicks on a tab).
    static LAST_PRESS: RefCell<Option<(String, std::time::Instant)>> = const { RefCell::new(None) };
}

fn ko<R>(f: impl FnOnce(&mut Ko) -> R) -> R {
    KO.with(|k| f(&mut k.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn toast(t: &str) {
    crate::views::toast(t);
}

// ---------- the menu ----------

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    super::accounts::init();
    if !ko(|k| k.built) {
        build(host);
    }
    if !ko(|k| k.checked) {
        refresh();
    }
    responsive();
    render();
    let f = ko(|k| k.focus);
    if let Some(v) = view(f) {
        v.focus();
    }
}

/// "+ New tab".
pub fn action() {
    let pane = ko(|k| k.focus);
    open_dialog(Mode::New(pane), None, json!({}));
}

/// The terminals of this menu with the current colours (after Settings > Terminal changed).
pub fn repaint() {
    for v in ko(|k| k.views.clone()) {
        v.repaint();
    }
}

/// Konsole tabs that are no longer saved (a restored backup): their programs end and the panes move on.
pub fn forget_tabs(ids: &[String]) {
    for id in ids {
        if let Some(s) = ko(|k| k.sessions.remove(id)) {
            s.stop();
        }
    }
    if ko(|k| k.built) {
        render();
    }
}

fn view(i: usize) -> Option<Rc<TermView>> {
    ko(|k| k.views.get(i).cloned())
}

fn layout_file() -> std::path::PathBuf {
    crate::store::data_dir().join("konsole-layout.json")
}

fn load_layout() {
    let v: Value = crate::os::fs::read_to_string(layout_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    ko(|k| {
        let p = |i: usize| v.pointer(&format!("/panes/{i}")).and_then(Value::as_str).map(String::from);
        k.panes = [p(0), p(1)];
        k.split = v.get("split").and_then(Value::as_bool).unwrap_or(false);
        k.focus = if v.get("focus").and_then(Value::as_u64) == Some(1) { 1 } else { 0 };
    });
}

fn save_layout() {
    let v = ko(|k| json!({ "panes": [k.panes[0], k.panes[1]], "split": k.split, "focus": k.focus }));
    let _ = crate::os::fs::write(layout_file(), v.to_string());
}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("konsole.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let views = vec![TermView::new(w("ko.term0")), TermView::new(w("ko.term1"))];
    let mut keys = vec![String::new(), "auto".to_string()];
    let mut labels = vec!["Theme: default".to_string(), "Auto (follow app)".to_string()];
    for p in crate::term::palette::all() {
        keys.push(p.key.into());
        labels.push(p.label.into());
    }
    ko(|k| {
        k.built = true;
        k.root = root;
        k.defs = clis::konsole_clis();
        k.views = views;
        k.theme_keys = keys;
    });
    load_layout();
    for i in 0..2 {
        let combo = w(&format!("ko.theme{i}"));
        unsafe {
            for l in &labels {
                Rcombo_box_add_item(combo, cstr(l).as_ptr());
            }
        }
        wg::on_combo(combo, move |index| {
            if ko(|k| k.filling) {
                return;
            }
            let Some(id) = ko(|k| k.panes[i].clone()) else { return };
            let theme = ko(|k| k.theme_keys.get(index.max(0) as usize).cloned()).unwrap_or_default();
            if let Err(e) = update(&id, &json!({ "theme": theme })) {
                crate::views::toast_error(&e);
            }
            render();
        });
    }

    sort::on_change(SORT_KEY, render_side);
    ui::on_text_changed(w("ko.search"), |t| {
        ko(|k| k.query = t.trim().to_string());
        render_side();
    });
    ui::on_text_committed(w("ko.search"), |_| {
        // Enter opens the first match
        let (profiles, clis, custom) = side_items();
        if let Some(p) = profiles.first() {
            open_profile(&s(p, "id"));
        } else if let Some(c) = clis.first() {
            quick_open(&c.key);
        } else if custom {
            open_dialog(Mode::New(ko(|k| k.focus)), None, json!({ "cli": "custom" }));
        }
    });
    rt::on("ko.refresh", refresh);
    rt::on("ko.side-toggle", || {
        ko(|k| k.side_open = !k.side_open);
        responsive();
    });
    rt::on("ko.new", action);
    rt::on_arg("ko.pane-new", |i, _| open_dialog(Mode::New(i.parse().unwrap_or(0)), None, json!({})));
    rt::on("ko.split", toggle_split);
    rt::on("ko.keys", || {
        let items: Vec<(String, String)> = SHORTCUTS.iter().map(|(keys, label)| (format!("{label}    {keys}"), String::new())).collect();
        let refs: Vec<(&str, String)> = items.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
        let (x, y) = mouse();
        ui::context_menu(app::window(), x, y, &refs);
    });
    rt::on("ko.new-profile", || open_dialog(Mode::Profile, None, json!({})));
    rt::on_arg("ko.edit-profile", |id, _| open_dialog(Mode::Profile, Some(id.to_string()), json!({})));
    rt::on_arg("ko.del-profile", |id, _| delete_profile(id));
    rt::on_arg("ko.more", |key, _| open_dialog(Mode::New(ko(|k| k.focus)), None, json!({ "cli": key })));
    rt::on_arg("ko.pick-cli", |key, _| quick_open(key));
    rt::on_arg("ko.pick-profile", |id, _| open_profile(id));

    // a pane's header
    let pane_tab = |i: &str| -> Option<String> { ko(|k| k.panes.get(i.parse::<usize>().unwrap_or(9)).cloned().flatten()) };
    rt::on_arg("ko.pane-restart", move |i, _| {
        if let Some(id) = pane_tab(i) {
            restart(&id);
        }
    });
    rt::on_arg("ko.pane-toggle", move |i, _| {
        if let Some(id) = pane_tab(i) {
            toggle(&id);
        }
    });
    rt::on_arg("ko.pane-close", move |i, _| {
        if let Some(id) = pane_tab(i) {
            close_tab(&id, true);
        }
    });
    rt::on_arg("ko.pane-max", |i, _| {
        let i: usize = i.parse().unwrap_or(0);
        ko(|k| k.max = if k.max == Some(i) { None } else { Some(i) });
        responsive();
        render_panes();
    });
    rt::on_arg("ko.pane-more", move |i, _| {
        if let Some(id) = pane_tab(i) {
            let (x, y) = mouse();
            tab_menu(&id, x - 220.0, y + 8.0);
        }
    });

    // a tab's menu
    rt::on_arg("ko.close", |id, _| close_tab(id, false));
    rt::on_arg("ko.close-force", |id, _| close_tab(id, true));
    rt::on_arg("ko.restart", |id, _| restart(id));
    rt::on_arg("ko.toggle", |id, _| toggle(id));
    rt::on_arg("ko.rename", |id, _| rename(id));
    rt::on_arg("ko.edit", |id, _| open_dialog(Mode::Edit, Some(id.to_string()), json!({})));
    rt::on_arg("ko.dup", |id, _| {
        if let Some(t) = tab(id) {
            open_tab(&t, ko(|k| k.focus));
        }
    });
    rt::on_arg("ko.fav", |id, _| {
        let Some(t) = tab(id) else { return };
        let mut p = t.clone();
        p["name"] = json!(label_of(&t));
        match save_profile(&p, None) {
            Ok(_) => toast(&format!("Saved \"{}\" to Favorites.", label_of(&t))),
            Err(e) => crate::views::toast_error(&e),
        }
        render_side();
    });
    rt::on_arg("ko.copy", |id, _| {
        if let Some(sess) = ko(|k| k.sessions.get(id).cloned()) {
            let text = sess.text(100_000);
            ui::clipboard_set(&text);
            toast(&format!("Copied {} lines.", text.split('\n').count()));
        }
    });
    rt::on_arg("ko.move", |arg, _| {
        if let Some((id, pane)) = arg.split_once('|') {
            move_to_pane(id, pane.parse().unwrap_or(0));
        }
    });
    rt::on_arg("ko.left", |id, _| shift(id, -1));
    rt::on_arg("ko.right", |id, _| shift(id, 1));

    wg::add_hook(hook);

    // files dropped on a CLI or a favorite open it in their folder; on a terminal, their paths are typed into it
    lively::on_drop(w("ko.list"), |e| {
        if !lively::may_carry_files(e) {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            let (x, y, paths) = (e.x, e.y, lively::files_of(e));
            rt::later(0.0, move || drop_on_side(x, y, paths));
        }
        true
    });
    for i in 0..2 {
        lively::on_drop(w(&format!("ko.term{i}")), move |e| {
            if !lively::may_carry_files(e) {
                return false;
            }
            if e.phase == R_DROP_DROPPED {
                let paths = lively::files_of(e);
                rt::later(0.0, move || drop_on_pane(i, paths));
            }
            true
        });
    }

    // states, activity and the size of the window
    rt::every(0.5, || {
        if app::with(|a| a.view == "konsole") {
            responsive();
            let sig = signature();
            if ko(|k| k.sig != sig) && !lively::editing() {
                ko(|k| k.sig = sig);
                render_tabs();
                render_panes();
            }
        }
        true
    });
}

fn mouse() -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    (x, y)
}

/// Narrow windows: the list becomes a panel opened with "☰ CLIs"; a split shows its panes one over the other.
fn responsive() {
    let (width, _) = wg::window_size();
    let narrow = width > 0 && width < 900;
    let (side_open, max, split) = ko(|k| {
        if k.narrow != narrow {
            k.narrow = narrow;
            k.side_open = false;
        }
        (k.side_open, k.max, k.split)
    });
    let maxed = max.is_some();
    let side = !maxed && (!narrow || side_open);
    let vertical = split && width > 0 && width < 760;
    let applied = (narrow, side, maxed, vertical);
    if ko(|k| std::mem::replace(&mut k.applied, Some(applied)) == Some(applied)) {
        return;
    }
    ui::visible(w("ko.side"), side);
    ui::visible(w("ko.sep"), side);
    ui::visible(w("ko.side-toggle"), narrow && !maxed);
    ui::visible(w("ko.side-close"), narrow);
    ui::set_attr(w("ko.side"), "Width", if narrow { "260" } else { "290" });
    ui::visible(w("ko.bar"), !maxed);
    unsafe { Rsplitter_set_orientation(w("ko.panes"), if vertical { R_VERTICAL } else { R_HORIZONTAL }) };
}

fn refresh() {
    if env::headless() || ko(|k| k.checking) {
        ko(|k| k.checked = true);
        return;
    }
    ko(|k| {
        k.checking = true;
        k.checked = true;
    });
    ui::set_attr(w("ko.refresh"), "Enabled", "false");
    render_side();
    std::thread::spawn(|| {
        let found = clis::detect_konsole_clis();
        rt::post(move || {
            ko(|k| {
                k.found = found;
                k.checking = false;
            });
            ui::set_attr(w("ko.refresh"), "Enabled", "true");
            render();
        });
    });
}

// ---------- tabs and profiles (legacy KonsoleManager) ----------

fn tabs() -> Vec<Value> {
    let mut v = app::with(|a| a.store.items("konsole"));
    v.sort_by(|a, b| {
        let o = |x: &Value| x.get("order").and_then(Value::as_f64).unwrap_or(0.0);
        o(a).partial_cmp(&o(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    v
}

fn tab(id: &str) -> Option<Value> {
    tabs().into_iter().find(|t| s(t, "id") == id)
}

fn profiles() -> Vec<Value> {
    app::with(|a| a.store.items("konsoleProfiles"))
}

/// The sort dropdown of the favorites (src/views/sort.rs).
const SORT_KEY: &str = "konsole.profiles";
const SORT_MODES: [SortMode; 6] = [SortMode::NameAsc, SortMode::NameDesc, SortMode::LastUsed, SortMode::Newest, SortMode::Oldest, SortMode::Kind];

/// The favorites in the order the dropdown says.
fn sorted_profiles(mut v: Vec<Value>) -> Vec<Value> {
    let keys = sort::Keys::json("name").kind(|p: &Value| {
        let cli = s(p, "cli");
        if cli == "custom" { "Custom command".to_string() } else { def(&cli).map(|d| d.label).unwrap_or(cli) }
    });
    sort::apply(&mut v, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    v
}

fn def(key: &str) -> Option<KonsoleCli> {
    ko(|k| k.defs.iter().find(|d| d.key == key).cloned())
}

/// A CLI found on this machine (what the list offers).
fn found(key: &str) -> Option<(KonsoleCli, String)> {
    let path = ko(|k| k.found.get(key).cloned())?;
    Some((def(key)?, path))
}

fn display(item: &Value) -> String {
    let cli = s(item, "cli");
    let args = s(item, "args");
    if cli == "custom" {
        return [s(item, "command"), args].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    }
    let d = def(&cli);
    let command = d.as_ref().map(|d| d.command.clone()).unwrap_or(cli);
    let args = if args.is_empty() { d.map(|d| d.args).unwrap_or_default() } else { args };
    [command, args].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
}

fn label_of(item: &Value) -> String {
    let name = s(item, "name");
    if !name.is_empty() {
        return name;
    }
    let cli = s(item, "cli");
    if cli == "custom" {
        return s(item, "command").split_whitespace().next().unwrap_or("").to_string();
    }
    found(&cli).map(|(d, _)| d.label).unwrap_or(cli)
}

fn color_of(item: &Value) -> &'static str {
    let cli = s(item, "cli");
    if cli == "custom" {
        return CUSTOM_COLOR;
    }
    found(&cli).map(|(d, _)| group_color(d.group)).unwrap_or("#94a3b8")
}

fn text(v: &Value, k: &str, max: usize) -> String {
    let raw = match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(x) => x.to_string(),
    };
    raw.split(['\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ").trim().chars().take(max).collect()
}

/// What a tab or a profile runs (legacy normalizeLaunch). `cli` is a key of the Konsole programs, or "custom".
fn normalize(input: &Value, existing: &Value) -> Result<Value, String> {
    let mut merged = existing.clone();
    if !merged.is_object() {
        merged = json!({});
    }
    if let Some(m) = input.as_object() {
        for (k, v) in m {
            merged[k] = v.clone();
        }
    }
    let cli = text(&merged, "cli", 200);
    if cli != "custom" && def(&cli).is_none() {
        return Err(format!("Unknown CLI: {}", if cli.is_empty() { "(none)" } else { &cli }));
    }
    let command = if cli == "custom" { text(&merged, "command", 2000) } else { String::new() };
    if cli == "custom" && command.is_empty() {
        return Err("Type the command to run.".into());
    }
    let theme = text(&merged, "theme", 40);
    let theme = if theme.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { theme } else { String::new() };
    let cwd = text(&merged, "cwd", 1000);
    Ok(json!({
        "name": text(&merged, "name", 60),
        "cli": cli,
        "command": command,
        "args": text(&merged, "args", 2000),
        "cwd": if cwd.is_empty() { "~".to_string() } else { cwd },
        "keepShell": merged.get("keepShell").and_then(Value::as_bool).unwrap_or(false),
        "theme": theme,
    }))
}

fn merge(base: &Value, add: &Value) -> Value {
    let mut out = base.clone();
    if let Some(m) = add.as_object() {
        for (k, v) in m {
            out[k] = v.clone();
        }
    }
    out
}

fn create(input: &Value, start_it: bool) -> Result<Value, String> {
    let launch = normalize(input, &json!({}))?;
    let order = tabs().iter().map(|t| t.get("order").and_then(Value::as_f64).unwrap_or(0.0) as i64).max().unwrap_or(0).max(0) + 1;
    let id = crate::agents::uuid();
    let tab = merge(&json!({ "id": id }), &merge(&launch, &json!({ "order": order, "createdAt": crate::agents::chrono_now() })));
    app::with(|a| a.store.put("konsole", &id, &tab));
    if start_it {
        if let Err(e) = start(&id) {
            app::with(|a| a.store.delete("konsole", &id));
            return Err(e);
        }
    }
    Ok(tab)
}

fn update(id: &str, input: &Value) -> Result<Value, String> {
    let t = tab(id).ok_or("Tab not found.")?;
    let next = merge(&t, &normalize(input, &t)?);
    app::with(|a| a.store.put("konsole", id, &next));
    Ok(next)
}

fn reorder(ids: &[String]) {
    let list = tabs();
    app::with(|a| {
        for (i, id) in ids.iter().enumerate() {
            if let Some(mut t) = list.iter().find(|t| s(t, "id") == *id).cloned() {
                if t.get("order").and_then(Value::as_f64) != Some((i + 1) as f64) {
                    t["order"] = json!(i + 1);
                    a.store.put("konsole", id, &t);
                }
            }
        }
    });
}

fn save_profile(input: &Value, id: Option<&str>) -> Result<Value, String> {
    let existing = id.and_then(|id| profiles().into_iter().find(|p| s(p, "id") == id));
    if id.is_some() && existing.is_none() {
        return Err("Profile not found.".into());
    }
    let mut launch = normalize(input, existing.as_ref().unwrap_or(&json!({})))?;
    if s(&launch, "name").is_empty() {
        let cli = s(&launch, "cli");
        launch["name"] = json!(if cli == "custom" { s(&launch, "command").split(' ').next().unwrap_or("").to_string() } else { def(&cli).map(|d| d.label).unwrap_or(cli) });
    }
    let profile = match existing {
        Some(e) => merge(&e, &launch),
        None => merge(&json!({ "id": crate::agents::uuid() }), &merge(&launch, &json!({ "createdAt": crate::agents::chrono_now() }))),
    };
    app::with(|a| a.store.put("konsoleProfiles", &s(&profile, "id"), &profile));
    Ok(profile)
}

fn host_shell() -> Result<(String, String), String> {
    let shells = clis::detect_shells();
    let pref = app::with(|a| a.setting_str("defaultShell", crate::agents::DEFAULT_SHELL));
    let key = if shells.contains_key(pref.as_str()) {
        pref
    } else if shells.contains_key("bash") {
        "bash".into()
    } else {
        crate::agents::SHELLS.iter().find(|s| shells.contains_key(s.key)).map(|s| s.key.to_string()).ok_or("No shell was found on this machine.")?
    };
    let path = shells.get(key.as_str()).cloned().unwrap_or_default();
    Ok((key, path))
}

/// Starts the tab's program; a running one is ended first (a restart).
fn start(id: &str) -> Result<(), String> {
    let t = tab(id).ok_or("Tab not found.")?;
    let cwd = expand_home(&{
        let c = s(&t, "cwd");
        if c.is_empty() { "~".to_string() } else { c }
    });
    if !Path::new(&cwd).nx_is_dir() {
        return Err(format!("Folder does not exist: {cwd}"));
    }
    if let Some(old) = ko(|k| k.sessions.get(id).cloned()).filter(|x| x.is_live()) {
        old.stop();
    }
    let (host_key, host_path) = host_shell()?;
    let cli = s(&t, "cli");
    let d = def(&cli);
    let args_t = s(&t, "args");
    let (file, args, command) = if d.as_ref().is_some_and(|d| d.group == "shell") && args_t.is_empty() {
        let d = d.clone().unwrap();
        let shells = clis::detect_shells();
        let path = shells.get(cli.as_str()).cloned().ok_or(format!("{} was not found on this machine.", d.label))?;
        (path, clis::shell_args(&cli, ""), d.command.clone())
    } else {
        let command = if cli == "custom" {
            [s(&t, "command"), args_t.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
        } else {
            let d = d.clone().ok_or(format!("Unknown CLI: {cli}"))?;
            let path = ko(|k| k.found.get(&cli).cloned()).unwrap_or(d.command.clone());
            let a = if args_t.is_empty() { d.args.clone() } else { args_t.clone() };
            [shq(&path), a].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
        };
        let keep = t.get("keepShell").and_then(Value::as_bool).unwrap_or(false);
        let args = if keep { clis::shell_args(&host_key, &command) } else { clis::one_shot(&host_key, &command) };
        (host_path, args, command)
    };
    let shown = if cli == "custom" { command } else { display(&t) };
    let banner = format!("\x1b[90m[konsole] {}  \x1b[2m{}\x1b[0m\r\n", shown.replace('\x1b', ""), cwd);
    let (program, args) = env::clean_launch(&file, args);
    let launch = Launch { program, args, cwd, env: vec![("NEXIMUS_KONSOLE".into(), "1".into())], banner };
    let label = d.map(|d| d.label).unwrap_or_else(|| "the command".into());
    let session = Session::spawn(launch, 120, 32).map_err(|e| format!("Could not start {label}: {e}"))?;
    ko(|k| k.sessions.insert(id.to_string(), session));
    Ok(())
}

/// (label, class, live) of a tab's program.
fn status_of(id: &str) -> (String, &'static str, bool) {
    let Some(sess) = ko(|k| k.sessions.get(id).cloned()) else { return ("not running".into(), "muted", false) };
    match sess.state() {
        State::Running => match sess.activity() {
            Some(Activity::Working) => ("busy".into(), "good", true),
            _ => ("running".into(), "dim", true),
        },
        State::Stopping => ("stopping...".into(), "muted", true),
        State::Exited => match *sess.exit_code.lock() {
            Some(0) => ("exited".into(), "muted", false),
            code => (format!("exited ({})", code.unwrap_or(-1)), "bad", false),
        },
        State::Stopped => ("not running".into(), "muted", false),
    }
}

fn is_live(id: &str) -> bool {
    ko(|k| k.sessions.get(id).is_some_and(|x| x.is_live()))
}

fn signature() -> String {
    let list = tabs();
    let mut out = String::new();
    for t in &list {
        let id = s(t, "id");
        let started = ko(|k| k.sessions.get(&id).map(|x| x.started_at)).unwrap_or(0);
        out += &format!("{id}:{}:{}:{}:{}|", status_of(&id).0, started, label_of(t), s(t, "theme"));
    }
    out + &ko(|k| format!("{:?}{:?}{}{}{:?}{:?}{:?}", k.panes, k.close_armed, k.split, k.focus, k.max, k.pending, k.drag))
}

// ---------- rendering ----------

fn fix_layout() {
    let list = tabs();
    let ids: HashSet<String> = list.iter().map(|t| s(t, "id")).collect();
    ko(|k| {
        for p in k.panes.iter_mut() {
            if p.as_ref().is_some_and(|id| !ids.contains(id)) {
                *p = None;
            }
        }
        if k.panes[0].is_some() && k.panes[0] == k.panes[1] {
            k.panes[1] = None;
        }
        if !k.split {
            k.focus = 0;
        }
        let count = if k.split { 2 } else { 1 };
        for i in 0..count {
            if k.panes[i].is_none() {
                k.panes[i] = list.iter().map(|t| s(t, "id")).find(|id| !k.panes.iter().any(|p| p.as_deref() == Some(id.as_str())));
            }
        }
    });
    save_layout();
}

fn render() {
    if !ko(|k| k.built) {
        return;
    }
    fix_layout();
    render_side();
    render_tabs();
    render_panes();
    ko(|k| k.sig = String::new());
}

fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|t| hay.contains(t))
}

/// What the list shows for the search: the matching profiles, CLIs, and whether "Custom command" matches.
fn side_items() -> (Vec<Value>, Vec<KonsoleCli>, bool) {
    let q = ko(|k| k.query.clone());
    let profiles: Vec<Value> = sorted_profiles(profiles().into_iter().filter(|p| matches(&q, &[&s(p, "name"), &display(p), &s(p, "cwd")])).collect());
    let (defs, found) = ko(|k| (k.defs.clone(), k.found.clone()));
    let clis: Vec<KonsoleCli> = GROUPS
        .iter()
        .flat_map(|(g, _)| defs.iter().filter(move |d| d.group == *g))
        .filter(|d| found.contains_key(&d.key))
        .filter(|d| matches(&q, &[&d.label, &d.command, found.get(&d.key).map(String::as_str).unwrap_or(""), clis::kind_label(d.kind)]))
        .cloned()
        .collect();
    (profiles, clis, matches(&q, &["custom command"]))
}

fn render_side() {
    let list = w("ko.list");
    if list == R_INVALID_ID {
        return;
    }
    let all_profiles = profiles().len();
    let (profiles, clis_shown, custom) = side_items();
    let (found, checking, armed) = ko(|k| (k.found.clone(), k.checking, k.profile_armed.clone()));
    let host = host_shell().map(|h| h.0).unwrap_or_default();
    let mut xml = String::from(r#"<VBox Spacing="2">"#);
    let head = |title: &str, n: usize, extra: &str| {
        format!(
            r#"<HBox Spacing="6" Slot.Padding="4,10,4,4"><Label Class="muted" Text="{}" TextSize="11" Slot.VAlign="Center"/><Label Class="muted" Text="{}" TextSize="11" Slot.VAlign="Center"/><Spacer Slot.Fill="1"/>{extra}</HBox>"#,
            esc(&title.to_uppercase()),
            if n > 0 { n.to_string() } else { String::new() }
        )
    };
    let sorter = if all_profiles > 1 { sort::dropdown_with(SORT_KEY, &SORT_MODES, &[(SortMode::Kind, "CLI")]) } else { String::new() };
    xml += &head("Favorites", all_profiles, r#"<Button Text="+" Style="Flat" Tooltip="Save a new favorite profile" OnClicked="ko.new-profile"/>"#);
    if !sorter.is_empty() {
        // a row of its own: the side panel is narrow
        xml += &format!(r#"<HBox Spacing="0" Slot.Padding="4,0,4,4"><Spacer Slot.Fill="1"/>{sorter}</HBox>"#);
    }
    if all_profiles == 0 {
        xml += r#"<Label Class="muted" Wrap="true" Text="No favorites yet. Save a tab or a CLI as a profile to open it in one click." Slot.Padding="6,0"/>"#;
    } else if profiles.is_empty() {
        xml += r#"<Label Class="muted" Text="No favorite matches." Slot.Padding="6,0"/>"#;
    }
    for p in &profiles {
        let id = s(p, "id");
        let is_armed = armed.as_deref() == Some(id.as_str());
        xml += &format!(
            r#"<Border Name="ko.prof:{id}" Padding="6,4" Tooltip="{tip}"><HBox Spacing="8"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><VBox Spacing="0" Slot.Fill="1"><Label Text="{name}"/><Label Class="mono" Text="{cmd}"/></VBox><Button Text="&#xf040;" Style="Flat" Tooltip="Edit profile" OnClicked="ko.edit-profile:{id}" Slot.VAlign="Center"/><Button Text="{del}" Style="Flat" Class="danger" Tooltip="Delete profile" OnClicked="ko.del-profile:{id}" Slot.VAlign="Center"/></HBox></Border>"#,
            tip = esc(&format!("{}\nin {}", display(p), s(p, "cwd"))),
            color = color_of(p),
            name = esc(&s(p, "name")),
            cmd = esc(&format!("{} · {}", display(p), s(p, "cwd"))),
            del = if is_armed { "?" } else { "\u{2715}" },
        );
    }
    for (group, title) in GROUPS {
        let items: Vec<&KonsoleCli> = clis_shown.iter().filter(|c| c.group == *group).collect();
        if items.is_empty() {
            continue;
        }
        xml += &head(title, items.len(), "");
        let mut kind = "";
        for c in items {
            if *group == "tool" && c.kind != kind {
                kind = c.kind;
                xml += &format!(r#"<Label Class="dim" Text="{}" TextSize="11" Slot.Padding="6,4,0,2"/>"#, esc(clis::kind_label(kind)));
            }
            let path = found.get(&c.key).cloned().unwrap_or_default();
            let default = *group == "shell" && c.key == host;
            let cmd = [c.command.as_str(), c.args.as_str()].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
            xml += &format!(
                r#"<Border Name="ko.cli:{key}" Padding="6,4" Tooltip="{tip}"><HBox Spacing="8"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><VBox Spacing="0" Slot.Fill="1"><HBox Spacing="6"><Label Text="{label}"/>{default}</HBox><Label Class="mono" Text="{cmd}"/></VBox><Button Text="&#x22ef;" Style="Flat" Tooltip="Open with folder, arguments..." OnClicked="ko.more:{key}" Slot.VAlign="Center"/></HBox></Border>"#,
                key = esc(&c.key),
                tip = esc(&format!("{path}\nClick: new tab in your home folder. ⋯: choose folder and arguments.")),
                color = group_color(group),
                label = esc(&c.label),
                default = if default { r#"<Label Class="good" Text="default" TextSize="10" Slot.VAlign="Center"/>"# } else { "" },
                cmd = esc(&cmd),
            );
        }
    }
    if custom {
        xml += &head("Other", 0, "");
        xml += &format!(
            r#"<Border Name="ko.custom" Padding="6,4" Tooltip="Run any command line"><HBox Spacing="8"><Label Text="●" Color="{CUSTOM_COLOR}" Slot.VAlign="Center"/><VBox Spacing="0" Slot.Fill="1"><Label Text="Custom command..."/><Label Class="mono" Text="any command line"/></VBox></HBox></Border>"#
        );
    }
    if checking && found.is_empty() {
        // placeholders while the CLIs are looked for
        xml += r#"<Label Class="muted" Text="Looking for CLIs on this machine..." Slot.Padding="6,4"/>"#;
        xml += &crate::views::motion::skeleton_xml(4);
    }
    xml += "</VBox>";
    ui::clear(list);
    ui::add_xml(list, &xml);
    ui::set_text(w("ko.count"), &if found.is_empty() { String::new() } else { found.len().to_string() });
}

fn render_tabs() {
    let host = w("ko.tabs");
    if host == R_INVALID_ID {
        return;
    }
    let list = tabs();
    let (panes, split, focus, armed) = ko(|k| (k.panes.clone(), k.split, k.focus, k.close_armed.clone()));
    let active = panes[focus].clone();
    let count = if split { 2 } else { 1 };
    let shown: Vec<String> = panes[..count].iter().flatten().cloned().collect();
    ui::clear(host);
    for (i, t) in list.iter().enumerate() {
        let id = s(t, "id");
        let (status, _, live) = status_of(&id);
        let is_armed = armed.as_deref() == Some(id.as_str());
        let is_active = active.as_deref() == Some(id.as_str());
        let tip = format!(
            "{} - {status}\n{}\nin {}{}\nDouble-click to rename, drag to reorder, right-click for more",
            label_of(t),
            display(t),
            s(t, "cwd"),
            if i < 9 { format!("\nAlt+{}", i + 1) } else { String::new() }
        );
        ui::add_xml(
            host,
            &format!(
                r#"<Border Name="ko.tab:{id}" Class="{cls}" Padding="8,2,4,2" Tooltip="{tip}"><HBox Spacing="6"><Label Text="{dot}" Color="{color}" Slot.VAlign="Center"/><Label Name="ko.tl:{id}" Class="{lcls}" Text="{label}" Slot.VAlign="Center"/><Button Name="ko.tabx:{id}" Text="{x}" Style="Flat" Tooltip="{xtip}" OnClicked="ko.close:{id}" Slot.VAlign="Center"/></HBox></Border>"#,
                cls = if is_active { "card selected" } else { "card" },
                tip = esc(&tip),
                dot = if live { "●" } else { "○" },
                color = color_of(t),
                lcls = if is_active || shown.contains(&id) { "" } else { "dim" },
                label = esc(&label_of(t)),
                x = if is_armed { "?" } else { "\u{2715}" },
                xtip = if live { "Close tab (Ctrl+Shift+W): the program ends unless you press Undo" } else { "Close tab (Ctrl+Shift+W)" },
            ),
        );
    }
    ui::set_attr(w("ko.split"), "Style", if split { "Primary" } else { "Default" });
}

fn render_panes() {
    let list = tabs();
    let has = !list.is_empty();
    unsafe { Rswitcher_set_index(w("ko.main"), has as i32) };
    if !has {
        render_empty();
    }
    let (panes, split, focus, max) = ko(|k| (k.panes.clone(), k.split, k.focus, k.max));
    for i in 0..2 {
        let on = (i == 0 || split) && max.is_none_or(|m| m == i);
        let border = w(&format!("ko.paneb{i}"));
        ui::visible(border, on);
        unsafe {
            if split && i == focus {
                Rwidget_add_class(border, cstr("selected").as_ptr());
            } else {
                Rwidget_remove_class(border, cstr("selected").as_ptr());
            }
        }
        let t = if on { panes[i].as_ref().and_then(|id| list.iter().find(|t| s(t, "id") == *id)).cloned() } else { None };
        let Some(t) = t else {
            mount(i, None);
            ui::visible(w(&format!("ko.empty{i}")), on && has);
            ui::visible(w(&format!("ko.head{i}")), false);
            ui::visible(w(&format!("ko.ended{i}")), false);
            continue;
        };
        ui::visible(w(&format!("ko.empty{i}")), false);
        ui::visible(w(&format!("ko.head{i}")), true);
        fill_head(i, &t);
        mount(i, Some(&t));
    }
}

/// Shows a tab's session in pane `i` (again when it was restarted), with the tab's theme.
fn mount(i: usize, t: Option<&Value>) {
    let Some(v) = view(i) else { return };
    let want = t.map(|t| {
        let id = s(t, "id");
        let started = ko(|k| k.sessions.get(&id).map(|x| x.started_at)).unwrap_or(0);
        (id, started)
    });
    let theme = t.map(|t| s(t, "theme")).filter(|x| !x.is_empty());
    if *v.theme.borrow() != theme {
        *v.theme.borrow_mut() = theme;
        v.repaint();
    }
    if ko(|k| k.mounted[i] == want) {
        return;
    }
    ko(|k| k.mounted[i] = want.clone());
    let session = want.and_then(|(id, _)| ko(|k| k.sessions.get(&id).cloned()));
    v.attach(session);
}

fn fill_head(i: usize, t: &Value) {
    let id = s(t, "id");
    let (status, cls, live) = status_of(&id);
    let busy = ko(|k| k.pending.contains(&id)) || status == "stopping...";
    let dot = w(&format!("ko.dot{i}"));
    let (r, g, b) = wg::rgb(color_of(t));
    unsafe { Rlabel_set_color(dot, r, g, b, 1.0) };
    ui::set_text(w(&format!("ko.title{i}")), &label_of(t));
    let st = w(&format!("ko.status{i}"));
    ui::set_text(st, &status);
    ui::set_attr(st, "Class", cls);
    let cmd = w(&format!("ko.cmd{i}"));
    ui::set_text(cmd, &format!("{}  ·  {}", display(t), s(t, "cwd")));
    ui::set_attr(cmd, "Tooltip", &format!("{}\nin {}", display(t), s(t, "cwd")));
    let theme = s(t, "theme");
    let index = ko(|k| k.theme_keys.iter().position(|x| *x == theme)).unwrap_or(0);
    let combo = w(&format!("ko.theme{i}"));
    if wg::combo_selected(combo) != index as i32 {
        ko(|k| k.filling = true);
        wg::set_combo(combo, index as i32);
        ko(|k| k.filling = false);
    }
    let toggle = w(&format!("ko.toggle{i}"));
    ui::set_text(toggle, if live { "Stop" } else { "Start" });
    wg::enable(toggle, !busy);
    wg::enable(w(&format!("ko.restart{i}")), !busy);
    ui::visible(w(&format!("ko.ended{i}")), !live);
    if !live {
        let ended = ko(|k| k.sessions.get(&id).cloned()).filter(|x| x.state() == State::Exited);
        let text = match ended {
            Some(x) => match *x.exit_code.lock() {
                Some(0) | None => "The program ended.".to_string(),
                Some(c) => format!("The program ended with code {c}."),
            },
            None => "Not running (Neximus restarted, or it was stopped).".to_string(),
        };
        ui::set_text(w(&format!("ko.ended-text{i}")), &text);
    }
}

fn render_empty() {
    let host = w("ko.picks");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    let hostshell = host_shell().map(|h| h.0).unwrap_or_default();
    let mut xml = String::new();
    for p in profiles().iter().take(6) {
        xml += &format!(r#"<Button Text="● {}" OnClicked="ko.pick-profile:{}" Tooltip="{}"/>"#, esc(&s(p, "name")), esc(&s(p, "id")), esc(&display(p)));
    }
    let picks: Vec<(KonsoleCli, String)> = std::iter::once(hostshell.as_str()).chain(["claude", "codex", "gemini", "python3", "node", "htop", "btop"]).filter_map(found).take(6).collect();
    for (c, path) in picks {
        xml += &format!(r#"<Button Text="● {}" OnClicked="ko.pick-cli:{}" Tooltip="{}"/>"#, esc(&c.label), esc(&c.key), esc(&path));
    }
    if !xml.is_empty() {
        ui::add_xml(host, &format!(r#"<WrapBox Spacing="6">{xml}</WrapBox>"#));
    }
}

// ---------- actions ----------

fn focus_pane(i: usize) {
    if i >= if ko(|k| k.split) { 2 } else { 1 } {
        return;
    }
    ko(|k| k.focus = i);
    save_layout();
    render_tabs();
    render_panes();
    if let Some(v) = view(i) {
        v.focus();
    }
}

fn show_tab(id: &str) {
    ko(|k| {
        let count = if k.split { 2 } else { 1 };
        match k.panes[..count].iter().position(|p| p.as_deref() == Some(id)) {
            Some(at) => k.focus = at,
            None => k.panes[k.focus] = Some(id.to_string()),
        }
    });
    save_layout();
    render_tabs();
    render_panes();
    if let Some(v) = view(ko(|k| k.focus)) {
        v.focus();
    }
}

/// Opens a new tab (and starts it) in `pane`.
fn open_tab(launch: &Value, pane: usize) -> Option<Value> {
    match create(launch, true) {
        Ok(t) => {
            ko(|k| {
                if pane < if k.split { 2 } else { 1 } {
                    k.focus = pane;
                }
                k.side_open = false;
            });
            show_tab(&s(&t, "id"));
            render_side();
            responsive();
            Some(t)
        }
        Err(e) => {
            crate::views::toast_error(&e);
            None
        }
    }
}

fn quick_open(cli: &str) {
    open_tab(&json!({ "cli": cli, "cwd": "~" }), ko(|k| k.focus));
}

fn open_profile(id: &str) {
    if let Some(p) = profiles().into_iter().find(|p| s(p, "id") == id) {
        sort::touch("konsoleProfiles", id);
        let launch = json!({ "cli": p["cli"], "command": p["command"], "args": p["args"], "cwd": p["cwd"], "keepShell": p["keepShell"], "theme": p["theme"], "name": p["name"] });
        open_tab(&launch, ko(|k| k.focus));
    }
}

/// Deletes a favorite (Undo puts it back).
fn delete_profile(id: &str) {
    ko(|k| k.profile_armed = None);
    crate::views::motion::delete_with_undo("konsoleProfiles", id, "Favorite", render_side);
}

/// The right-click menu of a favorite or of a CLI of the list.
fn side_menu(kind: &str, key: &str, x: f32, y: f32) {
    let e = esc(key);
    let items: Vec<(&str, String)> = if kind == "prof" {
        vec![
            ("Open in a new tab", format!("ko.pick-profile:{e}")),
            ("Edit…", format!("ko.edit-profile:{e}")),
            ("-", String::new()),
            ("Delete", format!("ko.del-profile:{e}")),
        ]
    } else {
        vec![("Open in a new tab (home folder)", format!("ko.pick-cli:{e}")), ("Open with folder, arguments…", format!("ko.more:{e}"))]
    };
    ui::context_menu(app::window(), x, y, &items);
}

/// Files or a folder dropped on a CLI or a favorite of the list: it opens in a new tab in that folder (a file's
/// folder for a file).
fn drop_on_side(x: f32, y: f32, paths: Vec<String>) {
    let root = ko(|k| k.root);
    let Some(first) = paths.first() else { return };
    let p = Path::new(first);
    let dir = if p.nx_is_dir() { p.to_path_buf() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
    let dir = dir.to_string_lossy().into_owned();
    let target = wg::pick(root, x, y);
    if let Some((_, id)) = wg::named_ancestor(target, "ko.prof:") {
        if let Some(p) = profiles().into_iter().find(|p| s(p, "id") == id) {
            sort::touch("konsoleProfiles", &id);
            let launch = json!({ "cli": p["cli"], "command": p["command"], "args": p["args"], "cwd": dir, "keepShell": p["keepShell"], "theme": p["theme"], "name": p["name"] });
            open_tab(&launch, ko(|k| k.focus));
        }
    } else if let Some((_, key)) = wg::named_ancestor(target, "ko.cli:") {
        open_tab(&json!({ "cli": key, "cwd": dir }), ko(|k| k.focus));
    }
}

/// Files dropped on a pane's terminal: their paths typed into it (quoted when needed).
fn drop_on_pane(i: usize, paths: Vec<String>) {
    let Some(v) = view(i) else { return };
    if !v.session().is_some_and(|x| x.is_live()) {
        return crate::views::toast_error("The program of this pane is not running.");
    }
    let text: String = paths.iter().map(|p| format!("{} ", shq(p))).collect();
    v.paste(&text);
    v.focus();
}

fn after_action(id: &str) {
    ko(|k| k.pending.remove(id));
    render_tabs();
    render_panes();
    let pane = ko(|k| k.panes.iter().position(|p| p.as_deref() == Some(id)));
    if let Some(v) = pane.and_then(view) {
        v.focus();
    }
}

fn restart(id: &str) {
    ko(|k| k.pending.insert(id.to_string()));
    if let Err(e) = start(id) {
        crate::views::toast_error(&e);
    }
    after_action(id);
}

fn toggle(id: &str) {
    if is_live(id) {
        if let Some(x) = ko(|k| k.sessions.get(id).cloned()) {
            x.stop();
        }
        after_action(id);
    } else {
        restart(id);
    }
}

/// Closes a tab. Its program goes on for the few seconds the Undo is offered (Undo brings the tab back as it was,
/// in its pane), then ends.
fn close_tab(id: &str, _force: bool) {
    let Some(t) = tab(id) else { return };
    ko(|k| k.close_armed = None);
    let list = tabs();
    let index = list.iter().position(|x| s(x, "id") == id).unwrap_or(0);
    let session = ko(|k| k.sessions.remove(id));
    app::with(|a| a.store.delete("konsole", id));
    // the pane that showed it moves on to the neighbouring tab
    let left: Vec<String> = tabs().iter().map(|t| s(t, "id")).collect();
    let was_in = ko(|k| {
        let pane = k.panes.iter().position(|p| p.as_deref() == Some(id));
        if let Some(pane) = pane {
            let free: Vec<&String> = left.iter().filter(|x| !k.panes.iter().any(|p| p.as_deref() == Some(x.as_str()))).collect();
            let next = free.iter().enumerate().find(|(i, _)| *i + 1 >= index).map(|(_, x)| (*x).clone()).or_else(|| free.last().map(|x| (*x).clone()));
            k.panes[pane] = next;
        }
        if k.max.is_some() && !k.panes.iter().any(|p| p.is_some()) {
            k.max = None;
        }
        pane
    });
    render();
    responsive();
    if let Some(v) = view(ko(|k| k.focus)) {
        v.focus();
    }
    let idc = id.to_string();
    let live = session.as_ref().is_some_and(|x| x.is_live());
    let (back, end) = (session.clone(), session);
    lively::undoable(
        &format!("Closed \"{}\"{}", label_of(&t), if live { ": its program ends in a few seconds" } else { "" }),
        move || {
            app::with(|a| a.store.put("konsole", &idc, &t));
            if let Some(x) = back {
                ko(|k| k.sessions.insert(idc.clone(), x));
            }
            if let Some(pane) = was_in {
                ko(|k| {
                    if pane < if k.split { 2 } else { 1 } {
                        k.focus = pane;
                    }
                });
            }
            show_tab(&idc);
            render();
            responsive();
        },
        move || {
            if let Some(x) = end {
                x.stop();
            }
        },
    );
}

fn cycle(step: i64) {
    let list = tabs();
    if list.is_empty() {
        return;
    }
    let active = ko(|k| k.panes[k.focus].clone());
    let i = list.iter().position(|t| Some(s(t, "id")) == active).map(|i| i as i64).unwrap_or(-1);
    let n = list.len() as i64;
    let next = ((i + step) % n + n) % n;
    show_tab(&s(&list[next as usize], "id"));
}

fn toggle_split() {
    let list = tabs();
    let need_new = ko(|k| {
        k.split = !k.split;
        if k.split {
            k.focus = 1;
            if k.panes[1].is_none() || k.panes[1] == k.panes[0] {
                let first = k.panes[0].clone();
                k.panes[1] = list.iter().map(|t| s(t, "id")).find(|id| Some(id) != first.as_ref());
            }
            k.panes[1].is_none()
        } else {
            let active = k.panes[k.focus].clone();
            k.panes[0] = active.or(k.panes[0].clone());
            k.panes[1] = None;
            k.focus = 0;
            k.max = None;
            false
        }
    });
    save_layout();
    render();
    responsive();
    if need_new && !list.is_empty() {
        open_dialog(Mode::New(1), None, json!({}));
    } else if let Some(v) = view(ko(|k| k.focus)) {
        v.focus();
    }
}

fn move_to_pane(id: &str, pane: usize) {
    ko(|k| {
        if let Some(other) = k.panes.iter().position(|p| p.as_deref() == Some(id)) {
            k.panes[other] = k.panes[pane].clone();
        }
        k.panes[pane] = Some(id.to_string());
        k.focus = pane;
    });
    save_layout();
    render();
}

/// Moves a tab one place left or right in the strip (what dragging it does too).
fn shift(id: &str, by: i64) {
    let mut ids: Vec<String> = tabs().iter().map(|t| s(t, "id")).collect();
    let Some(i) = ids.iter().position(|x| x == id) else { return };
    let j = i as i64 + by;
    if j < 0 || j as usize >= ids.len() {
        return;
    }
    ids.swap(i, j as usize);
    reorder(&ids);
    render_tabs();
}

fn drop_on(dragged: &str, over: &str, after: bool) {
    if dragged == over {
        return;
    }
    let mut ids: Vec<String> = tabs().iter().map(|t| s(t, "id")).filter(|x| x != dragged).collect();
    let Some(at) = ids.iter().position(|x| x == over) else { return };
    ids.insert(at + after as usize, dragged.to_string());
    reorder(&ids);
    render_tabs();
}

/// Renames a tab in place (its label becomes a text box); the dialog when the tab is not shown in the strip.
fn rename(id: &str) {
    let Some(t) = tab(id) else { return };
    let label = w(&format!("ko.tl:{id}"));
    if label != R_INVALID_ID {
        let idc = id.to_string();
        lively::rename_in_place(label, &label_of(&t), r#"Width="150" Slot.VAlign="Center""#, move |name| {
            if let Err(e) = update(&idc, &json!({ "name": name })) {
                crate::views::toast_error(&e);
            }
            render();
        });
        return;
    }
    let Some(name) = crate::views::prompt("Rename tab", "", &label_of(&t)) else { return };
    let name = name.trim().to_string();
    if name != label_of(&t) {
        if let Err(e) = update(id, &json!({ "name": name })) {
            crate::views::toast_error(&e);
        }
    }
    render();
}

fn tab_menu(id: &str, x: f32, y: f32) {
    let Some(_) = tab(id) else { return };
    let live = is_live(id);
    let has_output = ko(|k| k.sessions.contains_key(id));
    let (split, panes) = ko(|k| (k.split, k.panes.clone()));
    let mut items: Vec<(String, String)> = vec![
        ("Restart".into(), format!("ko.restart:{id}")),
        ((if live { "Stop" } else { "Start" }).into(), format!("ko.toggle:{id}")),
        ("-".into(), String::new()),
        ("Rename".into(), format!("ko.rename:{id}")),
        ("Edit (folder, arguments, theme)...".into(), format!("ko.edit:{id}")),
        ("Duplicate".into(), format!("ko.dup:{id}")),
        ("Save as favorite".into(), format!("ko.fav:{id}")),
        ("-".into(), String::new()),
        ("Copy output".into(), if has_output { format!("ko.copy:{id}") } else { String::new() }),
        ("Move left".into(), format!("ko.left:{id}")),
        ("Move right".into(), format!("ko.right:{id}")),
    ];
    if split {
        let to = if panes[0].as_deref() == Some(id) { 1 } else { 0 };
        items.push((format!("Show in the {} pane", if to == 1 { "right" } else { "left" }), format!("ko.move:{id}|{to}")));
    }
    items.push(("-".into(), String::new()));
    items.push(("Close tab    Ctrl+Shift+W".into(), format!("ko.close-force:{id}")));
    let refs: Vec<(&str, String)> = items.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
    ui::context_menu(app::window(), x, y, &refs);
}

// ---------- the dialog: a new tab, a tab's settings, or a favorite profile ----------

fn open_dialog(mode: Mode, id: Option<String>, preset: Value) {
    if !ko(|k| k.built) {
        return;
    }
    let source = match mode {
        Mode::Edit => id.as_deref().and_then(tab).unwrap_or_else(|| json!({})),
        Mode::Profile => id.as_deref().and_then(|id| profiles().into_iter().find(|p| s(p, "id") == id)).unwrap_or_else(|| json!({})),
        Mode::New(_) => preset.clone(),
    };
    let title = match mode {
        Mode::New(_) => "New Konsole tab",
        Mode::Edit => "Tab settings",
        Mode::Profile if id.is_some() => "Edit favorite",
        Mode::Profile => "New favorite",
    };
    // the CLIs found, grouped; a CLI that is no longer installed stays choosable
    let value = s(&source, "cli");
    let host = host_shell().map(|h| h.0).unwrap_or_default();
    let (defs, found_map) = ko(|k| (k.defs.clone(), k.found.clone()));
    let mut keys: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    if !value.is_empty() && value != "custom" && !found_map.contains_key(&value) {
        keys.push(value.clone());
        labels.push(format!("{value} (not found)"));
    }
    for (group, gtitle) in GROUPS {
        for d in defs.iter().filter(|d| d.group == *group && found_map.contains_key(&d.key)) {
            keys.push(d.key.clone());
            labels.push(format!("{gtitle}: {} - {}", d.label, d.command));
        }
    }
    keys.push("custom".into());
    labels.push("Other: Custom command...".into());
    let pick = if !value.is_empty() { value.clone() } else if !host.is_empty() { host.clone() } else { keys.first().cloned().unwrap_or_default() };
    let selected = keys.iter().position(|k| *k == pick).unwrap_or(0);
    // folders: ~, home, the agents' folders
    let mut folders: Vec<String> = vec!["~".into(), crate::store::home().to_string_lossy().into_owned()];
    let mut agent_folders: Vec<String> = app::with(|a| a.agents.iter().map(|g| g.folder()).filter(|f| !f.is_empty()).collect());
    agent_folders.sort();
    agent_folders.dedup();
    folders.extend(agent_folders);
    let theme_keys = ko(|k| k.theme_keys.clone());
    let mut theme_labels = vec!["Default (Settings)".to_string(), "Auto (follow app)".to_string()];
    theme_labels.extend(crate::term::palette::all().iter().map(|p| p.label.to_string()));
    let theme = s(&source, "theme");
    let theme_i = theme_keys.iter().position(|k| *k == theme).unwrap_or(0);
    let cwd = {
        let c = s(&source, "cwd");
        if c.is_empty() { "~".to_string() } else { c }
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="20" Width="560">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="18"/>
    <VBox Spacing="4"><Label Class="dim" Text="CLI"/><ComboBox Name="kd.cli" Items="{clis}" Selected="{selected}"/><Label Name="kd.path" Class="mono" Text=""/></VBox>
    <VBox Name="kd.command-row" Spacing="4"><Label Class="dim" Text="Command"/><TextInput Name="kd.command" Text="{command}" Placeholder="e.g. npm run dev, tail -f /var/log/syslog"/></VBox>
    <VBox Spacing="4"><Label Class="dim" Text="Arguments (optional)"/><TextInput Name="kd.args" Text="{args}"/></VBox>
    <VBox Spacing="4"><Label Class="dim" Text="Folder"/>
      <HBox Spacing="6"><TextInput Name="kd.cwd" Text="{cwd}" Placeholder="~" Slot.Fill="1"/><Button Text="Browse..." OnClicked="kd.browse"/></HBox>
      <ComboBox Name="kd.folders" Items="{folders}" Selected="0" Tooltip="Your home folder and the folders of your agents"/>
    </VBox>
    <WrapBox Spacing="12">
      <VBox Spacing="4" Width="250"><Label Class="dim" Text="Tab name (optional)"/><TextInput Name="kd.name" Text="{name}" MaxLength="60"/></VBox>
      <VBox Spacing="4" Width="250"><Label Class="dim" Text="Theme"/><ComboBox Name="kd.theme" Items="{themes}" Selected="{theme_i}"/></VBox>
    </WrapBox>
    <Checkbox Name="kd.keep" Text="Keep a shell open after the CLI exits" Checked="{keep}"/>
    <Checkbox Name="kd.save" Text="Also save as a favorite" Visibility="{save_vis}"/>
    <Label Name="kd.error" Class="bad" Wrap="true" Text=""/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="kd.cancel"/><Button Text="Save &amp; restart" OnClicked="kd.restart" Visibility="{restart_vis}"/><Button Text="{ok}" Style="Primary" OnClicked="kd.ok"/></HBox>
  </VBox>
</Border>"#,
        clis = esc(&labels.join("|")),
        command = esc(&s(&source, "command")),
        args = esc(&s(&source, "args")),
        cwd = esc(&cwd),
        folders = esc(&std::iter::once("Pick a folder…".to_string()).chain(folders.iter().cloned()).collect::<Vec<_>>().join("|")),
        name = esc(&s(&source, "name")),
        themes = esc(&theme_labels.join("|")),
        keep = source.get("keepShell").and_then(Value::as_bool).unwrap_or(false),
        save_vis = if matches!(mode, Mode::New(_)) { "Visible" } else { "Collapsed" },
        restart_vis = if mode == Mode::Edit { "Visible" } else { "Collapsed" },
        ok = if matches!(mode, Mode::New(_)) { "Open" } else { "Save" },
    );
    ko(|k| {
        k.dialog = Some((mode, id));
        k.dialog_keys = keys;
        k.dialog_folders = folders;
    });
    let content = widget_from_xml(&xml);
    let f = move |n: &str| find(content, n);
    let sync = move || {
        let i = wg::combo_selected(f("kd.cli")).max(0) as usize;
        let key = ko(|k| k.dialog_keys.get(i).cloned()).unwrap_or_default();
        let custom = key == "custom";
        ui::visible(f("kd.command-row"), custom);
        let c = found(&key);
        ui::set_text(f("kd.path"), &if custom { "Runs in your default shell; pipes and && work.".to_string() } else { c.as_ref().map(|c| c.1.clone()).unwrap_or_default() });
        let ph = match &c {
            Some((d, _)) if !d.args.is_empty() => format!("default: {}", d.args),
            _ if custom => "more arguments (optional)".to_string(),
            _ => "e.g. --help".to_string(),
        };
        ui::set_attr(f("kd.args"), "Placeholder", &ph);
        let shell_only = c.as_ref().is_some_and(|(d, _)| d.group == "shell") && ui::input_text(f("kd.args")).is_empty();
        ui::visible(f("kd.keep"), !shell_only);
    };
    sync();
    wg::on_combo(f("kd.cli"), move |_| sync());
    ui::on_text_changed(f("kd.args"), move |_| sync());
    wg::on_combo(f("kd.folders"), move |i| {
        if i > 0 {
            if let Some(folder) = ko(|k| k.dialog_folders.get(i as usize - 1).cloned()) {
                ui::set_input_text(f("kd.cwd"), &folder);
            }
        }
    });
    rt::on("kd.browse", move || {
        let cur = ui::input_text(f("kd.cwd"));
        let start = if cur.trim().is_empty() || cur.trim() == "~" { crate::store::home().to_string_lossy().into_owned() } else { expand_home(cur.trim()) };
        if let Some(p) = crate::views::pick_folder("Folder of the tab", &start) {
            ui::set_input_text(f("kd.cwd"), &p);
        }
    });
    rt::on("kd.cancel", move || unsafe { Rdialog_close(content, 0) });
    rt::on("kd.ok", move || submit(content, false));
    rt::on("kd.restart", move || submit(content, true));
    let focus_args = matches!(mode, Mode::New(_)) && !value.is_empty() || !matches!(mode, Mode::New(_));
    wg::focus(f(if focus_args { "kd.args" } else { "kd.cli" }));
    if env::headless() {
        ko(|k| k.dialog = None);
        unsafe { Rwidget_destroy(content) };
        return;
    }
    unsafe { Rdialog_run(app::window(), content) };
    ko(|k| k.dialog = None);
}

fn launch_from_form(content: Rid) -> Value {
    let f = |n: &str| find(content, n);
    let i = wg::combo_selected(f("kd.cli")).max(0) as usize;
    let cli = ko(|k| k.dialog_keys.get(i).cloned()).unwrap_or_default();
    let ti = wg::combo_selected(f("kd.theme")).max(0) as usize;
    let theme = ko(|k| k.theme_keys.get(ti).cloned()).unwrap_or_default();
    let cwd = ui::input_text(f("kd.cwd")).trim().to_string();
    json!({
        "cli": cli,
        "command": ui::input_text(f("kd.command")),
        "args": ui::input_text(f("kd.args")),
        "cwd": if cwd.is_empty() { "~".to_string() } else { cwd },
        "name": ui::input_text(f("kd.name")),
        "keepShell": wg::checked(f("kd.keep")),
        "theme": theme,
    })
}

fn submit(content: Rid, restart_it: bool) {
    let Some((mode, id)) = ko(|k| k.dialog.clone()) else { return };
    let launch = launch_from_form(content);
    let error = find(content, "kd.error");
    ui::set_text(error, "");
    let r: Result<(), String> = (|| {
        match mode {
            Mode::New(pane) => {
                if wg::checked(find(content, "kd.save")) {
                    save_profile(&launch, None)?;
                }
                let t = create(&launch, true)?;
                unsafe { Rdialog_close(content, 1) };
                ko(|k| {
                    if pane < if k.split { 2 } else { 1 } {
                        k.focus = pane;
                    }
                    k.side_open = false;
                });
                show_tab(&s(&t, "id"));
                render_side();
                responsive();
            }
            Mode::Edit => {
                let id = id.clone().ok_or("Tab not found.")?;
                update(&id, &launch)?;
                unsafe { Rdialog_close(content, 1) };
                if restart_it {
                    restart(&id);
                }
                render();
            }
            Mode::Profile => {
                save_profile(&launch, id.as_deref())?;
                unsafe { Rdialog_close(content, 1) };
                render_side();
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        ui::set_text(error, &e);
    }
}

// ---------- mouse and keys (the window's event hook) ----------

fn hook(e: &REvent) -> bool {
    let (built, root) = ko(|k| (k.built, k.root));
    if !built || ko(|k| k.dialog.is_some()) || app::with(|a| a.view != "konsole") {
        return false;
    }
    match e.type_ {
        R_EVENT_MOUSE_DOWN | R_EVENT_MOUSE_UP => mouse_event(e, root),
        R_EVENT_KEY_DOWN => key_event(e),
        _ => false,
    }
}

fn on_button(target: Rid) -> bool {
    let mut x = target;
    for _ in 0..6 {
        if x == R_INVALID_ID {
            return false;
        }
        let t = unsafe { Rwidget_get_type(x) };
        if t == R_WIDGET_BUTTON || t == R_WIDGET_COMBO_BOX || t == R_WIDGET_CHECKBOX || t == R_WIDGET_TEXT_INPUT {
            return true;
        }
        x = wg::parent(x);
    }
    false
}

fn mouse_event(e: &REvent, root: Rid) -> bool {
    if wg::popups_open() {
        return false;
    }
    let target = wg::pick(root, e.x, e.y);
    if target == R_INVALID_ID {
        return false;
    }
    let down = e.type_ == R_EVENT_MOUSE_DOWN;
    // the pane clicked becomes the one tabs go to
    if down {
        if let Some((_, rest)) = wg::named_ancestor(target, "ko.paneb") {
            if let Ok(i) = rest.parse::<usize>() {
                if ko(|k| k.split && k.focus != i) {
                    ko(|k| k.focus = i);
                    save_layout();
                    render_tabs();
                    render_panes();
                }
            }
        }
    }
    let button = on_button(target);
    if let Some((tab_widget, id)) = wg::named_ancestor(target, "ko.tab:") {
        if down {
            match e.button {
                R_MOUSE_MIDDLE => {
                    rt::later(0.0, move || close_tab(&id, false));
                    return true;
                }
                R_MOUSE_RIGHT => {
                    let (x, y) = (e.x, e.y);
                    rt::later(0.0, move || tab_menu(&id, x, y));
                    return true;
                }
                R_MOUSE_LEFT if !button => {
                    // (the window's hook sees a press before Raven counts it: a double click is counted here)
                    let now = std::time::Instant::now();
                    let double = LAST_PRESS.with(|l| {
                        let d = l.borrow().as_ref().is_some_and(|(t, at)| *t == id && now.duration_since(*at).as_secs_f32() < 0.45);
                        *l.borrow_mut() = if d { None } else { Some((id.clone(), now)) };
                        d
                    });
                    if double {
                        ko(|k| k.drag = None);
                        // (after the first click's redraw of the strip)
                        rt::later(0.05, move || rename(&id));
                        return true;
                    }
                    ko(|k| k.drag = Some(id));
                }
                _ => {}
            }
            return false;
        }
        if e.button == R_MOUSE_LEFT {
            let dragged = ko(|k| k.drag.take());
            match dragged {
                Some(d) if d != id => {
                    let (mut x, mut y, mut ww, mut hh) = (0.0, 0.0, 0.0, 0.0);
                    unsafe { Rwidget_get_rect(tab_widget, &mut x, &mut y, &mut ww, &mut hh) };
                    let _ = (y, hh);
                    let after = e.x > x + ww / 2.0;
                    rt::later(0.0, move || drop_on(&d, &id, after));
                }
                Some(d) if !button => {
                    rt::later(0.0, move || show_tab(&d));
                }
                _ => {}
            }
        }
        return false;
    }
    if !down {
        ko(|k| k.drag = None);
    }
    if down && e.button == R_MOUSE_RIGHT {
        let (x, y) = (e.x, e.y);
        if let Some((_, id)) = wg::named_ancestor(target, "ko.prof:") {
            rt::later(0.0, move || side_menu("prof", &id, x, y));
            return true;
        } else if let Some((_, key)) = wg::named_ancestor(target, "ko.cli:") {
            rt::later(0.0, move || side_menu("cli", &key, x, y));
            return true;
        }
    }
    if down || e.button != R_MOUSE_LEFT || button {
        return false;
    }
    // a row of the list
    if let Some((_, id)) = wg::named_ancestor(target, "ko.prof:") {
        rt::later(0.0, move || open_profile(&id));
    } else if let Some((_, key)) = wg::named_ancestor(target, "ko.cli:") {
        rt::later(0.0, move || quick_open(&key));
    } else if wg::named_ancestor(target, "ko.custom").is_some() {
        rt::later(0.0, || open_dialog(Mode::New(ko(|k| k.focus)), None, json!({ "cli": "custom" })));
    }
    false
}

fn key_event(e: &REvent) -> bool {
    if wg::popups_open() || wg::is_text_field(wg::focused()) {
        return false;
    }
    let m = e.modifiers;
    let (ctrl, shift, alt) = (m & R_MOD_CTRL as u32 != 0 || m & R_MOD_SUPER as u32 != 0, m & R_MOD_SHIFT as u32 != 0, m & R_MOD_ALT as u32 != 0);
    let ctrl_shift = ctrl && shift && !alt;
    let alt_shift = alt && shift && !ctrl;
    let active = ko(|k| k.panes[k.focus].clone());
    let k = e.key;
    let run: Option<Box<dyn FnOnce()>> = if (ctrl_shift || alt_shift) && k == R_KEY_T {
        Some(Box::new(action))
    } else if (ctrl_shift || alt_shift) && k == R_KEY_W {
        active.map(|id| Box::new(move || close_tab(&id, false)) as Box<dyn FnOnce()>)
    } else if ctrl_shift && k == R_KEY_RIGHT {
        Some(Box::new(|| cycle(1)))
    } else if ctrl_shift && k == R_KEY_LEFT {
        Some(Box::new(|| cycle(-1)))
    } else if ctrl && !alt && k == R_KEY_TAB {
        Some(Box::new(move || cycle(if shift { -1 } else { 1 })))
    } else if ctrl_shift && k == R_KEY_D {
        Some(Box::new(toggle_split))
    } else if ctrl_shift && k == R_KEY_O {
        ko(|x| x.split).then(|| Box::new(|| focus_pane(1 - ko(|x| x.focus))) as Box<dyn FnOnce()>)
    } else if ctrl_shift && k == R_KEY_R {
        active.map(|id| Box::new(move || restart(&id)) as Box<dyn FnOnce()>)
    } else if alt && !ctrl && !shift && (R_KEY_1..=R_KEY_9).contains(&k) {
        let n = (k - R_KEY_1) as usize;
        tabs().get(n).map(|t| {
            let id = s(t, "id");
            Box::new(move || show_tab(&id)) as Box<dyn FnOnce()>
        })
    } else {
        None
    };
    match run {
        Some(f) => {
            // after the event: a dialog must not open inside the hook
            rt::later(0.0, f);
            true
        }
        None => false,
    }
}

/// For the web version (src/server/api_workspace.rs): the same tabs, profiles and programs as this menu, without its
/// widgets. Call on the app's thread.
pub mod web {
    use super::*;

    fn defs_loaded() {
        ko(|k| {
            if k.defs.is_empty() {
                k.defs = clis::konsole_clis();
            }
        });
    }

    /// Looks for the programs of this machine again, in a thread ([`checking`] says when it is done).
    pub fn refresh() {
        defs_loaded();
        if ko(|k| k.checking) {
            return;
        }
        ko(|k| {
            k.checking = true;
            k.checked = true;
        });
        std::thread::spawn(move || {
            let found = clis::detect_konsole_clis();
            rt::post(move || {
                ko(|k| {
                    k.found = found;
                    k.checking = false;
                });
                if ko(|k| k.built) {
                    render();
                }
            });
        });
    }

    pub fn checking() -> bool {
        ko(|k| k.checking)
    }

    /// Whether the programs were looked for already (else the caller starts a [`refresh`]).
    pub fn checked() -> bool {
        ko(|k| k.checked)
    }

    pub fn session(id: &str) -> Option<Arc<Session>> {
        ko(|k| k.sessions.get(id).cloned())
    }

    pub fn has(id: &str) -> bool {
        tab(id).is_some()
    }

    /// legacy PtySessions.status()
    pub fn status(id: &str) -> Value {
        crate::server::api_workspace::pty_status(session(id).as_deref())
    }

    /// legacy KonsoleManager.view()
    pub fn view(home: &str, folders: Vec<String>) -> Value {
        defs_loaded();
        let (defs, found, checking) = ko(|k| (k.defs.clone(), k.found.clone(), k.checking));
        let list: Vec<Value> = defs
            .iter()
            .filter_map(|d| found.get(&d.key).map(|p| json!({ "key": d.key, "label": d.label, "group": d.group, "kind": d.kind, "command": d.command, "args": d.args, "path": p })))
            .collect();
        let kinds: serde_json::Map<String, Value> = clis::TOOL_KINDS.iter().map(|(k, l)| (k.to_string(), json!(l))).collect();
        let host = host_shell().map(|h| h.0).unwrap_or_default();
        let tabs: Vec<Value> = tabs()
            .into_iter()
            .map(|t| {
                let id = s(&t, "id");
                let mut t = t;
                t["display"] = json!(display(&t));
                t["status"] = status(&id);
                t
            })
            .collect();
        let profiles: Vec<Value> = profiles()
            .into_iter()
            .map(|p| {
                let mut p = p;
                p["display"] = json!(display(&p));
                p
            })
            .collect();
        json!({ "checkedAt": 0, "checking": checking, "clis": list, "kinds": kinds, "hostShell": host, "home": home, "folders": folders, "tabs": tabs, "profiles": profiles })
    }

    pub fn create_tab(input: &Value, start_it: bool) -> Result<Value, String> {
        defs_loaded();
        let t = create(input, start_it)?;
        after_change();
        Ok(t)
    }

    pub fn update_tab(id: &str, input: &Value) -> Result<Value, String> {
        defs_loaded();
        let t = update(id, input)?;
        after_change();
        Ok(t)
    }

    pub fn start_tab(id: &str) -> Result<(), String> {
        defs_loaded();
        start(id)?;
        after_change();
        Ok(())
    }

    pub fn stop_tab(id: &str) {
        if let Some(x) = session(id) {
            x.stop();
        }
        after_change();
    }

    /// Closes a tab at once (the page asks first): its program ends.
    pub fn close_tab(id: &str) -> Result<(), String> {
        tab(id).ok_or("Tab not found.")?;
        if let Some(x) = ko(|k| k.sessions.remove(id)) {
            x.stop();
        }
        app::with(|a| a.store.delete("konsole", id));
        ko(|k| {
            for p in k.panes.iter_mut() {
                if p.as_deref() == Some(id) {
                    *p = None;
                }
            }
        });
        after_change();
        Ok(())
    }

    pub fn reorder_tabs(ids: &[String]) {
        reorder(ids);
        after_change();
    }

    pub fn save(input: &Value, id: Option<&str>) -> Result<Value, String> {
        defs_loaded();
        let p = save_profile(input, id)?;
        after_change();
        Ok(p)
    }

    pub fn delete_profile(id: &str) -> Result<(), String> {
        if !profiles().iter().any(|p| s(p, "id") == id) {
            return Err("Profile not found.".into());
        }
        app::with(|a| a.store.delete("konsoleProfiles", id));
        after_change();
        Ok(())
    }

    /// The menu of the desktop window (when it was built) shows the change too.
    fn after_change() {
        if ko(|k| k.built) {
            render();
        }
    }
}
