//! Shortcut hints. Holding Ctrl for a moment (0.6 s, with no other key and the pointer still) shows a card over the
//! window with the shortcuts of the menu on screen and the ones that work everywhere; releasing Ctrl fades it out.
//! The palette can show it too ("Keyboard shortcuts of this menu"): then it stays until a key or a click.
//! Settings › General › "Shortcut hints when Ctrl is held" switches it off (the "nativeCtrlHints" setting).
//!
//! The System menus (Services, Cron Jobs, Firewall, Proxy, Sites, Monitor, Settings, Help) also get their own few
//! keys here (F5 refresh, Ctrl+F search, Ctrl+N new...): the table below is both what the card lists and what the
//! keys do, so the two cannot drift apart. The other menus' keys are listed only (their menus handle them).
//!
//! It watches the window's event hook (first, so that it sees the keys other handlers consume) and only consumes the
//! keys of the table, in its menu, with no dialog or menu open and no terminal focused.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;

const CTRL: u32 = R_MOD_CTRL as u32;
const SHIFT: u32 = R_MOD_SHIFT as u32;
const ALT: u32 = R_MOD_ALT as u32;
/// How long Ctrl is held before the card shows.
const HOLD: f64 = 0.6;

#[derive(Clone, Copy)]
enum Do {
    /// fires the action of the named button (when it is shown and enabled)
    Press(&'static str),
    /// puts the keyboard in the named text field
    Focus(&'static str),
}

/// A key of a System menu that this module handles: (menu, key, modifiers, shown as, what it does, how).
struct Own(&'static str, RKey, u32, &'static str, &'static str, Do);

static OWN: &[Own] = &[
    Own("services", R_KEY_F5, 0, "F5", "Refresh the list", Do::Press("svc.refresh")),
    Own("services", R_KEY_F, CTRL, "Ctrl+F", "Search services", Do::Focus("svc.search")),
    Own("services", R_KEY_N, CTRL, "Ctrl+N", "New service", Do::Press("svc.new")),
    Own("cron", R_KEY_F5, 0, "F5", "Refresh the jobs", Do::Press("cron.refresh")),
    Own("cron", R_KEY_F, CTRL, "Ctrl+F", "Search jobs", Do::Focus("cron.search")),
    Own("cron", R_KEY_N, CTRL, "Ctrl+N", "New job", Do::Press("cron.new")),
    Own("cron", R_KEY_L, CTRL, "Ctrl+L", "Cron log", Do::Press("cron.log")),
    Own("firewall", R_KEY_F5, 0, "F5", "Read the rules again", Do::Press("fw.refreshbtn")),
    Own("firewall", R_KEY_F, CTRL, "Ctrl+F", "Search rules", Do::Focus("fw.search")),
    Own("firewall", R_KEY_N, CTRL, "Ctrl+N", "Add a rule", Do::Press("fw.new")),
    Own("proxy", R_KEY_F5, 0, "F5", "Read the server again", Do::Press("px.refreshbtn")),
    Own("proxy", R_KEY_F, CTRL, "Ctrl+F", "Search this tab", Do::Focus("px.search")),
    Own("proxy", R_KEY_N, CTRL, "Ctrl+N", "Add to this tab", Do::Press("px.new")),
    Own("sites", R_KEY_F5, 0, "F5", "Read the sites again", Do::Press("st.refreshbtn")),
    Own("sites", R_KEY_F, CTRL, "Ctrl+F", "Search sites", Do::Focus("st.search")),
    Own("sites", R_KEY_N, CTRL, "Ctrl+N", "New site", Do::Press("st.new")),
    Own("monitor", R_KEY_ESCAPE, 0, "Esc", "Back to all machines", Do::Press("mon.back")),
    Own("monitor", R_KEY_F, CTRL, "Ctrl+F", "Filter the processes", Do::Focus("md.proc.filter")),
    Own("monitor", R_KEY_1, ALT, "Alt+1", "Machines", Do::Press("mon.tab.machines")),
    Own("monitor", R_KEY_2, ALT, "Alt+2", "Guard", Do::Press("mon.tab.guard")),
    Own("settings", R_KEY_S, CTRL, "Ctrl+S", "Save the terminal settings", Do::Press("set.savebtn")),
    Own("help", R_KEY_F, CTRL, "Ctrl+F", "Search the help", Do::Focus("help.q")),
    Own("help", R_KEY_F5, 0, "F5", "Check the dependencies again", Do::Press("help.deps.again")),
];

/// What the pointer does in a menu (listed on the card under its keys).
fn mouse(view: &str) -> &'static [(&'static str, &'static str)] {
    match view {
        "services" => &[("Double-click", "Status & logs"), ("Right-click", "A service's actions")],
        "cron" | "firewall" | "proxy" | "sites" => &[("Right-click", "A row's actions"), ("Hover", "Its quick actions")],
        "monitor" => &[("Right-click", "A machine or a process: its actions"), ("Double-click", "A process: signals, renice")],
        "help" => &[("Right-click", "A dependency: install, copy the command")],
        _ => &[],
    }
}

/// The keys of the other menus (they handle them; listed here so that Ctrl shows them).
fn listed(view: &str) -> &'static [(&'static str, &'static str)] {
    match view {
        "agents" => &[
            ("Ctrl+S", "Save the file in the editor"),
            ("Ctrl+P", "Go to file"),
            ("Ctrl+G", "Go to line"),
            ("Ctrl+Shift+F", "Search the terminal"),
            ("Ctrl+Shift+C / V", "Copy / paste in the terminal"),
            ("Ctrl+= / - / 0", "Terminal text size"),
            ("+ / - / 0", "Zoom the map"),
        ],
        "konsole" => &[
            ("Ctrl+Shift+T", "New tab"),
            ("Ctrl+Shift+W", "Close tab"),
            ("Ctrl+Tab", "Next tab"),
            ("Ctrl+Shift+Tab", "Previous tab"),
            ("Alt+1 … 9", "Go to tab 1 to 9"),
            ("Ctrl+Shift+D", "Split / unsplit"),
            ("Ctrl+Shift+O", "The other pane"),
            ("Ctrl+Shift+R", "Restart the tab's program"),
            ("Ctrl+Shift+F", "Search the scrollback"),
        ],
        "files" | "docker" | "podman" => &[
            ("F5", "Refresh"),
            ("F2", "Rename"),
            ("F4", "Edit the file"),
            ("Delete", "Delete the selection"),
            ("Backspace", "Up one folder"),
            ("Ctrl+A", "Select everything"),
            ("Ctrl+S", "Save, in the editor"),
            ("Esc", "Close the editor"),
        ],
        "sql" => &[
            ("Ctrl+Enter", "Run the statement"),
            ("Alt+X", "Run the whole script"),
            ("Ctrl+Shift+E", "Explain"),
            ("Ctrl+Space", "Complete names"),
            ("Ctrl+S", "Save as a script"),
            ("F4", "View the cell"),
            ("Ctrl+E", "Row as a form"),
            ("Ctrl+Delete", "Delete the rows"),
        ],
        "nosql" => &[("Ctrl+Enter", "Run the command"), ("Ctrl+Space", "Completions")],
        "ssh" => &[
            ("F1 / Ctrl+Shift+H", "Help: commands, runbooks, health"),
            ("Ctrl+Shift+C / V", "Copy / paste in the terminal"),
            ("Ctrl+Shift+F", "Search the terminal"),
            ("Ctrl+= / - / 0", "Terminal text size"),
        ],
        "git" => &[("Ctrl+Enter", "Commit"), ("Esc", "Close the diff")],
        "publish" => &[
            ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
            ("Ctrl+A", "Select every node"),
            ("Ctrl+D", "Duplicate"),
            ("Delete", "Remove the selection"),
            ("Tab or N", "Add a node"),
            ("0", "Fit the flow"),
        ],
        "code" => &[("F12", "Go to definition"), ("F2", "Rename"), ("Alt+Shift+F", "Format"), ("Alt+H", "Hover info"), ("Ctrl+click", "Go to definition"), ("Ctrl+S", "Save")],
        "debug" => &[("F5", "Continue / start"), ("F6", "Pause"), ("F9", "Breakpoint"), ("F10", "Step over"), ("F11", "Step into"), ("Shift+F11", "Step out")],
        "api" => &[("Ctrl+S", "Save the request")],
        "notes" | "devtoys" | "k8s" | "quality" => &[("Ctrl+G", "Go to line"), ("Ctrl+Z / Ctrl+Y", "Undo / redo"), ("Ctrl+/", "Comment the lines")],
        _ => &[],
    }
}

/// The keys of every menu.
const GLOBAL: &[(&str, &str)] = &[
    ("Ctrl+K", "Command palette"),
    ("Ctrl (hold)", "These hints"),
    ("Ctrl+G", "Go to line (editors)"),
    ("Ctrl+Shift+L", "Line numbers on / off"),
    ("Enter / Esc", "OK / Cancel in a dialog"),
];

/// The shortcut text of a button of a System menu, for its tooltip: "Refresh (F5)".
#[allow(dead_code)]
pub fn tip(text: &str, view: &str, button: &str) -> String {
    match OWN.iter().find(|o| o.0 == view && matches!(o.5, Do::Press(b) | Do::Focus(b) if b == button)) {
        Some(o) => format!("{text} ({})", o.3),
        None => text.to_string(),
    }
}

/// Every key the card would list for `view` (keys, what), its own first.
pub fn entries(view: &str) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&str, &str)> = OWN.iter().filter(|o| o.0 == view).map(|o| (o.3, o.4)).collect();
    v.extend(listed(view).iter().copied());
    v
}

#[derive(Default)]
struct Hint {
    gen: u64,
    pending: bool,
    from: (f32, f32),
    card: Option<Rid>,
    pinned: bool,
    watch: Option<Rid>,
}

thread_local! {
    static ST: RefCell<Hint> = RefCell::new(Hint::default());
}

fn st<R>(f: impl FnOnce(&mut Hint) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn enabled() -> bool {
    app::with(|a| a.store.setting("nativeCtrlHints")).and_then(|v| v.as_bool()).unwrap_or(true)
}

pub fn set_enabled(on: bool) {
    app::with(|a| a.store.set_setting("nativeCtrlHints", &serde_json::json!(on)));
    if !on {
        hide(false);
    }
}

pub fn is_enabled() -> bool {
    enabled()
}

fn ctrl_down() -> bool {
    let w = app::window();
    unsafe { Rwindow_is_key_down(w, R_KEY_LEFT_CTRL) != 0 || Rwindow_is_key_down(w, R_KEY_RIGHT_CTRL) != 0 }
}

fn busy_window() -> bool {
    unsafe { Rwindow_has_popup(app::window()) != 0 }
}

fn arm(x: f32, y: f32) {
    if !enabled() {
        return;
    }
    let gen = st(|s| {
        s.gen += 1;
        s.pending = true;
        s.from = (x, y);
        s.gen
    });
    rt::later(HOLD, move || {
        let go = st(|s| s.gen == gen && s.pending);
        st(|s| s.pending = false);
        if go && ctrl_down() && !busy_window() {
            show(false);
        }
    });
}

fn disarm() {
    st(|s| s.pending = false);
}

fn hook(e: &REvent) -> bool {
    let ctrl_key = e.key == R_KEY_LEFT_CTRL || e.key == R_KEY_RIGHT_CTRL;
    match e.type_ {
        R_EVENT_KEY_DOWN if ctrl_key => {
            if e.repeat == 0 && st(|s| s.card.is_none()) {
                arm(e.x, e.y);
            }
            false
        }
        R_EVENT_KEY_DOWN => {
            // another key: it was a shortcut, not a look at the hints
            disarm();
            if st(|s| s.card.is_some()) {
                hide(true);
            }
            own_key(e)
        }
        R_EVENT_KEY_UP if ctrl_key => {
            disarm();
            if st(|s| !s.pinned) {
                hide(true);
            }
            false
        }
        R_EVENT_MOUSE_DOWN | R_EVENT_MOUSE_WHEEL => {
            disarm();
            if st(|s| s.card.is_some()) {
                hide(true);
            }
            false
        }
        R_EVENT_MOUSE_MOVE => {
            // Ctrl + moving the pointer is Ctrl+hover (links, definitions), not a wait for the hints
            let (fx, fy) = st(|s| s.from);
            if st(|s| s.pending) && ((e.x - fx).abs() > 8.0 || (e.y - fy).abs() > 8.0) {
                disarm();
            }
            false
        }
        _ => false,
    }
}

/// A key of the table, in its menu: done after this event (a dialog it opens runs outside the hook).
fn own_key(e: &REvent) -> bool {
    let mods = e.modifiers & (CTRL | SHIFT | ALT);
    let view = app::with(|a| a.view.clone());
    // the SSH menu's Help panel: F1 or Ctrl+Shift+H, also while its terminal has the keyboard
    if view == "ssh" && ((e.key == R_KEY_F1 && mods == 0) || (e.key == R_KEY_H && mods == CTRL | SHIFT)) && !busy_window() {
        rt::later(0.0, crate::views::sshhelp::toggle);
        return true;
    }
    let Some(o) = OWN.iter().find(|o| o.0 == view && o.1 == e.key && o.2 == mods) else { return false };
    if busy_window() || crate::term::view::focused_in(app::window()).is_some() {
        return false;
    }
    // Esc leaves a text field first (Raven's own), and closes nothing else here
    if e.key == R_KEY_ESCAPE && focus_in_text() {
        return false;
    }
    let act = o.5;
    let done = match act {
        Do::Press(name) => shown_button(name).is_some(),
        Do::Focus(name) => shown_widget(name).is_some(),
    };
    if !done {
        return false;
    }
    rt::later(0.0, move || match act {
        Do::Press(name) => {
            if let Some(b) = shown_button(name) {
                let action = unsafe { text(Rwidget_get_action(b)) };
                if !action.is_empty() {
                    unsafe { Raction_fire(cstr(&action).as_ptr(), b) };
                }
            }
        }
        Do::Focus(name) => {
            if let Some(w) = shown_widget(name) {
                unsafe { Rwidget_focus(w) };
            }
        }
    });
    true
}

fn focus_in_text() -> bool {
    let f = unsafe { Rwindow_get_focused_widget(app::window()) };
    if f == R_INVALID_ID {
        return false;
    }
    let t = unsafe { Rwidget_get_type(f) };
    t == R_WIDGET_TEXT_INPUT || t == R_WIDGET_TEXT_EDITOR
}

/// The widget of that name when it and everything around it is shown.
fn shown_widget(name: &str) -> Option<Rid> {
    let w = find(app::window(), name);
    if w == R_INVALID_ID {
        return None;
    }
    let mut x = w;
    for _ in 0..64 {
        if x == R_INVALID_ID {
            break;
        }
        if unsafe { Rwidget_get_visibility(x) } != R_VISIBLE {
            return None;
        }
        x = unsafe { Rwidget_get_parent(x) };
    }
    Some(w)
}

fn shown_button(name: &str) -> Option<Rid> {
    shown_widget(name).filter(|b| unsafe { Rwidget_is_enabled(*b) } != 0)
}

fn row(keys: &str, what: &str) -> String {
    format!(
        r#"<HBox Spacing="10"><Border Class="chip" Padding="8,2" MinWidth="104"><Label Class="mono" Text="{}" Slot.HAlign="Center"/></Border><Label Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>"#,
        esc(keys),
        esc(what)
    )
}

fn column(title: &str, rows: &[(&str, &str)], width: f32) -> String {
    let mut x = format!(r#"<VBox Spacing="6" Width="{width:.0}"><Label Class="dim" Text="{}" TextSize="11"/>"#, esc(title));
    for (k, w) in rows {
        x.push_str(&row(k, w));
    }
    x.push_str("</VBox>");
    x
}

/// The card's XML for a menu, at a window width.
fn card_xml(view: &str, win_w: f32) -> String {
    let title = crate::VIEWS.iter().find(|v| v.0 == view).map(|v| v.1).unwrap_or("Neximus");
    let keys = entries(view);
    let mice = mouse(view);
    // two columns side by side when they fit, one under the other on a phone
    let col_w = ((win_w - 96.0) / 2.0).clamp(240.0, 320.0);
    let col_w = if win_w < 640.0 { (win_w - 72.0).max(240.0) } else { col_w };
    let mut menu: Vec<(&str, &str)> = keys.clone();
    menu.extend(mice.iter().copied());
    let left = if menu.is_empty() { column(&title.to_uppercase(), &[("—", "No keys of its own: the ones of every menu work")], col_w) } else { column(&title.to_uppercase(), &menu, col_w) };
    let mut everywhere: Vec<(&str, &str)> = GLOBAL.to_vec();
    if view != "agents" {
        everywhere.push(("Drag a menu", "Reorder the rail (right-click: hide, move)"));
    }
    let right = column("EVERYWHERE", &everywhere, col_w);
    format!(
        r##"<Border Name="hints.card" Class="panel" Padding="18,14" Shadow="28,0,10" HitTestable="false" Slot.HAlign="Center" Slot.VAlign="Center" Slot.Padding="16">
  <VBox Spacing="12">
    <HBox Spacing="10">
      <Label Text="&#xf11c;" TextSize="18" Class="dim" Slot.VAlign="Center"/>
      <Label Text="{t}" Font="fonts/Exo2-SemiBold.ttf" TextSize="17" Slot.VAlign="Center"/>
    </HBox>
    <WrapBox Spacing="28">{left}{right}</WrapBox>
    <Label Class="muted" Wrap="true" Text="{foot}"/>
  </VBox>
</Border>"##,
        t = esc(&format!("Shortcuts · {title}")),
        foot = esc(if st(|s| s.pinned) { "A key or a click closes this · every shortcut: Help › Keyboard shortcuts" } else { "Release Ctrl to close · every shortcut: Help › Keyboard shortcuts" }),
    )
}

/// Shows the card for the menu on screen; `pinned`: it stays until a key or a click (else until Ctrl is released).
pub fn show(pinned: bool) {
    let window = app::window();
    let toast = find(window, "toast");
    if toast == R_INVALID_ID {
        return;
    }
    hide(false);
    st(|s| s.pinned = pinned);
    let overlay = unsafe { Rwidget_get_parent(toast) };
    let view = app::with(|a| a.view.clone());
    let card = ui::add_xml(overlay, &card_xml(&view, crate::views::responsive::width()));
    if crate::views::motion::mode() != "off" {
        ui::play(card, R_TRANSITION_POP);
    }
    st(|s| s.card = Some(card));
    if !pinned {
        // a key-up lost to another window (Alt+Tab while holding Ctrl) must not leave it up: look while it shows
        let watch = rt::every(0.2, || {
            if st(|s| s.card.is_none()) {
                st(|s| s.watch = None);
                return false;
            }
            if !ctrl_down() && st(|s| !s.pinned) {
                hide(true);
            }
            true
        });
        st(|s| s.watch = Some(watch));
    }
}

/// Takes the card away (fading when `fade` and the motion allows it).
pub fn hide(fade: bool) {
    let Some(card) = st(|s| s.card.take()) else { return };
    st(|s| s.pinned = false);
    if let Some(t) = st(|s| s.watch.take()) {
        rt::cancel(t);
    }
    if unsafe { Rwidget_is_valid(card) } == 0 {
        return;
    }
    if fade && crate::views::motion::mode() != "off" {
        ui::fade_out(card, 0.18, || false, move || unsafe {
            if Rwidget_is_valid(card) != 0 {
                Rwidget_destroy(card);
            }
        });
    } else {
        unsafe { Rwidget_destroy(card) };
    }
}

#[allow(dead_code)]
pub fn shown() -> bool {
    st(|s| s.card.is_some())
}

pub fn init() {
    crate::views::settings::local::widgets::add_hook_first(hook);
    rt::on("hints.show", || show(true));
    // development hook for scripted screenshots: press Ctrl (and keep it down) after that many seconds
    if let Some(at) = std::env::var("NEXIMUS_HOLD_CTRL").ok().and_then(|v| v.parse::<f64>().ok()) {
        rt::later(at, || unsafe {
            Rwindow_inject_mouse_move(app::window(), 700.0, 450.0);
            Rwindow_inject_key(app::window(), R_KEY_LEFT_CTRL, 1, CTRL);
        });
    }
    // and a right-click there: NEXIMUS_RCLICK="X:Y:SECONDS" (row menus)
    if let Ok(spec) = std::env::var("NEXIMUS_RCLICK") {
        let p: Vec<f32> = spec.split(':').filter_map(|v| v.parse().ok()).collect();
        if p.len() == 3 {
            rt::later(p[2] as f64, move || unsafe {
                let win = app::window();
                Rwindow_inject_mouse_move(win, p[0], p[1]);
                Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 1);
                Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 0);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_system_menu_has_keys_and_each_key_is_unique_in_its_menu() {
        for view in ["services", "cron", "firewall", "proxy", "sites", "monitor", "settings", "help"] {
            let keys: Vec<&str> = OWN.iter().filter(|o| o.0 == view).map(|o| o.3).collect();
            assert!(!keys.is_empty(), "{view}");
            let mut sorted = keys.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted.len(), keys.len(), "{view} has a key twice");
        }
    }

    #[test]
    fn tooltips_name_the_key() {
        assert_eq!(tip("Refresh", "services", "svc.refresh"), "Refresh (F5)");
        assert_eq!(tip("Search", "cron", "cron.search"), "Search (Ctrl+F)");
        assert_eq!(tip("Other", "cron", "nothing"), "Other");
    }

    #[test]
    fn the_card_lists_the_menu_and_everywhere() {
        let x = card_xml("services", 1440.0);
        assert!(x.contains("Shortcuts · Services"));
        assert!(x.contains("Ctrl+K") && x.contains("F5") && x.contains("EVERYWHERE"));
        assert!(x.contains(r#"HitTestable="false""#));
        let k = card_xml("konsole", 390.0);
        assert!(k.contains("Ctrl+Shift+T"));
    }
}
