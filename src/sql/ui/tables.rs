//! The "Tables" tab: the tables of one database / schema as a list with a check box each (src/views/bulk.rs), to
//! truncate or drop several at once. The confirmation shows each table's statement, and the database's name must
//! be typed before it runs; each statement then runs alone (sqlcore::bulkops, the navigator's own Drop / Truncate
//! path), with a result per table. Opened from the navigator's "Tables" group ("Select tables…").
use super::kit;
use super::Tab;
use crate::remote::lively::{self, CardHooks};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::bulk::{self, Action, List};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::{bulkops, manager, Ctx, ObjItem};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

thread_local! {
    static TABS: RefCell<HashMap<String, Rc<TablesTab>>> = RefCell::new(HashMap::new());
}

fn tab(id: &str) -> Option<Rc<TablesTab>> {
    TABS.with(|m| m.borrow().get(id).cloned())
}

pub struct TablesTab {
    id: String,
    conn: String,
    /// db / schema
    ctx: Ctx,
    root: Rid,
    items: RefCell<Vec<ObjItem>>,
    filter: RefCell<String>,
    error: RefCell<Option<String>>,
    loading: Cell<bool>,
    built: Cell<bool>,
}

/// The bulk key of a tab's list.
fn bkey(id: &str) -> String {
    format!("sql.tables:{id}")
}

/// The name typed to confirm: the database's (SQLite and the like: the file's name).
pub fn confirm_word(conn: &str, ctx: &Ctx) -> String {
    if let Some(db) = ctx.db.clone().filter(|d| !d.is_empty()) {
        return db;
    }
    let st = menu::status(conn);
    if !st.default_db.is_empty() && !st.default_db.contains('/') {
        return st.default_db;
    }
    // a database file: its name ("shop.db")
    let rec = menu::conn(conn);
    if let Some(f) = rec.as_ref().map(|c| c.file.clone()).filter(|f| !f.is_empty()) {
        if let Some(n) = std::path::Path::new(&f).file_name() {
            return n.to_string_lossy().into_owned();
        }
    }
    rec.map(|c| c.name).unwrap_or_else(|| "main".into())
}

impl TablesTab {
    pub fn new(conn: &str, ctx: &Ctx) -> Rc<TablesTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        let id = format!("tables-{}", crate::views::sql::sqlcore::records::uuid());
        let ctx = Ctx { db: ctx.db.clone(), schema: ctx.schema.clone(), ..Default::default() };
        let t = Rc::new(TablesTab { id: id.clone(), conn: conn.into(), ctx, root, items: RefCell::new(Vec::new()), filter: RefCell::new(String::new()), error: RefCell::new(None), loading: Cell::new(false), built: Cell::new(false) });
        TABS.with(|m| m.borrow_mut().insert(id.clone(), t.clone()));
        t.register();
        t
    }

    /// The connection and place this tab lists.
    pub fn place(&self) -> (&str, &Ctx) {
        (&self.conn, &self.ctx)
    }

    fn where_(&self) -> String {
        [self.ctx.db.as_deref(), self.ctx.schema.as_deref()].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(".")
    }

    fn register(&self) {
        let key = bkey(&self.id);
        let (conn, ctx) = (self.conn.clone(), self.ctx.clone());
        let rec = menu::conn(&conn);
        let ro = rec.as_ref().is_some_and(|c| c.read_only);
        let prod = rec.as_ref().is_some_and(|c| c.env == "prod");
        let cname = rec.map(|c| c.name).unwrap_or_default();
        let kind = menu::meta(&conn).map(|m| m.kind);
        let word = confirm_word(&conn, &ctx);
        let tid = self.id.clone();
        let rows_of = move |name: &str| tab(&tid).and_then(|t| t.items.borrow().iter().find(|i| i.name == name).and_then(|i| i.rows));
        let make = |name: &str, label: &str, verb: &str, subtitle: &str| {
            let (conn, ctx, cname, rows_of, what) = (conn.clone(), ctx.clone(), cname.clone(), rows_of.clone(), name.to_string());
            let (ctx2, what2, is_drop) = (ctx.clone(), what.clone(), name == "drop");
            let mut a = Action::new(name, label)
                .verb(verb)
                .subtitle(subtitle)
                .word(&word)
                .applies(move |_, _| if ro { Err("the connection is read-only".into()) } else { Ok(()) })
                // the statement each table runs, shown before anything runs
                .detail(move |id, _| kind.map(|k| bulkops::table_statement_for(k, &what2, &ctx2.named(id)).unwrap_or_else(|e| e.message)))
                .warn(move |id, _| rows_of(id).filter(|r| *r > 0).map(|r| format!("~{} rows go", kit::count(r as u64))))
                .notes(move |ids, _| {
                    let mut out = vec!["Each statement runs on its own; a table that fails does not stop the others.".to_string()];
                    if prod {
                        out.insert(0, format!("{cname} is a production connection."));
                    }
                    if !ids.is_empty() && is_drop {
                        out.push("Views, triggers and foreign keys that use a dropped table may stop working or block the drop.".into());
                    }
                    out
                })
                .each(move |id, _| bulkops::table_action(&conn, &what, &ctx.named(id)).map_err(|e| e.message));
            if name == "drop" {
                a = a.danger();
            }
            a
        };
        let truncate = make("truncate", "Truncate", "Truncating", "Every row of each table is deleted; the tables stay. This cannot be undone.");
        let drop = make("drop", "Drop", "Dropping", "The tables and all their rows are deleted. This cannot be undone.");
        let (t1, t2) = (self.id.clone(), self.id.clone());
        let conn2 = self.conn.clone();
        bulk::register(
            &key,
            List::new("table", "tables")
                .action(truncate)
                .action(drop)
                .redraw(move || {
                    if let Some(t) = tab(&t1) {
                        t.render();
                    }
                })
                .done(move |_| {
                    menu::structure_changed(&conn2);
                    if let Some(t) = tab(&t2) {
                        t.load();
                    }
                }),
        );
    }

    fn build(&self) {
        if self.built.replace(true) {
            return;
        }
        let id = &self.id;
        let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
        let place = self.where_();
        ui::add_xml(
            self.root,
            &format!(
                r#"<VBox Name="sqltb.sec:{id}" Spacing="6" Slot.Fill="1" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="{}" TextSize="15"/><Label Name="sqltb.count:{id}" Class="muted" Text="" Slot.VAlign="Center"/>
    <TextInput Name="sqltb.filter:{id}" Placeholder="Filter tables" Width="200"/><Button Text="Refresh" OnClicked="sqltb.refresh:{id}"/></WrapBox>
  <Label Class="dim" Wrap="true" Text="Tick tables to truncate or drop them. The statements are shown first, and the database's name is typed to confirm."/>
  <VBox Name="sqltb.bulk:{id}"/>
  <ScrollBox Slot.Fill="1"><VBox Name="sqltb.list:{id}" Spacing="4" Slot.Padding="0,0,10,0"/></ScrollBox>
</VBox>"#,
                esc(&format!("Tables · {name}{}", if place.is_empty() { String::new() } else { format!(" · {place}") }))
            ),
        );
        let tid = self.id.clone();
        ui::on_text_changed(find(self.root, &format!("sqltb.filter:{id}")), move |text| {
            if let Some(t) = tab(&tid) {
                *t.filter.borrow_mut() = text.trim().to_lowercase();
                t.render();
            }
        });
        bulk::keys(&bkey(id), find(self.root, &format!("sqltb.sec:{id}")));
    }

    fn load(&self) {
        if !menu::is_connected(&self.conn) {
            ui::clear(self.root);
            self.built.set(false);
            ui::add_xml(
                self.root,
                &format!(r#"<VBox Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="sqltb.connect:{}" Slot.HAlign="Center"/></VBox>"#, self.id),
            );
            return;
        }
        self.build();
        self.loading.set(true);
        self.render();
        let (conn, ctx, tid) = (self.conn.clone(), self.ctx.clone(), self.id.clone());
        kit::bg(
            move || manager::objects(&conn, &ctx),
            move |r| {
                let Some(t) = tab(&tid) else { return };
                t.loading.set(false);
                match r {
                    Ok(o) => {
                        *t.items.borrow_mut() = o.tables.unwrap_or_default();
                        *t.error.borrow_mut() = None;
                    }
                    Err(e) => *t.error.borrow_mut() = Some(e.message),
                }
                t.render();
            },
        );
    }

    fn render(&self) {
        if !self.built.get() {
            return;
        }
        let id = &self.id;
        let key = bkey(id);
        let filter = self.filter.borrow().clone();
        let items = self.items.borrow().clone();
        let shown: Vec<&ObjItem> = items.iter().filter(|i| filter.is_empty() || i.name.to_lowercase().contains(&filter)).collect();
        // outside any borrow of the tab: the actions read its items
        bulk::update(&key, items.iter().map(|i| (i.name.clone(), i.name.clone())).collect(), shown.iter().map(|i| i.name.clone()).collect());
        bulk::draw_bar(&key, find(self.root, &format!("sqltb.bulk:{id}")));
        ui::set_text(
            find(self.root, &format!("sqltb.count:{id}")),
            &if filter.is_empty() { kit::plural(items.len(), "table", "tables") } else { format!("{} of {}", shown.len(), items.len()) },
        );
        let mut out = String::new();
        if let Some(e) = self.error.borrow().as_ref() {
            out.push_str(&format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(e)));
        } else if self.loading.get() && items.is_empty() {
            out.push_str(&crate::views::motion::skeleton_xml(4));
        } else if items.is_empty() {
            out.push_str(r#"<Label Class="muted" Text="No tables here."/>"#);
        } else if shown.is_empty() {
            out.push_str(r#"<Label Class="muted" Text="No table matches the filter."/>"#);
        }
        for (n, i) in shown.iter().enumerate() {
            let rows = i.rows.map(|r| format!("~{} rows", kit::count(r.max(0) as u64))).unwrap_or_default();
            let size = i.size.map(|b| kit::bytes(b.max(0) as u64)).unwrap_or_default();
            let sub = [rows, size, i.info.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            out.push_str(&format!(
                r#"<Border Name="sqltb.row:{id}:{n}" Class="{}" Padding="8,4"><WrapBox Spacing="8">{}<Label Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox></Border>"#,
                bulk::card_class(&key, &i.name),
                bulk::check_xml(&key, &i.name),
                esc(&format!("\u{f0ce}  {}", i.name)),
                esc(&sub),
            ));
        }
        let host = find(self.root, &format!("sqltb.list:{id}"));
        ui::clear(host);
        ui::add_xml(host, &format!(r#"<VBox Spacing="4">{out}</VBox>"#));
        for (n, i) in shown.iter().enumerate() {
            let card = find(host, &format!("sqltb.row:{id}:{n}"));
            if card == R_INVALID_ID {
                continue;
            }
            let (conn, ctx, name) = (self.conn.clone(), self.ctx.clone(), i.name.clone());
            lively::card(card, CardHooks::new().click(bulk::card_click(&key, &i.name)).double(move |_| {
                menu::open_table(&conn, &ctx.named(&name), "table", None, false, Ctx::default());
            }));
        }
    }
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    rt::on_arg("sqltb.refresh", |id, _| {
        if let Some(t) = tab(id) {
            t.load();
        }
    });
    rt::on_arg("sqltb.connect", |id, _| {
        if let Some(t) = tab(id) {
            if menu::connect(&t.conn) {
                t.load();
            }
        }
    });
}

impl Tab for TablesTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "tables"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        let w = self.where_();
        if w.is_empty() {
            "Tables".into()
        } else {
            format!("Tables · {w}")
        }
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.load();
    }
    fn close(&self) -> bool {
        TABS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if !menu::is_connected(&self.conn) {
            self.load();
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}
