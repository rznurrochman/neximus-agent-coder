//! Search the history of every agent, and replay a recorded session (from the start or from a found line).
use crate::os::posix::libc;
use crate::app;
use crate::history::{self, Hit};
use crate::term::{Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::bulk;
use crate::views::sort::{self, Mode};
use raven::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

thread_local! {
    static HITS: RefCell<Vec<Hit>> = const { RefCell::new(Vec::new()) };
    static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) };
}

struct Player {
    view: Rc<TermView>,
    session: std::sync::Arc<Session>,
    events: Vec<(f64, String)>,
    next: usize,
    clock: f64,
    speed: f64,
    playing: bool,
    label: Rid,
}

fn agent_name(id: &str) -> String {
    app::with(|a| a.agent(id).map(|x| x.name())).unwrap_or_else(|| id.to_string())
}

/// "YYYY-MM-DD HH:MM" in local time (from the C library: one process per row, as `date +%z` was, froze a long list).
fn when(ms: i64) -> String {
    let t = ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// The search dialog: all agents, or one.
pub fn open_search(agent_id: Option<String>) {
    let title = match &agent_id { Some(id) => format!("History of {}", agent_name(id)), None => "Search agent history".into() };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="760" Height="560">
  <VBox Spacing="8">
    <Label Text="{}" TextSize="16"/>
    <TextInput Name="hist.q" Placeholder="Text the agents printed or you typed, then Enter"/>
    <Label Name="hist.count" Class="dim" Text=""/>
    <Overlay Slot.Fill="1">
      <ListView Name="hist.list"/>
      <VBox Name="hist.skel" Spacing="0" Visibility="Collapsed"/>
    </Overlay>
    <HBox Spacing="8"><Button Text="Recordings" Tooltip="Replay a whole recorded session" OnClicked="hist.recordings"/><Spacer Slot.Fill="1"/><Button Text="Close" Tooltip="Close (Esc)" OnClicked="dialog.cancel"/><Button Text="Replay from here" Style="Primary" Tooltip="Replay the session from the selected line (double-click or Enter on it; right-click for more)" OnClicked="hist.play"/></HBox>
  </VBox>
</Border>"#,
        esc(&title)
    );
    let content = widget_from_xml(&xml);
    let q = find(content, "hist.q");
    let list = find(content, "hist.list");
    let count = find(content, "hist.count");
    let skel = find(content, "hist.skel");
    let scope = agent_id.clone();
    ui::on_text_committed(q, move |text| {
        ui::set_text(count, "Searching…");
        // placeholders over the list while the recordings are searched
        crate::views::motion::skeleton(skel, 5);
        ui::visible(skel, true);
        let scope = scope.clone();
        std::thread::spawn(move || {
            let hits = history::search(&text, scope.as_deref(), 500);
            crate::rt::post(move || {
                if unsafe { Rwidget_is_valid(skel) } == 0 {
                    return;
                }
                ui::visible(skel, false);
                ui::clear(skel);
                unsafe { Rlist_view_clear_items(list) };
                for h in &hits {
                    let row = format!("{}  ·  {}  +{}  ·  {}", agent_name(&h.agent_id), when(h.started_ms), clock(h.at), h.line);
                    unsafe { Rlist_view_add_item(list, cstr(&row).as_ptr()) };
                }
                ui::set_text(count, &format!("{} line{} found{}", hits.len(), if hits.len() == 1 { "" } else { "s" }, if hits.len() >= 500 { " (first 500)" } else { "" }));
                HITS.with(|h| *h.borrow_mut() = hits);
            });
        });
    });
    let play = move || {
        let i = unsafe { Rlist_view_get_selected(list) };
        let hit = HITS.with(|h| h.borrow().get(i.max(0) as usize).map(|h| (h.path.clone(), h.at, h.agent_id.clone())));
        if let Some((path, at, agent)) = hit {
            crate::views::close_dialog(0);
            crate::rt::later(0.0, move || open_player(path, at, &agent));
        }
    };
    crate::views::on_list_activate(list, move |_| play());
    crate::rt::on("hist.play", play);
    crate::rt::on("hist.copy", move || {
        let i = unsafe { Rlist_view_get_selected(list) };
        if let Some(line) = HITS.with(|h| h.borrow().get(i.max(0) as usize).map(|h| h.line.clone())) {
            ui::clipboard_set(&line);
            crate::views::motion::toast_ok("Copied");
        }
    });
    // right click: the actions on the selected line
    crate::views::workspace::lively::on_event(list, move |e| {
        if e.type_ != R_EVENT_MOUSE_DOWN || e.button != R_MOUSE_RIGHT {
            return false;
        }
        let any = unsafe { Rlist_view_get_selected(list) } >= 0 && HITS.with(|h| !h.borrow().is_empty());
        let on = |a: &str| if any { a.to_string() } else { String::new() };
        let items = [("Replay from here", on("hist.play")), ("Copy the line", on("hist.copy"))];
        ui::context_menu(app::window(), e.x, e.y, &items);
        true
    });
    let scope2 = agent_id.clone();
    crate::rt::on("hist.recordings", move || {
        crate::views::close_dialog(0);
        let s = scope2.clone();
        crate::rt::later(0.0, move || open_recordings(s));
    });
    unsafe { Rwidget_focus(q) };
    crate::views::run_dialog_widget(content);
}

fn clock(secs: f64) -> String {
    let s = secs as i64;
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// The sort dropdown of the recordings (src/views/sort.rs): by agent name, or by date.
const SORT_KEY: &str = "history.recordings";
const SORT_MODES: [Mode; 4] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest];

/// The recordings dialog's list: its scope, the rows (in the order shown) and the agents' names.
#[derive(Default, Clone)]
struct Recs {
    agent: Option<String>,
    list: Vec<history::Recording>,
    names: std::collections::HashMap<String, String>,
    rows: Rid,
    bar: Rid,
}

thread_local! {
    static RECS: RefCell<Recs> = RefCell::new(Recs::default());
}

/// The bulk key of the recordings list (src/views/bulk.rs).
const BULK: &str = "history.recs";

fn rec_of(id: &str) -> Option<history::Recording> {
    RECS.with(|r| r.borrow().list.iter().find(|x| x.id() == id).cloned())
}

/// The recordings being written now (the newest one of each running agent): never deleted.
fn busy_ids() -> std::collections::HashSet<String> {
    let list = RECS.with(|r| r.borrow().list.clone());
    let live: std::collections::HashSet<String> = app::with(|a| list.iter().map(|r| r.agent_id.clone()).filter(|id| a.manager.is_live(id)).collect());
    history::live_ids(&list, |id| live.contains(id))
}

fn kb(size: u64) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MB", size as f64 / 1048576.0)
    } else {
        format!("{} KB", size.div_ceil(1024))
    }
}

/// Reads the recordings again (in the order the dropdown says) and draws them.
fn fill_recordings() {
    let agent = RECS.with(|r| r.borrow().agent.clone());
    // (newest first as read: a name's recordings stay newest first)
    let mut recs = history::recordings(agent.as_deref());
    let names: std::collections::HashMap<String, String> = recs.iter().map(|r| (r.agent_id.clone(), agent_name(&r.agent_id))).collect();
    {
        let keys = sort::Keys::new(|r: &history::Recording| names.get(&r.agent_id).cloned().unwrap_or_default()).created(|r: &history::Recording| Some(r.started_ms as f64));
        sort::apply(&mut recs, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    }
    RECS.with(|r| {
        let mut r = r.borrow_mut();
        r.list = recs;
        r.names = names;
    });
    draw_recordings();
}

/// Draws the rows and the bulk bar (outside any borrow of RECS: the bulk actions read it).
fn draw_recordings() {
    let v = RECS.with(|r| r.borrow().clone());
    if v.rows == R_INVALID_ID || unsafe { Rwidget_is_valid(v.rows) } == 0 {
        return;
    }
    let name = |r: &history::Recording| v.names.get(&r.agent_id).cloned().unwrap_or_default();
    let all: Vec<(String, String)> = v.list.iter().map(|r| (r.id(), format!("{} · {}", name(r), when(r.started_ms)))).collect();
    let ids: Vec<String> = all.iter().map(|a| a.0.clone()).collect();
    bulk::update(BULK, all, ids);
    bulk::draw_bar(BULK, v.bar);
    let busy = busy_ids();
    ui::clear(v.rows);
    if v.list.is_empty() {
        ui::add_xml(v.rows, r#"<Label Class="muted" Wrap="true" Text="No recordings yet: sessions of agents are recorded from now on."/>"#);
        return;
    }
    let mut xml = String::new();
    // (a phone: the play button is only its sign, the date and size get the room)
    let play = if crate::views::responsive::narrow() { "▶" } else { "Replay" };
    for r in &v.list {
        let id = r.id();
        let live = if busy.contains(&id) { r#"<Label Class="good" Text="● recording" Tooltip="Its agent runs: this session is being recorded now" Slot.VAlign="Center"/>"# } else { "" };
        xml.push_str(&format!(
            r#"<Border Name="rec.row:{n}" Class="{class}" Padding="8,4"><HBox Spacing="8">{check}<VBox Spacing="0" Slot.Fill="1" Slot.VAlign="Center"><Label Text="{agent}"/><Label Class="dim" Wrap="true" Text="{when} · {size}"/></VBox>{live}<Button Text="{play}" Tooltip="Replay this session (or double-click it)" OnClicked="rec.play:{n}" Slot.VAlign="Center"/></HBox></Border>"#,
            n = esc(&id),
            class = bulk::card_class(BULK, &id),
            check = bulk::check_xml(BULK, &id),
            agent = esc(&name(r)),
            when = esc(&when(r.started_ms)),
            size = esc(&kb(r.size)),
        ));
    }
    ui::add_xml(v.rows, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
    for r in &v.list {
        let id = r.id();
        let card = find(v.rows, &format!("rec.row:{id}"));
        let (i1, i2) = (id.clone(), id.clone());
        crate::remote::lively::card(
            card,
            crate::remote::lively::CardHooks::new().click(bulk::card_click(BULK, &id)).menu(move |x, y| rec_menu(&i1, x, y)).double(move |_| play_rec(&i2)),
        );
    }
}

fn play_rec(id: &str) {
    if let Some(r) = rec_of(id) {
        crate::views::close_dialog(0);
        crate::rt::later(0.0, move || open_player(r.path, 0.0, &r.agent_id));
    }
}

/// The right-click menu of a recording.
fn rec_menu(id: &str, x: f32, y: f32) {
    let e = esc(id);
    let del = if busy_ids().contains(id) { String::new() } else { format!("rec.delete:{e}") };
    let items = [("Replay", format!("rec.play:{e}")), ("Show in the file manager", format!("rec.reveal:{e}")), ("Copy the path", format!("rec.copy-path:{e}")), ("-", String::new()), ("Delete…", del)];
    ui::context_menu(app::window(), x, y, &items);
}

/// Bulk delete of recordings (the bar, the Delete key, a row's own Delete).
fn register_bulk() {
    let delete = bulk::Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The recorded sessions are deleted from disk: they cannot be replayed or searched any more.")
        .applies(|id, _| match rec_of(id) {
            None => Err("gone".into()),
            Some(_) if busy_ids().contains(id) => Err("its agent runs: this session is being recorded now".into()),
            Some(_) => Ok(()),
        })
        .detail(|id, _| rec_of(id).map(|r| kb(r.size)))
        // the ids being written now are taken here (the agents live on the app's thread)
        .run(|_| {
            let busy = busy_ids();
            Ok(Box::new(move |id: &str, _o: &bulk::Opts| history::delete_recording(id, &busy).map(|b| format!("{} freed", kb(b)))) as bulk::Worker)
        });
    bulk::register(BULK, bulk::List::new("recording", "recordings").action(delete).redraw(draw_recordings).done(|_| fill_recordings()));
}

/// The recordings of an agent (or all), to replay or delete them.
pub fn open_recordings(agent_id: Option<String>) {
    let width = 640f32.min(crate::views::responsive::width() - 24.0).max(280.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{width}" Height="520">
  <VBox Spacing="8">
    <WrapBox Spacing="8"><Label Text="Recorded sessions" TextSize="16" Slot.VAlign="Center"/>{sorter}</WrapBox>
    <VBox Name="rec.section" Spacing="6" Slot.Fill="1">
      <VBox Name="rec.bulk" Spacing="0"/>
      <ScrollBox Slot.Fill="1"><VBox Name="rec.rows" Spacing="4" Slot.Padding="0,0,10,0"/></ScrollBox>
    </VBox>
    <HBox Spacing="8"><Label Class="muted" Wrap="true" Text="Double-click to replay; right-click for more." Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Close" Tooltip="Close (Esc)" OnClicked="dialog.cancel"/></HBox>
  </VBox>
</Border>"#,
        sorter = sort::dropdown_with(SORT_KEY, &SORT_MODES, &[(Mode::NameAsc, "Agent A–Z"), (Mode::NameDesc, "Agent Z–A")])
    );
    let content = widget_from_xml(&xml);
    register_bulk();
    RECS.with(|r| *r.borrow_mut() = Recs { agent: agent_id, rows: find(content, "rec.rows"), bar: find(content, "rec.bulk"), ..Default::default() });
    fill_recordings();
    sort::on_change(SORT_KEY, fill_recordings);
    bulk::keys(BULK, find(content, "rec.section"));
    crate::rt::on_arg("rec.play", |id, _| play_rec(id));
    crate::rt::on_arg("rec.delete", |id, _| {
        let id = id.to_string();
        crate::rt::later(0.0, move || bulk::open(BULK, "delete", vec![id], None));
    });
    crate::rt::on_arg("rec.reveal", |id, _| {
        if let Some(r) = rec_of(id) {
            let _ = crate::desktop::reveal(&r.path.to_string_lossy());
        }
    });
    crate::rt::on_arg("rec.copy-path", |id, _| {
        if let Some(r) = rec_of(id) {
            ui::clipboard_set(&r.path.to_string_lossy());
            crate::views::motion::toast_ok("Copied");
        }
    });
    if std::env::var_os("NEXIMUS_HISTORY_SYNC").is_some() {
        eprintln!("history: recordings dialog open");
    }
    crate::views::run_dialog_widget(content);
    RECS.with(|r| {
        let mut r = r.borrow_mut();
        r.rows = R_INVALID_ID;
        r.bar = R_INVALID_ID;
    });
}

/// Replays a recording in a terminal; `from` seconds are shown at once.
pub fn open_player(path: PathBuf, from: f64, agent_id: &str) {
    let events = history::events(&path);
    let header: serde_json::Value = crate::os::fs::read_to_string(&path).ok().and_then(|t| t.lines().next().and_then(|l| serde_json::from_str(l).ok())).unwrap_or_default();
    let (cols, rows) = (header["width"].as_u64().unwrap_or(120) as u16, header["height"].as_u64().unwrap_or(32) as u16);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="12" Width="1000" Height="640">
  <VBox Spacing="8">
    <HBox Spacing="8">
      <Label Text="Replay · {}" TextSize="15" Slot.VAlign="Center"/>
      <Label Name="play.time" Class="mono" Text="" Slot.VAlign="Center"/>
      <Spacer Slot.Fill="1"/>
      <Button Name="play.toggle" Text="Pause" Tooltip="Pause / play (Space)" OnClicked="play.toggle"/>
      <Button Text="1×" Style="Flat" Tooltip="Normal speed (1)" OnClicked="play.speed:1"/>
      <Button Text="2×" Style="Flat" Tooltip="Twice as fast (2)" OnClicked="play.speed:2"/>
      <Button Text="8×" Style="Flat" Tooltip="Eight times as fast (8)" OnClicked="play.speed:8"/>
      <Button Text="End" Style="Flat" Tooltip="Jump to the end (End)" OnClicked="play.end"/>
      <Button Text="Close" Tooltip="Close (Esc)" OnClicked="dialog.cancel"/>
    </HBox>
    <Custom Name="play.term" Clip="true" Slot.Fill="1"/>
  </VBox>
</Border>"#,
        esc(&agent_name(agent_id))
    );
    let content = widget_from_xml(&xml);
    let view = TermView::new(find(content, "play.term"));
    let session = Session::viewer(cols, rows);
    view.attach(Some(session.clone()));
    // what came before `from`, at once
    let mut next = 0;
    let mut burst = String::new();
    while next < events.len() && events[next].0 <= from {
        burst.push_str(&events[next].1);
        next += 1;
    }
    session.play(burst.as_bytes());
    let label = find(content, "play.time");
    PLAYER.with(|p| *p.borrow_mut() = Some(Player { view, session, events, next, clock: from, speed: 1.0, playing: true, label }));
    crate::rt::on("play.toggle", move || {
        let playing = PLAYER.with(|p| p.borrow_mut().as_mut().map(|p| { p.playing = !p.playing; p.playing }));
        ui::set_text(find(content, "play.toggle"), if playing == Some(true) { "Pause" } else { "Play" });
    });
    crate::rt::on_arg("play.speed", |s, _| {
        let speed: f64 = s.parse().unwrap_or(1.0);
        PLAYER.with(|p| if let Some(p) = p.borrow_mut().as_mut() { p.speed = speed; p.playing = true; });
    });
    crate::rt::on("play.end", || {
        PLAYER.with(|p| if let Some(p) = p.borrow_mut().as_mut() {
            let rest: String = p.events[p.next..].iter().map(|e| e.1.as_str()).collect();
            p.session.play(rest.as_bytes());
            p.next = p.events.len();
            p.clock = p.events.last().map(|e| e.0).unwrap_or(0.0);
        });
    });
    crate::views::workspace::lively::on_event(content, |e| {
        if e.type_ != R_EVENT_KEY_DOWN || e.modifiers != 0 {
            return false;
        }
        let act = match e.key {
            R_KEY_SPACE => "play.toggle",
            R_KEY_1 => "play.speed:1",
            R_KEY_2 => "play.speed:2",
            R_KEY_8 => "play.speed:8",
            R_KEY_END => "play.end",
            _ => return false,
        };
        let a = act.to_string();
        crate::rt::later(0.0, move || unsafe { Raction_fire(cstr(&a).as_ptr(), R_INVALID_ID) });
        true
    });
    let timer = crate::rt::every(0.05, || {
        PLAYER.with(|p| {
            let mut guard = p.borrow_mut();
            let Some(p) = guard.as_mut() else { return false };
            if p.playing {
                p.clock += 0.05 * p.speed;
                let mut out = String::new();
                while p.next < p.events.len() && p.events[p.next].0 <= p.clock {
                    out.push_str(&p.events[p.next].1);
                    p.next += 1;
                }
                if !out.is_empty() {
                    p.session.play(out.as_bytes());
                }
            }
            let total = p.events.last().map(|e| e.0).unwrap_or(0.0);
            ui::set_text(p.label, &format!("{} / {}", clock(p.clock.min(total)), clock(total)));
            let _ = &p.view;
            true
        })
    });
    crate::views::run_dialog_widget(content);
    crate::rt::cancel(timer);
    PLAYER.with(|p| *p.borrow_mut() = None);
}
