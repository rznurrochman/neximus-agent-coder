//! Schema compare and data compare (item C of phase 2), and the sync script they produce.
//!
//! Structure: both sides are loaded (`load_schema`: tables with columns, keys, indexes, foreign keys and checks,
//! views, routines, triggers, sequences), compared item by item (`compare_schemas`) into a tree of `Item`s with a
//! status each, and the ticked items become a script in the TARGET's dialect (`schema_script`): CREATE for what
//! only the source has, the target dialect's alter_sql for changed tables, DROP for what only the target has.
//!
//! Data: both tables are read ordered by their key, in pieces; every row is reduced to its key and a hash of its
//! values (`Matcher`), so only the rows that differ are kept, never a whole table. The result counts same /
//! different / only source / only target rows and becomes INSERT / UPDATE / DELETE statements (`data_script`).
//!
//! Versioned migrations (V001__name.sql files, the neximus_schema_history table) are in `migrate`.
pub mod migrate;

use super::client::{Client, Ev};
use super::copy::{self, Place, TableMap};
use super::dialect::{dialect, Dialect};
use super::split::split_sql;
use super::tasks::Task;
use super::*;
use serde_json::{json, Value as J};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};

// ---------- a side's structure ----------

/// A view, routine, trigger or sequence, with its DDL.
#[derive(Debug, Clone, Default)]
pub struct Obj {
    /// view | procedure | function | trigger | sequence
    pub kind: String,
    pub name: String,
    pub ctx: Ctx,
    pub ddl: String,
}

/// A CHECK constraint of a table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Check {
    pub name: String,
    pub def: String,
}

/// What one side holds.
#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub kind: Option<Kind>,
    pub place: Place,
    pub tables: Vec<TableInfo>,
    pub checks: HashMap<String, Vec<Check>>,
    pub objects: Vec<Obj>,
    /// what could not be read (shown, never silently left out)
    pub notes: Vec<String>,
}

impl Schema {
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(Kind::Sqlite)
    }
    pub fn table(&self, name: &str) -> Option<&TableInfo> {
        self.tables.iter().find(|t| t.name == name)
    }
}

/// The CHECK constraints of a table (PostgreSQL, MySQL 8 / MariaDB, SQL Server); None where they cannot be listed.
pub fn checks_sql(kind: Kind) -> Option<&'static str> {
    match kind.family() {
        Kind::Postgres => Some("SELECT c.conname, pg_get_constraintdef(c.oid) FROM pg_constraint c WHERE c.contype = 'c' AND c.conrelid = to_regclass($1) ORDER BY c.conname"),
        Kind::Mysql => Some("SELECT c.CONSTRAINT_NAME, c.CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS c JOIN information_schema.TABLE_CONSTRAINTS t ON t.CONSTRAINT_SCHEMA = c.CONSTRAINT_SCHEMA AND t.CONSTRAINT_NAME = c.CONSTRAINT_NAME WHERE t.CONSTRAINT_TYPE = 'CHECK' AND t.TABLE_SCHEMA = ? AND t.TABLE_NAME = ? ORDER BY 1"),
        Kind::Mssql => Some("SELECT cc.name, cc.definition FROM sys.check_constraints cc WHERE cc.parent_object_id = OBJECT_ID(@P1) ORDER BY cc.name"),
        _ => None,
    }
}

fn load_checks(c: &Client, d: &dyn Dialect, ctx: &Ctx) -> Res<Vec<Check>> {
    let Some(sql) = checks_sql(d.kind()) else { return Ok(Vec::new()) };
    let params = match d.kind().family() {
        Kind::Mysql => vec![Value::Text(ctx.db_str().into()), Value::Text(ctx.name_str().into())],
        _ => vec![Value::Text(d.name(ctx)?)],
    };
    let r = c.exec(sql, &params)?;
    Ok(r.rows.iter().map(|row| Check { name: row.first().map(|v| v.full_text()).unwrap_or_default(), def: row.get(1).map(|v| v.full_text()).unwrap_or_default() }).filter(|c| !c.name.ends_with("_not_null")).collect())
}

/// Reads the structure of one side. `progress` gets "what is being read".
pub fn load_schema(place: &Place, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Res<Schema> {
    let live = manager::live(&place.conn)?;
    let d = live.dialect();
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    let r = load_with(&c, d, live.kind, place, cancel, progress);
    c.close();
    r
}

fn load_with(c: &Client, d: &dyn Dialect, kind: Kind, place: &Place, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Res<Schema> {
    let base = place.base();
    let objects = d.objects(c, &base)?;
    let mut s = Schema { kind: Some(kind), place: place.clone(), ..Default::default() };
    let tables = objects.tables.clone().unwrap_or_default();
    for (i, t) in tables.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return Err(SqlError::new(499, "Stopped."));
        }
        progress(&format!("Reading {} ({}/{})", t.name, i + 1, tables.len()));
        let ctx = place.ctx(&t.name);
        match copy::table_info(c, d, &ctx) {
            Ok(info) => {
                match load_checks(c, d, &ctx) {
                    Ok(ch) if !ch.is_empty() => {
                        s.checks.insert(t.name.clone(), ch);
                    }
                    Ok(_) => {}
                    Err(e) => s.notes.push(format!("The checks of {} could not be read: {}", t.name, e.message)),
                }
                s.tables.push(info);
            }
            Err(e) => s.notes.push(format!("{} could not be read: {}", t.name, e.message)),
        }
    }
    let groups: [(&str, &Option<Vec<ObjItem>>); 5] = [("view", &objects.views), ("procedure", &objects.procedures), ("function", &objects.functions), ("trigger", &objects.triggers), ("sequence", &objects.sequences)];
    for (kind, list) in groups {
        for o in list.iter().flatten() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            // PostgreSQL lists the sequences of identity / serial columns: they come with their tables
            if kind == "sequence" && s.tables.iter().any(|t| t.columns.iter().any(|col| col.auto_increment && o.name == format!("{}_{}_seq", t.name, col.name))) {
                continue;
            }
            let ctx = Ctx { kind: Some(kind.into()), id: o.id.clone(), args: o.args.clone(), table: o.table.clone(), info: Some(o.info.clone()).filter(|i| i == "materialized"), ..place.ctx(&o.name) };
            progress(&format!("Reading {kind} {}", o.name));
            match d.ddl(c, &ctx) {
                Ok(ddl) => s.objects.push(Obj { kind: kind.into(), name: o.label.clone().unwrap_or_else(|| o.name.clone()), ctx, ddl }),
                Err(e) => s.notes.push(format!("The {kind} {} could not be read: {}", o.name, e.message)),
            }
        }
    }
    Ok(s)
}

// ---------- comparing structures ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Same,
    OnlySource,
    OnlyTarget,
    Different,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Same => "same",
            Status::OnlySource => "only in source",
            Status::OnlyTarget => "only in target",
            Status::Different => "different",
        }
    }
    pub fn mark(self) -> &'static str {
        match self {
            Status::Same => "=",
            Status::OnlySource => "+",
            Status::OnlyTarget => "−",
            Status::Different => "≠",
        }
    }
}

/// One line of the compare tree: a table, a part of a table (column, key, index, foreign key, check) or another
/// object. `source` / `target` are the definitions shown side by side.
#[derive(Debug, Clone)]
pub struct Item {
    pub parent: Option<usize>,
    /// table | view | procedure | function | trigger | sequence | column | pk | index | fk | check
    pub kind: String,
    pub table: String,
    pub name: String,
    pub status: Status,
    pub source: String,
    pub target: String,
    /// what differs, in words
    pub detail: String,
}

/// A type as text that compares across spellings: int(11) = int = integer, character varying = varchar.
pub fn canon_type(t: &str) -> String {
    let mut s = t.trim().to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    for (a, b) in [("character varying", "varchar"), ("character", "char"), ("double precision", "double"), ("timestamp without time zone", "timestamp"), ("timestamp with time zone", "timestamptz"), ("time without time zone", "time"), ("integer", "int"), ("int4", "int"), ("int8", "bigint"), ("int2", "smallint"), ("boolean", "bool"), ("float8", "double"), ("float4", "real")] {
        if s == a || s.starts_with(&format!("{a}(")) || s.starts_with(&format!("{a} ")) {
            s = format!("{b}{}", &s[a.len()..]);
        }
    }
    // MySQL's display widths of integers mean nothing for the values
    for i in ["tinyint", "smallint", "mediumint", "bigint", "int"] {
        if let Some(rest) = s.strip_prefix(i) {
            if let Some(close) = rest.strip_prefix('(').and_then(|r| r.find(')').map(|at| &r[at + 1..])) {
                if s != "tinyint(1)" {
                    s = format!("{i}{close}");
                }
            }
            break;
        }
    }
    s.replace(", ", ",")
}

fn canon_default(d: &str) -> String {
    let mut t = d.trim().to_string();
    while t.len() >= 2 && t.starts_with('(') && t.ends_with(')') {
        t = t[1..t.len() - 1].trim().to_string();
    }
    if let Some(at) = t.rfind("::") {
        if !t[at..].contains('\'') && !t[at..].contains(')') {
            t = t[..at].to_string();
        }
    }
    let l = t.to_ascii_lowercase();
    if l == "null" {
        return String::new();
    }
    if l == "now()" || l.starts_with("current_timestamp") {
        return "current_timestamp".into();
    }
    t
}

/// A column definition as the compare shows it.
pub fn column_text(c: &ColumnInfo) -> String {
    let mut s = format!("{} {}", c.name, c.type_);
    s.push_str(if c.nullable { " NULL" } else { " NOT NULL" });
    if !c.default.is_empty() {
        s.push_str(&format!(" DEFAULT {}", c.default));
    }
    if c.auto_increment {
        s.push_str(" AUTO_INCREMENT");
    }
    if let Some(g) = &c.generated {
        s.push_str(&format!(" GENERATED ({g})"));
    }
    s
}

fn index_text(i: &IndexInfo) -> String {
    format!("{}INDEX {} ({})", if i.unique { "UNIQUE " } else { "" }, i.name, i.columns.join(", "))
}

fn fk_text(f: &FkInfo) -> String {
    format!("FOREIGN KEY {} ({}) REFERENCES {}{} ({}) ON UPDATE {} ON DELETE {}", f.name, f.columns.join(", "), f.ref_schema.as_ref().map(|s| format!("{s}.")).unwrap_or_default(), f.ref_table, f.ref_columns.join(", "), common::fk_action(&f.on_update), common::fk_action(&f.on_delete))
}

/// The whole table as text (for the side-by-side view of a table).
pub fn table_text(t: &TableInfo, checks: &[Check]) -> String {
    let mut lines: Vec<String> = t.columns.iter().map(column_text).collect();
    let pk: Vec<&str> = t.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
    if !pk.is_empty() {
        lines.push(format!("PRIMARY KEY ({})", pk.join(", ")));
    }
    lines.extend(t.indexes.iter().filter(|i| !i.primary).map(index_text));
    lines.extend(t.foreign_keys.iter().map(fk_text));
    lines.extend(checks.iter().map(|c| format!("CHECK {} {}", c.name, c.def)));
    format!("TABLE {}\n  {}", t.name, lines.join("\n  "))
}

/// The DDL of an object with the source's database / schema qualifier changed to the target's, whitespace folded.
fn ddl_for_target(ddl: &str, from: &Schema, to: &Schema) -> String {
    let mut s = ddl.to_string();
    let (sd, td) = (dialect(from.kind()), dialect(to.kind()));
    let pairs = match from.kind().family() {
        Kind::Mysql => vec![(from.place.db.clone(), to.place.db.clone())],
        _ => vec![(from.place.schema.clone(), to.place.schema.clone())],
    };
    for (a, b) in pairs {
        if let (Some(a), Some(b)) = (a, b) {
            if a != b {
                s = s.replace(&format!("{}.", sd.q(&a)), &format!("{}.", td.q(&b)));
                s = s.replace(&format!(" {a}."), &format!(" {b}."));
            }
        }
    }
    s
}

fn fold(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(';').trim().to_string()
}

/// Compares two structures. Tables that differ get their differing parts as children; whole tables and objects
/// that exist on one side only have no children. `same`: also list what is the same.
pub fn compare_schemas(src: &Schema, tgt: &Schema, same: bool) -> Vec<Item> {
    let (from, to) = (src.kind(), tgt.kind());
    let cross = from.family() != to.family();
    let mut items: Vec<Item> = Vec::new();
    let item = |parent, kind: &str, table: &str, name: &str, status, source: String, target: String, detail: String| Item { parent, kind: kind.into(), table: table.into(), name: name.into(), status, source, target, detail };
    let empty: Vec<Check> = Vec::new();
    let mut names: Vec<&str> = src.tables.iter().map(|t| t.name.as_str()).collect();
    names.extend(tgt.tables.iter().map(|t| t.name.as_str()).filter(|n| src.table(n).is_none()));
    for name in names {
        let (s, t) = (src.table(name), tgt.table(name));
        let sc = src.checks.get(name).unwrap_or(&empty);
        let tc = tgt.checks.get(name).unwrap_or(&empty);
        match (s, t) {
            (Some(s), None) => items.push(item(None, "table", name, name, Status::OnlySource, table_text(s, sc), String::new(), String::new())),
            (None, Some(t)) => items.push(item(None, "table", name, name, Status::OnlyTarget, String::new(), table_text(t, tc), String::new())),
            (Some(s), Some(t)) => {
                let at = items.len();
                items.push(item(None, "table", name, name, Status::Same, table_text(s, sc), table_text(t, tc), String::new()));
                let mut children = table_children(s, t, sc, tc, from, to, cross);
                if !same {
                    children.retain(|c| c.status != Status::Same);
                }
                if children.iter().any(|c| c.status != Status::Same) {
                    items[at].status = Status::Different;
                    items[at].detail = format!("{} difference{}", children.iter().filter(|c| c.status != Status::Same).count(), if children.iter().filter(|c| c.status != Status::Same).count() == 1 { "" } else { "s" });
                }
                if items[at].status == Status::Same && !same {
                    items.pop();
                    continue;
                }
                for mut c in children {
                    c.parent = Some(at);
                    items.push(c);
                }
            }
            (None, None) => {}
        }
    }
    // the other objects (by kind and name)
    let key = |o: &Obj| (o.kind.clone(), o.name.clone());
    let tkeys: HashSet<(String, String)> = tgt.objects.iter().map(key).collect();
    for o in &src.objects {
        match tgt.objects.iter().find(|x| key(x) == key(o)) {
            None => items.push(item(None, &o.kind, "", &o.name, Status::OnlySource, o.ddl.clone(), String::new(), String::new())),
            Some(x) => {
                let mine = ddl_for_target(&o.ddl, src, tgt);
                let differs = if cross { false } else { fold(&mine) != fold(&x.ddl) };
                if differs || same {
                    items.push(item(None, &o.kind, "", &o.name, if differs { Status::Different } else { Status::Same }, o.ddl.clone(), x.ddl.clone(), if cross { "not compared (different engines)".into() } else if differs { "the definition differs".into() } else { String::new() }));
                }
            }
        }
    }
    let skeys: HashSet<(String, String)> = src.objects.iter().map(key).collect();
    for o in &tgt.objects {
        if !skeys.contains(&key(o)) {
            items.push(item(None, &o.kind, "", &o.name, Status::OnlyTarget, String::new(), o.ddl.clone(), String::new()));
        }
    }
    let _ = tkeys;
    items
}

fn table_children(s: &TableInfo, t: &TableInfo, sc: &[Check], tc: &[Check], from: Kind, to: Kind, cross: bool) -> Vec<Item> {
    let table = s.name.as_str();
    let mut out = Vec::new();
    let mk = |kind: &str, name: &str, status, source: String, target: String, detail: String| Item { parent: None, kind: kind.into(), table: table.into(), name: name.into(), status, source, target, detail };
    for c in &s.columns {
        match t.columns.iter().find(|x| x.name == c.name) {
            None => out.push(mk("column", &c.name, Status::OnlySource, column_text(c), String::new(), String::new())),
            Some(x) => {
                let mut why = Vec::new();
                let st = if cross { copy::default_columns(from, to, &TableInfo { columns: vec![c.clone()], ..Default::default() })[0].type_.clone() } else { c.type_.clone() };
                if canon_type(&st) != canon_type(&x.type_) {
                    why.push(format!("type {} / {}", c.type_, x.type_));
                }
                if (c.nullable && !c.pk) != (x.nullable && !x.pk) {
                    why.push(if c.nullable { "NULL / NOT NULL".to_string() } else { "NOT NULL / NULL".to_string() });
                }
                let sd = if cross { copy::map_default(from, to, &c.default).ok() } else { Some(c.default.clone()) };
                if let Some(sd) = sd {
                    if !c.auto_increment && !x.auto_increment && canon_default(&sd) != canon_default(&x.default) {
                        why.push(format!("default {} / {}", or_none(&c.default), or_none(&x.default)));
                    }
                }
                if c.auto_increment != x.auto_increment {
                    why.push(format!("auto increment {} / {}", yes(c.auto_increment), yes(x.auto_increment)));
                }
                out.push(mk("column", &c.name, if why.is_empty() { Status::Same } else { Status::Different }, column_text(c), column_text(x), why.join(", ")));
            }
        }
    }
    for x in &t.columns {
        if !s.columns.iter().any(|c| c.name == x.name) {
            out.push(mk("column", &x.name, Status::OnlyTarget, String::new(), column_text(x), String::new()));
        }
    }
    let spk: Vec<&str> = s.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
    let tpk: Vec<&str> = t.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
    let pk_text = |p: &[&str]| if p.is_empty() { String::new() } else { format!("PRIMARY KEY ({})", p.join(", ")) };
    if spk != tpk {
        let status = if tpk.is_empty() { Status::OnlySource } else if spk.is_empty() { Status::OnlyTarget } else { Status::Different };
        out.push(mk("pk", "primary key", status, pk_text(&spk), pk_text(&tpk), String::new()));
    }
    let sidx: Vec<&IndexInfo> = s.indexes.iter().filter(|i| !i.primary).collect();
    let tidx: Vec<&IndexInfo> = t.indexes.iter().filter(|i| !i.primary).collect();
    for i in &sidx {
        match tidx.iter().find(|x| x.name == i.name) {
            None => out.push(mk("index", &i.name, Status::OnlySource, index_text(i), String::new(), String::new())),
            Some(x) => {
                let differs = i.columns != x.columns || i.unique != x.unique;
                out.push(mk("index", &i.name, if differs { Status::Different } else { Status::Same }, index_text(i), index_text(x), if differs { "columns or uniqueness".into() } else { String::new() }));
            }
        }
    }
    for x in &tidx {
        if !sidx.iter().any(|i| i.name == x.name) {
            out.push(mk("index", &x.name, Status::OnlyTarget, String::new(), index_text(x), String::new()));
        }
    }
    // SQLite does not keep the names of foreign keys: those are matched by what they link
    let same_link = |a: &FkInfo, b: &FkInfo| a.columns == b.columns && a.ref_table == b.ref_table && a.ref_columns == b.ref_columns;
    let fk_match = |f: &FkInfo, list: &[FkInfo], own: &[FkInfo]| -> Option<usize> { list.iter().position(|x| x.name == f.name).or_else(|| list.iter().position(|x| same_link(x, f) && !own.iter().any(|y| y.name == x.name) && !list.iter().any(|y| y.name == f.name))) };
    for f in &s.foreign_keys {
        match fk_match(f, &t.foreign_keys, &s.foreign_keys).map(|i| &t.foreign_keys[i]) {
            None => out.push(mk("fk", &f.name, Status::OnlySource, fk_text(f), String::new(), String::new())),
            Some(x) => {
                let differs = f.columns != x.columns || f.ref_table != x.ref_table || f.ref_columns != x.ref_columns || common::fk_action(&f.on_update) != common::fk_action(&x.on_update) || common::fk_action(&f.on_delete) != common::fk_action(&x.on_delete);
                out.push(mk("fk", &f.name, if differs { Status::Different } else { Status::Same }, fk_text(f), fk_text(x), if differs { "columns, table or actions".into() } else { String::new() }));
            }
        }
    }
    for x in &t.foreign_keys {
        if fk_match(x, &s.foreign_keys, &t.foreign_keys).is_none() {
            out.push(mk("fk", &x.name, Status::OnlyTarget, String::new(), fk_text(x), String::new()));
        }
    }
    for c in sc {
        match tc.iter().find(|x| x.name == c.name) {
            None => out.push(mk("check", &c.name, Status::OnlySource, c.def.clone(), String::new(), String::new())),
            Some(x) => {
                let differs = !cross && fold(&c.def) != fold(&x.def);
                out.push(mk("check", &c.name, if differs { Status::Different } else { Status::Same }, c.def.clone(), x.def.clone(), String::new()));
            }
        }
    }
    for x in tc {
        if !sc.iter().any(|c| c.name == x.name) {
            out.push(mk("check", &x.name, Status::OnlyTarget, String::new(), x.def.clone(), String::new()));
        }
    }
    out
}

fn or_none(s: &str) -> &str {
    if s.is_empty() {
        "none"
    } else {
        s
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

// ---------- the structure script ----------

/// One statement of a script, or a comment (`-- ...`) about what could not be written.
fn push_stmt(out: &mut Vec<String>, s: impl Into<String>) {
    let s = s.into();
    let t = s.trim().trim_end_matches(';').trim().to_string();
    if !t.is_empty() {
        out.push(t);
    }
}

fn add_check_sql(d: &dyn Dialect, table: &str, c: &Check) -> String {
    let def = c.def.trim();
    let def = if def.to_ascii_uppercase().starts_with("CHECK") { def.to_string() } else { format!("CHECK ({def})") };
    format!("ALTER TABLE {table} ADD CONSTRAINT {} {def}", d.q(&c.name))
}

fn drop_check_sql(d: &dyn Dialect, table: &str, name: &str) -> String {
    match d.kind().family() {
        Kind::Mysql => format!("ALTER TABLE {table} DROP CHECK {}", d.q(name)),
        _ => format!("ALTER TABLE {table} DROP CONSTRAINT {}", d.q(name)),
    }
}

/// The script that makes the target like the source for the ticked items (`ticked[i]` for `items[i]`; a ticked
/// table without ticked children takes all its children). Statements are in the TARGET's dialect; what cannot be
/// written is a `--` comment line. Order: sequences, new tables (parents first), changed tables, views, routines,
/// triggers, then the drops.
pub fn schema_script(src: &Schema, tgt: &Schema, items: &[Item], ticked: &[bool]) -> Res<Vec<String>> {
    let (from, to) = (src.kind(), tgt.kind());
    let td = dialect(to);
    let cross = from.family() != to.family();
    let base = tgt.place.base();
    let on = |i: usize| ticked.get(i).copied().unwrap_or(false);
    let mut seq_create = Vec::new();
    let mut creates: Vec<&TableInfo> = Vec::new();
    let mut alters = Vec::new();
    let mut objs_create = Vec::new();
    let mut drops_obj = Vec::new();
    let mut drops_tables: Vec<&TableInfo> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if it.parent.is_some() {
            continue;
        }
        let children: Vec<usize> = items.iter().enumerate().filter(|(_, c)| c.parent == Some(i)).map(|(j, _)| j).collect();
        let any_child = children.iter().any(|&j| on(j));
        if !on(i) && !any_child {
            continue;
        }
        match (it.kind.as_str(), it.status) {
            ("table", Status::OnlySource) => creates.extend(src.table(&it.name)),
            ("table", Status::OnlyTarget) => drops_tables.extend(tgt.table(&it.name)),
            ("table", Status::Different) => {
                let picked: Vec<&Item> = if any_child { children.iter().filter(|&&j| on(j)).map(|&j| &items[j]).collect() } else { children.iter().map(|&j| &items[j]).collect() };
                alters.push((it.name.clone(), picked));
            }
            (kind, Status::OnlySource) | (kind, Status::Different) => {
                let Some(o) = src.objects.iter().find(|o| o.kind == kind && o.name == it.name) else { continue };
                if cross {
                    objs_create.push(format!("-- {kind} {}: written for {}, convert it by hand:\n-- {}", it.name, from.label(), o.ddl.replace('\n', "\n-- ")));
                    continue;
                }
                let mut text = String::new();
                if it.status == Status::Different {
                    if let Some(x) = tgt.objects.iter().find(|x| x.kind == kind && x.name == it.name) {
                        text.push_str(&format!("{};\n", td.drop_sql(&x.ctx, kind)?));
                    }
                }
                text.push_str(&ddl_for_target(&o.ddl, src, tgt));
                if kind == "sequence" {
                    seq_create.push(text);
                } else {
                    objs_create.push(text);
                }
            }
            (kind, Status::OnlyTarget) => {
                if let Some(x) = tgt.objects.iter().find(|x| x.kind == kind && x.name == it.name) {
                    drops_obj.push((kind.to_string(), td.drop_sql(&x.ctx, kind)?));
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<String> = Vec::new();
    out.extend(seq_create);
    // new tables, parents first; foreign keys to tables that exist on the target or are created here
    let all_names: HashSet<&str> = tgt.tables.iter().map(|t| t.name.as_str()).chain(creates.iter().map(|t| t.name.as_str())).collect();
    let index: HashMap<&str, usize> = creates.iter().enumerate().map(|(i, t)| (t.name.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = creates.iter().map(|t| t.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
    let maps: Vec<TableMap> = src.tables.iter().map(|t| TableMap { source: t.name.clone(), target: t.name.clone(), columns: copy::default_columns(from, to, t) }).collect();
    let names: HashMap<String, &TableMap> = maps.iter().filter(|m| all_names.contains(m.source.as_str())).map(|m| (m.source.clone(), m)).collect();
    for i in copy::topo_order(&deps) {
        let t = creates[i];
        let Some(map) = maps.iter().find(|m| m.source == t.name) else { continue };
        let mut notes = Vec::new();
        let spec = copy::target_spec(from, to, t, map, &names, true, &mut notes);
        for n in notes {
            out.push(format!("-- {n}"));
        }
        for s in td.create_sql(&base, &spec)? {
            push_stmt(&mut out, s.sql);
        }
        if !cross {
            let tname = td.name(&tgt.place.ctx(&t.name))?;
            for c in src.checks.get(&t.name).into_iter().flatten() {
                push_stmt(&mut out, add_check_sql(td, &tname, c));
            }
        }
    }
    for (name, picked) in alters {
        let (Some(s), Some(t)) = (src.table(&name), tgt.table(&name)) else { continue };
        out.extend(alter_table(src, tgt, s, t, &picked)?);
    }
    out.extend(objs_create);
    // drops: triggers and views before routines and tables, children before parents
    for kind in ["trigger", "view", "procedure", "function"] {
        for (k, sql) in &drops_obj {
            if k == kind {
                push_stmt(&mut out, sql.clone());
            }
        }
    }
    let index: HashMap<&str, usize> = drops_tables.iter().enumerate().map(|(i, t)| (t.name.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = drops_tables.iter().map(|t| t.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
    let mut order = copy::topo_order(&deps);
    order.reverse();
    for i in order {
        push_stmt(&mut out, td.drop_sql(&tgt.place.ctx(&drops_tables[i].name), "table")?);
    }
    for (k, sql) in &drops_obj {
        if k == "sequence" {
            push_stmt(&mut out, sql.clone());
        }
    }
    Ok(out)
}

/// The statements that bring the parts `picked` of target table `t` to what source table `s` has.
fn alter_table(src: &Schema, tgt: &Schema, s: &TableInfo, t: &TableInfo, picked: &[&Item]) -> Res<Vec<String>> {
    let (from, to) = (src.kind(), tgt.kind());
    let td = dialect(to);
    let cross = from.family() != to.family();
    let mut spec = t.clone();
    for c in spec.columns.iter_mut() {
        c.orig = Some(c.name.clone());
    }
    spec.indexes.retain(|i| !i.primary);
    for i in spec.indexes.iter_mut() {
        i.orig = Some(i.name.clone());
    }
    for f in spec.foreign_keys.iter_mut() {
        f.orig = Some(f.name.clone());
        f.on_update = common::fk_action(&f.on_update);
        f.on_delete = common::fk_action(&f.on_delete);
    }
    let mapped = |c: &ColumnInfo| -> ColumnInfo {
        let m = copy::default_columns(from, to, &TableInfo { columns: vec![c.clone()], ..Default::default() }).remove(0);
        ColumnInfo { type_: m.type_, default: if c.auto_increment { String::new() } else { copy::map_default(from, to, &c.default).unwrap_or_default() }, generated: None, orig: None, ..c.clone() }
    };
    let schema_of_fk = |f: &FkInfo| -> Option<String> {
        match (&f.ref_schema, &src.place.schema, &src.place.db) {
            (Some(r), Some(s), _) if r == s => None,
            (Some(r), _, Some(db)) if r == db => None,
            (r, _, _) => r.clone(),
        }
    };
    let mut extra: Vec<String> = Vec::new();
    let tname = td.name(&tgt.place.ctx(&t.name))?;
    for it in picked {
        match (it.kind.as_str(), it.status) {
            ("column", Status::OnlySource) => {
                if let Some(c) = s.columns.iter().find(|c| c.name == it.name) {
                    spec.columns.push(ColumnInfo { pk: false, ..mapped(c) });
                }
            }
            ("column", Status::OnlyTarget) => {
                spec.columns.retain(|c| c.name != it.name);
                spec.indexes.retain(|i| !i.columns.contains(&it.name));
                spec.foreign_keys.retain(|f| !f.columns.contains(&it.name));
            }
            ("column", Status::Different) => {
                if let (Some(c), Some(x)) = (s.columns.iter().find(|c| c.name == it.name), spec.columns.iter_mut().find(|c| c.name == it.name)) {
                    let m = mapped(c);
                    x.type_ = m.type_;
                    x.nullable = m.nullable;
                    x.default = m.default;
                    x.auto_increment = m.auto_increment;
                }
            }
            ("pk", _) => {
                for c in spec.columns.iter_mut() {
                    c.pk = s.columns.iter().any(|x| x.pk && x.name == c.name);
                    if c.pk {
                        c.nullable = false;
                    }
                }
            }
            ("index", st) => {
                spec.indexes.retain(|i| i.name != it.name);
                if st != Status::OnlyTarget {
                    if let Some(i) = s.indexes.iter().find(|i| i.name == it.name) {
                        let keep = st == Status::Same;
                        spec.indexes.push(IndexInfo { name: i.name.clone(), columns: i.columns.clone(), unique: i.unique, orig: keep.then(|| i.name.clone()), ..Default::default() });
                    }
                }
            }
            ("fk", st) => {
                spec.foreign_keys.retain(|f| f.name != it.name);
                if st != Status::OnlyTarget {
                    if let Some(f) = s.foreign_keys.iter().find(|f| f.name == it.name) {
                        spec.foreign_keys.push(FkInfo { ref_schema: schema_of_fk(f), on_update: common::fk_action(&f.on_update), on_delete: common::fk_action(&f.on_delete), orig: None, ..f.clone() });
                    }
                }
            }
            ("check", st) => {
                if cross {
                    extra.push(format!("-- check {}: different engines, write it by hand", it.name));
                    continue;
                }
                if st != Status::OnlySource {
                    extra.push(drop_check_sql(td, &tname, &it.name));
                }
                if st != Status::OnlyTarget {
                    if let Some(c) = src.checks.get(&s.name).and_then(|l| l.iter().find(|c| c.name == it.name)) {
                        extra.push(add_check_sql(td, &tname, c));
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let base = tgt.place.base();
    for st in td.alter_sql(&base, t, &spec)? {
        push_stmt(&mut out, st.sql);
    }
    for e in extra {
        if e.starts_with("--") {
            out.push(e);
        } else {
            push_stmt(&mut out, e);
        }
    }
    Ok(out)
}

// ---------- comparing data ----------

/// A value as text that compares across engines: 1 = 1.0 = true, '10.50' = 10.5, '2026-01-02T03:04:05' =
/// '2026-01-02 03:04:05'.
pub fn canon(v: &Value) -> String {
    match v {
        Value::Null => "\u{0}NULL".into(),
        Value::Bool(b) => if *b { "1" } else { "0" }.into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => num_text(&float_text(*f)),
        Value::Text(s) | Value::Cut { text: s, .. } => {
            if copy::is_number(s) {
                num_text(s)
            } else if s.len() >= 19 && s.as_bytes().get(10) == Some(&b'T') && s.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
                s.replacen('T', " ", 1)
            } else {
                s.clone()
            }
        }
        Value::Bin { bytes, .. } => format!("\u{0}x{}", hex(bytes)),
    }
}

/// "10.500" -> "10.5", "3.0" -> "3", "-0" -> "0" (leading zeros stay: '007' is not 7).
fn num_text(s: &str) -> String {
    let mut t = s.to_string();
    if t.contains('.') {
        while t.ends_with('0') {
            t.pop();
        }
        if t.ends_with('.') {
            t.pop();
        }
    }
    if t == "-0" || t.is_empty() {
        t = "0".into();
    }
    t
}

/// Order of two keys: numbers by value, the rest as text.
fn cmp_key(a: &[String], b: &[String]) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(p), Ok(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
            _ => x.cmp(y),
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

fn row_hash(cells: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cells.hash(&mut h);
    h.finish()
}

/// A row that is not the same on both sides.
#[derive(Debug, Clone, PartialEq)]
pub enum RowDiff {
    /// only the source has it: its values (in the order of the compared columns)
    Insert(Vec<Value>),
    /// both have it: the key, and (column index, source value, target value) of what differs
    Update { key: Vec<Value>, cells: Vec<(usize, Value, Value)> },
    /// only the target has it: its key and values
    Delete { key: Vec<Value>, row: Vec<Value> },
}

/// Counts of a data compare.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataStats {
    pub same: u64,
    pub different: u64,
    pub only_source: u64,
    pub only_target: u64,
    pub read_source: u64,
    pub read_target: u64,
}

/// Matches rows of two streams by key, keeping only keys and hashes of rows still waiting for their other side
/// (both streams are ordered by the key, so few wait), and the differences up to `keep`.
pub struct Matcher {
    key: Vec<usize>,
    pending_src: HashMap<Vec<String>, (u64, Vec<Value>)>,
    pending_tgt: HashMap<Vec<String>, (u64, Vec<Value>)>,
    pub stats: DataStats,
    pub diffs: Vec<RowDiff>,
    pub keep: usize,
    /// more differences than `keep`
    pub capped: bool,
    pub last_src: Option<Vec<String>>,
    pub last_tgt: Option<Vec<String>>,
}

impl Matcher {
    /// `key`: the indexes of the key columns in the compared columns.
    pub fn new(key: Vec<usize>, keep: usize) -> Matcher {
        Matcher { key, pending_src: HashMap::new(), pending_tgt: HashMap::new(), stats: DataStats::default(), diffs: Vec::new(), keep, capped: false, last_src: None, last_tgt: None }
    }

    fn keep_diff(&mut self, d: RowDiff) {
        if self.diffs.len() < self.keep {
            self.diffs.push(d);
        } else {
            self.capped = true;
        }
    }

    fn compare(&mut self, s: Vec<Value>, sh: u64, t: Vec<Value>, th: u64) {
        if sh == th {
            self.stats.same += 1;
            return;
        }
        let cells: Vec<(usize, Value, Value)> = s.iter().zip(&t).enumerate().filter(|(_, (a, b))| canon(a) != canon(b)).map(|(i, (a, b))| (i, a.clone(), b.clone())).collect();
        if cells.is_empty() {
            self.stats.same += 1;
            return;
        }
        self.stats.different += 1;
        let key = self.key.iter().map(|&i| s.get(i).cloned().unwrap_or(Value::Null)).collect();
        self.keep_diff(RowDiff::Update { key, cells });
    }

    pub fn push_source(&mut self, row: Vec<Value>) {
        self.stats.read_source += 1;
        let cells: Vec<String> = row.iter().map(canon).collect();
        let k: Vec<String> = self.key.iter().map(|&i| cells.get(i).cloned().unwrap_or_default()).collect();
        let h = row_hash(&cells);
        self.last_src = Some(k.clone());
        match self.pending_tgt.remove(&k) {
            Some((th, t)) => self.compare(row, h, t, th),
            None => {
                self.pending_src.insert(k, (h, row));
            }
        }
    }

    pub fn push_target(&mut self, row: Vec<Value>) {
        self.stats.read_target += 1;
        let cells: Vec<String> = row.iter().map(canon).collect();
        let k: Vec<String> = self.key.iter().map(|&i| cells.get(i).cloned().unwrap_or_default()).collect();
        let h = row_hash(&cells);
        self.last_tgt = Some(k.clone());
        match self.pending_src.remove(&k) {
            Some((sh, s)) => self.compare(s, sh, row, h),
            None => {
                self.pending_tgt.insert(k, (h, row));
            }
        }
    }

    /// Rows still waiting for their other side.
    pub fn waiting(&self) -> usize {
        self.pending_src.len() + self.pending_tgt.len()
    }

    /// Which side to read next: the one whose last key is behind (true: the source).
    pub fn source_next(&self) -> bool {
        match (&self.last_src, &self.last_tgt) {
            (Some(s), Some(t)) => cmp_key(s, t) != std::cmp::Ordering::Greater,
            (None, _) => true,
            (_, None) => false,
        }
    }

    /// Both streams ended: whatever still waits exists on one side only.
    pub fn finish(&mut self) {
        let mut src: Vec<(Vec<String>, Vec<Value>)> = self.pending_src.drain().map(|(k, (_, r))| (k, r)).collect();
        src.sort_by(|a, b| cmp_key(&a.0, &b.0));
        for (_, r) in src {
            self.stats.only_source += 1;
            self.keep_diff(RowDiff::Insert(r));
        }
        let mut tgt: Vec<(Vec<String>, Vec<Value>)> = self.pending_tgt.drain().map(|(k, (_, r))| (k, r)).collect();
        tgt.sort_by(|a, b| cmp_key(&a.0, &b.0));
        for (_, r) in tgt {
            self.stats.only_target += 1;
            let key = self.key.iter().map(|&i| r.get(i).cloned().unwrap_or(Value::Null)).collect();
            self.keep_diff(RowDiff::Delete { key, row: r });
        }
    }
}

/// A data compare: two tables, the columns compared (source name, target name), the key (source names).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataCfg {
    pub source: Place,
    pub target: Place,
    pub table: String,
    pub target_table: String,
    /// rows read per piece
    pub chunk: usize,
    /// stop after this many rows of the source (0: all)
    pub max_rows: u64,
    /// differences kept for the script
    pub keep: usize,
}

/// The columns both tables have (matched by name, then ignoring case) and the key of the source in them.
pub fn data_columns(s: &TableInfo, t: &TableInfo) -> Res<(Vec<(String, String, String)>, Vec<usize>)> {
    let key = s.key().ok_or_else(|| SqlError::bad(format!("{} has no primary key or unique key without NULLs: rows cannot be matched.", s.name)))?;
    let mut cols = Vec::new();
    for c in &s.columns {
        let found = t.columns.iter().find(|x| x.name == c.name).or_else(|| t.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&c.name)));
        if let Some(x) = found {
            if c.generated.is_none() && x.generated.is_none() {
                cols.push((c.name.clone(), x.name.clone(), x.type_.clone()));
            }
        }
    }
    let at: Vec<usize> = key.iter().filter_map(|k| cols.iter().position(|(s, _, _)| s == k)).collect();
    if at.len() != key.len() {
        return Err(SqlError::bad(format!("The target table has no column for the key ({}).", key.join(", "))));
    }
    Ok((cols, at))
}

/// The outcome of a data compare.
#[derive(Debug, Clone, Default)]
pub struct DataResult {
    /// (source name, target name, target type)
    pub columns: Vec<(String, String, String)>,
    pub key: Vec<usize>,
    pub stats: DataStats,
    pub diffs: Vec<RowDiff>,
    pub capped: bool,
    /// the compare stopped before the end (a cap or Stop)
    pub partial: bool,
}

/// Compares the rows of two tables. `progress(read source, read target)` is called after every piece.
pub fn compare_data(cfg: &DataCfg, cancel: &AtomicBool, progress: &mut dyn FnMut(&DataStats)) -> Res<DataResult> {
    let (sl, tl) = (manager::live(&cfg.source.conn)?, manager::live(&cfg.target.conn)?);
    let (sd, td) = (sl.dialect(), tl.dialect());
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let r = (|| {
        let sctx = cfg.source.ctx(&cfg.table);
        let tctx = cfg.target.ctx(if cfg.target_table.is_empty() { &cfg.table } else { &cfg.target_table });
        let (si, ti) = (copy::table_info(&src, sd, &sctx)?, copy::table_info(&tgt, td, &tctx)?);
        let (columns, key) = data_columns(&si, &ti)?;
        let select = |d: &dyn Dialect, ctx: &Ctx, names: Vec<&String>, key: Vec<&String>| -> Res<String> {
            Ok(format!("SELECT {} FROM {} ORDER BY {}", names.iter().map(|n| d.q(n)).collect::<Vec<_>>().join(", "), d.name(ctx)?, key.iter().map(|n| d.q(n)).collect::<Vec<_>>().join(", ")))
        };
        let ssql = select(sd, &sctx, columns.iter().map(|c| &c.0).collect(), key.iter().map(|&i| &columns[i].0).collect())?;
        let tsql = select(td, &tctx, columns.iter().map(|c| &c.1).collect(), key.iter().map(|&i| &columns[i].1).collect())?;
        let mut m = Matcher::new(key.clone(), if cfg.keep == 0 { 50_000 } else { cfg.keep });
        let (mut sr, mut tr) = (src.run(&ssql, true)?, tgt.run(&tsql, true)?);
        let (mut s_done, mut t_done) = (false, false);
        let chunk = cfg.chunk.clamp(100, 50_000);
        let mut partial = false;
        while !(s_done && t_done) {
            if cancel.load(Ordering::SeqCst) {
                partial = true;
                break;
            }
            if cfg.max_rows > 0 && m.stats.read_source >= cfg.max_rows && m.stats.read_target >= cfg.max_rows {
                partial = true;
                break;
            }
            let from_source = !s_done && (t_done || m.source_next());
            let reader = if from_source { &mut sr } else { &mut tr };
            let mut got = 0;
            while got < chunk {
                match reader.read(chunk - got)? {
                    Ev::Rows(rows) => {
                        got += rows.len();
                        for r in rows {
                            if from_source {
                                m.push_source(r);
                            } else {
                                m.push_target(r);
                            }
                        }
                    }
                    Ev::Done => {
                        if from_source {
                            s_done = true;
                        } else {
                            t_done = true;
                        }
                        break;
                    }
                    _ => {}
                }
            }
            if m.waiting() > 1_000_000 {
                return Err(SqlError::bad("More than a million rows could not be matched yet: the two databases sort the key differently (collation). Compare fewer rows or a numeric key."));
            }
            progress(&m.stats);
        }
        sr.close();
        tr.close();
        if !partial {
            m.finish();
        }
        Ok(DataResult { columns, key, stats: m.stats.clone(), capped: m.capped, diffs: std::mem::take(&mut m.diffs), partial })
    })();
    src.close();
    tgt.close();
    r
}

/// INSERT / UPDATE / DELETE statements (with literals of the target) that make the target table like the source,
/// for the kinds of changes asked for.
pub fn data_script(td: &dyn Dialect, tctx: &Ctx, r: &DataResult, insert: bool, update: bool, delete: bool) -> Res<Vec<String>> {
    let table = td.name(tctx)?;
    let kind = td.kind();
    let lit = |v: &Value, ci: usize| td.lit(&copy::coerce(v.clone(), &r.columns[ci].2, kind));
    let key_where = |key: &[Value]| -> String {
        r.key.iter().zip(key).map(|(&ci, v)| if v.is_null() { format!("{} IS NULL", td.q(&r.columns[ci].1)) } else { format!("{} = {}", td.q(&r.columns[ci].1), lit(v, ci)) }).collect::<Vec<_>>().join(" AND ")
    };
    let names: Vec<String> = r.columns.iter().map(|c| td.q(&c.1)).collect();
    let mut out = Vec::new();
    for d in &r.diffs {
        match d {
            RowDiff::Insert(row) if insert => out.push(format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), row.iter().enumerate().map(|(i, v)| lit(v, i)).collect::<Vec<_>>().join(", "))),
            RowDiff::Update { key, cells } if update => out.push(format!("UPDATE {table} SET {} WHERE {}", cells.iter().map(|(ci, s, _)| format!("{} = {}", td.q(&r.columns[*ci].1), lit(s, *ci))).collect::<Vec<_>>().join(", "), key_where(key))),
            RowDiff::Delete { key, .. } if delete => out.push(format!("DELETE FROM {table} WHERE {}", key_where(key))),
            _ => {}
        }
    }
    Ok(out)
}

// ---------- running a script ----------

/// The script as one text (statements ended by ";" or a GO line for SQL Server; comments kept).
pub fn script_text(kind: Kind, statements: &[String]) -> String {
    let end = if kind == Kind::Mssql { "\nGO" } else { ";" };
    statements.iter().map(|s| if s.trim_start().starts_with("--") { s.clone() } else { format!("{s}{end}") }).collect::<Vec<_>>().join("\n\n")
}

/// Runs a script on the target, statement by statement; in one transaction when the engine can roll back
/// structure changes (data scripts: always). Returns the number of statements that ran.
pub fn run_script(place: &Place, script: &str, data: bool, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<usize> {
    let live = manager::live(&place.conn)?;
    if live.read_only() {
        return Err(SqlError::new(403, "The target connection is read-only."));
    }
    let d = live.dialect();
    let kind = live.kind;
    let pieces: Vec<String> = split_sql(script, kind.split_dialect(), kind == Kind::Mssql).into_iter().map(|p| p.sql.trim().to_string()).filter(|s| !super::split::strip_comments(s).trim().is_empty()).collect();
    if pieces.is_empty() {
        return Ok(0);
    }
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    let wrap = kind != Kind::Clickhouse && (data || (d.ddl_transactional() && !pieces.iter().any(|p| p.to_ascii_uppercase().starts_with("PRAGMA"))));
    let r = (|| {
        if wrap {
            c.exec(d.begin(), &[])?;
        }
        for (i, sql) in pieces.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, format!("Stopped before statement {}.", i + 1)));
            }
            if let Err(e) = c.exec(sql, &[]) {
                let undone = if wrap { "Nothing was changed (rolled back).".to_string() } else if i == 0 { "Nothing was changed.".to_string() } else { format!("The {i} statements before it stay applied.") };
                return Err(SqlError::new(e.status, format!("Statement {} failed: {}\n{undone}\n\n{}", i + 1, e.message, kit_one_line(sql))));
            }
            if (i + 1) % 100 == 0 {
                log(&format!("{} of {} statements ran", i + 1, pieces.len()));
            }
        }
        if wrap {
            c.exec(d.commit(), &[])?;
        }
        Ok(pieces.len())
    })();
    if r.is_err() && wrap {
        let _ = c.exec(d.rollback(), &[]);
    }
    c.close();
    r
}

fn kit_one_line(s: &str) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(300).collect()
}

// ---------- saved compare tasks ----------

/// A saved compare: what to compare and what to do with the script.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompareCfg {
    /// schema | data
    pub mode: String,
    pub source: Place,
    pub target: Place,
    /// data: the tables
    pub table: String,
    pub target_table: String,
    /// structure: also drop what only the target has
    pub drops: bool,
    /// data: what the script does
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
    pub max_rows: u64,
    /// run the script on the target
    pub apply: bool,
    /// save the script as the next versioned migration of the target
    pub migration: bool,
}

impl CompareCfg {
    pub fn to_json(&self) -> J {
        json!({ "mode": self.mode, "source": self.source.to_json(), "target": self.target.to_json(), "table": self.table, "targetTable": self.target_table,
                "drops": self.drops, "insert": self.insert, "update": self.update, "delete": self.delete, "maxRows": self.max_rows, "apply": self.apply, "migration": self.migration })
    }
    pub fn from_json(v: &J) -> CompareCfg {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        CompareCfg {
            mode: if s("mode") == "data" { "data".into() } else { "schema".into() },
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            table: s("table"),
            target_table: s("targetTable"),
            drops: b("drops", false),
            insert: b("insert", true),
            update: b("update", true),
            delete: b("delete", false),
            max_rows: v["maxRows"].as_u64().unwrap_or(0),
            apply: b("apply", false),
            migration: b("migration", false),
        }
    }
}

/// Every top item ticked (drops only when asked), for a saved task.
pub fn tick_all(items: &[Item], drops: bool) -> Vec<bool> {
    items.iter().map(|it| it.status != Status::Same && (drops || it.status != Status::OnlyTarget)).collect()
}

/// Runs a saved compare task (headless: no UI): compares, writes the script to the log (and the migrations folder
/// when asked) and runs it on the target when the task says so.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = CompareCfg::from_json(&task.config);
    copy::ensure_connected(&cfg.source.conn)?;
    copy::ensure_connected(&cfg.target.conn)?;
    let tkind = manager::live(&cfg.target.conn)?.kind;
    let (statements, data) = if cfg.mode == "data" {
        log(&format!("Comparing the rows of {} with {}.", cfg.table, if cfg.target_table.is_empty() { &cfg.table } else { &cfg.target_table }));
        let dc = DataCfg { source: cfg.source.clone(), target: cfg.target.clone(), table: cfg.table.clone(), target_table: cfg.target_table.clone(), chunk: 2000, max_rows: cfg.max_rows, keep: 1_000_000 };
        let r = compare_data(&dc, cancel, &mut |_| {})?;
        let s = &r.stats;
        log(&format!("{} same, {} different, {} only in the source, {} only in the target{}.", s.same, s.different, s.only_source, s.only_target, if r.partial { " (stopped before the end)" } else { "" }));
        if r.capped {
            log("More differences than the script keeps: run the task again after this one.");
        }
        let tctx = cfg.target.ctx(if cfg.target_table.is_empty() { &cfg.table } else { &cfg.target_table });
        (data_script(dialect(tkind), &tctx, &r, cfg.insert, cfg.update, cfg.delete)?, true)
    } else {
        log("Reading the source structure.");
        let src = load_schema(&cfg.source, cancel, &mut |_| {})?;
        log("Reading the target structure.");
        let tgt = load_schema(&cfg.target, cancel, &mut |_| {})?;
        for n in src.notes.iter().chain(&tgt.notes) {
            log(&format!("Note: {n}"));
        }
        let items = compare_schemas(&src, &tgt, false);
        log(&format!("{} difference{}.", items.iter().filter(|i| i.parent.is_none()).count(), if items.len() == 1 { "" } else { "s" }));
        (schema_script(&src, &tgt, &items, &tick_all(&items, cfg.drops))?, false)
    };
    let runnable = statements.iter().filter(|s| !s.starts_with("--")).count();
    if runnable == 0 {
        log("The target is already in sync.");
        return Ok(());
    }
    let script = script_text(tkind, &statements);
    log(&format!("Sync script ({runnable} statements):\n{}", if script.len() > 20_000 { format!("{}…", &script[..kit_floor(&script, 20_000)]) } else { script.clone() }));
    if cfg.migration {
        let dir = migrate::folder(&cfg.target.conn);
        let file = migrate::save_new(&dir, &task.name, &script)?;
        log(&format!("Saved as {}", file.display()));
    }
    if cfg.apply {
        let n = run_script(&cfg.target, &script, data, cancel, log)?;
        log(&format!("{n} statements ran on the target."));
    }
    Ok(())
}

fn kit_floor(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, t: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: t.into(), nullable: true, ..Default::default() }
    }

    fn schema(kind: Kind, tables: Vec<TableInfo>) -> Schema {
        Schema { kind: Some(kind), place: Place { conn: "x".into(), db: None, schema: None }, tables, ..Default::default() }
    }

    #[test]
    fn sql_compare_canon() {
        assert_eq!(canon_type("int(11)"), "int");
        assert_eq!(canon_type("integer"), "int");
        assert_eq!(canon_type("character varying(20)"), "varchar(20)");
        assert_eq!(canon_type("tinyint(1)"), "tinyint(1)");
        assert_eq!(canon_type("numeric(10, 2)"), "numeric(10,2)");
        assert_eq!(canon_type("bigint(20) unsigned"), "bigint unsigned");
        assert_eq!(canon(&Value::Int(1)), canon(&Value::Float(1.0)));
        assert_eq!(canon(&Value::Bool(true)), canon(&Value::Int(1)));
        assert_eq!(canon(&Value::Text("10.50".into())), canon(&Value::Float(10.5)));
        assert_ne!(canon(&Value::Text("007".into())), canon(&Value::Int(7)));
        assert_eq!(canon(&Value::Text("2026-01-02T03:04:05".into())), "2026-01-02 03:04:05");
        assert_ne!(canon(&Value::Null), canon(&Value::Text(String::new())));
        assert_eq!(canon_default("'x'::text"), "'x'");
        assert_eq!(canon_default("now()"), canon_default("CURRENT_TIMESTAMP"));
    }

    #[test]
    fn sql_compare_schema_items_and_script() {
        let s_users = TableInfo {
            kind: "table".into(),
            name: "users".into(),
            columns: vec![ColumnInfo { pk: true, nullable: false, auto_increment: true, ..col("id", "integer") }, ColumnInfo { nullable: false, ..col("email", "varchar(100)") }, col("age", "integer")],
            indexes: vec![IndexInfo { name: "users_email".into(), columns: vec!["email".into()], unique: true, ..Default::default() }],
            ..Default::default()
        };
        let t_users = TableInfo {
            kind: "table".into(),
            name: "users".into(),
            columns: vec![ColumnInfo { pk: true, nullable: false, auto_increment: true, ..col("id", "INTEGER") }, col("email", "varchar(50)"), col("old", "text")],
            ..Default::default()
        };
        let s_orders = TableInfo { kind: "table".into(), name: "orders".into(), columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "integer") }, col("user_id", "integer")], foreign_keys: vec![FkInfo { name: "fk_u".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], on_update: "NO ACTION".into(), on_delete: "CASCADE".into(), ..Default::default() }], ..Default::default() };
        let t_gone = TableInfo { kind: "table".into(), name: "gone".into(), columns: vec![col("x", "text")], ..Default::default() };
        let src = schema(Kind::Sqlite, vec![s_users, s_orders]);
        let tgt = schema(Kind::Sqlite, vec![t_users, t_gone]);
        let items = compare_schemas(&src, &tgt, false);
        let find = |kind: &str, name: &str| items.iter().find(|i| i.kind == kind && i.name == name).unwrap_or_else(|| panic!("{kind} {name}"));
        assert_eq!(find("table", "users").status, Status::Different);
        assert_eq!(find("column", "email").status, Status::Different);
        assert!(find("column", "email").detail.contains("type"));
        assert!(find("column", "email").detail.contains("NOT NULL"));
        assert_eq!(find("column", "age").status, Status::OnlySource);
        assert_eq!(find("column", "old").status, Status::OnlyTarget);
        assert_eq!(find("index", "users_email").status, Status::OnlySource);
        assert_eq!(find("table", "orders").status, Status::OnlySource);
        assert_eq!(find("table", "gone").status, Status::OnlyTarget);
        assert!(items.iter().all(|i| !(i.kind == "column" && i.name == "id")));
        // everything but the drop
        let ticks = tick_all(&items, false);
        let script = schema_script(&src, &tgt, &items, &ticks).unwrap();
        let text = script.join(";\n");
        assert!(text.contains("CREATE TABLE \"orders\""), "{text}");
        assert!(!text.contains("DROP TABLE \"gone\""), "{text}");
        assert!(text.contains("users"), "{text}");
        // with drops: gone is dropped last
        let script = schema_script(&src, &tgt, &items, &tick_all(&items, true)).unwrap();
        assert!(script.last().unwrap().starts_with("DROP TABLE \"gone\""), "{script:?}");
        // only one column ticked: the table changes only that
        let mut only: Vec<bool> = vec![false; items.len()];
        let at = items.iter().position(|i| i.kind == "column" && i.name == "age").unwrap();
        only[at] = true;
        let one = schema_script(&src, &tgt, &items, &only).unwrap().join("\n");
        assert!(one.contains("ADD COLUMN \"age\""), "{one}");
        assert!(!one.contains("orders"), "{one}");
    }

    #[test]
    fn sql_compare_cross_engine_types() {
        let s = TableInfo { kind: "table".into(), name: "t".into(), columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "int(11)") }], ..Default::default() };
        let t = TableInfo { kind: "table".into(), name: "t".into(), columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "integer") }], ..Default::default() };
        // the stub type mapping keeps the text; int(11) and integer are the same type
        let items = compare_schemas(&schema(Kind::Mysql, vec![s]), &schema(Kind::Postgres, vec![t]), false);
        assert!(items.is_empty(), "{items:?}");
    }

    #[test]
    fn sql_compare_matcher() {
        let row = |id: i64, v: &str| vec![Value::Int(id), Value::Text(v.into())];
        let mut m = Matcher::new(vec![0], 100);
        for (id, v) in [(1, "a"), (2, "b"), (3, "c"), (5, "e")] {
            m.push_source(row(id, v));
        }
        for (id, v) in [(1, "a"), (2, "B"), (4, "d"), (5, "e")] {
            m.push_target(vec![Value::Float(id as f64), Value::Text(v.into())]);
        }
        m.finish();
        assert_eq!((m.stats.same, m.stats.different, m.stats.only_source, m.stats.only_target), (2, 1, 1, 1));
        assert!(m.diffs.contains(&RowDiff::Insert(row(3, "c"))));
        assert!(m.diffs.iter().any(|d| matches!(d, RowDiff::Update { cells, .. } if cells.len() == 1 && cells[0].0 == 1)));
        // the side that is behind is read next
        let mut m = Matcher::new(vec![0], 10);
        m.push_source(row(10, "x"));
        m.push_target(row(2, "x"));
        assert!(!m.source_next());
        m.push_target(row(10, "x"));
        assert!(m.source_next());
        assert_eq!(m.waiting(), 1);
        // capped
        let mut m = Matcher::new(vec![0], 1);
        m.push_source(row(1, "a"));
        m.push_source(row(2, "a"));
        m.finish();
        assert!(m.capped && m.diffs.len() == 1 && m.stats.only_source == 2);
    }

    #[test]
    fn sql_compare_data_script() {
        let r = DataResult {
            columns: vec![("id".into(), "id".into(), "integer".into()), ("ok".into(), "ok".into(), "boolean".into())],
            key: vec![0],
            diffs: vec![RowDiff::Insert(vec![Value::Int(1), Value::Int(1)]), RowDiff::Update { key: vec![Value::Int(2)], cells: vec![(1, Value::Int(0), Value::Bool(true))] }, RowDiff::Delete { key: vec![Value::Int(3)], row: vec![] }],
            ..Default::default()
        };
        let pg = dialect(Kind::Postgres);
        let ctx = Ctx { schema: Some("public".into()), name: Some("t".into()), ..Default::default() };
        let s = data_script(pg, &ctx, &r, true, true, true).unwrap();
        assert_eq!(s[0], "INSERT INTO \"public\".\"t\" (\"id\", \"ok\") VALUES (1, TRUE)");
        assert_eq!(s[1], "UPDATE \"public\".\"t\" SET \"ok\" = FALSE WHERE \"id\" = 2");
        assert_eq!(s[2], "DELETE FROM \"public\".\"t\" WHERE \"id\" = 3");
        assert_eq!(data_script(pg, &ctx, &r, true, false, false).unwrap().len(), 1);
        assert_eq!(script_text(Kind::Postgres, &s[..1]), "INSERT INTO \"public\".\"t\" (\"id\", \"ok\") VALUES (1, TRUE);");
        assert!(script_text(Kind::Mssql, &["SELECT 1".to_string()]).ends_with("\nGO"));
        let c = CompareCfg { mode: "data".into(), table: "t".into(), insert: true, update: false, delete: true, apply: true, ..Default::default() };
        assert_eq!(CompareCfg::from_json(&c.to_json()), c);
        assert_eq!(checks_sql(Kind::Sqlite), None);
        assert!(checks_sql(Kind::Cockroach).unwrap().contains("pg_constraint"));
    }
}
