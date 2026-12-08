//! Plugin actions in a terminal window, and the plugins dialog (list, open the folder, an example).
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use raven::*;
use std::path::Path;

pub fn run_in_terminal(label: &str, command: &str, cwd: &Path, env: Vec<(String, String)>) {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="12" Width="900" Height="560">
  <VBox Spacing="8">
    <HBox Spacing="8"><Label Text="{}" TextSize="15" Slot.Fill="1"/><Button Text="Close" OnClicked="dialog.cancel"/></HBox>
    <Custom Name="plugin.term" Clip="true" Slot.Fill="1"/>
  </VBox>
</Border>"#,
        esc(label)
    );
    let content = widget_from_xml(&xml);
    let view = TermView::new(find(content, "plugin.term"));
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    // (fish has no $?: its exit status is $status)
    let status = if shell.ends_with("fish") { "$status" } else { "$?" };
    match Session::spawn(Launch { program: shell, args: vec!["-l".into(), "-c".into(), format!("{command}\nprintf '\\n\\033[90m[neximus] done, exit %s\\033[0m\\n' {status}")], cwd: cwd.to_string_lossy().into_owned(), env, banner: String::new() }, 110, 30) {
        Ok(s) => view.attach(Some(s)),
        Err(e) => return crate::views::toast_error(&e),
    }
    view.focus();
    crate::views::run_dialog_widget(content);
    if let Some(s) = view.session() {
        s.stop();
    }
}

/// The sort dropdown of the plugins dialog (src/views/sort.rs).
pub const SORT_KEY: &str = "plugins.list";
const SORT_MODES: [Mode; 4] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Kind];

/// The indexes of the actions (as `crate::plugins::run` takes them) in the order the dropdown says.
fn sorted(actions: &[crate::plugins::Action]) -> Vec<usize> {
    let used = sort::used_map(SORT_KEY);
    let mut idx: Vec<usize> = (0..actions.len()).collect();
    let keys = sort::Keys::new(|i: &usize| format!("{} · {}", actions[*i].plugin, actions[*i].label))
        .used(|i: &usize| used.get(&actions[*i].key()).copied())
        .kind(|i: &usize| if actions[*i].agent_scope { "agent".to_string() } else { "global".to_string() });
    sort::apply(&mut idx, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    idx
}

/// Draws the rows of the actions into `list` (again when the order changes) and wires their menus.
fn fill_rows(list: Rid) {
    if list == R_INVALID_ID || unsafe { Rwidget_is_valid(list) } == 0 {
        return;
    }
    let actions = crate::plugins::actions();
    let agent = crate::views::workspace::open_agent();
    ui::clear(list);
    if actions.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Text="No plugins yet. Make a folder with a plugin.json in the plugins folder (Example adds one)." Wrap="true"/>"#);
        return;
    }
    for i in sorted(&actions) {
        let a = &actions[i];
        // an action of an agent runs for the agent whose window is open
        let run = match (&agent, a.agent_scope) {
            (Some(id), true) => format!("plugin.run:{i}|{}", esc(id)),
            (None, true) => String::new(),
            _ => format!("plugin.run:{i}"),
        };
        let tip = if run.is_empty() { "Open an agent first: this action runs in its folder" } else { "Run it now (right-click for more)" };
        let row = ui::add_xml(
            list,
            &format!(
                r#"<Border Name="plugin.row:{i}" Class="card" Padding="8,6" HitTestable="true"><HBox Spacing="8"><VBox Spacing="2" Slot.Fill="1"><Label Text="{} · {}{}"/><Label Class="mono muted" Text="{}" Clip="true"/></VBox><Button Text="&#xf04b; Run" Style="Flat" Enabled="{}" Tooltip="{tip}" OnClicked="{run}" Slot.VAlign="Center"/></HBox></Border>"#,
                esc(&a.plugin),
                esc(&a.label),
                if a.agent_scope { " (agent)" } else { "" },
                esc(&a.command),
                !run.is_empty(),
            ),
        );
        let (command, dir) = (a.command.clone(), a.dir.clone());
        let runnable = !a.agent_scope || agent.is_some();
        let arg = match (&agent, a.agent_scope) {
            (Some(id), true) => format!("{i}|{id}"),
            _ => i.to_string(),
        };
        crate::views::workspace::lively::on_event(row, move |e| {
            if e.type_ != R_EVENT_MOUSE_DOWN || e.button != R_MOUSE_RIGHT {
                return false;
            }
            PICKED.with(|p| *p.borrow_mut() = (command.clone(), dir.to_string_lossy().into_owned()));
            let items = [
                ("Run", if runnable { format!("plugin.run:{arg}") } else { String::new() }),
                ("Copy the command", "plugins.copy-command".to_string()),
                ("Open its folder", "plugins.open-dir".to_string()),
            ];
            crate::ui::context_menu(crate::app::window(), e.x, e.y, &items);
            true
        });
    }
}

pub fn open_manager() {
    let dir = crate::plugins::dir();
    let several = crate::plugins::actions().len() > 1;
    let sorter = if several { sort::dropdown_with(SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last run"), (Mode::Kind, "Scope")]) } else { String::new() };
    // (PC-only: the file manager; not on the phone)
    let folder_button = if cfg!(target_os = "android") { "" } else { r#"<Button Text="Open the folder" OnClicked="plugins.folder"/>"# };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="720">
  <VBox Spacing="10">
    <WrapBox Spacing="8"><Label Text="Plugins" TextSize="16" Slot.VAlign="Center"/>{sorter}</WrapBox>
    <Label Class="dim" Text="{}" Selectable="true"/>
    <ScrollBox Height="260"><VBox Name="plugins.rows" Spacing="4"/></ScrollBox>
    <HBox Spacing="8">{folder_button}<Button Text="Add an example" OnClicked="plugins.example"/><Spacer Slot.Fill="1"/><Button Text="Close" OnClicked="dialog.cancel"/></HBox>
  </VBox>
</Border>"#,
        esc(&dir.to_string_lossy())
    );
    let content = widget_from_xml(&xml);
    let list = find(content, "plugins.rows");
    fill_rows(list);
    sort::on_change(SORT_KEY, move || fill_rows(list));
    crate::views::run_dialog_widget(content);
}

thread_local! {
    /// The command and folder of the action last right-clicked in the plugins dialog.
    static PICKED: std::cell::RefCell<(String, String)> = std::cell::RefCell::new(Default::default());
}

pub fn init() {
    crate::rt::on("plugins.open", open_manager);
    crate::rt::on("plugins.folder", || {
        let d = crate::plugins::dir();
        let _ = crate::os::fs::create_dir_all(&d);
        let _ = crate::desktop::open_external(&d.to_string_lossy());
    });
    crate::rt::on("plugins.copy-command", || {
        let c = PICKED.with(|p| p.borrow().0.clone());
        crate::ui::clipboard_set(&c);
        crate::views::motion::toast_ok("Copied");
    });
    crate::rt::on("plugins.open-dir", || {
        let d = PICKED.with(|p| p.borrow().1.clone());
        let _ = crate::desktop::open_external(&d);
    });
    crate::rt::on("plugins.example", || {
        let d = crate::plugins::dir().join("example");
        let _ = crate::os::fs::create_dir_all(&d);
        let manifest = serde_json::json!({
            "name": "Example",
            "actions": [
                {"label": "Disk usage of the agent folder", "command": "du -sh . | cut -f1", "scope": "agent"},
                {"label": "Git log (last 20)", "command": "git log --oneline -20", "scope": "agent", "terminal": true}
            ],
            "events": {"agent.waiting": "command -v notify-send >/dev/null && notify-send \"$NEXIMUS_AGENT_NAME\" \"waits for you (example plugin)\" || true"}
        });
        let _ = crate::os::fs::write(d.join("plugin.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default());
        crate::views::close_dialog(0);
        crate::views::motion::toast_ok("Example plugin added: see the command palette");
    });
    crate::rt::on_arg("plugin.run", |arg, _| {
        let (i, agent) = arg.split_once('|').map(|(i, a)| (i.to_string(), Some(a.to_string()))).unwrap_or((arg.to_string(), None));
        if let Ok(i) = i.parse::<usize>() {
            crate::plugins::run(i, agent.as_deref());
        }
    });
}
