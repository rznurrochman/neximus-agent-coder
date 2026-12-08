//! The server monitor of a connection, refreshed while it is in front (2 s by default) on a connection of its own.
//! Redis: INFO (memory, clients, operations per second, hit rate, network, keyspace), SLOWLOG and CLIENT LIST.
//! MongoDB: serverStatus (connections, operations per second by kind, memory, network) and currentOp. Small lines
//! show the last minutes of the busiest numbers.
use super::{grid, micros, selected_index, uptime, w};
use crate::rt;
use crate::ui;
use crate::views::nosql as menu;
use crate::views::nosql::nscore::bson::{Bson, Doc};
use crate::views::nosql::nscore::ejson::{self, Mode};
use crate::views::nosql::nscore::mongo::Mongo;
use crate::views::nosql::nscore::records::{Kind, NoConn};
use crate::views::nosql::nscore::redis::{self, Redis, SlowEntry, Stats};
use crate::views::nosql::nscore::resp::Reply;
use crate::views::nosql::nscore::Res;
use crate::views::sql::sqlcore::Value;
use crate::views::sql::sqlui::grid::Grid;
use crate::views::sql::sqlui::kit;
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const REFRESH: [(&str, f64); 5] = [("Every 2 s", 2.0), ("Every 5 s", 5.0), ("Every 10 s", 10.0), ("Every 30 s", 30.0), ("Paused", 0.0)];
const POINTS: usize = 90;

enum Client {
    Redis(Redis),
    Mongo(Mongo),
}

enum Snap {
    Redis { info: String, slow: Vec<SlowEntry>, clients: Vec<Vec<(String, String)>> },
    Mongo { status: Doc, ops: Vec<Doc>, ops_error: Option<String> },
}

#[derive(Default)]
struct St {
    conn: String,
    kind: Option<Kind>,
    gen: u64,
    timer: Option<Rid>,
    visible: bool,
    busy: bool,
    every: f64,
    client: Option<Arc<Mutex<Option<Client>>>>,
    lines: HashMap<&'static str, Vec<f64>>,
    /// MongoDB counters of the last reading (total operations, by kind, network in / out) and when
    last: Option<(Instant, HashMap<String, f64>)>,
    grids: HashMap<&'static str, std::rc::Rc<Grid>>,
    clients: Vec<Vec<(String, String)>>,
    ops: Vec<Doc>,
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St { every: 2.0, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

pub fn init() {
    rt::on("nsmon.refresh", refresh);
    rt::on("nsmon.slow-reset", slow_reset);
    rt::on("nsmon.kill", kill);
}

fn card(id: &str, label: &str, plot: bool) -> String {
    format!(
        r#"<Border Class="card" Padding="10" Width="200"><VBox Spacing="2"><Label Class="dim" Text="{label}"/><Label Name="nsmon.v.{id}" Text="…" TextSize="17"/><Label Name="nsmon.s.{id}" Class="muted" Text="" Wrap="true"/>{}</VBox></Border>"#,
        if plot { format!(r#"<Plot Name="nsmon.p.{id}" Height="40"/>"#) } else { String::new() }
    )
}

pub fn build(host: Rid, c: &NoConn) {
    stop();
    st(|s| {
        s.conn = c.id.clone();
        s.kind = Some(c.kind);
        s.gen += 1;
        s.lines.clear();
        s.last = None;
        s.grids.clear();
        s.client = Some(Arc::new(Mutex::new(None)));
    });
    let every = st(|s| s.every);
    let refresh: Vec<&str> = REFRESH.iter().map(|r| r.0).collect();
    let idx = REFRESH.iter().position(|r| r.1 == every).unwrap_or(0);
    let (cards, parts, plots): (String, String, Vec<&str>) = match c.kind {
        Kind::Redis => (
            [card("server", "Server", false), card("uptime", "Uptime", false), card("ops", "Operations / s", true), card("mem", "Memory", true), card("clients", "Clients", true), card("hits", "Hit rate", false), card("net", "Network", false), card("keys", "Keys", false)].concat(),
            r#"<Label Text="Keyspace" TextSize="14"/><Custom Name="nsmon.keyspace" Clip="true" Height="130"/>
<WrapBox Spacing="8"><Label Text="Slow log" TextSize="14" Slot.VAlign="Center"/><Label Class="muted" Text="(SLOWLOG GET: commands slower than slowlog-log-slower-than)" Slot.VAlign="Center"/><Button Text="Reset…" Style="Flat" OnClicked="nsmon.slow-reset"/></WrapBox>
<Custom Name="nsmon.slow" Clip="true" Height="200"/>
<WrapBox Spacing="8"><Label Text="Clients" TextSize="14" Slot.VAlign="Center"/><Label Class="muted" Text="(CLIENT LIST)" Slot.VAlign="Center"/><Button Text="Kill client…" Class="danger" OnClicked="nsmon.kill"/></WrapBox>
<Custom Name="nsmon.clients" Clip="true" Height="220"/>"#
                .to_string(),
            vec!["ops", "mem", "clients"],
        ),
        Kind::Mongo => (
            [card("server", "Server", false), card("uptime", "Uptime", false), card("ops", "Operations / s", true), card("conns", "Connections", true), card("mem", "Memory (resident)", true), card("kinds", "By kind / s", false), card("net", "Network", false)].concat(),
            r#"<WrapBox Spacing="8"><Label Text="Running operations" TextSize="14" Slot.VAlign="Center"/><Label Class="muted" Text="(currentOp, active)" Slot.VAlign="Center"/><Button Text="Kill operation…" Class="danger" OnClicked="nsmon.kill"/></WrapBox>
<Custom Name="nsmon.ops" Clip="true" Height="260"/>"#
                .to_string(),
            vec!["ops", "conns", "mem"],
        ),
    };
    let xml = format!(
        r#"<ScrollBox Name="nsmon.root" Slot.Fill="1"><VBox Spacing="8" Slot.Padding="10">
  <WrapBox Spacing="8"><Label Text="Server monitor" TextSize="16" Slot.VAlign="Center"/>{}<Button Text="&#xf021; Refresh" OnClicked="nsmon.refresh"/><Label Name="nsmon.at" Class="muted" Text="" Slot.VAlign="Center" Wrap="true"/></WrapBox>
  <WrapBox Spacing="8">{cards}</WrapBox>
  {parts}
</VBox></ScrollBox>"#,
        kit::combo_xml("nsmon.every", &refresh, idx, r#"Width="120""#),
    );
    ui::add_xml(host, &xml);
    let (r, g, b, _) = kit::theme(R_COLOR_ACCENT);
    for p in plots {
        let plot = w(&format!("nsmon.p.{p}"));
        unsafe {
            let s = Rplot_add_series(plot, std::ptr::null());
            Rplot_set_series_color(plot, s, r, g, b, 1.0);
            Rplot_set_series_fill(plot, s, 0.2);
            Rplot_set_series_line(plot, s, R_PLOT_LINE_SOLID, 1.4);
            Rplot_set_legend(plot, R_PLOT_LEGEND_HIDDEN);
            Rplot_set_axis_visible(plot, R_PLOT_X, 0);
            Rplot_set_axis_visible(plot, R_PLOT_Y, 0);
            Rplot_set_axis_grid(plot, R_PLOT_X, 0);
            Rplot_set_axis_grid(plot, R_PLOT_Y, 0);
            Rplot_set_axis_locked(plot, R_PLOT_X, 1);
            Rplot_set_axis_locked(plot, R_PLOT_Y, 1);
        }
    }
    let names: &[&'static str] = match c.kind {
        Kind::Redis => &["keyspace", "slow", "clients"],
        Kind::Mongo => &["ops"],
    };
    for n in names {
        let g = grid(w(&format!("nsmon.{n}")), "Loading…");
        st(|s| s.grids.insert(n, g));
    }
    kit::on_combo(w("nsmon.every"), |i| {
        st(|s| s.every = REFRESH.get(i.max(0) as usize).map(|r| r.1).unwrap_or(2.0));
        restart();
    });
}

/// The tab is in front (and the menu shown): the timer runs.
pub fn visible(on: bool) {
    if st(|s| s.visible == on) {
        return;
    }
    st(|s| s.visible = on);
    restart();
}

fn restart() {
    if let Some(t) = st(|s| s.timer.take()) {
        rt::cancel(t);
    }
    let (on, every, built) = st(|s| (s.visible, s.every, !s.conn.is_empty()));
    if !on || !built {
        return;
    }
    refresh();
    if every > 0.0 {
        let gen = st(|s| s.gen);
        let t = rt::every(every, move || {
            if st(|s| s.gen != gen || !s.visible) {
                return false;
            }
            refresh();
            true
        });
        st(|s| s.timer = Some(t));
    }
}

/// The connection goes away: the timer stops and the monitor's own connection closes.
pub fn stop() {
    if let Some(t) = st(|s| s.timer.take()) {
        rt::cancel(t);
    }
    let client = st(|s| {
        s.gen += 1;
        s.conn.clear();
        s.visible = false;
        s.client.take()
    });
    if let Some(c) = client {
        std::thread::spawn(move || {
            if let Some(cl) = c.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                match cl {
                    Client::Redis(r) => r.close(),
                    Client::Mongo(m) => m.close(),
                }
            }
        });
    }
}

fn read(l: Arc<crate::views::nosql::nscore::manager::Live>, slot: Arc<Mutex<Option<Client>>>) -> Res<Snap> {
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    let dead = match g.as_ref() {
        None => true,
        Some(Client::Redis(r)) => r.dead(),
        Some(Client::Mongo(m)) => m.dead(),
    };
    if dead {
        *g = Some(match l.kind {
            Kind::Redis => Client::Redis(l.new_redis()?),
            Kind::Mongo => Client::Mongo(l.new_mongo()?),
        });
    }
    match g.as_mut() {
        Some(Client::Redis(r)) => {
            let replies = r.pipeline(&[vec![b"INFO".to_vec(), b"everything".to_vec()], vec![b"SLOWLOG".to_vec(), b"GET".to_vec(), b"50".to_vec()], vec![b"CLIENT".to_vec(), b"LIST".to_vec()]])?;
            let info = match &replies[0] {
                Reply::Error(_) => r.call(&["INFO"])?.text().unwrap_or_default(),
                x => x.text().unwrap_or_default(),
            };
            let slow = if replies[1].is_error() { Vec::new() } else { redis::parse_slowlog(&replies[1]) };
            let clients = if replies[2].is_error() { Vec::new() } else { redis::parse_client_list(&replies[2].text().unwrap_or_default()) };
            Ok(Snap::Redis { info, slow, clients })
        }
        Some(Client::Mongo(m)) => {
            let status = m.server_status()?;
            let (ops, ops_error) = match m.current_ops() {
                Ok(o) => (o, None),
                Err(e) => (Vec::new(), Some(e.message)),
            };
            Ok(Snap::Mongo { status, ops, ops_error })
        }
        None => Err(crate::views::nosql::nscore::io("no client")),
    }
}

fn refresh() {
    let (conn, gen, slot) = st(|s| (s.conn.clone(), s.gen, s.client.clone()));
    let Some(slot) = slot else { return };
    if conn.is_empty() || st(|s| std::mem::replace(&mut s.busy, true)) {
        return;
    }
    menu::with_live(
        &conn,
        move |l| read(l, slot),
        move |r| {
            st(|s| s.busy = false);
            if st(|s| s.gen) != gen || w("nsmon.root") == R_INVALID_ID {
                return;
            }
            match r {
                Ok(snap) => {
                    ui::set_text(w("nsmon.at"), &format!("Read at {}", crate::views::sql::sqlcore::records::when(crate::views::sql::sqlcore::records::now_ms())));
                    match snap {
                        Snap::Redis { info, slow, clients } => show_redis(&info, slow, clients),
                        Snap::Mongo { status, ops, ops_error } => show_mongo(&status, ops, ops_error),
                    }
                }
                Err(e) => ui::set_text(w("nsmon.at"), &e.message),
            }
        },
    );
}

fn set(id: &str, value: &str, sub: &str) {
    ui::set_text(w(&format!("nsmon.v.{id}")), value);
    ui::set_text(w(&format!("nsmon.s.{id}")), sub);
}

fn push(id: &'static str, v: f64) {
    let ys = st(|s| {
        let l = s.lines.entry(id).or_default();
        l.push(v);
        if l.len() > POINTS {
            l.remove(0);
        }
        l.clone()
    });
    let plot = w(&format!("nsmon.p.{id}"));
    if plot == R_INVALID_ID {
        return;
    }
    let max = ys.iter().cloned().fold(0.0f64, f64::max);
    unsafe {
        Rplot_set_series_data(plot, 0, std::ptr::null(), ys.as_ptr(), ys.len() as i32);
        Rplot_set_axis_range(plot, R_PLOT_X, 0.0, (ys.len().max(2) - 1) as f64);
        Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, if max <= 0.0 { 1.0 } else { max * 1.15 });
    }
}

fn grid_data(name: &str, head: &[&str], rows: Vec<Vec<Value>>, empty: &str) {
    if let Some(g) = st(|s| s.grids.get(name).cloned()) {
        super::set_rows(&g, head, rows);
        g.set_empty_text(empty);
    }
}

fn kbps(k: f64) -> String {
    if k >= 1024.0 { format!("{:.1} MB/s", k / 1024.0) } else { format!("{k:.1} KB/s") }
}

fn show_redis(info: &str, slow: Vec<SlowEntry>, clients: Vec<Vec<(String, String)>>) {
    let s: Stats = redis::stats(info);
    set("server", &format!("Redis {}", s.version), &format!("{} · {}", if s.role.is_empty() { "?" } else { &s.role }, if s.mode.is_empty() { "standalone" } else { &s.mode }));
    set("uptime", &uptime(s.uptime), "");
    set("ops", &format!("{:.0}", s.ops), &format!("{} commands since start", kit::count(s.commands.max(0) as u64)));
    push("ops", s.ops);
    let max = if s.max_memory > 0 { format!(" of {}", kit::bytes(s.max_memory as u64)) } else { String::new() };
    set("mem", &kit::bytes(s.used_memory.max(0) as u64), &format!("{max}{}peak {} · RSS {} · fragmentation {:.2}", if max.is_empty() { "" } else { " · " }, kit::bytes(s.peak_memory.max(0) as u64), kit::bytes(s.rss.max(0) as u64), s.frag));
    push("mem", s.used_memory as f64);
    set("clients", &s.clients.to_string(), &format!("{} blocked", s.blocked));
    push("clients", s.clients as f64);
    set("hits", &s.hit_rate().map(|h| format!("{:.1} %", h * 100.0)).unwrap_or_else(|| "—".into()), &format!("{} hits · {} misses", kit::count(s.hits.max(0) as u64), kit::count(s.misses.max(0) as u64)));
    set("net", &format!("▼ {}", kbps(s.net_in)), &format!("▲ {}", kbps(s.net_out)));
    let keys: i64 = s.keyspace.iter().map(|k| k.1).sum();
    set("keys", &kit::count(keys.max(0) as u64), &format!("{} expired · {} evicted", kit::count(s.expired.max(0) as u64), kit::count(s.evicted.max(0) as u64)));
    grid_data("keyspace", &["database", "keys", "with TTL"], s.keyspace.iter().map(|(d, k, e)| vec![Value::Text(format!("db{d}")), Value::Int(*k), Value::Int(*e)]).collect(), "No keys in any database.");
    grid_data(
        "slow",
        &["id", "when", "took", "command", "client"],
        slow.iter().map(|e| vec![Value::Int(e.id), Value::Text(crate::views::sql::sqlcore::records::when(e.at * 1000)), Value::Text(micros(e.micros)), Value::Text(kit::one_line(&e.command, 300)), Value::Text(format!("{}{}", e.client, if e.name.is_empty() { String::new() } else { format!(" ({})", e.name) }))]).collect(),
        "Nothing slow logged.",
    );
    let field = |c: &Vec<(String, String)>, k: &str| c.iter().find(|x| x.0 == k).map(|x| x.1.clone()).unwrap_or_default();
    let rows: Vec<Vec<Value>> = clients.iter().enumerate().map(|(i, c)| {
        let secs = |k: &str| field(c, k).parse::<i64>().map(|s| Value::Text(if s < 60 { format!("{s} s") } else { uptime(s) })).unwrap_or(Value::Null);
        vec![Value::Int(i as i64), Value::Text(field(c, "id")), Value::Text(field(c, "addr")), Value::Text(field(c, "name")), secs("age"), secs("idle"), Value::Text(field(c, "db")), Value::Text(field(c, "cmd")), Value::Text(field(c, "flags"))]
    }).collect();
    st(|s| s.clients = clients);
    grid_data("clients", &["#", "id", "address", "name", "age", "idle", "db", "last command", "flags"], rows, "CLIENT LIST is not allowed for this user.");
}

fn num(d: &Doc, path: &str) -> f64 {
    d.path(path).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn show_mongo(status: &Doc, ops: Vec<Doc>, ops_error: Option<String>) {
    set("server", &format!("MongoDB {}", status.str("version").unwrap_or("")), status.str("host").unwrap_or(""));
    set("uptime", &uptime(num(status, "uptime") as i64), status.str("process").unwrap_or(""));
    let cur = num(status, "connections.current");
    set("conns", &format!("{}", cur as i64), &format!("{} available", num(status, "connections.available") as i64));
    push("conns", cur);
    let res = num(status, "mem.resident");
    set("mem", &format!("{} MB", res as i64), &format!("virtual {} MB", num(status, "mem.virtual") as i64));
    push("mem", res);
    // per second: from the counters of the last reading
    let kinds = ["insert", "query", "update", "delete", "getmore", "command"];
    let mut now: HashMap<String, f64> = kinds.iter().map(|k| (k.to_string(), num(status, &format!("opcounters.{k}")))).collect();
    now.insert("in".into(), num(status, "network.bytesIn"));
    now.insert("out".into(), num(status, "network.bytesOut"));
    let at = Instant::now();
    let prev = st(|s| s.last.replace((at, now.clone())));
    match prev {
        Some((t0, before)) => {
            let dt = at.duration_since(t0).as_secs_f64().max(0.001);
            let rate = |k: &str| ((now.get(k).copied().unwrap_or(0.0) - before.get(k).copied().unwrap_or(0.0)) / dt).max(0.0);
            let total: f64 = kinds.iter().map(|k| rate(k)).sum();
            set("ops", &format!("{total:.0}"), "");
            push("ops", total);
            set("kinds", &format!("{:.0} reads", rate("query") + rate("getmore")), &kinds.iter().map(|k| format!("{k} {:.0}", rate(k))).collect::<Vec<_>>().join(" · "));
            set("net", &format!("▼ {}", kbps(rate("in") / 1024.0)), &format!("▲ {}", kbps(rate("out") / 1024.0)));
        }
        None => {
            set("ops", "…", "needs two readings");
            set("kinds", "…", "");
            set("net", "…", "");
        }
    }
    let rows: Vec<Vec<Value>> = ops.iter().enumerate().map(|(i, o)| {
        let what = o.doc("command").map(|c| ejson::write_doc(c, Mode::Shell, None)).or_else(|| o.doc("query").map(|c| ejson::write_doc(c, Mode::Shell, None))).unwrap_or_default();
        vec![
            Value::Int(i as i64),
            Value::Text(o.get("opid").map(|x| ejson::write(x, Mode::Shell, None)).unwrap_or_default()),
            Value::Text(o.str("op").unwrap_or("").to_string()),
            Value::Text(o.str("ns").unwrap_or("").to_string()),
            o.int("secs_running").map(Value::Int).unwrap_or(Value::Null),
            Value::Text(o.str("client").or(o.str("client_s")).unwrap_or("").to_string()),
            Value::Text(o.str("desc").unwrap_or("").to_string()),
            Value::Text(kit::one_line(&what, 400)),
        ]
    }).collect();
    st(|s| s.ops = ops);
    grid_data("ops", &["#", "opid", "op", "namespace", "seconds", "client", "thread", "command"], rows, &ops_error.map(|e| format!("currentOp is not available: {e}")).unwrap_or_else(|| "Nothing runs right now.".into()));
}

fn slow_reset() {
    let conn = st(|s| s.conn.clone());
    if !kit::confirm_action("Reset slow log", "Empty the server's slow log (SLOWLOG RESET)? Everyone using this server loses it.", "Reset", true) {
        return;
    }
    if !menu::may_write(&conn, "Reset the slow log?") {
        return;
    }
    let c = conn.clone();
    match kit::wait(move || crate::views::nosql::nscore::manager::live(&c).and_then(|l| l.redis(None, |r| r.call(&["SLOWLOG", "RESET"]).map(|_| ())))) {
        Ok(()) => {
            menu::toast("Slow log emptied");
            refresh();
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

fn kill() {
    let (conn, kind) = st(|s| (s.conn.clone(), s.kind));
    match kind {
        Some(Kind::Redis) => {
            let Some(g) = st(|s| s.grids.get("clients").cloned()) else { return };
            let Some(i) = selected_index(&g) else {
                menu::toast_error("Select a client first.");
                return;
            };
            let Some(c) = st(|s| s.clients.get(i).cloned()) else { return };
            let id = c.iter().find(|x| x.0 == "id").map(|x| x.1.clone()).unwrap_or_default();
            let addr = c.iter().find(|x| x.0 == "addr").map(|x| x.1.clone()).unwrap_or_default();
            if !kit::confirm_action("Kill client", &format!("Close the connection of client {id} ({addr})? Its program sees the connection drop."), "Kill client", true) {
                return;
            }
            if !menu::may_write(&conn, "Kill the client?") {
                return;
            }
            let c2 = conn.clone();
            match kit::wait(move || crate::views::nosql::nscore::manager::live(&c2).and_then(|l| l.redis(None, |r| r.call(&["CLIENT", "KILL", "ID", &id]).map(|_| ())))) {
                Ok(()) => {
                    menu::toast("Client killed");
                    refresh();
                }
                Err(e) => menu::toast_error(&e.message),
            }
        }
        Some(Kind::Mongo) => {
            let Some(g) = st(|s| s.grids.get("ops").cloned()) else { return };
            let Some(i) = selected_index(&g) else {
                menu::toast_error("Select an operation first.");
                return;
            };
            let Some(o) = st(|s| s.ops.get(i).cloned()) else { return };
            let Some(op) = o.get("opid").cloned() else { return };
            let label = ejson::write(&op, Mode::Shell, None);
            if !kit::confirm_action("Kill operation", &format!("Stop operation {label} ({} on {})?", o.str("op").unwrap_or(""), o.str("ns").unwrap_or("")), "Kill operation", true) {
                return;
            }
            if !menu::may_write(&conn, "Kill the operation?") {
                return;
            }
            let c2 = conn.clone();
            let op2: Bson = op;
            match kit::wait(move || crate::views::nosql::nscore::manager::live(&c2).and_then(|l| l.mongo(|m| m.kill_op(op2)))) {
                Ok(()) => {
                    menu::toast("Asked the operation to stop");
                    refresh();
                }
                Err(e) => menu::toast_error(&e.message),
            }
        }
        None => {}
    }
}
