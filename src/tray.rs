//! The tray icon and the desktop notifications: the icon beside the clock lists the agents that work or wait for you,
//! closing the window keeps Neximus (and its agents) running there, and an agent that stops working and waits for
//! you raises a notification.
use crate::app;
use crate::rt;
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;

thread_local! {
    static TRAY: RefCell<(Rid, Rid, String)> = const { RefCell::new((R_INVALID_ID, R_INVALID_ID, String::new())) };
    static LAST: RefCell<HashMap<String, &'static str>> = RefCell::new(HashMap::new());
}

/// The ◈ of the logo, 32x32, in the accent blue.
fn icon() -> Vec<u8> {
    let n = 32;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = ((x as f32 - 15.5).abs(), (y as f32 - 15.5).abs());
            let d = dx + dy;
            let i = (y * n + x) * 4;
            let (on, inner) = (d <= 15.0, d <= 7.0);
            if on && (d >= 11.0 || inner) {
                px[i..i + 4].copy_from_slice(&[0x2f, 0x6b, 0xff, 255]);
            } else if on {
                px[i..i + 4].copy_from_slice(&[0x6e, 0xa2, 0xff, 90]);
            }
        }
    }
    px
}

thread_local! {
    /// The activation token a later start handed over (src/instance.rs), for the next show_window.
    static TOKEN: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The window was closed into the tray: on Wayland it is unmapped, and showing it makes a new toplevel.
    static HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The token for the next show_window (None: the request came without one).
pub fn set_activation_token(token: Option<&str>) {
    TOKEN.with(|t| *t.borrow_mut() = token.map(String::from));
}

pub fn show_window() {
    let w = app::window();
    let token = TOKEN.with(|t| t.borrow_mut().take());
    let was_hidden = HIDDEN.with(|h| h.replace(false));
    unsafe {
        if let Some(t) = &token {
            let c = std::ffi::CString::new(t.as_str()).unwrap_or_default();
            Rwindow_set_activation_token(c.as_ptr());
        }
        Rwindow_show(w);
        // (only a minimized window: on Wayland restore is unset_maximized, which made a maximized window small)
        if Rwindow_is_minimized(w) != 0 {
            Rwindow_restore(w);
        }
        // niri: the window back from the tray is a new toplevel, which niri opens as a column: full size again, as
        // at the start (views::popout::restore_layout)
        if was_hidden && crate::views::popout::niri_maximized() {
            Rwindow_maximize(w);
        }
        Rwindow_focus(w);
    }
    // niri: without a token (the tray icon, a notification) xdg-activation is refused; ask niri over its socket to
    // focus our window once it is mapped
    if token.is_none() && crate::os::niri::running() {
        rt::later(0.15, move || {
            if unsafe { Rwindow_is_active(w) } == 0 {
                std::thread::spawn(crate::os::niri::focus_own_window);
            }
        });
    }
}

unsafe extern "C" fn clicked(_t: Rid, button: RMouseButton, _d: *mut c_void) {
    if button == R_MOUSE_LEFT {
        show_window();
    }
}

unsafe extern "C" fn on_close(window: Rid, _d: *mut c_void) -> c_int {
    crate::views::workspace::save_state();
    // with a tray icon, closing hides: the agents keep running and the icon brings the window back
    let tray = TRAY.with(|t| t.borrow().0);
    if tray != R_INVALID_ID {
        Rwindow_hide(window);
        HIDDEN.with(|h| h.set(true));
        crate::views::toast("Neximus keeps running in the tray");
        return 0;
    }
    1
}

pub fn init() {
    unsafe { Rwindow_set_close_callback(app::window(), Some(on_close), std::ptr::null_mut()) };
    if unsafe { Rtray_is_supported() } == 0 {
        return;
    }
    let tray = unsafe { Rtray_create() };
    if tray == R_INVALID_ID {
        return;
    }
    let px = icon();
    unsafe {
        Rtray_set_icon(tray, px.as_ptr(), 32, 32);
        Rtray_set_tooltip(tray, cstr("Neximus Agent Coder").as_ptr());
        Rtray_set_clicked_callback(tray, Some(clicked), std::ptr::null_mut());
    }
    TRAY.with(|t| t.borrow_mut().0 = tray);
    rt::on("tray.show", show_window);
    rt::on_arg("tray.agent", |id, _| {
        show_window();
        crate::show_view("agents");
        crate::views::workspace::open(id, 0);
    });
    update();
}

/// Called with the agents' states (every half second): the tray's menu and tooltip, and the notifications.
pub fn update() {
    let agents = app::with(|a| a.agents.iter().map(|x| (x.id(), x.name())).collect::<Vec<_>>());
    let mut working = Vec::new();
    let mut waiting = Vec::new();
    let mut now: HashMap<String, &'static str> = HashMap::new();
    for (id, name) in &agents {
        let st = crate::views::workspace::status_label(id);
        now.insert(id.clone(), st);
        match st {
            "working" => working.push((id.clone(), name.clone())),
            "your turn" => waiting.push((id.clone(), name.clone())),
            _ => {}
        }
    }
    // notifications: working → your turn, and a CLI that ended with an error
    let focused = unsafe { Rwindow_is_active(app::window()) } != 0;
    LAST.with(|l| {
        let last = l.borrow();
        for (id, name) in &agents {
            let (before, after) = (last.get(id).copied().unwrap_or("stopped"), now[id]);
            if before != after {
                let ev = match after {
                    "working" => Some("agent.working"),
                    "your turn" => Some("agent.waiting"),
                    "exited" => Some("agent.exited"),
                    "stopped" => Some("agent.stopped"),
                    "running" if before == "stopped" || before == "exited" => Some("agent.started"),
                    _ => None,
                };
                if let Some(ev) = ev {
                    crate::plugins::event(ev, id);
                }
            }
            // (the phones are told always: the window's focus says nothing about them)
            if before == "working" && after == "your turn" {
                let (title, body) = (format!("{name} is waiting for you"), "It finished working and waits for your answer.");
                crate::server::notify::push("agent.waiting", &title, body, serde_json::json!({ "agentId": id }));
                if !focused {
                    notify(&title, body);
                }
            }
            if before != "exited" && after == "exited" && before != "stopped" {
                notify(&format!("{name} stopped"), "Its CLI exited.");
                crate::server::notify::push("agent.exited", &format!("{name} stopped"), "Its CLI exited.", serde_json::json!({ "agentId": id }));
            }
        }
    });
    LAST.with(|l| *l.borrow_mut() = now);

    let (tray, _, sig) = TRAY.with(|t| t.borrow().clone());
    if tray == R_INVALID_ID {
        return;
    }
    let signature = format!("{working:?}{waiting:?}");
    if signature == sig {
        return;
    }
    let tip = match (working.len(), waiting.len()) {
        (0, 0) => "Neximus Agent Coder".to_string(),
        (w, t) => format!("Neximus: {w} working, {t} waiting for you"),
    };
    unsafe {
        Rtray_set_tooltip(tray, cstr(&tip).as_ptr());
        let menu = Rwidget_create(R_WIDGET_MENU);
        let item = |text: &str, action: &str| {
            let i = Rmenu_add_item(menu, cstr(text).as_ptr());
            Rwidget_set_action(i, cstr(action).as_ptr());
        };
        item("Show Neximus", "tray.show");
        if !waiting.is_empty() {
            Rmenu_add_separator(menu);
            Rmenu_add_header(menu, cstr("Your turn").as_ptr());
            for (id, name) in &waiting {
                item(name, &format!("tray.agent:{id}"));
            }
        }
        if !working.is_empty() {
            Rmenu_add_separator(menu);
            Rmenu_add_header(menu, cstr("Working").as_ptr());
            for (id, name) in &working {
                item(name, &format!("tray.agent:{id}"));
            }
        }
        Rmenu_add_separator(menu);
        item("Quit Neximus (agents keep running)", "app.quit");
        Rtray_set_menu(tray, menu);
        // the menu before this one (the tray keeps only the id it is given: without this, one menu was left behind at
        // every change of an agent's state, for as long as the app runs)
        let old = TRAY.with(|t| std::mem::replace(&mut t.borrow_mut().1, menu));
        if old != R_INVALID_ID && old != menu && Rwidget_is_valid(old) != 0 {
            Rwidget_destroy(old);
        }
    }
    TRAY.with(|t| t.borrow_mut().2 = signature);
}

pub fn notify(title: &str, body: &str) {
    unsafe { Rnotification_show(cstr(title).as_ptr(), cstr(body).as_ptr(), R_NOTIFICATION_NORMAL) };
}
