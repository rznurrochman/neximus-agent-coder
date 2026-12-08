//! The Monitor menu: a btop-like view of this machine and the saved SSH servers. The overview has a card per machine
//! (CPU, memory, fullest disk, GPU, network, load, temperature, a CPU sparkline, the monitoring switch), the firing
//! alerts and the recent ones; the detail of a machine has live graphs (or history from monitor.db), every core,
//! memory, network interfaces, file systems and disk rates, GPUs, Docker containers and the processes (signals,
//! renice). Alert rules in a dialog. Ported from legacy/public/js/monitor.js.
use super::services::linux::bar;
use super::services::linux::collect::{self, Process, Row, Sample};
use super::services::linux::host;
use super::services::linux::monitor as mon;
use super::services::linux::widgets;
use super::services::linux::{fmt_bytes, fmt_rate, now_ms};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use super::rowfx;
use crate::views::bulk::{self, Action, List, Worker};
use crate::views::sort::{self, Mode};
use raven::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

const LIVE_POINTS: usize = 160;
const HISTORY_REFRESH_MS: i64 = 30_000;
const COLORS: &[(&str, &str)] = &[("cpu", "#6ea2ff"), ("mem", "#a78bfa"), ("swap", "#f472b6"), ("rx", "#34d399"), ("tx", "#fbbf24"), ("read", "#38bdf8"), ("write", "#fb923c"), ("gpu", "#4ade80")];

fn color(key: &str) -> (f32, f32, f32) {
    widgets::rgb(COLORS.iter().find(|c| c.0 == key).map(|c| c.1).unwrap_or("#94a3b8"))
}

#[derive(Debug, Clone, Default)]
struct Point {
    at: i64,
    cpu: Option<f64>,
    mem: Option<f64>,
    swap: Option<f64>,
    rx: Option<f64>,
    tx: Option<f64>,
    read: Option<f64>,
    write: Option<f64>,
    gpu: Option<f64>,
}

#[derive(Default)]
struct View {
    root: Rid,
    detail: Option<String>,
    range: String,
    buffer: VecDeque<Point>,
    history: Option<(String, Vec<Row>)>,
    history_at: i64,
    proc_sort: (i32, bool),
    proc_filter: String,
    tree: bool,
    pids: Vec<i64>,
    procs_at: i64,
    poll: bool,
    /// the column of a full process row each column on screen shows
    pcolmap: Vec<usize>,
    cards: String,
    events_sig: String,
    /// the Guard tab is shown
    guard: bool,
}

thread_local! {
    static V: RefCell<View> = RefCell::new(View { range: "live".into(), proc_sort: (3, true), ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut View) -> R) -> R {
    V.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(st(|s| s.root), name)
}

fn pct(v: Option<f64>) -> String {
    v.map(|v| format!("{}%", v.round() as i64)).unwrap_or_else(|| "–".into())
}

fn uptime_text(s: f64) -> String {
    if s <= 0.0 {
        return "–".into();
    }
    let s = s as i64;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

fn level_color(v: f64) -> &'static str {
    if v >= 90.0 {
        "#FF5470"
    } else if v >= 70.0 {
        "#FBBF24"
    } else {
        "#2F6BFF"
    }
}

fn set_bar(bar: Rid, v: f64) {
    unsafe { Rprogress_bar_set_value(bar, (v / 100.0).clamp(0.0, 1.0) as f32) };
    ui::set_attr(bar, "Color.Accent", level_color(v));
}

/// The sort dropdown of the machines (src/views/sort.rs); this machine stays first.
const SORT_KEY: &str = "monitor.machines";
const SORT_MODES: [Mode; 3] = [Mode::NameAsc, Mode::NameDesc, Mode::Status];

fn machines() -> Vec<bar::Machine> {
    let mut list = bar::machines();
    let local: Vec<bar::Machine> = list.iter().filter(|m| m.local).cloned().collect();
    list.retain(|m| !m.local);
    let targets = mon::config().targets;
    let keys = sort::Keys::new(|m: &bar::Machine| m.name.clone()).status(|m: &bar::Machine| if targets.contains(&m.id) { "0".into() } else { "1".into() });
    sort::apply(&mut list, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    local.into_iter().chain(list).collect()
}

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    // self-test hook: NEXIMUS_GUARD_TAB=1 opens the Guard tab
    if std::env::var("NEXIMUS_GUARD_TAB").is_ok() {
        st(|s| s.guard = true);
    }
    if st(|s| s.guard) {
        return show_guard();
    }
    mon::start();
    if widgets::sync_mode() && st(|s| s.detail.is_none()) {
        let id = host::LOCAL.to_string();
        mon::keep_live(&id);
        mon::look_now(&id);
        std::thread::sleep(std::time::Duration::from_millis(300));
        mon::look_now(&id);
        render_overview();
        if std::env::var("NEXIMUS_LINUX_DETAIL").is_ok() {
            open_detail(&id);
            take_sample(&id);
            render_detail();
        }
        return;
    }
    if let Some(id) = st(|s| s.detail.clone()) {
        if machines().iter().any(|m| m.id == id) {
            open_detail(&id);
        } else {
            close_detail();
        }
    } else {
        render_overview();
    }
    start_poll();
}

pub fn action() {}

/// Starts the background monitoring (history and alerts) at app start, without opening the menu.
#[allow(dead_code)]
pub fn init() {
    mon::start();
    crate::guard::view::start_engine();
}

/// Opens the Guard tab (the top bar chips do).
pub fn open_guard() {
    if st(|s| s.root) == R_INVALID_ID {
        return;
    }
    show_guard();
}

fn tabs(guard: bool) {
    ui::set_attr(w("mon.tab.machines"), "Style", if guard { "Flat" } else { "Primary" });
    ui::set_attr(w("mon.tab.guard"), "Style", if guard { "Primary" } else { "Flat" });
    ui::visible(w("mon.alerts"), !guard);
}

fn show_guard() {
    st(|s| s.guard = true);
    tabs(true);
    ui::set_text(w("mon.title"), "Resource guard");
    for n in ["mon.back", "mon.ranges", "mon.sudo", "mon.monitor", "mon.sortbox"] {
        ui::visible(w(n), false);
    }
    unsafe { Rswitcher_set_index(w("mon.pages"), 2) };
    crate::guard::view::show(w("mon.guard"));
}

fn show_machines() {
    st(|s| s.guard = false);
    crate::guard::view::hide();
    tabs(false);
    match st(|s| s.detail.clone()) {
        Some(id) => open_detail(&id),
        None => render_overview(),
    }
    start_poll();
}

fn plot_setup(plot: Rid, series: &[(&str, &str)], percent: bool) {
    unsafe {
        Rplot_clear(plot);
        for (name, key) in series {
            let i = Rplot_add_series(plot, cstr(name).as_ptr());
            let (r, g, b) = color(key);
            Rplot_set_series_color(plot, i, r, g, b, 1.0);
            Rplot_set_series_line(plot, i, R_PLOT_LINE_SOLID, 1.5);
            Rplot_set_series_fill(plot, i, 0.18);
        }
        Rplot_set_legend(plot, R_PLOT_LEGEND_TOP_LEFT);
        if percent {
            Rplot_set_axis_format(plot, R_PLOT_Y, cstr("%.0f%%").as_ptr());
            Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, 100.0);
        }
    }
}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("monitor.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let tree = app::with(|a| a.setting_str("nativeMonTree", "0")) == "1";
    let range = app::with(|a| a.setting_str("nativeMonRange", "live"));
    st(|s| {
        s.root = root;
        s.tree = tree;
        s.range = if ["live", "1h", "6h", "24h", "7d"].contains(&range.as_str()) { range } else { "live".into() };
    });
    widgets::set_checked(w("md.proc.tree"), tree);
    plot_setup(w("md.g.cpu"), &[("CPU", "cpu"), ("GPU", "gpu")], true);
    plot_setup(w("md.g.mem"), &[("Memory", "mem"), ("Swap", "swap")], true);
    plot_setup(w("md.g.net"), &[("In", "rx"), ("Out", "tx")], false);
    plot_setup(w("md.g.disk"), &[("Read", "read"), ("Write", "write")], false);
    sort::add_to_with(w("mon.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::Status, "Monitored first")], || {
        st(|s| s.cards.clear());
        if st(|s| s.detail.is_none() && !s.guard) {
            render_overview();
        }
    });
    widgets::on_click(w("mon.back"), close_detail);
    widgets::on_click(w("mon.tab.machines"), show_machines);
    widgets::on_click(w("mon.tab.guard"), show_guard);
    for r in ["live", "1h", "6h", "24h", "7d"] {
        widgets::on_click(w(&format!("mon.r.{r}")), move || {
            st(|s| {
                s.range = r.to_string();
                s.history = None;
                s.history_at = 0;
            });
            app::with(|a| a.store.set_setting("nativeMonRange", &serde_json::json!(r)));
            render_ranges();
            if r == "live" {
                render_graphs();
            } else {
                load_history();
            }
        });
    }
    widgets::on_click(w("mon.alerts"), edit_alerts);
    // Clear takes the recent alerts away at once; they leave the history a few seconds later, unless Undo
    widgets::on_click(w("mon.events.clear"), || {
        let taken = mon::take_events();
        if taken.is_empty() {
            return;
        }
        st(|s| s.events_sig.clear());
        render_overview();
        let undone = std::rc::Rc::new(std::cell::Cell::new(false));
        let (u2, back) = (undone.clone(), taken.clone());
        let n = taken.len();
        crate::views::motion::toast_undo(&format!("{n} recent alert{} cleared", if n == 1 { "" } else { "s" }), move || {
            u2.set(true);
            mon::restore_events(back);
            st(|s| s.events_sig.clear());
            render_overview();
            crate::views::motion::toast_ok("Recent alerts are back");
        });
        rt::later(6.5, move || {
            if !undone.get() {
                mon::forget_events(&taken);
            }
        });
    });
    rt::on_arg("mon.ctx", |arg, _| {
        let Some((act, id)) = arg.split_once('|') else { return };
        machine_action(act, id);
    });
    rt::on_arg("mon.proc", |arg, _| {
        let Some((act, pid)) = arg.split_once('|') else { return };
        if let Ok(pid) = pid.parse::<i64>() {
            let act = act.to_string();
            rt::later(0.0, move || proc_quick(&act, pid));
        }
    });
    widgets::on_click(w("mon.sudo"), || {
        if let Some(id) = st(|s| s.detail.clone()) {
            if host::get(&id).is_none() {
                return crate::views::toast_error("Not connected yet.");
            }
            widgets::ask_sudo(&id, "Reading other users' Docker containers and changing their processes needs root. Type the sudo password.", |_| render_detail());
        }
    });
    ui::on_check(w("mon.monitor"), |on| {
        if let Some(id) = st(|s| s.detail.clone()) {
            if mon::config().targets.contains(&id) != on {
                mon::set_monitored(&id, on);
                render_detail();
            }
        }
    });
    widgets::on_click(w("md.connect"), || {
        let Some(id) = st(|s| s.detail.clone()) else { return };
        let id2 = id.clone();
        bar::connect_id(&id, None, Box::new(move |_| {
            mon::retry_now(&id2);
            render_detail();
        }));
    });
    ui::on_text_changed(w("md.proc.filter"), |t| {
        st(|s| s.proc_filter = t.trim().to_lowercase());
        render_procs();
    });
    ui::on_check(w("md.proc.tree"), |on| {
        if st(|s| s.tree == on) {
            return;
        }
        st(|s| s.tree = on);
        app::with(|a| a.store.set_setting("nativeMonTree", &serde_json::json!(if on { "1" } else { "0" })));
        render_procs();
    });
    let pcolor: widgets::ColorFn = Box::new(|row, col| {
        if col == 0 {
            return bulk::check_rgb(BULK, row);
        }
        if st(|s| s.pcolmap.get(col).copied()) != Some(3) {
            return None;
        }
        let pid = st(|s| s.pids.get(row).copied())?;
        let id = st(|s| s.detail.clone())?;
        let hot = mon::host_state(&id).and_then(|h| h.procs).and_then(|p| p.list.iter().find(|x| x.pid == pid).map(|x| x.cpu >= 50.0)).unwrap_or(false);
        hot.then(|| widgets::status_rgb("warn"))
    });
    widgets::table_init(
        w("md.procs"),
        Some(pcolor),
        Some(Box::new(|col, desc| {
            // (the check column sorts nothing)
            let col = if col < 0 { col } else { st(|s| s.pcolmap.get(col as usize).copied().filter(|c| *c != NO_COL).unwrap_or(3)) as i32 };
            st(|s| {
                let numeric = ![0, 1, 2, 8].contains(&col);
                if s.proc_sort.0 == col {
                    s.proc_sort.1 = desc;
                } else {
                    s.proc_sort = (col.max(0), if col < 0 { true } else { numeric || desc });
                }
            });
            render_procs();
        })),
        Some(Box::new(|_row| {
            bulk::table_click(BULK);
        })),
        Some(Box::new(|row| {
            if bulk::table_toggled() {
                return;
            }
            if let Some(pid) = st(|s| s.pids.get(row as usize).copied()) {
                proc_actions(pid);
            }
        })),
    );
    unsafe { Rtable_sort(w("md.procs"), 4, 1) };
    rowfx::table_menu(w("md.procs"), proc_menu);
    // the bulk selection of the processes: a check column, the bar above the table (after the menu: it keeps working)
    register_bulk();
    bulk::table(BULK, w("md.procs"));
    bulk::keys(BULK, w("md.proc.bulk"));
    widgets::table_init(w("md.net"), None, None, None, None);
    widgets::table_init(w("md.docker"), None, None, None, None);
}

/// One timer while the menu is visible: the detail every 1.5 s, the overview every 1.5 s (and a ping that keeps the
/// monitored machines on 3 s).
fn start_poll() {
    if st(|s| s.poll) {
        return;
    }
    st(|s| s.poll = true);
    poll();
    rt::every(1.5, || {
        if app::with(|a| a.view != "monitor") {
            st(|s| s.poll = false);
            return false;
        }
        poll();
        true
    });
}

fn poll() {
    if st(|s| s.guard) {
        return;
    }
    match st(|s| s.detail.clone()) {
        Some(id) => {
            mon::keep_live(&id);
            take_sample(&id);
            let (range, at) = st(|s| (s.range.clone(), s.history_at));
            if range != "live" && now_ms() - at > HISTORY_REFRESH_MS {
                load_history();
            }
            render_detail();
        }
        None => {
            mon::overview_ping();
            render_overview();
        }
    }
}

// ---------- the overview ----------

fn card_width() -> f32 {
    widgets::fit_width(340.0).min(widgets::window_size().0 - 110.0).max(260.0)
}

fn render_overview() {
    if st(|s| s.root) == R_INVALID_ID {
        return;
    }
    ui::set_text(w("mon.title"), "All machines");
    ui::visible(w("mon.back"), false);
    ui::visible(w("mon.sortbox"), true);
    ui::visible(w("mon.ranges"), false);
    ui::visible(w("mon.sudo"), false);
    ui::visible(w("mon.monitor"), false);
    unsafe { Rswitcher_set_index(w("mon.pages"), 0) };
    let list = machines();
    let cfg = mon::config();
    let names: HashMap<String, String> = list.iter().map(|m| (m.id.clone(), m.name.clone())).collect();
    // the firing alerts
    let firing = mon::firing();
    let fw = w("mon.firing");
    ui::clear(fw);
    for (_, hostid, metric, value, _) in &firing {
        let (label, unit) = collect::metric(metric);
        let text = format!("{}: {}{}", names.get(hostid).cloned().unwrap_or(hostid.clone()), label, if metric == "offline" { String::new() } else { format!(" {}{unit}", value.unwrap_or(0.0).round()) });
        ui::add_xml(fw, &format!(r#"<Border Class="card" Padding="8,4"><Label Class="bad" Text="{}"/></Border>"#, esc(&text)));
    }
    ui::visible(w("mon.empty"), list.is_empty());
    ui::set_text(w("mon.empty"), "No machines to watch yet. Add a Linux server in the SSH menu (+ Add server).");
    // the cards: built when the machines change, updated in place
    let sig = list.iter().map(|m| format!("{}={}", m.id, m.name)).collect::<Vec<_>>().join(",");
    let cards = w("mon.cards");
    if st(|s| s.cards != sig) {
        ui::clear(cards);
        let cw = card_width();
        for (i, m) in list.iter().enumerate() {
            let xml = format!(
                r##"<Border Name="mon.m:{i}" Class="card" Padding="12" Width="{cw}">
  <VBox Spacing="6">
    <HBox Spacing="6">
      <Label Text="●" Color="{color}" Slot.VAlign="Center"/>
      <Button Name="mc.{i}.open" Text="{name}" Style="Flat" Tooltip="Open the detail of {name}"/>
      <Spacer Slot.Fill="1"/>
      <Label Name="mc.{i}.state" Class="muted" Text="" Slot.VAlign="Center"/>
      <Checkbox Name="mc.{i}.mon" Style="Switch" Tooltip="Monitoring on: history and alerts, also while this menu is closed" Slot.VAlign="Center"/>
    </HBox>
    <HBox Spacing="6"><Label Name="mc.{i}.info" Class="muted" Text="" Slot.Fill="1" Slot.VAlign="Center"/>{quick}</HBox>
    <VBox Name="mc.{i}.rows" Spacing="3">
      <HBox Spacing="6"><Label Class="dim" Text="CPU" Width="40"/><ProgressBar Name="mc.{i}.cpu.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="mc.{i}.cpu.v" Class="mono" Text="" Width="44" TextAlign="Right"/></HBox>
      <HBox Spacing="6"><Label Class="dim" Text="MEM" Width="40"/><ProgressBar Name="mc.{i}.mem.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="mc.{i}.mem.v" Class="mono" Text="" Width="44" TextAlign="Right"/></HBox>
      <HBox Spacing="6"><Label Class="dim" Text="DISK" Width="40"/><ProgressBar Name="mc.{i}.disk.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="mc.{i}.disk.v" Class="mono" Text="" Width="44" TextAlign="Right"/></HBox>
      <HBox Name="mc.{i}.gpu" Spacing="6"><Label Class="dim" Text="GPU" Width="40"/><ProgressBar Name="mc.{i}.gpu.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="mc.{i}.gpu.v" Class="mono" Text="" Width="44" TextAlign="Right"/></HBox>
      <Label Name="mc.{i}.net" Class="dim" Text="" Wrap="true"/>
    </VBox>
    <Label Name="mc.{i}.off" Class="muted" Text="" Wrap="true"/>
    <VBox Name="mc.{i}.skel" Spacing="7" Visibility="Collapsed">
      <Border Background="#8090A022" CornerRadius="5" Height="10" Shimmer="true"/>
      <Border Background="#8090A018" CornerRadius="5" Height="10" Shimmer="true"/>
      <Border Background="#8090A022" CornerRadius="5" Height="10" Shimmer="true"/>
      <Border Background="#8090A014" CornerRadius="5" Height="36" Shimmer="true"/>
    </VBox>
    <Plot Name="mc.{i}.spark" Height="44"/>
  </VBox>
</Border>"##,
                color = esc(&m.color),
                name = esc(&m.name),
                quick = rowfx::quick_xml(
                    "mon.m:",
                    &i.to_string(),
                    &format!(
                        "{}{}",
                        rowfx::quick_button("\u{f08e}", "Open the detail", &format!("mon.ctx:open|{}", esc(&m.id))),
                        rowfx::quick_button("\u{22ef}", "More (or right-click the card)", &format!("mon.ctx:menu|{}", esc(&m.id)))
                    )
                ),
            );
            ui::add_xml(cards, &xml);
            let id = m.id.clone();
            widgets::on_click(w(&format!("mc.{i}.open")), move || open_detail(&id));
            let id = m.id.clone();
            ui::on_check(w(&format!("mc.{i}.mon")), move |on| {
                if mon::config().targets.contains(&id) != on {
                    mon::set_monitored(&id, on);
                    render_overview();
                }
            });
            let spark = w(&format!("mc.{i}.spark"));
            unsafe {
                let s = Rplot_add_series(spark, std::ptr::null());
                let (r, g, b) = color("cpu");
                Rplot_set_series_color(spark, s, r, g, b, 1.0);
                Rplot_set_series_fill(spark, s, 0.2);
                Rplot_set_series_line(spark, s, R_PLOT_LINE_SOLID, 1.4);
                Rplot_set_legend(spark, R_PLOT_LEGEND_HIDDEN);
                Rplot_set_axis_visible(spark, R_PLOT_X, 0);
                Rplot_set_axis_visible(spark, R_PLOT_Y, 0);
                Rplot_set_axis_grid(spark, R_PLOT_X, 0);
                Rplot_set_axis_grid(spark, R_PLOT_Y, 0);
                Rplot_set_axis_range(spark, R_PLOT_Y, 0.0, 100.0);
                Rplot_set_axis_locked(spark, R_PLOT_X, 1);
                Rplot_set_axis_locked(spark, R_PLOT_Y, 1);
            }
        }
        st(|s| s.cards = sig);
        rowfx::wire_rows(cards, "mon.m:", |k| k.parse::<usize>().ok().and_then(|i| machines().get(i).map(|m| machine_menu(&m.id))).unwrap_or_default());
    }
    let firing_hosts: Vec<String> = firing.iter().map(|f| f.1.clone()).collect();
    for (i, m) in list.iter().enumerate() {
        let h = mon::host_state(&m.id);
        let monitored = cfg.targets.contains(&m.id);
        widgets::set_checked(w(&format!("mc.{i}.mon")), monitored);
        let s = h.as_ref().and_then(|h| h.sample.clone());
        let error = h.as_ref().and_then(|h| h.error.clone());
        let stale = s.as_ref().is_some_and(|s| now_ms() - s.at > 60_000);
        let state = if let Some(_e) = &error {
            if h.as_ref().is_some_and(|h| h.host_key) {
                "host key not trusted"
            } else {
                "unreachable"
            }
        } else if !monitored && h.as_ref().is_none_or(|h| h.live_until < now_ms()) {
            "monitoring off"
        } else if s.is_some() && !stale {
            "live"
        } else {
            "waiting..."
        };
        let sl = w(&format!("mc.{i}.state"));
        ui::set_text(sl, &format!("{state}{}", if firing_hosts.contains(&m.id) { "  ⚠" } else { "" }));
        ui::set_attr(sl, "Color", widgets::status_hex(if error.is_some() { "bad" } else if state == "live" { "good" } else { "off" }));
        let info = match h.as_ref().and_then(|h| h.info.clone()) {
            Some(i) => format!("{} · {} cores{}", i.distro, i.probe.cores, s.as_ref().map(|s| format!(" · up {}", uptime_text(s.uptime))).unwrap_or_default()),
            None => {
                if m.local {
                    "The machine Neximus runs on".into()
                } else {
                    m.target.clone()
                }
            }
        };
        ui::set_text(w(&format!("mc.{i}.info")), &info);
        ui::visible(w(&format!("mc.{i}.rows")), s.is_some());
        ui::visible(w(&format!("mc.{i}.spark")), s.is_some());
        let off = w(&format!("mc.{i}.off"));
        if let Some(s) = &s {
            ui::visible(off, false);
            for (k, v) in [("cpu", Some(s.cpu_total)), ("mem", Some(s.mem.pct)), ("disk", s.fullest_disk()), ("gpu", s.gpu_max())] {
                set_bar(w(&format!("mc.{i}.{k}.b")), v.unwrap_or(0.0));
                ui::set_text(w(&format!("mc.{i}.{k}.v")), &pct(v));
            }
            ui::set_attr(w(&format!("mc.{i}.mem.b")), "Tooltip", &format!("{} of {}", fmt_bytes(s.mem.used), fmt_bytes(s.mem.total)));
            ui::visible(w(&format!("mc.{i}.gpu")), s.gpu_max().is_some());
            ui::set_text(
                w(&format!("mc.{i}.net")),
                &format!("▼ {}   ▲ {}   load {}{}", fmt_rate(s.net.rx), fmt_rate(s.net.tx), s.load.iter().map(|l| format!("{l:.2}")).collect::<Vec<_>>().join(" "), s.cpu_temp.map(|t| format!("   {}°C", t.round())).unwrap_or_default()),
            );
            let spark = h.as_ref().map(|h| h.spark.clone()).unwrap_or_default();
            let ys: Vec<f64> = spark.iter().map(|p| p.cpu).collect();
            let plot = w(&format!("mc.{i}.spark"));
            unsafe {
                Rplot_set_series_data(plot, 0, std::ptr::null(), ys.as_ptr(), ys.len() as i32);
                Rplot_set_axis_range(plot, R_PLOT_X, 0.0, (ys.len().max(2) - 1) as f64);
                Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, 100.0);
            }
        } else {
            // waiting for the first sample: shimmering bars (until it comes, or an error says why not)
            let waiting = error.is_none() && (monitored || state == "waiting...");
            ui::visible(w(&format!("mc.{i}.skel")), waiting);
            ui::visible(off, !waiting);
            ui::set_text(off, &match &error {
                Some(e) => e.clone(),
                None if monitored => "Connecting...".into(),
                None => "Open it to look at it live, or turn monitoring on for history and alerts.".into(),
            });
        }
        if s.is_some() {
            ui::visible(w(&format!("mc.{i}.skel")), false);
        }
    }
    // the recent alerts
    let events = mon::events();
    let sig = events.first().map(|e| e["id"].to_string()).unwrap_or_default();
    ui::visible(w("mon.events.box"), !events.is_empty());
    if st(|s| s.events_sig != sig) {
        let box_ = w("mon.events");
        ui::clear(box_);
        for e in events.iter().take(12) {
            let fire = e["kind"].as_str() == Some("fire");
            ui::add_xml(
                box_,
                &format!(
                    r#"<HBox Spacing="8"><Label Text="●" Color="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/><Label Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>"#,
                    widgets::status_hex(if fire { "bad" } else { "good" }),
                    esc(&super::services::linux::local_stamp(e["at"].as_i64().unwrap_or(0))),
                    esc(e["message"].as_str().unwrap_or(""))
                ),
            );
        }
        st(|s| s.events_sig = sig);
    }
}

/// The right-click menu of a machine's card.
fn machine_menu(id: &str) -> rowfx::Items {
    let Some(m) = machines().into_iter().find(|m| m.id == id) else { return Vec::new() };
    let monitored = mon::config().targets.contains(&m.id);
    let e = esc(&m.id);
    let mut items = vec![
        rowfx::item(&m.name, String::new()),
        rowfx::sep(),
        rowfx::item("Open the detail", format!("mon.ctx:open|{e}")),
        rowfx::item(if monitored { "Monitoring off" } else { "Monitoring on (history and alerts)" }, format!("mon.ctx:monitor|{e}")),
        rowfx::item("Alert rules…", format!("mon.ctx:alerts|{e}")),
        rowfx::sep(),
        rowfx::item("Copy the address", format!("mon.ctx:copy|{e}")),
    ];
    if !m.local {
        items.push(rowfx::item("Open the SSH menu", "nav.ssh".to_string()));
    }
    items
}

fn machine_action(act: &str, id: &str) {
    match act {
        "open" => open_detail(id),
        "menu" => rowfx::menu_at_pointer(&machine_menu(id)),
        "monitor" => {
            let on = !mon::config().targets.contains(&id.to_string());
            mon::set_monitored(id, on);
            render_overview();
            crate::views::toast(if on { "Monitoring on: history and alerts" } else { "Monitoring off" });
        }
        "alerts" => {
            rt::later(0.0, edit_alerts);
        }
        "copy" => {
            if let Some(m) = machines().into_iter().find(|m| m.id == id) {
                ui::clipboard_set(&m.target);
                crate::views::toast(&format!("Copied {}", m.target));
            }
        }
        _ => {}
    }
}

/// The right-click menu of a process: the signals of its dialog, and Copy.
fn proc_menu(row: i32) -> rowfx::Items {
    let Some(pid) = st(|s| s.pids.get(row as usize).copied()) else { return Vec::new() };
    let Some(id) = st(|s| s.detail.clone()) else { return Vec::new() };
    let Some(p) = mon::host_state(&id).and_then(|h| h.procs).and_then(|x| x.list.into_iter().find(|x| x.pid == pid)) else { return Vec::new() };
    let paused = p.state == "T";
    let a = |act: &str| format!("mon.proc:{act}|{pid}");
    vec![
        rowfx::item(&format!("{} ({pid})", p.name), String::new()),
        rowfx::sep(),
        rowfx::item("Signals & renice…", a("dialog")),
        rowfx::item("Terminate (TERM)…", a("TERM")),
        rowfx::item("Kill (KILL)…", a("KILL")),
        rowfx::item(if paused { "Continue (CONT)" } else { "Pause (STOP)" }, a(if paused { "CONT" } else { "STOP" })),
        rowfx::sep(),
        rowfx::item("Copy the PID", a("copy-pid")),
        rowfx::item("Copy the command", a("copy-cmd")),
    ]
}

fn proc_quick(act: &str, pid: i64) {
    let Some(id) = st(|s| s.detail.clone()) else { return };
    let Some(p) = mon::host_state(&id).and_then(|h| h.procs).and_then(|x| x.list.into_iter().find(|x| x.pid == pid)) else { return };
    match act {
        "dialog" => proc_actions(pid),
        "copy-pid" => {
            ui::clipboard_set(&pid.to_string());
            crate::views::toast(&format!("Copied {pid}"));
        }
        "copy-cmd" => {
            ui::clipboard_set(&p.cmd);
            crate::views::toast("Command copied");
        }
        "TERM" | "KILL" | "STOP" | "CONT" => proc_send(&id, &p, act, ""),
        _ => {}
    }
}

// ---------- the detail ----------

fn open_detail(id: &str) {
    let changed = st(|s| s.detail.as_deref() != Some(id));
    if changed {
        st(|s| {
            s.detail = Some(id.to_string());
            s.buffer.clear();
            s.history = None;
            s.history_at = 0;
            s.procs_at = 0;
        });
        widgets::table_set_rows(w("md.procs"), Vec::new());
    }
    let name = machines().into_iter().find(|m| m.id == id).map(|m| m.name).unwrap_or_else(|| id.to_string());
    ui::set_text(w("mon.title"), &name);
    ui::visible(w("mon.back"), true);
    ui::visible(w("mon.sortbox"), false);
    ui::visible(w("mon.ranges"), true);
    ui::visible(w("mon.monitor"), true);
    unsafe { Rswitcher_set_index(w("mon.pages"), 1) };
    render_ranges();
    mon::keep_live(id);
    if st(|s| s.range != "live") {
        load_history();
    }
    render_detail();
    start_poll();
}

fn close_detail() {
    st(|s| {
        s.detail = None;
        s.buffer.clear();
        s.history = None;
    });
    render_overview();
}

fn render_ranges() {
    let range = st(|s| s.range.clone());
    for r in ["live", "1h", "6h", "24h", "7d"] {
        ui::set_attr(w(&format!("mon.r.{r}")), "Style", if r == range { "Primary" } else { "Flat" });
    }
}

/// Adds the newest sample to the live buffer of the graphs.
fn take_sample(id: &str) {
    let Some(s) = mon::host_state(id).and_then(|h| h.sample) else { return };
    if s.first {
        return;
    }
    st(|v| {
        if v.buffer.back().is_some_and(|p| p.at == s.at) {
            return;
        }
        v.buffer.push_back(Point {
            at: s.at,
            cpu: Some(s.cpu_total),
            mem: Some(s.mem.pct),
            swap: Some(s.swap.pct),
            rx: Some(s.net.rx),
            tx: Some(s.net.tx),
            read: Some(s.disk.read),
            write: Some(s.disk.write),
            gpu: s.gpu_max(),
        });
        while v.buffer.len() > LIVE_POINTS {
            v.buffer.pop_front();
        }
    });
}

fn load_history() {
    let Some(id) = st(|s| s.detail.clone()) else { return };
    let range = st(|s| s.range.clone());
    if range == "live" {
        return;
    }
    st(|s| s.history_at = now_ms());
    let r2 = range.clone();
    let id2 = id.clone();
    std::thread::spawn(move || {
        let r = mon::history(&id2, &r2);
        rt::post(move || match r {
            Ok((_, rows)) => {
                if st(|s| s.detail.as_deref() == Some(&id) && s.range == range) {
                    st(|s| s.history = Some((range, rows)));
                    render_graphs();
                }
            }
            Err(e) => crate::views::toast_error(&e),
        });
    });
}

fn render_detail() {
    let Some(id) = st(|s| s.detail.clone()) else { return };
    let cfg = mon::config();
    let monitored = cfg.targets.contains(&id);
    widgets::set_checked(w("mon.monitor"), monitored);
    let hs = host::status(&id);
    ui::visible(w("mon.sudo"), hs.connected && !hs.info.root && (hs.info.has_sudo || hs.info.local));
    ui::set_text(w("mon.sudo"), if hs.sudo_typed { "sudo ✓" } else { "sudo" });
    let h = mon::host_state(&id);
    let s = h.as_ref().and_then(|h| h.sample.clone());
    let error = h.as_ref().and_then(|h| h.error.clone());
    let problem = w("md.problem");
    if let Some(e) = &error {
        let hk = h.as_ref().is_some_and(|h| h.host_key);
        ui::visible(problem, true);
        ui::set_text(w("md.problem.title"), if hk { "The host key of this server is not trusted yet." } else { "Cannot read this machine." });
        ui::set_text(w("md.problem.text"), e);
        ui::set_text(w("md.connect"), if hk { "Check the host key and connect" } else { "Try again" });
        ui::visible(w("md.connect"), true);
    } else if s.is_none() {
        ui::visible(problem, true);
        ui::set_text(w("md.problem.title"), "Connecting...");
        ui::set_text(w("md.problem.text"), "");
        ui::visible(w("md.connect"), false);
    } else {
        ui::visible(problem, false);
    }
    let info = h.as_ref().and_then(|h| h.info.clone()).unwrap_or_default();
    ui::set_text(w("md.st.mon"), if monitored { "monitoring on" } else { "monitoring off: no history or alerts" });
    ui::set_attr(w("md.st.mon"), "Color", widgets::status_hex(if monitored { "good" } else { "off" }));
    let Some(s) = s else {
        ui::set_text(w("md.st.host"), "");
        ui::set_text(w("md.st.up"), "");
        ui::set_text(w("md.st.tasks"), "");
        return;
    };
    ui::set_text(w("md.st.host"), &format!("{} · {} · kernel {} · {}", info.hostname, info.distro, info.probe.kernel, info.probe.arch));
    ui::set_text(w("md.st.up"), &format!("up {}", uptime_text(s.uptime)));
    ui::set_text(w("md.st.tasks"), &format!("{} threads, {} running", s.tasks.1, s.tasks.0));
    // CPU
    ui::set_text(w("md.cpu.model"), &format!("{} · {} threads", info.probe.model, s.cores.len()));
    ui::set_text(w("md.cpu.pct"), &pct(Some(s.cpu_total)));
    render_cores(&s);
    ui::set_text(w("md.cpu.load"), &format!("load  {}", s.load.iter().map(|l| format!("{l:.2}")).collect::<Vec<_>>().join("  ")));
    ui::set_text(w("md.cpu.temp"), &s.cpu_temp.map(|t| format!("temp  {}°C", t.round())).unwrap_or_default());
    let temps: Vec<String> = s.temps.iter().filter(|t| !["acpitz", "nvme", "drivetemp"].contains(&t.chip.as_str())).take(6).map(|t| format!("{} {}°", if t.label.is_empty() { &t.chip } else { &t.label }, t.c.round())).collect();
    ui::set_text(w("md.cpu.temps"), &if temps.len() > 1 { temps.join("  ") } else { String::new() });
    ui::set_attr(w("md.cpu.temps"), "Tooltip", &s.temps.iter().map(|t| format!("{} {}: {}°C", t.chip, t.label, t.c)).collect::<Vec<_>>().join("\n"));
    // memory
    ui::set_text(w("md.mem.pct"), &pct(Some(s.mem.pct)));
    let m = &s.mem;
    let rel = |v: f64| if m.total > 0.0 { v / m.total * 100.0 } else { 0.0 };
    bars(
        w("md.mem"),
        "md.memr",
        &[
            ("RAM".into(), s.mem.pct, format!("{} / {}", fmt_bytes(m.used), fmt_bytes(m.total))),
            ("cache".into(), rel(m.cached), fmt_bytes(m.cached)),
            ("avail".into(), rel(m.available), fmt_bytes(m.available)),
            ("swap".into(), s.swap.pct, if s.swap.total > 0.0 { format!("{} / {}", fmt_bytes(s.swap.used), fmt_bytes(s.swap.total)) } else { "none".into() }),
        ],
    );
    // network
    ui::set_text(w("md.net.now"), &format!("▼ {}   ▲ {}", fmt_rate(s.net.rx), fmt_rate(s.net.tx)));
    let mut ifaces = s.net.ifaces.clone();
    ifaces.sort_by(|a, b| a.virtual_.cmp(&b.virtual_).then((b.rx + b.tx).partial_cmp(&(a.rx + a.tx)).unwrap_or(std::cmp::Ordering::Equal)));
    let narrow = widgets::narrow();
    let net = w("md.net");
    if narrow {
        widgets::table_columns(net, &[("Interface", 110.0, 1.0, 0.0), ("In", 90.0, 0.0, 1.0), ("Out", 90.0, 0.0, 1.0)]);
    } else {
        widgets::table_columns(net, &[("Interface", 140.0, 1.0, 0.0), ("In", 100.0, 0.0, 1.0), ("Out", 100.0, 0.0, 1.0), ("Total in", 100.0, 0.0, 1.0), ("Total out", 100.0, 0.0, 1.0)]);
    }
    widgets::table_set_rows(
        net,
        ifaces
            .iter()
            .take(8)
            .map(|n| {
                let mut r = vec![format!("{}{}", n.name, if n.virtual_ { "  (virtual)" } else { "" }), fmt_rate(n.rx), fmt_rate(n.tx), fmt_bytes(n.rx_total), fmt_bytes(n.tx_total)];
                r.truncate(if narrow { 3 } else { 5 });
                r
            })
            .collect(),
    );
    // disks
    ui::set_text(w("md.disk.now"), &format!("R {}   W {}", fmt_rate(s.disk.read), fmt_rate(s.disk.write)));
    let mounts: Vec<(String, f64, String)> = s.disk.mounts.iter().map(|x| (x.mount.clone(), x.pct, format!("{} / {} · {}", fmt_bytes(x.used), fmt_bytes(x.size), pct(Some(x.pct))))).collect();
    bars(w("md.disk"), "md.diskr", &mounts);
    for (i, x) in s.disk.mounts.iter().enumerate() {
        ui::set_attr(find(w("md.disk"), &format!("md.diskr.{i}.l")), "Tooltip", &format!("{} on {}", x.fs, x.mount));
    }
    ui::set_text(w("md.devs"), &s.disk.devices.iter().map(|d| format!("{}  R {} · W {}", d.name, fmt_rate(d.read), fmt_rate(d.write))).collect::<Vec<_>>().join("     "));
    // GPU
    ui::visible(w("md.gpu.panel"), !s.gpus.is_empty());
    if !s.gpus.is_empty() {
        let mut rows = Vec::new();
        for g in &s.gpus {
            rows.push((format!("{} util", g.index), g.util.unwrap_or(0.0), format!("{} · {}", g.name, pct(g.util))));
            rows.push((format!("{} mem", g.index), g.mem_pct.unwrap_or(0.0), match (g.mem_used, g.mem_total) {
                (Some(u), Some(t)) => format!("{} / {}", fmt_bytes(u), fmt_bytes(t)),
                _ => "–".into(),
            }));
            let power = match (g.power, g.power_limit) {
                (Some(p), Some(l)) if l > 0.0 => (p / l * 100.0, format!("{} W / {} W", p.round(), l.round())),
                (Some(p), _) => (0.0, format!("{} W", p.round())),
                _ => (0.0, "–".into()),
            };
            rows.push((format!("{} power", g.index), power.0, format!("{}{}", power.1, g.temp.map(|t| format!(" · {t}°C")).unwrap_or_default())));
        }
        bars(w("md.gpu"), "md.gpur", &rows);
    }
    // Docker
    ui::visible(w("md.docker.panel"), info.probe.docker);
    if info.probe.docker {
        let dk = h.as_ref().and_then(|h| h.docker.clone());
        ui::set_text(w("md.docker.note"), &match &dk {
            None => "reading...".into(),
            Some(d) if !d.error.is_empty() => d.error.clone(),
            Some(d) => format!("{} running", d.containers.len()),
        });
        let rows: Vec<Vec<String>> = dk
            .map(|d| {
                d.containers
                    .iter()
                    .map(|c| {
                        vec![
                            c.name.clone(),
                            format!("{:.1}%", c.cpu),
                            format!("{}{} ({:.0}%)", fmt_bytes(c.mem_used), if c.mem_limit > 0.0 { format!(" / {}", fmt_bytes(c.mem_limit)) } else { String::new() }, c.mem_pct),
                            format!("{} / {}", fmt_bytes(c.net_rx), fmt_bytes(c.net_tx)),
                            format!("{} / {}", fmt_bytes(c.block_read), fmt_bytes(c.block_write)),
                            format!("{}", c.pids),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
        let dt = w("md.docker");
        if narrow {
            widgets::table_columns(dt, &[("Name", 120.0, 1.0, 0.0), ("CPU", 60.0, 0.0, 1.0), ("Memory", 120.0, 0.0, 1.0)]);
        } else {
            widgets::table_columns(dt, &[("Name", 180.0, 1.0, 0.0), ("CPU", 70.0, 0.0, 1.0), ("Memory", 170.0, 0.0, 1.0), ("Net in / out", 150.0, 0.0, 1.0), ("Block read / write", 160.0, 0.0, 1.0), ("PIDs", 60.0, 0.0, 1.0)]);
        }
        let rows: Vec<Vec<String>> = rows.into_iter().map(|mut r: Vec<String>| {
            r.truncate(if narrow { 3 } else { 6 });
            r
        }).collect();
        widgets::table_set_rows(dt, rows);
    }
    if widgets::sync_mode() {
        eprintln!("linux-test: monitor cpu {:.1}% mem {:.1}% cores {} mounts {} ifaces {} procs {}", s.cpu_total, s.mem.pct, s.cores.len(), s.disk.mounts.len(), s.net.ifaces.len(), h.as_ref().and_then(|h| h.procs.as_ref()).map(|p| p.list.len()).unwrap_or(0));
    }
    render_graphs();
    let procs_at = h.as_ref().and_then(|h| h.procs.as_ref().map(|p| p.at)).unwrap_or(0);
    if procs_at != st(|s| s.procs_at) {
        st(|s| s.procs_at = procs_at);
        render_procs();
    }
}

/// Rows of "label [bar] value" in `container`, built once per count and updated after.
fn bars(container: Rid, prefix: &str, rows: &[(String, f64, String)]) {
    let n = unsafe { Rwidget_get_child_count(container) } as usize;
    if n != rows.len() {
        ui::clear(container);
        for i in 0..rows.len() {
            ui::add_xml(
                container,
                &format!(r#"<HBox Spacing="8"><Label Name="{prefix}.{i}.l" Class="dim" Text="" Width="120" Slot.VAlign="Center"/><ProgressBar Name="{prefix}.{i}.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="{prefix}.{i}.v" Class="mono" Text="" MinWidth="120" TextAlign="Right" Slot.VAlign="Center"/></HBox>"#),
            );
        }
    }
    for (i, (label, v, value)) in rows.iter().enumerate() {
        let l = find(container, &format!("{prefix}.{i}.l"));
        ui::set_text(l, label);
        ui::set_attr(l, "Tooltip", label);
        set_bar(find(container, &format!("{prefix}.{i}.b")), *v);
        ui::set_text(find(container, &format!("{prefix}.{i}.v")), value);
    }
}

fn render_cores(s: &Sample) {
    let c = w("md.cores");
    let n = unsafe { Rwidget_get_child_count(c) } as usize;
    if n != s.cores.len() {
        ui::clear(c);
        for i in 0..s.cores.len() {
            ui::add_xml(
                c,
                &format!(r#"<HBox Width="124" Spacing="4"><Label Class="muted" Text="{i}" Width="24" TextAlign="Right" Slot.VAlign="Center"/><ProgressBar Name="md.core.{i}.b" Slot.Fill="1" Slot.VAlign="Center"/><Label Name="md.core.{i}.v" Class="mono" Text="" Width="28" TextAlign="Right" Slot.VAlign="Center"/></HBox>"#),
            );
        }
    }
    for (i, v) in s.cores.iter().enumerate() {
        let b = find(c, &format!("md.core.{i}.b"));
        set_bar(b, *v);
        ui::set_attr(b, "Tooltip", &format!("CPU {i}: {}", pct(Some(*v))));
        ui::set_text(find(c, &format!("md.core.{i}.v")), &format!("{}", v.round()));
    }
}

fn render_graphs() {
    let (range, buffer, history) = st(|s| (s.range.clone(), s.buffer.clone(), s.history.clone()));
    let live = range == "live";
    let points: Vec<Point> = if live {
        buffer.into_iter().collect()
    } else {
        history
            .filter(|h| h.0 == range)
            .map(|h| h.1)
            .unwrap_or_default()
            .into_iter()
            .map(|r| Point { at: r.at, cpu: r.get("cpu"), mem: r.get("mem"), swap: r.get("swap"), rx: r.get("rx"), tx: r.get("tx"), read: r.get("dr"), write: r.get("dw"), gpu: r.get("gpu") })
            .collect()
    };
    let (span, unit, fmt) = match range.as_str() {
        "1h" => (3_600_000.0, 60_000.0, "%.0f min"),
        "6h" => (6.0 * 3_600_000.0, 3_600_000.0, "%.0f h"),
        "24h" => (24.0 * 3_600_000.0, 3_600_000.0, "%.0f h"),
        "7d" => (7.0 * 86_400_000.0, 86_400_000.0, "%.1f d"),
        _ => (4.0 * 60_000.0, 1000.0, "%.0f s"),
    };
    let now = now_ms() as f64;
    let xs: Vec<f64> = points.iter().map(|p| (p.at as f64 - now) / unit).collect();
    let ys = |f: fn(&Point) -> Option<f64>, scale: f64| -> Vec<f64> { points.iter().map(|p| f(p).map(|v| v / scale).unwrap_or(f64::NAN)).collect() };
    let set = |plot: Rid, series: &[Vec<f64>], max: Option<f64>, yfmt: &str| unsafe {
        for (i, y) in series.iter().enumerate() {
            Rplot_set_series_data(plot, i as i32, xs.as_ptr(), y.as_ptr(), xs.len().min(y.len()) as i32);
        }
        Rplot_set_axis_format(plot, R_PLOT_X, cstr(fmt).as_ptr());
        Rplot_set_axis_range(plot, R_PLOT_X, -span / unit, 0.0);
        let top = max.unwrap_or_else(|| series.iter().flatten().filter(|v| v.is_finite()).cloned().fold(0.0, f64::max).max(1.0) * 1.15);
        Rplot_set_axis_format(plot, R_PLOT_Y, cstr(yfmt).as_ptr());
        Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, top);
    };
    let has_gpu = points.iter().any(|p| p.gpu.is_some());
    unsafe { Rplot_set_series_visible(w("md.g.cpu"), 1, has_gpu as i32) };
    set(w("md.g.cpu"), &[ys(|p| p.cpu, 1.0), ys(|p| p.gpu, 1.0)], Some(100.0), "%.0f%%");
    set(w("md.g.mem"), &[ys(|p| p.mem, 1.0), ys(|p| p.swap, 1.0)], Some(100.0), "%.0f%%");
    let rate_unit = |a: fn(&Point) -> Option<f64>, b: fn(&Point) -> Option<f64>| -> (f64, &'static str) {
        let max = points.iter().flat_map(|p| [a(p), b(p)]).flatten().fold(0.0, f64::max);
        if max >= 1_048_576.0 {
            (1_048_576.0, "%.1f MB/s")
        } else if max >= 1024.0 {
            (1024.0, "%.0f KB/s")
        } else {
            (1.0, "%.0f B/s")
        }
    };
    let (nu, nf) = rate_unit(|p| p.rx, |p| p.tx);
    set(w("md.g.net"), &[ys(|p| p.rx, nu), ys(|p| p.tx, nu)], None, nf);
    let (du, df) = rate_unit(|p| p.read, |p| p.write);
    set(w("md.g.disk"), &[ys(|p| p.read, du), ys(|p| p.write, du)], None, df);
    let note = if !live && points.is_empty() { "no history for this range yet: turn monitoring on to keep it" } else { "" };
    ui::set_text(w("md.st.hist"), note);
}

// ---------- processes ----------

fn sort_key(p: &Process, col: i32) -> (f64, String) {
    match col {
        0 => (p.pid as f64, String::new()),
        1 => (0.0, p.user.to_lowercase()),
        2 => (0.0, p.name.to_lowercase()),
        3 => (p.cpu, String::new()),
        4 => (p.mem, String::new()),
        5 => (p.rss, String::new()),
        6 => (p.threads as f64, String::new()),
        7 => (p.nice as f64, String::new()),
        _ => (0.0, p.state.clone()),
    }
}

fn render_procs() {
    let Some(id) = st(|s| s.detail.clone()) else { return };
    let table = w("md.procs");
    let Some(procs) = mon::host_state(&id).and_then(|h| h.procs) else {
        ui::set_text(w("md.proc.count"), "Reading the process list...");
        st(|s| s.pids.clear());
        widgets::table_set_rows(table, Vec::new());
        return;
    };
    let (q, (col, desc), tree) = st(|s| (s.proc_filter.clone(), s.proc_sort, s.tree));
    let cmp = |a: &Process, b: &Process| {
        let (x, y) = (sort_key(a, col), sort_key(b, col));
        let o = x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal).then(x.1.cmp(&y.1));
        let o = if desc { o.reverse() } else { o };
        o.then(a.pid.cmp(&b.pid))
    };
    let matches = |p: &Process| q.is_empty() || p.pid.to_string() == q || p.name.to_lowercase().contains(&q) || p.cmd.to_lowercase().contains(&q) || p.user.to_lowercase().contains(&q);
    let mut rows: Vec<(Process, usize)> = Vec::new();
    if tree {
        let pids: std::collections::HashSet<i64> = procs.list.iter().map(|p| p.pid).collect();
        let mut by_parent: HashMap<i64, Vec<&Process>> = HashMap::new();
        for p in &procs.list {
            let parent = if pids.contains(&p.ppid) && p.ppid != p.pid { p.ppid } else { 0 };
            by_parent.entry(parent).or_default().push(p);
        }
        // a filter keeps the matching processes and the branches that lead to them
        let mut keep = std::collections::HashSet::new();
        if !q.is_empty() {
            let by_pid: HashMap<i64, &Process> = procs.list.iter().map(|p| (p.pid, p)).collect();
            for p in procs.list.iter().filter(|p| matches(p)) {
                let mut c: Option<&Process> = Some(p);
                while let Some(x) = c {
                    if !keep.insert(x.pid) {
                        break;
                    }
                    c = by_pid.get(&x.ppid).copied();
                }
            }
        }
        fn walk<'a>(parent: i64, depth: usize, by: &HashMap<i64, Vec<&'a Process>>, keep: &std::collections::HashSet<i64>, filter: bool, cmp: &dyn Fn(&Process, &Process) -> std::cmp::Ordering, out: &mut Vec<(Process, usize)>) {
            let Some(children) = by.get(&parent) else { return };
            let mut c: Vec<&&Process> = children.iter().collect();
            c.sort_by(|a, b| cmp(a, b));
            for p in c {
                if filter && !keep.contains(&p.pid) {
                    continue;
                }
                out.push(((*p).clone(), depth));
                if depth < 64 {
                    walk(p.pid, depth + 1, by, keep, filter, cmp, out);
                }
            }
        }
        walk(0, 0, &by_parent, &keep, !q.is_empty(), &cmp, &mut rows);
    } else {
        let mut list: Vec<&Process> = procs.list.iter().filter(|p| matches(p)).collect();
        list.sort_by(|a, b| cmp(a, b));
        rows = list.into_iter().take(300).map(|p| (p.clone(), 0)).collect();
    }
    ui::set_text(w("md.proc.count"), &format!("{}{}{}", procs.list.len(), if q.is_empty() { String::new() } else { format!(", {} shown", rows.len()) }, if procs.first { " · measuring CPU..." } else { "" }));
    let pids: Vec<i64> = rows.iter().map(|r| r.0.pid).collect();
    let selected = st(|s| s.pids.get(widgets::table_selected(table).max(0) as usize).copied().filter(|_| widgets::table_selected(table) >= 0));
    st(|s| s.pids = pids.clone());
    // the first column is the check column of the bulk selection (NO_COL: no column of the full row)
    let c = bulk::CHECK_COLUMN;
    let colmap: Vec<usize> = if widgets::narrow() {
        widgets::table_columns(table, &[c, ("PID", 60.0, 0.0, 1.0), ("Command", 140.0, 1.0, 0.0), ("CPU%", 54.0, 0.0, 1.0), ("MEM%", 54.0, 0.0, 1.0)]);
        vec![NO_COL, 0, 2, 3, 4]
    } else {
        widgets::table_columns(
            table,
            &[c, ("PID", 78.0, 0.0, 1.0), ("User", 90.0, 0.0, 0.0), ("Command", 260.0, 1.0, 0.0), ("CPU%", 68.0, 0.0, 1.0), ("MEM%", 68.0, 0.0, 1.0), ("RSS", 80.0, 0.0, 1.0), ("Thr", 45.0, 0.0, 1.0), ("NI", 40.0, 0.0, 1.0), ("S", 30.0, 0.0, 0.0)],
        );
        vec![NO_COL, 0, 1, 2, 3, 4, 5, 6, 7, 8]
    };
    st(|s| s.pcolmap = colmap.clone());
    // the bulk selection: every process of the machine, the ones shown in their order
    bulk::update(BULK, procs.list.iter().map(|p| (p.pid.to_string(), format!("{} ({})", p.name, p.pid))).collect(), pids.iter().map(|p| p.to_string()).collect());
    bulk::draw_bar(BULK, w("md.proc.bulk"));
    widgets::table_set_rows(
        table,
        rows.iter()
            .map(|(p, depth)| {
                let indent = if tree && *depth > 0 { format!("{}└ ", "  ".repeat(*depth - 1)) } else { String::new() };
                let full = [p.pid.to_string(), p.user.clone(), format!("{indent}{}  {}", p.name, p.cmd), format!("{:.1}", p.cpu), format!("{:.1}", p.mem), fmt_bytes(p.rss), p.threads.to_string(), p.nice.to_string(), p.state.clone()];
                colmap.iter().map(|&c| if c == NO_COL { bulk::check_cell(BULK, &p.pid.to_string()) } else { full[c].clone() }).collect()
            })
            .collect(),
    );
    if let Some(pid) = selected {
        if let Some(i) = pids.iter().position(|x| *x == pid) {
            widgets::table_select(table, i as i32);
        }
    }
}

fn proc_actions(pid: i64) {
    let Some(id) = st(|s| s.detail.clone()) else { return };
    let Some(p) = mon::host_state(&id).and_then(|h| h.procs).and_then(|x| x.list.into_iter().find(|x| x.pid == pid)) else { return };
    let paused = p.state == "T";
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{w}">
  <VBox Spacing="10">
    <Label Text="Process {pid}: {name}" TextSize="16"/>
    <Label Class="mono" Text="{cmd}" Wrap="true" Selectable="true"/>
    <Label Class="muted" Wrap="true" Text="User {user} · CPU {cpu}% · {rss} · nice {nice}. Another user's process (or a lower nice) needs sudo."/>
    <WrapBox Spacing="8">
      <Label Class="dim" Text="New nice value (-20 = highest priority, 19 = lowest)" Slot.VAlign="Center"/>
      <TextInput Name="pa.nice" Text="{nice}" Width="70"/>
      <Button Name="pa.renice" Text="Renice"/>
    </WrapBox>
    <WrapBox Spacing="6">
      <Button Name="pa.TERM" Text="Terminate (TERM)" Class="danger"/>
      <Button Name="pa.KILL" Text="Kill (KILL)" Class="danger"/>
      <Button Name="pa.HUP" Text="Hang up (HUP)"/>
      <Button Name="pa.{pause}" Text="{pause_label}"/>
    </WrapBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="pa.cancel" Text="Cancel"/></HBox>
  </VBox>
</Border>"#,
        w = widgets::fit_width(560.0),
        name = esc(&p.name),
        cmd = esc(&p.cmd),
        user = esc(&p.user),
        cpu = p.cpu,
        rss = fmt_bytes(p.rss),
        nice = p.nice,
        pause = if paused { "CONT" } else { "STOP" },
        pause_label = if paused { "Continue (CONT)" } else { "Pause (STOP)" },
    );
    let choice = std::rc::Rc::new(RefCell::new((String::new(), String::new())));
    let c2 = choice.clone();
    widgets::run(&xml, move |c| {
        for b in ["renice", "TERM", "KILL", "HUP", "STOP", "CONT"] {
            let ch = c2.clone();
            widgets::on_click(find(c, &format!("pa.{b}")), move || {
                *ch.borrow_mut() = (b.to_string(), ui::input_text(find(c, "pa.nice")));
                widgets::close(c, 1);
            });
        }
        widgets::on_click(find(c, "pa.cancel"), move || widgets::close(c, 0));
    });
    let (button, nice) = choice.borrow().clone();
    if button.is_empty() {
        return;
    }
    proc_send(&id, &p, &button, &nice);
}

/// Sends a signal to a process (or renices it), asking first for TERM and KILL.
fn proc_send(id: &str, p: &Process, button: &str, nice: &str) {
    let (id, pid, button, nice) = (id.to_string(), p.pid, button.to_string(), nice.to_string());
    let machine = machines().into_iter().find(|m| m.id == id).map(|m| m.name).unwrap_or_default();
    let command = if button == "renice" {
        match nice.trim().parse::<i64>().map_err(|_| "Nice must be a whole number from -20 to 19.".to_string()).and_then(|n| mon::renice_command(pid, n)) {
            Ok(c) => c,
            Err(e) => return crate::views::toast_error(&e),
        }
    } else {
        if (button == "TERM" || button == "KILL") && !widgets::confirm(&format!("{} {}?", if button == "KILL" { "Kill" } else { "Terminate" }, p.name), &format!("Send {button} to process {pid} ({}) on {machine}?", p.user)) {
            return;
        }
        match mon::signal_command(pid, &button) {
            Ok(c) => c,
            Err(e) => return crate::views::toast_error(&e),
        }
    };
    if host::get(&id).is_none() {
        return crate::views::toast_error("Not connected.");
    }
    let name = p.name.clone();
    let id2 = id.clone();
    widgets::task(&id, move |h| mon::as_owner_or_root(h, &command), move |r| match r {
        Ok(_) => {
            mon::procs_now(&id2);
            crate::views::toast(&if button == "renice" { format!("Nice of {name} ({pid}) is now {}", nice.trim()) } else { format!("Sent {button} to {name} ({pid})") });
        }
        Err(e) => crate::views::toast_error(&e),
    });
}

// ---------- bulk Terminate / Kill (src/views/bulk.rs) ----------

const BULK: &str = "mon.procs";
/// The check column in the column map (no column of a full process row).
const NO_COL: usize = usize::MAX;

/// A process of the machine whose detail is open.
fn proc_of(pid: &str) -> Option<Process> {
    let id = st(|s| s.detail.clone())?;
    let pid: i64 = pid.parse().ok()?;
    mon::host_state(&id).and_then(|h| h.procs).and_then(|x| x.list.into_iter().find(|x| x.pid == pid))
}

/// The login user of the machine, and whether it is this one (where Neximus itself runs).
fn login() -> (String, bool) {
    st(|s| s.detail.clone()).and_then(|id| host::get(&id)).map(|h| (h.info.user.clone(), h.is_local())).unwrap_or_default()
}

/// What to warn about before signalling a process: PID 1, Neximus itself, another user's process (sudo).
pub fn signal_warning(pid: i64, user: &str, login: &str, local: bool, own_pid: i64) -> Option<String> {
    if pid == 1 {
        return Some("PID 1 (init): signalling it can take the whole machine down".into());
    }
    if local && pid == own_pid {
        return Some("this is Neximus itself: it quits".into());
    }
    (!user.is_empty() && !login.is_empty() && user != login).then(|| format!("{user}'s process: needs sudo"))
}

/// The worker: the host and each process's command name are taken on the UI thread; each pid gets the signal only if
/// it still runs that program (`signal_checked_command`), as the user, else through sudo (asked once per run).
fn bulk_worker(sig: &'static str) -> Result<Worker, String> {
    let id = st(|s| s.detail.clone()).ok_or("No machine is open.")?;
    let h = host::require(&id).map_err(|e| e.to_string())?;
    let names: HashMap<String, String> = mon::host_state(&id).and_then(|x| x.procs).map(|p| p.list.into_iter().map(|p| (p.pid.to_string(), p.name)).collect()).unwrap_or_default();
    let mut asked = false;
    let mut declined = false;
    Ok(Box::new(move |pid: &str, _o: &bulk::Opts| loop {
        if declined {
            return Err("Cancelled: this needs root.".into());
        }
        let n: i64 = pid.parse().map_err(|_| "Not a process id.".to_string())?;
        let cmd = mon::signal_checked_command(n, sig, names.get(pid).map(String::as_str).unwrap_or(""))?;
        match mon::as_owner_or_root(&h, &cmd) {
            Ok(root) => return Ok(if root { "sent as root".into() } else { String::new() }),
            Err(host::Error::NeedsSudo(m)) if !asked => {
                asked = true;
                if !super::services::sudo_from_worker(&id, &m) {
                    declined = true;
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }))
}

fn register_bulk() {
    let own = std::process::id() as i64;
    let signal = move |name: &'static str, label: &str, sig: &'static str, sub: &str| {
        Action::new(name, label)
            .danger()
            .verb(if sig == "KILL" { "Killing" } else { "Terminating" })
            .subtitle(sub)
            .applies(|pid, _| proc_of(pid).map(|_| ()).ok_or_else(|| "gone".to_string()))
            .warn(move |pid, _| {
                let p = proc_of(pid)?;
                let (user, local) = login();
                signal_warning(p.pid, &p.user, &user, local, own)
            })
            .detail(|pid, _| proc_of(pid).map(|p| format!("{} · CPU {:.1}% · {}", p.user, p.cpu, fmt_bytes(p.rss))))
            .run(move |_| bulk_worker(sig))
    };
    let list = List::new("process", "processes")
        .action(signal("term", "Terminate", "TERM", "SIGTERM: each is asked to quit (it may clean up first)."))
        .action(signal("kill", "Kill", "KILL", "SIGKILL: each stops at once, without saving anything."))
        .redraw(render_procs)
        .done(|_| {
            if let Some(id) = st(|s| s.detail.clone()) {
                mon::procs_now(&id);
            }
        });
    bulk::register(BULK, list);
}

// ---------- alert rules ----------

#[derive(Clone)]
struct RuleEdit {
    id: String,
    host: String,
    metric: String,
    threshold: String,
    for_minutes: String,
    enabled: bool,
}

thread_local! {
    static RULES: RefCell<(Rid, Vec<RuleEdit>)> = const { RefCell::new((R_INVALID_ID, Vec::new())) };
}

fn rules_read() {
    let (c, mut rules) = RULES.with(|r| r.borrow().clone());
    if c == R_INVALID_ID {
        return;
    }
    let list = machines();
    for (i, r) in rules.iter_mut().enumerate() {
        r.enabled = widgets::checked(find(c, &format!("ma.{i}.on")));
        let h = widgets::combo_get(find(c, &format!("ma.{i}.host")));
        r.host = if h <= 0 { "*".into() } else { list.get(h as usize - 1).map(|m| m.id.clone()).unwrap_or_else(|| "*".into()) };
        let m = widgets::combo_get(find(c, &format!("ma.{i}.metric")));
        r.metric = collect::ALERT_METRICS.get(m.max(0) as usize).map(|x| x.0.to_string()).unwrap_or_else(|| "cpu".into());
        r.threshold = ui::input_text(find(c, &format!("ma.{i}.limit")));
        r.for_minutes = ui::input_text(find(c, &format!("ma.{i}.for")));
    }
    RULES.with(|x| x.borrow_mut().1 = rules);
}

fn rules_draw() {
    let (c, rules) = RULES.with(|r| r.borrow().clone());
    if c == R_INVALID_ID {
        return;
    }
    let box_ = find(c, "ma.rules");
    ui::clear(box_);
    if rules.is_empty() {
        ui::add_xml(box_, r#"<Label Class="muted" Text="No rules."/>"#);
    }
    let list = machines();
    let mut hosts = vec!["Every monitored machine".to_string()];
    hosts.extend(list.iter().map(|m| m.name.clone()));
    let metrics: Vec<String> = collect::ALERT_METRICS.iter().map(|m| m.1.to_string()).collect();
    for (i, r) in rules.iter().enumerate() {
        let unit = collect::metric(&r.metric).1;
        let offline = r.metric == "offline";
        let xml = format!(
            r#"<Border Class="card" Padding="8"><WrapBox Spacing="6">
  <Checkbox Name="ma.{i}.on" Tooltip="On" Slot.VAlign="Center"/>
  <ComboBox Name="ma.{i}.host" MinWidth="180"/>
  <ComboBox Name="ma.{i}.metric" MinWidth="170"/>
  <HBox Spacing="4" Visibility="{vis}"><Label Text="above" Class="dim" Slot.VAlign="Center"/><TextInput Name="ma.{i}.limit" Width="64"/><Label Text="{unit}" Class="dim" Slot.VAlign="Center"/></HBox>
  <HBox Spacing="4"><Label Text="for" Class="dim" Slot.VAlign="Center"/><TextInput Name="ma.{i}.for" Width="56"/><Label Text="min" Class="dim" Slot.VAlign="Center"/></HBox>
  <Button Name="ma.{i}.del" Text="✕" Style="Flat" Class="danger" Tooltip="Delete"/>
</WrapBox></Border>"#,
            vis = if offline { "Collapsed" } else { "Visible" },
            unit = esc(unit),
        );
        ui::add_xml(box_, &xml);
        widgets::set_checked(find(c, &format!("ma.{i}.on")), r.enabled);
        let hi = if r.host == "*" { 0 } else { list.iter().position(|m| m.id == r.host).map(|p| p + 1).unwrap_or(0) };
        widgets::combo_set(find(c, &format!("ma.{i}.host")), &hosts, hi as i32);
        widgets::combo_set(find(c, &format!("ma.{i}.metric")), &metrics, collect::ALERT_METRICS.iter().position(|m| m.0 == r.metric).unwrap_or(0) as i32);
        ui::set_input_text(find(c, &format!("ma.{i}.limit")), &r.threshold);
        ui::set_input_text(find(c, &format!("ma.{i}.for")), &r.for_minutes);
        // drawn again after the combo box's own callback, which must not destroy it
        widgets::on_combo(find(c, &format!("ma.{i}.metric")), |_| {
            rules_read();
            rt::later(0.0, rules_draw);
        });
        widgets::on_click(find(c, &format!("ma.{i}.del")), move || {
            rules_read();
            let removed = RULES.with(|x| {
                let mut x = x.borrow_mut();
                (i < x.1.len()).then(|| x.1.remove(i))
            });
            if let Some(r) = removed {
                rule_removed(i, r);
            }
            rt::later(0.0, rules_draw);
        });
    }
}

thread_local! {
    /// the rule removed last in the dialog (where it was), for its Undo
    static REMOVED: RefCell<Option<(usize, RuleEdit, u64)>> = const { RefCell::new(None) };
}

/// A rule left the list (the dialog is not saved yet): an Undo beside "+ Add rule" for some seconds.
fn rule_removed(i: usize, r: RuleEdit) {
    let (c, _) = RULES.with(|x| x.borrow().clone());
    let n = REMOVED.with(|x| x.borrow().as_ref().map(|r| r.2).unwrap_or(0)) + 1;
    let (label, _) = collect::metric(&r.metric);
    ui::set_text(find(c, "ma.undo.text"), &format!("Rule \"{label}\" removed"));
    ui::visible(find(c, "ma.undo"), true);
    if crate::views::motion::mode() != "off" {
        ui::play(find(c, "ma.undo"), R_TRANSITION_FADE);
    }
    REMOVED.with(|x| *x.borrow_mut() = Some((i, r, n)));
    rt::later(8.0, move || {
        if REMOVED.with(|x| x.borrow().as_ref().is_some_and(|r| r.2 == n)) {
            let (c, _) = RULES.with(|x| x.borrow().clone());
            if c != R_INVALID_ID {
                ui::visible(find(c, "ma.undo"), false);
            }
        }
    });
}

fn rule_undo() {
    let Some((i, r, n)) = REMOVED.with(|x| x.borrow().clone()) else { return };
    rules_read();
    RULES.with(|x| {
        let mut x = x.borrow_mut();
        let at = i.min(x.1.len());
        x.1.insert(at, r);
    });
    let _ = n;
    REMOVED.with(|x| *x.borrow_mut() = None);
    let (c, _) = RULES.with(|x| x.borrow().clone());
    ui::visible(find(c, "ma.undo"), false);
    rt::later(0.0, rules_draw);
}

fn edit_alerts() {
    let cfg = mon::config();
    let rules: Vec<RuleEdit> = cfg
        .alerts
        .iter()
        .map(|r| RuleEdit { id: r.id.clone(), host: r.host.clone(), metric: r.metric.clone(), threshold: format!("{}", r.threshold), for_minutes: format!("{}", r.for_minutes), enabled: r.enabled })
        .collect();
    let content = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("monitor-alerts.xml").to_string_lossy()).as_ptr()) };
    RULES.with(|r| *r.borrow_mut() = (content, rules));
    ui::set_attr(content, "Width", &widgets::fit_width(780.0).to_string());
    ui::set_attr(find(content, "ma.scroll"), "Height", &(widgets::window_size().1 - 380.0).clamp(140.0, 360.0).to_string());
    ui::set_input_text(find(content, "ma.retention"), &cfg.retention_days.to_string());
    let notify = app::with(|a| a.store.setting("nativeMonitorNotify")).and_then(|v| v.as_bool()).unwrap_or(false);
    widgets::set_checked(find(content, "ma.notify"), notify);
    rules_draw();
    widgets::on_click(find(content, "ma.add"), || {
        rules_read();
        RULES.with(|x| x.borrow_mut().1.push(RuleEdit { id: String::new(), host: "*".into(), metric: "cpu".into(), threshold: "90".into(), for_minutes: "5".into(), enabled: true }));
        rules_draw();
    });
    widgets::on_click(find(content, "ma.undo.btn"), rule_undo);
    REMOVED.with(|x| *x.borrow_mut() = None);
    widgets::on_click(find(content, "ma.cancel"), move || widgets::close(content, 0));
    widgets::on_click(find(content, "ma.save"), move || {
        rules_read();
        let rules = RULES.with(|x| x.borrow().1.clone());
        let days: i64 = match ui::input_text(find(content, "ma.retention")).trim().parse() {
            Ok(d) if (1..=90).contains(&d) => d,
            _ => return ui::set_text(find(content, "ma.error"), "Keep history for 1 to 90 days."),
        };
        if rules.len() > 100 {
            return ui::set_text(find(content, "ma.error"), "At most 100 rules.");
        }
        let mut out = Vec::new();
        for r in &rules {
            let v = serde_json::json!({"id": r.id, "host": r.host, "metric": r.metric, "threshold": r.threshold.trim().parse::<f64>().ok(), "forMinutes": r.for_minutes.trim().parse::<f64>().unwrap_or(0.0), "enabled": r.enabled});
            match mon::normalize_rule(&v) {
                Ok(rule) => out.push(rule),
                Err(e) => return ui::set_text(find(content, "ma.error"), &e),
            }
        }
        let mut cfg = mon::config();
        cfg.alerts = out;
        cfg.retention_days = days;
        mon::save_config(&cfg);
        mon::rules_changed();
        let on = widgets::checked(find(content, "ma.notify"));
        app::with(|a| a.store.set_setting("nativeMonitorNotify", &serde_json::json!(on)));
        widgets::close(content, 1);
        crate::views::motion::toast_ok("Alert rules saved");
    });
    unsafe { Rdialog_run(app::window(), content) };
    RULES.with(|r| *r.borrow_mut() = (R_INVALID_ID, Vec::new()));
}
