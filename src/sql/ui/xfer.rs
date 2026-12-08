//! The transfer tab (item D of phase 2): copies tables (structure and / or rows) from one connection / database /
//! schema to another, across engines. Tables are ticked in a list; each can be renamed and its columns mapped
//! (include, target name, target type from the shared type mapping, editable). Modes create / replace / append /
//! upsert / truncate first; batch size; stop on error; an interrupted transfer continues where it stopped. A
//! progress bar per table (rows/s), Stop, and a log. The configuration can be saved as a task. The engine is
//! src/sql/copy.rs.
use super::compare::pick::{picker_xml, PlacePicker};
use super::compare::{ask, save_task, set_editor};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::{self, ColMap, Mode, Place, TableMap, TransferCfg, XEv};
use crate::views::sql::sqlcore::{manager, records, Ctx, Kind};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<XferTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<XferTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<XferTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlx.start", |t| t.start());
    on("sqlx.stop", |t| {
        t.cancel.store(true, Ordering::SeqCst);
        t.log("Stopping after the current batch…");
    });
    on("sqlx.all", |t| t.tick_all(true));
    on("sqlx.none", |t| t.tick_all(false));
    on("sqlx.task", |t| t.save_task());
    on("sqlx.tasks", |_| super::backup::open_tasks());
    on("sqlx.forget", |t| {
        copy::clear_progress(&t.config().key());
        crate::views::toast("The saved progress of this transfer was forgotten");
    });
    rt::on_arg("sqlx.map", |arg, _| {
        let Some((id, i)) = arg.split_once('|') else { return };
        if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
            t.toggle_mapping(i);
        }
    });
}

/// Opens the transfer tab with this connection (and the database / schema / table of ctx) as the source.
pub fn open(conn: &str, ctx: &Ctx) {
    menu::add_tab(XferTab::new(conn, ctx), true);
}

pub struct XferTab {
    id: String,
    conn: String,
    root: Rid,
    src: Rc<PlacePicker>,
    tgt: Rc<PlacePicker>,
    /// the source tables listed
    tables: RefCell<Vec<String>>,
    /// tables ticked at the start
    initial: RefCell<Option<String>>,
    /// loaded column mappings, by index in `tables`, for the target kind they were made for
    maps: RefCell<HashMap<usize, (Option<Kind>, Vec<ColMap>)>>,
    cancel: Arc<AtomicBool>,
    running: Cell<bool>,
    log: RefCell<String>,
    /// the tables of the running transfer
    run_tables: RefCell<Vec<String>>,
    /// mappings shown
    shown: RefCell<HashSet<usize>>,
}

impl XferTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<XferTab> {
        init_actions();
        let id = format!("transfer-{}", records::uuid());
        let modes: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Transfer data" TextSize="16" Slot.VAlign="Center"/>
    <Button Name="sqlx.go" Text="&#xf04b; Start" Style="Primary" OnClicked="sqlx.start:{id}"/><Button Name="sqlx.stopbtn" Text="&#xf04d; Stop" Enabled="false" OnClicked="sqlx.stop:{id}"/>
    <Button Text="Save as task…" OnClicked="sqlx.task:{id}"/><Button Text="Saved tasks…" OnClicked="sqlx.tasks:{id}"/></WrapBox>
  <WrapBox Spacing="8">{src}{tgt}</WrapBox>
  <Border Class="card" Padding="10"><WrapBox Spacing="12">
    {mode}
    {batch}
    <VBox Spacing="4"><Checkbox Name="sqlx.data" Text="Copy the rows (off: structure only)" Checked="true"/><Checkbox Name="sqlx.fks" Text="Foreign keys between the copied tables" Checked="true"/></VBox>
    <VBox Spacing="4"><Checkbox Name="sqlx.stoperr" Text="Stop on the first error" Checked="true"/><Checkbox Name="sqlx.resume" Text="Continue where it stopped (saved progress)" Checked="true"/><Button Style="Flat" Text="Forget the saved progress" OnClicked="sqlx.forget:{id}"/></VBox>
  </WrapBox></Border>
  <WrapBox Spacing="8"><Label Text="Tables" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlx.all:{id}"/><Button Text="None" OnClicked="sqlx.none:{id}"/>
    <Label Class="muted" Text="Rename a table on the target in its box; Columns… maps names and types." Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlx.tables" Spacing="4"/>
  <Label Name="sqlx.status" Class="muted" Text="" Wrap="true"/>
  <VBox Name="sqlx.progress" Spacing="4"/>
  <TextEditor Name="sqlx.log" Language="SQL" ReadOnly="true" LineNumbers="false" Wrap="true" MinHeight="180" Height="240"/>
</VBox></ScrollBox></VBox>"#,
            src = picker_xml("sqlx.src", "Source", false),
            tgt = picker_xml("sqlx.tgt", "Target", false),
            mode = kit::field("Target tables", &kit::combo_xml("sqlx.mode", &modes, 0, "")),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlx.batch" Text="500" Width="90"/>"#),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let t = Rc::new(XferTab {
            id: id.clone(),
            conn: conn.into(),
            root,
            src: PlacePicker::new(root, "sqlx.src"),
            tgt: PlacePicker::new(root, "sqlx.tgt"),
            tables: RefCell::new(Vec::new()),
            initial: RefCell::new(ctx.name.clone()),
            maps: RefCell::new(HashMap::new()),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Cell::new(false),
            log: RefCell::new(String::new()),
            run_tables: RefCell::new(Vec::new()),
            shown: RefCell::new(HashSet::new()),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let tid = id.clone();
        t.src.on_change(move || {
            if let Some(t) = tab(&tid) {
                t.render_tables(t.src.tables());
            }
        });
        let tid = id.clone();
        t.tgt.on_change(move || {
            // mappings follow the target engine
            if let Some(t) = tab(&tid) {
                let kind = t.tgt.kind();
                let stale: Vec<usize> = t.maps.borrow().iter().filter(|(_, (k, _))| *k != kind).map(|(i, _)| *i).collect();
                for i in stale {
                    t.maps.borrow_mut().remove(&i);
                    let box_ = find(t.root, &format!("sqlx.m{i}"));
                    ui::clear(box_);
                    ui::visible(box_, false);
                }
            }
        });
        t.src.start(conn, &Ctx { name: None, ..ctx.clone() });
        // the target starts on another connection when there is one
        let other = menu::conns().into_iter().find(|c| c.id != conn && menu::is_connected(&c.id)).map(|c| c.id);
        t.tgt.start(other.as_deref().unwrap_or(conn), &Ctx::default());
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn render_tables(&self, list: Vec<String>) {
        let box_ = self.w("sqlx.tables");
        ui::clear(box_);
        self.maps.borrow_mut().clear();
        self.shown.borrow_mut().clear();
        let initial = self.initial.borrow().clone();
        let mut xml = String::new();
        for (i, name) in list.iter().enumerate() {
            let on = initial.as_deref().is_none_or(|n| n == name);
            xml.push_str(&format!(
                r#"<VBox Spacing="2"><WrapBox Spacing="8"><Checkbox Name="sqlx.t{i}" Text="{n}" Checked="{on}" MinWidth="180"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlx.tn{i}" Text="{n}" Width="170" Tooltip="Name of the table on the target"/></HBox><Button Style="Flat" Text="Columns…" OnClicked="sqlx.map:{}|{i}"/><Label Name="sqlx.tnote{i}" Class="muted" Text="" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlx.m{i}" Spacing="2" Visibility="Collapsed" Slot.Padding="24,0,0,6"/></VBox>"#,
                self.id,
                n = esc(name)
            ));
        }
        if list.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="No tables here."/>"#);
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        *self.tables.borrow_mut() = list;
        // the table of the context is ticked once; after that the user decides
        self.initial.borrow_mut().take();
    }

    fn tick_all(&self, on: bool) {
        for i in 0..self.tables.borrow().len() {
            kit::set_checked(self.root, &format!("sqlx.t{i}"), on);
        }
    }

    fn toggle_mapping(&self, i: usize) {
        let box_ = self.w(&format!("sqlx.m{i}"));
        if self.maps.borrow().contains_key(&i) {
            let shown = !self.shown.borrow_mut().remove(&i);
            if shown {
                self.shown.borrow_mut().insert(i);
            }
            ui::visible(box_, shown);
            return;
        }
        let Some(name) = self.tables.borrow().get(i).cloned() else { return };
        let place = self.src.place.borrow().clone();
        let (Some(from), to) = (self.src.kind(), self.tgt.kind()) else { return };
        let to_kind = to.unwrap_or(from);
        let id = self.id.clone();
        kit::bg(
            move || -> Result<Vec<ColMap>, String> {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                let info = copy::table_info(&c, live.dialect(), &place.ctx(&name)).map_err(|e| e.message)?;
                Ok(copy::default_columns(from, to_kind, &info))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(cols) => {
                        t.render_mapping(i, &cols);
                        t.maps.borrow_mut().insert(i, (to, cols));
                    }
                    Err(e) => crate::views::toast_error(&e),
                }
            },
        );
    }

    fn render_mapping(&self, i: usize, cols: &[ColMap]) {
        let box_ = self.w(&format!("sqlx.m{i}"));
        ui::clear(box_);
        let mut xml = String::from(r#"<Label Class="dim" Text="Copy · column (type in the source) → name and type on the target"/>"#);
        for (j, c) in cols.iter().enumerate() {
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Checkbox Name="sqlx.c{i}_{j}" Checked="{}" Text="{} ({})" MinWidth="200"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlx.cn{i}_{j}" Text="{}" Width="130"/><TextInput Name="sqlx.ct{i}_{j}" Text="{}" Width="160" Tooltip="Type on the target"/></HBox><Label Class="{}" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox>"#,
                c.include,
                esc(&c.source),
                esc(&c.source_type),
                esc(&c.target),
                esc(&c.type_),
                if c.note.is_some() { "bad" } else { "muted" },
                esc(c.note.as_deref().unwrap_or(""))
            ));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="2">{xml}</VBox>"#));
        ui::visible(box_, true);
        self.shown.borrow_mut().insert(i);
    }

    /// The transfer as the form says.
    fn config(&self) -> TransferCfg {
        let mut tables = Vec::new();
        for (i, name) in self.tables.borrow().iter().enumerate() {
            if !kit::checked(self.root, &format!("sqlx.t{i}")) {
                continue;
            }
            let target = kit::text_of(self.root, &format!("sqlx.tn{i}")).trim().to_string();
            let columns = match self.maps.borrow().get(&i) {
                Some((_, cols)) => cols
                    .iter()
                    .enumerate()
                    .map(|(j, c)| ColMap {
                        include: kit::checked(self.root, &format!("sqlx.c{i}_{j}")),
                        target: Some(kit::text_of(self.root, &format!("sqlx.cn{i}_{j}")).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| c.source.clone()),
                        type_: Some(kit::text_of(self.root, &format!("sqlx.ct{i}_{j}")).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| c.type_.clone()),
                        ..c.clone()
                    })
                    .collect(),
                None => Vec::new(),
            };
            tables.push(TableMap { source: name.clone(), target: if target.is_empty() { name.clone() } else { target }, columns });
        }
        TransferCfg {
            source: self.src.place.borrow().clone(),
            target: self.tgt.place.borrow().clone(),
            tables,
            mode: Mode::ALL[kit::combo(self.root, "sqlx.mode").clamp(0, Mode::ALL.len() as i32 - 1) as usize],
            batch: kit::text_of(self.root, "sqlx.batch").trim().parse::<usize>().unwrap_or(500).clamp(1, 100_000),
            stop_on_error: kit::checked(self.root, "sqlx.stoperr"),
            data: kit::checked(self.root, "sqlx.data"),
            resume: kit::checked(self.root, "sqlx.resume"),
            foreign_keys: kit::checked(self.root, "sqlx.fks"),
        }
    }

    fn log(&self, line: &str) {
        let text = {
            let mut l = self.log.borrow_mut();
            l.push_str(line);
            l.push('\n');
            if l.len() > 300_000 {
                let cut = kit::floor_char(&l, l.len() - 200_000);
                l.replace_range(..cut, "…\n");
            }
            l.clone()
        };
        let ed = self.w("sqlx.log");
        set_editor(self.root, "sqlx.log", &text);
        unsafe { Rtext_editor_scroll_to_line(ed, Rtext_editor_get_line_count(ed)) };
    }

    fn busy(&self, on: bool) {
        self.running.set(on);
        ui::set_attr(self.w("sqlx.go"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlx.stopbtn"), "Enabled", if on { "true" } else { "false" });
    }

    fn start(&self) {
        if self.running.get() {
            return;
        }
        let cfg = self.config();
        if cfg.tables.is_empty() {
            return ui::set_text(self.w("sqlx.status"), "Tick at least one table.");
        }
        if !menu::is_connected(&cfg.source.conn) || !menu::is_connected(&cfg.target.conn) {
            return ui::set_text(self.w("sqlx.status"), "Connect the source and the target first.");
        }
        if let Ok(l) = manager::live(&cfg.target.conn) {
            if l.read_only() {
                return ui::set_text(self.w("sqlx.status"), "The target connection is read-only.");
            }
            let same = cfg.source == cfg.target && cfg.tables.iter().any(|t| t.source == t.target);
            if same {
                return ui::set_text(self.w("sqlx.status"), "The source and the target are the same tables: rename them on the target or pick another target.");
            }
            let destructive = matches!(cfg.mode, Mode::Replace | Mode::Truncate);
            if destructive || l.env() == "prod" {
                let name = menu::conn(&cfg.target.conn).map(|c| c.name).unwrap_or_default();
                let what = if cfg.mode == Mode::Replace { "drops and creates again" } else if cfg.mode == Mode::Truncate { "empties" } else { "writes into" };
                let list: Vec<String> = cfg.tables.iter().map(|t| t.target.clone()).collect();
                if !kit::confirm_action("Transfer", &format!("This {what} these tables of {name}{}: {}.", if l.env() == "prod" { " (PRODUCTION)" } else { "" }, list.join(", ")), "Start", true) {
                    return;
                }
            }
        }
        self.run(cfg);
    }

    fn run(&self, cfg: TransferCfg) {
        let saved = if cfg.resume { copy::load_progress(&cfg.key()) } else { HashMap::new() };
        let mut xml = String::new();
        for (i, t) in cfg.tables.iter().enumerate() {
            let before = saved.get(&t.target).map(|p| if p.done { "done before".to_string() } else { format!("{} rows before", p.rows) }).unwrap_or_else(|| "waiting".into());
            xml.push_str(&format!(r#"<WrapBox Spacing="8"><Label Text="{}" MinWidth="160" Slot.VAlign="Center"/><ProgressBar Name="sqlx.p{i}" Value="0" Width="220" Slot.VAlign="Center"/><Label Name="sqlx.pl{i}" Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox>"#, esc(&format!("{} → {}", t.source, t.target)), esc(&before)));
        }
        let box_ = self.w("sqlx.progress");
        ui::clear(box_);
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        *self.run_tables.borrow_mut() = cfg.tables.iter().map(|t| t.target.clone()).collect();
        self.log.borrow_mut().clear();
        self.log(&format!("{} · {} table{} · {} rows per batch", cfg.mode.label(), cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.batch));
        ui::set_text(self.w("sqlx.status"), "Running…");
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        let target_conn = cfg.target.conn.clone();
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let post = |e: XEv| {
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            };
            let r = copy::run_transfer(&cfg, &cancel, &mut |e| {
                if matches!(e, XEv::Progress { .. }) {
                    if last.elapsed().as_millis() < 150 {
                        return;
                    }
                    last = std::time::Instant::now();
                }
                post(e);
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                menu::structure_changed(&target_conn);
                match r {
                    Ok(()) => {
                        ui::set_text(t.w("sqlx.status"), "Done.");
                        t.log("Done.");
                        crate::views::toast("The transfer is done");
                    }
                    Err(e) => {
                        ui::set_text(t.w("sqlx.status"), &e.message);
                        t.log(&e.message);
                    }
                }
            });
        });
    }

    fn event(&self, e: XEv) {
        match e {
            XEv::Log(s) => self.log(&s),
            XEv::Progress { table, rows, total, rate } => {
                let p = self.w(&format!("sqlx.p{table}"));
                if p != R_INVALID_ID {
                    let f = total.filter(|t| *t > 0).map(|t| (rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                    unsafe { Rprogress_bar_set_value(p, f) };
                }
                ui::set_text(self.w(&format!("sqlx.pl{table}")), &format!("{}{} rows · {} rows/s", kit::count(rows), total.map(|t| format!(" of {}", kit::count(t))).unwrap_or_default(), kit::count(rate as u64)));
            }
            XEv::Done { table, ok } => {
                let p = self.w(&format!("sqlx.p{table}"));
                if p != R_INVALID_ID && ok {
                    unsafe { Rprogress_bar_set_value(p, 1.0) };
                }
                let l = self.w(&format!("sqlx.pl{table}"));
                ui::set_text(l, if ok { "✓ done" } else { "✗ failed: see the log" });
                ui::set_attr(l, "Class", if ok { "good" } else { "bad" });
            }
        }
    }

    fn save_task(&self) {
        let cfg = self.config();
        if cfg.tables.is_empty() {
            return crate::views::toast("Tick at least one table first");
        }
        let Some(name) = ask("Save as task", "Name of the task", &format!("Transfer {} table{}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" })) else { return };
        let conn = cfg.source.conn.clone();
        save_task("transfer", &name, &conn, cfg.to_json());
    }
}

impl Tab for XferTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "transfer"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Transfer".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        if self.running.get() && !kit::confirm_action("Transfer", "The transfer is still running. Stop it? (Its progress is kept: it can continue later.)", "Stop and close", true) {
            return false;
        }
        self.cancel.store(true, Ordering::SeqCst);
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn dirty(&self) -> bool {
        self.running.get()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Headless self-test (sqlui::selftest): the transfer tab on the throwaway SQLite database, a mapping opened, and
/// a real copy of a table into a new one of the same database (then dropped).
pub fn selftest(conn: &str) {
    let t = XferTab::new(conn, &Ctx { name: Some("customers".into()), ..Default::default() });
    menu::add_tab(t.clone(), true);
    let place = Place { conn: conn.into(), db: None, schema: None };
    t.src.set_place(place.clone(), "");
    t.tgt.set_place(place.clone(), "");
    t.render_tables(vec!["customers".into(), "orders".into()]);
    let cols = kit::wait({
        let place = place.clone();
        move || {
            let (live, c) = manager::main(&place.conn, None).ok()?;
            copy::table_info(&c, live.dialect(), &place.ctx("customers")).ok().map(|i| copy::default_columns(Kind::Sqlite, Kind::Sqlite, &i))
        }
    })
    .unwrap_or_default();
    t.render_mapping(0, &cols);
    t.maps.borrow_mut().insert(0, (Some(Kind::Sqlite), cols));
    kit::set_text_of(t.root, "sqlx.tn0", "customers_copy");
    kit::set_checked(t.root, "sqlx.t1", false);
    kit::set_combo(t.root, "sqlx.mode", 1);
    kit::set_checked(t.root, "sqlx.resume", false);
    let cfg = t.config();
    let c2 = cfg.clone();
    let r = kit::wait(move || copy::run_transfer(&c2, &AtomicBool::new(false), &mut |_| {}));
    if let Err(e) = r {
        eprintln!("sql selftest: transfer: {}", e.message);
    }
    t.run(TransferCfg { tables: Vec::new(), ..cfg });
    let p = place.clone();
    let n = kit::wait(move || {
        let (_, c) = manager::main(&p.conn, None).ok()?;
        let n = c.exec("SELECT count(*) FROM customers_copy", &[]).ok()?.text(0, 0);
        let _ = c.exec("DROP TABLE customers_copy", &[]);
        Some(n)
    });
    if n.as_deref() != Some("2") {
        eprintln!("sql selftest: transfer copied {n:?} rows instead of 2");
    }
}
