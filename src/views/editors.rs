//! What every text editor of the app shares (Settings > General > Text editor): line numbers (on, relative to the
//! caret line, off; Ctrl+Shift+L for the focused editor alone), "Ln, Col" in the corner of the focused editor, and
//! Go to line (Ctrl+G). The margin of the numbers selects whole lines (press, drag; Shift extends). The editors are
//! Raven `TextEditor` widgets: the defaults are set once for all of them (Rtext_editor_set_default_line_numbers).
use crate::{app, rt, views};
use raven::*;
use serde_json::json;

pub const MODES: [(&str, &str); 3] = [("on", "On"), ("relative", "Relative"), ("off", "Off")];

/// The keys every text editor knows (Settings > Text editor; Help > Keyboard shortcuts has them too).
pub const KEYS: [(&str, &str); 28] = [
    ("Ctrl+G", "Go to line (42, or 42:7 with a column)"),
    ("Ctrl+Shift+L", "Line numbers of this editor on / off"),
    ("Click a line number", "Select the line; drag for several, Shift+click up to it"),
    ("Ctrl+Z  ·  Ctrl+Y / Ctrl+Shift+Z", "Undo  ·  redo"),
    ("Ctrl+A", "Select all"),
    ("Ctrl+C  ·  Ctrl+X  ·  Ctrl+V", "Copy  ·  cut  ·  paste"),
    ("Ctrl+/", "Comment / uncomment the lines"),
    ("Tab  ·  Shift+Tab", "Indent  ·  unindent the lines"),
    ("Ctrl+Space", "Completions"),
    ("Ctrl+←  ·  Ctrl+→", "Word by word (Shift selects)"),
    ("Ctrl+Backspace  ·  Ctrl+Delete", "Erase a word"),
    ("Ctrl+Home  ·  Ctrl+End", "Start  ·  end of the text"),
    ("Ctrl+↑  ·  Ctrl+↓", "Scroll without moving the caret"),
    ("Ctrl+wheel  ·  Ctrl++ / Ctrl+- / Ctrl+0", "Zoom in / out / back"),
    ("Ctrl+S", "Save (the editor of a file)"),
    ("Right-click", "The editor's menu: definition, references, rename, format, quick fix, send to the agent"),
    ("F12  ·  Alt+F12  ·  Shift+F12", "Go to definition  ·  peek it  ·  find all references"),
    ("F2  ·  Ctrl+F2", "Rename the symbol (project)  ·  change all occurrences (this file)"),
    ("Shift+Alt+F", "Format the document (Prettier, rustfmt, gofmt… or the language server)"),
    ("Ctrl+.", "Quick fix / refactor"),
    ("Ctrl+Shift+O", "Go to a symbol of the file"),
    ("Ctrl+Shift+P", "Commands of the editor"),
    ("Alt+\\  ·  Tab  ·  Esc", "Suggest with AI  ·  accept it  ·  dismiss it"),
    ("Ctrl+→ (on a suggestion)", "Accept the suggestion's next word"),
    ("Alt+H", "Hover information of the symbol"),
    ("Ctrl+`", "Fold / unfold the CLI under the editor (agent window)"),
    ("Ctrl+Alt+F", "Focus: fold the CLI, the file tree and the Agents list"),
    ("Ctrl+Alt+B", "Hide / show the Agents list"),
];

/// The rows of KEYS for a VBox: the keys, then what they do (below them on a narrow window).
pub fn keys_xml() -> String {
    KEYS.iter()
        .map(|(k, d)| {
            format!(
                r#"<WrapBox Spacing="4"><Label Class="mono" Text="{}" MinWidth="250" Slot.VAlign="Center"/><Label Class="muted" Wrap="true" Text="{}" Slot.VAlign="Center"/></WrapBox>"#,
                crate::ui::esc(k),
                crate::ui::esc(d)
            )
        })
        .fold(String::from(r#"<VBox Spacing="3">"#), |acc, row| acc + &row)
        + "</VBox>"
}

/// The line numbers of the settings: "on" (the default), "relative" or "off".
pub fn mode() -> String {
    app::with(|a| a.setting_str("editorLineNumbers", "on"))
}

/// R_TRUE (the default): the focused editor shows "Ln 12, Col 5".
pub fn show_position() -> bool {
    app::with(|a| a.store.setting("editorShowPosition")).and_then(|v| v.as_bool()).unwrap_or(true)
}

fn raven_mode(mode: &str) -> i32 {
    match mode {
        "off" => 0,
        "relative" => 2,
        _ => 1,
    }
}

/// Applies the settings to every editor, now and later.
pub fn apply() {
    unsafe {
        Rtext_editor_set_default_line_numbers(raven_mode(&mode()));
        Rtext_editor_set_show_position(show_position() as i32);
    }
}

pub fn set_mode(mode: &str) {
    app::with(|a| a.store.set_setting("editorLineNumbers", &json!(mode)));
    apply();
    crate::views::settings::editor_buttons();
}

pub fn set_show_position(on: bool) {
    app::with(|a| a.store.set_setting("editorShowPosition", &json!(on)));
    apply();
}

/// The text editor with the keyboard focus, in the main window or a pop-out.
fn focused_editor() -> Option<Rid> {
    let w = unsafe { Rwindow_get_focused_widget(app::window()) };
    (w != R_INVALID_ID && unsafe { Rwidget_get_type(w) } == R_WIDGET_TEXT_EDITOR).then_some(w)
}

/// "12" or "12:5" (1-based) → (line, column), 0-based.
pub fn parse_target(text: &str) -> Option<(i32, i32)> {
    let t = text.trim();
    let (l, c) = match t.split_once([':', ',', ' ']) {
        Some((l, c)) => (l.trim(), Some(c.trim())),
        None => (t, None),
    };
    let line: i32 = l.parse().ok().filter(|n| *n >= 1)?;
    let col: i32 = match c {
        Some(c) if !c.is_empty() => c.parse().ok().filter(|n| *n >= 1)?,
        _ => 1,
    };
    Some((line - 1, col - 1))
}

fn go_to_line() {
    // Ctrl+G in a terminal stays the program's (BEL, ^G)
    if let Some(t) = crate::term::view::focused_in(app::window()) {
        if let Some(s) = t.session() {
            s.write(&[0x07]);
        }
        return;
    }
    let Some(ed) = focused_editor() else {
        views::toast("Go to line: click in a text editor first (Ctrl+G)");
        return;
    };
    let (mut line, mut col) = (0, 0);
    unsafe { Rtext_editor_get_cursor(ed, &mut line, &mut col) };
    let count = unsafe { Rtext_editor_get_line_count(ed) };
    let Some(answer) = views::prompt("Go to line", &format!("Line (1–{count}), or line:column"), &format!("{}", line + 1)) else {
        unsafe { Rwidget_focus(ed) };
        return;
    };
    match parse_target(&answer) {
        Some((l, c)) => unsafe {
            Rtext_editor_go_to_line(ed, l.min(count - 1), c);
            Rwidget_focus(ed);
        },
        None => {
            unsafe { Rwidget_focus(ed) };
            views::toast_error("Type a line number, e.g. 42 or 42:7");
        }
    }
}

/// Ctrl+Shift+L: the numbers of the focused editor alone, shown ↔ hidden (as the settings show them otherwise).
fn toggle_numbers() {
    let Some(ed) = focused_editor() else {
        views::toast("Line numbers: click in a text editor first (Ctrl+Shift+L)");
        return;
    };
    let now = unsafe { Rtext_editor_get_line_numbers_mode(ed) };
    let next = if now == 0 { if mode() == "relative" { 2 } else { 1 } } else { 0 };
    unsafe { Rtext_editor_set_line_numbers_mode(ed, next) };
}

pub fn init() {
    apply();
    rt::on("editor.goto", go_to_line);
    rt::on("editor.numbers", toggle_numbers);
    rt::on_arg("editor.numbers-mode", |m, _| {
        set_mode(m);
        views::toast(match m {
            "off" => "Line numbers off in every editor",
            "relative" => "Relative line numbers in every editor",
            _ => "Line numbers in every editor",
        });
    });
    rt::on("editor.shortcuts", || crate::views::help::open("tutorial:shortcuts"));
}

pub fn palette_entries() -> Vec<(String, String)> {
    vec![
        ("Editor: Go to line (Ctrl+G)".into(), "editor.goto".into()),
        ("Editor: Line numbers on / off in this editor (Ctrl+Shift+L)".into(), "editor.numbers".into()),
        ("Editor: Line numbers on in every editor".into(), "editor.numbers-mode:on".into()),
        ("Editor: Relative line numbers in every editor".into(), "editor.numbers-mode:relative".into()),
        ("Editor: Line numbers off in every editor".into(), "editor.numbers-mode:off".into()),
        ("Editor: Keyboard shortcuts".into(), "editor.shortcuts".into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_to_line_targets() {
        assert_eq!(parse_target("42"), Some((41, 0)));
        assert_eq!(parse_target(" 42:7 "), Some((41, 6)));
        assert_eq!(parse_target("3,2"), Some((2, 1)));
        assert_eq!(parse_target("1"), Some((0, 0)));
        assert_eq!(parse_target("0"), None);
        assert_eq!(parse_target("abc"), None);
        assert_eq!(parse_target("5:x"), None);
        assert_eq!(parse_target(""), None);
    }

    #[test]
    fn modes_map_to_raven() {
        assert_eq!(raven_mode("on"), 1);
        assert_eq!(raven_mode("relative"), 2);
        assert_eq!(raven_mode("off"), 0);
        assert_eq!(raven_mode("??"), 1);
    }
}
