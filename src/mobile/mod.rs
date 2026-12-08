//! The phone's own parts of the program, in the Android app (docs/mobile-port.md): the bridge to the app's Kotlin
//! (mobile/android_entry.c, NeximusActivity.kt), the pairing screen, this device's settings (notifications, app lock)
//! in Settings > Phone, what other apps share, and the targets of tapped notifications.
use crate::{app, rt, ui};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};

extern "C" {
    fn nx_java_call(method: *const c_char, json: *const c_char) -> *mut c_char;
    fn nx_java_free(p: *mut c_char);
}

/// Asks the app's Kotlin (NeximusActivity.call): its answer, or why not.
pub fn call(method: &str, args: Value) -> Result<Value, String> {
    let m = CString::new(method).map_err(|e| e.to_string())?;
    let j = CString::new(args.to_string()).map_err(|e| e.to_string())?;
    let p = unsafe { nx_java_call(m.as_ptr(), j.as_ptr()) };
    if p.is_null() {
        crate::android::log(&format!("call {method}: no answer from the app's Kotlin"));
        return Err("the app did not answer".into());
    }
    let text = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { nx_java_free(p) };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    match v.get("err").and_then(|e| e.as_str()) {
        Some(e) => {
            crate::android::log(&format!("call {method}: {e}"));
            Err(e.to_string())
        }
        None => Ok(v["ok"].clone()),
    }
}

/// An event of the app's Kotlin (any thread): handled on the app's thread.
#[no_mangle]
pub extern "C" fn nx_java_event(json: *const c_char) {
    if json.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    crate::android::log(&format!("event {}", v["event"].as_str().unwrap_or("?")));
    rt::post(move || on_event(&v));
}

thread_local! {
    static CONNECT: RefCell<Option<Rid>> = const { RefCell::new(None) };
    static BIOMETRIC: RefCell<Option<Box<dyn FnOnce(bool)>>> = const { RefCell::new(None) };
}

/// A widget by name: in the pairing dialog while it is open (a dialog's content is not in the window's tree), else
/// in the window.
fn w(name: &str) -> Rid {
    if let Some(c) = CONNECT.with(|c| *c.borrow()) {
        let found = ui::find(c, name);
        if found != R_INVALID_ID {
            return found;
        }
    }
    ui::find(app::window(), name)
}

/// At the end of the program's start (src/main.rs): the events can come now; without a server, the pairing screen.
pub fn start() {
    rt::on("mc.scan", || {
        set_busy("");
        if let Err(e) = call("scanQr", json!({})) {
            set_error(&e);
        }
    });
    rt::on("mc.login", login);
    rt::on("md.notify", save_notify);
    rt::on("md.lock", save_lock);
    rt::on("md.rescan", || {
        let _ = call("scanQr", json!({}));
    });
    rt::on("md.disconnect", disconnect);
    // the system Back key reaches Raven as Escape (with the keyboard up, Raven closes the keyboard instead): a dialog
    // or a menu closes with it as on the desktop (and the drawer, whose hook comes first); otherwise it is a step back
    crate::views::settings::local::widgets::add_hook(|e| {
        if e.type_ != R_EVENT_KEY_DOWN || e.key != R_KEY_ESCAPE || e.repeat != 0 || unsafe { Rwindow_has_popup(app::window()) } != 0 {
            return false;
        }
        rt::later(0.0, back);
        true
    });
    // (debug builds: frames drawn per 10 s and their cost, to watch the idle CPU)
    if cfg!(debug_assertions) {
        crate::android::log(&format!("started: the UI thread waited on the server: {}", crate::os::link::ui_stats()));
        let last = std::cell::Cell::new(0u64);
        rt::every(10.0, move || {
            let mut st: RFrameStats = unsafe { std::mem::zeroed() };
            unsafe { Rwindow_get_frame_stats(app::window(), &mut st) };
            crate::android::log(&format!("ui waited on the server: {}", crate::os::link::ui_stats()));
            crate::android::log(&format!("frames {} in 10 s · last: paint {:.1} ms, render {:.1} ms, {} widgets, {} draws, {} backdrops", st.frame_index - last.get(), st.paint_ms, st.render_ms, st.widget_count, st.draw_call_count, st.backdrop_count));
            last.set(st.frame_index);
            true
        });
    }
    let _ = call("ready", json!({}));
    check_update();
    if crate::os::link::get().is_none() {
        open_connect();
    }
}

/// Back: out of an agent's window, then to the Workspace, then the app goes to the background.
fn back() {
    if crate::views::workspace::open_agent().is_some() {
        crate::views::workspace::close();
    } else if app::with(|a| a.view != "agents") {
        crate::show_view("agents");
    } else {
        let _ = call("finish", json!({}));
    }
}

/// The APK the server offers (/api/meta "android"), when it is newer than this app: a message with a Download button
/// (a one-time link, opened in the phone's browser, which installs it; the same key updates this app).
fn check_update() {
    let Some(server) = saved() else { return };
    let (url, token) = (server["url"].as_str().unwrap_or("").to_string(), server["token"].as_str().unwrap_or("").to_string());
    let mine = call("deviceInfo", json!({})).ok().and_then(|v| v["versionCode"].as_i64()).unwrap_or(0);
    std::thread::spawn(move || {
        let Ok((200, meta)) = crate::os::link::http("GET", &url, "/api/meta", &Value::Null, Some(&token)) else { return };
        let offered = meta["android"]["versionCode"].as_i64().unwrap_or(0);
        if offered <= mine {
            return;
        }
        let version = meta["android"]["version"].as_str().unwrap_or("").to_string();
        rt::post(move || {
            crate::views::motion::toast_action(&format!("Neximus {version} is on the server"), "\u{f019}  Download", 30.0, move || {
                std::thread::spawn(move || {
                    let r = crate::os::link::http("POST", &url, "/api/devices/download-link", &json!({}), Some(&token));
                    rt::post(move || match r {
                        Ok((200, v)) => {
                            let link = format!("{}{}", url.trim_end_matches('/'), v["url"].as_str().unwrap_or(""));
                            match call("openUrl", json!({ "url": link })) {
                                Ok(_) => crate::views::toast("The download opens in the browser: install it from there."),
                                Err(e) => crate::views::toast_error(&e),
                            }
                        }
                        Ok((_, v)) => crate::views::toast_error(v["error"].as_str().unwrap_or("The server has no app to offer.")),
                        Err(e) => crate::views::toast_error(&e),
                    });
                });
            });
        });
    });
}

// ---------- events ----------

fn on_event(v: &Value) {
    let data = &v["data"];
    match v["event"].as_str().unwrap_or("") {
        "qr" => {
            if let Some(e) = data["error"].as_str() {
                set_error(e);
            } else if let Some(text) = data["text"].as_str() {
                pair_link(text);
            }
        }
        "link" => pair_link(data["url"].as_str().unwrap_or("")),
        "open" => open_target(data["target"].as_str().unwrap_or("")),
        "share" => share(data),
        // the app left the screen / came back: the UI's timers stop meanwhile (no wake-ups in the background)
        "stop" => crate::rt::set_paused(true),
        "resume" => crate::rt::set_paused(false),
        "biometric" => {
            let ok = data["ok"].as_bool() == Some(true);
            if let Some(f) = BIOMETRIC.with(|b| b.borrow_mut().take()) {
                f(ok);
            }
        }
        _ => {}
    }
}

/// A tapped notification: "view:<menu>", "agent:<id>", "vault:<request>".
fn open_target(target: &str) {
    if let Some(view) = target.strip_prefix("view:") {
        crate::show_view(view);
    } else if let Some(id) = target.strip_prefix("agent:") {
        crate::show_view("agents");
        crate::views::workspace::open(id, 0);
    } else if target.starts_with("vault:") {
        crate::show_view("vault");
    }
}

/// Fingerprint / face / PIN before something (a Vault value), when the user asked for it in This device.
pub fn confirm_identity(reason: &str, then: impl FnOnce(bool) + 'static) {
    let wanted = call("getLockSettings", json!({})).ok().and_then(|v| v["vaultBiometric"].as_bool()).unwrap_or(false);
    if !wanted {
        then(true);
        return;
    }
    BIOMETRIC.with(|b| *b.borrow_mut() = Some(Box::new(then)));
    if call("biometric", json!({ "reason": reason })).is_err() {
        if let Some(f) = BIOMETRIC.with(|b| b.borrow_mut().take()) {
            f(false);
        }
    }
}

// ---------- pairing ----------

fn open_connect() {
    if CONNECT.with(|c| c.borrow().is_some()) {
        return;
    }
    let content = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("mobile-connect.xml").to_string_lossy()).as_ptr()) };
    let name = call("deviceInfo", json!({})).ok().and_then(|v| v["name"].as_str().map(String::from)).unwrap_or_default();
    unsafe { Rdialog_open(app::window(), content, Some(connect_closed), std::ptr::null_mut()) };
    CONNECT.with(|c| *c.borrow_mut() = Some(content));
    ui::set_text(w("mc.foot"), &format!("Neximus {} · {name}", env!("CARGO_PKG_VERSION")));
}

unsafe extern "C" fn connect_closed(_c: Rid, _result: std::ffi::c_int, _d: *mut c_void) {
    CONNECT.with(|c| *c.borrow_mut() = None);
    // (no server yet: the pairing screen is the only way on)
    if crate::os::link::get().is_none() {
        rt::later(0.2, open_connect);
    }
}

fn set_busy(text: &str) {
    ui::set_text(w("mc.busy"), text);
    if !text.is_empty() {
        ui::set_text(w("mc.error"), "");
    }
}

fn set_error(text: &str) {
    ui::set_text(w("mc.busy"), "");
    ui::set_text(w("mc.error"), text);
    if CONNECT.with(|c| c.borrow().is_none()) && !text.is_empty() {
        crate::views::toast_error(text);
    }
}

fn query(url: &str, key: &str) -> String {
    let q = url.split_once('?').map(|x| x.1).unwrap_or("");
    for part in q.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == key {
                return percent_decode(v);
            }
        }
    }
    String::new()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `neximus://pair?u=<server>&c=<code>` from the QR or a link.
fn pair_link(text: &str) {
    let text = text.trim();
    if !text.starts_with("neximus://pair") {
        set_error("This QR code is not a Neximus pairing code. Scan the one in Settings > Phone (desktop) or Settings > Mobile app (web).");
        return;
    }
    let (url, code) = (query(text, "u"), query(text, "c"));
    if url.is_empty() || code.is_empty() {
        set_error("This pairing code is incomplete: make a new one.");
        return;
    }
    // a phone paired already says which token it has (its sha256): the same computer at a new address keeps it
    let replaces = saved().and_then(|s| s["token"].as_str().map(|t| crate::server::devices::token_hash(t)));
    let mut body = json!({ "code": code, "name": device_name() });
    if let Some(r) = replaces {
        body["replaces"] = json!(r);
    }
    exchange(url, "/api/devices/pair", body);
}

fn login() {
    let url = ui::input_text(w("mc.url")).trim().to_string();
    let pass = ui::input_text(w("mc.pass"));
    if url.is_empty() || pass.is_empty() {
        set_error("Type the server's address and its password.");
        return;
    }
    let url = if url.starts_with("http://") || url.starts_with("https://") { url } else { format!("https://{url}") };
    exchange(url, "/api/devices/login", json!({ "password": pass, "name": device_name() }));
}

fn device_name() -> String {
    call("deviceInfo", json!({})).ok().and_then(|v| v["name"].as_str().map(String::from)).unwrap_or_else(|| "Android phone".into())
}

/// Asks the server for a device token (off the UI thread); saves it and starts the app again with its server.
fn exchange(url: String, path: &'static str, body: Value) {
    set_busy("Connecting…");
    std::thread::spawn(move || {
        let r = crate::os::link::http_post(&url, path, &body, None);
        rt::post(move || match r {
            Ok((status, v)) if (200..300).contains(&status) => {
                let token = v["token"].as_str().unwrap_or("");
                if !token.starts_with("nxd_") {
                    set_error("This address did not answer like a Neximus server. Check it.");
                    return;
                }
                let server = json!({
                    "url": url.trim_end_matches('/'),
                    "token": token,
                    "deviceId": v["device"]["id"],
                    "deviceName": v["device"]["name"],
                });
                if let Err(e) = save(&server) {
                    set_error(&e);
                    return;
                }
                set_busy("Connected. Starting…");
                let _ = call("configure", json!({ "url": server["url"], "token": token, "deviceId": server["deviceId"], "deviceName": server["deviceName"] }));
                restart();
            }
            Ok((404 | 405, _)) => set_error("This server does not know the app yet: update Neximus on the server."),
            Ok((429, v)) => set_error(v["error"].as_str().unwrap_or("Too many tries: wait a minute and try again.")),
            Ok((_, v)) => set_error(v["error"].as_str().unwrap_or(if path.ends_with("login") { "Wrong password." } else { "This code is not valid any more: make a new QR." })),
            Err(_) => set_error("The server cannot be reached. Check the address, that the phone is online, and that Neximus runs there."),
        });
    });
}

fn server_file() -> std::path::PathBuf {
    crate::store::data_dir().join("server.json")
}

fn saved() -> Option<Value> {
    std::fs::read_to_string(server_file()).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn save(v: &Value) -> Result<(), String> {
    std::fs::write(server_file(), serde_json::to_string_pretty(v).unwrap_or_default()).map_err(|e| e.to_string())
}

/// The app again from the start (another server: its environment, its store, its daemon).
fn restart() {
    rt::later(0.4, || {
        let _ = call("restart", json!({}));
    });
}

fn disconnect() {
    if !ui::confirm(app::window(), "Disconnect", "Forget this server and its key? The agents keep running on the server. To use it again, pair the phone again.") {
        return;
    }
    // the server revokes the key too, so that a lost phone's key cannot come back
    if let Some(s) = saved() {
        let (url, token, id) = (s["url"].as_str().unwrap_or("").to_string(), s["token"].as_str().unwrap_or("").to_string(), s["deviceId"].as_str().unwrap_or("").to_string());
        let _ = std::thread::spawn(move || {
            let _ = crate::os::link::http("DELETE", &url, &format!("/api/devices/{id}"), &json!({}), Some(&token));
        })
        .join();
    }
    let _ = std::fs::remove_file(server_file());
    let _ = call("configure", json!({ "url": "" }));
    restart();
}

// ---------- this device (Settings > Phone) ----------

const KINDS: &[(&str, &str)] = &[
    ("agent.waiting", "An agent waits for you"),
    ("agent.exited", "An agent ended"),
    ("agent.limit", "An account reached its limit"),
    ("vault.request", "Vault requests"),
    ("guard", "Guard"),
    ("monitor", "Monitor alerts"),
    ("publish", "Publish runs"),
    ("tasks", "Background tasks"),
];
const AFTER: &[(i64, &str)] = &[(0, "at once"), (30, "30 seconds"), (60, "1 minute"), (300, "5 minutes")];

/// The card of this device, at the top of Settings > Phone.
pub fn device_card(host: Rid) {
    let card = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("mobile-device.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_insert_child(host, card, 0) };
    let kinds = w("md.kinds");
    for (k, label) in KINDS {
        ui::add_xml(kinds, &format!(r#"<Checkbox Name="md.kind.{k}" Text="{}" OnChanged="md.notify"/>"#, ui::esc(label)));
    }
    let after = w("md.after");
    for (_, label) in AFTER {
        unsafe { Rcombo_box_add_item(after, cstr(label).as_ptr()) };
    }
    crate::views::devtoys::on_combo(after, |_| save_lock());
    refresh_device();
}

fn set_check(name: &str, on: bool) {
    unsafe { Rcheckbox_set_checked(w(name), on as i32) };
}

fn checked(name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(w(name)) != 0 }
}

fn refresh_device() {
    let server = saved().map(|s| format!("Paired with {} as {}.", s["url"].as_str().unwrap_or(""), s["deviceName"].as_str().unwrap_or(""))).unwrap_or_default();
    ui::set_text(w("md.server"), &server);
    if let Ok(n) = call("getNotifySettings", json!({})) {
        set_check("md.notify", n["enabled"].as_bool().unwrap_or(true));
        set_check("md.background", n["background"].as_bool().unwrap_or(true));
        for (k, _) in KINDS {
            set_check(&format!("md.kind.{k}"), n["kinds"][*k].as_bool().unwrap_or(true));
        }
    }
    if let Ok(l) = call("getLockSettings", json!({})) {
        set_check("md.lock", l["appLock"].as_bool().unwrap_or(false));
        set_check("md.vault", l["vaultBiometric"].as_bool().unwrap_or(false));
        let after = l["lockAfterSeconds"].as_i64().unwrap_or(60);
        let i = AFTER.iter().position(|a| a.0 == after).unwrap_or(2);
        unsafe { Rcombo_box_set_selected(w("md.after"), i as i32) };
        if l["available"].as_bool() == Some(false) {
            ui::set_text(w("md.error"), "This phone has no fingerprint, face or screen lock set up: the app lock needs one.");
        }
    }
}

fn save_notify() {
    let kinds: serde_json::Map<String, Value> = KINDS.iter().map(|(k, _)| (k.to_string(), json!(checked(&format!("md.kind.{k}"))))).collect();
    let s = json!({ "enabled": checked("md.notify"), "background": checked("md.background"), "kinds": kinds });
    if let Err(e) = call("setNotifySettings", s) {
        ui::set_text(w("md.error"), &e);
    }
}

fn save_lock() {
    let i = unsafe { Rcombo_box_get_selected(w("md.after")) }.max(0) as usize;
    let s = json!({ "appLock": checked("md.lock"), "lockAfterSeconds": AFTER.get(i).map(|a| a.0).unwrap_or(60), "vaultBiometric": checked("md.vault") });
    if let Err(e) = call("setLockSettings", s) {
        ui::set_text(w("md.error"), &e);
    }
}

// ---------- what other apps share ----------

/// Text or files shared to Neximus: to an agent (typed into its CLI, files copied into its folder) or into a note.
fn share(data: &Value) {
    let text = data["text"].as_str().unwrap_or("").to_string();
    let files: Vec<(String, String)> = data["files"].as_array().map(|a| a.iter().map(|f| (f["name"].as_str().unwrap_or("file").to_string(), f["path"].as_str().unwrap_or("").to_string())).collect()).unwrap_or_default();
    let agents: Vec<(String, String, String)> = app::with(|a| a.agents.iter().map(|g| (g.id(), g.name(), g.folder())).collect());
    if agents.is_empty() {
        crate::views::toast_error("Shared to Neximus: no agent to give it to yet.");
        return;
    }
    let mut items: Vec<(String, String)> = agents.iter().map(|(id, name, _)| (format!("To {name}"), format!("mobile.share-to:{id}"))).collect();
    items.push(("Cancel".into(), String::new()));
    SHARED.with(|s| *s.borrow_mut() = Some((text, files)));
    let refs: Vec<(&str, String)> = items.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
    rt::on_arg("mobile.share-to", |id, _| share_to(id));
    ui::context_menu(app::window(), 40.0, 120.0, &refs);
}

thread_local! {
    static SHARED: RefCell<Option<(String, Vec<(String, String)>)>> = const { RefCell::new(None) };
}

fn share_to(agent_id: &str) {
    let Some((text, files)) = SHARED.with(|s| s.borrow_mut().take()) else { return };
    let folder = app::with(|a| a.agent(agent_id).map(|g| g.folder())).unwrap_or_default();
    let agent_id = agent_id.to_string();
    std::thread::spawn(move || {
        let mut names = Vec::new();
        for (name, path) in &files {
            let target = std::path::Path::new(&folder).join(name);
            if let Ok(bytes) = std::fs::read(path) {
                if crate::os::fs::write(&target, bytes).is_ok() {
                    names.push(name.clone());
                }
            }
        }
        rt::post(move || {
            let mut line = text.clone();
            for n in &names {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(&format!("@{n}"));
            }
            crate::show_view("agents");
            crate::views::workspace::open(&agent_id, 0);
            if let Some(s) = app::with(|a| a.manager.sessions.get(&agent_id).cloned()) {
                s.write(line.as_bytes());
            }
            crate::views::toast(&format!("Shared to the agent{}", if names.is_empty() { String::new() } else { format!(": {} file(s) in its folder", names.len()) }));
        });
    });
}
