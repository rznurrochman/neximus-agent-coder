//! The migrations tab of a target database: the versioned scripts of its folder (V001__name.sql), which are
//! pending and which were applied (from neximus_schema_history, read only: the table is created only by "Apply
//! pending"), changed files (checksum mismatch), and Apply pending in version order. The engine is
//! src/sql/diff/migrate.rs.
use super::super::grid::{Grid, Hooks};
use super::super::kit;
use super::super::Tab;
use super::set_editor;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::Place;
use crate::views::sql::sqlcore::diff::migrate::{self, Overview};
use crate::views::sql::sqlcore::{records, Col, Value};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<MigrationsTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<MigrationsTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let on = |name: &str, f: fn(&Rc<MigrationsTab>)| {
        rt::on_arg(name, move |id, _| {
            if let Some(t) = tab(id) {
                f(&t);
            }
        })
    };
    on("sqlm.refresh", |t| t.refresh());
    on("sqlm.apply", |t| t.apply());
    on("sqlm.folder", |t| t.choose_folder());
    on("sqlm.reset", |t| {
        migrate::set_folder(&t.place.conn, None);
        t.refresh();
    });
    on("sqlm.open", |t| {
        let dir = migrate::folder(&t.place.conn);
        let _ = crate::os::fs::create_dir_all(&dir);
        unsafe { Raction_fire(cstr(&format!("open:{}", dir.display())).as_ptr(), R_INVALID_ID) };
    });
    rt::on_arg("sqlm.show", |arg, _| {
        let Some((id, i)) = arg.split_once('|') else { return };
        if let (Some(t), Ok(i)) = (tab(id), i.parse::<usize>()) {
            t.show_file(i);
        }
    });
}

/// Opens (or shows again) the migrations of a target database.
pub fn open(place: &Place) {
    let existing = menu::find_tab(|t| t.as_any().downcast_ref::<MigrationsTab>().is_some_and(|m| m.place == *place));
    if let Some(t) = existing {
        return menu::activate_tab(&t.id());
    }
    menu::add_tab(MigrationsTab::new(place), true);
}

pub struct MigrationsTab {
    id: String,
    place: Place,
    root: Rid,
    grid: Rc<Grid>,
    files: RefCell<Vec<migrate::Migration>>,
}

impl MigrationsTab {
    pub fn new(place: &Place) -> Rc<MigrationsTab> {
        init_actions();
        let id = format!("migrations-{}", records::uuid());
        let name = menu::conn(&place.conn).map(|c| c.name).unwrap_or_default();
        let where_ = [place.db.clone(), place.schema.clone()].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        let xml = format!(
            r#"<VBox Spacing="0" Slot.Fill="1"><ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="Migrations · {}" TextSize="16" Slot.VAlign="Center"/>
    <Button Text="&#xf021; Refresh" OnClicked="sqlm.refresh:{id}"/><Button Name="sqlm.applybtn" Text="&#xf04b; Apply pending" Style="Primary" OnClicked="sqlm.apply:{id}"/>
    <Button Text="Choose folder…" OnClicked="sqlm.folder:{id}"/><Button Text="Default folder" OnClicked="sqlm.reset:{id}"/><Button Text="Open folder" OnClicked="sqlm.open:{id}"/></WrapBox>
  <Label Name="sqlm.dir" Class="muted" Text="" Wrap="true" Selectable="true"/>
  <Label Class="muted" Wrap="true" Text="Scripts named V001__what.sql run in version order, each in a transaction where the database can roll back structure changes. What was applied is recorded in {} (created the first time you apply)."/>
  <Label Name="sqlm.warn" Class="bad" Text="" Wrap="true" Visibility="Collapsed"/>
  <Label Text="Pending" TextSize="14"/>
  <VBox Name="sqlm.pending" Spacing="2"/>
  <Label Text="Applied" TextSize="14"/>
  <Custom Name="sqlm.grid" Clip="true" MinHeight="180" Height="220"/>
  <TextEditor Name="sqlm.text" Language="SQL" ReadOnly="true" MinHeight="200" Height="260"/>
</VBox></ScrollBox></VBox>"#,
            esc(&if where_.is_empty() { name } else { format!("{name} · {where_}") }),
            migrate::HISTORY
        );
        let root = widget_from_xml(&xml);
        let grid = Grid::new(find(root, "sqlm.grid"), Hooks::default());
        let t = Rc::new(MigrationsTab { id: id.clone(), place: place.clone(), root, grid, files: RefCell::new(Vec::new()) });
        TABS.with(|m| m.borrow_mut().insert(id, t.clone()));
        t.refresh();
        t
    }

    fn w(&self, n: &str) -> Rid {
        find(self.root, n)
    }

    fn refresh(&self) {
        let dir = migrate::folder(&self.place.conn);
        ui::set_text(self.w("sqlm.dir"), &format!("Folder: {}", dir.display()));
        if !menu::is_connected(&self.place.conn) {
            ui::set_text(self.w("sqlm.warn"), "Not connected: the applied list needs the connection.");
            ui::visible(self.w("sqlm.warn"), true);
            return;
        }
        let (place, id) = (self.place.clone(), self.id.clone());
        kit::bg(
            move || {
                let files = migrate::list(&dir);
                migrate::applied(&place).map(|h| (migrate::overview(&files, h.as_deref()), files))
            },
            move |r| {
                let Some(t) = tab(&id) else { return };
                match r {
                    Ok((o, files)) => t.show(o, files),
                    Err(e) => {
                        ui::set_text(t.w("sqlm.warn"), &e.message);
                        ui::visible(t.w("sqlm.warn"), true);
                    }
                }
            },
        );
    }

    fn show(&self, o: Overview, files: Vec<migrate::Migration>) {
        let mut warn = Vec::new();
        for (v, f, d) in &o.mismatches {
            warn.push(format!("V{v} changed after it was applied (file checksum {f}, recorded {}).", d.map(|c| c.to_string()).unwrap_or_else(|| "none".into())));
        }
        if !o.missing.is_empty() {
            warn.push(format!("Applied, but no file any more: V{}.", o.missing.join(", V")));
        }
        if !o.out_of_order.is_empty() {
            warn.push(format!("Older than what was applied (they run anyway, in order): V{}.", o.out_of_order.join(", V")));
        }
        ui::set_text(self.w("sqlm.warn"), &warn.join("\n"));
        ui::visible(self.w("sqlm.warn"), !warn.is_empty());
        let list = self.w("sqlm.pending");
        ui::clear(list);
        let mut xml = String::new();
        for m in &o.pending {
            let i = files.iter().position(|f| f.file == m.file).unwrap_or(0);
            let failed = o.applied.iter().any(|a| !a.success && migrate::cmp_version(&a.version, &m.version) == std::cmp::Ordering::Equal);
            xml.push_str(&format!(
                r#"<WrapBox Spacing="8"><Button Style="Flat" Text="V{} {}" OnClicked="sqlm.show:{}|{i}"/><Label Class="{}" Text="{}" Slot.VAlign="Center"/></WrapBox>"#,
                esc(&m.version),
                esc(&m.description),
                self.id,
                if failed { "bad" } else { "muted" },
                esc(&if failed { "failed before: runs again".to_string() } else { m.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() })
            ));
        }
        if o.pending.is_empty() {
            xml.push_str(r#"<Label Class="muted" Text="Nothing is pending."/>"#);
        }
        ui::add_xml(list, &format!(r#"<VBox Spacing="2">{xml}</VBox>"#));
        let ro = crate::views::sql::sqlcore::manager::live(&self.place.conn).map(|l| l.read_only()).unwrap_or(true);
        ui::set_attr(self.w("sqlm.applybtn"), "Enabled", if o.pending.is_empty() || ro { "false" } else { "true" });
        let cols = ["#", "version", "description", "checksum", "applied at", "success"].iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect();
        let rows = o.applied.iter().map(|a| vec![Value::Int(a.rank), Value::Text(a.version.clone()), Value::Text(a.description.clone()), a.checksum.map(Value::Int).unwrap_or(Value::Null), Value::Text(a.applied_at.clone()), Value::Text(if a.success { "yes".into() } else { "FAILED".into() })]).collect();
        self.grid.set_data(cols, rows, None, true);
        self.grid.set_empty_text(if o.has_table { "Nothing applied yet." } else { "This database has no history table yet (nothing applied)." });
        *self.files.borrow_mut() = files;
    }

    fn show_file(&self, i: usize) {
        let f = self.files.borrow().get(i).cloned();
        if let Some(f) = f {
            set_editor(self.root, "sqlm.text", &crate::os::fs::read_to_string(&f.file).unwrap_or_default());
        }
    }

    fn choose_folder(&self) {
        let start = migrate::folder(&self.place.conn);
        if let Some(dir) = crate::views::pick_folder("Migrations folder", &start.to_string_lossy()) {
            migrate::set_folder(&self.place.conn, Some(std::path::Path::new(&dir)));
            self.refresh();
        }
    }

    fn apply(&self) {
        let dir = migrate::folder(&self.place.conn);
        let name = menu::conn(&self.place.conn).map(|c| c.name).unwrap_or_default();
        if !kit::confirm_action("Apply pending", &format!("Run the pending migrations of {} on {name}, in version order? The first failure stops (and is rolled back where the database can).", dir.display()), "Apply", true) {
            return;
        }
        let (place, id) = (self.place.clone(), self.id.clone());
        kit::bg(
            move || {
                let mut log = Vec::new();
                let r = migrate::apply_pending(&place, &dir, &AtomicBool::new(false), &mut |s| log.push(s.to_string()));
                (r, log)
            },
            move |(r, log)| {
                let Some(t) = tab(&id) else { return };
                menu::structure_changed(&t.place.conn);
                t.refresh();
                match r {
                    Ok(n) => crate::views::toast(&format!("{} applied", kit::plural(n, "migration", "migrations"))),
                    Err(e) => kit::show_text("A migration failed", &format!("{}\n\n{}", e.message, log.join("\n"))),
                }
            },
        );
    }
}

impl Tab for MigrationsTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "migrations"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.place.conn.clone())
    }
    fn title(&self) -> String {
        "Migrations".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.refresh();
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}
