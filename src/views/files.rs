//! The Files menu: a two-panel file manager, this machine on the left (also as root, through sudo), a saved server on
//! the right over SFTP, FTP or FTPS, and the transfers at the bottom with their progress, speed and a "transfer
//! link" drawing. Upload / download of files and whole folders (2 at a time per server, the rest queued), rename,
//! delete (local: to the Trash), new folder, permissions, and a text editor for a file on either side.
//! Ported from legacy/public/js/files.js and transfer-link.js; the work is in src/remote/ (sessions, transfers, fs,
//! local).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::ssh::remote;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use remote::dialogs::{self, Input};
use remote::lively::{self, CardHooks};
use remote::fs::{self, Entry};
use remote::local::{self, format_bytes, format_date, format_rate, RootError};
use remote::server;
use remote::sessions;
use remote::transfers::{self, Direction, Job, JobState};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Side {
    L,
    R,
}

impl Side {
    fn key(self) -> &'static str {
        match self {
            Side::L => "l",
            Side::R => "r",
        }
    }
    fn other(self) -> Side {
        match self {
            Side::L => Side::R,
            Side::R => Side::L,
        }
    }
    fn parse(s: &str) -> Side {
        if s == "r" { Side::R } else { Side::L }
    }
    fn name(self, part: &str) -> String {
        format!("files.{}.{part}", self.key())
    }
}

#[derive(Default)]
struct Pane {
    cwd: Option<String>,
    parent: Option<String>,
    entries: Vec<Entry>,
    /// tree item -> index in `entries`
    items: HashMap<Rid, usize>,
    up_item: Rid,
    loading: bool,
    error: Option<String>,
    token: u64,
    /// characters of the name column the rows were drawn with
    cols: usize,
    /// another folder is being listed: placeholders cover the list until it comes
    skel: bool,
}

#[derive(Default)]
struct St {
    built: bool,
    server: Option<String>,
    connecting: bool,
    l: Pane,
    r: Pane,
    root: bool,
    remote_dirs: HashMap<String, String>,
    server_ids: Vec<String>,
    jobs_gen: u64,
    sess_gen: u64,
    servers_sig: String,
    last_states: HashMap<String, JobState>,
    narrow: Option<bool>,
    phone: Option<bool>,
    font: Rid,
    char_w: f32,
    swept_at: i64,
    alive_at: i64,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    /// open editors: (the text as saved, a save is running)
    static EDITORS: RefCell<HashMap<Rid, (String, bool)>> = RefCell::new(HashMap::new());
    static LOCAL_START: RefCell<Option<String>> = const { RefCell::new(None) };
    /// the server list is being filled (its change callback is not the user's choice)
    static SYNCING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// the item last selected alone in a panel, and when: a second click on it later renames it (as file managers do)
    static PICKED: RefCell<Option<(Side, Rid, std::time::Instant)>> = const { RefCell::new(None) };
    static SLOW_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn pane<R>(side: Side, f: impl FnOnce(&mut Pane) -> R) -> R {
    st(|s| {
        f(match side {
            Side::L => &mut s.l,
            Side::R => &mut s.r,
        })
    })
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

fn current() -> Option<Value> {
    st(|s| s.server.clone()).and_then(|id| remote::find_server(&id))
}

fn current_id() -> Option<String> {
    st(|s| s.server.clone())
}

fn connected() -> bool {
    current_id().is_some_and(|id| sessions::is_connected(&id))
}

fn can_root() -> bool {
    !crate::sudo::is_root() && crate::sudo::has_sudo()
}

fn root_mode() -> bool {
    st(|s| s.root) && can_root()
}

fn join_local(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

fn join(side: Side, dir: &str, name: &str) -> String {
    match side {
        Side::L => join_local(dir, name),
        Side::R => fs::join_remote(dir, name),
    }
}

fn local_dir_of(p: &str) -> String {
    match p.rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((d, _)) => d.to_string(),
    }
}

fn hostname() -> String {
    crate::os::fs::read_to_string("/etc/hostname").map(|h| h.trim().to_string()).ok().filter(|h| !h.is_empty()).unwrap_or_else(|| "This machine".into())
}

// ---------- remembered places ----------

fn save_places() {
    let (server, l, root, remote_dirs) = st(|s| (s.server.clone(), s.l.cwd.clone(), s.root, s.remote_dirs.clone()));
    let v = json!({"server": server, "local": l, "root": root, "remote": remote_dirs});
    app::with(|a| a.store.set_setting("nativeFiles", &v));
}

fn load_places() {
    let v = app::with(|a| a.store.setting("nativeFiles")).unwrap_or(Value::Null);
    st(|s| {
        s.server = v["server"].as_str().map(String::from);
        s.root = v["root"].as_bool().unwrap_or(false);
        if let Some(m) = v["remote"].as_object() {
            s.remote_dirs = m.iter().filter_map(|(k, x)| x.as_str().map(|p| (k.clone(), p.to_string()))).collect();
        }
    });
    if let Some(l) = v["local"].as_str() {
        LOCAL_START.with(|x| {
            if x.borrow().is_none() {
                *x.borrow_mut() = Some(l.to_string());
            }
        });
    }
}

// ---------- the server bar ----------

fn render_bar() {
    // in the order chosen in SSH's "Sort:"
    let mut servers = remote::servers();
    super::ssh::sort_servers(&mut servers);
    let id = current_id();
    let ids: Vec<String> = servers.iter().map(server::id).collect();
    let items: Vec<String> = if servers.is_empty() {
        vec!["No saved servers".into()]
    } else {
        servers.iter().map(|s| format!("{}  ({}){}", server::name(s), server::file_protocol_label(s), if sessions::is_connected(&server::id(s)) { "  ●" } else { "" })).collect()
    };
    let sel = id.as_ref().and_then(|i| ids.iter().position(|x| x == i)).unwrap_or(0) as i32;
    let combo = w("files.server");
    SYNCING.with(|x| x.set(true));
    dialogs::set_combo_items(combo, &items, sel);
    SYNCING.with(|x| x.set(false));
    dialogs::enable(combo, !servers.is_empty());
    st(|s| s.server_ids = ids);
    let s = current();
    let on = connected();
    let connecting = st(|x| x.connecting);
    ui::set_attr(w("files.dot"), "Color", &s.as_ref().map(server::color).unwrap_or_else(|| "#94a3b8".into()));
    ui::set_text(w("files.proto"), s.as_ref().map(server::file_protocol_label).unwrap_or(""));
    let status = w("files.status");
    ui::set_text(status, if s.is_none() { "" } else if connecting { "connecting..." } else if on { "connected" } else { "not connected" });
    ui::set_attr(status, "Class", if connecting { "dim" } else if on { "good" } else { "muted" });
    let url = s
        .as_ref()
        .map(|s| {
            if server::is_ssh(s) {
                let user = server::s(s, "username");
                format!("sftp://{}{}{}", if user.is_empty() { String::new() } else { format!("{user}@") }, server::s(s, "host"), server::port(s).map(|p| format!(":{p}")).unwrap_or_default())
            } else {
                server::describe(s)
            }
        })
        .unwrap_or_default();
    ui::set_text(w("files.url"), &url);
    let b = w("files.connect");
    // while it connects the button spins (src/remote/lively.rs)
    if !connecting {
        ui::set_text(b, if on { "Disconnect" } else { "Connect" });
    }
    ui::set_attr(b, "Style", if on { "Default" } else { "Primary" });
    dialogs::enable(b, s.is_some() && !connecting);
    lively::apply_busy();
}

fn select_server(id: &str) {
    if current_id().as_deref() == Some(id) {
        return;
    }
    st(|s| {
        s.server = Some(id.to_string());
        s.r = Pane { token: s.r.token + 1, ..Pane::default() };
    });
    save_places();
    render_bar();
    render_pane(Side::R);
    if connected() {
        open_remote_start();
    }
}

fn connect(trust: Option<String>) {
    let Some(s) = current() else { return };
    if st(|x| x.connecting) {
        return;
    }
    st(|x| {
        x.connecting = true;
        x.r.error = None;
    });
    lively::busy_named("files.connect", "Connecting…", render_bar);
    lively::busy_named("files.r.empty-connect", "Connecting…", || render_pane(Side::R));
    render_bar();
    render_pane(Side::R);
    let id = server::id(&s);
    let srv = s.clone();
    remote::background(
        move || sessions::connect(&srv, trust),
        move |r| {
            st(|x| x.connecting = false);
            lively::busy_done("files.connect", r.is_ok());
            lively::busy_done("files.r.empty-connect", r.is_ok());
            match r {
                Ok((_, trusted)) => {
                    if let Some(t) = trusted {
                        remote::ssh::remember_host_key(&id, &t);
                    }
                    toast(&format!("Connected to {}", server::name(&s)));
                    pane(Side::R, |p| p.cwd = None);
                    if current_id().as_deref() == Some(id.as_str()) {
                        open_remote_start();
                    }
                }
                Err(remote::ssh::ConnectError::HostKey(k)) => {
                    render_bar();
                    render_pane(Side::R);
                    if dialogs::confirm_host_key(&k) {
                        return connect(Some(k.fingerprint));
                    }
                }
                Err(e) => {
                    if let remote::ssh::ConnectError::Auth { trusted: Some(t), .. } = &e {
                        remote::ssh::remember_host_key(&id, t);
                    }
                    toast_error(&e.to_string());
                    pane(Side::R, |p| p.error = Some(e.to_string()));
                }
            }
            render_bar();
            render_pane(Side::R);
        },
    );
}

fn disconnect() {
    let Some(s) = current() else { return };
    let id = server::id(&s);
    let running = transfers::list().iter().filter(|j| j.server_id == id && j.state.active()).count();
    if running > 0 && dialogs::ask("Disconnect?", &format!("{running} transfer{} to {} will be cancelled.", if running > 1 { "s" } else { "" }, server::name(&s)), None, &[("Disconnect", "yes", "danger")]).is_none() {
        return;
    }
    transfers::cancel_server(&id);
    sessions::disconnect(&id);
    st(|x| x.r = Pane { token: x.r.token + 1, ..Pane::default() });
    render_bar();
    render_pane(Side::R);
}

fn open_remote_start() {
    let Some(id) = current_id() else { return };
    let home = sessions::get(&id).map(|s| s.home.clone()).unwrap_or_else(|| "/".into());
    let saved = st(|s| s.remote_dirs.get(&id).cloned());
    match saved {
        Some(d) if d != home => load_then(Side::R, &d, false, Some(home)),
        _ => load(Side::R, &home, false),
    }
}

fn open_local_start() {
    let start = LOCAL_START.with(|x| x.borrow_mut().take()).unwrap_or_else(|| crate::store::home().to_string_lossy().into_owned());
    load_then(Side::L, &start, false, Some(crate::store::home().to_string_lossy().into_owned()));
}

// ---------- listing ----------

fn load(side: Side, dir: &str, keep: bool) {
    load_then(side, dir, keep, None);
}

/// Lists a folder; when it fails and `fallback` is given, that folder is listed instead.
fn load_then(side: Side, dir: &str, keep: bool, fallback: Option<String>) {
    let token = pane(side, |p| {
        p.token += 1;
        p.loading = true;
        // another folder (not a refresh): placeholders while it is listed
        p.skel = p.cwd.as_deref() != Some(dir) || p.entries.is_empty();
        p.token
    });
    let dir = dir.to_string();
    let asked = dir.clone();
    let done = move |r: Result<(String, Option<String>, Vec<Entry>), String>| {
        if pane(side, |p| p.token != token) {
            return;
        }
        pane(side, |p| {
            p.loading = false;
            p.skel = false;
        });
        match r {
            Ok((path, parent, entries)) => apply(side, path, parent, entries, keep),
            Err(e) => {
                if let Some(f) = fallback.clone().filter(|f| *f != asked) {
                    return load(side, &f, keep);
                }
                if side == Side::R && e.starts_with("Not connected") {
                    pane(side, |p| {
                        p.cwd = None;
                        p.entries.clear();
                    });
                    render_bar();
                } else {
                    if pane(side, |p| p.cwd.is_none()) {
                        pane(side, |p| p.error = Some(e.clone()));
                    }
                    toast_error(&e);
                }
                render_pane(side);
            }
        }
    };
    if side == Side::R || root_mode() {
        show_skeleton(side);
    }
    match side {
        Side::L if !root_mode() => {
            let r = local::list(&dir);
            done(r);
        }
        Side::L => root_job(move || local::root_list(&dir), done),
        Side::R => {
            let Some(id) = current_id() else { return };
            let p = match fs::remote_path(if dir.is_empty() { "/" } else { &dir }) {
                Ok(p) => p,
                Err(e) => return done(Err(e)),
            };
            remote::background(
                move || {
                    sessions::with(&id, |f| f.list(&p)).map(|entries| {
                        let parent = fs::remote_parent(&p);
                        (p.clone(), parent, entries)
                    })
                },
                done,
            );
        }
    }
}

/// Runs work as root on a thread; asks for the sudo password when it is needed and runs it again.
fn root_job<T: Send + 'static>(work: impl Fn() -> Result<T, RootError> + Send + Sync + 'static, done: impl FnOnce(Result<T, String>) + Send + 'static) {
    let work = std::sync::Arc::new(work);
    let w2 = work.clone();
    remote::background(
        move || w2(),
        move |r| match r {
            Ok(v) => done(Ok(v)),
            Err(RootError::Failed(m)) => done(Err(m)),
            Err(RootError::NeedsPassword(m)) => {
                if crate::sudo::ask(&m) {
                    remote::background(move || work().map_err(|e| e.to_string()), done);
                } else {
                    done(Err("Cancelled: this needs root.".into()))
                }
            }
        },
    );
}

/// Names compared without regard to case, numbers by value ("file2" before "file10").
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let n1: String = std::iter::from_fn(|| x.next_if(|c| c.is_ascii_digit())).collect();
                let n2: String = std::iter::from_fn(|| y.next_if(|c| c.is_ascii_digit())).collect();
                let (t1, t2) = (n1.trim_start_matches('0'), n2.trim_start_matches('0'));
                let o = t1.len().cmp(&t2.len()).then_with(|| t1.cmp(t2));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn apply(side: Side, path: String, parent: Option<String>, mut entries: Vec<Entry>, keep: bool) {
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| natural(&a.name, &b.name)));
    let same = pane(side, |p| p.cwd.as_deref() == Some(path.as_str()));
    let keep_names: HashSet<String> = if keep && same { selected(side).into_iter().map(|e| e.name).collect() } else { HashSet::new() };
    pane(side, |p| {
        p.cwd = Some(path.clone());
        p.parent = parent;
        p.entries = entries;
        p.error = None;
    });
    if side == Side::R {
        if let Some(id) = current_id() {
            st(|s| s.remote_dirs.insert(id, path));
        }
    }
    save_places();
    render_pane(side);
    if !keep_names.is_empty() {
        select_names(side, &keep_names);
    }
}

/// Placeholders over a panel while its folder is listed (a server answers in its own time) or while it connects.
fn show_skeleton(side: Side) {
    let skel = w(&side.name("skel"));
    let on = pane(side, |p| p.loading && p.skel) || (side == Side::R && st(|x| x.connecting));
    if on == (unsafe { Rwidget_get_child_count(skel) } > 0) {
        return;
    }
    if on {
        unsafe { Rtree_view_clear_items(w(&side.name("list"))) };
        pane(side, |p| p.items.clear());
        crate::views::motion::skeleton(skel, 7);
        ui::visible(w(&side.name("empty")), false);
    } else {
        ui::clear(skel);
    }
    ui::visible(skel, on);
}

fn select_names(side: Side, names: &HashSet<String>) {
    let tree = w(&side.name("list"));
    let items: Vec<(Rid, usize)> = pane(side, |p| p.items.iter().map(|(r, i)| (*r, *i)).collect());
    let entries = pane(side, |p| p.entries.clone());
    unsafe { Rtree_view_clear_selection(tree) };
    for (item, i) in items {
        if entries.get(i).is_some_and(|e| names.contains(&e.name)) {
            unsafe { Rtree_item_set_selected(item, 1) };
        }
    }
    render_selection(side);
}

/// The characters the name column gets, from the width of the list, and whether date and permissions fit.
fn columns(side: Side) -> (usize, bool) {
    let tree = w(&side.name("list"));
    let (mut x, mut y, mut width, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(tree, &mut x, &mut y, &mut width, &mut h) };
    let cw = st(|s| s.char_w).max(5.0);
    let total = if width > 40.0 { ((width - 40.0) / cw) as usize } else { 70 };
    let full = total >= 64;
    let details = if full { 2 + 9 + 2 + 16 + 2 + 10 } else { 2 + 9 };
    (total.saturating_sub(details + 2).clamp(8, 200), full)
}

fn pad(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count > n {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        format!("{s}{}", " ".repeat(n - count))
    }
}

fn row_text(e: &Entry, name_w: usize, full: bool) -> String {
    let icon = if e.dir { '\u{f07b}' } else if e.link { '\u{f0c1}' } else { '\u{f15b}' };
    let size = if e.dir { String::new() } else { format_bytes(e.size) };
    let name = format!("{}{}", e.name, if e.link && e.dir { " →" } else { "" });
    let mut s = format!("{icon} {}  {:>9}", pad(&name, name_w), size);
    if full {
        s.push_str(&format!("  {:<16}  {}", format_date(e.mtime), e.perms()));
    }
    s
}

fn render_pane(side: Side) {
    if !st(|s| s.built) {
        return;
    }
    let tree = w(&side.name("list"));
    let s = current();
    let offline = side == Side::R && !connected();
    let (cwd, parent, entries, error, loading) = pane(side, |p| (p.cwd.clone(), p.parent.clone(), p.entries.clone(), p.error.clone(), p.loading));
    let where_ = match side {
        Side::R => s.as_ref().map(server::name).unwrap_or_default(),
        Side::L if root_mode() => format!("{} (root)", hostname()),
        Side::L => hostname(),
    };
    ui::set_text(w(&side.name("where")), &where_);
    let input = w(&side.name("path"));
    if ui::input_text(input) != cwd.clone().unwrap_or_default() {
        ui::set_input_text(input, cwd.as_deref().unwrap_or(""));
    }
    dialogs::enable(input, !offline);
    if side == Side::L {
        let b = w("files.l.root");
        ui::visible(b, can_root());
        ui::set_text(b, if root_mode() { "root: on" } else { "root: off" });
        ui::set_attr(b, "Style", if root_mode() { "Primary" } else { "Flat" });
        let tip = if root_mode() {
            format!("Working as root on this machine (through sudo): every file can be read and changed, deletes are for good. Click to go back to {}.", crate::sudo::user())
        } else {
            "Work as root on this machine (through sudo), to reach files your own user may not read or change".to_string()
        };
        ui::set_attr(b, "Tooltip", &tip);
        ui::set_attr(w("files.l.title"), "Class", if root_mode() { "bad" } else { "" });
    }
    unsafe { Rtree_view_clear_items(tree) };
    pane(side, |p| {
        p.items.clear();
        p.up_item = R_INVALID_ID;
    });
    show_skeleton(side);
    let empty = w(&side.name("empty"));
    let empty_text = w(&side.name("empty-text"));
    if side == Side::R {
        let connecting = st(|x| x.connecting);
        ui::visible(w("files.r.empty-connect"), offline && s.is_some() && !connecting);
        ui::set_text(w("files.r.error"), if offline { error.as_deref().unwrap_or("") } else { "" });
    }
    if offline {
        // while it connects the placeholders and the spinning Connect button say it
        ui::visible(empty, !st(|x| x.connecting));
        let msg = match &s {
            None => "No saved servers. Add one in the SSH menu (SSH, FTP or FTPS).".to_string(),
            Some(s) if st(|x| x.connecting) => format!("Connecting to {}...", server::name(s)),
            Some(s) => format!("{}\n{} · not connected", server::name(s), server::file_protocol_label(s)),
        };
        ui::set_text(empty_text, &msg);
        ui::set_text(w(&side.name("head")), "");
        ui::set_text(w(&side.name("sel")), "");
        sync_transfer_buttons();
        return;
    }
    if let (Some(e), None) = (&error, &cwd) {
        ui::visible(empty, true);
        ui::set_text(empty_text, e);
        return;
    }
    ui::visible(empty, cwd.is_some() && entries.is_empty() && !loading);
    ui::set_text(empty_text, "This folder is empty.");
    let (name_w, full) = columns(side);
    pane(side, |p| p.cols = name_w);
    let head = if full { format!("  {}  {:>9}  {:<16}  {}", pad("Name", name_w), "Size", "Modified", "Perms") } else { format!("  {}  {:>9}", pad("Name", name_w), "Size") };
    ui::set_text(w(&side.name("head")), &head);
    let mut items = HashMap::new();
    let mut up = R_INVALID_ID;
    unsafe {
        if parent.is_some() {
            up = Rtree_view_add_item(tree, R_INVALID_ID, cstr("\u{f062} ..").as_ptr());
        }
        for (i, e) in entries.iter().enumerate() {
            let item = Rtree_view_add_item(tree, R_INVALID_ID, cstr(&row_text(e, name_w, full)).as_ptr());
            if e.name.starts_with('.') {
                Rtree_item_set_text_color(item, 0.55, 0.6, 0.7, 1.0);
            }
            items.insert(item, i);
        }
    }
    pane(side, |p| {
        p.items = items;
        p.up_item = up;
    });
    render_selection(side);
}

fn selected(side: Side) -> Vec<Entry> {
    let tree = w(&side.name("list"));
    let n = unsafe { Rtree_view_get_selection_count(tree) };
    let (items, entries) = pane(side, |p| (p.items.clone(), p.entries.clone()));
    (0..n).filter_map(|i| items.get(&unsafe { Rtree_view_get_selection(tree, i) }).and_then(|i| entries.get(*i).cloned())).collect()
}

fn render_selection(side: Side) {
    let chosen = selected(side);
    let count = pane(side, |p| p.entries.len());
    let bytes: u64 = chosen.iter().filter(|e| !e.dir).filter_map(|e| e.size).sum();
    let text = if chosen.is_empty() {
        format!("{count} item{}", if count == 1 { "" } else { "s" })
    } else {
        format!("{} selected{}", chosen.len(), if bytes > 0 { format!(" · {}", format_bytes(Some(bytes))) } else { String::new() })
    };
    ui::set_text(w(&side.name("sel")), &text);
    sync_transfer_buttons();
}

fn sync_transfer_buttons() {
    let on = connected();
    let up = on && !selected(Side::L).is_empty() && pane(Side::R, |p| p.cwd.is_some());
    let down = on && !selected(Side::R).is_empty() && pane(Side::L, |p| p.cwd.is_some());
    dialogs::enable(w("files.upload"), up);
    dialogs::enable(w("files.download"), down);
}

// ---------- rows ----------

/// Double click / Enter: a folder opens, a file goes to the other side.
fn open_item(side: Side, item: Rid) {
    let (up, entry, cwd, parent) = pane(side, |p| (p.up_item, p.items.get(&item).and_then(|i| p.entries.get(*i).cloned()), p.cwd.clone(), p.parent.clone()));
    if item == up {
        if let Some(p) = parent {
            load(side, &p, false);
        }
        return;
    }
    let (Some(e), Some(cwd)) = (entry, cwd) else { return };
    if e.dir {
        load(side, &join(side, &cwd, &e.name), false);
    } else {
        transfer(if side == Side::L { Direction::Upload } else { Direction::Download }, vec![e], None);
    }
}

fn context(side: Side, item: Rid, x: f32, y: f32) {
    let k = side.key();
    let entry = pane(side, |p| p.items.get(&item).and_then(|i| p.entries.get(*i).cloned()));
    let mut items: Vec<(&str, String)> = Vec::new();
    if let Some(e) = &entry {
        if e.dir {
            items.push(("Open", format!("files.ctx-open:{k}")));
        } else {
            items.push(("Edit", format!("files.edit:{k}")));
        }
        items.push(if side == Side::L { ("Upload", "files.upload".to_string()) } else { ("Download", "files.download".to_string()) });
        items.push(("-", String::new()));
        items.push(("Rename...", format!("files.rename:{k}")));
        items.push(("Chmod...", format!("files.chmod:{k}")));
        items.push(("Delete", format!("files.delete:{k}")));
        items.push(("-", String::new()));
        items.push(("Copy path", format!("files.ctx-copy:{k}")));
        if side == Side::L {
            items.push(("Open with default app", format!("files.ctx-external:{k}")));
            items.push(("Show in file manager", format!("files.ctx-reveal:{k}")));
        }
    }
    items.push(("New folder...", format!("files.mkdir:{k}")));
    if side == Side::L {
        items.push(("Open terminal here", format!("files.ctx-terminal:{k}")));
    }
    items.push(("Select all", format!("files.select-all:{k}")));
    items.push(("Refresh", format!("files.refresh:{k}")));
    ui::context_menu(app::window(), x, y, &items);
}

fn side_of(data: *mut c_void) -> Side {
    if data.is_null() { Side::L } else { Side::R }
}

unsafe extern "C" fn key_cb(tree: Rid, event: *const REvent, data: *mut c_void) -> c_int {
    let side = side_of(data);
    let e = &*event;
    if e.type_ == R_EVENT_MOUSE_DOWN {
        slow_click(side, tree, e);
        return 0;
    }
    if e.type_ != R_EVENT_KEY_DOWN {
        return 0;
    }
    let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
    let k = side.key();
    let action = match e.key {
        R_KEY_BACKSPACE => format!("files.up:{k}"),
        R_KEY_DELETE => format!("files.delete:{k}"),
        R_KEY_F2 => format!("files.rename:{k}"),
        R_KEY_F4 => format!("files.edit:{k}"),
        R_KEY_F5 => format!("files.refresh:{k}"),
        R_KEY_A if ctrl => format!("files.select-all:{k}"),
        _ => return 0,
    };
    // after the event: the handlers may open dialogs
    rt::later(0.0, move || unsafe { Raction_fire(cstr(&action).as_ptr(), R_INVALID_ID) });
    1
}

/// A click on the item that was already selected alone (a while ago) renames it, unless a double click or a drag
/// follows.
fn slow_click(side: Side, tree: Rid, e: &REvent) {
    let seq = SLOW_SEQ.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    if e.button != R_MOUSE_LEFT || e.clicks != 1 || e.modifiers != 0 {
        return;
    }
    let item = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
    let alone = unsafe { Rtree_view_get_selection_count(tree) } == 1 && unsafe { Rtree_view_get_selection(tree, 0) } == item;
    let ready = PICKED.with(|p| p.borrow().as_ref().is_some_and(|(s, i, at)| *s == side && *i == item && at.elapsed().as_secs_f32() > 0.8));
    let is_entry = pane(side, |p| p.items.contains_key(&item));
    if !(alone && ready && is_entry) {
        return;
    }
    rt::later(0.55, move || {
        let win = app::window();
        let still = SLOW_SEQ.with(|s| s.get()) == seq && unsafe { Rdrag_is_active(win) } == 0 && unsafe { Rwindow_is_mouse_button_down(win, R_MOUSE_LEFT) } == 0;
        let same = unsafe { Rtree_view_get_selection_count(tree) } == 1 && unsafe { Rtree_view_get_selection(tree, 0) } == item;
        if still && same && !lively::editing() {
            rename(side);
        }
    });
}

unsafe extern "C" fn drop_cb(target: Rid, event: *const RDropEvent, data: *mut c_void) -> c_int {
    let side = side_of(data);
    let e = &*event;
    let drag = if e.drag_type.is_null() { String::new() } else { text(e.drag_type) };
    let from_other = drag == format!("nx-files-{}", side.other().key());
    let from_desktop = drag.is_empty() && side == Side::R;
    let same = drag == format!("nx-files-{}", side.key());
    let ok = (from_other || from_desktop || same) && (side == Side::L || connected()) && pane(side, |p| p.cwd.is_some());
    if !ok {
        Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0);
        return 0;
    }
    let item = Rtree_view_get_item_at(target, e.local_x, e.local_y);
    let dir_entry = pane(side, |p| p.items.get(&item).and_then(|i| p.entries.get(*i).cloned())).filter(|x| x.dir);
    // in the same panel: only onto a folder that is not one of the items dragged (they move into it); ".." is the
    // folder above
    if same {
        let up = pane(side, |p| p.up_item) == item && item != R_INVALID_ID;
        let into_selected = Rtree_item_is_valid(item) != 0 && Rtree_item_is_selected(item) != 0;
        if (dir_entry.is_none() && !up) || into_selected {
            Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0);
            return 0;
        }
        match e.phase {
            R_DROP_ENTER | R_DROP_MOVE => Rtree_view_set_drop_highlight(target, item, 0),
            R_DROP_LEAVE => Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0),
            _ => {
                Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0);
                let cwd = pane(side, |p| p.cwd.clone()).unwrap_or_default();
                let into = if up { pane(side, |p| p.parent.clone()).unwrap_or(cwd.clone()) } else { join(side, &cwd, &dir_entry.map(|d| d.name).unwrap_or_default()) };
                let entries = selected(side);
                rt::later(0.0, move || move_into(side, entries, into));
            }
        }
        return 1;
    }
    match e.phase {
        R_DROP_ENTER | R_DROP_MOVE => {
            if dir_entry.is_some() {
                Rtree_view_set_drop_highlight(target, item, 0);
            } else {
                Rtree_view_set_drop_highlight(target, R_INVALID_ID, 1);
            }
            1
        }
        R_DROP_LEAVE => {
            Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0);
            1
        }
        _ => {
            Rtree_view_set_drop_highlight(target, R_INVALID_ID, 0);
            let cwd = pane(side, |p| p.cwd.clone()).unwrap_or_default();
            let dir = dir_entry.map(|d| join(side, &cwd, &d.name)).unwrap_or(cwd);
            if from_other {
                let from = side.other();
                let entries = selected(from);
                let direction = if from == Side::L { Direction::Upload } else { Direction::Download };
                rt::later(0.0, move || transfer(direction, entries, Some(dir)));
            } else {
                let paths: Vec<String> = (0..e.path_count.max(0)).map(|i| text(*e.paths.add(i as usize))).filter(|p| !p.is_empty()).collect();
                rt::later(0.0, move || upload_paths(paths, dir));
            }
            1
        }
    }
}

/// Items dragged onto a folder of their own panel move into it (a rename, on the server or here).
fn move_into(side: Side, entries: Vec<Entry>, dir: String) {
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    if entries.is_empty() || dir == cwd {
        return;
    }
    let pairs: Vec<(String, String)> = entries.iter().map(|e| (join(side, &cwd, &e.name), join(side, &dir, &e.name))).filter(|(a, b)| a != b && !b.starts_with(&format!("{a}/"))).collect();
    if pairs.is_empty() {
        return toast_error("A folder cannot go inside itself.");
    }
    let n = pairs.len();
    let where_ = fs::remote_name(&dir).to_string();
    let p2 = pairs.clone();
    change(
        side,
        Box::new(move |f| match f {
            Some(f) => pairs.iter().try_for_each(|(a, b)| f.rename(a, b)),
            None => pairs.iter().try_for_each(|(a, b)| local::rename(a, b)),
        }),
        move || p2.iter().try_for_each(|(a, b)| local::root_rename(a, b)),
        format!("Moved {n} item{} into {}", if n > 1 { "s" } else { "" }, if where_.is_empty() { "/" } else { &where_ }),
        None,
    );
}

/// Files and folders dropped from the desktop onto the server panel.
fn upload_paths(paths: Vec<String>, dir: String) {
    let Some(s) = current() else { return };
    if paths.is_empty() {
        return;
    }
    let items: Vec<(String, String)> = paths
        .iter()
        .map(|p| {
            let name = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (p.clone(), fs::join_remote(&dir, &name))
        })
        .collect();
    toast(&format!("Sending {} item{} to {}...", items.len(), if items.len() > 1 { "s" } else { "" }, server::name(&s)));
    if let Err(e) = transfers::transfer(&server::id(&s), &server::name(&s), &server::color(&s), Direction::Upload, &items, false) {
        toast_error(&e);
    }
    render_jobs();
}

// ---------- actions ----------

fn transfer(direction: Direction, entries: Vec<Entry>, target: Option<String>) {
    let Some(s) = current() else { return toast("Connect to a server first.") };
    if !connected() {
        return toast("Connect to a server first.");
    }
    let from = if direction == Direction::Upload { Side::L } else { Side::R };
    let to = from.other();
    let (src_cwd, dst_cwd, dst_entries) = (pane(from, |p| p.cwd.clone()), pane(to, |p| p.cwd.clone()), pane(to, |p| p.entries.clone()));
    let Some(dir) = target.clone().or(dst_cwd.clone()) else {
        return toast(if to == Side::L { "Open a folder on this machine first." } else { "Open a folder on the server first." });
    };
    let Some(src) = src_cwd else { return };
    let mut items = entries;
    if items.is_empty() {
        return;
    }
    // names that are already in the target folder: overwrite, skip, or stop
    if Some(&dir) == dst_cwd.as_ref() {
        let existing: HashSet<String> = dst_entries.iter().map(|e| e.name.clone()).collect();
        let clash: Vec<&Entry> = items.iter().filter(|e| existing.contains(&e.name)).collect();
        if !clash.is_empty() {
            let mut list: Vec<String> = clash.iter().take(6).map(|e| format!("  {}", e.name)).collect();
            if clash.len() > 6 {
                list.push(format!("  ... and {} more", clash.len() - 6));
            }
            let mut buttons = vec![("Overwrite", "overwrite", "Primary")];
            if clash.len() < items.len() {
                buttons.push(("Skip those", "skip", ""));
            }
            let n = clash.len();
            let body = format!("{n} item{} already exist{} in {dir}:\n{}", if n > 1 { "s" } else { "" }, if n > 1 { "" } else { "s" }, list.join("\n"));
            match dialogs::ask("Already there", &body, None, &buttons) {
                None => return,
                Some((b, _)) if b == "skip" => items.retain(|e| !existing.contains(&e.name)),
                _ => {}
            }
        }
    }
    let pairs: Vec<(String, String)> = items
        .iter()
        .map(|e| match direction {
            Direction::Upload => (join_local(&src, &e.name), fs::join_remote(&dir, &e.name)),
            Direction::Download => (join_local(&dir, &e.name), fs::join_remote(&src, &e.name)),
        })
        .collect();
    let root = root_mode();
    // asks for the sudo password now, not from inside a queued transfer
    if root && !crate::sudo::typed() && !crate::sudo::ask("Transfers as root need the sudo password.") {
        return;
    }
    if let Err(e) = transfers::transfer(&server::id(&s), &server::name(&s), &server::color(&s), direction, &pairs, root) {
        toast_error(&e);
    }
    render_jobs();
}

fn ask_name(title: &str, label: &str, value: &str, button: &str) -> Option<String> {
    dialogs::ask(title, "", Some(Input { label, value, password: false }), &[(button, "ok", "Primary")]).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty())
}

type RemoteChange = Box<dyn Fn(Option<&mut dyn fs::RemoteFs>) -> Result<(), String> + Send + Sync>;

/// Runs a change of a panel (on this machine, as root, or on the server) and lists the folder again.
fn change(side: Side, what: RemoteChange, root_what: impl Fn() -> Result<(), RootError> + Send + Sync + 'static, ok: String, select: Option<String>) {
    let cwd = pane(side, |p| p.cwd.clone()).unwrap_or_default();
    let after = move |r: Result<(), String>| {
        match r {
            Ok(()) => {
                if !ok.is_empty() {
                    toast(&ok);
                }
            }
            Err(e) => toast_error(&e),
        }
        load(side, &cwd, select.is_none());
        if let Some(n) = select {
            rt::later(0.4, move || select_names(side, &std::iter::once(n).collect()));
        }
    };
    match side {
        Side::L if root_mode() => root_job(root_what, after),
        Side::L => after(what(None)),
        Side::R => {
            let Some(id) = current_id() else { return };
            remote::background(move || sessions::with(&id, |f| what(Some(f))), after);
        }
    }
}

fn mkdir(side: Side) {
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    if side == Side::R && !connected() {
        return;
    }
    let Some(name) = ask_name("New folder", &format!("In {cwd}"), "New folder", "Create") else { return };
    if let Err(e) = local::valid_name(&name) {
        return toast_error(&e);
    }
    let path = join(side, &cwd, &name);
    let (p1, p2) = (path.clone(), path);
    change(
        side,
        Box::new(move |f| match f {
            Some(f) => f.mkdir(&p1),
            None => local::mkdir(&p1),
        }),
        move || local::root_mkdir(&p2),
        String::new(),
        Some(name),
    );
}

/// Renames the selected item in place: a text input over its row (Enter saves, Esc cancels); a dialog when the
/// row is not in sight.
fn rename(side: Side) {
    let chosen = selected(side);
    if chosen.len() != 1 {
        return toast("Select one item to rename.");
    }
    let tree = w(&side.name("list"));
    let item = unsafe { Rtree_view_get_selection(tree, 0) };
    let old = chosen[0].name.clone();
    if let Some((top, h)) = row_span(tree, item) {
        let cw = st(|s| s.char_w).max(5.0);
        let name_w = pane(side, |p| p.cols).max(12) as f32 * cw;
        let x = 22.0 + cw * 2.0;
        let overlay = unsafe { Rwidget_get_parent(tree) };
        let y = top + (h - 30.0).min(0.0) / 2.0;
        let o2 = old.clone();
        lively::rename_over(overlay, x, y.max(0.0), name_w, &old, move |name| rename_to(side, &o2, name));
        return;
    }
    let Some(name) = ask_name("Rename", "New name", &old, "Rename") else { return };
    rename_to(side, &old, name);
}

/// The rows of a tree from the top of the tree: where `item` is drawn (top, height), when it is in sight.
fn row_span(tree: Rid, item: Rid) -> Option<(f32, f32)> {
    if item == R_INVALID_ID {
        return None;
    }
    let (mut _x, mut _y, mut _w, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(tree, &mut _x, &mut _y, &mut _w, &mut h) };
    let mut top = None;
    let mut y = 0.0;
    while y < h {
        let at = unsafe { Rtree_view_get_item_at(tree, 30.0, y) };
        match (at == item, top) {
            (true, None) => top = Some(y),
            (false, Some(t)) => return Some((t, y - t)),
            _ => {}
        }
        y += 1.0;
    }
    top.map(|t| (t, h - t))
}

fn rename_to(side: Side, old: &str, name: String) {
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    let old = old.to_string();
    if name == old {
        return;
    }
    if let Err(e) = local::valid_name(&name) {
        return toast_error(&e);
    }
    let (a, b) = (join(side, &cwd, &old), join(side, &cwd, &name));
    let (a2, b2) = (a.clone(), b.clone());
    change(
        side,
        Box::new(move |f| match f {
            Some(f) => f.rename(&a, &b),
            None => local::rename(&a, &b),
        }),
        move || local::root_rename(&a2, &b2),
        String::new(),
        Some(name),
    );
}

fn chmod(side: Side) {
    let chosen = selected(side);
    if chosen.is_empty() {
        return toast("Select the items to change.");
    }
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    let mode = chosen[0].mode.map(|m| format!("{:03o}", m & 0o777)).unwrap_or_else(|| "644".into());
    let what = if chosen.len() == 1 { chosen[0].name.clone() } else { format!("{} items", chosen.len()) };
    let detail = format!("{what} · octal, e.g. 644 for files, 755 for folders and scripts");
    let Some((_, value)) = dialogs::ask("Change permissions", &detail, Some(Input { label: "Mode", value: &mode, password: false }), &[("Apply", "ok", "Primary")]) else { return };
    let v = value.trim().to_string();
    if !(3..=4).contains(&v.len()) || !v.chars().all(|c| ('0'..='7').contains(&c)) {
        return toast_error("Mode must be 3 or 4 octal digits, e.g. 755.");
    }
    let m = u32::from_str_radix(&v, 8).unwrap_or(0o644);
    let paths: Vec<String> = chosen.iter().map(|e| join(side, &cwd, &e.name)).collect();
    let p2 = paths.clone();
    change(
        side,
        Box::new(move |f| match f {
            Some(f) => paths.iter().try_for_each(|p| f.chmod(p, m)),
            None => paths.iter().try_for_each(|p| local::chmod(p, m)),
        }),
        move || p2.iter().try_for_each(|p| local::root_chmod(p, m)),
        String::new(),
        None,
    );
}

fn delete(side: Side) {
    let chosen = selected(side);
    if chosen.is_empty() {
        return;
    }
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    let what = if chosen.len() == 1 { format!("{}{}", chosen[0].name, if chosen[0].dir { " and everything in it" } else { "" }) } else { format!("{} items", chosen.len()) };
    let root = side == Side::L && root_mode();
    let (title, body) = match side {
        Side::R => ("Delete from server", format!("Delete {what} from {}? This cannot be undone.", current().map(|s| server::name(&s)).unwrap_or_default())),
        Side::L if root => ("Delete as root", format!("Delete {what} for good? As root nothing goes to the Trash, so this cannot be undone.")),
        Side::L => ("Move to Trash", format!("Move {what} to the Trash?")),
    };
    if dialogs::ask(title, &body, None, &[("Delete", "ok", "danger")]).is_none() {
        return;
    }
    let items: Vec<(String, bool)> = chosen.iter().map(|e| (join(side, &cwd, &e.name), e.dir && !e.link)).collect();
    let paths: Vec<String> = items.iter().map(|i| i.0.clone()).collect();
    let p2 = paths.clone();
    let n = chosen.len();
    change(
        side,
        Box::new(move |f| match f {
            Some(f) => items.iter().try_for_each(|(p, dir)| {
                if p == "/" {
                    return Err("The root folder cannot be deleted.".into());
                }
                if *dir { f.remove_dir(p) } else { f.remove_file(p) }
            }),
            None => local::trash(&paths),
        }),
        move || local::root_delete(&p2),
        format!("Deleted {n} item{}", if n > 1 { "s" } else { "" }),
        None,
    );
}

fn home(side: Side) {
    match side {
        Side::R => {
            if let Some(h) = current_id().and_then(|id| sessions::get(&id)).map(|s| s.home.clone()) {
                load(side, &h, false);
            }
        }
        Side::L => load(side, &crate::store::home().to_string_lossy(), false),
    }
}

fn select_all(side: Side) {
    let tree = w(&side.name("list"));
    let items: Vec<Rid> = pane(side, |p| p.items.keys().copied().collect());
    for i in items {
        unsafe { Rtree_item_set_selected(i, 1) };
    }
    unsafe { Rwidget_focus(tree) };
    render_selection(side);
}

fn path_of_selection(side: Side) -> Option<String> {
    let cwd = pane(side, |p| p.cwd.clone())?;
    Some(match selected(side).first() {
        Some(e) => join(side, &cwd, &e.name),
        None => cwd,
    })
}

// ---------- the text editor ----------

fn language_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "C++",
        "cs" => "C#",
        "java" | "kt" => "Java",
        "js" | "mjs" | "cjs" | "jsx" => "JavaScript",
        "ts" | "tsx" | "mts" => "TypeScript",
        "py" => "Python",
        "rs" => "Rust",
        "zig" => "Zig",
        "glsl" | "vert" | "frag" => "GLSL",
        "json" => "JSON",
        "css" | "scss" => "CSS",
        "xml" | "svg" | "xaml" => "XML",
        "html" | "htm" | "vue" | "svelte" => "HTML",
        _ => "None",
    }
}

/// Opens the selected text file in the editor: on this machine (also as root) or on the server.
fn edit(side: Side) {
    let chosen = selected(side);
    let Some(file) = chosen.first().filter(|e| chosen.len() == 1 && !e.dir).cloned() else { return toast("Select one file to edit.") };
    let Some(cwd) = pane(side, |p| p.cwd.clone()) else { return };
    let path = join(side, &cwd, &file.name);
    let root = side == Side::L && root_mode();
    let server_id = current_id();
    let p = path.clone();
    let done = move |r: Result<(String, String), String>| match r {
        Ok((text, info)) => editor(side, path.clone(), text, info, root, server_id.clone(), cwd.clone()),
        Err(e) => {
            if e.contains("too big") || e.contains("binary") || e.contains("not UTF-8") {
                let buttons: &[(&str, &str, &str)] = if side == Side::R { &[("Download", "ok", "Primary")] } else { &[] };
                if dialogs::ask("Cannot edit here", &e, None, buttons).is_some() && side == Side::R {
                    transfer(Direction::Download, vec![file.clone()], None);
                }
            } else {
                toast_error(&e);
            }
        }
    };
    match side {
        Side::L if root => root_job(
            move || {
                local::root_read_text(&p).and_then(|(t, info)| {
                    if t.contains('\0') || t.contains('\u{fffd}') {
                        Err(RootError::Failed(format!("{} looks like a binary file or is not UTF-8 text. Download it instead.", fs::remote_name(&p))))
                    } else {
                        Ok((t, info))
                    }
                })
            },
            done,
        ),
        Side::L => done(local::read_text(&p).map(|(t, mode)| (t, format!("{mode:o}")))),
        Side::R => {
            let Some(id) = current_id() else { return };
            remote::background(
                move || {
                    sessions::with(&id, |f| {
                        let name = fs::remote_name(&p).to_string();
                        let (dir, size) = f.stat(&p).ok_or_else(|| format!("{name} does not exist."))?;
                        if dir {
                            return Err(format!("{name} is a folder."));
                        }
                        if size.unwrap_or(0) > fs::TEXT_LIMIT {
                            return Err(format!("{name} is too big to edit here (limit 5 MB). Download it instead."));
                        }
                        let data = f.read(&p, fs::TEXT_LIMIT)?;
                        Ok((fs::decode_text(&data, &name)?, String::new()))
                    })
                },
                done,
            );
        }
    }
}

unsafe extern "C" fn editor_key_cb(_w: Rid, event: *const REvent, _data: *mut c_void) -> c_int {
    let e = &*event;
    if e.type_ != R_EVENT_KEY_DOWN {
        return 0;
    }
    let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
    if ctrl && e.key == R_KEY_S {
        rt::later(0.0, || unsafe { Raction_fire(cstr("rd:save").as_ptr(), R_INVALID_ID) });
        return 1;
    }
    if e.key == R_KEY_ESCAPE {
        rt::later(0.0, || unsafe { Raction_fire(cstr("rd:close").as_ptr(), R_INVALID_ID) });
        return 1;
    }
    0
}

fn editor_xml(name: &str, path: &str, where_: &str, info: &str) -> String {
    format!(
        r#"<Border Class="dialog panel" Padding="14" Width="{w}" Height="{h}">
  <VBox Spacing="6">
    <HBox Spacing="8">
      <Label Text="{name}" TextSize="16" Slot.VAlign="Center"/>
      <Label Class="mono" Text="{path}" Slot.Fill="1" Slot.VAlign="Center"/>
      <Label Name="fe.state" Class="dim" Text="" Slot.VAlign="Center"/>
    </HBox>
    <Label Class="muted" Text="{where_}{info}"/>
    <TextEditor Name="fe.editor" Language="{lang}" LineNumbers="true" TabSize="4" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Fill="1"/>
    <Label Name="fe.error" Class="bad" Wrap="true" Text=""/>
    <HBox Spacing="8"><Label Name="fe.pos" Class="muted" Text="" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Close" OnClicked="rd:close"/><Button Name="fe.save" Text="Save (Ctrl+S)" Style="Primary" OnClicked="rd:save"/></HBox>
  </VBox>
</Border>"#,
        w = dialogs::width(980.0),
        h = dialogs::height(720.0),
        name = esc(name),
        path = esc(path),
        where_ = esc(where_),
        info = if info.is_empty() { String::new() } else { format!(" · {}", esc(info)) },
        lang = language_of(name),
    )
}

fn editor(side: Side, path: String, text: String, info: String, root: bool, server_id: Option<String>, cwd: String) {
    let name = fs::remote_name(&path).to_string();
    let where_ = match side {
        Side::R => server_id.as_ref().and_then(|id| remote::find_server(id)).map(|s| server::name(&s)).unwrap_or_default(),
        Side::L if root => format!("{} (root)", hostname()),
        Side::L => hostname(),
    };
    let content = widget_from_xml(&editor_xml(&name, &path, &where_, &info));
    let ed = find(content, "fe.editor");
    unsafe {
        Rtext_editor_set_text(ed, cstr(&text).as_ptr());
        Rwidget_set_event_callback(ed, Some(editor_key_cb), std::ptr::null_mut());
        Rwidget_focus(ed);
    }
    EDITORS.with(|e| e.borrow_mut().insert(content, (text, false)));
    let saved_text = |c: Rid| EDITORS.with(|e| e.borrow().get(&c).map(|x| x.0.clone())).unwrap_or_default();
    ui::on_editor_changed(ed, move || {
        let dirty = ui::editor_text(ed) != saved_text(content);
        ui::set_text(find(content, "fe.state"), if dirty { "● unsaved" } else { "" });
        let (mut l, mut c) = (0, 0);
        unsafe { Rtext_editor_get_cursor(ed, &mut l, &mut c) };
        ui::set_text(find(content, "fe.pos"), &format!("Ln {}, Col {}", l + 1, c + 1));
    });
    dialogs::run_content(content, move |value, c| match value {
        "close" | "" => {
            let dirty = ui::editor_text(ed) != saved_text(c);
            if !dirty || dialogs::ask("Unsaved changes", &format!("Close {name} without saving?"), None, &[("Close without saving", "ok", "danger")]).is_some() {
                dialogs::close(c, 0);
            }
        }
        "save" => {
            if EDITORS.with(|e| e.borrow().get(&c).map(|x| x.1).unwrap_or(true)) {
                return;
            }
            let body = ui::editor_text(ed);
            ui::set_text(find(c, "fe.error"), "");
            let p = path.clone();
            let new_text = body.clone();
            let cwd = cwd.clone();
            let sid = server_id.clone();
            let after = move |r: Result<(), String>| {
                let open = dialogs::is_open(c);
                EDITORS.with(|e| {
                    if let Some(x) = e.borrow_mut().get_mut(&c) {
                        x.1 = false;
                        if r.is_ok() {
                            x.0 = new_text;
                        }
                    }
                });
                match r {
                    Ok(()) => {
                        if open {
                            ui::set_text(find(c, "fe.state"), "saved");
                        }
                        toast(&format!("Saved {}", fs::remote_name(&p)));
                        let same = pane(side, |x| x.cwd.as_deref() == Some(cwd.as_str())) && (side == Side::L || current_id() == sid);
                        if same {
                            load(side, &cwd, true);
                        }
                    }
                    Err(e) if open => ui::set_text(find(c, "fe.error"), &e),
                    Err(e) => toast_error(&e),
                }
            };
            EDITORS.with(|e| {
                if let Some(x) = e.borrow_mut().get_mut(&c) {
                    x.1 = true;
                }
            });
            match side {
                Side::L if root => {
                    let p = path.clone();
                    root_job(move || local::root_write_text(&p, &body), after);
                }
                Side::L => after(local::write_text(&path, body.as_bytes())),
                Side::R => {
                    let Some(id) = server_id.clone() else { return };
                    let p = path.clone();
                    remote::background(move || sessions::with(&id, |f| f.write(&p, body.as_bytes())), after);
                }
            }
        }
        _ => {}
    });
    EDITORS.with(|e| e.borrow_mut().remove(&content));
}

// ---------- transfers ----------

fn eta(j: &Job) -> String {
    let (Some(total), true) = (j.total, j.speed > 0.0) else { return String::new() };
    let s = (total.saturating_sub(j.bytes) as f64 / j.speed).round() as u64;
    if s >= 3600 { format!("{}h {:02}m", s / 3600, (s % 3600) / 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn order(s: JobState) -> u8 {
    match s {
        JobState::Running => 0,
        JobState::Queued => 1,
        JobState::Error => 2,
        _ => 3,
    }
}

fn render_jobs() {
    if !st(|s| s.built) {
        return;
    }
    let jobs = transfers::list();
    let (mut up, mut down, mut running, mut waiting) = (0.0, 0.0, 0, 0);
    for j in &jobs {
        match j.state {
            JobState::Running => {
                running += 1;
                if j.direction == Direction::Upload {
                    up += j.speed
                } else {
                    down += j.speed
                }
            }
            JobState::Queued => waiting += 1,
            _ => {}
        }
    }
    ui::set_text(w("files.rate-up"), &format!("▲ {}", format_rate(up)));
    ui::set_text(w("files.rate-down"), &format!("▼ {}", format_rate(down)));
    ui::set_attr(w("files.rate-up"), "Class", if up > 0.0 { "good" } else { "dim" });
    ui::set_attr(w("files.rate-down"), "Class", if down > 0.0 { "good" } else { "dim" });
    let summary: Vec<String> = [(running, "running"), (waiting, "waiting")].iter().filter(|(n, _)| *n > 0).map(|(n, l)| format!("{n} {l}")).collect();
    ui::set_text(w("files.summary"), &summary.join(" · "));
    dialogs::enable(w("files.clear"), jobs.iter().any(|j| !j.state.active()));
    let list = w("files.jobs");
    ui::clear(list);
    let mut sorted = jobs.clone();
    sorted.sort_by(|a, b| order(a.state).cmp(&order(b.state)).then_with(|| b.ended_at.unwrap_or(b.created_at).cmp(&a.ended_at.unwrap_or(a.created_at))));
    if sorted.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="No transfers yet. Select files and click Upload or Download, double-click a file, or drag it to the other panel."/>"#);
    }
    for j in sorted.iter().take(60) {
        let upl = j.direction == Direction::Upload;
        let pct = if j.state == JobState::Done { 1.0 } else { j.total.filter(|t| *t > 0).map(|t| j.bytes as f64 / t as f64).unwrap_or(0.0) };
        let files = if j.files > 1 { format!(" · {}/{} files", j.files_done, j.files) } else { String::new() };
        let stats = match j.state {
            JobState::Running => {
                let left = eta(j);
                format!("{} / {} · {}{}", format_bytes(Some(j.bytes)), j.total.map(|t| format_bytes(Some(t))).unwrap_or_else(|| "...".into()), format_rate(j.speed), if left.is_empty() { String::new() } else { format!(" · {left} left") })
            }
            JobState::Queued => "waiting...".into(),
            JobState::Done => format!("{} · avg {}", format_bytes(j.total), format_rate(j.speed)),
            JobState::Cancelled => "cancelled".into(),
            JobState::Error => j.error.clone().unwrap_or_else(|| "failed".into()),
        };
        let end = if j.state.active() {
            format!(r#"<Button Text="✕" Style="Flat" Tooltip="Cancel" OnClicked="files.cancel:{}" Slot.VAlign="Center"/>"#, esc(&j.id))
        } else {
            let (mark, class) = match j.state {
                JobState::Done => ("✓", "good"),
                JobState::Error => ("!", "bad"),
                _ => ("-", "muted"),
            };
            let retry = if matches!(j.state, JobState::Error | JobState::Cancelled) {
                format!(r#"<Button Text="{}" Style="Flat" Tooltip="Retry (an interrupted file goes on where it stopped)" OnClicked="files.retry:{}" Slot.VAlign="Center"/>"#, '\u{f021}', esc(&j.id))
            } else {
                String::new()
            };
            format!(r#"<HBox Spacing="4" Slot.VAlign="Center"><Label Text="{mark}" Class="{class}" Slot.VAlign="Center"/>{retry}</HBox>"#)
        };
        let card = ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="8"><HBox Spacing="8">
  <Label Text="{arrow}" Color="{color}" Slot.VAlign="Center" Tooltip="{dir_label}"/>
  <VBox Spacing="3" Slot.Fill="1">
    <HBox Spacing="8"><Label Text="{name}" Tooltip="{where_}"/><Label Class="dim" Text="{route}" Slot.Fill="1"/></HBox>
    <ProgressBar Value="{pct:.3}"/>
    <Label Class="{stats_class}" Wrap="true" Text="{stats}"/>
  </VBox>
  {end}
</HBox></Border>"#,
                arrow = if upl { "▲" } else { "▼" },
                color = esc(&j.color),
                dir_label = if upl { "Upload" } else { "Download" },
                name = esc(&format!("{}{}", j.name, if j.dir { "/" } else { "" })),
                where_ = esc(if upl { &j.remote } else { &j.local }),
                route = esc(&format!(
                    "{} {}{files}{}{}",
                    if upl { "to" } else { "from" },
                    j.server_name,
                    if j.root { " · as root" } else { "" },
                    if j.method.is_empty() { String::new() } else { format!(" · {}", j.method) }
                )),
                stats_class = if j.state == JobState::Error { "bad" } else { "dim" },
                stats = esc(&stats),
            ),
        );
        let (id, active, local_path, remote_path, done) = (j.id.clone(), j.state.active(), j.local.clone(), j.remote.clone(), j.state == JobState::Done && !upl);
        let again = matches!(j.state, JobState::Error | JobState::Cancelled);
        lively::card(
            card,
            CardHooks::new().menu(move |x, y| {
                let items: Vec<(&str, String)> = vec![
                    ("Cancel", if active { format!("files.cancel:{id}") } else { String::new() }),
                    ("Retry (goes on where it stopped)", if again { format!("files.retry:{id}") } else { String::new() }),
                    ("-", String::new()),
                    ("Copy the local path", format!("files.copy-text:{local_path}")),
                    ("Copy the server path", format!("files.copy-text:{remote_path}")),
                    ("Show in file manager", if done { format!("files.reveal-path:{local_path}") } else { String::new() }),
                    ("-", String::new()),
                    ("Clear finished", "files.clear".to_string()),
                ];
                ui::context_menu(app::window(), x, y, &items);
            }),
        );
    }
    unsafe { Rwidget_invalidate(w("files.road")) };
}

/// Refreshes the folder a finished transfer landed in.
fn refresh_landed(jobs: &[Job]) {
    let (sid, rcwd, lcwd) = (current_id(), pane(Side::R, |p| p.cwd.clone()), pane(Side::L, |p| p.cwd.clone()));
    let mut refresh = HashSet::new();
    for j in jobs {
        let before = st(|s| s.last_states.insert(j.id.clone(), j.state));
        if before.is_none() || before == Some(j.state) || j.state != JobState::Done {
            continue;
        }
        if j.direction == Direction::Upload && Some(&j.server_id) == sid.as_ref() && fs::remote_parent(&j.remote) == rcwd {
            refresh.insert(Side::R);
        }
        if j.direction == Direction::Download && Some(local_dir_of(&j.local)) == lcwd {
            refresh.insert(Side::L);
        }
    }
    for side in refresh {
        if let Some(c) = pane(side, |p| p.cwd.clone()) {
            load(side, &c, true);
        }
    }
}

// The transfer link: this machine on the left, the server on the right, an upload lane on top and a download lane
// below; each transfer is a packet as far along its lane as it is done (done: a check, failed: a "!").
unsafe extern "C" fn road_paint(widget: Rid, painter: *mut RPainter, width: f32, height: f32, _d: *mut c_void) {
    let color = |role: RColorRole| {
        let (mut r, mut g, mut b, mut a) = (0.0, 0.0, 0.0, 0.0);
        Rwidget_get_color(widget, role, &mut r, &mut g, &mut b, &mut a);
        (r, g, b, a)
    };
    let text_c = color(R_COLOR_TEXT);
    let dim = color(R_COLOR_TEXT_DISABLED);
    let border = color(R_COLOR_BORDER);
    let ok = color(R_COLOR_SUCCESS);
    let bad = color(R_COLOR_DANGER);
    let up_c = color(R_COLOR_WARNING);
    let down_c = color(R_COLOR_LINK);
    let panel = color(R_COLOR_CONTROL);
    let dev_w = (width * 0.2).clamp(70.0, 150.0);
    let draw_text = |x: f32, y: f32, t: &str, c: (f32, f32, f32, f32), size: f32| Rdraw_text(painter, R_INVALID_ID, size, x, y, cstr(t).as_ptr(), c.0, c.1, c.2, c.3);
    let server_name = current().map(|s| server::name(&s)).unwrap_or_else(|| "Server".into());
    for (x, label, sub) in [(0.0, hostname(), "local"), (width - dev_w, server_name, "remote")] {
        Rdraw_rect(painter, x, 4.0, dev_w, height - 8.0, 8.0, panel.0, panel.1, panel.2, 1.0);
        Rdraw_rect_outline(painter, x, 4.0, dev_w, height - 8.0, 8.0, 1.0, border.0, border.1, border.2, 1.0);
        let name: String = label.chars().take(((dev_w - 16.0) / 7.0).max(3.0) as usize).collect();
        draw_text(x + 8.0, 12.0, &name, text_c, 12.0);
        draw_text(x + 8.0, 30.0, sub, dim, 11.0);
    }
    let (x0, x1) = (dev_w + 14.0, width - dev_w - 14.0);
    if x1 - x0 < 40.0 {
        return;
    }
    let now = fs::now_ms();
    let jobs = transfers::list();
    let keep = |j: &Job| match j.state {
        JobState::Running | JobState::Queued => true,
        JobState::Done => j.ended_at.is_some_and(|e| now - e < 2800),
        JobState::Error => j.ended_at.is_some_and(|e| now - e < 9000),
        JobState::Cancelled => j.ended_at.is_some_and(|e| now - e < 1400),
    };
    let shown: Vec<&Job> = jobs.iter().filter(|j| keep(j)).collect();
    for (dir, y) in [(Direction::Upload, height * 0.32), (Direction::Download, height * 0.72)] {
        let lane_c = if dir == Direction::Upload { up_c } else { down_c };
        let active = shown.iter().any(|j| j.direction == dir && j.state == JobState::Running);
        Rdraw_line(painter, x0, y, x1, y, 2.0, border.0, border.1, border.2, 1.0);
        if active {
            // a light flowing along the cable, and the speed of the lane
            let t = (now % 1200) as f32 / 1200.0;
            let pos = if dir == Direction::Upload { x0 + (x1 - x0) * t } else { x1 - (x1 - x0) * t };
            Rdraw_circle(painter, pos, y, 3.0, lane_c.0, lane_c.1, lane_c.2, 0.9);
            let rate: f64 = shown.iter().filter(|j| j.direction == dir && j.state == JobState::Running).map(|j| j.speed).sum();
            draw_text(x0 + 4.0, y - 17.0, &format!("{} {}", if dir == Direction::Upload { "▲" } else { "▼" }, format_rate(rate)), lane_c, 10.0);
        }
        for j in shown.iter().filter(|j| j.direction == dir) {
            let p = if j.state == JobState::Done { 1.0 } else { j.total.filter(|t| *t > 0).map(|t| (j.bytes as f32 / t as f32).min(1.0)).unwrap_or(0.0) };
            let x = if dir == Direction::Upload { x0 + (x1 - x0 - 24.0) * p } else { x1 - 24.0 - (x1 - x0 - 24.0) * p };
            let (r, g, b) = dialogs::rgb(&j.color);
            let alpha = match j.state {
                JobState::Queued => 0.4,
                JobState::Done => (1.0 - j.ended_at.map(|e| (now - e) as f32 / 2800.0).unwrap_or(0.0)).max(0.15),
                JobState::Cancelled => 0.3,
                _ => 1.0,
            };
            // the box in the server's colour, with the cab of its direction in front
            let (bx, cx) = if dir == Direction::Upload { (x, x + 18.0) } else { (x + 6.0, x) };
            Rdraw_rect(painter, bx, y - 6.0, 18.0, 12.0, 3.0, r, g, b, alpha);
            Rdraw_rect(painter, cx, y - 5.0, 6.0, 10.0, 2.0, lane_c.0, lane_c.1, lane_c.2, alpha);
            match j.state {
                JobState::Done => draw_text(bx + 4.0, y - 22.0, "✓", ok, 12.0),
                JobState::Error => draw_text(bx + 6.0, y - 22.0, "!", bad, 13.0),
                _ => {}
            }
        }
    }
    if shown.is_empty() {
        draw_text(x0 + 8.0, height * 0.5 - 7.0, "Link is idle: drag files between the panels to send a packet.", dim, 11.0);
    }
}

// ---------- the tick ----------

fn tick() {
    if !st(|s| s.built) {
        return;
    }
    let now = fs::now_ms();
    if now - st(|s| s.swept_at) > 60_000 {
        st(|s| s.swept_at = now);
        sessions::sweep(&transfers::busy_servers());
    }
    if now - st(|s| s.alive_at) > 15_000 {
        st(|s| s.alive_at = now);
        sessions::keepalive();
    }
    if app::with(|a| a.view != "files") {
        return;
    }
    let narrow = dialogs::window_width() < 900.0;
    if st(|s| s.narrow != Some(narrow)) {
        st(|s| s.narrow = Some(narrow));
        ui::set_attr(w("files.panes"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
    }
    // a phone: the two stacked panels get most of the height, the transfers keep their list (not the road)
    let phone = dialogs::window_width() < crate::views::responsive::PHONE;
    if st(|s| s.phone.replace(phone)) != Some(phone) {
        ui::set_attr(w("files.panes"), "Slot.Fill", if phone { "0.82" } else { "0.7" });
        ui::set_attr(w("files.transfers"), "Slot.Fill", if phone { "0.18" } else { "0.3" });
        ui::visible(w("files.road"), !phone);
    }
    let jg = transfers::generation();
    if st(|s| s.jobs_gen != jg) {
        st(|s| s.jobs_gen = jg);
        render_jobs();
        refresh_landed(&transfers::list());
    } else {
        unsafe { Rwidget_invalidate(w("files.road")) };
    }
    let sg = sessions::generation();
    let servers_sig: String = remote::servers().iter().map(|s| format!("{}{}{};", server::id(s), server::name(s), server::protocol(s))).collect();
    if st(|s| s.sess_gen != sg || s.servers_sig != servers_sig) {
        st(|s| {
            s.sess_gen = sg;
            s.servers_sig = servers_sig;
        });
        if current().is_none() {
            let first = remote::servers().first().map(server::id);
            st(|s| s.server = first);
        }
        if !connected() && pane(Side::R, |p| p.cwd.is_some()) {
            st(|s| s.r = Pane { token: s.r.token + 1, ..Pane::default() });
        }
        render_bar();
        render_pane(Side::R);
        if connected() && pane(Side::R, |p| p.cwd.is_none() && !p.loading) {
            open_remote_start();
        }
    }
    // the rows follow the width of the panels
    for side in [Side::L, Side::R] {
        let (cols, _) = columns(side);
        if pane(side, |p| p.cwd.is_some() && !p.loading && p.cols != cols) {
            let keep: HashSet<String> = selected(side).into_iter().map(|e| e.name).collect();
            render_pane(side);
            if !keep.is_empty() {
                select_names(side, &keep);
            }
        }
    }
}

// ---------- wiring ----------

fn wire_pane(side: Side) {
    let tree = w(&side.name("list"));
    let data = if side == Side::L { std::ptr::null_mut() } else { 1usize as *mut c_void };
    unsafe {
        Rtree_view_set_multi_select(tree, 1);
        let font = st(|s| s.font);
        if font != R_INVALID_ID {
            Rwidget_set_font(tree, font);
            Rwidget_set_font(w(&side.name("head")), font);
        }
        Rtree_view_set_drag_type(tree, cstr(&format!("nx-files-{}", side.key())).as_ptr());
        Rwidget_set_drop_callback(tree, Some(drop_cb), data);
        Rwidget_set_event_callback(tree, Some(key_cb), data);
    }
    ui::on_tree_select(tree, move |item| {
        let alone = unsafe { Rtree_view_get_selection_count(tree) } == 1;
        let keep = PICKED.with(|p| p.borrow().as_ref().is_some_and(|(s, i, _)| *s == side && *i == item));
        if !keep {
            PICKED.with(|p| *p.borrow_mut() = alone.then(|| (side, item, std::time::Instant::now())));
        }
        render_selection(side);
    });
    ui::on_tree_activate(tree, move |item| open_item(side, item));
    ui::on_tree_context(tree, move |item, x, y| context(side, item, x, y));
    ui::on_text_committed(w(&side.name("path")), move |t| {
        let t = t.trim().to_string();
        if !t.is_empty() {
            load(side, &t, false);
        }
    });
}

fn build(host: Rid) {
    remote::lively::test_actions();
    let dir = crate::ui_dir();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("files.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let font = unsafe { Rfont_create_from_file(cstr(&dir.join("fonts/JetBrainsMono-Regular.ttf").to_string_lossy()).as_ptr()) };
    let char_w = if font != R_INVALID_ID {
        let (mut fw, mut fh) = (0.0, 0.0);
        unsafe { Rfont_measure_text(font, 13.0, cstr("MMMMMMMMMM").as_ptr(), &mut fw, &mut fh) };
        if fw > 0.0 { fw / 10.0 } else { 7.8 }
    } else {
        7.8
    };
    st(|s| {
        s.built = true;
        s.font = font;
        s.char_w = char_w;
    });
    load_places();
    wire_pane(Side::L);
    wire_pane(Side::R);
    unsafe { Rcustom_set_paint_callback(w("files.road"), Some(road_paint), std::ptr::null_mut()) };
    dialogs::on_combo(w("files.server"), |i| {
        if SYNCING.with(|x| x.get()) {
            return;
        }
        if let Some(id) = st(|s| s.server_ids.get(i.max(0) as usize).cloned()) {
            select_server(&id);
        }
    });
    rt::on("files.connect", || {
        if connected() {
            disconnect()
        } else {
            connect(None)
        }
    });
    rt::on("files.upload", || transfer(Direction::Upload, selected(Side::L), None));
    rt::on("files.download", || transfer(Direction::Download, selected(Side::R), None));
    rt::on("files.clear", || {
        transfers::clear_finished();
        render_jobs();
    });
    rt::on_arg("files.copy-text", |t, _| {
        ui::clipboard_set(t);
        toast("Path copied");
    });
    rt::on_arg("files.reveal-path", |p, _| {
        let _ = crate::desktop::reveal(p);
    });
    rt::on_arg("files.cancel", |id, _| {
        transfers::cancel(id);
        render_jobs();
    });
    rt::on_arg("files.retry", |id, _| {
        if let Err(e) = transfers::retry(id) {
            toast_error(&e);
        }
        render_jobs();
    });
    rt::on("files.root", || {
        let on = !root_mode();
        if on && !crate::sudo::typed() && !crate::sudo::ask("Working as root on this machine needs the sudo password.") {
            return;
        }
        st(|s| s.root = on);
        save_places();
        let cwd = pane(Side::L, |p| p.cwd.clone()).unwrap_or_else(|| "/".into());
        render_pane(Side::L);
        load(Side::L, &cwd, false);
    });
    rt::on_arg("files.up", |k, _| {
        let side = Side::parse(k);
        if let Some(p) = pane(side, |p| p.parent.clone()) {
            load(side, &p, false);
        }
    });
    rt::on_arg("files.home", |k, _| home(Side::parse(k)));
    rt::on_arg("files.refresh", |k, _| {
        let side = Side::parse(k);
        if let Some(c) = pane(side, |p| p.cwd.clone()) {
            load(side, &c, true);
        }
    });
    rt::on_arg("files.mkdir", |k, _| mkdir(Side::parse(k)));
    rt::on_arg("files.rename", |k, _| rename(Side::parse(k)));
    rt::on_arg("files.chmod", |k, _| chmod(Side::parse(k)));
    rt::on_arg("files.delete", |k, _| delete(Side::parse(k)));
    rt::on_arg("files.edit", |k, _| edit(Side::parse(k)));
    rt::on_arg("files.select-all", |k, _| select_all(Side::parse(k)));
    rt::on_arg("files.ctx-open", |k, _| {
        let side = Side::parse(k);
        if let (Some(e), Some(c)) = (selected(side).first().cloned(), pane(side, |p| p.cwd.clone())) {
            load(side, &join(side, &c, &e.name), false);
        }
    });
    rt::on_arg("files.ctx-copy", |k, _| {
        if let Some(p) = path_of_selection(Side::parse(k)) {
            ui::clipboard_set(&p);
            toast("Path copied");
        }
    });
    rt::on_arg("files.ctx-external", |_, _| {
        if let Some(p) = path_of_selection(Side::L) {
            if let Err(e) = crate::desktop::open_external(&p) {
                toast_error(&e);
            }
        }
    });
    rt::on_arg("files.ctx-reveal", |_, _| {
        if let Some(p) = path_of_selection(Side::L) {
            let _ = crate::desktop::reveal(&p);
        }
    });
    rt::on_arg("files.ctx-terminal", |_, _| {
        let Some(cwd) = pane(Side::L, |p| p.cwd.clone()) else { return };
        let pref = app::with(|a| a.setting_str("desktopTerminal", ""));
        match crate::desktop::open_terminal(&cwd, &pref) {
            Ok(label) => toast(&format!("Opening {label} in {cwd}")),
            Err(e) => toast_error(&e),
        }
    });
    rt::every(0.3, || {
        tick();
        true
    });
    if std::env::var("NEXIMUS_CHECK_XML").is_ok() {
        // the editor dialog, built once (not shown) so its XML warnings show
        let wgt = widget_from_xml(&editor_xml("a.rs", "/tmp/a.rs", "here", "644"));
        unsafe { Rwidget_destroy(wgt) };
    }
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        build(host);
    }
    if current().is_none() {
        let first = remote::servers().first().map(server::id);
        st(|s| s.server = first);
    }
    st(|s| {
        s.narrow = None;
        s.phone = None;
    });
    render_bar();
    if pane(Side::L, |p| p.cwd.is_none() && !p.loading) {
        open_local_start();
    } else {
        render_pane(Side::L);
    }
    if connected() && pane(Side::R, |p| p.cwd.is_none() && !p.loading) {
        open_remote_start();
    } else {
        render_pane(Side::R);
    }
    render_jobs();
    tick();
}

/// The menu has no "+ ..." action.
pub fn action() {}

/// Shows the Files menu with a saved server (connecting when needed), at `dir` when it is given: the SSH menu's
/// Files button, and other menus' "open in Files".
pub fn open_server(id: &str, dir: &str) {
    let Some(s) = remote::find_server(id) else { return };
    if !dir.is_empty() {
        st(|x| x.remote_dirs.insert(id.to_string(), dir.to_string()));
    }
    crate::show_view("files");
    if current_id().as_deref() != Some(id) {
        select_server(&server::id(&s));
    }
    if !sessions::is_connected(id) {
        connect(None);
    } else if !dir.is_empty() {
        load(Side::R, dir, false);
    } else if pane(Side::R, |p| p.cwd.is_none() && !p.loading) {
        open_remote_start();
    }
}

/// Shows the Files menu at a folder of this machine (the Workspace's "Open in the Files menu").
#[allow(dead_code)] // until the Workspace calls it
pub fn open_local(path: &str) {
    let dir = if std::path::Path::new(path).nx_is_dir() { path.to_string() } else { local_dir_of(path) };
    if !st(|s| s.built) {
        LOCAL_START.with(|x| *x.borrow_mut() = Some(dir.clone()));
        crate::show_view("files");
        return;
    }
    crate::show_view("files");
    load(Side::L, &dir, false);
}
