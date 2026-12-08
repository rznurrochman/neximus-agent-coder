//! The compare tab (item C of phase 2): structure compare (tables, columns, keys, indexes, foreign keys, checks,
//! views, routines, triggers, sequences) or data compare (two tables, row by row on the key) between any two
//! connections / databases / schemas. Differences are listed as a tree with a checkbox per item and shown side by
//! side; the ticked items become a sync script in the target's dialect, to review, open in the editor, run on the
//! target, or save as the next versioned migration. The configuration can be saved as a task. The engine is
//! src/sql/diff.rs.
pub mod migrations;
pub mod pick;

use super::grid::{Grid, Hooks};
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::Place;
use crate::views::sql::sqlcore::diff::{self, migrate, CompareCfg, DataCfg, DataResult, DataStats, Item, RowDiff, Schema, Status};
use crate::views::sql::sqlcore::{dialect::dialect, manager, records, tasks, Col, Ctx, Value};
use pick::{picker_xml, PlacePicker};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Most items listed with a checkbox (the rest stay ticked).
const MAX_ROWS: usize = 1500;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<CompareTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<CompareTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<CompareTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlc.compare", |t| t.compare());
    on("sqlc.stop", |t| t.stop());
    on("sqlc.script", |t| t.make_script());
    on("sqlc.edit", |t| t.open_in_editor());
    on("sqlc.run", |t| t.run_on_target());
    on("sqlc.migration", |t| t.save_migration());
    on("sqlc.migrations", |t| t.open_migrations());
    on("sqlc.task", |t| t.save_task());
    // the Sync tab with these places: preview, a backup, then apply (sql/ui/sync.rs)
    on("sqlc.sync", |t| {
        let cfg = t.config();
        let data = cfg.mode == "data";
        super::sync::open_from_compare(&cfg.source, &cfg.target, Some(cfg.table.as_str()).filter(|s| data && !s.is_empty()), Some(cfg.target_table.as_str()).filter(|s| data && !s.is_empty()), data);
    });
    on("sqlc.tasks", |_| super::backup::open_tasks());
    on("sqlc.swap", |t| t.swap());
    on("sqlc.all", |t| t.tick_all(true));
    on("sqlc.none", |t| t.tick_all(false));
    rt::on_arg("sqlc.show", |arg, _| {
        let Some((id, i)) = arg.split_once('|') else { return };
        if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
            t.show_item(i);
        }
    });
}

/// Asks for one line in a dialog (closes by itself in the self-test).
pub(crate) fn ask(title: &str, label: &str, value: &str) -> Option<String> {
    let body = kit::field(label, &format!(r#"<TextInput Name="sqlc.ask" Text="{}"/>"#, esc(value)));
    let out = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let r = kit::dialog(title, 440, &body, &[("ok", "OK", "primary")], "Cancel", |_| {}, move |_, c| {
        let v = kit::text_of(c, "sqlc.ask").trim().to_string();
        if v.is_empty() {
            return Step::Stay(Some("Type a name.".into()));
        }
        *o2.borrow_mut() = Some(v);
        Step::Close(1)
    });
    if r == 1 {
        out.borrow_mut().take()
    } else {
        None
    }
}

/// Saves a configuration as a task; the task store may not be built yet in this build.
pub(crate) fn save_task(kind: &str, name: &str, conn: &str, config: serde_json::Value) {
    let task = tasks::Task { id: records::uuid(), kind: kind.into(), name: name.into(), conn_id: conn.into(), config, ..Default::default() };
    match tasks::save(&task) {
        Ok(()) => crate::views::toast(&format!("Saved the task \"{name}\" (Saved tasks… runs or schedules it)")),
        Err(e) if e.status == 501 => crate::views::toast_error("Saved tasks are not available in this build yet."),
        Err(e) => crate::views::toast_error(&e.message),
    }
}

pub(crate) fn set_editor(scope: Rid, name: &str, text: &str) {
    let w = find(scope, name);
    if w != R_INVALID_ID {
        unsafe { Rtext_editor_set_text(w, cstr(text).as_ptr()) };
    }
}

#[derive(Default)]
struct St {
    mode: String,
    src: Option<Schema>,
    tgt: Option<Schema>,
    items: Vec<Item>,
    data: Option<DataResult>,
    /// the target as it was compared
    target: Place,
    target_table: String,
    script: Vec<String>,
    running: bool,
}

pub struct CompareTab {
    id: String,
    conn: String,
    root: Rid,
    src: Rc<PlacePicker>,
    tgt: Rc<PlacePicker>,
    grid: Rc<Grid>,
    st: RefCell<St>,
    cancel: Arc<AtomicBool>,
}

/// Opens the compare tab with this connection (and database / schema / table of ctx) on both sides; a table
/// starts a data compare.
pub fn open(conn: &str, ctx: &Ctx) {
    let t = CompareTab::new(conn, ctx);
    menu::add_tab(t, true);
}

impl CompareTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<CompareTab> {
        init_actions();
        let id = format!("compare-{}", records::uuid());
        let mode = if ctx.name.is_some() && matches!(ctx.kind.as_deref(), None | Some("table") | Some("view")) { "data" } else { "schema" };
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8">
    <Label Text="Compare" TextSize="16" Slot.VAlign="Center"/>
    {mode_combo}
    <Button Name="sqlc.go" Text="&#xf021; Compare" Style="Primary" OnClicked="sqlc.compare:{id}"/>
    <Button Name="sqlc.stopbtn" Text="&#xf04d; Stop" OnClicked="sqlc.stop:{id}" Enabled="false"/>
    <Button Text="Swap sides" OnClicked="sqlc.swap:{id}"/>
    <Button Text="Sync…" Tooltip="Preview, back up, then apply to the target (the Sync tab)" OnClicked="sqlc.sync:{id}"/>
    <Button Text="Save as task…" OnClicked="sqlc.task:{id}"/>
    <Button Text="Saved tasks…" OnClicked="sqlc.tasks:{id}"/>
    <Button Text="Migrations…" Tooltip="Versioned migrations of the target" OnClicked="sqlc.migrations:{id}"/>
  </WrapBox>
  <WrapBox Spacing="8">{src}{tgt}</WrapBox>
  <WrapBox Name="sqlc.sopts" Spacing="12"><Checkbox Name="sqlc.same" Text="List identical items too"/><Checkbox Name="sqlc.drops" Text="Tick what only the target has (drops)"/></WrapBox>
  <WrapBox Name="sqlc.dopts" Spacing="12"><Checkbox Name="sqlc.ins" Text="Insert missing rows" Checked="true"/><Checkbox Name="sqlc.upd" Text="Update different rows" Checked="true"/><Checkbox Name="sqlc.del" Text="Delete extra rows"/>
    <HBox Spacing="6"><Label Class="dim" Text="Rows at most (0 = all)" Slot.VAlign="Center"/><TextInput Name="sqlc.max" Text="0" Width="90"/></HBox></WrapBox>
  <Label Name="sqlc.status" Class="muted" Text="Pick the source and the target, then Compare. The script makes the TARGET like the source." Wrap="true" Selectable="true"/>
  <TabView Name="sqlc.views" MinHeight="460">
    <VBox Slot.Title="Differences" Spacing="6">
      <WrapBox Name="sqlc.tickbar" Spacing="8"><Button Text="Tick all" OnClicked="sqlc.all:{id}"/><Button Text="Tick none" OnClicked="sqlc.none:{id}"/><Label Class="muted" Text="Click an item to see both sides." Slot.VAlign="Center"/></WrapBox>
      <Splitter Orientation="Vertical" Slot.Fill="1" MinHeight="400">
        <VBox Slot.Fill="1">
          <ScrollBox Name="sqlc.listbox" Slot.Fill="1" MinHeight="150"><VBox Name="sqlc.list" Spacing="2" Slot.Padding="2"/></ScrollBox>
          <Custom Name="sqlc.grid" Clip="true" Slot.Fill="1" MinHeight="150" Visibility="Collapsed"/>
        </VBox>
        <Splitter Slot.Fill="1" MinPaneSize="120">
          <VBox Slot.Fill="1" Spacing="3"><Label Class="dim" Text="Source"/><TextEditor Name="sqlc.left" Language="SQL" ReadOnly="true" LineNumbers="false" Slot.Fill="1" MinHeight="120"/></VBox>
          <VBox Slot.Fill="1" Spacing="3"><Label Class="dim" Text="Target"/><TextEditor Name="sqlc.right" Language="SQL" ReadOnly="true" LineNumbers="false" Slot.Fill="1" MinHeight="120"/></VBox>
        </Splitter>
      </Splitter>
    </VBox>
    <VBox Slot.Title="Sync script" Spacing="6">
      <WrapBox Spacing="8"><Button Text="Make script from ticked items" OnClicked="sqlc.script:{id}"/><Button Text="Open in editor" OnClicked="sqlc.edit:{id}"/>
        <Button Name="sqlc.runbtn" Text="&#xf04b; Run on target" Class="danger" Style="Primary" OnClicked="sqlc.run:{id}"/><Button Text="Save as migration…" OnClicked="sqlc.migration:{id}"/></WrapBox>
      <TextEditor Name="sqlc.sql" Language="SQL" ReadOnly="true" Slot.Fill="1" MinHeight="340"/>
    </VBox>
  </TabView>
</VBox></ScrollBox></VBox>"#,
            mode_combo = kit::combo_xml("sqlc.mode", &["Structure", "Data (rows of a table)"], if mode == "data" { 1 } else { 0 }, ""),
            src = picker_xml("sqlc.src", "Source", true),
            tgt = picker_xml("sqlc.tgt", "Target (gets changed)", true),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let grid = Grid::new(find(root, "sqlc.grid"), Hooks::default());
        grid.set_empty_text("Compare to see the rows that differ.");
        let t = Rc::new(CompareTab { id: id.clone(), conn: conn.into(), root, src: PlacePicker::new(root, "sqlc.src"), tgt: PlacePicker::new(root, "sqlc.tgt"), grid, st: RefCell::new(St { mode: mode.into(), ..Default::default() }), cancel: Arc::new(AtomicBool::new(false)) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let tid = id.clone();
        kit::on_combo(find(root, "sqlc.mode"), move |i| {
            if let Some(t) = tab(&tid) {
                t.st.borrow_mut().mode = if i == 1 { "data".into() } else { "schema".into() };
                t.mode_changed();
            }
        });
        let tid = id.clone();
        t.src.on_change(move || {
            // the target follows the source's table when it has one of that name
            if let Some(t) = tab(&tid) {
                let name = t.src.table.borrow().clone();
                if !name.is_empty() && t.tgt.tables().contains(&name) {
                    t.tgt.select_table(&name);
                }
            }
        });
        t.src.start(conn, ctx);
        t.tgt.start(conn, ctx);
        t.mode_changed();
        t
    }

    fn w(&self, name: &str) -> Rid {
        find(self.root, name)
    }

    fn mode(&self) -> String {
        self.st.borrow().mode.clone()
    }

    fn mode_changed(&self) {
        let data = self.mode() == "data";
        ui::visible(self.w("sqlc.sopts"), !data);
        ui::visible(self.w("sqlc.dopts"), data);
        ui::visible(self.w("sqlc.tickbar"), !data);
        ui::visible(self.w("sqlc.listbox"), !data);
        ui::visible(self.w("sqlc.grid"), data);
        ui::visible(self.w("sqlc.src.tblf"), data);
        ui::visible(self.w("sqlc.tgt.tblf"), data);
        menu::tab_changed();
    }

    fn status(&self, text: &str) {
        ui::set_text(self.w("sqlc.status"), text);
    }

    fn busy(&self, on: bool) {
        self.st.borrow_mut().running = on;
        ui::set_attr(self.w("sqlc.go"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlc.stopbtn"), "Enabled", if on { "true" } else { "false" });
    }

    fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.status("Stopping…");
    }

    fn swap(&self) {
        let (s, t) = (self.src.place.borrow().clone(), self.tgt.place.borrow().clone());
        let (st, tt) = (self.src.table.borrow().clone(), self.tgt.table.borrow().clone());
        let ctx = |p: &Place, n: &str| Ctx { db: p.db.clone(), schema: p.schema.clone(), name: Some(n.to_string()).filter(|n| !n.is_empty()), ..Default::default() };
        self.src.start(&t.conn, &ctx(&t, &tt));
        self.tgt.start(&s.conn, &ctx(&s, &st));
    }

    /// The configuration, as a saved task keeps it.
    fn config(&self) -> CompareCfg {
        CompareCfg {
            mode: self.mode(),
            source: self.src.place.borrow().clone(),
            target: self.tgt.place.borrow().clone(),
            table: self.src.table.borrow().clone(),
            target_table: self.tgt.table.borrow().clone(),
            drops: kit::checked(self.root, "sqlc.drops"),
            insert: kit::checked(self.root, "sqlc.ins"),
            update: kit::checked(self.root, "sqlc.upd"),
            delete: kit::checked(self.root, "sqlc.del"),
            max_rows: kit::text_of(self.root, "sqlc.max").trim().parse::<u64>().unwrap_or(0),
            apply: false,
            migration: false,
        }
    }

    fn compare(&self) {
        if self.st.borrow().running {
            return;
        }
        let cfg = self.config();
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() || !menu::is_connected(&cfg.source.conn) || !menu::is_connected(&cfg.target.conn) {
            return self.status("Connect the source and the target first.");
        }
        if self.src.loading() || self.tgt.loading() {
            return self.status("The lists are still loading: try again in a moment.");
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        if cfg.mode == "data" {
            self.compare_data(cfg);
        } else {
            self.compare_schema(cfg);
        }
    }

    fn compare_schema(&self, cfg: CompareCfg) {
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        self.status("Reading both structures…");
        let same = kit::checked(self.root, "sqlc.same");
        std::thread::spawn(move || {
            let say = |text: String| {
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.status(&text);
                    }
                })
            };
            let r = diff::load_schema(&cfg.source, &cancel, &mut |s| say(format!("Source: {s}"))).and_then(|s| diff::load_schema(&cfg.target, &cancel, &mut |m| say(format!("Target: {m}"))).map(|t| (s, t)));
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                match r {
                    Ok((s, g)) => t.show_schema(s, g, same, cfg.drops),
                    Err(e) => t.status(&e.message),
                }
            });
        });
    }

    fn show_schema(&self, s: Schema, g: Schema, same: bool, drops: bool) {
        let items = diff::compare_schemas(&s, &g, same);
        let notes: Vec<String> = s.notes.iter().map(|n| format!("Source: {n}")).chain(g.notes.iter().map(|n| format!("Target: {n}"))).collect();
        let tops = items.iter().filter(|i| i.parent.is_none() && i.status != Status::Same).count();
        let count = |st: Status| items.iter().filter(|i| i.parent.is_none() && i.status == st).count();
        self.status(&format!(
            "{} · {} only in source, {} only in target, {} different{}{}",
            if tops == 0 { "The structures are the same.".to_string() } else { kit::plural(tops, "difference", "differences") },
            count(Status::OnlySource),
            count(Status::OnlyTarget),
            count(Status::Different),
            if s.kind().family() != g.kind().family() { format!(" · {} → {}: types are compared after mapping; views and routines are not compared", s.kind().label(), g.kind().label()) } else { String::new() },
            if notes.is_empty() { String::new() } else { format!("\n{}", notes.join("\n")) }
        ));
        let list = self.w("sqlc.list");
        ui::clear(list);
        let mut xml = String::new();
        for (i, it) in items.iter().enumerate().take(MAX_ROWS) {
            let indent = if it.parent.is_some() { 26 } else { 0 };
            let class = match it.status {
                Status::OnlySource => "good",
                Status::OnlyTarget => "bad",
                _ => "muted",
            };
            let ticked = it.status != Status::Same && (drops || it.status != Status::OnlyTarget);
            let info = if it.detail.is_empty() { it.status.label().to_string() } else { format!("{} · {}", it.status.label(), it.detail) };
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Spacer Width="{indent}"/><Checkbox Name="sqlc.ck{i}" Checked="{ticked}"/><Button Style="Flat" Text="{} {} {}" OnClicked="sqlc.show:{}|{i}"/><Label Class="{class}" Text="{}" Slot.VAlign="Center"/></WrapBox>"#,
                esc(it.status.mark()),
                esc(&it.kind),
                esc(&it.name),
                self.id,
                esc(&info)
            ));
        }
        if items.len() > MAX_ROWS {
            xml.push_str(&format!(r#"<Label Class="muted" Text="… and {} more (ticked)"/>"#, items.len() - MAX_ROWS));
        }
        if items.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="Nothing differs."/>"#);
        }
        ui::add_xml(list, &format!(r#"<VBox Spacing="2">{xml}</VBox>"#));
        // a table's box ticks or unticks its parts
        for (i, it) in items.iter().enumerate().take(MAX_ROWS) {
            if it.parent.is_some() {
                continue;
            }
            let children: Vec<usize> = items.iter().enumerate().filter(|(j, c)| c.parent == Some(i) && *j < MAX_ROWS).map(|(j, _)| j).collect();
            if children.is_empty() {
                continue;
            }
            let root = self.root;
            ui::on_check(find(root, &format!("sqlc.ck{i}")), move |on| {
                for &j in &children {
                    kit::set_checked(root, &format!("sqlc.ck{j}"), on);
                }
            });
        }
        {
            let mut st = self.st.borrow_mut();
            st.target = g.place.clone();
            st.items = items;
            st.src = Some(s);
            st.tgt = Some(g);
            st.data = None;
        }
        set_editor(self.root, "sqlc.left", "");
        set_editor(self.root, "sqlc.right", "");
        self.make_script();
        unsafe { Rtab_view_set_active(self.w("sqlc.views"), 0) };
    }

    fn ticks(&self) -> Vec<bool> {
        let st = self.st.borrow();
        st.items.iter().enumerate().map(|(i, it)| if i < MAX_ROWS { kit::checked(self.root, &format!("sqlc.ck{i}")) } else { it.status != Status::Same }).collect()
    }

    fn tick_all(&self, on: bool) {
        let n = self.st.borrow().items.len().min(MAX_ROWS);
        for i in 0..n {
            kit::set_checked(self.root, &format!("sqlc.ck{i}"), on);
        }
    }

    fn show_item(&self, i: usize) {
        let st = self.st.borrow();
        let Some(it) = st.items.get(i) else { return };
        let side = |t: &str| if t.is_empty() { format!("-- not in this {}", if it.parent.is_some() { "table" } else { "database" }) } else { t.to_string() };
        set_editor(self.root, "sqlc.left", &side(&it.source));
        set_editor(self.root, "sqlc.right", &side(&it.target));
    }

    fn compare_data(&self, cfg: CompareCfg) {
        if cfg.table.is_empty() || cfg.target_table.is_empty() {
            self.busy(false);
            return self.status("Pick a table on both sides.");
        }
        let dc = DataCfg { source: cfg.source.clone(), target: cfg.target.clone(), table: cfg.table.clone(), target_table: cfg.target_table.clone(), chunk: 2000, max_rows: cfg.max_rows, keep: 100_000 };
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        self.status("Reading both tables, ordered by the key…");
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let r = diff::compare_data(&dc, &cancel, &mut |s: &DataStats| {
                if last.elapsed().as_millis() > 200 {
                    last = std::time::Instant::now();
                    let (id, s) = (id.clone(), s.clone());
                    rt::post(move || {
                        if let Some(t) = tab(&id) {
                            t.status(&format!("Read {} source and {} target rows: {} same, {} different…", kit::count(s.read_source), kit::count(s.read_target), kit::count(s.same), kit::count(s.different)));
                        }
                    });
                }
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                match r {
                    Ok(r) => t.show_data(r, &dc),
                    Err(e) => t.status(&e.message),
                }
            });
        });
    }

    fn show_data(&self, r: DataResult, dc: &DataCfg) {
        let s = &r.stats;
        self.status(&format!(
            "{} same · {} different · {} only in source · {} only in target{}{}",
            kit::count(s.same),
            kit::count(s.different),
            kit::count(s.only_source),
            kit::count(s.only_target),
            if r.partial { " · stopped before the end: only the rows read so far, rows on one side only are not counted" } else { "" },
            if r.capped { format!(" · the script keeps the first {} differences", kit::count(r.diffs.len() as u64)) } else { String::new() }
        ));
        let mut cols = vec![Col { name: "status".into(), ..Default::default() }];
        cols.extend(r.key.iter().map(|&i| Col { name: r.columns[i].0.clone(), ..Default::default() }));
        for n in ["column", "source", "target"] {
            cols.push(Col { name: n.into(), ..Default::default() });
        }
        let t = |s: &str| Value::Text(s.to_string());
        let whole = |row: &[Value]| t(&kit::one_line(&row.iter().map(|v| v.cell_text()).collect::<Vec<_>>().join(", "), 300));
        let mut rows = Vec::new();
        for d in r.diffs.iter().take(5000) {
            match d {
                RowDiff::Insert(row) => {
                    let mut out = vec![t("+ only in source")];
                    out.extend(r.key.iter().map(|&i| row[i].clone()));
                    out.extend([t("(row)"), whole(row), Value::Null]);
                    rows.push(out);
                }
                RowDiff::Delete { key, row } => {
                    let mut out = vec![t("− only in target")];
                    out.extend(key.iter().cloned());
                    out.extend([t("(row)"), Value::Null, whole(row)]);
                    rows.push(out);
                }
                RowDiff::Update { key, cells } => {
                    for (ci, a, b) in cells {
                        let mut out = vec![t("≠ different")];
                        out.extend(key.iter().cloned());
                        out.extend([t(&r.columns[*ci].0), a.clone(), b.clone()]);
                        rows.push(out);
                    }
                }
            }
        }
        self.grid.set_data(cols, rows, None, false);
        self.grid.set_empty_text("The rows are the same.");
        {
            let mut st = self.st.borrow_mut();
            st.data = Some(r);
            st.target = dc.target.clone();
            st.target_table = dc.target_table.clone();
            st.items.clear();
            st.src = None;
            st.tgt = None;
        }
        self.make_script();
    }

    /// The script of what is ticked, into the script view.
    fn make_script(&self) {
        let ticks = self.ticks();
        let ins = kit::checked(self.root, "sqlc.ins");
        let upd = kit::checked(self.root, "sqlc.upd");
        let del = kit::checked(self.root, "sqlc.del");
        let (kind, ro, r) = {
            let st = self.st.borrow();
            let Ok(live) = manager::live(&st.target.conn) else { return };
            let r = if let Some(d) = &st.data {
                diff::data_script(dialect(live.kind), &st.target.ctx(&st.target_table), d, ins, upd, del)
            } else if let (Some(s), Some(g)) = (&st.src, &st.tgt) {
                diff::schema_script(s, g, &st.items, &ticks)
            } else {
                return;
            };
            (live.kind, live.read_only(), r)
        };
        let (text, list) = match r {
            Ok(list) => (if list.is_empty() { "-- nothing to change".to_string() } else { diff::script_text(kind, &list) }, list),
            Err(e) => (format!("-- the script could not be written: {}", e.message), Vec::new()),
        };
        set_editor(self.root, "sqlc.sql", &text);
        ui::set_attr(self.w("sqlc.runbtn"), "Enabled", if ro || list.iter().all(|s| s.starts_with("--")) { "false" } else { "true" });
        ui::set_attr(self.w("sqlc.runbtn"), "Tooltip", if ro { "The target connection is read-only" } else { "Runs the script on the target, after a confirmation" });
        self.st.borrow_mut().script = list;
    }

    fn script_text(&self) -> Option<String> {
        let st = self.st.borrow();
        let kind = manager::live(&st.target.conn).ok()?.kind;
        (!st.script.iter().all(|s| s.starts_with("--"))).then(|| diff::script_text(kind, &st.script))
    }

    fn open_in_editor(&self) {
        self.make_script();
        let Some(text) = self.script_text() else { return crate::views::toast("Nothing to change") };
        let target = self.st.borrow().target.clone();
        menu::open_editor(Some(target.conn.clone()), target.db.clone(), &format!("-- sync script (review before running)\n{text}\n"), Some("Sync script".into()), None);
    }

    fn run_on_target(&self) {
        self.make_script();
        let (target, data, statements) = {
            let st = self.st.borrow();
            (st.target.clone(), st.data.is_some(), st.script.iter().filter(|s| !s.starts_with("--")).cloned().collect::<Vec<_>>())
        };
        if statements.is_empty() {
            return crate::views::toast("Nothing to change");
        }
        let Ok(live) = manager::live(&target.conn) else { return crate::views::toast_error("The target is not connected.") };
        if live.read_only() {
            return crate::views::toast_error("The target connection is read-only.");
        }
        let name = menu::conn(&target.conn).map(|c| c.name).unwrap_or_default();
        let destructive = statements.iter().any(|s| {
            let u = s.trim_start().to_ascii_uppercase();
            u.starts_with("DROP") || u.starts_with("DELETE") || u.contains(" DROP ")
        });
        let prod = live.env() == "prod";
        let note = if data || live.dialect().ddl_transactional() { "It runs in one transaction: a failing statement rolls everything back." } else { "This database cannot roll back structure changes: what ran before a failing statement stays." };
        if !kit::confirm_statements("Run on target", &format!("These statements change {name}{}.", if prod { " (PRODUCTION)" } else { "" }), &statements, "Run", destructive || prod, note) {
            return;
        }
        let Some(text) = self.script_text() else { return };
        let (id, cancel, conn) = (self.id.clone(), self.cancel.clone(), target.conn.clone());
        cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        self.status("Running the script on the target…");
        kit::bg(
            move || diff::run_script(&target, &text, data, &cancel, &mut |_| {}),
            move |r| {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                match r {
                    Ok(n) => {
                        if !data {
                            menu::structure_changed(&conn);
                        }
                        t.status(&format!("{n} statements ran. Compare again to check."));
                        crate::views::toast("The target was synced");
                    }
                    Err(e) => {
                        t.status(&e.message);
                        kit::show_text("The script failed", &e.message);
                    }
                }
            },
        );
    }

    fn save_migration(&self) {
        self.make_script();
        let Some(text) = self.script_text() else { return crate::views::toast("Nothing to change") };
        let conn = self.st.borrow().target.conn.clone();
        let Some(desc) = ask("Save as migration", "What it does (the file name)", "sync") else { return };
        match migrate::save_new(&migrate::folder(&conn), &desc, &text) {
            Ok(f) => {
                crate::views::toast(&format!("Saved {}", f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                self.open_migrations();
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    fn open_migrations(&self) {
        let compared = self.st.borrow().target.clone();
        let p = if compared.conn.is_empty() { self.tgt.place.borrow().clone() } else { compared };
        if !p.conn.is_empty() {
            migrations::open(&p);
        }
    }

    fn save_task(&self) {
        let cfg = self.config();
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
            return crate::views::toast("Pick the source and the target first");
        }
        let default = if cfg.mode == "data" { format!("Compare {} rows", cfg.table) } else { "Compare structures".to_string() };
        let Some(name) = ask("Save as task", "Name of the task", &default) else { return };
        let body = r#"<Label Text="When the task runs:" Wrap="true"/><Checkbox Name="sqlc.tapply" Text="Run the sync script on the target"/><Checkbox Name="sqlc.tmig" Text="Save the script as the next migration of the target"/>"#;
        let picked = Rc::new(Cell::new((false, false)));
        let p2 = picked.clone();
        if kit::dialog("Save as task", 460, body, &[("ok", "Save", "primary")], "Cancel", |_| {}, move |_, c| {
            p2.set((kit::checked(c, "sqlc.tapply"), kit::checked(c, "sqlc.tmig")));
            Step::Close(1)
        }) != 1
        {
            return;
        }
        let (apply, migration) = picked.get();
        let cfg = CompareCfg { apply, migration, ..cfg };
        let conn = cfg.target.conn.clone();
        save_task("compare", &name, &conn, cfg.to_json());
    }
}

impl Tab for CompareTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "compare"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        if self.mode() == "data" {
            "Compare data".into()
        } else {
            "Compare".into()
        }
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        self.cancel.store(true, Ordering::SeqCst);
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (sqlui::selftest): compares the throwaway SQLite database with itself (structure with a
/// table and a column taken away from the target, and the rows of a table), writes both scripts and opens the
/// migrations tab.
pub fn selftest(conn: &str) {
    let t = CompareTab::new(conn, &Ctx::default());
    menu::add_tab(t.clone(), true);
    let place = Place { conn: conn.into(), db: None, schema: None };
    t.src.set_place(place.clone(), "customers");
    t.tgt.set_place(place.clone(), "customers");
    let p2 = place.clone();
    let r = kit::wait(move || {
        let c = AtomicBool::new(false);
        diff::load_schema(&p2, &c, &mut |_| {}).and_then(|s| diff::load_schema(&p2, &c, &mut |_| {}).map(|g| (s, g)))
    });
    match r {
        Ok((s, mut g)) => {
            g.tables.retain(|x| x.name != "orders");
            if let Some(c) = g.tables.iter_mut().find(|x| x.name == "customers") {
                c.columns.retain(|x| x.name != "note");
            }
            t.show_schema(s, g, true, false);
            t.show_item(0);
            if !t.st.borrow().script.iter().any(|s| s.contains("orders")) {
                eprintln!("sql selftest: compare: the script misses the orders table");
            }
        }
        Err(e) => eprintln!("sql selftest: compare: {}", e.message),
    }
    let dc = DataCfg { source: place.clone(), target: place.clone(), table: "customers".into(), target_table: "customers".into(), chunk: 100, max_rows: 0, keep: 100 };
    let d2 = dc.clone();
    match kit::wait(move || diff::compare_data(&d2, &AtomicBool::new(false), &mut |_| {})) {
        Ok(r) => {
            t.st.borrow_mut().mode = "data".into();
            t.mode_changed();
            if r.stats.same != 2 {
                eprintln!("sql selftest: data compare: {:?}", r.stats);
            }
            t.show_data(r, &dc);
        }
        Err(e) => eprintln!("sql selftest: data compare: {}", e.message),
    }
    migrations::open(&place);
}
