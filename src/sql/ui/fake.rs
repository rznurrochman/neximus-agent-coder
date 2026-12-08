//! The fake data tab of a table (item 11 of phase 2): a generator per column picked from its name and type, edited
//! in a grid of rows (kind, settings, share of NULLs), a row count, a seed (the same seed gives the same rows), a
//! preview of 20 rows, and inserts in batches with progress and Stop. Unique keys are kept unique against the
//! generated rows and the existing ones; foreign keys take the parent table's values. The engine is
//! src/sql/fakegen.rs.
use super::grid::{Grid, Hooks};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::fakegen::{self, ColSpec, Gen, Generator, Plan, KINDS};
use crate::views::sql::sqlcore::{manager, records, Col, Ctx, Value};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Parent values loaded for a foreign key.
const PARENTS: usize = 5000;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<FakeTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<FakeTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<FakeTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlf.preview", |t| t.preview());
    on("sqlf.insert", |t| t.insert());
    on("sqlf.stop", |t| t.cancel.store(true, Ordering::SeqCst));
    on("sqlf.reload", |t| t.load());
    on("sqlf.seed", |t| {
        let s = fakegen::Rng::new(records::now_ms() as u64).range(1, 999_999);
        kit::set_text_of(t.root, "sqlf.seedv", &s.to_string());
        t.preview();
    });
}

/// Opens the fake data generator for the table of ctx.
pub fn open(conn: &str, ctx: &Ctx) {
    let existing = menu::find_tab(|t| t.as_any().downcast_ref::<FakeTab>().is_some_and(|f| f.conn == conn && f.ctx == *ctx));
    if let Some(t) = existing {
        return menu::activate_tab(&t.id());
    }
    menu::add_tab(FakeTab::new(conn, ctx), true);
}

pub struct FakeTab {
    id: String,
    conn: String,
    ctx: Ctx,
    root: Rid,
    grid: Rc<Grid>,
    plan: RefCell<Option<Plan>>,
    cancel: Arc<AtomicBool>,
    running: Cell<bool>,
}

impl FakeTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<FakeTab> {
        init_actions();
        let id = format!("fake-{}", records::uuid());
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Fake data · {}" TextSize="16" Slot.VAlign="Center"/>
    <Button Text="Preview" OnClicked="sqlf.preview:{id}"/><Button Name="sqlf.go" Text="&#xf067; Insert rows" Style="Primary" OnClicked="sqlf.insert:{id}"/>
    <Button Name="sqlf.stopbtn" Text="&#xf04d; Stop" Enabled="false" OnClicked="sqlf.stop:{id}"/><Button Text="Pick again" Tooltip="Choose the generators from the columns again" OnClicked="sqlf.reload:{id}"/></WrapBox>
  <WrapBox Spacing="12">
    {rows}{seed}{batch}
    <Button Text="New seed" OnClicked="sqlf.seed:{id}" Slot.VAlign="Bottom"/>
  </WrapBox>
  <Label Name="sqlf.status" Class="muted" Text="Reading the table…" Wrap="true" Selectable="true"/>
  <ProgressBar Name="sqlf.progress" Value="0" Visibility="Collapsed"/>
  <Label Text="Columns" TextSize="14"/>
  <Label Class="muted" Wrap="true" Text="Settings: integer 1..100 · decimal 0..1000 2 · date / timestamp 2020-01-01..2026-12-31 · lorem 8 (words) · code 6 (letters) · enum a|b|c · sequence 1 (start). NULL %: the share of NULLs of a nullable column."/>
  <VBox Name="sqlf.cols" Spacing="3"/>
  <Label Text="Preview (20 rows)" TextSize="14"/>
  <Custom Name="sqlf.grid" Clip="true" MinHeight="200" Height="300"/>
</VBox></ScrollBox></VBox>"#,
            esc(ctx.name_str()),
            rows = kit::field("Rows", r#"<TextInput Name="sqlf.count" Text="100" Width="100"/>"#),
            seed = kit::field("Seed (same seed, same rows)", r#"<TextInput Name="sqlf.seedv" Text="1" Width="110"/>"#),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlf.batch" Text="500" Width="90"/>"#),
        );
        let root = widget_from_xml(&xml);
        let grid = Grid::new(find(root, "sqlf.grid"), Hooks::default());
        grid.set_empty_text("Preview shows 20 generated rows.");
        let t = Rc::new(FakeTab { id: id.clone(), conn: conn.into(), ctx: ctx.clone(), root, grid, plan: RefCell::new(None), cancel: Arc::new(AtomicBool::new(false)), running: Cell::new(false) });
        TABS.with(|m| m.borrow_mut().insert(id, t.clone()));
        t.load();
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn status(&self, s: &str) {
        ui::set_text(self.w("sqlf.status"), s);
    }

    fn load(&self) {
        if !menu::is_connected(&self.conn) && !menu::connect(&self.conn) {
            return self.status("Not connected.");
        }
        let (conn, ctx, id) = (self.conn.clone(), self.ctx.clone(), self.id.clone());
        kit::bg(
            move || {
                let (live, c) = manager::main(&conn, ctx.db.as_deref())?;
                fakegen::plan(&c, live.dialect(), &ctx, PARENTS)
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(p) => t.show_plan(p),
                    Err(e) => t.status(&e.message),
                }
            },
        );
    }

    fn show_plan(&self, p: Plan) {
        let box_ = self.w("sqlf.cols");
        ui::clear(box_);
        let mut xml = String::new();
        for (i, c) in p.cols.iter().enumerate() {
            let at = KINDS.iter().position(|k| *k == c.gen.kind()).unwrap_or(0);
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Label Text="{} ({})" MinWidth="190" Slot.VAlign="Center"/>{}<TextInput Name="sqlf.p{i}" Text="{}" Width="200" Enabled="{}"/>{}</WrapBox>"#,
                esc(&c.name),
                esc(&c.type_),
                kit::combo_xml(&format!("sqlf.k{i}"), KINDS, at, r#"Width="130""#),
                esc(&c.gen.params()),
                !matches!(c.gen, Gen::Pick(_)),
                if c.nullable { format!(r#"<HBox Spacing="4"><Label Class="dim" Text="NULL %" Slot.VAlign="Center"/><TextInput Name="sqlf.n{i}" Text="{}" Width="50"/></HBox>"#, (c.nulls * 100.0).round()) } else { r#"<Label Class="muted" Text="NOT NULL" Slot.VAlign="Center"/>"#.to_string() }
            ));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="3">{xml}</VBox>"#));
        let keys: Vec<String> = p.unique.iter().map(|u| u.join(" + ")).collect();
        self.status(&format!(
            "{}{}{}",
            if keys.is_empty() { "No unique keys.".to_string() } else { format!("Kept unique: {}.", keys.join(", ")) },
            if p.cols.iter().any(|c| c.gen == Gen::Skip) { " Skipped columns are filled by the database." } else { "" },
            if p.notes.is_empty() { String::new() } else { format!("\n{}", p.notes.join("\n")) }
        ));
        *self.plan.borrow_mut() = Some(p);
        self.preview();
    }

    /// The generators as the form says.
    fn specs(&self) -> Result<(Vec<ColSpec>, Vec<Vec<String>>), String> {
        let plan = self.plan.borrow();
        let p = plan.as_ref().ok_or("The table is still loading.")?;
        let mut out = Vec::new();
        for (i, c) in p.cols.iter().enumerate() {
            let k = kit::combo(self.root, &format!("sqlf.k{i}")).clamp(0, KINDS.len() as i32 - 1) as usize;
            let pick: Vec<Value> = if let Gen::Pick(v) = &c.gen { v.clone() } else { Vec::new() };
            let gen = Gen::parse(KINDS[k], &kit::text_of(self.root, &format!("sqlf.p{i}")), &pick).map_err(|e| format!("{}: {e}", c.name))?;
            let nulls = if c.nullable { kit::text_of(self.root, &format!("sqlf.n{i}")).trim().trim_end_matches('%').parse::<f64>().unwrap_or(0.0).clamp(0.0, 100.0) / 100.0 } else { 0.0 };
            if !c.nullable && gen == Gen::Null {
                return Err(format!("{} cannot be NULL.", c.name));
            }
            out.push(ColSpec { gen, nulls, ..c.clone() });
        }
        Ok((out, p.unique.clone()))
    }

    fn seed(&self) -> u64 {
        kit::text_of(self.root, "sqlf.seedv").trim().parse::<u64>().unwrap_or(1)
    }

    fn preview(&self) {
        let (cols, unique) = match self.specs() {
            Ok(s) => s,
            Err(e) => return self.status(&e),
        };
        let mut g = Generator::new(cols, &unique, self.seed());
        let columns: Vec<Col> = g.insert_columns().iter().map(|c| Col { name: c.name.clone(), type_: c.type_.clone(), ..Default::default() }).collect();
        let mut rows = Vec::new();
        for _ in 0..20 {
            match g.row() {
                Ok(r) => rows.push(r),
                Err(e) => {
                    self.status(&e);
                    break;
                }
            }
        }
        self.grid.set_data(columns, rows, None, true);
    }

    fn busy(&self, on: bool) {
        self.running.set(on);
        ui::set_attr(self.w("sqlf.go"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlf.stopbtn"), "Enabled", if on { "true" } else { "false" });
        ui::visible(self.w("sqlf.progress"), on);
    }

    fn insert(&self) {
        if self.running.get() {
            return;
        }
        let (cols, unique) = match self.specs() {
            Ok(s) => s,
            Err(e) => return self.status(&e),
        };
        let count = kit::text_of(self.root, "sqlf.count").trim().replace(',', "").parse::<u64>().unwrap_or(0);
        if count == 0 || count > 10_000_000 {
            return self.status("Rows: a number from 1 to 10,000,000.");
        }
        let batch = kit::text_of(self.root, "sqlf.batch").trim().parse::<usize>().unwrap_or(500).clamp(1, 50_000);
        let Ok(live) = manager::live(&self.conn) else { return self.status("Not connected.") };
        if live.read_only() {
            return self.status("The connection is read-only.");
        }
        if live.env() == "prod" && !kit::confirm_action("Fake data", &format!("Insert {} fake rows into {} on a PRODUCTION connection?", kit::count(count), self.ctx.name_str()), "Insert", true) {
            return;
        }
        self.busy(true);
        self.cancel.store(false, Ordering::SeqCst);
        self.status("Reading the existing unique values…");
        let (conn, ctx, id, cancel, seed) = (self.conn.clone(), self.ctx.clone(), self.id.clone(), self.cancel.clone(), self.seed());
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let started = std::time::Instant::now();
            let r = (|| {
                let live = manager::live(&conn)?;
                let d = live.dialect();
                let c = manager::temp(&conn, ctx.db.as_deref())?;
                let mut g = Generator::new(cols, &unique, seed);
                fakegen::load_existing(&c, d, &ctx, &mut g, 200_000)?;
                let r = fakegen::insert(&c, d, &ctx, &mut g, count, batch, &cancel, &mut |done| {
                    if last.elapsed().as_millis() > 150 || done == count {
                        last = std::time::Instant::now();
                        let id = id.clone();
                        let rate = done as f64 / started.elapsed().as_secs_f64().max(0.001);
                        rt::post(move || {
                            if let Some(t) = tab(&id) {
                                unsafe { Rprogress_bar_set_value(t.w("sqlf.progress"), done as f32 / count as f32) };
                                t.status(&format!("{} of {} rows · {} rows/s", kit::count(done), kit::count(count), kit::count(rate as u64)));
                            }
                        });
                    }
                });
                c.close();
                r
            })();
            rt::post(move || {
                let Some(t) = tab(&id) else { return };
                t.busy(false);
                match r {
                    Ok(n) => {
                        t.status(&format!("{} rows inserted{}.", kit::count(n), if n < count { " (stopped)" } else { "" }));
                        crate::views::toast(&format!("{} fake rows inserted", kit::count(n)));
                    }
                    Err(e) => t.status(&e.message),
                }
            });
        });
    }
}

impl Tab for FakeTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "fake"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        format!("Fake data: {}", self.ctx.name_str())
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

/// Headless self-test (sqlui::selftest): the generator of the orders table of the throwaway SQLite database (a
/// foreign key to customers), its preview, and a real insert of a few rows (removed again).
pub fn selftest(conn: &str) {
    let ctx = Ctx { name: Some("orders".into()), kind: Some("table".into()), ..Default::default() };
    let t = FakeTab::new(conn, &ctx);
    menu::add_tab(t.clone(), true);
    let (c2, x2) = (conn.to_string(), ctx.clone());
    let plan = kit::wait(move || {
        let (live, c) = manager::main(&c2, None)?;
        fakegen::plan(&c, live.dialect(), &x2, 100)
    });
    let plan = match plan {
        Ok(p) => p,
        Err(e) => return eprintln!("sql selftest: fake: {}", e.message),
    };
    if !plan.cols.iter().any(|c| matches!(c.gen, Gen::Pick(_))) {
        eprintln!("sql selftest: fake: orders.customer_id is not picked from customers");
    }
    t.show_plan(plan);
    let (cols, unique) = match t.specs() {
        Ok(s) => s,
        Err(e) => return eprintln!("sql selftest: fake: {e}"),
    };
    let c2 = conn.to_string();
    let r = kit::wait(move || -> Result<String, String> {
        let live = manager::live(&c2).map_err(|e| e.message)?;
        let c = manager::temp(&c2, None).map_err(|e| e.message)?;
        let mut g = Generator::new(cols, &unique, 7);
        fakegen::load_existing(&c, live.dialect(), &ctx, &mut g, 1000).map_err(|e| e.message)?;
        fakegen::insert(&c, live.dialect(), &ctx, &mut g, 5, 2, &AtomicBool::new(false), &mut |_| {}).map_err(|e| e.message)?;
        let n = c.exec("SELECT count(*) FROM orders", &[]).map_err(|e| e.message)?.text(0, 0);
        let _ = c.exec("DELETE FROM orders WHERE id > 2", &[]);
        c.close();
        Ok(n)
    });
    match r {
        Ok(n) if n == "7" => {}
        Ok(n) => eprintln!("sql selftest: fake: orders has {n} rows instead of 7"),
        Err(e) => eprintln!("sql selftest: fake: {e}"),
    }
}
