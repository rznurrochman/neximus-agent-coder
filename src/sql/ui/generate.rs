//! The Generate data tab: fake rows for many tables of a database at once (all ticked by default), rows per table
//! (one number for all, or per table), the rules of each table's columns (Columns…: generator, settings, NULL %,
//! unique, AI), a locale (English / Indonesian), a seed, the AI for text columns (cost-aware: rows per request,
//! requests per table, a count of the requests), presets of a table or the whole database, a preview of one table,
//! progress per table, Stop, a summary, and Save as task. Tables go in foreign-key order with cycles handled
//! (src/sql/fakegen/whole.rs says how).
use super::compare::pick::{picker_xml, PlacePicker};
use super::compare::{ask, save_task, set_editor};
use super::grid::{Grid, Hooks};
use super::kit;
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::{self, Place};
use crate::views::sql::sqlcore::fakegen::ai::{self as genai, AiOpts};
use crate::views::sql::sqlcore::fakegen::locale::Locale;
use crate::views::sql::sqlcore::fakegen::rules::{self, ColRule, Preset};
use crate::views::sql::sqlcore::fakegen::whole::{self, GEv, GenCfg, TableCfg};
use crate::views::sql::sqlcore::fakegen::{self, ColSpec, Gen, Generator, Rng, KINDS};
use crate::views::sql::sqlcore::{manager, records, Col, Ctx};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<GenTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<GenTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

/// The actions of the tab (also "sqlg.open:<connection>", which opens it: the menu and scripted checks).
pub fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<GenTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    let on_i = |name: &str, f: fn(&Rc<GenTab>, usize)| {
        rt::on_arg(name, move |arg, _| {
            let Some((id, i)) = arg.split_once('|') else { return };
            if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
                f(&t, i);
            }
        })
    };
    rt::on_arg("sqlg.open", |conn, _| open(conn, &Ctx::default()));
    on("sqlg.start", |t| t.start());
    on("sqlg.stop", |t| {
        t.cancel.store(true, Ordering::SeqCst);
        t.log("Stopping after the current batch…");
    });
    on("sqlg.all", |t| t.tick_all(true));
    on("sqlg.none", |t| t.tick_all(false));
    on("sqlg.task", |t| t.save_task());
    on("sqlg.tasks", |_| super::backup::open_tasks());
    on("sqlg.presets", |t| t.presets_menu());
    on("sqlg.seed", |t| {
        let s = Rng::new(records::now_ms() as u64).range(1, 999_999);
        kit::set_text_of(t.root, "sqlg.seedv", &s.to_string());
    });
    on("sqlg.est", |t| t.estimate());
    on_i("sqlg.cols", |t, i| t.toggle_columns(i));
    on_i("sqlg.pv", |t, i| t.preview(i));
    on_i("sqlg.tsave", |t, i| t.save_table_preset(i));
    on_i("sqlg.tload", |t, i| t.table_presets_menu(i));
}

/// Opens the tab on this connection (and the database / schema of ctx).
pub fn open(conn: &str, ctx: &Ctx) {
    menu::add_tab(GenTab::new(conn, ctx), true);
}

/// A table's columns as the editor shows them.
struct Cols {
    specs: Vec<ColSpec>,
}

pub struct GenTab {
    id: String,
    conn: String,
    root: Rid,
    pick: Rc<PlacePicker>,
    grid: Rc<Grid>,
    tables: RefCell<Vec<String>>,
    /// the columns of the tables whose editor was opened
    cols: RefCell<HashMap<usize, Cols>>,
    /// rules from a preset for tables whose editor is not open
    held: RefCell<HashMap<String, Vec<ColRule>>>,
    /// tables whose editor is shown
    shown: RefCell<std::collections::HashSet<usize>>,
    cancel: Arc<AtomicBool>,
    running: Cell<bool>,
    log: RefCell<String>,
}

impl GenTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<GenTab> {
        init_actions();
        let id = format!("generate-{}", records::uuid());
        let locales: Vec<&str> = Locale::ALL.iter().map(|l| l.label()).collect();
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Name="sqlg.scroll" Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Generate data" TextSize="16" Slot.VAlign="Center"/>
    <Button Name="sqlg.go" Text="&#xf04b; Generate" Style="Primary" OnClicked="sqlg.start:{id}"/><Button Name="sqlg.stopbtn" Text="&#xf04d; Stop" Enabled="false" OnClicked="sqlg.stop:{id}"/>
    <Button Text="Presets…" Tooltip="Save the rules of every table (and the rows, locale, AI) as a preset, or load one" OnClicked="sqlg.presets:{id}"/>
    <Button Text="Save as task…" OnClicked="sqlg.task:{id}"/><Button Text="Saved tasks…" OnClicked="sqlg.tasks:{id}"/></WrapBox>
  <WrapBox Spacing="8">{place}</WrapBox>
  <Border Class="card" Padding="10"><WrapBox Spacing="12">
    {rows}{locale}{seed}<Button Text="New seed" OnClicked="sqlg.seed:{id}" Slot.VAlign="Bottom"/>{batch}
    <Checkbox Name="sqlg.stoperr" Text="Stop at the first table that fails" Slot.VAlign="Bottom"/>
  </WrapBox></Border>
  <Border Class="card" Padding="10"><VBox Spacing="6">
    <Checkbox Name="sqlg.ai" Text="Use AI for realistic text (tick AI on a table or a column)" OnChanged="sqlg.est:{id}"/>
    <Label Name="sqlg.aiprov" Class="muted" Text="" Wrap="true"/>
    <WrapBox Spacing="12">{per}{max}<Checkbox Name="sqlg.aisamples" Text="Send 5 sample rows of those columns" Slot.VAlign="Bottom"/><Button Text="Count requests" OnClicked="sqlg.est:{id}" Slot.VAlign="Bottom"/></WrapBox>
    <Label Name="sqlg.aiest" Class="dim" Text="" Wrap="true"/>
    <Label Class="muted" Wrap="true" Text="Only the structure goes to the AI (table and column names, types, lengths, lists), never rows of the database unless you tick the sample rows. Every value is checked against its column; one that does not fit is made by the generator. Rows beyond what the AI wrote reuse its text (unique columns use the generator)."/>
  </VBox></Border>
  <WrapBox Spacing="8"><Label Text="Tables" TextSize="14" Slot.VAlign="Center"/><Button Text="All" OnClicked="sqlg.all:{id}"/><Button Text="None" OnClicked="sqlg.none:{id}"/>
    <Label Class="muted" Text="Rows: empty takes the number above. Columns… sets a table's rules." Wrap="true" Slot.VAlign="Center"/></WrapBox>
  <Label Name="sqlg.order" Class="dim" Text="" Wrap="true" Selectable="true"/>
  <VBox Name="sqlg.tables" Spacing="4"/>
  <Label Name="sqlg.status" Class="muted" Text="" Wrap="true" Selectable="true"/>
  <VBox Name="sqlg.progress" Spacing="4"/>
  <Label Text="Preview" TextSize="14"/>
  <Label Name="sqlg.pvname" Class="muted" Text="Preview on a table shows 20 rows of its rules." Wrap="true"/>
  <Custom Name="sqlg.grid" Clip="true" MinHeight="160" Height="240"/>
  <TextEditor Name="sqlg.log" ReadOnly="true" LineNumbers="false" Wrap="true" MinHeight="140" Height="200"/>
</VBox></ScrollBox></VBox>"#,
            place = picker_xml("sqlg.src", "Database", false),
            rows = kit::field("Rows per table", r#"<TextInput Name="sqlg.rows" Text="100" Width="100"/>"#),
            locale = kit::field("Locale", &kit::combo_xml("sqlg.locale", &locales, 0, r#"Width="140""#)),
            seed = kit::field("Seed (same seed, same rows)", r#"<TextInput Name="sqlg.seedv" Text="1" Width="110"/>"#),
            batch = kit::field("Rows per batch", r#"<TextInput Name="sqlg.batch" Text="500" Width="90"/>"#),
            per = kit::field("Rows per AI request", &format!(r#"<TextInput Name="sqlg.aiper" Text="{}" Width="80" Tooltip="1 to {}"/>"#, AiOpts::default().per_request, genai::MAX_PER_REQUEST)),
            max = kit::field("AI requests per table at most", &format!(r#"<TextInput Name="sqlg.aimax" Text="{}" Width="80"/>"#, AiOpts::default().max_requests)),
        );
        let root = widget_from_xml(&xml);
        let grid = Grid::new(find(root, "sqlg.grid"), Hooks::default());
        grid.set_empty_text("Preview on a table shows 20 rows.");
        let t = Rc::new(GenTab {
            id: id.clone(),
            conn: conn.into(),
            root,
            pick: PlacePicker::new(root, "sqlg.src"),
            grid,
            tables: RefCell::new(Vec::new()),
            cols: RefCell::new(HashMap::new()),
            held: RefCell::new(HashMap::new()),
            shown: RefCell::new(Default::default()),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Cell::new(false),
            log: RefCell::new(String::new()),
        });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        let tid = id.clone();
        t.pick.on_change(move || {
            if let Some(t) = tab(&tid) {
                t.render_tables(t.pick.tables());
            }
        });
        t.pick.start(conn, &Ctx { name: None, ..ctx.clone() });
        let tid = id.clone();
        kit::bg(genai::provider_label, move |label| {
            if let Some(t) = tab(&tid) {
                ui::set_text(t.w("sqlg.aiprov"), &if label == "off" { "AI provider: off. Choose one in Settings › Editor (AI suggestions).".to_string() } else { format!("AI provider: {label}") });
            }
        });
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn status(&self, s: &str) {
        ui::set_text(self.w("sqlg.status"), s);
    }

    fn place(&self) -> Place {
        self.pick.place.borrow().clone()
    }

    fn render_tables(&self, list: Vec<String>) {
        let box_ = self.w("sqlg.tables");
        ui::clear(box_);
        self.cols.borrow_mut().clear();
        self.shown.borrow_mut().clear();
        let mut xml = String::new();
        for (i, name) in list.iter().enumerate() {
            xml.push_str(&format!(
                r#"<VBox Spacing="2"><WrapBox Spacing="8"><Checkbox Name="sqlg.t{i}" Text="{n}" Checked="true" MinWidth="170"/><HBox Spacing="4"><Label Class="dim" Text="Rows" Slot.VAlign="Center"/><TextInput Name="sqlg.tr{i}" Text="" Placeholder="all" Width="80"/></HBox><Checkbox Name="sqlg.ta{i}" Text="AI" Tooltip="The AI writes this table's text columns (names of things, descriptions, reviews, comments)" OnChanged="sqlg.est:{id}"/><Button Style="Flat" Text="Columns…" OnClicked="sqlg.cols:{id}|{i}"/><Button Style="Flat" Text="Preview" OnClicked="sqlg.pv:{id}|{i}"/><Label Name="sqlg.tn{i}" Class="muted" Text="" Slot.VAlign="Center"/></WrapBox>
  <VBox Name="sqlg.c{i}" Spacing="2" Visibility="Collapsed" Slot.Padding="24,0,0,6"/></VBox>"#,
                id = self.id,
                n = esc(name)
            ));
        }
        if list.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="No tables here."/>"#);
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        *self.tables.borrow_mut() = list.clone();
        ui::set_text(self.w("sqlg.order"), "");
        if list.is_empty() {
            return;
        }
        // the order, and what the cycles mean, as soon as the structure is read
        let (place, id) = (self.place(), self.id.clone());
        kit::bg(
            move || -> Result<(whole::Order, Vec<String>), String> {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                let infos: Vec<_> = list.iter().filter_map(|n| copy::table_info(&c, live.dialect(), &place.ctx(n)).ok()).collect();
                let names = infos.iter().map(|i| i.name.clone()).collect();
                Ok((whole::order_tables(&infos), names))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                if let Ok((o, names)) = r {
                    let mut s = format!("Order: {}", o.order.iter().map(|&i| names[i].as_str()).collect::<Vec<_>>().join(" → "));
                    if !o.deferred.is_empty() {
                        s.push_str(&format!("\nSecond pass (NULL first, filled after): {}", o.deferred.iter().map(|x| format!("{}.{} → {}", names[x.table], x.fk.columns.join(", "), x.fk.ref_table)).collect::<Vec<_>>().join("; ")));
                    }
                    for (_, why) in &o.blocked {
                        s.push_str(&format!("\nCannot fill: {why}"));
                    }
                    ui::set_text(t.w("sqlg.order"), &s);
                }
            },
        );
    }

    fn tick_all(&self, on: bool) {
        for i in 0..self.tables.borrow().len() {
            kit::set_checked(self.root, &format!("sqlg.t{i}"), on);
        }
    }

    fn toggle_columns(&self, i: usize) {
        let box_ = self.w(&format!("sqlg.c{i}"));
        if self.cols.borrow().contains_key(&i) {
            let shown = !self.shown.borrow_mut().remove(&i);
            if shown {
                self.shown.borrow_mut().insert(i);
            }
            ui::visible(box_, shown);
            return;
        }
        let Some(name) = self.tables.borrow().get(i).cloned() else { return };
        let (place, id) = (self.place(), self.id.clone());
        kit::bg(
            move || {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                fakegen::plan(&c, live.dialect(), &place.ctx(&name), 200).map_err(|e| e.message)
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok(p) => {
                        let (mut cols, mut unique) = (p.cols, p.unique);
                        // the rules a preset brought
                        let name = t.tables.borrow().get(i).cloned().unwrap_or_default();
                        if let Some(rules) = t.held.borrow_mut().remove(&name) {
                            if let Err(e) = rules::apply(&mut cols, &mut unique, &rules) {
                                t.status(&format!("{name}: {e}"));
                            }
                        }
                        t.render_columns(i, &cols, &unique, &p.notes);
                        t.cols.borrow_mut().insert(i, Cols { specs: cols });
                    }
                    Err(e) => crate::views::toast_error(&e),
                }
            },
        );
    }

    fn render_columns(&self, i: usize, cols: &[ColSpec], unique: &[Vec<String>], notes: &[String]) {
        let box_ = self.w(&format!("sqlg.c{i}"));
        ui::clear(box_);
        let id = &self.id;
        let mut xml = format!(
            r#"<WrapBox Spacing="6"><Label Class="dim" Text="Generator · settings · NULL % · unique · AI" Slot.VAlign="Center"/><Button Style="Flat" Text="Save as table preset…" OnClicked="sqlg.tsave:{id}|{i}"/><Button Style="Flat" Text="Apply a table preset…" OnClicked="sqlg.tload:{id}|{i}"/></WrapBox>
<Label Class="muted" Wrap="true" Text="Settings: integer 1..100 · decimal 0..1000 2 · date 2020-01-01..2026-12-31 · list red:5|green:3|blue · regex [A-Z]{{3}}-\d{{4}} · template {{first_name|lower}}.{{last_name|lower}}@example.com ({{#}} = row number; filters lower upper ascii slug initial digits) · sequence 1 · npwp 15 or 16 · gender L|P"/>"#
        );
        for n in notes {
            xml.push_str(&format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(n)));
        }
        for (j, c) in cols.iter().enumerate() {
            let at = KINDS.iter().position(|k| *k == c.gen.kind()).unwrap_or(0);
            let uniq = unique.iter().any(|g| g.len() == 1 && g[0] == c.name);
            xml.push_str(&format!(
                r#"<WrapBox Spacing="6"><Label Text="{} ({})" MinWidth="170" Slot.VAlign="Center"/>{}<TextInput Name="sqlg.p{i}_{j}" Text="{}" Width="200" Enabled="{}"/>{}<Checkbox Name="sqlg.u{i}_{j}" Text="Unique" Checked="{uniq}" Slot.VAlign="Center"/><Checkbox Name="sqlg.a{i}_{j}" Text="AI" Checked="{}" Slot.VAlign="Center" OnChanged="sqlg.est:{id}"/></WrapBox>"#,
                esc(&c.name),
                esc(&c.type_),
                kit::combo_xml(&format!("sqlg.k{i}_{j}"), KINDS, at, r#"Width="130""#),
                esc(&if matches!(c.gen, Gen::Pick(_)) { String::new() } else { c.gen.params() }),
                !matches!(c.gen, Gen::Pick(_)),
                if c.nullable { format!(r#"<HBox Spacing="4" MinWidth="110"><Label Class="dim" Text="NULL %" Slot.VAlign="Center"/><TextInput Name="sqlg.n{i}_{j}" Text="{}" Width="50"/></HBox>"#, (c.nulls * 100.0).round()) } else { r#"<Label Class="muted" Text="NOT NULL" MinWidth="110" Slot.VAlign="Center"/>"#.to_string() },
                false
            ));
        }
        ui::add_xml(box_, &format!(r#"<VBox Spacing="3">{xml}</VBox>"#));
        ui::visible(box_, true);
        self.shown.borrow_mut().insert(i);
    }

    /// The rules of table i: from its open editor, or what a preset brought.
    fn rules(&self, i: usize) -> Vec<ColRule> {
        let cols = self.cols.borrow();
        let Some(c) = cols.get(&i) else {
            let name = self.tables.borrow().get(i).cloned().unwrap_or_default();
            return self.held.borrow().get(&name).cloned().unwrap_or_default();
        };
        c.specs
            .iter()
            .enumerate()
            .map(|(j, s)| {
                let k = kit::combo(self.root, &format!("sqlg.k{i}_{j}")).clamp(0, KINDS.len() as i32 - 1) as usize;
                let nulls = if s.nullable { kit::text_of(self.root, &format!("sqlg.n{i}_{j}")).trim().trim_end_matches('%').parse::<f64>().ok().map(|n| (n / 100.0).clamp(0.0, 1.0)) } else { None };
                ColRule { name: s.name.clone(), kind: KINDS[k].to_string(), params: kit::text_of(self.root, &format!("sqlg.p{i}_{j}")).trim().to_string(), nulls, unique: kit::checked(self.root, &format!("sqlg.u{i}_{j}")), ai: kit::checked(self.root, &format!("sqlg.a{i}_{j}")) }
            })
            .collect()
    }

    fn num(&self, name: &str, d: u64) -> u64 {
        kit::text_of(self.root, name).trim().replace([',', '.', '_', ' '], "").parse().unwrap_or(d)
    }

    /// The job as the form says.
    fn config(&self) -> GenCfg {
        let mut tables = Vec::new();
        for (i, name) in self.tables.borrow().iter().enumerate() {
            if !kit::checked(self.root, &format!("sqlg.t{i}")) {
                continue;
            }
            let rows = kit::text_of(self.root, &format!("sqlg.tr{i}")).trim().replace([',', '.', '_'], "").parse::<u64>().ok();
            tables.push(TableCfg { name: name.clone(), rows, rules: self.rules(i), ai: kit::checked(self.root, &format!("sqlg.ta{i}")) });
        }
        GenCfg {
            place: self.place(),
            tables,
            rows: self.num("sqlg.rows", 100).min(10_000_000),
            locale: Locale::ALL[kit::combo(self.root, "sqlg.locale").clamp(0, 1) as usize],
            seed: self.num("sqlg.seedv", 1),
            batch: self.num("sqlg.batch", 500).clamp(1, 50_000) as usize,
            ai: kit::checked(self.root, "sqlg.ai"),
            ai_opts: AiOpts { per_request: (self.num("sqlg.aiper", 20) as usize).clamp(1, genai::MAX_PER_REQUEST), max_requests: (self.num("sqlg.aimax", 5) as usize).clamp(1, genai::MAX_REQUESTS), samples: kit::checked(self.root, "sqlg.aisamples") },
            stop_on_error: kit::checked(self.root, "sqlg.stoperr"),
        }
    }

    fn estimate(&self) {
        let cfg = self.config();
        let n = cfg.ai_requests();
        ui::set_text(self.w("sqlg.aiest"), &if !cfg.ai {
            "The AI is not used.".to_string()
        } else if n == 0 {
            "No table or column has AI ticked: no requests.".to_string()
        } else {
            format!("At most {n} AI request{} for {} table{} ({} rows per request).", if n == 1 { "" } else { "s" }, cfg.tables.iter().filter(|t| t.ai || t.rules.iter().any(|r| r.ai)).count(), if n == 1 { "" } else { "s" }, cfg.ai_opts.per_request)
        });
    }

    fn preview(&self, i: usize) {
        let Some(name) = self.tables.borrow().get(i).cloned() else { return };
        let rules = self.rules(i);
        let (place, id, seed, locale) = (self.place(), self.id.clone(), self.num("sqlg.seedv", 1), Locale::ALL[kit::combo(self.root, "sqlg.locale").clamp(0, 1) as usize]);
        ui::set_text(self.w("sqlg.pvname"), &format!("{name}: generating…"));
        kit::bg(
            move || -> Result<(Vec<Col>, Vec<Vec<crate::views::sql::sqlcore::Value>>), String> {
                let (live, c) = manager::main(&place.conn, place.db.as_deref()).map_err(|e| e.message)?;
                let p = fakegen::plan(&c, live.dialect(), &place.ctx(&name), whole::PARENTS).map_err(|e| e.message)?;
                let (mut cols, mut unique) = (p.cols, p.unique);
                rules::apply(&mut cols, &mut unique, &rules)?;
                let mut g = Generator::new(cols, &unique, seed).with_locale(locale);
                let columns: Vec<Col> = g.insert_columns().iter().map(|c| Col { name: c.name.clone(), type_: c.type_.clone(), ..Default::default() }).collect();
                let mut rows = Vec::new();
                for _ in 0..20 {
                    rows.push(g.row()?);
                }
                Ok((columns, rows))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                let name = t.tables.borrow().get(i).cloned().unwrap_or_default();
                match r {
                    Ok((cols, rows)) => {
                        ui::set_text(t.w("sqlg.pvname"), &format!("{name}: 20 rows (the AI columns show the generator's fallback)"));
                        t.grid.set_data(cols, rows, None, false);
                    }
                    Err(e) => ui::set_text(t.w("sqlg.pvname"), &format!("{name}: {e}")),
                }
            },
        );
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
        set_editor(self.root, "sqlg.log", &text);
        let ed = self.w("sqlg.log");
        unsafe { Rtext_editor_scroll_to_line(ed, Rtext_editor_get_line_count(ed)) };
    }

    fn busy(&self, on: bool) {
        self.running.set(on);
        ui::set_attr(self.w("sqlg.go"), "Enabled", if on { "false" } else { "true" });
        ui::set_attr(self.w("sqlg.stopbtn"), "Enabled", if on { "true" } else { "false" });
    }

    fn start(&self) {
        if self.running.get() {
            return;
        }
        let cfg = self.config();
        if cfg.tables.is_empty() {
            return self.status("Tick at least one table.");
        }
        if !menu::is_connected(&cfg.place.conn) {
            return self.status("Connect first.");
        }
        let Ok(live) = manager::live(&cfg.place.conn) else { return self.status("Not connected.") };
        if live.read_only() {
            return self.status("The connection is read-only.");
        }
        let total: u64 = cfg.tables.iter().map(|t| cfg.rows_of(t)).sum();
        if live.env() == "prod" && !kit::confirm_action("Generate data", &format!("Insert {} fake rows into {} tables of a PRODUCTION connection?", kit::count(total), cfg.tables.len()), "Insert", true) {
            return;
        }
        let mut xml = String::new();
        for (i, t) in cfg.tables.iter().enumerate() {
            xml.push_str(&format!(r#"<WrapBox Spacing="8"><Label Text="{}" MinWidth="160" Slot.VAlign="Center"/><ProgressBar Name="sqlg.p{i}" Value="0" Width="200" Slot.VAlign="Center"/><Label Name="sqlg.pl{i}" Class="muted" Text="waiting" Slot.VAlign="Center"/></WrapBox>"#, esc(&t.name)));
        }
        let box_ = self.w("sqlg.progress");
        ui::clear(box_);
        ui::add_xml(box_, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
        self.log.borrow_mut().clear();
        self.log(&format!("{} table{} · {} rows each unless set · {} · seed {}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.rows, cfg.locale.label(), cfg.seed));
        self.status("Running…");
        self.cancel.store(false, Ordering::SeqCst);
        self.busy(true);
        let (id, cancel, conn) = (self.id.clone(), self.cancel.clone(), cfg.place.conn.clone());
        std::thread::spawn(move || {
            let provider = if cfg.ai { genai::load_provider() } else { None };
            let mut last = std::time::Instant::now();
            let post = |e: GEv| {
                let id = id.clone();
                rt::post(move || {
                    if let Some(t) = tab(&id) {
                        t.event(e);
                    }
                });
            };
            let r = whole::run_generate(&cfg, provider, &cancel, &mut |e| {
                if matches!(e, GEv::Progress { .. }) {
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
                menu::structure_changed(&conn);
                match r {
                    Ok(sum) => {
                        t.log(&sum.text());
                        let rows: u64 = sum.tables.iter().map(|x| x.inserted).sum();
                        let failed = sum.failed();
                        t.status(&format!("{} rows in {} tables{}{}{}.", kit::count(rows), sum.tables.iter().filter(|x| x.inserted > 0).count(), if failed > 0 { format!(", {failed} failed (see the log)") } else { String::new() }, if sum.ai_requests > 0 { format!(", {} AI requests", sum.ai_requests) } else { String::new() }, if sum.stopped { " (stopped)" } else { "" }));
                        crate::views::toast(&format!("{} fake rows generated", kit::count(rows)));
                    }
                    Err(e) => {
                        t.status(&e.message);
                        t.log(&e.message);
                    }
                }
            });
        });
    }

    fn event(&self, e: GEv) {
        match e {
            GEv::Log(s) => self.log(&s),
            GEv::Progress { table, rows, total, rate } => {
                let p = self.w(&format!("sqlg.p{table}"));
                if p != R_INVALID_ID {
                    unsafe { Rprogress_bar_set_value(p, (rows as f32 / total.max(1) as f32).min(1.0)) };
                }
                ui::set_text(self.w(&format!("sqlg.pl{table}")), &format!("{} of {} rows · {} rows/s", kit::count(rows), kit::count(total), kit::count(rate as u64)));
            }
            GEv::Done { table, ok, rows } => {
                let p = self.w(&format!("sqlg.p{table}"));
                if p != R_INVALID_ID && ok {
                    unsafe { Rprogress_bar_set_value(p, 1.0) };
                }
                let l = self.w(&format!("sqlg.pl{table}"));
                ui::set_text(l, &if ok { format!("✓ {} rows", kit::count(rows)) } else { "✗ see the log".to_string() });
                ui::set_attr(l, "Class", if ok { "good" } else { "bad" });
            }
        }
    }

    fn save_task(&self) {
        let cfg = self.config();
        if cfg.tables.is_empty() {
            return crate::views::toast("Tick at least one table first");
        }
        let Some(name) = ask("Save as task", "Name of the task", &format!("Generate data: {} tables", cfg.tables.len())) else { return };
        save_task("generate", &name, &cfg.place.conn, cfg.to_json());
    }

    // ---------- presets ----------

    fn presets_menu(self: &Rc<Self>) {
        let (x, y) = kit::mouse();
        let mut items = Vec::new();
        let me = self.clone();
        items.push(kit::item("Save as a database preset…", move || me.save_db_preset()));
        let list = rules::presets(Some("database"));
        if !list.is_empty() {
            items.push(kit::sep());
        }
        for p in list.iter().cloned() {
            let me = self.clone();
            items.push(kit::item(&format!("Load: {}", p.name), move || me.load_db_preset(&p)));
        }
        for p in list {
            items.push(kit::item(&format!("Delete: {}", p.name), move || {
                if kit::confirm_action("Presets", &format!("Delete the preset \"{}\"?", p.name), "Delete", true) {
                    rules::delete_preset(&p.id);
                }
            }));
        }
        kit::menu_at(x, y, items);
    }

    fn save_db_preset(&self) {
        let cfg = self.config();
        let Some(name) = ask("Save as a preset", "Name of the preset", &cfg.place.db.clone().unwrap_or_else(|| "My data".into())) else { return };
        let mut p = Preset { name, scope: "database".into(), locale: cfg.locale, ..Default::default() };
        p.rows.insert("*".into(), cfg.rows);
        for (i, t) in self.tables.borrow().iter().enumerate() {
            // (a table whose editor was never opened keeps its guessed rules: an empty list)
            p.tables.insert(t.clone(), self.rules(i));
            if let Ok(n) = kit::text_of(self.root, &format!("sqlg.tr{i}")).trim().parse::<u64>() {
                p.rows.insert(t.clone(), n);
            }
            if kit::checked(self.root, &format!("sqlg.ta{i}")) {
                p.ai.insert(t.clone(), true);
            }
        }
        match rules::save_preset(&p) {
            Ok(_) => crate::views::toast(&format!("Saved the preset \"{}\"", p.name)),
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    fn load_db_preset(&self, p: &Preset) {
        kit::set_combo(self.root, "sqlg.locale", Locale::ALL.iter().position(|l| *l == p.locale).unwrap_or(0) as i32);
        if let Some(n) = p.rows.get("*") {
            kit::set_text_of(self.root, "sqlg.rows", &n.to_string());
        }
        let names = self.tables.borrow().clone();
        for (i, t) in names.iter().enumerate() {
            kit::set_text_of(self.root, &format!("sqlg.tr{i}"), &p.rows.get(t).map(|n| n.to_string()).unwrap_or_default());
            kit::set_checked(self.root, &format!("sqlg.ta{i}"), p.ai.get(t).copied().unwrap_or(false));
            if let Some(r) = p.tables.get(t) {
                self.held.borrow_mut().insert(t.clone(), r.clone());
                // an open editor shows the preset's rules again
                if self.cols.borrow_mut().remove(&i).is_some() {
                    self.toggle_columns(i);
                }
            }
        }
        self.estimate();
        crate::views::toast(&format!("Loaded the preset \"{}\"", p.name));
    }

    fn save_table_preset(&self, i: usize) {
        let Some(table) = self.tables.borrow().get(i).cloned() else { return };
        let Some(name) = ask("Save as a table preset", "Name of the preset", &table) else { return };
        let mut p = Preset { name, scope: "table".into(), table: table.clone(), locale: Locale::ALL[kit::combo(self.root, "sqlg.locale").clamp(0, 1) as usize], ..Default::default() };
        p.tables.insert(table, self.rules(i));
        match rules::save_preset(&p) {
            Ok(_) => crate::views::toast(&format!("Saved the table preset \"{}\"", p.name)),
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    fn table_presets_menu(self: &Rc<Self>, i: usize) {
        let (x, y) = kit::mouse();
        let list = rules::presets(Some("table"));
        if list.is_empty() {
            return crate::views::toast("No table presets yet: Save as table preset… makes one");
        }
        let items = list
            .into_iter()
            .map(|p| {
                let me = self.clone();
                kit::item(&format!("{} (from {})", p.name, p.table), move || {
                    let Some(rules) = p.rules_for("").cloned() else { return };
                    let Some(name) = me.tables.borrow().get(i).cloned() else { return };
                    me.held.borrow_mut().insert(name, rules);
                    me.cols.borrow_mut().remove(&i);
                    me.toggle_columns(i);
                })
            })
            .collect();
        kit::menu_at(x, y, items);
    }
}

impl Tab for GenTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "generate"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Generate data".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn close(&self) -> bool {
        if self.running.get() && !kit::confirm_action("Generate data", "The job is still running. Stop it? (The rows inserted so far stay.)", "Stop and close", true) {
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

/// Headless self-test (sqlui::selftest): the tab on the throwaway SQLite database (customers, orders), a table's
/// columns opened, a preview, and a real job of 3 rows per table with an Indonesian locale (removed again).
pub fn selftest(conn: &str) {
    let t = GenTab::new(conn, &Ctx::default());
    menu::add_tab(t.clone(), true);
    t.pick.set_place(Place { conn: conn.into(), db: None, schema: None }, "");
    t.render_tables(vec!["customers".into(), "orders".into()]);
    t.toggle_columns(0);
    kit::set_combo(t.root, "sqlg.locale", 1);
    kit::set_text_of(t.root, "sqlg.rows", "3");
    t.preview(1);
    let cfg = t.config();
    let c2 = cfg.clone();
    let r = kit::wait(move || whole::run_generate(&c2, None, &AtomicBool::new(false), &mut |_| {}));
    match r {
        Ok(s) if s.failed() == 0 && s.order == vec!["customers".to_string(), "orders".to_string()] => {}
        Ok(s) => eprintln!("sql selftest: generate: {}", s.text()),
        Err(e) => eprintln!("sql selftest: generate: {}", e.message),
    }
    let c3 = conn.to_string();
    kit::wait(move || {
        if let Ok((_, c)) = manager::main(&c3, None) {
            let _ = c.exec("DELETE FROM orders WHERE id > 2", &[]);
            let _ = c.exec("DELETE FROM customers WHERE id > 2", &[]);
        }
    });
}
