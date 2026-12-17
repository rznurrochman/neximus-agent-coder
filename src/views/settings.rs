//! The Settings menu: everything of the Electron app's Settings dialog (legacy/public/index.html #settings-dialog,
//! legacy/public/js/app.js, clis.js, backup.js), as a page. Appearance applies at once; shell, terminal and prompt
//! settings when saved; the agent CLIs install in an embedded terminal; backups use the .nxbackup format of
//! legacy/server/backup.ts.
#[path = "../local/mod.rs"]
pub mod local;

#[path = "settings_update.rs"]
mod upd;
use crate::app;
use crate::rt;
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use local::clis::{self, Found};
use local::widgets as wg;
use local::{backup, env};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// The terminal fonts of legacy/public/js/terminal.js: (key, label, family looked for on this machine).
const FONTS: &[(&str, &str, &str)] = &[
    ("jetbrains", "JetBrains Mono (built in)", "JetBrains Mono"),
    ("caskaydia", "CaskaydiaCove Nerd Font Mono", "CaskaydiaCove Nerd Font Mono"),
    ("jetbrainsNerd", "JetBrainsMono Nerd Font Mono", "JetBrainsMono Nerd Font Mono"),
    ("meslo", "MesloLGS NF", "MesloLGS NF"),
    ("cascadia", "Cascadia Mono", "Cascadia Mono"),
    ("fira", "Fira Code", "Fira Code"),
    ("hack", "Hack", "Hack"),
    ("dejavu", "DejaVu Sans Mono", "DejaVu Sans Mono"),
    ("consolas", "Consolas", "Consolas"),
    ("menlo", "Menlo / SF Mono", "Menlo"),
    ("system", "This device's monospace", "monospace"),
];
const SIZES: &[i64] = &[11, 12, 13, 14, 15, 16, 17, 18, 20];
const PROMPTS: &[(&str, &str)] = &[("neximus", "Neximus powerline (built in)"), ("ohmyposh", "Oh My Posh"), ("profile", "Plain (your own shell profile)")];

#[derive(Default)]
struct St {
    found: Option<HashMap<String, Found>>,
    checking: bool,
    checked_at: i64,
    installers: HashMap<String, Arc<Session>>,
    shown: Option<String>,
    term: Option<Rc<TermView>>,
    sig: String,
    theme_keys: Vec<String>,
    term_keys: Vec<String>,
    /// the backup file picked for a restore: (path, its bytes)
    picked: Option<(String, Arc<Vec<u8>>)>,
    busy: bool,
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

fn setting(key: &str) -> Option<Value> {
    app::with(|a| a.store.setting(key))
}

fn setting_str(key: &str, default: &str) -> String {
    app::with(|a| a.setting_str(key, default))
}

/// The agent CLIs as Settings > Agent CLIs last found them (None before the first look).
pub fn found_clis() -> Option<HashMap<String, Found>> {
    st(|s| s.found.clone())
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    load_form();
    theme_buttons();
    editor_buttons();
    crate::views::editor_cmds::settings_load();
    motion_buttons();
    sudo_box();
    quit_text();
    niri_switch();
    hotkey_card();
    pet_card();
    render_clis();
    refresh_clis();
    backup_summary();
    crate::sync::ui::refresh();
}

/// The main action of the top bar: Settings has none.
pub fn action() {}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("settings.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    // the Sync tab (src/sync/ui.rs)
    crate::sync::ui::build(w("sync.root"));
    // the Phone tab (src/views/phone.rs)
    crate::views::phone::build(w("phone.root"));
    ui::on_tab_changed(w("set.tabs"), |i| {
        if i == 1 {
            crate::sync::ui::refresh();
        } else if i == 2 {
            crate::views::phone::refresh();
        }
    });
    let term = TermView::new(w("set.cli-term-view"));
    st(|s| s.term = Some(term));
    ui::set_text(w("set.about"), &format!("Neximus Agent Coder v{}, made by rznurrochman on GitHub.", env!("CARGO_PKG_VERSION")));
    // the Version card: one row per detail (src/version.rs), and Copy for a bug report
    for (k, v) in crate::version::lines(false) {
        ui::add_xml(
            w("set.version"),
            &format!(r#"<HBox Spacing="10"><Label Class="dim" Text="{}" Width="90"/><Label Class="mono" Wrap="true" Text="{}" Slot.Fill="1"/></HBox>"#, ui::esc(k), ui::esc(&v)),
        );
    }
    upd::bind();
    rt::on("set.version-copy", || {
        ui::clipboard_set(&crate::version::text(false));
        crate::views::toast("Version details copied");
    });

    rt::on_arg("set.theme", |mode, _| set_theme(mode));
    rt::on_arg("set.motion", |m, _| {
        crate::views::motion::set_mode(m);
        motion_buttons();
    });
    rt::on_arg("set.ln", |mode, _| {
        crate::views::editors::set_mode(mode);
        editor_buttons();
    });
    unsafe { Rcheckbox_set_checked(w("set.ctrl-hints"), crate::views::hints::is_enabled() as i32) };
    rt::on("set.ctrl-hints", || {
        let on = unsafe { Rcheckbox_is_checked(w("set.ctrl-hints")) != 0 };
        crate::views::hints::set_enabled(on);
        crate::views::toast(if on { "Hold Ctrl for a moment to see the shortcuts of a menu" } else { "No shortcut hints when Ctrl is held" });
    });
    rt::on("set.ln-pos", || {
        crate::views::editors::set_show_position(unsafe { Rcheckbox_is_checked(w("set.ln-pos")) != 0 });
    });
    ui::add_xml(w("set.ed-keys"), &crate::views::editors::keys_xml());
    rt::on("set.save", save);
    rt::on("set.prompt-changed", omp_row);
    rt::on("set.revert", || {
        load_form();
        crate::views::toast("Settings put back as saved");
    });
    wg::on_combo(w("set.term-theme"), |_| preview());
    wg::on_combo(w("set.font-size"), |_| preview());
    wg::on_combo(w("set.font"), |_| {
        let custom = wg::combo_selected(w("set.font")) as usize == FONTS.len();
        ui::visible(w("set.font-custom-row"), custom);
        preview();
    });
    ui::on_text_changed(w("set.font-custom"), |_| preview());

    rt::on("set.cli-refresh", refresh_clis);
    rt::on_arg("set.cli-install", |key, _| install(key));
    rt::on_arg("set.cli-log", |key, _| show_term(key));
    rt::on_arg("set.cli-stop", |key, _| {
        if let Some(s) = st(|s| s.installers.get(key).cloned()) {
            s.stop();
        }
        render_clis();
    });
    rt::on("set.cli-term-close", hide_term);

    rt::on("set.sudo", || {
        if crate::sudo::typed() {
            crate::sudo::forget();
            crate::views::toast("The sudo password is forgotten");
        } else {
            crate::sudo::ask(&format!("Type the sudo password of {}.", crate::sudo::user()));
        }
        sudo_box();
    });

    rt::on("set.quit", || {
        let question = if keep_agents() {
            "Quit Neximus? Konsole tabs and SSH sessions stop. Agents and their terminal tabs keep running in the background and come back when Neximus opens again."
        } else {
            "Quit Neximus? Every agent, terminal tab, Konsole tab and SSH session stops."
        };
        if ui::confirm(app::window(), "Quit Neximus", question) {
            unsafe { Rquit(0) };
        }
    });
    rt::on("set.keep", || {
        let on = unsafe { Rcheckbox_is_checked(w("set.keep")) != 0 };
        app::with(|a| a.store.set_setting("keepAgentsRunning", &json!(on)));
        quit_text();
        let running = crate::term::remote::available();
        crate::views::toast(match (on, running) {
            (true, false) => "Agents started after the next start of Neximus keep running when it quits",
            (true, true) => "Agents keep running when Neximus quits",
            (false, _) => "Quitting Neximus now stops the agents",
        });
    });
    rt::on("set.niri-max", || {
        let on = unsafe { Rcheckbox_is_checked(w("set.niri-max")) != 0 };
        app::with(|a| a.store.set_setting("niriMaximized", &json!(on)));
        let win = app::window();
        unsafe {
            if on {
                Rwindow_maximize(win);
            } else if Rwindow_is_maximized(win) != 0 {
                Rwindow_restore(win);
            }
        }
    });
    // the pet (src/views/pet): each switch saves and shows it anew
    for (name, key) in [("set.pet-on", "on"), ("set.pet-desktop", "desktop"), ("set.pet-walk", "walk"), ("set.pet-bubbles", "bubbles")] {
        rt::on(name, move || {
            let on = unsafe { Rcheckbox_is_checked(w(name)) != 0 };
            crate::views::pet::set(key, json!(on));
            pet_card();
        });
    }
    rt::on_arg("set.pet-corner", |c, _| crate::views::pet::corner(c));
    // (filling a combo may call this too: only a change is saved)
    wg::on_combo(w("set.pet-size"), |i| {
        let Some((size, _)) = PET_SIZES.get(i as usize) else { return };
        if crate::views::pet::config().size != *size {
            crate::views::pet::set("size", json!(size));
        }
    });
    wg::on_combo(w("set.pet-monitor"), |i| {
        if i < 0 {
            return;
        }
        let name = if i == 0 { String::new() } else { crate::views::pet::monitors().get(i as usize - 1).cloned().unwrap_or_default() };
        if crate::views::pet::config().monitor != name {
            crate::views::pet::set("monitor", json!(name));
        }
    });
    rt::on("set.hotkey", || {
        use crate::hotkey::{self, Desktop};
        let d = hotkey::desktop();
        let exe = hotkey::exe();
        let what = match d {
            Desktop::Niri => "writes ~/.config/niri/neximus.kdl and one include line in config.kdl (or one line in its binds on an older niri), checked with `niri validate` first",
            Desktop::Hyprland => "adds one bind line at the end of ~/.config/hypr/hyprland.conf and reloads Hyprland",
            Desktop::Sway => "adds one bindsym line at the end of ~/.config/sway/config and reloads Sway",
            Desktop::Gnome => "adds a custom shortcut in GNOME's keyboard settings",
            Desktop::Kde | Desktop::Other => "",
        };
        if what.is_empty() {
            ui::alert(app::window(), "Global hotkey", &format!("Neximus cannot bind a key in {} by itself. Bind this command in its keyboard settings:\n\n{exe} --palette\n\nHelp > A global hotkey shows the steps.", d.name()));
            return;
        }
        let q = format!("Bind a key in {} to open the command palette?\n\nIt {what}; the first free key of Super+N, Super+Shift+N, Super+Alt+N... is used. A config file is backed up beside itself first.\n\nCommand: {exe} --palette", d.name());
        if !ui::confirm(app::window(), "Global hotkey", &q) {
            return;
        }
        match hotkey::setup(d) {
            Ok(done) => {
                let file = done.file.map(|f| format!(", in {}", f.display())).unwrap_or_default();
                let backup = done.backup.map(|b| format!(" (backup: {})", b.display())).unwrap_or_default();
                crate::views::toast(&format!("{} opens the command palette{file}{backup}", done.key));
            }
            Err(e) => ui::alert(app::window(), "Global hotkey", &format!("Not set up: {e}")),
        }
        hotkey_card();
    });
    rt::on("set.layout-reset", || {
        crate::views::popout::reset_layout();
        crate::views::toast("The window layout is reset");
    });
    rt::on("set.bk-save", save_backup);
    rt::on("set.bk-pick", pick_backup);
    rt::on("set.bk-restore", do_restore);

    // installers that finish: the list changes, and the CLIs are looked for again
    rt::every(0.5, || {
        let sig = installers_sig();
        let was = st(|s| std::mem::replace(&mut s.sig, sig.clone()));
        if was != sig {
            render_clis();
            let live = |s: &str| s.split(',').filter(|p| p.ends_with(":live")).count();
            if live(&sig) < live(&was) {
                refresh_clis();
            }
        }
        true
    });
}

// ---------- appearance ----------

fn set_theme(mode: &str) {
    let mode = match mode {
        "light" | "dark" => mode,
        _ => "system",
    }
    .to_string();
    app::with(|a| {
        a.theme = mode.clone();
        a.store.set_setting("nativeTheme", &json!(mode));
    });
    crate::apply_theme(&mode);
    theme_buttons();
    preview();
    repaint_terminals();
}

fn theme_buttons() {
    let mode = app::with(|a| a.theme.clone());
    for m in ["light", "dark", "system"] {
        ui::set_attr(w(&format!("set.theme-{m}")), "Style", if m == mode { "Primary" } else { "Default" });
    }
    let now = if ui::app_is_dark() { "dark" } else { "light" };
    ui::set_text(
        w("set.theme-note"),
        &if mode == "system" { format!("Applies right away. System follows the light / dark setting of this desktop (now {now}).") } else { "Applies right away. System follows the light / dark setting of this desktop.".to_string() },
    );
}

/// The Motion buttons of the Appearance card.
fn motion_buttons() {
    let m = crate::views::motion::mode();
    for (k, _) in crate::views::motion::MODES {
        ui::set_attr(w(&format!("set.motion-{k}")), "Style", if k == m { "Primary" } else { "Default" });
    }
}

/// The Text editor card: the line-number mode chosen, the Ln/Col switch.
pub fn editor_buttons() {
    if w("set.ln-on") == R_INVALID_ID {
        return;
    }
    let mode = crate::views::editors::mode();
    for (m, _) in crate::views::editors::MODES {
        ui::set_attr(w(&format!("set.ln-{m}")), "Style", if m == mode { "Primary" } else { "Default" });
    }
    unsafe { Rcheckbox_set_checked(w("set.ln-pos"), crate::views::editors::show_position() as i32) };
}

/// Every terminal of the app with the current colours and size.
pub fn repaint_terminals() {
    if let Some(t) = crate::views::workspace::terminal() {
        t.repaint();
    }
    if let Some(t) = st(|s| s.term.clone()) {
        t.repaint();
    }
    crate::views::konsole::repaint();
    crate::views::accounts::repaint();
}

/// The terminal colours and size of the settings applied to every terminal (as src/main.rs does at start).
pub fn apply_terminal_settings() {
    let theme = setting_str("terminalTheme", "auto");
    let size = setting("terminalFontSize").and_then(|v| v.as_f64()).unwrap_or(14.0) as f32;
    crate::term::view::set_settings(if theme == "neximus" { "auto" } else { &theme }, size);
    crate::term::view::set_font(&font_family(&setting_str("terminalFont", "jetbrains")));
    repaint_terminals();
}

// ---------- shell, terminal, prompt ----------

fn load_form() {
    let shell = setting_str("defaultShell", "bash");
    let shells = clis::detect_shells();
    let list = w("set.shells");
    ui::clear(list);
    for s in crate::agents::SHELLS {
        let path = shells.get(s.key);
        ui::add_xml(list, &format!(r#"<Checkbox Name="set.shell:{key}" Style="Radio" Text="{label}" Checked="{on}" Enabled="{found}"/>"#, key = s.key, label = esc(s.label), on = s.key == shell, found = path.is_some()));
        ui::add_xml(list, &format!(r#"<Label Class="{cls}" Text="{text}" Slot.Padding="28,0,0,2"/>"#, cls = if path.is_some() { "mono" } else { "muted" }, text = esc(path.map(String::as_str).unwrap_or("not found on this machine"))));
    }

    // colour theme
    let theme = setting_str("terminalTheme", "auto");
    let mut keys = vec!["auto".to_string()];
    let mut labels = vec!["Auto (follow app)".to_string()];
    for p in crate::term::palette::all() {
        keys.push(p.key.into());
        labels.push(p.label.into());
    }
    fill_combo(w("set.term-theme"), &labels, keys.iter().position(|k| *k == theme).unwrap_or(0));
    st(|s| s.theme_keys = keys);

    // font and size
    let font = setting_str("terminalFont", "jetbrains");
    let font = if font.is_empty() { "jetbrains".to_string() } else { font };
    let known = FONTS.iter().position(|f| f.0 == font);
    let mut labels: Vec<String> = FONTS.iter().map(|(k, l, fam)| if *k == "jetbrains" || *k == "system" || ui::font_file(fam).is_some() { l.to_string() } else { format!("{l} (not on this device)") }).collect();
    labels.push("Other (type a name)…".into());
    fill_combo(w("set.font"), &labels, known.unwrap_or(FONTS.len()));
    ui::set_input_text(w("set.font-custom"), if known.is_none() { &font } else { "" });
    ui::visible(w("set.font-custom-row"), known.is_none());
    let size = setting("terminalFontSize").and_then(|v| v.as_f64()).map(|v| v as i64).unwrap_or(14);
    let labels: Vec<String> = SIZES.iter().map(|n| format!("{n} px")).collect();
    fill_combo(w("set.font-size"), &labels, SIZES.iter().position(|n| *n == size).unwrap_or(3));

    // the desktop terminal
    let pref = setting_str("desktopTerminal", "");
    let installed = crate::desktop::installed_terminals();
    let auto = crate::desktop::auto_terminal();
    let mut keys = vec![String::new()];
    let mut labels = vec![match &auto {
        Some(t) => format!("Automatic ({})", t.1),
        None => "Automatic (none found)".into(),
    }];
    for t in &installed {
        keys.push(t.0.into());
        labels.push(t.1.into());
    }
    fill_combo(w("set.desktop-term"), &labels, keys.iter().position(|k| *k == pref).unwrap_or(0));
    st(|s| s.term_keys = keys);

    // prompt style
    let style = setting_str("promptStyle", "neximus");
    let omp = clis::oh_my_posh();
    let list = w("set.prompts");
    ui::clear(list);
    for (key, label) in PROMPTS {
        let unavailable = *key == "ohmyposh" && omp.is_none();
        let hint = match *key {
            "neximus" => "Coloured powerline segments in bash: agent, folder, git branch, exit code. Nothing to install. (zsh and fish keep their own prompt.)".to_string(),
            "ohmyposh" => omp.clone().unwrap_or_else(|| "Not installed. See https://ohmyposh.dev/docs/installation/linux".into()),
            _ => "Whatever prompt your own shell profile (~/.bashrc, ...) sets up.".to_string(),
        };
        ui::add_xml(list, &format!(r#"<Checkbox Name="set.prompt:{key}" Style="Radio" Text="{label}" Checked="{on}" Enabled="{en}" OnChanged="set.prompt-changed"/>"#, label = esc(label), on = *key == style, en = !unavailable));
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}" Slot.Padding="28,0,0,2"/>"#, esc(&hint)));
    }
    ui::set_input_text(w("set.omp"), &setting_str("ohMyPoshConfig", ""));
    omp_row();
    ui::set_text(w("set.error"), "");
    preview();
}

fn fill_combo(combo: Rid, labels: &[String], selected: usize) {
    unsafe {
        Rcombo_box_clear_items(combo);
        for l in labels {
            Rcombo_box_add_item(combo, cstr(l).as_ptr());
        }
    }
    wg::set_combo(combo, selected as i32);
}

fn radio_value(prefix: &str, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find(|k| {
            let c = w(&format!("{prefix}{k}"));
            c != R_INVALID_ID && wg::checked(c)
        })
        .map(|k| k.to_string())
}

fn omp_row() {
    let style = radio_value("set.prompt:", &PROMPTS.iter().map(|p| p.0).collect::<Vec<_>>()).unwrap_or_default();
    ui::visible(w("set.omp-row"), style == "ohmyposh");
}

fn chosen_theme() -> String {
    let i = wg::combo_selected(w("set.term-theme")).max(0) as usize;
    st(|s| s.theme_keys.get(i).cloned()).unwrap_or_else(|| "auto".into())
}

fn chosen_size() -> i64 {
    SIZES.get(wg::combo_selected(w("set.font-size")).max(0) as usize).copied().unwrap_or(14)
}

/// The font of the form: a key of FONTS or a name typed in.
fn chosen_font() -> String {
    let i = wg::combo_selected(w("set.font")).max(0) as usize;
    match FONTS.get(i) {
        Some(f) => f.0.to_string(),
        None => {
            let typed: String = ui::input_text(w("set.font-custom")).chars().filter(|c| !"'\";{}\\".contains(*c)).collect();
            let typed = typed.trim().chars().take(80).collect::<String>();
            if typed.is_empty() { "jetbrains".into() } else { typed }
        }
    }
}

/// The font family of a terminal font choice ("" for the built-in JetBrains Mono).
pub fn font_family(choice: &str) -> String {
    match choice {
        "" | "jetbrains" => String::new(),
        _ => FONTS.iter().find(|f| f.0 == choice).map(|f| f.2.to_string()).unwrap_or_else(|| choice.to_string()),
    }
}

fn font_path(choice: &str) -> Option<String> {
    if choice == "jetbrains" {
        return Some(crate::ui_dir().join("fonts/JetBrainsMono-Regular.ttf").to_string_lossy().into_owned());
    }
    let family = FONTS.iter().find(|f| f.0 == choice).map(|f| f.2.to_string()).unwrap_or_else(|| choice.to_string());
    ui::font_file(&family)
}

/// The preview of the chosen colours, font and size (swatches, powerline segments, a prompt).
fn preview() {
    let host = w("set.preview");
    if host == R_INVALID_ID {
        return;
    }
    let p = crate::term::palette::get(&chosen_theme(), ui::app_is_dark());
    let hex = wg::hex_of;
    let size = chosen_size();
    let font = chosen_font();
    let path = font_path(&font);
    let font_attr = path.as_ref().map(|p| format!(r#" Font="{}""#, esc(p))).unwrap_or_default();
    let sw: String = p.ansi.iter().map(|c| format!(r#"<Border Background="{}" Width="14" Height="14" CornerRadius="3"/>"#, hex(*c))).collect();
    let segs = [("#d97757", "#16181f", "\u{25C6} agent"), ("#3b82f6", "#f8fafc", "~/projects/app"), ("#facc15", "#16181f", "main")];
    let mut pl = String::new();
    for (i, (bg, fg, t)) in segs.iter().enumerate() {
        pl += &format!(r#"<Border Background="{bg}" Padding="6,1"><Label Text="{}" Color="{fg}" TextSize="{size}"{font_attr}/></Border>"#, esc(t));
        let next = segs.get(i + 1).map(|s| format!(r#" Background="{}""#, s.0)).unwrap_or_default();
        pl += &format!(r#"<Border Padding="0"{next}><Label Text="{}" Color="{bg}" TextSize="{size}"{font_attr}/></Border>"#, '\u{e0b0}');
    }
    let xml = format!(
        r#"<Border Background="{bg}" CornerRadius="8" Padding="10"><VBox Spacing="8"><WrapBox Spacing="3">{sw}</WrapBox><HBox Spacing="0">{pl}</HBox><HBox Spacing="6"><Label Text="❯" Color="{green}" TextSize="{size}"{font_attr}/><Label Text="claude" Color="{fg}" TextSize="{size}"{font_attr}/><Label Text="--continue" Color="{cyan}" TextSize="{size}"{font_attr}/></HBox></VBox></Border>"#,
        bg = hex(p.background),
        fg = hex(p.foreground),
        green = hex(p.ansi[2]),
        cyan = hex(p.ansi[6]),
    );
    ui::clear(host);
    ui::add_xml(host, &xml);
    let note = if font != "jetbrains" && path.is_none() {
        "This machine does not have that font: its terminals use the built-in JetBrains Mono. The font applies where it is installed."
    } else if font != "jetbrains" {
        "The terminals of this app draw with the built-in JetBrains Mono for now; the font is saved (the preview shows it, and the Electron app uses it)."
    } else {
        "Applies to every terminal right away."
    };
    ui::set_text(w("set.font-note"), note);
}

fn save() {
    let shell = radio_value("set.shell:", &crate::agents::SHELLS.iter().map(|s| s.key).collect::<Vec<_>>()).unwrap_or_else(|| setting_str("defaultShell", "bash"));
    let prompt = radio_value("set.prompt:", &PROMPTS.iter().map(|p| p.0).collect::<Vec<_>>()).unwrap_or_else(|| setting_str("promptStyle", "neximus"));
    let size = chosen_size();
    if !(8..=32).contains(&size) {
        return ui::set_text(w("set.error"), "The terminal font size must be 8 to 32.");
    }
    let omp: String = ui::input_text(w("set.omp")).trim().chars().take(500).collect();
    let term_i = wg::combo_selected(w("set.desktop-term")).max(0) as usize;
    let desktop = st(|s| s.term_keys.get(term_i).cloned()).unwrap_or_default();
    let theme = chosen_theme();
    let font = chosen_font();
    app::with(|a| {
        let s = &a.store;
        s.set_setting("defaultShell", &json!(shell));
        s.set_setting("terminalTheme", &json!(theme));
        s.set_setting("promptStyle", &json!(prompt));
        s.set_setting("ohMyPoshConfig", &json!(omp));
        s.set_setting("terminalFont", &json!(font));
        s.set_setting("terminalFontSize", &json!(size));
        s.set_setting("desktopTerminal", &json!(desktop));
    });
    ui::set_text(w("set.error"), "");
    apply_terminal_settings();
    crate::views::workspace::render_list();
    crate::views::toast("Settings saved. Prompt changes apply to agents started from now on.");
}

// ---------- sudo ----------

fn keep_agents() -> bool {
    setting("keepAgentsRunning").and_then(|v| v.as_bool()).unwrap_or(true)
}

const PET_SIZES: &[(f32, &str)] = &[(72.0, "Small"), (110.0, "Medium"), (150.0, "Large"), (200.0, "Very large")];

/// The Virtual pet card.
fn pet_card() {
    use crate::views::pet;
    let c = pet::config();
    let floats = pet::can_float();
    ui::set_text(
        w("set.pet-text"),
        if floats {
            "A coder ape that shows how your agents do: it works with them, says when one finished its turn or exited, and sleeps when all is quiet. Drag it anywhere (its place is kept per monitor); a click opens the agent it tells about, a right click these settings."
        } else {
            "A coder ape that shows how your agents do. This desktop lets no app float over the others (that needs wlr-layer-shell: niri, Hyprland, Sway, KDE), so it lives in the Neximus window. Drag it anywhere; a click opens the agent it tells about."
        },
    );
    unsafe {
        for (name, on) in [("set.pet-on", c.on), ("set.pet-desktop", c.desktop), ("set.pet-walk", c.walk), ("set.pet-bubbles", c.bubbles)] {
            Rcheckbox_set_checked(w(name), on as i32);
        }
        let show = |name: &str, on: bool| Rwidget_set_visibility(w(name), if on { R_VISIBLE } else { R_COLLAPSED });
        show("set.pet-more", c.on);
        show("set.pet-desktop", floats);
        show("set.pet-monitor-row", floats && c.desktop);
    }
    let sizes: Vec<String> = PET_SIZES.iter().map(|s| s.1.to_string()).collect();
    fill_combo(w("set.pet-size"), &sizes, PET_SIZES.iter().position(|s| s.0 == c.size).unwrap_or(1));
    let names = pet::monitors();
    let at = names.iter().position(|n| *n == c.monitor).map_or(0, |i| i + 1);
    let labels: Vec<String> = std::iter::once("Automatic".to_string()).chain(names).collect();
    fill_combo(w("set.pet-monitor"), &labels, at);
}

/// The Global hotkey card: the desktop, and the key when one is bound.
fn hotkey_card() {
    use crate::hotkey::{self, Desktop};
    let d = hotkey::desktop();
    let bound = hotkey::bound(d);
    let text = match (&bound, d) {
        (Some(k), _) if !k.is_empty() => format!("{} opens the command palette from anywhere, even when Neximus is hidden ({}).", k, d.name()),
        (Some(_), _) => format!("{} runs `neximus --palette` on a key: the command palette opens from anywhere.", d.name()),
        (None, Desktop::Kde | Desktop::Other) => format!("Wayland gives apps no global shortcuts: bind `{} --palette` to a key in the keyboard settings of {} to open the command palette from anywhere.", hotkey::exe(), d.name()),
        (None, _) => format!("Wayland gives apps no global shortcuts: Neximus can bind a key in {} that opens the command palette from anywhere, even when it is hidden.", d.name()),
    };
    ui::set_text(w("set.hotkey-text"), &text);
    let can = bound.is_none() && !matches!(d, Desktop::Kde | Desktop::Other);
    unsafe { Rwidget_set_visibility(w("set.hotkey"), if can { R_VISIBLE } else { R_COLLAPSED }) };
}

/// The niri switch of the Window layout card: shown only in a niri session.
fn niri_switch() {
    let niri = crate::os::niri::running();
    unsafe {
        Rwidget_set_visibility(w("set.niri-max"), if niri { R_VISIBLE } else { R_COLLAPSED });
        Rcheckbox_set_checked(w("set.niri-max"), crate::views::popout::niri_maximized() as i32);
    }
}

/// The Quit card: what quitting stops, as the "Keep agents running" switch says.
fn quit_text() {
    let keep = keep_agents();
    unsafe { Rcheckbox_set_checked(w("set.keep"), keep as i32) };
    ui::set_text(
        w("set.quit-text"),
        if keep {
            "Quitting stops Konsole tabs and SSH sessions. Agents and their terminal tabs keep running in the background terminal daemon and come back when Neximus opens again."
        } else {
            "Quitting stops everything: agents, their terminal tabs, Konsole tabs and SSH sessions."
        },
    );
}

fn sudo_box() {
    let shown = !crate::sudo::is_root() && crate::sudo::has_sudo();
    ui::visible(w("set.sudo-box"), shown);
    let user = crate::sudo::user();
    let typed = crate::sudo::typed();
    ui::set_text(
        w("set.sudo-text"),
        &if typed {
            format!("The sudo password of {user} is in Neximus's memory, for the menus that need root. It is never saved.")
        } else {
            format!("Menus that need root on this machine (Services, Cron Jobs, Firewall, Files as root, Docker) ask for the sudo password of {user} when they need it.")
        },
    );
    ui::set_text(w("set.sudo-btn"), if typed { "Forget it" } else { "Type it now" });
}

// ---------- agent CLIs ----------

fn refresh_clis() {
    if env::headless() || st(|s| s.checking) {
        return;
    }
    st(|s| s.checking = true);
    crate::views::rowfx::spin(w("set.tabs"), "set.cli-refresh", "Looking…");
    render_clis();
    std::thread::spawn(|| {
        let found = clis::detect_agent_clis();
        rt::post(move || {
            st(|s| {
                s.found = Some(found);
                s.checking = false;
                s.checked_at = local::time::now_ms();
            });
            crate::views::rowfx::spun("set.cli-refresh", true);
            render_clis();
        });
    });
}

fn installers_sig() -> String {
    st(|s| {
        let mut v: Vec<String> = s.installers.iter().map(|(k, x)| format!("{k}:{}", if x.is_live() { "live" } else { "done" })).collect();
        v.sort();
        v.join(",")
    })
}

fn render_clis() {
    let list = w("set.clis");
    if list == R_INVALID_ID {
        return;
    }
    let (found, checking, checked_at, installers) = st(|s| (s.found.clone(), s.checking, s.checked_at, s.installers.clone()));
    // the first look for the CLIs: shimmering rows until it answers
    if found.is_none() && checking && installers.is_empty() {
        return crate::views::motion::skeleton(list, 3);
    }
    ui::clear(list);
    for c in clis::AGENT_CLIS {
        let f = found.as_ref().and_then(|m| m.get(c.key)).cloned().unwrap_or_default();
        let inst = installers.get(c.key);
        let running = inst.is_some_and(|s| s.is_live());
        let ended = inst.is_some_and(|s| !s.is_live());
        let code = inst.and_then(|s| *s.exit_code.lock());
        let failed = inst.is_some_and(|s| s.state() == State::Exited) && code.is_some_and(|c| c != 0);
        let color = crate::agents::agent_type(c.key).map(|t| t.color).unwrap_or("#94a3b8");
        let (status, cls, tip) = if running {
            ("installing...".to_string(), "dim", String::new())
        } else if let Some(p) = &f.path {
            (if f.version.is_empty() { "installed".to_string() } else { f.version.clone() }, "good", p.clone())
        } else if checking && checked_at == 0 {
            ("checking...".to_string(), "muted", String::new())
        } else {
            ("not installed".to_string(), "muted", String::new())
        };
        let shown = c.shown();
        let last = shown.lines().last().unwrap_or("").to_string();
        let mut buttons = String::new();
        if ended || running {
            buttons += &format!(r#"<Button Text="{}" OnClicked="set.cli-log:{}"/>"#, if running { "Show" } else { "Log" }, c.key);
        }
        if running {
            buttons += &format!(r#"<Button Text="Stop" Class="danger" OnClicked="set.cli-stop:{}"/>"#, c.key);
        } else {
            buttons += &format!(r#"<Button Text="{}" Style="{}" OnClicked="set.cli-install:{}"/>"#, if f.path.is_some() { "Update" } else { "Install" }, if f.path.is_some() { "Default" } else { "Primary" }, c.key);
        }
        let failed_label = if failed { format!(r#"<Label Class="bad" Text="installer failed (exit {})"/>"#, code.unwrap_or(-1)) } else { String::new() };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10,8"><HBox Spacing="10">
  <Label Text="●" Color="{color}" Slot.VAlign="Center"/>
  <VBox Spacing="2" Slot.Fill="1">
    <WrapBox Spacing="8"><Label Text="{label}" Tooltip="{docs}"/><Label Class="mono" Text="{command}"/><Label Class="{cls}" Text="{status}" Tooltip="{tip}"/>{failed_label}</WrapBox>
    <Label Class="mono" Wrap="true" Text="{last}" Tooltip="{full}"/>
  </VBox>
  <HBox Spacing="6" Slot.VAlign="Center">{buttons}</HBox>
</HBox></Border>"#,
                label = esc(c.label),
                docs = esc(c.docs),
                command = esc(c.command),
                status = esc(&status),
                tip = esc(&tip),
                last = esc(&last),
                full = esc(&shown),
            ),
        );
    }
}

fn install(key: &str) {
    let Some(cli) = clis::agent_cli(key) else { return };
    if st(|s| s.installers.get(key).is_some_and(|x| x.is_live())) {
        return show_term(key);
    }
    let Some(bash) = crate::agents::which("bash") else { return crate::views::toast_error("bash was not found.") };
    let installed = st(|s| s.found.as_ref().and_then(|m| m.get(key)).and_then(|f| f.path.clone())).is_some();
    let banner = format!("\x1b[1m{} {}\x1b[0m\r\n\x1b[90m$ {}\x1b[0m\r\n\r\n", if installed { "Updating" } else { "Installing" }, cli.label, cli.shown().replace('\n', "\r\n  "));
    let (program, args) = env::clean_launch(&bash, vec!["-l".into(), "-c".into(), cli.script()]);
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: vec![], banner };
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            st(|x| x.installers.insert(key.to_string(), s));
            show_term(key);
            render_clis();
        }
        Err(e) => crate::views::toast_error(&format!("Could not start the {} installer: {e}", cli.label)),
    }
}

fn show_term(key: &str) {
    let label = clis::agent_cli(key).map(|c| c.label).unwrap_or(key);
    ui::visible(w("set.cli-term"), true);
    ui::set_text(w("set.cli-term-title"), &format!("{label} installer"));
    let (term, session) = st(|s| {
        s.shown = Some(key.to_string());
        (s.term.clone(), s.installers.get(key).cloned())
    });
    if let Some(t) = term {
        t.attach(session);
        t.focus();
    }
}

fn hide_term() {
    st(|s| s.shown = None);
    if let Some(t) = st(|s| s.term.clone()) {
        t.attach(None);
    }
    ui::visible(w("set.cli-term"), false);
}

// ---------- backup and restore ----------

fn backup_summary() {
    if env::headless() {
        return;
    }
    std::thread::spawn(|| {
        let r = backup::summary();
        rt::post(move || {
            let text = match r {
                Ok(s) => format!(
                    "Saved now: {}, {}{}.",
                    backup::counts_text(&s.counts),
                    backup::plural(s.passwords, "saved password"),
                    if s.notes > 0 { format!(", {}", backup::plural(s.notes, "note attachment")) } else { String::new() }
                ),
                Err(e) => e,
            };
            ui::set_text(w("set.bk-summary"), &text);
        });
    });
}

fn save_backup() {
    if st(|s| s.busy) {
        return;
    }
    let pass = ui::input_text(w("set.bk-pass"));
    let err = w("set.bk-error");
    ui::set_text(err, "");
    if pass != ui::input_text(w("set.bk-pass2")) {
        return ui::set_text(err, "The two passphrases are not the same.");
    }
    if !pass.is_empty() && pass.chars().count() < 8 {
        return ui::set_text(err, "Use a passphrase of at least 8 characters, or leave it empty to back up without passwords.");
    }
    let name = backup::file_name();
    let Some(path) = wg::save_file("Save backup", &name, ("Neximus backup", "*.nxbackup"), "nxbackup") else { return };
    let history = wg::checked(w("set.bk-history"));
    st(|s| s.busy = true);
    crate::views::rowfx::spin(w("set.tabs"), "set.bk-save", "Making the backup…");
    std::thread::spawn(move || {
        let r = backup::create(&pass, history).and_then(|bytes| crate::os::fs::write(&path, bytes).map_err(|e| format!("{path}: {e}")));
        rt::post(move || {
            st(|s| s.busy = false);
            crate::views::rowfx::spun("set.bk-save", r.is_ok());
            match r {
                Ok(()) => {
                    ui::set_input_text(w("set.bk-pass"), "");
                    ui::set_input_text(w("set.bk-pass2"), "");
                    let file = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(path.clone());
                    crate::views::toast(&if pass.is_empty() { format!("Backup saved as {file} (without saved passwords).") } else { format!("Backup saved as {file}. Keep the passphrase: it cannot be recovered.") });
                }
                Err(e) => ui::set_text(w("set.bk-error"), &e),
            }
        });
    });
}

fn pick_backup() {
    let Some(path) = wg::open_file("Restore a backup", ("Neximus backup", "*.nxbackup;*.gz;*.json")) else { return };
    st(|s| s.picked = None);
    ui::visible(w("set.bk-restore"), false);
    ui::set_attr(w("set.bk-do-restore"), "Enabled", "false");
    ui::set_text(w("set.bk-rerror"), "");
    ui::set_text(w("set.bk-file"), &path);
    std::thread::spawn(move || {
        let r = crate::os::fs::read(&path).map_err(|e| e.to_string()).and_then(|bytes| backup::inspect(&bytes).map(|info| (bytes, info)));
        rt::post(move || match r {
            Ok((bytes, info)) => {
                st(|s| s.picked = Some((path, Arc::new(bytes))));
                show_info(&info);
            }
            Err(e) => ui::set_text(w("set.bk-rerror"), &e),
        });
    });
}

fn show_info(info: &backup::Info) {
    let when = info.created_at.as_deref().and_then(local::time::parse_iso).map(local::time::long_when).unwrap_or_else(|| "an unknown time".into());
    let who = if !info.from_user.is_empty() && !info.from_host.is_empty() { format!("{}@{}", info.from_user, info.from_host) } else { info.from_host.clone() };
    let from = [who, info.from_platform.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    let extra = [
        (info.runs > 0).then(|| format!("run history of {}", backup::plural(info.runs, "flow"))),
        (info.sql > 0).then(|| backup::plural(info.sql, "SQL file")),
        (info.notes > 0).then(|| backup::plural(info.notes, "note attachment")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let passwords = if info.needs_passphrase {
        format!("{} (and locked notes), encrypted with the backup's passphrase.", backup::plural(info.passwords, "saved password"))
    } else {
        "No saved passwords in this backup: type them again in the server and connection dialogs afterwards.".to_string()
    };
    let mut text = format!(
        "{}{}\nMade {when}{}.\n{passwords}",
        backup::counts_text(&info.counts),
        if extra.is_empty() { String::new() } else { format!(" · {extra}") },
        if from.is_empty() { String::new() } else { format!(" on {from}") }
    );
    if info.other_system {
        text += "\nIt comes from another system: folders and key files that do not exist here have to be set again; shells fall back to the default.";
    }
    ui::set_text(w("set.bk-info"), &text);
    ui::visible(w("set.bk-pass-row"), info.needs_passphrase);
    ui::set_input_text(w("set.bk-rpass"), "");
    ui::visible(w("set.bk-restore"), true);
    ui::set_attr(w("set.bk-do-restore"), "Enabled", "true");
}

fn do_restore() {
    let Some((_, bytes)) = st(|s| s.picked.clone()) else { return };
    if st(|s| s.busy) {
        return;
    }
    let replace = wg::checked(w("set.bk-replace"));
    if replace && !ui::confirm(app::window(), "Replace everything", "Agents, servers, flows, SQL connections and settings become exactly what the backup holds. Agents that are not in it are stopped and removed. Replace everything?") {
        return;
    }
    let pass = ui::input_text(w("set.bk-rpass"));
    ui::set_text(w("set.bk-rerror"), "");
    st(|s| s.busy = true);
    crate::views::rowfx::spin(w("set.tabs"), "set.bk-do-restore", "Restoring…");
    std::thread::spawn(move || {
        let r = backup::restore(&bytes, replace, &pass);
        rt::post(move || {
            st(|s| s.busy = false);
            crate::views::rowfx::spun("set.bk-do-restore", r.is_ok());
            match r {
                Ok(done) => after_restore(done),
                Err(e) => ui::set_text(w("set.bk-rerror"), &e),
            }
        });
    });
}

/// After a sync took items in: what is no longer there stops, the agents and (when they changed) the settings
/// apply as after a restore.
pub fn after_sync(gone_agents: &[String], settings_changed: bool) {
    let theme = app::with(|a| {
        for id in gone_agents {
            a.manager.stop(id);
        }
        a.reload_agents();
        let current = a.theme.clone();
        a.theme = a.setting_str("nativeTheme", &current);
        a.theme.clone()
    });
    if settings_changed {
        crate::apply_theme(&theme);
        apply_terminal_settings();
        crate::views::editors::apply();
        if w("set.tabs") != R_INVALID_ID {
            load_form();
            theme_buttons();
            editor_buttons();
        }
    }
    crate::views::workspace::render_list();
}

pub fn after_restore(done: backup::Restored) {
    // what is no longer saved stops running
    let theme = app::with(|a| {
        for id in &done.gone_agents {
            a.manager.stop(id);
        }
        a.reload_agents();
        if done.settings.get("nativeTheme").is_none() {
            // the appearance belongs to this machine: a backup of the Electron app has none
            a.store.set_setting("nativeTheme", &json!(a.theme));
        }
        let current = a.theme.clone();
        a.theme = a.setting_str("nativeTheme", &current);
        a.theme.clone()
    });
    crate::views::konsole::forget_tabs(&done.gone_tabs);
    crate::apply_theme(&theme);
    apply_terminal_settings();
    crate::views::workspace::render_list();
    crate::views::editors::apply();
    load_form();
    theme_buttons();
    editor_buttons();
    backup_summary();
    let notes = [
        (done.passwords > 0).then(|| format!("{} restored", backup::plural(done.passwords, "password"))),
        (done.passwords_skipped > 0).then(|| format!("{} not restored (no passphrase given)", backup::plural(done.passwords_skipped, "password"))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    crate::views::toast(&format!("Restored: now {}.{}", backup::counts_text(&done.counts), if notes.is_empty() { String::new() } else { format!(" {notes}.") }));
    if let Some(p) = &done.previous {
        eprintln!("neximus: restored {} files; the data before the restore is kept in {p}", done.files);
    }
}

/// For the web version (src/server/api_workspace.rs): Settings > Agent CLIs without its widgets (the installers run
/// in the same sessions as the desktop menu's). Call on the app's thread.
pub mod web {
    use super::*;

    /// Looks for the agent CLIs again, in a thread ([`checking`] says when it is done).
    pub fn refresh() {
        if st(|s| s.checking) {
            return;
        }
        st(|s| s.checking = true);
        std::thread::spawn(|| {
            let found = clis::detect_agent_clis();
            rt::post(move || {
                st(|s| {
                    s.found = Some(found);
                    s.checking = false;
                    s.checked_at = local::time::now_ms();
                });
                render_clis();
            });
        });
    }

    pub fn checking() -> bool {
        st(|s| s.checking)
    }

    pub fn checked_at() -> i64 {
        st(|s| s.checked_at)
    }

    pub fn installer(key: &str) -> Option<Arc<Session>> {
        st(|s| s.installers.get(key).cloned())
    }

    /// Starts the installer (or update) of an agent CLI in a terminal of its own; a running one is kept.
    pub fn install(key: &str) -> Result<(), String> {
        let cli = clis::agent_cli(key).ok_or(format!("Unknown CLI: {key}"))?;
        if installer(key).is_some_and(|x| x.is_live()) {
            return Ok(());
        }
        let bash = crate::agents::which("bash").ok_or("bash was not found.")?;
        let installed = st(|s| s.found.as_ref().and_then(|m| m.get(key)).and_then(|f| f.path.clone())).is_some();
        let banner = format!("\x1b[1m{} {}\x1b[0m\r\n\x1b[90m$ {}\x1b[0m\r\n\r\n", if installed { "Updating" } else { "Installing" }, cli.label, cli.shown().replace('\n', "\r\n  "));
        let (program, args) = env::clean_launch(&bash, vec!["-l".into(), "-c".into(), cli.script()]);
        let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: vec![], banner };
        let s = Session::spawn(launch, 120, 32).map_err(|e| format!("Could not start the {} installer: {e}", cli.label))?;
        st(|x| x.installers.insert(key.to_string(), s));
        render_clis();
        Ok(())
    }

    pub fn stop(key: &str) {
        if let Some(s) = installer(key) {
            s.stop();
        }
        render_clis();
    }
}
