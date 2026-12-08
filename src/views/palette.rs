//! The command palette (Ctrl+K, or `neximus --palette` from a desktop hotkey): type to find a menu, an agent (open,
//! start, stop) or an action, Enter runs it.
use crate::app;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;

thread_local! {
    static ITEMS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    static SHOWN: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn commands() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for (key, title, _) in crate::VIEWS {
        v.push((format!("Go to {title}"), format!("nav.{key}")));
    }
    v.push(("Add an agent".into(), "palette.add-agent".into()));
    v.push(("Theme: Light / Dark / System".into(), "theme.cycle".into()));
    v.push(("Search agent history".into(), "history.search".into()));
    v.push(("Recorded sessions".into(), "history.recordings".into()));
    v.push(("Plugins…".into(), "plugins.open".into()));
    v.push(("Keyboard shortcuts of this menu   (hold Ctrl)".into(), "hints.show".into()));
    v.push(("Keyboard shortcuts: every menu".into(), "help.open:tutorial:shortcuts".into()));
    v.push(("Menu rail: pin open / unpin".into(), "rail.pin".into()));
    v.push(("Menu rail: reset the order and show hidden menus".into(), "rail.reset".into()));
    let plugin_actions = crate::plugins::actions();
    for (i, pa) in plugin_actions.iter().enumerate().filter(|(_, a)| !a.agent_scope) {
        v.push((format!("{}: {}", pa.plugin, pa.label), format!("plugin.run:{i}")));
    }
    for a in app::with(|x| x.agents.clone()) {
        let id = esc(&a.id());
        let live = app::with(|x| x.manager.is_live(&a.id()));
        v.push((format!("Open {}", a.name()), format!("agent.open:{id}")));
        v.push((format!("{} {}", if live { "Stop" } else { "Start" }, a.name()), format!("agent.toggle:{id}")));
        v.push((format!("Todos of {}", a.name()), format!("agent.todo:{id}")));
        v.push((format!("Open {} in VS Code", a.name()), format!("agent.vscode:{id}")));
        v.push((format!("Terminal in {}", a.name()), format!("agent.terminal:{id}")));
        v.push((format!("History of {}", a.name()), format!("history.search:{id}")));
        v.push((format!("Review changes of {}", a.name()), format!("agent.review:{id}")));
        for (i, pa) in plugin_actions.iter().enumerate().filter(|(_, x)| x.agent_scope) {
            v.push((format!("{}: {} ({})", pa.plugin, pa.label, a.name()), format!("plugin.run:{i}|{id}")));
        }
        v.push((format!("Parallel agent of {} (git worktree)", a.name()), format!("agent.parallel:{id}")));
    }
    v.extend(crate::views::help::palette_entries());
    v.extend(crate::views::sshhelp::palette_entries());
    v.extend(crate::sync::palette_entries());
    v.extend(crate::views::editors::palette_entries());
    v.extend(crate::views::k8s::palette_entries());
    v.extend(crate::views::debug::palette_entries());
    v.extend(crate::views::quality::palette_entries());
    v
}

fn score(label: &str, q: &str) -> Option<usize> {
    if q.is_empty() {
        return Some(0);
    }
    let l = label.to_lowercase();
    if let Some(i) = l.find(q) {
        return Some(i);
    }
    let mut it = l.chars();
    q.chars().all(|c| it.any(|x| x == c)).then_some(1000 + l.len())
}

fn fill(list: Rid, q: &str) {
    let q = q.trim().to_lowercase();
    let items = ITEMS.with(|i| i.borrow().clone());
    let mut ranked: Vec<(usize, usize)> = items.iter().enumerate().filter_map(|(i, (l, _))| score(l, &q).map(|s| (s, i))).collect();
    ranked.sort();
    unsafe { Rlist_view_clear_items(list) };
    let shown: Vec<usize> = ranked.into_iter().take(60).map(|(_, i)| i).collect();
    for &i in &shown {
        unsafe { Rlist_view_add_item(list, cstr(&items[i].0).as_ptr()) };
    }
    if !shown.is_empty() {
        unsafe { Rlist_view_set_selected(list, 0) };
    }
    SHOWN.with(|s| *s.borrow_mut() = shown);
}

fn run_selected(list: Rid) {
    let sel = unsafe { Rlist_view_get_selected(list) };
    let action = SHOWN.with(|s| s.borrow().get(sel.max(0) as usize).copied()).and_then(|i| ITEMS.with(|it| it.borrow().get(i).map(|x| x.1.clone())));
    crate::views::close_dialog(1);
    if let Some(a) = action {
        crate::rt::later(0.0, move || unsafe { Raction_fire(cstr(&a).as_ptr(), R_INVALID_ID) });
    }
}

pub fn open() {
    pick("Type a command, a menu or an agent…", commands());
}

/// The palette with other entries: (label, action fired when it is chosen). The editor's Go to Symbol, Find All
/// References and Quick Fix choose with it.
pub fn pick(placeholder: &str, items: Vec<(String, String)>) {
    ITEMS.with(|i| *i.borrow_mut() = items);
    let xml = format!(r#"<Border Class="dialog panel" Padding="14" Width="640" Height="460">
  <VBox Spacing="8">
    <TextInput Name="palette.q" Placeholder="{}"/>
    <ListView Name="palette.list" Slot.Fill="1"/>
    <Label Class="muted" Text="Enter runs · Esc closes · ↑↓ choose · hold Ctrl in a menu: its shortcuts"/>
  </VBox>
</Border>"#, esc(placeholder));
    let content = widget_from_xml(&xml);
    let q = find(content, "palette.q");
    let list = find(content, "palette.list");
    fill(list, "");
    ui::on_text_changed(q, move |t| fill(list, &t));
    ui::on_text_committed(q, move |_| run_selected(list));
    crate::views::on_list_activate(list, move |_| run_selected(list));
    // ↑ ↓ move in the list while typing
    unsafe extern "C" fn keys(_w: Rid, e: *const REvent, d: *mut std::ffi::c_void) -> i32 {
        let e = &*e;
        let list = d as usize as Rid;
        if e.type_ == R_EVENT_KEY_DOWN && (e.key == R_KEY_DOWN || e.key == R_KEY_UP) {
            let n = Rlist_view_get_item_count(list);
            if n > 0 {
                let cur = Rlist_view_get_selected(list).max(0);
                let next = if e.key == R_KEY_DOWN { (cur + 1).min(n - 1) } else { (cur - 1).max(0) };
                Rlist_view_set_selected(list, next);
                Rlist_view_scroll_to_item(list, next);
            }
            return 1;
        }
        0
    }
    unsafe { Rwidget_set_event_callback(q, Some(keys), list as usize as *mut std::ffi::c_void) };
    unsafe { Rwidget_focus(q) };
    let _ = crate::views::run_dialog_widget(content);
}
