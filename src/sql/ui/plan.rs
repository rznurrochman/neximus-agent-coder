//! Visual EXPLAIN, a "Plan" tab: the plan of a statement (sqlcore::plantree) as a diagram (Raven's NodeGraph, the
//! statement on the left and what feeds it to the right, as SQL Server draws it), as an indented tree, or as the
//! engine's raw output. The costliest / slowest steps are red (by their share of the whole), warnings and index
//! hints are listed above the details of the step picked.
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::plantree::{self, PlanNode, PlanTree};
use crate::views::sql::sqlcore::records;
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

/// Share of the whole from which a step is drawn red / amber.
const HOT: f64 = 0.25;
const WARM: f64 = 0.10;
const COL_W: f32 = 290.0;
const SLOT_H: f32 = 150.0;

#[derive(Default)]
struct St {
    plan: Option<PlanTree>,
    analyze: bool,
    selected: Option<usize>,
    /// graph node -> plan node id
    nodes: HashMap<i32, usize>,
    /// tree item -> plan node id
    items: HashMap<Rid, usize>,
    running: bool,
}

pub struct PlanTab {
    id: String,
    conn: String,
    db: Option<String>,
    sql: String,
    root: Rid,
    graph: Rid,
    tree: Rid,
    st: RefCell<St>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<PlanTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<PlanTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

/// Opens the visual plan of a statement (analyze: run it and measure).
pub fn open(conn: &str, db: Option<String>, sql: &str, analyze: bool) {
    let t = PlanTab::new(conn, db, sql, analyze);
    menu::add_tab(t.clone(), true);
    t.run();
}

/// A plan tab showing a plan that is already known (the self-test's recorded plan).
pub fn open_tree(conn: &str, sql: &str, plan: PlanTree) -> Rc<PlanTab> {
    let t = PlanTab::new(conn, None, sql, plan.analyzed);
    menu::add_tab(t.clone(), true);
    t.show_plan(plan);
    t
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<PlanTab>, &str)| {
        rt::on_arg(name, move |arg, _| {
            let (id, rest) = arg.split_once('|').unwrap_or((arg, ""));
            if let Some(t) = tab(id) {
                f(&t, rest);
            }
        });
    };
    bind("sqlp.view", |t, v| t.set_view(v.parse().unwrap_or(0)));
    bind("sqlp.again", |t, _| {
        let analyze = kit::checked(t.root, "sqlp.analyze");
        let write = crate::views::sql::sqlcore::split::classify(&t.sql).write;
        if analyze && write && !kit::confirm_action("Explain analyze", "Analyze runs the statement to measure it. What it changes is rolled back afterwards.", "Run and measure", false) {
            return;
        }
        t.st.borrow_mut().analyze = analyze;
        t.run();
    });
    bind("sqlp.fit", |t, _| unsafe { Rnode_graph_frame_all(t.graph) });
    bind("sqlp.sql", |t, _| {
        menu::open_editor(Some(t.conn.clone()), t.db.clone(), &t.sql, None, None);
    });
    bind("sqlp.copy", |t, _| {
        let raw = t.st.borrow().plan.as_ref().map(|p| p.raw.clone()).unwrap_or_default();
        ui::clipboard_set(&raw);
        crate::views::toast("Copied the plan");
    });
    bind("sqlp.node", |t, n| {
        if let Ok(n) = n.parse::<usize>() {
            t.select(n, true);
        }
    });
    bind("sqlp.connect", |t, _| {
        if menu::connect(&t.conn) {
            t.run();
        }
    });
}

unsafe extern "C" fn selected_cb(_g: Rid, node: i32, d: *mut c_void) {
    let id = &*(d as *const String);
    if let Some(t) = tab(id) {
        let n = t.st.borrow().nodes.get(&node).copied();
        if let Some(n) = n {
            t.select(n, false);
        }
    }
}

unsafe extern "C" fn refuse_link(_g: Rid, _o: i32, _i: i32, _d: *mut c_void) -> i32 {
    0
}

unsafe extern "C" fn tree_cb(_t: Rid, item: Rid, d: *mut c_void) {
    let id = &*(d as *const String);
    if let Some(t) = tab(id) {
        let n = t.st.borrow().items.get(&item).copied();
        if let Some(n) = n {
            t.select(n, false);
        }
    }
}

fn hot_role(share: f64) -> Option<RColorRole> {
    if share >= HOT {
        Some(R_COLOR_DANGER)
    } else if share >= WARM {
        Some(R_COLOR_WARNING)
    } else {
        None
    }
}

fn pct(share: f64) -> String {
    if share >= 0.995 {
        "100%".into()
    } else if share >= 0.1 {
        format!("{:.0}%", share * 100.0)
    } else if share >= 0.001 {
        format!("{:.1}%", share * 100.0)
    } else {
        "0%".into()
    }
}

/// "rows 990 · estimated 1,000"
fn rows_text(n: &PlanNode) -> String {
    let num = plantree::show_num;
    match (n.act_rows, n.est_rows) {
        (Some(a), Some(e)) => format!("rows {} · estimated {}", num(a), num(e)),
        (Some(a), None) => format!("rows {}", num(a)),
        (None, Some(e)) => format!("estimated rows {}", num(e)),
        _ => String::new(),
    }
}

/// "cost 94.5 · 0.401 ms · 2 loops"
fn cost_text(n: &PlanNode) -> String {
    let num = plantree::show_num;
    let mut parts = Vec::new();
    if let Some(c) = n.cost.or(n.self_cost) {
        parts.push(format!("cost {}", num(c)));
    }
    if let Some(t) = n.time_ms {
        parts.push(format!("{} ms", num(t)));
    } else if let Some(t) = n.self_time {
        parts.push(format!("{} ms alone", num(t)));
    }
    if let Some(l) = n.loops.filter(|l| *l > 1.0) {
        parts.push(format!("{} loops", num(l)));
    }
    parts.join(" · ")
}

impl PlanTab {
    fn new(conn: &str, db: Option<String>, sql: &str, analyze: bool) -> Rc<PlanTab> {
        init_actions();
        let id = format!("plan-{}", records::uuid());
        let c = menu::conn(conn);
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="6" Slot.Padding="8,6">
    <Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Text="{name}" TextSize="15" Slot.VAlign="Center"/>
    <Label Name="sqlp.format" Class="muted" Text="" Slot.VAlign="Center"/>
    <HBox Spacing="0">
      <Button Name="sqlp.v0" Text="Diagram" Tooltip="The plan as boxes and arrows" OnClicked="sqlp.view:{id}|0"/>
      <Button Name="sqlp.v1" Text="Tree" Tooltip="The plan as an indented list" OnClicked="sqlp.view:{id}|1"/>
      <Button Name="sqlp.v2" Text="Raw" Tooltip="What the database returned (JSON, XML or text)" OnClicked="sqlp.view:{id}|2"/>
    </HBox>
    <Checkbox Name="sqlp.analyze" Text="Analyze" Checked="{analyze}" Tooltip="Run the statement and measure it (what it changes is rolled back)" Slot.VAlign="Center"/>
    <Button Text="Run again" OnClicked="sqlp.again:{id}"/>
    <Button Text="Fit" Tooltip="Show the whole diagram" OnClicked="sqlp.fit:{id}"/>
    <Button Text="Open SQL" Tooltip="Open the statement in an editor" OnClicked="sqlp.sql:{id}"/>
    <Button Text="Copy plan" Tooltip="Copy the raw plan" OnClicked="sqlp.copy:{id}"/>
  </WrapBox>
  <Label Name="sqlp.footer" Class="dim" Text="" Wrap="true" Slot.Padding="10,0,10,4"/>
  <Label Name="sqlp.note" Class="muted" Text="" Wrap="true" Visibility="Collapsed" Slot.Padding="10,0,10,4"/>
  <Splitter Orientation="Vertical" MinPaneSize="60" Slot.Fill="1">
    <Overlay Slot.Fill="0.62">
      <Switcher Name="sqlp.switch" Index="0">
        <NodeGraph Name="sqlp.graph" Flow="false"/>
        <TreeView Name="sqlp.tree"/>
        <TextEditor Name="sqlp.raw" ReadOnly="true" Wrap="false" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
      </Switcher>
      <VBox Name="sqlp.msg" Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center" MaxWidth="520"/>
    </Overlay>
    <ScrollBox Slot.Fill="0.38">
      <VBox Spacing="10" Slot.Padding="10,6,12,10">
        <VBox Name="sqlp.hints" Spacing="4"/>
        <VBox Name="sqlp.detail" Spacing="4"/>
      </VBox>
    </ScrollBox>
  </Splitter>
</VBox>"#,
            color = esc(&c.as_ref().map(|c| c.color.clone()).unwrap_or_else(|| "#94a3b8".into())),
            name = esc(&c.map(|c| c.name).unwrap_or_default()),
        );
        let root = widget_from_xml(&xml);
        let graph = find(root, "sqlp.graph");
        let tree = find(root, "sqlp.tree");
        let t = Rc::new(PlanTab { id: id.clone(), conn: conn.into(), db, sql: sql.trim().to_string(), root, graph, tree, st: RefCell::new(St { analyze, ..Default::default() }) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let data = Box::into_raw(Box::new(id)) as *mut c_void;
        unsafe {
            Rnode_graph_set_connect_callback(graph, Some(refuse_link), data);
            Rnode_graph_set_selection_callback(graph, Some(selected_cb), data);
            Rtree_view_set_selection_changed_callback(tree, Some(tree_cb), data);
        }
        t.set_view(0);
        t
    }

    fn message(&self, xml: &str) {
        let m = find(self.root, "sqlp.msg");
        ui::clear(m);
        if !xml.is_empty() {
            ui::add_xml(m, xml);
        }
        ui::visible(m, !xml.is_empty());
    }

    fn run(self: &Rc<Self>) {
        if self.st.borrow().running {
            return;
        }
        if !menu::is_connected(&self.conn) {
            return self.message(&format!(r#"<VBox Spacing="8"><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqlp.connect:{}" Slot.HAlign="Center"/></VBox>"#, self.id));
        }
        let analyze = self.st.borrow().analyze;
        self.st.borrow_mut().running = true;
        self.message(&format!(r#"<Label Class="muted" Text="{}"/>"#, if analyze { "Running and measuring the statement..." } else { "Asking for the plan..." }));
        let (conn, db, sql, tid) = (self.conn.clone(), self.db.clone(), self.sql.clone(), self.id.clone());
        kit::bg(
            move || plantree::run(&conn, db.as_deref(), &sql, analyze),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                t.st.borrow_mut().running = false;
                match r {
                    Ok(plan) => t.show_plan(plan),
                    Err(e) => {
                        unsafe { Rnode_graph_clear(t.graph) };
                        t.message(&format!(r#"<Label Class="bad" Text="{}" Wrap="true" Selectable="true"/>"#, esc(&e.message)));
                    }
                }
            },
        );
    }

    fn show_plan(&self, plan: PlanTree) {
        let format = format!("{}{}{}", plan.format, if plan.analyzed { " · measured" } else { " · estimated" }, if plan.rolled_back { " · rolled back" } else { "" });
        ui::set_text(find(self.root, "sqlp.format"), &format);
        let by = if plan.by_time { "Red: the slowest steps (share of the time)" } else { "Red: the costliest steps (share of the cost)" };
        ui::set_text(find(self.root, "sqlp.footer"), &[plan.footer.clone(), by.to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "));
        let note = find(self.root, "sqlp.note");
        ui::set_text(note, &plan.note);
        ui::visible(note, !plan.note.is_empty());
        unsafe { Rtext_editor_set_text(find(self.root, "sqlp.raw"), cstr(&plan.raw).as_ptr()) };
        let first = plan.flat().iter().max_by(|a, b| a.1.share.partial_cmp(&b.1.share).unwrap_or(std::cmp::Ordering::Equal)).map(|(_, n)| n.id);
        let empty = plan.roots.is_empty();
        {
            let mut s = self.st.borrow_mut();
            s.plan = Some(plan);
            s.selected = None;
        }
        self.draw_graph();
        self.fill_tree();
        self.render_hints();
        self.message(if empty { r#"<Label Class="muted" Text="The plan is empty."/>"# } else { "" });
        unsafe { Rnode_graph_frame_all(self.graph) };
        if let Some(n) = first {
            self.select(n, false);
        }
    }

    fn set_view(&self, v: i32) {
        unsafe { Rswitcher_set_index(find(self.root, "sqlp.switch"), v) };
        for i in 0..3 {
            let b = find(self.root, &format!("sqlp.v{i}"));
            ui::set_attr(b, "Style", if i == v { "Primary" } else { "Default" });
        }
        if v == 0 {
            let g = self.graph;
            rt::later(0.0, move || unsafe { Rnode_graph_frame_all(g) });
        }
    }

    /// Places the steps: the root on the left, each child one column to the right, leaves one under the other.
    fn layout(plan: &PlanTree) -> HashMap<usize, (f32, f32)> {
        fn place(n: &PlanNode, depth: usize, next: &mut f32, out: &mut HashMap<usize, (f32, f32)>) -> f32 {
            let y = if n.children.is_empty() {
                let y = *next;
                *next += SLOT_H;
                y
            } else {
                let ys: Vec<f32> = n.children.iter().map(|c| place(c, depth + 1, next, out)).collect();
                ys[0]
            };
            out.insert(n.id, (40.0 + depth as f32 * COL_W, y));
            y
        }
        let mut out = HashMap::new();
        let mut next = 40.0;
        for r in &plan.roots {
            place(r, 0, &mut next, &mut out);
            next += SLOT_H / 3.0;
        }
        out
    }

    fn draw_graph(&self) {
        let g = self.graph;
        unsafe { Rnode_graph_clear(g) };
        let Some(plan) = self.st.borrow().plan.clone() else { return };
        let pos = Self::layout(&plan);
        let accent = kit::theme(R_COLOR_ACCENT);
        let mut nodes = HashMap::new();
        // plan node -> (input pin, output pin)
        let mut pins: HashMap<usize, (i32, i32)> = HashMap::new();
        for (_, n) in plan.flat() {
            let (x, y) = pos.get(&n.id).copied().unwrap_or((40.0, 40.0));
            let title = n.op.chars().take(40).collect::<String>();
            let node = unsafe { Rnode_graph_add_node(g, cstr(&title).as_ptr(), x, y) };
            let c = hot_role(n.share).map(kit::theme).unwrap_or(accent);
            unsafe {
                Rnode_graph_set_node_color(g, node, c.0, c.1, c.2);
                Rnode_graph_set_node_deletable(g, node, 0);
                if n.share >= 0.001 {
                    Rnode_graph_set_node_badge(g, node, cstr(&pct(n.share)).as_ptr());
                }
                Rnode_graph_set_node_shown(g, node);
            }
            let input = unsafe { Rnode_graph_add_input(g, node, cstr("").as_ptr(), std::ptr::null()) };
            let output = if n.children.is_empty() { 0 } else { unsafe { Rnode_graph_add_output(g, node, cstr("").as_ptr(), std::ptr::null()) } };
            pins.insert(n.id, (input, output));
            let mut lines = String::new();
            let mut line = |text: &str, class: &str| {
                if !text.is_empty() {
                    let t: String = if text.chars().count() > 46 { format!("{}…", text.chars().take(45).collect::<String>()) } else { text.to_string() };
                    lines.push_str(&format!(r#"<Label Class="{class}" Text="{}"/>"#, esc(&t)));
                }
            };
            if !n.object.is_empty() {
                line(&format!("{}{}", n.object, if n.index.is_empty() { String::new() } else { format!(" · {}", n.index) }), "");
            } else if !n.index.is_empty() {
                line(&n.index, "");
            }
            line(&rows_text(n), "dim");
            line(&cost_text(n), "dim");
            line(&n.detail, "muted");
            if n.full_scan {
                line("⚠ reads every row", "bad");
            } else if !n.warnings.is_empty() {
                line(&format!("⚠ {}", kit::plural(n.warnings.len(), "warning", "warnings")), "bad");
            }
            if lines.is_empty() {
                lines.push_str(r#"<Label Class="dim" Text=" "/>"#);
            }
            let content = widget_from_xml(&format!(r#"<VBox Spacing="1" Width="230" Slot.Padding="6,2,6,6">{lines}</VBox>"#));
            unsafe { Rnode_graph_set_node_content(g, node, content) };
            nodes.insert(node, n.id);
        }
        for (_, n) in plan.flat() {
            let from = pins.get(&n.id).map(|p| p.1).unwrap_or(0);
            if from == 0 {
                continue;
            }
            for c in &n.children {
                if let Some(to) = pins.get(&c.id) {
                    let link = unsafe { Rnode_graph_connect(g, from, to.0) };
                    if link != 0 {
                        unsafe { Rnode_graph_set_link_shown(g, link) };
                    }
                }
            }
        }
        self.st.borrow_mut().nodes = nodes;
    }

    fn fill_tree(&self) {
        let tv = self.tree;
        unsafe { Rtree_view_clear_items(tv) };
        let Some(plan) = self.st.borrow().plan.clone() else { return };
        let mut items = HashMap::new();
        fn add(tv: Rid, parent: Rid, n: &PlanNode, items: &mut HashMap<Rid, usize>) {
            let mut text = plantree::label(n);
            if !n.index.is_empty() {
                text.push_str(&format!(" [{}]", n.index));
            }
            let extra = [rows_text(n), cost_text(n)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            if !extra.is_empty() {
                text.push_str(&format!("  —  {extra}"));
            }
            if n.share >= 0.001 {
                text.push_str(&format!("  ({})", pct(n.share)));
            }
            if !n.warnings.is_empty() || n.full_scan {
                text.push_str("  ⚠");
            }
            let item = unsafe { Rtree_view_add_item(tv, parent, cstr(&text).as_ptr()) };
            if let Some(role) = hot_role(n.share) {
                let c = kit::theme(role);
                unsafe { Rtree_item_set_text_color(item, c.0, c.1, c.2, 1.0) };
            }
            items.insert(item, n.id);
            for c in &n.children {
                add(tv, item, c, items);
            }
            unsafe { Rtree_item_set_expanded(item, 1) };
        }
        for r in &plan.roots {
            add(tv, R_INVALID_ID, r, &mut items);
        }
        self.st.borrow_mut().items = items;
    }

    fn render_hints(&self) {
        let host = find(self.root, "sqlp.hints");
        ui::clear(host);
        let Some(plan) = self.st.borrow().plan.clone() else { return };
        if plan.hints.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No warnings: nothing in this plan stands out." Wrap="true"/>"#);
            return;
        }
        ui::add_xml(host, &format!(r#"<Label Text="{}" TextSize="14"/>"#, esc(&kit::plural(plan.hints.len(), "hint", "hints"))));
        for h in &plan.hints {
            ui::add_xml(
                host,
                &format!(
                    r#"<HBox Spacing="6"><Label Text="{}" Class="{}" Slot.VAlign="Top"/><Label Text="{}" Wrap="true" Selectable="true" Slot.Fill="1"/><Button Text="Show" Style="Flat" Tooltip="Select this step" OnClicked="sqlp.node:{}|{}" Slot.VAlign="Top"/></HBox>"#,
                    if h.severe { "●" } else { "○" },
                    if h.severe { "bad" } else { "dim" },
                    esc(&h.text),
                    self.id,
                    h.node
                ),
            );
        }
    }

    /// Shows the details of a step; sync: also selects it in the diagram and the tree (a hint's Show button).
    fn select(&self, id: usize, sync: bool) {
        self.st.borrow_mut().selected = Some(id);
        let Some(plan) = self.st.borrow().plan.clone() else { return };
        let Some(n) = plan.node(id) else { return };
        let host = find(self.root, "sqlp.detail");
        ui::clear(host);
        let title_class = if n.share >= HOT { "bad" } else { "" };
        ui::add_xml(host, &format!(r#"<Label Text="{}" TextSize="15" Class="{title_class}" Wrap="true"/>"#, esc(&plantree::label(n))));
        let mut facts = Vec::new();
        let num = plantree::show_num;
        if !n.index.is_empty() {
            facts.push(format!("Index: {}", n.index));
        }
        if let Some(e) = n.est_rows {
            facts.push(format!("Estimated rows: {}", num(e)));
        }
        if let Some(a) = n.act_rows {
            facts.push(format!("Actual rows: {}{}", num(a), if n.loops.is_some_and(|l| l > 1.0) { " a loop" } else { "" }));
        }
        if let Some(l) = n.loops {
            facts.push(format!("Loops: {}", num(l)));
        }
        if let Some(c) = n.cost {
            facts.push(format!("Cost with its children: {}", num(c)));
        }
        if let Some(c) = n.self_cost {
            facts.push(format!("Cost of this step: {}", num(c)));
        }
        if let Some(t) = n.time_ms {
            facts.push(format!("Time with its children: {} ms", num(t)));
        }
        if let Some(t) = n.self_time {
            facts.push(format!("Time of this step: {} ms", num(t)));
        }
        facts.push(format!("Share of the {}: {}", if plan.by_time { "time" } else { "cost" }, pct(n.share)));
        let mut body = String::new();
        for f in facts {
            body.push_str(&format!(r#"<Label Text="{}" Wrap="true"/>"#, esc(&f)));
        }
        for w in &n.warnings {
            body.push_str(&format!(r#"<Label Class="bad" Text="⚠ {}" Wrap="true" Selectable="true"/>"#, esc(w)));
        }
        if !n.detail.is_empty() {
            body.push_str(&format!(r#"<Label Class="mono" Text="{}" Wrap="true" Selectable="true"/>"#, esc(&n.detail)));
        }
        ui::add_xml(host, &format!(r#"<VBox Spacing="3">{body}</VBox>"#));
        if !n.props.is_empty() {
            let mut rows = String::new();
            for (k, v) in n.props.iter().take(80) {
                let v: String = if v.chars().count() > 400 { format!("{}…", v.chars().take(400).collect::<String>()) } else { v.clone() };
                rows.push_str(&format!(r#"<WrapBox Spacing="8"><Label Class="dim" Text="{}" Width="150"/><Label Text="{}" Wrap="true" Selectable="true" MaxWidth="600"/></WrapBox>"#, esc(k), esc(&v)));
            }
            ui::add_xml(host, &format!(r#"<Expander Title="Everything the database says about this step" Expanded="false"><VBox Spacing="2" Slot.Padding="0,4">{rows}</VBox></Expander>"#));
        }
        if sync {
            let node = self.st.borrow().nodes.iter().find(|(_, v)| **v == id).map(|(k, _)| *k);
            if let Some(node) = node {
                unsafe {
                    Rnode_graph_clear_selection(self.graph);
                    Rnode_graph_select_node(self.graph, node, 0);
                    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
                    Rnode_graph_get_node_position(self.graph, node, &mut x, &mut y);
                    Rnode_graph_get_node_size(self.graph, node, &mut w, &mut h);
                    let (mut cx, mut cy, mut k) = (0.0, 0.0, 1.0);
                    Rnode_graph_get_view(self.graph, &mut cx, &mut cy, &mut k);
                    Rnode_graph_set_view(self.graph, x + w / 2.0, y + h / 2.0, k);
                }
            }
            let item = self.st.borrow().items.iter().find(|(_, v)| **v == id).map(|(k, _)| *k);
            if let Some(item) = item {
                unsafe {
                    Rtree_view_set_selected_item(self.tree, item);
                    Rtree_view_scroll_to_item(self.tree, item);
                }
            }
        }
    }
}

impl Tab for PlanTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "plan"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        format!("Plan {}", kit::one_line(&self.sql, 24))
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (sqlui::selftest): the plan of a join on the self-test's SQLite database, and a recorded
/// PostgreSQL plan drawn offline.
pub fn selftest(conn: &str) {
    let sql = "SELECT c.name, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 10 GROUP BY c.name ORDER BY 2 DESC";
    open(conn, None, sql, false);
    let (c2, s2) = (conn.to_string(), sql.to_string());
    match kit::wait(move || plantree::run(&c2, None, &s2, false)) {
        Ok(t) => println!("sql selftest plan: {} steps, {} hints ({})", t.count(), t.hints.len(), t.hints.first().map(|h| h.text.clone()).unwrap_or_default()),
        Err(e) => println!("sql selftest plan: FAILED {}", e.message),
    }
    let mut recorded = plantree::parse_postgres(RECORDED_PG, true).expect("the recorded plan");
    recorded.sql = "SELECT * FROM v_orders o JOIN v_customers c ON c.id = o.customer_id WHERE o.total > 400".into();
    plantree::finish(&mut recorded, true);
    let sql = recorded.sql.clone();
    let t = open_tree(conn, &sql, recorded);
    for v in [1, 2, 0] {
        t.set_view(v);
    }
    let first_hint = t.st.borrow().plan.as_ref().and_then(|p| p.hints.first().map(|h| h.node));
    if let Some(n) = first_hint {
        t.select(n, true);
    }
}

/// A small EXPLAIN (FORMAT JSON, ANALYZE) of PostgreSQL for the self-test.
const RECORDED_PG: &str = r#"[{"Plan":{"Node Type":"Hash Join","Join Type":"Inner","Startup Cost":6.5,"Total Cost":103.16,"Plan Rows":990,"Actual Total Time":0.52,"Actual Rows":990,"Actual Loops":1,"Hash Cond":"(o.customer_id = c.id)","Plans":[{"Node Type":"Seq Scan","Relation Name":"v_orders","Alias":"o","Total Cost":94.0,"Plan Rows":99,"Actual Total Time":0.401,"Actual Rows":990,"Actual Loops":1,"Filter":"(total > '400'::numeric)","Rows Removed by Filter":4010},{"Node Type":"Hash","Total Cost":4.0,"Plan Rows":200,"Actual Total Time":0.045,"Actual Rows":200,"Actual Loops":1,"Plans":[{"Node Type":"Seq Scan","Relation Name":"v_customers","Alias":"c","Total Cost":4.0,"Plan Rows":200,"Actual Total Time":0.019,"Actual Rows":200,"Actual Loops":1}]}]},"Planning Time":0.31,"Execution Time":0.67}]"#;
