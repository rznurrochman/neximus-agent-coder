//! The Files tab: a container's file system, or a volume's (mounted at /volume in a small helper container), with
//! the text editor. Listing, rename, chmod and delete run small sh commands in the container; reading and writing go
//! through the archive API, so a stopped container (or one without a shell) can still be read and written.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::engine::{self, FileEntry, Host, Listing, VOLUME_ROOT};
use super::http::R;
use super::menu::{self, post, toast, toast_error, w, with};
use crate::app;
use crate::rt;
use crate::ui::{self, esc};
use raven::*;
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::sync::Arc;

#[derive(Default)]
pub struct Fm {
    pub cid: Option<String>,
    pub volume: Option<String>,
    pub cwd: Option<String>,
    pub parent: Option<String>,
    pub entries: Vec<FileEntry>,
    pub selected: BTreeSet<String>,
    pub anchor: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub token: u64,
    pub read_only: bool,
    pub partial: bool,
    pub note: String,
    /// what each row of the table shows (None: the ".." row)
    pub rows: Vec<Option<String>>,
    /// the rows on screen, so a render that changes nothing keeps the table's scroll
    shown: String,
}

impl Fm {
    pub fn root(&self) -> &str {
        if self.volume.is_some() {
            VOLUME_ROOT
        } else {
            "/"
        }
    }

    pub fn target_key(&self) -> String {
        if let Some(v) = &self.volume {
            format!("v:{v}")
        } else if let Some(c) = &self.cid {
            format!("c:{c}")
        } else {
            String::new()
        }
    }

    fn target(&self) -> Option<Target> {
        if let Some(v) = &self.volume {
            Some(Target::Volume(v.clone()))
        } else {
            self.cid.clone().map(Target::Container)
        }
    }
}

/// What the file manager works in.
#[derive(Clone, Debug)]
pub enum Target {
    Container(String),
    Volume(String),
}

/// Runs `f(container id)` for the target: a volume goes through its helper container.
pub fn on_target<T>(host: &Host, target: &Target, f: impl FnOnce(&str) -> R<T>) -> R<T> {
    match target {
        Target::Container(c) => f(c),
        Target::Volume(v) => host.with_volume(v, f),
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

thread_local! {
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// ---------- table callbacks ----------

type RowFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn row_cb(_t: Rid, row: c_int, d: *mut c_void) {
    (*(d as *const RowFn))(row)
}

unsafe extern "C" fn color_cb(_t: Rid, row: c_int, _col: c_int, r: *mut f32, g: *mut f32, b: *mut f32, a: *mut f32, d: *mut c_void) -> c_int {
    let key: &'static str = *(d as *const &'static str);
    let selected = with(key, |m| m.fm.rows.get(row as usize).cloned().flatten().is_some_and(|n| m.fm.selected.contains(&n) && m.fm.selected.len() > 1)).unwrap_or(false);
    if selected {
        *r = 0.23;
        *g = 0.51;
        *b = 0.96;
        *a = 1.0;
        return 1;
    }
    0
}

type KeyFn = Box<dyn Fn(&REvent) -> bool>;
unsafe extern "C" fn event_cb(_w: Rid, e: *const REvent, d: *mut c_void) -> c_int {
    (*(d as *const KeyFn))(&*e) as c_int
}

pub fn on_key(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as KeyFn)) as *mut c_void;
    unsafe { Rwidget_set_event_callback(widget, Some(event_cb), data) };
}

type DropFn = Box<dyn Fn(Vec<String>)>;
unsafe extern "C" fn drop_cb(_t: Rid, e: *const REvent2, d: *mut c_void) -> c_int {
    let e = &*e;
    if e.phase == R_DROP_DROPPED {
        let mut paths = Vec::new();
        for i in 0..e.path_count.max(0) as isize {
            paths.push(text(*e.paths.offset(i)));
        }
        (*(d as *const DropFn))(paths);
    }
    (e.path_count > 0) as c_int
}
type REvent2 = RDropEvent;

pub fn build(key: &'static str) {
    menu::on_combo(w(key, "f-target"), move |i| {
        if menu::filling() {
            return;
        }
        let k = with(key, |m| m.f_keys.get(i.max(0) as usize).cloned()).flatten();
        if let Some(k) = k {
            select_target(key, &k);
        }
    });
    ui::on_text_committed(w(key, "f-path"), move |t| {
        let p = t.trim().to_string();
        let volume = with(key, |m| m.fm.volume.is_some()).unwrap_or(false);
        if volume && p != VOLUME_ROOT && !p.starts_with(&format!("{VOLUME_ROOT}/")) {
            toast_error(&format!("Paths of a volume start with {VOLUME_ROOT}"));
        } else if p.starts_with('/') {
            load(key, &p, false);
        } else {
            toast_error("Type an absolute path, e.g. /etc");
        }
    });
    rt::on_arg(&format!("{key}.f"), move |act, _| action(key, act));
    rt::on_arg(&format!("{key}.ed"), |act, _| editor_action(act));
    let table = w(key, "f-table");
    let sel: RowFn = Box::new(move |row| select_row(key, row));
    let act: RowFn = Box::new(move |row| activate_row(key, row));
    unsafe {
        Rtable_set_selection_changed_callback(table, Some(row_cb), Box::into_raw(Box::new(sel)) as *mut c_void);
        Rtable_set_activated_callback(table, Some(row_cb), Box::into_raw(Box::new(act)) as *mut c_void);
        Rtable_set_cell_color_callback(table, Some(color_cb), Box::into_raw(Box::new(key)) as *mut c_void);
    }
    on_key(table, move |e| {
        if e.type_ != R_EVENT_KEY_DOWN {
            return false;
        }
        let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
        let (n, read_only, parent) = with(key, |m| (m.fm.selected.len(), m.fm.read_only, m.fm.parent.is_some())).unwrap_or((0, true, false));
        match e.key {
            R_KEY_DELETE if n > 0 && !read_only => action(key, "delete"),
            R_KEY_F2 if n == 1 && !read_only => action(key, "rename"),
            R_KEY_F5 => action(key, "refresh"),
            R_KEY_BACKSPACE if parent => action(key, "up"),
            R_KEY_A if ctrl => action(key, "selectall"),
            _ => return false,
        }
        true
    });
    let drop: DropFn = Box::new(move |paths| {
        let ready = with(key, |m| m.fm.cwd.is_some() && (m.fm.cid.is_some() || m.fm.volume.is_some())).unwrap_or(false);
        if !ready {
            return;
        }
        let (dirs, files): (Vec<String>, Vec<String>) = paths.into_iter().partition(|p| std::path::Path::new(p).nx_is_dir());
        if !dirs.is_empty() {
            toast_error("Folders cannot be dropped here; drop the files inside them.");
        }
        if !files.is_empty() {
            upload(key, files);
        }
    });
    unsafe { Rwidget_set_drop_callback(table, Some(drop_cb), Box::into_raw(Box::new(drop)) as *mut c_void) };
}

/// Opens a container ("c:ID") or a volume ("v:NAME") in the Files tab.
pub fn open_target(key: &'static str, value: &str) {
    let same = with(key, |m| m.fm.target_key() == value).unwrap_or(false);
    if !same {
        select_target(key, value);
    }
    menu::set_section(key, menu::S_FILES, true);
}

fn select_target(key: &'static str, value: &str) {
    let (volume, cid) = match value.split_once(':') {
        Some(("v", v)) => (Some(v.to_string()), None),
        Some(("c", c)) => (None, Some(c.to_string())),
        _ => (None, (!value.is_empty()).then(|| value.to_string())),
    };
    let has = with(key, |m| {
        let token = m.fm.token;
        m.fm = Fm { cid, volume, token: token + 1, ..Fm::default() };
        let host = m.host_id.clone();
        let mut files = m.prefs.get("files").cloned().unwrap_or(json!({}));
        if !files.is_object() {
            files = json!({});
        }
        files[host] = json!(m.fm.target_key());
        m.remember("files", files);
        m.fm.target().is_some()
    })
    .unwrap_or(false);
    render(key);
    if has {
        open_start(key);
    }
}

/// The Files section shows the last container or volume used on this host, else the first running container.
pub fn ensure(key: &'static str) {
    let Some((connected, any, has, idle, saved, first)) = with(key, |m| {
        let saved = m.prefs.get("files").and_then(|f| f.get(&m.host_id)).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let saved_ok = match saved.split_once(':') {
            Some(("v", v)) => m.find_volume(v).is_some(),
            Some(("c", c)) => m.find_container(c).is_some(),
            _ => false,
        };
        let first = m.containers.iter().find(|c| c.state == "running").or(m.containers.first()).map(|c| format!("c:{}", c.id)).or_else(|| m.volumes.first().map(|v| format!("v:{}", v.name)));
        (m.connected(), !m.containers.is_empty() || !m.volumes.is_empty(), m.fm.target().is_some(), m.fm.cwd.is_none() && !m.fm.loading && m.fm.error.is_none(), if saved_ok { Some(saved) } else { None }, first)
    }) else {
        return;
    };
    if !connected || !any {
        render(key);
        return;
    }
    if !has {
        if let Some(t) = saved.or(first) {
            select_target(key, &t);
        }
    } else if idle {
        open_start(key);
    }
}

fn path_pref(key: &str) -> Option<(String, String)> {
    with(key, |m| {
        let k = m.fm.target_key();
        let p = m.prefs.get("paths").and_then(|p| p.get(&k)).and_then(|x| x.as_str()).map(String::from);
        p.map(|p| (k, p))
    })
    .flatten()
}

fn open_start(key: &'static str) {
    let root = with(key, |m| m.fm.root().to_string()).unwrap_or_else(|| "/".into());
    match path_pref(key) {
        Some((_, saved)) if saved != root => {
            let r = root.clone();
            load_then(key, &saved, false, move |ok| {
                if !ok {
                    load(key, &r, false);
                }
            });
        }
        _ => load(key, &root, false),
    }
}

pub fn load(key: &'static str, dir: &str, keep_selection: bool) {
    load_then(key, dir, keep_selection, |_| {});
}

fn load_then(key: &'static str, dir: &str, keep_selection: bool, then: impl FnOnce(bool) + 'static) {
    let Some((host, target, token, root)) = with(key, |m| {
        let host = m.host()?;
        let target = m.fm.target()?;
        m.fm.token += 1;
        m.fm.loading = true;
        Some((host, target, m.fm.token, m.fm.root().to_string()))
    })
    .flatten() else {
        return;
    };
    render(key);
    let dir = dir.to_string();
    let then = menu::Holder::new(then);
    menu::spawn(move || {
        let r: R<Listing> = on_target(&host, &target, |cid| host.list_files(cid, &dir, &root));
        post(move || {
            let ok = with(key, |m| {
                if m.fm.token != token {
                    return None;
                }
                m.fm.loading = false;
                match r {
                    Ok(mut l) => {
                        let changed = m.fm.cwd.as_deref() != Some(l.path.as_str());
                        l.entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| natural(&a.name, &b.name)));
                        m.fm.cwd = Some(l.path.clone());
                        m.fm.parent = l.parent;
                        m.fm.read_only = l.read_only;
                        m.fm.partial = l.partial;
                        m.fm.note = l.note;
                        m.fm.error = None;
                        m.fm.entries = l.entries;
                        if changed || !keep_selection {
                            m.fm.selected.clear();
                        } else {
                            let names: Vec<String> = m.fm.entries.iter().map(|e| e.name.clone()).collect();
                            m.fm.selected.retain(|n| names.contains(n));
                        }
                        let k = m.fm.target_key();
                        let mut paths = m.prefs.get("paths").cloned().unwrap_or(json!({}));
                        if !paths.is_object() {
                            paths = json!({});
                        }
                        paths[k] = json!(l.path);
                        m.remember("paths", paths);
                        Some(Ok(()))
                    }
                    Err(e) => {
                        if m.fm.cwd.is_none() {
                            m.fm.error = Some(e.message.clone());
                        }
                        Some(Err(e.message))
                    }
                }
            })
            .flatten();
            let Some(result) = ok else { return };
            if let Err(e) = &result {
                toast_error(e);
            }
            render(key);
            (then.take())(result.is_ok());
        });
    });
}

/// Names in the order a person expects: case-insensitive, numbers by value.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n1 = String::new();
                while let Some(&c) = x.peek().filter(|c| c.is_ascii_digit()) {
                    n1.push(c);
                    x.next();
                }
                let mut n2 = String::new();
                while let Some(&d) = y.peek().filter(|c| c.is_ascii_digit()) {
                    n2.push(d);
                    y.next();
                }
                let o = n1.trim_start_matches('0').len().cmp(&n2.trim_start_matches('0').len()).then_with(|| n1.trim_start_matches('0').cmp(n2.trim_start_matches('0')));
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

pub fn render(key: &'static str) {
    let Some(state) = with(key, |m| {
        let mut keys = Vec::new();
        let mut items = Vec::new();
        for c in &m.containers {
            keys.push(format!("c:{}", c.id));
            items.push(format!("\u{f1b2}  {}  ({})", c.name, c.state));
        }
        for v in &m.volumes {
            keys.push(format!("v:{}", v.name));
            items.push(format!("\u{f1c0}  {}{}", menu::volume_label(v), if v.kind != "local" { format!("  ({})", v.kind) } else { String::new() }));
        }
        let current = m.fm.target_key();
        let sel = keys.iter().position(|k| *k == current).map(|i| i as i32).unwrap_or(-1);
        m.f_keys = keys.clone();
        let exists = m.fm.volume.as_ref().map(|v| m.find_volume(v).is_some()).or(m.fm.cid.as_ref().map(|c| m.find_container(c).is_some())).unwrap_or(false);
        let note = if !exists {
            String::new()
        } else if let Some(v) = &m.fm.volume {
            format!("Volume {}, mounted at {VOLUME_ROOT} in a small helper container (busybox) while you work in it.", m.find_volume(v).map(menu::volume_label).unwrap_or_default())
        } else if m.fm.read_only {
            let stopped = m.fm.note.contains("not running");
            format!(
                "{}: this list was read from an archive{}. Adding, uploading, editing and downloading work; {} rename, delete or chmod.",
                if stopped { "Container is not running" } else { "No shell in this container" },
                if m.fm.partial { " and is incomplete (very large folder)" } else { "" },
                if stopped { "start it to" } else { "it cannot" }
            )
        } else {
            String::new()
        };
        let mut rows: Vec<Option<String>> = Vec::new();
        let mut cells: Vec<[String; 5]> = Vec::new();
        if exists && m.fm.cwd.is_some() {
            if m.fm.parent.is_some() {
                rows.push(None);
                cells.push(["\u{f062}  ..".into(), String::new(), String::new(), String::new(), String::new()]);
            }
            for e in &m.fm.entries {
                rows.push(Some(e.name.clone()));
                let icon = if e.dir { "\u{f07b}" } else if e.link { "\u{f0c1}" } else { "\u{f15b}" };
                cells.push([
                    format!("{icon}  {}{}", e.name, if e.link { "  →" } else { "" }),
                    if e.dir { String::new() } else { e.size.map(menu::format_bytes).unwrap_or_default() },
                    e.mtime.map(|t| menu::local_date(t, true)).unwrap_or_default(),
                    e.perms.clone(),
                    e.owner.clone(),
                ]);
            }
        }
        m.fm.rows = rows.clone();
        let sig: String = cells.iter().map(|c| c.join("\u{1}")).collect::<Vec<_>>().join("\u{2}");
        let fresh = sig != m.fm.shown;
        m.fm.shown = sig;
        let chosen: Vec<&FileEntry> = m.fm.entries.iter().filter(|e| m.fm.selected.contains(&e.name)).collect();
        let bytes: u64 = chosen.iter().filter(|e| !e.dir).map(|e| e.size.unwrap_or(0)).sum();
        let footer = if !chosen.is_empty() {
            format!("{} selected{}", chosen.len(), if bytes > 0 { format!(" · {}", menu::format_bytes(bytes)) } else { String::new() })
        } else if m.fm.cwd.is_some() {
            format!("{} item{}", m.fm.entries.len(), if m.fm.entries.len() == 1 { "" } else { "s" })
        } else {
            String::new()
        };
        let empty = if !exists {
            Some((if keys.is_empty() { "No containers or volumes. Run a container or create a volume first." } else { "Pick a container or a volume above." }.to_string(), false))
        } else if let (Some(e), None) = (&m.fm.error, &m.fm.cwd) {
            Some((e.clone(), true))
        } else if m.fm.cwd.is_some() && m.fm.entries.is_empty() && !m.fm.loading {
            Some(("This folder is empty. Drop files here to upload them.".into(), false))
        } else {
            None
        };
        let single = chosen.len() == 1;
        let ready = exists && !m.fm.loading && m.fm.cwd.is_some();
        let enabled = [
            ("upbtn", ready && m.fm.parent.is_some()),
            ("fb-newfile", ready),
            ("fb-mkdir", ready),
            ("fb-upload", ready),
            ("fb-edit", ready && single && !chosen[0].dir),
            ("fb-download", ready && single),
            ("fb-rename", ready && single && !m.fm.read_only),
            ("fb-chmod", ready && single && !m.fm.read_only),
            ("fb-delete", ready && !chosen.is_empty() && !m.fm.read_only),
            ("fb-all", ready && !m.fm.entries.is_empty()),
        ];
        let selected_row = if single { rows.iter().position(|r| r.as_deref() == chosen.first().map(|e| e.name.as_str())).map(|i| i as i32).unwrap_or(-1) } else { -1 };
        Some((items, sel, note, m.fm.cwd.clone().unwrap_or_default(), if fresh { Some(cells) } else { None }, footer, empty, enabled, selected_row, m.fm.root().to_string(), exists))
    })
    .flatten() else {
        return;
    };
    let (items, sel, note, cwd, cells, footer, empty, enabled, selected_row, root, exists) = state;
    let combo = w(key, "f-target");
    if items.is_empty() {
        menu::fill_combo(combo, &["No containers or volumes".to_string()], 0);
    } else {
        menu::fill_combo(combo, &items, sel);
    }
    unsafe { Rwidget_set_enabled(combo, (!items.is_empty()) as i32) };
    ui::set_text(w(key, "f-note"), &note);
    ui::visible(w(key, "f-note"), !note.is_empty());
    let path = w(key, "f-path");
    if unsafe { Rwidget_is_focused(path) } == 0 {
        ui::set_input_text(path, &cwd);
    }
    unsafe { Rwidget_set_enabled(path, exists as i32) };
    let table = w(key, "f-table");
    QUIET.with(|q| q.set(true));
    unsafe {
        if let Some(cells) = &cells {
            Rtable_clear_rows(table);
            for c in cells {
                let row = Rtable_add_row(table, std::ptr::null());
                for (i, t) in c.iter().enumerate() {
                    Rtable_set_cell(table, row, i as c_int, cstr(t).as_ptr());
                }
            }
        }
        Rtable_set_selected(table, selected_row);
        Rwidget_invalidate(table);
    }
    QUIET.with(|q| q.set(false));
    ui::set_text(w(key, "f-sel"), &footer);
    let e = w(key, "f-empty");
    match empty {
        Some((text, button)) => {
            ui::visible(e, true);
            ui::set_text(w(key, "f-empty-text"), &text);
            let b = w(key, "f-empty-btn");
            ui::visible(b, button);
            ui::set_text(b, &format!("Open {root}"));
        }
        None => ui::visible(e, false),
    }
    for (name, on) in enabled {
        let b = w(key, name);
        if b != R_INVALID_ID {
            unsafe { Rwidget_set_enabled(b, on as i32) };
        }
    }
}

fn select_row(key: &'static str, row: i32) {
    if QUIET.with(|q| q.get()) {
        return;
    }
    let mods = unsafe { Rwindow_get_modifiers(app::window()) };
    with(key, |m| {
        let name = m.fm.rows.get(row.max(0) as usize).cloned().flatten();
        let Some(name) = name.filter(|_| row >= 0) else {
            m.fm.selected.clear();
            return;
        };
        let names: Vec<String> = m.fm.entries.iter().map(|e| e.name.clone()).collect();
        if mods & R_MOD_SHIFT as u32 != 0 && m.fm.anchor.as_ref().is_some_and(|a| names.contains(a)) {
            let a = names.iter().position(|n| Some(n) == m.fm.anchor.as_ref()).unwrap_or(0);
            let b = names.iter().position(|n| *n == name).unwrap_or(0);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if mods & R_MOD_CTRL as u32 == 0 {
                m.fm.selected.clear();
            }
            for n in &names[lo..=hi] {
                m.fm.selected.insert(n.clone());
            }
        } else if mods & R_MOD_CTRL as u32 != 0 {
            if !m.fm.selected.remove(&name) {
                m.fm.selected.insert(name.clone());
            }
            m.fm.anchor = Some(name);
        } else {
            m.fm.selected = BTreeSet::from([name.clone()]);
            m.fm.anchor = Some(name);
        }
    });
    render_selection(key);
}

/// The footer and the buttons after the selection changed (the rows stay as they are).
fn render_selection(key: &'static str) {
    let Some((footer, n, dir, read_only, ready)) = with(key, |m| {
        let chosen: Vec<&FileEntry> = m.fm.entries.iter().filter(|e| m.fm.selected.contains(&e.name)).collect();
        let bytes: u64 = chosen.iter().filter(|e| !e.dir).map(|e| e.size.unwrap_or(0)).sum();
        let footer = if !chosen.is_empty() { format!("{} selected{}", chosen.len(), if bytes > 0 { format!(" · {}", menu::format_bytes(bytes)) } else { String::new() }) } else { format!("{} item{}", m.fm.entries.len(), if m.fm.entries.len() == 1 { "" } else { "s" }) };
        (footer, chosen.len(), chosen.first().is_some_and(|e| e.dir), m.fm.read_only, !m.fm.loading && m.fm.cwd.is_some())
    }) else {
        return;
    };
    ui::set_text(w(key, "f-sel"), &footer);
    for (name, on) in [("fb-edit", ready && n == 1 && !dir), ("fb-download", ready && n == 1), ("fb-rename", ready && n == 1 && !read_only), ("fb-chmod", ready && n == 1 && !read_only), ("fb-delete", ready && n > 0 && !read_only)] {
        unsafe { Rwidget_set_enabled(w(key, name), on as i32) };
    }
    unsafe { Rwidget_invalidate(w(key, "f-table")) };
}

fn activate_row(key: &'static str, row: i32) {
    let Some((name, cwd, parent)) = with(key, |m| (m.fm.rows.get(row.max(0) as usize).cloned(), m.fm.cwd.clone(), m.fm.parent.clone())) else { return };
    let Some(cwd) = cwd else { return };
    match name {
        Some(None) => {
            if let Some(p) = parent {
                load(key, &p, false);
            }
        }
        Some(Some(n)) => {
            let dir = with(key, |m| m.fm.entries.iter().find(|e| e.name == n).map(|e| e.dir)).flatten().unwrap_or(false);
            if dir {
                load(key, &join(&cwd, &n), false);
            } else {
                open_editor(key, &join(&cwd, &n));
            }
        }
        None => {}
    }
}

fn action(key: &'static str, act: &str) {
    let Some((cwd, parent, root, chosen, read_only)) = with(key, |m| {
        let chosen: Vec<FileEntry> = m.fm.entries.iter().filter(|e| m.fm.selected.contains(&e.name)).cloned().collect();
        (m.fm.cwd.clone(), m.fm.parent.clone(), m.fm.root().to_string(), chosen, m.fm.read_only)
    }) else {
        return;
    };
    let one = chosen.first().cloned();
    match act {
        "root" => return load(key, &root, false),
        "selectall" => {
            with(key, |m| m.fm.selected = m.fm.entries.iter().map(|e| e.name.clone()).collect());
            return render(key);
        }
        _ => {}
    }
    let Some(dir) = cwd else { return };
    match act {
        "up" => {
            if let Some(p) = parent {
                load(key, &p, false);
            }
        }
        "refresh" => load(key, &dir, true),
        "upload" => {
            if let Some(files) = pick_files() {
                upload(key, files);
            }
        }
        "edit" => {
            if let Some(e) = one.filter(|e| !e.dir) {
                open_editor(key, &join(&dir, &e.name));
            }
        }
        "download" => {
            if let Some(e) = one {
                download(key, &join(&dir, &e.name));
            }
        }
        "newfile" | "mkdir" => {
            let folder = act == "mkdir";
            let Some(name) = crate::views::prompt(if folder { "New folder" } else { "New file" }, &format!("In {dir}"), if folder { "new-folder" } else { "new-file.txt" }) else { return };
            let name = name.trim().to_string();
            if name.is_empty() {
                return;
            }
            if name.contains('/') || name.contains('\0') || name == "." || name == ".." {
                return toast_error("A name cannot contain \"/\".");
            }
            let p = join(&dir, &name);
            let n2 = name.clone();
            let p2 = p.clone();
            with_target(
                key,
                &format!("f:{p}"),
                move |h, cid| if folder { h.mkdir(cid, &p2) } else { h.write_file(cid, &p2, Box::new(std::io::empty()), 0, true).map(|_| ()) },
                move |_| {
                    let n3 = n2.clone();
                    load_then(key, &dir, false, move |_| {
                        with(key, |m| {
                            m.fm.selected = BTreeSet::from([n3.clone()]);
                            m.fm.anchor = Some(n3.clone());
                        });
                        render(key);
                    });
                    if !folder {
                        open_editor(key, &p);
                    }
                },
            );
        }
        "rename" => {
            let Some(e) = one else { return };
            if read_only {
                return;
            }
            let Some(name) = crate::views::prompt("Rename", "New name", &e.name) else { return };
            let name = name.trim().to_string();
            if name.is_empty() || name == e.name {
                return;
            }
            if name.contains('/') {
                return toast_error("A name cannot contain \"/\".");
            }
            let (from, to) = (join(&dir, &e.name), join(&dir, &name));
            with_target(key, &format!("f:{from}"), move |h, cid| h.rename(cid, &from, &to), move |_| {
                let n = name.clone();
                load_then(key, &dir, false, move |_| {
                    with(key, |m| m.fm.selected = BTreeSet::from([n.clone()]));
                    render(key);
                });
            });
        }
        "chmod" => {
            let Some(e) = one else { return };
            if read_only {
                return;
            }
            let mode = e.mode.map(|m| format!("{:03o}", m & 0o7777)).unwrap_or_else(|| "644".into());
            let Some(value) = crate::views::prompt("Change permissions", &format!("{} · octal, e.g. 644 for files, 755 for folders and scripts", e.name), &mode) else { return };
            let p = join(&dir, &e.name);
            with_target(key, &format!("f:{p}"), move |h, cid| h.chmod(cid, &p, &value), move |_| load(key, &dir, true));
        }
        "delete" => {
            if chosen.is_empty() || read_only {
                return;
            }
            let what = if chosen.len() == 1 { format!("{}{}", chosen[0].name, if chosen[0].dir { " and everything in it" } else { "" }) } else { format!("{} items", chosen.len()) };
            let (title, target) = with(key, |m| {
                if let Some(v) = &m.fm.volume {
                    ("Delete from volume", format!("volume {}", m.find_volume(v).map(menu::volume_label).unwrap_or_else(|| v.clone())))
                } else {
                    ("Delete from container", m.fm.cid.as_ref().and_then(|c| m.find_container(c)).map(|c| c.name.clone()).unwrap_or_else(|| "the container".into()))
                }
            })
            .unwrap_or(("Delete", String::new()));
            if !ui::confirm(app::window(), title, &format!("Delete {what} from {target}? This cannot be undone.")) {
                return;
            }
            let paths: Vec<String> = chosen.iter().map(|e| join(&dir, &e.name)).collect();
            let n = paths.len();
            with_target(key, "f:delete", move |h, cid| h.remove_files(cid, &paths), move |_| {
                toast(&format!("Deleted {n} item{}", if n > 1 { "s" } else { "" }));
                load(key, &dir, false);
            });
        }
        _ => {}
    }
}

/// Runs `f(host, container id)` for the current target in a thread.
fn with_target<T: Send + 'static>(key: &'static str, busy: &str, f: impl FnOnce(&Host, &str) -> R<T> + Send + 'static, done: impl FnOnce(T) + 'static) {
    let Some(target) = with(key, |m| m.fm.target()).flatten() else { return };
    menu::busy(key, busy, move |h: Arc<Host>| on_target(&h, &target, |cid| f(&h, cid)), done);
}

fn pick_files() -> Option<Vec<String>> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let title = cstr("Upload files");
        desc.parent = app::window();
        desc.title = title.as_ptr();
        desc.flags = R_FILE_DIALOG_MULTIPLE as u32;
        let first = text(crate::os::dialog::Rfile_dialog_open(&desc));
        if first.is_empty() {
            return None;
        }
        let n = crate::os::dialog::Rfile_dialog_get_result_count();
        let mut out = Vec::new();
        for i in 0..n {
            let p = text(crate::os::dialog::Rfile_dialog_get_result(i));
            if !p.is_empty() {
                out.push(p);
            }
        }
        if out.is_empty() {
            out.push(first);
        }
        Some(out)
    }
}

pub fn save_as(title: &str, name: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let n = cstr(name);
        let dir = crate::store::home().join("Downloads");
        let d = cstr(&if dir.nx_is_dir() { dir } else { crate::store::home() }.to_string_lossy());
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        desc.directory = d.as_ptr();
        let p = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!p.is_empty()).then_some(p)
    }
}

pub fn open_file(title: &str, patterns: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let fname = cstr("Archives");
        let fpat = cstr(patterns);
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: fpat.as_ptr() }];
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.filters = filters.as_ptr();
        desc.filter_count = 1;
        let p = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!p.is_empty()).then_some(p)
    }
}

/// Uploads files of this machine into the open folder.
fn upload(key: &'static str, mut files: Vec<String>) {
    let Some((dir, existing, target, host)) = with(key, |m| Some((m.fm.cwd.clone()?, m.fm.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>(), m.fm.target()?, m.host()?))).flatten() else { return };
    let base = |p: &str| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let clash: Vec<String> = files.iter().map(|f| base(f)).filter(|n| existing.contains(n)).collect();
    if !clash.is_empty() {
        let list = clash.iter().take(6).map(|n| format!("  • {n}")).collect::<Vec<_>>().join("\n");
        let text = format!("{} file{} already exist{} in {dir}:\n{list}\n\nOverwrite {}?", clash.len(), if clash.len() > 1 { "s" } else { "" }, if clash.len() > 1 { "" } else { "s" }, if clash.len() > 1 { "them" } else { "it" });
        if !ui::confirm(app::window(), "Already there", &text) {
            if clash.len() == files.len() || !ui::confirm(app::window(), "Already there", "Upload only the files that are not there yet?") {
                return;
            }
            files.retain(|f| !clash.contains(&base(f)));
        }
    }
    let total: u64 = files.iter().filter_map(|f| crate::os::fs::metadata(f).ok()).map(|m| m.len()).sum();
    toast(&format!("Uploading {} file{} ({})...", files.len(), if files.len() > 1 { "s" } else { "" }, menu::format_bytes(total)));
    let names: Vec<String> = files.iter().map(|f| base(f)).collect();
    std::thread::spawn(move || {
        let mut done = 0;
        let mut errors = Vec::new();
        for f in &files {
            let name = base(f);
            let r = (|| {
                let file = crate::os::fs::File::open(f).map_err(|e| super::http::ApiError::new(400, e.to_string()))?;
                let size = file.metadata().map(|m| m.len()).unwrap_or(0);
                on_target(&host, &target, |cid| host.write_file(cid, &join(&dir, &name), Box::new(file), size, false))
            })();
            match r {
                Ok(_) => done += 1,
                Err(e) => errors.push(format!("{name}: {}", e.message)),
            }
        }
        post(move || {
            for e in errors {
                toast_error(&e);
            }
            if done > 0 {
                toast(&format!("Uploaded {done} file{}", if done > 1 { "s" } else { "" }));
            }
            let same = with(key, |m| m.fm.cwd.as_deref() == Some(dir.as_str())).unwrap_or(false);
            if same {
                load_then(key, &dir, false, move |_| {
                    with(key, |m| m.fm.selected = names.into_iter().filter(|n| m.fm.entries.iter().any(|e| &e.name == n)).collect());
                    render(key);
                });
            }
        });
    });
}

/// A file is saved as itself, a folder as a .tar of it.
fn download(key: &'static str, p: &str) {
    let Some((host, target)) = with(key, |m| m.host().zip(m.fm.target())).flatten() else { return };
    let p = p.to_string();
    // the name first (a folder comes as .tar), then where to save it
    std::thread::spawn(move || {
        let r = on_target(&host, &target, |cid| host.download_name(cid, &p));
        post(move || match r {
            Err(e) => toast_error(&e.message),
            Ok((name, _dir)) => {
                let Some(dest) = save_as("Download", &name) else { return };
                toast(&format!("Downloading {name}..."));
                std::thread::spawn(move || {
                    let r = on_target(&host, &target, |cid| host.download(cid, &p, std::path::Path::new(&dest)));
                    post(move || match r {
                        Ok(n) => toast(&format!("Saved {dest} ({})", menu::format_bytes(n))),
                        Err(e) => toast_error(&e.message),
                    });
                });
            }
        });
    });
}

// ---------- the text editor ----------

struct Editor {
    key: &'static str,
    content: Rid,
    editor: Rid,
    path: String,
    original: String,
    crlf: bool,
    bom: bool,
    target: Target,
    host_id: String,
    dir: String,
    saving: bool,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

fn language_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_string()).unwrap_or_default();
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
        "md" | "markdown" => "Markdown",
        _ => "None",
    }
}

pub fn open_editor(key: &'static str, p: &str) {
    let Some((host, target, host_id, where_)) = with(key, |m| {
        let host = m.host()?;
        let target = m.fm.target()?;
        let where_ = if let Some(v) = &m.fm.volume { format!("volume {}", m.find_volume(v).map(menu::volume_label).unwrap_or_else(|| v.clone())) } else { m.fm.cid.as_ref().and_then(|c| m.find_container(c)).map(|c| c.name.clone()).unwrap_or_else(|| "the container".into()) };
        Some((host, target, m.host_id.clone(), where_))
    })
    .flatten() else {
        return;
    };
    let p = p.to_string();
    std::thread::spawn(move || {
        let r = on_target(&host, &target, |cid| host.read_file(cid, &p));
        post(move || match r {
            Err(e) => {
                let m = e.message.clone();
                if m.contains("too big") || m.contains("binary") || m.contains("not UTF-8") {
                    if ui::confirm(app::window(), "Cannot edit here", &format!("{m}\n\nDownload it?")) {
                        download(key, &p);
                    }
                } else {
                    toast_error(&m);
                }
            }
            Ok(data) => show_editor(key, data, target, host_id, where_),
        });
    });
}

fn show_editor(key: &'static str, data: engine::FileData, target: Target, host_id: String, where_: String) {
    if EDITOR.with(|e| e.borrow().is_some()) {
        toast_error("Close the open file first.");
        return;
    }
    let bom = data.content.starts_with('\u{feff}');
    let raw = if bom { data.content.trim_start_matches('\u{feff}').to_string() } else { data.content.clone() };
    let crlf = raw.contains("\r\n");
    let text = raw.replace("\r\n", "\n");
    let name = engine::basename(&data.path);
    let lang = language_of(&data.path);
    let info = format!("{} · {:o}{}{}", data.owner, data.mode, if crlf { " · CRLF" } else { " · LF" }, if bom { " · UTF-8 BOM" } else { " · UTF-8" });
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="14" Width="1000" Height="700">
  <VBox Spacing="8">
    <WrapBox Spacing="10">
      <Label Text="{name}" TextSize="16"/>
      <Label Class="mono" Text="{loc}"/>
      <Label Name="{key}.ed.state" Class="dim" Text=""/>
    </WrapBox>
    <TextEditor Name="{key}.ed.text" Language="{lang}" LineNumbers="true" TabSize="4" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Fill="1"/>
    <Label Name="{key}.ed.error" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/>
    <HBox Spacing="8">
      <Label Class="muted" Text="{info}" Slot.Fill="1" Slot.VAlign="Center"/>
      <Button Text="Close" OnClicked="{key}.ed:close"/>
      <Button Name="{key}.ed.save" Text="Save" Style="Primary" Tooltip="Ctrl+S" OnClicked="{key}.ed:save"/>
    </HBox>
  </VBox>
</Border>"#,
        name = esc(&name),
        loc = esc(&format!("{where_}:{}", data.path)),
        lang = if lang == "Markdown" { "None" } else { lang },
        info = esc(&info),
    );
    let content = super::dialogs::open_dialog(&xml, move |_| {
        EDITOR.with(|e| e.borrow_mut().take());
    });
    let editor = ui::find(content, &format!("{key}.ed.text"));
    unsafe {
        Rtext_editor_set_text(editor, cstr(&text).as_ptr());
        if lang == "Markdown" {
            Rtext_editor_set_markdown(editor, 1);
        }
        Rwidget_focus(editor);
    }
    ui::on_editor_changed(editor, sync_editor);
    on_key(editor, move |e| {
        if e.type_ == R_EVENT_KEY_DOWN && e.key == R_KEY_S && e.modifiers & R_MOD_CTRL as u32 != 0 {
            save_editor();
            return true;
        }
        false
    });
    let dir = engine::dirname(&data.path);
    EDITOR.with(|e| *e.borrow_mut() = Some(Editor { key, content, editor, path: data.path.clone(), original: text, crlf, bom, target, host_id, dir, saving: false }));
    sync_editor();
}

/// The editor on a made-up file, for a scripted check.
pub fn test_editor(key: &'static str) {
    let data = engine::FileData { path: "/etc/nginx/nginx.conf".into(), content: "user nginx;\r\nworker_processes auto;\r\n".into(), mode: 0o644, owner: "root:root".into() };
    show_editor(key, data, Target::Container("test".into()), engine::LOCAL.into(), "test".into());
}

fn editor_dirty() -> bool {
    EDITOR.with(|e| e.borrow().as_ref().is_some_and(|ed| ui::editor_text(ed.editor) != ed.original))
}

fn sync_editor() {
    let Some((key, saving)) = EDITOR.with(|e| e.borrow().as_ref().map(|ed| (ed.key, ed.saving))) else { return };
    let dirty = editor_dirty();
    let content = EDITOR.with(|e| e.borrow().as_ref().map(|ed| ed.content)).unwrap_or(R_INVALID_ID);
    ui::set_text(ui::find(content, &format!("{key}.ed.state")), if saving { "saving..." } else if dirty { "● modified" } else { "" });
    unsafe { Rwidget_set_enabled(ui::find(content, &format!("{key}.ed.save")), (!saving) as i32) };
}

pub fn editor_action(act: &str) {
    match act {
        "save" => save_editor(),
        "close" => {
            if editor_dirty() && !ui::confirm(app::window(), "Unsaved changes", "Close the file without saving the changes?") {
                return;
            }
            let content = EDITOR.with(|e| e.borrow().as_ref().map(|ed| ed.content));
            if let Some(c) = content {
                unsafe { Rdialog_close(c, 0) };
            }
        }
        _ => {}
    }
}

fn save_editor() {
    let Some((key, path, target, host_id, text, crlf, bom, content)) = EDITOR.with(|e| {
        let mut b = e.borrow_mut();
        let ed = b.as_mut()?;
        if ed.saving {
            return None;
        }
        ed.saving = true;
        Some((ed.key, ed.path.clone(), ed.target.clone(), ed.host_id.clone(), ui::editor_text(ed.editor), ed.crlf, ed.bom, ed.content))
    }) else {
        return;
    };
    let err = ui::find(content, &format!("{key}.ed.error"));
    ui::visible(err, false);
    sync_editor();
    let Some(host) = with(key, |m| m.hosts.get(&host_id).cloned()).flatten() else {
        EDITOR.with(|e| {
            if let Some(ed) = e.borrow_mut().as_mut() {
                ed.saving = false;
            }
        });
        ui::set_text(err, &format!("Not connected to {} any more.", engine::engine(key).name));
        ui::visible(err, true);
        sync_editor();
        return;
    };
    let mut out = if crlf { text.replace('\n', "\r\n") } else { text.clone() };
    if bom {
        out.insert(0, '\u{feff}');
    }
    std::thread::spawn(move || {
        let bytes = out.into_bytes();
        let size = bytes.len() as u64;
        let r = on_target(&host, &target, |cid| host.write_file(cid, &path, Box::new(std::io::Cursor::new(bytes)), size, false));
        post(move || {
            let dir = EDITOR.with(|e| {
                let mut b = e.borrow_mut();
                let ed = b.as_mut()?;
                ed.saving = false;
                if r.is_ok() {
                    ed.original = text.clone();
                }
                Some(ed.dir.clone())
            });
            match r {
                Ok(_) => {
                    toast(&format!("Saved {path}"));
                    let same = with(key, |m| m.host_id == host_id && m.fm.cwd == dir).unwrap_or(false);
                    if let (true, Some(d)) = (same, dir) {
                        load(key, &d, true);
                    }
                }
                Err(e) => {
                    let err = ui::find(content, &format!("{key}.ed.error"));
                    ui::set_text(err, &e.message);
                    ui::visible(err, true);
                }
            }
            sync_editor();
        });
    });
}
