//! The Copy with masking tab: tables of a source connection (production) are copied to a target (a dev database)
//! with their personal data masked. Every table shows how many columns were detected; Columns… lists them with their
//! method (keep, a consistent fake of a kind, partial, hash, null, shuffle, shift dates) and why. Check validates the
//! choices (keys and foreign keys stay consistent); Start copies with progress per table, Stop, and a report of
//! what was masked. The engine is src/sql/mask.rs.
use super::compare::pick::{picker_xml, PlacePicker};
use super::compare::{ask, save_task, set_editor};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::{self, Mode, Place};
use crate::views::sql::sqlcore::fakegen::locale::Locale;
use crate::views::sql::sqlcore::mask::{self, ColMask, MEv, MaskCfg, Method, TableMask};
use crate::views::sql::sqlcore::{manager, records, Ctx};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<MaskTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<MaskTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

/// The choices of the method combo: keep, fake · <kind> …, partial, hash, null, shuffle, shift.
fn choices() -> Vec<String> {
    let mut v = vec!["keep".to_string()];
    v.extend(mask::FAKE_KINDS.iter().map(|k| format!("fake · {k}")));
    v.extend(["partial (keep the last N)", "hash", "null", "shuffle", "shift dates (± N days)"].map(String::from));
    v
}

fn choice_of(m: &Method) -> (usize, String) {
    let fakes = mask::FAKE_KINDS.len();
    match m {
        Method::Keep => (0, String::new()),
        Method::Fake(k) => (1 + mask::FAKE_KINDS.iter().position(|x| x == k).unwrap_or(0), String::new()),
        Method::Partial(n) => (1 + fakes, n.to_string()),
        Method::Hash => (2 + fakes, String::new()),
        Method::Null => (3 + fakes, String::new()),
        Method::Shuffle => (4 + fakes, String::new()),
        Method::Shift(d) => (5 + fakes, d.to_string()),
    }
}

fn method_of(choice: usize, n: &str) -> Result<Method, String> {
    let fakes = mask::FAKE_KINDS.len();
    let n = n.trim();
    match choice {
        0 => Ok(Method::Keep),
        c if c <= fakes => Ok(Method::Fake(mask::FAKE_KINDS[c - 1].to_string())),
        c if c == 1 + fakes => Method::parse(&format!("partial:{}", if n.is_empty() { "4" } else { n })),
        c if c == 2 + fakes => Ok(Method::Hash),
        c if c == 3 + fakes => Ok(Method::Null),
        c if c == 4 + fakes => Ok(Method::Shuffle),
        _ => Method::parse(&format!("shift:{}", if n.is_empty() { "30" } else { n })),
    }
}

pub fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<MaskTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    rt::on_arg("sqlm.open", |conn, _| open(conn, &Ctx::default()));
    on("sqlm.start", |t| t.start());
    on("sqlm.check", |t| t.check());
    on("sqlm.stop", |t| {
        t.cancel.store(true, Ordering::SeqCst);
        t.log("Stopping after the current batch…");
    });
    on("sqlm.all", |t| t.tick_all(true));
    on("sqlm.none", |t| t.tick_all(false));
    on("sqlm.task", |t| t.save_task());
    on("sqlm.tasks", |_| super::backup::open_tasks());
    rt::on_arg("sqlm.cols", |arg, _| {
        let Some((id, i)) = arg.split_once('|') else { return };
        if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
            t.toggle_columns(i);
        }
    });
}

/// Opens the tab with this connection (and the database / schema of ctx) as the source.
pub fn open(conn: &str, ctx: &Ctx) {
    menu::add_tab(MaskTab::new(conn, ctx), true);
}

pub struct MaskTab {
    id: String,
    conn: String,
    root: Rid,
    src: Rc<PlacePicker>,
    tgt: Rc<PlacePicker>,
    tables: RefCell<Vec<String>>,
    /// detected columns per table
    detected: RefCell<HashMap<usize, Vec<ColMask>>>,
    /// tables whose column editor was built / is shown
    built: RefCell<HashSet<usize>>,
    shown: RefCell<HashSet<usize>>,
    cancel: Arc<AtomicBool>,
    running: Cell<bool>,
    log: RefCell<String>,
}

impl MaskTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<MaskTab> {
        init_actions();
        let id = format!("mask-{}", records::uuid());
        let modes: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
        let locales: Vec<&str> = Locale::ALL.iter().map(|l| l.label()).collect();
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Name="sqlm.scroll" Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Copy with masking" TextSize="16" Slot.VAlign="Center"/>
    <Button Name="sqlm.go" Text="&#xf04b; Start" Style="Primary" OnClicked="sqlm.start:{id}"/><Button Name="sqlm.stopbtn" Text="&#xf04d; Stop" Enabled="false" OnClicked="sqlm.stop:{id}"/>
    <Button Text="Check" Tooltip="Checks the methods against the keys and foreign keys" OnClicked="sqlm.check:{id}"/>
    <Button Text="Save as task…" OnClicked="sqlm.task:{id}"/><Button Text="Saved tasks…" OnClicked="sqlm.tasks:{id}"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="Personal data is masked on the way to the target; the source is only read. Fake values are consistent: the same input gives the same output in every table of the run (a secret made for the run, never saved), so foreign keys and joins keep matching."/>
  <WrapBox Spacing="8">{src}{tgt}</WrapBox>
  <Border Class="card" Padding="10"><WrapBox Spacing="12">{mode}{batch}{locale}<Checkbox Name="sqlm.fks" Text="Foreign keys between the copied tables" Checked="true" Slot.VAlign="Bottom"/></WrapBox></Border>
  <WrapBox Spacing="8"><Label Text="Tables" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlm.all:{id}"/><Button Text="None" OnClicked="sqlm.none:{id}"/>
    <Label Class="muted" Text="Columns… shows what is masked and how." Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlm.tables" Spacing="4"/>
  <Label Name="sqlm.status" Class="muted" Text="" Wrap="true" Selectable="true"/>
  <VBox Name="sqlm.progress" Spacing="4"/>
  <TextEditor Name="sqlm.log" ReadOnly="true" LineNumbers="false" Wrap="true" MinHeight="160" Height="240"/>
</VBox></ScrollBox></VBox>"#,
            src = picker_xml("sqlm.src", "Source (read only)", false),
            tgt = picker_xml("sqlm.tgt", "Target", false),
            mode = kit::field("Target tables", &kit::combo_xml("sqlm.mode", &modes, 1, "")),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlm.batch" Text="500" Width="90"/>"#),
            locale = kit::field("Fake values", &kit::combo_xml("sqlm.locale", &locales, 0, r#"Width="140""#)),
        );
        kit::register_sql();
        let root = widget_from_xml(&xml);
        let t = Rc::new(MaskTab {
            id: id.clone(),
            conn: conn.into(),
            root,
            src: PlacePicker::new(root, "sqlm.src"),
            tgt: PlacePicker::new(root, "sqlm.tgt"),
            tables: RefCell::new(Vec::new()),
            detected: RefCell::new(HashMap::new()),
            built: RefCell::new(HashSet::new()),
            shown: RefCell::new(HashSet::new()),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Cell::new(false),
            log: RefCell::new(String::new()),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let tid = id.clone();
        t.src.on_change(move || {
            if let Some(t) = tab(&tid) {
                t.render_tables(t.src.tables());
            }
        });
        t.src.start(conn, &Ctx { name: None, ..ctx.clone() });
        // the target: another connection (a connected one, else one of a file, which opens without asking anything)
        let conns = menu::conns();
        let other = conns.iter().find(|c| c.id != conn && menu::is_connected(&c.id)).or_else(|| conns.iter().find(|c| c.id != conn && c.kind.is_some_and(|k| k.is_file()) && c.env != "prod")).map(|c| c.id.clone());
        t.tgt.start(other.as_deref().unwrap_or(conn), &Ctx::default());
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn status(&self, s: &str) {
        ui::set_text(self.w("sqlm.status"), s);
    }

    fn render_tables(&self, list: Vec<String>) {
        let box_ = self.w("sqlm.tables");
        ui::clear(box_);
        self.detected.borrow_mut().clear();
        self.built.borrow_mut().clear();
        self.shown.borrow_mut().clear();
        let mut xml = String::new();
        for (i, name) in list.iter().enumerate() {
            xml.push_str(&format!(
                r#"<VBox Spacing="2"><WrapBox Spacing="8"><Checkbox Name="sqlm.t{i}" Text="{n}" Checked="true" MinWidth="170"/><HBox Spacing="4"><Label Class="dim" Text="→" Slot.VAlign="Center"/><TextInput Name="sqlm.tn{i}" Text="{n}" Width="160" Tooltip="Name of the table on the target"/></HBox><Button Style="Flat" Text="Columns…" OnClicked="sqlm.cols:{}|{i}"/><Label Name="sqlm.tnote{i}" Class="muted" Text="detecting…" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlm.c{i}" Spacing="2" Visibility="Collapsed" Slot.Padding="24,0,0,6"/></VBox>"#,
                self.id,
                n = esc(name)
            ));
        }
        if list.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="No tables here."/>"#);
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        *self.tables.borrow_mut() = list.clone();
        let (place, id) = (self.src.place.borrow().clone(), self.id.clone());
        kit::bg(
            move || -> Result<Vec<Vec<ColMask>>, String> {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                Ok(list.iter().map(|n| copy::table_info(&c, live.dialect(), &place.ctx(n)).map(|i| mask::detect_table(&i)).unwrap_or_default()).collect())
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(all) => {
                        for (i, cols) in all.into_iter().enumerate() {
                            let n = cols.iter().filter(|c| c.method != Method::Keep).count();
                            let what: Vec<&str> = cols.iter().filter(|c| c.method != Method::Keep).map(|c| c.name.as_str()).take(4).collect();
                            ui::set_text(t.w(&format!("sqlm.tnote{i}")), &if n == 0 { "nothing personal found".to_string() } else { format!("{n} masked: {}{}", what.join(", "), if n > 4 { "…" } else { "" }) });
                            t.detected.borrow_mut().insert(i, cols);
                        }
                    }
                    Err(e) => t.status(&e),
                }
            },
        );
    }

    fn tick_all(&self, on: bool) {
        for i in 0..self.tables.borrow().len() {
            kit::set_checked(self.root, &format!("sqlm.t{i}"), on);
        }
    }

    fn toggle_columns(&self, i: usize) {
        let box_ = self.w(&format!("sqlm.c{i}"));
        if self.built.borrow().contains(&i) {
            let shown = !self.shown.borrow_mut().remove(&i);
            if shown {
                self.shown.borrow_mut().insert(i);
            }
            ui::visible(box_, shown);
            return;
        }
        let Some(cols) = self.detected.borrow().get(&i).cloned() else { return self.status("The columns are still being read.") };
        let items = choices();
        let items: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
        let mut xml = String::from(r#"<Label Class="dim" Text="Column (type) · method · N (partial: characters kept, shift: days) · why"/>"#);
        for (j, c) in cols.iter().enumerate() {
            let (at, n) = choice_of(&c.method);
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Label Text="{} ({})" MinWidth="170" Slot.VAlign="Center"/>{}<TextInput Name="sqlm.n{i}_{j}" Text="{}" Width="60" Placeholder="N"/><Label Class="muted" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox>"#,
                esc(&c.name),
                esc(&c.type_),
                kit::combo_xml(&format!("sqlm.m{i}_{j}"), &items, at, r#"Width="170""#),
                esc(&n),
                esc(&c.reason)
            ));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="3">{xml}</VBox>"#));
        ui::visible(box_, true);
        self.built.borrow_mut().insert(i);
        self.shown.borrow_mut().insert(i);
    }

    /// The copy as the form says.
    fn config(&self) -> Result<MaskCfg, String> {
        let mut tables = Vec::new();
        for (i, name) in self.tables.borrow().iter().enumerate() {
            if !kit::checked(self.root, &format!("sqlm.t{i}")) {
                continue;
            }
            let target = kit::text_of(self.root, &format!("sqlm.tn{i}")).trim().to_string();
            let mut columns = self.detected.borrow().get(&i).cloned().unwrap_or_default();
            if self.built.borrow().contains(&i) {
                for (j, c) in columns.iter_mut().enumerate() {
                    let choice = kit::combo(self.root, &format!("sqlm.m{i}_{j}")).max(0) as usize;
                    let m = method_of(choice, &kit::text_of(self.root, &format!("sqlm.n{i}_{j}"))).map_err(|e| format!("{name}.{}: {e}", c.name))?;
                    if m != c.method {
                        c.reason = "set by hand".into();
                    }
                    c.method = m;
                }
            }
            tables.push(TableMask { source: name.clone(), target: if target.is_empty() { name.clone() } else { target }, columns });
        }
        Ok(MaskCfg {
            source: self.src.place.borrow().clone(),
            target: self.tgt.place.borrow().clone(),
            tables,
            mode: Mode::ALL[kit::combo(self.root, "sqlm.mode").clamp(0, Mode::ALL.len() as i32 - 1) as usize],
            batch: kit::text_of(self.root, "sqlm.batch").trim().parse::<usize>().unwrap_or(500).clamp(1, 100_000),
            locale: Locale::ALL[kit::combo(self.root, "sqlm.locale").clamp(0, 1) as usize],
            foreign_keys: kit::checked(self.root, "sqlm.fks"),
        })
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
        set_editor(self.root, "sqlm.log", &text);
        let ed = self.w("sqlm.log");
        unsafe { Rtext_editor_scroll_to_line(ed, Rtext_editor_get_line_count(ed)) };
    }

    fn busy(&self, on: bool) {
        self.running.set(on);
        ui::set_attr(self.w("sqlm.go"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlm.stopbtn"), "Enabled", if on { "true" } else { "false" });
    }

    fn check(&self) {
        let cfg = match self.config() {
            Ok(c) => c,
            Err(e) => return self.status(&e),
        };
        if cfg.source == cfg.target {
            return self.status("The target is the source: masking never writes to the source.");
        }
        let id = self.id.clone();
        kit::bg(
            move || -> Result<Vec<String>, String> {
                let (live, c) = manager::main(&cfg.source.conn, cfg.source.db.as_deref()).map_err(|e| e.message)?;
                let infos = cfg.tables.iter().map(|t| copy::table_info(&c, live.dialect(), &cfg.source.ctx(&t.source)).map_err(|e| e.message)).collect::<Result<Vec<_>, _>>()?;
                mask::resolve(&infos, &cfg.tables).map(|(_, notes)| notes)
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(notes) if notes.is_empty() => t.status("✓ The methods keep every key and foreign key intact."),
                    Ok(notes) => t.status(&format!("✓ OK, with notes:\n{}", notes.join("\n"))),
                    Err(e) => t.status(&format!("✗ {e}")),
                }
            },
        );
    }

    fn start(&self) {
        if self.running.get() {
            return;
        }
        let cfg = match self.config() {
            Ok(c) => c,
            Err(e) => return self.status(&e),
        };
        if cfg.tables.is_empty() {
            return self.status("Tick at least one table.");
        }
        if cfg.source == cfg.target {
            return self.status("The target is the source: masking never writes to the source. Pick another connection, database or schema as the target.");
        }
        if !menu::is_connected(&cfg.source.conn) || !menu::is_connected(&cfg.target.conn) {
            return self.status("Connect the source and the target first.");
        }
        if let Ok(l) = manager::live(&cfg.target.conn) {
            if l.read_only() {
                return self.status("The target connection is read-only.");
            }
            if matches!(cfg.mode, Mode::Replace | Mode::Truncate) || l.env() == "prod" {
                let name = menu::conn(&cfg.target.conn).map(|c| c.name).unwrap_or_default();
                let what = if cfg.mode == Mode::Replace { "drops and creates again" } else if cfg.mode == Mode::Truncate { "empties" } else { "writes into" };
                let list: Vec<String> = cfg.tables.iter().map(|t| t.target.clone()).collect();
                if !kit::confirm_action("Copy with masking", &format!("This {what} these tables of {name}{}: {}.", if l.env() == "prod" { " (PRODUCTION)" } else { "" }, list.join(", ")), "Start", true) {
                    return;
                }
            }
        }
        let mut xml = String::new();
        for (i, t) in cfg.tables.iter().enumerate() {
            xml.push_str(&format!(r#"<WrapBox Spacing="8"><Label Text="{}" MinWidth="160" Slot.VAlign="Center"/><ProgressBar Name="sqlm.p{i}" Value="0" Width="200" Slot.VAlign="Center"/><Label Name="sqlm.pl{i}" Class="muted" Text="waiting" Slot.VAlign="Center"/></WrapBox>"#, esc(&format!("{} → {}", t.source, t.target))));
        }
        let box_ = self.w("sqlm.progress");
        ui::clear(box_);
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        self.log.borrow_mut().clear();
        self.log(&format!("{} · {} table{} · {} rows per batch", cfg.mode.label(), cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.batch));
        self.status("Running…");
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        let (id, cancel, target) = (self.id.clone(), self.cancel.clone(), cfg.target.conn.clone());
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let post = |e: MEv| {
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            };
            let r = mask::run_mask(&cfg, &cancel, &mut |e| {
                if matches!(e, MEv::Progress { .. }) {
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
                menu::structure_changed(&target);
                match r {
                    Ok(rep) => {
                        t.log(&rep.text());
                        let rows: u64 = rep.tables.iter().map(|x| x.rows).sum();
                        let masked: u64 = rep.tables.iter().flat_map(|x| x.columns.iter()).map(|c| c.changed).sum();
                        t.status(&format!("{} rows copied, {} values masked{}.", kit::count(rows), kit::count(masked), if rep.stopped { " (stopped)" } else { "" }));
                        crate::views::toast("The masked copy is done");
                    }
                    Err(e) => {
                        t.status(&e.message);
                        t.log(&e.message);
                    }
                }
            });
        });
    }

    fn event(&self, e: MEv) {
        match e {
            MEv::Log(s) => self.log(&s),
            MEv::Progress { table, rows, total, rate } => {
                let p = self.w(&format!("sqlm.p{table}"));
                if p != R_INVALID_ID {
                    let f = total.filter(|t| *t > 0).map(|t| (rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                    unsafe { Rprogress_bar_set_value(p, f) };
                }
                ui::set_text(self.w(&format!("sqlm.pl{table}")), &format!("{}{} rows · {} rows/s", kit::count(rows), total.map(|t| format!(" of {}", kit::count(t))).unwrap_or_default(), kit::count(rate as u64)));
            }
            MEv::Done { table, ok } => {
                let p = self.w(&format!("sqlm.p{table}"));
                if p != R_INVALID_ID && ok {
                    unsafe { Rprogress_bar_set_value(p, 1.0) };
                }
                let l = self.w(&format!("sqlm.pl{table}"));
                ui::set_text(l, if ok { "✓ done" } else { "✗ see the log" });
                ui::set_attr(l, "Class", if ok { "good" } else { "bad" });
            }
        }
    }

    fn save_task(&self) {
        let cfg = match self.config() {
            Ok(c) => c,
            Err(e) => return self.status(&e),
        };
        if cfg.tables.is_empty() {
            return crate::views::toast("Tick at least one table first");
        }
        let Some(name) = ask("Save as task", "Name of the task", &format!("Masked copy: {} tables", cfg.tables.len())) else { return };
        save_task("mask", &name, &cfg.source.conn, cfg.to_json());
    }
}

impl Tab for MaskTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "mask"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Masked copy".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        if self.running.get() && !kit::confirm_action("Copy with masking", "The copy is still running. Stop it?", "Stop and close", true) {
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

/// Headless self-test (sqlui::selftest): the tab on the throwaway SQLite database, the columns of customers opened
/// (the e-mail detected), and Start refused while the target is the source.
pub fn selftest(conn: &str) {
    let t = MaskTab::new(conn, &Ctx::default());
    menu::add_tab(t.clone(), true);
    let place = Place { conn: conn.into(), db: None, schema: None };
    t.src.set_place(place.clone(), "");
    t.render_tables(vec!["customers".into(), "orders".into()]);
    let p2 = place.clone();
    let cols = kit::wait(move || {
        let (live, c) = manager::main(&p2.conn, None).ok()?;
        copy::table_info(&c, live.dialect(), &p2.ctx("customers")).ok().map(|i| mask::detect_table(&i))
    })
    .unwrap_or_default();
    t.detected.borrow_mut().insert(0, cols);
    t.detected.borrow_mut().insert(1, Vec::new());
    t.toggle_columns(0);
    match t.config() {
        Ok(cfg) if cfg.tables[0].columns.iter().any(|c| c.name == "email" && c.method == Method::Fake("email".into())) => {}
        Ok(_) => eprintln!("sql selftest: mask: customers.email is not masked as an e-mail"),
        Err(e) => eprintln!("sql selftest: mask: {e}"),
    }
    // the source is never the target
    t.tgt.set_place(place, "");
    t.start();
}
