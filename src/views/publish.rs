//! The Publish menu (Flows Studio), ported from legacy/public/js/publish.js: the flows on the left, the open flow as
//! a node graph (Raven NodeGraph) with its inspector, Run / Stop with the state of every node and its output, the
//! run history, import / export and the guide for an agent. The engine and the file formats are in src/publish/.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::app;
use crate::views::sort::{self, Mode};
use crate::rt;
use crate::ui::{self, esc};
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::Path;

#[path = "../publish/mod.rs"]
pub mod kit;

use kit::flow::{as_text, truthy};
use kit::nodes::{self, Kind, NodeType};
use kit::{engine, flow as kflow, io, manager as mgr, ssh};
use crate::views::tools::tools_core::lively;

/// The order the user gave the flows by dragging them (ids; the others follow by name).
const ORDER: &str = "publishFlowOrder";
/// "Sort:" of the flows (setting "sort.publish.flows"; Name A–Z by default, the dragged order is "Manual").
const SORT_KEY: &str = "publish.flows";
const SORT_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Manual];
const DRAG: &str = "publish-flow";

const GRID: f64 = 10.0;
pub const CRON_PRESETS: &[(&str, &str)] = &[
    ("*/5 * * * *", "Every 5 minutes"),
    ("*/15 * * * *", "Every 15 minutes"),
    ("0 * * * *", "Every hour"),
    ("0 2 * * *", "Every day at 02:00"),
    ("0 2 * * 1-5", "Weekdays at 02:00"),
    ("0 3 * * 0", "Sundays at 03:00"),
];
const TASK: &str = "write a Neximus Publish flow file `neximus-flows.json` in this project folder that publishes (deploys) this project. Look at the project first (build scripts, Dockerfile or compose file, existing deploy notes) to pick the nodes";
const AFTER: &str = "When you are done, check the file against the format in the guide, and tell me which settings I still have to fill in (server, folders, URLs).";

struct RunView {
    id: String,
    run: Value,
    live: bool,
}

#[derive(Clone, Default)]
struct PaletteTarget {
    after: Option<String>,
    port: Option<String>,
    at: Option<(f64, f64)>,
}

#[derive(Default)]
struct St {
    root: Rid,
    flow: Option<Value>,
    dirty: bool,
    gen: u64,
    selected: Vec<String>,
    undo: Vec<String>,
    redo: Vec<String>,
    snap_pending: bool,
    run_view: Option<RunView>,
    runs_open: bool,
    run_ids: Vec<String>,
    query: String,
    tab_output: bool,
    last_field: Option<(String, Rid, bool)>,
    // the graph: node handle <-> node id, pins, links
    nodes_by_handle: HashMap<i32, String>,
    handles: HashMap<String, i32>,
    outs: HashMap<i32, (String, String)>,
    ins: HashMap<i32, String>,
    links: HashMap<i32, String>,
    building: bool,
    cams: HashMap<String, (f32, f32, f32)>,
    tree_open: HashSet<String>,
    list_sig: String,
    finished_seen: HashSet<String>,
    dialog: Rid,
    palette_target: PaletteTarget,
    palette_pick: Option<String>,
    import_agents: Vec<(String, String, String)>,
    import_done: Option<(Vec<Value>, Vec<String>)>,
    server_choices: Vec<String>,
    vars: Vec<String>,
    out_shown: String,
    list_hidden: bool,
    /// below 700 px the list and the open flow take turns: `list_open` while the list is shown over a flow
    narrow: bool,
    list_open: bool,
    inspector_hidden: bool,
    browse: Option<Browse>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St { root: R_INVALID_ID, dialog: R_INVALID_ID, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    let root = st(|s| s.root);
    if root == R_INVALID_ID {
        return R_INVALID_ID;
    }
    ui::find(root, name)
}

/// Widgets of a dialog of this menu (they are not under the menu's root).
fn wd(name: &str) -> Rid {
    let d = st(|s| s.dialog);
    if d == R_INVALID_ID {
        return R_INVALID_ID;
    }
    ui::find(d, name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn rgb(hex: &str) -> (f32, f32, f32) {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f32 / 255.0;
    (p(0), p(2), p(4))
}

fn type_of(node: &Value) -> Option<&'static NodeType> {
    nodes::node_type(node["type"].as_str().unwrap_or(""))
}

fn flow_id() -> Option<String> {
    st(|s| s.flow.as_ref().and_then(|f| f["id"].as_str().map(String::from)))
}

fn node_by_id(id: &str) -> Option<Value> {
    st(|s| s.flow.as_ref().and_then(|f| f["nodes"].as_array()?.iter().find(|n| n["id"].as_str() == Some(id)).cloned()))
}

fn with_node(id: &str, f: impl FnOnce(&mut Value)) {
    st(|s| {
        if let Some(n) = s.flow.as_mut().and_then(|fl| fl["nodes"].as_array_mut()).and_then(|a| a.iter_mut().find(|n| n["id"].as_str() == Some(id))) {
            f(n);
        }
    });
}

fn visible_now() -> bool {
    app::with(|a| a.view == "publish")
}

fn ago(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let s = ((kflow::now_ms() - ms).max(0)) / 1000;
    if s < 60 {
        "just now".into()
    } else if s < 3600 {
        format!("{} min ago", s / 60)
    } else if s < 86400 {
        format!("{} h ago", s / 3600)
    } else {
        format!("{} days ago", s / 86400)
    }
}

fn duration(a: i64, b: Option<i64>) -> String {
    if a <= 0 {
        return String::new();
    }
    let s = ((b.unwrap_or_else(kflow::now_ms) - a).max(0) as f64 / 1000.0).round() as i64;
    if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// The class (or colour) of a run or node state.
fn state_look(state: &str) -> (&'static str, &'static str) {
    match state {
        "success" => ("good", ""),
        "failed" => ("bad", ""),
        "running" => ("", "#60a5fa"),
        _ => ("muted", ""),
    }
}

fn state_label(state: &str) -> &str {
    match state {
        "running" => "running",
        "success" => "succeeded",
        "failed" => "failed",
        "cancelled" => "cancelled",
        "skipped" => "skipped",
        "idle" => "not run",
        s => s,
    }
}

fn label_xml(look: (&str, &str), text: &str) -> String {
    let (class, color) = look;
    let attr = if color.is_empty() { format!("Class=\"{class}\"") } else { format!("Color=\"{color}\"") };
    format!(r#"<Label {attr} Text="{}"/>"#, esc(text))
}

// ---------- the flow list ----------

fn render_list() {
    let list = w("publish.flows");
    if list == R_INVALID_ID {
        return;
    }
    let q = st(|s| s.query.to_lowercase());
    let open = flow_id().unwrap_or_default();
    let flows = sorted_flows();
    let terms: Vec<&str> = q.split_whitespace().collect();
    let shown: Vec<&Value> = flows.iter().filter(|f| terms.iter().all(|t| f["name"].as_str().unwrap_or("").to_lowercase().contains(t))).collect();
    let cards: Vec<String> = shown
        .iter()
        .map(|f| {
            let id = f["id"].as_str().unwrap_or("");
            let live = mgr::live_of(id).map(|l| l.snapshot());
            let run = live.clone().or_else(|| mgr::last_run(id));
            let label = match (&live, &run) {
                (Some(l), _) => format!("running · {}", duration(l["startedAt"].as_i64().unwrap_or(0), None)),
                (None, Some(r)) => format!("{} · {}", r["state"].as_str().unwrap_or(""), ago(r["endedAt"].as_i64().or(r["startedAt"].as_i64()).unwrap_or(0))),
                _ => "never run".into(),
            };
            let state = run.as_ref().map(|r| r["state"].as_str().unwrap_or("").to_string()).unwrap_or_default();
            let active = truthy(&f["active"]);
            let triggers: String = mgr::triggers(f).iter().map(|t| nodes::node_type(t).map(|x| x.icon).unwrap_or("•")).collect::<Vec<_>>().join(" ");
            let count = f["nodes"].as_array().map(|a| a.len()).unwrap_or(0);
            let err = mgr::watch_error(id).map(|e| format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&e))).unwrap_or_default();
            format!(
                r#"<Border Name="publish.fc.{id}" Class="card{sel}" Padding="10,8"><HBox Spacing="8">
  <Overlay Slot.Fill="1"><VBox Spacing="4">
    <HBox Spacing="6"><Label Text="●" Color="{dot}" Slot.VAlign="Center"/><Label Name="publish.fn.{id}" Text="{name}" TextSize="14" Clip="true" Slot.Fill="1" Slot.VAlign="Center"/></HBox>
    <HBox Spacing="8"><Label Text="{trig}" Class="dim" Tooltip="Triggers"/><Label Class="muted" Text="{count} node{plural} · {atext}"/></HBox>
    {status}
    {err}
  </VBox><Button Name="publish.fo.{id}" Style="Flat" Opacity="0" OnClicked="publish.open:{id}" Tooltip="Open {name} · double-click to rename · drag to reorder · right-click for more"/></Overlay>
  <Button Text="{run_text}" Style="Flat" Metric.FontSize="15" Tooltip="{run_tip}" OnClicked="publish.run-flow:{id}" Slot.VAlign="Center"/>
</HBox></Border>"#,
                sel = if id == open { " selected" } else { "" },
                dot = if active { "#f97316" } else { "#64748b" },
                name = esc(f["name"].as_str().unwrap_or("")),
                atext = if active { "active" } else { "inactive" },
                trig = esc(if triggers.is_empty() { "no trigger" } else { &triggers }),
                plural = if count == 1 { "" } else { "s" },
                status = label_xml(if live.is_some() { state_look("running") } else { state_look(&state) }, &label),
                run_text = if live.is_some() { "\u{f04d}" } else { "\u{f04b}" },
                run_tip = if live.is_some() { "Stop this flow" } else { "Run this flow (its Manual trigger)" },
                id = esc(id),
            )
        })
        .collect();
    ui::set_text(w("publish.count"), &if flows.is_empty() { String::new() } else { flows.len().to_string() });
    let running = mgr::running_count();
    ui::set_text(w("publish.live"), &if running > 0 { format!("{running}▶") } else { String::new() });
    let sig = format!("{q}|{open}|{}|{}", flows.len(), cards.join(""));
    if st(|s| std::mem::replace(&mut s.list_sig, sig.clone())) == sig {
        return;
    }
    ui::clear(list);
    if flows.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="No flows yet. Click + New flow to build your first publish pipeline, or drop a flow file here."/>"#);
    }
    for c in &cards {
        ui::add_xml(list, c);
    }
    for f in &shown {
        let id = f["id"].as_str().unwrap_or("").to_string();
        let name = f["name"].as_str().unwrap_or("").to_string();
        let (i1, i2) = (id.clone(), id.clone());
        lively::Row::new()
            .drag(DRAG, &id, &format!("\u{f0c9}  {name}"))
            .item(ui::find(list, &format!("publish.fc.{id}")))
            .dbl(move || rename_flow_inline(&i1))
            .menu(move |x, y| flow_menu(&i2, x, y))
            .attach(ui::find(list, &format!("publish.fo.{id}")));
    }
}

/// The flows as the list shows them: by name, then in the order the user dragged them to.
fn sorted_flows() -> Vec<Value> {
    let mut flows = mgr::flows();
    let fid = |f: &Value| f["id"].as_str().unwrap_or("").to_string();
    let keys = sort::Keys::json("name")
        .used(move |f: &Value| mgr::last_run(f["id"].as_str().unwrap_or("")).and_then(|r| sort::time_of(&r["startedAt"])))
        .status(|f: &Value| if mgr::live_of(f["id"].as_str().unwrap_or("")).is_some() { "0 running".into() } else { "1".into() })
        .manual(ORDER, fid);
    sort::apply(&mut flows, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    flows
}

fn move_flow(id: String, before: Option<String>) {
    let shown: Vec<String> = sorted_flows().iter().filter_map(|f| f["id"].as_str().map(String::from)).collect();
    sort::dragged(SORT_KEY); // a dragged order: "Sort: Manual"
    lively::save_move(ORDER, &shown, &id, before.as_deref());
    st(|s| s.list_sig.clear());
    render_list();
}

fn rename_flow_inline(id: &str) {
    let Some(f) = mgr::get_flow(id) else { return };
    let current = f["name"].as_str().unwrap_or("").to_string();
    let id = id.to_string();
    lively::rename_label(w(&format!("publish.fn.{id}")), &current, move |name| rename_flow(&id, &name));
}

fn rename_flow(id: &str, name: &str) {
    let name: String = name.trim().chars().take(60).collect();
    if name.is_empty() {
        return;
    }
    if flow_id().as_deref() == Some(id) {
        st(|s| {
            if let Some(f) = s.flow.as_mut() {
                f["name"] = json!(name);
                s.dirty = true;
            }
        });
        ui::set_input_text(w("publish.name"), &name);
        flush_save();
    } else if let Some(mut f) = mgr::get_flow(id) {
        f["name"] = json!(name);
        mgr::update_flow(&f);
    }
    st(|s| s.list_sig.clear());
    render_list();
    crate::views::motion::toast_ok(&format!("Renamed to {name}"));
}

/// The right-click menu of a flow of the list (the same actions as the studio's bar).
fn flow_menu(id: &str, x: f32, y: f32) {
    let live = mgr::live_of(id).is_some();
    let e = esc(id);
    let a = |op: &str| format!("publish.row:{op}|{e}");
    let items: Vec<(&str, String)> = vec![
        ("Open", a("open")),
        (if live { "Stop" } else { "Run" }, a("run")),
        ("-", String::new()),
        ("Rename…", a("rename")),
        ("Duplicate", a("duplicate")),
        ("Export…", a("export")),
        ("-", String::new()),
        ("Delete", a("delete")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

/// Deletes a flow; Undo puts it back with its run history.
fn delete_flow_undo(id: &str) {
    let Some(f) = mgr::get_flow(id) else { return };
    let runs = engine::list_runs(id, 10_000);
    if flow_id().as_deref() == Some(id) {
        st(|s| s.dirty = false);
        close_flow();
    }
    mgr::delete_flow(id);
    let name = f["name"].as_str().unwrap_or("").to_string();
    st(|s| s.list_sig.clear());
    render_list();
    crate::views::motion::toast_undo(&format!("Flow {name} deleted"), move || {
        mgr::restore_flow(&f, &runs);
        st(|s| s.list_sig.clear());
        render_list();
        crate::views::motion::toast_ok(&format!("{name} is back"));
    });
}

/// A flow file dropped on the list (or on the import box): the import dialog opens with it, checked.
fn import_dropped(paths: Vec<String>) {
    let Some(p) = paths.first() else { return };
    match lively::read_text(p) {
        Ok(t) => open_import_with(Some(t)),
        Err(e) => crate::views::toast_error(&e),
    }
}

// ---------- opening, saving ----------

fn open_flow(id: &str) {
    flush_save();
    let Some(f) = mgr::get_flow(id) else {
        crate::views::toast_error("Flow not found.");
        return close_flow();
    };
    save_camera();
    st(|s| {
        s.flow = Some(f);
        s.selected.clear();
        s.undo.clear();
        s.redo.clear();
        s.run_view = None;
        s.tab_output = false;
    });
    if let Some(last) = mgr::last_run(id) {
        st(|s| s.finished_seen.insert(last["id"].as_str().unwrap_or("").to_string()));
    }
    let live = mgr::live_of(id).map(|l| l.snapshot());
    if let Some(run) = live.or_else(|| mgr::last_run(id)) {
        let live = run["state"] == "running";
        st(|s| s.run_view = Some(RunView { id: run["id"].as_str().unwrap_or("").to_string(), run, live }));
    }
    app::with(|a| a.store.set_setting("publishFlow", &json!(id)));
    st(|s| s.list_open = false);
    render();
    fit_layout();
    let cam = st(|s| s.cams.get(id).copied());
    let g = w("publish.graph");
    match cam {
        Some((x, y, z)) => unsafe { Rnode_graph_set_view(g, x, y, z) },
        None => {
            rt::later(0.05, move || unsafe { Rnode_graph_frame_all(g) });
        }
    }
}

fn close_flow() {
    save_camera();
    st(|s| {
        s.flow = None;
        s.run_view = None;
    });
    app::with(|a| a.store.set_setting("publishFlow", &json!("")));
    render();
    fit_layout();
}

/// The list and the studio side by side, or (phone) one of them: the list while no flow is open or while its
/// button (the menu icon of the studio's bar) shows it.
fn fit_layout() {
    if st(|s| s.root) == R_INVALID_ID {
        return;
    }
    let (narrow, list_open, hidden, has) = st(|s| (s.narrow, s.list_open, s.list_hidden, s.flow.is_some()));
    if narrow {
        let list = !has || list_open;
        ui::visible(w("publish.side"), list);
        ui::visible(w("publish.main"), !list);
    } else {
        ui::visible(w("publish.side"), !hidden);
        ui::visible(w("publish.main"), true);
    }
}

fn save_camera() {
    let Some(id) = flow_id() else { return };
    let g = w("publish.graph");
    let (mut x, mut y, mut z) = (0.0, 0.0, 1.0);
    unsafe { Rnode_graph_get_view(g, &mut x, &mut y, &mut z) };
    st(|s| s.cams.insert(id, (x, y, z)));
}

fn mark_dirty() {
    let gen = st(|s| {
        s.dirty = true;
        s.gen += 1;
        s.gen
    });
    render_save_state();
    rt::later(0.7, move || {
        if st(|s| s.gen) == gen {
            flush_save();
        }
    });
}

fn flush_save() {
    let Some(f) = st(|s| if s.dirty { s.flow.clone() } else { None }) else { return };
    st(|s| s.dirty = false);
    match mgr::update_flow(&f) {
        Some(saved) => {
            // the store keeps node names unique and drops wires it cannot use
            let rebuild = st(|s| {
                let mut rebuild = false;
                let Some(local) = s.flow.as_mut() else { return false };
                if local["id"] != saved["id"] {
                    return false;
                }
                for n in saved["nodes"].as_array().cloned().unwrap_or_default() {
                    if let Some(l) = local["nodes"].as_array_mut().and_then(|a| a.iter_mut().find(|x| x["id"] == n["id"])) {
                        if l["name"] != n["name"] {
                            l["name"] = n["name"].clone();
                            rebuild = true;
                        }
                    }
                }
                if saved["edges"].as_array().map(|a| a.len()) != local["edges"].as_array().map(|a| a.len()) {
                    local["edges"] = saved["edges"].clone();
                    rebuild = true;
                }
                local["updatedAt"] = saved["updatedAt"].clone();
                rebuild
            });
            if rebuild {
                build_graph();
            }
        }
        None => {
            crate::views::toast_error("Could not save the flow: it was deleted.");
        }
    }
    render_save_state();
    render_list();
}

fn render_save_state() {
    let (has, dirty) = st(|s| (s.flow.is_some(), s.dirty));
    ui::set_text(w("publish.save"), if dirty { "unsaved" } else if has { "saved" } else { "" });
}

// ---------- undo ----------

fn snapshot() {
    st(|s| {
        if let Some(f) = &s.flow {
            s.undo.push(json!({"nodes": f["nodes"], "edges": f["edges"]}).to_string());
            if s.undo.len() > 60 {
                s.undo.remove(0);
            }
            s.redo.clear();
        }
    });
    render_toolbar();
}

/// One snapshot for the changes of one gesture (a drag moves several nodes, each with its own callback).
fn snapshot_once() {
    if st(|s| std::mem::replace(&mut s.snap_pending, true)) {
        return;
    }
    snapshot();
    rt::later(0.0, || st(|s| s.snap_pending = false));
}

fn restore(undo: bool) {
    let ok = st(|s| {
        let Some(f) = s.flow.as_mut() else { return false };
        let from = if undo { s.undo.pop() } else { s.redo.pop() };
        let Some(text) = from else { return false };
        let current = json!({"nodes": f["nodes"], "edges": f["edges"]}).to_string();
        if undo {
            s.redo.push(current);
        } else {
            s.undo.push(current);
        }
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        f["nodes"] = v["nodes"].clone();
        f["edges"] = v["edges"].clone();
        let ids: HashSet<String> = f["nodes"].as_array().map(|a| a.iter().filter_map(|n| n["id"].as_str().map(String::from)).collect()).unwrap_or_default();
        s.selected.retain(|i| ids.contains(i));
        true
    });
    if ok {
        mark_dirty();
        build_graph();
        render_inspector();
        render_toolbar();
    }
}

// ---------- rendering ----------

fn render() {
    st(|s| s.list_sig.clear());
    render_list();
    let has = st(|s| s.flow.is_some());
    ui::visible(w("publish.studio"), has);
    ui::visible(w("publish.empty"), !has);
    if !has {
        return;
    }
    render_toolbar();
    build_graph();
    render_inspector();
    render_runs();
}

fn render_toolbar() {
    let Some(f) = st(|s| s.flow.clone()) else { return };
    let name = w("publish.name");
    if unsafe { Rwidget_is_focused(name) } == 0 && ui::input_text(name) != f["name"].as_str().unwrap_or("") {
        ui::set_input_text(name, f["name"].as_str().unwrap_or(""));
    }
    let active = truthy(&f["active"]);
    let cb = w("publish.active");
    unsafe { Rcheckbox_set_checked(cb, active as i32) };
    ui::set_text(cb, if active { "Active" } else { "Inactive" });
    let live = mgr::live_of(f["id"].as_str().unwrap_or("")).is_some();
    let run = w("publish.run");
    ui::set_text(run, if live { "\u{f04d}  Stop" } else { "\u{f04b}  Run" });
    ui::set_attr(run, "Class", if live { "danger" } else { "" });
    ui::set_attr(run, "Tooltip", if live { "Cancel the running flow" } else { "Run the flow from its Manual trigger" });
    let (undo, redo, runs_open) = st(|s| (!s.undo.is_empty(), !s.redo.is_empty(), s.runs_open));
    unsafe {
        Rwidget_set_enabled(w("publish.undo"), undo as i32);
        Rwidget_set_enabled(w("publish.redo"), redo as i32);
    }
    ui::set_attr(w("publish.runs-toggle"), "Style", if runs_open { "Primary" } else { "Default" });
    render_save_state();
    render_banner();
}

fn render_banner() {
    let banner = w("publish.banner");
    let rv = st(|s| s.run_view.as_ref().map(|r| r.run.clone()));
    let Some(run) = rv else {
        ui::visible(banner, false);
        return;
    };
    ui::visible(banner, true);
    let state = run["state"].as_str().unwrap_or("");
    let (class, _) = state_look(state);
    let l = w("publish.banner-state");
    ui::set_text(l, state);
    ui::set_attr(l, "Class", class);
    ui::visible(l, state != "running");
    ui::visible(w("publish.banner-running"), state == "running");
    let trig = match run["trigger"]["type"].as_str().unwrap_or("") {
        "manual" => "Manual run",
        "schedule" => "Scheduled run",
        _ => "File change run",
    };
    let started = run["startedAt"].as_i64().unwrap_or(0);
    let release = run["vars"]["release"]["name"].as_str().map(|r| format!(" · release {r}")).unwrap_or_default();
    ui::set_text(w("publish.banner-text"), &format!("{trig} · {} · {}{release}", kflow::local_stamp(started), duration(started, run["endedAt"].as_i64())));
    let err = match run["error"].as_str() {
        Some(e) => e.to_string(),
        None if truthy(&run["handled"]) => "a failure was handled by a ✗ wire".into(),
        None => String::new(),
    };
    let el = w("publish.banner-error");
    ui::set_text(el, &err);
    ui::visible(el, !err.is_empty());
    ui::set_attr(el, "Class", if run["error"].is_string() { "bad" } else { "muted" });
}

// ---------- the canvas ----------

fn node_title(n: &Value, t: &NodeType) -> String {
    format!("{}  {}", t.icon, n["name"].as_str().unwrap_or(""))
}

fn node_subtitle(n: &Value, t: &NodeType) -> String {
    format!("{}{}", t.label, if truthy(&n["disabled"]) { " · disabled" } else { "" })
}

fn build_graph() {
    let g = w("publish.graph");
    let Some(f) = st(|s| s.flow.clone()) else { return };
    st(|s| {
        s.building = true;
        s.nodes_by_handle.clear();
        s.handles.clear();
        s.outs.clear();
        s.ins.clear();
        s.links.clear();
    });
    unsafe { Rnode_graph_clear(g) };
    let selected = st(|s| s.selected.clone());
    for n in f["nodes"].as_array().cloned().unwrap_or_default() {
        let Some(t) = type_of(&n) else { continue };
        let id = n["id"].as_str().unwrap_or("").to_string();
        let x = n["x"].as_f64().unwrap_or(0.0) as f32;
        let y = n["y"].as_f64().unwrap_or(0.0) as f32;
        unsafe {
            let h = Rnode_graph_add_node(g, cstr(&node_title(&n, t)).as_ptr(), x, y);
            Rnode_graph_set_node_name(g, h, cstr(&id).as_ptr());
            let (r, gg, b) = rgb(t.color);
            Rnode_graph_set_node_color(g, h, r, gg, b);
            if truthy(&n["disabled"]) {
                Rnode_graph_set_node_style(g, h, cstr("HeaderStyle").as_ptr(), cstr("Outline").as_ptr());
            }
            let content = widget_from_xml(&format!(r#"<Label Class="dim" Text="{}"/>"#, esc(&node_subtitle(&n, t))));
            Rnode_graph_set_node_content(g, h, content);
            let mut ins = Vec::new();
            if !t.is_trigger() {
                let pin = Rnode_graph_add_input(g, h, cstr("in").as_ptr(), std::ptr::null());
                Rnode_graph_set_pin_multiple(g, pin, 1);
                ins.push(pin);
            }
            let mut outs = Vec::new();
            for port in &t.outputs {
                let label = if t.outputs.len() > 1 { nodes::port_label(port) } else if t.is_trigger() { "start" } else { "✓" };
                let pin = Rnode_graph_add_output(g, h, cstr(label).as_ptr(), cstr(port).as_ptr());
                outs.push((pin, port.to_string()));
            }
            Rnode_graph_set_node_shown(g, h);
            if selected.contains(&id) {
                Rnode_graph_select_node(g, h, 1);
            }
            st(|s| {
                s.nodes_by_handle.insert(h, id.clone());
                s.handles.insert(id.clone(), h);
                for p in ins {
                    s.ins.insert(p, id.clone());
                }
                for (p, port) in outs {
                    s.outs.insert(p, (id.clone(), port));
                }
            });
        }
    }
    for e in f["edges"].as_array().cloned().unwrap_or_default() {
        let (from, port, to) = (e["from"].as_str().unwrap_or(""), e["port"].as_str().unwrap_or(""), e["to"].as_str().unwrap_or(""));
        let pins = st(|s| {
            let out = s.outs.iter().find(|(_, (n, p))| n == from && p == port).map(|(k, _)| *k)?;
            let inp = s.ins.iter().find(|(_, n)| n.as_str() == to).map(|(k, _)| *k)?;
            Some((out, inp))
        });
        if let Some((out, inp)) = pins {
            let link = unsafe { Rnode_graph_connect(g, out, inp) };
            if link != 0 {
                unsafe { Rnode_graph_set_link_shown(g, link) };
                st(|s| s.links.insert(link, e["id"].as_str().unwrap_or("").to_string()));
            }
        }
    }
    st(|s| s.building = false);
    apply_states();
    ui::visible(w("publish.hint"), f["nodes"].as_array().map(|a| a.len()).unwrap_or(0) <= 2);
}

/// The state of each node in the run shown: a badge, a ring while it runs.
fn apply_states() {
    let g = w("publish.graph");
    let (handles, run) = st(|s| (s.handles.clone(), s.run_view.as_ref().map(|r| r.run.clone())));
    for (id, h) in handles {
        let state = run.as_ref().and_then(|r| r["nodes"][&id]["state"].as_str().map(String::from)).unwrap_or_default();
        let (badge, color) = match state.as_str() {
            "running" => ("…", "#60a5fa"),
            "success" => ("✓", "#4ade80"),
            "failed" => ("!", "#f87171"),
            "cancelled" => ("–", "#9ca3af"),
            "skipped" => ("»", "#9ca3af"),
            _ => ("", ""),
        };
        unsafe {
            Rnode_graph_set_node_badge(g, h, cstr(badge).as_ptr());
            if color.is_empty() {
                Rnode_graph_set_node_badge_color(g, h, -1.0, -1.0, -1.0);
            } else {
                let (r, gg, b) = rgb(color);
                Rnode_graph_set_node_badge_color(g, h, r, gg, b);
            }
            Rnode_graph_set_node_active(g, h, (state == "running") as i32);
        }
    }
}

fn refresh_node_look(id: &str) {
    let Some(n) = node_by_id(id) else { return };
    let Some(t) = type_of(&n) else { return };
    let Some(h) = st(|s| s.handles.get(id).copied()) else { return };
    let g = w("publish.graph");
    unsafe {
        Rnode_graph_set_node_title(g, h, cstr(&node_title(&n, t)).as_ptr());
        Rnode_graph_set_node_style(g, h, cstr("HeaderStyle").as_ptr(), cstr(if truthy(&n["disabled"]) { "Outline" } else { "Default" }).as_ptr());
        let content = Rnode_graph_get_node_content(g, h);
        if content != R_INVALID_ID {
            ui::set_text(content, &node_subtitle(&n, t));
        }
    }
}

fn on_linked(link: i32) {
    if st(|s| s.building) {
        return;
    }
    let g = w("publish.graph");
    let (out, inp) = unsafe { (Rnode_graph_get_link_output(g, link), Rnode_graph_get_link_input(g, link)) };
    let ends = st(|s| Some((s.outs.get(&out)?.clone(), s.ins.get(&inp)?.clone())));
    let Some(((from, port), to)) = ends else { return };
    let dup = st(|s| s.flow.as_ref().is_some_and(|f| f["edges"].as_array().is_some_and(|a| a.iter().any(|e| e["from"] == from.as_str() && e["port"] == port.as_str() && e["to"] == to.as_str()))));
    if dup || from == to {
        rt::later(0.0, move || unsafe { Rnode_graph_disconnect(g, link) });
        return;
    }
    snapshot_once();
    let eid = kflow::uuid();
    st(|s| {
        if let Some(a) = s.flow.as_mut().and_then(|f| f["edges"].as_array_mut()) {
            a.push(json!({"id": eid, "from": from, "port": port, "to": to}));
        }
        s.links.insert(link, eid);
    });
    mark_dirty();
}

fn on_unlinked(link: i32) {
    if st(|s| s.building) {
        return;
    }
    let Some(eid) = st(|s| s.links.remove(&link)) else { return };
    snapshot_once();
    st(|s| {
        if let Some(a) = s.flow.as_mut().and_then(|f| f["edges"].as_array_mut()) {
            a.retain(|e| e["id"].as_str() != Some(&eid));
        }
    });
    mark_dirty();
}

fn on_moved(h: i32) {
    let Some(id) = st(|s| s.nodes_by_handle.get(&h).cloned()) else { return };
    let g = w("publish.graph");
    let (mut x, mut y) = (0.0f32, 0.0f32);
    unsafe { Rnode_graph_get_node_position(g, h, &mut x, &mut y) };
    let (sx, sy) = (((x as f64) / GRID).round() * GRID, ((y as f64) / GRID).round() * GRID);
    let same = node_by_id(&id).is_some_and(|n| n["x"].as_f64() == Some(sx) && n["y"].as_f64() == Some(sy));
    if same {
        return;
    }
    snapshot_once();
    with_node(&id, |n| {
        n["x"] = json!(sx as i64);
        n["y"] = json!(sy as i64);
    });
    unsafe { Rnode_graph_set_node_position(g, h, sx as f32, sy as f32) };
    mark_dirty();
}

fn on_selection() {
    let g = w("publish.graph");
    let count = unsafe { Rnode_graph_get_selection_count(g) };
    let ids: Vec<String> = (0..count).filter_map(|i| st(|s| s.nodes_by_handle.get(&unsafe { Rnode_graph_get_selected_node(g, i) }).cloned())).collect();
    if st(|s| s.selected == ids) {
        return;
    }
    st(|s| s.selected = ids);
    render_inspector();
}

fn on_removed(h: i32) {
    let Some(id) = st(|s| s.nodes_by_handle.remove(&h)) else { return };
    snapshot_once();
    st(|s| {
        s.handles.remove(&id);
        if let Some(f) = s.flow.as_mut() {
            if let Some(a) = f["nodes"].as_array_mut() {
                a.retain(|n| n["id"].as_str() != Some(&id));
            }
            if let Some(a) = f["edges"].as_array_mut() {
                a.retain(|e| e["from"].as_str() != Some(&id) && e["to"].as_str() != Some(&id));
            }
        }
        s.selected.retain(|x| *x != id);
    });
    mark_dirty();
    rt::later(0.0, render_inspector);
}

fn delete_selection() {
    let sel = st(|s| s.selected.clone());
    if sel.is_empty() {
        return;
    }
    snapshot();
    st(|s| {
        if let Some(f) = s.flow.as_mut() {
            if let Some(a) = f["nodes"].as_array_mut() {
                a.retain(|n| !sel.iter().any(|x| n["id"].as_str() == Some(x)));
            }
            if let Some(a) = f["edges"].as_array_mut() {
                a.retain(|e| !sel.iter().any(|x| e["from"].as_str() == Some(x) || e["to"].as_str() == Some(x)));
            }
        }
        s.selected.clear();
    });
    mark_dirty();
    build_graph();
    render_inspector();
}

fn unique_name(base: &str) -> String {
    let names: HashSet<String> = st(|s| s.flow.as_ref().and_then(|f| f["nodes"].as_array().map(|a| a.iter().filter_map(|n| n["name"].as_str().map(|x| x.to_lowercase())).collect())).unwrap_or_default());
    let mut name = base.to_string();
    let mut i = 2;
    while names.contains(&name.to_lowercase()) {
        name = format!("{base} {i}");
        i += 1;
    }
    name
}

fn duplicate_selection() {
    let sel = st(|s| s.selected.clone());
    if sel.is_empty() {
        return;
    }
    snapshot();
    let mut new_ids = Vec::new();
    for id in sel {
        let Some(mut n) = node_by_id(&id) else { continue };
        let nid = kflow::uuid();
        n["id"] = json!(nid);
        n["name"] = json!(unique_name(n["name"].as_str().unwrap_or("")));
        n["x"] = json!(n["x"].as_i64().unwrap_or(0) + 30);
        n["y"] = json!(n["y"].as_i64().unwrap_or(0) + 90);
        st(|s| {
            if let Some(a) = s.flow.as_mut().and_then(|f| f["nodes"].as_array_mut()) {
                a.push(n);
            }
        });
        new_ids.push(nid);
    }
    st(|s| s.selected = new_ids);
    mark_dirty();
    build_graph();
    render_inspector();
}

fn add_node(type_key: &str, target: PaletteTarget) {
    let Some(t) = nodes::node_type(type_key) else { return };
    snapshot();
    let source = target.after.as_ref().and_then(|a| node_by_id(a));
    let pos = match (target.at, &source) {
        (Some(p), _) => p,
        (None, Some(src)) => {
            let used = st(|s| s.flow.as_ref().and_then(|f| f["edges"].as_array().map(|a| a.iter().filter(|e| e["from"] == src["id"]).count())).unwrap_or(0));
            (src["x"].as_f64().unwrap_or(0.0) + 210.0 + 80.0, src["y"].as_f64().unwrap_or(0.0) + used as f64 * (66.0 + 40.0))
        }
        _ => {
            let g = w("publish.graph");
            let (mut x, mut y, mut z) = (0.0, 0.0, 1.0);
            unsafe { Rnode_graph_get_view(g, &mut x, &mut y, &mut z) };
            (x as f64 - 105.0, y as f64 - 33.0)
        }
    };
    let mut config = json!({});
    // a new node on a server reuses the server picked in the flow so far
    if t.fields.iter().any(|f| f.kind == Kind::Server) {
        let used = st(|s| s.flow.as_ref().and_then(|f| f["nodes"].as_array().and_then(|a| a.iter().find_map(|n| n["config"]["server"].as_str().filter(|v| !v.is_empty()).map(String::from)))));
        let server = used.or_else(|| mgr::ssh_servers().first().and_then(|s| s["id"].as_str().map(String::from)));
        if let Some(sv) = server {
            config["server"] = json!(sv);
        }
    }
    let id = kflow::uuid();
    let node = json!({"id": id, "type": t.key, "name": unique_name(&t.label), "x": ((pos.0 / GRID).round() * GRID) as i64, "y": ((pos.1 / GRID).round() * GRID) as i64, "disabled": false, "config": config});
    st(|s| {
        let Some(f) = s.flow.as_mut() else { return };
        if let Some(a) = f["nodes"].as_array_mut() {
            a.push(node);
        }
        if let (Some(src), false) = (&source, t.is_trigger()) {
            let first = type_of(src).map(|x| x.outputs[0]).unwrap_or("success");
            let port = target.port.clone().unwrap_or_else(|| first.to_string());
            if let Some(a) = f["edges"].as_array_mut() {
                a.push(json!({"id": kflow::uuid(), "from": src["id"], "port": port, "to": id}));
            }
        }
        s.selected = vec![id.clone()];
        s.tab_output = false;
    });
    mark_dirty();
    build_graph();
    render_inspector();
}

// ---------- dialogs of this menu ----------

fn dialog(content: Rid) -> i32 {
    let prev = st(|s| std::mem::replace(&mut s.dialog, content));
    let r = unsafe { Rdialog_run(app::window(), content) };
    st(|s| s.dialog = prev);
    r
}

fn close_dialog(result: i32) {
    let d = st(|s| s.dialog);
    if d != R_INVALID_ID {
        unsafe { Rdialog_close(d, result) };
    }
}

// ----- palette -----

fn open_palette(target: PaletteTarget) {
    if st(|s| s.flow.is_none()) {
        return;
    }
    let blocked = target.after.is_some();
    st(|s| {
        s.palette_target = target;
        s.palette_pick = None;
    });
    let content = widget_from_xml(
        r#"<Border Class="dialog panel" Padding="16" Width="460">
  <VBox Spacing="8">
    <Label Text="Add a node" TextSize="16"/>
    <TextInput Name="publish.pal.search" Placeholder="Search node types..."/>
    <ScrollBox Height="380"><VBox Name="publish.pal.list" Spacing="4"/></ScrollBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="publish.dlg:0"/></HBox>
  </VBox>
</Border>"#,
    );
    let search = ui::find(content, "publish.pal.search");
    let list = ui::find(content, "publish.pal.list");
    let fill = move |q: &str| -> Option<String> {
        ui::clear(list);
        let q = q.trim().to_lowercase();
        let mut first = None;
        for (group, title) in nodes::GROUPS {
            let items: Vec<&NodeType> = nodes::types()
                .iter()
                .filter(|t| t.group == *group && !(blocked && t.is_trigger()))
                .filter(|t| q.is_empty() || format!("{} {} {}", t.label, t.description, t.key).to_lowercase().contains(&q))
                .collect();
            if items.is_empty() {
                continue;
            }
            ui::add_xml(list, &format!(r#"<Label Class="muted" Text="{}" Slot.Padding="0,6,0,0"/>"#, esc(title)));
            for t in items {
                first.get_or_insert_with(|| t.key.to_string());
                ui::add_xml(
                    list,
                    &format!(
                        r#"<Overlay><Border Class="card" Padding="8"><HBox Spacing="10"><Label Text="{icon}" TextSize="18" Color="{color}" Width="30" Slot.VAlign="Center"/><VBox Spacing="2" Slot.Fill="1"><Label Text="{label}"/><Label Class="muted" Wrap="true" Text="{desc}"/></VBox></HBox></Border><Button Style="Flat" Opacity="0" OnClicked="publish.pal-pick:{key}"/></Overlay>"#,
                        icon = esc(t.icon),
                        color = t.color,
                        label = esc(&t.label),
                        desc = esc(&t.description),
                        key = t.key
                    ),
                );
            }
        }
        first
    };
    fill("");
    let fill = std::rc::Rc::new(fill);
    let f2 = fill.clone();
    ui::on_text_changed(search, move |q| {
        f2(&q);
    });
    let f3 = fill.clone();
    ui::on_text_committed(search, move |q| {
        if let Some(first) = f3(&q) {
            st(|s| s.palette_pick = Some(first));
            close_dialog(1);
        }
    });
    unsafe { Rwidget_focus(search) };
    dialog(content);
    let (pick, target) = st(|s| (s.palette_pick.take(), s.palette_target.clone()));
    if let Some(k) = pick {
        add_node(&k, target);
        unsafe { Rwidget_focus(w("publish.graph")) };
    }
}

// ----- import -----

fn open_import() {
    open_import_with(None)
}

fn open_import_with(preset: Option<String>) {
    let agents: Vec<(String, String, String)> = app::with(|a| a.agents.iter().filter(|x| x.kind() != "terminal").map(|x| (x.id(), x.name(), x.folder())).collect());
    let keep = app::with(|a| a.setting_str("publishImportAgent", ""));
    let sel = agents.iter().position(|a| a.0 == keep).unwrap_or(0);
    let items: String = if agents.is_empty() {
        r#"<Item Text="No agents yet (Workspace menu)"/>"#.to_string()
    } else {
        agents.iter().map(|(_, n, f)| format!(r#"<Item Text="{}"/>"#, esc(&format!("{n} - {f}")))).collect()
    };
    let disabled = if agents.is_empty() { r#" Enabled="false""# } else { "" };
    st(|s| {
        s.import_agents = agents;
        s.import_done = None;
    });
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="720">
  <VBox Spacing="10">
    <Label Text="Import flows" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="A .neximus-flow.json file (Export), pasted JSON (one flow or a list of flows), or the file an agent wrote. Check lists every problem before anything is saved; imported flows start inactive."/>
    <Border Class="card" Padding="10"><VBox Spacing="6">
      <Label Text="Let an agent write it"/>
      <ComboBox Name="publish.imp.agent" Selected="{sel}" OnChanged="publish.imp-agent"{disabled}>{items}</ComboBox>
      <WrapBox Spacing="6">
        <Button Text="Copy prompt" OnClicked="publish.imp-prompt" Tooltip="A prompt with the full format guide, to paste into the agent's CLI"{disabled}/>
        <Button Text="Write guide file" OnClicked="publish.imp-guide" Tooltip="Writes NEXIMUS-PUBLISH.md into the agent's folder and copies a short prompt"{disabled}/>
        <Button Text="Load its file" OnClicked="publish.imp-load" Tooltip="Loads neximus-flows.json from the agent's folder"{disabled}/>
      </WrapBox>
    </VBox></Border>
    <TextEditor Name="publish.imp.text" Language="JSON" LineNumbers="true" Height="260" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Placeholder="Paste a flow file here, or drop one"/>
    <Label Name="publish.imp.error" Class="bad" Wrap="true" Text=""/>
    <Label Name="publish.imp.result" Class="good" Wrap="true" Text=""/>
    <WrapBox Spacing="8">
      <Button Text="Choose file..." OnClicked="publish.imp-file"/>
      <Button Text="Check" OnClicked="publish.imp-check"/>
      <Button Text="Cancel" OnClicked="publish.dlg:0"/>
      <Button Text="Import" Style="Primary" OnClicked="publish.imp-do"/>
    </WrapBox>
  </VBox>
</Border>"#
    );
    let content = widget_from_xml(&xml);
    let editor = ui::find(content, "publish.imp.text");
    // a flow file dropped on the box replaces what it holds
    lively::file_target(editor, |p| lively::has_ext(p, &["json"]), move |paths, _, _| {
        let Some(p) = paths.first() else { return };
        match lively::read_text(p) {
            Ok(t) => {
                unsafe { Rtext_editor_set_text(editor, cstr(&t).as_ptr()) };
                check_import(false);
            }
            Err(e) => import_message(&e, ""),
        }
    });
    if let Some(t) = preset {
        unsafe { Rtext_editor_set_text(editor, cstr(&t).as_ptr()) };
        rt::later(0.0, || {
            check_import(false);
        });
    }
    dialog(content);
    if let Some((created, warnings)) = st(|s| s.import_done.take()) {
        toast(&format!("Imported {}", created.iter().filter_map(|f| f["name"].as_str()).collect::<Vec<_>>().join(", ")));
        if let Some(first) = created.first().and_then(|f| f["id"].as_str()) {
            open_flow(first);
        }
        if !warnings.is_empty() {
            ui::alert(app::window(), "Imported: still to check", &warnings.iter().map(|w| format!("• {w}")).collect::<Vec<_>>().join("\n"));
        }
    }
}

fn import_agent() -> Option<(String, String, String)> {
    let combo = wd("publish.imp.agent");
    let i = unsafe { Rcombo_box_get_selected(combo) };
    st(|s| s.import_agents.get(i.max(0) as usize).cloned())
}

fn import_message(error: &str, result: &str) {
    ui::set_text(wd("publish.imp.error"), error);
    ui::set_text(wd("publish.imp.result"), result);
}

fn check_import(quiet: bool) -> Option<io::Imported> {
    import_message("", "");
    let text = ui::editor_text(wd("publish.imp.text"));
    if text.trim().is_empty() {
        if !quiet {
            import_message("Paste a flow file, choose one, or load the one an agent wrote.", "");
        }
        return None;
    }
    match io::parse_import(&text, &mgr::servers()) {
        Ok(r) => {
            let flows: Vec<String> = r
                .flows
                .iter()
                .map(|f| {
                    let n = f["nodes"].as_array().map(|a| a.len()).unwrap_or(0);
                    let e = f["edges"].as_array().map(|a| a.len()).unwrap_or(0);
                    format!("{} ({n} node{}, {e} wire{})", f["name"].as_str().unwrap_or(""), if n == 1 { "" } else { "s" }, if e == 1 { "" } else { "s" })
                })
                .collect();
            let warn = if r.warnings.is_empty() { String::new() } else { format!("\n{}", r.warnings.iter().map(|w| format!("• {w}")).collect::<Vec<_>>().join("\n")) };
            import_message("", &format!("Ready to import: {}{warn}", flows.join(", ")));
            Some(r)
        }
        Err(e) => {
            import_message(&e, "");
            None
        }
    }
}

fn file_dialog(save: bool, title: &str, name: &str) -> Option<String> {
    unsafe {
        let t = cstr(title);
        let n = cstr(name);
        let fname = cstr("Flow files");
        let pat = cstr("*.json");
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: pat.as_ptr() }];
        let ext = cstr("json");
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = if name.is_empty() { std::ptr::null() } else { n.as_ptr() };
        desc.filters = filters.as_ptr();
        desc.filter_count = 1;
        desc.default_extension = ext.as_ptr();
        let r = if save { crate::os::dialog::Rfile_dialog_save(&desc) } else { crate::os::dialog::Rfile_dialog_open(&desc) };
        let p = text(r);
        (!p.is_empty()).then_some(p)
    }
}

// ----- browsing a folder on the server (SFTP, in a thread of its own) -----

enum BrowseCmd {
    List(String, bool),
    Mkdir(String),
}

struct Browse {
    tx: std::sync::mpsc::Sender<BrowseCmd>,
    path: String,
    file: bool,
    entries: Vec<(String, bool)>,
    picked: Option<String>,
    want: String,
}

fn browse_remote(server_id: &str, start: &str, file: bool) -> Option<String> {
    let Some(server) = mgr::ssh_servers().into_iter().find(|s| s["id"].as_str() == Some(server_id)) else {
        toast("Pick a server first.");
        return None;
    };
    let name = server["name"].as_str().unwrap_or("").to_string();
    let hide = if file { r#" Visibility="Collapsed""# } else { "" };
    let content = widget_from_xml(&format!(
        r#"<Border Class="dialog panel" Padding="16" Width="560">
  <VBox Spacing="8">
    <Label Text="{} on {}" TextSize="16"/>
    <HBox Spacing="6"><Button Name="publish.rb.up" Text="↑" Tooltip="Up" OnClicked="publish.rb-up" Enabled="false"/><TextInput Name="publish.rb.path" Text="{}" Slot.Fill="1"/><Button Name="publish.rb.mkdir" Text="New folder" OnClicked="publish.rb-mkdir" Enabled="false"{hide}/></HBox>
    <ListView Name="publish.rb.list" Height="320"/>
    <Label Name="publish.rb.note" Class="muted" Wrap="true" Text="Connecting..."/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="publish.dlg:0"/><Button Name="publish.rb.pick" Text="Use this folder" Style="Primary" OnClicked="publish.rb-pick" Enabled="false"{hide}/></HBox>
  </VBox>
</Border>"#,
        if file { "File" } else { "Folder" },
        esc(&name),
        esc(start),
    ));
    let (tx, rx) = std::sync::mpsc::channel::<BrowseCmd>();
    st(|s| s.browse = Some(Browse { tx, path: String::new(), file, entries: Vec::new(), picked: None, want: start.to_string() }));
    let list = ui::find(content, "publish.rb.list");
    crate::views::on_list_activate(list, |i| {
        let (entry, path, file) = st(|s| s.browse.as_ref().map(|b| (b.entries.get(i as usize).cloned(), b.path.clone(), b.file))).unwrap_or((None, String::new(), false));
        let Some((name, dir)) = entry else { return };
        let full = format!("{}/{name}", path.trim_end_matches('/'));
        if dir {
            browse_send(BrowseCmd::List(full, false));
        } else if file {
            st(|s| {
                if let Some(b) = s.browse.as_mut() {
                    b.picked = Some(full)
                }
            });
            close_dialog(1);
        }
    });
    ui::on_text_committed(ui::find(content, "publish.rb.path"), |p| {
        let p = p.trim();
        browse_send(BrowseCmd::List(if p.is_empty() { "/".into() } else { p.to_string() }, false));
    });
    // the session: connects (asking to trust a new host key), then lists what it is asked to
    browse_thread(server, rx, start.to_string(), None);
    dialog(content);
    let b = st(|s| s.browse.take());
    b.and_then(|b| b.picked)
}

fn browse_send(cmd: BrowseCmd) {
    st(|s| {
        if let Some(b) = &s.browse {
            let _ = b.tx.send(cmd);
        }
    });
}

fn parent_of(path: &str) -> String {
    path.trim_end_matches('/').rsplit_once('/').map(|(p, _)| if p.is_empty() { "/".to_string() } else { p.to_string() }).unwrap_or_else(|| "/".into())
}

fn browse_thread(server: Value, rx: std::sync::mpsc::Receiver<BrowseCmd>, start: String, trust: Option<String>) {
    std::thread::spawn(move || {
        let password = ssh::password_of(&server).unwrap_or_default();
        let conn = match ssh::connect(&server, &password, trust.as_deref()) {
            Ok((c, trusted)) => {
                if let Some(fp) = trusted {
                    let sid = server["id"].as_str().unwrap_or("").to_string();
                    rt::post(move || remember_host_key(&sid, &fp));
                }
                c
            }
            Err(ssh::ConnectError::HostKey(k)) => {
                let server2 = server.clone();
                rt::post(move || {
                    if confirm_host_key(&server2, &k) {
                        if st(|s| s.browse.is_some()) {
                            browse_thread(server2, rx, start, Some(k.fingerprint.clone()));
                        }
                    } else {
                        close_dialog(0);
                    }
                });
                return;
            }
            Err(ssh::ConnectError::Other(e)) => {
                rt::post(move || browse_note(&e, true));
                return;
            }
        };
        let home = ssh::home_dir(&conn);
        let first = if start.starts_with('/') && !start.contains("{{") { start.clone() } else { home };
        let mut queue = vec![BrowseCmd::List(first, true)];
        loop {
            let cmd = match queue.pop() {
                Some(c) => c,
                None => match rx.recv() {
                    Ok(c) => c,
                    Err(_) => break,
                },
            };
            match cmd {
                BrowseCmd::List(want, fallback) => {
                    let mut at = want.clone();
                    let result = loop {
                        match ssh::sftp_list(&conn, &at) {
                            Ok(r) => break Ok(r),
                            Err(e) => {
                                let up = parent_of(&at);
                                if !fallback || up == at {
                                    break Err(e);
                                }
                                at = up;
                            }
                        }
                    };
                    rt::post(move || match result {
                        Ok((path, parent, entries)) => browse_show(&want, path, parent, entries),
                        Err(e) => browse_note(&e, true),
                    });
                }
                BrowseCmd::Mkdir(p) => match ssh::sftp_mkdir(&conn, &p) {
                    Ok(_) => queue.push(BrowseCmd::List(p, false)),
                    Err(e) => rt::post(move || browse_note(&e, true)),
                },
            }
        }
    });
}

fn browse_note(text: &str, error: bool) {
    let n = wd("publish.rb.note");
    if n == R_INVALID_ID {
        return;
    }
    ui::set_text(n, text);
    ui::set_attr(n, "Class", if error { "bad" } else { "muted" });
}

fn browse_show(want: &str, path: String, parent: Option<String>, mut entries: Vec<ssh::Entry>) {
    if st(|s| s.browse.is_none()) {
        return;
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let file = st(|s| s.browse.as_ref().map(|b| b.file).unwrap_or(false));
    let shown: Vec<(String, bool)> = entries.iter().filter(|e| e.dir || file).map(|e| (e.name.clone(), e.dir)).collect();
    let links: Vec<bool> = entries.iter().filter(|e| e.dir || file).map(|e| e.link).collect();
    let list = wd("publish.rb.list");
    unsafe { Rlist_view_clear_items(list) };
    for ((name, dir), link) in shown.iter().zip(links) {
        let arrow = if link { " ↗" } else { "" };
        let label = if *dir { format!("📁 {name}{arrow}") } else { format!("   {name}{arrow}") };
        unsafe { Rlist_view_add_item(list, cstr(&label).as_ptr()) };
    }
    ui::set_input_text(wd("publish.rb.path"), &path);
    unsafe {
        Rwidget_set_enabled(wd("publish.rb.up"), parent.is_some() as i32);
        Rwidget_set_enabled(wd("publish.rb.mkdir"), 1);
        Rwidget_set_enabled(wd("publish.rb.pick"), 1);
    }
    let original = st(|s| s.browse.as_ref().map(|b| b.want.clone()).unwrap_or_default());
    let note = if want.trim_end_matches('/') == path.trim_end_matches('/') {
        if file {
            "Double-click a file to use it.".to_string()
        } else if shown.is_empty() {
            "Empty folder.".into()
        } else {
            "Double-click a folder to open it.".into()
        }
    } else if want == original && original.starts_with('/') {
        format!("{want} does not exist yet{}; Cancel keeps it. Showing {path}.", if file { "" } else { " (deploy nodes create it)" })
    } else {
        String::new()
    };
    browse_note(&note, false);
    st(|s| {
        if let Some(b) = s.browse.as_mut() {
            b.path = path;
            b.entries = shown;
        }
    });
}

fn confirm_host_key(server: &Value, k: &ssh::HostKey) -> bool {
    let name = server["name"].as_str().unwrap_or("");
    let msg = if k.changed {
        format!("WARNING: the host key of {name} ({}:{}) is not the one seen before. Someone may be in the middle, or the server was reinstalled.\n\n{} {}\n\nTrust the new key?", k.host, k.port, k.key_type, k.fingerprint)
    } else {
        format!("The host key of {name} ({}:{}) is not known yet:\n\n{} {}\n\nTrust it and connect?", k.host, k.port, k.key_type, k.fingerprint)
    };
    ui::confirm(app::window(), if k.changed { "Host key changed" } else { "Trust this server?" }, &msg)
}

fn remember_host_key(server_id: &str, fp: &str) {
    app::with(|a| {
        if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(server_id)) {
            s["knownHostKey"] = json!(fp);
            a.store.put("servers", server_id, &s);
        }
    });
}

// ----- "Test connection" -----

fn test_server(server_id: &str, trust: Option<String>) {
    let Some(server) = mgr::servers().into_iter().find(|s| s["id"].as_str() == Some(server_id)) else { return };
    let out = w("publish.test-result");
    ui::set_text(out, &format!("Connecting to {}...", server["name"].as_str().unwrap_or("")));
    ui::set_attr(out, "Class", "muted");
    let sid = server_id.to_string();
    let busy = crate::views::motion::busy(w("publish.test"), "Testing…");
    std::thread::spawn(move || {
        let r = engine::test_server(&server, trust.as_deref());
        rt::post(move || {
            busy.done(r.is_ok());
            let out = w("publish.test-result");
            match r {
                Ok((info, trusted)) => {
                    if let Some(fp) = trusted {
                        remember_host_key(&sid, &fp);
                    }
                    let missing: Vec<&str> = ["tar", "git", "docker"].into_iter().filter(|t| !info.tools.iter().any(|x| x == t) && !(*t == "docker" && info.tools.iter().any(|x| x == "podman"))).collect();
                    let has = if info.tools.is_empty() { "none of tar, git, docker, podman".to_string() } else { info.tools.join(", ") };
                    ui::set_text(out, &format!("✓ Connected as {} · {}\nhas {has}{}", info.user, info.system, if missing.is_empty() { String::new() } else { format!(" · missing {}", missing.join(", ")) }));
                    ui::set_attr(out, "Class", "good");
                }
                Err(ssh::ConnectError::HostKey(k)) => {
                    ui::set_text(out, "");
                    if confirm_host_key(&server, &k) {
                        test_server(&sid, Some(k.fingerprint.clone()));
                    }
                }
                Err(ssh::ConnectError::Other(e)) => {
                    ui::set_text(out, &e);
                    ui::set_attr(out, "Class", "bad");
                }
            }
        });
    });
}

// ---------- the inspector ----------

fn variables_for(selected: &[String]) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = [
        ("release.path", "folder of the release this run created"),
        ("release.name", "its name (time stamp)"),
        ("release.base", "the target folder"),
        ("release.previous", "the release that was live before"),
        ("git.commit", "commit deployed by Git deploy"),
        ("git.message", "its message"),
        ("trigger.type", "manual, schedule or watch"),
        ("trigger.files", "changed files (File change)"),
        ("flow.name", "this flow"),
        ("run.id", "this run"),
        ("date.date", "YYYY-MM-DD"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let nodes_list = st(|s| s.flow.as_ref().and_then(|f| f["nodes"].as_array().cloned()).unwrap_or_default());
    for n in nodes_list {
        let id = n["id"].as_str().unwrap_or("").to_string();
        if !selected.contains(&id) && type_of(&n).is_some_and(|t| !t.is_trigger()) {
            let name = n["name"].as_str().unwrap_or("");
            list.push((format!("nodes[{}].output", Value::String(name.to_string())), format!("output of {name}")));
        }
    }
    list
}

fn help_xml(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(text))
    }
}

fn field_xml(f: &nodes::Field, node: &Value, t: &NodeType, servers: &[Value], choices: &mut Vec<String>) -> String {
    let cfg = &node["config"];
    let raw = cfg.get(f.key).filter(|v| !v.is_null());
    let value = raw.map(as_text).unwrap_or_else(|| f.default_text());
    let label = format!("{}{}", f.label, if f.required { " *" } else { "" });
    let name = format!("publish.f.{}", f.key);
    let vis = if nodes::field_visible(f, cfg, t) { "" } else { r#" Visibility="Collapsed""# };
    let lbl = format!(r#"<Label Class="dim" Text="{}"/>"#, esc(&label));
    let help = help_xml(&f.help);
    let ph = esc(&f.placeholder);
    let body = match f.kind {
        Kind::Checkbox => {
            let checked = raw.map(truthy).unwrap_or_else(|| truthy(&f.default));
            format!(r#"<Checkbox Name="{name}" Text="{}" Checked="{checked}" OnChanged="publish.cfg-check:{}"/>{help}"#, esc(&f.label), f.key)
        }
        Kind::Select => {
            let sel = f.options.iter().position(|(v, _)| *v == value).unwrap_or(0);
            let items: String = f.options.iter().map(|(_, l)| format!(r#"<Item Text="{}"/>"#, esc(l))).collect();
            format!(r#"{lbl}<ComboBox Name="{name}" Selected="{sel}" OnChanged="publish.cfg-select:{}">{items}</ComboBox>{help}"#, f.key)
        }
        Kind::Number => format!(r#"{lbl}<TextInput Name="{name}" Text="{}"/>{help}"#, esc(&value)),
        Kind::Textarea | Kind::Code => {
            let h = if f.kind == Kind::Code { 150 } else { 76 };
            format!(
                r#"{lbl}<TextEditor Name="{name}" Height="{h}" LineNumbers="{}" Wrap="{}" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Placeholder="{ph}" Completion="false" AutoPairs="false"/>{help}"#,
                f.kind == Kind::Code,
                f.kind != Kind::Code
            )
        }
        Kind::Server => {
            let list: Vec<&Value> = servers.iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect();
            let mut items = String::new();
            choices.clear();
            if !value.is_empty() && !list.iter().any(|s| s["id"].as_str() == Some(&value)) {
                items.push_str(r#"<Item Text="(deleted server)"/>"#);
                choices.push(value.clone());
            } else if value.is_empty() {
                items.push_str(&format!(r#"<Item Text="{}"/>"#, if list.is_empty() { "No SSH servers yet" } else { "Pick a server..." }));
                choices.push(String::new());
            }
            for s in &list {
                let user = s["username"].as_str().unwrap_or("");
                let host = s["host"].as_str().unwrap_or("");
                items.push_str(&format!(r#"<Item Text="{}"/>"#, esc(&format!("{} ({}{host})", s["name"].as_str().unwrap_or(""), if user.is_empty() { String::new() } else { format!("{user}@") }))));
                choices.push(s["id"].as_str().unwrap_or("").to_string());
            }
            let sel = choices.iter().position(|c| *c == value).unwrap_or(0);
            let note = if list.is_empty() { "Add one in the SSH menu first.".to_string() } else { f.help.clone() };
            format!(
                r#"{lbl}<HBox Spacing="6"><ComboBox Name="{name}" Selected="{sel}" OnChanged="publish.cfg-server:{}" Slot.Fill="1">{items}</ComboBox><Button Name="publish.test" Text="&#xf0e7;  Test" Tooltip="Test the connection to this server" OnClicked="publish.test-server" Enabled="{}"/></HBox><Label Name="publish.test-result" Class="muted" Wrap="true" Text="{}"/>"#,
                f.key,
                !value.is_empty(),
                esc(&note)
            )
        }
        Kind::Folder => format!(r#"{lbl}<HBox Spacing="6"><TextInput Name="{name}" Text="{}" Placeholder="/home/me/projects/my-app" Slot.Fill="1"/><Button Text="&#xf07c;" Tooltip="Browse this machine" OnClicked="publish.browse:{}"/></HBox>{help}"#, esc(&value), f.key),
        Kind::RemoteFolder | Kind::RemoteFile => format!(
            r#"{lbl}<HBox Spacing="6"><TextInput Name="{name}" Text="{}" Placeholder="{}" Slot.Fill="1"/><Button Text="&#xf07c;" Tooltip="Browse the server" OnClicked="publish.browse-remote:{}"/></HBox>{help}"#,
            esc(&value),
            if ph.is_empty() { "/var/www/my-app".to_string() } else { ph.clone() },
            f.key
        ),
        Kind::Tree => format!(
            r#"{lbl}<Border Class="card" Padding="4"><ScrollBox Height="220"><VBox Name="publish.tree.{k}" Spacing="0"/></ScrollBox></Border><HBox Spacing="6"><Label Name="publish.tree-count.{k}" Class="muted" Text="" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Tick all" OnClicked="publish.tree-all:{k}"/><Button Text="↻" Tooltip="Read the folder again" OnClicked="publish.tree-refresh:{k}"/></HBox>{help}"#,
            k = f.key
        ),
        Kind::Cron => {
            let items: String = std::iter::once(r#"<Item Text="Presets..."/>"#.to_string()).chain(CRON_PRESETS.iter().map(|(_, l)| format!(r#"<Item Text="{}"/>"#, esc(l)))).collect();
            format!(
                r#"{lbl}<HBox Spacing="6"><TextInput Name="{name}" Text="{}" Slot.Fill="1"/><ComboBox Name="publish.cron-preset" Selected="0" OnChanged="publish.cron-preset">{items}</ComboBox></HBox><Label Name="publish.cron-next" Class="muted" Wrap="true" Text=""/>{help}"#,
                esc(&value)
            )
        }
        Kind::Text => format!(r#"{lbl}<TextInput Name="{name}" Text="{}" Placeholder="{ph}"/>{help}"#, esc(&value)),
    };
    format!(r#"<VBox Name="publish.fw.{}" Spacing="4"{vis}>{body}</VBox>"#, f.key)
}

fn inspector_node() -> Option<Value> {
    let sel = st(|s| s.selected.clone());
    if sel.len() == 1 {
        node_by_id(&sel[0])
    } else {
        None
    }
}

fn render_inspector() {
    let panel = w("publish.inspector");
    if panel == R_INVALID_ID {
        return;
    }
    ui::clear(panel);
    st(|s| {
        s.out_shown.clear();
        s.last_field = None;
    });
    let Some(f) = st(|s| s.flow.clone()) else { return };
    let sel_count = st(|s| s.selected.len());
    let Some(node) = inspector_node() else {
        let live = mgr::live_of(f["id"].as_str().unwrap_or("")).map(|l| l.snapshot());
        let body = if sel_count > 1 {
            r#"<Label Class="muted" Wrap="true" Text="Drag to move them together, Del to remove, Ctrl+D to duplicate."/>"#.to_string()
        } else {
            format!(
                r#"<Label Class="muted" Wrap="true" Text="Click a node to edit it. Drag from a node's output to another node to wire them. A failed node follows its red ✗ wire, e.g. to a Rollback; without one the run stops."/>
<Label Class="dim" Wrap="true" Text="• + Node, Tab or a double-click on the canvas adds a node; dropping a wire on empty space adds one already wired."/>
<Label Class="dim" Wrap="true" Text="• Active lets Schedule and File change triggers start the flow on their own (while Neximus is open). Run always works."/>
<Label Class="dim" Wrap="true" Text="• Settings can use variables like {{{{release.path}}}}."/>
<Label Class="dim" Wrap="true" Text="• Mouse wheel zooms, drag the background to pan, 0 fits, Ctrl+Z undoes, Ctrl+D duplicates, right-click for more."/>{}"#,
                live.map(|l| format!(r##"<Label Color="#60a5fa" Text="running since {}"/>"##, duration(l["startedAt"].as_i64().unwrap_or(0), None))).unwrap_or_default()
            )
        };
        ui::add_xml(panel, &format!(r#"<VBox Spacing="8"><Label Text="{}" TextSize="16"/>{body}</VBox>"#, if sel_count > 1 { format!("{sel_count} nodes selected") } else { "Flow".to_string() }));
        return;
    };
    let Some(t) = type_of(&node) else { return };
    let id = node["id"].as_str().unwrap_or("").to_string();
    let rv_state = st(|s| s.run_view.as_ref().map(|r| r.run["nodes"][&id].clone()));
    let has_output = rv_state.as_ref().is_some_and(|st| st["state"].as_str().is_some_and(|x| x != "idle"));
    let has_run = st(|s| s.run_view.is_some());
    if st(|s| s.tab_output) && !has_output && !has_run {
        st(|s| s.tab_output = false);
    }
    let output = st(|s| s.tab_output);
    let head = format!(
        r#"<HBox Spacing="10"><Label Text="{}" TextSize="20" Color="{}" Slot.VAlign="Center"/><VBox Spacing="0" Slot.Fill="1"><Label Text="{}" TextSize="15"/><Label Class="muted" Text="{}"/></VBox></HBox>
<HBox Spacing="4"><Button Text="Settings" Style="{}" OnClicked="publish.tab:settings"/><Button Text="Output{}" Style="{}" OnClicked="publish.tab:output"/></HBox>"#,
        esc(t.icon),
        t.color,
        esc(node["name"].as_str().unwrap_or("")),
        esc(&t.label),
        if output { "Flat" } else { "Primary" },
        if has_output { format!(" · {}", rv_state.as_ref().and_then(|s| s["state"].as_str()).unwrap_or("")) } else { String::new() },
        if output { "Primary" } else { "Flat" }
    );
    if output {
        let body = if has_output {
            let s = rv_state.clone().unwrap_or_default();
            let state = s["state"].as_str().unwrap_or("");
            let err = s["error"].as_str().map(|e| format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(e))).unwrap_or_default();
            format!(
                r#"<HBox Spacing="8">{}<Label Class="muted" Text="{}"/></HBox>{err}<TextEditor Name="publish.out-log" ReadOnly="true" LineNumbers="false" Wrap="true" Height="240" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>"#,
                label_xml(state_look(state), state_label(state)),
                duration(s["startedAt"].as_i64().unwrap_or(0), s["endedAt"].as_i64())
            )
        } else {
            format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, if has_run { "This node did not run in this run." } else { "Run the flow to see what this node prints." })
        };
        ui::add_xml(panel, &format!(r#"<VBox Spacing="8">{head}{body}</VBox>"#));
        update_output_log();
        // the output reaches the bottom of the panel (once the layout placed it)
        rt::later(0.0, fit_output_log);
        return;
    }
    let servers = mgr::servers();
    let mut choices = Vec::new();
    let fields: String = t.fields.iter().map(|f| field_xml(f, &node, t, &servers, &mut choices)).collect();
    let selected = st(|s| s.selected.clone());
    let vars = variables_for(&selected);
    let trailer = if t.is_trigger() {
        if t.key == "trigger.manual" {
            String::new()
        } else {
            format!(
                r#"<Label Class="dim" Wrap="true" Text="{}"/>"#,
                if truthy(&f["active"]) { "The flow is active: this trigger is on (while Neximus is open)." } else { "Turn the flow Active (top bar) to switch this trigger on." }
            )
        }
    } else {
        let buttons: String = vars.iter().enumerate().map(|(i, (v, d))| format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="publish.var:{i}"/>"#, esc(&format!("{{{{{v}}}}}")), esc(d))).collect();
        format!(r#"<Expander Title="Variables" Expanded="false"><VBox Spacing="4"><Label Class="muted" Wrap="true" Text="Click to insert into the last field you typed in."/><WrapBox Spacing="4">{buttons}</WrapBox></VBox></Expander>"#)
    };
    let xml = format!(
        r#"<VBox Spacing="8">{head}
<Label Class="muted" Wrap="true" Text="{}"/>
<VBox Spacing="4"><Label Class="dim" Text="Name"/><TextInput Name="publish.node-name" Text="{}" MaxLength="60"/></VBox>
{}
<Checkbox Name="publish.node-disabled" Text="Disabled (skip it, go on along its first output)" Checked="{}" OnChanged="publish.node-disabled"/>
{trailer}
<HBox Spacing="6"><Button Text="&#xf24d;  Duplicate" Tooltip="Duplicate this node (Ctrl+D)" OnClicked="publish.node-duplicate"/><Spacer Slot.Fill="1"/><Button Text="&#xf1f8;  Delete node" Class="danger" Tooltip="Delete this node (Del)" OnClicked="publish.node-delete"/></HBox>
</VBox>"#,
        esc(&t.description),
        esc(node["name"].as_str().unwrap_or("")),
        if fields.is_empty() { r#"<Label Class="muted" Text="No settings."/>"#.to_string() } else { fields },
        truthy(&node["disabled"]),
    );
    ui::add_xml(panel, &xml);
    st(|s| {
        s.server_choices = choices;
        s.vars = vars.into_iter().map(|v| v.0).collect();
    });
    wire_inspector(&id, t, &node);
}

fn wire_inspector(id: &str, t: &'static NodeType, node: &Value) {
    let nid = id.to_string();
    let name = w("publish.node-name");
    ui::on_text_changed(name, move |text| {
        let text: String = text.chars().take(60).collect();
        if node_by_id(&nid).is_some_and(|n| n["name"].as_str() == Some(&text)) {
            return;
        }
        with_node(&nid, |n| n["name"] = json!(text));
        refresh_node_look(&nid);
        mark_dirty();
    });
    for f in &t.fields {
        let wid = w(&format!("publish.f.{}", f.key));
        if wid == R_INVALID_ID {
            continue;
        }
        let key = f.key.to_string();
        let nid = id.to_string();
        match f.kind {
            Kind::Text | Kind::Folder | Kind::RemoteFolder | Kind::RemoteFile | Kind::Cron | Kind::Number => {
                let number = f.kind == Kind::Number;
                ui::on_text_changed(wid, move |text| {
                    let v = if number { text.trim().parse::<f64>().map(|n| if n.fract() == 0.0 { json!(n as i64) } else { json!(n) }).unwrap_or(json!(text)) } else { json!(text) };
                    let old = node_by_id(&nid).map(|n| n["config"][key.as_str()].clone()).unwrap_or_default();
                    if old == v || (old.is_null() && v.as_str() == Some("")) {
                        return;
                    }
                    st(|s| s.last_field = Some((key.clone(), wid, false)));
                    field_changed(&nid, &key, v);
                });
            }
            Kind::Textarea | Kind::Code => {
                let value = node["config"].get(f.key).filter(|v| !v.is_null()).map(as_text).unwrap_or_else(|| f.default_text());
                unsafe { Rtext_editor_set_text(wid, cstr(&value).as_ptr()) };
                ui::on_editor_changed(wid, move || {
                    let text = ui::editor_text(wid);
                    let old = node_by_id(&nid).map(|n| as_text(&n["config"][key.as_str()])).unwrap_or_default();
                    if old == text {
                        return;
                    }
                    st(|s| s.last_field = Some((key.clone(), wid, true)));
                    field_changed(&nid, &key, json!(text));
                });
            }
            _ => {}
        }
    }
    if t.field("cron").is_some() {
        update_cron_preview();
    }
    render_trees();
}

fn field_changed(node_id: &str, key: &str, v: Value) {
    with_node(node_id, |n| {
        if !n["config"].is_object() {
            n["config"] = json!({});
        }
        n["config"][key] = v;
    });
    mark_dirty();
    update_visibility(node_id);
    if key == "cron" {
        update_cron_preview();
    }
    if key == "server" {
        let has = node_by_id(node_id).is_some_and(|n| n["config"]["server"].as_str().is_some_and(|s| !s.is_empty()));
        unsafe { Rwidget_set_enabled(w("publish.test"), has as i32) };
    }
    if let Some(t) = node_by_id(node_id).as_ref().and_then(type_of) {
        if t.fields.iter().any(|f| f.kind == Kind::Tree && (f.tree_folder == key || f.tree_patterns == key)) {
            let gen = st(|s| s.gen);
            rt::later(0.4, move || {
                if st(|s| s.gen) == gen {
                    render_trees();
                }
            });
        }
    }
}

fn update_visibility(node_id: &str) {
    let Some(n) = node_by_id(node_id) else { return };
    let Some(t) = type_of(&n) else { return };
    for f in &t.fields {
        ui::visible(w(&format!("publish.fw.{}", f.key)), nodes::field_visible(f, &n["config"], t));
    }
}

fn update_cron_preview() {
    let Some(n) = inspector_node() else { return };
    let out = w("publish.cron-next");
    let expr = n["config"]["cron"].as_str().map(String::from).unwrap_or_else(|| "0 2 * * *".into());
    match kflow::next_cron_runs(&expr, 3, kflow::now_ms() / 1000) {
        Ok(next) if next.is_empty() => {
            ui::set_text(out, "Never runs.");
            ui::set_attr(out, "Class", "muted");
        }
        Ok(next) => {
            const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            let list: Vec<String> = next
                .iter()
                .map(|t| {
                    let l = kflow::local(*t);
                    format!("{} {} {} {:02}:{:02}", DAYS[l.weekday as usize % 7], MONTHS[(l.month as usize + 11) % 12], l.day, l.hour, l.minute)
                })
                .collect();
            ui::set_text(out, &format!("Next: {}", list.join(" · ")));
            ui::set_attr(out, "Class", "muted");
        }
        Err(e) => {
            ui::set_text(out, &e);
            ui::set_attr(out, "Class", "bad");
        }
    }
}

/// The output of a node fills the inspector down to its bottom (the panel scrolls, so a size is given: what is left
/// under the editor's top, at least 160).
fn fit_output_log() {
    let ed = w("publish.out-log");
    let pane = w("publish.inspector-pane");
    if ed == R_INVALID_ID || pane == R_INVALID_ID {
        return;
    }
    let (mut ex, mut ey, mut ew, mut eh) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut px, mut py, mut pw, mut ph) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    unsafe {
        Rwidget_get_rect(ed, &mut ex, &mut ey, &mut ew, &mut eh);
        Rwidget_get_rect(pane, &mut px, &mut py, &mut pw, &mut ph);
    }
    if ph <= 0.0 {
        return;
    }
    let want = (py + ph - ey - 12.0).max(160.0).floor();
    if (want - eh).abs() > 2.0 {
        ui::set_attr(ed, "Height", &format!("{want}"));
    }
}

fn update_output_log() {
    let ed = w("publish.out-log");
    if ed == R_INVALID_ID {
        return;
    }
    let Some(n) = inspector_node() else { return };
    let id = n["id"].as_str().unwrap_or("").to_string();
    let log = st(|s| s.run_view.as_ref().map(|r| r.run["nodes"][&id]["log"].as_str().unwrap_or("").to_string())).unwrap_or_default();
    if st(|s| s.out_shown == log && !log.is_empty()) {
        return;
    }
    st(|s| s.out_shown = log.clone());
    let text = if log.is_empty() { "(no output)".to_string() } else { log };
    unsafe {
        Rtext_editor_set_text(ed, cstr(&text).as_ptr());
        let lines = Rtext_editor_get_line_count(ed);
        Rtext_editor_scroll_to_line(ed, (lines - 1).max(0));
    }
}

// ----- the tree field: tick the files and folders a node sends (or watches) -----

fn tree_context(node: &Value, t: &NodeType, f: &nodes::Field) -> (String, Option<regex::Regex>, HashSet<String>) {
    let root = nodes::value_or_default(t, &node["config"], f.tree_folder).trim().to_string();
    let m = if f.tree_patterns.is_empty() { None } else { nodes::glob_matcher(&nodes::value_or_default(t, &node["config"], f.tree_patterns)) };
    (root, m, nodes::unticked_set(&as_text(&node["config"][f.key])))
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<(String, bool)>, String> {
    let mut list: Vec<(String, bool)> = crate::os::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_symlink() {
                return None; // links are not uploaded either
            }
            Some((e.file_name().to_string_lossy().into_owned(), ft.nx_is_dir()))
        })
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    Ok(list)
}

fn render_trees() {
    let Some(node) = inspector_node() else { return };
    let Some(t) = type_of(&node) else { return };
    for f in t.fields.iter().filter(|f| f.kind == Kind::Tree) {
        let box_ = w(&format!("publish.tree.{}", f.key));
        if box_ == R_INVALID_ID {
            continue;
        }
        ui::clear(box_);
        let (root, matcher, untick) = tree_context(&node, t, f);
        ui::set_text(w(&format!("publish.tree-count.{}", f.key)), &if untick.is_empty() { "Everything ticked".to_string() } else { format!("{} unticked", untick.len()) });
        if root.is_empty() || root.contains("{{") {
            ui::add_xml(box_, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, if root.is_empty() { "Pick the folder first." } else { "The folder uses a variable; its files show once it is a plain path." }));
            continue;
        }
        let open = st(|s| s.tree_open.clone());
        let mut rows = String::new();
        let ctx = TreeCtx { key: f.key, root: &root, matcher: &matcher, untick: &untick, open: &open };
        tree_rows(&mut rows, &ctx, "", 0);
        ui::add_xml(box_, &format!(r#"<VBox Spacing="0">{rows}</VBox>"#));
    }
}

struct TreeCtx<'a> {
    key: &'a str,
    root: &'a str,
    matcher: &'a Option<regex::Regex>,
    untick: &'a HashSet<String>,
    open: &'a HashSet<String>,
}

fn tree_rows(out: &mut String, c: &TreeCtx, rel: &str, depth: usize) {
    let dir = if rel.is_empty() { Path::new(c.root).to_path_buf() } else { Path::new(c.root).join(rel) };
    let pad = depth * 16;
    match read_dir_sorted(&dir) {
        Err(e) => out.push_str(&format!(r#"<HBox><Spacer Width="{pad}"/><Label Class="bad" Text="{}"/></HBox>"#, esc(&e))),
        Ok(list) if list.is_empty() => out.push_str(&format!(r#"<HBox><Spacer Width="{pad}"/><Label Class="muted" Text="(empty)"/></HBox>"#)),
        Ok(list) => {
            for (name, is_dir) in list.into_iter().take(2000) {
                let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                let by_pattern = c.matcher.as_ref().is_some_and(|m| m.is_match(&r));
                let off = by_pattern || nodes::is_unticked(&r, c.untick);
                let partial = !off && is_dir && c.untick.iter().any(|s| s.starts_with(&format!("{r}/")));
                let can_open = is_dir && !by_pattern;
                let is_open = can_open && c.open.contains(&format!("{}|{r}", c.root));
                let arg = esc(&format!("{}|{r}", c.key));
                let caret = if can_open { format!(r#"<Button Text="{}" Style="Flat" Width="26" OnClicked="publish.tree-toggle:{arg}"/>"#, if is_open { "▾" } else { "▸" }) } else { r#"<Spacer Width="26"/>"#.to_string() };
                let note = if by_pattern {
                    r#"<Label Class="muted" Text="pattern" Slot.VAlign="Center"/>"#
                } else if partial {
                    r#"<Label Class="muted" Text="partly" Slot.VAlign="Center"/>"#
                } else {
                    ""
                };
                out.push_str(&format!(
                    r#"<HBox Spacing="2"><Spacer Width="{pad}"/>{caret}<Checkbox Text="{}" Checked="{}" Enabled="{}" OnChanged="publish.tree-tick:{arg}"/>{note}</HBox>"#,
                    esc(&format!("{}{name}", if is_dir { "📁 " } else { "" })),
                    !off,
                    !by_pattern,
                ));
                if is_open {
                    tree_rows(out, c, &r, depth + 1);
                }
            }
        }
    }
}

fn set_ticked(key: &str, rel: &str, on: bool) {
    let Some(node) = inspector_node() else { return };
    let Some(t) = type_of(&node) else { return };
    let Some(f) = t.field(key) else { return };
    let (root, matcher, mut set) = tree_context(&node, t, f);
    // ticking or unticking a folder sets everything in it
    set.retain(|s| s != rel && !s.starts_with(&format!("{rel}/")));
    if !on {
        set.insert(rel.to_string());
    } else {
        // ticked inside an unticked folder: tick the folder again and untick the rest of it instead
        let parts: Vec<&str> = rel.split('/').collect();
        if let Some(at) = (0..parts.len()).find(|i| set.contains(&parts[..=*i].join("/"))) {
            set.remove(&parts[..=at].join("/"));
            for i in at..parts.len() - 1 {
                let dir = parts[..=i].join("/");
                let next = parts[..=i + 1].join("/");
                if let Ok(list) = read_dir_sorted(&Path::new(&root).join(&dir)) {
                    for (name, _) in list {
                        let r = format!("{dir}/{name}");
                        if r != next && !matcher.as_ref().is_some_and(|m| m.is_match(&r)) {
                            set.insert(r);
                        }
                    }
                }
            }
        }
    }
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort();
    let id = node["id"].as_str().unwrap_or("").to_string();
    with_node(&id, |n| n["config"][key] = json!(v.join("\n")));
    mark_dirty();
    rt::later(0.0, render_trees);
}

// ---------- runs ----------

fn render_runs() {
    let open = st(|s| s.runs_open);
    ui::visible(w("publish.runs"), open && st(|s| s.flow.is_some()));
    if !open {
        return;
    }
    let Some(fid) = flow_id() else { return };
    let table = w("publish.runs-table");
    let runs = mgr::runs(&fid);
    let shown = st(|s| s.run_view.as_ref().map(|r| r.id.clone()));
    st(|s| s.building = true);
    unsafe { Rtable_clear_rows(table) };
    let mut ids = Vec::new();
    let mut sel = -1;
    for (i, r) in runs.iter().enumerate() {
        let started = r["startedAt"].as_i64().unwrap_or(0);
        let files = r["trigger"]["files"].as_array().map(|a| a.len()).unwrap_or(0);
        let trig = format!("{}{}", r["trigger"]["type"].as_str().unwrap_or(""), if files > 0 { format!(" ({files} files)") } else { String::new() });
        let err = r["error"].as_str().map(String::from).unwrap_or_else(|| if truthy(&r["handled"]) { "handled by a ✗ wire".into() } else { String::new() });
        let row = unsafe { Rtable_add_row(table, std::ptr::null()) };
        let cells = [
            r["state"].as_str().unwrap_or("").to_string(),
            kflow::local_stamp(started),
            trig,
            duration(started, r["endedAt"].as_i64()),
            r["vars"]["release"]["name"].as_str().unwrap_or("").to_string(),
            err,
        ];
        for (c, text) in cells.iter().enumerate() {
            unsafe { Rtable_set_cell(table, row, c as c_int, cstr(text).as_ptr()) };
        }
        let id = r["id"].as_str().unwrap_or("").to_string();
        if Some(&id) == shown.as_ref() {
            sel = i as i32;
        }
        ids.push(id);
    }
    ui::visible(w("publish.runs-empty"), runs.is_empty());
    st(|s| s.run_ids = ids);
    unsafe { Rtable_set_selected(table, sel) };
    st(|s| s.building = false);
}

fn show_run(run_id: &str) {
    let Some(fid) = flow_id() else { return };
    let Some(run) = mgr::get_run(&fid, run_id) else { return };
    let live = run["state"] == "running";
    st(|s| {
        s.run_view = Some(RunView { id: run_id.to_string(), run, live });
        if s.selected.len() == 1 {
            s.tab_output = true;
        }
    });
    render_toolbar();
    apply_states();
    render_inspector();
}

/// A run started, moved on or ended (the manager's ticks).
fn on_change() {
    if st(|s| s.root) == R_INVALID_ID {
        return;
    }
    let visible = visible_now();
    if visible {
        render_list();
    }
    let Some(fid) = flow_id() else { return };
    let live = mgr::live_of(&fid);
    let current = st(|s| s.run_view.as_ref().map(|r| (r.id.clone(), r.live)));
    let mut ended: Option<Value> = None;
    match (&live, &current) {
        (Some(l), cur) if cur.as_ref().map(|c| c.0.clone()) != Some(l.id()) => {
            // follow a run of the open flow as soon as it starts (Run, schedule or file change)
            let run = l.snapshot();
            st(|s| s.run_view = Some(RunView { id: l.id(), run, live: true }));
            if visible {
                render_runs();
            }
        }
        (Some(l), _) => {
            let run = l.snapshot();
            st(|s| {
                if let Some(r) = s.run_view.as_mut() {
                    r.run = run;
                }
            });
        }
        (None, Some((id, true))) => {
            if let Some(run) = mgr::get_run(&fid, id) {
                if run["state"] != "running" {
                    ended = Some(run.clone());
                    st(|s| s.run_view = Some(RunView { id: id.clone(), run, live: false }));
                }
            }
            if visible {
                render_runs();
            }
        }
        _ => {}
    }
    if let Some(run) = ended {
        let rid = run["id"].as_str().unwrap_or("").to_string();
        if st(|s| s.finished_seen.insert(rid)) {
            let name = run["flowName"].as_str().unwrap_or("");
            let state = run["state"].as_str().unwrap_or("");
            let msg = format!("{name}: {}{}", if state == "success" { "published" } else { state }, run["error"].as_str().map(|e| format!(" - {e}")).unwrap_or_default());
            if state == "success" {
                toast(&msg);
            } else {
                crate::views::toast_error(&msg);
            }
        }
    }
    if !visible {
        return;
    }
    render_toolbar();
    apply_states();
    if st(|s| s.tab_output) {
        if w("publish.out-log") == R_INVALID_ID && inspector_node().is_some() {
            render_inspector();
        } else {
            update_output_log();
        }
    }
}

// ---------- toolbar actions ----------

fn create_flow() {
    let Some(name) = crate::views::prompt("New flow", "Name", "Publish my app") else { return };
    if name.trim().is_empty() {
        return;
    }
    let f = mgr::create_flow(name.trim());
    let id = f["id"].as_str().unwrap_or("").to_string();
    open_flow(&id);
    let first = f["nodes"][0]["id"].as_str().map(String::from);
    rt::later(0.1, move || open_palette(PaletteTarget { after: first, ..Default::default() }));
}

fn run_or_stop() {
    let Some(fid) = flow_id() else { return };
    if mgr::live_of(&fid).is_some() {
        mgr::cancel(&fid);
        return;
    }
    flush_save();
    match mgr::start(&fid, json!({"type": "manual"})) {
        Ok(Some(live)) => {
            let run = live.snapshot();
            st(|s| {
                s.run_view = Some(RunView { id: live.id(), run, live: true });
                if s.selected.len() == 1 {
                    s.tab_output = true;
                }
            });
            render_toolbar();
            apply_states();
            render_inspector();
            render_runs();
        }
        Ok(None) => {}
        Err(e) => crate::views::toast_error(&e),
    }
}

fn export_flow() {
    flush_save();
    let Some(fid) = flow_id() else { return };
    let Some(f) = mgr::get_flow(&fid) else { return };
    let file = io::export_flows(std::slice::from_ref(&f), &mgr::servers());
    let Some(path) = file_dialog(true, "Export flow", &io::export_file_name(f["name"].as_str().unwrap_or(""))) else { return };
    match crate::os::fs::write(&path, serde_json::to_string_pretty(&file).unwrap_or_default()) {
        Ok(_) => {
            toast(&format!("Saved {path}"));
            if let Some(warn) = file["warnings"].as_array().filter(|a| !a.is_empty()) {
                ui::alert(app::window(), "Exported", &warn.iter().filter_map(|w| w.as_str()).map(|w| format!("• {w}")).collect::<Vec<_>>().join("\n"));
            }
        }
        Err(e) => ui::alert(app::window(), "Not saved", &format!("{path}: {e}")),
    }
}

fn zoom(factor: f32) {
    let g = w("publish.graph");
    let (mut x, mut y, mut z) = (0.0, 0.0, 1.0);
    unsafe {
        Rnode_graph_get_view(g, &mut x, &mut y, &mut z);
        Rnode_graph_set_view(g, x, y, (z * factor).clamp(0.25, 2.0));
    }
    update_zoom_label();
}

fn update_zoom_label() {
    let g = w("publish.graph");
    if g == R_INVALID_ID {
        return;
    }
    let (mut x, mut y, mut z) = (0.0, 0.0, 1.0);
    unsafe { Rnode_graph_get_view(g, &mut x, &mut y, &mut z) };
    ui::set_text(w("publish.zoom"), &format!("{}%", (z * 100.0).round()));
}

fn node_menu(h: i32, x: f32, y: f32) {
    let items: Vec<(&str, String)> = if h == 0 {
        vec![("Add a node here...", format!("publish.add-at:{x},{y}")), ("Fit the view", "publish.zoom-fit".into())]
    } else {
        let Some(id) = st(|s| s.nodes_by_handle.get(&h).cloned()) else { return };
        let disabled = node_by_id(&id).is_some_and(|n| truthy(&n["disabled"]));
        vec![
            ("Settings", "publish.tab:settings".to_string()),
            ("Output", "publish.tab:output".into()),
            ("-", String::new()),
            ("Add a node after it...", format!("publish.add-after:{id}")),
            ("Duplicate (Ctrl+D)", "publish.node-duplicate".into()),
            (if disabled { "Enable" } else { "Disable" }, format!("publish.toggle-disabled:{id}")),
            ("-", String::new()),
            ("Delete (Del)", "publish.node-delete".into()),
        ]
    };
    let (mut wx, mut wy) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut wx, &mut wy) };
    ui::context_menu(app::window(), wx, wy, &items);
}

// ---------- graph callbacks ----------

unsafe extern "C" fn cb_linked(_g: Rid, link: c_int, _d: *mut c_void) {
    on_linked(link);
}
unsafe extern "C" fn cb_unlinked(_g: Rid, link: c_int, _d: *mut c_void) {
    on_unlinked(link);
}
unsafe extern "C" fn cb_moved(_g: Rid, node: c_int, _d: *mut c_void) {
    on_moved(node);
}
unsafe extern "C" fn cb_selection(_g: Rid, _node: c_int, _d: *mut c_void) {
    rt::later(0.0, on_selection);
}
unsafe extern "C" fn cb_removed(_g: Rid, node: c_int, _d: *mut c_void) {
    on_removed(node);
}
unsafe extern "C" fn cb_activated(_g: Rid, node: c_int, _d: *mut c_void) {
    if st(|s| s.nodes_by_handle.contains_key(&node)) {
        st(|s| s.tab_output = false);
        rt::later(0.0, render_inspector);
    }
}
unsafe extern "C" fn cb_context(_g: Rid, node: c_int, x: f32, y: f32, _d: *mut c_void) {
    rt::later(0.0, move || node_menu(node, x, y));
}
unsafe extern "C" fn cb_canvas(_g: Rid, _item: c_int, x: f32, y: f32, _d: *mut c_void) {
    rt::later(0.0, move || open_palette(PaletteTarget { at: Some((x as f64 - 105.0, y as f64 - 33.0)), ..Default::default() }));
}
unsafe extern "C" fn cb_wire_dropped(_g: Rid, pin: c_int, x: f32, y: f32, _d: *mut c_void) {
    let Some((node, port)) = st(|s| s.outs.get(&pin).cloned()) else { return };
    rt::later(0.0, move || open_palette(PaletteTarget { after: Some(node), port: Some(port), at: Some((x as f64, y as f64 - 33.0)) }));
}
unsafe extern "C" fn cb_connect(_g: Rid, out: c_int, inp: c_int, _d: *mut c_void) -> c_int {
    // a wire into its own node is refused
    st(|s| match (s.outs.get(&out), s.ins.get(&inp)) {
        (Some((from, _)), Some(to)) => (from != to) as c_int,
        _ => 0,
    })
}
unsafe extern "C" fn cb_key(_w: Rid, e: *const REvent, _d: *mut c_void) -> c_int {
    let e = &*e;
    if e.type_ != R_EVENT_KEY_DOWN {
        return 0;
    }
    let ctrl = e.modifiers & (R_MOD_CTRL as u32 | R_MOD_SUPER as u32) != 0;
    let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
    let handled = match e.key {
        R_KEY_Z if ctrl => {
            rt::later(0.0, move || restore(!shift));
            true
        }
        R_KEY_Y if ctrl => {
            rt::later(0.0, || restore(false));
            true
        }
        R_KEY_A if ctrl => {
            let g = w("publish.graph");
            for h in st(|s| s.nodes_by_handle.keys().copied().collect::<Vec<_>>()) {
                Rnode_graph_select_node(g, h, 1);
            }
            rt::later(0.0, on_selection);
            true
        }
        R_KEY_D if ctrl => {
            rt::later(0.0, duplicate_selection);
            true
        }
        R_KEY_TAB | R_KEY_N if !ctrl => {
            let after = st(|s| if s.selected.len() == 1 { Some(s.selected[0].clone()) } else { None });
            rt::later(0.0, move || open_palette(PaletteTarget { after, ..Default::default() }));
            true
        }
        R_KEY_0 if !ctrl => {
            Rnode_graph_frame_all(w("publish.graph"));
            true
        }
        R_KEY_ESCAPE => {
            Rnode_graph_clear_selection(w("publish.graph"));
            rt::later(0.0, on_selection);
            true
        }
        _ => false,
    };
    handled as c_int
}

unsafe extern "C" fn cb_run_selected(_t: Rid, row: c_int, _d: *mut c_void) {
    if st(|s| s.building) || row < 0 {
        return;
    }
    if let Some(id) = st(|s| s.run_ids.get(row as usize).cloned()) {
        rt::later(0.0, move || show_run(&id));
    }
}

// ---------- building the menu ----------

fn build(host: Rid) {
    let dir = crate::ui_dir();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&dir.join("publish.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.root = root);
    crate::views::responsive::on_width(|width| {
        let narrow = width < crate::views::responsive::PHONE;
        st(|s| s.narrow = narrow);
        // a phone: the settings of the node under the canvas instead of beside it
        ui::set_attr(w("publish.body"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
        // a phone: a shorter name box, so that the menu button, the name and the Active switch share one row
        ui::set_attr(w("publish.name"), "Width", if narrow { "150" } else { "210" });
        // a tablet: the list gets a bit more of the width
        let side = if width < 1100.0 { 0.34 } else { 0.24 };
        ui::set_attr(w("publish.side"), "Slot.Fill", &side.to_string());
        ui::set_attr(w("publish.main"), "Slot.Fill", &(1.0 - side).to_string());
        fit_layout();
    });
    let g = w("publish.graph");
    let table = w("publish.runs-table");
    unsafe {
        for port in ["success", "error", "true", "false"] {
            let (r, gg, b) = rgb(nodes::port_color(port));
            Rnode_graph_set_type_color(g, cstr(port).as_ptr(), r, gg, b);
        }
        Rnode_graph_set_linked_callback(g, Some(cb_linked), std::ptr::null_mut());
        Rnode_graph_set_unlinked_callback(g, Some(cb_unlinked), std::ptr::null_mut());
        Rnode_graph_set_moved_callback(g, Some(cb_moved), std::ptr::null_mut());
        Rnode_graph_set_selection_callback(g, Some(cb_selection), std::ptr::null_mut());
        Rnode_graph_set_removed_callback(g, Some(cb_removed), std::ptr::null_mut());
        Rnode_graph_set_activated_callback(g, Some(cb_activated), std::ptr::null_mut());
        Rnode_graph_set_context_callback(g, Some(cb_context), std::ptr::null_mut());
        Rnode_graph_set_canvas_activated_callback(g, Some(cb_canvas), std::ptr::null_mut());
        Rnode_graph_set_wire_dropped_callback(g, Some(cb_wire_dropped), std::ptr::null_mut());
        Rnode_graph_set_connect_callback(g, Some(cb_connect), std::ptr::null_mut());
        Rwidget_set_focusable(g, 1);
        Rwidget_set_event_callback(g, Some(cb_key), std::ptr::null_mut());
        Rtable_set_selection_changed_callback(table, Some(cb_run_selected), std::ptr::null_mut());
        for (c, width) in [(0, 90.0), (1, 150.0), (2, 120.0), (3, 80.0), (4, 130.0)] {
            Rtable_set_column_width(table, c, width);
        }
        Rtable_set_column_fill(table, 5, 1.0);
    }
    sort::add_to_with(w("publish.tools"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last run")], || {
        st(|s| s.list_sig.clear());
        render_list();
    });
    ui::on_text_changed(w("publish.search"), |q| {
        st(|s| s.query = q.trim().to_string());
        render_list();
    });
    // drag a flow to reorder the list; drop a flow file on the list to import it
    lively::reorder_list_and_files(w("publish.flows"), DRAG, move_flow, |p| lively::has_ext(p, &["json"]), |paths, _, _| import_dropped(paths));
    lively::file_target(w("publish.side"), |p| lively::has_ext(p, &["json"]), |paths, _, _| import_dropped(paths));
    ui::on_text_committed(w("publish.search"), |_| {
        let q = st(|s| s.query.to_lowercase());
        let mut flows = mgr::flows();
        flows.sort_by_key(|f| f["name"].as_str().unwrap_or("").to_lowercase());
        if let Some(f) = flows.iter().find(|f| q.split_whitespace().all(|t| f["name"].as_str().unwrap_or("").to_lowercase().contains(t))) {
            open_flow(f["id"].as_str().unwrap_or(""));
        }
    });
    ui::on_text_changed(w("publish.name"), |t| {
        let t: String = t.chars().take(60).collect();
        let changed = st(|s| match s.flow.as_mut() {
            Some(f) if f["name"].as_str() != Some(&t) => {
                f["name"] = json!(t);
                true
            }
            _ => false,
        });
        if changed {
            mark_dirty();
        }
    });
    ui::on_text_committed(w("publish.name"), |_| {
        st(|s| {
            if let Some(f) = s.flow.as_mut() {
                if f["name"].as_str().unwrap_or("").trim().is_empty() {
                    f["name"] = json!("Untitled flow");
                    s.dirty = true;
                }
            }
        });
        flush_save();
    });
    bind_actions();
    mgr::listen(on_change);
    rt::every(1.0, || {
        if st(|s| s.root) != R_INVALID_ID && visible_now() {
            update_zoom_label();
        }
        true
    });
    // the flow open last time
    let last = app::with(|a| a.setting_str("publishFlow", ""));
    if !last.is_empty() && mgr::get_flow(&last).is_some() {
        open_flow(&last);
    } else {
        render();
    }
}

fn bind_actions() {
    rt::on_arg("publish.open", |id, _| {
        if flow_id().as_deref() != Some(id) {
            open_flow(id)
        }
    });
    rt::on("publish.new", create_flow);
    rt::on("publish.import", open_import);
    rt::on_arg("publish.dlg", |r, _| close_dialog(r.parse().unwrap_or(0)));
    rt::on("publish.toggle-list", || {
        st(|s| {
            if s.narrow {
                s.list_open = !s.list_open;
            } else {
                s.list_hidden = !s.list_hidden;
            }
        });
        fit_layout();
    });
    rt::on("publish.toggle-inspector", || {
        let hidden = st(|s| {
            s.inspector_hidden = !s.inspector_hidden;
            s.inspector_hidden
        });
        ui::visible(w("publish.inspector-pane"), !hidden);
    });
    rt::on_arg("publish.active", |_, sender| {
        let on = unsafe { Rcheckbox_is_checked(sender) } != 0;
        let Some(f) = st(|s| {
            let f = s.flow.as_mut()?;
            if truthy(&f["active"]) == on {
                return None;
            }
            f["active"] = json!(on);
            s.dirty = true;
            Some(f.clone())
        }) else {
            return;
        };
        flush_save();
        let autos = f["nodes"].as_array().map(|a| a.iter().filter(|n| n["type"] == "trigger.schedule" || n["type"] == "trigger.watch").count()).unwrap_or(0);
        let name = f["name"].as_str().unwrap_or("");
        toast(&if on {
            if autos > 0 {
                format!("{name} is active: its schedule / file change triggers are on")
            } else {
                format!("{name} is active, but it has no Schedule or File change trigger")
            }
        } else {
            format!("{name} is inactive")
        });
        render_toolbar();
        render_inspector();
    });
    rt::on("publish.undo", || restore(true));
    rt::on("publish.redo", || restore(false));
    rt::on("publish.add-node", || {
        let after = st(|s| if s.selected.len() == 1 { Some(s.selected[0].clone()) } else { None });
        open_palette(PaletteTarget { after, ..Default::default() });
    });
    rt::on_arg("publish.add-after", |id, _| open_palette(PaletteTarget { after: Some(id.to_string()), ..Default::default() }));
    rt::on_arg("publish.add-at", |xy, _| {
        let g = w("publish.graph");
        let mut it = xy.split(',').map(|v| v.parse::<f32>().unwrap_or(0.0));
        let (x, y) = (it.next().unwrap_or(0.0), it.next().unwrap_or(0.0));
        let (mut cx, mut cy) = (0.0, 0.0);
        unsafe { Rnode_graph_to_canvas(g, x, y, &mut cx, &mut cy) };
        open_palette(PaletteTarget { at: Some((cx as f64 - 105.0, cy as f64 - 33.0)), ..Default::default() });
    });
    rt::on_arg("publish.pal-pick", |k, _| {
        st(|s| s.palette_pick = Some(k.to_string()));
        close_dialog(1);
    });
    rt::on("publish.runs-toggle", || {
        st(|s| s.runs_open = !s.runs_open);
        render_toolbar();
        render_runs();
    });
    rt::on("publish.runs-clear", || {
        let Some(f) = st(|s| s.flow.clone()) else { return };
        if !ui::confirm(app::window(), "Clear run history", &format!("Delete the stored runs of {}?", f["name"].as_str().unwrap_or(""))) {
            return;
        }
        mgr::clear_runs(f["id"].as_str().unwrap_or(""));
        st(|s| {
            s.run_view = None;
            s.tab_output = false;
        });
        render();
    });
    rt::on("publish.banner-hide", || {
        st(|s| {
            s.run_view = None;
            s.tab_output = false;
        });
        render_toolbar();
        apply_states();
        render_inspector();
        render_runs();
    });
    rt::on("publish.duplicate", || {
        flush_save();
        let Some(fid) = flow_id() else { return };
        if let Some(copy) = mgr::duplicate_flow(&fid) {
            toast(&format!("Created {}", copy["name"].as_str().unwrap_or("")));
            open_flow(copy["id"].as_str().unwrap_or(""));
        }
    });
    rt::on("publish.export", export_flow);
    rt::on("publish.delete", || {
        let Some(fid) = flow_id() else { return };
        delete_flow_undo(&fid);
    });
    rt::on_arg("publish.row", |arg, _| {
        let (op, id) = arg.split_once('|').unwrap_or((arg, ""));
        let id = id.to_string();
        match op {
            "open" => {
                if flow_id().as_deref() != Some(id.as_str()) {
                    open_flow(&id);
                }
            }
            "run" => {
                if flow_id().as_deref() != Some(id.as_str()) {
                    open_flow(&id);
                }
                run_or_stop();
                render_list();
            }
            "rename" => rename_flow_inline(&id),
            "duplicate" => {
                flush_save();
                if let Some(copy) = mgr::duplicate_flow(&id) {
                    toast(&format!("Created {}", copy["name"].as_str().unwrap_or("")));
                    open_flow(copy["id"].as_str().unwrap_or(""));
                }
            }
            "export" => {
                if flow_id().as_deref() != Some(id.as_str()) {
                    open_flow(&id);
                }
                export_flow();
            }
            "delete" => delete_flow_undo(&id),
            _ => {}
        }
    });
    rt::on("publish.run", run_or_stop);
    // ▶ on a flow of the list: it opens, then runs (or stops when it runs)
    rt::on_arg("publish.run-flow", |id, _| {
        if flow_id().as_deref() != Some(id) {
            open_flow(id);
        }
        run_or_stop();
        render_list();
    });
    rt::on("publish.zoom-in", || zoom(1.2));
    rt::on("publish.zoom-out", || zoom(1.0 / 1.2));
    rt::on("publish.zoom-fit", || {
        unsafe { Rnode_graph_frame_all(w("publish.graph")) };
        rt::later(0.3, update_zoom_label);
    });

    // inspector
    // (scripted checks: a node of a type added and shown; a node picked by its name)
    rt::on_arg("publish.add-type", |key, _| add_node(key, PaletteTarget { after: None, port: None, at: None }));
    rt::on_arg("publish.select-node", |name, _| {
        let id = st(|s| s.flow.as_ref().and_then(|f| f["nodes"].as_array().and_then(|a| a.iter().find(|n| n["name"].as_str() == Some(name) || n["type"].as_str() == Some(name)).and_then(|n| n["id"].as_str().map(String::from)))));
        if let Some(id) = id {
            st(|s| s.selected = vec![id]);
            render_inspector();
        }
    });
    crate::views::responsive::on_width(|_| {
        rt::later(0.05, fit_output_log);
    });
    rt::on_arg("publish.tab", |tab, _| {
        st(|s| s.tab_output = tab == "output");
        render_inspector();
    });
    rt::on_arg("publish.cfg-check", |key, sender| {
        let Some(n) = inspector_node() else { return };
        let on = unsafe { Rcheckbox_is_checked(sender) } != 0;
        field_changed(n["id"].as_str().unwrap_or(""), key, json!(on));
    });
    rt::on_arg("publish.cfg-select", |key, sender| {
        let Some(n) = inspector_node() else { return };
        let Some(f) = type_of(&n).and_then(|t| t.field(key)) else { return };
        let i = unsafe { Rcombo_box_get_selected(sender) };
        if let Some((v, _)) = f.options.get(i.max(0) as usize) {
            field_changed(n["id"].as_str().unwrap_or(""), key, json!(v));
        }
    });
    rt::on_arg("publish.cfg-server", |key, sender| {
        let Some(n) = inspector_node() else { return };
        let i = unsafe { Rcombo_box_get_selected(sender) };
        if let Some(id) = st(|s| s.server_choices.get(i.max(0) as usize).cloned()) {
            field_changed(n["id"].as_str().unwrap_or(""), key, json!(id));
        }
    });
    rt::on_arg("publish.cron-preset", |_, sender| {
        let i = unsafe { Rcombo_box_get_selected(sender) };
        if i <= 0 {
            return;
        }
        let Some(n) = inspector_node() else { return };
        let Some((expr, _)) = CRON_PRESETS.get(i as usize - 1) else { return };
        ui::set_input_text(w("publish.f.cron"), expr);
        field_changed(n["id"].as_str().unwrap_or(""), "cron", json!(expr));
        unsafe { Rcombo_box_set_selected(sender, 0) };
    });
    rt::on_arg("publish.node-disabled", |_, sender| {
        let Some(n) = inspector_node() else { return };
        let id = n["id"].as_str().unwrap_or("").to_string();
        let on = unsafe { Rcheckbox_is_checked(sender) } != 0;
        if truthy(&n["disabled"]) == on {
            return;
        }
        snapshot();
        with_node(&id, |n| n["disabled"] = json!(on));
        refresh_node_look(&id);
        mark_dirty();
    });
    rt::on_arg("publish.toggle-disabled", |id, _| {
        let Some(n) = node_by_id(id) else { return };
        snapshot();
        let on = !truthy(&n["disabled"]);
        with_node(id, |n| n["disabled"] = json!(on));
        refresh_node_look(id);
        mark_dirty();
        render_inspector();
    });
    rt::on("publish.node-duplicate", duplicate_selection);
    rt::on("publish.node-delete", delete_selection);
    rt::on_arg("publish.var", |i, _| {
        let Some(v) = st(|s| s.vars.get(i.parse::<usize>().unwrap_or(usize::MAX)).cloned()) else { return };
        let Some(n) = inspector_node() else { return };
        let text = format!("{{{{{v}}}}}");
        let field = st(|s| s.last_field.clone()).or_else(|| {
            // the first text field of the node
            type_of(&n).and_then(|t| {
                t.fields
                    .iter()
                    .find(|f| matches!(f.kind, Kind::Text | Kind::Code | Kind::Textarea | Kind::Folder | Kind::RemoteFolder | Kind::RemoteFile) && nodes::field_visible(f, &n["config"], t))
                    .map(|f| (f.key.to_string(), w(&format!("publish.f.{}", f.key)), matches!(f.kind, Kind::Code | Kind::Textarea)))
            })
        });
        let Some((key, wid, editor)) = field else { return };
        if wid == R_INVALID_ID {
            return;
        }
        let nid = n["id"].as_str().unwrap_or("").to_string();
        if editor {
            unsafe {
                Rtext_editor_insert_text(wid, cstr(&text).as_ptr());
                Rwidget_focus(wid);
            }
            field_changed(&nid, &key, json!(ui::editor_text(wid)));
        } else {
            let value = format!("{}{text}", ui::input_text(wid));
            ui::set_input_text(wid, &value);
            unsafe { Rwidget_focus(wid) };
            field_changed(&nid, &key, json!(value));
        }
        st(|s| s.last_field = Some((key, wid, editor)));
    });
    rt::on_arg("publish.browse", |key, _| {
        let input = w(&format!("publish.f.{key}"));
        let start = ui::input_text(input);
        if let Some(p) = crate::views::pick_folder("Folder", &start) {
            ui::set_input_text(input, &p);
            if let Some(n) = inspector_node() {
                field_changed(n["id"].as_str().unwrap_or(""), key, json!(p));
            }
        }
    });
    rt::on_arg("publish.browse-remote", |key, _| {
        let Some(n) = inspector_node() else { return };
        let Some(f) = type_of(&n).and_then(|t| t.field(key)) else { return };
        let server = n["config"]["server"].as_str().unwrap_or("").to_string();
        let current = as_text(&n["config"][key]).trim().to_string();
        let file = f.kind == Kind::RemoteFile;
        let start = if file {
            // a relative file starts at the node's folder, when it has one
            if current.starts_with('/') {
                parent_of(&current)
            } else {
                as_text(&n["config"]["dir"]).trim().to_string()
            }
        } else {
            current
        };
        if let Some(p) = browse_remote(&server, &start, file) {
            let id = n["id"].as_str().unwrap_or("").to_string();
            field_changed(&id, key, json!(p));
            render_inspector();
        }
    });
    rt::on("publish.rb-up", || {
        let path = st(|s| s.browse.as_ref().map(|b| b.path.clone())).unwrap_or_default();
        browse_send(BrowseCmd::List(parent_of(&path), false));
    });
    rt::on("publish.rb-mkdir", || {
        let path = st(|s| s.browse.as_ref().map(|b| b.path.clone())).unwrap_or_default();
        let Some(name) = crate::views::prompt("New folder", &format!("In {path}"), "new-folder") else { return };
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            return browse_note("A folder name cannot contain / or \\.", true);
        }
        browse_send(BrowseCmd::Mkdir(format!("{}/{name}", path.trim_end_matches('/'))));
    });
    rt::on("publish.rb-pick", || {
        // the path box may hold a folder that does not exist yet; deploy nodes create it
        let typed = ui::input_text(wd("publish.rb.path")).trim().to_string();
        st(|s| {
            if let Some(b) = s.browse.as_mut() {
                b.picked = Some(if typed.starts_with('/') {
                    let t = typed.trim_end_matches('/');
                    if t.is_empty() {
                        "/".into()
                    } else {
                        t.to_string()
                    }
                } else {
                    b.path.clone()
                });
            }
        });
        close_dialog(1);
    });
    rt::on("publish.test-server", || {
        if let Some(n) = inspector_node() {
            let sid = n["config"]["server"].as_str().unwrap_or("").to_string();
            if !sid.is_empty() {
                test_server(&sid, None);
            }
        }
    });
    rt::on_arg("publish.tree-toggle", |arg, _| {
        let Some((key, rel)) = arg.split_once('|') else { return };
        let Some(n) = inspector_node() else { return };
        let Some(t) = type_of(&n) else { return };
        let Some(f) = t.field(key) else { return };
        let root = nodes::value_or_default(t, &n["config"], f.tree_folder).trim().to_string();
        let k = format!("{root}|{rel}");
        st(|s| {
            if !s.tree_open.remove(&k) {
                s.tree_open.insert(k);
            }
        });
        rt::later(0.0, render_trees);
    });
    rt::on_arg("publish.tree-tick", |arg, sender| {
        let Some((key, rel)) = arg.split_once('|') else { return };
        let on = unsafe { Rcheckbox_is_checked(sender) } != 0;
        set_ticked(key, rel, on);
    });
    rt::on_arg("publish.tree-all", |key, _| {
        let Some(n) = inspector_node() else { return };
        let id = n["id"].as_str().unwrap_or("").to_string();
        with_node(&id, |n| n["config"][key] = json!(""));
        mark_dirty();
        render_trees();
    });
    rt::on_arg("publish.tree-refresh", |_, _| render_trees());

    // import dialog
    rt::on("publish.imp-agent", || {
        if let Some((id, _, _)) = import_agent() {
            app::with(|a| a.store.set_setting("publishImportAgent", &json!(id)));
        }
    });
    rt::on("publish.imp-prompt", || {
        let Some((_, _, folder)) = import_agent() else { return };
        let guide = io::agent_guide(&mgr::servers(), &folder);
        ui::clipboard_set(&format!("Please {TASK}, following the guide below exactly. {AFTER}\n\n---\n\n{guide}"));
        toast("Prompt with the guide copied: paste it into the agent's CLI.");
    });
    rt::on("publish.imp-guide", || {
        let Some((_, _, folder)) = import_agent() else { return };
        match io::write_guide(&folder, &io::agent_guide(&mgr::servers(), &folder)) {
            Ok(path) => {
                ui::clipboard_set(&format!("Read NEXIMUS-PUBLISH.md in this folder, then {TASK}. {AFTER}"));
                toast(&format!("Wrote {path}. A short prompt copied: paste it into the agent's CLI."));
            }
            Err(e) => import_message(&e, ""),
        }
    });
    rt::on("publish.imp-load", || {
        let Some((_, name, folder)) = import_agent() else { return };
        match io::read_agent_flow_file(&folder, &name) {
            Ok((path, text)) => {
                unsafe { Rtext_editor_set_text(wd("publish.imp.text"), cstr(&text).as_ptr()) };
                toast(&format!("Loaded {path}"));
                check_import(true);
            }
            Err(e) => import_message(&e, ""),
        }
    });
    rt::on("publish.imp-file", || {
        let Some(path) = file_dialog(false, "Import a flow file", "") else { return };
        match crate::os::fs::metadata(&path) {
            Ok(m) if m.len() > 8 * 1024 * 1024 => return import_message(&format!("{path} is larger than 8 MB."), ""),
            Err(e) => return import_message(&format!("{path}: {e}"), ""),
            _ => {}
        }
        match crate::os::fs::read_to_string(&path) {
            Ok(text) => {
                unsafe { Rtext_editor_set_text(wd("publish.imp.text"), cstr(&text).as_ptr()) };
                check_import(true);
            }
            Err(e) => import_message(&format!("{path}: {e}"), ""),
        }
    });
    rt::on("publish.imp-check", || {
        check_import(false);
    });
    rt::on("publish.imp-do", || {
        flush_save();
        if let Some(r) = check_import(false) {
            let created = mgr::import_flows(&r.flows);
            st(|s| s.import_done = Some((created, r.warnings)));
            close_dialog(1);
        }
    });
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    init();
    if st(|s| s.root) == R_INVALID_ID {
        build(host);
        return;
    }
    if let Some(id) = flow_id() {
        // the flow may have changed elsewhere (a restore): read it again unless it has edits
        if !st(|s| s.dirty) {
            match mgr::get_flow(&id) {
                Some(f) => st(|s| s.flow = Some(f)),
                None => return close_flow(),
            }
        }
    }
    render();
}

/// Starts the Schedule and File change triggers. Safe to call more than once; call it at startup so that active
/// flows run without the menu being opened first.
pub fn init() {
    mgr::init();
}

/// Shows a flow in this menu (from an agent's card: "Open in Publish").
pub fn reveal(id: &str) {
    crate::show_view("publish");
    if mgr::get_flow(id).is_some() {
        open_flow(id);
    }
}

/// "+ New flow" of the top bar.
pub fn action() {
    if st(|s| s.root) == R_INVALID_ID {
        return;
    }
    create_flow();
}
