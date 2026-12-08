//! The SQL editor tab (legacy/public/js/sql-editor.js): the editor on top, results below. A tab has its own
//! database connection, so its transaction (manual commit) and its running statement belong to it alone.
#[path = "ai.rs"]
mod ai;
#[path = "complete.rs"]
mod complete;

use super::grid::rowops::{self, RunReq};
use super::grid::{Editable, Grid, Hooks};
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::client::ResultSet;
use crate::views::sql::sqlcore::manager::{self, EditInfo, ExecError, ExecLine, ExecReq};
use crate::views::sql::sqlcore::autocomplete::Schema;
use crate::views::sql::sqlcore::split::{self, classify, Piece};
use crate::views::sql::sqlcore::{records, Change, Ctx, Kind, Plan, SqlError, TableInfo};
use raven::*;
use serde_json::{json, Value as J};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CString};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const LIMITS: [usize; 6] = [100, 200, 500, 1000, 5000, 20000];
const MAX_RESULT_TABS: usize = 20;
/// The statement timeouts offered, in seconds (0: none); "Custom…" comes after them.
const TIMEOUTS: [u64; 5] = [0, 10, 30, 60, 300];

enum Result_ {
    Grid { set: ResultSet, statement: Piece, cursor: Option<String>, ms: u64, edit: Option<EditInfo> },
    Plan(Plan),
}

struct Res_ {
    label: String,
    r: Result_,
    /// kept when the next statements run
    pinned: bool,
    /// the run it came from (St::run_seq)
    run: u64,
}

#[derive(Clone)]
struct LogLine {
    ok: bool,
    notice: bool,
    summary: bool,
    text: String,
    detail: Option<String>,
    at: Option<String>,
    ms: Option<u64>,
    sql: String,
}

#[derive(Default)]
struct St {
    conn: Option<String>,
    db: Option<String>,
    script: Option<String>,
    title: String,
    auto: bool,
    limit: usize,
    saved: String,
    running: bool,
    /// the button that started the run (it spins until the run ends)
    run_button: Option<&'static str>,
    busy: Option<crate::views::motion::Busy>,
    tx: bool,
    ever_ran: bool,
    results: Vec<Res_>,
    /// None: the Output tab
    active: Option<usize>,
    shown: Option<usize>,
    log: Vec<LogLine>,
    visible: bool,
    filling: bool,
    // ----- autocomplete (complete.rs) -----
    /// (connection|database|infos_gen, the tables and columns)
    schema: Option<(String, Rc<Schema>)>,
    /// types, keys and foreign keys of the tables used so far ("schema.table" in lower case)
    infos: HashMap<String, TableInfo>,
    loading: HashSet<String>,
    infos_gen: u64,
    /// the tooltip text handed to the editor (valid until the next hover)
    hover: CString,
    // ----- session -----
    /// statements run since the transaction began
    tx_count: usize,
    /// seconds a statement may run (0: no limit)
    timeout: u64,
    run_seq: u64,
    running_sql: Vec<String>,
    /// lines the Output tab starts with on the next run (the SQL after its parameters were filled in)
    preface: Vec<LogLine>,
    fetch_stop: Arc<AtomicBool>,
    // ----- the AI box (ai.rs) -----
    ai_shown: bool,
    ai_running: bool,
    ai_stop: Arc<AtomicBool>,
    ai_agent: Option<String>,
    ai_agents: Vec<String>,
    /// the SQL of the last "Optimize" answer
    ai_sql: Option<String>,
    /// what the AI box says
    ai_note: String,
}

pub struct EditorTab {
    id: String,
    root: Rid,
    editor: Rid,
    grid: Rc<Grid>,
    st: RefCell<St>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<EditorTab>>> = RefCell::new(HashMap::new());
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn tab(id: &str) -> Option<Rc<EditorTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<EditorTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        });
    };
    bind("sqle.run", |t| {
        t.st.borrow_mut().run_button = Some("sqle.run");
        t.run(false)
    });
    bind("sqle.script", |t| {
        t.st.borrow_mut().run_button = Some("sqle.script");
        t.run(true)
    });
    bind("sqle.explain", |t| {
        let shift = unsafe { Rwindow_get_modifiers(kit::win()) } & R_MOD_SHIFT as u32 != 0;
        t.explain(shift)
    });
    bind("sqle.cancel", |t| t.cancel());
    bind("sqle.commit", |t| {
        t.end_tx(true);
    });
    bind("sqle.rollback", |t| {
        t.end_tx(false);
    });
    bind("sqle.save", |t| t.save());
    bind("sqle.more", |t| t.fetch_more(false));
    bind("sqle.all", |t| t.fetch_more(true));
    bind("sqle.read", |t| t.set_mode(false));
    bind("sqle.edit", |t| t.set_mode(true));
    bind("sqle.add", |t| t.grid.add_row(false));
    bind("sqle.dup", |t| t.grid.add_row(true));
    bind("sqle.del", |t| t.grid.delete_selected());
    bind("sqle.discard", |t| t.grid.discard());
    bind("sqle.preview", |t| t.preview_edits());
    bind("sqle.apply", |t| t.save_edits());
    bind("sqle.export", |t| t.export());
    bind("sqle.savequery", |t| {
        let sql = t.selection_or_text();
        super::saved::save_query(t.conn(), &sql);
    });
    bind("sqle.toend", |t| {
        t.st.borrow_mut().run_button = Some("sqle.toend");
        t.run_to_end()
    });
    let bind_res = |name: &str, f: fn(&Rc<EditorTab>, usize)| {
        rt::on_arg(name, move |arg, _| {
            let Some((id, i)) = arg.split_once('|') else { return };
            if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
                f(&t, i);
            }
        });
    };
    bind_res("sqle.rpin", |t, i| t.pin_result(i));
    bind_res("sqle.rclose", |t, i| t.close_result(i));
    ai::init_actions();
    bind("sqle.chart", |t| super::chart::open(&t.st.borrow().title.clone(), t.grid.columns(), t.grid.shown_rows()));
    bind("sqle.vplan", |t| {
        let shift = unsafe { Rwindow_get_modifiers(kit::win()) } & R_MOD_SHIFT as u32 != 0;
        t.visual_plan(shift)
    });
    rt::on_arg("sqle.rt", |arg, _| {
        let Some((id, which)) = arg.split_once('|') else { return };
        if let Some(t) = tab(id) {
            t.st.borrow_mut().active = which.parse().ok();
            t.render_results();
        }
    });
}

impl EditorTab {
    pub fn new(conn: Option<String>, db: Option<String>, text: &str, title: Option<String>, script: Option<String>) -> Rc<EditorTab> {
        let id = format!("sql-{}", records::uuid());
        let title = title.or_else(|| script.clone()).unwrap_or_else(|| {
            COUNT.with(|c| {
                c.set(c.get() + 1);
                format!("Script {}", c.get())
            })
        });
        Self::build(id, conn, db, text, title, script, true, 200, 0)
    }

    /// An editor tab as it was saved (`state()`).
    pub fn restore(s: &J) -> Rc<EditorTab> {
        let title = s["title"].as_str().unwrap_or("Script").to_string();
        if let Some(n) = title.strip_prefix("Script ").and_then(|n| n.parse::<usize>().ok()) {
            COUNT.with(|c| c.set(c.get().max(n)));
        }
        let opt = |k: &str| s[k].as_str().filter(|v| !v.is_empty()).map(String::from);
        Self::build(opt("id").unwrap_or_else(|| format!("sql-{}", records::uuid())), opt("connId"), opt("db"), s["text"].as_str().unwrap_or(""), title, opt("script"), s["auto"].as_bool().unwrap_or(true), s["limit"].as_u64().unwrap_or(200) as usize, s["timeout"].as_u64().unwrap_or(0).min(86_400))
    }

    #[allow(clippy::too_many_arguments)]
    fn build(id: String, conn: Option<String>, db: Option<String>, text: &str, title: String, script: Option<String>, auto: bool, limit: usize, timeout: u64) -> Rc<EditorTab> {
        init_actions();
        let limits: Vec<String> = LIMITS.iter().map(|l| l.to_string()).collect();
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="6" Slot.Padding="8,6">
    <Label Name="sqle.dot" Text="●" Slot.VAlign="Center"/>
    <ComboBox Name="sqle.conn" Width="200" Tooltip="Connection"/>
    <ComboBox Name="sqle.db" Width="160" Tooltip="Database"/>
    <Button Name="sqle.run" Text="▶ Run" Style="Primary" Tooltip="Run the statement at the cursor, or the selected text (Ctrl+Enter)" OnClicked="sqle.run:{id}"/>
    <Button Name="sqle.script" Text="▶▶ Script" Tooltip="Run the whole script, statement by statement (Alt+X)" OnClicked="sqle.script:{id}"/>
    <Button Name="sqle.toend" Text="▶ To end" Tooltip="Run from the statement at the cursor to the end of the script (Alt+Shift+X)" OnClicked="sqle.toend:{id}"/>
    <Button Name="sqle.explain" Text="Explain" Tooltip="Show the plan of the statement at the cursor (Ctrl+Shift+E). Shift+click: run it and measure (ANALYZE)" OnClicked="sqle.explain:{id}"/>
    <Button Name="sqle.vplan" Text="Plan" Tooltip="Show the plan of the statement at the cursor as a diagram (Shift+click: run it and measure)" OnClicked="sqle.vplan:{id}"/>
    <Button Name="sqle.cancel" Text="■ Cancel" Class="danger" Visibility="Collapsed" OnClicked="sqle.cancel:{id}"/>
    <Checkbox Name="sqle.auto" Text="Auto-commit" Tooltip="Off: statements run in a transaction until you commit or roll back" Slot.VAlign="Center"/>
    <Button Name="sqle.commit" Text="Commit" Visibility="Collapsed" OnClicked="sqle.commit:{id}"/>
    <Button Name="sqle.rollback" Text="Rollback" Visibility="Collapsed" OnClicked="sqle.rollback:{id}"/>
    <Border Name="sqle.txbadge" Class="chip chip-turn" Padding="8,2" Visibility="Collapsed" Tooltip="Statements ran in a transaction that is not committed yet: Commit or Rollback ends it" Slot.VAlign="Center"><Label Name="sqle.txtext" Text="Transaction open"/></Border>
    <Label Class="dim" Text="Rows" Slot.VAlign="Center"/>
    {}
    <Label Class="dim" Text="Timeout" Slot.VAlign="Center"/>
    <ComboBox Name="sqle.timeout" Width="110" Tooltip="Cancel a statement that runs longer than this"/>
    <Label Name="sqle.status" Text="" Slot.VAlign="Center"/>
    <Button Name="sqle.save" Text="Save as…" Tooltip="Save as a script (Ctrl+S)" OnClicked="sqle.save:{id}"/>
    <Button Text="Save query…" Tooltip="Keep the selection or the whole text as a saved query (Saved tab); {{{{name}}}} in it is asked before each run" OnClicked="sqle.savequery:{id}"/>
    <Button Name="sqle.aitoggle" Text="✦ AI" Tooltip="Write SQL from plain words, explain or optimize a query with an installed agent CLI" OnClicked="sqle.aitoggle:{id}"/>
  </WrapBox>
  {}
  <Splitter Orientation="Vertical" MinPaneSize="60" Slot.Fill="1">
    <TextEditor Name="sqle.editor" Language="SQL" LineNumbers="true" TabSize="2" TabSpaces="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Fill="0.5"/>
    <VBox Spacing="4" Slot.Fill="0.5">
      <WrapBox Name="sqle.rtabs" Spacing="2" Slot.Padding="6,2"/>
      <VBox Name="sqle.outbox" Spacing="0" Slot.Fill="1">
        <ScrollBox Slot.Fill="1"><VBox Name="sqle.output" Spacing="6" Slot.Padding="10"/></ScrollBox>
      </VBox>
      <VBox Name="sqle.gridbox" Spacing="4" Slot.Fill="1" Visibility="Collapsed">
        <Label Name="sqle.note" Class="muted" Text="" Wrap="true" Visibility="Collapsed" Slot.Padding="8,0"/>
        <VBox Name="sqle.pickbar" Slot.Padding="8,0" Visibility="Collapsed"/>
        <Custom Name="sqle.grid" Clip="true" Slot.Fill="1"/>
        <WrapBox Name="sqle.foot" Spacing="4" Slot.Padding="6,2,6,6">
          <Label Name="sqle.info" Class="muted" Text="" Slot.VAlign="Center"/>
          <Button Name="sqle.more" Text="Fetch more" Tooltip="Fetch the next rows" OnClicked="sqle.more:{id}"/>
          <Button Name="sqle.all" Text="All" Tooltip="Fetch every remaining row" OnClicked="sqle.all:{id}"/>
          <HBox Name="sqle.mode" Spacing="0"><Button Name="sqle.read" Text="Read only" Tooltip="Look without changing anything (double-click shows a value)" OnClicked="sqle.read:{id}"/><Button Name="sqle.edit" Text="Edit" Tooltip="Edit cells in place, add and delete rows" OnClicked="sqle.edit:{id}"/></HBox>
          <HBox Name="sqle.editbar" Spacing="4">
            <Button Text="+ Row" Tooltip="Add a row" OnClicked="sqle.add:{id}"/>
            <Button Text="Duplicate" Tooltip="Add a copy of the selected row" OnClicked="sqle.dup:{id}"/>
            <Button Text="Delete" Class="danger" Tooltip="Delete the selected rows (Ctrl+Del)" OnClicked="sqle.del:{id}"/>
            <Button Name="sqle.preview" Text="SQL" Tooltip="Show the statements Save will run" OnClicked="sqle.preview:{id}"/>
            <Button Name="sqle.apply" Text="Save" Style="Primary" OnClicked="sqle.apply:{id}"/>
            <Button Name="sqle.discard" Text="Cancel" OnClicked="sqle.discard:{id}"/>
          </HBox>
          <HBox Name="sqle.pickbtn"/>
          <TextInput Name="sqle.filter" Placeholder="Filter these rows" Width="180"/>
          <Button Text="Chart" Tooltip="Draw a chart of these rows" OnClicked="sqle.chart:{id}"/>
          <Button Text="Export" OnClicked="sqle.export:{id}"/>
        </WrapBox>
      </VBox>
    </VBox>
  </Splitter>
</VBox>"#,
            kit::combo_xml("sqle.limit", &limits.iter().map(|s| s.as_str()).collect::<Vec<_>>(), LIMITS.iter().position(|l| *l == limit).unwrap_or(1), r#"Width="90""#),
            ai::xml(&id)
        );
        let root = widget_from_xml(&xml);
        let editor = find(root, "sqle.editor");
        let tid = id.clone();
        let tid2 = id.clone();
        let tid3 = id.clone();
        let (tid4, tid5, tid6, tid7) = (id.clone(), id.clone(), id.clone(), id.clone());
        let hooks = Hooks {
            on_changes: Some(Box::new(move || {
                if let Some(t) = tab(&tid) {
                    t.render_foot();
                }
            })),
            on_select: Some(Box::new(move || {
                if let Some(t) = tab(&tid2) {
                    t.render_info();
                }
            })),
            on_save: Some(Box::new(move || {
                if let Some(t) = tab(&tid3) {
                    t.save_edits();
                }
            })),
            on_generate: Some(Box::new(move |what, cols, rows| {
                let Some(t) = tab(&tid4) else { return };
                let Some(conn) = t.conn() else { return };
                // the result's table and key when it can be edited in place, else no key (rows_sql warns)
                let edit = t.current().and_then(|c| c.3);
                let ctx = edit.as_ref().map(|e| Ctx { db: e.db.clone(), schema: e.schema.clone(), name: Some(e.name.clone()), ..Default::default() });
                let key = edit.map(|e| e.key).filter(|k| !k.is_empty());
                super::gensql::rows_sql(&conn, ctx, cols, rows, key, what);
            })),
            on_export: Some(Box::new(move |cols, rows| {
                let Some(t) = tab(&tid5) else { return };
                let title = t.st.borrow().title.clone();
                super::tools::export_rows_dialog(t.conn().as_deref(), None, cols, rows, &title);
            })),
            // the row form's Save, the Select mode's Delete and Duplicate: on the result's table, then the query again
            on_run: Some(Box::new(move |req: &RunReq| {
                let Some(t) = tab(&tid6) else { return false };
                let (Some(conn), Some((ctx, changes))) = (t.conn(), t.real_changes(req.changes.clone())) else {
                    crate::views::toast_error("The rows of this result cannot be changed.");
                    return false;
                };
                let tid = tid6.clone();
                rowops::run_changes(&conn, &ctx, &RunReq { what: req.what, changes, note: req.note.clone() }, move || {
                    let Some(t) = tab(&tid) else { return };
                    t.grid.discard();
                    if let Some((_, _, _, _, statement)) = t.current() {
                        t.st.borrow_mut().preface.clear();
                        t.execute(vec![statement], false);
                    }
                })
            })),
            source: Some(Box::new(move || {
                let Some(t) = tab(&tid7) else { return (None, None) };
                let edit = t.current().and_then(|c| c.3);
                let db = t.st.borrow().db.clone();
                (t.conn(), edit.map(|e| Ctx { db: e.db.clone().or(db), schema: e.schema.clone(), name: Some(e.name.clone()), ..Default::default() }))
            })),
            ..Default::default()
        };
        let grid = Grid::new(find(root, "sqle.grid"), hooks);
        rowops::attach(&grid, find(root, "sqle.pickbtn"), find(root, "sqle.pickbar"));
        let t = Rc::new(EditorTab {
            id: id.clone(),
            root,
            editor,
            grid,
            st: RefCell::new(St { conn, db, saved: if script.is_some() { text.to_string() } else { String::new() }, script, title, auto, limit: if LIMITS.contains(&limit) { limit } else { 200 }, timeout, ..Default::default() }),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
        kit::set_checked(root, "sqle.auto", auto);
        let tid = id.clone();
        ui::on_editor_changed(editor, move || {
            if let Some(t) = tab(&tid) {
                unsafe { Rtext_editor_clear_markers(t.editor) };
                t.render_bar();
                menu::tab_changed();
            }
        });
        let tid = id.clone();
        ui::on_check(find(root, "sqle.auto"), move |on| {
            if let Some(t) = tab(&tid) {
                t.set_auto(on);
            }
        });
        let tid = id.clone();
        kit::on_combo(find(root, "sqle.limit"), move |i| {
            if let Some(t) = tab(&tid) {
                t.st.borrow_mut().limit = LIMITS[i.clamp(0, 5) as usize];
                menu::tab_changed();
            }
        });
        let tid = id.clone();
        kit::on_combo(find(root, "sqle.timeout"), move |i| {
            if let Some(t) = tab(&tid) {
                t.pick_timeout(i);
            }
        });
        let tid = id.clone();
        ui::on_text_committed(find(root, "sqle.prompt"), move |_| {
            if let Some(t) = tab(&tid) {
                t.ai_ask(ai::Ask::Write);
            }
        });
        let tid = id.clone();
        kit::on_combo(find(root, "sqle.conn"), move |i| {
            if let Some(t) = tab(&tid) {
                t.pick_conn(i);
            }
        });
        let tid = id.clone();
        kit::on_combo(find(root, "sqle.db"), move |i| {
            if let Some(t) = tab(&tid) {
                t.pick_db(i);
            }
        });
        let tid = id.clone();
        ui::on_text_changed(find(root, "sqle.filter"), move |f| {
            if let Some(t) = tab(&tid) {
                t.grid.set_filter(&f);
                t.render_info();
            }
        });
        let data = Box::into_raw(Box::new(id.clone())) as *mut c_void;
        unsafe {
            Rwidget_set_event_callback(editor, Some(editor_keys), data);
            Rtext_editor_set_completion_callback(editor, Some(complete_cb), data);
            Rtext_editor_set_hover_callback(editor, Some(hover_cb), data);
            // the proposals are the callback's alone: after `alias.` only that table's columns
            Rtext_editor_set_completion_words(editor, 0);
        }
        t.render_bar();
        t.fill_timeout();
        t.render_results();
        t
    }

    fn conn(&self) -> Option<String> {
        self.st.borrow().conn.clone()
    }

    /// The result grid (the screenshot hook of selftest.rs).
    pub fn grid(&self) -> Rc<Grid> {
        self.grid.clone()
    }

    fn kind(&self) -> Kind {
        self.conn().and_then(|c| menu::conn(&c)).map(|c| c.kind()).unwrap_or(Kind::Mysql)
    }

    pub fn script(&self) -> Option<String> {
        self.st.borrow().script.clone()
    }

    fn text(&self) -> String {
        ui::editor_text(self.editor)
    }

    pub fn renamed(&self, name: &str) {
        let mut s = self.st.borrow_mut();
        s.script = Some(name.to_string());
        s.title = name.to_string();
        drop(s);
        self.render_bar();
    }

    /// A title given by the user (an editor that is not a saved script).
    pub fn set_title(&self, title: &str) {
        self.st.borrow_mut().title = title.to_string();
        self.render_bar();
    }

    /// The saved script was deleted: the text becomes an unsaved script again.
    pub fn unsaved(&self) {
        self.st.borrow_mut().script = None;
        self.render_bar();
        menu::tab_changed();
    }

    /// Adds a statement at the end of the text.
    pub fn insert(&self, text: &str) {
        let current = self.text();
        let add = format!("{}{text}", if current.trim().is_empty() { "" } else { "\n\n" });
        let lines = current.split('\n').count() as i32;
        let last = current.rsplit('\n').next().map(|l| l.len()).unwrap_or(0) as i32;
        unsafe {
            Rtext_editor_set_cursor(self.editor, lines - 1, last);
            Rtext_editor_insert_text(self.editor, cstr(&add).as_ptr());
            Rwidget_focus(self.editor);
        }
    }

    // ----- the bar -----

    fn render_bar(&self) {
        let r = self.root;
        let (conn_id, db, running, tx, auto, limit, script, dirty, tx_count) = {
            let s = self.st.borrow();
            let dirty = s.script.is_some() && self.text() != s.saved;
            (s.conn.clone(), s.db.clone(), s.running, s.tx, s.auto, s.limit, s.script.clone(), dirty, s.tx_count)
        };
        let conns = menu::conns();
        let conn = conn_id.as_ref().and_then(|c| menu::conn(c));
        let connected = conn_id.as_deref().is_some_and(menu::is_connected);
        self.st.borrow_mut().filling = true;
        let mut names: Vec<String> = Vec::new();
        if conn.is_none() {
            names.push("Choose a connection".into());
        }
        names.extend(conns.iter().map(|c| format!("{}{}", c.name, if menu::is_connected(&c.id) { "  ●" } else { "" })));
        let at = conns.iter().position(|c| Some(&c.id) == conn_id.as_ref()).map(|i| i as i32 + if conn.is_none() { 1 } else { 0 }).unwrap_or(0);
        kit::fill_combo(find(r, "sqle.conn"), &names, at);
        let m = if connected { conn_id.as_deref().and_then(menu::meta) } else { None };
        let dbc = find(r, "sqle.db");
        ui::visible(dbc, m.as_ref().is_some_and(|m| m.has_databases));
        if let Some(m) = m.as_ref().filter(|m| m.has_databases) {
            let id = conn_id.clone().unwrap_or_default();
            let mut list: Vec<String> = menu::databases(&id).map(|d| d.into_iter().map(|d| d.name).collect()).unwrap_or_default();
            let want = db.clone().unwrap_or(m.default_db.clone());
            if !want.is_empty() && !list.contains(&want) {
                list.insert(0, want.clone());
            }
            let at = list.iter().position(|d| *d == want).unwrap_or(0) as i32;
            kit::fill_combo(dbc, &list, at);
            if menu::databases(&id).is_none() {
                let tid = self.id.clone();
                menu::load_databases(&id, move || {
                    if let Some(t) = tab(&tid) {
                        if t.st.borrow().visible {
                            t.render_bar();
                        }
                    }
                });
            }
        }
        self.st.borrow_mut().filling = false;
        if let Some(c) = &conn {
            ui::set_attr(find(r, "sqle.dot"), "Color", &c.color);
        }
        kit::set_checked(r, "sqle.auto", auto);
        kit::set_combo(r, "sqle.limit", LIMITS.iter().position(|l| *l == limit).unwrap_or(1) as i32);
        for b in ["sqle.run", "sqle.script", "sqle.toend", "sqle.explain", "sqle.vplan"] {
            unsafe { Rwidget_set_enabled(find(r, b), (!running && conn.is_some()) as i32) };
        }
        unsafe { Rwidget_set_enabled(find(r, "sqle.auto"), (!running) as i32) };
        ui::visible(find(r, "sqle.cancel"), running);
        ui::visible(find(r, "sqle.commit"), tx);
        ui::visible(find(r, "sqle.rollback"), tx);
        // the pending transaction: a badge with the statements it holds
        ui::visible(find(r, "sqle.txbadge"), tx);
        let badge = find(r, "sqle.txtext");
        ui::set_text(badge, &if tx_count > 0 { format!("Transaction open · {}", kit::plural(tx_count, "statement", "statements")) } else { "Transaction open".to_string() });
        ui::set_attr(badge, "Color", &kit::role_hex(R_COLOR_WARNING));
        let status = find(r, "sqle.status");
        let (label, role) = match &conn {
            None => ("no connection".to_string(), R_COLOR_TEXT_DISABLED),
            Some(_) if running => ("running...".into(), R_COLOR_WARNING),
            Some(c) if connected => (format!("{}{}", if c.env == "prod" { "PRODUCTION · " } else { "" }, if c.read_only { "read-only" } else { "connected" }), if c.env == "prod" { R_COLOR_DANGER } else { R_COLOR_SUCCESS }),
            Some(c) if menu::status(&c.id).state == "connecting" => ("connecting...".into(), R_COLOR_TEXT_DISABLED),
            Some(_) => ("not connected".into(), R_COLOR_TEXT_DISABLED),
        };
        ui::set_text(status, &label);
        ui::set_attr(status, "Color", &kit::role_hex(role));
        ui::set_text(find(r, "sqle.save"), if script.is_some() { if dirty { "Save *" } else { "Save" } } else { "Save as…" });
    }

    fn pick_conn(&self, i: i32) {
        if self.st.borrow().filling {
            return;
        }
        let conns = menu::conns();
        let has_none = self.conn().and_then(|c| menu::conn(&c)).is_none();
        let idx = i - if has_none { 1 } else { 0 };
        let Some(c) = (idx >= 0).then(|| conns.get(idx as usize).cloned()).flatten() else { return self.render_bar() };
        if self.st.borrow().tx {
            crate::views::toast_error("Commit or roll back the open transaction before switching the connection.");
            return self.render_bar();
        }
        if let Some(old) = self.conn() {
            if self.st.borrow().ever_ran {
                let id = self.id.clone();
                std::thread::spawn(move || manager::close_tab(&old, &id));
            }
        }
        {
            let mut s = self.st.borrow_mut();
            s.conn = Some(c.id.clone());
            s.db = None;
            s.schema = None;
            s.infos.clear();
        }
        self.render_bar();
        menu::tab_changed();
    }

    fn pick_db(&self, i: i32) {
        if self.st.borrow().filling || i < 0 {
            return;
        }
        if self.st.borrow().tx {
            crate::views::toast_error("Commit or roll back the open transaction before switching the database.");
            return self.render_bar();
        }
        let name = unsafe { text(Rcombo_box_get_item_text(find(self.root, "sqle.db"), i)) };
        {
            let mut s = self.st.borrow_mut();
            s.db = Some(name).filter(|n| !n.is_empty());
            s.schema = None;
            s.infos.clear();
        }
        menu::tab_changed();
    }

    fn set_auto(&self, on: bool) {
        if self.st.borrow().filling {
            return;
        }
        // going back to auto-commit ends the open transaction first
        if on && self.st.borrow().tx && !self.end_tx(true) {
            kit::set_checked(self.root, "sqle.auto", false);
            return;
        }
        self.st.borrow_mut().auto = on;
        self.render_bar();
        menu::tab_changed();
    }

    // ----- statement timeout -----

    fn timeout_label(secs: u64) -> String {
        match secs {
            0 => "No timeout".into(),
            s if s % 60 == 0 => format!("{} min", s / 60),
            s => format!("{s} s"),
        }
    }

    /// The timeout combo: the usual values, the custom one when it is another, then "Custom…".
    fn timeout_items(&self) -> (Vec<u64>, usize) {
        let cur = self.st.borrow().timeout;
        let mut values: Vec<u64> = TIMEOUTS.to_vec();
        if !values.contains(&cur) {
            values.push(cur);
        }
        let at = values.iter().position(|v| *v == cur).unwrap_or(0);
        (values, at)
    }

    fn fill_timeout(&self) {
        let (values, at) = self.timeout_items();
        let mut items: Vec<String> = values.iter().map(|v| Self::timeout_label(*v)).collect();
        items.push("Custom…".into());
        let was = self.st.borrow().filling;
        self.st.borrow_mut().filling = true;
        kit::fill_combo(find(self.root, "sqle.timeout"), &items, at as i32);
        self.st.borrow_mut().filling = was;
    }

    fn pick_timeout(&self, i: i32) {
        if self.st.borrow().filling || i < 0 {
            return;
        }
        let (values, _) = self.timeout_items();
        let secs = match values.get(i as usize) {
            Some(v) => Some(*v),
            None => self.ask_timeout(),
        };
        if let Some(v) = secs {
            self.st.borrow_mut().timeout = v;
            menu::tab_changed();
        }
        self.fill_timeout();
    }

    /// "Custom…": a number of seconds.
    fn ask_timeout(&self) -> Option<u64> {
        let cur = self.st.borrow().timeout;
        let out = Rc::new(Cell::new(None));
        let o2 = out.clone();
        let body = format!(r#"{}<Label Class="muted" Wrap="true" Text="A statement still running after this many seconds is cancelled, and the Output tab says so. 0 turns the timeout off."/>"#, kit::field("Seconds", &format!(r#"<TextInput Name="sqle.secs" Text="{}"/>"#, if cur > 0 { cur.to_string() } else { "120".into() })));
        kit::dialog("Statement timeout", 400, &body, &[("ok", "Set", "primary")], "Cancel", |c| unsafe { Rwidget_focus(find(c, "sqle.secs")) }, move |_, c| match kit::text_of(c, "sqle.secs").trim().parse::<u64>() {
            Ok(v) if v <= 86_400 => {
                o2.set(Some(v));
                Step::Close(1)
            }
            _ => Step::Stay(Some("A whole number of seconds, 0 to 86400.".into())),
        });
        out.get()
    }

    /// Cancels the run `seq` if it is still going once its timeout is over.
    fn arm_timeout(&self, seq: u64) {
        let secs = self.st.borrow().timeout;
        if secs == 0 {
            return;
        }
        let tid = self.id.clone();
        rt::later(secs as f64, move || {
            let Some(t) = tab(&tid) else { return };
            if !(t.st.borrow().running && t.st.borrow().run_seq == seq) {
                return;
            }
            t.st.borrow_mut().log.push(LogLine { ok: false, notice: false, summary: false, text: format!("Cancelled: the statement ran longer than the timeout ({}).", Self::timeout_label(secs)), detail: None, at: None, ms: None, sql: String::new() });
            t.cancel();
            t.render_results();
        });
    }

    // ----- running -----

    fn ensure_connected(&self) -> bool {
        let Some(c) = self.conn() else {
            crate::views::toast_error("Choose a connection for this script first.");
            return false;
        };
        menu::is_connected(&c) || menu::connect(&c)
    }

    /// script: the whole script (or the selection), else the selection or the statement at the cursor.
    pub fn run(self: &Rc<Self>, script: bool) {
        if self.st.borrow().running || !self.ensure_connected() {
            return;
        }
        let kind = self.kind();
        let dialect = kind.split_dialect();
        let text = self.text();
        let (mut fl, mut fc, mut tl, mut tc) = (0, 0, 0, 0);
        let has_sel = unsafe { Rtext_editor_get_selection(self.editor, &mut fl, &mut fc, &mut tl, &mut tc) } != 0;
        let selection = if has_sel { unsafe { text_of_selection(self.editor) } } else { String::new() };
        let sel_start = kit::offset_of(&text, fl, fc);
        let statements: Vec<Piece> = if script {
            let (source, offset) = if selection.trim().is_empty() { (text.clone(), 0) } else { (selection.clone(), sel_start) };
            split::split_sql(&source, dialect, kind == Kind::Mssql).into_iter().map(|p| Piece { start: p.start + offset, end: p.end + offset, ..p }).collect()
        } else if !selection.trim().is_empty() {
            split::split_sql(&selection, dialect, false).into_iter().map(|p| Piece { start: p.start + sel_start, end: p.end + sel_start, ..p }).collect()
        } else {
            let (mut line, mut col) = (0, 0);
            unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
            split::statement_at(&text, kit::offset_of(&text, line, col), dialect).into_iter().collect()
        };
        if statements.is_empty() {
            return crate::views::toast("Nothing to run: the editor is empty.");
        }
        self.run_pieces(statements);
    }

    /// From the statement at the cursor to the end of the script.
    pub fn run_to_end(self: &Rc<Self>) {
        if self.st.borrow().running || !self.ensure_connected() {
            return;
        }
        let kind = self.kind();
        let text = self.text();
        let (mut line, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
        let at = kit::offset_of(&text, line, col);
        let all = split::split_sql(&text, kind.split_dialect(), kind == Kind::Mssql);
        let from = split::statement_at(&text, at, kind.split_dialect()).map(|p| p.start).unwrap_or(at);
        let statements: Vec<Piece> = all.into_iter().filter(|p| p.end > from).collect();
        if statements.is_empty() {
            return crate::views::toast("Nothing to run after the cursor.");
        }
        self.run_pieces(statements);
    }

    /// Asks for the values of {{parameters}} (once for all the statements), then runs.
    fn run_pieces(self: &Rc<Self>, mut statements: Vec<Piece>) {
        let joined: String = statements.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>().join("\n");
        let mut preface = Vec::new();
        if !crate::views::sql::sqlcore::bookmarks::params(&joined).is_empty() {
            let Some(values) = super::saved::ask_values(&joined) else { return };
            let kind = self.kind();
            for p in statements.iter_mut() {
                p.sql = super::saved::fill(&p.sql, &values, kind);
            }
            let shown: Vec<String> = statements.iter().map(|p| format!("{};", p.sql.trim_end().trim_end_matches(';'))).collect();
            preface.push(LogLine { ok: true, notice: true, summary: false, text: "With the parameters filled in, this runs:".into(), detail: Some(shown.join("\n")), at: None, ms: None, sql: String::new() });
        }
        self.st.borrow_mut().preface = preface;
        self.execute(statements, false);
    }

    fn execute(self: &Rc<Self>, statements: Vec<Piece>, confirmed: bool) {
        let Some(conn) = self.conn() else { return };
        let button = self.st.borrow_mut().run_button.take().unwrap_or("sqle.run");
        if self.st.borrow().busy.is_none() {
            let b = crate::views::tools::tools_core::lively::busy(find(self.root, button), "Running…");
            self.st.borrow_mut().busy = b;
        }
        let (req, seq) = {
            let mut s = self.st.borrow_mut();
            s.running = true;
            s.ever_ran = true;
            s.log = s.preface.clone();
            // pinned results stay; their open results are closed by the new run
            s.results.retain(|r| r.pinned);
            for r in s.results.iter_mut() {
                if let Result_::Grid { cursor, .. } = &mut r.r {
                    *cursor = None;
                }
            }
            s.active = None;
            s.shown = None;
            s.run_seq += 1;
            s.running_sql = statements.iter().map(|p| p.sql.clone()).collect();
            s.fetch_stop = Arc::new(AtomicBool::new(false));
            let req = ExecReq { tab: self.id.clone(), db: s.db.clone(), statements: statements.iter().map(|p| p.sql.clone()).collect(), max_rows: s.limit, autocommit: s.auto, confirmed, editable: statements.len() == 1, stop_on_error: true };
            (req, s.run_seq)
        };
        unsafe { Rtext_editor_clear_markers(self.editor) };
        self.render_bar();
        self.render_results();
        self.arm_timeout(seq);
        let started = std::time::Instant::now();
        let tid = self.id.clone();
        let tid2 = self.id.clone();
        let count = statements.len();
        let stmts = statements.clone();
        kit::bg(
            move || {
                manager::execute(&conn, &req, &mut |line| {
                    let tid = tid.clone();
                    rt::post(move || {
                        if let Some(t) = tab(&tid) {
                            t.on_line(line);
                        }
                    });
                })
            },
            move |result| {
                let Some(t) = tab(&tid2) else { return };
                t.finished(result, stmts, count, started.elapsed().as_millis() as u64);
            },
        );
    }

    fn on_line(&self, line: ExecLine) {
        let mut s = self.st.borrow_mut();
        let was = s.tx;
        s.tx = line.tx;
        // statements since the transaction began (BEGIN itself not counted)
        if !line.tx {
            s.tx_count = 0;
        } else if line.ok && !s.running_sql.get(line.index).is_some_and(|q| classify(q).tx == Some("begin")) {
            s.tx_count += 1;
        }
        let tx_changed = was != line.tx;
        let ms = Some(line.ms);
        let sql = String::new();
        if line.ok {
            for set in line.sets {
                if let Some(cols) = &set.columns {
                    let n = set.rows.len();
                    let more = set.more;
                    if s.results.len() < MAX_RESULT_TABS {
                        let label = format!("Result {}", s.results.len() + 1);
                        let _ = cols;
                        let cursor = if more { line.cursor.clone() } else { None };
                        let run = s.run_seq;
                        s.results.push(Res_ { label, r: Result_::Grid { set, statement: Piece { sql: String::new(), start: line.index, end: 0 }, cursor, ms: line.ms, edit: line.edit.clone() }, pinned: false, run });
                    }
                    s.log.push(LogLine { ok: true, notice: false, summary: false, text: format!("{}{}", kit::plural(n, "row", "rows"), if more { " fetched, more available" } else { "" }), detail: None, at: None, ms, sql: format!("#{}", line.index) });
                } else {
                    let text = match set.affected {
                        Some(a) => format!("{}{}", kit::plural(a as usize, "row affected", "rows affected"), set.insert_id.map(|i| format!(" · new id {i}")).unwrap_or_default()),
                        None => format!("OK{}", set.command.map(|c| format!(" · {c}")).unwrap_or_default()),
                    };
                    s.log.push(LogLine { ok: true, notice: false, summary: false, text, detail: None, at: None, ms, sql: format!("#{}", line.index) });
                }
            }
            for n in line.notices {
                s.log.push(LogLine { ok: true, notice: true, summary: false, text: n, detail: None, at: None, ms: None, sql: sql.clone() });
            }
        } else {
            for n in line.notices {
                s.log.push(LogLine { ok: true, notice: true, summary: false, text: n, detail: None, at: None, ms: None, sql: sql.clone() });
            }
            let e = line.error.unwrap_or_default();
            s.log.push(LogLine { ok: false, notice: false, summary: false, text: e.message.clone(), detail: e.detail.clone(), at: e.line.map(|l| format!("line {l}")), ms, sql: format!("#{}|{}|{}", line.index, e.position.unwrap_or(0), e.line.unwrap_or(0)) });
        }
        drop(s);
        if tx_changed {
            self.render_bar();
            menu::tab_changed();
        }
        self.render_results();
    }

    fn finished(self: &Rc<Self>, result: Result<(bool, bool), ExecError>, statements: Vec<Piece>, count: usize, total: u64) {
        self.st.borrow_mut().running = false;
        // (a confirmation keeps the button spinning: the run may go on)
        if !matches!(result, Err(ExecError::Confirm(_))) {
            let busy = self.st.borrow_mut().busy.take();
            crate::views::tools::tools_core::lively::done(busy, result.is_ok());
        }
        let mut cancelled = false;
        match result {
            Ok((tx, c)) => {
                let mut s = self.st.borrow_mut();
                s.tx = tx;
                if !tx {
                    s.tx_count = 0;
                }
                cancelled = c;
            }
            Err(ExecError::Confirm(risky)) => {
                self.render_bar();
                let conn = self.conn().and_then(|c| menu::conn(&c));
                let prod = conn.as_ref().is_some_and(|c| c.env == "prod");
                let intro = format!("{} can destroy data{}:", if risky.len() == 1 { "This statement".to_string() } else { format!("{} statements", risky.len()) }, if prod { format!(" on {}, a production connection", conn.as_ref().map(|c| c.name.clone()).unwrap_or_default()) } else { String::new() });
                let list: Vec<String> = risky.iter().map(|r| format!("-- {}\n{}", r.reason, r.sql)).collect();
                let auto = self.st.borrow().auto;
                let yes = kit::confirm_statements(if prod { "Run on a production database?" } else { "Are you sure?" }, &intro, &list, "Run anyway", true, if auto { "Auto-commit is on: this cannot be rolled back." } else { "Auto-commit is off: you can still roll back afterwards." });
                if yes {
                    return self.execute(statements, true);
                }
                let busy = self.st.borrow_mut().busy.take();
                crate::views::tools::tools_core::lively::done(busy, false);
                self.st.borrow_mut().log.push(LogLine { ok: false, notice: false, summary: false, text: "Not run: cancelled at the confirmation.".into(), detail: None, at: None, ms: None, sql: String::new() });
                self.render_bar();
                return self.render_results();
            }
            Err(ExecError::Failed(e)) => {
                self.st.borrow_mut().log.push(LogLine { ok: false, notice: false, summary: false, text: e.message, detail: None, at: None, ms: None, sql: String::new() });
            }
        }
        // the statement of each line, for the Output tab and to mark the error
        let mut failed: Option<(usize, usize, usize)> = None;
        let ran: std::collections::HashSet<usize> = {
            let mut s = self.st.borrow_mut();
            let mut ran = std::collections::HashSet::new();
            for l in s.log.iter_mut() {
                if let Some(rest) = l.sql.strip_prefix('#') {
                    let mut parts = rest.split('|');
                    let index: usize = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                    ran.insert(index);
                    if !l.ok {
                        let pos = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                        let line = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                        failed = Some((index, pos, line));
                    }
                    l.sql = statements.get(index).map(|p| kit::one_line(&p.sql, 160)).unwrap_or_default();
                }
            }
            let seq = s.run_seq;
            for r in s.results.iter_mut().filter(|r| r.run == seq) {
                if let Result_::Grid { statement, .. } = &mut r.r {
                    if let Some(p) = statements.get(statement.start) {
                        *statement = p.clone();
                    }
                }
            }
            ran
        };
        let any_failed = failed.is_some() || self.st.borrow().log.iter().any(|l| !l.ok && !l.notice);
        if count > 1 || cancelled {
            let what = if self.kind() == Kind::Mssql && count > 1 { "batch" } else { "statement" };
            let plural = if count == 1 { String::new() } else if what == "batch" { "es".into() } else { "s".into() };
            self.st.borrow_mut().log.push(LogLine {
                ok: !any_failed && !cancelled,
                notice: false,
                summary: true,
                text: format!("{}: {} of {count} {what}{plural} in {}", if cancelled { "Cancelled" } else if any_failed { "Stopped at the error" } else { "Finished" }, ran.len(), kit::format_ms(total)),
                detail: None,
                at: None,
                ms: None,
                sql: String::new(),
            });
        }
        if let Some((index, pos, line)) = failed {
            if let Some(p) = statements.get(index) {
                self.mark_error(p, pos, line);
            }
        }
        {
            let mut s = self.st.borrow_mut();
            let seq = s.run_seq;
            s.active = if any_failed { None } else { s.results.iter().position(|r| r.run == seq) };
        }
        menu::tab_changed();
        self.render_bar();
        self.render_results();
        // structure may have changed: let the navigator know
        if statements.iter().any(|s| matches!(classify(&s.sql).word.as_str(), "create" | "drop" | "alter" | "rename")) {
            if let Some(c) = self.conn() {
                menu::structure_changed(&c);
            }
        }
    }

    /// Shows where the database says the error is: a character (PostgreSQL) or a line (MySQL).
    fn mark_error(&self, p: &Piece, position: usize, line: usize) {
        let text = self.text();
        let at = if position > 0 {
            // the position counts characters of the statement
            let off: usize = p.sql.char_indices().nth(position - 1).map(|(i, _)| i).unwrap_or(p.sql.len());
            p.start + off
        } else if line > 0 {
            let (l0, _) = kit::line_col(&text, p.start);
            kit::offset_of(&text, l0 + line as i32 - 1, 0)
        } else {
            p.start
        };
        let (l, c) = kit::line_col(&text, at);
        let message = self.st.borrow().log.iter().rev().find(|x| !x.ok).map(|x| x.text.clone()).unwrap_or_default();
        unsafe {
            if position > 0 {
                let line_text = text.split('\n').nth(l as usize).unwrap_or("");
                let ci = c as usize;
                let before = line_text[..ci.min(line_text.len())].chars().rev().take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$').map(|ch| ch.len_utf8()).sum::<usize>();
                let after = line_text[ci.min(line_text.len())..].chars().take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$').map(|ch| ch.len_utf8()).sum::<usize>();
                Rtext_editor_add_marker(self.editor, l, (ci - before) as i32, (ci + after.max(1)) as i32, R_MARKER_ERROR, cstr(&message).as_ptr());
            } else {
                Rtext_editor_add_marker(self.editor, l, 0, -1, R_MARKER_ERROR, cstr(&message).as_ptr());
            }
            Rtext_editor_scroll_to_line(self.editor, l);
        }
    }

    fn cancel(&self) {
        let Some(c) = self.conn() else { return };
        // "All" stops fetching after the batch being read
        self.st.borrow().fetch_stop.store(true, Ordering::SeqCst);
        let id = self.id.clone();
        kit::bg(move || manager::cancel(&c, &id), |r: Result<bool, SqlError>| {
            if let Err(e) = r {
                crate::views::toast_error(&e.message);
            }
        });
    }

    fn end_tx(&self, commit: bool) -> bool {
        let Some(c) = self.conn() else { return false };
        let id = self.id.clone();
        let r = kit::wait(move || manager::transaction(&c, &id, commit));
        {
            let mut s = self.st.borrow_mut();
            s.tx = false;
            s.tx_count = 0;
        }
        menu::tab_changed();
        let ok = match r {
            Ok(()) => {
                self.st.borrow_mut().log.push(LogLine { ok: true, notice: false, summary: false, text: if commit { "Committed.".into() } else { "Rolled back.".into() }, detail: None, at: None, ms: None, sql: String::new() });
                crate::views::toast(if commit { "Committed" } else { "Rolled back" });
                true
            }
            Err(e) => {
                crate::views::toast_error(&e.message);
                false
            }
        };
        self.render_bar();
        if self.st.borrow().active.is_none() {
            self.render_results();
        }
        ok
    }

    /// The statement Explain works on: the selection, else the statement at the cursor.
    fn explain_target(&self) -> Option<String> {
        let text = self.text();
        let sel = unsafe { text_of_selection(self.editor) };
        if !sel.trim().is_empty() {
            return Some(sel.trim().to_string());
        }
        let (mut line, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
        split::statement_at(&text, kit::offset_of(&text, line, col), self.kind().split_dialect()).map(|p| p.sql)
    }

    /// The plan as a diagram, in a tab of its own (sqlui::plan).
    fn visual_plan(&self, analyze: bool) {
        if self.st.borrow().running || !self.ensure_connected() {
            return;
        }
        let Some(sql) = self.explain_target() else { return };
        if analyze && classify(&sql).write && !kit::confirm_action("Explain analyze", "Analyze runs the statement to measure it. What it changes is rolled back afterwards.", "Run and measure", false) {
            return;
        }
        let (Some(c), db) = (self.conn(), self.st.borrow().db.clone()) else { return };
        super::plan::open(&c, db, &sql, analyze);
    }

    fn explain(&self, analyze: bool) {
        if self.st.borrow().running || !self.ensure_connected() {
            return;
        }
        let text = self.text();
        let sel = unsafe { text_of_selection(self.editor) };
        let sql = if !sel.trim().is_empty() {
            sel.trim().to_string()
        } else {
            let (mut line, mut col) = (0, 0);
            unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
            match split::statement_at(&text, kit::offset_of(&text, line, col), self.kind().split_dialect()) {
                Some(p) => p.sql,
                None => return,
            }
        };
        if analyze && classify(&sql).write && !kit::confirm_action("Explain analyze", "Analyze runs the statement to measure it. What it changes is rolled back afterwards.", "Run and measure", false) {
            return;
        }
        let (Some(c), db) = (self.conn(), self.st.borrow().db.clone()) else { return };
        match kit::wait(move || manager::explain(&c, db.as_deref(), &sql, analyze)) {
            Ok(plan) => {
                let mut s = self.st.borrow_mut();
                s.results.retain(|r| r.pinned || !matches!(r.r, Result_::Plan(_)));
                let label = if plan.analyzed { "Plan (measured)" } else { "Plan" }.to_string();
                let run = s.run_seq;
                s.results.push(Res_ { label, r: Result_::Plan(plan), pinned: false, run });
                s.active = Some(s.results.len() - 1);
                s.shown = None;
            }
            Err(e) => {
                let mut s = self.st.borrow_mut();
                s.log.push(LogLine { ok: false, notice: false, summary: false, text: format!("Explain: {}", e.message), detail: None, at: None, ms: None, sql: String::new() });
                s.active = None;
            }
        }
        self.render_results();
    }

    // ----- results -----

    fn render_results(&self) {
        let r = self.root;
        let bar = find(r, "sqle.rtabs");
        ui::clear(bar);
        let (labels, active, running, bad) = {
            let s = self.st.borrow();
            let labels: Vec<(String, bool)> = s
                .results
                .iter()
                .map(|x| {
                    let l = match &x.r {
                        Result_::Grid { set, cursor, .. } => format!("{} {}{}", x.label, kit::count(set.rows.len() as u64), if cursor.is_some() { "+" } else { "" }),
                        Result_::Plan(_) => x.label.clone(),
                    };
                    (l, x.pinned)
                })
                .collect();
            (labels, s.active, s.running, s.log.iter().any(|l| !l.ok))
        };
        for (i, (l, pinned)) in labels.iter().enumerate() {
            let on = active == Some(i);
            // the result in front gets its pin and close buttons; a pinned one keeps its pin mark
            let tools = if on {
                format!(
                    r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="sqle.rpin:{id}|{i}"/><Button Text="×" Style="Flat" Tooltip="Close this result" OnClicked="sqle.rclose:{id}|{i}"/>"#,
                    if *pinned { "\u{f08d} Pinned" } else { "\u{f08d}" },
                    if *pinned { "Pinned: kept when you run again. Click to unpin." } else { "Pin: keep this result when you run again" },
                    id = self.id
                )
            } else {
                String::new()
            };
            ui::add_xml(bar, &format!(r#"<HBox Spacing="0"><Button Text="{}{}" Style="{}" OnClicked="sqle.rt:{}|{i}"/>{tools}</HBox>"#, if *pinned && !on { "\u{f08d} " } else { "" }, esc(l), if on { "Primary" } else { "Flat" }, self.id));
        }
        ui::add_xml(bar, &format!(r#"<Button Text="Output{}" Style="{}" OnClicked="sqle.rt:{}|out"/>"#, if bad { " !" } else { "" }, if active.is_none() { "Primary" } else { "Flat" }, self.id));
        if running {
            ui::add_xml(bar, r#"<HBox Spacing="6" Slot.VAlign="Center" Slot.Padding="6,0"><ProgressBar Indeterminate="true" Width="80" Height="4" Slot.VAlign="Center"/><Label Class="dim" Text="running…" Slot.VAlign="Center"/></HBox>"#);
        }
        let output = active.is_none();
        ui::visible(find(r, "sqle.outbox"), output);
        ui::visible(find(r, "sqle.gridbox"), !output);
        if output {
            self.st.borrow_mut().shown = None;
            return self.render_output();
        }
        let i = active.unwrap_or(0);
        if self.st.borrow().shown == Some(i) {
            return self.render_foot();
        }
        self.st.borrow_mut().shown = Some(i);
        kit::set_text_of(r, "sqle.filter", "");
        let readonly = self.conn().and_then(|c| menu::conn(&c)).is_some_and(|c| c.read_only);
        let s = self.st.borrow();
        let Some(res) = s.results.get(i) else { return };
        match &res.r {
            Result_::Plan(plan) => {
                let (cols, rows) = super::tools::plan_data(plan);
                let note = super::tools::plan_note(plan);
                drop(s);
                ui::set_text(find(r, "sqle.note"), &note);
                ui::visible(find(r, "sqle.note"), true);
                ui::visible(find(r, "sqle.foot"), false);
                self.grid.set_data(cols, rows, None, false);
            }
            Result_::Grid { set, edit, .. } => {
                let columns = set.columns.clone().unwrap_or_default();
                let rows = set.rows.clone();
                // the result's column names may be aliases: the key and the read-only columns are named by them
                let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
                let unique = names.iter().collect::<std::collections::HashSet<_>>().len() == names.len();
                let editable = edit.as_ref().filter(|_| unique && !readonly).map(|e| {
                    let alias = |col: &str| e.columns.iter().position(|c| c == col).and_then(|i| names.get(i).cloned());
                    Editable {
                        key: e.key.iter().filter_map(|k| alias(k)).collect(),
                        readonly: e.meta.iter().filter(|m| m.generated.is_some()).filter_map(|m| alias(&m.name)).collect(),
                        meta: e.meta.iter().filter_map(|m| alias(&m.name).map(|a| crate::views::sql::sqlcore::ColumnInfo { name: a, ..m.clone() })).collect(),
                    }
                });
                drop(s);
                ui::visible(find(r, "sqle.note"), false);
                ui::visible(find(r, "sqle.foot"), true);
                self.grid.set_data(columns, rows, editable, false);
                self.render_foot();
            }
        }
    }

    fn pin_result(&self, i: usize) {
        if let Some(r) = self.st.borrow_mut().results.get_mut(i) {
            r.pinned = !r.pinned;
        }
        self.render_results();
    }

    fn close_result(&self, i: usize) {
        {
            let mut s = self.st.borrow_mut();
            if i >= s.results.len() {
                return;
            }
            s.results.remove(i);
            s.active = match s.active {
                Some(a) if a == i => (if i > 0 { Some(i - 1) } else { None }).or(if s.results.is_empty() { None } else { Some(0) }),
                Some(a) if a > i => Some(a - 1),
                a => a,
            };
            s.shown = None;
        }
        self.render_results();
    }

    fn render_output(&self) {
        let out = find(self.root, "sqle.output");
        ui::clear(out);
        let s = self.st.borrow();
        if s.log.is_empty() {
            if s.running {
                ui::add_xml(out, &crate::views::loading_xml("Running the statement…"));
            } else {
                ui::add_xml(out, r#"<Label Class="muted" Wrap="true" Text="Run a statement with Ctrl+Enter, or the whole script with Alt+X. Results show up here."/>"#);
            }
            return;
        }
        for l in s.log.iter() {
            let (mark, cls) = if l.notice { ("ⓘ", "dim") } else if l.ok { ("✓", "good") } else { ("✗", "bad") };
            let head = format!("{}{}{}", l.text, l.at.as_ref().map(|a| format!(" ({a})")).unwrap_or_default(), l.ms.map(|m| format!(" · {}", kit::format_ms(m))).unwrap_or_default());
            ui::add_xml(
                out,
                &format!(
                    r#"<HBox Spacing="8"><Label Class="{cls}" Text="{mark}"/><VBox Spacing="2" Slot.Fill="1"><Label Text="{}" Wrap="true" Selectable="true" TextSize="{}"/>{}{}</VBox></HBox>"#,
                    esc(&head),
                    if l.summary { 14 } else { 13 },
                    l.detail.as_ref().map(|d| format!(r#"<Label Class="dim" Text="{}" Wrap="true" Selectable="true"/>"#, esc(d))).unwrap_or_default(),
                    if !l.sql.is_empty() && !l.notice { format!(r#"<Label Class="mono" Text="{}" Wrap="true"/>"#, esc(&l.sql)) } else { String::new() }
                ),
            );
        }
    }

    fn current(&self) -> Option<(Option<String>, bool, u64, Option<EditInfo>, Piece)> {
        let s = self.st.borrow();
        let i = s.active?;
        match &s.results.get(i)?.r {
            Result_::Grid { cursor, ms, edit, statement, .. } => Some((cursor.clone(), true, *ms, edit.clone(), statement.clone())),
            Result_::Plan(_) => None,
        }
    }

    fn render_info(&self) {
        let Some((cursor, _, ms, _, _)) = self.current() else { return };
        let g = &self.grid;
        let sel = g.selection().filter(|(r, c)| r * c > 1).map(|(r, c)| format!(" · {r} × {c} selected")).unwrap_or_default();
        let filtered = if g.shown() < g.loaded() { format!(" · {} match the filter", kit::count(g.shown() as u64)) } else { String::new() };
        let mode = if g.editable() { if g.writing() { " · editing" } else { " · read-only (editable)" } } else { "" };
        ui::set_text(find(self.root, "sqle.info"), &format!("{}{}{filtered} · {}{sel}{mode}", kit::plural(g.loaded(), "row", "rows"), if cursor.is_some() { " fetched" } else { "" }, kit::format_ms(ms)));
    }

    fn render_foot(&self) {
        let Some((cursor, _, _, _, _)) = self.current() else { return };
        let r = self.root;
        let g = &self.grid;
        ui::visible(find(r, "sqle.more"), cursor.is_some());
        ui::visible(find(r, "sqle.all"), cursor.is_some());
        ui::visible(find(r, "sqle.mode"), g.editable());
        ui::set_attr(find(r, "sqle.read"), "Style", if g.writing() { "Default" } else { "Primary" });
        ui::set_attr(find(r, "sqle.edit"), "Style", if g.writing() { "Primary" } else { "Default" });
        ui::visible(find(r, "sqle.editbar"), g.editable() && g.writing());
        let n = g.change_count();
        for b in ["sqle.preview", "sqle.apply", "sqle.discard"] {
            unsafe { Rwidget_set_enabled(find(r, b), (n > 0) as i32) };
        }
        ui::set_text(find(r, "sqle.apply"), &if n > 0 { format!("Save ({n})") } else { "Save".into() });
        self.render_info();
    }

    fn set_mode(&self, edit: bool) {
        if !self.grid.set_writing(edit) {
            let n = self.grid.change_count();
            crate::views::toast_error(&format!("Save or cancel the {} first.", kit::plural(n, "staged change", "staged changes")));
        }
        self.render_foot();
    }

    /// The staged changes, with the result's aliases turned back into the table's column names.
    fn edit_body(&self) -> Option<(Ctx, Vec<Change>)> {
        self.real_changes(self.grid.changes())
    }

    /// Changes named by the result's columns (maybe aliases), named by the table's columns, with the table.
    fn real_changes(&self, changes: Vec<Change>) -> Option<(Ctx, Vec<Change>)> {
        let (_, _, _, edit, _) = self.current()?;
        let edit = edit?;
        let names: Vec<String> = self.grid.columns().iter().map(|c| c.name.clone()).collect();
        let real = |pairs: Vec<(String, crate::views::sql::sqlcore::Value)>| -> Vec<(String, crate::views::sql::sqlcore::Value)> { pairs.into_iter().filter_map(|(a, v)| names.iter().position(|n| *n == a).and_then(|i| edit.columns.get(i).cloned()).map(|c| (c, v))).collect() };
        let changes = changes
            .into_iter()
            .map(|c| match c {
                Change::Update { key, set } => Change::Update { key: real(key), set: real(set) },
                Change::Insert { values } => Change::Insert { values: real(values) },
                Change::Delete { key } => Change::Delete { key: real(key) },
            })
            .collect();
        let db = edit.db.clone().or_else(|| self.st.borrow().db.clone());
        Some((Ctx { db, schema: edit.schema.clone(), name: Some(edit.name.clone()), ..Default::default() }, changes))
    }

    fn preview_edits(&self) {
        let (Some(c), Some((ctx, changes))) = (self.conn(), self.edit_body()) else { return };
        match kit::wait(move || manager::preview_edits(&c, &ctx, &changes)) {
            Ok(list) => {
                kit::confirm_statements("Changes to save", "Save runs these in one transaction:", &list, "Close", false, "");
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    /// Saves the staged changes in one transaction, then runs the query again.
    fn save_edits(self: &Rc<Self>) {
        if self.grid.change_count() == 0 {
            return;
        }
        let Some(_saving) = kit::saving() else { return };
        let (Some(c), Some((ctx, changes))) = (self.conn(), self.edit_body()) else { return };
        let name = ctx.name_str().to_string();
        let (c2, ctx2) = (c.clone(), ctx.clone());
        match kit::wait(move || manager::apply_edits(&c2, &ctx2, &changes)) {
            Ok(n) => {
                crate::views::toast(&format!("Saved {} to {name}", kit::plural(n, "change", "changes")));
                // what the query returns now (new ids, defaults, triggers)
                if let Some((_, _, _, _, statement)) = self.current() {
                    self.st.borrow_mut().preface.clear();
                    self.execute(vec![statement], false);
                }
            }
            Err(e) => kit::show_text("Not saved", &e.message),
        }
    }

    fn fetch_more(self: &Rc<Self>, all: bool) {
        let Some((Some(cursor), _, _, _, _)) = self.current() else { return };
        if self.st.borrow().running {
            return;
        }
        let Some(conn) = self.conn() else { return };
        self.st.borrow_mut().running = true;
        self.render_bar();
        let limit = if all { 5000 } else { self.st.borrow().limit };
        let (tid, id) = (self.id.clone(), self.id.clone());
        let stop = Arc::new(AtomicBool::new(false));
        self.st.borrow_mut().fetch_stop = stop.clone();
        let stop2 = stop.clone();
        kit::bg(
            move || {
                // "All": fetch until the end (2 million rows at most)
                let mut batches = Vec::new();
                let mut total = 0;
                loop {
                    match manager::fetch_more(&conn, &id, &cursor, limit) {
                        Ok((rows, more, extra)) => {
                            total += rows.len();
                            batches.push((rows, more, extra));
                            if !all || !more || total >= 2_000_000 || stop2.load(Ordering::SeqCst) {
                                return Ok(batches);
                            }
                        }
                        Err(e) => return if batches.is_empty() { Err(e) } else { Ok(batches) },
                    }
                }
            },
            move |r| {
                let Some(t) = tab(&tid) else { return };
                t.st.borrow_mut().running = false;
                match r {
                    Ok(batches) => {
                        // the grid takes all the batches at once: every append filters and sorts all its rows again,
                        // so one per batch made "fetch all" of a large result slower with every batch
                        let mut for_grid = Vec::with_capacity(batches.iter().map(|b| b.0.len()).sum());
                        for (rows, more, extra) in batches {
                            for_grid.extend(rows.iter().cloned());
                            let mut s = t.st.borrow_mut();
                            let i = s.active.unwrap_or(0);
                            if let Some(Res_ { r: Result_::Grid { set, cursor, ms, statement, .. }, run, .. }) = s.results.get_mut(i) {
                                let run = *run;
                                set.rows.extend(rows);
                                if !more {
                                    *cursor = None;
                                }
                                let (ms, statement) = (*ms, statement.clone());
                                for e in extra {
                                    if s.results.len() < MAX_RESULT_TABS {
                                        let label = format!("Result {}", s.results.len() + 1);
                                        s.results.push(Res_ { label, r: Result_::Grid { set: e, statement: statement.clone(), cursor: None, ms, edit: None }, pinned: false, run });
                                    }
                                }
                            }
                        }
                        t.grid.append(for_grid);
                    }
                    Err(e) => {
                        let mut s = t.st.borrow_mut();
                        let i = s.active.unwrap_or(0);
                        if let Some(Res_ { r: Result_::Grid { cursor, .. }, .. }) = s.results.get_mut(i) {
                            *cursor = None;
                        }
                        drop(s);
                        if stop.load(Ordering::SeqCst) {
                            crate::views::toast("Fetching cancelled");
                        } else {
                            crate::views::toast_error(&e.message);
                        }
                    }
                }
                t.render_bar();
                t.render_results();
                t.render_foot();
            },
        );
    }

    fn export(&self) {
        let Some((_, _, _, _, statement)) = self.current() else { return };
        let Some(c) = self.conn() else { return };
        let (db, title) = (self.st.borrow().db.clone(), self.st.borrow().title.clone());
        super::tools::export_dialog(&c, db, crate::views::sql::sqlcore::transfer::Source { sql: Some(statement.sql), ..Default::default() }, &title);
    }

    // ----- saved scripts -----

    fn save(&self) {
        let text = self.text();
        let script = self.st.borrow().script.clone();
        let name = match script {
            Some(n) => match records::write_script(&n, &text, false) {
                Ok(n) => n,
                Err(e) => return crate::views::toast_error(&e.message),
            },
            None => {
                let title = self.st.borrow().title.clone();
                let initial = if title.starts_with("Script ") && title[7..].chars().all(|c| c.is_ascii_digit()) { String::new() } else { title };
                let saved = Rc::new(RefCell::new(String::new()));
                let s2 = saved.clone();
                let t2 = text.clone();
                let body = format!(r#"<TextInput Name="sqle.name" Text="{}" Placeholder="Name"/><Label Class="muted" Wrap="true" Text="Scripts are saved as .sql files in the Neximus data folder and show up in the Scripts list."/>"#, esc(&initial));
                let r = kit::dialog("Save script", 440, &body, &[("save", "Save", "primary")], "Cancel", |c| unsafe { Rwidget_focus(find(c, "sqle.name")) }, move |_, c| match records::write_script(kit::text_of(c, "sqle.name").trim(), &t2, true) {
                    Ok(n) => {
                        *s2.borrow_mut() = n;
                        Step::Close(1)
                    }
                    Err(e) => Step::Stay(Some(e.message)),
                });
                if r != 1 {
                    return;
                }
                let n = saved.borrow().clone();
                let mut s = self.st.borrow_mut();
                s.script = Some(n.clone());
                s.title = n.clone();
                n
            }
        };
        self.st.borrow_mut().saved = text;
        crate::views::toast(&format!("Saved {name}"));
        self.render_bar();
        menu::tab_changed();
        menu::scripts_changed();
    }
}

impl EditorTab {
    fn script_dirty(&self) -> bool {
        let s = self.st.borrow();
        s.script.is_some() && self.text() != s.saved
    }

    /// The selected text, else the whole text.
    pub fn selection_or_text(&self) -> String {
        let sel = unsafe { text_of_selection(self.editor) };
        if sel.trim().is_empty() {
            self.text()
        } else {
            sel
        }
    }
}

/// The editor tab in front, if one is.
pub fn active_editor() -> Option<Rc<EditorTab>> {
    TABS.with(|m| m.borrow().values().find(|t| t.st.borrow().visible).cloned())
}

/// The selected text of an editor ("" when nothing is selected).
unsafe fn text_of_selection(editor: Rid) -> String {
    text(Rtext_editor_get_selected_text(editor))
}

unsafe extern "C" fn editor_keys(_w: Rid, e: *const REvent, data: *mut c_void) -> i32 {
    let e = &*e;
    let id = &*(data as *const String);
    if e.type_ == R_EVENT_MOUSE_UP && e.button == R_MOUSE_LEFT && e.modifiers & R_MOD_CTRL as u32 != 0 {
        // Ctrl+click: once the editor has put the cursor there, open the table under it
        let id = id.clone();
        rt::later(0.0, move || {
            if let Some(t) = tab(&id) {
                t.open_at_cursor();
            }
        });
        return 0;
    }
    if e.type_ != R_EVENT_KEY_DOWN {
        return 0;
    }
    let Some(t) = tab(id) else { return 0 };
    let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
    let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
    let alt = e.modifiers & R_MOD_ALT as u32 != 0;
    let run = |f: Box<dyn FnOnce()>| rt::later(0.0, f);
    if ctrl && (e.key == R_KEY_ENTER || e.key == R_KEY_KP_ENTER) {
        run(Box::new(move || t.run(false)));
        return 1;
    }
    if alt && shift && e.key == R_KEY_X {
        run(Box::new(move || t.run_to_end()));
        return 1;
    }
    if alt && e.key == R_KEY_X {
        run(Box::new(move || t.run(true)));
        return 1;
    }
    if ctrl && shift && e.key == R_KEY_E {
        run(Box::new(move || t.explain(false)));
        return 1;
    }
    if ctrl && !shift && e.key == R_KEY_S {
        run(Box::new(move || t.save()));
        return 1;
    }
    0
}

unsafe extern "C" fn complete_cb(_e: Rid, _prefix: *const std::os::raw::c_char, data: *mut c_void) {
    let id = &*(data as *const String);
    if let Some(t) = tab(id) {
        t.complete();
    }
}

unsafe extern "C" fn hover_cb(_e: Rid, line: i32, column: i32, data: *mut c_void) -> *const std::os::raw::c_char {
    let id = &*(data as *const String);
    let Some(t) = tab(id) else { return std::ptr::null() };
    let text = t.hover(line, column);
    let c = CString::new(text.replace('\0', "")).unwrap_or_default();
    let mut s = t.st.borrow_mut();
    s.hover = c;
    s.hover.as_ptr()
}

impl Tab for EditorTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "sql"
    }
    fn conn_id(&self) -> Option<String> {
        self.conn()
    }
    fn title(&self) -> String {
        self.st.borrow().title.clone()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.st.borrow_mut().visible = true;
        self.render_bar();
        let ed = self.editor;
        rt::later(0.0, move || unsafe { Rwidget_focus(ed) });
    }
    fn hide(&self) {
        self.st.borrow_mut().visible = false;
    }
    fn close(&self) -> bool {
        let (tx, title, ever, running, n) = {
            let s = self.st.borrow();
            (s.tx, s.title.clone(), s.ever_ran, s.running, s.tx_count)
        };
        if tx && !kit::confirm_action("Open transaction", &format!("{title} has a transaction that is not committed{}. Closing the tab rolls it back.", if n > 0 { format!(" ({})", kit::plural(n, "statement", "statements")) } else { String::new() }), "Roll back and close", true) {
            return false;
        }
        if self.script_dirty() && !kit::confirm_action("Unsaved script", &format!("{title} has changes that are not saved."), "Close without saving", true) {
            return false;
        }
        self.st.borrow().ai_stop.store(true, Ordering::SeqCst);
        if let Some(c) = self.conn() {
            if tx || running || ever {
                let id = self.id.clone();
                std::thread::spawn(move || manager::close_tab(&c, &id));
            }
        }
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn state(&self) -> Option<J> {
        let s = self.st.borrow();
        let text = self.text();
        Some(json!({ "kind": "sql", "id": self.id, "connId": s.conn, "db": s.db, "text": if text.len() > 400_000 { String::new() } else { text }, "title": s.title, "script": s.script, "auto": s.auto, "limit": s.limit, "timeout": s.timeout }))
    }
    fn on_state(&self) {
        let connected = self.conn().is_some_and(|c| menu::is_connected(&c));
        if !connected {
            // the connection was dropped: its transaction is gone
            let mut s = self.st.borrow_mut();
            s.tx = false;
            s.tx_count = 0;
        }
        self.render_bar();
    }
    /// Unsaved script text, or a transaction that is not committed (so that disconnecting asks first).
    fn dirty(&self) -> bool {
        self.script_dirty() || self.st.borrow().tx
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test hook (sqlui::selftest): an editor with the new parts once each: proposals and a tooltip,
/// the AI box, the parameter dialog, the save-query dialog, the timeout, a pinned result and the transaction badge.
pub fn selftest(conn: &str) {
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    let t = EditorTab::new(Some(conn.to_string()), None, "SELECT * FROM customers c WHERE c.id = 1", Some("Selftest editor".into()), None);
    menu::add_tab(t.clone(), true);
    // the schema loads in the background
    let _ = t.schema();
    pause(0.4);
    let sql = "SELECT c. FROM customers c JOIN orders o ON o.customer_id = c.id";
    let (n, _) = complete::exercise(&t, sql, 9);
    let (_, hover) = complete::exercise(&t, sql, 7);
    let (_, hover2) = complete::exercise(&t, sql, sql.find("orders").unwrap_or(0) + 2);
    pause(0.4);
    let (_, hover3) = complete::exercise(&t, sql, sql.find("orders").unwrap_or(0) + 2);
    unsafe { Rtext_editor_show_completions(t.editor) };
    // Ctrl+click on a table name opens it
    let before = menu::find_tab(|x| x.kind() == "table" && x.title().contains("orders")).is_some();
    unsafe {
        Rtext_editor_set_text(t.editor, cstr(sql).as_ptr());
        Rtext_editor_set_cursor(t.editor, 0, sql.find("orders").unwrap_or(0) as i32 + 2);
    }
    t.open_at_cursor();
    pause(0.3);
    let opened = menu::find_tab(|x| x.kind() == "table" && x.title().contains("orders"));
    let ctrl_click = opened.is_some() && !before;
    if let (Some(o), false) = (opened, before) {
        menu::remove_tab(&o.id());
    }
    menu::activate_tab(&t.id);
    // the AI box
    t.ai_selftest();
    // the dialogs: parameters (from the run path), save query, custom timeout
    unsafe { Rtext_editor_set_text(t.editor, cstr("SELECT * FROM customers WHERE id = {{id:1}}").as_ptr()) };
    t.run(false);
    fire(&format!("sqle.savequery:{}", t.id));
    t.ask_timeout();
    t.st.borrow_mut().timeout = 30;
    t.fill_timeout();
    // a run in a transaction, its result pinned, a second run, then rolled back
    unsafe { Rtext_editor_set_text(t.editor, cstr("SELECT * FROM orders;").as_ptr()) };
    kit::set_checked(t.root, "sqle.auto", false);
    t.set_auto(false);
    t.run(true);
    pause(0.5);
    t.pin_result(0);
    t.run(true);
    pause(0.5);
    let results = t.st.borrow().results.len();
    let (tx, count) = (t.st.borrow().tx, t.st.borrow().tx_count);
    t.render_bar();
    t.end_tx(false);
    t.close_result(0);
    if std::env::var_os(crate::views::sql::sqlcore::nl::TEST_ENV).is_some() {
        pause(1.5);
    }
    println!(
        "sql selftest editor: {n} proposals after c., tooltip {:?}, then {:?}, Ctrl+click opened {ctrl_click}, tx {tx} with {count} statements, {results} results (one pinned), ai {:?}",
        kit::one_line(&hover, 60),
        kit::one_line(if hover3.is_empty() { &hover2 } else { &hover3 }, 60),
        kit::one_line(&t.st.borrow().ai_note, 200)
    );
    menu::remove_tab(&t.id);
    TABS.with(|m| m.borrow_mut().remove(&t.id));
    // the list of open tabs is written a moment later: not with this tab in it
    pause(0.5);
    if std::env::var_os("NEXIMUS_SQL_ED_LIVE").is_some() {
        live_check();
    }
}

/// A live check against the test servers (only when NEXIMUS_SQL_ED_LIVE is set): a connection to PostgreSQL and
/// to MariaDB in the data copy, the proposals and a tooltip from their schema, a statement cancelled by its
/// timeout, and a transaction badge. Leaves no connection behind.
pub fn live_check() {
    use crate::views::sql::sqlcore::records::ConnInput;
    // the MariaDB password is saved: never with the user's own key
    if std::env::var_os("NEXIMUS_KEY_FILE").is_none() {
        return println!("sql live: set NEXIMUS_KEY_FILE to a throwaway key file");
    }
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    let servers = [("postgres", "55432", "", "postgres", "SELECT pg_sleep(5)"), ("mysql", "53306", "nx", "shop", "SELECT SLEEP(5)")];
    for (kind, port, password, db, sleep) in servers {
        let input = ConnInput { kind: kind.into(), name: format!("ed live {kind}"), host: "127.0.0.1".into(), port: port.into(), user: "nx".into(), password: password.into(), save_password: true, database: db.into(), ..Default::default() };
        let rec = match records::normalize(&input, None, &[]) {
            Ok(mut r) => {
                if !password.is_empty() {
                    let _ = records::set_password(&mut r, password);
                }
                r
            }
            Err(e) => {
                println!("sql live {kind}: {}", e.message);
                continue;
            }
        };
        crate::app::with(|a| a.store.put("databases", &rec.id, &rec.to_json()));
        menu::refresh_state();
        let ok = menu::connect(&rec.id);
        let t = EditorTab::new(Some(rec.id.clone()), if kind == "postgres" { Some("shop".into()) } else { None }, "", Some(format!("Live {kind}")), None);
        menu::add_tab(t.clone(), true);
        let _ = t.schema();
        pause(1.0);
        let tables = t.schema().map(|s| s.tables.len()).unwrap_or(0);
        let probe = "SELECT * FROM v_customers c WHERE c.";
        let (n, _) = complete::exercise(&t, probe, probe.len());
        let (_, h1) = complete::exercise(&t, probe, probe.find("v_customers").unwrap_or(0) + 2);
        pause(1.0);
        let (_, h2) = complete::exercise(&t, probe, probe.find("v_customers").unwrap_or(0) + 2);
        // the timeout cancels a long statement
        t.st.borrow_mut().timeout = 1;
        unsafe { Rtext_editor_set_text(t.editor, cstr(sleep).as_ptr()) };
        let started = std::time::Instant::now();
        t.run(false);
        for _ in 0..80 {
            pause(0.1);
            if !t.st.borrow().running {
                break;
            }
        }
        let took = started.elapsed().as_millis();
        let log: Vec<String> = t.st.borrow().log.iter().map(|l| l.text.clone()).collect();
        // a transaction with two statements
        t.st.borrow_mut().timeout = 0;
        t.set_auto(false);
        unsafe { Rtext_editor_set_text(t.editor, cstr("SELECT 1;\nSELECT 2;").as_ptr()) };
        t.run(true);
        for _ in 0..50 {
            pause(0.1);
            if !t.st.borrow().running {
                break;
            }
        }
        let (tx, count, dirty) = (t.st.borrow().tx, t.st.borrow().tx_count, Tab::dirty(&*t));
        t.end_tx(false);
        println!("sql live {kind}: connected {ok}, {tables} tables, {n} proposals after c., tooltip {:?} / {:?}, sleep ended after {took} ms: {:?}, tx {tx} with {count} statements (dirty {dirty})", kit::one_line(&h1, 50), kit::one_line(&h2, 70), log.join(" | "));
        menu::remove_tab(&t.id);
        TABS.with(|m| m.borrow_mut().remove(&t.id));
        let id = rec.id.clone();
        kit::wait(move || manager::disconnect(&id));
        crate::app::with(|a| a.store.delete("databases", &rec.id));
        records::history_clear(&rec.id);
        menu::refresh_state();
    }
    pause(0.5);
}

fn fire(action: &str) {
    unsafe { Raction_fire(cstr(action).as_ptr(), R_INVALID_ID) };
}
