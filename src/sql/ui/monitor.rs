//! The monitoring dashboard of a connection (item 12 of phase 2): server overview (version, uptime, connections,
//! queries or transactions per second, cache hit ratio) with a small history line, running queries with their
//! duration (slow ones red) and Cancel / Kill, blocking chains, sessions by state / user / database, the largest
//! tables and indexes. Auto refresh (off / 2 / 5 / 10 / 30 s) runs only while the tab is visible. What an engine
//! cannot tell is shown as "not available". The queries are in src/sql/stats.rs.
use super::grid::{Grid, Hooks};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::client::Client;
use crate::views::sql::sqlcore::stats::{self, Part, Snapshot};
use crate::views::sql::sqlcore::{manager, records, Col, Kind, Value};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const REFRESH: [(&str, f64); 5] = [("Off", 0.0), ("Every 2 s", 2.0), ("Every 5 s", 5.0), ("Every 10 s", 10.0), ("Every 30 s", 30.0)];
/// Points of the history line.
const HISTORY: usize = 90;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<MonitorTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<MonitorTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    rt::on_arg("sqlmon.refresh", |id, _| {
        if let Some(t) = tab(id) {
            t.refresh(true);
        }
    });
    rt::on_arg("sqlmon.connect", |id, _| {
        if let Some(t) = tab(id) {
            if menu::connect(&t.conn) {
                t.build();
                t.refresh(true);
            }
        }
    });
    for (name, cancel) in [("sqlmon.cancel", true), ("sqlmon.kill", false)] {
        rt::on_arg(name, move |arg, _| {
            let Some((id, pid)) = arg.split_once('|') else { return };
            if let Some(t) = tab(id) {
                t.kill(pid, cancel);
            }
        });
    }
}

/// Opens the monitoring dashboard of a connection.
pub fn open(conn: &str) {
    let existing = menu::find_tab(|t| t.kind() == "monitor" && t.conn_id().as_deref() == Some(conn));
    if let Some(t) = existing {
        return menu::activate_tab(&t.id());
    }
    menu::add_tab(MonitorTab::new(conn), true);
}

/// The history line: connections and queries per second over time.
#[derive(Default)]
struct Line {
    points: Vec<(f64, Option<f64>)>,
}

pub struct MonitorTab {
    id: String,
    conn: String,
    root: Rid,
    grids: RefCell<HashMap<&'static str, Rc<Grid>>>,
    line: Rc<RefCell<Line>>,
    /// the dashboard's own connection (reused between refreshes)
    client: Arc<Mutex<Option<Client>>>,
    timer: Cell<Rid>,
    visible: Cell<bool>,
    busy: Cell<bool>,
    built: Cell<bool>,
    every: Cell<f64>,
    /// the last query counter and when it was read (for QPS)
    last: RefCell<Option<(f64, Instant)>>,
    refreshes: Cell<u64>,
}

impl MonitorTab {
    pub fn new(conn: &str) -> Rc<MonitorTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0" Slot.Fill="1"/>"#);
        let t = Rc::new(MonitorTab {
            id: format!("monitor-{}", records::uuid()),
            conn: conn.into(),
            root,
            grids: RefCell::new(HashMap::new()),
            line: Rc::new(RefCell::new(Line::default())),
            client: Arc::new(Mutex::new(None)),
            timer: Cell::new(R_INVALID_ID),
            visible: Cell::new(false),
            busy: Cell::new(false),
            built: Cell::new(false),
            every: Cell::new(0.0),
            last: RefCell::new(None),
            refreshes: Cell::new(0),
        });
        TABS.with(|m| m.borrow_mut().insert(t.id.clone(), t.clone()));
        t.build();
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn build(self: &Rc<Self>) {
        ui::clear(self.root);
        self.grids.borrow_mut().clear();
        self.built.set(false);
        if !menu::is_connected(&self.conn) {
            let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
            ui::add_xml(self.root, &format!(r#"<VBox Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"><Label Text="{}" TextSize="15" Slot.HAlign="Center"/><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqlmon.connect:{}" Slot.HAlign="Center"/></VBox>"#, esc(&name), self.id));
            return;
        }
        let id = &self.id;
        let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
        let refresh: Vec<&str> = REFRESH.iter().map(|r| r.0).collect();
        let card = |n: &str, label: &str| format!(r#"<Border Class="card" Padding="10" MinWidth="150"><VBox Spacing="2"><Label Class="dim" Text="{label}"/><Label Name="sqlmon.{n}" Text="…" TextSize="16" Wrap="true" MaxWidth="320"/></VBox></Border>"#);
        let section = |n: &str, title: &str| format!(r#"<Label Text="{title}" TextSize="14"/><Label Name="sqlmon.{n}na" Class="muted" Text="" Wrap="true" Visibility="Collapsed"/><Custom Name="sqlmon.{n}" Clip="true" Height="190"/>"#);
        let xml = format!(
            r#"<ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Monitoring · {}" TextSize="16" Slot.VAlign="Center"/>{}<Button Text="&#xf021; Refresh" OnClicked="sqlmon.refresh:{id}"/>
    <HBox Spacing="4"><Label Class="dim" Text="Slow after (s)" Slot.VAlign="Center"/><TextInput Name="sqlmon.slow" Text="5" Width="50"/></HBox>
    <HBox Spacing="4"><Label Class="dim" Text="Top" Slot.VAlign="Center"/><TextInput Name="sqlmon.top" Text="20" Width="50"/></HBox>
    <Label Name="sqlmon.at" Class="muted" Text="" Slot.VAlign="Center"/></WrapBox>
  <WrapBox Spacing="8">{}{}{}{}{}</WrapBox>
  <Label Class="dim" Text="Connections (line) and queries per second (dots) since the tab opened"/>
  <Custom Name="sqlmon.line" Height="64"/>
  <Label Text="Running queries" TextSize="14"/>
  <VBox Name="sqlmon.running" Spacing="4"/>
  <Label Text="Blocking" TextSize="14"/>
  <VBox Name="sqlmon.chains" Spacing="2"/>
  {}{}{}{}
</VBox></ScrollBox>"#,
            esc(&name),
            kit::combo_xml("sqlmon.every", &refresh, 0, ""),
            card("version", "Server"),
            card("uptime", "Uptime"),
            card("conns", "Connections"),
            card("qps", "Queries / s"),
            card("cache", "Cache hit ratio"),
            section("locks", "Waiting sessions"),
            section("sessions", "Sessions by state, user and database"),
            section("tables", "Largest tables"),
            section("indexes", "Largest indexes"),
        );
        ui::add_xml(self.root, &xml);
        for n in ["locks", "sessions", "tables", "indexes"] {
            let g = Grid::new(self.w(&format!("sqlmon.{n}")), Hooks::default());
            g.set_empty_text("Loading…");
            self.grids.borrow_mut().insert(n, g);
        }
        let line = self.w("sqlmon.line");
        let data = Rc::into_raw(self.line.clone()) as *mut c_void;
        unsafe {
            Rcustom_set_paint_callback(line, Some(paint_line), data);
            Rwidget_set_destroy_callback(line, Some(drop_line), data);
        }
        let tid = self.id.clone();
        kit::on_combo(self.w("sqlmon.every"), move |i| {
            if let Some(t) = tab(&tid) {
                t.every.set(REFRESH.get(i.max(0) as usize).map(|r| r.1).unwrap_or(0.0));
                t.timer_on();
            }
        });
        self.built.set(true);
    }

    fn timer_on(&self) {
        let old = self.timer.replace(R_INVALID_ID);
        if old != R_INVALID_ID {
            crate::rt::cancel(old);
        }
        let every = self.every.get();
        if every > 0.0 && self.visible.get() {
            let tid = self.id.clone();
            self.timer.set(rt::every(every, move || {
                tab(&tid).map(|t| {
                    t.refresh(false);
                    true
                }) == Some(true)
            }));
        }
    }

    fn top(&self) -> usize {
        kit::text_of(self.root, "sqlmon.top").trim().parse::<usize>().unwrap_or(20).clamp(1, 500)
    }

    /// Reads a snapshot on the dashboard's connection. `full`: also the sizes (they are read every 6th time
    /// otherwise, they cost more).
    fn refresh(self: &Rc<Self>, full: bool) {
        if !menu::is_connected(&self.conn) {
            if self.built.get() {
                self.build();
            }
            return;
        }
        if !self.built.get() {
            self.build();
        }
        if self.busy.replace(true) {
            return;
        }
        let n = self.refreshes.get();
        self.refreshes.set(n + 1);
        let sizes = full || n % 6 == 0;
        let (conn, slot, id, top) = (self.conn.clone(), self.client.clone(), self.id.clone(), self.top());
        kit::bg(
            move || -> Result<(Kind, Snapshot), String> {
                let live = manager::live(&conn).map_err(|e| e.message)?;
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                if guard.as_ref().is_none_or(|c| c.dead()) {
                    *guard = Some(manager::temp(&conn, None).map_err(|e| e.message)?);
                }
                let c = guard.clone().ok_or("no connection")?;
                drop(guard);
                Ok((live.kind, stats::snapshot(&c, live.kind, top, sizes)))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                t.busy.set(false);
                match r {
                    Ok((kind, s)) => t.show(kind, s),
                    Err(e) => ui::set_text(t.w("sqlmon.at"), &e),
                }
            },
        );
    }

    fn show(&self, kind: Kind, s: Snapshot) {
        let na = |what: &str| format!("Not available for {}{}", kind.label(), if what.is_empty() { String::new() } else { format!(": {what}") });
        ui::set_text(self.w("sqlmon.at"), &format!("Read at {}", records::when(records::now_ms())));
        // overview
        match &s.overview {
            Ok(o) => {
                ui::set_text(self.w("sqlmon.version"), &kit::one_line(&o.version, 60));
                ui::set_text(self.w("sqlmon.uptime"), &o.uptime.map(|u| uptime(u as u64)).unwrap_or_else(|| "not available".into()));
                ui::set_text(self.w("sqlmon.conns"), &match (o.connections, o.max_connections) {
                    (Some(c), Some(m)) => format!("{} of {}", c as u64, m as u64),
                    (Some(c), None) => format!("{}", c as u64),
                    _ => "not available".into(),
                });
                ui::set_text(self.w("sqlmon.cache"), &o.cache_hit.map(|h| format!("{:.2} %", h * 100.0)).unwrap_or_else(|| "not available".into()));
                let now = Instant::now();
                let qps = match (o.queries, *self.last.borrow()) {
                    (Some(q), Some((p, at))) if q >= p => Some((q - p) / now.duration_since(at).as_secs_f64().max(0.001)),
                    _ => None,
                };
                *self.last.borrow_mut() = o.queries.map(|q| (q, now));
                ui::set_text(self.w("sqlmon.qps"), &match (o.queries, qps) {
                    (_, Some(q)) => format!("{q:.1}{}", if s.tps { " transactions" } else { "" }),
                    (Some(_), None) => "… (needs two readings)".into(),
                    _ => "not available".into(),
                });
                if let Some(c) = o.connections {
                    let mut l = self.line.borrow_mut();
                    l.points.push((c, qps));
                    if l.points.len() > HISTORY {
                        l.points.remove(0);
                    }
                }
                unsafe { Rwidget_invalidate(self.w("sqlmon.line")) };
            }
            Err(e) => ui::set_text(self.w("sqlmon.version"), e),
        }
        // running queries, slow ones red
        let slow = kit::text_of(self.root, "sqlmon.slow").trim().parse::<f64>().unwrap_or(5.0) * 1000.0;
        let box_ = self.w("sqlmon.running");
        ui::clear(box_);
        let can_kill = stats::kill_sql(kind, "1", true).is_some() || stats::kill_sql(kind, "x", true).is_some();
        let xml = match &s.running {
            Part::NotAvailable => format!(r#"<Label Class="muted" Text="{}"/>"#, esc(&na(""))),
            Part::Failed(e) => format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(&na(e))),
            Part::Rows(r) => {
                let list = stats::shape_running(r);
                let mut x = String::new();
                if list.is_empty() {
                    x.push_str(r#"<Label Class="muted" Text="Nothing runs right now."/>"#);
                }
                for q in list.iter().take(200) {
                    let is_slow = q.ms.is_some_and(|m| m >= slow);
                    let kill = if can_kill {
                        format!(
                            r#"<Button Text="Cancel" Tooltip="Stop the statement" OnClicked="sqlmon.cancel:{}|{}"/>{}"#,
                            self.id,
                            esc(&q.id),
                            if stats::kill_sql(kind, &q.id, false).is_some() { format!(r#"<Button Text="Kill" Class="danger" Tooltip="End the session" OnClicked="sqlmon.kill:{}|{}"/>"#, self.id, esc(&q.id)) } else { String::new() }
                        )
                    } else {
                        String::new()
                    };
                    x.push_str(&format!(
                        r#"<Border Class="card" Padding="6"><VBox Spacing="2"><WrapBox Spacing="8"><Label Class="{}" Text="{}" MinWidth="80" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/>{kill}</WrapBox><Label Class="mono" Text="{}" Wrap="true" Selectable="true"/></VBox></Border>"#,
                        if is_slow { "bad" } else { "" },
                        esc(&q.ms.map(|m| kit::format_ms(m.max(0.0) as u64)).unwrap_or_else(|| "?".into())),
                        esc(&format!("#{} · {}{} · {}{}", q.id, q.user, if q.db.is_empty() { String::new() } else { format!("@{}", q.db) }, q.state, if q.wait.is_empty() { String::new() } else { format!(" · waits {}", q.wait) })),
                        esc(&kit::one_line(&q.query, 600))
                    ));
                }
                x
            }
        };
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        // blocking
        let chains = self.w("sqlmon.chains");
        ui::clear(chains);
        let cx = match s.locks.rows() {
            Some(r) => {
                let ch = stats::chains(&stats::shape_locks(r));
                if ch.is_empty() {
                    r#"<Label Class="muted" Text="No session waits for another."/>"#.to_string()
                } else {
                    ch.iter().map(|c| format!(r#"<Label Class="bad" Text="{}" Wrap="true"/>"#, esc(&format!("{c}   (the first blocks the next)")))).collect()
                }
            }
            None => String::new(),
        };
        ui::add_xml(chains, &format!(r#"<VBox Spacing="2">{cx}</VBox>"#));
        self.grid_part("locks", &s.locks, &["waiting", "blocked by", "user", "query", "waiting for"], &na, |row| {
            let mut v = row.to_vec();
            if let Some(ms) = row.get(4).and_then(|v| v.full_text().parse::<f64>().ok()) {
                v[4] = Value::Text(kit::format_ms(ms.max(0.0) as u64));
            }
            v
        });
        self.grid_part("sessions", &s.sessions, &["state", "user", "database", "sessions"], &na, |r| r.to_vec());
        let bytes = |v: &Value| v.full_text().parse::<f64>().ok().map(|b| Value::Text(kit::bytes(b.max(0.0) as u64))).unwrap_or(Value::Null);
        if !matches!(s.tables, Part::NotAvailable) || self.refreshes.get() <= 1 {
            self.grid_part("tables", &s.tables, &["schema", "table", "total", "data", "indexes", "rows (estimate)"], &na, |r| {
                let mut v = r.to_vec();
                for i in 2..5 {
                    if let Some(x) = r.get(i) {
                        v[i] = bytes(x);
                    }
                }
                v
            });
            self.grid_part("indexes", &s.indexes, &["schema", "table", "index", "size", "scans"], &na, |r| {
                let mut v = r.to_vec();
                if let Some(x) = r.get(3) {
                    v[3] = bytes(x);
                }
                v
            });
        }
    }

    fn grid_part(&self, name: &str, part: &Part, cols: &[&str], na: &dyn Fn(&str) -> String, map: impl Fn(&[Value]) -> Vec<Value>) {
        let Some(g) = self.grids.borrow().get(name).cloned() else { return };
        let label = self.w(&format!("sqlmon.{name}na"));
        let text = match part {
            Part::NotAvailable => Some(na("")),
            Part::Failed(e) => Some(na(e)),
            Part::Rows(_) => None,
        };
        ui::visible(label, text.is_some());
        ui::visible(g.widget, text.is_none());
        if let Some(t) = text {
            ui::set_text(label, &t);
            return;
        }
        let Some(r) = part.rows() else { return };
        let columns: Vec<Col> = cols.iter().map(|c| Col { name: c.to_string(), ..Default::default() }).collect();
        let rows: Vec<Vec<Value>> = r.rows.iter().map(|row| {
            let mut v = map(row);
            v.resize(cols.len(), Value::Null);
            v
        }).collect();
        g.set_data(columns, rows, None, true);
        g.set_empty_text(if name == "locks" { "No session waits." } else { "Nothing." });
    }

    fn kill(self: &Rc<Self>, pid: &str, cancel: bool) {
        let what = if cancel { format!("Stop the statement of session {pid}?") } else { format!("End session {pid}? Its open transaction is rolled back.") };
        if !kit::confirm_action(if cancel { "Cancel query" } else { "Kill session" }, &what, if cancel { "Cancel query" } else { "Kill session" }, !cancel) {
            return;
        }
        let (conn, pid2) = (self.conn.clone(), pid.to_string());
        let r = kit::wait(move || -> Result<(), String> {
            let live = manager::live(&conn).map_err(|e| e.message)?;
            // the dialect's own statement where it has one, else the dashboard's
            if let (Ok(n), true) = (pid2.parse::<i64>(), live.dialect().kill_sql(1, cancel).is_some()) {
                return manager::kill_session(&conn, n, cancel).map_err(|e| e.message);
            }
            let sql = stats::kill_sql(live.kind, &pid2, cancel).ok_or("Not available for this database.")?;
            let (_, c) = manager::main(&conn, None).map_err(|e| e.message)?;
            c.exec(&sql, &[]).map(|_| ()).map_err(|e| e.message)
        });
        match r {
            Ok(()) => {
                crate::views::toast(&if cancel { format!("Asked session {pid} to stop its statement") } else { format!("Session {pid} was killed") });
                let t = self.clone();
                rt::later(0.4, move || t.refresh(false));
            }
            Err(e) => crate::views::toast_error(&e),
        }
    }
}

fn uptime(s: u64) -> String {
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{m} min {} s", s % 60)
    }
}

unsafe extern "C" fn paint_line(_w: Rid, p: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let line = &*(data as *const RefCell<Line>);
    let l = line.borrow();
    let (a, d, sep) = (kit::theme(R_COLOR_ACCENT), kit::theme(R_COLOR_TEXT_DISABLED), kit::theme(R_COLOR_SEPARATOR));
    Rdraw_rect(p, 0.0, height - 1.0, width, 1.0, 0.0, sep.0, sep.1, sep.2, sep.3);
    if l.points.len() < 2 {
        return;
    }
    let n = l.points.len();
    let x = |i: usize| 4.0 + (width - 8.0) * i as f32 / (HISTORY - 1) as f32;
    let cmax = l.points.iter().map(|p| p.0).fold(1.0, f64::max);
    let qmax = l.points.iter().filter_map(|p| p.1).fold(0.001, f64::max);
    let y = |v: f64, max: f64| (height - 6.0) - ((height - 12.0) as f64 * (v / max)) as f32;
    for i in 1..n {
        Rdraw_line(p, x(i - 1), y(l.points[i - 1].0, cmax), x(i), y(l.points[i].0, cmax), 2.0, a.0, a.1, a.2, a.3);
    }
    for (i, pt) in l.points.iter().enumerate() {
        if let Some(q) = pt.1 {
            Rdraw_circle(p, x(i), y(q, qmax), 2.0, d.0, d.1, d.2, d.3);
        }
    }
}

unsafe extern "C" fn drop_line(_w: Rid, data: *mut c_void) {
    drop(Rc::from_raw(data as *const RefCell<Line>));
}

impl Tab for MonitorTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "monitor"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Monitoring".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.visible.set(true);
        if let Some(t) = tab(&self.id) {
            t.refresh(false);
        }
        self.timer_on();
    }
    fn hide(&self) {
        self.visible.set(false);
        self.timer_on();
    }
    fn close(&self) -> bool {
        self.visible.set(false);
        self.timer_on();
        if let Some(c) = self.client.lock().unwrap_or_else(|e| e.into_inner()).take() {
            c.close();
        }
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if self.visible.get() && !menu::is_connected(&self.conn) {
            if let Some(t) = tab(&self.id) {
                t.build();
            }
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (sqlui::selftest): the dashboard of the throwaway SQLite database, read once (most parts say
/// "not available"), with a fake history line.
pub fn selftest(conn: &str) {
    let t = MonitorTab::new(conn);
    menu::add_tab(t.clone(), true);
    let c2 = conn.to_string();
    let r = kit::wait(move || {
        let live = manager::live(&c2).ok()?;
        let (_, c) = manager::main(&c2, None).ok()?;
        Some((live.kind, stats::snapshot(&c, live.kind, 10, true)))
    });
    match r {
        Some((kind, s)) => {
            if !matches!(s.running, Part::NotAvailable) {
                eprintln!("sql selftest: monitor: SQLite should have no running queries part");
            }
            t.line.borrow_mut().points = vec![(1.0, None), (2.0, Some(3.0)), (1.0, Some(5.0))];
            t.show(kind, s);
        }
        None => eprintln!("sql selftest: monitor: no snapshot"),
    }
}
