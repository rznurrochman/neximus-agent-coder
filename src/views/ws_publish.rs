//! "Publish with the agent" on the Workspace cards (the rocket): a few questions (server, target folder, deploy
//! method, trigger, what comes after the deploy), then the agent writes a Publish flow, typed into its CLI (Neximus
//! watches `neximus-flows.json` and opens the preview by itself) or in one background run of an agent CLI (the flow
//! is read from its answer). The preview shows the flow, every problem and a dry run; Save keeps it inactive and
//! linked to the agent. A dry run or a run of the linked flow that fails goes back to the same agent to fix
//! (at most 3 times in a row). The card shows the last publish of the linked flow and runs it.
//! The pure logic is in src/publish/agent.rs; the dry run in src/publish/engine.rs.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::publish::kit::agent::{self as pa, Answers};
use crate::views::publish::kit::{engine, flow as kflow, io, manager as mgr, nodes};
use crate::views::sql::sqlcore::nl;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The answers given last, per agent.
const ANSWERS_KEY: &str = "publishAgentAnswers";
/// How long Neximus waits for the agent to write its file.
const WAIT_LIMIT_MS: i64 = 30 * 60 * 1000;
/// How long a background run may take.
const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(300);

/// What the result of a request is for.
#[derive(Clone, Default)]
struct Purpose {
    /// the linked flow the result replaces (Edit with the agent, a fix of a saved flow)
    replace: Option<String>,
    /// a fix after a failed dry run: the preview tests the corrected flow by itself
    retest: bool,
}

/// What an agent is doing for its flow.
enum Work {
    /// typed into its CLI: waiting for neximus-flows.json written after `since`
    File { since: i64, timer: Rid, seen: i64, problem: String, purpose: Purpose },
    /// a background run of an agent CLI
    Background { stop: Arc<AtomicBool>, cli: String, purpose: Purpose },
}

struct Preview {
    agent: String,
    content: Rid,
    flow: Option<Value>,
    purpose: Purpose,
    live: Option<Arc<engine::Live>>,
    timer: Rid,
    /// node id -> its handle in the graph
    handles: HashMap<String, i32>,
    /// "Auto-fix with the agent", read when the dialog closes for Save or Fix
    auto: bool,
    /// what the dialog closes for
    then: Option<Then>,
}

enum Then {
    Save,
    Fix { attempt: u32, why: String, dry: bool },
}

struct Request {
    agent: String,
    text: String,
    source: String,
    purpose: Purpose,
}

#[derive(Default)]
struct St {
    work: HashMap<String, Work>,
    attempts: pa::Attempts,
    /// a line under the card's publish state (an error, the auto-fix limit...)
    notes: HashMap<String, (String, bool)>,
    /// the strips as drawn last (nothing is drawn again while it is the same)
    drawn: HashMap<String, String>,
    wizard: Option<Wizard>,
    /// the answers, read when OK was clicked (the dialog's widgets go with it)
    answered: Option<Answers>,
    preview: Option<Preview>,
    queue: Vec<Request>,
}

struct Wizard {
    content: Rid,
    servers: Vec<String>,
    clis: Vec<String>,
    only_background: bool,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn agent(id: &str) -> Option<crate::agents::Agent> {
    app::with(|a| a.agent(id))
}

fn now() -> i64 {
    kflow::now_ms()
}

fn window_size() -> (f32, f32) {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    if w <= 0 {
        (1200.0, 800.0)
    } else {
        (w as f32, h as f32)
    }
}

fn note(id: &str, text: &str, bad: bool) {
    st(|s| {
        if text.is_empty() {
            s.notes.remove(id);
        } else {
            s.notes.insert(id.to_string(), (text.to_string(), bad));
        }
    });
    refresh_strip(id);
}

// ---------- answers ----------

fn saved_answers(id: &str, folder: &str) -> Answers {
    let saved = app::with(|a| a.store.setting(ANSWERS_KEY)).and_then(|v| v.get(id).cloned()).and_then(|v| serde_json::from_value::<Answers>(v).ok());
    saved.unwrap_or_else(|| Answers { branch: pa::current_branch(folder), ..Default::default() })
}

fn save_answers(id: &str, a: &Answers) {
    app::with(|x| {
        let mut all = x.store.setting(ANSWERS_KEY).filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
        all[id] = serde_json::to_value(a).unwrap_or(Value::Null);
        x.store.set_setting(ANSWERS_KEY, &all);
    });
}

/// The agent can only run in the background (a shell, no agent CLI).
fn only_background(kind: &str) -> bool {
    kind == "terminal"
}

// ---------- the card ----------

/// The publish part of an agent's card: its linked flow (last state, Publish now), or what the agent is doing.
pub fn strip_xml(id: &str) -> String {
    let (inner, shown) = strip_inner(id, &mgr::flows());
    format!(r#"<VBox Name="dash.pub.{}" Spacing="6"{}>{inner}</VBox>"#, esc(id), if shown { "" } else { r#" Visibility="Collapsed""# })
}

fn strip_inner(id: &str, flows: &[Value]) -> (String, bool) {
    let e = esc(id);
    let mut rows: Vec<String> = Vec::new();
    let busy = st(|s| match s.work.get(id) {
        Some(Work::File { problem, .. }) => Some((format!("Waiting for the agent to write {}…", io::AGENT_FLOW_FILE), problem.clone(), false)),
        Some(Work::Background { cli, .. }) => Some((format!("{cli} writes the flow in the background…"), String::new(), true)),
        None => None,
    });
    if let Some((text, problem, bar)) = busy {
        rows.push(format!(
            r#"<HBox Spacing="6"><Label Class="run" Text="&#xf135;" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf04d;  {}" Tooltip="{}" OnClicked="pubagent.stop:{e}" Slot.VAlign="Center"/></HBox>"#,
            esc(&text),
            if bar { "Stop" } else { "Stop waiting" },
            if bar { "Stop the background run" } else { "Stop waiting for the file (the agent keeps its CLI)" }
        ));
        if bar {
            rows.push(r#"<ProgressBar Indeterminate="true" Height="3"/>"#.to_string());
        }
        if !problem.is_empty() {
            rows.push(format!(
                r#"<HBox Spacing="6"><Label Class="bad" Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf06e;  Show" Tooltip="Open the preview with every problem" OnClicked="pubagent.show:{e}" Slot.VAlign="Center"/></HBox>"#,
                esc(&problem)
            ));
        }
    }
    if let Some(f) = pa::linked_flow(flows, id) {
        let fid = f["id"].as_str().unwrap_or("");
        let running = mgr::live_of(fid).is_some();
        let (state, label) = pa::card_state(mgr::last_run(fid).as_ref(), running, now());
        let class = match state {
            "success" => "good",
            "failed" => "bad",
            "running" => "run",
            _ => "muted",
        };
        rows.push(format!(
            r#"<HBox Spacing="6"><Label Class="{class}" Text="&#xf135;" Tooltip="Publish flow of this agent" Slot.VAlign="Center"/><Label Class="dim" Text="{name}" Clip="true" Slot.Fill="1" Slot.VAlign="Center" Tooltip="{name} ({active})"/><Label Class="{class}" Text="{label}" Slot.VAlign="Center"/><Button Text="{icon}" Style="Flat" Metric.FontSize="14" Metric.PaddingX="8" Tooltip="{tip}" OnClicked="pubagent.run:{e}" Slot.VAlign="Center"/></HBox>"#,
            name = esc(f["name"].as_str().unwrap_or("")),
            active = if kflow::truthy(&f["active"]) { "active" } else { "inactive: its triggers wait until you switch it on in Publish" },
            label = esc(&label),
            icon = if running { "&#xf04d;" } else { "&#xf04b;" },
            tip = if running { "Stop the publish" } else { "Publish now: run this flow" },
        ));
    }
    if let Some((text, bad)) = st(|s| s.notes.get(id).cloned()) {
        rows.push(format!(r#"<Label Class="{}" Text="{}" Wrap="true"/>"#, if bad { "bad" } else { "muted" }, esc(&text)));
    }
    let shown = !rows.is_empty();
    (rows.join(""), shown)
}

/// Draws the publish part of a card again (when it changed).
pub fn refresh_strip(id: &str) {
    refresh_strip_with(id, &mgr::flows());
}

fn refresh_strip_with(id: &str, flows: &[Value]) {
    let host = find(app::window(), &format!("dash.pub.{id}"));
    if host == R_INVALID_ID {
        return;
    }
    let (inner, shown) = strip_inner(id, flows);
    let sig = format!("{shown}{inner}");
    if st(|s| s.drawn.get(id) == Some(&sig)) && unsafe { Rwidget_get_child_count(host) } > 0 {
        return;
    }
    st(|s| s.drawn.insert(id.to_string(), sig));
    ui::clear(host);
    if !inner.is_empty() {
        ui::add_xml(host, &format!("<VBox Spacing=\"6\">{inner}</VBox>"));
    }
    ui::visible(host, shown);
}

/// After a run started, moved on or ended: the cards of the agents with a flow (or at work).
fn refresh_all() {
    let flows = mgr::flows();
    let ids: Vec<String> = app::with(|a| a.agents.iter().map(|x| x.id()).collect());
    for id in ids {
        if pa::linked_flow(&flows, &id).is_some() || st(|s| s.work.contains_key(&id) || s.notes.contains_key(&id)) {
            refresh_strip_with(&id, &flows);
        }
    }
}

/// The rocket of a card: the questions, or (a flow is linked already) what to do with it.
pub fn rocket(id: &str) {
    if pa::linked_flow(&mgr::flows(), id).is_none() {
        return wizard(id, None);
    }
    let e = esc(id);
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    let items: Vec<(&str, String)> = vec![
        ("Publish now", format!("pubagent.run:{e}")),
        ("Edit with the agent…", format!("pubagent.edit:{e}")),
        ("Test (dry run)…", format!("pubagent.test:{e}")),
        ("Open in Publish", format!("pubagent.open:{e}")),
        ("-", String::new()),
        ("Write a new flow with the agent…", format!("pubagent.new:{e}")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

fn publish_now(id: &str) {
    let Some(f) = pa::linked_flow(&mgr::flows(), id) else { return wizard(id, None) };
    let fid = f["id"].as_str().unwrap_or("").to_string();
    if mgr::live_of(&fid).is_some() {
        mgr::cancel(&fid);
        crate::views::toast("Stopping the publish…");
        return;
    }
    match mgr::start(&fid, json!({"type": "manual"})) {
        Ok(_) => {
            crate::views::toast(&format!("Publishing {}", f["name"].as_str().unwrap_or("")));
            note(id, "", false);
        }
        Err(e) => crate::views::toast_error(&e),
    }
    refresh_strip(id);
}

// ---------- the questions ----------

fn items(list: &[(&str, &str)]) -> String {
    list.iter().map(|(_, l)| format!(r#"<Item Text="{}"/>"#, esc(l))).collect()
}

fn index_of(list: &[(&str, &str)], key: &str) -> usize {
    list.iter().position(|(k, _)| *k == key).unwrap_or(0)
}

fn wd(name: &str) -> Rid {
    let c = st(|s| s.wizard.as_ref().map(|w| w.content).unwrap_or(R_INVALID_ID));
    if c == R_INVALID_ID {
        R_INVALID_ID
    } else {
        find(c, name)
    }
}

fn combo(name: &str) -> usize {
    unsafe { Rcombo_box_get_selected(wd(name)) }.max(0) as usize
}

fn checked(name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(wd(name)) != 0 }
}

/// Shows what the picked options need (the CLI of a background run, the cron, the branch, the name to restart).
fn wizard_visibility() {
    let only = st(|s| s.wizard.as_ref().map(|w| w.only_background).unwrap_or(false));
    let background = only || combo("pubagent.mode") == 1;
    ui::visible(wd("pubagent.cli.box"), background);
    let trigger = pa::TRIGGERS.get(combo("pubagent.trigger")).map(|t| t.0).unwrap_or("manual");
    ui::visible(wd("pubagent.cron.box"), trigger == "schedule");
    ui::visible(wd("pubagent.branch.box"), trigger == "commit");
    let restart = pa::RESTARTS.get(combo("pubagent.restart")).map(|t| t.0).unwrap_or("none");
    ui::visible(wd("pubagent.restart.name"), restart != "none");
    update_cron_next();
}

fn update_cron_next() {
    let expr = ui::input_text(wd("pubagent.cron"));
    let text = match kflow::next_cron_runs(&expr, 1, now() / 1000) {
        Ok(list) => list.first().map(|t| format!("next: {}", kflow::local_stamp(t * 1000))).unwrap_or_else(|| "never fires".into()),
        Err(e) => e,
    };
    ui::set_text(wd("pubagent.cron.next"), &text);
}

/// The questions before the agent starts (all optional); `current`: the linked flow to change.
fn wizard(id: &str, current: Option<Value>) {
    let Some(a) = agent(id) else { return };
    if st(|s| s.work.contains_key(id)) {
        crate::views::toast(&format!("{} is already working on its flow: stop that first (on its card).", a.name()));
        return;
    }
    let folder = a.folder();
    let ans = saved_answers(id, &folder);
    let servers = mgr::ssh_servers();
    let clis = nl::available();
    let only = only_background(&a.kind());
    let (w, h) = window_size();
    let width = (w - 32.0).clamp(300.0, 600.0);
    let scroll_h = (h - 340.0).clamp(160.0, 620.0);
    let server_sel = servers.iter().position(|s| s["id"].as_str() == Some(ans.server.as_str())).map(|i| i + 1).unwrap_or(0);
    let server_items: String = std::iter::once(r#"<Item Text="None yet (a placeholder)"/>"#.to_string())
        .chain(servers.iter().map(|s| {
            let user = s["username"].as_str().unwrap_or("");
            let host = s["host"].as_str().unwrap_or("");
            format!(r#"<Item Text="{}"/>"#, esc(&format!("{}  ·  {}{host}", s["name"].as_str().unwrap_or(""), if user.is_empty() { String::new() } else { format!("{user}@") })))
        }))
        .collect();
    let cli_pick = pa::background_cli(&a.kind(), &clis, &ans.cli);
    let cli_sel = cli_pick.as_ref().and_then(|c| clis.iter().position(|x| x == c)).unwrap_or(0);
    let cli_items: String = if clis.is_empty() { r#"<Item Text="No agent CLI found (claude, codex, gemini)"/>"#.to_string() } else { clis.iter().map(|c| format!(r#"<Item Text="{}"/>"#, esc(c))).collect() };
    let presets: String = std::iter::once(r#"<Item Text="Presets…"/>"#.to_string()).chain(crate::views::publish::CRON_PRESETS.iter().map(|(_, l)| format!(r#"<Item Text="{}"/>"#, esc(l)))).collect();
    let title = if current.is_some() { format!("Edit the publish flow with {}", a.name()) } else { format!("Publish with {}", a.name()) };
    let intro = format!("{} writes a Publish flow for this project. Nothing is deployed: you see the flow, its problems and a dry run before it is saved (inactive). Every answer is optional.", a.name());
    let home = crate::store::home().to_string_lossy().into_owned();
    let short = if !home.is_empty() && folder.starts_with(&home) { format!("~{}", &folder[home.len()..]) } else { folder.clone() };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{width:.0}">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="16" Wrap="true"/>
    <Label Class="dim" Wrap="true" Text="{intro}"/>
    <Label Class="mono muted" Text="{short}" Tooltip="{folder_full}" Clip="true"/>
    <ScrollBox MaxHeight="{scroll_h:.0}"><VBox Spacing="6" Slot.Padding="0,0,12,0">
      <Label Class="muted" Text="HOW THE AGENT WORKS"/>
      <ComboBox Name="pubagent.mode" Selected="{mode_sel}" OnChanged="pubagent.wiz-change"{mode_dis}><Item Text="Type into its CLI (you watch it)"/><Item Text="In the background (one run)"/></ComboBox>
      <VBox Name="pubagent.cli.box" Spacing="4"><Label Class="dim" Text="Agent CLI of the background run"/><ComboBox Name="pubagent.cli" Selected="{cli_sel}"{cli_dis}>{cli_items}</ComboBox></VBox>
      <Label Class="muted" Text="WHERE" Slot.Padding="0,8,0,0"/>
      <Label Class="dim" Text="Server (saved in the SSH menu)"/>
      <ComboBox Name="pubagent.server" Selected="{server_sel}">{server_items}</ComboBox>
      <Label Class="dim" Text="Target folder on the server"/>
      <TextInput Name="pubagent.target" Text="{target}" Placeholder="/var/www/my-app" Tooltip="Empty: the agent proposes one"/>
      <Label Class="dim" Text="Deploy method"/>
      <ComboBox Name="pubagent.method" Selected="{method_sel}">{methods}</ComboBox>
      <Label Class="muted" Text="WHEN" Slot.Padding="0,8,0,0"/>
      <ComboBox Name="pubagent.trigger" Selected="{trigger_sel}" OnChanged="pubagent.wiz-change">{triggers}</ComboBox>
      <WrapBox Name="pubagent.cron.box" Spacing="6"><TextInput Name="pubagent.cron" Text="{cron}" Width="150" Tooltip="minute hour day month weekday"/><ComboBox Name="pubagent.cron.preset" Selected="0" OnChanged="pubagent.wiz-preset" Width="190">{presets}</ComboBox><Label Name="pubagent.cron.next" Class="muted" Text="" Slot.VAlign="Center"/></WrapBox>
      <VBox Name="pubagent.branch.box" Spacing="4"><Label Class="dim" Wrap="true" Text="Branch (the flow starts when a commit lands on it: a File change trigger on .git/refs/heads)"/><TextInput Name="pubagent.branch" Text="{branch}" Placeholder="main"/></VBox>
      <Label Class="muted" Text="AFTER THE DEPLOY" Slot.Padding="0,8,0,0"/>
      <Label Class="dim" Text="Restart"/>
      <WrapBox Spacing="6"><ComboBox Name="pubagent.restart" Selected="{restart_sel}" OnChanged="pubagent.wiz-change" Width="200">{restarts}</ComboBox><TextInput Name="pubagent.restart.name" Text="{restart_name}" Placeholder="its name" Width="200"/></WrapBox>
      <Label Class="dim" Text="Health check URL (expects 2xx)"/>
      <TextInput Name="pubagent.health" Text="{health}" Placeholder="https://example.com/health" Tooltip="Empty: no health check"/>
      <Checkbox Name="pubagent.notify" Text="Notify me when it ends" Tooltip="A desktop notification when the publish worked or failed" Checked="{notify}"/>
      <Checkbox Name="pubagent.rollback" Text="Roll back when it fails" Tooltip="Keeps the previous release and goes back to it when a step after the upload fails" Checked="{rollback}"/>
    </VBox></ScrollBox>
    <Label Name="pubagent.wiz.error" Class="bad" Wrap="true" Text="{error}"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Name="pubagent.go" Text="&#xf135;  Ask the agent" Style="Primary" OnClicked="pubagent.wiz-go"{go_dis}/></HBox>
  </VBox>
</Border>"#,
        title = esc(&title),
        intro = esc(&intro),
        short = esc(&short),
        folder_full = esc(&folder),
        mode_sel = if only || ans.background() { 1 } else { 0 },
        mode_dis = if only { r#" Enabled="false" Tooltip="A terminal agent has no agent CLI to type into""# } else { "" },
        cli_dis = if clis.is_empty() { r#" Enabled="false""# } else { "" },
        target = esc(&ans.target),
        method_sel = index_of(pa::METHODS, &ans.method),
        methods = items(pa::METHODS),
        trigger_sel = index_of(pa::TRIGGERS, &ans.trigger),
        triggers = items(pa::TRIGGERS),
        cron = esc(&ans.cron),
        branch = esc(&if ans.branch.is_empty() { pa::current_branch(&folder) } else { ans.branch.clone() }),
        restart_sel = index_of(pa::RESTARTS, &ans.restart),
        restarts = items(pa::RESTARTS),
        restart_name = esc(&ans.restart_name),
        health = esc(&ans.health_url),
        notify = ans.notify,
        rollback = ans.rollback,
        error = if only && clis.is_empty() { "This agent is a terminal and no agent CLI (claude, codex, gemini) is installed to write the flow in the background." } else { "" },
        go_dis = if only && clis.is_empty() { r#" Enabled="false""# } else { "" },
    );
    let content = widget_from_xml(&xml);
    let server_ids: Vec<String> = servers.iter().filter_map(|s| s["id"].as_str().map(String::from)).collect();
    st(|s| s.wizard = Some(Wizard { content, servers: server_ids, clis: clis.clone(), only_background: only }));
    ui::on_text_changed(find(content, "pubagent.cron"), |_| update_cron_next());
    wizard_visibility();
    let ok = crate::views::run_dialog_widget(content);
    let answers = st(|s| {
        s.wizard = None;
        s.answered.take()
    })
    .filter(|_| ok == 1);
    if let Some(ans) = answers {
        save_answers(id, &ans);
        begin(id, ans, current);
    }
}

fn read_wizard() -> Answers {
    let (servers, clis, only) = st(|s| s.wizard.as_ref().map(|w| (w.servers.clone(), w.clis.clone(), w.only_background)).unwrap_or_default());
    let server = combo("pubagent.server").checked_sub(1).and_then(|i| servers.get(i).cloned()).unwrap_or_default();
    Answers {
        mode: if only || combo("pubagent.mode") == 1 { "background".into() } else { "cli".into() },
        cli: clis.get(combo("pubagent.cli")).cloned().unwrap_or_default(),
        server,
        target: ui::input_text(wd("pubagent.target")).trim().to_string(),
        method: pa::METHODS.get(combo("pubagent.method")).map(|m| m.0).unwrap_or("auto").into(),
        trigger: pa::TRIGGERS.get(combo("pubagent.trigger")).map(|m| m.0).unwrap_or("manual").into(),
        cron: ui::input_text(wd("pubagent.cron")).trim().to_string(),
        branch: ui::input_text(wd("pubagent.branch")).trim().to_string(),
        restart: pa::RESTARTS.get(combo("pubagent.restart")).map(|m| m.0).unwrap_or("none").into(),
        restart_name: ui::input_text(wd("pubagent.restart.name")).trim().to_string(),
        health_url: ui::input_text(wd("pubagent.health")).trim().to_string(),
        notify: checked("pubagent.notify"),
        rollback: checked("pubagent.rollback"),
    }
}

/// OK of the questions: checked first (a cron that does not parse, a background run without a CLI).
fn wizard_go() {
    let a = read_wizard();
    let err = if a.trigger == "schedule" && kflow::parse_cron(if a.cron.is_empty() { "0 2 * * *" } else { &a.cron }).is_err() {
        "The cron expression is not valid: minute hour day month weekday, e.g. 0 2 * * *.".to_string()
    } else if a.background() && a.cli.is_empty() {
        "No agent CLI (claude, codex, gemini) is installed for a background run.".to_string()
    } else if !a.health_url.is_empty() && !(a.health_url.starts_with("http://") || a.health_url.starts_with("https://")) {
        "The health check URL starts with http:// or https://.".to_string()
    } else {
        String::new()
    };
    ui::set_text(wd("pubagent.wiz.error"), &err);
    if err.is_empty() {
        st(|s| s.answered = Some(a));
        crate::views::close_dialog(1);
    }
}

// ---------- asking the agent ----------

fn export_json(flow: &Value) -> String {
    serde_json::to_string_pretty(&io::export_flows(std::slice::from_ref(flow), &mgr::servers())).unwrap_or_default()
}

/// Starts the agent on its flow with the answers.
fn begin(id: &str, ans: Answers, current: Option<Value>) {
    let Some(a) = agent(id) else { return };
    st(|s| s.attempts.reset(id));
    note(id, "", false);
    let folder = a.folder();
    let servers = mgr::servers();
    let current_json = current.as_ref().map(export_json);
    let purpose = Purpose { replace: current.as_ref().and_then(|c| c["id"].as_str().map(String::from)), retest: false };
    if ans.background() || only_background(&a.kind()) {
        let guide = io::agent_guide(&servers, &folder);
        let prompt = pa::create_prompt(&a.name(), &folder, &ans, &servers, current_json.as_deref(), &guide);
        background(id, &ans.cli, prompt, purpose);
    } else {
        let prompt = pa::create_prompt(&a.name(), &folder, &ans, &servers, current_json.as_deref(), "");
        in_cli(id, prompt, current_json, purpose);
    }
}

/// Mode A: the guide into the agent's folder, the agent started if needed, the request typed into its CLI, then
/// neximus-flows.json watched (once a second, only while waiting).
fn in_cli(id: &str, prompt: String, write_first: Option<String>, purpose: Purpose) {
    let Some(a) = agent(id) else { return };
    // one request at a time per agent
    stop_work(id);
    let folder = a.folder();
    if let Err(e) = io::write_guide(&folder, &io::agent_guide(&mgr::servers(), &folder)) {
        return ui::alert(app::window(), "Publish with the agent", &e);
    }
    let file = std::path::Path::new(&folder).join(io::AGENT_FLOW_FILE);
    if let Some(text) = write_first {
        if let Err(e) = crate::os::fs::write(&file, text) {
            return ui::alert(app::window(), "Publish with the agent", &format!("Cannot write {}: {e}", file.display()));
        }
    }
    let since = mtime(&file).max(now());
    if !app::with(|x| x.manager.is_live(id)) {
        let kind = a.kind();
        let as_kind = (kind == "none").then(|| crate::agents::START_TYPES.iter().copied().find(|k| *k != "terminal" && crate::agents::agent_type(k).is_some_and(|t| crate::agents::which(t.command).is_some()))).flatten();
        if kind == "none" && as_kind.is_none() {
            return ui::alert(app::window(), "Publish with the agent", "No agent CLI is installed to start this agent with.");
        }
        super::start(id, as_kind);
        super::render_list();
        if !app::with(|x| x.manager.is_live(id)) {
            return;
        }
    }
    let idc = id.to_string();
    let timer = rt::every(1.0, move || poll_file(&idc));
    st(|s| s.work.insert(id.to_string(), Work::File { since, timer, seen: 0, problem: String::new(), purpose }));
    type_when_ready(id, prompt, since);
    refresh_strip(id);
    crate::views::toast(&format!("Asked {} in its CLI; the preview opens once {} is written", a.name(), io::AGENT_FLOW_FILE));
}

fn mtime(path: &std::path::Path) -> i64 {
    crate::os::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Types `text` into the agent's CLI once it is quiet (a CLI that just started draws its screen first), then Enter.
/// Nothing is typed when the request (the one that started at `since`) was cancelled or replaced meanwhile.
fn type_when_ready(id: &str, text: String, since: i64) {
    let id = id.to_string();
    let asked = now();
    rt::every(0.5, move || {
        if !st(|s| matches!(s.work.get(&id), Some(Work::File { since: now_since, .. }) if *now_since == since)) {
            return false;
        }
        let Some(s) = app::with(|a| a.manager.session(&id)) else { return false };
        if !s.is_live() {
            crate::views::toast_error("The agent stopped before the request could be typed.");
            stop_work(&id);
            return false;
        }
        let waited = now() - asked;
        let settled = now() - s.started_at > 3000 && s.activity() != Some(crate::term::Activity::Working);
        if !settled && waited < 25_000 {
            return true;
        }
        s.write(format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).as_bytes());
        let s2 = s.clone();
        rt::later(0.3, move || s2.write(b"\r"));
        false
    });
}

/// Once a second while waiting: the file written after the request, parsed without errors, opens the preview.
fn poll_file(id: &str) -> bool {
    let Some((since, seen)) = st(|s| match s.work.get(id) {
        Some(Work::File { since, seen, .. }) => Some((*since, *seen)),
        _ => None,
    }) else {
        return false;
    };
    if now() - since > WAIT_LIMIT_MS {
        stop_work(id);
        note(id, &format!("Stopped waiting for {} after 30 minutes.", io::AGENT_FLOW_FILE), true);
        return false;
    }
    let Some(folder) = agent(id).map(|a| a.folder()) else {
        stop_work(id);
        return false;
    };
    let file = std::path::Path::new(&folder).join(io::AGENT_FLOW_FILE);
    let m = mtime(&file);
    if !pa::fresh(m, since) {
        return true;
    }
    // written: wait until it is the same for a second (the agent may still be writing)
    if m != seen {
        st(|s| {
            if let Some(Work::File { seen, .. }) = s.work.get_mut(id) {
                *seen = m;
            }
        });
        return true;
    }
    let text = crate::os::fs::read_to_string(&file).unwrap_or_default();
    match io::parse_import(&text, &mgr::servers()) {
        Ok(_) => {
            let purpose = take_work(id).map(|w| w.1).unwrap_or_default();
            refresh_strip(id);
            let req = Request { agent: id.to_string(), text, source: format!("its file {}", io::AGENT_FLOW_FILE), purpose };
            rt::later(0.0, move || open_preview(req));
            false
        }
        Err(e) => {
            // the first problem itself (the list starts with "The file has 3 problems:")
            let first = e.lines().map(|l| l.trim_start_matches("- ")).find(|l| !l.ends_with(':')).or_else(|| e.lines().next()).unwrap_or("");
            let first = first.split("; use one of").next().unwrap_or(first);
            let first: String = if first.chars().count() > 120 { format!("{}…", first.chars().take(120).collect::<String>()) } else { first.to_string() };
            let text = format!("{} has problems: {first}", io::AGENT_FLOW_FILE);
            let changed = st(|s| match s.work.get_mut(id) {
                Some(Work::File { problem, .. }) if *problem != text => {
                    *problem = text;
                    true
                }
                _ => false,
            });
            if changed {
                refresh_strip(id);
            }
            true
        }
    }
}

/// Mode B: one run of an agent CLI in the project folder; its answer holds the flow.
fn background(id: &str, cli: &str, prompt: String, purpose: Purpose) {
    let Some(a) = agent(id) else { return };
    stop_work(id);
    let Some((program, args)) = nl::command(cli, &prompt) else {
        return crate::views::toast_error("No agent CLI (claude, codex, gemini) is installed for a background run.");
    };
    let stop = Arc::new(AtomicBool::new(false));
    st(|s| s.work.insert(id.to_string(), Work::Background { stop: stop.clone(), cli: cli.to_string(), purpose }));
    refresh_strip(id);
    let folder = a.folder();
    let idc = id.to_string();
    let source = format!("{cli}, in the background");
    std::thread::spawn(move || {
        let r = nl::run_in(&program, &args, Some(std::path::Path::new(&folder)), BACKGROUND_TIMEOUT, stop.clone());
        rt::post(move || background_done(&idc, &stop, r, source));
    });
    crate::views::toast(&format!("{cli} writes the flow for {} in the background", a.name()));
}

fn background_done(id: &str, run: &Arc<AtomicBool>, r: Result<String, String>, source: String) {
    // stopped, or another request of the agent took its place
    let current = st(|s| matches!(s.work.get(id), Some(Work::Background { stop, .. }) if Arc::ptr_eq(stop, run)));
    if !current || run.load(Ordering::SeqCst) {
        return;
    }
    let Some((_, purpose)) = take_work(id) else { return };
    refresh_strip(id);
    match r.and_then(|answer| pa::extract_flow_json(&answer)) {
        Ok(text) => open_preview(Request { agent: id.to_string(), text, source, purpose }),
        Err(e) => {
            let short: String = e.chars().take(300).collect();
            note(id, &format!("The background run gave no flow: {short}"), true);
            crate::views::toast_error("The agent's background run gave no flow (see its card)");
        }
    }
}

fn take_work(id: &str) -> Option<(Work, Purpose)> {
    let w = st(|s| s.work.remove(id))?;
    let purpose = match &w {
        Work::File { timer, purpose, .. } => {
            rt::cancel(*timer);
            purpose.clone()
        }
        Work::Background { purpose, .. } => purpose.clone(),
    };
    Some((w, purpose))
}

fn stop_work(id: &str) {
    if let Some((w, _)) = take_work(id) {
        if let Work::Background { stop, .. } = w {
            stop.store(true, Ordering::SeqCst);
        }
    }
    refresh_strip(id);
}

/// Sends a failure back to the agent: typed into its CLI (the flow written to its file first) or one background
/// run (the flow in the prompt).
fn ask_fix(id: &str, flow: &Value, why: &str, dry: bool, attempt: u32, replace: Option<String>) {
    let Some(a) = agent(id) else { return };
    let ans = saved_answers(id, &a.folder());
    let json = export_json(flow);
    let name = flow["name"].as_str().unwrap_or("Publish").to_string();
    // the corrected flow is tested at once (a dry run changes nothing), so the fixes go on by themselves
    let purpose = Purpose { replace, retest: true };
    if ans.background() || only_background(&a.kind()) {
        let clis = nl::available();
        let Some(cli) = pa::background_cli(&a.kind(), &clis, &ans.cli) else {
            return note(id, "No agent CLI is installed to fix the flow in the background.", true);
        };
        let guide = io::agent_guide(&mgr::servers(), &a.folder());
        background(id, &cli, pa::fix_prompt(&name, &json, why, dry, attempt, true, &guide), purpose);
    } else {
        in_cli(id, pa::fix_prompt(&name, &json, why, dry, attempt, false, ""), Some(json), purpose);
    }
}

/// A run of a flow linked to an agent ended: the card shows it; a failed one goes back to the agent (auto-fix).
fn run_finished(run: &Value) {
    // the web version (`--serve`) has no window for the preview: its fixes are in src/server/api_publish.rs
    if kflow::truthy(&run["dryRun"]) || std::env::args().any(|a| a == "--serve") {
        return;
    }
    let fid = run["flowId"].as_str().unwrap_or("").to_string();
    let Some(flow) = mgr::get_flow(&fid) else { return };
    let Some(id) = flow["agentId"].as_str().map(String::from) else { return };
    refresh_strip(&id);
    match run["state"].as_str() {
        Some("success") => {
            st(|s| s.attempts.reset(&id));
            note(&id, "", false);
        }
        Some("failed") => {
            let name = flow["name"].as_str().unwrap_or("").to_string();
            if !pa::auto_fix_on(&flow) || st(|s| s.work.contains_key(&id)) {
                return;
            }
            match st(|s| s.attempts.next(&id)) {
                Some(n) => {
                    crate::views::toast(&format!("{name} failed: asking the agent to fix it ({n}/{})", pa::MAX_AUTO_FIX));
                    ask_fix(&id, &flow, &pa::failure_summary(run), false, n, Some(fid));
                }
                None => {
                    let text = format!("{name} failed again: auto-fix stopped after {} attempts in a row. Fix it in Publish or ask the agent again.", pa::MAX_AUTO_FIX);
                    note(&id, &text, true);
                    crate::views::toast_error(&text);
                }
            }
        }
        _ => {}
    }
}

// ---------- the preview ----------

fn pd(name: &str) -> Rid {
    let c = st(|s| s.preview.as_ref().map(|p| p.content).unwrap_or(R_INVALID_ID));
    if c == R_INVALID_ID {
        R_INVALID_ID
    } else {
        find(c, name)
    }
}

/// The flow of a file as a flow to show and test (ids, positions, the link to the agent); Err lists the problems.
fn parse(text: &str, agent_id: &str, replace: Option<&str>) -> Result<(Value, Vec<String>, usize), String> {
    let r = io::parse_import(text, &mgr::servers())?;
    let count = r.flows.len();
    let first = r.flows.into_iter().next().ok_or("The file has no flows.")?;
    let existing = replace.and_then(mgr::get_flow);
    // (with the flow it replaces: its id and creation time stay)
    let flow = kflow::normalize_flow(&pa::prepare_save(&first, agent_id, true, existing.as_ref()), existing.as_ref());
    Ok((flow, r.warnings, count))
}

/// Opens the preview of a flow the agent wrote (one at a time: others wait their turn).
fn open_preview(req: Request) {
    if st(|s| s.preview.is_some()) {
        st(|s| s.queue.push(req));
        return;
    }
    let Some(a) = agent(&req.agent) else { return };
    let parsed = parse(&req.text, &req.agent, req.purpose.replace.as_deref());
    let (w, h) = window_size();
    let width = (w - 32.0).clamp(300.0, 760.0);
    // a narrow dialog takes more lines for its text and its buttons
    let narrow = width < 560.0;
    let room = h - if narrow { 420.0 } else { 300.0 };
    let graph_h = (room * 0.4).clamp(130.0, 300.0);
    let list_h = (room - graph_h).clamp(110.0, 380.0);
    let name = parsed.as_ref().ok().and_then(|(f, _, _)| f["name"].as_str().map(String::from)).unwrap_or_else(|| "the agent's file".into());
    let replace_name = req.purpose.replace.as_deref().and_then(mgr::get_flow).and_then(|f| f["name"].as_str().map(String::from));
    let intro = format!(
        "From {} ({}). Saved only when you click Save: {}, inactive (switch it on in Publish).",
        a.name(),
        req.source,
        match &replace_name {
            Some(n) => format!("it replaces {n}"),
            None => format!("linked to {}", a.name()),
        }
    );
    let tries = st(|s| s.attempts.count(&req.agent));
    let intro = if tries > 0 { format!("{intro} Fixed by the agent: attempt {tries} of {}.", pa::MAX_AUTO_FIX) } else { intro };
    let auto_on = req.purpose.replace.as_deref().and_then(mgr::get_flow).map(|f| pa::auto_fix_on(&f)).unwrap_or(true);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{width:.0}">
  <VBox Spacing="8">
    <Label Text="{title}" TextSize="16" Wrap="true"/>
    <Label Class="dim" Wrap="true" Text="{intro}"/>
    <Border Name="pubagent.pv.gbox" Class="card" Height="{graph_h:.0}" Padding="2"><NodeGraph Name="pubagent.pv.graph" Grid="true" LinkShape="Bezier" Flow="Auto" ReadOnly="true" FrameAll="true"/></Border>
    <ScrollBox MaxHeight="{list_h:.0}"><VBox Spacing="6" Slot.Padding="0,0,12,0">
      <Label Name="pubagent.pv.ptitle" Class="muted" Wrap="true" Text="PROBLEMS"/>
      <VBox Name="pubagent.pv.problems" Spacing="3"/>
      <Label Class="muted" Text="DRY RUN" Slot.Padding="0,6,0,0"/>
      <VBox Name="pubagent.pv.dry" Spacing="4"><Label Class="muted" Wrap="true" Text="Test (dry run) checks every node without changing anything: folders, programs (command -v), the server and its target folder, rsync --dry-run, docker compose config, URLs. Commands that change things are skipped."/></VBox>
    </VBox></ScrollBox>
    <Checkbox Name="pubagent.pv.auto" Text="Auto-fix with the agent" Tooltip="A failed dry run, or a failed run of the saved flow, goes back to the agent to fix (at most {max} times in a row)" Checked="{auto_on}"/>
    <WrapBox Spacing="8">
      <Button Name="pubagent.pv.save" Text="&#xf0c7;  Save" Style="Primary" Tooltip="Save it inactive, linked to the agent" OnClicked="pubagent.pv-save"/>
      <Button Name="pubagent.pv.test" Text="&#xf0e7;  Test (dry run)" Tooltip="Runs the flow once without changing anything" OnClicked="pubagent.pv-test"/>
      <Button Name="pubagent.pv.fix" Text="&#xf086;  Agent: fix it" Tooltip="Send the problems or the failed dry run back to the agent" OnClicked="pubagent.pv-fix"/>
      <Button Text="Cancel" OnClicked="dialog.cancel"/>
    </WrapBox>
  </VBox>
</Border>"#,
        title = esc(&format!("Preview: {name}")),
        intro = esc(&intro),
        max = pa::MAX_AUTO_FIX,
    );
    let content = widget_from_xml(&xml);
    let flow = parsed.as_ref().ok().map(|(f, _, _)| f.clone());
    st(|s| s.preview = Some(Preview { agent: req.agent.clone(), content, flow: flow.clone(), purpose: req.purpose.clone(), live: None, timer: R_INVALID_ID, handles: HashMap::new(), auto: auto_on, then: None }));
    // the problems: the file's errors, or its warnings
    let list = pd("pubagent.pv.problems");
    match &parsed {
        Ok((_, warnings, count)) => {
            let mut all = warnings.clone();
            if *count > 1 {
                all.insert(0, format!("The file has {count} flows; only the first one is used."));
            }
            if all.is_empty() {
                ui::add_xml(list, r#"<Label Class="good" Text="&#xf00c;  No problems found in the file."/>"#);
            }
            for w in all {
                ui::add_xml(list, &format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&format!("• {w}"))));
            }
        }
        Err(e) => {
            for l in e.lines() {
                ui::add_xml(list, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(l.trim_start_matches("- "))));
            }
            ui::set_text(pd("pubagent.pv.ptitle"), "PROBLEMS: the flow cannot be saved until they are fixed");
            ui::visible(pd("pubagent.pv.gbox"), false);
            unsafe {
                Rwidget_set_enabled(pd("pubagent.pv.save"), 0);
                Rwidget_set_enabled(pd("pubagent.pv.test"), 0);
            }
        }
    }
    if let Some(f) = &flow {
        let handles = draw_graph(pd("pubagent.pv.graph"), f);
        st(|s| {
            if let Some(p) = s.preview.as_mut() {
                p.handles = handles;
            }
        });
    }
    if req.purpose.retest && flow.is_some() {
        rt::later(0.2, dry_run);
    }
    let result = crate::views::run_dialog_widget(content);
    // closed: the dry run stops, then what the buttons asked for
    let p = st(|s| s.preview.take());
    let Some(p) = p else { return };
    rt::cancel(p.timer);
    if let Some(l) = &p.live {
        l.cancel.store(true, Ordering::SeqCst);
    }
    match p.then {
        Some(Then::Save) if result == 1 => save(&p, p.auto),
        Some(Then::Fix { attempt, why, dry }) if result == 1 => {
            let flow = p.flow.clone().unwrap_or_else(|| json!({"name": name, "nodes": [], "edges": []}));
            if p.flow.is_none() {
                // the file did not parse: the agent gets its own text back with the problems
                if let Some(a) = agent(&p.agent) {
                    let folder = a.folder();
                    let ans = saved_answers(&p.agent, &folder);
                    let raw = req.text.clone();
                    if ans.background() || only_background(&a.kind()) {
                        let clis = nl::available();
                        if let Some(cli) = pa::background_cli(&a.kind(), &clis, &ans.cli) {
                            let guide = io::agent_guide(&mgr::servers(), &folder);
                            background(&p.agent, &cli, pa::fix_prompt(&name, &raw, &why, false, attempt, true, &guide), p.purpose.clone());
                        }
                    } else {
                        in_cli(&p.agent, pa::fix_prompt(&name, &raw, &why, false, attempt, false, ""), Some(raw), p.purpose.clone());
                    }
                }
            } else {
                ask_fix(&p.agent, &flow, &why, dry, attempt, p.purpose.replace.clone());
            }
        }
        _ => {}
    }
    // the next preview that waited
    if let Some(next) = st(|s| (!s.queue.is_empty()).then(|| s.queue.remove(0))) {
        rt::later(0.1, move || open_preview(next));
    }
}

/// The flow as a read-only node graph: the handle of each node.
fn draw_graph(g: Rid, f: &Value) -> HashMap<String, i32> {
    let mut handles = HashMap::new();
    if g == R_INVALID_ID {
        return handles;
    }
    unsafe { Rnode_graph_clear(g) };
    let mut outs: HashMap<(String, String), i32> = HashMap::new();
    let mut ins: HashMap<String, i32> = HashMap::new();
    for n in f["nodes"].as_array().cloned().unwrap_or_default() {
        let Some(t) = nodes::node_type(n["type"].as_str().unwrap_or("")) else { continue };
        let id = n["id"].as_str().unwrap_or("").to_string();
        let title = format!("{}  {}", t.icon, n["name"].as_str().unwrap_or(""));
        unsafe {
            let h = Rnode_graph_add_node(g, cstr(&title).as_ptr(), n["x"].as_f64().unwrap_or(0.0) as f32, n["y"].as_f64().unwrap_or(0.0) as f32);
            let hex = t.color.trim_start_matches('#');
            let p = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f32 / 255.0;
            Rnode_graph_set_node_color(g, h, p(0), p(2), p(4));
            let content = widget_from_xml(&format!(r#"<Label Class="dim" Text="{}"/>"#, esc(&t.label)));
            Rnode_graph_set_node_content(g, h, content);
            if !t.is_trigger() {
                let pin = Rnode_graph_add_input(g, h, cstr("in").as_ptr(), std::ptr::null());
                Rnode_graph_set_pin_multiple(g, pin, 1);
                ins.insert(id.clone(), pin);
            }
            for port in &t.outputs {
                let label = if t.outputs.len() > 1 { nodes::port_label(port) } else if t.is_trigger() { "start" } else { "✓" };
                let pin = Rnode_graph_add_output(g, h, cstr(label).as_ptr(), cstr(port).as_ptr());
                outs.insert((id.clone(), port.to_string()), pin);
            }
            Rnode_graph_set_node_shown(g, h);
            handles.insert(id, h);
        }
    }
    for e in f["edges"].as_array().cloned().unwrap_or_default() {
        let key = (e["from"].as_str().unwrap_or("").to_string(), e["port"].as_str().unwrap_or("").to_string());
        if let (Some(o), Some(i)) = (outs.get(&key), ins.get(e["to"].as_str().unwrap_or(""))) {
            let link = unsafe { Rnode_graph_connect(g, *o, *i) };
            if link != 0 {
                unsafe { Rnode_graph_set_link_shown(g, link) };
            }
        }
    }
    let gg = g;
    rt::later(0.05, move || {
        if unsafe { Rwidget_is_valid(gg) } != 0 {
            unsafe { Rnode_graph_frame_all(gg) };
        }
    });
    handles
}

/// Test (dry run) of the previewed flow: polled while it runs, then the result (and an automatic fix).
fn dry_run() {
    let Some(flow) = st(|s| s.preview.as_ref().and_then(|p| if p.live.as_ref().is_some_and(|l| !l.done.load(Ordering::SeqCst)) { None } else { p.flow.clone() })) else { return };
    let empty = vec![];
    let list = flow["nodes"].as_array().unwrap_or(&empty);
    let start = list
        .iter()
        .find(|n| n["type"] == "trigger.manual" && !kflow::truthy(&n["disabled"]))
        .or_else(|| list.iter().find(|n| nodes::node_type(n["type"].as_str().unwrap_or("")).is_some_and(|t| t.is_trigger())))
        .or_else(|| list.first())
        .cloned();
    let Some(start) = start else { return };
    let env = engine::RunEnv { servers: mgr::servers(), default_shell: app::with(|a| a.setting_str("defaultShell", crate::agents::DEFAULT_SHELL)), dry: true };
    let live = engine::spawn_run(&flow, &json!({"type": "dry-run"}), &start, env);
    let busy = crate::views::rowfx::busy(st(|s| s.preview.as_ref().map(|p| p.content).unwrap_or(R_INVALID_ID)), "pubagent.pv.test", "Testing…");
    let busy = std::cell::RefCell::new(Some(busy));
    let l2 = live.clone();
    let timer = rt::every(0.3, move || {
        let open = st(|s| s.preview.as_ref().is_some_and(|p| p.live.as_ref().is_some_and(|x| Arc::ptr_eq(x, &l2))));
        if !open {
            return false;
        }
        let run = l2.snapshot();
        show_dry(&run);
        if !l2.done.load(Ordering::SeqCst) {
            return true;
        }
        let ok = run["state"] == "success";
        if let Some(b) = busy.borrow_mut().take() {
            b.done(ok);
        }
        dry_done(&run);
        false
    });
    st(|s| {
        if let Some(p) = s.preview.as_mut() {
            p.live = Some(live);
            p.timer = timer;
        }
    });
}

fn show_dry(run: &Value) {
    let host = pd("pubagent.pv.dry");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    for (name, state, note) in pa::run_lines(run) {
        let (icon, class, word) = match state.as_str() {
            "success" => ("&#xf00c;", "good", "ok"),
            "failed" => ("&#xf00d;", "bad", "failed"),
            "skipped" => ("»", "muted", "skipped (dry run)"),
            "running" => ("…", "run", "checking"),
            "cancelled" => ("–", "muted", "cancelled"),
            _ => ("·", "muted", "waiting"),
        };
        let note: String = note.chars().take(400).collect();
        ui::add_xml(
            host,
            &format!(
                r#"<VBox Spacing="1"><HBox Spacing="6"><Label Class="{class}" Text="{icon}" Slot.VAlign="Center"/><Label Text="{}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Label Class="{class}" Text="{word}" Slot.VAlign="Center"/></HBox>{}</VBox>"#,
                esc(&name),
                if note.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Wrap="true" Text="{}" Slot.Padding="20,0,0,0"/>"#, esc(&note)) }
            ),
        );
    }
    draw_badges(run);
}

/// The states of the dry run on the graph's nodes (the graph is not drawn again).
fn draw_badges(run: &Value) {
    let g = pd("pubagent.pv.graph");
    let handles = st(|s| s.preview.as_ref().map(|p| p.handles.clone()).unwrap_or_default());
    if g == R_INVALID_ID {
        return;
    }
    for (id, h) in handles {
        let state = run["nodes"][&id]["state"].as_str().unwrap_or("");
        let badge = match state {
            "running" => "…",
            "success" => "✓",
            "failed" => "!",
            "skipped" => "»",
            "cancelled" => "–",
            _ => "",
        };
        unsafe {
            Rnode_graph_set_node_badge(g, h, cstr(badge).as_ptr());
            Rnode_graph_set_node_active(g, h, (state == "running") as i32);
        }
    }
}

/// The dry run ended: a failure goes back to the agent when auto-fix is on (at most 3 times in a row).
fn dry_done(run: &Value) {
    let Some(agent_id) = st(|s| s.preview.as_ref().map(|p| p.agent.clone())) else { return };
    if run["state"] == "success" {
        st(|s| s.attempts.reset(&agent_id));
        return;
    }
    if run["state"] != "failed" {
        return;
    }
    let auto = unsafe { Rcheckbox_is_checked(pd("pubagent.pv.auto")) != 0 };
    if !auto {
        return;
    }
    match st(|s| s.attempts.next(&agent_id)) {
        Some(n) => {
            let why = pa::failure_summary(run);
            crate::views::toast(&format!("The dry run failed: asking the agent to fix it ({n}/{})", pa::MAX_AUTO_FIX));
            close_preview(Then::Fix { attempt: n, why, dry: true });
        }
        None => {
            let text = format!("Auto-fix stopped after {} attempts in a row: fix the flow in Publish after saving, or ask the agent again.", pa::MAX_AUTO_FIX);
            ui::add_xml(pd("pubagent.pv.dry"), &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&text)));
            crate::views::toast_error(&text);
        }
    }
}

/// "Ask the agent to fix": the problems of the file, or the failed dry run.
fn preview_fix() {
    let Some((agent_id, live, has_flow)) = st(|s| s.preview.as_ref().map(|p| (p.agent.clone(), p.live.clone(), p.flow.is_some()))) else { return };
    let mut why = String::new();
    if let Some(l) = live.filter(|l| l.done.load(Ordering::SeqCst)) {
        let run = l.snapshot();
        if run["state"] == "failed" {
            why = pa::failure_summary(&run);
        }
    }
    let dry = !why.is_empty();
    if why.is_empty() {
        // the problems listed for the file
        let list = pd("pubagent.pv.problems");
        let n = unsafe { Rwidget_get_child_count(list) };
        let lines: Vec<String> = (0..n).map(|i| ui::text_of(unsafe { Rwidget_get_child(list, i) })).filter(|t| !t.is_empty() && !t.contains("No problems")).collect();
        if lines.is_empty() {
            crate::views::toast(if has_flow { "Nothing to fix yet: run Test (dry run) first" } else { "Nothing to fix" });
            return;
        }
        why = format!("Problems Neximus found in the file:\n{}", lines.join("\n"));
    }
    st(|s| s.attempts.reset(&agent_id));
    let attempt = st(|s| s.attempts.next(&agent_id)).unwrap_or(1);
    close_preview(Then::Fix { attempt, why, dry });
}

/// Closes the preview for Save or Fix (what it shows is read first: its widgets go with it).
fn close_preview(then: Then) {
    let auto = unsafe { Rcheckbox_is_checked(pd("pubagent.pv.auto")) != 0 };
    st(|s| {
        if let Some(p) = s.preview.as_mut() {
            p.then = Some(then);
            p.auto = auto;
        }
    });
    crate::views::close_dialog(1);
}

fn save(p: &Preview, auto: bool) {
    let Some(flow) = &p.flow else { return };
    let mut f = flow.clone();
    f["autoFix"] = json!(auto);
    f["active"] = json!(false);
    let replace = p.purpose.replace.as_deref().and_then(mgr::get_flow);
    let saved = match replace {
        Some(_) => mgr::update_flow(&f),
        None => {
            if let Some(o) = f.as_object_mut() {
                o.remove("id");
            }
            mgr::import_flows(std::slice::from_ref(&f)).into_iter().next()
        }
    };
    match saved {
        Some(s) => {
            crate::views::motion::toast_ok(&format!("Saved {} (inactive), linked to the agent", s["name"].as_str().unwrap_or("")));
            note(&p.agent, "", false);
        }
        None => crate::views::toast_error("The flow could not be saved."),
    }
    refresh_strip(&p.agent);
}

/// The linked flow in the preview, tested at once (the rocket's "Test (dry run)").
fn test_linked(id: &str) {
    let Some(f) = pa::linked_flow(&mgr::flows(), id) else { return };
    let text = export_json(&f);
    open_preview(Request { agent: id.to_string(), text, source: "its saved flow".into(), purpose: Purpose { replace: f["id"].as_str().map(String::from), retest: true } });
}

/// The file the agent wrote, shown even though it has problems (from the card).
fn show_file(id: &str) {
    let Some(a) = agent(id) else { return };
    let file = std::path::Path::new(&a.folder()).join(io::AGENT_FLOW_FILE);
    let Ok(text) = crate::os::fs::read_to_string(&file) else { return crate::views::toast_error("The file is gone.") };
    let purpose = take_work(id).map(|w| w.1).unwrap_or_default();
    refresh_strip(id);
    open_preview(Request { agent: id.to_string(), text, source: format!("its file {}", io::AGENT_FLOW_FILE), purpose });
}

pub fn init() {
    rt::on_arg("agent.publish", |id, _| rocket(id));
    rt::on_arg("pubagent.run", |id, _| publish_now(id));
    rt::on_arg("pubagent.new", |id, _| wizard(id, None));
    rt::on_arg("pubagent.edit", |id, _| {
        let f = pa::linked_flow(&mgr::flows(), id);
        wizard(id, f);
    });
    rt::on_arg("pubagent.test", |id, _| test_linked(id));
    rt::on_arg("pubagent.open", |id, _| {
        if let Some(f) = pa::linked_flow(&mgr::flows(), id) {
            crate::views::publish::reveal(f["id"].as_str().unwrap_or(""));
        }
    });
    rt::on_arg("pubagent.stop", |id, _| {
        stop_work(id);
        crate::views::toast("Stopped");
    });
    rt::on_arg("pubagent.show", |id, _| show_file(id));
    rt::on("pubagent.wiz-change", wizard_visibility);
    rt::on("pubagent.wiz-go", wizard_go);
    rt::on("pubagent.wiz-preset", || {
        let i = combo("pubagent.cron.preset");
        if let Some((expr, _)) = i.checked_sub(1).and_then(|i| crate::views::publish::CRON_PRESETS.get(i)) {
            ui::set_input_text(wd("pubagent.cron"), expr);
            update_cron_next();
        }
    });
    rt::on("pubagent.pv-test", dry_run);
    rt::on("pubagent.pv-fix", preview_fix);
    rt::on("pubagent.pv-save", || close_preview(Then::Save));
    mgr::listen(refresh_all);
    mgr::on_finished(run_finished);
}
