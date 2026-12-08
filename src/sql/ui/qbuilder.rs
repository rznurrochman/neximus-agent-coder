//! Visual query builder, a tab of the SQL menu: the tables of a database / schema in a list on the left, dragged
//! (or double-clicked, or added) onto a canvas (Raven's NodeGraph, as the ER diagram); each box lists the columns
//! of its table: the dot left of a column ticks it (square: ticked), dragging from the dot right of a column to a
//! column of another table joins them by hand, and the foreign keys between the tables on the canvas join them
//! by themselves. A click on a join (right click or double click) edits its type and columns. The panels below
//! set the aggregate / alias of the ticked columns, the joins, WHERE, GROUP BY (suggested as soon as something is
//! aggregated), HAVING and ORDER BY; DISTINCT, LIMIT and OFFSET sit in the toolbar. The SELECT is written live in
//! the connection's dialect (sqlcore::qmodel) and opens in an editor (Open in editor, Run).
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::dialect::dialect;
use crate::views::sql::sqlcore::qmodel::{Agg, Cond, JoinKind, Op, OrderItem, QCol, Query};
use crate::views::sql::sqlcore::{manager, records, Ctx, Kind};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::rc::Rc;

const DRAG: &str = "sqlq-table";

#[derive(Default)]
struct St {
    q: Query,
    kind: Option<Kind>,
    /// tables and views of the database / schema: (name, view)
    objects: Vec<(String, bool)>,
    /// list item -> object name
    items: HashMap<Rid, String>,
    /// graph node -> table id
    nodes: HashMap<i32, u32>,
    /// pin -> (table id, column)
    pins: HashMap<i32, (u32, String)>,
    /// (table id, column) -> input pin
    inputs: HashMap<(u32, String), i32>,
    /// graph link -> (join id, index of its column pair)
    links: HashMap<i32, (u32, usize)>,
    pos: HashMap<u32, (f32, f32)>,
    selected: Option<u32>,
    building: bool,
    loaded: bool,
    loading: bool,
}

pub struct QbTab {
    id: String,
    conn: String,
    ctx: Ctx,
    root: Rid,
    graph: Rid,
    list: Rid,
    st: RefCell<St>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<QbTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<QbTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

/// Opens the query builder for a connection (ctx: database / schema; ctx.name: a table to start with).
pub fn open(conn: &str, ctx: &Ctx) {
    let t = QbTab::new(conn, ctx);
    menu::add_tab(t.clone(), true);
    if let Some(name) = ctx.name.clone() {
        t.add_table(&name, None);
    }
}

// ---------- actions ----------

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    // "sqlq.x:TAB|a|b": the tab, the rest split at |, the widget that fired
    let bind = |name: &str, f: fn(&Rc<QbTab>, &[&str], Rid)| {
        rt::on_arg(name, move |arg, sender| {
            let parts: Vec<&str> = arg.split('|').collect();
            if let Some(t) = parts.first().and_then(|id| tab(id)) {
                t.read_forms();
                f(&t, &parts[1..], sender);
            }
        });
    };
    bind("sqlq.run", |t, _, _| t.to_editor(true));
    bind("sqlq.open", |t, _, _| t.to_editor(false));
    bind("sqlq.copy", |t, _, _| {
        ui::clipboard_set(&t.sql());
        crate::views::toast("Copied the SQL");
    });
    bind("sqlq.refresh", |t, _, _| t.load_objects());
    bind("sqlq.connect", |t, _, _| {
        if menu::connect(&t.conn) {
            t.load_objects();
        }
    });
    bind("sqlq.fit", |t, _, _| unsafe { Rnode_graph_frame_all(t.graph) });
    bind("sqlq.clear", |t, _, _| {
        if t.st.borrow().q.tables.is_empty() || kit::confirm_action("Clear the query", "Take every table off the canvas and start again?", "Clear", true) {
            {
                let mut s = t.st.borrow_mut();
                s.q = Query::new();
                s.pos.clear();
                s.selected = None;
            }
            t.changed(true);
        }
    });
    bind("sqlq.add", |t, _, _| {
        let item = unsafe { Rtree_view_get_selected_item(t.list) };
        let name = t.st.borrow().items.get(&item).cloned();
        match name {
            Some(n) => t.add_table(&n, None),
            None => crate::views::toast("Pick a table in the list first."),
        }
    });
    bind("sqlq.distinct", |t, _, w| {
        t.st.borrow_mut().q.distinct = unsafe { Rcheckbox_is_checked(w) } != 0;
        t.changed(false);
    });
    bind("sqlq.limit", |t, _, _| t.changed(false));
    // ticked columns
    bind("sqlq.tick", |t, a, w| {
        let (Some(tid), Some(col)) = (a.first().and_then(|v| v.parse::<u32>().ok()), a.get(1)) else { return };
        let on = unsafe { Rcheckbox_is_checked(w) } != 0;
        if t.st.borrow().q.is_ticked(tid, col) != on {
            t.st.borrow_mut().q.toggle(tid, col);
        }
        t.mark_pin(tid, col);
        t.changed_later(false);
    });
    bind("sqlq.all", |t, a, _| {
        let Some(tid) = a.first().and_then(|v| v.parse::<u32>().ok()) else { return };
        let on = a.get(1) == Some(&"1");
        let cols: Vec<String> = t.st.borrow().q.table(tid).map(|x| x.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
        {
            let mut s = t.st.borrow_mut();
            for c in &cols {
                if s.q.is_ticked(tid, c) != on {
                    s.q.toggle(tid, c);
                }
            }
        }
        for c in &cols {
            t.mark_pin(tid, c);
        }
        t.changed_later(false);
    });
    bind("sqlq.agg", |t, a, w| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let agg = Agg::from_index(unsafe { Rcombo_box_get_selected(w) });
        let tc = {
            let mut s = t.st.borrow_mut();
            s.q.outputs.get_mut(i).map(|o| {
                o.agg = agg;
                (o.table, o.column.clone())
            })
        };
        if let Some((tid, col)) = tc {
            t.mark_pin(tid, &col);
        }
        t.changed_later(false);
    });
    bind("sqlq.oalias", |t, _, _| t.changed(false));
    bind("sqlq.omove", |t, a, _| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let up = a.get(1) == Some(&"up");
        {
            let mut s = t.st.borrow_mut();
            let len = s.q.outputs.len();
            if i < len {
                let j = if up { i.checked_sub(1) } else { (i + 1 < len).then_some(i + 1) };
                if let Some(j) = j {
                    s.q.outputs.swap(i, j);
                }
            }
        }
        t.changed_later(false);
    });
    bind("sqlq.odel", |t, a, _| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let tc = {
            let mut s = t.st.borrow_mut();
            (i < s.q.outputs.len()).then(|| {
                let o = s.q.outputs.remove(i);
                (o.table, o.column)
            })
        };
        if let Some((tid, col)) = tc {
            t.mark_pin(tid, &col);
        }
        t.changed_later(false);
    });
    // joins
    bind("sqlq.jkind", |t, a, w| {
        let Some(jid) = a.first().and_then(|v| v.parse::<u32>().ok()) else { return };
        let k = JoinKind::from_index(unsafe { Rcombo_box_get_selected(w) });
        if let Some(j) = t.st.borrow_mut().q.join_mut(jid) {
            j.kind = k;
        }
        t.changed_later(false);
    });
    bind("sqlq.jedit", |t, a, _| {
        if let Some(jid) = a.first().and_then(|v| v.parse::<u32>().ok()) {
            let t = t.clone();
            rt::later(0.0, move || t.edit_join(jid));
        }
    });
    bind("sqlq.jdel", |t, a, _| {
        if let Some(jid) = a.first().and_then(|v| v.parse::<u32>().ok()) {
            t.st.borrow_mut().q.unjoin(jid);
            t.changed_later(true);
        }
    });
    bind("sqlq.jnew", |t, _, _| {
        let t = t.clone();
        rt::later(0.0, move || t.new_join());
    });
    // WHERE and HAVING rows: "w" or "h", the row, what changed
    bind("sqlq.cadd", |t, a, _| {
        let having = a.first() == Some(&"h");
        let first = t.columns_list(having).into_iter().next();
        {
            let mut s = t.st.borrow_mut();
            let (table, column) = first.map(|(tb, c, _)| (tb, c)).unwrap_or_default();
            let c = Cond { table, column, agg: if having { Agg::Count } else { Agg::None }, ..Default::default() };
            if having {
                s.q.having.push(c);
            } else {
                s.q.wheres.push(c);
            }
        }
        t.changed_later(false);
    });
    bind("sqlq.cset", |t, a, w| {
        let having = a.first() == Some(&"h");
        let i = a.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let what = a.get(2).copied().unwrap_or("");
        let sel = unsafe { Rcombo_box_get_selected(w) };
        let cols = t.columns_list(having);
        let rerender = {
            let mut s = t.st.borrow_mut();
            let list = if having { &mut s.q.having } else { &mut s.q.wheres };
            let Some(c) = list.get_mut(i) else { return };
            match what {
                "conj" => {
                    c.or = sel == 1;
                    false
                }
                "col" => {
                    if let Some((tb, col, _)) = cols.get(sel.max(0) as usize) {
                        c.table = *tb;
                        c.column = col.clone();
                    }
                    false
                }
                "agg" => {
                    c.agg = Agg::from_index(sel);
                    false
                }
                "op" => {
                    let before = c.op.values();
                    c.op = Op::from_index(sel);
                    before != c.op.values()
                }
                _ => false,
            }
        };
        t.changed_later(rerender);
    });
    bind("sqlq.cval", |t, _, _| t.changed(false));
    bind("sqlq.cdel", |t, a, _| {
        let having = a.first() == Some(&"h");
        let i = a.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        {
            let mut s = t.st.borrow_mut();
            let list = if having { &mut s.q.having } else { &mut s.q.wheres };
            if i < list.len() {
                list.remove(i);
            }
        }
        t.changed_later(false);
    });
    // GROUP BY
    bind("sqlq.gauto", |t, _, w| {
        let on = unsafe { Rcheckbox_is_checked(w) } != 0;
        {
            let mut s = t.st.borrow_mut();
            if !on && s.q.group_auto {
                // start the hand-made list from the suggestion
                s.q.group = s.q.suggested_group();
            }
            s.q.group_auto = on;
        }
        t.changed_later(false);
    });
    bind("sqlq.gtick", |t, a, w| {
        let (Some(tid), Some(col)) = (a.first().and_then(|v| v.parse::<u32>().ok()), a.get(1)) else { return };
        let on = unsafe { Rcheckbox_is_checked(w) } != 0;
        {
            let mut s = t.st.borrow_mut();
            let g = (tid, col.to_string());
            s.q.group.retain(|x| *x != g);
            if on {
                s.q.group.push(g);
            }
        }
        t.changed(false);
    });
    // ORDER BY
    bind("sqlq.radd", |t, _, _| {
        let first = t.order_list().into_iter().next();
        if let Some((table, column, _)) = first {
            t.st.borrow_mut().q.order.push(OrderItem { table, column, agg: Agg::None, desc: false });
        }
        t.changed_later(false);
    });
    bind("sqlq.rset", |t, a, w| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let sel = unsafe { Rcombo_box_get_selected(w) };
        let list = t.order_list();
        {
            let mut s = t.st.borrow_mut();
            let Some(o) = s.q.order.get_mut(i) else { return };
            match a.get(1).copied() {
                Some("col") => {
                    if let Some((tb, c, _)) = list.get(sel.max(0) as usize) {
                        o.table = *tb;
                        o.column = c.clone();
                    }
                }
                Some("dir") => o.desc = sel == 1,
                _ => {}
            }
        }
        t.changed(false);
    });
    bind("sqlq.rmove", |t, a, _| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        {
            let mut s = t.st.borrow_mut();
            if i > 0 && i < s.q.order.len() {
                s.q.order.swap(i, i - 1);
            }
        }
        t.changed_later(false);
    });
    bind("sqlq.rdel", |t, a, _| {
        let i = a.first().and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
        {
            let mut s = t.st.borrow_mut();
            if i < s.q.order.len() {
                s.q.order.remove(i);
            }
        }
        t.changed_later(false);
    });
}

// ---------- the canvas' callbacks ----------

fn tab_of(d: *mut c_void) -> Option<Rc<QbTab>> {
    let id = unsafe { &*(d as *const String) };
    tab(id)
}

unsafe extern "C" fn connect_cb(_g: Rid, out: i32, inp: i32, d: *mut c_void) -> i32 {
    let Some(t) = tab_of(d) else { return 0 };
    let s = t.st.borrow();
    match (s.pins.get(&out), s.pins.get(&inp)) {
        (Some(a), Some(b)) => (a.0 != b.0) as i32,
        _ => 0,
    }
}

unsafe extern "C" fn linked_cb(g: Rid, link: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    if t.st.borrow().building {
        return;
    }
    let (out, inp) = (Rnode_graph_get_link_output(g, link), Rnode_graph_get_link_input(g, link));
    let ends = {
        let s = t.st.borrow();
        (s.pins.get(&out).cloned(), s.pins.get(&inp).cloned())
    };
    if let (Some((ta, ca)), Some((tb, cb))) = ends {
        if ca != "*" && cb != "*" {
            t.st.borrow_mut().q.link(ta, &ca, tb, &cb);
        }
    }
    t.changed_later(true);
}

unsafe extern "C" fn unlinked_cb(_g: Rid, link: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    if t.st.borrow().building {
        return;
    }
    let found = t.st.borrow().links.get(&link).copied();
    if let Some((jid, pair)) = found {
        let mut s = t.st.borrow_mut();
        let gone = match s.q.join_mut(jid) {
            Some(j) if j.on.len() > 1 => {
                if pair < j.on.len() {
                    j.on.remove(pair);
                }
                false
            }
            _ => true,
        };
        if gone {
            s.q.unjoin(jid);
        }
    }
    t.changed_later(true);
}

unsafe extern "C" fn moved_cb(g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let tid = t.st.borrow().nodes.get(&node).copied();
    if let Some(tid) = tid {
        let (mut x, mut y) = (0.0, 0.0);
        Rnode_graph_get_node_position(g, node, &mut x, &mut y);
        t.st.borrow_mut().pos.insert(tid, (x.round(), y.round()));
    }
}

unsafe extern "C" fn removed_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let tid = t.st.borrow().nodes.get(&node).copied();
    if let Some(tid) = tid {
        {
            let mut s = t.st.borrow_mut();
            s.q.remove_table(tid);
            s.pos.remove(&tid);
            if s.selected == Some(tid) {
                s.selected = None;
            }
        }
        t.changed_later(true);
    }
}

unsafe extern "C" fn selection_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let tid = t.st.borrow().nodes.get(&node).copied();
    if tid.is_some() && t.st.borrow().selected != tid {
        t.st.borrow_mut().selected = tid;
        let t2 = t.clone();
        rt::later(0.0, move || t2.render_columns());
    }
}

unsafe extern "C" fn pin_clicked_cb(_g: Rid, pin: i32, _x: f32, _y: f32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let tc = t.st.borrow().pins.get(&pin).cloned();
    if let Some((tid, col)) = tc {
        t.st.borrow_mut().q.toggle(tid, &col);
        t.st.borrow_mut().selected = Some(tid);
        t.mark_pin(tid, &col);
        t.changed_later(false);
    }
}

unsafe extern "C" fn activated_cb(_g: Rid, node: i32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let tid = t.st.borrow().nodes.get(&node).copied();
    if let Some(tid) = tid {
        rt::later(0.0, move || t.edit_alias(tid));
    }
}

/// Right click: a menu for the table, the join under the pointer, or the canvas.
unsafe extern "C" fn context_cb(g: Rid, node: i32, x: f32, y: f32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let link = if node == 0 { Rnode_graph_get_link_at(g, x, y) } else { 0 };
    let tid = t.st.borrow().nodes.get(&node).copied();
    let jid = t.st.borrow().links.get(&link).map(|l| l.0);
    rt::later(0.0, move || t.context(tid, jid));
}

/// Double click on the canvas: edits the join under the pointer, else shows everything.
unsafe extern "C" fn canvas_cb(g: Rid, _item: i32, cx: f32, cy: f32, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let (mut wx, mut wy) = (0.0, 0.0);
    Rnode_graph_from_canvas(g, cx, cy, &mut wx, &mut wy);
    let link = Rnode_graph_get_link_at(g, wx, wy);
    let jid = t.st.borrow().links.get(&link).map(|l| l.0);
    match jid {
        Some(j) => {
            rt::later(0.0, move || t.edit_join(j));
        }
        None => Rnode_graph_frame_all(g),
    }
}

/// Tables dragged from the list onto the canvas.
unsafe extern "C" fn drop_cb(target: Rid, event: *const RDropEvent, d: *mut c_void) -> c_int {
    let Some(t) = tab_of(d) else { return 0 };
    let e = &*event;
    let kind = if e.drag_type.is_null() { String::new() } else { text(e.drag_type) };
    if kind != DRAG || e.drag_source != t.list {
        return 0;
    }
    if e.phase == R_DROP_DROPPED {
        let data = if e.text.is_null() { String::new() } else { text(e.text) };
        let names: Vec<String> = {
            let s = t.st.borrow();
            data.split_whitespace().filter_map(|h| h.parse::<Rid>().ok()).filter_map(|h| s.items.get(&h).cloned()).collect()
        };
        let (mut cx, mut cy) = (0.0, 0.0);
        Rnode_graph_to_canvas(target, e.local_x, e.local_y, &mut cx, &mut cy);
        rt::later(0.0, move || {
            for (i, n) in names.iter().enumerate() {
                t.add_table(n, Some((cx + i as f32 * 40.0, cy + i as f32 * 40.0)));
            }
        });
    }
    1
}

unsafe extern "C" fn list_activated_cb(_l: Rid, item: Rid, d: *mut c_void) {
    let Some(t) = tab_of(d) else { return };
    let name = t.st.borrow().items.get(&item).cloned();
    if let Some(n) = name {
        rt::later(0.0, move || t.add_table(&n, None));
    }
}

// ---------- the tab ----------

impl QbTab {
    fn new(conn: &str, ctx: &Ctx) -> Rc<QbTab> {
        init_actions();
        let id = format!("qb-{}", records::uuid());
        let c = menu::conn(conn);
        let meta = menu::meta(conn);
        // the place: the database / schema of the tree node, else the connection's own
        let mut place = Ctx { db: ctx.db.clone(), schema: ctx.schema.clone(), ..Default::default() };
        if let Some(m) = &meta {
            if m.has_databases && place.db.is_none() && !m.default_db.is_empty() {
                place.db = Some(m.default_db.clone());
            }
            if m.has_schemas && place.schema.is_none() {
                place.schema = m.default_schema.map(String::from);
            }
        }
        let where_ = [place.db.clone(), place.schema.clone()].into_iter().flatten().collect::<Vec<_>>().join(".");
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="6" Slot.Padding="8,6">
    <Label Text="●" Color="{color}" Slot.VAlign="Center"/><Label Text="{name}" TextSize="15" Slot.VAlign="Center"/><Label Class="muted" Text="{place}" Slot.VAlign="Center"/>
    <Button Text="▶ Run" Style="Primary" Tooltip="Open the query in an editor and run it" OnClicked="sqlq.run:{id}"/>
    <Button Text="Open in editor" Tooltip="Open the query in a new SQL editor" OnClicked="sqlq.open:{id}"/>
    <Button Text="Copy SQL" OnClicked="sqlq.copy:{id}"/>
    <Checkbox Name="sqlq.distinct" Text="DISTINCT" Tooltip="Leave out rows that are the same" OnClicked="sqlq.distinct:{id}" Slot.VAlign="Center"/>
    <HBox Spacing="4"><Label Class="dim" Text="Limit" Slot.VAlign="Center"/><TextInput Name="sqlq.limit" Width="70" Placeholder="none" OnChanged="sqlq.limit:{id}"/></HBox>
    <HBox Spacing="4"><Label Class="dim" Text="Offset" Slot.VAlign="Center"/><TextInput Name="sqlq.offset" Width="60" Placeholder="0" OnChanged="sqlq.limit:{id}"/></HBox>
    <Button Text="Fit" Tooltip="Show every table" OnClicked="sqlq.fit:{id}"/>
    <Button Text="Clear" Tooltip="Take every table off the canvas" OnClicked="sqlq.clear:{id}"/>
  </WrapBox>
  <Splitter Orientation="Vertical" MinPaneSize="60" Slot.Fill="1">
    <Splitter MinPaneSize="90" Slot.Fill="0.5">
      <VBox Spacing="4" Slot.Fill="0.26" Slot.Padding="6,0,2,4">
        <HBox Spacing="4"><TextInput Name="sqlq.find" Placeholder="Filter tables" Slot.Fill="1"/><Button Text="" Style="Flat" Tooltip="Load the tables again" OnClicked="sqlq.refresh:{id}"/></HBox>
        <TreeView Name="sqlq.tables" Slot.Fill="1"/>
        <Button Text="+ Add to the canvas" Tooltip="Or drag a table onto the canvas, or double-click it" OnClicked="sqlq.add:{id}"/>
      </VBox>
      <Overlay Slot.Fill="0.74">
        <NodeGraph Name="sqlq.graph" Flow="false"/>
        <VBox Name="sqlq.msg" Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center" MaxWidth="420"/>
      </Overlay>
    </Splitter>
    <TabView Name="sqlq.panels" Slot.Fill="0.3">
      <ScrollBox Slot.Title="Columns"><VBox Name="sqlq.cols" Spacing="6" Slot.Padding="8,6,12,8"/></ScrollBox>
      <ScrollBox Slot.Title="Joins"><VBox Name="sqlq.joins" Spacing="6" Slot.Padding="8,6,12,8"/></ScrollBox>
      <ScrollBox Slot.Title="Where"><VBox Name="sqlq.where" Spacing="6" Slot.Padding="8,6,12,8"/></ScrollBox>
      <ScrollBox Slot.Title="Group by"><VBox Name="sqlq.group" Spacing="6" Slot.Padding="8,6,12,8"/></ScrollBox>
      <ScrollBox Slot.Title="Order by"><VBox Name="sqlq.order" Spacing="6" Slot.Padding="8,6,12,8"/></ScrollBox>
    </TabView>
    <VBox Spacing="2" Slot.Fill="0.2">
      <Label Name="sqlq.warn" Class="bad" Text="" Wrap="true" Visibility="Collapsed" Slot.Padding="8,2,8,0"/>
      <TextEditor Name="sqlq.sql" Language="SQL" ReadOnly="true" LineNumbers="false" Wrap="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Fill="1"/>
    </VBox>
  </Splitter>
</VBox>"#,
            color = esc(&c.as_ref().map(|c| c.color.clone()).unwrap_or_else(|| "#94a3b8".into())),
            name = esc(&c.as_ref().map(|c| c.name.clone()).unwrap_or_default()),
            place = esc(&where_),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let graph = find(root, "sqlq.graph");
        let list = find(root, "sqlq.tables");
        let kind = meta.as_ref().map(|m| m.kind).or_else(|| c.as_ref().map(|c| c.kind()));
        let t = Rc::new(QbTab { id: id.clone(), conn: conn.into(), ctx: place, root, graph, list, st: RefCell::new(St { q: Query::new(), kind, ..Default::default() }) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let data = Box::into_raw(Box::new(id.clone())) as *mut c_void;
        unsafe {
            Rnode_graph_set_connect_callback(graph, Some(connect_cb), data);
            Rnode_graph_set_linked_callback(graph, Some(linked_cb), data);
            Rnode_graph_set_unlinked_callback(graph, Some(unlinked_cb), data);
            Rnode_graph_set_moved_callback(graph, Some(moved_cb), data);
            Rnode_graph_set_removed_callback(graph, Some(removed_cb), data);
            Rnode_graph_set_selection_callback(graph, Some(selection_cb), data);
            Rnode_graph_set_pin_clicked_callback(graph, Some(pin_clicked_cb), data);
            Rnode_graph_set_activated_callback(graph, Some(activated_cb), data);
            Rnode_graph_set_context_callback(graph, Some(context_cb), data);
            Rnode_graph_set_canvas_activated_callback(graph, Some(canvas_cb), data);
            Rnode_graph_set_pin_label_width(graph, 210.0);
            Rwidget_set_drop_callback(graph, Some(drop_cb), data);
            Rtree_view_set_drag_type(list, cstr(DRAG).as_ptr());
            Rtree_view_set_multi_select(list, 1);
            Rtree_view_set_activated_callback(list, Some(list_activated_cb), data);
        }
        let tid = id.clone();
        ui::on_text_changed(find(root, "sqlq.find"), move |_| {
            if let Some(t) = tab(&tid) {
                t.fill_list();
            }
        });
        t.changed(true);
        t
    }

    fn kind(&self) -> Kind {
        self.st.borrow().kind.or_else(|| menu::meta(&self.conn).map(|m| m.kind)).unwrap_or(Kind::Sqlite)
    }

    fn message(&self, xml: &str) {
        let m = find(self.root, "sqlq.msg");
        ui::clear(m);
        if !xml.is_empty() {
            ui::add_xml(m, xml);
        }
        ui::visible(m, !xml.is_empty());
    }

    // ----- the list of tables -----

    fn load_objects(&self) {
        if !menu::is_connected(&self.conn) {
            return self.message(&format!(r#"<VBox Spacing="8"><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqlq.connect:{}" Slot.HAlign="Center"/></VBox>"#, self.id));
        }
        if std::mem::replace(&mut self.st.borrow_mut().loading, true) {
            return;
        }
        if self.st.borrow().kind.is_none() {
            self.st.borrow_mut().kind = menu::meta(&self.conn).map(|m| m.kind);
        }
        let (conn, ctx, tid) = (self.conn.clone(), self.ctx.clone(), self.id.clone());
        kit::bg(
            move || manager::objects(&conn, &ctx),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                {
                    let mut s = t.st.borrow_mut();
                    s.loading = false;
                    s.loaded = true;
                }
                match r {
                    Ok(o) => {
                        let mut list: Vec<(String, bool)> = o.tables.unwrap_or_default().into_iter().map(|x| (x.name, false)).collect();
                        list.extend(o.views.unwrap_or_default().into_iter().map(|x| (x.name, true)));
                        t.st.borrow_mut().objects = list;
                        t.fill_list();
                        t.update_message();
                    }
                    Err(e) => t.message(&format!(r#"<Label Class="bad" Text="{}" Wrap="true"/>"#, esc(&e.message))),
                }
            },
        );
    }

    fn fill_list(&self) {
        let q = kit::text_of(self.root, "sqlq.find").trim().to_lowercase();
        unsafe { Rtree_view_clear_items(self.list) };
        let objects = self.st.borrow().objects.clone();
        let mut items = HashMap::new();
        let dim = kit::theme(R_COLOR_TEXT_DISABLED);
        for (name, view) in objects.iter().filter(|(n, _)| q.is_empty() || n.to_lowercase().contains(&q)) {
            let item = unsafe { Rtree_view_add_item(self.list, R_INVALID_ID, cstr(&if *view { format!("{name}  (view)") } else { name.clone() }).as_ptr()) };
            if *view {
                unsafe { Rtree_item_set_text_color(item, dim.0, dim.1, dim.2, 1.0) };
            }
            items.insert(item, name.clone());
        }
        self.st.borrow_mut().items = items;
    }

    fn update_message(&self) {
        let (empty, objects) = {
            let s = self.st.borrow();
            (s.q.tables.is_empty(), s.objects.len())
        };
        if !empty {
            self.message("");
        } else if objects == 0 && self.st.borrow().loaded {
            self.message(r#"<Label Class="muted" Text="There are no tables here." Wrap="true"/>"#);
        } else {
            self.message(r#"<Label Class="muted" Wrap="true" TextAlign="Center" Text="Drag tables from the list onto this canvas (or double-click them). Click the dot left of a column to tick it; drag from the dot right of a column to a column of another table to join them."/>"#);
        }
    }

    /// Puts a table on the canvas (at a point of the canvas, else at the next free place).
    fn add_table(self: &Rc<Self>, name: &str, at: Option<(f32, f32)>) {
        if !menu::is_connected(&self.conn) && !menu::connect(&self.conn) {
            return;
        }
        let (conn, ctx, tid, name) = (self.conn.clone(), self.ctx.named(name), self.id.clone(), name.to_string());
        kit::bg(
            move || manager::table(&conn, &ctx),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                match r {
                    Ok(info) => t.put_table(&name, info, at),
                    Err(e) => crate::views::toast_error(&e.message),
                }
            },
        );
    }

    fn put_table(&self, name: &str, info: crate::views::sql::sqlcore::TableInfo, at: Option<(f32, f32)>) {
        let cols: Vec<QCol> = info.columns.iter().map(|c| QCol { name: c.name.clone(), type_: c.type_.clone(), pk: c.pk }).collect();
        {
            let mut s = self.st.borrow_mut();
            let n = s.q.tables.len();
            let id = s.q.add_table(self.ctx.schema.clone(), name, cols, info.foreign_keys.clone());
            let place = at.unwrap_or_else(|| {
                let (mut x, mut y) = (40.0 + (n % 3) as f32 * 300.0, 40.0 + (n / 3) as f32 * 280.0);
                // not on top of another box
                while s.pos.values().any(|(px, py)| (px - x).abs() < 60.0 && (py - y).abs() < 60.0) {
                    x += 40.0;
                    y += 40.0;
                }
                (x, y)
            });
            s.pos.insert(id, place);
            s.selected = Some(id);
        }
        self.changed(true);
        if self.st.borrow().q.tables.len() == 1 {
            let g = self.graph;
            rt::later(0.05, move || unsafe { Rnode_graph_frame_all(g) });
        }
    }

    // ----- drawing -----

    fn draw(&self) {
        let g = self.graph;
        self.st.borrow_mut().building = true;
        unsafe { Rnode_graph_clear(g) };
        let (q, pos) = {
            let s = self.st.borrow();
            (s.q.clone(), s.pos.clone())
        };
        let accent = kit::theme(R_COLOR_ACCENT);
        let (mut nodes, mut pins, mut inputs, mut links) = (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let mut outputs: HashMap<(u32, String), i32> = HashMap::new();
        for t in &q.tables {
            let (x, y) = pos.get(&t.id).copied().unwrap_or((40.0, 40.0));
            let title = if t.alias.is_empty() { t.name.clone() } else { format!("{}  {}", t.name, t.alias) };
            let node = unsafe { Rnode_graph_add_node(g, cstr(&title).as_ptr(), x, y) };
            unsafe {
                Rnode_graph_set_node_color(g, node, accent.0, accent.1, accent.2);
                Rnode_graph_set_node_shown(g, node);
            }
            nodes.insert(node, t.id);
            let mut rows: Vec<(String, String)> = vec![("*".into(), "* (all columns)".into())];
            rows.extend(t.columns.iter().map(|c| (c.name.clone(), format!("{} {}   {}", if c.pk { "◆" } else { "·" }, c.name, c.type_))));
            for (col, label) in rows {
                let input = unsafe { Rnode_graph_add_input(g, node, cstr(&label).as_ptr(), std::ptr::null()) };
                let output = unsafe { Rnode_graph_add_output(g, node, cstr("").as_ptr(), std::ptr::null()) };
                unsafe { Rnode_graph_set_pin_multiple(g, input, 1) };
                pins.insert(input, (t.id, col.clone()));
                pins.insert(output, (t.id, col.clone()));
                inputs.insert((t.id, col.clone()), input);
                outputs.insert((t.id, col), output);
            }
        }
        for j in &q.joins {
            for (i, (l, r)) in j.on.iter().enumerate() {
                if let (Some(o), Some(inp)) = (outputs.get(&(j.left, l.clone())), inputs.get(&(j.right, r.clone()))) {
                    let link = unsafe { Rnode_graph_connect(g, *o, *inp) };
                    if link != 0 {
                        unsafe { Rnode_graph_set_link_shown(g, link) };
                        links.insert(link, (j.id, i));
                    }
                }
            }
        }
        {
            let mut s = self.st.borrow_mut();
            s.nodes = nodes;
            s.pins = pins;
            s.inputs = inputs;
            s.links = links;
        }
        let ticked: Vec<(u32, String)> = q.tables.iter().flat_map(|t| std::iter::once("*".to_string()).chain(t.columns.iter().map(|c| c.name.clone())).map(move |c| (t.id, c))).collect();
        for (tid, col) in ticked {
            self.mark_pin(tid, &col);
        }
        self.st.borrow_mut().building = false;
    }

    /// The dot left of a column: a filled square while it is ticked, with its aggregate / alias beside it.
    fn mark_pin(&self, tid: u32, col: &str) {
        let (pin, out) = {
            let s = self.st.borrow();
            (s.inputs.get(&(tid, col.to_string())).copied(), s.q.outputs.iter().find(|o| o.table == tid && o.column == col).cloned())
        };
        let Some(pin) = pin else { return };
        let g = self.graph;
        let (shape, color) = if out.is_some() { ("Square", kit::role_hex(R_COLOR_ACCENT)) } else { ("Ring", kit::role_hex(R_COLOR_TEXT_DISABLED)) };
        let tag = out
            .map(|o| {
                let alias = self.st.borrow().q.output_alias(&o);
                match (o.agg, alias.is_empty()) {
                    (Agg::None, true) => String::new(),
                    (Agg::None, false) => format!("AS {alias}"),
                    (a, _) => a.label().to_string(),
                }
            })
            .unwrap_or_default();
        unsafe {
            Rnode_graph_set_pin_style(g, pin, cstr("Shape").as_ptr(), cstr(shape).as_ptr());
            Rnode_graph_set_pin_style(g, pin, cstr("Color").as_ptr(), cstr(&color).as_ptr());
            Rnode_graph_set_pin_tag(g, pin, cstr(&tag).as_ptr());
        }
    }

    // ----- after a change -----

    /// Re-reads the forms, draws the canvas again (redraw) and the panels, and writes the SQL.
    fn changed(&self, redraw: bool) {
        if redraw {
            self.draw();
        }
        self.render_columns();
        self.render_joins();
        self.render_where();
        self.render_group();
        self.render_order();
        self.refresh_sql();
        self.update_message();
    }

    /// The same after the action that asked for it is over (its widget may be rebuilt).
    fn changed_later(self: &Rc<Self>, redraw: bool) {
        let t = self.clone();
        rt::later(0.0, move || t.changed(redraw));
    }

    /// Text fields into the model (they report when committed; this also catches one still being typed).
    fn read_forms(&self) {
        let root = self.root;
        let limit = kit::text_of(root, "sqlq.limit").trim().to_string();
        let offset = kit::text_of(root, "sqlq.offset").trim().to_string();
        let mut s = self.st.borrow_mut();
        s.q.limit = limit.parse::<usize>().ok();
        s.q.offset = offset.parse::<usize>().unwrap_or(0);
        s.q.distinct = kit::checked(root, "sqlq.distinct");
        for i in 0..s.q.outputs.len() {
            let w = find(root, &format!("sqlq.oa{i}"));
            if w != R_INVALID_ID {
                s.q.outputs[i].alias = ui::input_text(w).trim().to_string();
            }
        }
        for (prefix, having) in [("w", false), ("h", true)] {
            let n = if having { s.q.having.len() } else { s.q.wheres.len() };
            for i in 0..n {
                let v1 = find(root, &format!("sqlq.{prefix}v{i}"));
                let v2 = find(root, &format!("sqlq.{prefix}x{i}"));
                let list = if having { &mut s.q.having } else { &mut s.q.wheres };
                if v1 != R_INVALID_ID {
                    list[i].value = ui::input_text(v1);
                }
                if v2 != R_INVALID_ID {
                    list[i].value2 = ui::input_text(v2);
                }
            }
        }
    }

    fn sql(&self) -> String {
        self.read_forms();
        let k = self.kind();
        self.st.borrow().q.to_sql(k, dialect(k)).sql
    }

    fn refresh_sql(&self) {
        let k = self.kind();
        let built = self.st.borrow().q.to_sql(k, dialect(k));
        unsafe { Rtext_editor_set_text(find(self.root, "sqlq.sql"), cstr(&built.sql).as_ptr()) };
        let warn = find(self.root, "sqlq.warn");
        ui::set_text(warn, &built.warnings.join("\n"));
        ui::visible(warn, !built.warnings.is_empty());
    }

    /// Open in editor / Run.
    fn to_editor(&self, run: bool) {
        if self.st.borrow().q.tables.is_empty() {
            return crate::views::toast("Add a table to the canvas first.");
        }
        let sql = self.sql();
        let tab = menu::open_editor(Some(self.conn.clone()), self.ctx.db.clone(), &sql, None, None);
        if run {
            let id = tab.id();
            rt::later(0.05, move || unsafe { Raction_fire(cstr(&format!("sqle.run:{id}")).as_ptr(), R_INVALID_ID) });
        }
    }

    // ----- panels -----

    /// Every column of the tables on the canvas: (table, column, "alias.column"); having: with "*".
    fn columns_list(&self, star: bool) -> Vec<(u32, String, String)> {
        let s = self.st.borrow();
        let mut out = Vec::new();
        for t in &s.q.tables {
            if star {
                out.push((t.id, "*".to_string(), format!("{}.*", t.alias)));
            }
            for c in &t.columns {
                out.push((t.id, c.name.clone(), format!("{}.{}", t.alias, c.name)));
            }
        }
        out
    }

    /// What ORDER BY can name: the ticked columns with an alias, then every column.
    fn order_list(&self) -> Vec<(u32, String, String)> {
        let mut out: Vec<(u32, String, String)> = Vec::new();
        {
            let s = self.st.borrow();
            for o in &s.q.outputs {
                let a = s.q.output_alias(o);
                if !a.is_empty() && !out.iter().any(|x| x.0 == 0 && x.1 == a) {
                    out.push((0, a.clone(), format!("▸ {a}")));
                }
            }
        }
        out.extend(self.columns_list(false));
        out
    }

    fn render_columns(&self) {
        let host = find(self.root, "sqlq.cols");
        ui::clear(host);
        let s = self.st.borrow();
        if s.q.tables.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No tables on the canvas yet." Wrap="true"/>"#);
            return;
        }
        let id = &self.id;
        let aggs: Vec<&str> = Agg::ALL.iter().map(|a| a.label()).collect();
        if s.q.outputs.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No column ticked: the query returns every column (SELECT *)." Wrap="true"/>"#);
        } else {
            let mut rows = String::new();
            for (i, o) in s.q.outputs.iter().enumerate() {
                let alias = s.q.alias(o.table);
                rows.push_str(&format!(
                    r#"<WrapBox Spacing="4"><Label Text="{}" Width="170" Slot.VAlign="Center"/>{}<TextInput Name="sqlq.oa{i}" Text="{}" Placeholder="alias" Width="120" OnChanged="sqlq.oalias:{id}"/><Button Text="↑" Style="Flat" Tooltip="Move up" OnClicked="sqlq.omove:{id}|{i}|up"/><Button Text="↓" Style="Flat" Tooltip="Move down" OnClicked="sqlq.omove:{id}|{i}|down"/><Button Text="✕" Style="Flat" Tooltip="Untick" OnClicked="sqlq.odel:{id}|{i}"/></WrapBox>"#,
                    esc(&format!("{alias}.{}", o.column)),
                    kit::combo_xml(&format!("sqlq.og{i}"), &aggs, o.agg.index(), &format!(r#"Width="140" Tooltip="Aggregate" OnChanged="sqlq.agg:{id}|{i}""#)),
                    esc(&o.alias),
                ));
            }
            ui::add_xml(host, &format!(r#"<VBox Spacing="4"><Label Class="dim" Text="Ticked columns, in the order of the SELECT"/>{rows}</VBox>"#));
        }
        let sel = s.selected.and_then(|t| s.q.table(t)).or(s.q.tables.first());
        if let Some(t) = sel {
            let mut boxes = String::new();
            for c in std::iter::once("*".to_string()).chain(t.columns.iter().map(|c| c.name.clone())) {
                boxes.push_str(&format!(r#"<Checkbox Text="{}" Checked="{}" OnClicked="sqlq.tick:{id}|{}|{}"/>"#, esc(if c == "*" { "* (all)" } else { &c }), s.q.is_ticked(t.id, &c), t.id, esc(&c)));
            }
            ui::add_xml(
                host,
                &format!(
                    r#"<VBox Spacing="4"><WrapBox Spacing="6"><Label Class="dim" Text="{}" Slot.VAlign="Center"/><Button Text="All" Style="Flat" OnClicked="sqlq.all:{id}|{}|1"/><Button Text="None" Style="Flat" OnClicked="sqlq.all:{id}|{}|0"/></WrapBox><WrapBox Spacing="10">{boxes}</WrapBox><Label Class="muted" Text="Click a table on the canvas to tick its columns here." Wrap="true"/></VBox>"#,
                    esc(&format!("Columns of {} ({})", t.name, t.alias)),
                    t.id,
                    t.id
                ),
            );
        }
    }

    fn render_joins(&self) {
        let host = find(self.root, "sqlq.joins");
        ui::clear(host);
        let s = self.st.borrow();
        let id = &self.id;
        let kinds: Vec<&str> = JoinKind::ALL.iter().map(|k| k.label()).collect();
        if s.q.joins.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No joins. Tables with a foreign key between them join by themselves; to join others, drag from the dot right of a column to a column of the other table." Wrap="true"/>"#);
        }
        for j in &s.q.joins {
            let (la, ra) = (s.q.alias(j.left), s.q.alias(j.right));
            let on = if j.kind == JoinKind::Cross { "every row with every row".to_string() } else { j.on.iter().map(|(l, r)| format!("{la}.{l} = {ra}.{r}")).collect::<Vec<_>>().join(" AND ") };
            ui::add_xml(
                host,
                &format!(
                    r#"<WrapBox Spacing="6"><Label Text="{}" Slot.VAlign="Center"/>{}<Label Text="{}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.VAlign="Center"/><Button Text="Edit…" Style="Flat" OnClicked="sqlq.jedit:{id}|{}"/><Button Text="✕" Style="Flat" Tooltip="Remove this join" OnClicked="sqlq.jdel:{id}|{}"/></WrapBox>"#,
                    esc(&la),
                    kit::combo_xml(&format!("sqlq.jk{}", j.id), &kinds, j.kind.index(), &format!(r#"Width="100" Tooltip="Kind of join" OnChanged="sqlq.jkind:{id}|{}""#, j.id)),
                    esc(&format!("JOIN {ra}")),
                    esc(&format!("ON {on}{}", j.fk.as_ref().map(|f| format!("  (foreign key {f})")).unwrap_or_default())),
                    j.id,
                    j.id
                ),
            );
        }
        if s.q.tables.len() >= 2 {
            ui::add_xml(host, &format!(r#"<WrapBox Spacing="6"><Button Text="+ Join" Tooltip="Join two tables of the canvas" OnClicked="sqlq.jnew:{id}"/><Label Class="muted" Text="INNER: rows found in both · LEFT: every row of the first · RIGHT: every row of the second · FULL: every row of both · CROSS: every pair" Wrap="true" MaxWidth="560"/></WrapBox>"#));
        }
    }

    /// WHERE (having false) or HAVING rows.
    fn cond_rows(&self, having: bool) -> String {
        let cols = self.columns_list(having);
        let s = self.st.borrow();
        let id = &self.id;
        let p = if having { "h" } else { "w" };
        let labels: Vec<&str> = cols.iter().map(|c| c.2.as_str()).collect();
        let ops: Vec<&str> = Op::ALL.iter().map(|o| o.label()).collect();
        let aggs: Vec<&str> = Agg::ALL.iter().map(|a| a.label()).collect();
        let list = if having { &s.q.having } else { &s.q.wheres };
        let mut out = String::new();
        for (i, c) in list.iter().enumerate() {
            let conj = if i == 0 { format!(r#"<Label Class="dim" Text="{}" Width="64" Slot.VAlign="Center"/>"#, if having { "HAVING" } else { "WHERE" }) } else { kit::combo_xml(&format!("sqlq.{p}c{i}"), &["AND", "OR"], c.or as usize, &format!(r#"Width="64" OnChanged="sqlq.cset:{id}|{p}|{i}|conj""#)) };
            let at = cols.iter().position(|x| x.0 == c.table && x.1 == c.column).unwrap_or(0);
            let agg = if having { kit::combo_xml(&format!("sqlq.{p}g{i}"), &aggs, c.agg.index(), &format!(r#"Width="130" OnChanged="sqlq.cset:{id}|{p}|{i}|agg""#)) } else { String::new() };
            let values = match c.op.values() {
                0 => String::new(),
                1 => format!(r#"<TextInput Name="sqlq.{p}v{i}" Text="{}" Placeholder="{}" Width="150" OnChanged="sqlq.cval:{id}"/>"#, esc(&c.value), if matches!(c.op, Op::In | Op::NotIn) { "1, 2, 3" } else { "value (=expr for SQL)" }),
                _ => format!(r#"<TextInput Name="sqlq.{p}v{i}" Text="{}" Placeholder="from" Width="100" OnChanged="sqlq.cval:{id}"/><Label Class="dim" Text="and" Slot.VAlign="Center"/><TextInput Name="sqlq.{p}x{i}" Text="{}" Placeholder="to" Width="100" OnChanged="sqlq.cval:{id}"/>"#, esc(&c.value), esc(&c.value2)),
            };
            out.push_str(&format!(
                r#"<WrapBox Spacing="4">{conj}{agg}{}{}{values}<Button Text="✕" Style="Flat" Tooltip="Remove" OnClicked="sqlq.cdel:{id}|{p}|{i}"/></WrapBox>"#,
                kit::combo_xml(&format!("sqlq.{p}o{i}"), &labels, at, &format!(r#"Width="170" OnChanged="sqlq.cset:{id}|{p}|{i}|col""#)),
                kit::combo_xml(&format!("sqlq.{p}p{i}"), &ops, c.op.index(), &format!(r#"Width="110" OnChanged="sqlq.cset:{id}|{p}|{i}|op""#)),
            ));
        }
        out
    }

    fn render_where(&self) {
        let host = find(self.root, "sqlq.where");
        ui::clear(host);
        if self.st.borrow().q.tables.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No tables on the canvas yet." Wrap="true"/>"#);
            return;
        }
        let rows = self.cond_rows(false);
        ui::add_xml(host, &format!(r#"<VBox Spacing="4">{rows}<WrapBox Spacing="6"><Button Text="+ Condition" OnClicked="sqlq.cadd:{}|w"/><Label Class="muted" Text="Text values are quoted; numbers, NULL, TRUE and FALSE are not; =expr is written as SQL (=CURRENT_DATE)." Wrap="true" MaxWidth="560"/></WrapBox></VBox>"#, self.id));
    }

    fn render_group(&self) {
        let host = find(self.root, "sqlq.group");
        ui::clear(host);
        let id = self.id.clone();
        let (auto, aggs, suggested, group) = {
            let s = self.st.borrow();
            (s.q.group_auto, s.q.has_aggregates(), s.q.suggested_group(), s.q.group.clone())
        };
        let alias_of = |t: u32| self.st.borrow().q.alias(t);
        let mut body = format!(r#"<Checkbox Text="Group by the ticked columns that are not aggregated" Checked="{auto}" OnClicked="sqlq.gauto:{id}"/>"#);
        if auto {
            let text = if !aggs {
                "Nothing is aggregated: no GROUP BY. Choose COUNT, SUM, AVG... for a ticked column (Columns) to group.".to_string()
            } else if suggested.is_empty() {
                "Everything ticked is aggregated: one row for the whole table.".to_string()
            } else {
                format!("GROUP BY {}", suggested.iter().map(|(t, c)| format!("{}.{c}", alias_of(*t))).collect::<Vec<_>>().join(", "))
            };
            body.push_str(&format!(r#"<Label Class="dim" Text="{}" Wrap="true"/>"#, esc(&text)));
        } else {
            let mut boxes = String::new();
            for (t, c, label) in self.columns_list(false) {
                boxes.push_str(&format!(r#"<Checkbox Text="{}" Checked="{}" OnClicked="sqlq.gtick:{id}|{t}|{}"/>"#, esc(&label), group.contains(&(t, c.clone())), esc(&c)));
            }
            body.push_str(&format!(r#"<WrapBox Spacing="10">{boxes}</WrapBox>"#));
        }
        let rows = self.cond_rows(true);
        body.push_str(&format!(r#"<Label Class="dim" Text="HAVING (conditions on the groups)"/>{rows}<WrapBox Spacing="6"><Button Text="+ Having" OnClicked="sqlq.cadd:{id}|h"/></WrapBox>"#));
        ui::add_xml(host, &format!(r#"<VBox Spacing="6">{body}</VBox>"#));
    }

    fn render_order(&self) {
        let host = find(self.root, "sqlq.order");
        ui::clear(host);
        let id = self.id.clone();
        let list = self.order_list();
        let labels: Vec<&str> = list.iter().map(|x| x.2.as_str()).collect();
        let order = self.st.borrow().q.order.clone();
        let mut rows = String::new();
        for (i, o) in order.iter().enumerate() {
            let at = list.iter().position(|x| x.0 == o.table && x.1 == o.column).unwrap_or(0);
            rows.push_str(&format!(
                r#"<WrapBox Spacing="4">{}{}<Button Text="↑" Style="Flat" Tooltip="Sort by this first" OnClicked="sqlq.rmove:{id}|{i}"/><Button Text="✕" Style="Flat" Tooltip="Remove" OnClicked="sqlq.rdel:{id}|{i}"/></WrapBox>"#,
                kit::combo_xml(&format!("sqlq.ro{i}"), &labels, at, &format!(r#"Width="190" OnChanged="sqlq.rset:{id}|{i}|col""#)),
                kit::combo_xml(&format!("sqlq.rd{i}"), &["ASC", "DESC"], o.desc as usize, &format!(r#"Width="80" OnChanged="sqlq.rset:{id}|{i}|dir""#)),
            ));
        }
        if list.is_empty() {
            ui::add_xml(host, r#"<Label Class="muted" Text="No tables on the canvas yet." Wrap="true"/>"#);
        } else {
            ui::add_xml(host, &format!(r#"<VBox Spacing="4">{rows}<WrapBox Spacing="6"><Button Text="+ Sort" OnClicked="sqlq.radd:{id}"/><Label Class="muted" Text="▸ names a ticked column by its alias (aggregates)." Wrap="true"/></WrapBox></VBox>"#));
        }
    }

    // ----- dialogs and menus -----

    /// The kind and the columns of a join.
    fn edit_join(self: &Rc<Self>, jid: u32) {
        let Some(j) = self.st.borrow().q.joins.iter().find(|j| j.id == jid).cloned() else { return };
        let (lt, rt_) = {
            let s = self.st.borrow();
            (s.q.table(j.left).cloned(), s.q.table(j.right).cloned())
        };
        let (Some(lt), Some(rtb)) = (lt, rt_) else { return };
        let lcols: Vec<String> = lt.columns.iter().map(|c| c.name.clone()).collect();
        let rcols: Vec<String> = rtb.columns.iter().map(|c| c.name.clone()).collect();
        let kinds: Vec<&str> = JoinKind::ALL.iter().map(|k| k.label()).collect();
        let pair_row = {
            let (lc, rc) = (lcols.clone(), rcols.clone());
            move |i: usize, l: &str, r: &str| -> String {
                let lr: Vec<&str> = lc.iter().map(|s| s.as_str()).collect();
                let rr: Vec<&str> = rc.iter().map(|s| s.as_str()).collect();
                format!(
                    r#"<WrapBox Spacing="4">{}<Label Text="=" Slot.VAlign="Center"/>{}<Checkbox Name="sqlqd.x{i}" Text="remove" Slot.VAlign="Center"/></WrapBox>"#,
                    kit::combo_xml(&format!("sqlqd.l{i}"), &lr, lc.iter().position(|c| c == l).unwrap_or(0), r#"Width="170""#),
                    kit::combo_xml(&format!("sqlqd.r{i}"), &rr, rc.iter().position(|c| c == r).unwrap_or(0), r#"Width="170""#),
                )
            }
        };
        let mut pairs = String::new();
        for (i, (l, r)) in j.on.iter().enumerate() {
            pairs.push_str(&pair_row(i, l, r));
        }
        let rows = Rc::new(Cell::new(j.on.len()));
        let body = format!(
            r#"{}<Label Class="dim" Text="{}" Wrap="true"/><VBox Name="sqlqd.pairs" Spacing="4">{pairs}</VBox>"#,
            kit::field("Kind of join", &kit::combo_xml("sqlqd.kind", &kinds, j.kind.index(), r#"Width="140""#)),
            esc(&format!("Columns of {} ({}) = columns of {} ({})", lt.name, lt.alias, rtb.name, rtb.alias)),
        );
        let t = self.clone();
        let rows2 = rows.clone();
        let first = (lcols.first().cloned().unwrap_or_default(), rcols.first().cloned().unwrap_or_default());
        let add_row = move |content: Rid| {
            let i = rows2.get();
            rows2.set(i + 1);
            ui::add_xml(find(content, "sqlqd.pairs"), &pair_row(i, &first.0, &first.1));
        };
        let r = kit::dialog(
            &format!("Join {} and {}", lt.alias, rtb.alias),
            560,
            &body,
            &[("add", "+ Column pair", ""), ("ok", "Save", "primary")],
            "Cancel",
            |_| {},
            move |v, content| {
                if v == "add" {
                    add_row(content);
                    return Step::Stay(None);
                }
                let kind = JoinKind::from_index(kit::combo(content, "sqlqd.kind"));
                let mut on = Vec::new();
                for i in 0..rows.get() {
                    if kit::checked(content, &format!("sqlqd.x{i}")) {
                        continue;
                    }
                    let (l, r) = (kit::combo(content, &format!("sqlqd.l{i}")), kit::combo(content, &format!("sqlqd.r{i}")));
                    if let (Some(l), Some(r)) = (lcols.get(l.max(0) as usize), rcols.get(r.max(0) as usize)) {
                        let p = (l.clone(), r.clone());
                        if !on.contains(&p) {
                            on.push(p);
                        }
                    }
                }
                if on.is_empty() && kind != JoinKind::Cross {
                    return Step::Stay(Some("A join needs a pair of columns (or the kind CROSS).".into()));
                }
                if let Some(j) = t.st.borrow_mut().q.join_mut(jid) {
                    j.kind = kind;
                    j.on = on;
                }
                Step::Close(1)
            },
        );
        if r == 1 {
            self.changed(true);
        }
    }

    /// A join picked from two lists (when dragging is not handy).
    fn new_join(self: &Rc<Self>) {
        let cols = self.columns_list(false);
        if cols.is_empty() {
            return;
        }
        let labels: Vec<&str> = cols.iter().map(|c| c.2.as_str()).collect();
        let body = format!(
            r#"<Label Text="Join a column of one table to a column of another." Wrap="true"/><WrapBox Spacing="6">{}<Label Text="=" Slot.VAlign="Center"/>{}</WrapBox>"#,
            kit::combo_xml("sqlqd.a", &labels, 0, r#"Width="200""#),
            kit::combo_xml("sqlqd.b", &labels, cols.iter().position(|c| c.0 != cols[0].0).unwrap_or(0), r#"Width="200""#),
        );
        let t = self.clone();
        let r = kit::dialog("New join", 520, &body, &[("ok", "Join", "primary")], "Cancel", |_| {}, move |_, content| {
            let (a, b) = (kit::combo(content, "sqlqd.a").max(0) as usize, kit::combo(content, "sqlqd.b").max(0) as usize);
            let (Some(a), Some(b)) = (cols.get(a), cols.get(b)) else { return Step::Stay(None) };
            if a.0 == b.0 {
                return Step::Stay(Some("Pick columns of two different tables.".into()));
            }
            t.st.borrow_mut().q.link(a.0, &a.1, b.0, &b.1);
            Step::Close(1)
        });
        if r == 1 {
            self.changed(true);
        }
    }

    fn edit_alias(self: &Rc<Self>, tid: u32) {
        let Some(t) = self.st.borrow().q.table(tid).cloned() else { return };
        let body = kit::field("Alias (the short name the query uses for this table)", &format!(r#"<TextInput Name="sqlqd.alias" Text="{}"/>"#, esc(&t.alias)));
        let me = self.clone();
        let r = kit::dialog(&format!("Alias of {}", t.name), 420, &body, &[("ok", "Save", "primary")], "Cancel", |_| {}, move |_, content| {
            let a = kit::text_of(content, "sqlqd.alias");
            match me.st.borrow_mut().q.set_alias(tid, &a) {
                Ok(()) => Step::Close(1),
                Err(e) => Step::Stay(Some(e)),
            }
        });
        if r == 1 {
            self.changed(true);
        }
    }

    fn context(self: &Rc<Self>, table: Option<u32>, join: Option<u32>) {
        let mut items = Vec::new();
        if let Some(tid) = table {
            let t = self.clone();
            items.push(kit::item("Tick every column", move || {
                let cols: Vec<String> = t.st.borrow().q.table(tid).map(|x| x.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
                for c in cols {
                    if !t.st.borrow().q.is_ticked(tid, &c) {
                        t.st.borrow_mut().q.toggle(tid, &c);
                    }
                }
                t.changed(true);
            }));
            let t = self.clone();
            items.push(kit::item("Untick every column", move || {
                t.st.borrow_mut().q.outputs.retain(|o| o.table != tid);
                t.changed(true);
            }));
            let t = self.clone();
            items.push(kit::item("Alias…", move || t.edit_alias(tid)));
            let t = self.clone();
            items.push(kit::item("Add this table again (self join)", move || {
                let name = t.st.borrow().q.table(tid).map(|x| x.name.clone());
                if let Some(n) = name {
                    t.add_table(&n, None);
                }
            }));
            items.push(kit::sep());
            let t = self.clone();
            items.push(kit::item("Remove from the canvas", move || {
                {
                    let mut s = t.st.borrow_mut();
                    s.q.remove_table(tid);
                    s.pos.remove(&tid);
                }
                t.changed(true);
            }));
        } else if let Some(jid) = join {
            for k in JoinKind::ALL {
                let t = self.clone();
                items.push(kit::item(&format!("{} JOIN", k.label()), move || {
                    if let Some(j) = t.st.borrow_mut().q.join_mut(jid) {
                        j.kind = k;
                    }
                    t.changed(false);
                }));
            }
            items.push(kit::sep());
            let t = self.clone();
            items.push(kit::item("Edit the join…", move || t.edit_join(jid)));
            let t = self.clone();
            items.push(kit::item("Remove the join", move || {
                t.st.borrow_mut().q.unjoin(jid);
                t.changed(true);
            }));
        } else {
            let t = self.clone();
            items.push(kit::item("Show everything", move || unsafe { Rnode_graph_frame_all(t.graph) }));
            if self.st.borrow().q.tables.len() >= 2 {
                let t = self.clone();
                items.push(kit::item("New join…", move || t.new_join()));
            }
        }
        let (x, y) = kit::mouse();
        kit::menu_at(x, y, items);
    }
}

impl Tab for QbTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "qbuilder"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        let place = self.ctx.schema.clone().or(self.ctx.db.clone()).or_else(|| menu::conn(&self.conn).map(|c| c.name)).unwrap_or_default();
        format!("Query {place}").trim().to_string()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        let (loaded, loading) = {
            let s = self.st.borrow();
            (s.loaded, s.loading)
        };
        if !loaded && !loading {
            self.load_objects();
        }
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if menu::is_connected(&self.conn) && !self.st.borrow().loaded {
            self.load_objects();
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (sqlui::selftest): the builder on the throwaway SQLite database with customers and orders
/// on the canvas (joined through their foreign key), a ticked aggregate, a condition, a sort and the dialogs.
pub fn selftest(conn: &str) {
    let t = QbTab::new(conn, &Ctx::default());
    menu::add_tab(t.clone(), true);
    t.load_objects();
    for name in ["customers", "orders"] {
        let (c, x) = (conn.to_string(), t.ctx.named(name));
        match kit::wait(move || manager::table(&c, &x)) {
            Ok(info) => t.put_table(name, info, None),
            Err(e) => return println!("sql selftest qbuilder: FAILED {}", e.message),
        }
    }
    let (c, o) = {
        let s = t.st.borrow();
        (s.q.tables[0].id, s.q.tables[1].id)
    };
    {
        let mut s = t.st.borrow_mut();
        s.q.toggle(c, "name");
        s.q.toggle(o, "total");
        s.q.outputs[1].agg = Agg::Sum;
        s.q.wheres.push(Cond { table: o, column: "total".into(), op: Op::Gt, value: "10".into(), ..Default::default() });
        s.q.having.push(Cond { table: o, column: "*".into(), agg: Agg::Count, op: Op::Ge, value: "1".into(), ..Default::default() });
        s.q.order.push(OrderItem { table: 0, column: "sum_total".into(), agg: Agg::None, desc: true });
        s.q.limit = Some(10);
    }
    t.changed(true);
    let jid = t.st.borrow().q.joins.first().map(|j| j.id);
    if let Some(j) = jid {
        t.edit_join(j);
    }
    t.edit_alias(c);
    t.new_join();
    let sql = t.st.borrow().q.to_sql(Kind::Sqlite, dialect(Kind::Sqlite)).sql;
    let ran = {
        let (c2, s2) = (conn.to_string(), sql.clone());
        kit::wait(move || manager::temp(&c2, None).and_then(|cl| {
            let r = cl.exec(&s2, &[]);
            cl.close();
            r
        }))
    };
    println!("sql selftest qbuilder: {} joins, {} -> {}", t.st.borrow().q.joins.len(), kit::one_line(&sql, 200), match ran {
        Ok(r) => format!("{} rows", r.rows.len()),
        Err(e) => format!("FAILED {}", e.message),
    });
}
