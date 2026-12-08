//! The "Migrate database" tab: a whole database to another connection, across engines (engine:
//! src/sql/migration). A wizard in one page: 1 source and target (a new database, or an existing one checked for
//! emptiness), 2 what to migrate, 3 Analyze: the tables with their type mapping (editable, like the transfer tab)
//! and every index, key, view, routine, trigger and sequence with how it converts (each can be left out, its SQL
//! shown), 4 Dry run / Migrate with progress per table, 5 the report (created / converted with notes / not
//! converted, the original DDL exportable), verification, Rollback, and minimal downtime: the lag per table,
//! catch-up runs and the cutover. The configuration can be saved as a task (kind "migration").
use super::compare::pick::{picker_xml, PlacePicker};
use super::compare::{ask, set_editor};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::{self, ColMap, TableMap};
use crate::views::sql::sqlcore::migration::{self as engine, catchup, plan, run, verify, CatchUp, MigrationCfg, Objects, Status};
use crate::views::sql::sqlcore::{manager, records, tasks, Ctx, Kind};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<MigTab>>> = RefCell::new(HashMap::new());
    /// the tab opened last: actions fired without a tab id (scripted checks) go to it
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

fn tab(id: &str) -> Option<Rc<MigTab>> {
    let id = if id.is_empty() { LAST.with(|l| l.borrow().clone()) } else { id.to_string() };
    TABS.with(|m| m.borrow().get(&id).cloned())
}

const OBJECTS: [(&str, &str); 8] = [("data", "Rows (data)"), ("indexes", "Indexes"), ("fks", "Foreign keys"), ("checks", "Check constraints"), ("views", "Views"), ("routines", "Functions / procedures"), ("triggers", "Triggers"), ("sequences", "Sequences")];

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<MigTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlmig.plan", |t| t.analyze());
    on("sqlmig.dry", |t| t.start(true));
    on("sqlmig.go", |t| t.start(false));
    on("sqlmig.stop", |t| {
        t.cancel.store(true, Ordering::SeqCst);
        t.keep.set(false);
        t.log("Stopping…");
    });
    on("sqlmig.task", |t| t.save_task());
    on("sqlmig.tasks", |_| super::backup::open_tasks());
    on("sqlmig.runs", |t| t.past_runs());
    on("sqlmig.all", |t| t.tick_tables(true));
    on("sqlmig.none", |t| t.tick_tables(false));
    on("sqlmig.oall", |t| t.tick_objects(true));
    on("sqlmig.onone", |t| t.tick_objects(false));
    on("sqlmig.export", |t| t.export());
    on("sqlmig.verify", |t| t.verify());
    on("sqlmig.rollback", |t| t.rollback());
    on("sqlmig.lag", |t| t.lag());
    on("sqlmig.catch", |t| t.catch_up(false));
    on("sqlmig.keep", |t| t.catch_up(true));
    on("sqlmig.cut", |t| t.cutover());
    on("sqlmig.newdb", |t| t.sync_newdb());
    let on2 = |name: &str, f: fn(&Rc<MigTab>, usize)| {
        rt::on_arg(name, move |arg, _| {
            let Some((id, i)) = arg.split_once('|') else { return };
            if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
                f(&t, i);
            }
        })
    };
    on2("sqlmig.map", |t, i| t.toggle_mapping(i));
    on2("sqlmig.sql", |t, k| t.show_item(k, false));
    on2("sqlmig.rsql", |t, k| t.show_item(k, true));
    // for scripted checks: a migration tab ("sqlmig.open:SOURCE|TARGET" connection ids; none: the first connection)
    rt::on_arg("sqlmig.open", |arg, _| {
        let conns = menu::conns();
        let first = conns.iter().find(|c| menu::is_connected(&c.id)).or(conns.first()).map(|c| c.id.clone()).unwrap_or_default();
        let (src, tgt) = match arg.split_once('|') {
            Some((a, b)) => (a.to_string(), Some(b.to_string())),
            None if !arg.is_empty() => (arg.to_string(), None),
            None => (first, None),
        };
        let t = MigTab::new(&src, &Ctx::default(), tgt.as_deref());
        menu::add_tab(t, true);
    });
    // and its form: "sqlmig.set:NAME=VALUE" (a text box), "sqlmig.tick:NAME=1|0"
    rt::on_arg("sqlmig.set", |arg, _| {
        if let (Some(t), Some((n, v))) = (tab(""), arg.split_once('=')) {
            kit::set_text_of(t.root, n, v);
        }
    });
    rt::on_arg("sqlmig.tick", |arg, _| {
        if let (Some(t), Some((n, v))) = (tab(""), arg.split_once('=')) {
            kit::set_checked(t.root, n, v == "1");
            t.sync_newdb();
        }
    });
}

/// Opens the migration tab with this connection (and the database / schema of ctx) as the source.
pub fn open(conn: &str, ctx: &Ctx) {
    menu::add_tab(MigTab::new(conn, ctx, None), true);
}

/// Registers the actions (the scripted checks fire "sqlmig.open" before any tab exists).
pub fn init() {
    init_actions();
}

pub struct MigTab {
    id: String,
    conn: String,
    root: Rid,
    src: Rc<PlacePicker>,
    tgt: Rc<PlacePicker>,
    plan: RefCell<Option<plan::Plan>>,
    /// column mappings edited, by table index of the plan
    maps: RefCell<HashMap<usize, Vec<ColMap>>>,
    shown: RefCell<HashSet<usize>>,
    cancel: Arc<AtomicBool>,
    running: Cell<bool>,
    /// "keep catching up" runs
    keep: Cell<bool>,
    log: RefCell<String>,
    report: RefCell<Option<run::Report>>,
}

fn btn(name: &str, text: &str, action: &str, id: &str, extra: &str) -> String {
    format!(r#"<Button Name="{name}" Text="{}" OnClicked="{action}:{id}" {extra}/>"#, esc(text))
}

impl MigTab {
    pub fn new(conn: &str, ctx: &Ctx, target: Option<&str>) -> Rc<MigTab> {
        init_actions();
        let id = format!("migration-{}", records::uuid());
        let objects: String = OBJECTS.iter().map(|(k, l)| format!(r#"<Checkbox Name="sqlmig.ob.{k}" Text="{}" Checked="true"/>"#, esc(l))).collect();
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Migrate a database" TextSize="16" Slot.VAlign="Center"/>
    {analyze}{dry}{go}{stop}{verify}
    <Button Text="Save as task…" OnClicked="sqlmig.task:{id}"/><Button Text="Saved tasks…" OnClicked="sqlmig.tasks:{id}"/><Button Text="Past runs…" OnClicked="sqlmig.runs:{id}"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="Pick the source and the target, Analyze to review the type mapping and how every object converts, try it with a Dry run (into a throw-away database, dropped afterwards), then Migrate: tables, rows, then indexes, keys, views, routines, triggers and sequences. Every object it creates is recorded, so Rollback can undo it."/>
  <WrapBox Spacing="8">{src}{tgt}</WrapBox>
  <Border Class="card" Padding="10"><VBox Spacing="6">
    <WrapBox Spacing="10"><Checkbox Name="sqlmig.newdb" Text="Create a new target database" OnChanged="sqlmig.newdb:{id}" Slot.VAlign="Center"/><TextInput Name="sqlmig.newname" Placeholder="name of the new database" Width="230" Visibility="Collapsed"/></WrapBox>
    <Label Name="sqlmig.tstate" Class="muted" Text="" Wrap="true"/>
  </VBox></Border>
  <Border Class="card" Padding="10"><VBox Spacing="6">
    <Label Text="What to migrate" TextSize="14"/>
    <WrapBox Spacing="12">{objects}</WrapBox>
    <WrapBox Spacing="12">
      <Checkbox Name="sqlmig.backup" Text="Back up the target first when it is not empty" Checked="true"/>
      <Checkbox Name="sqlmig.replace" Text="Replace tables that exist on the target"/>
      <Checkbox Name="sqlmig.verifyafter" Text="Verify the rows afterwards" Checked="true"/>
      {batch}
    </WrapBox>
  </VBox></Border>
  <VBox Name="sqlmig.review" Spacing="6"/>
  <Label Name="sqlmig.status" Class="muted" Text="" Wrap="true"/>
  <ProgressBar Name="sqlmig.bar" Value="0" Visibility="Collapsed"/>
  <VBox Name="sqlmig.progress" Spacing="4"/>
  <VBox Name="sqlmig.report" Spacing="6"/>
  <Border Class="card" Padding="10"><VBox Spacing="6">
    <Label Text="Minimal downtime" TextSize="14"/>
    <Label Class="muted" Wrap="true" Text="After the migration the application can keep writing to the source: catch-up runs carry over new rows (by key) or changed rows (by an updated-at column, chosen per table after Analyze) until the lag is small. The cutover makes a last run, verifies, and tells you when to switch the application. Deleted rows are not caught up: the verification shows them."/>
    <WrapBox Spacing="8">{lag}{catch}{keep}<HBox Spacing="4"><Label Class="dim" Text="until the lag is at most" Slot.VAlign="Center"/><TextInput Name="sqlmig.until" Text="0" Width="70"/><Label Class="dim" Text="rows" Slot.VAlign="Center"/></HBox></WrapBox>
    <WrapBox Spacing="8"><Checkbox Name="sqlmig.ro" Text="Make the source read-only at the cutover" Tooltip="PostgreSQL, MySQL / MariaDB and SQL Server can be switched to read-only from here" Slot.VAlign="Center"/>{cut}</WrapBox>
    <VBox Name="sqlmig.lagbox" Spacing="2"/>
  </VBox></Border>
  <TextEditor Name="sqlmig.log" Language="SQL" ReadOnly="true" LineNumbers="false" Wrap="true" MinHeight="160" Height="220"/>
</VBox></ScrollBox></VBox>"#,
            analyze = btn("sqlmig.planbtn", "\u{f002} Analyze", "sqlmig.plan", &id, r#"Style="Primary""#),
            dry = btn("sqlmig.drybtn", "Dry run", "sqlmig.dry", &id, ""),
            go = btn("sqlmig.gobtn", "\u{f04b} Migrate", "sqlmig.go", &id, ""),
            stop = btn("sqlmig.stopbtn", "\u{f04d} Stop", "sqlmig.stop", &id, r#"Enabled="false""#),
            verify = btn("sqlmig.verifytop", "Verify", "sqlmig.verify", &id, r#"Tooltip="Row counts and checksums of every table on both sides""#),
            src = picker_xml("sqlmig.src", "Source", false),
            tgt = picker_xml("sqlmig.tgt", "Target", false),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlmig.batch" Text="1000" Width="90"/>"#),
            lag = btn("sqlmig.lagbtn", "Check the lag", "sqlmig.lag", &id, ""),
            catch = btn("sqlmig.catchbtn", "Catch up once", "sqlmig.catch", &id, ""),
            keep = btn("sqlmig.keepbtn", "Keep catching up", "sqlmig.keep", &id, ""),
            cut = btn("sqlmig.cutbtn", "Cutover…", "sqlmig.cut", &id, r#"Style="Primary""#),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let t = Rc::new(MigTab {
            id: id.clone(),
            conn: conn.into(),
            root,
            src: PlacePicker::new(root, "sqlmig.src"),
            tgt: PlacePicker::new(root, "sqlmig.tgt"),
            plan: RefCell::new(None),
            maps: RefCell::new(HashMap::new()),
            shown: RefCell::new(HashSet::new()),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Cell::new(false),
            keep: Cell::new(false),
            log: RefCell::new(String::new()),
            report: RefCell::new(None),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        LAST.with(|l| *l.borrow_mut() = id.clone());
        for picker in [&t.src, &t.tgt] {
            let tid = id.clone();
            picker.on_change(move || {
                if let Some(t) = tab(&tid) {
                    t.places_changed();
                }
            });
        }
        t.src.start(conn, &Ctx { name: None, ..ctx.clone() });
        // the target starts on another connected connection when there is one
        let other = target.map(String::from).or_else(|| menu::conns().into_iter().find(|c| c.id != conn && menu::is_connected(&c.id)).map(|c| c.id));
        t.tgt.start(other.as_deref().unwrap_or(conn), &Ctx::default());
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    /// A source or target changed: the plan is stale, the target is checked again.
    fn places_changed(self: &Rc<Self>) {
        if self.plan.borrow().is_some() {
            self.plan.borrow_mut().take();
            self.maps.borrow_mut().clear();
            self.shown.borrow_mut().clear();
            ui::clear(self.w("sqlmig.review"));
        }
        self.sync_newdb();
    }

    fn sync_newdb(self: &Rc<Self>) {
        let new = kit::checked(self.root, "sqlmig.newdb");
        ui::visible(self.w("sqlmig.newname"), new);
        let kind = self.tgt.kind();
        // file engines have one database: no new one from here
        let single = kind.is_some_and(|k| k.single_db() || k.is_http() && k != Kind::Clickhouse);
        ui::visible(self.w("sqlmig.newdb"), !single);
        if single && new {
            kit::set_checked(self.root, "sqlmig.newdb", false);
        }
        self.check_target();
    }

    /// Says whether the target exists and is empty.
    fn check_target(self: &Rc<Self>) {
        let cfg = self.config();
        let label = self.w("sqlmig.tstate");
        if cfg.target.conn.is_empty() || !menu::is_connected(&cfg.target.conn) {
            ui::set_text(label, "");
            return;
        }
        let id = self.id.clone();
        kit::bg(
            move || -> Result<(bool, Vec<String>, usize, Kind), String> {
                let kind = manager::live(&cfg.target.conn).map_err(|e| e.message)?.kind;
                let (e, t, o) = plan::target_state(&cfg, kind).map_err(|e| e.message)?;
                Ok((e, t, o, kind))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                let l = t.w("sqlmig.tstate");
                let (text, class) = match r {
                    Ok((false, _, _, _)) => ("The target database does not exist yet: it is created by the migration.".to_string(), "muted"),
                    Ok((true, tables, 0, _)) if tables.is_empty() => ("The target is empty.".into(), "good"),
                    Ok((true, tables, others, _)) => (format!("The target is not empty: {} tables{}{}. A backup is taken first (when ticked); tables of the same name stop the migration unless \"Replace tables\" is ticked.", tables.len(), if others > 0 { format!(" and {others} other objects") } else { String::new() }, if tables.is_empty() { String::new() } else { format!(" ({})", kit::one_line(&tables.join(", "), 160)) }), "warn"),
                    Err(e) => (e, "bad"),
                };
                ui::set_text(l, &text);
                ui::set_attr(l, "Class", class);
            },
        );
    }

    /// The migration as the form says.
    fn config(&self) -> MigrationCfg {
        let mut target = self.tgt.place.borrow().clone();
        let new = kit::checked(self.root, "sqlmig.newdb");
        if new {
            let name = kit::text_of(self.root, "sqlmig.newname").trim().to_string();
            if !name.is_empty() {
                target.db = Some(name);
                if let Some(k) = self.tgt.kind() {
                    target.schema = crate::views::sql::sqlcore::dialect::dialect(k).default_schema().map(String::from);
                }
            }
        }
        let o = |k: &str| kit::checked(self.root, &format!("sqlmig.ob.{k}"));
        let mut cfg = MigrationCfg {
            source: self.src.place.borrow().clone(),
            target,
            new_database: new,
            objects: Objects { data: o("data"), indexes: o("indexes"), foreign_keys: o("fks"), checks: o("checks"), views: o("views"), routines: o("routines"), triggers: o("triggers"), sequences: o("sequences") },
            batch: kit::text_of(self.root, "sqlmig.batch").trim().parse::<usize>().unwrap_or(1000).clamp(1, 100_000),
            backup: kit::checked(self.root, "sqlmig.backup"),
            replace_existing: kit::checked(self.root, "sqlmig.replace"),
            verify: kit::checked(self.root, "sqlmig.verifyafter"),
            ..Default::default()
        };
        if let Some(p) = self.plan.borrow().as_ref() {
            for (i, t) in p.tables.iter().enumerate() {
                if !kit::checked(self.root, &format!("sqlmig.t{i}")) {
                    continue;
                }
                let target = kit::text_of(self.root, &format!("sqlmig.tn{i}")).trim().to_string();
                let columns = match self.maps.borrow().get(&i) {
                    Some(cols) => cols
                        .iter()
                        .enumerate()
                        .map(|(j, c)| ColMap {
                            include: kit::checked(self.root, &format!("sqlmig.c{i}_{j}")),
                            target: Some(kit::text_of(self.root, &format!("sqlmig.cn{i}_{j}")).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| c.source.clone()),
                            type_: Some(kit::text_of(self.root, &format!("sqlmig.ct{i}_{j}")).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| c.type_.clone()),
                            ..c.clone()
                        })
                        .collect(),
                    None => t.map.columns.clone(),
                };
                cfg.tables.push(TableMap { source: t.map.source.clone(), target: if target.is_empty() { t.map.source.clone() } else { target }, columns });
                let choice = kit::combo(self.root, &format!("sqlmig.cu{i}"));
                let times: Vec<String> = t.info.columns.iter().filter(|c| copy::holds(&c.type_) == copy::Holds::Time).map(|c| c.name.clone()).collect();
                if choice > 0 {
                    if let Some(c) = times.get(choice as usize - 1) {
                        cfg.catchup.push(CatchUp { table: t.map.source.clone(), column: c.clone() });
                    }
                }
            }
            for (k, it) in p.items.iter().enumerate() {
                let w = self.w(&format!("sqlmig.o{k}"));
                if w != R_INVALID_ID && !kit::checked(self.root, &format!("sqlmig.o{k}")) {
                    cfg.skip.push(format!("{}:{}", it.kind, it.key));
                }
            }
        }
        cfg
    }

    // ---------- analyze ----------

    fn analyze(self: &Rc<Self>) {
        if self.running.get() {
            return;
        }
        let mut cfg = self.config();
        cfg.tables.clear();
        cfg.skip.clear();
        if let Some(e) = self.not_ready(&cfg) {
            return ui::set_text(self.w("sqlmig.status"), &e);
        }
        self.busy(true, "Reading both sides…");
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        cancel.store(false, Ordering::SeqCst);
        std::thread::spawn(move || {
            let id2 = id.clone();
            let r = plan::plan(&cfg, &cancel, &mut |s| {
                let s = s.to_string();
                let id = id2.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        ui::set_text(t.w("sqlmig.status"), &s);
                    }
                });
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                match r {
                    Ok(p) => t.render_plan(p),
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            });
        });
    }

    fn not_ready(&self, cfg: &MigrationCfg) -> Option<String> {
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
            return Some("Pick the source and the target.".into());
        }
        if !menu::is_connected(&cfg.source.conn) || !menu::is_connected(&cfg.target.conn) {
            return Some("Connect the source and the target first.".into());
        }
        if cfg.new_database && cfg.target.db.as_deref().unwrap_or("").is_empty() {
            return Some("Type the name of the new database.".into());
        }
        if cfg.source == cfg.target {
            return Some("The source and the target are the same database.".into());
        }
        None
    }

    fn render_plan(self: &Rc<Self>, p: plan::Plan) {
        let box_ = self.w("sqlmig.review");
        ui::clear(box_);
        self.maps.borrow_mut().clear();
        self.shown.borrow_mut().clear();
        let id = &self.id;
        let s = engine::summary(&p.items);
        let mut xml = format!(
            r#"<Border Class="card" Padding="10"><VBox Spacing="6"><WrapBox Spacing="8"><Label Text="Tables" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlmig.all:{id}"/><Button Text="None" OnClicked="sqlmig.none:{id}"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="{} → {}: rename a table on the target in its box; Columns… shows the type every column gets (editable). Catch up by: how minimal-downtime runs find new rows."/>"#,
            esc(p.from.map(|k| k.label()).unwrap_or("")),
            esc(p.to.map(|k| k.label()).unwrap_or(""))
        );
        for (i, t) in p.tables.iter().enumerate() {
            let times: Vec<String> = t.info.columns.iter().filter(|c| copy::holds(&c.type_) == copy::Holds::Time).map(|c| format!("changed: {}", c.name)).collect();
            let mut choices = vec![if t.info.key().is_some() { "by key (new rows)".to_string() } else { "no key: cannot catch up".to_string() }];
            choices.extend(times);
            let picked = choices.iter().position(|c| c.contains("updated")).unwrap_or(0);
            let refs: Vec<&str> = choices.iter().map(|s| s.as_str()).collect();
            let notes = if t.notes.is_empty() { String::new() } else { kit::plural(t.notes.len(), "note", "notes") };
            xml.push_str(&format!(
                r#"<VBox Spacing="2"><WrapBox Spacing="8"><Checkbox Name="sqlmig.t{i}" Text="{n}" Checked="true" MinWidth="170"/><Label Class="dim" Text="{rows}" Slot.VAlign="Center" MinWidth="70"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlmig.tn{i}" Text="{target}" Width="160" Tooltip="Name of the table on the target"/></HBox><Button Style="Flat" Text="Columns…" OnClicked="sqlmig.map:{id}|{i}"/>{cu}<Label Class="{nc}" Text="{exists}{notes}" Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlmig.m{i}" Spacing="2" Visibility="Collapsed" Slot.Padding="24,0,0,6"/></VBox>"#,
                n = esc(&t.map.source),
                rows = t.rows.map(|r| format!("~{} rows", kit::count(r.max(0) as u64))).unwrap_or_default(),
                target = esc(&t.map.target),
                cu = kit::combo_xml(&format!("sqlmig.cu{i}"), &refs, picked, r#"Width="190" Tooltip="Catch up by""#),
                nc = if t.exists { "warn" } else { "muted" },
                exists = if t.exists { "exists on the target · " } else { "" },
            ));
        }
        xml.push_str("</VBox></Border>");
        // the other objects
        xml.push_str(&format!(
            r#"<Border Class="card" Padding="10"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="Indexes, keys and other objects" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlmig.oall:{id}"/><Button Text="None" OnClicked="sqlmig.onone:{id}"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="{} as they are · {} converted with notes · {} not converted (kept in the report with their original DDL to write by hand) · {} left out"/>"#,
            p.items.iter().filter(|i| i.status == Status::Pending && i.notes.is_empty()).count(),
            p.items.iter().filter(|i| i.status == Status::Pending && !i.notes.is_empty()).count(),
            s["notConverted"].as_u64().unwrap_or(0),
            s["skipped"].as_u64().unwrap_or(0)
        ));
        if p.items.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="Nothing besides the tables."/>"#);
        }
        for (k, it) in p.items.iter().enumerate() {
            let (class, label) = match it.status {
                Status::NotConverted => ("bad", "not converted"),
                Status::Skipped => ("muted", "left out"),
                _ if !it.notes.is_empty() => ("warn", "with notes"),
                _ => ("good", "converts"),
            };
            let detail = if !it.error.is_empty() { it.error.clone() } else { it.notes.join("; ") };
            xml.push_str(&format!(
                r#"<VBox Spacing="0"><WrapBox Spacing="8"><Label Class="{class}" Text="{label}" Slot.VAlign="Center" Width="100"/><Checkbox Name="sqlmig.o{k}" Text="{}" Checked="{}"/><Button Style="Flat" Text="SQL" OnClicked="sqlmig.sql:{id}|{k}"/></WrapBox>{}</VBox>"#,
                esc(&it.label()),
                it.status != Status::Skipped,
                detail_xml(&detail)
            ));
        }
        xml.push_str("</VBox></Border>");
        if !p.notes.is_empty() {
            xml.push_str(&format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&p.notes.join(" · "))));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="6">{xml}</VBox>"#));
        let conflicts = p.conflicts();
        ui::set_text(
            self.w("sqlmig.status"),
            &format!(
                "{} tables, {} other objects. {}",
                p.tables.len(),
                p.items.len(),
                if !conflicts.is_empty() { format!("{} exist on the target already.", conflicts.join(", ")) } else if p.target_empty() { "The target is empty.".into() } else { "The target is not empty.".into() }
            ),
        );
        *self.plan.borrow_mut() = Some(p);
    }

    fn tick_tables(&self, on: bool) {
        let n = self.plan.borrow().as_ref().map(|p| p.tables.len()).unwrap_or(0);
        for i in 0..n {
            kit::set_checked(self.root, &format!("sqlmig.t{i}"), on);
        }
    }

    fn tick_objects(&self, on: bool) {
        let n = self.plan.borrow().as_ref().map(|p| p.items.len()).unwrap_or(0);
        for k in 0..n {
            kit::set_checked(self.root, &format!("sqlmig.o{k}"), on);
        }
    }

    fn toggle_mapping(&self, i: usize) {
        let box_ = self.w(&format!("sqlmig.m{i}"));
        if self.maps.borrow().contains_key(&i) {
            let shown = !self.shown.borrow_mut().remove(&i);
            if shown {
                self.shown.borrow_mut().insert(i);
            }
            ui::visible(box_, shown);
            return;
        }
        let Some(cols) = self.plan.borrow().as_ref().and_then(|p| p.tables.get(i)).map(|t| t.map.columns.clone()) else { return };
        ui::clear(box_);
        let mut xml = String::from(r#"<Label Class="dim" Text="Copy · column (type in the source) → name and type on the target"/>"#);
        for (j, c) in cols.iter().enumerate() {
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Checkbox Name="sqlmig.c{i}_{j}" Checked="{}" Text="{} ({})" MinWidth="200"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlmig.cn{i}_{j}" Text="{}" Width="130"/><TextInput Name="sqlmig.ct{i}_{j}" Text="{}" Width="160" Tooltip="Type on the target"/></HBox><Label Class="{}" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox>"#,
                c.include,
                esc(&c.source),
                esc(&c.source_type),
                esc(&c.target),
                esc(&c.type_),
                if c.note.is_some() { "warn" } else { "muted" },
                esc(c.note.as_deref().unwrap_or(""))
            ));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="2">{xml}</VBox>"#));
        ui::visible(box_, true);
        self.shown.borrow_mut().insert(i);
        self.maps.borrow_mut().insert(i, cols);
    }

    fn show_item(&self, k: usize, from_report: bool) {
        let it = if from_report { self.report.borrow().as_ref().and_then(|r| r.items.get(k).cloned()) } else { self.plan.borrow().as_ref().and_then(|p| p.items.get(k).cloned()) };
        let Some(it) = it else { return };
        let mut text = String::new();
        if !it.error.is_empty() {
            text.push_str(&format!("-- {}: {}\n", it.status.label(), it.error));
        }
        for n in &it.notes {
            text.push_str(&format!("-- note: {n}\n"));
        }
        if !it.sql.is_empty() {
            text.push_str("\n-- on the target:\n");
            for s in &it.sql {
                text.push_str(&format!("{s};\n"));
            }
        }
        if !it.original.is_empty() {
            text.push_str("\n-- on the source:\n");
            text.push_str(it.original.trim());
            text.push('\n');
        }
        kit::show_text(&it.label(), &text);
    }

    // ---------- running ----------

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
        let ed = self.w("sqlmig.log");
        set_editor(self.root, "sqlmig.log", &text);
        unsafe { Rtext_editor_scroll_to_line(ed, Rtext_editor_get_line_count(ed)) };
    }

    fn busy(&self, on: bool, status: &str) {
        self.running.set(on);
        for b in ["sqlmig.planbtn", "sqlmig.drybtn", "sqlmig.gobtn", "sqlmig.verifytop", "sqlmig.lagbtn", "sqlmig.catchbtn", "sqlmig.keepbtn", "sqlmig.cutbtn"] {
            ui::set_attr(self.w(b), "Enabled", if on { "false" } else { "true" });
        }
        ui::set_attr(self.w("sqlmig.stopbtn"), "Enabled", if on { "true" } else { "false" });
        if !status.is_empty() {
            ui::set_text(self.w("sqlmig.status"), status);
        }
    }

    fn start(self: &Rc<Self>, dry: bool) {
        if self.running.get() {
            return;
        }
        let cfg = self.config();
        if let Some(e) = self.not_ready(&cfg) {
            return ui::set_text(self.w("sqlmig.status"), &e);
        }
        if self.plan.borrow().is_some() && cfg.tables.is_empty() {
            return ui::set_text(self.w("sqlmig.status"), "Tick at least one table.");
        }
        if !dry {
            let Ok(l) = manager::live(&cfg.target.conn) else { return };
            if l.read_only() {
                return ui::set_text(self.w("sqlmig.status"), "The target connection is read-only.");
            }
            let name = menu::conn(&cfg.target.conn).map(|c| c.name).unwrap_or_default();
            let what = if cfg.new_database { format!("creates the database {} on {name}", cfg.target.db.clone().unwrap_or_default()) } else { format!("writes into {}", engine::place_label(&cfg.target)) };
            let extra = if cfg.replace_existing { " Tables of the same name there are DROPPED and created again." } else { "" };
            let prod = if l.env() == "prod" { " (PRODUCTION)" } else { "" };
            if !kit::confirm_action("Migrate", &format!("The migration {what}{prod}.{extra} Everything it creates is recorded for Rollback.", ), "Migrate", !cfg.replace_existing && l.env() != "prod") {
                return;
            }
        }
        self.run(cfg, dry);
    }

    fn run(self: &Rc<Self>, cfg: MigrationCfg, dry: bool) {
        // the progress rows, one per table (filled from the events)
        let names: Vec<(String, String)> = if cfg.tables.is_empty() { Vec::new() } else { cfg.tables.iter().map(|t| (t.source.clone(), t.target.clone())).collect() };
        let mut xml = String::new();
        for (i, (s, t)) in names.iter().enumerate() {
            xml.push_str(&format!(r#"<WrapBox Spacing="8"><Label Text="{}" MinWidth="160" Slot.VAlign="Center"/><ProgressBar Name="sqlmig.p{i}" Value="0" Width="200" Slot.VAlign="Center"/><Label Name="sqlmig.pl{i}" Class="muted" Text="waiting" Slot.VAlign="Center"/></WrapBox>"#, esc(&if s == t { s.clone() } else { format!("{s} → {t}") })));
        }
        let pbox = self.w("sqlmig.progress");
        ui::clear(pbox);
        ui::add_xml(pbox, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        ui::clear(self.w("sqlmig.report"));
        ui::visible(self.w("sqlmig.bar"), true);
        self.log.borrow_mut().clear();
        self.log(&format!("{} {} → {}", if dry { "Dry run:" } else { "Migration:" }, engine::place_label(&cfg.source), engine::place_label(&cfg.target)));
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true, if dry { "Dry run…" } else { "Migrating…" });
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        let target = cfg.target.conn.clone();
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let r = run::migrate(&cfg, dry, &cancel, &mut |e| {
                if matches!(e, run::MEv::Table { .. } | run::MEv::Phase(..)) {
                    if last.elapsed().as_millis() < 150 {
                        return;
                    }
                    last = std::time::Instant::now();
                }
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                ui::visible(t.w("sqlmig.bar"), false);
                menu::structure_changed(&target);
                match r {
                    Ok(rep) => {
                        ui::set_text(t.w("sqlmig.status"), &if rep.ok { rep.summary_line() } else { format!("{} — {}", rep.error.clone().unwrap_or_else(|| "some objects failed".into()), rep.summary_line()) });
                        if rep.ok {
                            crate::views::toast(if rep.dry { "The dry run is done" } else { "The migration is done" });
                        }
                        t.render_report(rep);
                    }
                    Err(e) => {
                        ui::set_text(t.w("sqlmig.status"), &e.message);
                        t.log(&e.message);
                    }
                }
            });
        });
    }

    fn event(&self, e: run::MEv) {
        match e {
            run::MEv::Log(s) => self.log(&s),
            run::MEv::Phase(s, p) => {
                ui::set_text(self.w("sqlmig.status"), &s);
                unsafe { Rprogress_bar_set_value(self.w("sqlmig.bar"), p) };
            }
            run::MEv::Table { index, rows, total, rate } => {
                let p = self.w(&format!("sqlmig.p{index}"));
                if p != R_INVALID_ID {
                    let f = total.filter(|t| *t > 0).map(|t| (rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                    unsafe { Rprogress_bar_set_value(p, f) };
                }
                ui::set_text(self.w(&format!("sqlmig.pl{index}")), &format!("{}{} rows · {} rows/s", kit::count(rows), total.map(|t| format!(" of {}", kit::count(t))).unwrap_or_default(), kit::count(rate as u64)));
            }
            run::MEv::TableDone { index, ok } => {
                let p = self.w(&format!("sqlmig.p{index}"));
                if p != R_INVALID_ID && ok {
                    unsafe { Rprogress_bar_set_value(p, 1.0) };
                }
                let l = self.w(&format!("sqlmig.pl{index}"));
                ui::set_text(l, if ok { "✓ copied" } else { "✗ failed: see the log" });
                ui::set_attr(l, "Class", if ok { "good" } else { "bad" });
            }
            run::MEv::Item(_) => {}
        }
    }

    // ---------- the report ----------

    fn render_report(&self, rep: run::Report) {
        let box_ = self.w("sqlmig.report");
        ui::clear(box_);
        let id = &self.id;
        let mut xml = format!(
            r#"<Border Class="card" Padding="10"><VBox Spacing="4"><WrapBox Spacing="8"><Label Text="{}" TextSize="14" Slot.VAlign="Center"/>{}{}{}</WrapBox>
  <Label Class="{}" Wrap="true" Text="{}"/>"#,
            if rep.dry { "Dry run report" } else { "Migration report" },
            btn("sqlmig.exportbtn", "Export what needs a hand…", "sqlmig.export", id, ""),
            btn("sqlmig.verifybtn", "Verify again", "sqlmig.verify", id, ""),
            if rep.dry || rep.journal.rolled_back { String::new() } else { btn("sqlmig.rollbackbtn", "Rollback…", "sqlmig.rollback", id, r#"Class="danger""#) },
            if rep.ok { "good" } else { "bad" },
            esc(&format!("{}{}{}", rep.summary_line(), rep.error.as_ref().map(|e| format!(" · {e}")).unwrap_or_default(), if rep.dry && !rep.dry_place.is_empty() { format!(" · ran in {}", rep.dry_place) } else { String::new() }))
        );
        if let Some(b) = &rep.journal.backup {
            xml.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Backup of the target before the migration: {b}"))));
        }
        for (k, it) in rep.items.iter().enumerate() {
            let class = match it.status {
                Status::Created => "good",
                Status::Notes => "warn",
                Status::NotConverted | Status::Failed => "bad",
                _ => "muted",
            };
            let mut detail = if !it.error.is_empty() { it.error.clone() } else { it.notes.join("; ") };
            if let Some(r) = it.rows {
                detail = format!("{} rows{}{}", kit::count(r), if detail.is_empty() { "" } else { " · " }, detail);
            }
            xml.push_str(&format!(
                r#"<VBox Spacing="0"><WrapBox Spacing="8"><Label Class="{class}" Text="{}" Width="100" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/><Button Style="Flat" Text="SQL" OnClicked="sqlmig.rsql:{id}|{k}"/></WrapBox>{}</VBox>"#,
                esc(if it.status == Status::Notes { "with notes" } else { it.status.label() }),
                esc(&it.label()),
                detail_xml(&detail)
            ));
        }
        if !rep.verify.is_empty() {
            xml.push_str(r#"<Label Text="Verification" TextSize="14"/>"#);
            for c in &rep.verify {
                xml.push_str(&format!(r#"<Label Class="{}" Wrap="true" Text="{}"/>"#, if c.equal { "good" } else { "bad" }, esc(&c.line())));
            }
        }
        for n in &rep.notes {
            xml.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(n)));
        }
        xml.push_str("</VBox></Border>");
        ui::add_xml(box_, &xml);
        *self.report.borrow_mut() = Some(rep);
    }

    fn export(&self) {
        let Some(rep) = self.report.borrow().clone() else { return };
        let text = engine::export_not_converted(&rep.items, &rep.source_label, &rep.target_label);
        let Some(path) = kit::save_file("Save what needs a hand", "migration-to-fix.sql", "") else { return };
        match crate::os::fs::write(&path, text) {
            Ok(()) => crate::views::toast("Saved"),
            Err(e) => crate::views::toast_error(&e.to_string()),
        }
    }

    fn verify(self: &Rc<Self>) {
        if self.running.get() {
            return;
        }
        let cfg = self.config();
        let target = self.report.borrow().as_ref().filter(|r| !r.dry).map(|r| r.target.clone()).unwrap_or(cfg.target.clone());
        let vcfg = verify::VerifyCfg { source: cfg.source.clone(), target, tables: cfg.tables.iter().map(|t| (t.source.clone(), t.target.clone())).collect(), samples: 5 };
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true, "Verifying…");
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let r = verify::verify(&vcfg, &cancel, &mut |_| {});
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                match r {
                    Ok(checks) => {
                        let bad = checks.iter().filter(|c| !c.equal).count();
                        for c in &checks {
                            t.log(&c.line());
                        }
                        ui::set_text(t.w("sqlmig.status"), &if bad == 0 { format!("Verified: all {} tables are equal.", checks.len()) } else { format!("Verified: {bad} of {} tables differ (see the log).", checks.len()) });
                        if let Some(rep) = t.report.borrow_mut().as_mut() {
                            rep.verify = checks;
                        }
                        let rep = t.report.borrow().clone();
                        if let Some(rep) = rep {
                            t.render_report(rep);
                        }
                    }
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            });
        });
    }

    fn rollback(self: &Rc<Self>) {
        let Some(rep) = self.report.borrow().clone() else { return };
        self.rollback_run(rep);
    }

    fn rollback_run(self: &Rc<Self>, rep: run::Report) {
        if rep.dry || rep.journal.rolled_back || self.running.get() {
            return;
        }
        let what = match &rep.journal.container {
            Some((k, n)) => format!("This drops the {k} {n} the migration created, with everything in it."),
            None => format!("This drops the {} objects the migration created on {}.", rep.journal.created.len(), rep.target_label),
        };
        let with_backup = rep.journal.container.is_none() && rep.journal.backup.is_some() && !rep.journal.replaced.is_empty();
        let body = format!(r#"<Label Text="{}" Wrap="true"/>{}"#, esc(&what), if with_backup { format!(r#"<Checkbox Name="sqlmig.rbk" Text="{}" Checked="true"/>"#, esc(&format!("Restore the backup taken before instead (the tables {} were replaced): the whole target database comes back as it was", rep.journal.replaced.join(", ")))) } else { String::new() });
        let pick = Rc::new(Cell::new(false));
        let p2 = pick.clone();
        if kit::dialog("Rollback", 520, &body, &[("ok", "Roll back", "danger")], "Cancel", |_| {}, move |_, c| {
            p2.set(find(c, "sqlmig.rbk") != R_INVALID_ID && kit::checked(c, "sqlmig.rbk"));
            raven_step_close()
        }) != 1
        {
            return;
        }
        let use_backup = pick.get();
        self.busy(true, "Rolling back…");
        let (id, rid, conn) = (self.id.clone(), rep.id.clone(), rep.target.conn.clone());
        std::thread::spawn(move || {
            let id2 = id.clone();
            let r = run::rollback(&rid, use_backup, &mut |s| {
                let (s, id) = (s.to_string(), id2.clone());
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.log(&s);
                    }
                });
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                menu::structure_changed(&conn);
                match r {
                    Ok(rep) => {
                        ui::set_text(t.w("sqlmig.status"), "Rolled back.");
                        crate::views::toast("The migration was rolled back");
                        t.render_report(rep);
                    }
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            });
        });
    }

    fn past_runs(self: &Rc<Self>) {
        let list = run::reports();
        if list.is_empty() {
            return crate::views::toast("No migration has run yet");
        }
        let mut body = String::from(r#"<Label Class="muted" Wrap="true" Text="Open a report to see its objects, export what needs a hand, verify again or roll it back."/>"#);
        for (i, r) in list.iter().enumerate().take(40) {
            let when = records::iso(r["started"].as_i64().unwrap_or(0));
            body.push_str(&format!(
                r#"<HBox Spacing="8"><Button Text="Open" OnClicked="sqld.btn:{i}" Slot.VAlign="Top"/><Label Class="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center" Text="{}"/></HBox>"#,
                if r["ok"].as_bool() == Some(true) { "good" } else { "bad" },
                esc(&format!("{} UTC · {}{} → {} · {}{}", when.replace('T', " ").chars().take(16).collect::<String>(), if r["dry"].as_bool() == Some(true) { "dry run · " } else { "" }, r["sourceLabel"].as_str().unwrap_or(""), r["targetLabel"].as_str().unwrap_or(""), r["summaryLine"].as_str().unwrap_or(""), if r["rolledBack"].as_bool() == Some(true) { " · rolled back" } else { "" }))
            ));
        }
        let picked = Rc::new(Cell::new(-1i32));
        let p2 = picked.clone();
        kit::dialog("Past migrations", 640, &body, &[], "Close", |_| {}, move |v, _| {
            if let Ok(i) = v.parse::<i32>() {
                p2.set(i);
                return raven_step_close();
            }
            kit::Step::Close(0)
        });
        let i = picked.get();
        if i < 0 {
            return;
        }
        let Some(rep) = list.get(i as usize).and_then(|r| r["id"].as_str()).and_then(run::report) else { return };
        ui::set_text(self.w("sqlmig.status"), &rep.summary_line());
        self.render_report(rep);
    }

    // ---------- minimal downtime ----------

    fn render_lag(&self, lag: &[catchup::Lag]) {
        let box_ = self.w("sqlmig.lagbox");
        ui::clear(box_);
        let total: u64 = lag.iter().map(|l| l.lag).sum();
        let mut xml = format!(r#"<Label Class="{}" Text="{}"/>"#, if total == 0 { "good" } else { "warn" }, esc(&format!("Lag: {} rows in all ({})", kit::count(total), records::now_iso().get(11..19).unwrap_or(""))));
        for l in lag {
            let text = match &l.error {
                Some(e) => format!("{}: {e}", l.table),
                None => format!("{}: {} behind · by {} · mark {}{}", l.table, kit::count(l.lag), l.mode, kit::one_line(&l.mark, 40), if l.copied > 0 { format!(" · {} caught up", kit::count(l.copied)) } else { String::new() }),
            };
            xml.push_str(&format!(r#"<Label Class="{}" Wrap="true" Text="{}"/>"#, if l.error.is_some() { "bad" } else if l.lag == 0 { "muted" } else { "warn" }, esc(&text)));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="2">{xml}</VBox>"#));
    }

    /// The configuration for catch-up work (the target of the last real run when there is one).
    fn live_cfg(&self) -> Option<MigrationCfg> {
        let mut cfg = self.config();
        if let Some(r) = self.report.borrow().as_ref().filter(|r| !r.dry) {
            cfg.target = r.target.clone();
            if cfg.tables.is_empty() {
                cfg.tables = MigrationCfg::from_json(&r.cfg).tables;
            }
        }
        if let Some(e) = self.not_ready(&MigrationCfg { new_database: false, ..cfg.clone() }) {
            ui::set_text(self.w("sqlmig.status"), &e);
            return None;
        }
        Some(cfg)
    }

    fn lag(self: &Rc<Self>) {
        let Some(cfg) = self.live_cfg() else { return };
        self.busy(true, "Measuring the lag…");
        let id = self.id.clone();
        kit::bg(
            move || catchup::lag(&cfg, &AtomicBool::new(false)),
            move |r| {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                match r {
                    Ok(l) => {
                        t.render_lag(&l);
                        ui::set_text(t.w("sqlmig.status"), "");
                    }
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            },
        );
    }

    fn catch_up(self: &Rc<Self>, keep: bool) {
        if self.running.get() {
            return;
        }
        let Some(cfg) = self.live_cfg() else { return };
        let until: u64 = kit::text_of(self.root, "sqlmig.until").trim().parse().unwrap_or(0);
        self.cancel.store(false, Ordering::SeqCst);
        self.keep.set(keep);
        self.busy(true, if keep { "Catching up until the lag is small (Stop ends it)…" } else { "Catching up…" });
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let post = |e: run::MEv, id: &str| {
                let id = id.to_string();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            };
            let rounds = if keep { 100_000 } else { 1 };
            let mut result = Ok(Vec::new());
            for _ in 0..rounds {
                let r = catchup::catch_up(&cfg, &cancel, &mut |e| post(e, &id));
                let done = match &r {
                    Ok(l) => l.iter().map(|x| x.lag).sum::<u64>() <= until || !keep,
                    Err(_) => true,
                };
                if let Ok(l) = &r {
                    let (l, id2) = (l.clone(), id.clone());
                    rt::post(move || {
                        if let Some(t) = tab(&id2) {
                            t.render_lag(&l);
                        }
                    });
                }
                result = r;
                if done || cancel.load(Ordering::SeqCst) {
                    break;
                }
                for _ in 0..50 {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                t.keep.set(false);
                match result {
                    Ok(l) => ui::set_text(t.w("sqlmig.status"), &format!("Caught up: lag {} rows.", l.iter().map(|x| x.lag).sum::<u64>())),
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            });
        });
    }

    fn cutover(self: &Rc<Self>) {
        if self.running.get() {
            return;
        }
        let Some(cfg) = self.live_cfg() else { return };
        let ro = kit::checked(self.root, "sqlmig.ro");
        let skind = manager::live(&cfg.source.conn).map(|l| l.kind).ok();
        let ro_text = match (ro, skind.and_then(|k| catchup::read_only_sql(k, cfg.source.db.as_deref().unwrap_or("")))) {
            (true, Some((_, _, what))) => format!(" The source is made read-only first: {what}."),
            (true, None) => " The source cannot be made read-only from here: untick it and stop the writes of your application yourself.".into(),
            _ => " Stop the writes of your application to the source first (or tick \"Make the source read-only\").".into(),
        };
        if !kit::confirm_action("Cutover", &format!("A last catch-up runs until nothing is left, then every table is verified.{ro_text}"), "Cut over", ro) {
            return;
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true, "Cutover…");
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let r = catchup::cutover(&cfg, ro, &cancel, &mut |e| {
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false, "");
                match r {
                    Ok(c) => {
                        t.render_lag(&c.lag);
                        for v in &c.verify {
                            t.log(&v.line());
                        }
                        let mut msg = c.message.clone();
                        if let Some(u) = &c.undo {
                            msg.push_str(&format!(" To make the source writable again: {u};"));
                        }
                        ui::set_text(t.w("sqlmig.status"), &msg);
                        let l = t.w("sqlmig.status");
                        ui::set_attr(l, "Class", if c.ready { "good" } else { "warn" });
                        kit::show_text(if c.ready { "Ready to switch" } else { "Not ready yet" }, &format!("{msg}\n\n{}", c.verify.iter().map(|v| v.line()).collect::<Vec<_>>().join("\n")));
                    }
                    Err(e) => ui::set_text(t.w("sqlmig.status"), &e.message),
                }
            });
        });
    }

    fn save_task(&self) {
        let cfg = self.config();
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
            return crate::views::toast("Pick the source and the target first");
        }
        let Some(name) = ask("Save as task", "Name of the task", &format!("Migrate {} to {}", engine::place_label(&cfg.source), engine::place_label(&cfg.target))) else { return };
        let body = format!(r#"<Label Text="When the task runs, it:" Wrap="true"/>{}"#, kit::combo_xml("sqlmig.taction", &["migrates (the whole migration)", "catches up once (minimal downtime)", "verifies the tables"], 1, r#"Width="340""#));
        let pick = Rc::new(Cell::new(-1));
        let p2 = pick.clone();
        if kit::dialog("Save as task", 460, &body, &[("ok", "Save", "primary")], "Cancel", |_| {}, move |_, c| {
            p2.set(kit::combo(c, "sqlmig.taction"));
            raven_step_close()
        }) != 1
        {
            return;
        }
        let action = ["migrate", "catchup", "verify"][pick.get().clamp(0, 2) as usize];
        let cfg = MigrationCfg { task_action: action.into(), ..cfg };
        let task = tasks::Task { id: records::uuid(), kind: "migration".into(), name: name.clone(), conn_id: cfg.source.conn.clone(), config: cfg.to_json(), ..Default::default() };
        match tasks::save(&task) {
            Ok(()) => crate::views::toast(&format!("Saved the task \"{name}\" (Saved tasks… runs or schedules it)")),
            Err(e) => crate::views::toast_error(&e.message),
        }
    }
}

/// The notes / error of an object, on a line of their own under it (they wrap on a phone).
fn detail_xml(detail: &str) -> String {
    if detail.trim().is_empty() {
        return String::new();
    }
    format!(r#"<Label Class="muted" Wrap="true" Text="{}" Slot.Padding="108,0,0,4"/>"#, esc(&kit::one_line(detail, 400)))
}

fn raven_step_close() -> kit::Step {
    kit::Step::Close(1)
}

impl Tab for MigTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "migration"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Migrate database".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        if self.running.get() && !kit::confirm_action("Migrate database", "Work is still running. Stop it? (What the migration created so far is in its report: Past runs… can roll it back.)", "Stop and close", true) {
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
