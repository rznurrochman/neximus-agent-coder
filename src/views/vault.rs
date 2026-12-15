//! The Vault menu (native): the saved logins and other secrets of src/vault (a login, a secure note, an SSH key, a
//! payment card, a bank account). The list on the left is grouped by folder, with a search (name, URL, username,
//! tags), a kind filter and the tags; the item's page on the right shows its values hidden (•••) behind an eye that
//! hides them again after 20 s, copy buttons whose copy leaves the clipboard after 30 s, the password history, the
//! SSH servers and connections that take their login from it, and the agents allowed to read it without asking.
//! No master password: the values are encrypted with this machine's key (crate::secrets), as the other saved
//! passwords are.
//!
//! Also here, for the other menus: the "From the Vault…" row of the login of an SSH server, a SQL connection and a
//! Redis / MongoDB connection (`link_*`), and the dialog that asks the user when an agent wants a value through
//! `nx-vault` (`on_request`, set up by `init` on the desktop only).
use crate::os::posix::libc;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::vault::{self as vlt, access};
use crate::views::sql::sqlui::kit::{self, Step};
use crate::views::bulk::{self, Action, List};
use crate::views::workspace::lively::Row;
use crate::views::{motion, toast, toast_error};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A value shown with the eye is hidden again after this.
const REVEAL_SECS: f64 = 20.0;
/// A copied value leaves the clipboard after this (unless something else was copied meanwhile).
const CLIPBOARD_SECS: f64 = 30.0;
/// What a hidden value shows (the same length whatever the value, so it does not tell its length).
const MASK: &str = "••••••••••••";
/// The kind filter of the list, in the order of its dropdown ("" = all).
const KIND_FILTER: &[&str] = &["", "login", "note", "ssh", "card", "bank"];

#[derive(Default)]
struct St {
    built: bool,
    current: Option<String>,
    query: String,
    kind: usize,
    tag: String,
    closed_folders: HashSet<String>,
    /// phone width: the list and the page take the whole width one at a time
    narrow: bool,
    /// (phone) the page is shown instead of the list
    page: bool,
    /// the values shown with the eye on the page, each with the token of its hide timer
    shown: HashMap<String, u64>,
    /// what the list and the page were drawn from (a change made elsewhere draws them again)
    list_sig: String,
    page_sig: String,
    next_token: u64,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    /// the edit dialog open now: its content, its own fields (row numbers) and the next row number
    static FORM: RefCell<Option<Form>> = const { RefCell::new(None) };
    /// the requests of agents with a dialog open (not shown twice)
    static ASKING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// the "From the Vault…" rows of the login dialogs open now, by prefix
    static LINKS: RefCell<HashMap<String, LinkForm>> = RefCell::new(HashMap::new());
}

struct Form {
    content: Rid,
    rows: Vec<u32>,
    next: u32,
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn token() -> u64 {
    st(|s| {
        s.next_token += 1;
        s.next_token
    })
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "note" => "\u{f249}",
        "ssh" => "\u{f120}",
        "card" => "\u{f09d}",
        "bank" => "\u{f19c}",
        _ => "\u{f084}",
    }
}

fn valid(widget: Rid) -> bool {
    widget != R_INVALID_ID && unsafe { Rwidget_is_valid(widget) } != 0
}

/// "2026-11-25 14:03" in local time from an ISO time.
fn when(iso: &str) -> String {
    let Some(ms) = crate::views::settings::local::time::parse_iso(iso) else { return iso.to_string() };
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

fn find_item(id: &str) -> Option<Value> {
    app::with(|a| vlt::find(&a.store, id))
}

fn agent_names() -> Vec<(String, String)> {
    app::with(|a| a.agents.iter().map(|x| (x.id(), x.name())).collect())
}

// ---------- safe copy ----------

/// Copies a value; it leaves the clipboard after 30 s if the clipboard still holds it then.
pub fn copy_secret(value: &str, what: &str) {
    ui::clipboard_set(value);
    toast(&format!("{what} copied: the clipboard is cleared in {} s", CLIPBOARD_SECS as u32));
    let v = value.to_string();
    rt::later(CLIPBOARD_SECS, move || {
        if ui::clipboard_get() == v {
            ui::clipboard_set("");
        }
    });
}

/// A value of an item by the key the page uses: "v:FIELD" (a field of its kind), "f:N" (a field of its own),
/// "notes", "h:N" (an old value of its history).
fn value_by_key(id: &str, key: &str) -> Result<String, String> {
    let item = find_item(id).ok_or("This item no longer exists.")?;
    if let Some(i) = key.strip_prefix("h:") {
        let h = vlt::history(&item)?;
        let i: usize = i.parse().map_err(|_| "Bad history entry.")?;
        return h.get(i).map(|x| s(x, "value").to_string()).ok_or_else(|| "That old value is gone.".to_string());
    }
    let open = vlt::reveal(&item)?;
    if key == "notes" {
        return Ok(s(&open, "notes").to_string());
    }
    if let Some(k) = key.strip_prefix("v:") {
        return Ok(s(&open["values"], k).to_string());
    }
    if let Some(i) = key.strip_prefix("f:").and_then(|i| i.parse::<usize>().ok()) {
        return open["fields"].get(i).map(|x| s(x, "value").to_string()).ok_or_else(|| "That field is gone.".to_string());
    }
    Err("Unknown value.".into())
}

/// What a key's value is called in the messages ("Password", "PIN"...).
fn label_of(id: &str, key: &str) -> String {
    let Some(item) = find_item(id) else { return "Value".into() };
    if key == "notes" {
        return "Notes".into();
    }
    if let Some(k) = key.strip_prefix("v:") {
        return vlt::kind(s(&item, "kind")).fields.iter().find(|d| d.key == k).map(|d| d.label.to_string()).unwrap_or_else(|| k.to_string());
    }
    if let Some(i) = key.strip_prefix("f:").and_then(|i| i.parse::<usize>().ok()) {
        return item["fields"].get(i).map(|f| s(f, "name").to_string()).unwrap_or_else(|| "Field".into());
    }
    "Old value".into()
}

/// `then`, after the fingerprint when the Android app's "Before Vault values" is on (at once otherwise).
fn guarded(reason: &str, then: impl FnOnce() + 'static) {
    #[cfg(all(target_os = "android", nx_mobile))]
    {
        crate::mobile::confirm_identity(reason, move |ok| {
            if ok {
                then();
            }
        });
    }
    #[cfg(not(all(target_os = "android", nx_mobile)))]
    {
        let _ = reason;
        then();
    }
}

fn copy_key(id: &str, key: &str) {
    match value_by_key(id, key) {
        Ok(v) if v.is_empty() => toast("Nothing to copy: it is empty."),
        Ok(v) => copy_secret(&v, &label_of(id, key)),
        Err(e) => toast_error(&e),
    }
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    render();
}

/// The "+ New item" button of the top bar.
pub fn action() {
    edit_dialog(None);
}

fn build(host: Rid) {
    kit::init();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("vault.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.built = true);
    rt::on("vault.new", || edit_dialog(None));
    rt::on("vault.generator", || {
        generator_dialog(false);
    });
    rt::on("vault.import", import_dialog);
    rt::on("vault.export", export_dialog);
    rt::on("vault.requests", requests_dialog);
    rt::on("vault.back", || {
        st(|s| s.page = false);
        apply_layout();
    });
    // (an item by its id, or by its name: scripts and screenshots)
    rt::on_arg("vault.select", |id, _| {
        let found = find_item(id).or_else(|| app::with(|a| vlt::by_name(&a.store, id).ok()));
        if let Some(item) = found {
            select(s(&item, "id"));
        }
    });
    rt::on_arg("vault.folder", |f, _| {
        st(|s| {
            if !s.closed_folders.remove(f) {
                s.closed_folders.insert(f.to_string());
            }
        });
        render_list();
    });
    rt::on_arg("vault.tag", |t, _| {
        st(|s| s.tag = if s.tag == t { String::new() } else { t.to_string() });
        render_list();
    });
    rt::on("vault.edit", || {
        if let Some(id) = st(|s| s.current.clone()) {
            edit_dialog(Some(id));
        }
    });
    rt::on("vault.delete", || {
        if let Some(id) = st(|s| s.current.clone()) {
            delete_item(&id);
        }
    });
    rt::on("vault.duplicate", || {
        if let Some(id) = st(|s| s.current.clone()) {
            duplicate(&id);
        }
    });
    rt::on("vault.copy-ref", || {
        if let Some(item) = st(|s| s.current.clone()).and_then(|id| find_item(&id)) {
            ui::clipboard_set(&format!("{{{{vault:{}}}}}", s(&item, "name")));
            toast("Reference copied: it stands for the password in the API client, Publish, Tools and the .env vault");
        }
    });
    rt::on_arg("vault.eye", |key, _| {
        let key = key.to_string();
        guarded("Show a Vault value", move || toggle_reveal(&key));
    });
    rt::on_arg("vault.copy", |key, _| {
        if let Some(id) = st(|s| s.current.clone()) {
            let key = key.to_string();
            guarded("Copy a Vault value", move || copy_key(&id, &key));
        }
    });
    // the copy buttons of the list's cards: "ID|KEY"
    rt::on_arg("vault.copy-of", |arg, _| {
        if let Some((id, key)) = arg.split_once('|') {
            let (id, key) = (id.to_string(), key.to_string());
            guarded("Copy a Vault value", move || copy_key(&id, &key));
        }
    });
    rt::on_arg("vault.open-url", |key, _| {
        let Some(id) = st(|s| s.current.clone()) else { return };
        match value_by_key(&id, key) {
            Ok(u) if !u.is_empty() => {
                let u = if u.contains("://") { u } else { format!("https://{u}") };
                if let Err(e) = crate::desktop::open_external(&u) {
                    toast_error(&e);
                }
            }
            Ok(_) => {}
            Err(e) => toast_error(&e),
        }
    });
    rt::on_arg("vault.restore-history", |i, _| {
        let Some(id) = st(|s| s.current.clone()) else { return };
        let Ok(i) = i.parse::<usize>() else { return };
        match app::with(|a| vlt::restore_history(&a.store, &id, i)) {
            Ok(_) => {
                motion::toast_ok("Old value restored: the one it replaced is in the history now");
                render();
            }
            Err(e) => toast_error(&e),
        }
    });
    rt::on_arg("vault.unlink", |arg, _| {
        let Some((coll, rec)) = arg.split_once('|') else { return };
        match app::with(|a| vlt::link(&a.store, coll, rec, None)) {
            Ok(_) => {
                toast("Unlinked: it keeps the username and password it has, and no longer follows the item");
                render_page();
            }
            Err(e) => toast_error(&e),
        }
    });
    rt::on_arg("vault.edit-linked", |arg, _| {
        if let Some((coll, id)) = arg.split_once('|') {
            edit_linked(coll, id);
            render_page();
        }
    });
    rt::on_arg("vault.agent-remove", |agent, _| {
        let Some(id) = st(|s| s.current.clone()) else { return };
        let Some(item) = find_item(&id) else { return };
        let list: Vec<String> = item["agentsAllowed"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).filter(|a| *a != agent).map(String::from).collect();
        match app::with(|a| vlt::set_agents_allowed(&a.store, &id, &list)) {
            Ok(()) => {
                toast("That agent asks again from now on");
                render_page();
            }
            Err(e) => toast_error(&e),
        }
    });
    init_form_actions();
    register_bulk();
    bulk::keys(BULK, w("vault.sidebox"));
    // changes made elsewhere (the web version, an agent allowed always, the Sync, a connection linked in its menu)
    // show without a click; the page is drawn again only when its item changed (that hides what was shown)
    rt::every(2.0, || {
        if app::with(|a| a.view == "vault") {
            if st(|s| s.list_sig.clone()) != list_sig() {
                render_list();
            }
            if st(|s| s.page_sig.clone()) != page_sig() {
                // (render: an item deleted elsewhere leaves the page)
                render();
            }
        }
        true
    });
    ui::on_text_changed(w("vault.q"), |t| {
        st(|s| s.query = t.trim().to_lowercase());
        render_list();
    });
    // Enter in the search opens the first item found
    ui::on_text_committed(w("vault.q"), |_| {
        if let Some(first) = filtered().first() {
            select(s(first, "id"));
        }
    });
    kit::on_combo(w("vault.kind"), |i| {
        st(|s| s.kind = (i.max(0) as usize).min(KIND_FILTER.len() - 1));
        render_list();
    });
    crate::views::responsive::on_width(|width| {
        let narrow = width < crate::views::responsive::PHONE;
        st(|s| s.narrow = narrow);
        let side = if width < 1100.0 { 0.42 } else { 0.32 };
        ui::set_attr(w("vault.side"), "Slot.Fill", &side.to_string());
        ui::set_attr(w("vault.main"), "Slot.Fill", &(1.0 - side).to_string());
        apply_layout();
        if st(|s| s.built) {
            render_page();
        }
    });
}

/// The list beside the page, or (phone) one of them.
fn apply_layout() {
    let (narrow, page) = st(|s| (s.narrow, s.page));
    ui::visible(w("vault.side"), !narrow || !page);
    ui::visible(w("vault.main"), !narrow || page);
    ui::visible(w("vault.empty-list"), narrow);
}

fn select(id: &str) {
    st(|s| {
        if s.current.as_deref() != Some(id) {
            s.shown.clear();
        }
        s.current = Some(id.to_string());
        s.page = true;
    });
    apply_layout();
    render();
}

fn render() {
    if !st(|s| s.built) {
        return;
    }
    // the item shown may have gone (deleted from the web version, synced away)
    let cur = st(|s| s.current.clone());
    if let Some(id) = cur {
        if find_item(&id).is_none() {
            st(|s| {
                s.current = None;
                s.page = false;
            });
            apply_layout();
        }
    }
    render_list();
    render_page();
}

fn list_sig() -> String {
    app::with(|a| a.store.items(vlt::COLLECTION)).iter().map(|i| format!("{}|{}|{}|{};", s(i, "id"), s(i, "updatedAt"), s(i, "name"), i["tags"])).collect()
}

fn page_sig() -> String {
    let Some(id) = st(|s| s.current.clone()) else { return String::new() };
    let Some(i) = find_item(&id) else { return "gone".into() };
    let linked = app::with(|a| vlt::linked_json(&a.store, &id));
    format!("{}|{}|{}|{}|{:?}", s(&i, "updatedAt"), i["agentsAllowed"], i["history"].as_array().map(|h| h.len()).unwrap_or(0), i["fields"].as_array().map(|h| h.len()).unwrap_or(0), linked)
}

/// The items the search, the kind and the tag let through (summaries, by folder then name).
fn filtered() -> Vec<Value> {
    let (q, kind, tag) = st(|s| (s.query.clone(), KIND_FILTER[s.kind.min(KIND_FILTER.len() - 1)], s.tag.clone()));
    let mut all = app::with(|a| vlt::list(&a.store));
    // the folders by name, the items without one last
    all.sort_by_key(|i| (s(i, "folder").is_empty(), s(i, "folder").to_lowercase(), s(i, "name").to_lowercase()));
    all.into_iter()
        .filter(|i| kind.is_empty() || s(i, "kind") == kind)
        .filter(|i| tag.is_empty() || i["tags"].as_array().into_iter().flatten().any(|t| t.as_str() == Some(&tag)))
        .filter(|i| {
            if q.is_empty() {
                return true;
            }
            let tags: Vec<&str> = i["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).collect();
            [s(i, "name"), s(i, "url"), s(i, "username"), s(i, "folder"), &tags.join(" ")].iter().any(|t| t.to_lowercase().contains(&q))
        })
        .collect()
}

fn render_list() {
    if !st(|s| s.built) {
        return;
    }
    st(|s| s.list_sig = list_sig());
    let all = app::with(|a| vlt::list(&a.store));
    ui::set_text(w("vault.count"), &if all.is_empty() { String::new() } else { all.len().to_string() });
    // the tags in use, the most used first
    let mut counts: Vec<(String, usize)> = Vec::new();
    for i in &all {
        for t in i["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
            match counts.iter_mut().find(|c| c.0 == t) {
                Some(c) => c.1 += 1,
                None => counts.push((t.to_string(), 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let tag = st(|s| {
        if !s.tag.is_empty() && !counts.iter().any(|c| c.0 == s.tag) {
            s.tag.clear();
        }
        s.tag.clone()
    });
    let chips = w("vault.tags");
    ui::clear(chips);
    for (t, n) in counts.iter().take(30) {
        ui::add_xml(chips, &format!(r##"<Button Text="#{} {n}" Style="{}" Tooltip="Show the items with this tag" OnClicked="vault.tag:{}"/>"##, esc(t), if *t == tag { "Primary" } else { "Flat" }, esc(t)));
    }
    ui::visible(chips, !counts.is_empty());

    let shown = filtered();
    let (cur, closed) = st(|s| (s.current.clone(), s.closed_folders.clone()));
    // the bulk selection: every item, and the ones shown (a closed folder hides its items, as the filter does)
    let with_folders = shown.iter().any(|i| !s(i, "folder").is_empty());
    let visible: Vec<String> = shown.iter().filter(|i| !(with_folders && closed.contains(s(i, "folder")))).map(|i| s(i, "id").to_string()).collect();
    bulk::update(BULK, all.iter().map(|i| (s(i, "id").to_string(), s(i, "name").to_string())).collect(), visible);
    bulk::draw_bar(BULK, w("vault.bulk"));
    // while items are selected the cards show the selection, else the item open
    let picking = !bulk::selected(BULK).is_empty();
    let list = w("vault.list");
    ui::clear(list);
    if shown.is_empty() {
        let text = if all.is_empty() { "**No items yet.**  \nClick **+ New** to save a login, or import the passwords a browser exported." } else { "Nothing matches." };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Markdown="true" Wrap="true" TextAlign="Center" Text="{}" Slot.Padding="10,18"/>"#, esc(text)));
        return;
    }
    // a header per folder (only when some item has one), its items under it unless it is closed
    let mut last: Option<String> = None;
    for i in &shown {
        let folder = s(i, "folder").to_string();
        if with_folders && last.as_ref() != Some(&folder) {
            let n = shown.iter().filter(|x| s(x, "folder") == folder).count();
            let open = !closed.contains(&folder);
            ui::add_xml(
                list,
                &format!(
                    r#"<Button Text="{} {}  {}   {n}" Style="Flat" TextAlign="Left" Tooltip="{}" OnClicked="vault.folder:{}"/>"#,
                    if open { "▾" } else { "▸" },
                    if folder.is_empty() { "\u{f114}" } else { "\u{f07b}" },
                    esc(if folder.is_empty() { "No folder" } else { &folder }),
                    if open { "Close the folder" } else { "Open the folder" },
                    esc(&folder)
                ),
            );
            last = Some(folder.clone());
        }
        if with_folders && closed.contains(&folder) {
            continue;
        }
        let id = s(i, "id").to_string();
        let marked = if picking { bulk::is_selected(BULK, &id) } else { cur.as_deref() == Some(id.as_str()) };
        let card = ui::add_xml(list, &card_xml(i, marked));
        let (i1, i2, i3) = (id.clone(), id.clone(), id.clone());
        Row::new(card, "nx-vault", &id, s(i, "name"))
            .press(bulk::card_click(BULK, &id))
            .click(move || {
                let id = i1.clone();
                rt::later(0.0, move || select(&id));
            })
            .double(move |_, _| {
                let id = i2.clone();
                rt::later(0.0, move || edit_dialog(Some(id)));
                true
            })
            .menu(move |x, y| item_menu(&i3, x, y))
            .build();
    }
}

fn card_xml(i: &Value, selected: bool) -> String {
    let id = esc(s(i, "id"));
    let mut sub = s(i, "subtitle").to_string();
    if sub.is_empty() {
        sub = s(i, "url").split("://").last().unwrap_or("").split('/').next().unwrap_or("").to_string();
    }
    let tags: String = i["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).take(4).map(|t| format!(r##"<Label Class="mono" Text="#{}"/>"##, esc(t))).collect();
    let mut buttons = String::new();
    if !s(i, "username").is_empty() {
        buttons.push_str(&format!(r#"<Button Text="&#xf007;" Style="Flat" Tooltip="Copy the username" OnClicked="vault.copy-of:{id}|v:username" Slot.VAlign="Center"/>"#));
    }
    if i["hasPassword"].as_bool() == Some(true) {
        buttons.push_str(&format!(r#"<Button Text="&#xf084;" Style="Flat" Tooltip="Copy the password (the clipboard is cleared after 30 s)" OnClicked="vault.copy-of:{id}|v:password" Slot.VAlign="Center"/>"#));
    }
    format!(
        r#"<Border Class="card{sel}" Padding="9,7" HitTestable="true" Cursor="Hand"><HBox Spacing="8">
  <VBox Slot.VAlign="Center">{check}</VBox>
  <Label Text="{icon}" Class="dim" TextSize="15" Slot.VAlign="Center"/>
  <VBox Spacing="2" Slot.Fill="1">
    <Label Text="{name}" Clip="true"/>
    {sub}
    {tags}
  </VBox>
  {buttons}
</HBox></Border>"#,
        sel = if selected { " selected" } else { "" },
        check = bulk::check_xml(BULK, s(i, "id")),
        icon = kind_icon(s(i, "kind")),
        name = esc(s(i, "name")),
        sub = if sub.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}" Clip="true"/>"#, esc(&sub)) },
        tags = if tags.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="5">{tags}</WrapBox>"#) },
    )
}

fn item_menu(id: &str, x: f32, y: f32) {
    let Some(item) = find_item(id) else { return };
    let sum = vlt::summary(&item);
    let mut items = Vec::new();
    let i = id.to_string();
    items.push(kit::item("Open", move || select(&i)));
    let i = id.to_string();
    items.push(kit::item("Edit…", move || edit_dialog(Some(i.clone()))));
    items.push(kit::sep());
    if !s(&sum, "username").is_empty() {
        let i = id.to_string();
        items.push(kit::item("Copy the username", move || copy_key(&i, "v:username")));
    }
    if sum["hasPassword"].as_bool() == Some(true) {
        let i = id.to_string();
        items.push(kit::item("Copy the password", move || copy_key(&i, "v:password")));
    }
    let name = s(&item, "name").to_string();
    items.push(kit::item("Copy the reference {{vault:…}}", move || {
        ui::clipboard_set(&format!("{{{{vault:{name}}}}}"));
        toast("Reference copied");
    }));
    items.push(kit::sep());
    let i = id.to_string();
    items.push(kit::item("Duplicate", move || duplicate(&i)));
    let i = id.to_string();
    items.push(kit::item("Delete", move || delete_item(&i)));
    kit::menu_at(x, y, items);
}

// ---------- the item's page ----------

/// A row of a value: its label, the value (hidden for a secret), the eye, copy (and open for a URL).
fn value_row(label: &str, key: &str, value: Option<&str>, secret: bool, url: bool) -> String {
    let n = key.replace(':', "_");
    let shown = if secret { MASK.to_string() } else { value.unwrap_or("").to_string() };
    let eye = if secret { format!(r#"<Button Name="vault.eye.{n}" Text="&#xf06e;" Style="Flat" Tooltip="Show (hidden again after {} s)" OnClicked="vault.eye:{key}" Slot.VAlign="Center"/>"#, REVEAL_SECS as u32) } else { String::new() };
    let open = if url { format!(r#"<Button Text="&#xf08e;" Style="Flat" Tooltip="Open in the browser" OnClicked="vault.open-url:{key}" Slot.VAlign="Center"/>"#) } else { String::new() };
    format!(
        r#"<VBox Spacing="2">
  <Label Class="dim" Text="{label}"/>
  <HBox Spacing="4">
    <Label Name="vault.val.{n}" Text="{shown}" Class="{class}" Wrap="true" Selectable="{sel}" Slot.Fill="1" Slot.VAlign="Center"/>
    {eye}{open}<Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy (the clipboard is cleared after {clip} s)" OnClicked="vault.copy:{key}" Slot.VAlign="Center"/>
  </HBox>
</VBox>"#,
        label = esc(label),
        shown = esc(&shown),
        class = if secret { "mono" } else { "" },
        sel = !secret,
        clip = CLIPBOARD_SECS as u32,
    )
}

fn section(icon: &str, title: &str, body: &str) -> String {
    format!(
        r#"<Border Class="card" Padding="12,10"><VBox Spacing="10"><Label Text="{icon}  {}" Class="dim" TextSize="14"/>{body}</VBox></Border>"#,
        esc(title)
    )
}

fn render_page() {
    if !st(|s| s.built) {
        return;
    }
    let sig = page_sig();
    st(|s| s.page_sig = sig);
    let detail = w("vault.detail");
    let cur = st(|s| s.current.clone());
    let item = cur.as_deref().and_then(find_item);
    let Some(item) = item else {
        ui::visible(w("vault.page"), false);
        ui::visible(w("vault.empty"), true);
        let none = app::with(|a| a.store.items(vlt::COLLECTION).is_empty());
        ui::set_text(w("vault.empty-text"), if none { "No items yet. Save a login, a secure note, an SSH key, a card or a bank account, or import the passwords a browser exported." } else { "Pick an item of the list." });
        ui::clear(detail);
        return;
    };
    // a new page: what was shown is hidden again
    st(|s| s.shown.clear());
    ui::visible(w("vault.empty"), false);
    ui::visible(w("vault.page"), true);
    ui::clear(detail);
    let id = s(&item, "id").to_string();
    let sum = vlt::summary(&item);
    let k = vlt::kind(s(&item, "kind"));
    let narrow = st(|s| s.narrow);

    // header: back (phone), icon, name, kind; folder and tags; the actions
    let mut meta = String::new();
    if !s(&item, "folder").is_empty() {
        meta.push_str(&format!(r#"<Border Class="chip" Padding="8,2"><Label Class="dim" Text="&#xf07b;  {}"/></Border>"#, esc(s(&item, "folder"))));
    }
    for t in item["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
        meta.push_str(&format!(r##"<Border Class="chip" Padding="8,2"><Label Class="mono" Text="#{}"/></Border>"##, esc(t)));
    }
    ui::add_xml(
        detail,
        &format!(
            r#"<VBox Spacing="8">
  <WrapBox Spacing="8">
    {back}<Label Text="{icon}" TextSize="20" Class="title" Slot.VAlign="Center"/>
    <Label Text="{name}" TextSize="18" Wrap="true" Slot.VAlign="Center"/>
    <Border Class="chip" Padding="8,2" Slot.VAlign="Center"><Label Class="dim" Text="{kind}"/></Border>
  </WrapBox>
  {meta}
  <WrapBox Spacing="6">
    <Button Text="&#xf040;  Edit" Style="Primary" OnClicked="vault.edit"/>
    <Button Text="&#xf0c1;  Copy reference" Style="Flat" Tooltip="{{{{vault:{name}}}}} stands for its password in the API client, Publish, Tools and the .env vault ({{{{vault:{name}.username}}}} for another field)" OnClicked="vault.copy-ref"/>
    <Button Text="&#xf0c5;  Duplicate" Style="Flat" OnClicked="vault.duplicate"/>
    <Button Text="&#xf1f8;  Delete" Style="Flat" Class="danger" Tooltip="Delete it (Undo for a few seconds)" OnClicked="vault.delete"/>
  </WrapBox>
</VBox>"#,
            back = if narrow { r#"<Button Text="&#xf053;" Style="Flat" Tooltip="Back to the list" OnClicked="vault.back" Slot.VAlign="Center"/>"# } else { "" },
            icon = kind_icon(k.key),
            name = esc(s(&item, "name")),
            kind = esc(k.label),
            meta = if meta.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="6">{meta}</WrapBox>"#) },
        ),
    );

    // the values: those of its kind that are set, then its own fields
    let mut rows = String::new();
    for d in k.fields {
        let raw = s(&item["values"], d.key);
        if raw.is_empty() {
            continue;
        }
        rows.push_str(&value_row(d.label, &format!("v:{}", d.key), Some(raw), d.secret, d.key == "url"));
    }
    for (i, f) in item["fields"].as_array().into_iter().flatten().enumerate() {
        let secret = f["secret"].as_bool().unwrap_or(false);
        rows.push_str(&value_row(s(f, "name"), &format!("f:{i}"), Some(s(f, "value")), secret, false));
    }
    if sum["hasNotes"].as_bool() == Some(true) {
        rows.push_str(&value_row("Notes", "notes", None, true, false));
    }
    if rows.is_empty() {
        rows = r#"<Label Class="muted" Wrap="true" Text="Nothing saved in it yet: Edit to fill it in."/>"#.to_string();
    }
    let name = s(&item, "name");
    rows.push_str(&format!(
        r#"<Label Class="muted" Wrap="true" Text="Hidden values show with the eye for {} s. Elsewhere (API client, Publish, Tools, .env vault) {} stands for the password, {} for another field."/>"#,
        REVEAL_SECS as u32,
        esc(&format!("{{{{vault:{name}}}}}")),
        esc(&format!("{{{{vault:{name}.username}}}}"))
    ));
    ui::add_xml(detail, &section("\u{f023}", k.label, &rows));

    // password history
    let history = item["history"].as_array().cloned().unwrap_or_default();
    let mut hist = String::new();
    if history.is_empty() {
        hist.push_str(r#"<Label Class="muted" Wrap="true" Text="No older values yet. When a password (or another hidden value) changes, the old one is kept here: 30 at most."/>"#);
    }
    for (i, h) in history.iter().enumerate() {
        let n = format!("h_{i}");
        hist.push_str(&format!(
            r#"<VBox Spacing="2">
  <Label Class="dim" Wrap="true" Text="{} · until {}"/>
  <HBox Spacing="4">
    <Label Name="vault.val.{n}" Text="{MASK}" Class="mono" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/>
    <Button Name="vault.eye.{n}" Text="&#xf06e;" Style="Flat" Tooltip="Show (hidden again after {} s)" OnClicked="vault.eye:h:{i}" Slot.VAlign="Center"/>
    <Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy" OnClicked="vault.copy:h:{i}" Slot.VAlign="Center"/>
    <Button Text="&#xf0e2;  Restore" Style="Flat" Tooltip="Make it the value again (the one it replaces goes to the history)" OnClicked="vault.restore-history:{i}" Slot.VAlign="Center"/>
  </HBox>
</VBox>"#,
            esc(if s(h, "label").is_empty() { s(h, "field") } else { s(h, "label") }),
            esc(&when(s(h, "until"))),
            REVEAL_SECS as u32,
        ));
    }
    ui::add_xml(detail, &section("\u{f1da}", &format!("Password history ({})", history.len()), &hist));

    // the logins of other menus that follow it (kinds with a username or a password)
    if k.fields.iter().any(|d| d.key == "password" || d.key == "username") {
        let linked = app::with(|a| vlt::linked_json(&a.store, &id));
        let mut body = String::new();
        if linked.is_empty() {
            body.push_str(r#"<Label Class="muted" Wrap="true" Text="No SSH server, SQL or Redis / MongoDB connection takes its login from this item. In their edit dialog, From the Vault… links one: its username and password then follow this item."/>"#);
        }
        for l in &linked {
            body.push_str(&format!(
                r#"<WrapBox Spacing="6"><Label Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/><Button Text="&#xf040;  Edit…" Style="Flat" Tooltip="Its edit dialog (in its own menu)" OnClicked="vault.edit-linked:{coll}|{id}"/><Button Text="Unlink" Style="Flat" Tooltip="It keeps the username and password it has now" OnClicked="vault.unlink:{coll}|{id}"/></WrapBox>"#,
                esc(s(l, "name")),
                esc(s(l, "label")),
                coll = esc(s(l, "collection")),
                id = esc(s(l, "id"))
            ));
        }
        ui::add_xml(detail, &section("\u{f0c1}", &format!("Used by ({})", linked.len()), &body));
    }

    // agents allowed always
    let names = agent_names();
    let allowed: Vec<String> = item["agentsAllowed"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
    let mut body = String::new();
    if allowed.is_empty() {
        body.push_str(r#"<Label Class="muted" Wrap="true" Text="None: an agent that runs nx-vault get NAME in its terminal is asked about first (allow once, always, or refuse)."/>"#);
    }
    for a in &allowed {
        let name = names.iter().find(|n| &n.0 == a).map(|n| n.1.clone()).unwrap_or_else(|| "A deleted agent".into());
        body.push_str(&format!(
            r#"<WrapBox Spacing="6"><Label Text="&#xf06a9;  {}" Slot.VAlign="Center"/><Button Text="Remove" Style="Flat" Class="danger" Tooltip="It is asked about again" OnClicked="vault.agent-remove:{}"/></WrapBox>"#,
            esc(&name),
            esc(a)
        ));
    }
    body.push_str(r#"<WrapBox Spacing="6"><Button Text="Agent requests…" Style="Flat" Tooltip="What the agents asked for, and the answers" OnClicked="vault.requests"/></WrapBox>"#);
    ui::add_xml(detail, &section("\u{f06a9}", "Agents allowed always", &body));

    ui::add_xml(detail, &format!(r#"<Label Class="muted" Wrap="true" Text="Created {} · changed {}"/>"#, esc(&when(s(&item, "createdAt"))), esc(&when(s(&item, "updatedAt")))));
}

/// The edit dialog of a record that takes (or could take) its login from an item, in its own menu's dialog.
fn edit_linked(coll: &str, id: &str) {
    let Some(rec) = app::with(|a| a.store.items(coll)).into_iter().find(|r| r["id"].as_str() == Some(id)) else {
        return toast_error("That connection no longer exists.");
    };
    match coll {
        "servers" => crate::views::ssh::server_dialog(Some(rec)),
        "databases" => crate::views::sql::connection_dialog(Some(crate::views::sql::sqlcore::records::ConnRec::from_json(&rec))),
        _ => crate::views::nosql::connection_dialog(Some(crate::views::nosql::nscore::records::NoConn::from_json(&rec))),
    }
}

fn toggle_reveal(key: &str) {
    let Some(id) = st(|s| s.current.clone()) else { return };
    let n = key.replace(':', "_");
    let label = w(&format!("vault.val.{n}"));
    let eye = w(&format!("vault.eye.{n}"));
    if st(|s| s.shown.remove(key).is_some()) {
        hide_value(label, eye);
        return;
    }
    match value_by_key(&id, key) {
        Ok(v) => {
            ui::set_text(label, if v.is_empty() { "(empty)" } else { &v });
            ui::set_attr(label, "Selectable", "true");
            ui::set_text(eye, "\u{f070}");
            ui::set_attr(eye, "Tooltip", "Hide");
            let t = token();
            st(|s| s.shown.insert(key.to_string(), t));
            let k = key.to_string();
            rt::later(REVEAL_SECS, move || {
                if st(|s| s.shown.get(&k) == Some(&t)) {
                    st(|s| s.shown.remove(&k));
                    hide_value(label, eye);
                }
            });
        }
        Err(e) => toast_error(&e),
    }
}

fn hide_value(label: Rid, eye: Rid) {
    if valid(label) {
        ui::set_text(label, MASK);
        ui::set_attr(label, "Selectable", "false");
    }
    if valid(eye) {
        ui::set_text(eye, "\u{f06e}");
        ui::set_attr(eye, "Tooltip", &format!("Show (hidden again after {} s)", REVEAL_SECS as u32));
    }
}

// ---------- delete, duplicate ----------

fn delete_item(id: &str) {
    let linked = app::with(|a| vlt::linked_json(&a.store, id)).len();
    match app::with(|a| vlt::delete(&a.store, id)) {
        Ok(item) => {
            let was_current = st(|s| s.current.as_deref() == Some(id));
            if was_current {
                st(|s| {
                    s.current = None;
                    s.page = false;
                });
                apply_layout();
            }
            render();
            let name = s(&item, "name").to_string();
            let text = if linked > 0 { format!("\"{name}\" deleted ({linked} connection(s) keep their login, unlinked)") } else { format!("\"{name}\" deleted") };
            motion::toast_undo(&text, move || {
                match app::with(|a| vlt::restore(&a.store, &item)) {
                    Ok(()) => {
                        if was_current {
                            st(|s| s.current = Some(s_owned(&item, "id")));
                        }
                        render();
                        motion::toast_ok("Restored");
                    }
                    Err(e) => toast_error(&e),
                }
            });
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- bulk delete (src/views/bulk.rs) ----------

/// The bulk key of the list.
const BULK: &str = "vault.items";

/// The typed confirmation of a bulk delete of secrets (on top of the dialog's list).
fn typed_word(n: usize) -> String {
    format!("delete {n} secret{}", if n == 1 { "" } else { "s" })
}

/// What a delete of the item changes elsewhere: the connections that take their login from it, the agents allowed.
fn delete_warning(id: &str) -> Option<String> {
    let item = find_item(id)?;
    let linked = app::with(|a| vlt::linked_json(&a.store, id)).len();
    let agents = item["agentsAllowed"].as_array().map(|a| a.len()).unwrap_or(0);
    let mut w = Vec::new();
    if linked > 0 {
        w.push(format!("{linked} connection{} take{} the login from it: kept, unlinked", if linked == 1 { "" } else { "s" }, if linked == 1 { "s" } else { "" }));
    }
    if agents > 0 {
        w.push(format!("{agents} agent{} may read it without asking", if agents == 1 { "" } else { "s" }));
    }
    (!w.is_empty()).then(|| w.join("; "))
}

/// Bulk Delete of the list: confirmed by typing "delete N secrets"; no Undo (the item's own Delete keeps its Undo).
fn register_bulk() {
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deleted secrets cannot be brought back. Connections that take their login from one keep the username and password they have now.")
        .typed(typed_word)
        .applies(|id, _| if find_item(id).is_some() { Ok(()) } else { Err("gone".into()) })
        .warn(|id, _| delete_warning(id))
        .detail(|id, _| find_item(id).map(|i| vlt::summary(&i)).map(|sm| s(&sm, "kindLabel").to_string()))
        .each(|id, _| {
            let id = id.to_string();
            bulk::on_ui(move || app::with(|a| vlt::delete(&a.store, &id)).map(|_| String::new()))?
        });
    bulk::register(BULK, List::new("secret", "secrets").action(delete).redraw(render_list).done(|_| render()));
}

fn s_owned(v: &Value, k: &str) -> String {
    s(v, k).to_string()
}

fn duplicate(id: &str) {
    let Some(item) = find_item(id) else { return };
    let mut form = match vlt::reveal(&item) {
        Ok(f) => f,
        Err(e) => return toast_error(&e),
    };
    let taken: HashSet<String> = app::with(|a| a.store.items(vlt::COLLECTION)).iter().map(|x| s(x, "name").to_lowercase()).collect();
    let base = format!("{} (copy)", s(&item, "name"));
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base} {n}");
        n += 1;
    }
    form["id"] = json!("");
    form["name"] = json!(name);
    match app::with(|a| vlt::save(&a.store, &form)) {
        Ok(saved) => {
            motion::toast_ok(&format!("Duplicated as \"{name}\""));
            select(s(&saved, "id"));
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- the edit form ----------

fn dialog_width(desired: f32) -> u32 {
    crate::remote::dialogs::width(desired) as u32
}

/// A field of a kind in the form: `name` its widget, `value` its text.
fn form_field_xml(name: &str, d: &vlt::FieldDef, value: &str, kind: &str) -> String {
    let label = esc(d.label);
    if d.secret && d.multiline {
        // a TextEditor cannot mask its text: it stays folded until shown
        let file = if kind == "ssh" && d.key == "privateKey" { format!(r#"<Button Text="&#xf07c;  From a file…" Style="Flat" Tooltip="Read a private key file (~/.ssh/id_…)" OnClicked="vault.f-file:{name}"/>"#) } else { String::new() };
        return format!(
            r#"<VBox Spacing="3">
  <WrapBox Spacing="6"><Label Class="dim" Text="{label}" Slot.VAlign="Center"/><Button Name="{name}.eye" Text="&#xf06e;  Show" Style="Flat" Tooltip="Show (hidden again after {secs} s)" OnClicked="vault.f-eye:{name}"/>{file}</WrapBox>
  <Label Name="{name}.mask" Class="muted" Text="{mask}"/>
  <TextEditor Name="{name}" Height="120" Wrap="true" LineNumbers="false" Completion="false" AutoPairs="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Visibility="Collapsed"/>
</VBox>"#,
            secs = REVEAL_SECS as u32,
            mask = if value.is_empty() { "(empty: Show to paste one)" } else { MASK },
        );
    }
    if d.multiline {
        return format!(r#"<VBox Spacing="3"><Label Class="dim" Text="{label}"/><TextEditor Name="{name}" Height="80" Wrap="true" LineNumbers="false" Completion="false" AutoPairs="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/></VBox>"#);
    }
    if d.secret {
        let gen = if matches!(d.key, "password" | "passphrase") { format!(r#"<Button Text="&#xf074;" Style="Flat" Tooltip="Generate one" OnClicked="vault.f-gen:{name}"/>"#) } else { String::new() };
        return format!(
            r#"<VBox Spacing="3"><Label Class="dim" Text="{label}"/><HBox Spacing="4"><TextInput Name="{name}" Password="true" Text="{}" Slot.Fill="1"/><Button Name="{name}.eye" Text="&#xf06e;" Style="Flat" Tooltip="Show (hidden again after {} s)" OnClicked="vault.f-eye:{name}"/>{gen}</HBox></VBox>"#,
            esc(value),
            REVEAL_SECS as u32
        );
    }
    let hint = match d.key {
        "url" => "https://example.com/login",
        "expiry" => "MM/YY",
        "host" => "server.example.com",
        _ => "",
    };
    format!(r#"<VBox Spacing="3"><Label Class="dim" Text="{label}"/><TextInput Name="{name}" Text="{}" Placeholder="{hint}"/></VBox>"#, esc(value))
}

/// A field of one's own in the form (row `n`).
fn custom_row_xml(n: u32, name: &str, value: &str, secret: bool) -> String {
    format!(
        r#"<VBox Name="vf.c{n}" Spacing="4">
  <HBox Spacing="6"><TextInput Name="vf.c{n}.name" Text="{}" Placeholder="Field name, e.g. API key" Slot.Fill="1"/><Checkbox Name="vf.c{n}.secret" Text="Hidden" Checked="{secret}" Tooltip="Hidden: encrypted, shown as dots until shown" Slot.VAlign="Center"/><Button Text="&#xf00d;" Style="Flat" Class="danger" Tooltip="Remove this field" OnClicked="vault.f-del:{n}"/></HBox>
  <HBox Spacing="4"><TextInput Name="vf.c{n}.value" Text="{}" Password="{secret}" Placeholder="Value" Slot.Fill="1"/><Button Name="vf.c{n}.value.eye" Text="&#xf06e;" Style="Flat" Tooltip="Show (hidden again after {} s)" OnClicked="vault.f-eye:vf.c{n}.value" Visibility="{}"/></HBox>
</VBox>"#,
        esc(name),
        esc(value),
        REVEAL_SECS as u32,
        if secret { "Visible" } else { "Collapsed" }
    )
}

fn form_content() -> Option<Rid> {
    FORM.with(|f| f.borrow().as_ref().map(|f| f.content)).filter(|c| valid(*c))
}

fn add_custom_row(c: Rid, name: &str, value: &str, secret: bool) {
    let n = FORM.with(|f| {
        let mut f = f.borrow_mut();
        let form = f.as_mut()?;
        form.next += 1;
        form.rows.push(form.next);
        Some(form.next)
    });
    let Some(n) = n else { return };
    let row = ui::add_xml(find(c, "vf.custom"), &custom_row_xml(n, name, value, secret));
    // "Hidden" switches the masking of its value
    ui::on_check(find(row, &format!("vf.c{n}.secret")), move |on| {
        let Some(c) = form_content() else { return };
        let input = find(c, &format!("vf.c{n}.value"));
        unsafe { Rtext_input_set_password(input, on as i32) };
        ui::visible(find(c, &format!("vf.c{n}.value.eye")), on);
    });
}

/// Shows a hidden field of the form (TextInput: unmasked; a folded TextEditor: unfolded), then hides it again.
fn form_reveal(c: Rid, name: &str, show: bool) {
    let input = find(c, name);
    if !valid(input) {
        return;
    }
    let eye = find(c, &format!("{name}.eye"));
    let mask = find(c, &format!("{name}.mask"));
    if mask != R_INVALID_ID {
        ui::visible(input, show);
        ui::visible(mask, !show);
        ui::set_text(eye, if show { "\u{f070}  Hide" } else { "\u{f06e}  Show" });
    } else {
        unsafe { Rtext_input_set_password(input, (!show) as i32) };
        ui::set_text(eye, if show { "\u{f070}" } else { "\u{f06e}" });
    }
    if show {
        let t = token();
        REVEAL_TAGS.with(|m| m.borrow_mut().insert(input, t));
        let name = name.to_string();
        rt::later(REVEAL_SECS, move || {
            // (unless the dialog closed, or it was hidden and shown again meanwhile)
            if form_content() == Some(c) && valid(input) && REVEAL_TAGS.with(|m| m.borrow().get(&input) == Some(&t)) {
                form_reveal(c, &name, false);
            }
        });
    } else {
        REVEAL_TAGS.with(|m| m.borrow_mut().remove(&input));
    }
}

thread_local! {
    /// the fields of the form shown now, with the token of their hide timer
    static REVEAL_TAGS: RefCell<HashMap<Rid, u64>> = RefCell::new(HashMap::new());
}

fn is_revealed(c: Rid, name: &str) -> bool {
    let input = find(c, name);
    REVEAL_TAGS.with(|m| m.borrow().contains_key(&input))
}

/// The actions of the edit form's buttons (bound once; they act on the form open now).
fn init_form_actions() {
    rt::on_arg("vault.f-eye", |name, _| {
        let Some(c) = form_content() else { return };
        let show = !is_revealed(c, name);
        form_reveal(c, name, show);
    });
    rt::on_arg("vault.f-gen", |name, _| {
        let Some(c) = form_content() else { return };
        if let Some(p) = generator_dialog(true) {
            if valid(find(c, name)) {
                ui::set_input_text(find(c, name), &p);
                form_reveal(c, name, true);
            }
        }
    });
    rt::on_arg("vault.f-file", |name, _| {
        let Some(c) = form_content() else { return };
        let Some(path) = kit::open_file("Private key file") else { return };
        match crate::os::fs::read_to_string(&path) {
            Ok(text) if text.len() < 64 * 1024 => {
                ui::set_editor_text(find(c, name), text.trim_end());
                ui::set_text(find(c, &format!("{name}.mask")), MASK);
                // its public key beside it, when the form has an empty field for it
                let public = find(c, &name.replace("privateKey", "publicKey"));
                if valid(public) && ui::editor_text(public).trim().is_empty() {
                    if let Ok(p) = crate::os::fs::read_to_string(format!("{path}.pub")) {
                        ui::set_editor_text(public, p.trim_end());
                    }
                }
                toast("Key read: Save to keep it in the Vault (encrypted)");
            }
            Ok(_) => toast_error("That file is too big to be a private key."),
            Err(e) => toast_error(&format!("{path}: {e}")),
        }
    });
    rt::on("vault.f-add", || {
        if let Some(c) = form_content() {
            add_custom_row(c, "", "", false);
        }
    });
    rt::on_arg("vault.f-del", |n, _| {
        let Some(c) = form_content() else { return };
        let Ok(n) = n.parse::<u32>() else { return };
        let row = find(c, &format!("vf.c{n}"));
        if valid(row) {
            unsafe { Rwidget_destroy(row) };
        }
        FORM.with(|f| {
            if let Some(f) = f.borrow_mut().as_mut() {
                f.rows.retain(|r| *r != n);
            }
        });
    });
    rt::on("vault.f-folder", || {
        let Some(c) = form_content() else { return };
        let (folders, _) = app::with(|a| vlt::folders_and_tags(&a.store));
        let mut items = vec![kit::item("(no folder)", move || kit::set_text_of(c, "vf.folder", ""))];
        for f in folders {
            let f2 = f.clone();
            items.push(kit::item(&f, move || kit::set_text_of(c, "vf.folder", &f2)));
        }
        let (x, y) = kit::mouse();
        kit::menu_at(x, y, items);
    });
    rt::on("vault.f-tags", || {
        let Some(c) = form_content() else { return };
        let (_, tags) = app::with(|a| vlt::folders_and_tags(&a.store));
        if tags.is_empty() {
            return toast("No tags yet: type them, separated by commas");
        }
        let mut items = Vec::new();
        for t in tags {
            items.push(kit::item(&format!("#{t}"), move || {
                let now = kit::text_of(c, "vf.tags");
                let mut list: Vec<String> = split_tags(&now);
                if !list.contains(&t) {
                    list.push(t.clone());
                }
                kit::set_text_of(c, "vf.tags", &list.join(", "));
            }));
        }
        let (x, y) = kit::mouse();
        kit::menu_at(x, y, items);
    });
}

fn split_tags(text: &str) -> Vec<String> {
    text.split([',', ' ']).map(|t| t.trim().trim_start_matches('#').to_string()).filter(|t| !t.is_empty()).collect()
}

/// The form of an item: new (None) or one to edit.
fn edit_dialog(id: Option<String>) {
    let open = match &id {
        Some(id) => match find_item(id).map(|i| vlt::reveal(&i)) {
            Some(Ok(v)) => Some(v),
            Some(Err(e)) => return toast_error(&e),
            None => return toast_error("This item no longer exists."),
        },
        None => None,
    };
    let o = open.clone().unwrap_or_else(|| json!({}));
    let kind_now = if s(&o, "kind").is_empty() { "login".to_string() } else { s(&o, "kind").to_string() };
    let kind_index = vlt::KINDS.iter().position(|k| k.key == kind_now).unwrap_or(0);
    // the folder of a new item: the one the list shows, when it shows one
    let folder = if open.is_some() { s(&o, "folder").to_string() } else { String::new() };
    let mut groups = String::new();
    let mut editors: Vec<(String, String)> = Vec::new();
    for k in vlt::KINDS {
        let mut fields = String::new();
        for d in k.fields {
            let value = if k.key == kind_now { s(&o["values"], d.key).to_string() } else { String::new() };
            let name = format!("vf.{}.{}", k.key, d.key);
            fields.push_str(&form_field_xml(&name, d, &value, k.key));
            if d.multiline {
                editors.push((name, value));
            }
        }
        if fields.is_empty() {
            fields = r#"<Label Class="muted" Wrap="true" Text="A secure note keeps its text in Notes, below: encrypted, hidden on its page until shown."/>"#.to_string();
        }
        groups.push_str(&format!(r#"<VBox Name="vf.k.{}" Spacing="8" Visibility="{}">{fields}</VBox>"#, k.key, if k.key == kind_now { "Visible" } else { "Collapsed" }));
    }
    let kinds: Vec<&str> = vlt::KINDS.iter().map(|k| k.label).collect();
    let tags: Vec<String> = o["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect();
    let body = format!(
        r#"<WrapBox Spacing="10">
  <VBox Spacing="3" Width="200"><Label Class="dim" Text="Kind"/>{kind}</VBox>
  <VBox Spacing="3" MinWidth="240"><Label Class="dim" Text="Name"/><TextInput Name="vf.name" Text="{name}" Placeholder="e.g. GitHub, Bank BCA, deploy key" MaxLength="120"/></VBox>
</WrapBox>
<WrapBox Spacing="10">
  <VBox Spacing="3" MinWidth="240"><Label Class="dim" Text="Folder (optional)"/><HBox Spacing="4"><TextInput Name="vf.folder" Text="{folder}" Placeholder="e.g. Work" MaxLength="80" Slot.Fill="1"/><Button Text="▾" Tooltip="Pick a folder in use" OnClicked="vault.f-folder"/></HBox></VBox>
  <VBox Spacing="3" MinWidth="240"><Label Class="dim" Text="Tags (comma separated)"/><HBox Spacing="4"><TextInput Name="vf.tags" Text="{tags}" Placeholder="e.g. prod, client-a" Slot.Fill="1"/><Button Text="▾" Tooltip="Add a tag in use" OnClicked="vault.f-tags"/></HBox></VBox>
</WrapBox>
<Separator/>
{groups}
<VBox Spacing="3"><Label Class="dim" Text="Notes (encrypted)"/><TextEditor Name="vf.notes" Height="90" Wrap="true" LineNumbers="false" Completion="false" AutoPairs="false" Placeholder="Recovery codes, hints, anything"/></VBox>
<Separator/>
<WrapBox Spacing="8"><Label Text="Fields of your own" Class="dim" Slot.VAlign="Center"/><Button Text="+ Add a field" Style="Flat" OnClicked="vault.f-add"/></WrapBox>
<VBox Name="vf.custom" Spacing="10"/>
<Label Class="muted" Wrap="true" Text="Hidden values are encrypted with this machine's key. A changed password keeps the old one in the item's history."/>"#,
        kind = kit::combo_xml("vf.kind", &kinds, kind_index, if open.is_some() { r#"Enabled="false""# } else { "" }),
        name = esc(s(&o, "name")),
        folder = esc(&folder),
        tags = esc(&tags.join(", ")),
    );
    let notes = s(&o, "notes").to_string();
    let customs: Vec<(String, String, bool)> = o["fields"].as_array().into_iter().flatten().map(|f| (s(f, "name").to_string(), s(f, "value").to_string(), f["secret"].as_bool().unwrap_or(false))).collect();
    let setup = move |c: Rid| {
        FORM.with(|f| *f.borrow_mut() = Some(Form { content: c, rows: Vec::new(), next: 0 }));
        for (name, value) in &editors {
            ui::set_editor_text(find(c, name), value);
        }
        ui::set_editor_text(find(c, "vf.notes"), &notes);
        for (n, v, secret) in &customs {
            add_custom_row(c, n, v, *secret);
        }
        kit::on_combo(find(c, "vf.kind"), move |i| {
            for (j, k) in vlt::KINDS.iter().enumerate() {
                ui::visible(find(c, &format!("vf.k.{}", k.key)), j as i32 == i);
            }
        });
        unsafe { Rwidget_focus(find(c, "vf.name")) };
    };
    let saved: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let out = saved.clone();
    let editing = id.clone();
    let r = kit::dialog(
        if id.is_some() { "Edit item" } else { "New item" },
        dialog_width(640.0),
        &body,
        &[("save", if id.is_some() { "Save" } else { "Add to the Vault" }, "primary")],
        "Cancel",
        setup,
        move |_, c| {
            let k = &vlt::KINDS[kit::combo(c, "vf.kind").clamp(0, vlt::KINDS.len() as i32 - 1) as usize];
            let mut values = serde_json::Map::new();
            for d in k.fields {
                let name = format!("vf.{}.{}", k.key, d.key);
                let v = if d.multiline { ui::editor_text(find(c, &name)) } else { kit::text_of(c, &name) };
                values.insert(d.key.into(), json!(v));
            }
            let rows = FORM.with(|f| f.borrow().as_ref().map(|f| f.rows.clone()).unwrap_or_default());
            let fields: Vec<Value> = rows
                .iter()
                .map(|n| json!({ "name": kit::text_of(c, &format!("vf.c{n}.name")), "value": kit::text_of(c, &format!("vf.c{n}.value")), "secret": kit::checked(c, &format!("vf.c{n}.secret")) }))
                .collect();
            let input = json!({
                "id": editing.clone().unwrap_or_default(),
                "kind": k.key,
                "name": kit::text_of(c, "vf.name"),
                "folder": kit::text_of(c, "vf.folder"),
                "tags": split_tags(&kit::text_of(c, "vf.tags")),
                "values": values,
                "notes": ui::editor_text(find(c, "vf.notes")),
                "fields": fields,
            });
            match app::with(|a| vlt::save(&a.store, &input)) {
                Ok(item) => {
                    *out.borrow_mut() = Some(s(&item, "id").to_string());
                    Step::Close(1)
                }
                Err(e) => Step::Stay(Some(e)),
            }
        },
    );
    FORM.with(|f| *f.borrow_mut() = None);
    if r == 1 {
        if let Some(new_id) = saved.borrow().clone() {
            motion::toast_ok(if id.is_some() { "Saved" } else { "Added to the Vault" });
            select(&new_id);
        }
    }
}

// ---------- the password generator ----------

fn gen_options() -> Value {
    app::with(|a| a.store.setting("vaultGenerator")).filter(|v| v.is_object()).unwrap_or_else(|| json!({ "length": 20, "upper": true, "lower": true, "digits": true, "symbols": true, "noLookalikes": false, "words": 0, "separator": "-" }))
}

type SpinFn = Box<dyn Fn(f64)>;
unsafe extern "C" fn spin_cb(_s: Rid, v: f64, d: *mut std::ffi::c_void) {
    (*(d as *const SpinFn))(v)
}
fn on_spin(spin: Rid, f: impl Fn(f64) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as SpinFn)) as *mut std::ffi::c_void;
    unsafe { Rspin_box_set_changed_callback(spin, Some(spin_cb), data) };
}

/// The generator: options, a preview made again at each change, and Use (for a field of the form) or Copy.
/// The password used, if any.
pub fn generator_dialog(for_field: bool) -> Option<String> {
    kit::init();
    let o = gen_options();
    let b = |k: &str, d: bool| o[k].as_bool().unwrap_or(d);
    let words = o["words"].as_u64().unwrap_or(0);
    let body = format!(
        r#"<HBox Spacing="4"><TextInput Name="vg.out" ReadOnly="true" Font="fonts/JetBrainsMono-Regular.ttf" Slot.Fill="1"/><Button Text="&#xf021;" Style="Flat" Tooltip="Another one" OnClicked="vault.g-again"/><Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy (the clipboard is cleared after {clip} s)" OnClicked="vault.g-copy"/></HBox>
<Label Name="vg.strength" Class="muted" Text=""/>
<VBox Spacing="3" Width="260"><Label Class="dim" Text="Made of"/>{mode}</VBox>
<VBox Name="vg.chars" Spacing="8">
  <HBox Spacing="8"><Label Text="Length" Slot.VAlign="Center"/><SpinBox Name="vg.len" Min="4" Max="128" Value="{len}" Decimals="0" Width="120"/></HBox>
  <WrapBox Spacing="12">
    <Checkbox Name="vg.upper" Text="A-Z" Checked="{upper}"/>
    <Checkbox Name="vg.lower" Text="a-z" Checked="{lower}"/>
    <Checkbox Name="vg.digits" Text="0-9" Checked="{digits}"/>
    <Checkbox Name="vg.symbols" Text="!@#$%…" Checked="{symbols}"/>
  </WrapBox>
  <Checkbox Name="vg.nolook" Text="No look-alikes (0 O o 1 l I |)" Checked="{nolook}"/>
</VBox>
<VBox Name="vg.words" Spacing="8">
  <WrapBox Spacing="10">
    <HBox Spacing="8"><Label Text="Words" Slot.VAlign="Center"/><SpinBox Name="vg.count" Min="3" Max="12" Value="{count}" Decimals="0" Width="110"/></HBox>
    <HBox Spacing="8"><Label Text="Separator" Slot.VAlign="Center"/><TextInput Name="vg.sep" Text="{sep}" MaxLength="3" Width="70"/></HBox>
  </WrapBox>
  <WrapBox Spacing="12"><Checkbox Name="vg.wupper" Text="A capital letter" Checked="{upper}"/><Checkbox Name="vg.wdigits" Text="A digit" Checked="{digits}"/></WrapBox>
</VBox>"#,
        clip = CLIPBOARD_SECS as u32,
        mode = kit::combo_xml("vg.mode", &["Characters", "Words (a passphrase)"], if words > 0 { 1 } else { 0 }, ""),
        len = o["length"].as_u64().unwrap_or(20).clamp(4, 128),
        upper = b("upper", true),
        lower = b("lower", true),
        digits = b("digits", true),
        symbols = b("symbols", true),
        nolook = b("noLookalikes", false),
        count = if words > 0 { words } else { 4 },
        sep = esc(o["separator"].as_str().unwrap_or("-")),
    );
    thread_local! {
        static GEN: std::cell::Cell<Rid> = const { std::cell::Cell::new(R_INVALID_ID) };
    }
    fn make(c: Rid) {
        let words = kit::combo(c, "vg.mode") == 1;
        ui::visible(find(c, "vg.chars"), !words);
        ui::visible(find(c, "vg.words"), words);
        let spin = |n: &str| unsafe { Rspin_box_get_value(find(c, n)) }.round() as u64;
        let o = if words {
            json!({ "words": spin("vg.count"), "separator": kit::text_of(c, "vg.sep"), "upper": kit::checked(c, "vg.wupper"), "digits": kit::checked(c, "vg.wdigits"), "lower": true, "symbols": false, "length": spin("vg.len") })
        } else {
            json!({ "words": 0, "length": spin("vg.len"), "upper": kit::checked(c, "vg.upper"), "lower": kit::checked(c, "vg.lower"), "digits": kit::checked(c, "vg.digits"), "symbols": kit::checked(c, "vg.symbols"), "noLookalikes": kit::checked(c, "vg.nolook"), "separator": kit::text_of(c, "vg.sep") })
        };
        let opts = vlt::GenOptions::from_json(&o);
        let p = vlt::generate(&opts);
        kit::set_text_of(c, "vg.out", &p);
        let bits = vlt::strength_bits(&opts);
        let word = match bits as u32 {
            0..=49 => "weak",
            50..=79 => "fair",
            80..=119 => "strong",
            _ => "very strong",
        };
        ui::set_text(find(c, "vg.strength"), &format!("≈ {} bits of randomness: {word}", bits.round() as u32));
        // the options are kept for the next time
        let mut keep = gen_options();
        if let (Some(k), Some(n)) = (keep.as_object_mut(), o.as_object()) {
            for (key, v) in n {
                k.insert(key.clone(), v.clone());
            }
        }
        app::with(|a| a.store.set_setting("vaultGenerator", &keep));
    }
    rt::on("vault.g-again", || {
        let c = GEN.with(|g| g.get());
        if valid(c) {
            make(c);
        }
    });
    rt::on("vault.g-copy", || {
        let c = GEN.with(|g| g.get());
        if valid(c) {
            copy_secret(&kit::text_of(c, "vg.out"), "Password");
        }
    });
    let setup = |c: Rid| {
        GEN.with(|g| g.set(c));
        make(c);
        kit::on_combo(find(c, "vg.mode"), move |_| make(c));
        for n in ["vg.upper", "vg.lower", "vg.digits", "vg.symbols", "vg.nolook", "vg.wupper", "vg.wdigits"] {
            ui::on_check(find(c, n), move |_| make(c));
        }
        on_spin(find(c, "vg.len"), move |_| make(c));
        on_spin(find(c, "vg.count"), move |_| make(c));
        ui::on_text_changed(find(c, "vg.sep"), move |_| make(c));
    };
    let result: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let out = result.clone();
    let buttons: &[(&str, &str, &str)] = if for_field { &[("use", "Use it", "primary")] } else { &[("copy", "Copy", "primary")] };
    kit::dialog("Password generator", dialog_width(520.0), &body, buttons, if for_field { "Cancel" } else { "Close" }, setup, move |b, c| {
        let p = kit::text_of(c, "vg.out");
        if b == "copy" {
            copy_secret(&p, "Password");
            return Step::Stay(None);
        }
        *out.borrow_mut() = Some(p);
        Step::Close(1)
    });
    GEN.with(|g| g.set(R_INVALID_ID));
    let r = result.borrow().clone();
    r
}

// ---------- CSV import / export ----------

fn import_dialog() {
    let body = r#"<Label Wrap="true" Text="Logins from a browser's password export: Chrome or Edge (Settings › Passwords › Export passwords), Firefox (about:logins › ⋯ › Export logins). The columns name, url, username, password and note are read."/>
<VBox Spacing="3"><Label Class="dim" Text="CSV file"/><HBox Spacing="4"><TextInput Name="vi.file" Placeholder="~/Downloads/Chrome Passwords.csv" Slot.Fill="1"/><Button Text="&#xf07c;  Browse…" OnClicked="vault.i-browse"/></HBox></VBox>
<VBox Spacing="3"><Label Class="dim" Text="Put them in the folder"/><TextInput Name="vi.folder" Text="Imported" Placeholder="(no folder)"/></VBox>
<Label Class="bad" Wrap="true" Text="The CSV file holds the passwords in plain text: delete it once they are imported."/>"#;
    let setup = |c: Rid| {
        rt::on("vault.i-browse", move || {
            if let Some(p) = kit::open_file("A browser's password CSV") {
                kit::set_text_of(c, "vi.file", &p);
            }
        });
    };
    let count: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
    let n2 = count.clone();
    let r = kit::dialog("Import logins (CSV)", dialog_width(560.0), body, &[("import", "Import", "primary")], "Cancel", setup, move |_, c| {
        let path = kit::text_of(c, "vi.file").trim().to_string();
        if path.is_empty() {
            return Step::Stay(Some("Choose the CSV file.".into()));
        }
        let path = if let Some(rest) = path.strip_prefix("~/") { format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()) } else { path };
        let text = match crate::os::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return Step::Stay(Some(format!("{path}: {e}"))),
        };
        match app::with(|a| vlt::import_csv(&a.store, &text, kit::text_of(c, "vi.folder").trim())) {
            Ok(n) => {
                *n2.borrow_mut() = n;
                Step::Close(1)
            }
            Err(e) => Step::Stay(Some(e)),
        }
    });
    if r == 1 {
        let n = *count.borrow();
        motion::toast_ok(&format!("{n} login{} imported. Delete the CSV file now: it is plain text", if n == 1 { "" } else { "s" }));
        render();
    }
}

fn export_dialog() {
    let n = app::with(|a| a.store.items(vlt::COLLECTION).len());
    if n == 0 {
        return toast("The Vault is empty: nothing to export");
    }
    let body = r#"<Label Class="bad" Wrap="true" Text="The export is a plain-text file: every password in it can be read by anyone (or any program) that can read the file. Keep it out of synced and shared folders, and delete it once it is imported elsewhere."/>
<Label Class="dim" Wrap="true" Text="It has the browsers' columns (name, url, username, password, note): the logins, and the URL, username and password of the other items. Secure notes, cards and fields of your own are not in it."/>
<Checkbox Name="ve.ok" Text="I understand: the passwords are written unencrypted"/>"#;
    let file: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let f2 = file.clone();
    let r = kit::dialog("Export the Vault (CSV)", dialog_width(540.0), body, &[("export", "Export (plain text)…", "danger")], "Cancel", |_| {}, move |_, c| {
        if !kit::checked(c, "ve.ok") {
            return Step::Stay(Some("Tick \"I understand\" first.".into()));
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let Some(path) = kit::save_file("Export the Vault", "neximus-vault.csv", &home) else { return Step::Stay(None) };
        let csv = match app::with(|a| vlt::export_csv(&a.store)) {
            Ok(t) => t,
            Err(e) => return Step::Stay(Some(e)),
        };
        // readable by this user only
        use std::io::Write;
        use crate::os::posix::fs::OpenOptionsExt;
        let written = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(csv.as_bytes()));
        match written {
            Ok(()) => {
                *f2.borrow_mut() = path;
                Step::Close(1)
            }
            Err(e) => Step::Stay(Some(format!("{path}: {e}"))),
        }
    });
    if r == 1 {
        toast(&format!("Exported to {} (plain text: delete it when done)", file.borrow()));
    }
}

// ---------- the agents' requests ----------

fn requests_dialog() {
    let log = app::with(|a| access::access_log(&a.store));
    let mut body = String::new();
    if log.is_empty() {
        body.push_str(r#"<Label Class="muted" Wrap="true" Text="No requests yet. In an agent's terminal, nx-vault list shows the items (no values) and nx-vault get NAME [--field FIELD] asks for one: you are asked to allow it, unless the item allows that agent always."/>"#);
    }
    for l in log.iter().take(200) {
        let result = s(l, "result");
        body.push_str(&format!(
            r#"<Border Class="card" Padding="8,6"><VBox Spacing="2"><WrapBox Spacing="5"><Label Text="{}"/><Label Class="dim" Text="asked for"/><Label Class="mono" Text="{}"/><Label Class="dim" Text="of"/><Label Text="{}"/></WrapBox><WrapBox Spacing="8"><Label Class="{}" Text="{}"/><Label Class="muted" Text="{}"/></WrapBox></VBox></Border>"#,
            esc(s(l, "agent")),
            esc(s(l, "field")),
            esc(s(l, "item")),
            if result.starts_with("refused") { "bad" } else { "good" },
            esc(result),
            esc(&when(s(l, "at")))
        ));
    }
    let buttons: &[(&str, &str, &str)] = if log.is_empty() { &[] } else { &[("clear", "Clear the log", "danger")] };
    let r = kit::dialog("Requests from agents", dialog_width(560.0), &body, buttons, "Close", |_| {}, |_, _| Step::Close(1));
    if r == 1 {
        app::with(|a| access::clear_log(&a.store));
        toast("The log of the agents' requests is cleared");
    }
}

/// Set as the notifier of src/vault/access.rs (desktop only): called on the socket's thread when an agent's
/// request waits for the user.
pub fn on_request() {
    rt::post(show_requests);
}

fn show_requests() {
    for p in access::pending() {
        let id = s(&p, "id").to_string();
        if !ASKING.with(|a| a.borrow_mut().insert(id.clone())) {
            continue;
        }
        crate::tray::notify("Neximus Vault", &format!("{} asks for {} of {}", s(&p, "agent"), s(&p, "field"), s(&p, "item")));
        request_dialog(&p);
        ASKING.with(|a| a.borrow_mut().remove(&id));
    }
}

/// "Agent X asks for FIELD of ITEM": Allow once / Always allow this agent / Refuse. It closes by itself when the
/// request is gone (answered elsewhere, e.g. in the web version, or refused after 120 s).
fn request_dialog(p: &Value) {
    kit::init();
    let id = s(p, "id").to_string();
    let body = format!(
        r#"<HBox Spacing="12"><Label Text="&#xf023;" TextSize="28" Class="title" Slot.VAlign="Center"/><Label Wrap="true" Markdown="true" Slot.Fill="1" Slot.VAlign="Center" Text="**{}** asks for **{}** of **{}**."/></HBox>
<Label Class="dim" Wrap="true" Text="The value goes to that agent's nx-vault command only (its terminal), not to any log. Always: this agent gets this item's values from now on without asking (remove it on the item's page)."/>
<Label Name="vr.left" Class="muted" Text=""/>"#,
        md(s(p, "agent")),
        md(s(p, "field")),
        md(s(p, "item")),
    );
    let started = std::time::Instant::now();
    let closed = Rc::new(std::cell::Cell::new(false));
    let cl = closed.clone();
    let wait_id = id.clone();
    let setup = move |c: Rid| {
        rt::every(0.5, move || {
            if cl.get() || !valid(c) {
                return false;
            }
            if !access::pending().iter().any(|x| x["id"].as_str() == Some(&wait_id)) {
                unsafe { Rdialog_close(c, 9) };
                return false;
            }
            let left = 120u64.saturating_sub(started.elapsed().as_secs());
            ui::set_text(find(c, "vr.left"), &format!("Refused by itself in {left} s without an answer."));
            true
        });
    };
    let r = kit::dialog("An agent asks the Vault", dialog_width(500.0), &body, &[("once", "Allow once", "primary"), ("always", "Always allow this agent", "")], "Refuse", setup, |b, _| Step::Close(if b == "always" { 2 } else { 1 }));
    closed.set(true);
    let d = match r {
        1 => access::Decision::Once,
        2 => access::Decision::Always,
        9 => return,
        _ => access::Decision::Deny,
    };
    if let Err(e) = access::decide(&id, d) {
        toast_error(&e);
    } else if d == access::Decision::Always && st(|s| s.built) {
        // the request's thread adds the agent to the item: the page shows it once that is written
        rt::later(0.6, render_page);
    }
}

/// Text inside Markdown bold: its own asterisks and underscores do not end it.
fn md(t: &str) -> String {
    esc(&t.replace('\\', "\\\\").replace('*', "\\*").replace('_', "\\_"))
}

/// The desktop app's start: the actions of the "From the Vault…" rows, and (not with --serve, where the web pages
/// ask instead) the dialog for the agents' requests.
pub fn init(desktop: bool) {
    rt::on_arg("vault.link-pick", |prefix, _| link_pick(prefix));
    rt::on_arg("vault.link-unlink", |prefix, _| link_set(prefix, None));
    if desktop {
        access::set_notifier(on_request);
    }
}

// ---------- "From the Vault…" in the login of an SSH server, a SQL or Redis / MongoDB connection ----------

struct LinkForm {
    content: Rid,
    user: String,
    password: String,
    chosen: Option<String>,
}

/// The row under the username and password of a login dialog. `prefix` names its widgets (`{prefix}.vault…`).
pub fn link_row_xml(prefix: &str) -> String {
    format!(
        r#"<WrapBox Name="{prefix}.vault" Spacing="6">
  <Label Name="{prefix}.vault-state" Class="good" Wrap="true" Text="" Visibility="Collapsed" Slot.VAlign="Center"/>
  <Button Name="{prefix}.vault-pick" Text="&#xf023;  From the Vault…" Style="Flat" Tooltip="Take the username and password from a Vault item: they follow it when it changes" OnClicked="vault.link-pick:{prefix}"/>
  <Button Name="{prefix}.vault-unlink" Text="Unlink" Style="Flat" Tooltip="Type the login here instead (the one from the Vault stays until you change it)" OnClicked="vault.link-unlink:{prefix}" Visibility="Collapsed"/>
</WrapBox>"#
    )
}

/// Wires the row once the dialog is built: `user` and `password` are the names of its inputs, `current` the
/// record's vaultRef ("" when typed).
pub fn link_wire(content: Rid, prefix: &str, user: &str, password: &str, current: &str) {
    let chosen = Some(current.to_string()).filter(|c| !c.is_empty() && find_item(c).is_some());
    LINKS.with(|l| l.borrow_mut().insert(prefix.to_string(), LinkForm { content, user: user.into(), password: password.into(), chosen: None }));
    link_set(prefix, chosen);
}

fn link_set(prefix: &str, chosen: Option<String>) {
    let Some((c, user, password)) = LINKS.with(|l| {
        let mut l = l.borrow_mut();
        let f = l.get_mut(prefix)?;
        f.chosen = chosen.clone();
        Some((f.content, f.user.clone(), f.password.clone()))
    }) else {
        return;
    };
    if !valid(c) {
        return;
    }
    let item = chosen.as_deref().and_then(find_item);
    let state = find(c, &format!("{prefix}.vault-state"));
    let u = find(c, &user);
    let p = find(c, &password);
    match &item {
        Some(it) => {
            let username = vlt::value_of(it, "username").unwrap_or_default();
            ui::set_text(state, &format!("\u{f023}  Login from the Vault: {}", s(it, "name")));
            ui::set_input_text(u, &username);
            ui::set_input_text(p, "");
            ui::set_attr(p, "Placeholder", "From the Vault");
        }
        None => {
            ui::set_attr(p, "Placeholder", "");
        }
    }
    let linked = item.is_some();
    ui::visible(state, linked);
    ui::visible(find(c, &format!("{prefix}.vault-unlink")), linked);
    ui::set_text(find(c, &format!("{prefix}.vault-pick")), if linked { "\u{f023}  Another item…" } else { "\u{f023}  From the Vault…" });
    unsafe {
        Rwidget_set_enabled(u, (!linked) as i32);
        Rwidget_set_enabled(p, (!linked) as i32);
    }
}

fn link_pick(prefix: &str) {
    kit::init();
    let choices = app::with(|a| vlt::login_choices(&a.store));
    if choices.is_empty() {
        ui::alert(app::window(), "From the Vault", "No Vault item has a username or a password yet. Add a login in the Vault menu first.");
        return;
    }
    let label = |c: &Value| {
        let user = s(c, "username");
        format!("{}{}  · {}", s(c, "name"), if user.is_empty() { String::new() } else { format!(" ({user})") }, vlt::kind(s(c, "kind")).label)
    };
    let all: Vec<(String, String)> = choices.iter().map(|c| (s(c, "id").to_string(), label(c))).collect();
    let current = LINKS.with(|l| l.borrow().get(prefix).and_then(|f| f.chosen.clone()));
    let start = current.as_ref().and_then(|c| all.iter().position(|a| &a.0 == c)).unwrap_or(0);
    let labels: Vec<&str> = all.iter().map(|a| a.1.as_str()).collect();
    let body = format!(
        r#"<TextInput Name="vp.q" Placeholder="&#xf002;  Filter the items…"/>
{}
<Label Class="muted" Wrap="true" Text="Its username and password are copied into this connection now, and again each time the item changes. Unlink to type them here again."/>"#,
        kit::combo_xml("vp.list", &labels, start, "")
    );
    // the items the filter lets through (indexes into `all`)
    let shown: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new((0..all.len()).collect()));
    let all = Rc::new(all);
    let (sh, al) = (shown.clone(), all.clone());
    let setup = move |c: Rid| {
        let (sh, al) = (sh.clone(), al.clone());
        ui::on_text_changed(find(c, "vp.q"), move |q| {
            let q = q.trim().to_lowercase();
            let keep: Vec<usize> = (0..al.len()).filter(|i| al[*i].1.to_lowercase().contains(&q)).collect();
            kit::fill_combo(find(c, "vp.list"), &keep.iter().map(|i| al[*i].1.clone()).collect::<Vec<_>>(), 0);
            *sh.borrow_mut() = keep;
        });
        unsafe { Rwidget_focus(find(c, "vp.q")) };
    };
    let picked: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let out = picked.clone();
    kit::dialog("Login from the Vault", dialog_width(480.0), &body, &[("use", "Use this item", "primary")], "Cancel", setup, move |_, c| {
        let i = kit::combo(c, "vp.list");
        let idx = if i >= 0 { shown.borrow().get(i as usize).copied() } else { None };
        let Some(idx) = idx else {
            return Step::Stay(Some("No item matches the filter.".into()));
        };
        *out.borrow_mut() = Some(all[idx].0.clone());
        Step::Close(1)
    });
    let p = picked.borrow().clone();
    if let Some(id) = p {
        link_set(prefix, Some(id));
    }
}

/// When the dialog saves: the record (JSON, before it is put) gets the choice of its "From the Vault…" row:
/// vaultRef and the item's login copied in, or no vaultRef. A dialog without the row leaves it as it is.
pub fn link_apply(prefix: &str, coll: &str, rec: &mut Value) -> Result<(), String> {
    let Some(chosen) = LINKS.with(|l| l.borrow().get(prefix).map(|f| f.chosen.clone())) else { return Ok(()) };
    match chosen {
        Some(id) => {
            rec["vaultRef"] = json!(id);
            app::with(|a| vlt::fill_linked(&a.store, coll, rec))
        }
        None => {
            if let Some(m) = rec.as_object_mut() {
                m.remove("vaultRef");
            }
            Ok(())
        }
    }
}

/// The password of the item chosen in a login dialog (for its Test button), None when typed there.
pub fn link_password(prefix: &str) -> Option<String> {
    let id = LINKS.with(|l| l.borrow().get(prefix).and_then(|f| f.chosen.clone()))?;
    find_item(&id).and_then(|i| vlt::value_of(&i, "password").ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fills the data folder of NEXIMUS_DATA with a few items, for screenshots of the menu (not run by default):
    /// `NEXIMUS_DATA=/tmp/x/state.json cargo test seed_vault_demo -- --ignored`.
    #[test]
    #[ignore]
    fn seed_vault_demo() {
        assert!(std::env::var("NEXIMUS_DATA").is_ok(), "set NEXIMUS_DATA to a folder of your own");
        let store = crate::store::Store::open().unwrap();
        store.set_setting("helpWelcomeDone", &json!(true));
        store.put("agents", "ag1", &json!({ "id": "ag1", "name": "Builder", "autoStart": false }));
        let gh = vlt::save(&store, &json!({ "kind": "login", "name": "GitHub", "folder": "Work", "tags": ["dev", "git"], "values": { "url": "https://github.com/login", "username": "octo", "password": "first-Pa55" }, "notes": "Recovery codes in the safe", "fields": [{ "name": "Token", "value": "ghp_demo", "secret": true }, { "name": "Plan", "value": "Pro", "secret": false }] })).unwrap();
        let id = s(&gh, "id").to_string();
        let mut form = vlt::reveal(&vlt::find(&store, &id).unwrap()).unwrap();
        form["id"] = json!(id);
        form["values"]["password"] = json!("second-Pa55");
        vlt::save(&store, &form).unwrap();
        vlt::save(&store, &json!({ "kind": "login", "name": "Postgres prod", "folder": "Work", "tags": ["prod"], "values": { "url": "", "username": "app", "password": "db-secret" } })).unwrap();
        vlt::save(&store, &json!({ "kind": "card", "name": "Visa", "folder": "Personal", "values": { "holder": "A. Person", "number": "4111111111111111", "expiry": "12/29", "cvv": "123" } })).unwrap();
        vlt::save(&store, &json!({ "kind": "note", "name": "Wi-Fi at home", "notes": "SSID home / pass hunter2" })).unwrap();
        vlt::save(&store, &json!({ "kind": "ssh", "name": "Deploy key", "folder": "Work", "tags": ["prod"], "values": { "host": "deploy.example.com", "username": "deploy", "privateKey": "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----" } })).unwrap();
        vlt::save(&store, &json!({ "kind": "bank", "name": "Bank BCA", "folder": "Personal", "values": { "bank": "BCA", "holder": "A. Person", "account": "1234567890", "username": "aperson", "password": "klikbca" } })).unwrap();
        let pg = s(&vlt::by_name(&store, "Postgres prod").unwrap(), "id").to_string();
        store.put("databases", "c1", &json!({ "id": "c1", "name": "Shop production", "kind": "postgres", "host": "db.example.com", "user": "x", "passwordEnc": "" }));
        vlt::link(&store, "databases", "c1", Some(&pg)).unwrap();
        vlt::set_agents_allowed(&store, &id, &["ag1".to_string()]).unwrap();
        store.put("servers", "s1", &json!({ "id": "s1", "name": "web-1", "host": "web1.example.com", "username": "root", "protocol": "ssh" }));
        store.put("nosqlConnections", "n1", &json!({ "id": "n1", "kind": "redis", "name": "cache", "host": "127.0.0.1", "port": 6379 }));
    }
}
