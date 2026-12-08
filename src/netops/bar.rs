//! What the Firewall, Proxy and Sites menus share on screen (legacy/public/js/linux.js): the picked server and its
//! connection bar, the panel shown while not connected, the sudo password, background work that asks for sudo when
//! the server says it needs it, and small dialogs (a question, a long text).
use super::host::{self, LOCAL};
use super::ssh::Server;
use super::{Fail, R};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::sync::Arc;

pub const UNDECRYPTABLE: &str = "The saved password could not be decrypted here (it was saved by another user or on another machine). Save it again, or restore a Neximus backup with its passphrase.";

/// A host of the picker: this machine first, then the saved SSH servers.
#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub target: String,
    pub color: String,
    pub local: bool,
}

pub fn entries() -> Vec<Entry> {
    let mut out = vec![Entry { id: LOCAL.into(), name: "This machine".into(), target: format!("{}, no SSH", crate::sudo::user()), color: "#fb923c".into(), local: true }];
    // the saved servers by name (natural order, as the lists of saved things)
    let mut servers = app::with(|a| a.store.items("servers"));
    servers.sort_by(|a, b| crate::views::sort::natural_cmp(a.get("name").and_then(|x| x.as_str()).unwrap_or(""), b.get("name").and_then(|x| x.as_str()).unwrap_or("")));
    for s in servers {
        let proto = s.get("protocol").and_then(|p| p.as_str()).unwrap_or("ssh");
        if proto != "ssh" {
            continue;
        }
        let g = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let port = s.get("port").and_then(|p| p.as_u64()).map(|p| format!(":{p}")).unwrap_or_default();
        let user = g("username");
        out.push(Entry { id: g("id"), name: g("name"), target: format!("{}{}{}", if user.is_empty() { String::new() } else { format!("{user}@") }, g("host"), port), color: g("color"), local: false });
    }
    out
}

thread_local! {
    static SELECTED: RefCell<Option<String>> = const { RefCell::new(None) };
    static MENUS: RefCell<Vec<(&'static str, fn(), fn())>> = const { RefCell::new(Vec::new()) };
    static DIALOGS: RefCell<Vec<(Rid, Box<dyn FnMut(&str, Rid)>)>> = RefCell::new(Vec::new());
    static BUSY: RefCell<bool> = const { RefCell::new(false) };
}

/// The picked host (shared by the three menus, remembered in the settings).
pub fn selected() -> Option<String> {
    if let Some(id) = SELECTED.with(|s| s.borrow().clone()) {
        if entries().iter().any(|e| e.id == id) {
            return Some(id);
        }
    }
    let saved = app::with(|a| a.setting_str("nativeLinuxHost", ""));
    let list = entries();
    let id = list.iter().find(|e| e.id == saved).or(list.first()).map(|e| e.id.clone());
    SELECTED.with(|s| *s.borrow_mut() = id.clone());
    id
}

pub fn entry() -> Option<Entry> {
    let id = selected()?;
    entries().into_iter().find(|e| e.id == id)
}

/// The id of the picked host when it is connected.
pub fn connected() -> Option<String> {
    if demo() {
        return Some("demo".into());
    }
    selected().filter(|id| host::status(id).connected)
}

/// NEXIMUS_NETOPS_DEMO=1: the menus show sample data and build every tab and dialog without a server (a headless
/// check of their layout with `--test`; dialogs are built and dropped, never shown).
pub fn demo() -> bool {
    std::env::var_os("NEXIMUS_NETOPS_DEMO").is_some()
}

fn select_host(id: &str) {
    SELECTED.with(|s| *s.borrow_mut() = Some(id.to_string()));
    app::with(|a| a.store.set_setting("nativeLinuxHost", &serde_json::Value::String(id.to_string())));
}

/// A menu that shows the bar: its prefix, how it refreshes (reads the server) and how it redraws.
pub fn register(prefix: &'static str, refresh: fn(), render: fn()) {
    MENUS.with(|m| {
        let mut m = m.borrow_mut();
        if !m.iter().any(|x| x.0 == prefix) {
            m.push((prefix, refresh, render));
        }
    });
    init();
    for (action, f) in [("host", on_host as fn(&str, Rid, &'static str)), ("connect", on_connect), ("sudo", on_sudo), ("ssh", on_ssh)] {
        rt::on_arg(&format!("{prefix}.bar.{action}"), move |arg, sender| f(arg, sender, prefix));
    }
}

fn render_all() {
    let menus = MENUS.with(|m| m.borrow().clone());
    for (_, _, render) in menus {
        render();
    }
}

fn refresh_visible() {
    let view = app::with(|a| a.view.clone());
    let prefix = match view.as_str() {
        "firewall" => "fw",
        "proxy" => "px",
        "sites" => "st",
        _ => "",
    };
    let menus = MENUS.with(|m| m.borrow().clone());
    for (p, refresh, _) in menus {
        if p == prefix {
            refresh();
        }
    }
}

/// Every menu forgets what it read (another server, or a lost connection): each one redraws from nothing.
fn changed_host() {
    render_all();
    refresh_visible();
}

fn on_host(_: &str, sender: Rid, _p: &'static str) {
    if BUSY.with(|b| *b.borrow()) {
        return; // the list is being filled
    }
    let i = unsafe { Rcombo_box_get_selected(sender) };
    if i < 0 {
        return;
    }
    let list = entries();
    if let Some(e) = list.get(i as usize) {
        if Some(&e.id) != selected().as_ref() {
            select_host(&e.id);
            changed_host();
        }
    }
}

fn on_connect(_: &str, _: Rid, _p: &'static str) {
    let Some(id) = selected() else { return };
    if host::status(&id).connected {
        host::disconnect(&id);
        changed_host();
    } else {
        connect(None);
    }
}

fn on_sudo(_: &str, _: Rid, _p: &'static str) {
    let Some(id) = connected() else { return };
    let user = host::status(&id).info.user;
    ask_sudo(&id, &format!("Changes that need root run with sudo as {user}. Type its password."), |_| render_all());
}

fn on_ssh(_: &str, _: Rid, _p: &'static str) {
    crate::show_view("ssh");
}

/// The saved server behind a host id, with its password decrypted.
fn server_of(id: &str) -> Result<Option<Server>, String> {
    if id == LOCAL {
        return Ok(None);
    }
    let v = app::with(|a| a.store.items("servers")).into_iter().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(id)).ok_or("Server not found.")?;
    let mut s = Server::from_json(&v);
    if let Some(enc) = v.get("passwordEnc").and_then(|p| p.as_str()).filter(|p| !p.is_empty()) {
        s.password = crate::secrets::unprotect(enc).map_err(|_| UNDECRYPTABLE.to_string())?;
    }
    Ok(Some(s))
}

/// Connects the picked host; a new host key is shown to trust first.
pub fn connect(trust: Option<String>) {
    let Some(id) = selected() else { return };
    let name = entry().map(|e| e.name).unwrap_or_default();
    let server = match server_of(&id) {
        Ok(s) => s,
        Err(e) => return crate::views::toast_error(&e),
    };
    host::set_connecting(&id, true);
    render_all();
    for p in ["fw", "px", "st"] {
        crate::views::rowfx::spin(app::window(), &format!("{p}.bar.connect"), "Connecting…");
    }
    std::thread::spawn(move || {
        let res = host::connect(&id, server, trust);
        rt::post(move || {
            for p in ["fw", "px", "st"] {
                crate::views::rowfx::spun(&format!("{p}.bar.connect"), res.is_ok());
            }
            match res {
                Ok(trusted) => {
                    if let Some(fp) = trusted {
                        app::with(|a| {
                            if let Some(mut v) = a.store.items("servers").into_iter().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(&id)) {
                                v["knownHostKey"] = serde_json::Value::String(fp);
                                a.store.put("servers", &id, &v);
                            }
                        });
                    }
                    crate::views::toast(&format!("Connected to {name}"));
                    render_all();
                    if selected().as_deref() == Some(&id) {
                        refresh_visible();
                    }
                }
                Err(Fail::HostKey(k)) => {
                    render_all();
                    let msg = if k.changed {
                        format!("WARNING: the host key of {} has changed.\nSomeone could be intercepting the connection, or the server was reinstalled. Only continue if you know why it changed.", k.host)
                    } else {
                        format!("This is the first connection to {}:{} from Neximus. Check that the fingerprint matches the server's before trusting it.", k.host, k.port)
                    };
                    let body = format!("{msg}\n\n{}\n{}", k.key_type, k.fingerprint);
                    let (label, style) = if k.changed { ("Trust the new key", "danger") } else { ("Trust and connect", "Primary") };
                    if ask(if k.changed { "Host key changed" } else { "Trust this server?" }, &body, &[(label, "yes", style)]).as_deref() == Some("yes") {
                        connect(Some(k.fingerprint));
                    }
                }
                Err(e) => {
                    crate::views::toast_error(&e.to_string());
                    render_all();
                }
            }
        });
    });
}

/// Asks for the sudo password of the host; `then(true)` once it was typed and checked.
pub fn ask_sudo(id: &str, message: &str, then: impl FnOnce(bool) + 'static) {
    if host::is_local(id) {
        return then(crate::sudo::ask(message));
    }
    let user = host::status(id).info.user;
    let note = format!("{message}\n\nThe password of {user} is kept in memory until you disconnect. It is never saved.");
    let Some(pw) = crate::views::prompt_password("sudo password", &note) else { return then(false) };
    let id = id.to_string();
    let then: Box<dyn FnOnce(bool)> = Box::new(then);
    let then = SendBox(then);
    std::thread::spawn(move || {
        let res = host::set_sudo_password(&id, &pw);
        rt::post(move || {
            let then = then.take();
            match res {
                Ok(()) => {
                    render_all();
                    then(true)
                }
                Err(e) => ask_sudo(&id, &e.to_string(), then),
            }
        });
    });
}

/// A value that only travels to a worker thread and back to the UI thread, untouched there.
pub struct SendBox<T>(pub T);
unsafe impl<T> Send for SendBox<T> {}

impl<T> SendBox<T> {
    pub fn take(self) -> T {
        self.0
    }
}

/// Runs `work` off the UI thread and hands its result to `done` on the UI thread. When the server says root needs
/// the sudo password, it is asked for and the work runs again (up to three times), as legacy `request` does.
pub fn task<T: Send + 'static>(id: String, work: impl Fn() -> R<T> + Send + Sync + 'static, done: impl FnOnce(R<T>) + 'static) {
    run_task(id, Arc::new(work), Box::new(done), 0);
}

#[allow(clippy::type_complexity)]
fn run_task<T: Send + 'static>(id: String, work: Arc<dyn Fn() -> R<T> + Send + Sync>, done: Box<dyn FnOnce(R<T>)>, attempt: u32) {
    let w = work.clone();
    let done = SendBox(done);
    std::thread::spawn(move || {
        let res = w();
        rt::post(move || {
            let done = done.take();
            match res {
                Err(Fail::Sudo(msg)) if attempt < 3 => {
                    let id2 = id.clone();
                    ask_sudo(&id, &msg, move |ok| {
                        if ok {
                            run_task(id2, work, done, attempt + 1);
                        } else {
                            done(Err(Fail::Msg("Cancelled: this needs root.".into())));
                        }
                    });
                }
                other => done(other),
            }
        });
    });
}

// ---------- drawing the bar ----------

/// The bar's XML (the same in every menu, names prefixed).
pub fn bar_xml(p: &str) -> String {
    format!(
        r#"<Border Class="panel" Padding="10,8">
  <WrapBox Spacing="8">
    <Label Name="{p}.bar.dot" Text="●" Slot.VAlign="Center"/>
    <ComboBox Name="{p}.bar.host" MinWidth="220" OnChanged="{p}.bar.host" Tooltip="A saved SSH server running Linux (or this machine)"/>
    <Label Name="{p}.bar.status" Text="not connected" Slot.VAlign="Center"/>
    <Label Name="{p}.bar.info" Class="mono" Text="" Slot.VAlign="Center"/>
    <Button Name="{p}.bar.sudo" Text="sudo" OnClicked="{p}.bar.sudo" Visibility="Collapsed" Tooltip="Type the sudo password for changes that need root (kept in memory until you disconnect)"/>
    <Button Name="{p}.bar.connect" Text="Connect" Style="Primary" OnClicked="{p}.bar.connect"/>
  </WrapBox>
</Border>"#
    )
}

pub fn tone(kind: &str) -> &'static str {
    let dark = ui::app_is_dark();
    match kind {
        "good" => if dark { "#4ade80" } else { "#059669" },
        "warn" => if dark { "#fb923c" } else { "#c2410c" },
        "bad" => if dark { "#f87171" } else { "#dc2626" },
        "info" => if dark { "#93c5fd" } else { "#2563eb" },
        "violet" => if dark { "#c4b5fd" } else { "#7c3aed" },
        "cyan" => if dark { "#67e8f9" } else { "#0e7490" },
        "yellow" => if dark { "#facc15" } else { "#a16207" },
        "orange" => if dark { "#fb923c" } else { "#c2410c" },
        _ => if dark { "#94a3b8" } else { "#64748b" },
    }
}

/// Redraws the bar of menu `p`; true when the picked host is connected (the menu shows its content).
pub fn render(p: &str, offline: Rid, main: Rid) -> bool {
    let w = app::window();
    let list = entries();
    let id = selected();
    let st = id.as_deref().map(host::status).unwrap_or_default();
    let combo = find(w, &format!("{p}.bar.host"));
    if combo != R_INVALID_ID {
        BUSY.with(|b| *b.borrow_mut() = true);
        unsafe {
            Rcombo_box_clear_items(combo);
            for e in &list {
                let dot = if host::status(&e.id).connected { "  ●" } else { "" };
                Rcombo_box_add_item(combo, cstr(&format!("{}  ({}){dot}", e.name, e.target)).as_ptr());
            }
            if let Some(i) = list.iter().position(|e| Some(&e.id) == id.as_ref()) {
                Rcombo_box_set_selected(combo, i as i32);
            }
        }
        BUSY.with(|b| *b.borrow_mut() = false);
    }
    let e = list.iter().find(|e| Some(&e.id) == id.as_ref()).cloned();
    let dot = find(w, &format!("{p}.bar.dot"));
    ui::set_attr(dot, "Color", e.as_ref().map(|e| e.color.as_str()).filter(|c| c.starts_with('#')).unwrap_or(tone("")));
    let status = find(w, &format!("{p}.bar.status"));
    let busy = st.connecting;
    ui::set_text(status, if busy { "connecting..." } else if st.connected { "connected" } else { "not connected" });
    ui::set_attr(status, "Color", tone(if busy { "warn" } else if st.connected { "good" } else { "" }));
    let info = if st.connected { format!("{} · {}@{}{} · {}", st.info.distro, st.info.user, st.info.hostname, if st.info.root { " (root)" } else { "" }, st.info.tz_name) } else { String::new() };
    ui::set_text(find(w, &format!("{p}.bar.info")), &info);
    let sudo = find(w, &format!("{p}.bar.sudo"));
    ui::visible(sudo, st.connected && !st.info.root && st.info.has_sudo);
    ui::set_text(sudo, if st.sudo_typed { "sudo ✓" } else { "sudo" });
    let button = find(w, &format!("{p}.bar.connect"));
    ui::set_text(button, if st.connected { "Disconnect" } else { "Connect" });
    ui::set_attr(button, "Style", if st.connected { "Default" } else { "Primary" });
    unsafe { Rwidget_set_enabled(button, (!busy && e.is_some()) as i32) };

    if demo() {
        ui::set_text(status, "connected");
        ui::set_text(find(w, &format!("{p}.bar.info")), "Demo Linux · demo@demo");
        ui::visible(offline, false);
        ui::visible(main, true);
        return true;
    }
    let show_offline = e.is_none() || !st.connected;
    ui::visible(offline, show_offline);
    ui::visible(main, !show_offline);
    if show_offline {
        ui::clear(offline);
        let xml = match &e {
            None => format!(r#"<VBox Spacing="8"><Label Text="No SSH servers yet" TextSize="15"/><Label Class="dim" Wrap="true" Text="Add your Linux server in the SSH menu (+ Add server), then pick it here."/><Button Text="Open the SSH menu" Style="Primary" OnClicked="{p}.bar.ssh" Slot.HAlign="Left"/></VBox>"#),
            Some(e) if busy => format!(r#"<VBox Spacing="8"><Label Text="Connecting to {}..." TextSize="15"/></VBox>"#, esc(&e.name)),
            Some(e) => {
                let place = if e.local { "The machine Neximus runs on".to_string() } else { format!("{}, over SSH", e.target) };
                let note = if e.local { format!("Changes that need root use sudo: Neximus asks for the password of {}.", crate::sudo::user()) } else { "Linux servers only. Changes that need root use sudo when the SSH user is not root.".into() };
                let error = st.error.as_ref().map(|m| format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(m))).unwrap_or_default();
                format!(
                    r#"<VBox Spacing="8"><Label Text="{}" TextSize="15"/><Label Class="dim" Wrap="true" Text="{} · not connected"/><Button Text="Connect" Style="Primary" OnClicked="{p}.bar.connect" Slot.HAlign="Left"/>{error}<Label Class="muted" Wrap="true" Text="{}"/></VBox>"#,
                    esc(&e.name),
                    esc(&place),
                    esc(&note)
                )
            }
        };
        ui::add_xml(offline, &xml);
    }
    !show_offline
}

// ---------- dialogs ----------

fn init() {
    thread_local! { static DONE: RefCell<bool> = const { RefCell::new(false) }; }
    if DONE.with(|d| std::mem::replace(&mut *d.borrow_mut(), true)) {
        return;
    }
    rt::on_arg("nx.btn", |arg, _| {
        let top = DIALOGS.with(|d| d.borrow_mut().pop());
        if let Some((content, mut handler)) = top {
            handler(arg, content);
            DIALOGS.with(|d| d.borrow_mut().push((content, handler)));
        }
    });
    rt::every(60.0, || {
        host::sweep();
        true
    });
}

/// Shows `xml` as a dialog and waits. Its buttons use `OnClicked="nx.btn:VALUE"`; `handler(value, content)` gets
/// each one and calls `close(content, result)` when the dialog is done (read the fields before: the content is
/// deleted when it closes). Escape closes with 0.
pub fn dialog(xml: &str, handler: impl FnMut(&str, Rid) + 'static) -> i32 {
    run_dialog(widget_from_xml(xml), handler)
}

/// The content of a dialog, to fill before `run_dialog`.
pub fn dialog_content(xml: &str) -> Rid {
    widget_from_xml(xml)
}

pub fn run_dialog(content: Rid, handler: impl FnMut(&str, Rid) + 'static) -> i32 {
    init();
    if demo() {
        drop(handler);
        unsafe { Rwidget_destroy(content) };
        return 0;
    }
    DIALOGS.with(|d| d.borrow_mut().push((content, Box::new(handler))));
    let result = unsafe { Rdialog_run(app::window(), content) };
    DIALOGS.with(|d| d.borrow_mut().retain(|(c, _)| *c != content));
    result
}

pub fn close(content: Rid, result: i32) {
    unsafe { Rdialog_close(content, result) };
}

fn paragraphs(text: &str) -> String {
    text.split("\n\n").map(|p| format!(r#"<Label Wrap="true" Text="{}"/>"#, esc(p))).collect()
}

/// A question with buttons (label, value, style: Primary | danger | Default); None when cancelled.
pub fn ask(title: &str, message: &str, buttons: &[(&str, &str, &str)]) -> Option<String> {
    let mut b = String::new();
    for (label, value, style) in buttons {
        let (st, class) = match *style {
            "danger" => ("Primary", r#" Class="danger""#),
            s => (s, ""),
        };
        b.push_str(&format!(r#"<Button Text="{}" Style="{st}"{class} OnClicked="nx.btn:{}"/>"#, esc(label), esc(value)));
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="560">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    {}
    <WrapBox Spacing="8"><Button Text="Cancel" OnClicked="nx.btn:"/>{b}</WrapBox>
  </VBox>
</Border>"#,
        esc(title),
        paragraphs(message)
    );
    let answer = std::rc::Rc::new(RefCell::new(None::<String>));
    let a = answer.clone();
    dialog(&xml, move |value, content| {
        *a.borrow_mut() = (!value.is_empty()).then(|| value.to_string());
        close(content, if value.is_empty() { 0 } else { 1 });
    });
    let v = answer.borrow().clone();
    v
}

/// A long text (output, logs) in a read-only editor; `intro` above it, buttons as `ask` (the value pressed).
pub fn show_text(title: &str, intro: &str, text: &str, buttons: &[(&str, &str, &str)]) -> Option<String> {
    let mut b = String::new();
    for (label, value, style) in buttons {
        b.push_str(&format!(r#"<Button Text="{}" Style="{}" OnClicked="nx.btn:{}"/>"#, esc(label), esc(style), esc(value)));
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="900">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    {}
    <TextEditor Name="nx.text" ReadOnly="true" LineNumbers="false" Wrap="true" Height="380" Language="None"/>
    <WrapBox Spacing="8"><Button Text="Close" OnClicked="nx.btn:"/>{b}</WrapBox>
  </VBox>
</Border>"#,
        esc(title),
        if intro.is_empty() { String::new() } else { paragraphs(intro) }
    );
    let content = widget_from_xml(&xml);
    unsafe { Rtext_editor_set_text(find(content, "nx.text"), cstr(text).as_ptr()) };
    let answer = std::rc::Rc::new(RefCell::new(None::<String>));
    let a = answer.clone();
    run_dialog(content, move |value, content| {
        *a.borrow_mut() = (!value.is_empty()).then(|| value.to_string());
        close(content, 1);
    });
    let v = answer.borrow().clone();
    v
}

/// A ComboBox with these items, `selected` picked.
pub fn combo(name: &str, items: &[String], selected: usize, action: &str) -> String {
    let mut xml = format!(r#"<ComboBox Name="{}" Selected="{selected}"{}>"#, esc(name), if action.is_empty() { String::new() } else { format!(r#" OnChanged="{}""#, esc(action)) });
    for i in items {
        xml.push_str(&format!(r#"<Item Text="{}"/>"#, esc(i)));
    }
    xml.push_str("</ComboBox>");
    xml
}

pub fn combo_index(w: Rid) -> usize {
    unsafe { Rcombo_box_get_selected(w) }.max(0) as usize
}

pub fn checked(w: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(w) != 0 }
}

pub fn set_checked(w: Rid, on: bool) {
    unsafe { Rcheckbox_set_checked(w, on as i32) };
}

pub fn enable(w: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(w, on as i32) };
}

/// "N d left" / "expired N d ago" of an expiry time (ms) and the tone to show it in.
pub fn expiry(t: Option<i64>) -> (String, &'static str) {
    match t {
        None => ("unknown".into(), ""),
        Some(t) => {
            let d = (t - super::now_ms()).div_euclid(86_400_000);
            if d < 0 { (format!("expired {} d ago", -d), "bad") } else { (format!("{d} d left"), if d < 14 { "warn" } else { "good" }) }
        }
    }
}

/// Points the top bar's main button at menu `view` (when it is the one showing): its label, or hidden.
pub fn top_action(view: &str, label: &str) {
    if app::with(|a| a.view != view) {
        return;
    }
    let b = find(app::window(), "view.action");
    ui::set_text(b, label);
    ui::visible(b, !label.is_empty());
}

// ---------- form pieces shared by the dialogs of the Proxy and Sites menus ----------

/// A labelled field; `hint` in small text after the label.
pub fn field(label: &str, inner: &str, hint: &str) -> String {
    let h = if hint.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(hint)) };
    format!(r#"<VBox Spacing="3" MinWidth="160"><Label Class="dim" Text="{}"/>{inner}{h}</VBox>"#, esc(label))
}

pub fn input(name: &str, value: &str, placeholder: &str) -> String {
    format!(r#"<TextInput Name="{name}" Text="{}" Placeholder="{}" MinWidth="160"/>"#, esc(value), esc(placeholder))
}

pub fn password(name: &str, placeholder: &str) -> String {
    format!(r#"<TextInput Name="{name}" Password="true" Placeholder="{}" MinWidth="160"/>"#, esc(placeholder))
}

pub fn check(name: &str, label: &str, on: bool, tooltip: &str) -> String {
    let t = if tooltip.is_empty() { String::new() } else { format!(r#" Tooltip="{}""#, esc(tooltip)) };
    format!(r#"<Checkbox Name="{name}" Text="{}" Checked="{on}"{t}/>"#, esc(label))
}

/// A ComboBox of (value, label) pairs with `value` picked.
pub fn select(name: &str, options: &[(String, String)], value: &str, action: &str) -> String {
    let labels: Vec<String> = options.iter().map(|o| o.1.clone()).collect();
    let i = options.iter().position(|o| o.0 == value).unwrap_or(0);
    combo(name, &labels, i, action)
}

/// A small multi-line editor (plain text).
pub fn area(name: &str, value: &str, height: u32, placeholder: &str) -> String {
    format!(r#"<TextEditor Name="{name}" Height="{height}" Wrap="true" LineNumbers="false" Language="None" Placeholder="{}" Text="{}"/>"#, esc(placeholder), esc(value))
}

pub fn row(cells: &[String]) -> String {
    format!(r#"<WrapBox Spacing="10">{}</WrapBox>"#, cells.join(""))
}

/// The text of the input named `name` in `scope` ("" when there is none).
pub fn value(scope: Rid, name: &str) -> String {
    let w = find(scope, name);
    if w == R_INVALID_ID { String::new() } else { ui::input_text(w) }
}

/// The text of the editor (`area`) named `name` in `scope`.
pub fn editor_value(scope: Rid, name: &str) -> String {
    let w = find(scope, name);
    if w == R_INVALID_ID { String::new() } else { ui::editor_text(w) }
}

pub fn is_checked(scope: Rid, name: &str) -> bool {
    let w = find(scope, name);
    w != R_INVALID_ID && checked(w)
}

/// The value of the option picked in a `select`.
pub fn picked(scope: Rid, name: &str, options: &[(String, String)]) -> String {
    let w = find(scope, name);
    if w == R_INVALID_ID {
        return String::new();
    }
    options.get(combo_index(w)).map(|o| o.0.clone()).unwrap_or_default()
}

pub fn opts(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect()
}

/// A setup line: a dot (on, warn, off), a title and a detail, an action at the end.
pub fn check_line(state: &str, title: &str, detail: &str, action: &str) -> String {
    let (dot, kind) = match state {
        "ok" => ("●", "good"),
        "warn" => ("●", "warn"),
        _ => ("○", ""),
    };
    format!(
        r#"<Border Class="card" Padding="10,8"><HBox Spacing="10"><Label Text="{dot}" Color="{}" Slot.VAlign="Center"/><VBox Spacing="2" Slot.Fill="1"><Label Text="{}"/><Label Class="dim" Wrap="true" Text="{}"/></VBox>{action}</HBox></Border>"#,
        tone(kind),
        esc(title),
        esc(detail)
    )
}

/// Opens a local file with the desktop's dialog.
pub fn pick_file(title: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        let r = crate::os::dialog::Rfile_dialog_open(&desc);
        let path = text(r);
        (!path.is_empty()).then_some(path)
    }
}
