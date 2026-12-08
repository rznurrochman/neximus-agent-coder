//! The table tab of the SQL menu (legacy/public/js/sql-table.js): Data (browse, filter, sort and edit rows),
//! Structure (columns, keys, indexes and foreign keys through a form; also "new table") and DDL. Views get Data and
//! DDL; other objects get DDL only. The data view filters per column on the server (the funnels of the grid's
//! headers become a WHERE in the connection's dialect, ANDed with the condition typed), sorts by several columns
//! (ORDER BY), remembers the column layout of each table, and has a value panel, charts, export and import.
use super::grid::valuepanel::ValuePanel;
use super::grid::rowops::{self, RunReq};
use super::grid::{Editable, Grid, Hooks};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::common::FK_ACTIONS;
use crate::views::sql::sqlcore::filter::{self, ColPrefs, Cond};
use crate::views::sql::sqlcore::{manager, records, ColumnInfo, Ctx, FkInfo, IndexInfo, Kind, OrderBy, TableData, TableInfo};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const PAGE_SIZES: [usize; 5] = [100, 200, 500, 1000, 5000];

#[derive(Default)]
struct St {
    ctx: Ctx,
    kind: String,
    create: bool,
    extra: Ctx,
    title: String,
    view: String,
    data: Option<TableData>,
    where_: String,
    order: Vec<OrderBy>,
    limit: usize,
    loading: bool,
    count: Option<i64>,
    error: Option<String>,
    info: Option<TableInfo>,
    spec: Option<TableInfo>,
    ddl: Option<String>,
    visible: bool,
    data_built: bool,
    /// the column filters of the grid (the WHERE they make is ANDed with where_)
    filters: Vec<Cond>,
    panel_on: bool,
}

pub struct TableTab {
    id: String,
    conn: String,
    root: Rid,
    grid: Rc<Grid>,
    st: RefCell<St>,
    panel: RefCell<Option<Rc<ValuePanel>>>,
}

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<TableTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<TableTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<TableTab>, &str)| {
        rt::on_arg(name, move |arg, _| {
            let (id, rest) = arg.split_once('|').unwrap_or((arg, ""));
            if let Some(t) = tab(id) {
                f(&t, rest);
            }
        });
    };
    bind("sqlt.view", |t, v| t.open(v));
    bind("sqlt.connect", |t, _| {
        if menu::connect(&t.conn) {
            let v = t.st.borrow().view.clone();
            t.open(&v);
        }
    });
    bind("sqlt.apply", |t, _| {
        let w = kit::text_of(t.root, "sqlt.where");
        t.st.borrow_mut().where_ = w;
        t.load(false);
    });
    bind("sqlt.refresh", |t, _| t.load(false));
    bind("sqlt.more", |t, _| t.load(true));
    bind("sqlt.clear", |t, _| {
        t.st.borrow_mut().where_.clear();
        t.st.borrow_mut().filters.clear();
        t.grid.set_filters(Vec::new());
        kit::set_text_of(t.root, "sqlt.where", "");
        t.load(false);
    });
    bind("sqlt.unfilter", |t, i| {
        let i: usize = i.parse().unwrap_or(usize::MAX);
        let column = t.st.borrow().filters.get(i).map(|f| f.column.clone());
        if let Some(c) = column {
            t.grid.put_filter(&c, None);
        }
    });
    bind("sqlt.clearf", |t, _| t.grid.clear_filters());
    bind("sqlt.columns", |t, _| t.grid.columns_dialog());
    bind("sqlt.panel", |t, _| t.toggle_panel());
    bind("sqlt.chart", |t, _| {
        let title = t.st.borrow().title.clone();
        let (cols, rows) = t.grid.shown_table();
        super::chart::open(&title, cols, rows);
    });
    bind("sqlt.count", |t, _| t.count());
    bind("sqlt.read", |t, _| t.set_mode(false));
    bind("sqlt.edit", |t, _| t.set_mode(true));
    bind("sqlt.add", |t, _| t.grid.add_row(false));
    bind("sqlt.dup", |t, _| t.grid.add_row(true));
    bind("sqlt.del", |t, _| t.grid.delete_selected());
    bind("sqlt.discard", |t, _| t.grid.discard());
    bind("sqlt.preview", |t, _| t.preview());
    bind("sqlt.save", |t, _| t.save_edits());
    bind("sqlt.sql", |t, _| {
        let (sql, db) = (t.st.borrow().data.as_ref().map(|d| d.sql.clone()).unwrap_or_default(), t.st.borrow().ctx.db.clone());
        menu::open_editor(Some(t.conn.clone()), db, &format!("{sql};\n"), None, None);
    });
    bind("sqlt.export", |t, _| {
        let where_ = match t.where_sql() {
            Ok(w) => w,
            Err(e) => return crate::views::toast_error(&e),
        };
        let s = t.st.borrow();
        let src = crate::views::sql::sqlcore::transfer::Source { table: Some(s.ctx.clone()), where_, order_by: s.order.clone(), ..Default::default() };
        let (db, name) = (s.ctx.db.clone(), s.ctx.name_str().to_string());
        drop(s);
        let selected = t.grid.selection().filter(|(rows, _)| *rows > 1).map(|_| t.grid.selected_rows(false));
        super::tools::export_dialog_ex(&t.conn, db, src, &name, selected);
    });
    bind("sqlt.import", |t, _| {
        let s = t.st.borrow();
        let cols: Vec<(String, String)> = s.data.as_ref().map(|d| d.meta.iter().filter(|m| m.generated.is_none()).map(|m| (m.name.clone(), m.type_.clone())).collect()).unwrap_or_default();
        let ctx = s.ctx.clone();
        drop(s);
        let id = t.id.clone();
        super::tools::import_dialog(&t.conn, ctx, cols, move || {
            if let Some(t) = tab(&id) {
                t.load(false);
            }
        });
    });
    // structure
    bind("sqlt.addcol", |t, _| t.edit_spec(|s, meta_types| s.columns.push(ColumnInfo { type_: meta_types.iter().find(|x| x.to_lowercase().contains("char") || x.to_lowercase().contains("text")).or(meta_types.first()).map(|x| x.to_string()).unwrap_or_default(), nullable: true, ..Default::default() })));
    bind("sqlt.addidx", |t, _| {
        t.edit_spec(|s, _| {
            let n = format!("{}_{}_idx", if s.name.is_empty() { "table" } else { &s.name }, s.indexes.len() + 1);
            s.indexes.push(IndexInfo { name: n, ..Default::default() });
        })
    });
    bind("sqlt.addfk", |t, _| {
        t.edit_spec(|s, _| {
            let n = format!("{}_{}_fk", if s.name.is_empty() { "table" } else { &s.name }, s.foreign_keys.len() + 1);
            s.foreign_keys.push(FkInfo { name: n, on_update: "NO ACTION".into(), on_delete: "NO ACTION".into(), ..Default::default() });
        })
    });
    bind("sqlt.delcol", |t, i| {
        let i: usize = i.parse().unwrap_or(usize::MAX);
        t.edit_spec(move |s, _| {
            if i < s.columns.len() {
                s.columns.remove(i);
            }
        })
    });
    bind("sqlt.delidx", |t, i| {
        let i: usize = i.parse().unwrap_or(usize::MAX);
        t.edit_spec(move |s, _| {
            if i < s.indexes.len() {
                s.indexes.remove(i);
            }
        })
    });
    bind("sqlt.delfk", |t, i| {
        let i: usize = i.parse().unwrap_or(usize::MAX);
        t.edit_spec(move |s, _| {
            if i < s.foreign_keys.len() {
                s.foreign_keys.remove(i);
            }
        })
    });
    bind("sqlt.showsql", |t, _| t.save_structure(false));
    bind("sqlt.savestruct", |t, _| t.save_structure(true));
    bind("sqlt.reset", |t, _| {
        t.st.borrow_mut().spec = None;
        t.open_structure();
    });
    // DDL
    bind("sqlt.copyddl", |t, _| {
        if let Some(d) = t.st.borrow().ddl.clone() {
            ui::clipboard_set(&d);
            crate::views::toast("Copied");
        }
    });
    bind("sqlt.editddl", |t, _| {
        let (ddl, db) = (t.st.borrow().ddl.clone(), t.st.borrow().ctx.db.clone());
        if let Some(d) = ddl {
            menu::open_editor(Some(t.conn.clone()), db, &format!("{d}\n"), None, None);
        }
    });
    bind("sqlt.refreshddl", |t, _| {
        t.st.borrow_mut().ddl = None;
        t.open_ddl();
    });
}

impl TableTab {
    pub fn new(conn: &str, ctx: Ctx, kind: &str, view: Option<&str>, create: bool, extra: Ctx) -> Rc<TableTab> {
        init_actions();
        let id = format!("tab-{}", records::uuid());
        let view = view.map(String::from).unwrap_or_else(|| if create { "structure".into() } else if kind == "table" || kind == "view" { "data".into() } else { "ddl".into() });
        let views: Vec<(&str, &str)> = if create { vec![("structure", "Structure")] } else if kind == "table" { vec![("data", "Data"), ("structure", "Structure"), ("ddl", "DDL")] } else if kind == "view" { vec![("data", "Data"), ("ddl", "DDL")] } else { vec![("ddl", "DDL")] };
        let c = menu::conn(conn);
        let place = [ctx.db.clone(), ctx.schema.clone()].into_iter().flatten().collect::<Vec<_>>().join(".");
        let title = if create { "New table".to_string() } else { ctx.name_str().to_string() };
        let buttons: String = views.iter().map(|(k, l)| format!(r#"<Button Name="sqlt.v-{k}" Text="{l}" Style="Flat" OnClicked="sqlt.view:{id}|{k}"/>"#)).collect();
        let limits: Vec<String> = PAGE_SIZES.iter().map(|l| l.to_string()).collect();
        let xml = format!(
            r#"<VBox Spacing="0">
  <WrapBox Spacing="8" Slot.Padding="8,6">
    <Label Text="●" Color="{color}" Slot.VAlign="Center"/>
    <Label Name="sqlt.title" Text="{title}" TextSize="15" Slot.VAlign="Center"/>
    <Label Class="muted" Text="{sub}" Slot.VAlign="Center"/>
    <HBox Spacing="2">{buttons}</HBox>
  </WrapBox>
  <Switcher Name="sqlt.views" Index="0" Slot.Fill="1">
    <VBox Spacing="4">
      <WrapBox Spacing="6" Slot.Padding="8,2">
        <Label Class="muted" Text="WHERE" Slot.VAlign="Center"/>
        <TextInput Name="sqlt.where" Placeholder="a condition, e.g.  status = 'paid' AND total > 100   (Enter applies it)" Width="420"/>
        <Button Text="Apply" OnClicked="sqlt.apply:{id}"/>
        <Button Text="Refresh" Tooltip="Load the rows again" OnClicked="sqlt.refresh:{id}"/>
        <Label Class="dim" Text="Rows" Slot.VAlign="Center"/>{limit}
        <Button Text="Columns…" Tooltip="Show, hide, order and pin columns" OnClicked="sqlt.columns:{id}"/>
        <Button Name="sqlt.panelbtn" Text="Value" Tooltip="Show the selected cell in full beside the grid" OnClicked="sqlt.panel:{id}"/>
        <Button Text="Chart" Tooltip="A chart of the rows shown" OnClicked="sqlt.chart:{id}"/>
        <HBox Name="sqlt.pickbtn"/>
      </WrapBox>
      <WrapBox Name="sqlt.fbar" Spacing="4" Slot.Padding="8,0" Visibility="Collapsed"/>
      <VBox Name="sqlt.pickbar" Slot.Padding="8,0" Visibility="Collapsed"/>
      <Splitter Name="sqlt.split" Slot.Fill="1"><Custom Name="sqlt.grid" Clip="true" Slot.Fill="3"/><VBox Name="sqlt.vp" Spacing="0" Visibility="Collapsed" Slot.Fill="1"/></Splitter>
      <WrapBox Spacing="4" Slot.Padding="6,2,6,6">
        <Label Name="sqlt.info" Class="muted" Text="Loading..." Slot.VAlign="Center" Selectable="true"/>
        <Button Name="sqlt.more" Text="Load more" OnClicked="sqlt.more:{id}"/>
        <Button Name="sqlt.count" Text="Count" Tooltip="Count the rows that match the filter" OnClicked="sqlt.count:{id}"/>
        <Button Name="sqlt.clear" Text="Clear filter" OnClicked="sqlt.clear:{id}"/>
        <HBox Name="sqlt.mode" Spacing="0"><Button Name="sqlt.read" Text="Read only" OnClicked="sqlt.read:{id}"/><Button Name="sqlt.edit" Text="Edit" OnClicked="sqlt.edit:{id}"/></HBox>
        <HBox Name="sqlt.editbar" Spacing="4">
          <Button Text="+ Row" OnClicked="sqlt.add:{id}"/>
          <Button Text="Duplicate" Tooltip="Add a copy of the selected row" OnClicked="sqlt.dup:{id}"/>
          <Button Text="Delete" Class="danger" Tooltip="Delete the selected rows (Ctrl+Del)" OnClicked="sqlt.del:{id}"/>
          <Button Name="sqlt.preview" Text="SQL" Tooltip="Show the statements Save will run" OnClicked="sqlt.preview:{id}"/>
          <Button Name="sqlt.save" Text="Save" Style="Primary" OnClicked="sqlt.save:{id}"/>
          <Button Name="sqlt.discard" Text="Cancel" OnClicked="sqlt.discard:{id}"/>
        </HBox>
        <Label Name="sqlt.why" Class="muted" Text="" Slot.VAlign="Center"/>
        <Button Text="SQL editor" Tooltip="Open this query in an editor tab" OnClicked="sqlt.sql:{id}"/>
        <Button Text="Export" OnClicked="sqlt.export:{id}"/>
        <Button Name="sqlt.import" Text="Import…" Tooltip="Rows from a CSV, Excel or JSON file, or a SQL script" OnClicked="sqlt.import:{id}"/>
      </WrapBox>
    </VBox>
    <ScrollBox><VBox Name="sqlt.struct" Spacing="8" Slot.Padding="12"/></ScrollBox>
    <VBox Spacing="4">
      <WrapBox Spacing="6" Slot.Padding="8,2"><Label Name="sqlt.ddlnote" Class="muted" Text="The statement that creates this {kind}" Slot.VAlign="Center"/><Button Text="Copy" OnClicked="sqlt.copyddl:{id}"/><Button Text="Open in SQL editor" OnClicked="sqlt.editddl:{id}"/><Button Text="Refresh" OnClicked="sqlt.refreshddl:{id}"/></WrapBox>
      <TextEditor Name="sqlt.ddl" Language="SQL" ReadOnly="true" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="13" Slot.Fill="1"/>
    </VBox>
    <VBox Name="sqlt.offline" Spacing="8"/>
  </Switcher>
</VBox>"#,
            color = esc(&c.as_ref().map(|c| c.color.clone()).unwrap_or_else(|| "#94a3b8".into())),
            title = esc(&title),
            sub = esc(&format!("{kind}{} · {}", if place.is_empty() { String::new() } else { format!(" in {place}") }, c.map(|c| c.name).unwrap_or_default())),
            limit = kit::combo_xml("sqlt.limit", &limits.iter().map(|s| s.as_str()).collect::<Vec<_>>(), 1, r#"Width="90""#),
        );
        let root = widget_from_xml(&xml);
        let ids: Vec<String> = (0..11).map(|_| id.clone()).collect();
        let hooks = Hooks {
            on_sorts: Some(Box::new({
                let tid = ids[0].clone();
                move |keys| {
                    if let Some(t) = tab(&tid) {
                        t.st.borrow_mut().order = keys.into_iter().map(|(column, desc)| OrderBy { column, desc }).collect();
                        t.load(false);
                    }
                }
            })),
            on_filter: Some(Box::new({
                let tid = ids[1].clone();
                move |filters| {
                    if let Some(t) = tab(&tid) {
                        t.st.borrow_mut().filters = filters;
                        t.load(false);
                    }
                }
            })),
            on_layout: Some(Box::new({
                let tid = ids[2].clone();
                move |prefs| {
                    if let Some(t) = tab(&tid) {
                        t.save_prefs(&prefs);
                    }
                }
            })),
            on_changes: Some(Box::new({
                let tid = ids[3].clone();
                move || {
                    if let Some(t) = tab(&tid) {
                        t.render_foot();
                        t.refresh_panel();
                    }
                }
            })),
            on_select: Some(Box::new({
                let tid = ids[4].clone();
                move || {
                    if let Some(t) = tab(&tid) {
                        t.render_foot();
                        t.refresh_panel();
                    }
                }
            })),
            on_save: Some(Box::new({
                let tid = ids[5].clone();
                move || {
                    if let Some(t) = tab(&tid) {
                        t.save_edits();
                    }
                }
            })),
            on_generate: Some(Box::new({
                let tid = ids[6].clone();
                move |what, columns, rows| {
                    if let Some(t) = tab(&tid) {
                        let (ctx, key) = (t.st.borrow().ctx.clone(), t.st.borrow().data.as_ref().and_then(|d| d.key.clone()));
                        super::gensql::rows_sql(&t.conn, Some(ctx), columns, rows, key, what);
                    }
                }
            })),
            on_export: Some(Box::new({
                let tid = ids[7].clone();
                move |columns, rows| {
                    if let Some(t) = tab(&tid) {
                        let ctx = t.st.borrow().ctx.clone();
                        let name = ctx.name_str().to_string();
                        super::tools::export_rows_dialog(Some(&t.conn), Some(ctx), columns, rows, &name);
                    }
                }
            })),
            on_panel: Some(Box::new({
                let tid = ids[8].clone();
                move || {
                    if let Some(t) = tab(&tid) {
                        t.toggle_panel();
                    }
                }
            })),
            // the row form's Save, the Select mode's Delete and Duplicate: confirmed, run, then the rows again
            on_run: Some(Box::new({
                let tid = ids[9].clone();
                move |req: &RunReq| {
                    let Some(t) = tab(&tid) else { return false };
                    let ctx = t.st.borrow().ctx.clone();
                    let tid2 = tid.clone();
                    rowops::run_changes(&t.conn, &ctx, req, move || {
                        if let Some(t) = tab(&tid2) {
                            t.grid.discard();
                            t.load(false);
                        }
                    })
                }
            })),
            source: Some(Box::new({
                let tid = ids[10].clone();
                move || match tab(&tid) {
                    Some(t) => (Some(t.conn.clone()), Some(t.st.borrow().ctx.clone())),
                    None => (None, None),
                }
            })),
            ..Default::default()
        };
        let grid = Grid::new(find(root, "sqlt.grid"), hooks);
        rowops::attach(&grid, find(root, "sqlt.pickbtn"), find(root, "sqlt.pickbar"));
        let t = Rc::new(TableTab { id: id.clone(), conn: conn.into(), root, grid, st: RefCell::new(St { ctx, kind: kind.into(), create, extra, title, view: view.clone(), limit: 200, ..Default::default() }), panel: RefCell::new(None) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        t.grid.set_layout(t.load_prefs());
        let tid = id.clone();
        ui::on_text_committed(find(root, "sqlt.where"), move |w| {
            if let Some(t) = tab(&tid) {
                t.st.borrow_mut().where_ = w;
                t.load(false);
            }
        });
        let tid = id.clone();
        kit::on_combo(find(root, "sqlt.limit"), move |i| {
            if let Some(t) = tab(&tid) {
                t.st.borrow_mut().limit = PAGE_SIZES[i.clamp(0, 4) as usize];
                t.load(false);
            }
        });
        t
    }

    pub fn ctx(&self) -> Ctx {
        self.st.borrow().ctx.clone()
    }

    /// The data grid (the screenshot hook of selftest.rs).
    pub fn grid(&self) -> Rc<Grid> {
        self.grid.clone()
    }

    pub fn creating(&self) -> bool {
        self.st.borrow().create
    }

    /// The same object is not opened twice.
    pub fn matches(&self, conn: &str, ctx: &Ctx, kind: &str) -> bool {
        let s = self.st.borrow();
        !s.create && self.conn == conn && s.kind == kind && s.ctx.name == ctx.name && s.ctx.db_str() == ctx.db_str() && s.ctx.schema_str() == ctx.schema_str()
    }

    pub fn show_view(&self, view: &str) {
        self.open(view);
    }

    fn meta_kind(&self) -> Kind {
        menu::meta(&self.conn).map(|m| m.kind).unwrap_or(Kind::Mysql)
    }

    fn open(&self, view: &str) {
        self.st.borrow_mut().view = view.to_string();
        for v in ["data", "structure", "ddl"] {
            let b = find(self.root, &format!("sqlt.v-{v}"));
            if b != R_INVALID_ID {
                ui::set_attr(b, "Style", if v == view { "Primary" } else { "Flat" });
            }
        }
        let sw = find(self.root, "sqlt.views");
        if !menu::is_connected(&self.conn) {
            let host = find(self.root, "sqlt.offline");
            ui::clear(host);
            let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_else(|| "This connection".into());
            ui::add_xml(host, &format!(r#"<VBox Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"><Label Text="{}" TextSize="15" Slot.HAlign="Center"/><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqlt.connect:{}" Slot.HAlign="Center"/></VBox>"#, esc(&name), self.id));
            unsafe { Rswitcher_set_index(sw, 3) };
            self.st.borrow_mut().data_built = false;
            return;
        }
        match view {
            "data" => {
                unsafe { Rswitcher_set_index(sw, 0) };
                if !self.st.borrow().data_built {
                    self.st.borrow_mut().data_built = true;
                    self.load(false);
                }
            }
            "structure" => {
                unsafe { Rswitcher_set_index(sw, 1) };
                self.open_structure();
            }
            _ => {
                unsafe { Rswitcher_set_index(sw, 2) };
                self.open_ddl();
            }
        }
    }

    // ========== Data ==========

    fn guard_changes(&self) -> bool {
        self.grid.change_count() == 0 || kit::confirm_statements("Unsaved changes", "The grid has changes that are not saved. Loading the rows again discards them.", &["-- the staged changes are lost".to_string()], "Discard and load", true, "")
    }

    fn load(&self, append: bool) {
        if self.st.borrow().loading {
            return;
        }
        if !append && !self.guard_changes() {
            return;
        }
        let where_ = match self.where_sql() {
            Ok(w) => w,
            Err(e) => {
                self.st.borrow_mut().error = Some(e);
                self.render_foot();
                return;
            }
        };
        let (ctx, order, limit, offset) = {
            let mut s = self.st.borrow_mut();
            s.loading = true;
            (s.ctx.clone(), s.order.clone(), s.limit, if append { s.data.as_ref().map(|d| d.rows.len()).unwrap_or(0) } else { 0 })
        };
        self.render_filters();
        self.render_foot();
        let (conn, tid) = (self.conn.clone(), self.id.clone());
        kit::bg(
            move || manager::table_data(&conn, &ctx, &where_, &order, limit, offset),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                t.st.borrow_mut().loading = false;
                match r {
                    Ok(data) => {
                        if append {
                            let mut s = t.st.borrow_mut();
                            if let Some(d) = s.data.as_mut() {
                                d.rows.extend(data.rows.clone());
                                d.more = data.more;
                            }
                            drop(s);
                            t.grid.append(data.rows);
                        } else {
                            let ro = menu::conn(&t.conn).is_some_and(|c| c.read_only);
                            let editable = data.key.clone().filter(|_| !ro).map(|key| Editable { key, readonly: data.meta.iter().filter(|m| m.generated.is_some()).map(|m| m.name.clone()).collect(), meta: data.meta.clone() });
                            t.grid.set_data(data.columns.clone(), data.rows.clone(), editable, true);
                            let (order, filters) = (t.st.borrow().order.clone(), t.st.borrow().filters.clone());
                            t.grid.set_sorts(&order.iter().map(|o| (o.column.clone(), o.desc)).collect::<Vec<_>>());
                            t.grid.set_filters(filters);
                            let mut s = t.st.borrow_mut();
                            s.data = Some(data);
                            s.count = None;
                        }
                        t.st.borrow_mut().error = None;
                    }
                    Err(e) => {
                        t.st.borrow_mut().error = Some(e.message);
                        if !append && t.st.borrow().data.is_none() {
                            t.grid.set_data(Vec::new(), Vec::new(), None, false);
                        }
                    }
                }
                t.render_foot();
            },
        );
    }

    fn render_foot(&self) {
        let r = self.root;
        let s = self.st.borrow();
        let g = &self.grid;
        let info = find(r, "sqlt.info");
        let err = s.error.clone();
        ui::visible(find(r, "sqlt.clear"), err.is_some());
        if let Some(e) = &err {
            ui::set_attr(info, "Class", "bad");
            ui::set_text(info, e);
            for n in ["sqlt.more", "sqlt.count", "sqlt.mode", "sqlt.editbar", "sqlt.why"] {
                ui::visible(find(r, n), false);
            }
            return;
        }
        ui::set_attr(info, "Class", "muted");
        let Some(d) = s.data.as_ref() else {
            ui::set_text(info, "\u{f110}  Loading…");
            return;
        };
        let sel = g.selection().filter(|(a, b)| a * b > 1).map(|(a, b)| format!(" · {a} × {b} selected")).unwrap_or_default();
        ui::set_text(info, &format!("{}{}{}{}{sel}", if s.loading { "Loading... " } else { "" }, kit::plural(g.loaded(), "row", "rows"), if d.more { " loaded" } else { "" }, s.count.map(|c| format!(" of {}", kit::count(c.max(0) as u64))).unwrap_or_default()));
        ui::visible(find(r, "sqlt.more"), d.more);
        ui::visible(find(r, "sqlt.count"), s.count.is_none());
        let ro = menu::conn(&self.conn).is_some_and(|c| c.read_only);
        let why = if ro { "read-only connection" } else if d.kind != "table" { "a view" } else if d.key.is_none() { "no primary key or unique index, so rows cannot be told apart" } else { "" };
        ui::visible(find(r, "sqlt.mode"), g.editable());
        ui::set_attr(find(r, "sqlt.read"), "Style", if g.writing() { "Default" } else { "Primary" });
        ui::set_attr(find(r, "sqlt.edit"), "Style", if g.writing() { "Primary" } else { "Default" });
        ui::visible(find(r, "sqlt.editbar"), g.editable() && g.writing());
        let n = g.change_count();
        for b in ["sqlt.preview", "sqlt.save", "sqlt.discard"] {
            unsafe { Rwidget_set_enabled(find(r, b), (n > 0) as i32) };
        }
        ui::set_text(find(r, "sqlt.save"), &if n > 0 { format!("Save ({n})") } else { "Save".into() });
        let w = find(r, "sqlt.why");
        ui::set_text(w, &format!("not editable: {why}"));
        ui::visible(w, !g.editable() && !why.is_empty());
        ui::visible(find(r, "sqlt.import"), d.kind == "table" && !ro);
    }

    fn count(&self) {
        let where_ = match self.where_sql() {
            Ok(w) => w,
            Err(e) => return crate::views::toast_error(&e),
        };
        let ctx = self.st.borrow().ctx.clone();
        let conn = self.conn.clone();
        match kit::wait(move || manager::table_count(&conn, &ctx, &where_)) {
            Ok(n) => {
                self.st.borrow_mut().count = Some(n);
                self.render_foot();
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    fn set_mode(&self, edit: bool) {
        if !self.grid.set_writing(edit) {
            crate::views::toast_error(&format!("Save or cancel the {} first.", kit::plural(self.grid.change_count(), "staged change", "staged changes")));
        }
        self.render_foot();
    }

    /// The WHERE of the data view: what was typed, and the column filters in the connection's dialect.
    fn where_sql(&self) -> Result<String, String> {
        let (typed, filters) = (self.st.borrow().where_.clone(), self.st.borrow().filters.clone());
        if filters.is_empty() {
            return Ok(typed);
        }
        let live = manager::live(&self.conn).map_err(|e| e.message)?;
        let cats: HashMap<String, crate::views::sql::sqlcore::Cat> = self.grid.columns().into_iter().map(|c| (c.name, c.cat)).collect();
        let f = filter::to_sql(live.dialect(), &filters, &|c: &str| cats.get(c).copied().unwrap_or_default()).map_err(|e| e.message)?;
        Ok(filter::combine(&typed, &f))
    }

    /// The chips of the column filters above the grid.
    fn render_filters(&self) {
        let bar = find(self.root, "sqlt.fbar");
        ui::clear(bar);
        let filters = self.st.borrow().filters.clone();
        ui::visible(bar, !filters.is_empty());
        if filters.is_empty() {
            return;
        }
        let mut x = String::from(r#"<Label Class="dim" Text="Filters" Slot.VAlign="Center"/>"#);
        for (i, f) in filters.iter().enumerate() {
            x.push_str(&format!(r#"<Button Text="{} ✕" Style="Flat" Class="tag" Tooltip="Remove this filter" OnClicked="sqlt.unfilter:{}|{i}"/>"#, esc(&kit::one_line(&f.describe(), 60)), self.id));
        }
        if filters.len() > 1 {
            x.push_str(&format!(r#"<Button Text="Remove all" Style="Flat" OnClicked="sqlt.clearf:{}"/>"#, self.id));
        }
        ui::add_xml(bar, &format!(r#"<WrapBox Spacing="4">{x}</WrapBox>"#));
    }

    fn prefs_key(&self) -> String {
        let s = self.st.borrow();
        format!("sql.columns.{}.{}.{}.{}", self.conn, s.ctx.db_str(), s.ctx.schema_str(), s.ctx.name_str())
    }

    fn load_prefs(&self) -> ColPrefs {
        let key = self.prefs_key();
        crate::app::with(|a| a.store.setting(&key)).map(|v| ColPrefs::from_json(&v)).unwrap_or_default()
    }

    fn save_prefs(&self, prefs: &ColPrefs) {
        if self.st.borrow().create {
            return;
        }
        let key = self.prefs_key();
        let v = if prefs.is_empty() { serde_json::Value::Null } else { prefs.to_json() };
        crate::app::with(|a| a.store.set_setting(&key, &v));
    }

    /// Shows or hides the value panel (built the first time).
    fn toggle_panel(&self) {
        let on = !self.st.borrow().panel_on;
        self.st.borrow_mut().panel_on = on;
        let host = find(self.root, "sqlt.vp");
        if on && self.panel.borrow().is_none() {
            *self.panel.borrow_mut() = Some(ValuePanel::new(host, self.grid.clone()));
        }
        if let Some(p) = self.panel.borrow().as_ref() {
            p.set_shown(on);
        }
        ui::visible(host, on);
        ui::set_attr(find(self.root, "sqlt.panelbtn"), "Style", if on { "Primary" } else { "Default" });
    }

    fn refresh_panel(&self) {
        let p = self.panel.borrow().clone();
        if let Some(p) = p {
            p.refresh();
        }
    }

    fn preview(&self) {
        let (conn, ctx, changes) = (self.conn.clone(), self.st.borrow().ctx.clone(), self.grid.changes());
        match kit::wait(move || manager::preview_edits(&conn, &ctx, &changes)) {
            Ok(list) => {
                kit::confirm_statements("Changes to save", "Save runs these in one transaction:", &list, "Close", false, "");
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    /// Saves the staged changes in one transaction, then loads the rows again.
    fn save_edits(&self) {
        if self.grid.change_count() == 0 {
            return;
        }
        let Some(_saving) = kit::saving() else { return };
        let (conn, ctx, changes) = (self.conn.clone(), self.st.borrow().ctx.clone(), self.grid.changes());
        let name = ctx.name_str().to_string();
        match kit::wait(move || manager::apply_edits(&conn, &ctx, &changes)) {
            Ok(n) => {
                crate::views::toast(&format!("Saved {} to {name}", kit::plural(n, "change", "changes")));
                self.grid.discard(); // the staged changes are in the database now
                self.load(false);
            }
            Err(e) => kit::show_text("Not saved", &e.message),
        }
    }

    // ========== Structure ==========

    fn open_structure(&self) {
        let host = find(self.root, "sqlt.struct");
        if self.st.borrow().spec.is_none() {
            let create = self.st.borrow().create;
            if create {
                let id_type = match self.meta_kind().family() {
                    Kind::Mysql | Kind::Mssql => "int",
                    Kind::Postgres | Kind::Duckdb => "integer",
                    Kind::Clickhouse => "UInt64",
                    _ => "INTEGER",
                };
                self.st.borrow_mut().info = None;
                self.st.borrow_mut().spec = Some(TableInfo { columns: vec![ColumnInfo { name: "id".into(), type_: id_type.into(), nullable: false, auto_increment: true, pk: true, ..Default::default() }], ..Default::default() });
            } else {
                ui::clear(host);
                ui::add_xml(host, &crate::views::loading_xml("Loading the table…"));
                let (conn, ctx) = (self.conn.clone(), self.st.borrow().ctx.clone());
                match kit::wait(move || manager::table(&conn, &ctx)) {
                    Ok(info) => {
                        let mut spec = info.clone();
                        for c in spec.columns.iter_mut() {
                            c.orig = Some(c.name.clone());
                        }
                        spec.indexes = info.indexes.iter().filter(|x| !x.primary).cloned().map(|mut x| {
                            x.orig = Some(x.name.clone());
                            x
                        }).collect();
                        for f in spec.foreign_keys.iter_mut() {
                            f.orig = Some(f.name.clone());
                        }
                        let mut s = self.st.borrow_mut();
                        s.info = Some(info);
                        s.spec = Some(spec);
                    }
                    Err(e) => {
                        ui::clear(host);
                        ui::add_xml(host, &format!(r#"<Label Class="bad" Text="{}" Wrap="true" Selectable="true"/>"#, esc(&e.message)));
                        return;
                    }
                }
            }
        }
        self.render_structure();
    }

    fn render_structure(&self) {
        let host = find(self.root, "sqlt.struct");
        ui::clear(host);
        let Some(m) = menu::meta(&self.conn) else { return };
        let s = self.st.borrow();
        let Some(spec) = s.spec.clone() else { return };
        let ro = menu::conn(&self.conn).is_some_and(|c| c.read_only);
        let comments = !m.no_comments;
        let id = &self.id;
        let dis = if ro { r#" Enabled="false""# } else { "" };
        let mut x = String::new();
        x.push_str(&format!(
            r#"<WrapBox Spacing="10">{}{}</WrapBox>"#,
            kit::field("Table name", &format!(r#"<TextInput Name="sqlt.f-name" Text="{}" Width="260"{dis}/>"#, esc(&spec.name))),
            if comments { kit::field("Comment", &format!(r#"<TextInput Name="sqlt.f-comment" Text="{}" Width="360"{dis}/>"#, esc(&spec.comment))) } else { String::new() }
        ));
        x.push_str(&format!(r#"<Label Text="Columns" TextSize="15"/><Label Class="muted" Wrap="true" Text="Types: {}"/>"#, esc(&m.types.join(", "))));
        for (i, c) in spec.columns.iter().enumerate() {
            let gen = c.generated.is_some();
            let gdis = if gen || ro { r#" Enabled="false""# } else { "" };
            x.push_str(&format!(
                r#"<Border Class="card" Padding="6"><WrapBox Spacing="8">
  <TextInput Name="sqlt.c{i}-name" Text="{}" Placeholder="name" Width="170"{gdis}/>
  <TextInput Name="sqlt.c{i}-type" Text="{}" Placeholder="type" Width="150"{gdis}/>
  <Checkbox Name="sqlt.c{i}-nn" Text="Not null" Checked="{}" Slot.VAlign="Center"{dis}/>
  <TextInput Name="sqlt.c{i}-def" Text="{}" Placeholder="{}" Width="150" Tooltip="Default (SQL)"{gdis}/>
  <Checkbox Name="sqlt.c{i}-pk" Text="PK" Checked="{}" Tooltip="Primary key" Slot.VAlign="Center"{dis}/>
  <Checkbox Name="sqlt.c{i}-ai" Text="Auto" Checked="{}" Tooltip="{}" Slot.VAlign="Center"{dis}/>
  {}
  <Button Text="✕" Style="Flat" Class="danger" Tooltip="Remove this column" OnClicked="sqlt.delcol:{id}|{i}"{dis}/>
  {}
</WrapBox></Border>"#,
                esc(&c.name),
                esc(&c.type_),
                !c.nullable,
                esc(&c.default),
                if gen { "(generated)" } else { "default (SQL)" },
                c.pk,
                c.auto_increment,
                if m.kind.family() == Kind::Postgres { "Identity column" } else { "Auto increment" },
                if comments { format!(r#"<TextInput Name="sqlt.c{i}-com" Text="{}" Placeholder="comment" Width="160"{dis}/>"#, esc(&c.comment)) } else { String::new() },
                if c.orig.is_none() { r#"<Label Class="good" Text="new" Slot.VAlign="Center"/>"# } else { "" }
            ));
        }
        x.push_str(&format!(r#"<HBox><Button Text="+ Column" OnClicked="sqlt.addcol:{id}"{dis}/></HBox><Label Text="Indexes" TextSize="15"/>"#));
        if spec.indexes.is_empty() {
            x.push_str(r#"<Label Class="muted" Text="No indexes besides the primary key."/>"#);
        }
        for (i, ix) in spec.indexes.iter().enumerate() {
            x.push_str(&format!(
                r#"<Border Class="card" Padding="6"><WrapBox Spacing="8"><TextInput Name="sqlt.i{i}-name" Text="{}" Placeholder="name" Width="200"{dis}/><TextInput Name="sqlt.i{i}-cols" Text="{}" Placeholder="col1, col2" Width="240"{dis}/><Checkbox Name="sqlt.i{i}-uq" Text="Unique" Checked="{}" Slot.VAlign="Center"{dis}/><Button Text="✕" Style="Flat" Class="danger" OnClicked="sqlt.delidx:{id}|{i}"{dis}/></WrapBox></Border>"#,
                esc(&ix.name),
                esc(&ix.columns.join(", ")),
                ix.unique
            ));
        }
        x.push_str(&format!(r#"<HBox><Button Text="+ Index" OnClicked="sqlt.addidx:{id}"{dis}/></HBox><Label Text="Foreign keys" TextSize="15"/>"#));
        if spec.foreign_keys.is_empty() {
            x.push_str(r#"<Label Class="muted" Text="No foreign keys."/>"#);
        }
        let tables = menu::table_names(&self.conn, &s.ctx);
        for (i, f) in spec.foreign_keys.iter().enumerate() {
            let up = FK_ACTIONS.iter().position(|a| *a == f.on_update).unwrap_or(0);
            let del = FK_ACTIONS.iter().position(|a| *a == f.on_delete).unwrap_or(0);
            let refname = match &f.ref_schema {
                Some(sch) => format!("{sch}.{}", f.ref_table),
                None => f.ref_table.clone(),
            };
            x.push_str(&format!(
                r#"<Border Class="card" Padding="6"><WrapBox Spacing="8">
  <TextInput Name="sqlt.k{i}-name" Text="{}" Placeholder="name" Width="180"{dis}/>
  <TextInput Name="sqlt.k{i}-cols" Text="{}" Placeholder="columns" Width="160"{dis}/>
  <TextInput Name="sqlt.k{i}-ref" Text="{}" Placeholder="references table" Width="170"{dis}/>
  <TextInput Name="sqlt.k{i}-refcols" Text="{}" Placeholder="id" Width="140"{dis}/>
  <Label Class="dim" Text="On update" Slot.VAlign="Center"/>{}
  <Label Class="dim" Text="On delete" Slot.VAlign="Center"/>{}
  <Button Text="✕" Style="Flat" Class="danger" OnClicked="sqlt.delfk:{id}|{i}"{dis}/>
</WrapBox></Border>"#,
                esc(&f.name),
                esc(&f.columns.join(", ")),
                esc(&refname),
                esc(&f.ref_columns.join(", ")),
                kit::combo_xml(&format!("sqlt.k{i}-up"), &FK_ACTIONS, up, &format!(r#"Width="130"{dis}"#)),
                kit::combo_xml(&format!("sqlt.k{i}-del"), &FK_ACTIONS, del, &format!(r#"Width="130"{dis}"#)),
            ));
        }
        if !tables.is_empty() {
            x.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="Tables here: {}"/>"#, esc(&tables.join(", "))));
        }
        x.push_str(&format!(r#"<HBox><Button Text="+ Foreign key" OnClicked="sqlt.addfk:{id}"{dis}/></HBox><Label Name="sqlt.serr" Class="bad" Text="" Wrap="true" Selectable="true"/>"#));
        if ro {
            x.push_str(r#"<Label Class="muted" Text="Read-only connection: the structure cannot be changed here."/>"#);
        } else {
            x.push_str(&format!(
                r#"<WrapBox Spacing="6"><Button Text="Show SQL" OnClicked="sqlt.showsql:{id}"/><Button Text="{}" Style="Primary" OnClicked="sqlt.savestruct:{id}"/>{}</WrapBox>"#,
                if s.create { "Create table" } else { "Save changes" },
                if s.create { String::new() } else { format!(r#"<Button Text="Reset" OnClicked="sqlt.reset:{id}"/>"#) }
            ));
        }
        if m.kind.family() == Kind::Sqlite && !s.create {
            x.push_str(r#"<Label Class="muted" Wrap="true" Text="SQLite can only add and rename columns in place. Other changes rebuild the table: a new table is created, the rows are copied, the old table is dropped (inside one transaction)."/>"#);
        }
        drop(s);
        ui::add_xml(host, &format!(r#"<VBox Spacing="8">{x}</VBox>"#));
        // a key column is never NULL
        let n = spec.columns.len();
        for i in 0..n {
            let pk = find(host, &format!("sqlt.c{i}-pk"));
            ui::on_check(pk, move |on| {
                if on {
                    let nn = find(host, &format!("sqlt.c{i}-nn"));
                    unsafe { Rcheckbox_set_checked(nn, 1) };
                }
            });
        }
    }

    /// What the form holds now, read back into the spec.
    fn read_form(&self) {
        let host = find(self.root, "sqlt.struct");
        let mut s = self.st.borrow_mut();
        let Some(spec) = s.spec.as_mut() else { return };
        let list = |v: String| v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        if find(host, "sqlt.f-name") == R_INVALID_ID {
            return;
        }
        spec.name = kit::text_of(host, "sqlt.f-name");
        if find(host, "sqlt.f-comment") != R_INVALID_ID {
            spec.comment = kit::text_of(host, "sqlt.f-comment");
        }
        for (i, c) in spec.columns.iter_mut().enumerate() {
            c.name = kit::text_of(host, &format!("sqlt.c{i}-name"));
            c.type_ = kit::text_of(host, &format!("sqlt.c{i}-type"));
            c.nullable = !kit::checked(host, &format!("sqlt.c{i}-nn"));
            c.default = kit::text_of(host, &format!("sqlt.c{i}-def"));
            c.pk = kit::checked(host, &format!("sqlt.c{i}-pk"));
            c.auto_increment = kit::checked(host, &format!("sqlt.c{i}-ai"));
            if find(host, &format!("sqlt.c{i}-com")) != R_INVALID_ID {
                c.comment = kit::text_of(host, &format!("sqlt.c{i}-com"));
            }
            if c.pk {
                c.nullable = false;
            }
        }
        for (i, x) in spec.indexes.iter_mut().enumerate() {
            x.name = kit::text_of(host, &format!("sqlt.i{i}-name"));
            x.columns = list(kit::text_of(host, &format!("sqlt.i{i}-cols")));
            x.unique = kit::checked(host, &format!("sqlt.i{i}-uq"));
        }
        for (i, f) in spec.foreign_keys.iter_mut().enumerate() {
            f.name = kit::text_of(host, &format!("sqlt.k{i}-name"));
            f.columns = list(kit::text_of(host, &format!("sqlt.k{i}-cols")));
            let r = kit::text_of(host, &format!("sqlt.k{i}-ref"));
            let mut parts: Vec<&str> = r.trim().split('.').collect();
            f.ref_table = parts.pop().unwrap_or("").to_string();
            f.ref_schema = (!parts.is_empty()).then(|| parts.join("."));
            f.ref_columns = list(kit::text_of(host, &format!("sqlt.k{i}-refcols")));
            f.on_update = FK_ACTIONS[kit::combo(host, &format!("sqlt.k{i}-up")).clamp(0, 4) as usize].to_string();
            f.on_delete = FK_ACTIONS[kit::combo(host, &format!("sqlt.k{i}-del")).clamp(0, 4) as usize].to_string();
        }
    }

    fn edit_spec(&self, f: impl FnOnce(&mut TableInfo, &[&str])) {
        self.read_form();
        let types = menu::meta(&self.conn).map(|m| m.types).unwrap_or(&[]);
        if let Some(spec) = self.st.borrow_mut().spec.as_mut() {
            f(spec, types);
        }
        self.render_structure();
    }

    fn save_structure(&self, apply: bool) {
        self.read_form();
        let host = find(self.root, "sqlt.struct");
        let err = find(host, "sqlt.serr");
        ui::set_text(err, "");
        let (ctx, original, spec, create) = {
            let s = self.st.borrow();
            (Ctx { db: s.ctx.db.clone(), schema: s.ctx.schema.clone(), ..Default::default() }, if s.create { None } else { s.info.as_ref().map(|i| i.name.clone()) }, s.spec.clone().unwrap_or_default(), s.create)
        };
        let (c1, x1, o1, s1) = (self.conn.clone(), ctx.clone(), original.clone(), spec.clone());
        let statements = match kit::wait(move || manager::alter_table(&c1, &x1, o1.as_deref(), &s1, false)) {
            Ok((st, _)) => st,
            Err(e) => return ui::set_text(err, &e.message),
        };
        if !apply {
            if kit::confirm_statements(if create { "Create table" } else { "Structure changes" }, "", &statements, "Copy", false, "") {
                ui::clipboard_set(&statements.join(";\n\n"));
                crate::views::toast("Copied");
            }
            return;
        }
        if statements.is_empty() {
            return crate::views::toast("Nothing changed.");
        }
        let mysql = self.meta_kind().family() == Kind::Mysql;
        let danger = statements.iter().any(|x| x.to_uppercase().contains("DROP "));
        if !kit::confirm_statements(if create { "Create table" } else { "Apply structure changes" }, "", &statements, if create { "Create" } else { "Apply" }, danger, if mysql { "MySQL and MariaDB commit each structure statement on its own; they cannot be rolled back together." } else { "The statements run in one transaction: if one fails, nothing is changed." }) {
            return;
        }
        let c2 = self.conn.clone();
        match kit::wait(move || manager::alter_table(&c2, &ctx, original.as_deref(), &spec, true)) {
            Ok((_, name)) => {
                crate::views::toast(&format!("{} {name}", if create { "Created" } else { "Changed" }));
                menu::structure_changed(&self.conn);
                {
                    let mut s = self.st.borrow_mut();
                    // from now on this tab is the new table's tab
                    s.create = false;
                    s.ctx.name = Some(name.clone());
                    s.title = name.clone();
                    s.spec = None;
                    s.data = None;
                    s.ddl = None;
                    s.data_built = false;
                    if s.kind.is_empty() {
                        s.kind = "table".into();
                    }
                }
                ui::set_text(find(self.root, "sqlt.title"), &name);
                if create {
                    // the new table gets the Data and DDL views too
                    let views = find(self.root, "sqlt.v-structure");
                    let bar = unsafe { Rwidget_get_parent(views) };
                    ui::clear(bar);
                    for (k, l) in [("data", "Data"), ("structure", "Structure"), ("ddl", "DDL")] {
                        ui::add_xml(bar, &format!(r#"<Button Name="sqlt.v-{k}" Text="{l}" Style="Flat" OnClicked="sqlt.view:{}|{k}"/>"#, self.id));
                    }
                }
                menu::tab_changed();
                self.open("structure");
            }
            Err(e) => ui::set_text(err, &e.message),
        }
    }

    // ========== DDL ==========

    fn open_ddl(&self) {
        let ed = find(self.root, "sqlt.ddl");
        if let Some(d) = self.st.borrow().ddl.clone() {
            unsafe { Rtext_editor_set_text(ed, cstr(&d).as_ptr()) };
            return;
        }
        unsafe { Rtext_editor_set_text(ed, cstr("-- Loading...").as_ptr()) };
        let (conn, mut ctx, tid) = (self.conn.clone(), self.st.borrow().ctx.clone(), self.id.clone());
        let extra = self.st.borrow().extra.clone();
        ctx.kind = Some(self.st.borrow().kind.clone());
        ctx.id = extra.id;
        ctx.args = extra.args;
        ctx.table = extra.table;
        kit::bg(
            move || manager::ddl(&conn, &ctx),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                let ed = find(t.root, "sqlt.ddl");
                match r {
                    Ok(d) => {
                        unsafe { Rtext_editor_set_text(ed, cstr(&d).as_ptr()) };
                        t.st.borrow_mut().ddl = Some(d);
                    }
                    Err(e) => unsafe { Rtext_editor_set_text(ed, cstr(&format!("-- {}", e.message)).as_ptr()) },
                }
            },
        );
    }
}

impl Tab for TableTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "table"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        let s = self.st.borrow();
        format!("{}{}", if s.create { "+ " } else { "" }, s.title)
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.st.borrow_mut().visible = true;
        let v = self.st.borrow().view.clone();
        self.open(&v);
    }
    fn hide(&self) {
        self.st.borrow_mut().visible = false;
    }
    fn close(&self) -> bool {
        let title = self.st.borrow().title.clone();
        if self.dirty() && !kit::confirm_statements("Unsaved changes", &format!("{title} has changes in the grid that are not saved. Close anyway?"), &["-- the staged changes are lost".to_string()], "Close without saving", true, "") {
            return false;
        }
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        if let Some(p) = self.panel.borrow_mut().take() {
            p.close();
        }
        true
    }
    fn on_state(&self) {
        if self.st.borrow().visible && !menu::is_connected(&self.conn) {
            let v = self.st.borrow().view.clone();
            self.open(&v);
        }
    }
    fn dirty(&self) -> bool {
        self.grid.change_count() > 0
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (from grid::selftest): a table tab of the throwaway SQLite database with column filters on
/// the server, a multi-column sort, the value panel, pinned columns (remembered, then forgotten again).
pub fn selftest(conn: &str) {
    let ctx = Ctx { name: Some("customers".into()), ..Default::default() };
    let tab = menu::open_table(conn, &ctx, "table", Some("data"), false, Ctx::default());
    let Some(t) = tab.as_any().downcast_ref::<TableTab>() else { return };
    let Some(t) = TABS.with(|m| m.borrow().get(&t.id).cloned()) else { return };
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    pause(0.3);
    t.grid.put_filter("name", Some(Cond::new("name", filter::Op::StartsWith, "an")));
    pause(0.3);
    let w = t.where_sql().unwrap_or_default();
    if w != "\"name\" LIKE 'an%' ESCAPE '!'" || t.grid.loaded() != 1 {
        eprintln!("sql selftest table: filter gave {w:?} and {} rows", t.grid.loaded());
    }
    t.st.borrow_mut().order = vec![OrderBy { column: "email".into(), desc: true }, OrderBy { column: "id".into(), desc: false }];
    t.grid.clear_filters();
    pause(0.3);
    if t.grid.loaded() != 2 {
        eprintln!("sql selftest table: {} rows after the filters went", t.grid.loaded());
    }
    t.grid.pin_column(1, true);
    if t.load_prefs().pinned != vec!["name".to_string()] {
        eprintln!("sql selftest table: the pinned column was not remembered");
    }
    t.grid.reset_columns();
    t.save_prefs(&ColPrefs::default());
    t.toggle_panel();
    t.grid.select_all();
    t.refresh_panel();
    t.toggle_panel();
    t.render_filters();
    selftest_rows(&t);
}

/// Whole rows on the throwaway database: the Select mode keeps its ticks when the rows load again, the row form
/// opens, and the statements of Duplicate, the form's Save and Delete run (the path of their confirmations).
fn selftest_rows(t: &Rc<TableTab>) {
    use crate::views::sql::sqlcore::{Change, Value};
    let fail = |what: &str| eprintln!("sql selftest rows: {what}");
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    let reload = || {
        t.load(false);
        pause(0.3);
    };
    reload();
    t.grid.set_picking(true);
    t.grid.pick_all(true);
    let n = t.grid.picked_count();
    if n != 2 {
        fail(&format!("{n} rows ticked of 2"));
    }
    reload();
    if t.grid.picked_count() != n {
        fail("the ticks did not survive loading the rows again");
    }
    let (_, rows) = t.grid.picked_rows(true);
    if rowops::tsv(&t.grid.columns(), &rows).lines().count() != 3 {
        fail("the TSV of the ticked rows");
    }
    t.grid.row_form(Some(0));
    t.grid.pick_all(false);
    // Bob (no e-mail, which is unique): duplicated without his key
    let Some(bob) = t.grid.shown_rows().iter().position(|r| r.get(1) == Some(&Value::Text("Bob".into()))) else { return fail("no Bob") };
    t.grid.pick_rows(&[bob]);
    let Some((ins, _)) = t.grid.picked_changes("insert") else { return fail("the table is not editable") };
    let conn = t.conn.clone();
    let ctx = t.ctx();
    let run = |changes: Vec<Change>| {
        let (c, x) = (conn.clone(), ctx.clone());
        kit::wait(move || manager::apply_edits(&c, &x, &changes))
    };
    if !matches!(&ins[..], [Change::Insert { values }] if !values.iter().any(|(c, _)| c == "id")) {
        fail(&format!("duplicate: {ins:?}"));
    }
    if let Err(e) = run(ins) {
        fail(&format!("duplicate failed: {}", e.message));
    }
    reload();
    let rows = t.grid.shown_rows();
    let Some(copy) = rows.iter().position(|r| r.get(1) == Some(&Value::Text("Bob".into())) && r.first() != Some(&Value::Int(2))) else { return fail(&format!("the copy is not there: {rows:?}")) };
    // the form's Save: an UPDATE of that row by its key
    let names: Vec<String> = t.grid.columns().iter().map(|c| c.name.clone()).collect();
    let Some(upd) = rowops::update_change(&names, &[0], &rows[copy], vec![(1, Value::Text("Bob 2".into())), (2, Value::Text("bob2@example.com".into()))]) else { return fail("no update") };
    if let Err(e) = run(vec![upd]) {
        fail(&format!("update failed: {}", e.message));
    }
    reload();
    if !t.grid.shown_rows().iter().any(|r| r.get(1) == Some(&Value::Text("Bob 2".into()))) {
        fail("the row was not updated");
    }
    // Delete the copy: the database is as it was
    t.grid.pick_all(false);
    let Some(copy) = t.grid.shown_rows().iter().position(|r| r.get(1) == Some(&Value::Text("Bob 2".into()))) else { return fail("the updated row is gone") };
    t.grid.pick_rows(&[copy]);
    let Some((del, _)) = t.grid.picked_changes("delete") else { return };
    match run(del) {
        Ok(1) => {}
        other => fail(&format!("delete: {:?}", other.map_err(|e| e.message))),
    }
    reload();
    if t.grid.loaded() != 2 || t.grid.picked_count() != 0 {
        fail(&format!("{} rows and {} ticked after the delete", t.grid.loaded(), t.grid.picked_count()));
    }
    // the path with its confirmation (the shared bulk dialog, cancelled here: nothing runs)
    t.grid.pick_all(true);
    if let Some((del, _)) = t.grid.picked_changes("delete") {
        t.grid.run_changes(RunReq { what: "delete", changes: del, note: String::new() });
    }
    pause(0.2);
    if crate::views::bulk::dialog_state().map(|d| d.0) != Some(0) {
        fail("the delete did not open its confirmation");
    }
    unsafe { Raction_fire(cstr("bulk.dlg:cancel").as_ptr(), R_INVALID_ID) };
    pause(0.2);
    if t.grid.loaded() != 2 {
        fail("a cancelled delete deleted rows");
    }
    t.grid.set_picking(false);
    println!("sql selftest rows: ok");
}
