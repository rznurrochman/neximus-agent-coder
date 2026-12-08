//! What a migration would do, without writing anything: the tables with the column types they get on the target,
//! the indexes / foreign keys / checks written for the target, and every view, routine, trigger and sequence
//! converted with convert.rs. The run (run.rs) builds its statements with the same functions.
use super::super::convert::{self, NOTE, NOT_CONVERTED};
use super::super::copy::{self, Place, TableMap};
use super::super::diff::{self, Obj, Schema};
use super::super::dialect::{dialect, Dialect};
use super::super::split::split_sql;
use super::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// One table of the plan.
#[derive(Debug, Clone, Default)]
pub struct TablePlan {
    /// the source structure
    pub info: TableInfo,
    /// the name and columns (types) on the target
    pub map: TableMap,
    /// rows in the source (estimated by the catalog, None when unknown)
    pub rows: Option<i64>,
    /// a table of that name is on the target already
    pub exists: bool,
    /// what the type mapping and the structure cannot keep
    pub notes: Vec<String>,
}

/// The whole plan.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub from: Option<Kind>,
    pub to: Option<Kind>,
    pub source: Schema,
    pub tables: Vec<TablePlan>,
    /// indexes, foreign keys, checks, sequences, views, routines, triggers (as they would be written)
    pub items: Vec<Item>,
    /// the database / schema of the target exists
    pub target_exists: bool,
    /// the tables the target holds now
    pub target_tables: Vec<String>,
    /// the views / routines ... the target holds now
    pub target_objects: usize,
    pub notes: Vec<String>,
}

impl Plan {
    pub fn target_empty(&self) -> bool {
        self.target_tables.is_empty() && self.target_objects == 0
    }
    /// The tables that exist on the target with a name the migration creates.
    pub fn conflicts(&self) -> Vec<String> {
        self.tables.iter().filter(|t| t.exists).map(|t| t.map.target.clone()).collect()
    }
    pub fn to_json(&self) -> J {
        json!({
            "from": self.from.map(|k| k.as_str()), "to": self.to.map(|k| k.as_str()),
            "fromLabel": self.from.map(|k| k.label()), "toLabel": self.to.map(|k| k.label()),
            "targetExists": self.target_exists, "targetEmpty": self.target_empty(), "targetTables": self.target_tables, "targetObjects": self.target_objects,
            "conflicts": self.conflicts(),
            "tables": self.tables.iter().map(|t| json!({
                "source": t.map.source, "target": t.map.target, "rows": t.rows, "exists": t.exists, "notes": t.notes,
                "key": t.info.key(),
                "timeColumns": t.info.columns.iter().filter(|c| copy::holds(&c.type_) == copy::Holds::Time).map(|c| c.name.clone()).collect::<Vec<_>>(),
                "columns": t.map.columns.iter().map(|c| json!({ "source": c.source, "sourceType": c.source_type, "target": c.target, "type": c.type_, "include": c.include, "note": c.note })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "items": self.items.iter().map(Item::to_json).collect::<Vec<_>>(),
            "summary": summary(&self.items),
            "notes": self.notes,
        })
    }
}

// ---------- building the plan ----------

/// Reads both sides and writes the plan. `progress` gets what is being read.
pub fn plan(cfg: &MigrationCfg, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Res<Plan> {
    let from = manager::live(&cfg.source.conn)?.kind;
    let to = manager::live(&cfg.target.conn)?.kind;
    let source = diff::load_schema(&cfg.source, cancel, progress)?;
    if cancel.load(Ordering::SeqCst) {
        return Err(SqlError::new(499, "Stopped."));
    }
    let (target_exists, target_tables, target_objects) = target_state(cfg, to)?;
    let mut p = build(cfg, from, to, source, &cfg.target)?;
    p.target_exists = target_exists;
    for t in p.tables.iter_mut() {
        t.exists = target_tables.iter().any(|n| n.eq_ignore_ascii_case(&t.map.target));
    }
    p.target_tables = target_tables;
    p.target_objects = target_objects;
    // the row counts of the catalog (cheap)
    if let Ok(o) = manager::objects(&cfg.source.conn, &cfg.source.base()) {
        for t in p.tables.iter_mut() {
            t.rows = o.tables.iter().flatten().find(|x| x.name == t.map.source).and_then(|x| x.rows);
        }
    }
    if cfg.new_database && target_exists {
        p.notes.push(format!("The database {} exists already on the target: the migration writes into it.", cfg.target.db.clone().or(cfg.target.schema.clone()).unwrap_or_default()));
    }
    Ok(p)
}

/// Does the target database / schema exist, its tables, and how many other objects it holds.
pub fn target_state(cfg: &MigrationCfg, to: Kind) -> Res<(bool, Vec<String>, usize)> {
    let live = manager::live(&cfg.target.conn)?;
    if !to.single_db() {
        if let Some(db) = cfg.target.db.as_deref().filter(|d| !d.is_empty()) {
            let dbs = manager::databases(&cfg.target.conn).unwrap_or_default();
            if live.dialect().has_databases() && !dbs.is_empty() && !dbs.iter().any(|d| d.name == db) {
                return Ok((false, Vec::new(), 0));
            }
        }
    }
    if let Some(sc) = cfg.target.schema.as_deref().filter(|s| !s.is_empty()) {
        if live.dialect().has_schemas() {
            let list = manager::schemas(&cfg.target.conn, cfg.target.db.as_deref()).unwrap_or_default();
            if !list.is_empty() && !list.iter().any(|s| s.name == sc) {
                return Ok((false, Vec::new(), 0));
            }
        }
    }
    let o = manager::objects(&cfg.target.conn, &cfg.target.base())?;
    let tables: Vec<String> = o.tables.unwrap_or_default().into_iter().map(|t| t.name).collect();
    let others = [&o.views, &o.procedures, &o.functions, &o.triggers, &o.sequences].iter().map(|l| l.as_ref().map(|v| v.len()).unwrap_or(0)).sum();
    Ok((true, tables, others))
}

/// The tables of the migration with their columns resolved (the types of the mapping, edits kept).
pub fn resolve_maps(cfg: &MigrationCfg, source: &Schema, from: Kind, to: Kind) -> Vec<(TableInfo, TableMap)> {
    let wanted: Vec<TableMap> = if cfg.tables.is_empty() {
        source.tables.iter().filter(|t| t.kind == "table").map(|t| TableMap { source: t.name.clone(), target: t.name.clone(), columns: Vec::new() }).collect()
    } else {
        cfg.tables.clone()
    };
    wanted
        .into_iter()
        .filter_map(|m| {
            let info = source.table(&m.source)?.clone();
            let columns = copy::merge_columns(&m.columns, keep_fractions(from, to, copy::default_columns(from, to, &info)));
            Some((info, TableMap { columns, ..m }))
        })
        .collect()
}

/// PostgreSQL's timestamps / times without a precision keep microseconds (SQL Server's datetime2: 100 ns): on
/// MySQL / MariaDB a bare DATETIME would round them to whole seconds, so the type gets (6).
pub fn keep_fractions(from: Kind, to: Kind, mut cols: Vec<copy::ColMap>) -> Vec<copy::ColMap> {
    if to.family() != Kind::Mysql || !matches!(from.family(), Kind::Postgres | Kind::Mssql) {
        return cols;
    }
    for c in cols.iter_mut() {
        let src = c.source_type.trim().to_ascii_lowercase();
        let bare = !src.contains('(');
        let fractional = src.starts_with("timestamp") || src.starts_with("time ") || src == "time" || src == "timetz" || src.starts_with("datetime2") || src.starts_with("datetimeoffset");
        let t = c.type_.trim().to_ascii_lowercase();
        if bare && fractional && matches!(t.as_str(), "datetime" | "timestamp" | "time") {
            c.type_ = format!("{t}(6)");
        }
    }
    cols
}

/// The plan of a migration from a loaded source into `target` (the place the statements are written for).
pub fn build(cfg: &MigrationCfg, from: Kind, to: Kind, source: Schema, target: &Place) -> Res<Plan> {
    let td = dialect(to);
    let pairs = resolve_maps(cfg, &source, from, to);
    let maps: Vec<TableMap> = pairs.iter().map(|(_, m)| m.clone()).collect();
    let names: HashMap<String, &TableMap> = maps.iter().map(|m| (m.source.clone(), m)).collect();
    let mut tables = Vec::new();
    let mut items = Vec::new();
    let mut used = Names::new(to, maps.iter().map(|m| m.target.clone()));
    for (info, map) in &pairs {
        let mut notes = Vec::new();
        let _ = copy::target_spec(from, to, info, map, &names, true, &mut notes);
        // (index and foreign key notes come with their own items)
        notes.retain(|n| !n.contains(": index ") && !n.contains(": foreign key "));
        tables.push(TablePlan { info: info.clone(), map: map.clone(), rows: None, exists: false, notes });
    }
    for (info, map) in &pairs {
        let tname = td.name(&target.ctx(&map.target))?;
        if cfg.objects.indexes {
            for i in info.indexes.iter().filter(|i| !i.primary) {
                let mut it = index_item(to, td, &tname, info, map, i, &mut used);
                it.key = format!("{}.{}", map.source, i.name);
                if cfg.skipped("index", &it.key) {
                    it.status = Status::Skipped;
                }
                items.push(it);
            }
        }
        if cfg.objects.foreign_keys {
            for f in &info.foreign_keys {
                let mut it = fk_item(to, td, target, &tname, map, f, &names, &mut used);
                it.key = format!("{}.{}", map.source, f.name);
                if cfg.skipped("foreign key", &it.key) {
                    it.status = Status::Skipped;
                }
                items.push(it);
            }
        }
        if cfg.objects.checks {
            for c in source.checks.get(&info.name).into_iter().flatten() {
                let mut it = check_item(from, to, &source, &tname, map, c);
                it.key = format!("{}.{}", map.source, c.name);
                if cfg.skipped("check", &it.key) {
                    it.status = Status::Skipped;
                }
                items.push(it);
            }
        }
    }
    let tables_of = |o: &Obj| o.ctx.table.clone().unwrap_or_default();
    for o in &source.objects {
        let on = match o.kind.as_str() {
            "view" => cfg.objects.views,
            "procedure" | "function" => cfg.objects.routines,
            "trigger" => cfg.objects.triggers && (cfg.tables.is_empty() || names.contains_key(&tables_of(o))),
            "sequence" => cfg.objects.sequences,
            _ => false,
        };
        if !on {
            continue;
        }
        let mut it = object_item(o, &source, to, target);
        if cfg.skipped(&o.kind, &o.name) {
            it.status = Status::Skipped;
        }
        items.push(it);
    }
    // engines that keep booleans as numbers compare them with 1 / 0: PostgreSQL's booleans want TRUE / FALSE
    if matches!(from.family(), Kind::Mysql | Kind::Sqlite | Kind::Mssql) && (to.family() == Kind::Postgres || to == Kind::Duckdb) {
        let bools: Vec<String> = maps.iter().flat_map(|m| m.columns.iter().filter(|c| c.include && copy::holds(&c.type_) == copy::Holds::Bool).map(|c| c.target.clone())).collect();
        for it in items.iter_mut().filter(|i| i.kind == "view" && i.status == Status::Pending) {
            let mut changed = false;
            it.sql = it.sql.iter().map(|s| {
                let (t, c) = fix_bool_literals(s, &bools);
                changed |= c;
                t
            }).collect();
            if changed {
                it.notes.push("1 / 0 compared with boolean columns written as TRUE / FALSE".into());
            }
        }
    }
    let notes = source.notes.clone();
    Ok(Plan { from: Some(from), to: Some(to), source, tables, items, target_exists: true, target_tables: Vec::new(), target_objects: 0, notes })
}

/// `active = 1` -> `active = TRUE` for the boolean columns named (qualified or not, quoted or not).
pub fn fix_bool_literals(sql: &str, bools: &[String]) -> (String, bool) {
    let mut out = sql.to_string();
    let mut changed = false;
    let mut seen = HashSet::new();
    for b in bools {
        if !seen.insert(b.to_ascii_lowercase()) {
            continue;
        }
        let name = regex::escape(b);
        let Ok(r) = Regex::new(&format!(r#"(?i)((?:"?[\w]+"?\.)?"?{name}"?)\s*(=|<>|!=)\s*([01])\b"#)) else { continue };
        let next = r.replace_all(&out, |c: &regex::Captures| format!("{} {} {}", &c[1], &c[2], if &c[3] == "1" { "TRUE" } else { "FALSE" })).into_owned();
        if next != out {
            changed = true;
            out = next;
        }
    }
    (out, changed)
}

// ---------- names on the target ----------

/// Index and constraint names that must be unique on the target: per schema on PostgreSQL / SQLite / DuckDB
/// (indexes share the namespace of the tables), per database for MySQL foreign keys.
pub struct Names {
    to: Kind,
    taken: HashSet<String>,
}

impl Names {
    pub fn new(to: Kind, tables: impl Iterator<Item = String>) -> Names {
        let schema_wide = matches!(to.family(), Kind::Postgres | Kind::Sqlite) || to == Kind::Duckdb;
        Names { to, taken: if schema_wide { tables.map(|t| t.to_ascii_lowercase()).collect() } else { HashSet::new() } }
    }
    /// A name not used yet: the source's, else "<table>_<name>", else with a number.
    pub fn unique(&mut self, table: &str, name: &str) -> String {
        let max = if self.to.family() == Kind::Postgres { 63 } else if self.to.family() == Kind::Mysql { 64 } else { 120 };
        let fit = |s: String| -> String {
            if s.len() <= max {
                return s;
            }
            let mut cut = max;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s[..cut].to_string()
        };
        let mut cand = fit(if name.is_empty() { format!("{table}_idx") } else { name.to_string() });
        if self.taken.contains(&cand.to_ascii_lowercase()) {
            cand = fit(format!("{table}_{name}"));
        }
        let base = cand.clone();
        let mut n = 2;
        while self.taken.contains(&cand.to_ascii_lowercase()) {
            let tail = format!("_{n}");
            cand = format!("{}{tail}", fit(base.clone()).chars().take(max.saturating_sub(tail.len())).collect::<String>());
            n += 1;
        }
        self.taken.insert(cand.to_ascii_lowercase());
        cand
    }
}

/// The target name of a source column of a table map (None: not copied).
pub fn col_target(map: &TableMap, col: &str) -> Option<String> {
    if map.columns.is_empty() {
        return Some(col.to_string());
    }
    map.columns.iter().find(|c| c.source == col && c.include).map(|c| c.target.clone())
}

fn col_type<'a>(map: &'a TableMap, target_col: &str) -> &'a str {
    map.columns.iter().find(|c| c.target == target_col).map(|c| c.type_.as_str()).unwrap_or("")
}

/// The secondary index of a table, written for the target.
pub fn index_item(to: Kind, td: &dyn Dialect, tname: &str, info: &TableInfo, map: &TableMap, i: &IndexInfo, used: &mut Names) -> Item {
    let mut it = Item::new("index", &i.name, &map.target);
    it.original = i.def.clone().unwrap_or_else(|| format!("{}INDEX {} ({})", if i.unique { "UNIQUE " } else { "" }, i.name, i.columns.join(", ")));
    if to == Kind::Clickhouse {
        it.status = Status::Skipped;
        it.error = "ClickHouse has no secondary indexes of this kind (its ORDER BY key orders the table)".into();
        return it;
    }
    let cols: Option<Vec<String>> = i.columns.iter().map(|c| col_target(map, c)).collect();
    let Some(cols) = cols.filter(|c| !c.is_empty()) else {
        it.status = Status::NotConverted;
        it.error = "a column of it is not copied, or it is an expression index".into();
        return it;
    };
    // SQLite names the indexes of its UNIQUE constraints itself
    let wanted = if i.name.starts_with("sqlite_autoindex_") { format!("{}_{}_key", map.target, cols.join("_")) } else { i.name.clone() };
    let name = used.unique(&map.target, &wanted);
    if name != wanted {
        it.notes.push(format!("renamed to {name} (the name is taken on the target)"));
    }
    let list: Vec<String> = cols
        .iter()
        .map(|c| {
            let t = col_type(map, c).to_ascii_lowercase();
            // MySQL indexes TEXT / BLOB columns by a prefix only
            if to.family() == Kind::Mysql && (t.contains("text") || t.contains("blob")) {
                it.notes.push(format!("{c}: indexed by its first 191 characters (MySQL cannot index a whole {t})"));
                format!("{}(191)", td.q(c))
            } else {
                td.q(c)
            }
        })
        .collect();
    it.name = name.clone();
    let mut sql = format!("CREATE {}INDEX {} ON {tname} ({})", if i.unique { "UNIQUE " } else { "" }, td.q(&name), list.join(", "));
    // SQL Server lets a unique index hold one NULL only; the other engines any number: NULLs are left out of it
    let nullable: Vec<&String> = i.columns.iter().zip(&cols).filter(|(s, _)| info.columns.iter().any(|c| &c.name == *s && c.nullable)).map(|(_, t)| t).collect();
    if i.unique && to.family() == Kind::Mssql && !nullable.is_empty() {
        sql.push_str(&format!(" WHERE {}", nullable.iter().map(|c| format!("{} IS NOT NULL", td.q(c))).collect::<Vec<_>>().join(" AND ")));
        it.notes.push("a filtered index (WHERE … IS NOT NULL): SQL Server would allow one NULL only".into());
    }
    it.sql = vec![sql];
    it
}

/// "CASCADE" for the ON DELETE / ON UPDATE of a foreign key, or None when it is the default (no action).
fn fk_action(to: Kind, a: &str, notes: &mut Vec<String>, what: &str) -> Option<String> {
    let a = a.trim().to_ascii_uppercase().replace('_', " ");
    match a.as_str() {
        "" | "NO ACTION" | "RESTRICT" => None,
        "CASCADE" | "SET NULL" => Some(a),
        "SET DEFAULT" if to.family() == Kind::Mysql => {
            notes.push(format!("{what} SET DEFAULT left out (MySQL / InnoDB has no SET DEFAULT)"));
            None
        }
        "SET DEFAULT" => Some(a),
        other => {
            notes.push(format!("{what} {other} left out"));
            None
        }
    }
}

/// Foreign keys go in the CREATE TABLE on engines that cannot add them later.
pub fn inline_fks(to: Kind) -> bool {
    to.family() == Kind::Sqlite || to == Kind::Duckdb
}

/// A foreign key, written for the target (SQLite / DuckDB: part of the CREATE TABLE, nothing to run later).
#[allow(clippy::too_many_arguments)]
pub fn fk_item(to: Kind, td: &dyn Dialect, target: &Place, tname: &str, map: &TableMap, f: &FkInfo, names: &HashMap<String, &TableMap>, used: &mut Names) -> Item {
    let mut it = Item::new("foreign key", &f.name, &map.target);
    it.original = format!("FOREIGN KEY {} ({}) REFERENCES {} ({}){}{}", f.name, f.columns.join(", "), f.ref_table, f.ref_columns.join(", "), if f.on_delete.is_empty() { String::new() } else { format!(" ON DELETE {}", f.on_delete) }, if f.on_update.is_empty() { String::new() } else { format!(" ON UPDATE {}", f.on_update) });
    if to == Kind::Clickhouse {
        it.status = Status::Skipped;
        it.error = "ClickHouse has no foreign keys".into();
        return it;
    }
    let Some(parent) = names.get(&f.ref_table) else {
        it.status = Status::Skipped;
        it.error = format!("{} is not part of the migration", f.ref_table);
        return it;
    };
    let cols: Option<Vec<String>> = f.columns.iter().map(|c| col_target(map, c)).collect();
    let refs: Option<Vec<String>> = f.ref_columns.iter().map(|c| col_target(parent, c)).collect();
    let (Some(cols), Some(refs)) = (cols, refs) else {
        it.status = Status::NotConverted;
        it.error = "a column of it is not copied".into();
        return it;
    };
    if inline_fks(to) {
        it.notes.push(format!("part of CREATE TABLE {} ({} cannot add a foreign key to a table later)", map.target, to.label()));
        if to == Kind::Duckdb && (!f.on_delete.is_empty() && !f.on_delete.eq_ignore_ascii_case("NO ACTION") || !f.on_update.is_empty() && !f.on_update.eq_ignore_ascii_case("NO ACTION")) {
            it.notes.push("DuckDB keeps no ON DELETE / ON UPDATE actions".into());
        }
        it.name = f.name.clone();
        return it;
    }
    let name = if to.family() == Kind::Mysql || to.family() == Kind::Postgres { used.unique(&map.target, &f.name) } else { f.name.clone() };
    if name != f.name {
        it.notes.push(format!("renamed to {name} (the name is taken on the target)"));
    }
    it.name = name.clone();
    let rname = td.name(&target.ctx(&parent.target)).unwrap_or_else(|_| td.q(&parent.target));
    let mut sql = format!("ALTER TABLE {tname} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {rname} ({})", td.q(&name), cols.iter().map(|c| td.q(c)).collect::<Vec<_>>().join(", "), refs.iter().map(|c| td.q(c)).collect::<Vec<_>>().join(", "));
    let mut notes = Vec::new();
    if let Some(a) = fk_action(to, &f.on_delete, &mut notes, "ON DELETE") {
        sql.push_str(&format!(" ON DELETE {a}"));
    }
    if let Some(a) = fk_action(to, &f.on_update, &mut notes, "ON UPDATE") {
        sql.push_str(&format!(" ON UPDATE {a}"));
    }
    it.notes.extend(notes);
    it.sql = vec![sql];
    it
}

/// A CHECK constraint, written for the target (converted when the engines differ).
pub fn check_item(from: Kind, to: Kind, source: &Schema, tname: &str, map: &TableMap, c: &diff::Check) -> Item {
    let mut it = Item::new("check", &c.name, &map.target);
    let def = c.def.trim();
    let def = if def.to_ascii_uppercase().starts_with("CHECK") { def.to_string() } else { format!("CHECK ({def})") };
    let sd = dialect(from);
    let sname = sd.name(&source.place.ctx(&map.source)).unwrap_or_else(|_| sd.q(&map.source));
    it.original = format!("ALTER TABLE {sname} ADD CONSTRAINT {} {def}", sd.q(&c.name));
    if inline_fks(to) || to == Kind::Clickhouse {
        it.status = Status::NotConverted;
        it.error = format!("{} cannot add a CHECK constraint to an existing table: add it to the table by hand", to.label());
        return it;
    }
    let td = dialect(to);
    if from.family() == to.family() {
        it.sql = vec![format!("ALTER TABLE {tname} ADD CONSTRAINT {} {def}", td.q(&c.name))];
        return it;
    }
    let renamed = map.columns.iter().any(|c| c.include && c.source != c.target) || map.source != map.target;
    let conv = convert::convert(&strip_qualifiers(&it.original, source), from, to);
    if renamed {
        it.notes.push("the table or a column is renamed on the target: check the expression".into());
    }
    apply_conversion(&mut it, &conv);
    // the table name as the target has it (the converter re-quotes the source's)
    if it.status != Status::NotConverted {
        let tq = td.q(&map.source);
        it.sql = it.sql.iter().map(|s| s.replacen(&format!("ALTER TABLE {tq}"), &format!("ALTER TABLE {tname}"), 1)).collect();
    }
    it
}

/// Takes the statements, notes and "not converted" reasons out of a converted script.
pub fn apply_conversion(it: &mut Item, conv: &convert::Converted) {
    let mut stmts = Vec::new();
    for p in split_sql(&conv.sql, "postgres", false) {
        let mut body = Vec::new();
        for line in p.sql.lines() {
            let l = line.trim();
            if let Some(n) = l.strip_prefix(NOT_CONVERTED) {
                it.status = Status::NotConverted;
                it.error = if it.error.is_empty() { n.trim().to_string() } else { format!("{}; {}", it.error, n.trim()) };
            } else if let Some(n) = l.strip_prefix(NOTE) {
                it.notes.push(n.trim().to_string());
            } else if l.starts_with("--") || l.eq_ignore_ascii_case("go") {
            } else {
                body.push(line);
            }
        }
        let s = body.join("\n").trim().trim_end_matches(';').trim().to_string();
        if !s.is_empty() {
            stmts.push(s);
        }
    }
    it.sql = stmts;
    if it.status == Status::NotConverted {
        return;
    }
    if it.sql.is_empty() {
        it.status = Status::NotConverted;
        it.error = "the converter wrote nothing for it".into();
    }
}

// ---------- views, routines, triggers, sequences ----------

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).expect("regex"))
}

/// The DDL without the source's database / schema in front of names (`shop`.`t` -> `t`, public.t -> t), and
/// MySQL's DEFINER / ALGORITHM / SQL SECURITY clauses (the definer user may not exist on the target).
pub fn strip_qualifiers(ddl: &str, source: &Schema) -> String {
    static DEFINER: OnceLock<Regex> = OnceLock::new();
    static ALGO: OnceLock<Regex> = OnceLock::new();
    static SECURITY: OnceLock<Regex> = OnceLock::new();
    let mut s = ddl.to_string();
    let from = source.kind();
    let sd = dialect(from);
    let quals: Vec<String> = match from.family() {
        Kind::Mysql => source.place.db.iter().cloned().collect(),
        _ => source.place.schema.iter().cloned().collect(),
    };
    for q in quals {
        s = s.replace(&format!("{}.", sd.q(&q)), "");
        // a bare name: only where a name starts (not inside another one, not in a string)
        if let Ok(r) = Regex::new(&format!(r#"(^|[^\w."'`\]])({})\.([\w"`\[])"#, regex::escape(&q))) {
            s = r.replace_all(&s, "$1$3").into_owned();
        }
    }
    if from.family() == Kind::Mysql {
        s = re(&DEFINER, r"(?i)\bDEFINER\s*=\s*(`[^`]*`|'[^']*'|[^\s@]+)@(`[^`]*`|'[^']*'|\S+)\s*").replace_all(&s, "").into_owned();
        s = re(&ALGO, r"(?i)\bALGORITHM\s*=\s*\w+\s*").replace_all(&s, "").into_owned();
        s = re(&SECURITY, r"(?i)\bSQL\s+SECURITY\s+(DEFINER|INVOKER)\s*").replace_all(&s, "").into_owned();
    }
    s
}

/// A view, routine, trigger or sequence written for the target: as it is within one engine family, converted
/// with convert.rs across families (routines and triggers are not converted: their bodies are code of the source
/// engine).
pub fn object_item(o: &Obj, source: &Schema, to: Kind, target: &Place) -> Item {
    let from = source.kind();
    let mut it = Item::new(&o.kind, &o.name, &o.ctx.table.clone().unwrap_or_default());
    it.original = o.ddl.trim().to_string();
    let ddl = strip_qualifiers(&o.ddl, source);
    let _ = target;
    if from.family() == to.family() {
        // within a family the DDL runs as it is (TiDB has no routines or triggers: the target says so)
        let ddl = ddl.trim().trim_end_matches(';').trim().to_string();
        it.sql = if o.kind == "view" || o.kind == "sequence" || from.family() != Kind::Mysql { split_plain(&ddl, from) } else { vec![ddl] };
        if it.sql.is_empty() {
            it.status = Status::NotConverted;
            it.error = "its DDL could not be read".into();
        }
        return it;
    }
    match o.kind.as_str() {
        "procedure" | "function" | "trigger" => {
            it.status = Status::NotConverted;
            it.error = format!("the body of a {} is code of {}: write it for {} by hand", o.kind, from.label(), to.label());
            it
        }
        "sequence" if matches!(to.family(), Kind::Mysql | Kind::Sqlite) || to == Kind::Clickhouse => {
            it.status = Status::NotConverted;
            it.error = format!("{} has no sequences (use an auto-increment column)", to.label());
            it
        }
        _ => {
            let conv = convert::convert(&ddl, from, to);
            apply_conversion(&mut it, &conv);
            // a view of PostgreSQL / SQL Server is re-created with CREATE OR REPLACE: plain CREATE on the target
            it
        }
    }
}

/// The statements of a DDL text (a view or sequence can come as several).
fn split_plain(ddl: &str, kind: Kind) -> Vec<String> {
    let parts: Vec<String> = split_sql(ddl, kind.split_dialect(), kind.family() == Kind::Mssql).into_iter().map(|p| p.sql.trim().trim_end_matches(';').trim().to_string()).filter(|s| !s.is_empty() && !s.lines().all(|l| l.trim().is_empty() || l.trim().starts_with("--"))).collect();
    if parts.is_empty() && !ddl.trim().is_empty() {
        return vec![ddl.trim().to_string()];
    }
    parts
}

/// The order objects are created in: sequences, views, functions, procedures, triggers.
pub fn kind_order(kind: &str) -> usize {
    match kind {
        "sequence" => 0,
        "index" => 1,
        "foreign key" => 2,
        "check" => 3,
        "view" => 4,
        "function" => 5,
        "procedure" => 6,
        "trigger" => 7,
        _ => 8,
    }
}
