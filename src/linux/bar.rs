//! The server bar of the Services and Cron Jobs menus (renderBar / renderOffline of legacy/public/js/linux.js): pick
//! This machine or a saved SSH server, Connect / Disconnect, the sudo button, and the panel shown while not connected.
//! Both menus share the picked machine and its connection.
use super::host::{self, Status, Target, LOCAL};
use super::ssh::Server;
use super::widgets;
use crate::app;
use crate::ui::{self, find};
use raven::*;
use serde_json::Value;
use std::cell::RefCell;

#[derive(Debug, Clone)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub color: String,
    pub local: bool,
    pub target: String,
}

/// This machine first, then the saved SSH servers (FTP servers have no shell).
pub fn machines() -> Vec<Machine> {
    let mut list = vec![Machine { id: LOCAL.into(), name: "This machine".into(), color: "#fb923c".into(), local: true, target: format!("{}, no SSH", crate::sudo::user()) }];
    // the saved servers by name (natural order, as the lists of saved things)
    let mut servers = app::with(|a| a.store.items("servers"));
    servers.sort_by(|a, b| crate::views::sort::natural_cmp(a["name"].as_str().unwrap_or(""), b["name"].as_str().unwrap_or("")));
    for s in servers {
        if s["protocol"].as_str().unwrap_or("ssh") != "ssh" {
            continue;
        }
        let user = s["username"].as_str().unwrap_or("");
        let port = s["port"].as_u64().filter(|p| *p != 22 && *p != 0);
        list.push(Machine {
            id: s["id"].as_str().unwrap_or("").into(),
            name: s["name"].as_str().unwrap_or("").into(),
            color: s["color"].as_str().unwrap_or("#94a3b8").into(),
            local: false,
            target: format!("{}{}{}", if user.is_empty() { String::new() } else { format!("{user}@") }, s["host"].as_str().unwrap_or(""), port.map(|p| format!(":{p}")).unwrap_or_default()),
        });
    }
    list
}

pub fn target_of(id: &str) -> Option<Target> {
    if id == LOCAL {
        return Some(Target::Local);
    }
    let v: Value = app::with(|a| a.store.items("servers")).into_iter().find(|s| s["id"].as_str() == Some(id))?;
    Some(Target::Server(Server::from_json(&v)))
}

/// Saves the host key the user trusted with the server, as the legacy app did.
pub fn save_host_key(id: &str, fingerprint: &str) {
    app::with(|a| {
        if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(id)) {
            s["knownHostKey"] = Value::String(fingerprint.to_string());
            a.store.put("servers", id, &s);
        }
    });
}

thread_local! {
    static SELECTED: RefCell<Option<String>> = const { RefCell::new(None) };
    static MENUS: RefCell<Vec<(&'static str, fn(), fn(), fn())>> = const { RefCell::new(Vec::new()) };
    static CONNECTING: RefCell<bool> = const { RefCell::new(false) };
}

/// A menu that uses the bar: (prefix of its widget names, render, refresh when connected, reset).
pub fn register(prefix: &'static str, render: fn(), refresh: fn(), reset: fn()) {
    MENUS.with(|m| {
        let mut m = m.borrow_mut();
        if !m.iter().any(|x| x.0 == prefix) {
            m.push((prefix, render, refresh, reset));
        }
    });
}

fn all<F: Fn(&(&'static str, fn(), fn(), fn()))>(f: F) {
    let menus = MENUS.with(|m| m.borrow().clone());
    for m in &menus {
        f(m);
    }
}

pub fn render_all() {
    all(|m| (m.1)());
}

fn visible_refresh() {
    let view = app::with(|a| a.view.clone());
    let key = match view.as_str() {
        "services" => "svc",
        "cron" => "cron",
        other => other,
    };
    all(|m| {
        if m.0 == key {
            (m.2)();
        }
    });
}

/// The machine picked in the bar (remembered in the settings; the first one when it is gone).
pub fn selected() -> String {
    let list = machines();
    let cur = SELECTED.with(|s| s.borrow().clone()).or_else(|| app::with(|a| a.store.setting("nativeLinuxHost")).and_then(|v| v.as_str().map(String::from)));
    match cur.filter(|c| list.iter().any(|m| &m.id == c)) {
        Some(c) => {
            SELECTED.with(|s| *s.borrow_mut() = Some(c.clone()));
            c
        }
        None => {
            let first = list.first().map(|m| m.id.clone()).unwrap_or_else(|| LOCAL.into());
            SELECTED.with(|s| *s.borrow_mut() = Some(first.clone()));
            first
        }
    }
}

pub fn select(id: &str) {
    if selected() == id {
        return;
    }
    SELECTED.with(|s| *s.borrow_mut() = Some(id.to_string()));
    app::with(|a| a.store.set_setting("nativeLinuxHost", &Value::String(id.to_string())));
    all(|m| (m.3)());
    if host::status(id).connected {
        visible_refresh();
    }
    render_all();
}

pub fn status() -> Status {
    host::status(&selected())
}

pub fn connected() -> bool {
    status().connected
}

/// Connects the picked machine (asking to trust an unknown host key), then refreshes the visible menu.
pub fn connect() {
    connect_id(&selected(), None, Box::new(|ok| {
        if ok {
            visible_refresh();
        }
        render_all();
    }));
}

/// The Connect buttons of the menus of this bar (and of the Monitor's detail): they spin while it connects.
const CONNECT_BUTTONS: [&str; 5] = ["svc.connect", "svc.off.connect", "cron.connect", "cron.off.connect", "md.connect"];

/// Connects a machine; `done(true)` once connected. Shared with the Monitor menu.
pub fn connect_id(id: &str, trust: Option<String>, done: Box<dyn FnOnce(bool)>) {
    let Some(target) = target_of(id) else {
        crate::views::toast_error("Server not found.");
        return done(false);
    };
    CONNECTING.with(|c| *c.borrow_mut() = true);
    render_all();
    for b in CONNECT_BUTTONS {
        crate::views::rowfx::spin(app::window(), b, "Connecting…");
    }
    let id = id.to_string();
    let name = machines().into_iter().find(|m| m.id == id).map(|m| m.name).unwrap_or_default();
    if widgets::sync_mode() {
        let r = host::connect(&id, target, trust);
        CONNECTING.with(|c| *c.borrow_mut() = false);
        for b in CONNECT_BUTTONS {
            crate::views::rowfx::spun(b, r.is_ok());
        }
        if let Err(e) = &r {
            crate::views::toast_error(&e.to_string());
        }
        return done(r.is_ok());
    }
    struct D(Box<dyn FnOnce(bool)>);
    // SAFETY: moved to the worker and back to the UI thread by rt::post, where it runs.
    unsafe impl Send for D {}
    let d = D(done);
    std::thread::spawn(move || {
        let r = host::connect(&id, target, trust);
        crate::rt::post(move || {
            let d = d;
            CONNECTING.with(|c| *c.borrow_mut() = false);
            for b in CONNECT_BUTTONS {
                crate::views::rowfx::spun(b, r.is_ok());
            }
            match r {
                Ok((_, trusted)) => {
                    if let Some(fp) = trusted {
                        save_host_key(&id, &fp);
                    }
                    crate::views::toast(&format!("Connected to {name}"));
                    (d.0)(true);
                }
                Err(host::Error::HostKey(k)) => {
                    let msg = format!(
                        "{}\n\n{}:{} presents this {} key:\n{}\n\n{}",
                        if k.changed { "WARNING: the host key of this server has CHANGED. This can mean someone is intercepting the connection, or that the server was reinstalled." } else { "Neximus has not seen this server before." },
                        k.host,
                        k.port,
                        k.kind,
                        k.fingerprint,
                        "Trust it and connect?"
                    );
                    if ui::confirm(app::window(), if k.changed { "Host key changed" } else { "Trust this server?" }, &msg) {
                        connect_id(&id, Some(k.fingerprint.clone()), d.0);
                    } else {
                        (d.0)(false);
                    }
                }
                Err(e) => {
                    crate::views::toast_error(&e.to_string());
                    (d.0)(false);
                }
            }
        });
    });
}

pub fn disconnect() {
    host::disconnect(&selected());
    all(|m| (m.3)());
    render_all();
}

/// Binds the bar's widgets.
pub fn wire(scope: Rid, p: &str) {
    let combo = find(scope, &format!("{p}.host"));
    widgets::on_combo(combo, |i| {
        if let Some(m) = machines().get(i as usize) {
            select(&m.id);
        }
    });
    widgets::on_click(find(scope, &format!("{p}.connect")), || {
        if connected() {
            disconnect();
        } else {
            connect();
        }
    });
    widgets::on_click(find(scope, &format!("{p}.off.connect")), connect);
    widgets::on_click(find(scope, &format!("{p}.off.ssh")), || crate::show_view("ssh"));
    widgets::on_click(find(scope, &format!("{p}.sudo")), || {
        let id = selected();
        let user = status().info.user;
        widgets::ask_sudo(&id, &format!("Changes that need root run with sudo as {user}. Type its password."), |_| render_all());
    });
}

/// Draws the bar; shows `main` or the offline panel. `ready`: the connected machine has what the menu needs, else
/// `problem` says why.
pub fn render(scope: Rid, p: &str, main: Rid, ready: impl Fn(&host::Info) -> bool, problem: &str) -> bool {
    let list = machines();
    let id = selected();
    let st = host::status(&id);
    let m = list.iter().find(|m| m.id == id).cloned();
    let items: Vec<String> = list.iter().map(|x| format!("{}  ({}){}", x.name, x.target, if host::status(&x.id).connected { "  ●" } else { "" })).collect();
    let combo = find(scope, &format!("{p}.host"));
    widgets::combo_set(combo, &items, list.iter().position(|x| x.id == id).unwrap_or(0) as i32);
    let dot = find(scope, &format!("{p}.dot"));
    if let Some(m) = &m {
        ui::set_attr(dot, "Color", &m.color);
    }
    let busy = CONNECTING.with(|c| *c.borrow()) || st.connecting;
    let status = find(scope, &format!("{p}.status"));
    ui::set_text(status, if busy { "connecting..." } else if st.connected { "connected" } else { "not connected" });
    ui::set_attr(status, "Color", widgets::status_hex(if busy { "warn" } else if st.connected { "good" } else { "off" }));
    let i = &st.info;
    ui::set_text(find(scope, &format!("{p}.info")), &if st.connected { format!("{} · {}@{}{} · {}", i.distro, i.user, i.hostname, if i.root { " (root)" } else { "" }, i.tz_name) } else { String::new() });
    let sudo = find(scope, &format!("{p}.sudo"));
    ui::visible(sudo, st.connected && !i.root && (i.has_sudo || i.local));
    ui::set_text(sudo, if st.sudo_typed { "sudo ✓" } else { "sudo" });
    let button = find(scope, &format!("{p}.connect"));
    ui::set_text(button, if st.connected { "Disconnect" } else { "Connect" });
    ui::set_attr(button, "Style", if st.connected { "Default" } else { "Primary" });
    widgets::enable(button, !busy && m.is_some());

    let show_offline = m.is_none() || !st.connected || !ready(i);
    let offline = find(scope, &format!("{p}.offline"));
    ui::visible(offline, show_offline);
    ui::visible(main, !show_offline);
    if show_offline {
        let (title, text, connect, ssh, error, note) = match &m {
            None => ("No SSH servers yet".to_string(), "Add your Linux server in the SSH menu (+ Add server), then pick it here.".to_string(), false, true, String::new(), String::new()),
            Some(m) if busy => (format!("Connecting to {}...", m.name), String::new(), false, false, String::new(), String::new()),
            Some(m) if !st.connected => (
                m.name.clone(),
                format!("{} · not connected", if m.local { "The machine Neximus runs on".to_string() } else { format!("{}, over SSH", m.target) }),
                true,
                false,
                st.error.clone().unwrap_or_default(),
                if m.local { format!("Changes that need root use sudo: Neximus asks for the password of {}.", crate::sudo::user()) } else { "Linux servers only. Changes that need root use sudo when the SSH user is not root.".to_string() },
            ),
            Some(m) => (m.name.clone(), problem.to_string(), false, false, String::new(), String::new()),
        };
        ui::set_text(find(scope, &format!("{p}.off.title")), &title);
        ui::set_text(find(scope, &format!("{p}.off.text")), &text);
        ui::visible(find(scope, &format!("{p}.off.connect")), connect);
        ui::visible(find(scope, &format!("{p}.off.ssh")), ssh);
        ui::set_text(find(scope, &format!("{p}.off.error")), &error);
        ui::set_text(find(scope, &format!("{p}.off.note")), &note);
    }
    !show_offline
}
