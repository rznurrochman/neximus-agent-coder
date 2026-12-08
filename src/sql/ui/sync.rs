//! The Sync tab of the SQL menu: one-way (structure and / or rows), two-way (rows, with conflicts) or continuous
//! (new rows every N minutes) between any two connections / databases / schemas. Preview (a dry run: nothing is
//! changed) lists what would change per table, the conflicts to pick and the scripts; Apply backs up the tables
//! that change, then runs the statements (a typed confirmation first when it drops or deletes much), with a live log
//! and a summary. The configuration (tables, columns, filters, renames, the conflict rule) can be saved as a task
//! of kind "sync" (Saved tasks schedules it); a continuous sync runs as a background job of the app (Background
//! tasks menu). The engine is src/sql/sync.rs.
mod tables;
mod view;

use super::compare::pick::{picker_xml, PlacePicker};
use super::compare::{ask, set_editor};
use super::grid::{Grid, Hooks};
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::Place;
use crate::views::sql::sqlcore::sync::{self as engine, continuous, ApplyOpts, Pick, Plan, SyncCfg, TableRule};
use crate::views::sql::sqlcore::{manager, records, tasks, Ctx};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<SyncTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<SyncTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

const MODES: [&str; 3] = ["One way: source → target", "Two-way: both sides", "Continuous: new rows every few minutes"];
const MODE_KEYS: [&str; 3] = ["oneway", "twoway", "continuous"];
const CONFLICTS: [&str; 3] = ["The source wins", "The newest wins (updated-at column)", "Ask me per row"];
const CONFLICT_KEYS: [&str; 3] = ["source", "newest", "ask"];

/// The actions of the Sync tabs (also called when the SQL menu is built, for "sqlsy.open").
pub fn init() {
    init_actions();
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<SyncTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlsy.preview", |t| t.preview(false));
    on("sqlsy.apply", |t| t.apply());
    on("sqlsy.stop", |t| t.stop());
    on("sqlsy.swap", |t| t.swap());
    on("sqlsy.task", |t| t.save_task());
    on("sqlsy.tasks", |_| super::backup::open_tasks());
    on("sqlsy.all", |t| t.tick_tables(true));
    on("sqlsy.none", |t| t.tick_tables(false));
    on("sqlsy.reload", |t| t.reload_tables());
    on("sqlsy.bgstart", |t| t.bg_start());
    on("sqlsy.bgstop", |t| t.bg_stop());
    on("sqlsy.pick-source", |t| t.pick_all(Pick::Source));
    on("sqlsy.pick-target", |t| t.pick_all(Pick::Target));
    on("sqlsy.pick-skip", |t| t.pick_all(Pick::Skip));
    on("sqlsy.backups", |_| open_backups());
    rt::on_arg("sqlsy.cols", |arg, _| {
        let Some((id, i)) = arg.split_once('|') else { return };
        if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
            t.toggle_columns(i);
        }
    });
    // for scripted checks: the Sync tab of a connection ("sqlsy.open:<connection id>"), or of the first one
    // ("sqlsy.open:<source>~<target>~<mode key>~preview": the target, the mode, then a preview a moment later)
    rt::on_arg("sqlsy.open", |arg, _| {
        let parts: Vec<&str> = arg.split('~').collect();
        let conn = parts.first().copied().unwrap_or("");
        let id = if conn.is_empty() { menu::conns().first().map(|c| c.id.clone()).unwrap_or_default() } else { conn.to_string() };
        if id.is_empty() {
            return;
        }
        let t = open(&id, &Ctx::default());
        if let Some(target) = parts.get(1).filter(|s| !s.is_empty()) {
            t.tgt.start(target, &Ctx::default());
        }
        if let Some(m) = parts.get(2).and_then(|m| MODE_KEYS.iter().position(|k| k == m)) {
            kit::set_combo(t.root, "sqlsy.mode", m as i32);
            t.mode_changed();
        }
        if parts.get(3) == Some(&"preview") {
            let tid = t.id.clone();
            rt::later(2.5, move || {
                if let Some(t) = tab(&tid) {
                    t.preview(false);
                }
            });
        }
    });
}

fn open_backups() {
    let dir = engine::apply::backup_dir();
    let _ = crate::os::fs::create_dir_all(&dir);
    let _ = crate::os::process::Command::new("xdg-open").arg(&dir).spawn();
}

/// What the tab holds between the clicks.
#[derive(Default)]
struct St {
    /// the source's tables as listed
    tables: Vec<String>,
    /// the rules of a loaded task (what the screen does not show yet)
    saved: HashMap<String, TableRule>,
    /// loaded column lists: table index -> [(name, type, is key)]
    cols: HashMap<usize, Vec<(String, String, bool)>>,
    shown: std::collections::HashSet<usize>,
    /// the last preview and the configuration it was made for
    plan: Option<Arc<Plan>>,
    plan_sig: String,
    /// the conflicts listed (table index in the plan, conflict index) in the order of their combos
    conflicts: Vec<(usize, usize)>,
    running: bool,
    log: String,
    /// the saved task the tab edits
    task: Option<tasks::Task>,
    /// a table to tick alone when the list comes (opened from a table)
    only: Option<String>,
}

pub struct SyncTab {
    id: String,
    conn: String,
    root: Rid,
    src: Rc<PlacePicker>,
    tgt: Rc<PlacePicker>,
    grid: Rc<Grid>,
    st: RefCell<St>,
    cancel: Arc<AtomicBool>,
}

/// Opens a Sync tab with this connection (and database / schema / table of ctx) as the source.
pub fn open(conn: &str, ctx: &Ctx) -> Rc<SyncTab> {
    let t = SyncTab::new(conn, ctx);
    menu::add_tab(t.clone(), true);
    t
}

/// Opens a Sync tab from a compare: the same places, the structure and / or the rows.
pub fn open_from_compare(source: &Place, target: &Place, table: Option<&str>, target_table: Option<&str>, data: bool) {
    let ctx = Ctx { db: source.db.clone(), schema: source.schema.clone(), name: table.map(String::from), ..Default::default() };
    let t = open(&source.conn, &ctx);
    t.tgt.start(&target.conn, &Ctx { db: target.db.clone(), schema: target.schema.clone(), ..Default::default() });
    kit::set_checked(t.root, "sqlsy.schema", !data);
    kit::set_checked(t.root, "sqlsy.data", data);
    if let (Some(a), Some(b)) = (table, target_table) {
        if a != b {
            let mut r = TableRule::new(a);
            r.target = b.to_string();
            t.st.borrow_mut().saved.insert(a.to_string(), r);
        }
    }
}

/// Opens a saved sync task in a Sync tab (Saved tasks › Edit).
pub fn open_task(task: &tasks::Task) {
    let cfg = SyncCfg::from_json(&task.config);
    let ctx = Ctx { db: cfg.source.db.clone(), schema: cfg.source.schema.clone(), ..Default::default() };
    let t = SyncTab::new(&cfg.source.conn, &ctx);
    t.load_cfg(&cfg);
    t.st.borrow_mut().task = Some(task.clone());
    menu::add_tab(t.clone(), true);
    t.status(&format!("Editing the task \"{}\": Save as task… keeps the changes.", task.name));
}

impl SyncTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<SyncTab> {
        init_actions();
        let id = format!("sync-{}", records::uuid());
        let dir = engine::apply::backup_dir();
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Name="sqlsy.scroll" Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8">
    <Label Text="Sync" TextSize="16" Slot.VAlign="Center"/>
    {mode}
    <Button Name="sqlsy.go" Text="&#xf06e; Preview" Tooltip="A dry run: shows what would change, changes nothing" OnClicked="sqlsy.preview:{id}"/>
    <Button Name="sqlsy.applybtn" Text="&#xf04b; Apply…" Style="Primary" Tooltip="Backs up the tables that change, then syncs (after a confirmation)" OnClicked="sqlsy.apply:{id}"/>
    <Button Name="sqlsy.stopbtn" Text="&#xf04d; Stop" OnClicked="sqlsy.stop:{id}" Enabled="false"/>
    <Button Text="Swap sides" OnClicked="sqlsy.swap:{id}"/>
    <Button Text="Save as task…" OnClicked="sqlsy.task:{id}"/>
    <Button Text="Saved tasks…" OnClicked="sqlsy.tasks:{id}"/>
  </WrapBox>
  <Label Name="sqlsy.help" Class="muted" Wrap="true" Text=""/>
  <WrapBox Spacing="8">{src}{tgt}</WrapBox>
  <Border Class="card" Padding="10"><VBox Spacing="8">
    <WrapBox Name="sqlsy.o1" Spacing="14">
      <VBox Spacing="4"><Checkbox Name="sqlsy.schema" Text="Structure (tables)"/><Checkbox Name="sqlsy.objects" Text="Views, routines, triggers too"/><Checkbox Name="sqlsy.drops" Text="Drop what only the target has"/></VBox>
      <VBox Spacing="4"><Checkbox Name="sqlsy.data" Text="Rows" Checked="true"/><Checkbox Name="sqlsy.ins" Text="Insert missing rows" Checked="true"/><Checkbox Name="sqlsy.upd" Text="Update different rows" Checked="true"/><Checkbox Name="sqlsy.del" Text="Delete rows only the target has"/></VBox>
    </WrapBox>
    <VBox Name="sqlsy.o2" Spacing="6">{conflict}<Label Class="muted" Wrap="true" Text="Rows changed on one side go to the other. A delete goes over only when the other side did not change the row; the first sync never deletes. The state of the last sync is kept in the data folder."/></VBox>
    <VBox Name="sqlsy.o3" Spacing="6"><WrapBox Spacing="12">
      {every}{batch}
      <Button Name="sqlsy.bgon" Text="&#xf04b; Run in the background" OnClicked="sqlsy.bgstart:{id}" Slot.VAlign="End"/>
      <Button Name="sqlsy.bgoff" Text="&#xf04d; Stop the background job" OnClicked="sqlsy.bgstop:{id}" Slot.VAlign="End"/>
    </WrapBox><Label Name="sqlsy.bgstatus" Class="muted" Wrap="true" Text=""/></VBox>
    <WrapBox Spacing="8"><Checkbox Name="sqlsy.backup" Text="Back up the tables that change first" Checked="true" Slot.VAlign="Center"/><Button Style="Flat" Text="&#xf07b;  Backup folder" Tooltip="{dir} (opens it)" OnClicked="sqlsy.backups:{id}"/></WrapBox>
  </VBox></Border>
  <WrapBox Spacing="8"><Label Text="Tables and mapping" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlsy.all:{id}"/><Button Text="None" OnClicked="sqlsy.none:{id}"/><Button Text="&#xf021;" Style="Flat" Tooltip="List the tables again" OnClicked="sqlsy.reload:{id}"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="Rename a table on the target in its box; the filter is a WHERE of the source. Columns… chooses and renames columns, the target's filter, the updated-at column."/>
  <VBox Name="sqlsy.tables" Spacing="4"/>
  <Label Name="sqlsy.status" Class="muted" Wrap="true" Selectable="true" Text="Pick the source and the target, then Preview."/>
  <TabView Name="sqlsy.views" MinHeight="420">
    <VBox Slot.Title="Preview" Spacing="6"><Custom Name="sqlsy.grid" Clip="true" Slot.Fill="1" MinHeight="300"/><Label Name="sqlsy.notes" Class="muted" Wrap="true" Selectable="true" Text=""/></VBox>
    <VBox Slot.Title="Conflicts" Spacing="6">
      <WrapBox Spacing="8"><Button Text="All: source" OnClicked="sqlsy.pick-source:{id}"/><Button Text="All: target" OnClicked="sqlsy.pick-target:{id}"/><Button Text="All: skip" OnClicked="sqlsy.pick-skip:{id}"/></WrapBox><Label Class="muted" Wrap="true" Text="Skipped rows stay as they are on both sides and come back at the next sync."/>
      <ScrollBox Slot.Fill="1" MinHeight="300"><VBox Name="sqlsy.conflicts" Spacing="4" Slot.Padding="2"/></ScrollBox>
    </VBox>
    <VBox Slot.Title="Script" Spacing="6"><TextEditor Name="sqlsy.sql" Language="SQL" ReadOnly="true" Slot.Fill="1" MinHeight="340"/></VBox>
    <VBox Slot.Title="Log" Spacing="6"><TextEditor Name="sqlsy.log" ReadOnly="true" LineNumbers="false" Wrap="true" Slot.Fill="1" MinHeight="340"/></VBox>
  </TabView>
</VBox></ScrollBox></VBox>"#,
            mode = kit::combo_xml("sqlsy.mode", &MODES, 0, ""),
            conflict = kit::field("When a row changed on both sides", &kit::combo_xml("sqlsy.conflict", &CONFLICTS, 0, r#"MinWidth="260""#)),
            every = kit::field("Every (minutes)", r#"<TextInput Name="sqlsy.every" Text="5" Width="90"/>"#),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlsy.batch" Text="50000" Width="110"/>"#),
            src = picker_xml("sqlsy.src", "Source", false),
            tgt = picker_xml("sqlsy.tgt", "Target", false),
            dir = esc(&dir.display().to_string()),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let grid = Grid::new(find(root, "sqlsy.grid"), Hooks::default());
        grid.set_empty_text("Preview to see what would change.");
        let only = ctx.name.clone().filter(|_| matches!(ctx.kind.as_deref(), None | Some("table")));
        let t = Rc::new(SyncTab {
            id: id.clone(),
            conn: conn.into(),
            root,
            src: PlacePicker::new(root, "sqlsy.src"),
            tgt: PlacePicker::new(root, "sqlsy.tgt"),
            grid,
            st: RefCell::new(St { only, ..Default::default() }),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let tid = id.clone();
        kit::on_combo(find(root, "sqlsy.mode"), move |_| {
            if let Some(t) = tab(&tid) {
                t.mode_changed();
            }
        });
        let tid = id.clone();
        t.src.on_change(move || {
            if let Some(t) = tab(&tid) {
                let list = t.src.tables();
                if list != t.st.borrow().tables {
                    t.render_tables(list);
                }
            }
        });
        t.src.start(conn, &Ctx { name: None, ..ctx.clone() });
        // the target starts on another connected connection when there is one
        let other = menu::conns().into_iter().find(|c| c.id != conn && menu::is_connected(&c.id)).map(|c| c.id);
        t.tgt.start(other.as_deref().unwrap_or(conn), &Ctx::default());
        t.mode_changed();
        // the background job's line follows while the tab is open
        let tid = id.clone();
        rt::every(2.0, move || match tab(&tid) {
            Some(t) => {
                t.bg_refresh();
                true
            }
            None => false,
        });
        t
    }

    fn w(&self, name: &str) -> Rid {
        find(self.root, name)
    }

    fn mode(&self) -> &'static str {
        MODE_KEYS[(kit::combo(self.root, "sqlsy.mode").max(0) as usize).min(2)]
    }

    fn mode_changed(&self) {
        let m = self.mode();
        ui::visible(self.w("sqlsy.o1"), m == "oneway");
        ui::visible(self.w("sqlsy.o2"), m == "twoway");
        ui::visible(self.w("sqlsy.o3"), m == "continuous");
        ui::set_text(
            self.w("sqlsy.help"),
            match m {
                "twoway" => "Two-way: the rows of the chosen tables are merged by key; the tables must exist on both sides. Preview lists what goes where and the conflicts.",
                "continuous" => "Continuous: every few minutes the new rows (a growing key) or the changed rows (an updated-at column, see Columns…) of the source are copied to the target. Deletes are not copied. Save it as a task to run it in the background or on a schedule.",
                _ => "One way: the target becomes like the source - its structure, its rows, or both. Preview first; Apply backs up the tables that change.",
            },
        );
        ui::set_attr(self.w("sqlsy.applybtn"), "Text", if m == "continuous" { "\u{f04b} Run once…" } else { "\u{f04b} Apply…" });
        self.bg_refresh();
        menu::tab_changed();
    }

    fn status(&self, text: &str) {
        ui::set_text(self.w("sqlsy.status"), text);
    }

    fn busy(&self, on: bool) {
        self.st.borrow_mut().running = on;
        for (n, v) in [("sqlsy.go", !on), ("sqlsy.applybtn", !on), ("sqlsy.stopbtn", on)] {
            ui::set_attr(self.w(n), "Enabled", if v { "true" } else { "false" });
        }
    }

    fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.status("Stopping…");
    }

    fn log(&self, text: &str) {
        let all = {
            let mut st = self.st.borrow_mut();
            st.log.push_str(text);
            if !text.ends_with('\n') {
                st.log.push('\n');
            }
            if st.log.len() > 300_000 {
                let cut = kit::floor_char(&st.log, st.log.len() - 200_000);
                st.log.replace_range(..cut, "…\n");
            }
            st.log.clone()
        };
        set_editor(self.root, "sqlsy.log", &all);
        let ed = self.w("sqlsy.log");
        unsafe { Rtext_editor_scroll_to_line(ed, Rtext_editor_get_line_count(ed)) };
    }

    fn swap(&self) {
        let (s, t) = (self.src.place.borrow().clone(), self.tgt.place.borrow().clone());
        let ctx = |p: &Place| Ctx { db: p.db.clone(), schema: p.schema.clone(), ..Default::default() };
        self.src.start(&t.conn, &ctx(&t));
        self.tgt.start(&s.conn, &ctx(&s));
    }

    /// The configuration as the form says.
    fn config(&self) -> SyncCfg {
        let num = |n: &str, d: u64| kit::text_of(self.root, n).trim().parse::<u64>().unwrap_or(d);
        SyncCfg {
            mode: self.mode().into(),
            source: self.src.place.borrow().clone(),
            target: self.tgt.place.borrow().clone(),
            tables: self.rules(),
            schema: kit::checked(self.root, "sqlsy.schema"),
            objects: kit::checked(self.root, "sqlsy.objects"),
            drops: kit::checked(self.root, "sqlsy.drops"),
            data: kit::checked(self.root, "sqlsy.data"),
            insert: kit::checked(self.root, "sqlsy.ins"),
            update: kit::checked(self.root, "sqlsy.upd"),
            delete: kit::checked(self.root, "sqlsy.del"),
            conflict: CONFLICT_KEYS[(kit::combo(self.root, "sqlsy.conflict").max(0) as usize).min(2)].into(),
            backup: kit::checked(self.root, "sqlsy.backup"),
            interval_min: num("sqlsy.every", 5).clamp(1, 1440) as u32,
            batch: num("sqlsy.batch", 50_000).clamp(100, 1_000_000),
            dry_run: self.st.borrow().task.as_ref().is_some_and(|t| SyncCfg::from_json(&t.config).dry_run),
            allow_destructive: false,
        }
    }

    /// Puts a configuration (a saved task's) on the form.
    fn load_cfg(&self, cfg: &SyncCfg) {
        kit::set_combo(self.root, "sqlsy.mode", MODE_KEYS.iter().position(|k| *k == cfg.mode).unwrap_or(0) as i32);
        kit::set_combo(self.root, "sqlsy.conflict", CONFLICT_KEYS.iter().position(|k| *k == cfg.conflict).unwrap_or(0) as i32);
        for (n, v) in [("sqlsy.schema", cfg.schema), ("sqlsy.objects", cfg.objects), ("sqlsy.drops", cfg.drops), ("sqlsy.data", cfg.data), ("sqlsy.ins", cfg.insert), ("sqlsy.upd", cfg.update), ("sqlsy.del", cfg.delete), ("sqlsy.backup", cfg.backup)] {
            kit::set_checked(self.root, n, v);
        }
        kit::set_text_of(self.root, "sqlsy.every", &cfg.interval_min.to_string());
        kit::set_text_of(self.root, "sqlsy.batch", &cfg.batch.to_string());
        self.tgt.start(&cfg.target.conn, &Ctx { db: cfg.target.db.clone(), schema: cfg.target.schema.clone(), ..Default::default() });
        let mut st = self.st.borrow_mut();
        st.saved = cfg.tables.iter().map(|r| (r.source.clone(), r.clone())).collect();
        drop(st);
        self.mode_changed();
    }

    fn ready(&self, cfg: &SyncCfg) -> bool {
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() || !menu::is_connected(&cfg.source.conn) || !menu::is_connected(&cfg.target.conn) {
            self.status("Connect the source and the target first.");
            return false;
        }
        if self.src.loading() || self.tgt.loading() {
            self.status("The lists are still loading: try again in a moment.");
            return false;
        }
        if cfg.tables.is_empty() {
            self.status("Tick at least one table.");
            return false;
        }
        if let Err(e) = cfg.check() {
            self.status(&e.message);
            return false;
        }
        true
    }

    /// Preview (a dry run). `then_apply`: go on with Apply once it is there.
    fn preview(&self, then_apply: bool) {
        if self.st.borrow().running {
            return;
        }
        let cfg = self.config();
        if !self.ready(&cfg) {
            return;
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        self.status("Reading both sides (nothing is changed)…");
        self.log(&format!("=== Preview · {} · {}", records::now_iso(), cfg.label()));
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        let sig = cfg.to_json().to_string();
        std::thread::spawn(move || {
            let id2 = id.clone();
            let r = engine::plan(&cfg, &cancel, &mut |m| {
                let (id, m) = (id2.clone(), m.to_string());
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.log(&m);
                        t.status(m.trim());
                    }
                });
            });
            let script = r.as_ref().ok().map(|p| engine::plan_script(p, &HashMap::new()));
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                match r {
                    Ok(p) => {
                        let p = Arc::new(p);
                        {
                            let mut st = t.st.borrow_mut();
                            st.plan = Some(p.clone());
                            st.plan_sig = sig;
                        }
                        t.show_plan(&p, script.and_then(|s| s.ok()));
                        if then_apply {
                            t.apply();
                        }
                    }
                    Err(e) => {
                        t.log(&format!("Failed: {}", e.message));
                        t.status(&e.message);
                    }
                }
            });
        });
    }

    /// The picks of the conflicts list (by conflict id).
    fn resolutions(&self) -> HashMap<String, Pick> {
        let st = self.st.borrow();
        let Some(p) = &st.plan else { return HashMap::new() };
        let mut out = HashMap::new();
        for (n, (ti, ci)) in st.conflicts.iter().enumerate() {
            let Some(c) = p.tables.get(*ti).and_then(|t| t.conflicts.get(*ci)) else { continue };
            let pick = match kit::combo(self.root, &format!("sqlsy.cf{n}")) {
                0 => Pick::Source,
                1 => Pick::Target,
                _ => Pick::Skip,
            };
            out.insert(c.id.clone(), pick);
        }
        out
    }

    fn apply(&self) {
        if self.st.borrow().running {
            return;
        }
        let cfg = self.config();
        if !self.ready(&cfg) {
            return;
        }
        // the preview must be of this configuration
        let current = {
            let st = self.st.borrow();
            st.plan.clone().filter(|_| st.plan_sig == cfg.to_json().to_string())
        };
        let Some(plan) = current else { return self.preview(true) };
        if cfg.mode == "continuous" {
            let n = plan.counts().insert;
            if kit::confirm_action("Run once", &format!("Copy the new and changed rows ({n} past the marks) of the source to {} now? Rows are inserted or updated, never deleted.", engine::place_label(&cfg.target)), "Run", false) {
                self.run_apply(plan, ApplyOpts::default());
            }
            return;
        }
        let res = self.resolutions();
        if plan.empty() && !plan.tables.iter().any(|t| !t.conflicts.is_empty()) {
            return self.status("Nothing to change: the two sides are in sync.");
        }
        let Ok(tl) = manager::live(&cfg.target.conn) else { return self.status("The target is not connected.") };
        if tl.read_only() || (cfg.mode == "twoway" && manager::live(&cfg.source.conn).map(|l| l.read_only()).unwrap_or(true)) {
            return self.status("A connection that would change is read-only.");
        }
        let impact = plan.impact();
        let c = plan.counts();
        let (script, sscript) = engine::plan_script(&plan, &res).unwrap_or_default();
        let mut lines = vec![format!("Target {}: {} inserted, {} updated, {} deleted.", engine::place_label(&cfg.target), c.insert, c.update, c.delete)];
        if cfg.mode == "twoway" {
            lines.push(format!("Source {}: {} inserted, {} updated, {} deleted.", engine::place_label(&cfg.source), c.src_insert, c.src_update, c.src_delete));
            let skipped = plan.tables.iter().map(|t| engine::twoway::skipped(t, &res).len()).sum::<usize>();
            if c.conflicts > 0 {
                lines.push(format!("{} conflicts: {} decided, {skipped} skipped.", c.conflicts, c.conflicts as usize - skipped));
            }
        }
        if !plan.schema.is_empty() {
            lines.push(format!("{} structure statements first{}.", plan.schema.iter().filter(|s| !s.starts_with("--")).count(), if impact.drops.is_empty() { String::new() } else { format!(", {} of them DROP", impact.drops.len()) }));
        }
        lines.push(if cfg.backup { format!("The tables that change are backed up first to {}.", engine::apply::backup_dir().display()) } else { "No backup first (turned off).".into() });
        let prod = tl.env() == "prod";
        let mut opts = ApplyOpts { resolutions: res, ..Default::default() };
        if impact.destructive || prod {
            let word = engine::confirm_word(if impact.victim_source { &cfg.source } else { &cfg.target });
            let what = if impact.destructive { if impact.drops.is_empty() { format!("This deletes {} rows.", impact.deletes + impact.src_deletes) } else { format!("This drops: {}.", impact.drops.join("; ")) } } else { "The target is a PRODUCTION connection.".into() };
            match typed_confirm(&lines.join("\n"), &what, &word, &format!("{script}{}", if sscript.is_empty() { String::new() } else { format!("\n-- on the source\n{sscript}") })) {
                Some(w) => opts.confirm = w,
                None => return,
            }
        } else if !kit::confirm_statements("Apply the sync", &lines.join("\n"), &[format!("{script}{}", if sscript.is_empty() { String::new() } else { format!("\n-- on the source\n{sscript}") })], "Apply", false, "Rows go in one transaction per side: a failing statement rolls that side back.") {
            return;
        }
        self.run_apply(plan, opts);
    }

    fn run_apply(&self, plan: Arc<Plan>, opts: ApplyOpts) {
        let cfg = plan.cfg.clone().unwrap_or_default();
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        self.status("Syncing…");
        self.log(&format!("=== Apply · {} · {}", records::now_iso(), cfg.label()));
        unsafe { Rtab_view_set_active(self.w("sqlsy.views"), 3) };
        let (id, cancel) = (self.id.clone(), self.cancel.clone());
        let label = self.st.borrow().task.as_ref().map(|t| t.name.clone()).unwrap_or_default();
        std::thread::spawn(move || {
            let id2 = id.clone();
            let r = engine::apply(&plan, &ApplyOpts { label, ..opts }, &cancel, &mut |m| {
                let (id, m) = (id2.clone(), m.to_string());
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.log(&m);
                    }
                });
            });
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                // the preview is spent: the next Apply previews again
                t.st.borrow_mut().plan = None;
                match r {
                    Ok(s) => {
                        if s.schema_statements > 0 {
                            menu::structure_changed(&cfg.target.conn);
                        }
                        t.status(&format!("Done in {}. {}", kit::format_ms(s.ms.max(0) as u64), s.text()));
                        t.log(&format!("Done. {}", s.text()));
                        crate::views::toast("The sync finished");
                    }
                    Err(e) => {
                        t.log(&format!("Failed: {}", e.message));
                        t.status(&e.message);
                        kit::show_text("The sync failed", &e.message);
                    }
                }
                menu::refresh_state();
            });
        });
    }

    fn save_task(&self) {
        let cfg = self.config();
        if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
            return self.status("Pick the source and the target first.");
        }
        if let Err(e) = cfg.check() {
            return self.status(&e.message);
        }
        let old = self.st.borrow().task.clone();
        let base = old.as_ref().map(|t| SyncCfg::from_json(&t.config));
        let word = engine::confirm_word(if cfg.mode == "twoway" { &cfg.source } else { &cfg.target });
        let default = old.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| format!("Sync {}", cfg.label()));
        let body = format!(
            r#"{}<Checkbox Name="sqlsy.tdry" Text="Dry run only: report what would change, change nothing" Checked="{}"/>
<Checkbox Name="sqlsy.tdestr" Text="Let it drop and delete much when it runs on its own" Checked="{}"/>
<VBox Spacing="3"><Label Class="dim" Wrap="true" Text="{}"/><TextInput Name="sqlsy.tword" Placeholder="{}"/></VBox>
<Label Class="muted" Wrap="true" Text="Without that, a run that would drop something or delete many rows stops and says so. Saved tasks… schedules it; a continuous sync also runs in the background from here."/>"#,
            kit::field("Name of the task", &format!(r#"<TextInput Name="sqlsy.tname" Text="{}"/>"#, esc(&default))),
            base.as_ref().is_some_and(|b| b.dry_run),
            base.as_ref().is_some_and(|b| b.allow_destructive),
            esc(&format!("To allow it, type {word}")),
            esc(&word)
        );
        let out: Rc<RefCell<Option<(String, bool, bool, bool)>>> = Rc::new(RefCell::new(None));
        let o2 = out.clone();
        let had = base.as_ref().is_some_and(|b| b.allow_destructive && b.source == cfg.source && b.target == cfg.target);
        let mut buttons = vec![("new", "Save as a new task", if old.is_some() { "" } else { "primary" })];
        if old.is_some() {
            buttons.insert(0, ("update", "Save the task", "primary"));
        }
        let w2 = word.clone();
        if kit::dialog("Save as task", 500, &body, &buttons, "Cancel", |_| {}, move |b, c| {
            let name = kit::text_of(c, "sqlsy.tname").trim().to_string();
            if name.is_empty() {
                return Step::Stay(Some("Type a name.".into()));
            }
            let destr = kit::checked(c, "sqlsy.tdestr");
            if destr && !had && kit::text_of(c, "sqlsy.tword").trim() != w2 {
                return Step::Stay(Some(format!("Type {w2} to let it drop and delete on its own.")));
            }
            *o2.borrow_mut() = Some((name, kit::checked(c, "sqlsy.tdry"), destr, b == "update"));
            Step::Close(1)
        }) != 1
        {
            return;
        }
        let Some((name, dry, destr, update)) = out.borrow_mut().take() else { return };
        let cfg = SyncCfg { dry_run: dry, allow_destructive: destr, ..cfg };
        let mut task = if update { old.clone().unwrap_or_default() } else { tasks::Task::default() };
        task.kind = "sync".into();
        task.name = name.clone();
        task.conn_id = cfg.target.conn.clone();
        task.config = cfg.to_json();
        if task.id.is_empty() {
            task.id = records::uuid();
        }
        match tasks::save(&task) {
            Ok(()) => {
                // a scheduled task's timer follows its new name
                if update && tasks::scheduled(&task.id) {
                    let _ = tasks::schedule(&task, true);
                }
                self.st.borrow_mut().task = Some(task);
                crate::views::toast(&format!("Saved the task \"{name}\" (Saved tasks… runs or schedules it)"));
                self.bg_refresh();
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    /// The continuous job of the task this tab edits (saving it first when needed).
    fn bg_start(&self) {
        if self.mode() != "continuous" {
            return;
        }
        let cfg = self.config();
        if !self.ready(&cfg) {
            return;
        }
        let task = self.st.borrow().task.clone();
        let task = match task {
            Some(mut t) if t.kind == "sync" => {
                let keep = SyncCfg::from_json(&t.config);
                t.config = SyncCfg { dry_run: false, allow_destructive: keep.allow_destructive, ..cfg }.to_json();
                if let Err(e) = tasks::save(&t) {
                    return self.status(&e.message);
                }
                t
            }
            _ => {
                let Some(name) = ask("Run in the background", "Name of the continuous sync (it is saved as a task)", &format!("Continuous {}", cfg.label())) else { return };
                let t = tasks::Task { id: records::uuid(), kind: "sync".into(), name, conn_id: cfg.target.conn.clone(), config: cfg.to_json(), ..Default::default() };
                if let Err(e) = tasks::save(&t) {
                    return self.status(&e.message);
                }
                t
            }
        };
        match continuous::start(&task.id) {
            Ok(()) => crate::views::toast("The continuous sync runs in the background (Background tasks menu)"),
            Err(e) => self.status(&e.message),
        }
        self.st.borrow_mut().task = Some(task);
        self.bg_refresh();
    }

    fn bg_stop(&self) {
        if let Some(t) = self.st.borrow().task.clone() {
            continuous::stop(&t.id);
            crate::views::toast("The background job stops");
        }
        self.bg_refresh();
    }

    fn bg_refresh(&self) {
        if self.mode() != "continuous" {
            return;
        }
        let id = self.st.borrow().task.as_ref().map(|t| t.id.clone());
        let info = id.as_deref().and_then(continuous::info);
        let on = info.as_ref().is_some_and(|i| i.running);
        ui::set_attr(self.w("sqlsy.bgon"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlsy.bgoff"), "Enabled", if on { "true" } else { "false" });
        ui::set_text(self.w("sqlsy.bgstatus"), &match info {
            Some(i) => format!("Background job \"{}\": {}", i.name, i.status()),
            None => "Not running in the background. \"Run in the background\" saves it as a task and starts it; it comes back when Neximus starts again.".into(),
        });
    }
}

/// The typed confirmation of a destructive sync: the word must be typed exactly. Returns it.
fn typed_confirm(summary: &str, what: &str, word: &str, script: &str) -> Option<String> {
    let body = format!(
        r#"<Label Text="{}" Wrap="true"/><Label Class="bad" Text="{}" Wrap="true"/><TextEditor Name="sqlsy.cscript" Language="SQL" ReadOnly="true" Height="200" LineNumbers="false" Wrap="true"/>
<VBox Spacing="3"><Label Class="dim" Wrap="true" Text="{}"/><TextInput Name="sqlsy.cword" Placeholder="{}"/></VBox>"#,
        esc(summary),
        esc(what),
        esc(&format!("Type {word} to confirm")),
        esc(word)
    );
    let out = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let w = word.to_string();
    let script = script.to_string();
    let r = kit::dialog("Confirm the sync", 640, &body, &[("yes", "Sync", "danger")], "Cancel", move |c| set_editor(c, "sqlsy.cscript", &script), move |_, c| {
        let typed = kit::text_of(c, "sqlsy.cword").trim().to_string();
        if typed != w {
            return Step::Stay(Some(format!("Type {w} exactly.")));
        }
        *o2.borrow_mut() = Some(typed);
        Step::Close(1)
    });
    if r == 1 {
        out.borrow_mut().take()
    } else {
        None
    }
}

impl Tab for SyncTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "sync"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        match self.st.borrow().task.as_ref() {
            Some(t) => format!("Sync: {}", t.name),
            None => "Sync".into(),
        }
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        if self.st.borrow().running && !kit::confirm_action("Close", "A sync runs in this tab: stop it and close?", "Stop and close", true) {
            return false;
        }
        self.cancel.store(true, Ordering::SeqCst);
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}
