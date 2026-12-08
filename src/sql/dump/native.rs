//! The native dump: a plain SQL script written through our own clients, no tools needed. One snapshot transaction
//! on a client of its own; the schema in dependency order (schemas, types, sequences, tables without their foreign
//! keys, routines, views ordered by what they use), then the rows as batched multi-row INSERTs streamed from the
//! server, then sequence values, foreign keys and triggers. Comment lines `-- nx:...` mark what each statement
//! belongs to, so a restore can preview the script and pick tables (restore.rs).
use super::super::client::{Client, Ev};
use super::super::dialect::Dialect;
use super::*;
use regex::Regex;
use serde_json::{json, Value as J};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// What a native dump contains.
#[derive(Debug, Clone)]
pub struct DumpOpts {
    /// both | schema | data
    pub content: String,
    /// table keys ("schema.table" with schemas, else "table"); empty: all
    pub tables: Vec<String>,
    /// PostgreSQL / SQL Server / DuckDB schemas; empty: all but the system ones
    pub schemas: Vec<String>,
    /// rows per INSERT
    pub batch_rows: usize,
}

impl Default for DumpOpts {
    fn default() -> Self {
        DumpOpts { content: "both".into(), tables: Vec::new(), schemas: Vec::new(), batch_rows: 500 }
    }
}

/// One statement of the catalog with what it belongs to.
#[derive(Debug, Clone, Default)]
pub struct Obj {
    /// setup | schema | extension | type | sequence | owned | routine | view | refresh | setval | fk | trigger
    pub type_: &'static str,
    pub key: String,
    /// the table it belongs to (triggers, foreign keys, sequence ownership, identity values)
    pub table: Option<String>,
    /// foreign keys: the table they point to
    pub refs: Option<String>,
    pub sql: Vec<String>,
    /// MySQL routines and triggers: written between DELIMITER ;; lines
    pub block: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TableDef {
    pub key: String,
    pub qname: String,
    /// the columns rows are written for (no generated ones)
    pub columns: Vec<String>,
    pub create: Vec<String>,
    pub fks: Vec<Obj>,
    /// tables it points to
    pub deps: Vec<String>,
    /// PostgreSQL identity / SQL Server identity columns
    pub identity: bool,
    /// statements after its rows (identity values)
    pub after_data: Vec<String>,
    /// estimated rows
    pub rows: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub setup: Vec<String>,
    pub teardown: Vec<String>,
    pub pre: Vec<Obj>,
    pub tables: Vec<TableDef>,
    pub post_tables: Vec<Obj>,
    pub routines: Vec<Obj>,
    pub views: Vec<Obj>,
    pub post_data: Vec<Obj>,
    pub triggers: Vec<Obj>,
    pub notes: Vec<String>,
}

/// Where the dump writes: the single file, or one file per part (a folder, a tar archive).
pub trait Parts {
    /// Starts the next part (nothing to do for a single file).
    fn next(&mut self, name: &str) -> Res<()>;
    fn w(&mut self) -> &mut dyn Write;
    /// Closes everything; the SHA-256 of the file written (None for a folder: it has its SHA256SUMS).
    fn finish(&mut self) -> Res<Option<String>>;
}

/// What a dump wrote.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub tables: Vec<(String, u64)>,
    pub objects: HashMap<String, usize>,
    pub notes: Vec<String>,
}

fn io(e: std::io::Error) -> SqlError {
    SqlError::bad(format!("Cannot write the backup: {e}"))
}

pub fn supported(kind: Kind) -> bool {
    matches!(kind.family(), Kind::Mysql | Kind::Postgres | Kind::Sqlite | Kind::Mssql) || kind == Kind::Duckdb
}

// ---------- quoting and literals per dialect ----------

/// The quoted name of an identifier in the script.
pub fn qi(kind: Kind, name: &str) -> String {
    match kind.family() {
        Kind::Mysql => format!("`{}`", name.replace('`', "``")),
        Kind::Mssql => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A string literal.
pub fn qs(kind: Kind, text: &str) -> String {
    match kind.family() {
        Kind::Mysql => {
            let mut s = String::with_capacity(text.len() + 2);
            s.push('\'');
            for ch in text.chars() {
                match ch {
                    '\\' => s.push_str("\\\\"),
                    '\'' => s.push_str("''"),
                    '\0' => s.push_str("\\0"),
                    '\u{1a}' => s.push_str("\\Z"),
                    c => s.push(c),
                }
            }
            s.push('\'');
            s
        }
        Kind::Mssql => format!("N'{}'", text.replace('\'', "''")),
        _ => format!("'{}'", text.replace('\'', "''")),
    }
}

fn numeric(text: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$").expect("regex")).is_match(text)
}

/// A value as a literal of the script's dialect. `col` tells numbers kept as text (decimals) from strings.
pub fn lit(kind: Kind, v: &Value, col: Option<&Col>) -> String {
    let fam = kind.family();
    let duck = kind == Kind::Duckdb;
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match fam {
            Kind::Postgres => if *b { "TRUE" } else { "FALSE" }.into(),
            _ if duck => if *b { "TRUE" } else { "FALSE" }.into(),
            _ => if *b { "1" } else { "0" }.into(),
        },
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => {
            let t = float_text(*f);
            if t.contains(['.', 'e', 'E']) || f.abs() < 1e15 { t } else { format!("{f:e}") }
        }
        Value::Float(f) => {
            let word = if f.is_nan() { "NaN" } else if *f > 0.0 { "Infinity" } else { "-Infinity" };
            match fam {
                Kind::Postgres => format!("'{word}'"),
                _ if duck => format!("'{word}'::DOUBLE"),
                Kind::Sqlite if !f.is_nan() => if *f > 0.0 { "9e999".into() } else { "-9e999".into() },
                _ => "NULL".into(),
            }
        }
        Value::Text(s) | Value::Cut { text: s, .. } => {
            if col.is_some_and(|c| c.cat == Cat::Num) && numeric(s) {
                return s.clone();
            }
            qs(kind, s)
        }
        Value::Bin { bytes, .. } => {
            let h = hex(bytes);
            match fam {
                Kind::Postgres => format!("'\\x{h}'::bytea"),
                Kind::Mssql => format!("0x{h}"),
                _ if duck => format!("'{}'::BLOB", bytes.iter().map(|b| format!("\\x{b:02X}")).collect::<String>()),
                _ => format!("X'{h}'"),
            }
        }
    }
}

// ---------- ordering ----------

/// A stable topological order: an item comes after the items it depends on (when they are in the list); cycles
/// keep their original order.
pub fn topo(keys: &[String], deps: &[Vec<String>]) -> Vec<usize> {
    let index: HashMap<&str, usize> = keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    let mut done = vec![false; keys.len()];
    let mut out = Vec::with_capacity(keys.len());
    loop {
        let mut progressed = false;
        for i in 0..keys.len() {
            if done[i] {
                continue;
            }
            let ready = deps[i].iter().all(|d| index.get(d.as_str()).map(|j| *j == i || done[*j]).unwrap_or(true));
            if ready {
                done[i] = true;
                out.push(i);
                progressed = true;
            }
        }
        if out.len() == keys.len() {
            return out;
        }
        if !progressed {
            // a cycle: the first one left goes next
            if let Some(i) = (0..keys.len()).find(|i| !done[*i]) {
                done[i] = true;
                out.push(i);
            }
        }
    }
}

/// The names (last part of the key) of `others` that a text mentions as a word.
pub fn mentions(text: &str, others: &[String], own: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    others
        .iter()
        .filter(|k| k.as_str() != own)
        .filter(|k| {
            let name = k.rsplit('.').next().unwrap_or(k).to_lowercase();
            if name.is_empty() {
                return false;
            }
            let b = lower.as_bytes();
            let mut from = 0;
            while let Some(p) = lower[from..].find(&name) {
                let at = from + p;
                let end = at + name.len();
                let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
                let before_ok = at == 0 || !word(b[at - 1]);
                let after_ok = end >= b.len() || !word(b[end]);
                if before_ok && after_ok {
                    return true;
                }
                from = end;
            }
            false
        })
        .cloned()
        .collect()
}

/// A file name part for a table.
pub fn safe_name(key: &str) -> String {
    let s: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect();
    s.chars().take(60).collect()
}

// ---------- snapshot ----------

/// Starts the consistent snapshot every read of the dump happens in.
pub fn begin_snapshot(c: &Client, kind: Kind, log: &mut dyn FnMut(&str)) -> Res<()> {
    match kind.family() {
        Kind::Mysql => {
            c.exec("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ", &[])?;
            c.exec("SET time_zone = '+00:00'", &[])?;
            c.exec("START TRANSACTION WITH CONSISTENT SNAPSHOT", &[])?;
            log("Snapshot: START TRANSACTION WITH CONSISTENT SNAPSHOT (REPEATABLE READ; tables that are not InnoDB are read as they are).\n");
        }
        Kind::Postgres if kind == Kind::Cockroach => {
            c.exec("BEGIN", &[])?;
            log("Snapshot: one SERIALIZABLE transaction.\n");
        }
        Kind::Postgres => {
            c.exec("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", &[])?;
            let snap = c.exec("SELECT pg_export_snapshot()", &[]).ok().map(|r| r.text(0, 0)).unwrap_or_default();
            // fully qualified names everywhere (pg_get_*def follow the search path)
            c.exec("SELECT pg_catalog.set_config('search_path', '', true)", &[])?;
            log(&format!("Snapshot: REPEATABLE READ READ ONLY{}.\n", if snap.is_empty() { String::new() } else { format!(" (snapshot {snap})") }));
        }
        Kind::Sqlite => {
            c.exec("BEGIN", &[])?;
            c.exec("SELECT count(*) FROM sqlite_master", &[])?;
            log("Snapshot: one read transaction.\n");
        }
        Kind::Mssql => {
            let on = c.exec("SELECT snapshot_isolation_state FROM sys.databases WHERE name = DB_NAME()", &[]).ok().map(|r| r.text(0, 0) == "1").unwrap_or(false);
            if on {
                c.exec("SET TRANSACTION ISOLATION LEVEL SNAPSHOT", &[])?;
                c.exec("BEGIN TRANSACTION", &[])?;
                log("Snapshot: SNAPSHOT isolation.\n");
            } else {
                log("Note: snapshot isolation is off for this database (ALTER DATABASE ... SET ALLOW_SNAPSHOT_ISOLATION ON), so the dump is not one consistent snapshot: tables are read one after the other.\n");
            }
        }
        _ => {
            c.exec("BEGIN TRANSACTION", &[])?;
            log("Snapshot: one transaction.\n");
        }
    }
    Ok(())
}

// ---------- the catalogs ----------

fn selected(opts: &DumpOpts, key: &str) -> bool {
    opts.tables.is_empty() || opts.tables.iter().any(|t| t == key)
}

fn ctx(db: &str, schema: Option<&str>, name: &str, kind: &str) -> Ctx {
    Ctx { db: Some(db.to_string()).filter(|d| !d.is_empty()), schema: schema.map(String::from), name: Some(name.to_string()), kind: Some(kind.to_string()), ..Default::default() }
}

fn strip_semicolon(s: &str) -> String {
    s.trim().trim_end_matches(';').trim_end().to_string()
}

/// MySQL: DEFINER=`user`@`host` clauses (a restore by another user would need SUPER).
pub fn strip_definer(sql: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"(?i)\s*\bDEFINER\s*=\s*(?:`(?:[^`]|``)*`|'(?:[^']|'')*'|[^\s@]+)@(?:`(?:[^`]|``)*`|'(?:[^']|'')*'|[^\s]+)").expect("regex"));
    r.replace_all(sql, "").into_owned()
}

/// MySQL SHOW CREATE TABLE without its foreign keys: (CREATE TABLE, [(constraint clause, referenced table)]).
pub fn split_mysql_fks(ddl: &str) -> (String, Vec<(String, String)>) {
    static R: OnceLock<Regex> = OnceLock::new();
    let refs = R.get_or_init(|| Regex::new(r"(?i)\bREFERENCES\s+((?:`(?:[^`]|``)+`\.)?`(?:[^`]|``)+`)").expect("regex"));
    let mut kept: Vec<String> = Vec::new();
    let mut fks = Vec::new();
    for line in ddl.lines() {
        let t = line.trim();
        if t.to_ascii_uppercase().starts_with("CONSTRAINT ") && t.to_ascii_uppercase().contains(" FOREIGN KEY ") {
            let clause = t.trim_end_matches(',').to_string();
            let target = refs.captures(&clause).map(|c| c[1].to_string()).unwrap_or_default();
            fks.push((clause, target));
            continue;
        }
        if t.starts_with(')') {
            if let Some(last) = kept.last_mut() {
                let trimmed = last.trim_end().trim_end_matches(',').to_string();
                *last = trimmed;
            }
        }
        kept.push(line.to_string());
    }
    (kept.join("\n"), fks)
}

/// `db`.`name` or `name` -> name (None for another database).
fn mysql_ref(db: &str, quoted: &str) -> Option<String> {
    let unq = |s: &str| s.trim_matches('`').replace("``", "`");
    match quoted.split_once("`.`") {
        Some((d, n)) => (unq(&format!("{d}`")) == db).then(|| unq(&format!("`{n}"))),
        None => Some(unq(quoted)),
    }
}

fn load_mysql(c: &Client, d: &dyn Dialect, kind: Kind, db: &str, opts: &DumpOpts, log: &mut dyn FnMut(&str)) -> Res<Catalog> {
    let mut cat = Catalog {
        setup: vec!["SET NAMES utf8mb4".into(), "SET FOREIGN_KEY_CHECKS = 0".into(), "SET UNIQUE_CHECKS = 0".into(), "SET SQL_MODE = 'NO_AUTO_VALUE_ON_ZERO'".into(), "SET time_zone = '+00:00'".into()],
        teardown: vec!["SET FOREIGN_KEY_CHECKS = 1".into(), "SET UNIQUE_CHECKS = 1".into()],
        ..Default::default()
    };
    let objs = d.objects(c, &Ctx::db(Some(db)))?;
    let qualifier = format!("{}.", qi(kind, db));
    let local = |sql: &str| strip_definer(sql).replace(&qualifier, "");
    let cols = c.exec("SELECT TABLE_NAME, COLUMN_NAME, EXTRA FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION", &[Value::Text(db.into())])?;
    let mut columns: HashMap<String, Vec<String>> = HashMap::new();
    for i in 0..cols.rows.len() {
        let extra = cols.text(i, 2).to_ascii_uppercase();
        let generated = extra.contains("VIRTUAL") || extra.contains("STORED") || extra.contains("PERSISTENT");
        if !generated {
            columns.entry(cols.text(i, 0)).or_default().push(cols.text(i, 1));
        }
    }
    for t in objs.tables.unwrap_or_default() {
        if !selected(opts, &t.name) {
            continue;
        }
        let ddl = d.ddl(c, &ctx(db, None, &t.name, "table"))?;
        let (create, fks) = split_mysql_fks(&strip_semicolon(&ddl));
        let qname = qi(kind, &t.name);
        let mut def = TableDef { key: t.name.clone(), qname: qname.clone(), columns: columns.remove(&t.name).unwrap_or_default(), create: vec![create], rows: t.rows, ..Default::default() };
        for (clause, target) in fks {
            let target = mysql_ref(db, &target);
            if let Some(r) = &target {
                if r != &t.name {
                    def.deps.push(r.clone());
                }
            }
            def.fks.push(Obj { type_: "fk", key: t.name.clone(), table: Some(t.name.clone()), refs: target, sql: vec![format!("ALTER TABLE {qname} ADD {}", clause.replace(&qualifier, ""))], ..Default::default() });
        }
        cat.tables.push(def);
    }
    for (group, kind_name) in [(objs.procedures.unwrap_or_default(), "procedure"), (objs.functions.unwrap_or_default(), "function")] {
        for r in group {
            match d.ddl(c, &ctx(db, None, &r.name, kind_name)) {
                Ok(sql) => cat.routines.push(Obj { type_: "routine", key: r.name.clone(), sql: vec![local(&strip_semicolon(&sql))], block: true, ..Default::default() }),
                Err(e) => {
                    log(&format!("Skipped {kind_name} {}: {}\n", r.name, e.message));
                    cat.notes.push(format!("{kind_name} {} was not dumped: {}", r.name, e.message));
                }
            }
        }
    }
    for v in objs.views.unwrap_or_default() {
        let sql = d.ddl(c, &ctx(db, None, &v.name, "view"))?;
        cat.views.push(Obj { type_: "view", key: v.name.clone(), sql: vec![local(&strip_semicolon(&sql))], ..Default::default() });
    }
    for t in objs.triggers.unwrap_or_default() {
        let table = t.table.clone().unwrap_or_default();
        if !selected(opts, &table) {
            continue;
        }
        match d.ddl(c, &ctx(db, None, &t.name, "trigger")) {
            Ok(sql) => cat.triggers.push(Obj { type_: "trigger", key: t.name.clone(), table: Some(table), sql: vec![local(&strip_semicolon(&sql))], block: true, ..Default::default() }),
            Err(e) => log(&format!("Skipped trigger {}: {}\n", t.name, e.message)),
        }
    }
    Ok(cat)
}

fn pg_q(s: &str, n: &str) -> String {
    format!("{}.{}", qi(Kind::Postgres, s), qi(Kind::Postgres, n))
}

fn load_postgres(c: &Client, d: &dyn Dialect, kind: Kind, db: &str, opts: &DumpOpts, log: &mut dyn FnMut(&str)) -> Res<Catalog> {
    let cockroach = kind == Kind::Cockroach;
    let mut cat = Catalog { setup: vec!["SET client_encoding = 'UTF8'".into(), "SET standard_conforming_strings = on".into()], ..Default::default() };
    if !cockroach {
        cat.setup.extend(["SET statement_timeout = 0".to_string(), "SELECT pg_catalog.set_config('search_path', '', false)".into(), "SET check_function_bodies = false".into(), "SET client_min_messages = warning".into()]);
    }
    let t = |v: &str| Value::Text(v.to_string());
    let schemas: Vec<String> = d.schemas(c)?.into_iter().filter(|s| !s.system && !s.name.starts_with("pg_") && s.name != "crdb_internal").map(|s| s.name).filter(|s| opts.schemas.is_empty() || opts.schemas.contains(s)).collect();
    for s in &schemas {
        if s != "public" {
            cat.pre.push(Obj { type_: "schema", key: s.clone(), sql: vec![format!("CREATE SCHEMA IF NOT EXISTS {}", qi(kind, s))], ..Default::default() });
        }
    }
    // what extensions own is made by CREATE EXTENSION
    let mut ext_owned: HashSet<String> = HashSet::new();
    if !cockroach {
        if let Ok(r) = c.exec("SELECT e.extname, n.nspname FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace WHERE e.extname <> 'plpgsql' ORDER BY e.extname", &[]) {
            for i in 0..r.rows.len() {
                cat.pre.push(Obj { type_: "extension", key: r.text(i, 0), sql: vec![format!("CREATE EXTENSION IF NOT EXISTS {} WITH SCHEMA {}", qi(kind, &r.text(i, 0)), qi(kind, &r.text(i, 1)))], ..Default::default() });
            }
        }
        if let Ok(r) = c.exec("SELECT objid::text FROM pg_depend WHERE deptype = 'e'", &[]) {
            ext_owned = r.first_column().into_iter().collect();
        }
    }
    for s in &schemas {
        let sp = [t(s)];
        if !cockroach {
            let enums = c.exec("SELECT t.oid::text, t.typname, string_agg(quote_literal(e.enumlabel), ', ' ORDER BY e.enumsortorder) FROM pg_type t JOIN pg_enum e ON e.enumtypid = t.oid JOIN pg_namespace n ON n.oid = t.typnamespace WHERE n.nspname = $1 GROUP BY t.oid, t.typname ORDER BY t.typname", &sp)?;
            for i in 0..enums.rows.len() {
                if ext_owned.contains(&enums.text(i, 0)) {
                    continue;
                }
                cat.pre.push(Obj { type_: "type", key: format!("{s}.{}", enums.text(i, 1)), sql: vec![format!("CREATE TYPE {} AS ENUM ({})", pg_q(s, &enums.text(i, 1)), enums.text(i, 2))], ..Default::default() });
            }
            let comps = c.exec("SELECT t.oid::text, t.typname, string_agg(quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod), ', ' ORDER BY a.attnum) FROM pg_type t JOIN pg_class cl ON cl.oid = t.typrelid JOIN pg_attribute a ON a.attrelid = cl.oid AND a.attnum > 0 AND NOT a.attisdropped JOIN pg_namespace n ON n.oid = t.typnamespace WHERE t.typtype = 'c' AND cl.relkind = 'c' AND n.nspname = $1 GROUP BY t.oid, t.typname ORDER BY t.typname", &sp)?;
            for i in 0..comps.rows.len() {
                if ext_owned.contains(&comps.text(i, 0)) {
                    continue;
                }
                cat.pre.push(Obj { type_: "type", key: format!("{s}.{}", comps.text(i, 1)), sql: vec![format!("CREATE TYPE {} AS ({})", pg_q(s, &comps.text(i, 1)), comps.text(i, 2))], ..Default::default() });
            }
            let doms = c.exec("SELECT t.oid::text, t.typname, format_type(t.typbasetype, t.typtypmod), t.typnotnull, t.typdefault, (SELECT string_agg(pg_get_constraintdef(k.oid, true), ' ') FROM pg_constraint k WHERE k.contypid = t.oid) FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE t.typtype = 'd' AND n.nspname = $1 ORDER BY t.typname", &sp)?;
            for i in 0..doms.rows.len() {
                if ext_owned.contains(&doms.text(i, 0)) {
                    continue;
                }
                let mut sql = format!("CREATE DOMAIN {} AS {}", pg_q(s, &doms.text(i, 1)), doms.text(i, 2));
                if let Some(def) = doms.opt(i, 4) {
                    sql.push_str(&format!(" DEFAULT {def}"));
                }
                if doms.text(i, 3) == "true" {
                    sql.push_str(" NOT NULL");
                }
                if let Some(chk) = doms.opt(i, 5) {
                    sql.push_str(&format!(" {chk}"));
                }
                cat.pre.push(Obj { type_: "type", key: format!("{s}.{}", doms.text(i, 1)), sql: vec![sql], ..Default::default() });
            }
        }
        // sequences that are not the hidden ones of identity columns
        let seq_sql = if cockroach {
            "SELECT c.oid::text, c.relname, 'bigint', s.start_value::text, s.increment_by::text, s.min_value::text, s.max_value::text, s.cache_size::text, s.cycle::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_sequences s ON s.schemaname = n.nspname AND s.sequencename = c.relname WHERE c.relkind = 'S' AND n.nspname = $1"
        } else {
            "SELECT c.oid::text, c.relname, format_type(s.seqtypid, NULL), s.seqstart::text, s.seqincrement::text, s.seqmin::text, s.seqmax::text, s.seqcache::text, s.seqcycle::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_sequence s ON s.seqrelid = c.oid WHERE c.relkind = 'S' AND n.nspname = $1 AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'i') ORDER BY c.relname"
        };
        let seqs = c.exec(seq_sql, &sp)?;
        for i in 0..seqs.rows.len() {
            if ext_owned.contains(&seqs.text(i, 0)) {
                continue;
            }
            let name = seqs.text(i, 1);
            let q = pg_q(s, &name);
            let mut sql = format!("CREATE SEQUENCE {q} AS {} START WITH {} INCREMENT BY {} MINVALUE {} MAXVALUE {} CACHE {}", seqs.text(i, 2), seqs.text(i, 3), seqs.text(i, 4), seqs.text(i, 5), seqs.text(i, 6), seqs.text(i, 7));
            if seqs.text(i, 8) == "true" {
                sql.push_str(" CYCLE");
            }
            if cockroach {
                sql = sql.replace(" AS bigint", "");
            }
            let key = format!("{s}.{name}");
            cat.pre.push(Obj { type_: "sequence", key: key.clone(), sql: vec![sql], ..Default::default() });
            if let Ok(v) = c.exec(&format!("SELECT last_value::text, is_called::text FROM {q}"), &[]) {
                if let Some(last) = v.opt(0, 0) {
                    cat.post_data.push(Obj { type_: "setval", key: key.clone(), sql: vec![format!("SELECT pg_catalog.setval({}, {last}, {})", qs(kind, &q), v.text(0, 1) == "true")], ..Default::default() });
                }
            }
            if !cockroach {
                let own = c.exec("SELECT tn.nspname, tc.relname, a.attname FROM pg_depend d JOIN pg_class tc ON tc.oid = d.refobjid JOIN pg_namespace tn ON tn.oid = tc.relnamespace JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid WHERE d.objid = $1::oid AND d.deptype = 'a' AND d.classid = 'pg_class'::regclass", &[t(&seqs.text(i, 0))])?;
                if !own.rows.is_empty() {
                    let table = format!("{}.{}", own.text(0, 0), own.text(0, 1));
                    cat.post_tables.push(Obj { type_: "owned", key: key.clone(), table: Some(table), sql: vec![format!("ALTER SEQUENCE {q} OWNED BY {}.{}", pg_q(&own.text(0, 0), &own.text(0, 1)), qi(kind, &own.text(0, 2)))], ..Default::default() });
                }
            }
        }
        let objs = d.objects(c, &Ctx { db: Some(db.to_string()), schema: Some(s.clone()), ..Default::default() })?;
        for tb in objs.tables.unwrap_or_default() {
            let key = format!("{s}.{}", tb.name);
            if !selected(opts, &key) {
                continue;
            }
            if tb.info == "foreign" {
                log(&format!("Skipped the foreign table {key} (its data lives on another server).\n"));
                cat.notes.push(format!("foreign table {key} not dumped"));
                continue;
            }
            if tb.info == "partitioned" {
                log(&format!("Note: {key} is partitioned; it and its partitions are dumped as plain tables, each with its own rows.\n"));
            }
            match pg_table(c, d, kind, db, s, &tb.name) {
                Ok(mut def) => {
                    def.rows = tb.rows;
                    cat.tables.push(def);
                }
                Err(e) if cockroach => {
                    // the plain DDL of the dialect, with its foreign keys inside
                    log(&format!("{key}: {}; using the table's own DDL.\n", e.message));
                    let ddl = d.ddl(c, &ctx(db, Some(s), &tb.name, "table"))?;
                    let ti = d.table(c, &ctx(db, Some(s), &tb.name, "table"))?;
                    cat.tables.push(TableDef { key: key.clone(), qname: pg_q(s, &tb.name), columns: ti.columns.iter().filter(|c| c.generated.is_none()).map(|c| c.name.clone()).collect(), create: vec![strip_semicolon(&ddl)], deps: ti.foreign_keys.iter().map(|f| format!("{}.{}", f.ref_schema.clone().unwrap_or(s.clone()), f.ref_table)).collect(), rows: tb.rows, ..Default::default() });
                }
                Err(e) => return Err(e),
            }
        }
        for (group, label) in [(objs.functions.unwrap_or_default(), "function"), (objs.procedures.unwrap_or_default(), "procedure")] {
            for r in group {
                let Some(oid) = r.id.clone() else { continue };
                if ext_owned.contains(&oid) {
                    continue;
                }
                match c.exec("SELECT pg_get_functiondef($1::oid)", &[t(&oid)]) {
                    Ok(res) => cat.routines.push(Obj { type_: "routine", key: format!("{s}.{}", r.label.clone().unwrap_or(r.name.clone())), sql: vec![strip_semicolon(&res.text(0, 0))], ..Default::default() }),
                    Err(e) => log(&format!("Skipped {label} {s}.{}: {}\n", r.name, e.message)),
                }
            }
        }
        for v in objs.views.unwrap_or_default() {
            let q = pg_q(s, &v.name);
            let def = c.exec("SELECT pg_get_viewdef(to_regclass($1), true)", &[t(&q)])?.text(0, 0);
            let key = format!("{s}.{}", v.name);
            if v.info == "materialized" {
                cat.views.push(Obj { type_: "view", key: key.clone(), sql: vec![format!("CREATE MATERIALIZED VIEW {q} AS\n{}\nWITH NO DATA", strip_semicolon(&def))], ..Default::default() });
                cat.post_data.push(Obj { type_: "refresh", key, sql: vec![format!("REFRESH MATERIALIZED VIEW {q}")], ..Default::default() });
            } else {
                cat.views.push(Obj { type_: "view", key, sql: vec![format!("CREATE VIEW {q} AS\n{}", strip_semicolon(&def))], ..Default::default() });
            }
        }
        for tr in objs.triggers.unwrap_or_default() {
            let table = format!("{s}.{}", tr.table.clone().unwrap_or_default());
            if !selected(opts, &table) {
                continue;
            }
            let res = c.exec("SELECT pg_get_triggerdef(t.oid, true) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 AND c.relname = $2 AND t.tgname = $3 AND NOT t.tgisinternal", &[t(s), t(tr.table.as_deref().unwrap_or("")), t(&tr.name)])?;
            if !res.rows.is_empty() {
                cat.triggers.push(Obj { type_: "trigger", key: format!("{table}.{}", tr.name), table: Some(table), sql: vec![res.text(0, 0)], ..Default::default() });
            }
        }
    }
    Ok(cat)
}

/// A PostgreSQL table: CREATE TABLE with its own constraints (not the foreign keys), indexes, comments.
fn pg_table(c: &Client, d: &dyn Dialect, kind: Kind, db: &str, schema: &str, name: &str) -> Res<TableDef> {
    let q = pg_q(schema, name);
    let key = format!("{schema}.{name}");
    let t = |v: &str| Value::Text(v.to_string());
    let info = d.table(c, &ctx(db, Some(schema), name, "table"))?;
    // identity and generated columns as the catalog says (attidentity / attgenerated: '' when not)
    let ident = c.exec("SELECT a.attname, a.attidentity::text, a.attgenerated::text, pg_get_expr(d.adbin, d.adrelid) FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped", &[t(&q)])?;
    let flag = |name: &str, col: usize| (0..ident.rows.len()).find(|i| ident.text(*i, 0) == name).map(|i| ident.text(i, col).trim_matches('\0').to_string()).unwrap_or_default();
    let mut info = info;
    for col in info.columns.iter_mut() {
        let (id, gen) = (flag(&col.name, 1), flag(&col.name, 2));
        let expr = flag(&col.name, 3);
        col.auto_increment = id == "a" || id == "d";
        col.generated = (!gen.is_empty()).then(|| expr.clone());
        col.default = if col.auto_increment || !gen.is_empty() { String::new() } else { expr };
    }
    let always: HashSet<String> = info.columns.iter().filter(|c| flag(&c.name, 1) == "a").map(|c| c.name.clone()).collect();
    let mut lines: Vec<String> = info
        .columns
        .iter()
        .map(|col| {
            let what = match &col.generated {
                Some(g) => format!(" GENERATED ALWAYS AS ({g}) STORED"),
                None if col.auto_increment => format!(" GENERATED {} AS IDENTITY", if always.contains(&col.name) { "ALWAYS" } else { "BY DEFAULT" }),
                None if !col.default.is_empty() => format!(" DEFAULT {}", col.default),
                None => String::new(),
            };
            format!("{} {}{what}{}", qi(kind, &col.name), col.type_, if col.nullable { "" } else { " NOT NULL" })
        })
        .collect();
    let cons = c.exec("SELECT conname, pg_get_constraintdef(oid, true) FROM pg_constraint WHERE conrelid = to_regclass($1) AND contype IN ('p', 'u', 'c', 'x') ORDER BY array_position(ARRAY['p', 'u', 'c', 'x']::\"char\"[], contype), conname", &[t(&q)])?;
    for i in 0..cons.rows.len() {
        lines.push(format!("CONSTRAINT {} {}", qi(kind, &cons.text(i, 0)), cons.text(i, 1)));
    }
    let mut create = vec![format!("CREATE TABLE {q} (\n    {}\n)", lines.join(",\n    "))];
    for i in &info.indexes {
        if i.constraint.is_none() {
            if let Some(def) = &i.def {
                create.push(def.clone());
            }
        }
    }
    if !info.comment.is_empty() {
        create.push(format!("COMMENT ON TABLE {q} IS {}", qs(kind, &info.comment)));
    }
    for col in info.columns.iter().filter(|c| !c.comment.is_empty()) {
        create.push(format!("COMMENT ON COLUMN {q}.{} IS {}", qi(kind, &col.name), qs(kind, &col.comment)));
    }
    let fks = c.exec("SELECT c.conname, pg_get_constraintdef(c.oid, true), fn.nspname, fc.relname FROM pg_constraint c JOIN pg_class fc ON fc.oid = c.confrelid JOIN pg_namespace fn ON fn.oid = fc.relnamespace WHERE c.contype = 'f' AND c.conrelid = to_regclass($1) ORDER BY c.conname", &[t(&q)])?;
    let mut def = TableDef { key: key.clone(), qname: q.clone(), columns: info.columns.iter().filter(|c| c.generated.is_none()).map(|c| c.name.clone()).collect(), create, ..Default::default() };
    for i in 0..fks.rows.len() {
        let target = format!("{}.{}", fks.text(i, 2), fks.text(i, 3));
        if target != key {
            def.deps.push(target.clone());
        }
        def.fks.push(Obj { type_: "fk", key: format!("{key}.{}", fks.text(i, 0)), table: Some(key.clone()), refs: Some(target), sql: vec![format!("ALTER TABLE ONLY {q} ADD CONSTRAINT {} {}", qi(kind, &fks.text(i, 0)), fks.text(i, 1))], ..Default::default() });
    }
    // identity columns continue where they were
    for col in info.columns.iter().filter(|c| c.auto_increment) {
        def.identity = true;
        let seq = c.exec("SELECT pg_get_serial_sequence($1, $2)", &[t(&q), t(&col.name)])?.opt(0, 0);
        if let Some(seq) = seq {
            let v = c.exec(&format!("SELECT last_value::text, is_called::text FROM {seq}"), &[])?;
            if let Some(last) = v.opt(0, 0) {
                def.after_data.push(format!("SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence({}, {}), {last}, {})", qs(kind, &q), qs(kind, &col.name), v.text(0, 1) == "true"));
            }
        }
    }
    Ok(def)
}

fn load_sqlite(c: &Client, kind: Kind, opts: &DumpOpts) -> Res<Catalog> {
    let mut cat = Catalog { setup: vec!["PRAGMA foreign_keys = OFF".into()], ..Default::default() };
    let master = c.exec("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid", &[])?;
    let virtuals: Vec<String> = (0..master.rows.len()).filter(|i| master.text(*i, 0) == "table" && master.text(*i, 3).trim_start().to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE")).map(|i| master.text(i, 1)).collect();
    let shadow = |name: &str| virtuals.iter().any(|v| name.len() > v.len() + 1 && name.starts_with(&format!("{v}_")));
    let t = |v: &str| Value::Text(v.to_string());
    let mut indexes: HashMap<String, Vec<String>> = HashMap::new();
    for i in 0..master.rows.len() {
        if master.text(i, 0) == "index" {
            indexes.entry(master.text(i, 2)).or_default().push(master.text(i, 3));
        }
    }
    for i in 0..master.rows.len() {
        let (ty, name, table, sql) = (master.text(i, 0), master.text(i, 1), master.text(i, 2), master.text(i, 3));
        match ty.as_str() {
            "table" if !shadow(&name) && selected(opts, &name) => {
                let cols = c.exec("SELECT name, hidden FROM pragma_table_xinfo(?)", &[t(&name)])?;
                let deps = c.exec("SELECT DISTINCT \"table\" FROM pragma_foreign_key_list(?)", &[t(&name)])?.first_column().into_iter().filter(|d| *d != name).collect();
                let mut create = vec![sql.clone()];
                create.extend(indexes.remove(&name).unwrap_or_default());
                cat.tables.push(TableDef { key: name.clone(), qname: qi(kind, &name), columns: (0..cols.rows.len()).filter(|j| cols.text(*j, 1) == "0").map(|j| cols.text(j, 0)).collect(), create, deps, ..Default::default() });
            }
            "view" => cat.views.push(Obj { type_: "view", key: name.clone(), sql: vec![sql.clone()], ..Default::default() }),
            "trigger" if selected(opts, &table) => cat.triggers.push(Obj { type_: "trigger", key: name.clone(), table: Some(table.clone()), sql: vec![sql.clone()], ..Default::default() }),
            _ => {}
        }
    }
    // AUTOINCREMENT counters
    if c.exec("SELECT 1 FROM sqlite_master WHERE name = 'sqlite_sequence'", &[])?.rows.len() == 1 {
        let seq = c.exec("SELECT name, seq FROM sqlite_sequence", &[])?;
        for i in 0..seq.rows.len() {
            let name = seq.text(i, 0);
            if cat.tables.iter().any(|t| t.key == name) {
                cat.post_data.push(Obj {
                    type_: "setval",
                    key: name.clone(),
                    table: Some(name.clone()),
                    sql: vec![format!("DELETE FROM sqlite_sequence WHERE name = {}", qs(kind, &name)), format!("INSERT INTO sqlite_sequence (name, seq) VALUES ({}, {})", qs(kind, &name), seq.text(i, 1))],
                    ..Default::default()
                });
            }
        }
    }
    Ok(cat)
}

fn ms_q(s: &str, n: &str) -> String {
    format!("{}.{}", qi(Kind::Mssql, s), qi(Kind::Mssql, n))
}

/// A SQL Server type with its length / precision.
fn ms_type(name: &str, max_length: i64, precision: i64, scale: i64) -> String {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "varchar" | "char" | "varbinary" | "binary" => format!("{name}({})", if max_length < 0 { "max".into() } else { max_length.to_string() }),
        "nvarchar" | "nchar" => format!("{name}({})", if max_length < 0 { "max".into() } else { (max_length / 2).to_string() }),
        "decimal" | "numeric" => format!("{name}({precision}, {scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{name}({scale})"),
        _ => name.to_string(),
    }
}

fn load_mssql(c: &Client, kind: Kind, opts: &DumpOpts) -> Res<Catalog> {
    let mut cat = Catalog { setup: vec!["SET NOCOUNT ON".into()], ..Default::default() };
    let n = |i: &QResult, r: usize, col: usize| i.text(r, col).parse::<i64>().unwrap_or(0);
    let schemas = c.exec("SELECT name FROM sys.schemas WHERE schema_id > 4 AND schema_id < 16384 ORDER BY name", &[])?;
    for s in schemas.first_column() {
        if opts.schemas.is_empty() || opts.schemas.contains(&s) {
            cat.pre.push(Obj { type_: "schema", key: s.clone(), sql: vec![format!("IF SCHEMA_ID({}) IS NULL EXEC({})", qs(kind, &s), qs(kind, &format!("CREATE SCHEMA {}", qi(kind, &s))))], ..Default::default() });
        }
    }
    let want_schema = |s: &str| opts.schemas.is_empty() || opts.schemas.iter().any(|x| x == s);
    let seqs = c.exec("SELECT SCHEMA_NAME(schema_id), name, TYPE_NAME(user_type_id), CAST(start_value AS nvarchar(40)), CAST(increment AS nvarchar(40)), CAST(current_value AS nvarchar(40)), CAST(is_cycling AS int) FROM sys.sequences ORDER BY 1, 2", &[])?;
    for i in 0..seqs.rows.len() {
        let (s, name) = (seqs.text(i, 0), seqs.text(i, 1));
        if !want_schema(&s) {
            continue;
        }
        let q = ms_q(&s, &name);
        cat.pre.push(Obj { type_: "sequence", key: format!("{s}.{name}"), sql: vec![format!("CREATE SEQUENCE {q} AS {} START WITH {} INCREMENT BY {}{}", seqs.text(i, 2), seqs.text(i, 3), seqs.text(i, 4), if seqs.text(i, 6) == "1" { " CYCLE" } else { "" })], ..Default::default() });
        let next = n(&seqs, i, 5) + n(&seqs, i, 4);
        cat.post_data.push(Obj { type_: "setval", key: format!("{s}.{name}"), sql: vec![format!("ALTER SEQUENCE {q} RESTART WITH {next}")], ..Default::default() });
    }
    let tables = c.exec("SELECT s.name, t.name FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id WHERE t.is_ms_shipped = 0 ORDER BY s.name, t.name", &[])?;
    for ti in 0..tables.rows.len() {
        let (s, name) = (tables.text(ti, 0), tables.text(ti, 1));
        let key = format!("{s}.{name}");
        if !want_schema(&s) || !selected(opts, &key) {
            continue;
        }
        let q = ms_q(&s, &name);
        let obj = qs(kind, &q);
        let cols = c.exec(&format!("SELECT c.name, TYPE_NAME(c.user_type_id), CAST(c.max_length AS int), CAST(c.precision AS int), CAST(c.scale AS int), CAST(c.is_nullable AS int), CAST(c.is_identity AS int), CAST(ic.seed_value AS nvarchar(40)), CAST(ic.increment_value AS nvarchar(40)), cc.definition, CAST(cc.is_persisted AS int), dc.definition, CAST(c.system_type_id AS int) FROM sys.columns c LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id LEFT JOIN sys.default_constraints dc ON dc.parent_object_id = c.object_id AND dc.parent_column_id = c.column_id WHERE c.object_id = OBJECT_ID({obj}) ORDER BY c.column_id"), &[])?;
        let mut lines = Vec::new();
        let mut insert_cols = Vec::new();
        let mut identity = false;
        for i in 0..cols.rows.len() {
            let cname = cols.text(i, 0);
            if let Some(expr) = cols.opt(i, 9) {
                lines.push(format!("{} AS {expr}{}", qi(kind, &cname), if cols.text(i, 10) == "1" { " PERSISTED" } else { "" }));
                continue;
            }
            let mut l = format!("{} {}", qi(kind, &cname), ms_type(&cols.text(i, 1), n(&cols, i, 2), n(&cols, i, 3), n(&cols, i, 4)));
            if cols.text(i, 6) == "1" {
                identity = true;
                l.push_str(&format!(" IDENTITY({}, {})", cols.text(i, 7), cols.text(i, 8)));
            }
            l.push_str(if cols.text(i, 5) == "1" { " NULL" } else { " NOT NULL" });
            if let Some(def) = cols.opt(i, 11) {
                l.push_str(&format!(" DEFAULT {def}"));
            }
            lines.push(l);
            if cols.text(i, 12) != "189" {
                insert_cols.push(cname);
            }
        }
        let idx = c.exec(&format!("SELECT i.name, CAST(i.is_primary_key AS int), CAST(i.is_unique_constraint AS int), CAST(i.is_unique AS int), i.type_desc, STRING_AGG(QUOTENAME(c.name) + CASE WHEN ic.is_descending_key = 1 THEN ' DESC' ELSE '' END, ', ') WITHIN GROUP (ORDER BY ic.key_ordinal) FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id WHERE i.object_id = OBJECT_ID({obj}) AND ic.key_ordinal > 0 AND i.name IS NOT NULL GROUP BY i.name, i.is_primary_key, i.is_unique_constraint, i.is_unique, i.type_desc ORDER BY i.name"), &[])?;
        let mut extra = Vec::new();
        for i in 0..idx.rows.len() {
            let clustered = idx.text(i, 4).to_ascii_uppercase().replace('_', " ");
            if idx.text(i, 1) == "1" {
                lines.push(format!("CONSTRAINT {} PRIMARY KEY {clustered} ({})", qi(kind, &idx.text(i, 0)), idx.text(i, 5)));
            } else if idx.text(i, 2) == "1" {
                lines.push(format!("CONSTRAINT {} UNIQUE {clustered} ({})", qi(kind, &idx.text(i, 0)), idx.text(i, 5)));
            } else {
                extra.push(format!("CREATE {}{clustered} INDEX {} ON {q} ({})", if idx.text(i, 3) == "1" { "UNIQUE " } else { "" }, qi(kind, &idx.text(i, 0)), idx.text(i, 5)));
            }
        }
        let checks = c.exec(&format!("SELECT name, definition FROM sys.check_constraints WHERE parent_object_id = OBJECT_ID({obj}) ORDER BY name"), &[])?;
        for i in 0..checks.rows.len() {
            lines.push(format!("CONSTRAINT {} CHECK {}", qi(kind, &checks.text(i, 0)), checks.text(i, 1)));
        }
        let mut create = vec![format!("CREATE TABLE {q} (\n    {}\n)", lines.join(",\n    "))];
        create.extend(extra);
        let mut def = TableDef { key: key.clone(), qname: q.clone(), columns: insert_cols, create, identity, ..Default::default() };
        let fks = c.exec(&format!("SELECT f.name, OBJECT_SCHEMA_NAME(f.referenced_object_id), OBJECT_NAME(f.referenced_object_id), STRING_AGG(QUOTENAME(pc.name), ', ') WITHIN GROUP (ORDER BY fc.constraint_column_id), STRING_AGG(QUOTENAME(rc.name), ', ') WITHIN GROUP (ORDER BY fc.constraint_column_id), f.delete_referential_action_desc, f.update_referential_action_desc FROM sys.foreign_keys f JOIN sys.foreign_key_columns fc ON fc.constraint_object_id = f.object_id JOIN sys.columns pc ON pc.object_id = fc.parent_object_id AND pc.column_id = fc.parent_column_id JOIN sys.columns rc ON rc.object_id = fc.referenced_object_id AND rc.column_id = fc.referenced_column_id WHERE f.parent_object_id = OBJECT_ID({obj}) GROUP BY f.name, f.referenced_object_id, f.delete_referential_action_desc, f.update_referential_action_desc ORDER BY f.name"), &[])?;
        for i in 0..fks.rows.len() {
            let target = format!("{}.{}", fks.text(i, 1), fks.text(i, 2));
            if target != key {
                def.deps.push(target.clone());
            }
            let act = |a: String| a.replace('_', " ");
            def.fks.push(Obj {
                type_: "fk",
                key: format!("{key}.{}", fks.text(i, 0)),
                table: Some(key.clone()),
                refs: Some(target),
                sql: vec![format!("ALTER TABLE {q} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {} ON UPDATE {}", qi(kind, &fks.text(i, 0)), fks.text(i, 3), ms_q(&fks.text(i, 1), &fks.text(i, 2)), fks.text(i, 4), act(fks.text(i, 5)), act(fks.text(i, 6)))],
                ..Default::default()
            });
        }
        cat.tables.push(def);
    }
    let modules = c.exec("SELECT OBJECT_SCHEMA_NAME(o.object_id), o.name, RTRIM(o.type), m.definition, OBJECT_SCHEMA_NAME(o.parent_object_id), OBJECT_NAME(o.parent_object_id) FROM sys.sql_modules m JOIN sys.objects o ON o.object_id = m.object_id WHERE o.is_ms_shipped = 0 ORDER BY o.create_date", &[])?;
    for i in 0..modules.rows.len() {
        let (s, name, ty, sql) = (modules.text(i, 0), modules.text(i, 1), modules.text(i, 2), modules.text(i, 3).trim().to_string());
        if !want_schema(&s) {
            continue;
        }
        let key = format!("{s}.{name}");
        match ty.as_str() {
            "V" => cat.views.push(Obj { type_: "view", key, sql: vec![sql], ..Default::default() }),
            "P" | "FN" | "IF" | "TF" => cat.routines.push(Obj { type_: "routine", key, sql: vec![sql], ..Default::default() }),
            "TR" => {
                let table = format!("{}.{}", modules.text(i, 4), modules.text(i, 5));
                if selected(opts, &table) {
                    cat.triggers.push(Obj { type_: "trigger", key, table: Some(table), sql: vec![sql], ..Default::default() });
                }
            }
            _ => {}
        }
    }
    Ok(cat)
}

fn load_duckdb(c: &Client, kind: Kind, opts: &DumpOpts, log: &mut dyn FnMut(&str)) -> Res<Catalog> {
    let mut cat = Catalog::default();
    let want = |s: &str| opts.schemas.is_empty() || opts.schemas.iter().any(|x| x == s);
    let schemas = c.exec("SELECT schema_name FROM duckdb_schemas() WHERE NOT internal AND database_name = current_database() ORDER BY 1", &[])?;
    for s in schemas.first_column() {
        if s != "main" && want(&s) {
            cat.pre.push(Obj { type_: "schema", key: s.clone(), sql: vec![format!("CREATE SCHEMA IF NOT EXISTS {}", qi(kind, &s))], ..Default::default() });
        }
    }
    if let Ok(seqs) = c.exec("SELECT schema_name, sequence_name, sql FROM duckdb_sequences() WHERE NOT temporary AND database_name = current_database() ORDER BY 1, 2", &[]) {
        for i in 0..seqs.rows.len() {
            if want(&seqs.text(i, 0)) {
                cat.pre.push(Obj { type_: "sequence", key: format!("{}.{}", seqs.text(i, 0), seqs.text(i, 1)), sql: vec![strip_semicolon(&seqs.text(i, 2))], ..Default::default() });
            }
        }
        if !seqs.rows.is_empty() {
            log("Note: DuckDB sequences are dumped at their start value (DuckDB has no setval).\n");
        }
    }
    let tables = c.exec("SELECT schema_name, table_name, sql, estimated_size FROM duckdb_tables() WHERE NOT internal AND NOT temporary AND database_name = current_database() ORDER BY 1, 2", &[])?;
    let keys: Vec<String> = (0..tables.rows.len()).map(|i| format!("{}.{}", tables.text(i, 0), tables.text(i, 1))).collect();
    let idx = c.exec("SELECT schema_name, table_name, sql FROM duckdb_indexes() WHERE database_name = current_database() AND sql IS NOT NULL", &[]).unwrap_or_default();
    for i in 0..tables.rows.len() {
        let (s, name) = (tables.text(i, 0), tables.text(i, 1));
        let key = keys[i].clone();
        if !want(&s) || !selected(opts, &key) {
            continue;
        }
        let sql = strip_semicolon(&tables.text(i, 2));
        let cols = c.exec("SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = ? AND table_name = ? ORDER BY column_index", &[Value::Text(s.clone()), Value::Text(name.clone())])?;
        let mut create = vec![sql.clone()];
        for j in 0..idx.rows.len() {
            if idx.text(j, 0) == s && idx.text(j, 1) == name {
                create.push(strip_semicolon(&idx.text(j, 2)));
            }
        }
        let refs_at = sql.to_ascii_uppercase().find("REFERENCES").map(|p| sql[p..].to_string()).unwrap_or_default();
        cat.tables.push(TableDef { key: key.clone(), qname: format!("{}.{}", qi(kind, &s), qi(kind, &name)), columns: cols.first_column(), create, deps: mentions(&refs_at, &keys, &key), rows: tables.opt(i, 3).and_then(|r| r.parse().ok()), ..Default::default() });
    }
    let views = c.exec("SELECT schema_name, view_name, sql FROM duckdb_views() WHERE NOT internal AND NOT temporary AND database_name = current_database() ORDER BY 1, 2", &[])?;
    for i in 0..views.rows.len() {
        if want(&views.text(i, 0)) {
            cat.views.push(Obj { type_: "view", key: format!("{}.{}", views.text(i, 0), views.text(i, 1)), sql: vec![strip_semicolon(&views.text(i, 2))], ..Default::default() });
        }
    }
    cat.notes.push("DuckDB: foreign keys stay inside CREATE TABLE (DuckDB cannot add them later); macros are not dumped".into());
    Ok(cat)
}

// ---------- writing ----------

pub struct Dumper<'a> {
    pub c: &'a Client,
    pub kind: Kind,
    pub opts: &'a DumpOpts,
    pub cancel: &'a AtomicBool,
    pub log: &'a mut dyn FnMut(&str),
    pub progress: &'a mut dyn FnMut(f32),
}

impl Dumper<'_> {
    fn end(&self) -> &'static str {
        if self.kind.family() == Kind::Mssql { "\nGO\n" } else { ";\n" }
    }

    fn marker(w: &mut dyn Write, m: J) -> Res<()> {
        w.write_all(format!("-- nx:object {m}\n").as_bytes()).map_err(io)
    }

    fn obj(&self, w: &mut dyn Write, o: &Obj) -> Res<()> {
        let mut m = json!({ "type": o.type_, "name": o.key });
        if let Some(t) = &o.table {
            m["table"] = json!(t);
        }
        if let Some(r) = &o.refs {
            m["refs"] = json!(r);
        }
        if o.block && self.kind.family() == Kind::Mysql {
            w.write_all(b"DELIMITER ;;\n").map_err(io)?;
            Self::marker(w, m)?;
            for s in &o.sql {
                w.write_all(format!("{s};;\n").as_bytes()).map_err(io)?;
            }
            return w.write_all(b"DELIMITER ;\n").map_err(io);
        }
        Self::marker(w, m)?;
        for s in &o.sql {
            w.write_all(format!("{s}{}", self.end()).as_bytes()).map_err(io)?;
        }
        Ok(())
    }

    fn check(&self) -> Res<()> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(SqlError::new(499, "Cancelled."));
        }
        Ok(())
    }

    /// The whole dump. `db`: the database (for the header and MySQL's catalog).
    pub fn run(&mut self, d: &dyn Dialect, db: &str, version: &str, parts: &mut dyn Parts) -> Res<Summary> {
        let kind = self.kind;
        if !supported(kind) {
            return Err(SqlError::new(501, format!("A native dump is not available for {}.", kind.label())));
        }
        (self.log)("Reading the structure…\n");
        let cat = match kind.family() {
            Kind::Mysql => load_mysql(self.c, d, kind, db, self.opts, self.log)?,
            Kind::Postgres => load_postgres(self.c, d, kind, db, self.opts, self.log)?,
            Kind::Sqlite => load_sqlite(self.c, kind, self.opts)?,
            Kind::Mssql => load_mssql(self.c, kind, self.opts)?,
            _ => load_duckdb(self.c, kind, self.opts, self.log)?,
        };
        let schema = self.opts.content != "data";
        let data = self.opts.content != "schema";
        let keys: Vec<String> = cat.tables.iter().map(|t| t.key.clone()).collect();
        let order = topo(&keys, &cat.tables.iter().map(|t| t.deps.clone()).collect::<Vec<_>>());
        let view_keys: Vec<String> = cat.views.iter().map(|v| v.key.clone()).collect();
        let view_deps: Vec<Vec<String>> = cat.views.iter().map(|v| mentions(&v.sql.join("\n"), &view_keys, &v.key)).collect();
        let view_order = topo(&view_keys, &view_deps);
        let mut summary = Summary { notes: cat.notes.clone(), ..Default::default() };
        let header = json!({
            "format": 1, "engine": "native", "kind": kind.as_str(), "db": db, "version": version, "created": records::now_iso(),
            "content": self.opts.content, "tables": keys, "filtered": !self.opts.tables.is_empty(), "batch": self.opts.batch_rows,
        });
        parts.next("00000-schema.sql")?;
        {
            let w = parts.w();
            let text = format!(
                "-- Neximus SQL dump (native engine)\n-- Engine:   {} {version}\n-- Database: {}\n-- Created:  {}\n-- Content:  {}, {} table(s){}\n-- nx:dump {header}\n\n",
                kind.label(),
                if db.is_empty() { "(file)" } else { db },
                records::now_iso(),
                match self.opts.content.as_str() { "schema" => "structure only", "data" => "rows only", _ => "structure and rows" },
                keys.len(),
                if self.opts.tables.is_empty() { String::new() } else { " (chosen)".into() }
            );
            w.write_all(text.as_bytes()).map_err(io)?;
            for s in &cat.setup {
                self.obj(w, &Obj { type_: "setup", key: "setup".into(), sql: vec![s.clone()], ..Default::default() })?;
            }
            if schema {
                for o in &cat.pre {
                    self.obj(w, o)?;
                    *summary.objects.entry(o.type_.to_string()).or_default() += 1;
                }
                for &i in &order {
                    let t = &cat.tables[i];
                    self.obj(w, &Obj { type_: "table", key: t.key.clone(), sql: t.create.clone(), ..Default::default() })?;
                }
                *summary.objects.entry("table".into()).or_default() += cat.tables.len();
                for o in cat.post_tables.iter().filter(|o| o.table.as_ref().is_none_or(|t| keys.contains(t))) {
                    self.obj(w, o)?;
                }
                for o in &cat.routines {
                    self.obj(w, o)?;
                }
                *summary.objects.entry("routine".into()).or_default() += cat.routines.len();
                for &i in &view_order {
                    self.obj(w, &cat.views[i])?;
                }
                *summary.objects.entry("view".into()).or_default() += cat.views.len();
            }
        }
        self.check()?;
        if data {
            let estimate: i64 = cat.tables.iter().map(|t| t.rows.unwrap_or(0).max(1)).sum::<i64>().max(1);
            let mut done_est = 0i64;
            for (n, &i) in order.iter().enumerate() {
                let t = &cat.tables[i];
                parts.next(&format!("{:05}-{}.sql", n + 1, safe_name(&t.key)))?;
                let base = done_est as f32 / estimate as f32;
                let share = t.rows.unwrap_or(0).max(1) as f32 / estimate as f32;
                let rows = self.table_rows(t, parts.w(), base, share)?;
                done_est += t.rows.unwrap_or(0).max(1);
                (self.log)(&format!("{}: {} rows\n", t.key, rows));
                summary.tables.push((t.key.clone(), rows));
                (self.progress)((done_est as f32 / estimate as f32).min(0.99));
            }
        } else {
            summary.tables = cat.tables.iter().map(|t| (t.key.clone(), 0)).collect();
        }
        parts.next("99999-post.sql")?;
        let w = parts.w();
        if data {
            for o in cat.post_data.iter().filter(|o| o.table.as_ref().is_none_or(|t| keys.contains(t))) {
                self.obj(w, o)?;
            }
        }
        if schema {
            for &i in &order {
                for fk in &cat.tables[i].fks {
                    self.obj(w, fk)?;
                }
            }
            for o in &cat.triggers {
                self.obj(w, o)?;
            }
            *summary.objects.entry("trigger".into()).or_default() += cat.triggers.len();
        }
        for s in &cat.teardown {
            self.obj(w, &Obj { type_: "setup", key: "teardown".into(), sql: vec![s.clone()], ..Default::default() })?;
        }
        let tables: Vec<J> = summary.tables.iter().map(|(k, r)| json!({ "name": k, "rows": r })).collect();
        let end = json!({ "tables": tables, "objects": summary.objects, "notes": summary.notes, "finished": records::now_iso() });
        w.write_all(format!("\n-- nx:end {end}\n-- Dump completed\n").as_bytes()).map_err(io)?;
        Ok(summary)
    }

    /// The rows of a table as INSERTs, streamed from the server.
    fn table_rows(&mut self, t: &TableDef, w: &mut dyn Write, base: f32, share: f32) -> Res<u64> {
        let kind = self.kind;
        if t.columns.is_empty() {
            return Ok(0);
        }
        let cols = t.columns.iter().map(|c| qi(kind, c)).collect::<Vec<_>>().join(", ");
        let only = if kind == Kind::Postgres { "ONLY " } else { "" };
        let mut reader = self.c.run(&format!("SELECT {cols} FROM {only}{}", t.qname), true)?;
        Self::marker(w, json!({ "type": "data", "name": t.key, "table": t.key }))?;
        let mssql_identity = kind.family() == Kind::Mssql && t.identity;
        if mssql_identity {
            w.write_all(format!("SET IDENTITY_INSERT {} ON{}", t.qname, self.end()).as_bytes()).map_err(io)?;
        }
        let head = format!("INSERT INTO {} ({cols}){} VALUES\n", t.qname, if kind == Kind::Postgres && t.identity { " OVERRIDING SYSTEM VALUE" } else { "" });
        let batch = self.opts.batch_rows.clamp(1, if kind.family() == Kind::Mssql { 1000 } else { 10_000 });
        let mut columns: Vec<Col> = Vec::new();
        let mut stmt = String::new();
        let mut in_stmt = 0usize;
        let mut total = 0u64;
        loop {
            self.check()?;
            match reader.read(batch)? {
                Ev::Columns(c) => columns = c,
                Ev::Rows(rows) => {
                    for r in rows {
                        if in_stmt == 0 {
                            stmt.push_str(&head);
                        } else {
                            stmt.push_str(",\n");
                        }
                        stmt.push('(');
                        for (i, v) in r.iter().enumerate() {
                            if i > 0 {
                                stmt.push_str(", ");
                            }
                            stmt.push_str(&lit(kind, v, columns.get(i)));
                        }
                        stmt.push(')');
                        in_stmt += 1;
                        total += 1;
                        if in_stmt >= batch || stmt.len() > 1024 * 1024 {
                            stmt.push_str(self.end());
                            w.write_all(stmt.as_bytes()).map_err(io)?;
                            stmt.clear();
                            in_stmt = 0;
                        }
                    }
                    if let Some(est) = t.rows.filter(|e| *e > 0) {
                        (self.progress)((base + share * (total as f32 / est as f32).min(1.0)).min(0.99));
                    }
                }
                Ev::End { .. } => {}
                Ev::Done => break,
            }
        }
        if in_stmt > 0 {
            stmt.push_str(self.end());
            w.write_all(stmt.as_bytes()).map_err(io)?;
        }
        if mssql_identity {
            w.write_all(format!("SET IDENTITY_INSERT {} OFF{}", t.qname, self.end()).as_bytes()).map_err(io)?;
        }
        for s in &t.after_data {
            Self::marker(w, json!({ "type": "setval", "name": t.key, "table": t.key }))?;
            w.write_all(format!("{s}{}", self.end()).as_bytes()).map_err(io)?;
        }
        w.write_all(format!("-- nx:rows {}\n", json!({ "name": t.key, "rows": total })).as_bytes()).map_err(io)?;
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(cat: Cat) -> Col {
        Col { cat, ..Default::default() }
    }

    #[test]
    fn sql_backup_literals_per_dialect() {
        let bin = Value::Bin { bytes: vec![0, 0xff, 0x10], size: 3 };
        assert_eq!(lit(Kind::Postgres, &bin, None), "'\\x00ff10'::bytea");
        assert_eq!(lit(Kind::Mysql, &bin, None), "X'00ff10'");
        assert_eq!(lit(Kind::Sqlite, &bin, None), "X'00ff10'");
        assert_eq!(lit(Kind::Mssql, &bin, None), "0x00ff10");
        assert_eq!(lit(Kind::Duckdb, &bin, None), "'\\x00\\xFF\\x10'::BLOB");
        let s = Value::Text("it's a \\ path".into());
        assert_eq!(lit(Kind::Postgres, &s, None), "'it''s a \\ path'");
        assert_eq!(lit(Kind::Mysql, &s, None), "'it''s a \\\\ path'");
        assert_eq!(lit(Kind::Mssql, &s, None), "N'it''s a \\ path'");
        assert_eq!(lit(Kind::Mysql, &Value::Text("a\0b".into()), None), "'a\\0b'");
        assert_eq!(lit(Kind::Postgres, &Value::Bool(true), None), "TRUE");
        assert_eq!(lit(Kind::Mysql, &Value::Bool(true), None), "1");
        assert_eq!(lit(Kind::Postgres, &Value::Float(f64::NAN), None), "'NaN'");
        assert_eq!(lit(Kind::Postgres, &Value::Float(f64::NEG_INFINITY), None), "'-Infinity'");
        assert_eq!(lit(Kind::Sqlite, &Value::Float(f64::INFINITY), None), "9e999");
        assert_eq!(lit(Kind::Mysql, &Value::Float(f64::NAN), None), "NULL");
        assert_eq!(lit(Kind::Postgres, &Value::Float(0.1), None), "0.1");
        assert_eq!(lit(Kind::Postgres, &Value::Float(1e300), None), "1e300");
        // decimals stay exact; numbers in text columns stay strings
        assert_eq!(lit(Kind::Postgres, &Value::Text("12345678901234567890.123".into()), Some(&col(Cat::Num))), "12345678901234567890.123");
        assert_eq!(lit(Kind::Postgres, &Value::Text("NaN".into()), Some(&col(Cat::Num))), "'NaN'");
        assert_eq!(lit(Kind::Postgres, &Value::Text("42".into()), Some(&col(Cat::Text))), "'42'");
        // arrays, JSON and dates are literals the column type parses
        assert_eq!(lit(Kind::Postgres, &Value::Text("{1,NULL,\"a b\"}".into()), None), "'{1,NULL,\"a b\"}'");
        assert_eq!(lit(Kind::Mysql, &Value::Text("{\"a\": \"x\\\"y\"}".into()), Some(&col(Cat::Json))), "'{\"a\": \"x\\\\\"y\"}'");
        assert_eq!(lit(Kind::Postgres, &Value::Text("2026-01-02 03:04:05+00".into()), Some(&col(Cat::Date))), "'2026-01-02 03:04:05+00'");
        assert_eq!(qi(Kind::Mssql, "a]b"), "[a]]b]");
        assert_eq!(qi(Kind::Mysql, "a`b"), "`a``b`");
        assert_eq!(qi(Kind::Postgres, "a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn sql_backup_dependency_order() {
        let keys: Vec<String> = ["orders", "items", "customers", "a", "b"].iter().map(|s| s.to_string()).collect();
        let deps = vec![vec!["customers".to_string()], vec!["orders".to_string(), "missing".to_string()], vec![], vec!["b".to_string()], vec!["a".to_string()]];
        let order: Vec<&str> = topo(&keys, &deps).into_iter().map(|i| keys[i].as_str()).collect();
        assert_eq!(order, vec!["customers", "orders", "items", "a", "b"]);
        let views: Vec<String> = ["s.v_top", "s.v_base", "s.v_other"].iter().map(|s| s.to_string()).collect();
        assert_eq!(mentions("SELECT * FROM s.v_base JOIN v_otherx", &views, "s.v_top"), vec!["s.v_base".to_string()]);
    }

    #[test]
    fn sql_backup_mysql_ddl_cleanup() {
        let ddl = "CREATE TABLE `orders` (\n  `id` int NOT NULL,\n  `c` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  KEY `c` (`c`),\n  CONSTRAINT `fk_c` FOREIGN KEY (`c`) REFERENCES `customers` (`id`) ON DELETE CASCADE,\n  CONSTRAINT `fk_x` FOREIGN KEY (`c`) REFERENCES `other`.`t` (`id`)\n) ENGINE=InnoDB";
        let (create, fks) = split_mysql_fks(ddl);
        assert_eq!(create, "CREATE TABLE `orders` (\n  `id` int NOT NULL,\n  `c` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  KEY `c` (`c`)\n) ENGINE=InnoDB");
        assert_eq!(fks.len(), 2);
        assert_eq!(fks[0].0, "CONSTRAINT `fk_c` FOREIGN KEY (`c`) REFERENCES `customers` (`id`) ON DELETE CASCADE");
        assert_eq!(mysql_ref("shop", &fks[0].1), Some("customers".into()));
        assert_eq!(mysql_ref("shop", &fks[1].1), None);
        assert_eq!(mysql_ref("other", &fks[1].1), Some("t".into()));
        assert_eq!(strip_definer("CREATE ALGORITHM=UNDEFINED DEFINER=`nx`@`%` SQL SECURITY DEFINER VIEW `v` AS select 1"), "CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW `v` AS select 1");
        assert_eq!(strip_definer("CREATE DEFINER=`root`@`localhost` TRIGGER t"), "CREATE TRIGGER t");
    }
}
