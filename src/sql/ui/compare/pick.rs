//! A picker of "where": a connection, its database and schema, and (optionally) a table, as combo boxes in a card.
//! Shared by the compare and the transfer tabs. Lists load on threads; picking a connection that is not
//! connected connects it (asking for a password when needed).
use super::super::kit;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::copy::Place;
use crate::views::sql::sqlcore::records::ConnRec;
use crate::views::sql::sqlcore::{manager, Ctx, Kind};
use raven::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The XML of a picker card (names start with `prefix`).
pub fn picker_xml(prefix: &str, title: &str, with_table: bool) -> String {
    let combo = |n: &str| format!(r#"<ComboBox Name="{prefix}.{n}" MinWidth="200"/>"#);
    format!(
        r#"<Border Class="card" Padding="10" MinWidth="300" MaxWidth="560"><VBox Spacing="6">
  <Label Text="{}" TextSize="14"/>
  {}
  <VBox Name="{prefix}.dbf" Spacing="3"><Label Class="dim" Text="Database"/>{}</VBox>
  <VBox Name="{prefix}.schf" Spacing="3"><Label Class="dim" Text="Schema"/>{}</VBox>
  <VBox Name="{prefix}.tblf" Spacing="3" Visibility="{}"><Label Class="dim" Text="Table"/>{}</VBox>
  <Label Name="{prefix}.note" Class="muted" Text="" Wrap="true"/>
</VBox></Border>"#,
        esc(title),
        kit::field("Connection", &combo("conn")),
        combo("db"),
        combo("schema"),
        if with_table { "Visible" } else { "Collapsed" },
        combo("table")
    )
}

pub struct PlacePicker {
    scope: Rid,
    prefix: String,
    conns: RefCell<Vec<ConnRec>>,
    dbs: RefCell<Vec<String>>,
    schemas: RefCell<Vec<String>>,
    tables: RefCell<Vec<String>>,
    pub place: RefCell<Place>,
    pub table: RefCell<String>,
    want: RefCell<Ctx>,
    /// a list is loading
    busy: Cell<u32>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
}

impl PlacePicker {
    /// Hooks the combos of a picker built from `picker_xml` inside `scope`.
    pub fn new(scope: Rid, prefix: &str) -> Rc<PlacePicker> {
        let p = Rc::new(PlacePicker {
            scope,
            prefix: prefix.into(),
            conns: RefCell::new(Vec::new()),
            dbs: RefCell::new(Vec::new()),
            schemas: RefCell::new(Vec::new()),
            tables: RefCell::new(Vec::new()),
            place: RefCell::new(Place::default()),
            table: RefCell::new(String::new()),
            want: RefCell::new(Ctx::default()),
            busy: Cell::new(0),
            on_change: RefCell::new(None),
        });
        let w = |n: &str| find(scope, &format!("{prefix}.{n}"));
        let me = p.clone();
        kit::on_combo(w("conn"), move |i| {
            let id = me.conns.borrow().get(i.max(0) as usize).map(|c| c.id.clone());
            if let Some(id) = id {
                if id != me.place.borrow().conn {
                    *me.want.borrow_mut() = Ctx::default();
                    me.set_conn(&id);
                }
            }
        });
        let me = p.clone();
        kit::on_combo(w("db"), move |i| {
            let db = me.dbs.borrow().get(i.max(0) as usize).cloned();
            if db != me.place.borrow().db {
                me.place.borrow_mut().db = db;
                me.want.borrow_mut().schema = None;
                me.load_schemas();
            }
        });
        let me = p.clone();
        kit::on_combo(w("schema"), move |i| {
            let s = me.schemas.borrow().get(i.max(0) as usize).cloned();
            if s != me.place.borrow().schema {
                me.place.borrow_mut().schema = s;
                me.load_tables();
            }
        });
        let me = p.clone();
        kit::on_combo(w("table"), move |i| {
            let t = me.tables.borrow().get(i.max(0) as usize).cloned().unwrap_or_default();
            *me.table.borrow_mut() = t;
            me.changed();
        });
        p
    }

    fn w(&self, n: &str) -> Rid {
        find(self.scope, &format!("{}.{n}", self.prefix))
    }

    /// Called whenever the place or the table changes (and when the table list arrives).
    pub fn on_change(&self, f: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Rc::new(f));
    }

    fn changed(&self) {
        let f = self.on_change.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        let id = self.place.borrow().conn.clone();
        menu::conn(&id).and_then(|c| c.kind)
    }

    pub fn loading(&self) -> bool {
        self.busy.get() > 0
    }

    pub fn tables(&self) -> Vec<String> {
        self.tables.borrow().clone()
    }

    /// Starts on a connection, selecting the database / schema / table of `ctx` when they come.
    pub fn start(self: &Rc<Self>, conn: &str, ctx: &Ctx) {
        let conns = menu::conns();
        let labels: Vec<String> = conns.iter().map(|c| format!("{} ({})", c.name, c.kind.map(|k| k.label()).unwrap_or("?"))).collect();
        let at = conns.iter().position(|c| c.id == conn).unwrap_or(0);
        *self.conns.borrow_mut() = conns;
        kit::fill_combo(self.w("conn"), &labels, at as i32);
        *self.want.borrow_mut() = ctx.clone();
        if let Some(id) = self.conns.borrow().get(at).map(|c| c.id.clone()) {
            self.set_conn(&id);
        }
    }

    fn note(&self, text: &str) {
        ui::set_text(self.w("note"), text);
    }

    fn set_conn(self: &Rc<Self>, id: &str) {
        *self.place.borrow_mut() = Place { conn: id.into(), db: None, schema: None };
        self.table.borrow_mut().clear();
        self.note("");
        if !menu::is_connected(id) && !menu::connect(id) {
            self.note("Not connected.");
            self.fill(&[], &[], &[]);
            self.changed();
            return;
        }
        let Some(m) = menu::meta(id) else { return };
        ui::visible(self.w("dbf"), m.has_databases && !m.kind.single_db());
        ui::visible(self.w("schf"), m.has_schemas);
        if !m.has_databases || m.kind.single_db() {
            self.dbs.borrow_mut().clear();
            self.load_schemas();
            return;
        }
        let (me, conn, default_db) = (self.clone(), id.to_string(), m.default_db.clone());
        self.busy.set(self.busy.get() + 1);
        let c2 = conn.clone();
        kit::bg(
            move || manager::databases(&c2),
            move |r| {
                me.busy.set(me.busy.get().saturating_sub(1));
                if me.place.borrow().conn != conn {
                    return;
                }
                let list: Vec<String> = match r {
                    Ok(l) => l.into_iter().filter(|d| !d.system || Some(&d.name) == me.want.borrow().db.as_ref()).map(|d| d.name).collect(),
                    Err(e) => {
                        me.note(&e.message);
                        Vec::new()
                    }
                };
                let want = me.want.borrow().db.clone().unwrap_or(default_db);
                let at = list.iter().position(|d| *d == want).unwrap_or(0);
                kit::fill_combo(me.w("db"), &list, at as i32);
                me.place.borrow_mut().db = list.get(at).cloned();
                *me.dbs.borrow_mut() = list;
                me.load_schemas();
            },
        );
    }

    fn load_schemas(self: &Rc<Self>) {
        let place = self.place.borrow().clone();
        let Some(m) = menu::meta(&place.conn) else { return };
        if !m.has_schemas {
            self.place.borrow_mut().schema = None;
            self.schemas.borrow_mut().clear();
            self.load_tables();
            return;
        }
        let me = self.clone();
        self.busy.set(self.busy.get() + 1);
        let p2 = place.clone();
        kit::bg(
            move || manager::schemas(&p2.conn, p2.db.as_deref()),
            move |r| {
                me.busy.set(me.busy.get().saturating_sub(1));
                if *me.place.borrow() != place {
                    return;
                }
                let list: Vec<String> = match r {
                    Ok(l) => l.into_iter().filter(|s| !s.system).map(|s| s.name).collect(),
                    Err(e) => {
                        me.note(&e.message);
                        Vec::new()
                    }
                };
                let want = me.want.borrow().schema.clone().or(m.default_schema.map(String::from)).unwrap_or_default();
                let at = list.iter().position(|s| *s == want).unwrap_or(0);
                kit::fill_combo(me.w("schema"), &list, at as i32);
                me.place.borrow_mut().schema = list.get(at).cloned();
                *me.schemas.borrow_mut() = list;
                me.load_tables();
            },
        );
    }

    fn load_tables(self: &Rc<Self>) {
        let place = self.place.borrow().clone();
        let me = self.clone();
        self.busy.set(self.busy.get() + 1);
        let p2 = place.clone();
        kit::bg(
            move || manager::objects(&p2.conn, &p2.base()),
            move |r| {
                me.busy.set(me.busy.get().saturating_sub(1));
                if *me.place.borrow() != place {
                    return;
                }
                let list: Vec<String> = match r {
                    Ok(o) => o.tables.unwrap_or_default().into_iter().map(|t| t.name).collect(),
                    Err(e) => {
                        me.note(&e.message);
                        Vec::new()
                    }
                };
                let want = me.want.borrow().name.clone().unwrap_or_default();
                let at = list.iter().position(|t| *t == want).unwrap_or(0);
                kit::fill_combo(me.w("table"), &list, at as i32);
                *me.table.borrow_mut() = list.get(at).cloned().unwrap_or_default();
                *me.tables.borrow_mut() = list;
                me.changed();
            },
        );
    }

    fn fill(&self, dbs: &[String], schemas: &[String], tables: &[String]) {
        kit::fill_combo(self.w("db"), dbs, 0);
        kit::fill_combo(self.w("schema"), schemas, 0);
        kit::fill_combo(self.w("table"), tables, 0);
        self.tables.borrow_mut().clear();
    }

    /// Sets the place without waiting for the lists (the self-test, saved tasks).
    pub fn set_place(&self, place: Place, table: &str) {
        *self.place.borrow_mut() = place;
        *self.table.borrow_mut() = table.into();
    }

    /// Selects a table of the list (when it is there).
    pub fn select_table(&self, name: &str) {
        let at = self.tables.borrow().iter().position(|t| t == name);
        if let Some(at) = at {
            kit::set_combo(self.scope, &format!("{}.table", self.prefix), at as i32);
            *self.table.borrow_mut() = name.into();
        } else {
            self.want.borrow_mut().name = Some(name.into());
        }
    }
}
