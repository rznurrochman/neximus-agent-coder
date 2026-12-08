//! The time tracking of the DevToys menu: the recorder (every 30 s, what each agent is doing and which agent window
//! is open, as spans in the "timeLog" collection) and its screen (today / this week / a range, per project and per
//! agent, a chart per day, manual entries, CSV export).
use super::timefmt;
use super::timelog::{self, Sample, Span, Tracker};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::devtoys::{combo_text, on_combo, save_file_dialog, status, w};
use raven::*;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

#[derive(Default)]
struct Today {
    midnight: i64,
    loaded: bool,
    spans: Vec<Span>,
}

#[derive(Default)]
struct View {
    projects: Vec<String>,
    filling: bool,
    /// (label, work ms, open ms) of the chart
    chart: Vec<(String, i64, i64)>,
}

thread_local! {
    static TRACK: RefCell<Tracker> = RefCell::new(Tracker::default());
    static STARTED: Cell<bool> = const { Cell::new(false) };
    static TODAY: RefCell<Today> = RefCell::new(Today::default());
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

fn view<R>(f: impl FnOnce(&mut View) -> R) -> R {
    VIEW.with(|v| f(&mut v.borrow_mut()))
}

fn all_spans() -> Vec<Span> {
    app::with(|a| a.store.items(timelog::COLLECTION)).iter().filter_map(Span::from_json).collect()
}

fn new_id() -> String {
    format!("t{}", super::gen::uuid_v7().replace('-', ""))
}

// ---------- the recorder ----------

/// Starts the 30 s recorder (once). Spans that ended a moment ago (the app was restarted) continue.
#[allow(dead_code)] // main.rs calls it at startup
pub fn start_tracking() {
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let now = timefmt::now_ms();
    let recent: Vec<Span> = all_spans().into_iter().filter(|s| now - s.end <= timelog::INTERVAL_MS * 3).collect();
    TRACK.with(|t| t.borrow_mut().resume(&recent, now));
    tick();
    rt::every(timelog::INTERVAL_MS as f64 / 1000.0, || {
        tick();
        true
    });
}

fn tick() {
    let now = timefmt::now_ms();
    // the agents first, then their state (status_label reads the app itself)
    let agents: Vec<(String, String, String)> = app::with(|a| a.agents.iter().map(|x| (x.id(), x.name(), x.folder())).collect());
    let open = crate::views::workspace::open_agent();
    let samples: Vec<Sample> = agents
        .into_iter()
        .map(|(id, name, folder)| Sample { status: crate::views::workspace::status_label(&id).to_string(), open: open.as_deref() == Some(id.as_str()), agent_id: id, agent_name: name, project: folder })
        .filter(|s| s.open || timelog::kind_of_status(&s.status).is_some())
        .collect();
    let changed = TRACK.with(|t| t.borrow_mut().tick(&samples, now, &mut new_id));
    if changed.is_empty() {
        return;
    }
    app::with(|a| {
        for s in &changed {
            a.store.put(timelog::COLLECTION, &s.id, &s.to_json());
        }
    });
    TODAY.with(|t| {
        let mut t = t.borrow_mut();
        if t.loaded && t.midnight == timefmt::local_midnight(now) {
            for s in changed {
                match t.spans.iter_mut().find(|x| x.id == s.id) {
                    Some(x) => *x = s,
                    None => t.spans.push(s),
                }
            }
        }
    });
    if app::with(|a| a.view == "devtoys") && w("dt.timelog.totals") != R_INVALID_ID {
        refresh();
    }
}

/// Today's working minutes of an agent (the agent working, and manual entries). UI thread.
#[allow(dead_code)] // for the Workspace cards
pub fn today_minutes(agent_id: &str) -> u64 {
    let now = timefmt::now_ms();
    let midnight = timefmt::local_midnight(now);
    let stale = TODAY.with(|t| {
        let t = t.borrow();
        !t.loaded || t.midnight != midnight
    });
    if stale {
        let spans: Vec<Span> = all_spans().into_iter().filter(|s| s.end > midnight).collect();
        TODAY.with(|t| *t.borrow_mut() = Today { midnight, loaded: true, spans });
    }
    TODAY.with(|t| timelog::minutes_of(&t.borrow().spans, agent_id, midnight, now.max(midnight + 1)))
}

/// Today's spans are read again next time (an entry was added or deleted, also by the web version).
pub fn forget_today() {
    TODAY.with(|t| t.borrow_mut().loaded = false);
}

// ---------- the screen ----------

pub fn xml() -> String {
    r##"<ScrollBox Slot.Fill="1">
<VBox Spacing="12" Slot.Padding="0,0,8,12">
    <WrapBox Spacing="8">
        <ComboBox Name="dt.timelog.range" Items="Today|Yesterday|This week|Last 7 days|This month|Last 30 days|Date range" Selected="0"/>
        <HBox Name="dt.timelog.rangebox" Spacing="6" Visibility="Collapsed">
            <TextInput Name="dt.timelog.from" Placeholder="2024-05-01" Width="110"/>
            <Label Text="to" Class="dim" Slot.VAlign="Center"/>
            <TextInput Name="dt.timelog.to" Placeholder="2024-05-31" Width="110"/>
        </HBox>
        <ComboBox Name="dt.timelog.project" Width="230"/>
        <Button Text="&#xf021;" Style="Flat" Tooltip="Refresh" OnClicked="devtoys.time.refresh"/>
        <Button Text="&#xf067; Manual entry" OnClicked="devtoys.time.add"/>
        <Button Text="&#xf0c7; Export CSV…" Style="Flat" OnClicked="devtoys.time.csv"/>
    </WrapBox>
    <Label Name="dt.timelog.status" Class="dim" Text="" Wrap="true"/>
    <WrapBox Name="dt.timelog.totals" Spacing="10"/>
    <Border Class="card" Padding="12">
        <VBox Spacing="6">
            <WrapBox Spacing="12">
                <Label Text="Per day" TextSize="15" Slot.VAlign="Center"/>
                <Label Text="■ Working" Color="#2F6BFF" Slot.VAlign="Center"/>
                <Label Text="■ Window open" Color="#2F6BFF66" Slot.VAlign="Center"/>
            </WrapBox>
            <Custom Name="dt.timelog.chart"/>
        </VBox>
    </Border>
    <Label Text="Per project" TextSize="15"/>
    <VBox Name="dt.timelog.projects" Spacing="6"/>
    <Label Text="Per agent" TextSize="15"/>
    <VBox Name="dt.timelog.agents" Spacing="6"/>
    <WrapBox Spacing="10"><Label Text="Manual entries" TextSize="15" Slot.VAlign="Center"/><HBox Name="dt.timelog.msort" Slot.VAlign="Center"/></WrapBox>
    <VBox Name="dt.timelog.manual" Spacing="4"/>
</VBox>
</ScrollBox>"##
        .to_string()
}

/// The actions of the screen (bound once).
pub fn bind() {
    rt::on("devtoys.time.refresh", refresh);
    rt::on("devtoys.time.add", add_manual);
    rt::on("devtoys.time.csv", export_csv);
    rt::on_arg("devtoys.time.del", |id, _| {
        if !ui::confirm(app::window(), "Delete the entry?", "The manual time entry is removed.") {
            return;
        }
        app::with(|a| a.store.delete(timelog::COLLECTION, id));
        forget_today();
        refresh();
    });
}

unsafe extern "C" fn chart_measure(_w: Rid, width: *mut f32, height: *mut f32, _d: *mut c_void) {
    *width = 0.0;
    *height = 190.0;
}

fn rgba(hex: u32, a: f32) -> (f32, f32, f32, f32) {
    (((hex >> 16) & 0xff) as f32 / 255.0, ((hex >> 8) & 0xff) as f32 / 255.0, (hex & 0xff) as f32 / 255.0, a)
}

unsafe extern "C" fn chart_paint(_w: Rid, p: *mut RPainter, width: f32, height: f32, _d: *mut c_void) {
    let data = view(|v| v.chart.clone());
    let dark = ui::app_is_dark();
    // the accent of both themes; the text and lines of each theme (dim text, separator)
    let (ar, ag, ab, _) = rgba(0x2F6BFF, 1.0);
    let (tr, tg, tb, ta) = if dark { rgba(0xA3B2CC, 1.0) } else { rgba(0x3B4964, 1.0) };
    let (lr, lg, lb, la) = if dark { rgba(0x1C2F52, 1.0) } else { rgba(0xD8E1EF, 1.0) };
    let (left, bottom, top) = (44.0f32, 20.0f32, 8.0f32);
    let plot_w = (width - left - 4.0).max(10.0);
    let plot_h = (height - bottom - top).max(10.0);
    if data.is_empty() {
        let msg = cstr("No time recorded in this range.");
        Rdraw_text(p, R_INVALID_ID, 12.0, left, top + plot_h / 2.0 - 8.0, msg.as_ptr(), tr, tg, tb, ta);
        return;
    }
    let max_ms = data.iter().map(|(_, w, o)| (*w).max(*o)).max().unwrap_or(0).max(60_000);
    // the scale in whole hours (or 15 minutes under an hour)
    let step = if max_ms <= 3_600_000 { 900_000 } else { 3_600_000 * ((max_ms / 3_600_000 / 4) + 1) };
    let top_ms = ((max_ms + step - 1) / step) * step;
    let ticks = (top_ms / step).max(1);
    for i in 0..=ticks {
        let v = i * step;
        let y = top + plot_h - plot_h * (v as f32 / top_ms as f32);
        Rdraw_line(p, left, y, left + plot_w, y, 1.0, lr, lg, lb, la);
        let label = cstr(&if step < 3_600_000 { format!("{}m", v / 60_000) } else { format!("{}h", v / 3_600_000) });
        Rdraw_text(p, R_INVALID_ID, 11.0, 4.0, y - 7.0, label.as_ptr(), tr, tg, tb, ta);
    }
    let n = data.len() as f32;
    let slot = plot_w / n;
    let every = (34.0 / slot).ceil().max(1.0) as usize;
    for (i, (label, work, open)) in data.iter().enumerate() {
        let x = left + slot * i as f32;
        let bw = (slot * 0.7).clamp(2.0, 46.0);
        let bx = x + (slot - bw) / 2.0;
        let oh = plot_h * (*open as f32 / top_ms as f32);
        let wh = plot_h * (*work as f32 / top_ms as f32);
        if oh > 0.0 {
            Rdraw_rect(p, bx, top + plot_h - oh, bw, oh, 3.0f32.min(bw / 3.0), ar, ag, ab, 0.30);
        }
        if wh > 0.0 {
            let ww = bw * 0.6;
            Rdraw_rect(p, bx + (bw - ww) / 2.0, top + plot_h - wh, ww, wh, 3.0f32.min(ww / 3.0), ar, ag, ab, 1.0);
        }
        if i % every == 0 {
            let l = cstr(label);
            Rdraw_text(p, R_INVALID_ID, 10.0, x + slot / 2.0 - 3.2 * label.chars().count() as f32, top + plot_h + 4.0, l.as_ptr(), tr, tg, tb, ta);
        }
    }
}

/// The screen is shown: its callbacks.
// ---------- sorting of the manual entries (src/views/sort.rs) ----------

const SORT_KEY: &str = "devtoys.timelog";
const SORT_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Kind];

/// What a manual entry is called in its row (its agent and its note).
fn entry_name(s: &Span) -> String {
    if s.agent_name.is_empty() {
        s.note.clone()
    } else if s.note.is_empty() {
        s.agent_name.clone()
    } else {
        format!("{} — {}", s.agent_name, s.note)
    }
}

pub fn bind_screen() {
    sort::add_to_with(w("dt.timelog.msort"), SORT_KEY, &SORT_MODES, &[(Mode::Newest, "Newest date"), (Mode::Oldest, "Oldest date"), (Mode::Kind, "Project")], refresh);
    let chart = w("dt.timelog.chart");
    unsafe {
        Rcustom_set_measure_callback(chart, Some(chart_measure), std::ptr::null_mut());
        Rcustom_set_paint_callback(chart, Some(chart_paint), std::ptr::null_mut());
    }
    on_combo(w("dt.timelog.range"), |_| {
        ui::visible(w("dt.timelog.rangebox"), combo_text(w("dt.timelog.range")) == "Date range");
        refresh();
    });
    on_combo(w("dt.timelog.project"), |_| {
        if !view(|v| v.filling) {
            refresh();
        }
    });
    let today = timefmt::local_date(timefmt::now_ms());
    ui::set_input_text(w("dt.timelog.from"), &today);
    ui::set_input_text(w("dt.timelog.to"), &today);
    ui::on_text_committed(w("dt.timelog.from"), |_| refresh());
    ui::on_text_committed(w("dt.timelog.to"), |_| refresh());
}

/// The local days of the chosen range.
fn range_days() -> Result<Vec<(i64, i64)>, String> {
    let now = timefmt::now_ms();
    let day = 86_400_000;
    let (l, _) = timefmt::local(now);
    Ok(match combo_text(w("dt.timelog.range")).as_str() {
        "Yesterday" => timelog::days_between(timefmt::local_midnight(now) - day / 2, timefmt::local_midnight(now) - day / 2),
        "This week" => timelog::days_between(timelog::week_start(now), now),
        "Last 7 days" => timelog::days_between(now - 6 * day, now),
        "This month" => timelog::days_between(timefmt::local_to_ms(l.y, l.mo, 1, 12, 0, 0), now),
        "Last 30 days" => timelog::days_between(now - 29 * day, now),
        "Date range" => {
            let from = timefmt::parse_datetime(&ui::input_text(w("dt.timelog.from")))?;
            let to = timefmt::parse_datetime(&ui::input_text(w("dt.timelog.to")))?;
            if to < from {
                return Err("The range ends before it starts.".into());
            }
            if to - from > 400 * day {
                return Err("The range is at most 400 days.".into());
            }
            timelog::days_between(from, to)
        }
        _ => timelog::days_between(now, now),
    })
}

fn short(folder: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    if !home.is_empty() && folder.starts_with(&home) { format!("~{}", &folder[home.len()..]) } else if folder.is_empty() { "(no project)".into() } else { folder.to_string() }
}

fn fill_projects(spans: &[Span]) -> String {
    let combo = w("dt.timelog.project");
    let current = combo_text(combo);
    let mut projects: Vec<String> = app::with(|a| a.agents.iter().map(|x| x.folder()).collect());
    for s in spans {
        if !projects.contains(&s.project) {
            projects.push(s.project.clone());
        }
    }
    projects.retain(|p| !p.is_empty());
    projects.sort();
    projects.dedup();
    let changed = view(|v| v.projects != projects);
    let selected = if current.is_empty() || current == "All projects" { String::new() } else { projects.iter().find(|p| short(p) == current).cloned().unwrap_or_default() };
    if changed {
        view(|v| v.filling = true);
        unsafe {
            Rcombo_box_clear_items(combo);
            Rcombo_box_add_item(combo, cstr("All projects").as_ptr());
            let mut sel = 0;
            for (i, p) in projects.iter().enumerate() {
                Rcombo_box_add_item(combo, cstr(&short(p)).as_ptr());
                if *p == selected {
                    sel = i as i32 + 1;
                }
            }
            Rcombo_box_set_selected(combo, sel);
        }
        view(|v| {
            v.projects = projects;
            v.filling = false;
        });
    }
    selected
}

fn total_card(label: &str, ms: i64, tip: &str) -> String {
    format!(
        r#"<Border Class="card" Padding="12,8" Width="150" Tooltip="{}"><VBox Spacing="2"><Label Class="dim" Text="{}"/><Label Text="{}" TextSize="20"/></VBox></Border>"#,
        esc(tip),
        esc(label),
        esc(&timelog::hm(ms))
    )
}

/// Reads the spans again and fills the screen.
pub fn refresh() {
    let totals = w("dt.timelog.totals");
    if totals == R_INVALID_ID {
        return;
    }
    let spans = all_spans();
    let project = fill_projects(&spans);
    let days = match range_days() {
        Ok(d) => d,
        Err(e) => {
            status(w("dt.timelog.status"), &e, true);
            return;
        }
    };
    let r = timelog::report(&spans, &days, &project);
    let recording = STARTED.with(|s| s.get());
    let msg = if recording {
        let n = spans.iter().filter(|s| days.first().is_some_and(|d| s.end > d.0) && days.last().is_some_and(|d| s.start < d.1)).count();
        format!("Recorded every 30 s: what each agent is doing, and the agent window that is open (not counted after 5 minutes without a live agent). {n} span{} in this range.", if n == 1 { "" } else { "s" })
    } else {
        "The recorder is not running in this window (it starts with the app).".to_string()
    };
    status(w("dt.timelog.status"), &msg, false);
    // totals
    ui::clear(totals);
    let t = r.total;
    let mut x = String::from(r#"<WrapBox Spacing="10">"#);
    x.push_str(&total_card("Working", t.work(), "The agents working, and manual entries"));
    x.push_str(&total_card("Waiting for you", t.waiting, "An agent waited for your answer"));
    x.push_str(&total_card("Running, idle", t.running, "An agent ran without working"));
    x.push_str(&total_card("Window open", t.open, "An agent window was the one shown"));
    x.push_str(&total_card("Agents live", t.live(), "Working, waiting and idle together"));
    x.push_str("</WrapBox>");
    ui::add_xml(totals, &x);
    // the chart
    let chart: Vec<(String, i64, i64)> = r
        .days
        .iter()
        .map(|(ds, wk, op)| {
            let (l, _) = timefmt::local(*ds);
            let label = if days.len() <= 7 { format!("{} {}", &timefmt::weekday_name(l.wday)[..3], l.d) } else { format!("{:02}-{:02}", l.mo, l.d) };
            (label, *wk, *op)
        })
        .collect();
    let empty = chart.iter().all(|c| c.1 == 0 && c.2 == 0);
    view(|v| v.chart = if empty { Vec::new() } else { chart });
    unsafe { Rwidget_invalidate(w("dt.timelog.chart")) };
    // per project
    let list = w("dt.timelog.projects");
    ui::clear(list);
    let max = r.projects.iter().map(|(_, t)| t.work().max(t.open)).max().unwrap_or(1).max(1);
    let mut x = String::from(r#"<VBox Spacing="6">"#);
    if r.projects.is_empty() {
        x.push_str(r#"<Label Class="muted" Text="Nothing in this range."/>"#);
    }
    for (p, t) in &r.projects {
        x.push_str(&format!(
            r#"<Border Class="card" Padding="12,8"><VBox Spacing="4">
    <WrapBox Spacing="10"><Label Text="{}" Tooltip="{}" TextSize="14" Slot.VAlign="Center"/><Label Class="good" Text="working {}" Slot.VAlign="Center"/><Label Class="dim" Text="open {}" Slot.VAlign="Center"/><Label Class="muted" Text="waiting {} · idle {}" Slot.VAlign="Center"/></WrapBox>
    <ProgressBar Value="{:.3}" Tooltip="Working time, against the busiest project"/>
</VBox></Border>"#,
            esc(&short(p)),
            esc(p),
            timelog::hm(t.work()),
            timelog::hm(t.open),
            timelog::hm(t.waiting),
            timelog::hm(t.running),
            (t.work() as f64 / max as f64).clamp(0.0, 1.0)
        ));
    }
    x.push_str("</VBox>");
    ui::add_xml(list, &x);
    // per agent
    let list = w("dt.timelog.agents");
    ui::clear(list);
    let mut x = String::from(r#"<VBox Spacing="6">"#);
    if r.agents.is_empty() {
        x.push_str(r#"<Label Class="muted" Text="Nothing in this range."/>"#);
    }
    for (_, name, p, t) in &r.agents {
        let ratio = if t.open > 0 { format!(" · {}% of the open time working", (t.work() * 100 / t.open).min(999)) } else { String::new() };
        x.push_str(&format!(
            r#"<Border Class="card" Padding="12,8"><WrapBox Spacing="10"><Label Text="{}" TextSize="14" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Label Class="good" Text="working {}" Slot.VAlign="Center"/><Label Class="dim" Text="open {}{}" Slot.VAlign="Center"/><Label Class="muted" Text="waiting {} · idle {}" Slot.VAlign="Center"/></WrapBox></Border>"#,
            esc(if name.is_empty() { "(manual)" } else { name }),
            esc(&short(p)),
            timelog::hm(t.work()),
            timelog::hm(t.open),
            esc(&ratio),
            timelog::hm(t.waiting),
            timelog::hm(t.running)
        ));
    }
    x.push_str("</VBox>");
    ui::add_xml(list, &x);
    // manual entries
    let list = w("dt.timelog.manual");
    ui::clear(list);
    let (from, to) = (days.first().map(|d| d.0).unwrap_or(0), days.last().map(|d| d.1).unwrap_or(0));
    let mut manual: Vec<&Span> = spans.iter().filter(|s| s.manual && s.end > from && s.start < to && (project.is_empty() || s.project == project)).collect();
    manual.sort_by_key(|s| s.start);
    let keys = sort::Keys::new(|s: &&Span| entry_name(s)).created(|s: &&Span| Some(s.start as f64)).kind(|s: &&Span| short(&s.project));
    sort::apply(&mut manual, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    let mut x = String::from(r#"<VBox Spacing="4">"#);
    if manual.is_empty() {
        x.push_str(r#"<Label Class="muted" Text="None. &quot;Manual entry&quot; adds time spent without an agent (a meeting, a review)."/>"#);
    }
    for s in &manual {
        x.push_str(&format!(
            r#"<HBox Spacing="8"><Label Class="mono" Text="{} {}" Slot.VAlign="Center"/><Label Class="good" Text="{}" Slot.VAlign="Center"/><Label Text="{}" Clip="true" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete" OnClicked="devtoys.time.del:{}"/></HBox>"#,
            esc(&timefmt::local_date(s.start)),
            esc(&timefmt::local_str(s.start)[11..16]),
            timelog::hm(s.ms()),
            esc(&short(&s.project)),
            esc(&entry_name(s)),
            esc(&s.id)
        ));
    }
    x.push_str("</VBox>");
    ui::add_xml(list, &x);
}

fn add_manual() {
    let agents: Vec<(String, String, String)> = app::with(|a| a.agents.iter().map(|x| (x.id(), x.name(), x.folder())).collect());
    let now = timefmt::now_ms();
    let items: Vec<String> = std::iter::once("(no agent)".to_string()).chain(agents.iter().map(|(_, n, _)| n.replace('|', "/"))).collect();
    let start = timefmt::local_str(now - 3_600_000);
    let xml = manual_xml(&items, &start[..10], &start[11..16]);
    let (result, content) = crate::views::run_dialog(&xml);
    if result != 1 {
        return;
    }
    let idx = unsafe { Rcombo_box_get_selected(find(content, "tm.agent")) };
    let agent = if idx >= 1 { agents.get(idx as usize - 1).cloned() } else { None };
    let mut project = ui::input_text(find(content, "tm.project")).trim().to_string();
    if project.is_empty() {
        project = agent.as_ref().map(|a| a.2.clone()).unwrap_or_default();
    }
    if project.is_empty() {
        crate::views::toast_error("Choose an agent or type the project folder.");
        return;
    }
    let date = ui::input_text(find(content, "tm.date"));
    let start = ui::input_text(find(content, "tm.start"));
    let minutes: f64 = ui::input_text(find(content, "tm.minutes")).trim().parse().unwrap_or(0.0);
    if !(minutes > 0.0 && minutes <= 24.0 * 60.0) {
        crate::views::toast_error("The minutes go from 1 to 1440.");
        return;
    }
    let begin = match timefmt::parse_datetime(&format!("{} {}", date.trim(), start.trim())) {
        Ok(ms) => ms,
        Err(e) => {
            crate::views::toast_error(&e);
            return;
        }
    };
    let span = Span {
        id: new_id(),
        agent_id: agent.as_ref().map(|a| a.0.clone()).unwrap_or_default(),
        agent_name: agent.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
        project,
        kind: "manual".into(),
        start: begin,
        end: begin + (minutes * 60_000.0) as i64,
        manual: true,
        note: ui::input_text(find(content, "tm.note")).trim().to_string(),
    };
    app::with(|a| a.store.put(timelog::COLLECTION, &span.id, &span.to_json()));
    forget_today();
    crate::views::toast(&format!("Added {}", timelog::hm(span.ms())));
    refresh();
}

fn export_csv() {
    let days = match range_days() {
        Ok(d) => d,
        Err(e) => {
            crate::views::toast_error(&e);
            return;
        }
    };
    let spans = all_spans();
    let project = fill_projects(&spans);
    let csv = timelog::csv(&spans, &days, &project);
    let name = match (days.first(), days.last()) {
        (Some(a), Some(b)) => format!("neximus-time-{}-{}.csv", timefmt::local_date(a.0), timefmt::local_date(b.1 - 1)),
        _ => "neximus-time.csv".into(),
    };
    if let Some(p) = save_file_dialog("Export the time", &name) {
        match crate::os::fs::write(&p, csv) {
            Ok(()) => crate::views::toast(&format!("Saved {p}")),
            Err(e) => crate::views::toast_error(&format!("{p}: {e}")),
        }
    }
}

fn manual_xml(items: &[String], date: &str, start: &str) -> String {
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="360">
  <VBox Spacing="10">
    <Label Text="Manual time entry" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="Time spent on a project without an agent working (a meeting, a review). It counts as working time."/>
    <HBox Spacing="8"><Label Text="Agent" Class="dim" Width="80" Slot.VAlign="Center"/><ComboBox Name="tm.agent" Items="{}" Selected="0" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Label Text="Project" Class="dim" Width="80" Slot.VAlign="Center"/><TextInput Name="tm.project" Placeholder="the folder (empty: the agent's)" Slot.Fill="1"/></HBox>
    <WrapBox Spacing="8">
      <HBox Spacing="6"><Label Text="Date" Class="dim" Slot.VAlign="Center"/><TextInput Name="tm.date" Text="{}" Width="110"/></HBox>
      <HBox Spacing="6"><Label Text="Start" Class="dim" Slot.VAlign="Center"/><TextInput Name="tm.start" Text="{}" Width="70"/></HBox>
      <HBox Spacing="6"><Label Text="Minutes" Class="dim" Slot.VAlign="Center"/><TextInput Name="tm.minutes" Text="60" Width="70"/></HBox>
    </WrapBox>
    <HBox Spacing="8"><Label Text="Note" Class="dim" Width="80" Slot.VAlign="Center"/><TextInput Name="tm.note" Placeholder="what it was" Slot.Fill="1"/></HBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Add" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(&items.join("|")),
        esc(date),
        esc(start)
    )
}
