//! Neximus Agent Coder, native: Rust with the Raven GUI library (vendor/raven). The old Electron app is in legacy/.
#[allow(unused_imports)]
use crate::os::NxPath;
// first: on Android its `thread_local!` replaces std's in every module after it (see src/tls.rs)
#[macro_use]
mod tls;
mod agents;
#[cfg(all(target_os = "android", nx_mobile))]
mod android;
#[cfg(all(target_os = "android", nx_mobile))]
mod mobile;
mod app;
mod cleaner;
mod desktop;
mod guard;
mod history;
mod hotkey;
mod instance;
mod os;
mod plugins;
mod remote;
mod rt;
mod secrets;
mod server;
mod sudo;
mod vault;
mod sync;
mod sshhelp;
mod store;
mod tasks;
mod term;
mod tray;
mod update;
mod ui;
mod version;
mod views;

use raven::*;
use std::path::PathBuf;
use store::Store;

/// The menus of the rail, in the order of legacy/public/index.html: (key, title, main action).
pub const VIEWS: &[(&str, &str, &str)] = &[
    ("agents", "Workspace", "+ Add agent"),
    ("konsole", "Konsole", "+ New tab"),
    ("accounts", "Accounts", "+ Add account"),
    ("ssh", "SSH", "+ Add server"),
    ("keys", "SSH Keys", "+ New key"),
    ("files", "Files", ""),
    ("docker", "Docker", ""),
    ("podman", "Podman", ""),
    ("publish", "Publish", "+ New flow"),
    ("sql", "SQL", "+ New connection"),
    ("git", "Git", "+ Add repository"),
    ("notes", "Notes", "+ New note"),
    ("services", "Services", ""),
    ("cron", "Cron Jobs", "+ New job"),
    ("firewall", "Firewall", "+ Add rule"),
    ("proxy", "Proxy", "+ Add host"),
    ("sites", "Sites", "+ New site"),
    ("monitor", "Monitor", ""),
    ("settings", "Settings", ""),
    ("tools", "Tools", ""),
    ("vms", "Virtual machines", "+ New VM"),
    ("help", "Help", ""),
    ("api", "API", "+ New request"),
    ("code", "Code", ""),
    ("debug", "Debug", "+ New configuration"),
    ("quality", "Quality", ""),
    ("k8s", "Kubernetes", "+ Apply YAML"),
    ("devtoys", "DevToys", ""),
    ("nosql", "Redis & MongoDB", "+ New connection"),
    ("access", "Remote Access", "+ New tunnel"),
    ("vault", "Vault", "+ New item"),
    ("tasks", "Background tasks", ""),
    ("cleaner", "Build cleaner", "+ New preset"),
];

/// The folder of ui/: share/neximus/ui next to the binary in the AppImage, the source folder when run with cargo.
pub fn ui_dir() -> PathBuf {
    // (the Android app: its files folder, src/android.rs)
    if let Some(dir) = std::env::var_os("NEXIMUS_UI_DIR").map(PathBuf::from).filter(|d| d.join("main.xml").nx_exists()) {
        return dir;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let candidates = [exe.parent().map(|d| d.join("../share/neximus/ui")), Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))];
    for dir in candidates.into_iter().flatten() {
        if dir.join("main.xml").nx_exists() {
            return dir.canonicalize().unwrap_or(dir);
        }
    }
    PathBuf::from("ui")
}

/// Light / Dark / System (the Electron app kept it per browser; here in the settings).
pub fn apply_theme(mode: &str) {
    let dark = match mode {
        "light" => false,
        "dark" => true,
        _ => system_prefers_dark(),
    };
    ui::set_app_dark(dark);
    unsafe {
        Rtheme_use(cstr(if dark { "NeximusDark" } else { "NeximusLight" }).as_ptr());
        Rtheme_set_font(ui_font());
    }
}

/// Inter, as the Electron app; what it lacks (icons, box drawing, symbols) comes from JetBrains Mono Nerd Font, then
/// the system's symbol fonts.
pub fn ui_font() -> Rid {
    thread_local! {
        static FONT: std::cell::Cell<Rid> = const { std::cell::Cell::new(R_INVALID_ID) };
    }
    FONT.with(|f| {
        if f.get() != R_INVALID_ID {
            return f.get();
        }
        let dir = ui_dir().join("fonts");
        let load = |n: &str| unsafe { Rfont_create_from_file(cstr(&dir.join(n).to_string_lossy()).as_ptr()) };
        let inter = load("Inter-Medium.ttf");
        let font = if inter == R_INVALID_ID { unsafe { Rfont_get_default() } } else { inter };
        let icons = load("JetBrainsMono-Regular.ttf");
        unsafe {
            if icons != R_INVALID_ID {
                Rfont_set_fallback(font, icons);
                if let Some(sym) = ui::font_file("Noto Sans Symbols 2") {
                    let s = Rfont_create_from_file(cstr(&sym).as_ptr());
                    if s != R_INVALID_ID {
                        Rfont_set_fallback(icons, s);
                    }
                }
            }
        }
        f.set(font);
        font
    })
}

fn system_prefers_dark() -> bool {
    crate::os::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .map(|o| !String::from_utf8_lossy(&o.stdout).contains("light"))
        .unwrap_or(true)
}

pub fn show_view(key: &str) {
    let Some(&(_, title, action)) = VIEWS.iter().find(|v| v.0 == key) else { return };
    let window = app::window();
    app::with(|a| a.view = key.to_string());
    ui::set_text(ui::find(window, "view.title"), title);
    let button = ui::find(window, "view.action");
    ui::set_text(button, action);
    ui::visible(button, !action.is_empty());
    let index = VIEWS.iter().position(|v| v.0 == key).unwrap_or(0);
    unsafe { Rswitcher_set_index(ui::find(window, "views"), index as i32) };
    ui::visible(ui::find(window, "counters"), key == "agents");
    views::rail::changed();
    views::workspace::crumb();
    let tools = ui::find(window, "view.toolbar");
    views::responsive::unfold_topbar();
    ui::clear(tools);
    views::responsive::apply_topbar();
    if key != "agents" {
        views::show_menu(key);
    }
    for (k, _, _) in VIEWS {
        let b = ui::find(window, &format!("nav.{k}"));
        if b != R_INVALID_ID {
            unsafe {
                if *k == key {
                    Rwidget_add_class(b, cstr("selected").as_ptr());
                } else {
                    Rwidget_remove_class(b, cstr("selected").as_ptr());
                }
            }
        }
    }
}

unsafe extern "C" fn raven_error(code: RError, severity: RSeverity, detail: *const std::os::raw::c_char) {
    eprintln!("raven: {} ({code}, severity {severity})", text(detail));
}

/// `--check-secrets`: how many saved passwords this key opens (prints counts only, never a value).
fn check_secrets() {
    let store = Store::open().expect("data");
    let (mut ok, mut bad) = (0, 0);
    fn walk(v: &serde_json::Value, ok: &mut i32, bad: &mut i32) {
        match v {
            serde_json::Value::String(s) if s.starts_with("nx1:") => {
                if secrets::unprotect(s).is_ok() { *ok += 1 } else { *bad += 1 }
            }
            serde_json::Value::Object(m) => m.values().for_each(|x| walk(x, ok, bad)),
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, ok, bad)),
            _ => {}
        }
    }
    for c in ["servers", "databases", "accounts", "flows", "notes", "konsole"] {
        for item in store.items(c) {
            walk(&item, &mut ok, &mut bad);
        }
    }
    println!("secrets: {ok} opened, {bad} not");
}

fn main() {
    // before anything else (threads, children): the compositor's activation token leaves the environment
    instance::take_activation_token();
    // the root helper of the guard (run by pkexec): nothing else of the app starts
    if std::env::args().nth(1).as_deref() == Some("--guard-helper") {
        std::process::exit(guard::helper_main());
    }
    // the secret scan of the Quality menu's pre-commit hook: `neximus --scan-secrets [--staged | --history] [folder]`
    if let Some(i) = std::env::args().position(|a| a == "--scan-secrets") {
        let rest: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(views::quality::scan_cli(&rest));
    }
    if std::env::args().any(|a| a == "--check-secrets") {
        return check_secrets();
    }
    if std::env::args().any(|a| a == "--pty-daemon") {
        return term::daemon::run_daemon();
    }
    // a scheduled SQL task (backup, compare, transfer) started by its systemd --user timer
    if let Some(i) = std::env::args().position(|a| a == "--sql-job") {
        let id = std::env::args().nth(i + 1).unwrap_or_default();
        std::process::exit(views::sql::sqlcore::tasks::run_job_cli(&id));
    }
    // a scheduled run of a Build cleaner preset, started by its systemd --user timer
    if let Some(i) = std::env::args().position(|a| a == "--clean-job") {
        let id = std::env::args().nth(i + 1).unwrap_or_default();
        std::process::exit(cleaner::schedule::run_job_cli(&id));
    }
    // what the Build cleaner would delete, printed (never deletes): `neximus --clean-preview ROOT [--days N] [--kinds a,b]`
    if let Some(i) = std::env::args().position(|a| a == "--clean-preview") {
        let rest: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(cleaner::preview_cli(&rest));
    }
    // a sync run without the window: `neximus --sync [now|pull|push|status]`
    if let Some(i) = std::env::args().position(|a| a == "--sync") {
        let arg = std::env::args().nth(i + 1).unwrap_or_default();
        std::process::exit(sync::run_cli(&arg));
    }
    // the web version's admin password: `neximus --set-password` (asks), or `... < file`
    if std::env::args().any(|a| a == "--set-password") {
        std::process::exit(server::set_password_cli());
    }
    // nx-vault in an agent's terminal: `neximus --vault get NAME [--field F] | list`
    if let Some(i) = std::env::args().position(|a| a == "--vault") {
        let rest: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(vault::access::cli(&rest));
    }
    // the AVD backend without a UI, printing JSON (development, live tests): `neximus --avd COMMAND …`
    if let Some(i) = std::env::args().position(|a| a == "--avd") {
        let rest: Vec<String> = std::env::args().skip(i + 1).collect();
        std::process::exit(views::vms::vmcore::avd::cli::run(&rest));
    }
    // the projects folders (the server's installer): `neximus --projects "work=/srv/work;home=/srv/home"`
    if let Some(i) = std::env::args().position(|a| a == "--projects") {
        std::process::exit(sync::projects::set_cli(&std::env::args().nth(i + 1).unwrap_or_default()));
    }
    // the web version: the app without a window, serving its pages (`neximus --serve [--port N] [--bind ADDR]`)
    let serve = std::env::args().any(|a| a == "--serve");
    let arg_after = |flag: &str| std::env::args().skip_while(|a| a != flag).nth(1);
    let headless = std::env::args().any(|a| a == "--test") || serve;
    // what runs for good (not in a check with --test): the agents of the daemon, the watchers
    // development hook for screenshots without a screen: NEXIMUS_OFFSCREEN=WIDTHxHEIGHT draws the window with Vulkan
    // into a headless surface (no window opens on the desktop, no tray icon, no watchers); NEXIMUS_INPUT's
    // "snap:FILE.ppm" saves its pixels
    let offscreen: Option<(i32, i32)> = std::env::var("NEXIMUS_OFFSCREEN").ok().filter(|_| !headless).and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
    });
    let live = !std::env::args().any(|a| a == "--test") && offscreen.is_none();
    // the Android app (src/android.rs): the machine is the paired server, which does the background work itself
    // (monitor, accounts' limits, Publish triggers, agents' autostart...); the phone only shows and asks
    let phone = cfg!(target_os = "android");
    // one Neximus per user: a second start hands its request over (a desktop hotkey runs `neximus --palette`)
    if !headless && offscreen.is_none() && !phone && instance::hand_over() {
        return;
    }
    unsafe {
        let mut desc: RInitDesc = std::mem::zeroed();
        let app_name = cstr("Neximus Agent Coder");
        desc.app_name = app_name.as_ptr();
        desc.backend = if headless { R_BACKEND_NULL } else { R_BACKEND_VULKAN };
        desc.headless = (headless || offscreen.is_some()) as i32;
        if Rinit_ex(&desc) == 0 {
            eprintln!("neximus: Raven could not start (is a Vulkan driver installed?)");
            std::process::exit(1);
        }
        if std::env::var("NEXIMUS_DEV").is_err() {
            Rxml_set_live_reload(0);
        }
    }
    rt::init();
    unsafe { Rerror_set_callback(Some(raven_error)) };
    let dir = ui_dir();
    unsafe {
        Rxml_set_base_path(cstr(&dir.to_string_lossy()).as_ptr());
        Rtheme_load(cstr(&dir.join("themes/neximus-dark.xml").to_string_lossy()).as_ptr());
        Rtheme_load(cstr(&dir.join("themes/neximus-light.xml").to_string_lossy()).as_ptr());
    }
    let store = match Store::open() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("neximus: cannot open the data in {}: {e}", store::data_dir().display());
            std::process::exit(1);
        }
    };
    let theme = store.setting("nativeTheme").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "system".into());
    apply_theme(&theme);
    let term_theme = store.setting("terminalTheme").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "auto".into());
    let term_size = store.setting("terminalFontSize").and_then(|v| v.as_f64()).unwrap_or(14.0) as f32;
    term::view::set_settings(if term_theme == "neximus" { "auto" } else { &term_theme }, term_size);
    let term_font = store.setting("terminalFont").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    term::view::set_font(&views::settings::font_family(&term_font));

    let window = unsafe { Rwindow_create_from_xml_file(cstr(&dir.join("main.xml").to_string_lossy()).as_ptr()) };
    if let Some((w, h)) = offscreen {
        unsafe { Rwindow_set_size(window, w, h) };
    }
    app::set(app::App { window, store, agents: Vec::new(), manager: agents::Manager::new(), theme, view: "agents".into() });
    // (once: the agents of before home accounts follow their CLI's default account)
    app::with(|a| views::settings::local::accounts::migrate_agent_accounts(&a.store));
    app::with(|a| a.reload_agents());
    // a change that could not be written is shown (at the next frame: the store is in use when it is found out)
    store::on_write_error(|message| rt::post(move || views::toast_error(&message)));
    // the agents that kept running in the terminal daemon while the app was closed
    let keep = app::with(|a| a.store.setting("keepAgentsRunning").and_then(|v| v.as_bool()).unwrap_or(true));
    // (the phone always uses the server's daemon: every terminal of it lives there)
    if (keep || phone) && live {
        for (id, _meta, session) in term::remote::init(120, 32) {
            if let Some(agent_id) = id.strip_prefix("agent:") {
                // recorded from here on, like a session started now (Search history and Recordings would otherwise
                // miss everything an agent prints after the app was opened again)
                let name = app::with(|a| a.agent(agent_id).map(|x| x.name())).unwrap_or_default();
                // (the server records its agents itself: not twice from the phone)
                if !phone {
                    session.start_recording(&history::new_recording_path(agent_id), &name);
                }
                // (and with the account it was on, so that its usage limit is watched for again)
                app::with(|a| {
                    if let Some(g) = a.agent(agent_id) {
                        let cli = _meta["kind"].as_str().filter(|k| !k.is_empty()).map(String::from).unwrap_or_else(|| g.kind());
                        views::settings::local::accounts::agent_adopted(&a.store, &g.0, &cli);
                    }
                });
                app::with(|a| a.manager.sessions.insert(agent_id.to_string(), session));
            } else if id.starts_with("shell:") {
                views::workspace::adopt_shell(&id, &_meta, session);
            }
        }
    }

    views::init();
    // the Vault: its login rows in the other menus' dialogs; on the desktop (not --serve, where the web pages ask) the
    // dialog that asks the user when an agent wants a value
    views::vault::init(!serve);
    views::workspace::init();
    sync::ui::init();
    if live && !phone {
        // these run from the start, as on the Electron app's server: the monitor and its alerts, the usage-limit
        // watcher of the accounts, the triggers of the Publish flows
        views::monitor::init();
        views::accounts::init();
        views::publish::init();
        views::devtoys::start_tracking();
        // the agents' nx-vault requests
        vault::access::start();
    } else if offscreen.is_some() {
        // (scripted checks of the Vault's dialog for an agent's request)
        vault::access::start();
    }
    // Settings > Phone: its action, and the server for paired phones when it was left on (not in the web version,
    // a server itself, nor in the headless check)
    views::phone::init(!serve && !headless && !phone);
    views::popout::init();
    views::rail::init();
    views::responsive::init();
    views::plugins::init();
    rt::on("aw.popout", || {
        if let Some(id) = views::workspace::open_agent() {
            views::popout::pop_out(&id);
        }
    });
    show_view("agents");

    for (key, _, _) in VIEWS {
        let key = key.to_string();
        rt::on(&format!("nav.{key}"), move || show_view(&key));
    }
    rt::on("theme.cycle", || {
        let mode = app::with(|a| {
            a.theme = match a.theme.as_str() { "system" => "light", "light" => "dark", _ => "system" }.to_string();
            a.store.set_setting("nativeTheme", &serde_json::Value::String(a.theme.clone()));
            a.theme.clone()
        });
        apply_theme(&mode);
        views::toast(&format!("Theme: {}", match mode.as_str() { "light" => "Light", "dark" => "Dark", _ => "System" }));
        if let Some(t) = views::workspace::terminal() {
            t.repaint();
        }
    });
    rt::on("view.action", || {
        let view = app::with(|a| a.view.clone());
        views::menu_action(&view);
    });
    rt::on("editor.save-shortcut", || {
        if app::with(|a| a.view == "api") {
            views::api::save_shortcut();
        } else {
            views::workspace::save_active();
        }
    });
    // Ctrl+P: Go to file; in a terminal it stays the shell's "previous command" (^P)
    rt::on("files.find-focus", || {
        if let Some(t) = term::view::focused_in(app::window()) {
            if let Some(s) = t.session() {
                s.write(&[0x10]);
            }
            return;
        }
        views::workspace::focus_find();
    });
    if !headless && offscreen.is_none() && !phone {
        tray::init();
        instance::listen(|req| {
            tray::show_window();
            match req.split_once(' ') {
                Some(("open", id)) => {
                    show_view("agents");
                    views::workspace::open(id, 0);
                }
                _ if req == "palette" => views::palette::open(),
                _ => {}
            }
        });
    }
    rt::on("palette.open", views::palette::open);
    rt::on("palette.add-agent", || views::agent_dialog::open(None));
    rt::on_arg("history.search", |id, _| views::history::open_search(if id.is_empty() { None } else { Some(id.to_string()) }));
    rt::on_arg("history.recordings", |id, _| views::history::open_recordings(if id.is_empty() { None } else { Some(id.to_string()) }));
    if !headless && offscreen.is_none() && !phone {
        views::popout::restore_layout();
        // the layout is saved as it changes (every few seconds) and when the app quits
        rt::every(5.0, || {
            views::popout::save_layout();
            true
        });
    }
    if instance::request() == "palette" && !headless {
        rt::later(0.3, views::palette::open);
    }
    rt::every(0.5, || {
        views::workspace::tick();
        tray::update();
        views::rail::refresh_badges();
        guard::view::apply_badge();
        true
    });
    if !phone {
        views::workspace::autostart();
        views::vms::autostart();
    }
    if !phone {
        views::help::first_start();
    }
    // the pet (Settings > Virtual pet), once the window shows
    if !headless && !phone {
        rt::later(0.8, views::pet::init);
    }
    // the Android app: its Kotlin's events, the pairing screen when there is no server yet (src/mobile/mod.rs)
    #[cfg(all(target_os = "android", nx_mobile))]
    mobile::start();
    // file and folder pickers inside the window (Raven's browser): a zenity window may open out of sight under a
    // tiling window manager, and the dialog that asked for it then seems to do nothing
    unsafe { Rfile_dialog_set_default_flags(R_FILE_DIALOG_RAVEN as i32) };
    // the agent's window that was open when the app was closed comes back as it was (not for scripted checks)
    if !headless {
        views::workspace::restore_last(std::env::var("NEXIMUS_OPEN").is_err());
    }
    // development hooks for scripted checks: open an agent, type into its CLI, open a file
    if let Ok(id) = std::env::var("NEXIMUS_OPEN") {
        views::workspace::open(&id, std::env::var("NEXIMUS_OPEN_TAB").ok().and_then(|t| t.parse().ok()).unwrap_or(0));
        if let Ok(text) = std::env::var("NEXIMUS_TYPE") {
            rt::later(1.5, move || {
                if let Some(s) = views::workspace::terminal().and_then(|t| t.session()) {
                    s.write(text.replace("\\n", "\r").as_bytes());
                }
            });
        }
        if std::env::var("NEXIMUS_SHELL").is_ok() {
            views::workspace::new_shell(&id, "");
        }
        if std::env::var("NEXIMUS_POP").is_ok() {
            views::popout::pop_out(&id);
        }
        if let Ok(file) = std::env::var("NEXIMUS_FILE") {
            views::workspace::open_file(&file);
        }
    }

    if let Ok(view) = std::env::var("NEXIMUS_VIEW") {
        show_view(&view);
    }
    // development hook for scripted screenshots: fire actions (comma-separated, e.g. "rail.toggle") after a moment
    if let Ok(actions) = std::env::var("NEXIMUS_ACTIONS") {
        let at = std::env::var("NEXIMUS_ACTIONS_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
        rt::later(at, move || {
            eprintln!("neximus: firing {actions} at width {}", views::responsive::width());
            for a in actions.split(',').filter(|a| !a.is_empty()) {
                unsafe { Raction_fire(cstr(a).as_ptr(), R_INVALID_ID) };
            }
        });
    }
    // and input, after the actions: "click:X:Y" (logical pixels; "drag:X:Y:X2:Y2" holds the button between them),
    // "type:TEXT", "key:NAME" (Enter, Down, End...) separated by ";" (NEXIMUS_INPUT_AT seconds, default 4.5)
    if let Ok(spec) = std::env::var("NEXIMUS_INPUT") {
        let at = std::env::var("NEXIMUS_INPUT_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(4.5);
        rt::later(at, move || input_steps(spec.split(';').filter(|s| !s.is_empty()).map(String::from).collect()));
    }
    // and scroll a ScrollBox to a point of its content ("name:y", e.g. "gd.scroll:1200")
    if let Ok(spec) = std::env::var("NEXIMUS_SCROLL") {
        let at = std::env::var("NEXIMUS_ACTIONS_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
        rt::later(at, move || {
            if let Some((name, y)) = spec.rsplit_once(':') {
                let sb = ui::find(app::window(), name);
                unsafe { Rscroll_box_set_offset(sb, 0.0, y.parse().unwrap_or(0.0)) };
            }
        });
    }
    if serve {
        let port = arg_after("--port").and_then(|p| p.parse().ok()).or_else(|| std::env::var("NEXIMUS_PORT").ok().and_then(|p| p.parse().ok())).unwrap_or(4777);
        let bind = arg_after("--bind").or_else(|| std::env::var("NEXIMUS_BIND").ok()).unwrap_or_else(|| "127.0.0.1".into());
        if let Err(e) = server::start(&bind, port) {
            eprintln!("neximus: {e}");
            unsafe { Rshutdown() };
            std::process::exit(1);
        }
        // the app's thread: its tasks (the web server's calls among them) and timers, until it is asked to quit
        unsafe {
            while Rwait_frame(-1.0) != 0 {}
            Rshutdown();
        }
        return;
    }
    if headless {
        unsafe { Rdraw_frame() };
        unsafe { Rdraw_frame() };
        println!("neximus: {} agents, ok", app::with(|a| a.agents.len()));
        unsafe { Rshutdown() };
        return;
    }
    unsafe {
        while Rwait_frame(-1.0) != 0 {}
    }
    if !headless {
        views::workspace::save_state(); // the agent's window as it was left
    }
    guard::on_app_exit();
    // the CLIs started here end with the app; those in the terminal daemon keep running, unless
    // Settings > "Keep agents running" was switched off while the app ran
    let keep = app::with(|a| a.store.setting("keepAgentsRunning").and_then(|v| v.as_bool()).unwrap_or(true));
    if !keep {
        term::remote::stop_all();
    }
    server::desktop_tunnel::stop();
    server::desktop::stop();
    views::code::shutdown_servers();
    views::k8s::shutdown();
    views::debug::shutdown();
    app::with(|a| {
        let ids: Vec<String> = a.manager.sessions.iter().filter(|(_, s)| !s.is_remote()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            a.manager.stop(&id);
        }
    });
    unsafe { Rshutdown() };
}

/// The steps of NEXIMUS_INPUT (scripted checks): "click:X:Y", "move:X:Y", "drag:X:Y:X2:Y2", "type:TEXT",
/// "slow:TEXT" (one character every 150 ms, ⏎ = Enter), "key:NAME[:ctrl+shift]", "rclick:X:Y", "drop:X:Y:PATHS"
/// (files dropped from the desktop, comma-separated), "snap:FILE.ppm" (the window's pixels), and "wait:SECONDS" which runs the
/// steps after it that much later (once the program answered).
fn input_steps(steps: Vec<String>) {
    let win = app::window();
    for (n, step) in steps.iter().enumerate() {
        if let Some(secs) = step.strip_prefix("wait:") {
            let rest: Vec<String> = steps[n + 1..].to_vec();
            rt::later(secs.parse().unwrap_or(1.0), move || input_steps(rest));
            return;
        }
        let step = step.as_str();
        let parts: Vec<&str> = step.split(':').collect();
        let num = |i: usize| parts.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        unsafe {
            match parts[0] {
                "click" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                }
                "rclick" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 1);
                    Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 0);
                }
                // files dropped from the desktop: "drop:X:Y:/path/a,/path/b"
                "drop" => {
                    let list: Vec<std::ffi::CString> = parts.get(3..).map(|p| p.join(":")).unwrap_or_default().split(',').map(cstr).collect();
                    let ptrs: Vec<*const std::os::raw::c_char> = list.iter().map(|c| c.as_ptr()).collect();
                    Rwindow_inject_drag(win, num(1), num(2), 1);
                    Rwindow_inject_drop(win, num(1), num(2), ptrs.as_ptr(), ptrs.len() as i32, std::ptr::null());
                }
                // the window's own pixels to a PPM file (scripted checks, whatever covers the window on screen)
                "snap" => {
                    let path = parts.get(1..).map(|p| p.join(":")).unwrap_or_default();
                    let (mut w, mut h) = (0, 0);
                    let px = Rwindow_capture(win, &mut w, &mut h);
                    if !px.is_null() && w > 0 && h > 0 {
                        let rgba = std::slice::from_raw_parts(px, (w * h * 4) as usize);
                        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
                        for p in rgba.chunks_exact(4) {
                            out.extend_from_slice(&p[..3]);
                        }
                        let _ = crate::os::fs::write(&path, out);
                        Rpixels_free(px);
                    }
                }
                // the mouse wheel over a point: "wheel:X:Y:DY" (DY < 0 scrolls down)
                "wheel" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_wheel(win, 0.0, num(3));
                }
                // an action, as a button would fire it: "action:agent.open:ID"
                // (on the next tick: an action that opens a modal dialog must not hold the steps after it)
                "action" => {
                    let name = step[7..].to_string();
                    rt::later(0.0, move || Raction_fire(cstr(&name).as_ptr(), R_INVALID_ID));
                }
                // a row of the agent window's file tree by its path: "treeclick:alpha/one:arrow" (or ":double")
                "treeclick" => {
                    let mode = parts.get(2).copied().unwrap_or("");
                    match views::workspace::dev_tree_point(parts.get(1).copied().unwrap_or(""), mode == "arrow") {
                        Some((x, y)) => {
                            for _ in 0..(if mode == "double" { 2 } else { 1 }) {
                                Rwindow_inject_mouse_move(win, x, y);
                                Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                                Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                            }
                        }
                        None => eprintln!("neximus: treeclick: no row {step}"),
                    }
                }
                "move" => Rwindow_inject_mouse_move(win, num(1), num(2)),
                "drag" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                    Rwindow_inject_mouse_move(win, num(3), num(4));
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                }
                "type" => {
                    // (the modifiers of the last key would stay on the text: a neutral key resets them)
                    Rwindow_inject_key(win, R_KEY_UNKNOWN, 0, 0);
                    Rwindow_inject_text(win, cstr(&step[5..]).as_ptr())
                }
                // one character every 150 ms (terminal latency checks)
                "slow" => {
                    for (i, c) in step[5..].chars().enumerate() {
                        rt::later(0.15 * i as f64, move || {
                            if c == '⏎' {
                                Rwindow_inject_key(app::window(), R_KEY_ENTER, 1, 0);
                                Rwindow_inject_key(app::window(), R_KEY_ENTER, 0, 0);
                            } else {
                                let s = c.to_string();
                                Rwindow_inject_text(app::window(), cstr(&s).as_ptr());
                            }
                        });
                    }
                }
                "key" => {
                    let mods = parts.get(2).copied().unwrap_or("");
                    let m = (if mods.contains("ctrl") { R_MOD_CTRL } else { 0 }) | (if mods.contains("shift") { R_MOD_SHIFT } else { 0 });
                    let key = match parts.get(1).copied().unwrap_or("") {
                        "F" => R_KEY_F,
                        "A" => R_KEY_A,
                        "Equal" => R_KEY_EQUAL,
                        "Enter" => R_KEY_ENTER,
                        "Down" => R_KEY_DOWN,
                        "Up" => R_KEY_UP,
                        "End" => R_KEY_END,
                        "Home" => R_KEY_HOME,
                        "Escape" => R_KEY_ESCAPE,
                        "F2" => R_KEY_F2,
                        "Delete" => R_KEY_DELETE,
                        _ => R_KEY_UNKNOWN,
                    };
                    Rwindow_inject_key(win, key, 1, m as u32);
                    Rwindow_inject_key(win, key, 0, m as u32);
                }
                _ => {}
            }
        }
    }
}
