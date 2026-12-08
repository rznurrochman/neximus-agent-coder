//! The commands of the editors of the agent window, as in VS Code: the right-click menu (definition, peek,
//! references, symbols, rename, change all occurrences, format, quick fix, AI suggestion, clipboard, comment, the
//! agent's submenu), the editor's command palette (Ctrl+Shift+P) and what each command shows.
//!
//! The language server side is in src/code/lsp.rs (it routes the right click and the keys here); the formatters
//! in src/code/format.rs, the project index in src/code/index.rs, the AI providers in src/code/ai.rs.
use crate::app;
use crate::rt;
use crate::ui;
use crate::views::code::codecore::{ai, format, index, lsp, patterns, snippets};
use raven::*;
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

thread_local! {
    /// the editor the last menu or command was for
    static CURRENT: std::cell::Cell<Rid> = const { std::cell::Cell::new(R_INVALID_ID) };
    /// the places a picker shows (references, symbols) and the code actions offered
    static PLACES: RefCell<Vec<lsp::Place>> = const { RefCell::new(Vec::new()) };
    static ACTIONS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    /// an AI suggestion being asked (a newer one wins)
    static AI_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn current() -> Rid {
    let e = CURRENT.with(|c| c.get());
    if e != R_INVALID_ID && unsafe { Rwidget_is_valid(e) } != 0 {
        e
    } else {
        crate::views::workspace::active_editor_rid().unwrap_or(R_INVALID_ID)
    }
}

/// (name, label, shortcut) of every command, in the menu's order ("-" separates groups).
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("definition", "Go to Definition", "F12"),
    ("peek", "Peek Definition", "Alt+F12"),
    ("references", "Find All References", "Shift+F12"),
    ("symbols", "Go to Symbol in File…", "Ctrl+Shift+O"),
    ("-", "", ""),
    ("rename", "Rename Symbol", "F2"),
    ("occurrences", "Change All Occurrences", "Ctrl+F2"),
    ("format", "Format Document", "Shift+Alt+F"),
    ("format-selection", "Format Selection", ""),
    ("quickfix", "Quick Fix / Refactor…", "Ctrl+."),
    ("ai", "Suggest with AI", "Alt+\\"),
    ("-", "", ""),
    ("cut", "Cut", "Ctrl+X"),
    ("copy", "Copy", "Ctrl+C"),
    ("paste", "Paste", "Ctrl+V"),
    ("select-all", "Select All", "Ctrl+A"),
    ("comment", "Toggle Line Comment", "Ctrl+/"),
    ("-", "", ""),
    ("agent-ask", "Ask the Agent About This…", ""),
    ("agent-fix", "Ask the Agent to Fix This", ""),
    ("agent-path", "Paste path:line into the CLI", ""),
    ("agent-explain", "Ask the Agent to Explain This", ""),
    ("-", "", ""),
    ("palette", "Command Palette…", "Ctrl+Shift+P"),
];

pub fn init() {
    lsp::set_command_handler(on_command);
    lsp::set_extra_completion(extra_completion);
    rt::on_arg("ed.cmd", |name, _| {
        let e = current();
        if e != R_INVALID_ID {
            run(e, name, -1.0, -1.0);
        }
    });
    rt::on_arg("ed.place", |i, _| {
        let p = PLACES.with(|p| p.borrow().get(i.parse::<usize>().unwrap_or(usize::MAX)).cloned());
        if let Some(p) = p {
            lsp::open_place(current(), &p);
        }
    });
    rt::on_arg("ed.action", |i, _| {
        let a = ACTIONS.with(|a| a.borrow().get(i.parse::<usize>().unwrap_or(usize::MAX)).cloned());
        if let Some(a) = a {
            lsp::run_code_action(current(), a);
        }
    });
    settings_init();
}

/// A command routed by the language-server module (a key, or the right click at x, y of the window).
fn on_command(editor: Rid, name: &str, x: f32, y: f32) {
    CURRENT.with(|c| c.set(editor));
    if name == "menu" {
        return open_menu(editor, x, y);
    }
    run(editor, name, x, y);
}

fn has_selection(editor: Rid) -> bool {
    let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
    unsafe { Rtext_editor_get_selection(editor, &mut a, &mut b, &mut c, &mut d) != 0 && (a, b) != (c, d) }
}

fn selected_text(editor: Rid) -> String {
    let p = unsafe { Rtext_editor_get_selected_text(editor) };
    if p.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// The right-click menu at x, y of the window: what cannot be done here is greyed out.
fn open_menu(editor: Rid, x: f32, y: f32) {
    let doc = lsp::doc_of(editor);
    let _ = &doc;
    let sel = has_selection(editor);
    let ai_on = ai_settings().provider != ai::Provider::Off;
    let live = crate::views::workspace::open_agent().is_some_and(|id| app::with(|a| a.manager.is_live(&id)));
    let enabled = |name: &str| -> bool {
        match name {
            "definition" => true,
            "peek" => lsp::can(editor, "definitionProvider").is_some(),
            "references" => lsp::can(editor, "referencesProvider").is_some(),
            "rename" => lsp::can(editor, "renameProvider").is_some(),
            "quickfix" => lsp::can(editor, "codeActionProvider").is_some(),
            "format-selection" | "cut" | "copy" => sel,
            "ai" => ai_on,
            "agent-ask" | "agent-fix" | "agent-path" | "agent-explain" => live,
            _ => true,
        }
    };
    unsafe {
        let menu = Rwidget_create(R_WIDGET_MENU);
        let mut target = menu;
        for (name, label, keys) in COMMANDS {
            if *name == "-" {
                Rmenu_add_separator(target);
                target = menu;
                continue;
            }
            if *name == "agent-ask" {
                // the agent's commands: a submenu named after it
                let agent = crate::views::workspace::open_agent().and_then(|id| app::with(|a| a.agent(&id))).map(|a| a.name()).unwrap_or_else(|| "Agent".into());
                target = Rmenu_add_menu(menu, cstr(&format!("{agent}{}", if live { "" } else { " (not running)" })).as_ptr());
            }
            let text = if *name == "ai" && !ai_on { "Suggest with AI (choose a provider in Settings › Editor)".to_string() } else { label.to_string() };
            let item = Rmenu_add_item(target, cstr(&text).as_ptr());
            if !keys.is_empty() {
                Rmenu_item_set_shortcut_text(item, cstr(keys).as_ptr());
            }
            if enabled(name) {
                Rwidget_set_action(item, cstr(&format!("ed.cmd:{name}")).as_ptr());
            } else {
                Rwidget_set_enabled(item, 0);
            }
        }
        Rmenu_open(menu, app::window(), x, y);
    }
}

/// Where a popup or a picker goes: under the caret when its place is known, else at the pointer.
fn anchor(editor: Rid, x: f32, y: f32) -> (f32, f32) {
    if x >= 0.0 && y >= 0.0 && (x, y) != (0.0, 0.0) {
        return (x, y);
    }
    let (mut cx, mut cy, mut cw, mut ch) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rtext_editor_get_caret_rect(editor, &mut cx, &mut cy, &mut cw, &mut ch) };
    if ch > 0.0 {
        return (cx, cy + ch + 4.0);
    }
    crate::views::workspace::lively::mouse()
}

pub fn run(editor: Rid, name: &str, x: f32, y: f32) {
    CURRENT.with(|c| c.set(editor));
    match name {
        "definition" => definition(editor),
        "peek" => peek(editor, x, y),
        "references" => references(editor),
        "symbols" => symbols(editor),
        "rename" => lsp::rename_symbol(editor),
        "occurrences" => occurrences(editor),
        "format" => format(editor, false),
        "format-selection" => format(editor, true),
        "quickfix" => quick_fix(editor),
        "ai" => suggest(editor),
        "cut" => unsafe { Rtext_editor_cut(editor) },
        "copy" => unsafe { Rtext_editor_copy(editor) },
        "paste" => unsafe { Rtext_editor_paste(editor) },
        "select-all" => unsafe { Rtext_editor_select_all(editor) },
        "comment" => {
            if unsafe { Rtext_editor_toggle_comment(editor) } == 0 {
                toast("This language has no line comment");
            }
        }
        "agent-ask" => agent_ask(editor),
        "agent-fix" => agent_fix(editor),
        "agent-explain" => agent_explain(editor),
        "agent-path" => agent_path(editor),
        "palette" => palette(),
        _ => {}
    }
    if !matches!(name, "palette" | "symbols" | "references" | "quickfix" | "agent-ask" | "agent-fix" | "agent-explain" | "agent-path") {
        unsafe { Rwidget_focus(editor) };
    }
}

/// The editor's commands in the palette (with the app's palette at the end).
fn palette() {
    let mut items: Vec<(String, String)> = COMMANDS
        .iter()
        .filter(|(n, _, _)| *n != "-" && *n != "palette")
        .map(|(n, l, k)| (if k.is_empty() { l.to_string() } else { format!("{l}    {k}") }, format!("ed.cmd:{n}")))
        .collect();
    items.push(("All commands of Neximus…    Ctrl+K".into(), "palette.open".into()));
    crate::views::palette::pick("Type a command of the editor…", items);
}

// ---------- definition, references, symbols, quick fix ----------

/// Up to `n` lines around a line of a file, as a fenced block (its editor's text when it is open).
fn excerpt(path: &Path, line: u32, before: u32, after: u32) -> String {
    let text = lsp::editor_for(path).map(ui::editor_text).or_else(|| crate::os::fs::read_to_string(path).ok()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = line.saturating_sub(before) as usize;
    let to = ((line + after + 1) as usize).min(lines.len());
    let lang = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let mut out = format!("```{lang}\n");
    for (i, l) in lines.iter().enumerate().take(to).skip(from) {
        out.push_str(&format!("{:>4}  {l}\n", i + 1));
    }
    out.push_str("```");
    out
}

fn short_path(editor: Rid, p: &Path) -> String {
    let folder = lsp::doc_of(editor).map(|d| d.0).unwrap_or_default();
    p.strip_prefix(&folder).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| p.to_string_lossy().into_owned())
}

/// Go to Definition: the language server's, else the declarations of that name the project index knows.
fn definition(editor: Rid) {
    if lsp::doc_of(editor).is_some_and(|d| d.3) {
        return lsp::go_to_definition(editor);
    }
    let (mut l, mut c) = (0, 0);
    unsafe { Rtext_editor_get_cursor(editor, &mut l, &mut c) };
    let p = unsafe { Rtext_editor_get_line(editor, l) };
    let line = if p.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned() };
    let (a, b) = word_at(&line, c.max(0) as usize);
    let word = &line[a..b];
    let Some((ix, folder, _)) = index_of(editor).filter(|_| !word.is_empty()) else { return toast("Put the cursor on a name") };
    let found: Vec<lsp::Place> = ix
        .find(word)
        .into_iter()
        .map(|(rel, s)| lsp::Place { path: Path::new(&folder).join(&rel), line: s.line, col: s.col, label: s.detail.clone(), detail: format!("{} · {rel}", s.kind.label()) })
        .collect();
    match found.len() {
        0 => toast(&format!("No declaration of “{word}” found in the project (no language server for this file)")),
        1 => lsp::open_place(editor, &found[0]),
        n => show_places(editor, &format!("{n} declarations of “{word}”"), found),
    }
}

fn peek(editor: Rid, x: f32, y: f32) {
    let (x, y) = anchor(editor, x, y);
    lsp::definition_places(editor, move |r| match r {
        Ok(list) if !list.is_empty() => {
            let p = &list[0];
            let md = format!("**{}:{}**  ·  F12 opens it\n\n{}", short_path(editor, &p.path), p.line + 1, excerpt(&p.path, p.line, 3, 10));
            lsp::show_popup(&md, x, y);
        }
        Ok(_) => toast("No definition found"),
        Err(e) => toast(&e),
    });
}

fn show_places(editor: Rid, title: &str, list: Vec<lsp::Place>) {
    let items: Vec<(String, String)> = list
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let at = format!("{}:{}", short_path(editor, &p.path), p.line + 1);
            let label = if p.detail.is_empty() { format!("{at}    {}", p.label) } else { format!("{}    {}  ·  {at}", p.label, p.detail) };
            (label, format!("ed.place:{i}"))
        })
        .collect();
    PLACES.with(|p| *p.borrow_mut() = list);
    crate::views::palette::pick(title, items);
}

fn references(editor: Rid) {
    lsp::references(editor, move |r| match r {
        Ok(list) if list.is_empty() => toast("No references found"),
        Ok(list) => {
            let n = list.len();
            show_places(editor, &format!("{n} reference{} — type to filter", if n == 1 { "" } else { "s" }), list);
        }
        Err(e) => toast(&e),
    });
}

fn symbols(editor: Rid) {
    lsp::document_symbols(editor, move |r| {
        let list = match r {
            Ok(l) if !l.is_empty() => l,
            // no server (or no answer): the symbols the project index finds in the text
            _ => index_symbols(editor),
        };
        if list.is_empty() {
            return toast("No symbols found in this file");
        }
        show_places(editor, "Go to symbol in the file…", list);
    });
}

fn quick_fix(editor: Rid) {
    lsp::code_actions(editor, move |r| match r {
        Ok(list) if list.is_empty() => toast("No quick fixes here"),
        Ok(list) => {
            let items: Vec<(String, String)> = list.iter().enumerate().map(|(i, (t, k, _))| (if k.is_empty() { t.clone() } else { format!("{t}    {k}") }, format!("ed.action:{i}"))).collect();
            ACTIONS.with(|a| *a.borrow_mut() = list.into_iter().map(|x| x.2).collect());
            crate::views::palette::pick("Quick fix / refactor…", items);
        }
        Err(e) => toast(&e),
    });
}

// ---------- format ----------

/// The selection as (from line, from column, to line, to column), when there is one.
fn selection(editor: Rid) -> Option<(i32, i32, i32, i32)> {
    let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
    (unsafe { Rtext_editor_get_selection(editor, &mut a, &mut b, &mut c, &mut d) } != 0 && (a, b) != (c, d)).then_some((a, b, c, d))
}

/// Format Document / Format Selection with the language server (the fallback of the formatters).
fn format_with_lsp(editor: Rid, range: Option<(i32, i32, i32, i32)>) {
    let what = if range.is_some() { "the selection" } else { "this file" };
    lsp::format_lsp(editor, range, move |r| match r {
        Ok(true) => toast("Formatted"),
        Ok(false) => toast(&format!("No formatter for {what}: install Prettier or the language's formatter (Help › Dependencies)")),
        Err(e) => toast(&format!("Format: {e}")),
    });
}

fn format(editor: Rid, selection_only: bool) {
    let range = if selection_only { selection(editor) } else { None };
    if selection_only && range.is_none() {
        return toast("Select the lines to format first");
    }
    let Some((folder, _, path, _)) = lsp::doc_of(editor) else { return };
    let root = if folder.is_empty() { path.parent().map(Path::to_path_buf).unwrap_or_default() } else { PathBuf::from(&folder) };
    let choice = format::formatter_for(&path, &root);
    match &choice {
        format::Choice::UseLsp => return format_with_lsp(editor, range),
        format::Choice::Missing { tool, hint } => {
            // the language server may still format it; else offer the install
            if lsp::can(editor, if range.is_some() { "documentRangeFormattingProvider" } else { "documentFormattingProvider" }).is_some() {
                return format_with_lsp(editor, range);
            }
            let key = if tool == "prettier" { Some("prettier") } else if tool == "ruff" { Some("ruff") } else { None };
            match key {
                Some(k) => crate::views::motion::toast_action(&format!("{tool} is not installed ({hint})"), "Install…", 8.0, move || unsafe {
                    Raction_fire(cstr(&format!("help.open:dep:{k}")).as_ptr(), R_INVALID_ID)
                }),
                None => toast(&format!("{tool} is not installed: {hint}")),
            }
            return;
        }
        _ => {}
    }
    let name = match &choice {
        format::Choice::Prettier { .. } => "Prettier".to_string(),
        format::Choice::Tool { name, .. } => name.clone(),
        _ => String::new(),
    };
    let text = ui::editor_text(editor);
    let bytes = range.map(|(a, b, c, d)| (byte_offset(&text, a, b), byte_offset(&text, c, d)));
    let (mut cl, mut cc) = (0, 0);
    unsafe { Rtext_editor_get_cursor(editor, &mut cl, &mut cc) };
    std::thread::spawn(move || {
        let r = format::run(&choice, &path, &text, bytes, format::TIMEOUT);
        rt::post(move || {
            if unsafe { Rwidget_is_valid(editor) } == 0 {
                return;
            }
            match r {
                Ok(out) => {
                    if ui::editor_text(editor) != text {
                        return toast("The text changed meanwhile: format again");
                    }
                    if out == text {
                        return toast(&format!("Already formatted ({name})"));
                    }
                    lsp::replace_editor_text(editor, &out);
                    unsafe { Rtext_editor_set_cursor(editor, cl, cc) };
                    toast(&format!("Formatted with {name}"));
                }
                // a selection this tool cannot format alone: the language server's range formatting
                Err(e) if e.starts_with(format::NO_RANGE) => format_with_lsp(editor, range),
                Err(e) => ui::alert(app::window(), &format!("{name} could not format the file"), &e),
            }
        });
    });
}

// ---------- change all occurrences ----------

/// The byte ranges (line, from, to) of every whole-word occurrence of `word` in a text.
pub fn occurrences_of(text: &str, word: &str) -> Vec<(i32, i32, i32)> {
    let is_w = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let whole = word.chars().all(is_w);
    let mut out = Vec::new();
    if word.is_empty() {
        return out;
    }
    for (ln, line) in text.split('\n').enumerate() {
        let mut from = 0;
        while let Some(i) = line[from..].find(word) {
            let a = from + i;
            let b = a + word.len();
            let ok = !whole || (line[..a].chars().last().is_none_or(|c| !is_w(c)) && line[b..].chars().next().is_none_or(|c| !is_w(c)));
            if ok {
                out.push((ln as i32, a as i32, b as i32));
            }
            from = b;
        }
    }
    out
}

fn occurrences(editor: Rid) {
    let word = if has_selection(editor) {
        selected_text(editor)
    } else {
        let (mut l, mut c) = (0, 0);
        unsafe { Rtext_editor_get_cursor(editor, &mut l, &mut c) };
        let p = unsafe { Rtext_editor_get_line(editor, l) };
        let line = if p.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned() };
        let (a, b) = word_at(&line, c.max(0) as usize);
        line[a..b].to_string()
    };
    if word.is_empty() || word.contains('\n') {
        return toast("Put the cursor on a word (or select one line's text) to change all its occurrences");
    }
    let text = ui::editor_text(editor);
    let found = occurrences_of(&text, &word);
    if found.is_empty() {
        return;
    }
    // the occurrence under the cursor first: typing starts there
    let (mut cl, mut cc) = (0, 0);
    unsafe { Rtext_editor_get_cursor(editor, &mut cl, &mut cc) };
    let mut ranges: Vec<(i32, i32, i32)> = found.clone();
    if let Some(i) = ranges.iter().position(|(l, a, b)| *l == cl && cc >= *a && cc <= *b) {
        let r = ranges.remove(i);
        ranges.insert(0, r);
    }
    let flat: Vec<i32> = ranges.iter().flat_map(|(l, a, b)| [*l, *a, *b]).collect();
    unsafe { Rtext_editor_set_linked_ranges(editor, flat.as_ptr(), ranges.len() as i32) };
    toast(&format!("{} occurrence{} of “{word}”: type to change them all · Esc ends", found.len(), if found.len() == 1 { "" } else { "s" }));
}

fn word_at(line: &str, col: usize) -> (usize, usize) {
    let is_w = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let col = col.min(line.len());
    let mut a = col;
    while let Some(c) = line[..a].chars().last().filter(|c| is_w(*c)) {
        a -= c.len_utf8();
    }
    let mut b = col;
    while let Some(c) = line[b..].chars().next().filter(|c| is_w(*c)) {
        b += c.len_utf8();
    }
    (a, b)
}

// ---------- the agent's commands ----------

/// (path relative to the agent's folder, first line, last line, the selected text or the current line, language)
fn selection_context(editor: Rid) -> Option<(String, i32, i32, String, String)> {
    let (folder, rel, path, _) = lsp::doc_of(editor)?;
    let rel = if rel.starts_with('/') { short_path(editor, &path) } else { rel };
    let _ = folder;
    let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
    let sel = unsafe { Rtext_editor_get_selection(editor, &mut a, &mut b, &mut c, &mut d) } != 0 && (a, b) != (c, d);
    let lang = Path::new(&rel).extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    if sel {
        // a selection that ends at the start of a line does not take that line
        let last = if d == 0 && c > a { c - 1 } else { c };
        Some((rel, a + 1, last + 1, selected_text(editor), lang))
    } else {
        let (mut l, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(editor, &mut l, &mut col) };
        let p = unsafe { Rtext_editor_get_line(editor, l) };
        let line = if p.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned() };
        Some((rel, l + 1, l + 1, line, lang))
    }
}

fn place_text(rel: &str, a: i32, b: i32) -> String {
    if a == b {
        format!("{rel}:{a}")
    } else {
        format!("{rel}:{a}-{b}")
    }
}

/// How the agent's CLI is told about a file: Claude Code and OpenCode read "@path", the others the path.
fn mention(rel: &str, a: i32, b: i32) -> String {
    let kind = crate::views::workspace::open_agent_kind().unwrap_or_default();
    if kind == "claude" || kind == "opencode" {
        if a == b {
            format!("@{rel}#L{a}")
        } else {
            format!("@{rel}#L{a}-{b}")
        }
    } else {
        place_text(rel, a, b)
    }
}

fn block(code: &str, lang: &str) -> String {
    format!("```{lang}\n{}\n```", code.trim_end_matches('\n'))
}

fn agent_ask(editor: Rid) {
    let Some((rel, a, b, code, lang)) = selection_context(editor) else { return };
    let Some(q) = crate::views::prompt("Ask the agent", &format!("About {} (the code goes with your question).", place_text(&rel, a, b)), "") else { return };
    if q.trim().is_empty() {
        return;
    }
    crate::views::workspace::type_into_cli(&format!("{}\n\n{}\n\n{}", q.trim(), mention(&rel, a, b), block(&code, &lang)));
}

fn agent_fix(editor: Rid) {
    let Some((rel, a, b, code, lang)) = selection_context(editor) else { return };
    // the problems the language server reports on these lines go with it
    let (diags, _, _) = lsp::diagnostics_of(editor);
    let problems: Vec<String> = diags.iter().filter(|d| (d.start.0 as i32) < b && (d.end.0 as i32) >= a - 1).map(|d| format!("- line {}: {}", d.start.0 + 1, d.message.lines().next().unwrap_or(""))).collect();
    let mut text = format!("Fix this code in {}:\n\n{}", mention(&rel, a, b), block(&code, &lang));
    if !problems.is_empty() {
        text += &format!("\n\nProblems reported here:\n{}", problems.join("\n"));
    }
    crate::views::workspace::type_into_cli(&text);
}

fn agent_explain(editor: Rid) {
    let Some((rel, a, b, code, lang)) = selection_context(editor) else { return };
    crate::views::workspace::type_into_cli(&format!("Explain what this code in {} does:\n\n{}", mention(&rel, a, b), block(&code, &lang)));
}

fn agent_path(editor: Rid) {
    let Some((rel, a, b, _, _)) = selection_context(editor) else { return };
    crate::views::workspace::type_into_cli(&format!("{} ", mention(&rel, a, b)));
}

// ---------- AI suggestion (ghost text) ----------

pub fn ai_settings() -> ai::Settings {
    app::with(|a| a.store.setting(ai::SETTING)).map(|v| ai::Settings::from_json(&v)).unwrap_or_default()
}

fn suggest(editor: Rid) {
    let settings = ai_settings();
    if settings.provider == ai::Provider::Off {
        return toast("AI suggestions are off: choose a provider in Settings › General › Text editor");
    }
    let Some((_, rel, path, _)) = lsp::doc_of(editor) else { return };
    let text = ui::editor_text(editor);
    let (mut l, mut c) = (0, 0);
    unsafe { Rtext_editor_get_cursor(editor, &mut l, &mut c) };
    let offset = byte_offset(&text, l, c);
    let (prefix, suffix) = text.split_at(offset);
    let language = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let req = ai::Request { path: rel.clone(), language, prefix: prefix.to_string(), suffix: suffix.to_string(), context: ai_context(editor, prefix) };
    let key = if settings.provider == ai::Provider::Anthropic { crate::secrets::unprotect(&settings.anthropic_key).ok() } else { None };
    let gen = AI_GEN.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let version = text.len();
    toast(&format!("Asking {}…", settings.label()));
    std::thread::spawn(move || {
        let r = ai::suggest(&settings, &req, key);
        rt::post(move || {
            if AI_GEN.with(|g| g.get()) != gen || unsafe { Rwidget_is_valid(editor) } == 0 {
                return;
            }
            let (mut l2, mut c2) = (0, 0);
            unsafe { Rtext_editor_get_cursor(editor, &mut l2, &mut c2) };
            if (l2, c2) != (l, c) || ui::editor_text(editor).len() != version {
                return toast("The text moved on meanwhile: Alt+\\ asks again");
            }
            match r {
                Ok(t) if t.trim().is_empty() => toast("No suggestion here"),
                Ok(t) => unsafe { Rtext_editor_set_ghost_text(editor, l, c, cstr(&t).as_ptr()) },
                Err(e) => toast(&e),
            }
        });
    });
}

fn byte_offset(text: &str, line: i32, col: i32) -> usize {
    let mut off = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i as i32 == line {
            return off + (col.max(0) as usize).min(l.len());
        }
        off += l.len() + 1;
    }
    text.len()
}

/// Names of the project near what is being typed, for the model.
fn ai_context(editor: Rid, prefix: &str) -> Vec<String> {
    index_context(editor, prefix)
}

// ---------- Settings › Text editor › AI suggestions ----------

const PROVIDERS: &[(&str, &str)] = &[("off", "Off"), ("anthropic", "Anthropic API"), ("claude", "Claude Code CLI (logged-in account)"), ("codex", "Codex CLI (logged-in account)"), ("ollama", "Ollama (local model)")];

fn sw(name: &str) -> Rid {
    ui::find(app::window(), name)
}

fn settings_init() {
    rt::on("set.ai-save", settings_save);
    rt::on("set.ai-test", settings_test);
}

/// Fills the AI card of Settings (called when Settings shows).
pub fn settings_load() {
    let combo = sw("set.ai-provider");
    if combo == R_INVALID_ID {
        return;
    }
    let s = ai_settings();
    unsafe {
        if Rcombo_box_get_item_count(combo) == 0 {
            for (_, label) in PROVIDERS {
                Rcombo_box_add_item(combo, cstr(label).as_ptr());
            }
            Rcombo_box_set_changed_callback(combo, Some(provider_changed), std::ptr::null_mut());
        }
        let i = PROVIDERS.iter().position(|(k, _)| *k == s.provider_key()).unwrap_or(0);
        Rcombo_box_set_selected(combo, i as i32);
    }
    fill_fields(&s);
}

unsafe extern "C" fn provider_changed(_c: Rid, _i: std::os::raw::c_int, _d: *mut std::ffi::c_void) {
    rt::later(0.0, || fill_fields(&form()));
}

fn chosen_provider() -> &'static str {
    let i = unsafe { Rcombo_box_get_selected(sw("set.ai-provider")) };
    PROVIDERS.get(i.max(0) as usize).map(|p| p.0).unwrap_or("off")
}

fn fill_fields(s: &ai::Settings) {
    let p = chosen_provider();
    let (model, placeholder) = match p {
        "anthropic" => (s.anthropic_model.clone(), ai::DEFAULT_ANTHROPIC_MODEL),
        "ollama" => (s.ollama_model.clone(), ai::DEFAULT_OLLAMA_MODEL),
        "claude" => (s.cli_model.clone(), "haiku"),
        "codex" => (s.cli_model.clone(), "(the CLI's default)"),
        _ => (String::new(), ""),
    };
    ui::set_text(sw("set.ai-model"), &model);
    ui::set_attr(sw("set.ai-model"), "Placeholder", placeholder);
    let has_key = !s.anthropic_key.is_empty();
    ui::set_text(sw("set.ai-key"), "");
    ui::set_attr(sw("set.ai-key"), "Placeholder", if has_key { "•••••• saved (type to replace, empty keeps it)" } else { "sk-ant-…  (kept encrypted on this computer)" });
    ui::set_text(sw("set.ai-url"), &s.ollama_url);
    for (n, show) in [("set.ai-model", p != "off"), ("set.ai-model-label", p != "off"), ("set.ai-key", p == "anthropic"), ("set.ai-key-label", p == "anthropic"), ("set.ai-url", p == "ollama"), ("set.ai-url-label", p == "ollama")] {
        ui::visible(sw(n), show);
    }
    let note = match p {
        "anthropic" => "Fast and cheap with Claude Haiku 5.5; billed per use on your Anthropic API account (not your Claude Code plan).",
        "claude" => "Uses your logged-in Claude Code account: slower (a few seconds) and counts against your plan.",
        "codex" => "Uses your logged-in Codex account: slower and counts against your plan.",
        "ollama" => "Runs on this computer, free and offline; needs Ollama and a code model (e.g. ollama pull qwen2.5-coder:7b).",
        _ => "Off: Suggest with AI is greyed out in the editor's menu.",
    };
    ui::set_text(sw("set.ai-note"), note);
}

/// The settings as the form shows them (the key kept unless a new one is typed).
fn form() -> ai::Settings {
    let mut s = ai_settings();
    let p = chosen_provider();
    s.provider = match p {
        "anthropic" => ai::Provider::Anthropic,
        "claude" | "codex" => ai::Provider::Cli(p.into()),
        "ollama" => ai::Provider::Ollama,
        _ => ai::Provider::Off,
    };
    let model = ui::input_text(sw("set.ai-model")).trim().to_string();
    match p {
        "anthropic" => s.anthropic_model = if model.is_empty() { ai::DEFAULT_ANTHROPIC_MODEL.into() } else { model },
        "ollama" => s.ollama_model = if model.is_empty() { ai::DEFAULT_OLLAMA_MODEL.into() } else { model },
        "claude" | "codex" => s.cli_model = model,
        _ => {}
    }
    let url = ui::input_text(sw("set.ai-url")).trim().to_string();
    if p == "ollama" {
        s.ollama_url = if url.is_empty() { ai::DEFAULT_OLLAMA_URL.into() } else { url };
    }
    s
}

fn settings_save() {
    let mut s = form();
    let key = ui::input_text(sw("set.ai-key")).trim().to_string();
    if !key.is_empty() {
        match crate::secrets::protect(&key) {
            Ok(k) => s.anthropic_key = k,
            Err(e) => return ui::alert(app::window(), "Not saved", &e),
        }
    }
    if s.provider == ai::Provider::Anthropic && s.anthropic_key.is_empty() {
        return ui::alert(app::window(), "API key needed", "Type your Anthropic API key (console.anthropic.com › API keys).");
    }
    app::with(|a| a.store.set_setting(ai::SETTING, &s.to_json()));
    fill_fields(&s);
    toast(&format!("AI suggestions: {}", s.label()));
}

fn settings_test() {
    let mut s = form();
    let typed = ui::input_text(sw("set.ai-key")).trim().to_string();
    let key = if !typed.is_empty() { Some(typed) } else { crate::secrets::unprotect(&s.anthropic_key).ok() };
    if s.provider == ai::Provider::Off {
        return toast("Choose a provider first");
    }
    s.anthropic_key.clear();
    ui::set_text(sw("set.ai-note"), "Testing…");
    let req = ai::Request { path: "test.py".into(), language: "python".into(), prefix: "def add(a, b):\n    return ".into(), suffix: "\n".into(), context: vec![] };
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let r = ai::suggest(&s, &req, key);
        let secs = t0.elapsed().as_secs_f32();
        rt::post(move || {
            let text = match r {
                Ok(t) => format!("Works ({secs:.1} s): “return {}”", t.trim()),
                Err(e) => format!("Failed: {e}"),
            };
            ui::set_text(sw("set.ai-note"), &text);
        });
    });
}

// ---------- the project index (src/code/index.rs) and its patterns ----------

thread_local! {
    /// the patterns of a (project, extension), computed in the background: None while they are being found
    static PATTERNS: RefCell<std::collections::HashMap<(String, String), Option<std::sync::Arc<Vec<patterns::Pattern>>>>> = RefCell::new(std::collections::HashMap::new());
}

fn index_of(editor: Rid) -> Option<(std::sync::Arc<index::Index>, String, String)> {
    let (folder, rel, path, _) = lsp::doc_of(editor)?;
    if folder.is_empty() {
        return None;
    }
    let ix = index::existing(Path::new(&folder))?;
    let rel = path.strip_prefix(&folder).map(|r| r.to_string_lossy().into_owned()).unwrap_or(rel);
    Some((ix, folder, rel))
}

fn index_symbols(editor: Rid) -> Vec<lsp::Place> {
    let Some((_, _, path, _)) = lsp::doc_of(editor) else { return Vec::new() };
    let ext = index::ext_of(&path.to_string_lossy());
    index::document_symbols(&ui::editor_text(editor), &ext)
        .into_iter()
        .map(|s| lsp::Place {
            path: path.clone(),
            line: s.line,
            col: s.col,
            label: s.name,
            detail: if s.container.is_empty() { s.kind.label().to_string() } else { format!("{} · in {}", s.kind.label(), s.container) },
        })
        .collect()
}

/// The last name being typed in a prefix.
fn last_word(prefix: &str) -> &str {
    let start = prefix.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).map(|i| i + 1).unwrap_or(0);
    &prefix[start..]
}

fn index_context(editor: Rid, prefix: &str) -> Vec<String> {
    let Some((ix, _, rel)) = index_of(editor) else { return Vec::new() };
    let line_before = prefix.rsplit('\n').next().unwrap_or("");
    let word = last_word(prefix);
    let ctx = index::Ctx::new(&rel, line_before);
    let mut out: Vec<String> = Vec::new();
    if word.len() >= 2 {
        for it in ix.suggest(word, &ctx).into_iter().filter(|i| !matches!(i.kind, index::Kind::Word)).take(25) {
            out.push(format!("{} — {}", it.label, it.detail));
        }
    }
    // the declarations of this file: the names the model is most likely to need
    for s in ix.symbols_of(&rel).into_iter().take(30) {
        out.push(format!("{} — {} — {}", s.name, s.kind.label(), rel));
    }
    out
}

/// The patterns for a file's language: from the cache, else found in the background (None meanwhile).
fn patterns_of(ix: &std::sync::Arc<index::Index>, folder: &str, ext: &str) -> Option<std::sync::Arc<Vec<patterns::Pattern>>> {
    let key = (folder.to_string(), ext.to_string());
    if let Some(v) = PATTERNS.with(|p| p.borrow().get(&key).cloned()) {
        return v;
    }
    PATTERNS.with(|p| p.borrow_mut().insert(key.clone(), None));
    let ix = ix.clone();
    let e = ext.to_string();
    std::thread::spawn(move || {
        // after the index is built: the patterns are found in its files
        for _ in 0..600 {
            if ix.status().0 == index::Status::Ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let found = patterns::patterns_for(&ix, &e);
        rt::post(move || PATTERNS.with(|p| p.borrow_mut().insert(key, Some(found))).map(|_| ()).unwrap_or(()));
    });
    None
}

/// The project's own proposals for a completion (lsp.rs merges them with the language server's): its symbols,
/// files and modules (in a path or an import), and its repeated code patterns as snippets.
fn extra_completion(editor: Rid, prefix: &str, _folder: &str, _rel: &str, before: &str) -> Vec<(String, String, String)> {
    let Some((ix, folder, rel)) = index_of(editor) else { return Vec::new() };
    let ctx = index::Ctx::new(&rel, before);
    let server = lsp::doc_of(editor).is_some_and(|d| d.3);
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for it in ix.suggest(prefix, &ctx) {
        let path = matches!(it.kind, index::Kind::File | index::Kind::Folder);
        // with a language server, its own proposals cover the symbols: the index adds the rest, fewer of them
        if server && !path && out.len() >= 15 {
            break;
        }
        // Raven replaces the word being typed with the insert text: the whole name
        let insert = if path || it.insert.is_empty() { it.label.clone() } else { it.insert.clone() };
        if seen.insert(it.label.clone()) {
            out.push((it.label, it.detail, insert));
        }
    }
    // the code patterns of the project, by their trigger word
    if prefix.len() >= 2 {
        let ext = index::ext_of(&rel);
        if let Some(list) = patterns_of(&ix, &folder, &ext) {
            for p in patterns::complete(&list, prefix).into_iter().take(5) {
                let body = snippets::expand(&p.body, &std::collections::BTreeMap::new(), &|_| None);
                out.push((p.prefix.clone(), p.title.clone(), body));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occurrences_are_whole_words() {
        let t = "let foo = 1;\nfoo_bar(foo);\n  foo+foo";
        assert_eq!(occurrences_of(t, "foo"), vec![(0, 4, 7), (1, 8, 11), (2, 2, 5), (2, 6, 9)]);
        assert_eq!(occurrences_of(t, "o = "), vec![(0, 6, 10)]);
        assert!(occurrences_of(t, "").is_empty());
    }

    #[test]
    fn offsets_and_words() {
        assert_eq!(byte_offset("ab\ncd\ne", 1, 1), 4);
        assert_eq!(byte_offset("ab\ncd", 5, 0), 5);
        assert_eq!(word_at("x = foo_bar(1)", 6), (4, 11));
        assert_eq!(place_text("a.rs", 3, 3), "a.rs:3");
        assert_eq!(place_text("a.rs", 3, 9), "a.rs:3-9");
    }
}
