//! The editor's help with names (sqlcore::autocomplete does the thinking): proposals for Ctrl+Space and while
//! typing, what a table or a column is when the pointer rests on it (its columns, type, key, foreign keys), and
//! Ctrl+click on a table name to open it. The tables and columns come from views::sql::completion; the types,
//! keys and foreign keys of a table are loaded once it is used (manager::table), in the background.
use super::{tab, EditorTab};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::autocomplete::{self as ac, Schema, TableDef, Target};
use crate::views::sql::sqlcore::{manager, Ctx, TableInfo};
use raven::*;
use std::rc::Rc;

/// The largest text looked at as a whole; around the cursor of a longer one only its statement is.
const WINDOW: usize = 60_000;

/// The part of a long text the cursor is in (from the `;` before it to the one after), and its offset.
fn window(text: &str, at: usize) -> (&str, usize) {
    if text.len() <= WINDOW {
        return (text, 0);
    }
    let lo = super::kit::floor_char(text, at.saturating_sub(WINDOW / 2));
    let hi = super::kit::floor_char(text, (at + WINDOW / 2).min(text.len()));
    let start = text[lo..at].rfind(';').map(|i| lo + i + 1).unwrap_or(lo);
    let end = text[at..hi].find(';').map(|i| at + i + 1).unwrap_or(hi);
    (&text[start..end], start)
}

fn key(schema: &str, name: &str) -> String {
    format!("{}.{}", schema.to_lowercase(), name.to_lowercase())
}

impl EditorTab {
    /// The database the tab works in: (connection, database or None).
    fn place(&self) -> Option<(String, Option<String>, manager::Meta)> {
        let conn = self.conn()?;
        if !menu::is_connected(&conn) {
            return None;
        }
        let m = menu::meta(&conn)?;
        let db = self.st.borrow().db.clone().or(Some(m.default_db.clone()).filter(|d| !d.is_empty()));
        Some((conn, db, m))
    }

    /// The tables and columns of the tab's database, with the types known so far (None while they load).
    pub(super) fn schema(&self) -> Option<Rc<Schema>> {
        let (conn, db, m) = self.place()?;
        let k = format!("{conn}|{}|{}", db.clone().unwrap_or_default(), self.st.borrow().infos_gen);
        if let Some((key, s)) = self.st.borrow().schema.clone() {
            if key == k {
                return Some(s);
            }
        }
        let tid = self.id.clone();
        let comp = menu::completion(&conn, db.as_deref(), move || {
            if let Some(t) = tab(&tid) {
                t.st.borrow_mut().schema = None;
            }
        })?;
        let infos = self.st.borrow().infos.clone();
        let mut tables = Vec::new();
        for (schema, list) in &comp {
            for (name, cols) in list {
                let info = infos.get(&key(schema, name));
                let types = cols.iter().map(|c| info.and_then(|i| i.columns.iter().find(|x| &x.name == c)).map(|x| x.type_.clone()).unwrap_or_default()).collect();
                tables.push(TableDef { schema: schema.clone(), name: name.clone(), columns: cols.clone(), types });
            }
        }
        let s = Rc::new(Schema { tables, default_schema: if m.has_schemas { m.default_schema.unwrap_or("").to_string() } else { String::new() } });
        self.st.borrow_mut().schema = Some((k, s.clone()));
        Some(s)
    }

    /// How the navigator names a table of the tab's database (to load or open it).
    fn table_ctx(&self, schema: Option<&str>, def: Option<&TableDef>, name: &str) -> Option<(String, Ctx)> {
        let (conn, db, m) = self.place()?;
        let name = def.map(|d| d.name.clone()).unwrap_or_else(|| name.to_string());
        let ctx = if m.has_schemas {
            let sch = schema.map(String::from).or_else(|| def.map(|d| d.schema.clone()).filter(|s| !s.is_empty())).or_else(|| m.default_schema.map(String::from));
            Ctx { db, schema: sch, name: Some(name), ..Default::default() }
        } else if m.has_databases {
            // MySQL: `shop.orders` names the database
            Ctx { db: schema.map(String::from).or(db), name: Some(name), ..Default::default() }
        } else {
            Ctx { db, name: Some(name), ..Default::default() }
        };
        Some((conn, ctx))
    }

    /// Loads the types, keys and foreign keys of a table once (in the background).
    fn load_info(&self, def: &TableDef) {
        let k = key(&def.schema, &def.name);
        {
            let s = self.st.borrow();
            if s.infos.contains_key(&k) || s.loading.contains(&k) || s.loading.len() > 40 {
                return;
            }
        }
        let schema = Some(def.schema.as_str()).filter(|s| !s.is_empty());
        let Some((conn, ctx)) = self.table_ctx(schema, Some(def), &def.name) else { return };
        self.st.borrow_mut().loading.insert(k.clone());
        let tid = self.id.clone();
        let place = format!("{conn}|{}", self.st.borrow().db.clone().unwrap_or_default());
        super::kit::bg(
            move || manager::table(&conn, &ctx),
            move |r: Result<TableInfo, _>| {
                let Some(t) = tab(&tid) else { return };
                let mut s = t.st.borrow_mut();
                s.loading.remove(&k);
                // the tab moved to another connection or database meanwhile
                if format!("{}|{}", s.conn.clone().unwrap_or_default(), s.db.clone().unwrap_or_default()) != place {
                    return;
                }
                if let Ok(info) = r {
                    s.infos.insert(k, info);
                    // the next proposals carry the types
                    s.infos_gen += 1;
                }
            },
        );
    }

    /// The proposals at the cursor (from the editor's completion callback).
    pub(super) fn complete(&self) {
        // not connected (or still loading): the keywords and functions, and the names the statement makes
        let schema = self.schema().unwrap_or_default();
        let kind = self.kind();
        let text = self.text();
        let (mut line, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
        let at = super::kit::offset_of(&text, line, col);
        let (part, base) = window(&text, at);
        let ctx = ac::context(part, at - base, kind);
        // the types of the tables in scope, for the next time
        for t in &ctx.tables {
            if let Some(def) = schema.find(t.schema.as_deref(), &t.name) {
                self.load_info(def);
            }
        }
        for item in ac::suggest(&ctx, &schema, kind, 3000) {
            let label = cstr(&item.label);
            let detail = cstr(&item.detail);
            unsafe {
                match &item.insert {
                    Some(ins) => Rtext_editor_add_completion_insert(self.editor, label.as_ptr(), detail.as_ptr(), cstr(ins).as_ptr()),
                    None => Rtext_editor_add_completion(self.editor, label.as_ptr(), detail.as_ptr()),
                }
            }
        }
    }

    /// What the name at (line, column) is, as the tooltip shows it ("" for nothing).
    pub(super) fn hover(&self, line: i32, col: i32) -> String {
        let Some(schema) = self.schema() else { return String::new() };
        let kind = self.kind();
        let text = self.text();
        let at = super::kit::offset_of(&text, line, col);
        let (part, base) = window(&text, at);
        let Some(target) = ac::target_at(part, at - base, kind, &schema) else { return String::new() };
        self.describe(&schema, &target)
    }

    fn info(&self, def: &TableDef) -> Option<TableInfo> {
        let i = self.st.borrow().infos.get(&key(&def.schema, &def.name)).cloned();
        if i.is_none() {
            self.load_info(def);
        }
        i
    }

    fn describe(&self, schema: &Schema, target: &Target) -> String {
        match target {
            Target::Derived { name, column } => column.clone().map(|c| format!("{c}: a column of {name}")).unwrap_or_else(|| format!("{name}: a CTE or subquery of this statement")),
            Target::Table { schema: sch, name, alias } => {
                let Some(def) = schema.find(sch.as_deref(), name) else { return String::new() };
                let title = format!(
                    "{}{}{}",
                    if def.schema.is_empty() || def.schema.eq_ignore_ascii_case(&schema.default_schema) { String::new() } else { format!("{}.", def.schema) },
                    def.name,
                    alias.as_ref().map(|a| format!(" (alias {a})")).unwrap_or_default()
                );
                match self.info(def) {
                    Some(info) => table_text(&title, &info),
                    None => format!("{title} · {} columns\n{}\n\nCtrl+click opens the table.", def.columns.len(), def.columns.iter().take(30).cloned().collect::<Vec<_>>().join(", ")),
                }
            }
            Target::Column { schema: sch, table, column } => {
                let Some(def) = schema.find(sch.as_deref(), table) else { return String::new() };
                match self.info(def) {
                    Some(info) => column_text(&def.name, column, &info),
                    None => format!("{}.{column}: a column of {}", def.name, def.name),
                }
            }
        }
    }

    /// Ctrl+click: the table under the cursor opens in a tab.
    pub(super) fn open_at_cursor(&self) {
        let Some(schema) = self.schema() else { return };
        let kind = self.kind();
        let text = self.text();
        let (mut line, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(self.editor, &mut line, &mut col) };
        let at = super::kit::offset_of(&text, line, col);
        let (part, base) = window(&text, at);
        let (sch, name) = match ac::target_at(part, at - base, kind, &schema) {
            Some(Target::Table { schema: s, name, .. }) => (s, name),
            _ => return,
        };
        let def = schema.find(sch.as_deref(), &name).cloned();
        let Some((conn, ctx)) = self.table_ctx(sch.as_deref(), def.as_ref(), &name) else { return };
        menu::open_table(&conn, &ctx, "table", Some("data"), false, Ctx::default());
    }
}

/// A table for the tooltip: its columns with type, key and foreign key.
fn table_text(title: &str, info: &TableInfo) -> String {
    let mut lines = vec![format!("{title} · {} · {} columns", if info.kind.is_empty() { "table" } else { info.kind.as_str() }, info.columns.len())];
    if !info.comment.is_empty() {
        lines.push(info.comment.clone());
    }
    for c in info.columns.iter().take(30) {
        let fk = info.foreign_keys.iter().find(|f| f.columns.contains(&c.name)).map(|f| format!("  → {}({})", f.ref_table, f.ref_columns.join(", "))).unwrap_or_default();
        lines.push(format!("{}  {}{}{}{fk}", c.name, c.type_, if c.pk { "  PK" } else { "" }, if c.nullable { "" } else { "  NOT NULL" }));
    }
    if info.columns.len() > 30 {
        lines.push(format!("… {} more", info.columns.len() - 30));
    }
    lines.push("Ctrl+click opens the table.".into());
    lines.join("\n")
}

fn column_text(table: &str, column: &str, info: &TableInfo) -> String {
    let Some(c) = info.columns.iter().find(|c| c.name.eq_ignore_ascii_case(column)) else { return format!("{table}.{column}") };
    let mut lines = vec![format!("{table}.{}  {}", c.name, c.type_)];
    let mut flags = Vec::new();
    if c.pk {
        flags.push("primary key".to_string());
    }
    flags.push(if c.nullable { "NULL allowed".into() } else { "NOT NULL".into() });
    if c.auto_increment {
        flags.push("auto increment".into());
    }
    if !c.default.is_empty() {
        flags.push(format!("default {}", c.default));
    }
    lines.push(flags.join(" · "));
    for f in info.foreign_keys.iter().filter(|f| f.columns.contains(&c.name)) {
        lines.push(format!("→ {}({})", f.ref_table, f.ref_columns.join(", ")));
    }
    for i in info.indexes.iter().filter(|i| i.columns.first() == Some(&c.name) && !i.primary) {
        lines.push(format!("index {}{}", i.name, if i.unique { " (unique)" } else { "" }));
    }
    if !c.comment.is_empty() {
        lines.push(c.comment.clone());
    }
    lines.join("\n")
}

/// For the self-test: the tooltip and the proposals once, at a place of `sql`.
pub(super) fn exercise(t: &Rc<EditorTab>, sql: &str, at: usize) -> (usize, String) {
    let text = sql.to_string();
    let kind = t.kind();
    let n = t.schema().map(|s| ac::suggest(&ac::context(&text, at, kind), &s, kind, 3000).len()).unwrap_or(0);
    let (l, c) = super::kit::line_col(&text, at);
    unsafe { Rtext_editor_set_text(t.editor, cstr(&text).as_ptr()) };
    (n, t.hover(l, c))
}
