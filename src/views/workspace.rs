//! The Workspace menu: the agents (cards on the right), and the agent window over the network with the agent's
//! files and editor, its CLI, its todos and notes, Git and its details. Ported from legacy/public/js/app.js and
//! agent-files.js.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::agents::{self, Agent, START_TYPES};
use crate::app;
use crate::rt;
use crate::term::{Activity, State, TermView};
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[path = "ws_lively.rs"]
pub mod lively;
#[path = "ws_publish.rs"]
pub mod publish_agent;
use lively::Row;
use crate::views::sort;

/// Folders that are listed but not opened by themselves (heavy, and rarely what you edit).
const HEAVY: &[&str] = &["node_modules", ".git", "vendor", "dist", "build", ".next", ".nuxt", "target", ".venv", "venv", "__pycache__", ".cache", ".gradle", ".idea", "coverage", ".turbo", ".svelte-kit"];

struct TreeNode {
    rel: String,
    dir: bool,
    loaded: bool,
}

struct EditorTab {
    rel: String,
    editor: Rid,
    original: String,
}

/// A terminal tab of an agent besides its CLI (held by the terminal daemon when it runs: it survives the app).
#[derive(Clone)]
struct ShellTab {
    key: String,
    title: String,
    session: std::sync::Arc<crate::term::Session>,
}

#[derive(Default)]
struct Ws {
    /// agent id -> its shell tabs, and the tab shown (0 = the agent's CLI, n = shells[n-1])
    shells: HashMap<String, Vec<ShellTab>>,
    active_tab: HashMap<String, usize>,
    open: Option<String>,
    /// the width the dashboard's cards were laid out for
    grid_width: f32,
    /// the agents of the cards, in the order drawn
    drawn_order: Vec<String>,
    card_width: f32,
    term: Option<Rc<TermView>>,
    tree: HashMap<Rid, TreeNode>,
    root: String,
    selected_rel: String,
    editors: Vec<EditorTab>,
    note: Option<String>,
    note_ids: Vec<String>,
    /// the file tree being loaded (a newer load wins)
    tree_gen: u64,
    /// folders to open again once the tree is listed again
    reexpand: Vec<String>,
    /// once the tree is listed again: the item to select and the scroll offset
    tree_restore: Option<(String, f32)>,
    /// the saved state of each agent's window (Settings "workspaceViews"), read at the first use
    views: Option<HashMap<String, ViewSave>>,
    /// what was written last (nothing is written while it is the same)
    views_written: String,
    /// an agent's window is being put back as it was: its state is not captured meanwhile
    restoring: bool,
    save_pending: bool,
    /// the todos were laid out for a phone (their buttons under the title)
    todos_narrow: bool,
    max: bool,
    filter: String,
    signature: String,
    /// the open agent's CLI folded into a strip under the editor, and its file tree folded away
    cli_folded: bool,
    tree_hidden: bool,
    /// the Agents list beside an open agent hidden (Settings "workspaceAgentsHidden"), read at the first use
    agents_hidden: Option<bool>,
    /// Focus mode: what was folded before it (CLI, tree, Agents list), put back when it ends
    focus_prev: Option<(bool, bool, bool)>,
    /// the running agents of the switch box beside Start / Stop, and what they were drawn for
    switch_ids: Vec<String>,
    switch_sig: String,
}

thread_local! {
    static WS: RefCell<Ws> = RefCell::new(Ws::default());
}

fn ws<R>(f: impl FnOnce(&mut Ws) -> R) -> R {
    WS.with(|w| f(&mut w.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn toast(text: &str) {
    crate::views::toast(text);
}

// ---------- the cards ----------

fn status_of(id: &str) -> (&'static str, &'static str, &'static str) {
    // (label, class of the dot, ON/OFF)
    app::with(|a| match a.manager.session(id) {
        None => ("stopped", "muted", "OFF"),
        Some(s) => match s.state() {
            State::Running => match s.activity() {
                Some(Activity::Working) => ("working", "good", "ON"),
                Some(Activity::Waiting) => ("your turn", "warn", "ON"),
                _ => ("running", "accent", "ON"),
            },
            State::Stopping => ("stopping", "warn", "ON"),
            State::Stopped => ("stopped", "muted", "OFF"),
            State::Exited => ("exited", "bad", "OFF"),
        },
    })
}

/// "working", "your turn", "running", "stopping", "stopped" or "exited".
pub fn status_label(id: &str) -> &'static str {
    status_of(id).0
}

/// A card of the dashboard: the agent's state (with a glow that breathes in its colour), what its CLI printed last,
/// git and todos, today's usage, a reply box when it waits for you, and its actions.
fn card(a: &Agent, usage: Option<(String, String, f32)>, width: f32) -> String {
    let id = esc(&a.id());
    let (status, _, on) = status_of(&a.id());
    let live = on == "ON";
    // the colour of the state: working green, your turn amber, running blue, ended red, stopped grey
    let color = match status {
        "working" => "#34d399",
        "your turn" | "stopping" => "#fbbf24",
        "running" => "#4da3ff",
        "exited" => "#ff5470",
        _ => "#64748f",
    };
    let pulse = match status {
        "working" | "your turn" | "running" | "exited" | "stopping" => color,
        _ => "none",
    };
    let home = crate::store::home().to_string_lossy().into_owned();
    let folder = a.folder();
    let short = if !home.is_empty() && folder.starts_with(&home) { format!("~{}", &folder[home.len()..]) } else { folder.clone() };
    let task = app::with(|x| crate::views::tools::tools_core::last_status(&x.store, &a.folder()))
        .map(|(t, ok)| format!(r#"<Label Class="{}" Text="{} {}" Tooltip="Last task (Tools)" Slot.VAlign="Center"/>"#, if ok { "good" } else { "bad" }, if ok { "✓" } else { "✗" }, esc(&t)))
        .unwrap_or_default();
    let usage = match usage {
        Some((text, tip, ratio)) => format!(
            r#"<HBox Spacing="8" Tooltip="{}"><ProgressBar Value="{:.3}" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/></HBox>"#,
            esc(&tip), ratio.clamp(0.02, 1.0), esc(&text)
        ),
        None => r#"<HBox Spacing="8" Tooltip="No usage logged today in this folder"><ProgressBar Value="0" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="mono muted" Text="0 today" Slot.VAlign="Center"/></HBox>"#.to_string(),
    };
    let line = if live { crate::views::mission::last_line(&a.id()) } else { String::new() };
    let line_text = if !line.is_empty() {
        line
    } else if live {
        "…".to_string()
    } else {
        match status {
            "exited" => "The CLI ended with an error.".into(),
            _ => "Not running.".into(),
        }
    };
    let since = if matches!(status, "working" | "your turn") { format!(" {}", crate::views::mission::since(&a.id())) } else { String::new() };
    let todos = agent_todos(&a.id());
    let open_todos = todos.iter().filter(|t| t["status"].as_str() != Some("done")).count();
    let reply = if status == "your turn" {
        format!(
            r#"<HBox Spacing="6"><TextInput Name="mission.reply.{id}" Placeholder="Answer… (Enter sends it to the CLI)" Slot.Fill="1"/><Button Text="&#xf1d8;  Send" Tooltip="Type it into the CLI and press Enter" OnClicked="mission.reply:{id}"/></HBox>"#
        )
    } else {
        String::new()
    };
    // the account its CLI runs with (or starts with): green while it runs with it, red at its usage limit
    let account = match crate::views::accounts::account_note(a) {
        Some(n) => format!(
            r#"<Label Class="muted" Text="·" Slot.VAlign="Center"/><Button Style="Flat" Metric.PaddingX="4" Metric.PaddingY="0" Tooltip="{}" OnClicked="agent.account:{id}" Slot.VAlign="Center"><Label Class="{}" Text="&#xf007; {} &#xf0d7;"/></Button>"#,
            esc(&n.detail),
            if n.limited { "bad" } else if n.running { "good" } else { "dim" },
            esc(&n.name),
        ),
        None => String::new(),
    };
    // moved to another account at a usage limit, and the quota of its default account is back
    let back = match crate::views::accounts::return_offer(a) {
        Some(account) => format!(
            r#"<HBox Spacing="6"><Label Class="good" Text="Quota of {name} was reset" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Back to {name}" Tooltip="Starts the CLI again with its own account and resumes the chat (it goes back by itself at its next start)" OnClicked="agent.back-default:{id}"/></HBox>"#,
            name = esc(&account)
        ),
        None => String::new(),
    };
    let icon = |glyph: &str, tip: &str, action: &str| format!(r#"<Button Text="{glyph}" Style="Flat" Metric.FontSize="16" Metric.PaddingX="9" Tooltip="{tip}" OnClicked="{action}:{id}"/>"#);
    format!(
        r##"<Border Name="dash.card.{id}" Class="card" Padding="14,12" Width="{width:.0}" Pulse="{pulse}" HitTestable="true">
  <VBox Spacing="8">
    <HBox Spacing="8">
      <Label Text="●" Color="{color}" Slot.VAlign="Center"/>
      <Label Name="dash.name.{id}" Text="{name}" TextSize="15" Slot.Fill="1" Clip="true" Slot.VAlign="Center"/>
      <Border Background="{color}26" BorderColor="{color}66" BorderWidth="1" CornerRadius="9" Padding="8,1" Slot.VAlign="Center"><Label Name="dash.status.{id}" Text="{status}{since}" Color="{color}" TextSize="11"/></Border>
      <Button Text="{toggle}" Style="{tstyle}" Tooltip="{ttip}" OnClicked="agent.toggle:{id}" Slot.VAlign="Center"/>
      {b_more}
    </HBox>
    <HBox Spacing="6"><Label Class="dim" Text="{kind}" Slot.VAlign="Center"/>{account}<Label Class="muted" Text="·" Slot.VAlign="Center"/><Label Class="mono muted" Text="{short}" Tooltip="{folder}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/>{task}</HBox>
    <Border Background="#00000022" CornerRadius="8" Padding="8,6"><Label Name="dash.line.{id}" Class="mono" Text="{line}" Wrap="true" MaxHeight="40" Clip="true"/></Border>
    <HBox Spacing="12"><Label Name="dash.git.{id}" Class="dim" Text="" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="dim" Text="&#xf0ae; {open_todos}/{all_todos}" Tooltip="Open todos / all" Slot.VAlign="Center"/></HBox>
    {usage}
    {publish}
    {back}
    {reply}
    <WrapBox Spacing="4">
      <Button Text="&#xf06a9;  Open" Style="Primary" Tooltip="Files, editor and terminal" OnClicked="agent.open:{id}"/>
      {b_todo}{b_code}{b_folder}{b_term}{b_git}{b_pub}
    </WrapBox>
  </VBox>
</Border>"##,
        name = esc(&a.name()),
        folder = esc(&folder),
        short = esc(&short),
        kind = esc(a.type_label()),
        line = esc(&line_text),
        all_todos = todos.len(),
        toggle = if live { "&#xf04d;" } else { "&#xf04b;" },
        tstyle = if live { "Default" } else { "Flat" },
        ttip = if live { "Stop the agent" } else { "Start the agent" },
        b_todo = icon("&#xf0ae;", "Todos", "agent.todo"),
        // (PC-only: not on the phone)
        b_code = if cfg!(target_os = "android") { String::new() } else { icon("&#xf121;", "Open in VS Code", "agent.vscode") },
        b_folder = if cfg!(target_os = "android") { String::new() } else { icon("&#xf07b;", "Open the folder", "agent.folder") },
        b_term = icon("&#xf120;", "New terminal tab", "agent.terminal"),
        b_git = icon("&#xe725;", "Git", "agent.git"),
        b_pub = icon("&#xf135;", "Publish with the agent: let it write a deploy flow", "agent.publish"),
        publish = publish_agent::strip_xml(&a.id()),
        b_more = icon("&#xf141;", "More: rename, edit, delete, review, parallel agent… (or right-click the card) · drag cards to reorder them, drop files on one to mention, copy or attach them", "agent.more"),
    )
}

/// A row of the compact list beside an open agent window: switch agents in one click.
fn mini(a: &Agent, open: bool) -> String {
    let (status, _, _) = status_of(&a.id());
    let color = match status {
        "working" => "#34d399",
        "your turn" | "stopping" => "#fbbf24",
        "running" => "#4da3ff",
        "exited" => "#ff5470",
        _ => "#64748f",
    };
    let account = crate::views::accounts::account_note(a).map(|n| format!(" · account {}", n.name)).unwrap_or_default();
    format!(
        r##"<Button Name="mini.{id}" Style="{style}" Tooltip="{status}{account} · double-click to rename · drag to reorder · right-click for more" OnClicked="agent.open:{id}"><HBox Spacing="8"><Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Name="mini.name.{id}" Text="{name}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox></Button>"##,
        style = if open { "Primary" } else { "Flat" },
        name = esc(&a.name()),
        status = esc(status),
        account = esc(&account),
        id = esc(&a.id()),
    )
}

/// Today's tokens of each agent (from the usage logs, read in the background), as (text, tooltip, share of the
/// busiest agent).
fn usage_of(agents: &[Agent]) -> std::collections::HashMap<String, (String, String, f32)> {
    let mut out = std::collections::HashMap::new();
    let Some(view) = crate::views::settings::local::usage::last() else { return out };
    let max = agents.iter().filter_map(|a| view.by_agent.get(&a.id()).map(|(_, s)| s.today.total)).max().unwrap_or(0).max(1);
    for a in agents {
        if let (Some((text, tip)), Some((_, s))) = (crate::views::settings::local::usage::agent_pill(&view, &a.id()), view.by_agent.get(&a.id())) {
            out.insert(a.id(), (text, tip, s.today.total as f32 / max as f32));
        }
    }
    out
}

pub fn render_list() {
    render_list_with(false);
}

fn render_list_with(stagger: bool) {
    let keep = draw_list(stagger);
    // the views stay where they were, without a smooth scroll from the top and back
    for (sb, x, y) in keep {
        if sb != R_INVALID_ID {
            unsafe { Rscroll_box_set_offset_now(sb, x, y) };
        }
    }
}

/// Draws the cards and the compact list; returns the scroll boxes with their offsets from before.
fn draw_list(stagger: bool) -> [(Rid, f32, f32); 2] {
    let filter = ws(|w| w.filter.to_lowercase());
    let agents = app::with(|a| a.agents.clone());
    let grid = w("agents.grid");
    // the cards are drawn again (a status changed...): the dashboard and the compact list keep their scroll
    let keep = [w("dash.scroll"), unsafe { Rwidget_get_parent(w("agents.list")) }].map(|sb| {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        unsafe { Rscroll_box_get_offset(sb, &mut x, &mut y) };
        (sb, x, y)
    });
    // as many columns as fit (cards 300 px or wider), the cards stretched to fill the row (measured before the
    // cards go: a layout of an empty grid would pull the views to their top)
    let (mut gx, mut gy, mut gw, mut gh) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rwidget_get_rect(grid, &mut gx, &mut gy, &mut gw, &mut gh) };
    // their height is held meanwhile, so that no layout in between finds the views too long for their content
    let list = w("agents.list");
    let (mut lx, mut ly, mut lw, mut lh) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rwidget_get_rect(list, &mut lx, &mut ly, &mut lw, &mut lh) };
    let holders = [
        ui::add_xml(unsafe { Rwidget_get_parent(grid) }, &format!(r#"<Spacer Height="{:.0}"/>"#, gh.max(0.0))),
        ui::add_xml(unsafe { Rwidget_get_parent(list) }, &format!(r#"<Spacer Height="{:.0}"/>"#, lh.max(0.0))),
    ];
    ui::clear(grid);
    let usage = usage_of(&agents);
    // who needs you first: your turn, working, running, then the others
    let rank = |a: &Agent| match status_of(&a.id()).0 {
        "your turn" => 0,
        "working" => 1,
        "running" | "stopping" => 2,
        "exited" => 3,
        _ => 4,
    };
    // the order chosen in "Sort:" (name by default; the dragged order is "Manual")
    let _ = rank;
    let sorted_owned = sorted_agents(&agents);
    let sorted: Vec<&Agent> = sorted_owned.iter().collect();
    let _ = (gx, gy, lx, ly, lw);
    // (a little room for the scroll bar, which shows once the cards are there)
    let avail = if gw > 100.0 { gw - 14.0 } else { 1000.0 };
    let cols = ((avail + 12.0) / (300.0 + 12.0)).floor().max(1.0);
    let width = ((avail - 12.0 * (cols - 1.0)) / cols).floor() - 1.0;
    ws(|w| {
        w.grid_width = gw;
        w.card_width = width;
    });
    let mut shown = 0;
    for a in sorted {
        let (status, _, _) = status_of(&a.id());
        let hay = format!("{} {} {} {}", a.name(), a.folder(), a.type_label(), status).to_lowercase();
        if !filter.is_empty() && !hay.contains(&filter) {
            continue;
        }
        let c = ui::add_xml(grid, &card(a, usage.get(&a.id()).cloned(), width));
        if stagger {
            unsafe { Rwidget_play_transition(c, R_TRANSITION_FLY_UP, shown as f32 * 0.035) };
        }
        agent_row(c, a, true);
        let idc = a.id();
        let input = w(&format!("mission.reply.{}", a.id()));
        if input != R_INVALID_ID {
            ui::on_text_committed(input, move |_| crate::views::mission::reply(&idc));
        }
        shown += 1;
    }
    if agents.is_empty() {
        ui::add_xml(grid, r#"<VBox Spacing="8" Slot.Padding="8,30"><Label Text="No agents yet" TextSize="16"/><Label Class="muted" Wrap="true" Text="+ Add agent (top right) runs Claude Code, Codex, Gemini, OpenCode, a shell or your own command in a project folder."/></VBox>"#);
    }
    ui::set_text(w("agents.count"), &shown.to_string());
    // the compact list beside an open agent window
    ui::clear(list);
    let open = ws(|w| w.open.clone());
    for a in sorted_owned.iter() {
        let row = ui::add_xml(list, &mini(a, open.as_deref() == Some(a.id().as_str())));
        agent_row(row, a, false);
    }
    for h in holders {
        unsafe { Rwidget_destroy(h) };
    }
    live_lines();
    counters(&agents);
    let order: Vec<String> = sorted_owned.iter().map(|a| a.id()).collect();
    ws(|w| {
        w.signature = signature(&agents);
        w.drawn_order = order;
    });
    keep
}

/// A state changed but the cards keep their order: only the cards (and rows of the compact list) whose state changed
/// are drawn again, in place: the dashboard does not move. False when the order or the agents changed (draw all).
fn refresh_changed_cards(agents: &[Agent]) -> bool {
    let order: Vec<String> = sorted_agents(agents).iter().map(|a| a.id()).collect();
    if ws(|w| w.drawn_order != order) || !ws(|w| w.filter.is_empty()) {
        return false;
    }
    let before: HashMap<String, String> = ws(|w| {
        w.signature.split(',').filter_map(|p| p.rsplit_once(':')).map(|(id, st)| (id.to_string(), st.to_string())).collect()
    });
    let grid = w("agents.grid");
    let gw = ws(|w| w.card_width);
    let usage = usage_of(agents);
    let open = ws(|w| w.open.clone());
    for a in agents {
        let id = a.id();
        if before.get(&id).map(String::as_str) == Some(status_of(&id).0) {
            continue;
        }
        // the card: a new one at the same place
        let old = w(&format!("dash.card.{id}"));
        if old != R_INVALID_ID && gw > 0.0 {
            let index = (0..unsafe { Rwidget_get_child_count(grid) }).find(|i| unsafe { Rwidget_get_child(grid, *i) } == old);
            if let Some(i) = index {
                unsafe { Rwidget_destroy(old) };
                let c = widget_from_xml(&card(a, usage.get(&id).cloned(), gw));
                unsafe { Rwidget_insert_child(grid, c, i) };
                agent_row(c, a, true);
                let input = find(c, &format!("mission.reply.{id}"));
                if input != R_INVALID_ID {
                    let idc = id.clone();
                    ui::on_text_committed(input, move |_| crate::views::mission::reply(&idc));
                }
            }
        }
        // its row of the compact list
        let list = w("agents.list");
        let old = w(&format!("mini.{id}"));
        if old != R_INVALID_ID {
            let index = (0..unsafe { Rwidget_get_child_count(list) }).find(|i| unsafe { Rwidget_get_child(list, *i) } == old);
            if let Some(i) = index {
                unsafe { Rwidget_destroy(old) };
                let row = widget_from_xml(&mini(a, open.as_deref() == Some(id.as_str())));
                unsafe { Rwidget_insert_child(list, row, i) };
                agent_row(row, a, false);
            }
        }
    }
    live_lines();
    counters(agents);
    ws(|w| w.signature = signature(agents));
    true
}

// ---------- the agents' order, renaming, files dropped on an agent ----------

/// The order the user dragged the agents into (Settings "agentOrder"; empty: by state).
fn agent_order() -> Vec<String> {
    app::with(|a| a.store.setting("agentOrder"))
        .and_then(|v| v.as_array().map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default()
}

/// The list key of the agents in "Sort:" (setting "sort.agents") and the orders offered.
const SORT_LIST: &str = "agents";
const SORT_MODES: [sort::Mode; 8] = [
    sort::Mode::NameAsc,
    sort::Mode::NameDesc,
    sort::Mode::LastUsed,
    sort::Mode::Newest,
    sort::Mode::Oldest,
    sort::Mode::Status,
    sort::Mode::Kind,
    sort::Mode::Manual,
];

/// The agents in the order chosen in "Sort:" (Status: your turn, working, running, exited, stopped).
fn sorted_agents(agents: &[Agent]) -> Vec<Agent> {
    let used = sort::used_map(SORT_LIST);
    let keys = sort::Keys::new(|a: &Agent| a.name())
        .used(move |a: &Agent| used.get(&a.id()).copied())
        .created(|a: &Agent| a.0.get("createdAt").and_then(sort::time_of))
        .status(|a: &Agent| {
            let st = status_of(&a.id()).0;
            let rank = match st {
                "your turn" => 0,
                "working" => 1,
                "running" | "stopping" => 2,
                "exited" => 3,
                _ => 4,
            };
            format!("{rank} {st}")
        })
        .kind(|a: &Agent| a.type_label().to_string())
        .manual("agentOrder", |a: &Agent| a.id());
    let mut v = agents.to_vec();
    sort::apply(&mut v, sort::mode(SORT_LIST, &SORT_MODES), &keys);
    v
}

/// Every agent in the order shown.
fn shown_order() -> Vec<String> {
    let agents = app::with(|a| a.agents.clone());
    sorted_agents(&agents).iter().map(|a| a.id()).collect()
}

/// An agent card (or a row of the compact list) dropped before or after another.
fn move_agent(dragged: &str, over: &str, after: bool) {
    let before = agent_order();
    let mode_before = sort::mode(SORT_LIST, &SORT_MODES);
    let ids = lively::moved(&shown_order(), dragged, over, after);
    app::with(|a| a.store.set_setting("agentOrder", &json!(ids)));
    sort::dragged(SORT_LIST); // a dragged order: "Sort: Manual"
    render_list_with(false);
    let name = app::with(|a| a.agent(dragged)).map(|a| a.name()).unwrap_or_default();
    lively::undoable(
        &format!("Moved {name}"),
        move || {
            app::with(|a| a.store.set_setting("agentOrder", &json!(before)));
            sort::set_mode(SORT_LIST, mode_before);
            render_list_with(false);
        },
        || {},
    );
}

/// Drag, drop files, right click and double click on a card (`card`) or a row of the compact list.
fn agent_row(widget: Rid, a: &Agent, card: bool) {
    let id = a.id();
    let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
    let mut row = Row::new(widget, "nx-agent", &id, &format!("\u{f0c0}  {}", a.name()))
        .menu(move |x, y| card_menu(&i1, x, y))
        .reorder(move |dragged, after| move_agent(&dragged, &i2, after))
        .files(move |paths, x, y| files_menu(&i3, paths, x, y))
        .double(move |x, y| {
            let label = w(&format!("{}.{i4}", if card { "dash.name" } else { "mini.name" }));
            if !card || lively::hit(label, x, y) {
                let i = i4.clone();
                rt::later(0.0, move || rename_agent_inline(&i, if card { Place::Card } else { Place::Mini }));
            } else {
                let i = i4.clone();
                rt::later(0.0, move || open(&i, 0));
            }
            true
        });
    if card {
        row = row.horizontal();
    }
    row.build();
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Card,
    Mini,
    Header,
}

/// Renames an agent in place: on its card, its row of the compact list or the title of its window.
fn rename_agent_inline(id: &str, place: Place) {
    let Some(a) = app::with(|x| x.agent(id)) else { return };
    let (label, slot) = match place {
        Place::Header => (w("aw.name"), r#"Width="260""#),
        Place::Card => (w(&format!("dash.name.{id}")), r#"Slot.Fill="1" Slot.VAlign="Center""#),
        Place::Mini => (w(&format!("mini.name.{id}")), r#"Slot.Fill="1" Slot.VAlign="Center""#),
    };
    if label == R_INVALID_ID {
        return rename_agent_prompt(id);
    }
    let idc = id.to_string();
    lively::rename_in_place(label, &a.name(), slot, move |name| rename_agent(&idc, &name));
}

fn rename_agent_prompt(id: &str) {
    let Some(a) = app::with(|x| x.agent(id)) else { return };
    if let Some(name) = crate::views::prompt("Rename agent", "", &a.name()) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if !name.is_empty() && name != a.name() {
            rename_agent(id, &name);
        }
    }
}

fn rename_agent(id: &str, name: &str) {
    let Some(a) = app::with(|x| x.agent(id)) else { return };
    let mut data = a.0.clone();
    data["name"] = json!(name);
    app::with(|x| {
        x.store.put("agents", id, &data);
        x.reload_agents();
    });
    render_list();
    if ws(|w| w.open.as_deref() == Some(id)) {
        header(id);
        crumb();
    }
    crate::views::motion::toast_ok(&format!("Renamed to {name}"));
}

/// Which agent is renamed by the menus' "Rename": in place where it shows.
fn rename_agent_action(id: &str) {
    let open = ws(|w| w.open.clone());
    let (narrow, max) = (crate::views::responsive::narrow(), ws(|w| w.max));
    if open.as_deref() == Some(id) {
        rename_agent_inline(id, Place::Header);
    } else if open.is_some() && !narrow && !max && w(&format!("mini.name.{id}")) != R_INVALID_ID {
        rename_agent_inline(id, Place::Mini);
    } else if open.is_none() && app::with(|a| a.view == "agents") && w(&format!("dash.name.{id}")) != R_INVALID_ID {
        rename_agent_inline(id, Place::Card);
    } else {
        rename_agent_prompt(id);
    }
}

thread_local! {
    /// The files last dropped on an agent, for the menu that asks what to do with them.
    static DROPPED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn short_names(paths: &[String]) -> String {
    let names: Vec<String> = paths.iter().take(3).map(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone())).collect();
    let more = if paths.len() > 3 { format!(" +{}", paths.len() - 3) } else { String::new() };
    format!("{}{more}", names.join(", "))
}

/// Files dropped on an agent: mention them in its CLI, copy them into its folder, attach them to a note or make a
/// todo of them.
fn files_menu(id: &str, paths: Vec<String>, x: f32, y: f32) {
    if paths.is_empty() {
        return;
    }
    let live = app::with(|a| a.manager.session(id)).is_some_and(|s| s.is_live());
    let head = format!("{} · {}", if paths.len() == 1 { "1 file".to_string() } else { format!("{} files", paths.len()) }, short_names(&paths));
    DROPPED.with(|d| *d.borrow_mut() = paths);
    let e = esc(id);
    let items: Vec<(&str, String)> = vec![
        (head.as_str(), String::new()),
        ("-", String::new()),
        (if live { "Mention in the CLI" } else { "Mention in the CLI (start the agent first)" }, if live { format!("agent.drop-mention:{e}") } else { String::new() }),
        ("Copy into the agent folder", format!("agent.drop-copy:{e}")),
        ("Attach to a new note", format!("agent.drop-note:{e}")),
        ("New todo with these files", format!("agent.drop-todo:{e}")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

/// How a CLI is told about a file: `@path` for Claude Code and OpenCode, the path (quoted when needed) else.
fn mention_text(kind: &str, folder: &str, paths: &[String]) -> String {
    let base = folder.trim_end_matches('/');
    let mut out = String::new();
    for p in paths {
        let rel = Path::new(p).strip_prefix(base).ok().map(|r| r.to_string_lossy().into_owned()).filter(|r| !r.is_empty()).unwrap_or_else(|| p.clone());
        let quoted = if rel.contains(char::is_whitespace) || rel.contains(['\'', '"', '$', '`']) { format!("\"{}\"", rel.replace('"', "\\\"")) } else { rel };
        if kind == "claude" || kind == "opencode" {
            out.push('@');
        }
        out.push_str(&quoted);
        out.push(' ');
    }
    out
}

fn drop_mention(id: &str) {
    let paths = DROPPED.with(|d| d.borrow().clone());
    let Some(a) = app::with(|x| x.agent(id)) else { return };
    let Some(s) = app::with(|x| x.manager.session(id)).filter(|s| s.is_live()) else {
        return crate::views::toast_error(&format!("{} is not running: start it first.", a.name()));
    };
    s.write(mention_text(&a.kind(), &a.folder(), &paths).as_bytes());
    if ws(|w| w.open.as_deref() == Some(id) && w.active_tab.get(id).copied().unwrap_or(0) == 0) {
        if let Some(t) = ws(|w| w.term.clone()) {
            t.focus();
        }
    }
    crate::views::motion::toast_ok(&format!("Mentioned {} in {}'s CLI", short_names(&paths), a.name()));
}

/// A name that is free in `dir`: "name", else "name (2).ext", "name (3).ext"…
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.nx_exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.nx_exists()).unwrap_or(first)
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<u64> {
    if from.nx_is_dir() {
        crate::os::fs::create_dir_all(to)?;
        let mut n = 0;
        for e in crate::os::fs::read_dir(from)?.flatten() {
            n += copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(n)
    } else {
        crate::os::fs::copy(from, to).map(|_| 1)
    }
}

/// Copies files and folders into `dir` (off the UI thread); `done` gets how many files were copied, or the error.
fn copy_into(paths: Vec<String>, dir: PathBuf, done: impl FnOnce(Result<usize, String>) + 'static) {
    let done = SendBox(Box::new(done));
    std::thread::spawn(move || {
        let mut n = 0;
        let mut err = None;
        for p in &paths {
            let src = Path::new(p);
            let Some(name) = src.file_name() else { continue };
            if dir.starts_with(src) {
                err = Some(format!("{} cannot be copied into itself", name.to_string_lossy()));
                continue;
            }
            match copy_all(src, &free_name(&dir, &name.to_string_lossy())) {
                Ok(c) => n += c as usize,
                Err(e) => err = Some(format!("{}: {e}", name.to_string_lossy())),
            }
        }
        let result = match err {
            Some(e) if n == 0 => Err(e),
            Some(e) => {
                rt::post(move || crate::views::toast_error(&e));
                Ok(n)
            }
            None => Ok(n),
        };
        rt::post(move || {
            let d = done;
            (d.0)(result)
        });
    });
}

/// A closure made on the UI thread, carried through another thread and run back on the UI thread.
struct SendBox(Box<dyn FnOnce(Result<usize, String>)>);
unsafe impl Send for SendBox {}

fn drop_copy(id: &str) {
    let paths = DROPPED.with(|d| d.borrow().clone());
    let Some(a) = app::with(|x| x.agent(id)) else { return };
    let (name, folder) = (a.name(), a.folder());
    let idc = id.to_string();
    copy_into(paths, PathBuf::from(&folder), move |r| match r {
        Ok(n) => {
            crate::views::motion::toast_ok(&format!("Copied {n} file{} into {name}'s folder", if n == 1 { "" } else { "s" }));
            if ws(|w| w.open.as_deref() == Some(idc.as_str())) {
                refresh_tree();
            }
        }
        Err(e) => crate::views::toast_error(&e),
    });
}

fn drop_todo(id: &str) {
    let paths = DROPPED.with(|d| d.borrow().clone());
    let now = agents::chrono_now();
    let todo = json!({"id": agents::uuid(), "agentId": id, "title": format!("Look at {}", short_names(&paths)), "notes": paths.join("\n"), "status": "todo", "priority": "normal", "due": "",
        "createdAt": now, "updatedAt": now, "sentAt": null, "sentCount": 0, "doneAt": null});
    app::with(|a| a.store.put("todos", todo["id"].as_str().unwrap(), &todo));
    if ws(|w| w.open.as_deref() == Some(id)) {
        render_todos();
    }
    render_list();
    crate::views::motion::toast_ok("Todo added");
}

/// What changes without a change of state, written in place (a reply being typed stays): the last line of each
/// running CLI, how long it has been in its state, git.
fn live_lines() {
    let agents = app::with(|a| a.agents.clone());
    for a in &agents {
        let id = a.id();
        let line = w(&format!("dash.line.{id}"));
        if line == R_INVALID_ID {
            continue;
        }
        let (status, _, on) = status_of(&id);
        if on == "ON" {
            let t = crate::views::mission::last_line(&id);
            if !t.is_empty() {
                ui::set_text(line, &t);
            }
        }
        if matches!(status, "working" | "your turn") {
            ui::set_text(w(&format!("dash.status.{id}")), &format!("{status} {}", crate::views::mission::since(&id)));
        }
        let g = crate::views::mission::git(&a.folder());
        ui::set_text(
            w(&format!("dash.git.{id}")),
            &match g {
                Some(g) if !g.branch.is_empty() => format!("\u{e725} {}{}", g.branch, if g.changed > 0 { format!(" · {} changed", g.changed) } else { String::new() }),
                Some(_) => "not a git repository".into(),
                None => String::new(),
            },
        );
    }
}

fn counters(agents: &[Agent]) {
    let (mut running, mut working, mut turn) = (0, 0, 0);
    for a in agents {
        match status_of(&a.id()).0 {
            "working" => { running += 1; working += 1 }
            "your turn" => { running += 1; turn += 1 }
            "running" | "stopping" => running += 1,
            _ => {}
        }
    }
    ui::set_text(w("count.agents"), &format!("{} agents", agents.len()));
    ui::set_text(w("count.running"), &format!("● {running} running"));
    ui::set_text(w("count.working"), &format!("⟳ {working} working"));
    ui::set_text(w("count.turn"), &format!("✦ {turn} your turn"));
    crumb();
}

fn signature(agents: &[Agent]) -> String {
    agents.iter().map(|a| format!("{}:{}", a.id(), status_of(&a.id()).0)).collect::<Vec<_>>().join(",")
}

/// Called twice a second: redraws the cards and the window's header when a state changed.
pub fn tick() {
    if app::with(|a| a.view == "agents") {
        live_lines();
        // the cards follow the width the grid got from the layout
        let (mut x, mut y, mut gw, mut h) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        unsafe { Rwidget_get_rect(w("agents.grid"), &mut x, &mut y, &mut gw, &mut h) };
        if gw > 100.0 && (gw - ws(|w| w.grid_width)).abs() > 4.0 && !lively::editing() {
            render_list();
        }
    }
    let agents = app::with(|a| a.agents.clone());
    let sig = signature(&agents);
    if ws(|w| w.signature != sig) && !lively::editing() {
        if !refresh_changed_cards(&agents) {
            render_list();
        }
        if let Some(id) = ws(|w| w.open.clone()) {
            header(&id);
        }
    }
    // Guard: a build of this agent paused because memory is critical
    let banner = ws(|w| w.open.clone()).and_then(|id| crate::guard::view::agent_banner(&id));
    let label = w("aw.guard");
    if label != R_INVALID_ID {
        ui::set_text(label, banner.as_deref().unwrap_or(""));
        ui::visible(label, banner.is_some());
    }
}

// ---------- the agent window ----------

/// `open(id, RESTORE)`: the window comes back on the tab it was left on (any other value: that tab).
pub const RESTORE: i32 = -1;

pub fn open(id: &str, tab: i32) {
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    let host = w("aw.host");
    let was_open = ws(|w| w.open.is_some());
    ui::visible(host, true);
    let fresh = ws(|w| w.open.as_deref() != Some(id));
    if fresh && was_open {
        capture_view(); // the agent being left: kept as it is now
        ui::play(w("aw"), R_TRANSITION_POP); // another agent: the window pops with it
    }
    let saved = if fresh { saved_view(id) } else { None };
    if fresh {
        sort::touch_setting(SORT_LIST, id); // "Sort: Last used"
    }
    ws(|w| w.open = Some(id.to_string()));
    if let Some(v) = &saved {
        // the terminal tab it was left on (one already chosen in this session wins)
        ws(|w| {
            w.active_tab.entry(id.to_string()).or_insert(v.term);
        });
    }
    header(id);
    // (the compact list is not drawn again: a double click on one of its rows must find it in place)
    mark_open_row();
    crumb();
    attach_terminal(id);
    if fresh {
        let v = saved.clone().unwrap_or_default();
        ws(|w| {
            w.restoring = true;
            w.reexpand = v.expanded.clone();
            w.tree_restore = Some((v.selected.clone(), v.tree_scroll));
        });
        ws(|w| {
            w.cli_folded = v.cli_folded;
            w.tree_hidden = v.tree_hidden;
            w.focus_prev = None;
        });
        set_share("aw.tree-pane", "aw.main-pane", v.tree_share);
        set_share("aw.editor-pane", "aw.term-pane", v.editor_share);
        apply_panes();
        load_tree(&agent.folder());
        close_all_editors();
        restore_editors(&v);
        render_todos();
        crate::views::notes::show_for_agent(w("aw.notes"), &agent.id());
        render_info();
        crate::views::gitmenu::show_for_folder(w("aw.git"), &agent.folder());
    }
    let tab = if tab != RESTORE {
        tab
    } else if fresh {
        saved.as_ref().map(|v| v.panel).unwrap_or(0).clamp(0, unsafe { Rtab_view_get_tab_count(w("aw.tabs")) } - 1)
    } else {
        unsafe { Rtab_view_get_active(w("aw.tabs")) }.max(0)
    };
    unsafe { Rtab_view_set_active(w("aw.tabs"), tab) };
    schedule_save();
    fit_layout();
    if tab == 0 {
        if let Some(t) = ws(|w| w.term.clone()) {
            t.focus();
        }
    }
}

/// The row of the open agent stands out in the compact list.
fn mark_open_row() {
    let open = ws(|w| w.open.clone());
    for a in app::with(|a| a.agents.clone()) {
        let b = w(&format!("mini.{}", a.id()));
        if b != R_INVALID_ID {
            ui::set_attr(b, "Style", if open.as_deref() == Some(a.id().as_str()) { "Primary" } else { "Flat" });
        }
    }
}

/// The top bar's "Workspace › agent" while an agent's window is open.
pub fn crumb() {
    let name = ws(|w| w.open.clone()).and_then(|id| app::with(|a| a.agent(&id))).map(|a| a.name());
    let on_workspace = app::with(|a| a.view == "agents");
    let show = name.is_some() && on_workspace;
    ui::visible(w("view.crumb.sep"), show);
    ui::visible(w("view.crumb"), show);
    ui::set_text(w("view.crumb"), &name.unwrap_or_default());
}

/// The stage and the agents panel for the width. Below 700 px they take turns: the list fills the width, and an
/// open agent's window fills it instead (its close button returns to the list).
pub fn fit_layout() {
    let narrow = crate::views::responsive::narrow();
    let (open, max) = ws(|w| (w.open.is_some(), w.max));
    if open && ws(|w| w.todos_narrow != narrow) && !lively::editing() {
        render_todos();
    }
    // the dashboard fills the stage; beside an open agent window, the compact list of agents (not on a phone)
    ui::visible(w("ws.stage"), true);
    ui::visible(w("agents.panel"), open && !max && !narrow && !agents_hidden());
    // a phone-size window: no list beside the window, so neither its switch nor the box of running agents
    ui::visible(w("aw.switch"), !narrow);
    ui::visible(w("aw.agents-toggle"), !narrow);
    // and the header keeps Start, Focus, Maximize and Close (copy / paste keep Ctrl+Shift+C / V)
    for b in ["aw.copy-btn", "aw.paste-btn", "aw.save-note-btn", "aw.popout-btn"] {
        ui::visible(w(b), !narrow);
    }
    // the cards' glows hold still while the agent window covers them (its terminal keeps every frame)
    unsafe { Rborder_set_pulses_paused((open || !crate::views::motion::ornaments()) as i32) };
    // a new width: the cards are laid out again for it (after the layout has settled)
    rt::later(0.05, || {
        let (mut x, mut y, mut gw, mut h) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        unsafe { Rwidget_get_rect(w("agents.grid"), &mut x, &mut y, &mut gw, &mut h) };
        if gw > 100.0 && (gw - ws(|w| w.grid_width)).abs() > 4.0 && !lively::editing() {
            render_list();
        }
    });
}

pub fn close() {
    capture_view();
    ws(|w| w.open = None);
    schedule_save();
    fit_layout();
    mark_open_row();
    crumb();
    let host = w("aw.host");
    ui::fade_out(host, 0.16, || ws(|w| w.open.is_some()), move || ui::visible(host, false));
}

fn header(id: &str) {
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    let (status, dot, on) = status_of(id);
    ui::set_text(w("aw.name"), &agent.name());
    ui::set_text(w("aw.status"), &format!("{} · {}", agent.type_label(), status));
    ui::set_attr(w("aw.dot"), "Class", dot);
    let live = on == "ON";
    for b in ["aw.toggle", "info.toggle"] {
        ui::set_text(w(b), if live { "Stop" } else { "Start" });
    }
    ui::visible(w("aw.term-empty"), !live && app::with(|a| a.manager.session(id).is_none()));
    if ws(|w| w.active_tab.get(id).copied().unwrap_or(0)) != 0 {
        ui::visible(w("aw.term-empty"), false);
    }
    render_term_tabs(id, None);
    render_switch();
    apply_panes();
}

fn attach_terminal(id: &str) {
    let tab = ws(|w| w.active_tab.get(id).copied().unwrap_or(0));
    if tab > 0 {
        return select_term_tab(id, tab);
    }
    if crate::views::popout::is_popped(id) {
        crate::views::popout::reattach(id);
        return popped_out(id);
    }
    let session = app::with(|a| a.manager.session(id));
    if let Some(t) = ws(|w| w.term.clone()) {
        t.attach(session);
    }
    ui::set_text(w("aw.term-empty-text"), "The CLI is not running.");
}

// ---------- terminal tabs: the agent's CLI, then shells ----------

/// The tab strip above the terminal; `added`: the index of a tab that just appeared (it pops in).
fn render_term_tabs(id: &str, added: Option<usize>) {
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    let tabs = w("term.tabs");
    ui::clear(tabs);
    let active = ws(|w| w.active_tab.get(id).copied().unwrap_or(0));
    let shells = ws(|w| w.shells.get(id).cloned().unwrap_or_default());
    let mut xml = format!(
        r#"<Button Name="term.t0" Text="◆ {}" Style="{}" Tooltip="The agent's CLI · right-click for more" OnClicked="term.tab:0"/>"#,
        esc(agent.type_label()),
        if active == 0 { "Primary" } else { "Flat" }
    );
    for (i, t) in shells.iter().enumerate() {
        let n = i + 1;
        let live = if t.session.is_live() { "" } else { " (ended)" };
        xml += &format!(
            r#"<HBox Spacing="0"{appear}><Button Name="term.t{n}" Text="&#xf120; {}{live}" Style="{}" Tooltip="Double-click to rename · right-click for more" OnClicked="term.tab:{n}"/><Button Text="✕" Style="Flat" Tooltip="Close this terminal (Undo for a few seconds)" OnClicked="term.close:{n}"/></HBox>"#,
            esc(&t.title),
            if active == n { "Primary" } else { "Flat" },
            appear = if added == Some(n) { r#" Appear="Pop""# } else { "" },
        );
    }
    ui::add_xml(tabs, &format!("<HBox Spacing=\"4\">{xml}</HBox>"));
    for n in 0..=shells.len() {
        let b = w(&format!("term.t{n}"));
        let row = Row::new(b, "nx-term", &n.to_string(), "").menu(move |x, y| term_tab_menu(n, x, y));
        if n > 0 {
            row.double(move |_, _| {
                rt::later(0.0, move || rename_shell(n));
                true
            })
            .build();
        } else {
            row.build();
        }
    }
    let cmd = if active == 0 {
        app::with(|a| a.manager.session(id).map(|s| s.command.clone())).unwrap_or_default()
    } else {
        shells.get(active - 1).map(|t| t.session.command.clone()).unwrap_or_default()
    };
    ui::set_text(w("term.cmd"), &cmd);
    render_strip(id);
}

// ---------- folding: the CLI into a strip, the file tree, the Agents list, Focus mode ----------

/// The share of `a` in the space of `a` and `b` (side by side, or one above the other), when both are shown.
fn pane_share(a: &str, b: &str, wide: bool) -> Option<f32> {
    let (wa, wb) = (w(a), w(b));
    if !ui::is_visible(wa) || !ui::is_visible(wb) {
        return None;
    }
    let (mut x, mut y, mut aw, mut ah, mut bw, mut bh) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe {
        Rwidget_get_rect(wa, &mut x, &mut y, &mut aw, &mut ah);
        Rwidget_get_rect(wb, &mut x, &mut y, &mut bw, &mut bh);
    }
    let (sa, sb) = if wide { (aw, bw) } else { (ah, bh) };
    (sa > 1.0 && sb > 1.0).then(|| (sa / (sa + sb) * 1000.0).round() / 1000.0)
}

/// Puts a saved share back (0: the sizes stay as they are).
fn set_share(a: &str, b: &str, share: f32) {
    if share > 0.02 && share < 0.98 {
        unsafe {
            Rslot_set_fill(w(a), share);
            Rslot_set_fill(w(b), 1.0 - share);
        }
    }
}

fn agents_hidden() -> bool {
    if let Some(h) = ws(|w| w.agents_hidden) {
        return h;
    }
    let h = app::with(|a| a.store.setting("workspaceAgentsHidden")).and_then(|v| v.as_bool()).unwrap_or(false);
    ws(|w| w.agents_hidden = Some(h));
    h
}

fn set_agents_hidden(hidden: bool) {
    ws(|w| w.agents_hidden = Some(hidden));
    app::with(|a| a.store.set_setting("workspaceAgentsHidden", &Value::Bool(hidden)));
    let max = ws(|w| w.max);
    crate::views::set_side_panel(!max && !hidden);
    fit_layout();
    apply_panes();
}

/// Shows the panes as folded or not (the CLI or its strip, the file tree) and the state of the header's buttons.
fn apply_panes() {
    let (folded, tree_hidden, focus) = ws(|w| (w.cli_folded, w.tree_hidden, w.focus_prev.is_some()));
    ui::visible(w("aw.term-pane"), !folded);
    ui::visible(w("aw.term-strip"), folded);
    if folded {
        if let Some(id) = open_agent_id() {
            render_strip(&id);
        }
    }
    ui::visible(w("aw.tree-pane"), !tree_hidden);
    ui::set_attr(w("aw.focus"), "Style", if focus { "Primary" } else { "Flat" });
    ui::set_attr(w("aw.focus"), "Tooltip", if focus { "Leave Focus: the CLI, the file tree and the Agents list come back (Ctrl+Alt+F)" } else { "Focus on the editor: fold the CLI, the file tree and the Agents list (Ctrl+Alt+F)" });
    ui::set_text(w("aw.agents-toggle"), if agents_hidden() { "\u{f100}" } else { "\u{f101}" });
    ui::set_attr(w("aw.agents-toggle"), "Tooltip", if agents_hidden() { "Show the Agents list (Ctrl+Alt+B)" } else { "Hide the Agents list (Ctrl+Alt+B)" });
}

/// Folds the CLI into its strip, or opens it again (and gives it the keyboard).
fn set_cli_folded(folded: bool) {
    ws(|w| w.cli_folded = folded);
    apply_panes();
    if let Some(id) = open_agent_id() {
        render_strip(&id);
    }
    if !folded {
        if let Some(t) = ws(|w| w.term.clone()) {
            rt::later(0.05, move || t.focus());
        }
    }
    schedule_save();
}

/// The strip of a folded CLI: its tabs, the CLI's state; a click opens that tab.
fn render_strip(id: &str) {
    let strip = w("term.strip-tabs");
    if strip == R_INVALID_ID || !ws(|w| w.cli_folded) {
        return;
    }
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    let active = ws(|w| w.active_tab.get(id).copied().unwrap_or(0));
    let shells = ws(|w| w.shells.get(id).cloned().unwrap_or_default());
    let (status, dot, _) = status_of(id);
    let style = |n: usize| if active == n { "Primary" } else { "Flat" };
    let mut xml = format!(
        r#"<Button Text="&#xf054; {} · {}" Style="{}" Tooltip="Open the CLI" OnClicked="term.strip:0"/>"#,
        esc(agent.type_label()),
        esc(status),
        style(0)
    );
    let _ = dot;
    for (i, t) in shells.iter().enumerate() {
        xml += &format!(r#"<Button Text="&#xf120; {}" Style="{}" Tooltip="Open this terminal" OnClicked="term.strip:{}"/>"#, esc(&t.title), style(i + 1), i + 1);
    }
    ui::clear(strip);
    ui::add_xml(strip, &format!("<HBox Spacing=\"4\">{xml}</HBox>"));
}

/// Focus mode: the CLI, the file tree and the Agents list fold away; again: they come back as they were.
fn toggle_focus() {
    if open_agent_id().is_none() {
        return;
    }
    let prev = ws(|w| w.focus_prev.take());
    match prev {
        Some((cli, tree, agents)) => {
            ws(|w| w.tree_hidden = tree);
            set_cli_folded(cli);
            set_agents_hidden(agents);
            toast("Focus off");
        }
        None => {
            let now = ws(|w| (w.cli_folded, w.tree_hidden, false));
            let now = (now.0, now.1, agents_hidden());
            ws(|w| {
                w.focus_prev = Some(now);
                w.tree_hidden = true;
            });
            set_cli_folded(true);
            set_agents_hidden(true);
            // the editor gets the keyboard
            if let Some(i) = active_editor() {
                let e = ws(|w| w.editors[i].editor);
                unsafe { Rwidget_focus(e) };
            }
            toast("Focus: Ctrl+Alt+F brings the CLI, the file tree and the Agents list back");
        }
    }
    apply_panes();
}

/// The switch box beside Start / Stop: the open agent and the running ones; picking one opens it.
fn render_switch() {
    let combo = w("aw.switch");
    if combo == R_INVALID_ID {
        return;
    }
    let Some(open) = open_agent_id() else { return };
    let agents = app::with(|a| a.agents.clone());
    let mut ids: Vec<(String, String)> = Vec::new();
    for a in sorted_agents(&agents) {
        let id = a.id();
        let (status, _, on) = status_of(&id);
        if on == "ON" || id == open {
            ids.push((id, format!("{} · {}", a.name(), status)));
        }
    }
    let sig = format!("{open}|{ids:?}");
    if ws(|w| w.switch_sig == sig) {
        return;
    }
    unsafe {
        Rcombo_box_clear_items(combo);
        for (_, label) in &ids {
            Rcombo_box_add_item(combo, cstr(label).as_ptr());
        }
        let at = ids.iter().position(|(id, _)| *id == open).map(|i| i as i32).unwrap_or(-1);
        ws(|w| w.switch_sig = sig.clone()); // (set before: selecting fires the callback)
        ws(|w| w.switch_ids = ids.iter().map(|(id, _)| id.clone()).collect());
        Rcombo_box_set_selected(combo, at);
    }
    ui::set_attr(combo, "Tooltip", &format!("Switch to another running agent ({} running)", ids.len().saturating_sub(usize::from(status_of(&open).2 != "ON"))));
}

unsafe extern "C" fn switch_cb(_c: Rid, index: std::os::raw::c_int, _d: *mut std::ffi::c_void) {
    let id = ws(|w| w.switch_ids.get(index.max(0) as usize).cloned());
    if let Some(id) = id {
        if open_agent_id().as_deref() != Some(id.as_str()) {
            rt::later(0.0, move || open(&id, RESTORE));
        }
    }
}

fn select_term_tab(id: &str, tab: usize) {
    let count = ws(|w| w.shells.get(id).map(Vec::len).unwrap_or(0));
    let tab = tab.min(count);
    ws(|w| w.active_tab.insert(id.to_string(), tab));
    if tab == 0 {
        ui::set_text(w("aw.term-start"), "Start");
        ui::set_attr(w("aw.term-start"), "OnClicked", "aw.toggle");
        if crate::views::popout::is_popped(id) {
            crate::views::popout::reattach(id);
            popped_out(id);
        } else {
            let session = app::with(|a| a.manager.session(id));
            ui::visible(w("aw.term-empty"), session.is_none());
            ui::set_text(w("aw.term-empty-text"), "The CLI is not running.");
            if let Some(t) = ws(|w| w.term.clone()) {
                t.attach(session);
            }
        }
    } else {
        let session = ws(|w| w.shells.get(id).and_then(|v| v.get(tab - 1)).map(|t| t.session.clone()));
        ui::visible(w("aw.term-empty"), false);
        if let Some(t) = ws(|w| w.term.clone()) {
            t.attach(session);
            t.focus();
        }
    }
    render_term_tabs(id, None);
}

/// Starts a shell of the agent in `dir` (the agent folder when empty) as a tab that is not shown yet: its tab.
fn spawn_shell(agent: &Agent, dir: &str) -> Result<ShellTab, String> {
    let id = agent.id();
    let dir = if dir.is_empty() { agent.folder() } else { dir.to_string() };
    let launch = app::with(|a| agents::shell_launch(&a.store, agent, &dir))?;
    let n = ws(|w| w.shells.get(&id).map(Vec::len).unwrap_or(0)) + 1;
    let key = format!("shell:{id}:{}", &agents::uuid()[..8]);
    let title = {
        let rel = Path::new(&dir).strip_prefix(agent.folder()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        if rel.is_empty() { format!("Terminal {n}") } else { rel }
    };
    let session = if crate::term::remote::available() {
        crate::term::remote::spawn(&key, &launch, 120, 32, json!({"agentId": id, "kind": "shell", "title": title, "command": launch.program}))
    } else {
        crate::term::Session::spawn(launch, 120, 32)
    }?;
    Ok(ShellTab { key, title, session })
}

/// A new shell tab of the agent in `dir` (the agent folder when empty).
pub fn new_shell(id: &str, dir: &str) {
    new_shell_tab(id, dir);
}

/// A new shell tab of the agent in `dir` that runs COMMAND (typed in, as if by hand: the shell stays when it ends).
pub fn run_in_shell(id: &str, dir: &str, command: &str) {
    if let Some(session) = new_shell_tab(id, dir) {
        session.write(format!("{command}\r").as_bytes());
    }
}

fn new_shell_tab(id: &str, dir: &str) -> Option<std::sync::Arc<crate::term::Session>> {
    let agent = app::with(|a| a.agent(id))?;
    let n = ws(|w| w.shells.get(id).map(Vec::len).unwrap_or(0)) + 1;
    match spawn_shell(&agent, dir) {
        Ok(tab) => {
            let session = tab.session.clone();
            ws(|w| w.shells.entry(id.to_string()).or_default().push(tab));
            if ws(|w| w.open.as_deref() != Some(id)) {
                open(id, 0);
            }
            unsafe { Rtab_view_set_active(w("aw.tabs"), 0) };
            ws(|w| w.active_tab.insert(id.to_string(), n));
            select_term_tab(id, n);
            render_term_tabs(id, Some(n));
            Some(session)
        }
        Err(e) => {
            ui::alert(app::window(), "Terminal", &e);
            None
        }
    }
}

// ---------- the shell tabs for the web version (no widgets: the tabs are the same list the window shows) ----------

/// The shell tabs of an agent: (key, title, session).
pub fn shell_tabs(id: &str) -> Vec<(String, String, std::sync::Arc<crate::term::Session>)> {
    ws(|w| w.shells.get(id).map(|l| l.iter().map(|t| (t.key.clone(), t.title.clone(), t.session.clone())).collect()).unwrap_or_default())
}

/// The session of the shell tab `key` (of any agent).
pub fn shell_session(key: &str) -> Option<std::sync::Arc<crate::term::Session>> {
    ws(|w| w.shells.values().flatten().find(|t| t.key == key).map(|t| t.session.clone()))
}

/// Opens a shell tab of the agent in `dir` (its folder when empty) without showing it: (key, title).
pub fn add_shell(id: &str, dir: &str) -> Result<(String, String), String> {
    let agent = app::with(|a| a.agent(id)).ok_or("Agent not found.")?;
    let tab = spawn_shell(&agent, dir)?;
    let out = (tab.key.clone(), tab.title.clone());
    ws(|w| w.shells.entry(id.to_string()).or_default().push(tab));
    if ws(|w| w.open.as_deref() == Some(id)) {
        render_term_tabs(id, None);
    }
    Ok(out)
}

/// Renames a shell tab. False when there is no such tab.
pub fn rename_shell_tab(id: &str, key: &str, title: &str) -> bool {
    let done = ws(|w| match w.shells.get_mut(id).and_then(|l| l.iter_mut().find(|t| t.key == key)) {
        Some(t) => {
            t.title = title.to_string();
            true
        }
        None => false,
    });
    if done && ws(|w| w.open.as_deref() == Some(id)) {
        render_term_tabs(id, None);
    }
    done
}

/// Closes a shell tab at once (its shell ends). False when there is no such tab.
pub fn close_shell_tab(id: &str, key: &str) -> bool {
    let removed = ws(|w| {
        let list = w.shells.get_mut(id)?;
        let i = list.iter().position(|t| t.key == key)?;
        let active = w.active_tab.get(id).copied().unwrap_or(0);
        if active > i {
            w.active_tab.insert(id.to_string(), active - 1);
        }
        Some(list.remove(i))
    });
    let Some(t) = removed else { return false };
    t.session.stop();
    crate::term::remote::remove(&t.key);
    if ws(|w| w.open.as_deref() == Some(id)) {
        let active = ws(|w| w.active_tab.get(id).copied().unwrap_or(0));
        select_term_tab(id, active);
    }
    true
}

/// Ends the shell tabs of an agent that is deleted. They are held by the terminal daemon: left alone they would keep
/// running (a dev server and its port) and come back at every start under an agent that is no longer there.
pub fn stop_shells(id: &str) {
    for t in ws(|w| w.shells.remove(id)).unwrap_or_default() {
        t.session.stop();
        crate::term::remote::remove(&t.key);
    }
    ws(|w| w.active_tab.remove(id));
}

/// Closes a shell tab; its shell ends once the Undo is no longer offered (Undo brings the tab back as it was).
fn close_shell(id: &str, tab: usize) {
    if tab == 0 {
        return;
    }
    let removed = ws(|w| {
        let list = w.shells.get_mut(id)?;
        (tab - 1 < list.len()).then(|| list.remove(tab - 1))
    });
    let active = ws(|w| w.active_tab.get(id).copied().unwrap_or(0));
    select_term_tab(id, if active >= tab { active.saturating_sub(1) } else { active });
    let Some(t) = removed else { return };
    let (session, key, title) = (t.session.clone(), t.key.clone(), t.title.clone());
    let idc = id.to_string();
    lively::undoable(
        &format!("Closed {title}"),
        move || {
            let at = ws(|w| {
                let list = w.shells.entry(idc.clone()).or_default();
                let at = (tab - 1).min(list.len());
                list.insert(at, t);
                at + 1
            });
            if ws(|w| w.open.as_deref() == Some(idc.as_str())) {
                unsafe { Rtab_view_set_active(w("aw.tabs"), 0) };
                select_term_tab(&idc, at);
            }
        },
        move || {
            session.stop();
            crate::term::remote::remove(&key);
        },
    );
}

/// Renames a shell tab in place (its button becomes a text box).
fn rename_shell(n: usize) {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let Some(title) = ws(|w| w.shells.get(&id).and_then(|l| l.get(n - 1)).map(|t| t.title.clone())) else { return };
    let b = w(&format!("term.t{n}"));
    lively::rename_in_place(b, &title, r#"Width="160""#, move |name| {
        ws(|w| {
            if let Some(t) = w.shells.get_mut(&id).and_then(|l| l.get_mut(n - 1)) {
                t.title = name.clone();
            }
        });
        render_term_tabs(&id, None);
    });
}

/// The right-click menu of a terminal tab: the CLI (0) or a shell.
fn term_tab_menu(n: usize, x: f32, y: f32) {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let items: Vec<(&str, String)> = if n == 0 {
        let live = app::with(|a| a.manager.is_live(&id));
        vec![
            ("Show", "term.tab:0".into()),
            (if live { "Stop the agent" } else { "Start the agent" }, "aw.toggle".into()),
            ("CLI in its own window", "aw.popout".into()),
            ("-", String::new()),
            ("Copy the selection    Ctrl+Shift+C", "aw.copy".into()),
            ("Paste    Ctrl+Shift+V", "aw.paste".into()),
            ("Save to a note", "aw.save-note".into()),
            ("-", String::new()),
            ("New terminal", "term.new".into()),
        ]
    } else {
        vec![
            ("Show", format!("term.tab:{n}")),
            ("Rename", format!("term.rename:{n}")),
            ("Copy what it shows", format!("term.copy:{n}")),
            ("-", String::new()),
            ("New terminal", "term.new".into()),
            ("Close (ends its shell)", format!("term.close:{n}")),
        ]
    };
    ui::context_menu(app::window(), x, y, &items);
}

fn drop_on_terminal(paths: Vec<String>) {
    let Some(id) = open_agent_id() else { return };
    let Some(a) = app::with(|x| x.agent(&id)) else { return };
    let tab = ws(|w| w.active_tab.get(&id).copied().unwrap_or(0));
    let Some(t) = ws(|w| w.term.clone()) else { return };
    if paths.is_empty() || !t.session().is_some_and(|s| s.is_live()) {
        return crate::views::toast_error("Start it first: the paths are typed into the terminal.");
    }
    let kind = if tab == 0 { a.kind() } else { String::new() };
    t.paste(&mention_text(&kind, &a.folder(), &paths));
    t.focus();
}

/// A shell tab that kept running in the terminal daemon while the app was closed.
pub fn adopt_shell(key: &str, meta: &Value, session: std::sync::Arc<crate::term::Session>) {
    let Some(id) = meta["agentId"].as_str() else { return };
    let title = meta["title"].as_str().unwrap_or("Terminal").to_string();
    ws(|w| w.shells.entry(id.to_string()).or_default().push(ShellTab { key: key.to_string(), title, session }));
}

/// The agent's CLI is in a window of its own: the agent window says so.
pub fn popped_out(id: &str) {
    if ws(|w| w.open.as_deref() != Some(id) || w.active_tab.get(id).copied().unwrap_or(0) != 0) {
        return;
    }
    if let Some(t) = ws(|w| w.term.clone()) {
        t.attach(None);
    }
    ui::visible(w("aw.term-empty"), true);
    ui::set_text(w("aw.term-empty-text"), "The CLI is in a window of its own.");
    ui::set_text(w("aw.term-start"), "Bring it back");
    ui::set_attr(w("aw.term-start"), "OnClicked", &format!("pop.back:{id}"));
}

pub fn toggle(id: &str) {
    let live = app::with(|a| a.manager.is_live(id));
    if live {
        app::with(|a| a.manager.stop(id));
    } else {
        start(id, None);
    }
    render_list();
}

pub fn start(id: &str, as_kind: Option<&str>) {
    let Some(agent) = app::with(|a| a.agent(id)) else { return };
    if agent.kind() == "none" && as_kind.is_none() {
        // ask which CLI, as the Electron app did
        let (x, y) = unsafe {
            let (mut x, mut y) = (0.0, 0.0);
            Rwindow_get_mouse_position(app::window(), &mut x, &mut y);
            (x, y)
        };
        let items: Vec<(&str, String)> = START_TYPES
            .iter()
            .map(|k| (agents::agent_type(k).map(|t| t.label).unwrap_or(k), format!("agent.start-as:{id}|{k}")))
            .collect();
        ui::context_menu(app::window(), x, y, &items);
        return;
    }
    let result = app::with(|a| {
        let store = &a.store;
        let agent = agent.clone();
        a.manager.start(store, &agent, as_kind, false)
    });
    match result {
        Ok(_) => {
            if ws(|w| w.open.as_deref() == Some(id)) {
                attach_terminal(id);
                header(id);
            }
            toast(&format!("Started {}", agent.name()));
        }
        Err(e) => ui::alert(app::window(), "Could not start", &e),
    }
}

// ---------- the state of each agent's window (kept across agents, menus and restarts) ----------

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct EditorSave {
    rel: String,
    line: i32,
    column: i32,
    scroll: f32,
    /// the text when it differs from the file (unsaved changes survive a switch or a restart)
    #[serde(skip_serializing_if = "Option::is_none")]
    unsaved: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct ViewSave {
    /// open folders of the file tree (relative to the agent's folder)
    expanded: Vec<String>,
    selected: String,
    tree_scroll: f32,
    editors: Vec<EditorSave>,
    active_editor: String,
    /// the tab of the window (Workspace, Todo, Notes, Git, Info) and of the terminal (0 = the CLI)
    panel: i32,
    term: usize,
    /// the CLI folded into its strip, the file tree folded away
    cli_folded: bool,
    tree_hidden: bool,
    /// the sizes of the panes: the file tree's share of the width, the editor's share of the height (0: as drawn)
    tree_share: f32,
    editor_share: f32,
}

const VIEWS_KEY: &str = "workspaceViews";
const LAST_OPEN_KEY: &str = "workspaceOpen";

fn with_views<R>(f: impl FnOnce(&mut HashMap<String, ViewSave>) -> R) -> R {
    if ws(|w| w.views.is_none()) {
        let saved: HashMap<String, ViewSave> =
            app::with(|a| a.store.setting(VIEWS_KEY)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        ws(|w| w.views = Some(saved));
    }
    ws(|w| f(w.views.get_or_insert_with(HashMap::new)))
}

fn saved_view(id: &str) -> Option<ViewSave> {
    with_views(|v| v.get(id).cloned())
}

/// The open agent's window as it is now, into the saved states (not while it is being put back). Whether that
/// changed what is saved for it.
fn capture_view() -> bool {
    let Some(id) = ws(|w| if w.restoring { None } else { w.open.clone() }) else { return false };
    let tree = w("aw.tree");
    let mut expanded: Vec<String> = ws(|w| {
        if w.tree.is_empty() {
            w.reexpand.clone() // still being listed
        } else {
            w.tree.iter().filter(|(item, n)| n.dir && unsafe { Rtree_item_is_expanded(**item) } != 0).map(|(_, n)| n.rel.clone()).collect()
        }
    });
    expanded.sort();
    let active = active_editor().map(|i| ws(|w| w.editors[i].rel.clone())).unwrap_or_default();
    let editors: Vec<EditorSave> = ws(|w| {
        w.editors
            .iter()
            .map(|e| {
                let (mut line, mut column) = (0, 0);
                unsafe { Rtext_editor_get_cursor(e.editor, &mut line, &mut column) };
                let text = ui::editor_text(e.editor);
                EditorSave {
                    rel: e.rel.clone(),
                    line,
                    column,
                    scroll: unsafe { Rtext_editor_get_scroll(e.editor) },
                    unsaved: (text != e.original).then_some(text),
                }
            })
            .collect()
    });
    let view = ViewSave {
        expanded,
        selected: ws(|w| w.selected_rel.clone()),
        tree_scroll: unsafe { Rtree_view_get_scroll(tree) },
        editors,
        active_editor: active,
        panel: unsafe { Rtab_view_get_active(w("aw.tabs")) }.max(0),
        term: ws(|w| w.active_tab.get(&id).copied().unwrap_or(0)),
        cli_folded: ws(|w| w.cli_folded),
        tree_hidden: ws(|w| w.tree_hidden),
        tree_share: pane_share("aw.tree-pane", "aw.main-pane", true).unwrap_or_else(|| saved_view(&id).map(|v| v.tree_share).unwrap_or(0.0)),
        editor_share: pane_share("aw.editor-pane", "aw.term-pane", false).unwrap_or_else(|| saved_view(&id).map(|v| v.editor_share).unwrap_or(0.0)),
    };
    with_views(|v| {
        if v.get(&id) == Some(&view) {
            false
        } else {
            v.insert(id, view);
            true
        }
    })
}

/// Writes the saved states (and which agent's window is open) when they changed.
pub fn save_state() {
    let changed = capture_view();
    let ids: std::collections::HashSet<String> = app::with(|a| a.agents.iter().map(|g| g.id()).collect());
    let removed = with_views(|v| {
        let before = v.len();
        v.retain(|id, _| ids.contains(id)); // removed agents
        v.len() != before
    });
    let open = ws(|w| w.open.clone());
    // nothing moved since the last write: this runs every few seconds, and telling so by writing every agent's
    // window (with the unsaved text of its editors) as JSON and comparing that text cost more than the rest of it
    let signature = format!("{open:?}");
    if !changed && !removed && ws(|w| w.views_written == signature) {
        return;
    }
    let json = with_views(|v| serde_json::to_value(&*v).unwrap_or(Value::Null));
    app::with(|a| {
        a.store.set_setting(VIEWS_KEY, &json);
        a.store.set_setting(LAST_OPEN_KEY, &open.map(Value::from).unwrap_or(Value::Null));
    });
    ws(|w| w.views_written = signature);
}

/// Saves in a moment (several changes in a row are written once).
fn schedule_save() {
    if ws(|w| std::mem::replace(&mut w.save_pending, true)) {
        return;
    }
    rt::later(0.6, || {
        ws(|w| w.save_pending = false);
        save_state();
    });
}

/// At start: the agent's window that was open when the app was closed, as it was.
pub fn restore_last(reopen: bool) {
    let id = app::with(|a| a.store.setting(LAST_OPEN_KEY)).and_then(|v| v.as_str().map(str::to_string));
    if let Some(id) = id.filter(|id| reopen && app::with(|a| a.agent(id).is_some())) {
        open(&id, RESTORE);
    }
    // what changes without an event (the cursor, the scroll) is saved now and then; reading it repaints nothing
    rt::every(4.0, || {
        save_state();
        true
    });
}

/// The files that were open in the editor, with their cursor, scroll and unsaved text.
fn restore_editors(v: &ViewSave) {
    for e in &v.editors {
        let path = abs(&e.rel);
        let fits = crate::os::fs::metadata(&path).map(|m| m.nx_is_file() && m.len() <= 5 * 1024 * 1024).unwrap_or(false);
        if !fits {
            continue;
        }
        open_file(&e.rel);
        let Some(ed) = ws(|w| w.editors.iter().find(|x| x.rel == e.rel).map(|x| x.editor)) else { continue };
        unsafe {
            if let Some(text) = &e.unsaved {
                Rtext_editor_set_text(ed, cstr(text).as_ptr());
            }
            Rtext_editor_set_cursor(ed, e.line, e.column);
            Rtext_editor_set_scroll(ed, e.scroll);
        }
    }
    if let Some(ed) = ws(|w| w.editors.iter().find(|x| x.rel == v.active_editor).map(|x| x.editor)) {
        unsafe { Rtab_view_show_tab(w("aw.editors"), ed) };
    }
    editor_state();
}

/// After the tree is listed again: the item that was selected, and the scroll.
fn restore_tree_position() {
    let target = ws(|w| w.tree_restore.take());
    if let Some((rel, scroll)) = target {
        let tree = w("aw.tree");
        let item = ws(|w| w.tree.iter().find(|(_, n)| !rel.is_empty() && n.rel == rel).map(|(i, _)| *i));
        if let Some(item) = item {
            ws(|w| w.selected_rel = rel.clone());
            unsafe { Rtree_view_set_selected_item(tree, item) };
        }
        // after the layout, which gives the tree its height
        rt::later(0.05, move || unsafe { Rtree_view_set_scroll(tree, scroll) });
    }
    ws(|w| w.restoring = false);
}

/// Development hook (NEXIMUS_INPUT "treeclick:REL[:arrow|:double]"): where to click the row of `rel` of the
/// file tree, in window coordinates (its arrow, or its name), when the row is in sight.
pub fn dev_tree_point(rel: &str, arrow: bool) -> Option<(f32, f32)> {
    let tree = w("aw.tree");
    let item = ws(|w| w.tree.iter().find(|(_, n)| n.rel == rel).map(|(i, _)| *i))?;
    let (mut x, mut y, mut _w, mut h) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe { Rwidget_get_rect(tree, &mut x, &mut y, &mut _w, &mut h) };
    let (mut top, mut bottom) = (None, 0.0);
    let mut ly = 0.0;
    while ly < h {
        if unsafe { Rtree_view_get_item_at(tree, 30.0, ly) } == item {
            top.get_or_insert(ly);
            bottom = ly;
        } else if top.is_some() {
            break;
        }
        ly += 1.0;
    }
    let top = top?;
    let depth = rel.matches('/').count() as f32;
    let indent = unsafe { Rwidget_get_metric(tree, R_METRIC_INDENT) }.max(8.0);
    let lx = if arrow { 5.0 + indent * depth + indent * 0.5 + 4.0 } else { 5.0 + indent * (depth + 1.0) + 24.0 };
    Some((x + lx, y + (top + bottom) / 2.0))
}

// ---------- files ----------

fn load_tree(folder: &str) {
    let tree = w("aw.tree");
    unsafe { Rtree_view_clear_items(tree) };
    ws(|w| {
        w.tree.clear();
        w.root = folder.to_string();
        w.selected_rel.clear();
    });
    ui::set_text(w("aw.root"), Path::new(folder).file_name().map(|n| n.to_string_lossy().to_uppercase()).unwrap_or_default().as_str());
    // the folder is read in the background (a slow disk, a huge folder): placeholders meanwhile
    let skel = w("aw.tree-skel");
    let gen = ws(|w| {
        w.tree_gen += 1;
        w.tree_gen
    });
    let root = folder.to_string();
    rt::later(0.12, move || {
        if ws(|w| w.tree_gen == gen && w.tree.is_empty()) {
            ui::clear(skel);
            ui::add_xml(skel, &tree_skeleton_xml(9));
            ui::visible(skel, true);
        }
    });
    std::thread::spawn(move || {
        let list = entries(Path::new(&root));
        rt::post(move || {
            if ws(|w| w.tree_gen != gen) {
                return;
            }
            ui::visible(skel, false);
            ui::clear(skel);
            fill_entries(w("aw.tree"), R_INVALID_ID, "", list);
            reexpand();
            restore_tree_position();
        });
    });
}

/// Rows of a file tree while it loads (shimmering bars, indented as files and folders are).
fn tree_skeleton_xml(rows: usize) -> String {
    let mut x = String::from(r#"<VBox Spacing="9" Slot.Padding="10,8">"#);
    for i in 0..rows {
        let indent = [0, 0, 14, 14, 0, 14, 28, 0, 0][i % 9];
        let fill = [55, 40, 62, 48, 70, 35, 52, 44, 60][i % 9];
        x.push_str(&format!(
            r##"<HBox><Spacer Width="{indent}"/><Border Background="#8090A022" CornerRadius="4" Height="11" Shimmer="true" Slot.Fill="0.{fill}"/><Spacer Slot.Fill="0.{rest}"/></HBox>"##,
            rest = 100 - fill
        ));
    }
    x.push_str("</VBox>");
    x
}

fn entries(dir: &Path) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = crate::os::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().nx_is_dir())).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v
}

/// Lists a folder under `parent`; its sub-folders get one placeholder child so they show an arrow.
fn fill_dir(tree: Rid, parent: Rid, rel: &str) {
    let root = ws(|w| w.root.clone());
    let dir = if rel.is_empty() { PathBuf::from(&root) } else { Path::new(&root).join(rel) };
    fill_entries(tree, parent, rel, entries(&dir));
}

fn fill_entries(tree: Rid, parent: Rid, rel: &str, list: Vec<(String, bool)>) {
    for (name, is_dir) in list {
        let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let label = if is_dir { format!("\u{f07b}  {name}") } else { name.clone() };
        let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&label).as_ptr()) };
        if name.starts_with('.') {
            unsafe { Rtree_item_set_text_color(item, 0.55, 0.6, 0.7, 1.0) };
        }
        if is_dir {
            // a placeholder so the arrow shows; the real entries come when the folder is opened
            unsafe { Rtree_view_add_item(tree, item, cstr("…").as_ptr()) };
        }
        ws(|w| w.tree.insert(item, TreeNode { rel: child_rel, dir: is_dir, loaded: false }));
    }
}

fn expand(item: Rid) {
    let Some((rel, dir, loaded)) = ws(|w| w.tree.get(&item).map(|n| (n.rel.clone(), n.dir, n.loaded))) else { return };
    if !dir {
        return;
    }
    if !loaded {
        unsafe {
            while Rtree_item_get_child_count(item) > 0 {
                Rtree_item_destroy(Rtree_item_get_child(item, 0));
            }
        }
        let heavy = HEAVY.contains(&rel.rsplit('/').next().unwrap_or(""));
        let tree = w("aw.tree");
        if heavy && unsafe { Rtree_item_is_expanded(item) } == 0 && !ws(|w| w.selected_rel == rel) {
            return;
        }
        fill_dir(tree, item, &rel);
        ws(|w| {
            if let Some(n) = w.tree.get_mut(&item) {
                n.loaded = true;
            }
        });
    }
}

fn selected_dir() -> String {
    ws(|w| {
        let rel = w.selected_rel.clone();
        let is_dir = w.tree.values().any(|n| n.rel == rel && n.dir);
        if is_dir || rel.is_empty() { rel } else { rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default() }
    })
}

fn abs(rel: &str) -> PathBuf {
    let root = ws(|w| w.root.clone());
    if rel.is_empty() { PathBuf::from(root) } else { Path::new(&root).join(rel) }
}

fn language_of(rel: &str) -> &'static str {
    let ext = rel.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "C++",
        "cs" => "C#",
        "java" | "kt" => "Java",
        "js" | "mjs" | "cjs" | "jsx" => "JavaScript",
        "ts" | "tsx" | "mts" => "TypeScript",
        "py" => "Python",
        "rs" => "Rust",
        "zig" => "Zig",
        "glsl" | "vert" | "frag" => "GLSL",
        "json" => "JSON",
        "css" | "scss" => "CSS",
        "xml" | "svg" | "xaml" => "XML",
        "html" | "htm" | "vue" | "svelte" => "HTML",
        "md" | "markdown" => "Markdown",
        _ => "None",
    }
}

pub fn open_file(rel: &str) {
    let path = abs(rel);
    if let Some(i) = ws(|w| w.editors.iter().position(|e| e.rel == rel)) {
        let ed = ws(|w| w.editors[i].editor);
        unsafe { Rtab_view_show_tab(w("aw.editors"), ed) };
        editor_state();
        return;
    }
    // the size first: reading a disk image or a dataset whole would freeze the window and may use up the memory
    // (and a pipe or a device in the folder would never end)
    match crate::os::fs::metadata(&path) {
        Ok(m) if !m.nx_is_file() => return ui::alert(app::window(), "Cannot open", &format!("{rel} is not a regular file.")),
        Ok(m) if m.len() > 5 * 1024 * 1024 => return ui::alert(app::window(), "Too large", &format!("{rel} is larger than 5 MB: open it in VS Code.")),
        Ok(_) => {}
        Err(e) => return ui::alert(app::window(), "Cannot open", &format!("{rel}: {e}")),
    }
    let bytes = match crate::os::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return ui::alert(app::window(), "Cannot open", &format!("{rel}: {e}")),
    };
    if bytes.len() > 5 * 1024 * 1024 {
        return ui::alert(app::window(), "Too large", &format!("{rel} is larger than 5 MB: open it in VS Code."));
    }
    if bytes.iter().take(8000).any(|b| *b == 0) {
        let _ = crate::desktop::open_external(&path.to_string_lossy());
        return toast(&format!("{rel} is not text: opened with the default app"));
    }
    // text in another encoding (Latin-1, Windows-1252, Shift-JIS): shown here, every such character would become
    // the replacement character, and saving would write that over the file
    let text = match String::from_utf8(bytes) {
        Ok(t) => t.replace("\r\n", "\n"),
        Err(_) => {
            let _ = crate::desktop::open_external(&path.to_string_lossy());
            return toast(&format!("{rel} is not UTF-8 text: opened with the default app, so that saving here cannot damage it"));
        }
    };
    let lang = language_of(rel);
    let xml = format!(
        r#"<TextEditor Language="{}" LineNumbers="true" TabSize="4" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Title="{}"/>"#,
        if lang == "Markdown" { "None" } else { lang },
        esc(rel.rsplit('/').next().unwrap_or(rel))
    );
    let editor = widget_from_xml(&xml);
    unsafe {
        Rtext_editor_set_text(editor, cstr(&text).as_ptr());
        if lang == "Markdown" {
            Rtext_editor_set_markdown(editor, 1);
        }
        let tabs = w("aw.editors");
        Rtab_view_add_tab(tabs, cstr(rel.rsplit('/').next().unwrap_or(rel)).as_ptr(), editor);
        Rtab_view_set_tab_closable(tabs, editor, 1);
        Rtab_view_show_tab(tabs, editor);
    }
    ui::on_editor_changed(editor, move || {
        editor_state();
        crate::views::code::changed(editor);
    });
    ws(|w| w.editors.push(EditorTab { rel: rel.to_string(), editor, original: text.clone() }));
    let root = ws(|w| w.root.clone());
    crate::views::code::attach(editor, &root, rel);
    editor_state();
}

fn active_editor() -> Option<usize> {
    let tabs = w("aw.editors");
    let i = unsafe { Rtab_view_get_active(tabs) };
    if i < 0 {
        return None;
    }
    let content = unsafe { Rtab_view_get_tab(tabs, i) };
    ws(|w| w.editors.iter().position(|e| e.editor == content))
}

fn editor_state() {
    match active_editor() {
        Some(i) => {
            ui::visible(w("aw.editor-pane"), true);
            let (rel, editor) = ws(|w| (w.editors[i].rel.clone(), w.editors[i].editor));
            // (compared in place: this runs at every key, and the text of the file was copied for it each time)
            let now = ui::editor_text(editor);
            let dirty = ws(|w| w.editors[i].original != now);
            ui::set_text(w("editor.path"), &rel);
            ui::set_text(w("editor.state"), if dirty { "● unsaved" } else { "" });
            unsafe { Rwidget_set_enabled(w("editor.save"), dirty as i32) };
        }
        None => {
            ui::visible(w("aw.editor-pane"), false);
            ui::set_text(w("editor.path"), "No file open");
            ui::set_text(w("editor.state"), "");
            unsafe { Rwidget_set_enabled(w("editor.save"), 0) };
        }
    }
}

pub fn save_active() {
    let Some(i) = active_editor() else { return };
    let (rel, editor) = ws(|w| (w.editors[i].rel.clone(), w.editors[i].editor));
    let text = ui::editor_text(editor);
    let path = abs(&rel);
    // keep the file's own line endings
    let crlf = crate::os::fs::read(&path).map(|b| b.windows(2).any(|p| p == b"\r\n")).unwrap_or(false);
    let out = if crlf { text.replace('\n', "\r\n") } else { text.clone() };
    match crate::os::fs::write(&path, out) {
        Ok(_) => {
            ws(|w| w.editors[i].original = text);
            crate::views::code::saved(editor);
            editor_state();
            toast(&format!("Saved {rel}"));
        }
        Err(e) => ui::alert(app::window(), "Not saved", &format!("{rel}: {e}")),
    }
}

fn close_all_editors() {
    let tabs = w("aw.editors");
    let eds: Vec<Rid> = ws(|w| w.editors.drain(..).map(|e| e.editor).collect());
    for e in eds {
        crate::views::code::detach(e);
        unsafe { Rwidget_destroy(e) };
    }
    let _ = tabs;
    editor_state();
}

fn new_entry(folder: bool) {
    let dir = selected_dir();
    let name = crate::views::prompt(if folder { "New folder" } else { "New file" }, &format!("In {}", if dir.is_empty() { "." } else { &dir }), "");
    let Some(name) = name.filter(|n| !n.trim().is_empty() && !n.contains('/') && n != "." && n != "..") else { return };
    let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
    let path = abs(&rel);
    let r = if folder { crate::os::fs::create_dir(&path) } else { crate::os::fs::OpenOptions::new().write(true).create_new(true).open(&path).map(|_| ()) };
    match r {
        Ok(_) => {
            refresh_tree();
            if !folder {
                open_file(&rel);
            }
        }
        Err(e) => ui::alert(app::window(), "Not created", &format!("{rel}: {e}")),
    }
}

/// Reads the folder again, keeping the folders that were open open.
fn refresh_tree() {
    let root = ws(|w| w.root.clone());
    if root.is_empty() {
        return;
    }
    let open: Vec<String> = ws(|w| w.tree.iter().filter(|(item, n)| n.dir && unsafe { Rtree_item_is_expanded(**item) } != 0).map(|(_, n)| n.rel.clone()).collect());
    let scroll = unsafe { Rtree_view_get_scroll(w("aw.tree")) };
    ws(|w| {
        w.reexpand = open;
        w.tree_restore = Some((w.selected_rel.clone(), scroll));
    });
    load_tree(&root);
}

/// After the root of the tree is listed: the folders that were open open again (parents first).
fn reexpand() {
    let mut rels = ws(|w| std::mem::take(&mut w.reexpand));
    rels.sort_by_key(|r| r.matches('/').count());
    for rel in rels {
        let item = ws(|w| w.tree.iter().find(|(_, n)| n.rel == rel && n.dir).map(|(i, _)| *i));
        if let Some(item) = item {
            // opened first: a heavy folder (node_modules...) is only listed when it is open
            unsafe { Rtree_item_set_expanded(item, 1) };
            expand(item);
        }
    }
}

/// The files of a drag from the tree (its data: the items' handles).
pub fn tree_paths(data: &str) -> Vec<String> {
    data.split_whitespace()
        .filter_map(|h| h.parse::<Rid>().ok())
        .filter_map(|item| ws(|w| w.tree.get(&item).map(|n| n.rel.clone())))
        .map(|rel| abs(&rel).to_string_lossy().into_owned())
        .collect()
}

/// The folder a drop on the tree goes to: the folder under the pointer, the folder of the file under it, or the root.
fn drop_folder(item: Rid) -> (Rid, String) {
    let Some((rel, dir)) = ws(|w| w.tree.get(&item).map(|n| (n.rel.clone(), n.dir))) else { return (R_INVALID_ID, String::new()) };
    if dir {
        return (item, rel);
    }
    let parent = unsafe { Rtree_item_get_parent(item) };
    match ws(|w| w.tree.get(&parent).map(|n| n.rel.clone())) {
        Some(prel) => (parent, prel),
        None => (R_INVALID_ID, String::new()),
    }
}

fn tree_drop(tree: Rid, e: &lively::DropEv) -> bool {
    if !lively::may_carry_files(e) || ws(|w| w.root.is_empty()) {
        return false;
    }
    let item = unsafe { Rtree_view_get_item_at(tree, e.lx, e.ly) };
    let (target, rel) = drop_folder(item);
    match e.phase {
        R_DROP_ENTER | R_DROP_MOVE => unsafe {
            // the folder it goes into is highlighted, not the whole tree
            Rdrop_set_highlight_rect(0.0, 0.0, 0.0, 0.0);
            Rtree_view_set_drop_highlight(tree, target, (target == R_INVALID_ID) as i32);
        },
        R_DROP_LEAVE => unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) },
        R_DROP_DROPPED => {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            let paths = lively::files_of(e);
            let inside = e.kind == lively::TREE;
            rt::later(0.0, move || if inside { move_in_tree(paths, &rel) } else { copy_to_tree(paths, &rel) });
        }
        _ => {}
    }
    true
}

/// Files from the desktop dropped on a folder of the tree: copied there.
fn copy_to_tree(paths: Vec<String>, rel: &str) {
    if paths.is_empty() {
        return;
    }
    let dest = abs(rel);
    let shown = if rel.is_empty() { ws(|w| Path::new(&w.root).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()) } else { rel.to_string() };
    copy_into(paths, dest, move |r| match r {
        Ok(n) => {
            refresh_tree();
            crate::views::motion::toast_ok(&format!("Copied {n} file{} into {shown}", if n == 1 { "" } else { "s" }));
        }
        Err(e) => crate::views::toast_error(&e),
    });
}

/// Items of the tree dropped on another folder of it: moved there (Undo moves them back).
fn move_in_tree(paths: Vec<String>, rel: &str) {
    let dest = abs(rel);
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    for p in &paths {
        let from = PathBuf::from(p);
        let Some(name) = from.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if from.parent() == Some(dest.as_path()) {
            continue; // already there
        }
        if dest.starts_with(&from) {
            crate::views::toast_error(&format!("{name} cannot go into itself"));
            continue;
        }
        let to = free_name(&dest, &name);
        match crate::os::fs::rename(&from, &to) {
            Ok(_) => {
                retarget_editors(&from, &to);
                moves.push((from, to));
            }
            Err(e) => crate::views::toast_error(&format!("{name}: {e}")),
        }
    }
    if moves.is_empty() {
        return;
    }
    refresh_tree();
    let shown = if rel.is_empty() { "the top folder".to_string() } else { rel.to_string() };
    let what = if moves.len() == 1 { moves[0].1.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { format!("{} items", moves.len()) };
    lively::undoable(
        &format!("Moved {what} to {shown}"),
        move || {
            for (from, to) in moves.iter().rev() {
                if crate::os::fs::rename(to, from).is_ok() {
                    retarget_editors(to, from);
                }
            }
            refresh_tree();
            crate::views::motion::toast_ok("Moved back");
        },
        || {},
    );
}

/// Open editors follow a file (or the files of a folder) that moved.
fn retarget_editors(from: &Path, to: &Path) {
    let root = ws(|w| w.root.clone());
    let rel_of = |p: &Path| p.strip_prefix(&root).ok().map(|r| r.to_string_lossy().into_owned());
    let (Some(from_rel), Some(to_rel)) = (rel_of(from), rel_of(to)) else { return };
    let tabs = w("aw.editors");
    let changed: Vec<(Rid, String)> = ws(|w| {
        let mut v = Vec::new();
        for e in w.editors.iter_mut() {
            let now = if e.rel == from_rel {
                Some(to_rel.clone())
            } else {
                e.rel.strip_prefix(&format!("{from_rel}/")).map(|rest| format!("{to_rel}/{rest}"))
            };
            if let Some(n) = now {
                e.rel = n.clone();
                v.push((e.editor, n));
            }
        }
        v
    });
    for (editor, rel) in changed {
        let title = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        unsafe { Rtab_view_set_tab_title(tabs, editor, cstr(&title).as_ptr()) };
        crate::views::code::detach(editor);
        crate::views::code::attach(editor, &root, &rel);
    }
    editor_state();
}

/// Single quotes for a POSIX shell (and fish), when needed.
fn shell_quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Runs PROGRAM on the file REL in a terminal tab in its folder (build-exe on a .py, wine on an .exe / msiexec on
/// an .msi); without the program, offers its item of Dependencies (DEP, its title TITLE).
fn windows_tool(rel: &str, program: &str, dep: &str, title: &str) {
    let Some(id) = open_agent_id() else { return };
    let p = abs(rel);
    if crate::agents::which(program).is_none() {
        if ui::confirm(app::window(), title, &format!("{program} is not installed. Open Help > Dependencies > {title} to install it?")) {
            Raction_fire_str(&format!("help.open:dep:{dep}"));
        }
        return;
    }
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.clone());
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let q = shell_quote(&name);
    let command = match program {
        "build-exe" => {
            let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            format!("build-exe {q} && echo && echo \"Run it: wine {}\"", shell_quote(&format!("dist-windows/{stem}.exe")))
        }
        _ if name.to_lowercase().ends_with(".msi") => format!("wine msiexec /i {q}"),
        _ => format!("wine {q}"),
    };
    run_in_shell(&id, &dir.to_string_lossy(), &command);
}

fn tree_menu(item: Rid, x: f32, y: f32) {
    let node = ws(|w| w.tree.get(&item).map(|n| (n.rel.clone(), n.dir)));
    let (rel, dir) = node.unwrap_or_default();
    let e = esc(&rel);
    let mut items: Vec<(&str, String)> = Vec::new();
    if item != R_INVALID_ID && !dir {
        items.push(("Open", format!("tree.open:{e}")));
        items.push(("Mention in CLI", format!("tree.mention:{e}")));
        items.push(("-", String::new()));
        items.push(("Open with default app", format!("tree.external:{e}")));
        let lower = rel.to_lowercase();
        if lower.ends_with(".py") || lower.ends_with(".pyw") {
            items.push(("Build Windows .exe", format!("tree.build-exe:{e}")));
        }
        if lower.ends_with(".exe") || lower.ends_with(".msi") {
            items.push(("Run with Wine", format!("tree.wine:{e}")));
        }
    }
    if item != R_INVALID_ID {
        items.push(("Show in file manager", format!("tree.reveal:{e}")));
    }
    items.push(("Open terminal here", format!("tree.terminal:{e}")));
    items.push(("Open desktop terminal here", format!("tree.desktop-terminal:{e}")));
    items.push(("-", String::new()));
    items.push(("New file…", "files.new-file".into()));
    items.push(("New folder…", "files.new-folder".into()));
    if item != R_INVALID_ID {
        items.push(("-", String::new()));
        items.push(("Rename…", format!("tree.rename:{e}")));
        items.push(("Delete", format!("tree.delete:{e}")));
        items.push(("-", String::new()));
        items.push(("Copy path", format!("tree.copy-path:{e}")));
        items.push(("Copy relative path", format!("tree.copy-rel:{e}")));
        items.push(("Open in the Files menu", format!("tree.files:{e}")));
    }
    ui::context_menu(app::window(), x, y, &items);
}

// ---------- todos ----------

fn agent_todos(id: &str) -> Vec<Value> {
    app::with(|a| a.store.items("todos")).into_iter().filter(|t| t["agentId"].as_str() == Some(id)).collect()
}

thread_local! {
    /// The todos whose description is open in the list (View).
    static TODO_OPEN: RefCell<std::collections::HashSet<String>> = RefCell::new(Default::default());
}

fn render_todos() {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let list = w("todo.list");
    ui::clear(list);
    let todos = sorted_todos(&id);
    let narrow = crate::views::responsive::narrow();
    ws(|w| w.todos_narrow = narrow);
    if todos.is_empty() {
        ui::add_xml(
            list,
            r#"<VBox Spacing="6" Slot.Padding="8,24"><Label Text="No todos yet" TextSize="15" Slot.HAlign="Center"/><Label Class="muted" Wrap="true" TextAlign="Center" Text="Add one above. Send types it (with its description) into the running CLI as a prompt; Edit adds a description, a priority and a due date."/></VBox>"#,
        );
    }
    let opened = TODO_OPEN.with(|o| o.borrow().clone());
    for t in &todos {
        let tid = t["id"].as_str().unwrap_or("");
        let done = t["status"].as_str() == Some("done");
        let doing = t["status"].as_str() == Some("doing");
        let notes = t["notes"].as_str().unwrap_or("").trim();
        let open = opened.contains(tid) && !notes.is_empty();
        let mut meta = String::new();
        if doing {
            meta.push_str(r#"<Label Class="tag" Text="doing"/>"#);
        }
        match t["priority"].as_str() {
            Some("high") => meta.push_str(r#"<Label Class="bad" Text="&#xf062; high"/>"#),
            Some("low") => meta.push_str(r#"<Label Class="muted" Text="&#xf063; low"/>"#),
            _ => {}
        }
        let due = t["due"].as_str().unwrap_or("");
        if !due.is_empty() {
            meta.push_str(&format!(r#"<Label Class="dim" Text="&#xf073; {}"/>"#, esc(due)));
        }
        let sent = t["sentCount"].as_i64().unwrap_or(0);
        if sent > 0 {
            meta.push_str(&format!(r#"<Label Class="muted" Text="sent {sent}×"/>"#));
        }
        if !notes.is_empty() && !open {
            let first = notes.lines().next().unwrap_or("");
            let short: String = if first.chars().count() > 90 || notes.lines().count() > 1 { format!("{}…", first.chars().take(90).collect::<String>().trim_end()) } else { first.to_string() };
            meta.push_str(&format!(r#"<Label Class="muted" Text="&#xf15c; {}" Wrap="true"/>"#, esc(&short)));
        }
        let meta_row = if meta.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="8">{meta}</WrapBox>"#) };
        let desc = if open { format!(r#"<Border Class="card" Padding="10,8"><Label Text="{}" Wrap="true" Selectable="true"/></Border>"#, esc(notes)) } else { String::new() };
        let view_btn = if notes.is_empty() {
            String::new()
        } else {
            format!(
                r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="todo.view:{tid}"/>"#,
                if open { "&#xf070; Hide" } else { "&#xf06e; View" },
                if open { "Hide the description" } else { "Show the description" }
            )
        };
        let buttons = format!(
            r#"{view_btn}
    <Button Text="&#xf040; Edit" Style="Flat" Tooltip="Title, description, status, priority, due date" OnClicked="todo.edit:{tid}"/>
    <Button Text="&#xf1d8; Send" Style="Flat" Tooltip="Type it (with its description) into the agent's CLI as a prompt" OnClicked="todo.send:{tid}"/>
    <Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete (Undo for a few seconds)" OnClicked="todo.delete:{tid}"/>"#,
            tid = esc(tid)
        );
        // on a phone the buttons go under the title (beside it they would cover it)
        let (below, beside) = if narrow {
            (format!(r#"<WrapBox Spacing="2">{buttons}</WrapBox>"#), String::new())
        } else {
            (String::new(), format!(r#"<WrapBox Spacing="2" Slot.VAlign="Top" MaxWidth="290">{buttons}</WrapBox>"#))
        };
        let card = ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="8,8" HitTestable="true"><VBox Spacing="6"><HBox Spacing="8">
  <Button Text="{check}" Style="Flat" Metric.FontSize="16" Tooltip="Done / not done" OnClicked="todo.done:{tid}" Slot.VAlign="Top"/>
  <VBox Spacing="4" Slot.Fill="1" Slot.VAlign="Center">
    <Label Name="todo.title.{tid}" Text="{title}" Class="{cls}" Wrap="true"/>
    {meta_row}
    {below}
  </VBox>
  {beside}
</HBox>{desc}</VBox></Border>"#,
                tid = esc(tid),
                check = if done { "&#xf14a;" } else { "&#xf096;" },
                title = esc(t["title"].as_str().unwrap_or("")),
                cls = if done { "muted" } else { "" },
            ),
        );
        let (t1, t2, t3) = (tid.to_string(), tid.to_string(), tid.to_string());
        Row::new(card, "nx-todo", tid, &format!("\u{f0ae}  {}", t["title"].as_str().unwrap_or("")))
            .menu(move |x, y| todo_menu(&t1, x, y))
            .reorder(move |dragged, after| move_todo(&dragged, &t2, after))
            .double(move |_, _| {
                let t = t3.clone();
                rt::later(0.0, move || rename_todo(&t));
                true
            })
            .build();
    }
    let open_n = todos.iter().filter(|t| t["status"].as_str() != Some("done")).count();
    unsafe { Rtab_view_set_tab_title(w("aw.tabs"), Rtab_view_get_tab(w("aw.tabs"), 1), cstr(&if open_n > 0 { format!("Todo {open_n}") } else { "Todo".into() }).as_ptr()) };
}

/// The todos of an agent as listed: the open ones (in the order they were dragged into; new and unsorted ones first,
/// doing before todo, newest first), done ones last.
fn sorted_todos(id: &str) -> Vec<Value> {
    let mut todos = agent_todos(id);
    let rank = |t: &Value| match t["status"].as_str() {
        Some("doing") => 0,
        _ => 1,
    };
    todos.sort_by(|a, b| {
        let done = |t: &Value| t["status"].as_str() == Some("done");
        let order = |t: &Value| t["order"].as_f64();
        done(a)
            .cmp(&done(b))
            .then_with(|| order(a).is_some().cmp(&order(b).is_some()))
            .then_with(|| order(a).unwrap_or(0.0).partial_cmp(&order(b).unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| rank(a).cmp(&rank(b)))
            .then_with(|| b["createdAt"].as_str().cmp(&a["createdAt"].as_str()))
    });
    todos
}

/// A todo dragged before or after another: the order of the agent's todos is kept in each one ("order").
fn move_todo(dragged: &str, over: &str, after: bool) {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let todos = sorted_todos(&id);
    let ids: Vec<String> = todos.iter().filter_map(|t| t["id"].as_str().map(String::from)).collect();
    let next = lively::moved(&ids, dragged, over, after);
    app::with(|a| {
        for (i, tid) in next.iter().enumerate() {
            if let Some(mut t) = todos.iter().find(|t| t["id"].as_str() == Some(tid.as_str())).cloned() {
                if t["order"].as_f64() != Some(i as f64) {
                    t["order"] = json!(i);
                    a.store.put("todos", tid, &t);
                }
            }
        }
    });
    render_todos();
}

/// Renames a todo in place (its title becomes a text box).
fn rename_todo(tid: &str) {
    let Some(t) = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid)) else { return };
    let label = w(&format!("todo.title.{tid}"));
    let tid = tid.to_string();
    lively::rename_in_place(label, t["title"].as_str().unwrap_or(""), "", move |title| {
        update_todo(&tid, |t| t["title"] = json!(title));
        crate::views::motion::toast_ok("Todo renamed");
    });
}

fn todo_menu(tid: &str, x: f32, y: f32) {
    let Some(t) = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid)) else { return };
    let done = t["status"].as_str() == Some("done");
    let has_notes = !t["notes"].as_str().unwrap_or("").trim().is_empty();
    let open = TODO_OPEN.with(|o| o.borrow().contains(tid));
    let e = esc(tid);
    let mut items: Vec<(&str, String)> = vec![
        (if done { "Mark as not done" } else { "Mark as done" }, format!("todo.done:{e}")),
        ("Send to the CLI", format!("todo.send:{e}")),
    ];
    if has_notes {
        items.push((if open { "Hide the description" } else { "Show the description" }, format!("todo.view:{e}")));
    }
    items.extend([
        ("-", String::new()),
        ("Rename", format!("todo.rename:{e}")),
        ("Edit…", format!("todo.edit:{e}")),
        ("Move to the top", format!("todo.top:{e}")),
        ("Copy the text", format!("todo.copy:{e}")),
        ("-", String::new()),
        ("Delete", format!("todo.delete:{e}")),
    ]);
    ui::context_menu(app::window(), x, y, &items);
}

/// Edit: the title, the description (sent with the title), the status, the priority and the due date of a todo.
fn edit_todo(tid: &str) {
    let Some(t) = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid)) else { return };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="560">
  <VBox Spacing="10">
    <Label Text="Edit todo" TextSize="16"/>
    <VBox Spacing="4"><Label Class="dim" Text="Title"/><TextInput Name="te.title" MaxLength="300" Text="{}"/></VBox>
    <VBox Spacing="4"><Label Class="dim" Text="Description (sent with the title as the prompt)"/>
      <TextEditor Name="te.notes" Height="200" Wrap="true" Markdown="true" Completion="false" AutoPairs="false" Placeholder="Details, steps, files, what done looks like…"/></VBox>
    <WrapBox Spacing="12">
      <VBox Spacing="4"><Label Class="dim" Text="Status"/><ComboBox Name="te.status" Width="150"/></VBox>
      <VBox Spacing="4"><Label Class="dim" Text="Priority"/><ComboBox Name="te.priority" Width="150"/></VBox>
      <VBox Spacing="4"><Label Class="dim" Text="Due (YYYY-MM-DD)"/><TextInput Name="te.due" Width="160" MaxLength="10" Placeholder="2026-12-31" Text="{}"/></VBox>
    </WrapBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Save" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(t["title"].as_str().unwrap_or("")),
        esc(t["due"].as_str().unwrap_or("")),
    );
    let c = widget_from_xml(&xml);
    unsafe { Rtext_editor_set_text(find(c, "te.notes"), cstr(t["notes"].as_str().unwrap_or("")).as_ptr()) };
    const STATUS: [(&str, &str); 3] = [("todo", "To do"), ("doing", "Doing"), ("done", "Done")];
    const PRIORITY: [(&str, &str); 3] = [("low", "Low"), ("normal", "Normal"), ("high", "High")];
    let fill = |name: &str, items: &[(&str, &str)], cur: &str| {
        let combo = find(c, name);
        for (_, label) in items {
            unsafe { Rcombo_box_add_item(combo, cstr(label).as_ptr()) };
        }
        let at = items.iter().position(|(k, _)| *k == cur).unwrap_or(if name == "te.priority" { 1 } else { 0 });
        unsafe { Rcombo_box_set_selected(combo, at as i32) };
    };
    fill("te.status", &STATUS, t["status"].as_str().unwrap_or("todo"));
    fill("te.priority", &PRIORITY, t["priority"].as_str().unwrap_or("normal"));
    if crate::views::run_dialog_widget(c) != 1 {
        return;
    }
    let title = ui::input_text(find(c, "te.title")).split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return crate::views::toast_error("A todo needs a title.");
    }
    let due = ui::input_text(find(c, "te.due")).trim().to_string();
    if !due.is_empty() && !valid_due(&due) {
        return crate::views::toast_error("The due date is YYYY-MM-DD, e.g. 2026-12-31.");
    }
    let notes = ui::editor_text(find(c, "te.notes")).trim_end().to_string();
    let status = STATUS.get(unsafe { Rcombo_box_get_selected(find(c, "te.status")) } as usize).map(|s| s.0).unwrap_or("todo");
    let priority = PRIORITY.get(unsafe { Rcombo_box_get_selected(find(c, "te.priority")) } as usize).map(|s| s.0).unwrap_or("normal");
    update_todo(tid, |t| {
        let was_done = t["status"].as_str() == Some("done");
        t["title"] = json!(title);
        t["notes"] = json!(notes);
        t["due"] = json!(due);
        t["priority"] = json!(priority);
        t["status"] = json!(status);
        if status == "done" && !was_done {
            t["doneAt"] = json!(agents::chrono_now());
        } else if status != "done" {
            t["doneAt"] = Value::Null;
        }
    });
    toast("Todo saved");
}

/// "2026-12-31": a real date of the calendar.
fn valid_due(d: &str) -> bool {
    let p: Vec<&str> = d.split('-').collect();
    if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 {
        return false;
    }
    let (Ok(y), Ok(m), Ok(day)) = (p[0].parse::<u32>(), p[1].parse::<u32>(), p[2].parse::<u32>()) else { return false };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&m) && day >= 1 && day <= days[(m - 1) as usize]
}

fn add_todo() {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let input = w("todo.input");
    let title = ui::input_text(input).split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return;
    }
    let now = agents::chrono_now();
    let todo = json!({"id": agents::uuid(), "agentId": id, "title": title, "notes": "", "status": "todo", "priority": "normal", "due": "",
        "createdAt": now, "updatedAt": now, "sentAt": null, "sentCount": 0, "doneAt": null});
    app::with(|a| a.store.put("todos", todo["id"].as_str().unwrap(), &todo));
    ui::set_input_text(input, "");
    render_todos();
}

fn update_todo(tid: &str, f: impl FnOnce(&mut Value)) {
    let todo = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid));
    if let Some(mut t) = todo {
        f(&mut t);
        t["updatedAt"] = json!(agents::chrono_now());
        app::with(|a| a.store.put("todos", tid, &t));
    }
    render_todos();
}

// ---------- notes ----------

/// The selected text of the CLI (or what it shows) as a new note of the agent.
fn save_terminal_to_note() {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let Some(t) = ws(|w| w.term.clone()) else { return };
    let text = t.selection_text().or_else(|| t.session().map(|s| s.text(2000))).unwrap_or_default();
    if text.trim().is_empty() {
        return toast("The CLI shows nothing to save");
    }
    let name = app::with(|a| a.agent(&id)).map(|a| a.name()).unwrap_or_default();
    let now = agents::chrono_now();
    let body = format!("```text\n{}\n```\n", text);
    let note = json!({"id": agents::uuid(), "agentId": id, "title": format!("{} — CLI {}", name, &now[..16].replace('T', " ")), "body": body, "bodyEnc": "", "locked": false,
        "tags": ["cli"], "pinned": false, "attachments": [], "sync": {"file": "", "hash": "", "at": null}, "createdAt": now, "updatedAt": now});
    app::with(|a| a.store.put("notes", note["id"].as_str().unwrap(), &note));
    crate::views::notes::show_for_agent(w("aw.notes"), &id);
    toast("Saved to a note");
}

// ---------- info ----------

fn render_info() {
    let Some(id) = ws(|w| w.open.clone()) else { return };
    let Some(a) = app::with(|x| x.agent(&id)) else { return };
    let grid = w("info.grid");
    ui::clear(grid);
    let (status, _, _) = status_of(&id);
    let session = app::with(|x| x.manager.session(&id));
    let todos = agent_todos(&id);
    let open = todos.iter().filter(|t| t["status"].as_str() != Some("done")).count();
    let notes = app::with(|x| x.store.items("notes")).into_iter().filter(|n| n["agentId"].as_str() == Some(&id)).count();
    let rows: Vec<(&str, String)> = vec![
        ("Type", a.type_label().to_string()),
        ("Status", status.to_string()),
        ("Folder", a.folder()),
        ("Command", agents::build_command(&a, &a.kind(), false)),
        ("Shell", if a.shell().is_empty() || a.shell() == "default" { "default (Settings)".into() } else { a.shell() }),
        ("Account", crate::views::accounts::account_note(&a).map(|n| n.detail).unwrap_or_else(|| "—".into())),
        ("Run as", if a.run_as().is_empty() { "you".into() } else { a.run_as() }),
        ("Starts with Neximus", if a.auto_start() { "yes".into() } else { "no".into() }),
        ("Resumes its chat", if a.resume() { "yes".into() } else { "no".into() }),
        ("Process", session.as_ref().and_then(|s| s.pid()).map(|p| format!("pid {p}")).unwrap_or_else(|| "—".into())),
        ("Todos", format!("{open} open · {} done", todos.len() - open)),
        ("Notes", notes.to_string()),
    ];
    for (i, (k, v)) in rows.iter().enumerate() {
        ui::add_xml(grid, &format!(r#"<Label Class="dim" Text="{}" Slot.Row="{i}" Slot.Column="0"/>"#, esc(k)));
        ui::add_xml(grid, &format!(r#"<Label Class="mono" Text="{}" Slot.Row="{i}" Slot.Column="1" Selectable="true"/>"#, esc(v)));
    }
}

// ---------- wiring ----------

fn open_agent_id() -> Option<String> {
    ws(|w| w.open.clone())
}

fn desktop_terminal(dir: &str) {
    let pref = app::with(|a| a.setting_str("desktopTerminal", ""));
    match crate::desktop::open_terminal(dir, &pref) {
        Ok(label) => toast(&format!("Opening {label} in {dir}")),
        Err(e) => ui::alert(app::window(), "Terminal", &e),
    }
}

pub fn init() {
    let host = w("aw.host");
    let dir = crate::ui_dir();
    let aw = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("agent-window.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, aw) };
    unsafe { Rtab_view_set_documents(w("aw.editors"), 1) };
    crate::views::mission::init();
    publish_agent::init();
    crate::views::responsive::on_width(|_| fit_layout());
    let term = TermView::new(w("aw.term"));
    ws(|w| w.term = Some(term));
    lively::script();
    render_list_with(true);
    refresh_usage();
    rt::every(60.0, || {
        refresh_usage();
        true
    });

    ui::on_text_changed(w("agents.search"), |t| {
        ws(|w| w.filter = t);
        render_list_with(true);
    });

    rt::on_arg("agent.open", |id, _| open(id, RESTORE));
    rt::on_arg("agent.todo", |id, _| open(id, 1));
    rt::on_arg("agent.git", |id, _| open(id, 3));
    rt::on_arg("agent.info", |id, _| open(id, 4));
    rt::on_arg("agent.more", |id, _| {
        let (mut x, mut y) = (0.0, 0.0);
        unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
        card_menu(id, x, y);
    });
    rt::on_arg("agent.parallel", |id, _| crate::views::review::new_parallel_agent(id));
    rt::on_arg("agent.finish", |id, _| crate::views::review::finish_parallel_agent(id));
    rt::on_arg("agent.review", |id, _| {
        if let Some(a) = app::with(|x| x.agent(id)) {
            crate::views::review::open(&a.folder());
        }
    });
    rt::on_arg("agent.toggle", |id, _| toggle(id));
    rt::on_arg("agent.start-as", |arg, _| {
        if let Some((id, kind)) = arg.split_once('|') {
            start(id, Some(kind));
            render_list();
        }
    });
    rt::on_arg("agent.vscode", |id, _| {
        if let Some(a) = app::with(|x| x.agent(id)) {
            match crate::desktop::open_vscode(&a.folder()) {
                Ok(_) => toast(&format!("Opening {} in VS Code", a.name())),
                Err(e) => ui::alert(app::window(), "VS Code", &e),
            }
        }
    });
    rt::on_arg("agent.folder", |id, _| {
        if let Some(a) = app::with(|x| x.agent(id)) {
            if let Err(e) = crate::desktop::open_external(&a.folder()) {
                ui::alert(app::window(), "Folder", &e);
            }
        }
    });
    // a terminal tab in the agent window; the desktop's terminal program stays in the menus
    rt::on_arg("agent.terminal", |id, _| {
        if let Some(a) = app::with(|x| x.agent(id)) {
            let here = ws(|w| w.open.as_deref() == Some(id));
            let sub = if here { selected_dir() } else { String::new() };
            let dir = if sub.is_empty() { a.folder() } else { Path::new(&a.folder()).join(sub).to_string_lossy().into_owned() };
            // (from a card: the agent's window opens to show the new tab)
            if !here {
                open(id, 0);
            }
            new_shell(id, &dir);
        }
    });
    rt::on_arg("agent.desktop-terminal", |id, _| {
        if let Some(a) = app::with(|x| x.agent(id)) {
            desktop_terminal(&a.folder());
        }
    });
    rt::on("term.new", || {
        if let Some(id) = open_agent_id() {
            let sub = selected_dir();
            let root = ws(|w| w.root.clone());
            let dir = if sub.is_empty() { root } else { Path::new(&root).join(sub).to_string_lossy().into_owned() };
            new_shell(&id, &dir);
        }
    });
    rt::on_arg("term.tab", |n, _| {
        if let (Some(id), Ok(n)) = (open_agent_id(), n.parse::<usize>()) {
            select_term_tab(&id, n);
        }
    });
    rt::on_arg("term.close", |n, _| {
        if let (Some(id), Ok(n)) = (open_agent_id(), n.parse::<usize>()) {
            close_shell(&id, n);
        }
    });
    rt::on_arg("term.rename", |n, _| {
        if let Ok(n) = n.parse::<usize>() {
            if n > 0 {
                rename_shell(n);
            }
        }
    });
    rt::on_arg("term.copy", |n, _| {
        let (Some(id), Ok(n)) = (open_agent_id(), n.parse::<usize>()) else { return };
        if let Some(s) = ws(|w| w.shells.get(&id).and_then(|l| l.get(n.wrapping_sub(1))).map(|t| t.session.clone())) {
            let text = s.text(100_000);
            ui::clipboard_set(&text);
            crate::views::motion::toast_ok(&format!("Copied {} lines", text.lines().count()));
        }
    });
    // files dropped on the terminal: their paths typed into what it shows (mentions for the agent's CLI)
    let term_widget = w("aw.term");
    lively::on_drop(term_widget, |e| {
        if !lively::may_carry_files(e) || open_agent_id().is_none() {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            let paths = lively::files_of(e);
            rt::later(0.0, move || drop_on_terminal(paths));
        }
        true
    });
    // a double click on the agent's name renames it
    lively::on_event(w("aw"), |e| {
        if e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_LEFT && e.clicks >= 2 && lively::hit(w("aw.name"), e.x, e.y) {
            if let Some(id) = open_agent_id() {
                rt::later(0.0, move || rename_agent_inline(&id, Place::Header));
                return true;
            }
        }
        false
    });
    rt::on_arg("agent.edit", |id, _| crate::views::agent_dialog::open(Some(id)));
    rt::on_arg("agent.rename", |id, _| rename_agent_action(id));
    // the dashboard drawn again (scripted checks of its scroll)
    rt::on("ws.redraw", || render_list_with(false));
    rt::on("agent.order-reset", || {
        // the dragged order stays saved: "Sort: Manual" brings it back
        sort::set_mode(SORT_LIST, sort::Mode::NameAsc);
        render_list_with(true);
        lively::undoable("Sorted by name", || sort::set_mode(SORT_LIST, sort::Mode::Manual), || {});
    });
    // "Sort:" beside the search of the dashboard (remembered; Name A–Z by default)
    let search_row = unsafe { Rwidget_get_parent(w("agents.search")) };
    sort::add_to(search_row, SORT_LIST, &SORT_MODES, || render_list_with(false));
    rt::on_arg("agent.drop-mention", |id, _| drop_mention(id));
    rt::on_arg("agent.drop-copy", |id, _| drop_copy(id));
    rt::on_arg("agent.drop-note", |id, _| {
        let paths = DROPPED.with(|d| d.borrow().clone());
        crate::views::notes::new_note_with_files(id, paths);
    });
    rt::on_arg("agent.drop-todo", |id, _| drop_todo(id));
    rt::on_arg("agent.delete", |id, _| {
        let Some(a) = app::with(|x| x.agent(id)) else { return };
        if !ui::confirm(app::window(), "Delete agent", &format!("Delete {}? Its folder and files stay; its todos are removed and its notes become global.", a.name())) {
            return;
        }
        stop_shells(id);
        app::with(|x| {
            x.manager.stop(id);
            x.store.delete("agents", id);
            for t in x.store.items("todos").into_iter().filter(|t| t["agentId"].as_str() == Some(id)) {
                x.store.delete("todos", t["id"].as_str().unwrap_or(""));
            }
            for mut n in x.store.items("notes").into_iter().filter(|n| n["agentId"].as_str() == Some(id)) {
                n["agentId"] = json!("");
                let nid = n["id"].as_str().unwrap_or("").to_string();
                x.store.put("notes", &nid, &n);
            }
            x.reload_agents();
        });
        if open_agent_id().as_deref() == Some(id) {
            close();
        }
        render_list();
    });

    rt::on("aw.close", close);
    rt::on("aw.cli-fold", || {
        if open_agent_id().is_some() {
            let folded = ws(|w| w.cli_folded);
            set_cli_folded(!folded);
        }
    });
    rt::on_arg("term.strip", |n, _| {
        let n: usize = n.parse().unwrap_or(0);
        set_cli_folded(false);
        if let Some(id) = open_agent_id() {
            select_term_tab(&id, n);
        }
    });
    rt::on("aw.focus", toggle_focus);
    rt::on("aw.agents-toggle", || {
        ws(|w| w.focus_prev = None); // a choice of its own ends Focus mode's memory of the list
        set_agents_hidden(!agents_hidden());
    });
    unsafe { Rcombo_box_set_changed_callback(w("aw.switch"), Some(switch_cb), std::ptr::null_mut()) };
    rt::on("aw.max", || {
        let max = ws(|w| {
            w.max = !w.max;
            w.max
        });
        ui::set_attr(w("aw.host"), "Padding", if max { "0" } else { "14" });
        crate::views::set_side_panel(!max && !agents_hidden());
        fit_layout();
        ui::play(w("aw"), R_TRANSITION_ZOOM);
    });
    rt::on("aw.toggle", || {
        if let Some(id) = open_agent_id() {
            toggle(&id);
        }
    });
    rt::on("aw.copy", || {
        if let Some(t) = ws(|w| w.term.clone()) {
            if t.copy() {
                toast("Copied");
            }
        }
    });
    rt::on("aw.paste", || {
        if let Some(t) = ws(|w| w.term.clone()) {
            t.paste(&ui::clipboard_get());
            t.focus();
        }
    });
    rt::on("aw.save-note", save_terminal_to_note);
    rt::on("aw.vscode", || if let Some(id) = open_agent_id() { Raction_fire_str(&format!("agent.vscode:{id}")) });
    rt::on("aw.folder", || if let Some(id) = open_agent_id() { Raction_fire_str(&format!("agent.folder:{id}")) });
    rt::on("aw.terminal", || if let Some(id) = open_agent_id() { Raction_fire_str(&format!("agent.terminal:{id}")) });
    rt::on("aw.history", || if let Some(id) = open_agent_id() { crate::views::history::open_search(Some(id)) });
    rt::on("aw.recordings", || if let Some(id) = open_agent_id() { crate::views::history::open_recordings(Some(id)) });
    rt::on("aw.edit", || if let Some(id) = open_agent_id() { crate::views::agent_dialog::open(Some(&id)) });

    // files
    let tree = w("aw.tree");
    ui::on_tree_select(tree, |item| {
        let rel = ws(|w| w.tree.get(&item).map(|n| n.rel.clone()));
        if let Some(rel) = rel {
            ws(|w| w.selected_rel = rel);
            expand(item);
        }
    });
    ui::on_tree_activate(tree, |item| {
        let node = ws(|w| w.tree.get(&item).map(|n| (n.rel.clone(), n.dir)));
        match node {
            Some((rel, false)) => open_file(&rel),
            // (the tree itself opens or closes the folder; on_tree_expand fills it)
            Some((_, true)) => expand(item),
            None => {}
        }
    });
    // the arrow of a folder (and a double click, Enter, Right) opens it: its entries are read then
    ui::on_tree_expand(tree, |item| {
        if unsafe { Rtree_item_is_expanded(item) } != 0 {
            expand(item);
        }
        schedule_save();
    });
    ui::on_tree_context(tree, tree_menu);
    // files dragged out of the tree (onto a folder of it, the CLI, a note, an agent) and dropped into it
    unsafe { Rtree_view_set_drag_type(tree, cstr(lively::TREE).as_ptr()) };
    lively::on_drop(tree, move |e| tree_drop(tree, e));
    rt::on("files.refresh", refresh_tree);
    rt::on("files.new-file", || new_entry(false));
    rt::on("files.new-folder", || new_entry(true));
    rt::on_arg("tree.open", |rel, _| open_file(rel));
    rt::on_arg("tree.external", |rel, _| {
        if let Err(e) = crate::desktop::open_external(&abs(rel).to_string_lossy()) {
            ui::alert(app::window(), "Open", &e);
        }
    });
    rt::on_arg("tree.reveal", |rel, _| {
        let _ = crate::desktop::reveal(&abs(rel).to_string_lossy());
    });
    rt::on_arg("tree.terminal", |rel, _| {
        let p = abs(rel);
        let dir = if p.nx_is_dir() { p } else { p.parent().map(Path::to_path_buf).unwrap_or(p) };
        if let Some(id) = open_agent_id() {
            new_shell(&id, &dir.to_string_lossy());
        }
    });
    rt::on_arg("tree.desktop-terminal", |rel, _| {
        let p = abs(rel);
        let dir = if p.nx_is_dir() { p } else { p.parent().map(Path::to_path_buf).unwrap_or(p) };
        desktop_terminal(&dir.to_string_lossy());
    });
    // Windows programs: a .py built into an .exe (build-exe: PyInstaller in Wine, Help > Dependencies > Build .exe
    // from Python), an .exe or .msi run in Wine; both in a terminal tab of the agent, in the file's folder
    rt::on_arg("tree.build-exe", |rel, _| windows_tool(rel, "build-exe", "wine-pyinstaller", "Windows .exe from Python"));
    rt::on_arg("tree.wine", |rel, _| windows_tool(rel, "wine", "wine", "Wine (Windows programs)"));
    rt::on_arg("tree.copy-path", |rel, _| ui::clipboard_set(&abs(rel).to_string_lossy()));
    rt::on_arg("tree.copy-rel", |rel, _| ui::clipboard_set(rel));
    rt::on_arg("tree.files", |rel, _| {
        let p = abs(rel);
        let dir = if p.nx_is_dir() { p } else { p.parent().map(Path::to_path_buf).unwrap_or(p) };
        crate::show_view("files");
        crate::views::files::open_local(&dir.to_string_lossy());
    });
    rt::on_arg("tree.mention", |rel, _| {
        let Some(id) = open_agent_id() else { return };
        let kind = app::with(|a| a.agent(&id)).map(|a| a.kind()).unwrap_or_default();
        let text = if kind == "claude" || kind == "opencode" { format!("@{rel} ") } else { format!("{rel} ") };
        if let Some(t) = ws(|w| w.term.clone()) {
            if let Some(s) = t.session().filter(|s| s.is_live()) {
                s.write(text.as_bytes());
                t.focus();
            }
        }
    });
    rt::on_arg("tree.rename", |rel, _| {
        let old = rel.rsplit('/').next().unwrap_or(rel).to_string();
        let Some(name) = crate::views::prompt("Rename", rel, &old).filter(|n| !n.is_empty() && !n.contains('/') && *n != old) else { return };
        let from = abs(rel);
        let to = from.with_file_name(&name);
        // (a rename on Linux replaces an existing file without a word)
        if to.symlink_metadata().is_ok() {
            return ui::alert(app::window(), "Not renamed", &format!("{name} already exists in this folder."));
        }
        match crate::os::fs::rename(&from, &to) {
            Ok(_) => {
                // an open editor follows the file: saving it would otherwise make the old name again
                retarget_editors(&from, &to);
                refresh_tree()
            }
            Err(e) => ui::alert(app::window(), "Not renamed", &e.to_string()),
        }
    });
    rt::on_arg("tree.delete", |rel, _| {
        if !ui::confirm(app::window(), "Delete", &format!("Move {rel} to the Trash?")) {
            return;
        }
        let path = abs(rel);
        let ok = crate::os::process::Command::new("gio").args(["trash", &path.to_string_lossy()]).status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            ui::alert(app::window(), "Not deleted", &format!("{rel} could not be moved to the Trash (gio trash)."));
        }
        refresh_tree();
    });
    ui::on_text_committed(w("files.find"), |q| {
        let q = q.trim().to_lowercase();
        if q.is_empty() {
            return;
        }
        // the walk of the project (up to 60 000 entries, a look at each) on a thread: the window stays alive
        let root = ws(|w| w.root.clone());
        std::thread::spawn(move || {
            let found = crate::views::find_file(&root, &q);
            rt::post(move || {
                // (another agent's window was opened meanwhile: the answer is not for it)
                if ws(|w| w.root != root) {
                    return;
                }
                match found {
                    Some(rel) => open_file(&rel),
                    None => toast("No file matches"),
                }
            });
        });
    });

    // editor
    rt::on("editor.save", save_active);
    let tabs = w("aw.editors");
    ui::on_tab_changed(tabs, |_| {
        editor_state();
        schedule_save();
    });
    ui::on_tab_close(tabs, |_, content| {
        let tab = ws(|w| w.editors.iter().position(|e| e.editor == content));
        let Some(i) = tab else { return true };
        let (rel, dirty) = ws(|w| (w.editors[i].rel.clone(), ui::editor_text(w.editors[i].editor) != w.editors[i].original));
        if dirty && !ui::confirm(app::window(), "Unsaved changes", &format!("Close {rel} without saving?")) {
            return false;
        }
        ws(|w| w.editors.remove(i));
        crate::views::code::detach(content);
        rt::later(0.0, editor_state);
        schedule_save();
        true
    });

    // todos
    rt::on("todo.add", add_todo);
    ui::on_text_committed(w("todo.input"), |_| add_todo());
    rt::on_arg("todo.done", |tid, _| {
        update_todo(tid, |t| {
            let done = t["status"].as_str() == Some("done");
            t["status"] = json!(if done { "todo" } else { "done" });
            t["doneAt"] = if done { Value::Null } else { json!(agents::chrono_now()) };
        })
    });
    rt::on_arg("todo.view", |tid, _| {
        TODO_OPEN.with(|o| {
            let mut o = o.borrow_mut();
            if !o.remove(tid) {
                o.insert(tid.to_string());
            }
        });
        render_todos();
    });
    rt::on_arg("todo.edit", |tid, _| edit_todo(tid));
    rt::on_arg("todo.delete", |tid, _| {
        crate::views::motion::delete_with_undo("todos", tid, "Todo", || {
            render_todos();
            render_list();
        });
    });
    rt::on_arg("todo.rename", |tid, _| rename_todo(tid));
    rt::on_arg("todo.top", |tid, _| {
        let Some(id) = open_agent_id() else { return };
        let first = sorted_todos(&id).first().and_then(|t| t["id"].as_str().map(String::from));
        if let Some(first) = first.filter(|f| f != tid) {
            move_todo(tid, &first, false);
        }
    });
    rt::on_arg("todo.copy", |tid, _| {
        if let Some(t) = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid)) {
            let notes = t["notes"].as_str().unwrap_or("").trim();
            let title = t["title"].as_str().unwrap_or("");
            ui::clipboard_set(&if notes.is_empty() { title.to_string() } else { format!("{title}\n\n{notes}") });
            crate::views::motion::toast_ok("Copied");
        }
    });
    rt::on_arg("todo.send", |tid, _| {
        let Some(id) = open_agent_id() else { return };
        let todo = app::with(|a| a.store.items("todos")).into_iter().find(|t| t["id"].as_str() == Some(tid));
        let Some(todo) = todo else { return };
        let Some(s) = app::with(|a| a.manager.session(&id)).filter(|s| s.is_live()) else {
            return ui::alert(app::window(), "Not running", "Start the agent first: the todo is typed into its CLI.");
        };
        let notes = todo["notes"].as_str().unwrap_or("");
        let prompt = if notes.is_empty() { todo["title"].as_str().unwrap_or("").to_string() } else { format!("{}\n\n{}", todo["title"].as_str().unwrap_or(""), notes) };
        s.write(format!("\x1b[200~{prompt}\x1b[201~").as_bytes());
        let s2 = s.clone();
        rt::later(0.15, move || s2.write(b"\r"));
        update_todo(tid, |t| {
            t["status"] = json!("doing");
            t["sentAt"] = json!(agents::chrono_now());
            t["sentCount"] = json!(t["sentCount"].as_i64().unwrap_or(0) + 1);
        });
        toast("Sent to the CLI");
    });

    ui::on_tab_changed(w("aw.tabs"), |i| {
        schedule_save();
        if i == 4 {
            render_info();
        }
        if i == 0 {
            if let Some(t) = ws(|w| w.term.clone()) {
                t.focus();
            }
        }
    });
    crate::views::code::set_open_handler(open_at);
    crate::views::code::set_insert_handler(insert_at_cursor);
    crate::views::code::set_send_handler(send_to_agent);
}

/// Opens `rel` of `folder` at a 1-based line (the Code menu: search hits, problems, go to definition).
/// A file printed in a terminal (Ctrl+click on "src/main.rs:42"): in the window of the agent whose folder holds
/// it, at the line; elsewhere with the desktop's application.
pub fn open_path(path: &str, line: usize) {
    let p = Path::new(path);
    let owner = app::with(|a| {
        a.agents
            .iter()
            .map(|g| g.folder())
            .filter(|f| !f.is_empty() && p.starts_with(f.trim_end_matches('/')))
            .max_by_key(|f| f.len())
    });
    match owner {
        Some(folder) => {
            let rel = p.strip_prefix(folder.trim_end_matches('/')).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
            open_at(&folder, &rel, line.max(1));
        }
        None => {
            if let Err(e) = crate::desktop::open_external(path) {
                ui::alert(app::window(), "Open", &e);
            }
        }
    }
}

fn open_at(folder: &str, rel: &str, line: usize) {
    let folder = folder.trim_end_matches('/').to_string();
    let same = ws(|w| w.open.is_some() && w.root.trim_end_matches('/') == folder);
    let target = if same {
        rel.to_string()
    } else if let Some(id) = app::with(|a| a.agents.iter().find(|g| g.folder().trim_end_matches('/') == folder).map(|g| g.id())) {
        crate::show_view("agents");
        open(&id, 0);
        rel.to_string()
    } else if ws(|w| w.open.is_some()) {
        Path::new(&folder).join(rel).to_string_lossy().into_owned() // a library file: by its full path
    } else {
        return toast("Open an agent first: the file opens in its window");
    };
    crate::show_view("agents");
    unsafe { Rtab_view_set_active(w("aw.tabs"), 0) };
    open_file(&target);
    if let Some(i) = active_editor() {
        let ed = ws(|w| w.editors[i].editor);
        let l = line.saturating_sub(1) as i32;
        unsafe {
            Rtext_editor_set_cursor(ed, l, 0);
            Rtext_editor_scroll_to_line(ed, l);
            Rwidget_focus(ed);
        }
    }
}

fn insert_at_cursor(text: &str) {
    let Some(i) = active_editor() else { return toast("Open a file in the agent window first") };
    let ed = ws(|w| w.editors[i].editor);
    unsafe {
        Rtext_editor_insert_text(ed, cstr(text).as_ptr());
        Rwidget_focus(ed);
    }
    toast("Inserted into the editor");
}

/// The editor shown in the open agent's window.
pub fn active_editor_rid() -> Option<Rid> {
    active_editor().map(|i| ws(|w| w.editors[i].editor))
}

/// The kind of the open agent ("claude", "codex", "agy"…), for how a file is mentioned in its CLI.
pub fn open_agent_kind() -> Option<String> {
    let id = open_agent_id()?;
    app::with(|a| a.agent(&id)).map(|a| a.kind())
}

/// Types text into the open agent's CLI (as a paste: nothing is submitted) and shows the CLI if it was folded.
pub fn type_into_cli(text: &str) -> bool {
    let Some(id) = open_agent_id() else {
        toast("Open an agent first");
        return false;
    };
    // the CLI tab: the text goes to the agent, not to a shell
    if ws(|w| w.active_tab.get(&id).copied().unwrap_or(0)) != 0 {
        select_term_tab(&id, 0);
    }
    let Some(s) = app::with(|a| a.manager.session(&id)).filter(|s| s.is_live()) else {
        ui::alert(app::window(), "Not running", "Start the agent first: the text is typed into its CLI.");
        return false;
    };
    s.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    if ws(|w| w.cli_folded) {
        set_cli_folded(false);
    }
    if let Some(t) = ws(|w| w.term.clone()) {
        t.focus();
    }
    true
}

fn send_to_agent(text: &str) {
    let Some(id) = open_agent_id() else { return toast("Open an agent first") };
    let Some(s) = app::with(|a| a.manager.session(&id)).filter(|s| s.is_live()) else {
        return ui::alert(app::window(), "Not running", "Start the agent first: the snippet is typed into its CLI.");
    };
    s.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    toast("Sent to the CLI (press Enter there to submit)");
}

#[allow(non_snake_case)]
fn Raction_fire_str(name: &str) {
    unsafe { Raction_fire(cstr(name).as_ptr(), R_INVALID_ID) };
}

/// Ctrl+P: "Go to file…" of the open agent (its Workspace tab, the box focused with its text selected).
pub fn focus_find() {
    if open_agent_id().is_none() {
        crate::views::toast("Open an agent first: Go to file searches its folder");
        return;
    }
    unsafe {
        Rtab_view_set_active(w("aw.tabs"), 0);
        Rwidget_focus(w("files.find"));
        Rtext_input_select_all(w("files.find"));
    }
}

/// The terminal view of the open agent, for shortcuts.
pub fn terminal() -> Option<Rc<TermView>> {
    ws(|w| w.term.clone())
}

pub fn open_agent() -> Option<String> {
    open_agent_id()
}

/// Reads the usage logs (in the background) and shows the usage panel and the cards' usage bars.
fn refresh_usage() {
    crate::views::settings::local::usage::refresh(|view| {
        let panel = w("agents.usage");
        if panel != R_INVALID_ID {
            ui::clear(panel);
            ui::add_xml(panel, &crate::views::settings::local::usage::panel_xml(&view));
        }
        let strip = w("dash.usage");
        if strip != R_INVALID_ID {
            ui::clear(strip);
            let xml = crate::views::settings::local::usage::strip_xml(&view);
            if !xml.is_empty() {
                ui::add_xml(strip, &xml);
            }
        }
        if !lively::editing() {
            render_list();
        }
    });
}

/// The right-click menu of an agent (on the network): the same actions as its card.
pub fn card_menu(id: &str, x: f32, y: f32) {
    let live = app::with(|a| a.manager.is_live(id));
    let e = esc(id);
    let items: Vec<(&str, String)> = vec![
        (if live { "Stop" } else { "Start" }, format!("agent.toggle:{e}")),
        ("Workspace", format!("agent.open:{e}")),
        ("Todo", format!("agent.todo:{e}")),
        ("Details", format!("agent.info:{e}")),
        ("-", String::new()),
        ("Open in VS Code", format!("agent.vscode:{e}")),
        ("Open folder", format!("agent.folder:{e}")),
        ("New terminal tab", format!("agent.terminal:{e}")),
        ("Desktop terminal", format!("agent.desktop-terminal:{e}")),
        ("CLI in its own window", format!("agent.popout:{e}")),
        ("Git", format!("agent.git:{e}")),
        ("Publish with the agent…", format!("agent.publish:{e}")),
        ("-", String::new()),
        ("Parallel agent (git worktree)…", format!("agent.parallel:{e}")),
        ("Review changes…", format!("agent.review:{e}")),
        ("Merge back and remove (worktree agent)", format!("agent.finish:{e}")),
        ("-", String::new()),
        ("Account…", format!("agent.account:{e}")),
        ("Rename", format!("agent.rename:{e}")),
        ("Edit agent", format!("agent.edit:{e}")),
        ("Delete agent", format!("agent.delete:{e}")),
    ];
    let mut items = items;
    if sort::mode(SORT_LIST, &SORT_MODES) == sort::Mode::Manual {
        items.push(("-", String::new()));
        items.push(("Sort by name again (keeps the dragged order as Manual)", "agent.order-reset".into()));
    }
    ui::context_menu(app::window(), x, y, &items);
}

/// Agents marked "start with Neximus".
pub fn autostart() {
    let ids: Vec<String> = app::with(|a| a.agents.iter().filter(|x| x.auto_start()).map(|x| x.id()).collect());
    for id in ids {
        start(&id, None);
    }
}

#[cfg(test)]
mod todo_tests {
    #[test]
    fn due_dates() {
        assert!(super::valid_due("2026-12-31"));
        assert!(super::valid_due("2028-02-29"));
        assert!(!super::valid_due("2026-02-29"));
        assert!(!super::valid_due("2026-13-01"));
        assert!(!super::valid_due("31-12-2026"));
        assert!(!super::valid_due("2026-1-5"));
    }
}
