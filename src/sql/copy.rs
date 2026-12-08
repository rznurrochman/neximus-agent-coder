//! Data transfer between connections (item D of phase 2): structure and data of tables, across engines. The type of
//! every column comes from `typemap::map_type` (shared with Generate SQL) and can be changed per transfer, as can the
//! names of tables and columns. Data is read from the source in pieces (ordered by the key when the table has one)
//! and written as batched multi-row INSERTs with parameters, one transaction per batch; the progress of each table
//! (rows done, last key) is saved after every batch, so an interrupted transfer continues where it stopped.
//!
//! Everything here blocks and touches no UI: the transfer tab runs it on a thread, `run_task` runs a saved task
//! (also headless, from `neximus --sql-job`).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::client::{Client, Ev};
use super::dialect::{dialect, Dialect};
use super::tasks::Task;
use super::*;
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

// ---------- where tables live ----------

/// A connection and the database / schema in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Place {
    pub conn: String,
    pub db: Option<String>,
    pub schema: Option<String>,
}

impl Place {
    /// The ctx of a table of this place.
    pub fn ctx(&self, name: &str) -> Ctx {
        Ctx { db: self.db.clone(), schema: self.schema.clone(), name: Some(name.to_string()), kind: Some("table".into()), ..Default::default() }
    }
    /// The database and schema, without a table.
    pub fn base(&self) -> Ctx {
        Ctx { db: self.db.clone(), schema: self.schema.clone(), ..Default::default() }
    }
    pub fn to_json(&self) -> J {
        json!({ "conn": self.conn, "db": self.db, "schema": self.schema })
    }
    pub fn from_json(v: &J) -> Place {
        let o = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Place { conn: v["conn"].as_str().unwrap_or("").to_string(), db: o("db"), schema: o("schema") }
    }
}

/// Makes sure a saved connection is connected (headless: with its saved password and SSH server, from the store).
pub fn ensure_connected(id: &str) -> Res<()> {
    if manager::is_connected(id) {
        return Ok(());
    }
    let store = crate::store::Store::open().map_err(|e| SqlError::new(500, format!("Cannot open the data of Neximus: {e}")))?;
    let raw = store.items("databases").into_iter().find(|c| c["id"].as_str() == Some(id)).ok_or_else(|| SqlError::new(404, "The connection of this task no longer exists."))?;
    let rec = records::ConnRec::from_json(&raw);
    if !rec.kind().is_file() && !rec.save_password {
        return Err(SqlError::new(401, format!("{} does not save its password: connect it first.", rec.name)));
    }
    let password = if rec.has_password() { crate::secrets::unprotect(&rec.password_enc).map_err(|_| SqlError::new(401, format!("The saved password of {} could not be decrypted.", rec.name)))? } else { String::new() };
    let mut server = None;
    if !rec.ssh_server_id.is_empty() && !rec.kind().is_file() {
        let s = store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(rec.ssh_server_id.as_str())).ok_or_else(|| SqlError::bad("The SSH server of the tunnel no longer exists."))?;
        let enc = s["passwordEnc"].as_str().unwrap_or("");
        let pw = if enc.is_empty() { String::new() } else { crate::secrets::unprotect(enc).map_err(|_| SqlError::new(401, "The saved password of the SSH server could not be decrypted."))? };
        let mut srv = tunnel::SshServer::from_json(&s, pw);
        if !rec.ssh_jump_server_id.is_empty() {
            let j = store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(rec.ssh_jump_server_id.as_str())).ok_or_else(|| SqlError::bad("The jump server of the tunnel no longer exists."))?;
            let enc = j["passwordEnc"].as_str().unwrap_or("");
            let jpw = if enc.is_empty() { String::new() } else { crate::secrets::unprotect(enc).map_err(|_| SqlError::new(401, "The saved password of the jump server could not be decrypted."))? };
            srv.jump = Some(Box::new(tunnel::SshServer::from_json(&j, jpw)));
        }
        server = Some(srv);
    }
    manager::connect(&rec, &manager::Opening { password, server, trust: Vec::new() })?;
    Ok(())
}

/// The structure of a table as the dialect loads it, with what phase 1's PostgreSQL loader gets wrong put right:
/// it reads the empty "char" of pg_attribute.attidentity / attgenerated as set, so every column looks like an
/// identity and a default looks like a generated expression. Asked again as text here.
pub fn table_info(c: &dyn Conn, d: &dyn Dialect, ctx: &Ctx) -> Res<TableInfo> {
    let mut info = d.table(c, ctx)?;
    if d.kind().family() == Kind::Postgres && info.kind == "table" {
        let r = c.exec("SELECT a.attname, a.attidentity::text, a.attgenerated::text FROM pg_attribute a WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped", &[Value::Text(d.name(ctx)?)])?;
        let set = |v: Option<&Value>| v.map(|v| v.full_text().trim_matches('\0').trim().to_string()).is_some_and(|t| !t.is_empty());
        for col in info.columns.iter_mut() {
            let Some(row) = r.rows.iter().find(|row| row.first().map(|v| v.full_text()).as_deref() == Some(col.name.as_str())) else { continue };
            let (identity, generated) = (set(row.get(1)), set(row.get(2)));
            if !generated {
                if let Some(expr) = col.generated.take() {
                    if col.default.is_empty() {
                        col.default = expr;
                    }
                }
            }
            col.auto_increment = identity;
            if !identity && col.default.to_ascii_lowercase().starts_with("nextval(") {
                col.auto_increment = true;
                col.default.clear();
            }
        }
    }
    Ok(info)
}

// ---------- the configuration ----------

/// What happens to a target table before the rows go in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// create it; stop when it already exists
    #[default]
    Create,
    /// drop it when it exists, then create it
    Replace,
    /// add the rows to what is there (created when missing)
    Append,
    /// insert or update by the key (created when missing)
    Upsert,
    /// empty it first (created when missing)
    Truncate,
}

impl Mode {
    pub const ALL: [Mode; 5] = [Mode::Create, Mode::Replace, Mode::Append, Mode::Upsert, Mode::Truncate];
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Create => "create",
            Mode::Replace => "replace",
            Mode::Append => "append",
            Mode::Upsert => "upsert",
            Mode::Truncate => "truncate",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Mode::Create => "Create tables (stop if one exists)",
            Mode::Replace => "Replace (drop and create)",
            Mode::Append => "Append to existing tables",
            Mode::Upsert => "Upsert by key (insert or update)",
            Mode::Truncate => "Truncate the target first",
        }
    }
    pub fn parse(s: &str) -> Mode {
        Mode::ALL.into_iter().find(|m| m.as_str() == s).unwrap_or_default()
    }
}

/// One column of a table transfer: where it comes from, its name and type on the target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColMap {
    pub source: String,
    pub source_type: String,
    pub target: String,
    pub type_: String,
    pub include: bool,
    /// what the type mapping could not keep
    pub note: Option<String>,
}

/// One table of a transfer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableMap {
    pub source: String,
    pub target: String,
    /// empty: every column with the mapped type (decided when the transfer starts)
    pub columns: Vec<ColMap>,
}

/// A whole transfer, as the tab edits it and a task saves it.
#[derive(Debug, Clone, PartialEq)]
pub struct TransferCfg {
    pub source: Place,
    pub target: Place,
    pub tables: Vec<TableMap>,
    pub mode: Mode,
    /// rows per INSERT transaction
    pub batch: usize,
    pub stop_on_error: bool,
    /// copy the rows (false: structure only)
    pub data: bool,
    /// continue an interrupted transfer from its saved progress
    pub resume: bool,
    /// create foreign keys between the transferred tables
    pub foreign_keys: bool,
}

impl Default for TransferCfg {
    fn default() -> Self {
        TransferCfg { source: Place::default(), target: Place::default(), tables: Vec::new(), mode: Mode::Create, batch: 500, stop_on_error: true, data: true, resume: true, foreign_keys: true }
    }
}

impl TransferCfg {
    pub fn to_json(&self) -> J {
        json!({
            "source": self.source.to_json(), "target": self.target.to_json(), "mode": self.mode.as_str(), "batch": self.batch,
            "stopOnError": self.stop_on_error, "data": self.data, "resume": self.resume, "foreignKeys": self.foreign_keys,
            "tables": self.tables.iter().map(|t| json!({
                "source": t.source, "target": t.target,
                "columns": t.columns.iter().map(|c| json!({ "source": c.source, "sourceType": c.source_type, "target": c.target, "type": c.type_, "include": c.include })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
    pub fn from_json(v: &J) -> TransferCfg {
        let d = TransferCfg::default();
        let s = |j: &J| j.as_str().unwrap_or("").to_string();
        TransferCfg {
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            mode: Mode::parse(v["mode"].as_str().unwrap_or("")),
            batch: v["batch"].as_u64().map(|b| b as usize).unwrap_or(d.batch).clamp(1, 100_000),
            stop_on_error: v["stopOnError"].as_bool().unwrap_or(d.stop_on_error),
            data: v["data"].as_bool().unwrap_or(true),
            resume: v["resume"].as_bool().unwrap_or(true),
            foreign_keys: v["foreignKeys"].as_bool().unwrap_or(true),
            tables: v["tables"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| TableMap {
                            source: s(&t["source"]),
                            target: Some(s(&t["target"])).filter(|x| !x.is_empty()).unwrap_or_else(|| s(&t["source"])),
                            columns: t["columns"]
                                .as_array()
                                .map(|c| c.iter().map(|c| ColMap { source: s(&c["source"]), source_type: s(&c["sourceType"]), target: s(&c["target"]), type_: s(&c["type"]), include: c["include"].as_bool().unwrap_or(true), note: None }).collect())
                                .unwrap_or_default(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
    /// What identifies this transfer for its saved progress.
    pub fn key(&self) -> String {
        let tables: Vec<String> = self.tables.iter().map(|t| format!("{}>{}", t.source, t.target)).collect();
        format!("{}|{}|{}|{}|{}|{}|{}", self.source.conn, self.source.db.as_deref().unwrap_or(""), self.source.schema.as_deref().unwrap_or(""), self.target.conn, self.target.db.as_deref().unwrap_or(""), self.target.schema.as_deref().unwrap_or(""), tables.join(","))
    }
}

// ---------- the structure on the target ----------

/// The columns of a source table with the types the target gets (computed columns are left out).
pub fn default_columns(from: Kind, to: Kind, info: &TableInfo) -> Vec<ColMap> {
    info.columns
        .iter()
        .map(|c| {
            let m = typemap::map_type(from, to, &c.type_);
            let generated = c.generated.is_some();
            ColMap {
                source: c.name.clone(),
                source_type: c.type_.clone(),
                target: c.name.clone(),
                type_: if m.type_.trim().is_empty() { c.type_.clone() } else { m.type_ },
                include: !generated,
                note: if generated { Some("computed by the source database: not copied".into()) } else { m.note },
            }
        })
        .collect()
}

/// The saved columns of a table brought up to date with its structure: new source columns are added with their
/// mapped type, gone ones removed.
pub fn merge_columns(saved: &[ColMap], fresh: Vec<ColMap>) -> Vec<ColMap> {
    if saved.is_empty() {
        return fresh;
    }
    fresh
        .into_iter()
        .map(|f| match saved.iter().find(|s| s.source == f.source) {
            Some(s) => ColMap { source_type: f.source_type.clone(), note: f.note.clone(), ..s.clone() },
            None => f,
        })
        .collect()
}

/// A default value of one engine written for another; Err says why it cannot be kept.
pub fn map_default(from: Kind, to: Kind, default: &str) -> Result<String, String> {
    let d = default.trim();
    if d.is_empty() || from.family() == to.family() {
        return Ok(d.to_string());
    }
    if d.eq_ignore_ascii_case("null") {
        return Ok(String::new());
    }
    // PostgreSQL writes 'text'::type, (-1), ('x'::text)
    let mut core = d;
    while core.len() >= 2 && core.starts_with('(') && core.ends_with(')') {
        core = core[1..core.len() - 1].trim();
    }
    let core = match core.rfind("::") {
        Some(at) if !core[at..].contains('\'') => core[..at].trim(),
        _ => core,
    };
    let lc = core.to_ascii_lowercase();
    if ["current_timestamp", "current_timestamp()", "now()", "getdate()", "sysdatetime()", "localtimestamp", "datetime('now')", "transaction_timestamp()", "statement_timestamp()"].contains(&lc.as_str()) || lc.starts_with("current_timestamp(") {
        return Ok("CURRENT_TIMESTAMP".into());
    }
    if lc == "current_date" || lc == "curdate()" || lc == "date('now')" {
        return Ok(if to.family() == Kind::Mysql { "(CURRENT_DATE)".into() } else { "CURRENT_DATE".into() });
    }
    let boolean = match lc.as_str() {
        "true" | "b'1'" => Some(true),
        "false" | "b'0'" => Some(false),
        _ => None,
    };
    if let Some(on) = boolean {
        return Ok(match to.family() {
            Kind::Postgres | Kind::Duckdb => if on { "TRUE" } else { "FALSE" }.into(),
            _ => if on { "1" } else { "0" }.into(),
        });
    }
    if is_number(core) {
        return Ok(core.to_string());
    }
    if core.len() >= 2 && core.starts_with('\'') && core.ends_with('\'') {
        // a plain string: the SQL standard's quoting, then the target's own
        let inner = core[1..core.len() - 1].replace("''", "'");
        let inner = if from.family() == Kind::Mysql { inner.replace("\\\\", "\\") } else { inner };
        return Ok(dialect(to).str_lit(&inner));
    }
    if lc.starts_with("nextval(") || lc.contains("identity") || lc.contains("autoincrement") {
        return Err("an auto-increment sequence (the column is an identity on the target)".into());
    }
    Err(format!("the default {d} could not be converted"))
}

/// A default made fit for the target column's type: 0 / 1 of a boolean become FALSE / TRUE where the engine has
/// real booleans, and the other way round.
pub fn fit_default(default: &str, type_: &str, to: Kind) -> String {
    if holds(type_) != Holds::Bool {
        return default.to_string();
    }
    let real = matches!(to.family(), Kind::Postgres | Kind::Duckdb);
    match (default.trim().trim_matches('\'').to_ascii_lowercase().as_str(), real) {
        ("1" | "true", true) => "TRUE".into(),
        ("0" | "false", true) => "FALSE".into(),
        ("true", false) => "1".into(),
        ("false", false) => "0".into(),
        _ => default.to_string(),
    }
}

pub(crate) fn is_number(s: &str) -> bool {
    let t = s.strip_prefix('-').unwrap_or(s);
    let mut dot = false;
    !t.is_empty()
        && t != "."
        && t.chars().all(|c| {
            if c == '.' && !dot {
                dot = true;
                true
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The table the target gets: the mapped columns (renamed), the key, the indexes whose columns are all copied and
/// the foreign keys to tables of the same transfer (`names`: source table -> its map). Notes say what was left out.
pub fn target_spec(from: Kind, to: Kind, info: &TableInfo, map: &TableMap, names: &HashMap<String, &TableMap>, foreign_keys: bool, notes: &mut Vec<String>) -> TableInfo {
    let rename = |m: &TableMap, c: &str| -> Option<String> {
        if m.columns.is_empty() {
            return Some(c.to_string());
        }
        m.columns.iter().find(|x| x.source == c && x.include).map(|x| x.target.clone())
    };
    let mut columns = Vec::new();
    for c in &info.columns {
        let Some(cm) = map.columns.iter().find(|x| x.source == c.name) else { continue };
        if !cm.include {
            continue;
        }
        let default = if c.auto_increment {
            String::new()
        } else {
            match map_default(from, to, &c.default) {
                Ok(d) => fit_default(&d, &cm.type_, to),
                Err(why) => {
                    notes.push(format!("{}.{}: {why}", map.target, cm.target));
                    String::new()
                }
            }
        };
        if let Some(n) = &cm.note {
            notes.push(format!("{}.{}: {n}", map.target, cm.target));
        }
        columns.push(ColumnInfo { name: cm.target.clone(), type_: cm.type_.clone(), nullable: c.nullable && !c.pk, default, auto_increment: c.auto_increment, comment: c.comment.clone(), pk: c.pk, generated: None, orig: None });
    }
    let indexes = info
        .indexes
        .iter()
        .filter(|i| !i.primary)
        .filter_map(|i| {
            let cols: Option<Vec<String>> = i.columns.iter().map(|c| rename(map, c)).collect();
            match cols {
                Some(cols) if !cols.is_empty() => Some(IndexInfo { name: i.name.clone(), columns: cols, unique: i.unique, ..Default::default() }),
                _ => {
                    notes.push(format!("{}: index {} left out (a column of it is not copied, or it is an expression)", map.target, i.name));
                    None
                }
            }
        })
        .collect();
    let mut fks = Vec::new();
    if foreign_keys {
        for f in &info.foreign_keys {
            let Some(parent) = names.get(&f.ref_table) else {
                notes.push(format!("{}: foreign key {} left out ({} is not part of the transfer)", map.target, f.name, f.ref_table));
                continue;
            };
            let cols: Option<Vec<String>> = f.columns.iter().map(|c| rename(map, c)).collect();
            let refs: Option<Vec<String>> = f.ref_columns.iter().map(|c| rename(parent, c)).collect();
            match (cols, refs) {
                (Some(columns), Some(ref_columns)) => fks.push(FkInfo { name: f.name.clone(), columns, ref_schema: None, ref_table: parent.target.clone(), ref_columns, on_update: f.on_update.clone(), on_delete: f.on_delete.clone(), orig: None }),
                _ => notes.push(format!("{}: foreign key {} left out (a column of it is not copied)", map.target, f.name)),
            }
        }
    }
    TableInfo { unkept: Vec::new(), kind: "table".into(), name: map.target.clone(), comment: info.comment.clone(), pk_name: None, columns, indexes, foreign_keys: fks, triggers: Vec::new() }
}

/// An order of the tables in which every table comes after the tables it references (cycles keep their order).
/// `deps[i]`: the indexes of the tables table i references.
pub fn topo_order(deps: &[Vec<usize>]) -> Vec<usize> {
    fn visit(i: usize, deps: &[Vec<usize>], state: &mut [u8], out: &mut Vec<usize>) {
        if state[i] != 0 {
            return;
        }
        state[i] = 1;
        for &d in &deps[i] {
            if d < deps.len() && d != i && state[d] == 0 {
                visit(d, deps, state, out);
            }
        }
        state[i] = 2;
        out.push(i);
    }
    let mut state = vec![0u8; deps.len()];
    let mut out = Vec::with_capacity(deps.len());
    for i in 0..deps.len() {
        visit(i, deps, &mut state, &mut out);
    }
    out
}

// ---------- the rows ----------

/// How many rows one INSERT may carry: the parameter limit of the engine, and SQL Server's 1000 rows per VALUES.
pub fn rows_per_insert(kind: Kind, columns: usize, batch: usize) -> usize {
    let max_params = match kind.family() {
        Kind::Postgres | Kind::Mysql => 65_000,
        Kind::Sqlite => 32_000,
        Kind::Mssql => 2_000,
        _ => 20_000,
    };
    let mut n = (max_params / columns.max(1)).max(1).min(batch.max(1));
    if kind == Kind::Mssql {
        n = n.min(1000);
    }
    n
}

/// The type a parameter is cast to on PostgreSQL (its parameters are sent as text).
fn cast_type(type_: &str) -> String {
    let t = type_.trim();
    match t.to_ascii_lowercase().as_str() {
        "serial" | "serial4" => "integer".into(),
        "bigserial" | "serial8" => "bigint".into(),
        "smallserial" | "serial2" => "smallint".into(),
        _ => t.to_string(),
    }
}

/// A placeholder of the dialect; PostgreSQL's carry a cast to the column type (its parameters travel as text).
pub fn placeholder(d: &dyn Dialect, i: usize, type_: &str) -> String {
    if d.kind().family() == Kind::Postgres && !type_.trim().is_empty() {
        format!("CAST({} AS {})", d.ph(i), cast_type(type_))
    } else if d.kind().family() == Kind::Mssql && holds(type_) == Holds::Bin {
        // a NULL parameter travels as NVARCHAR, which SQL Server does not put into a binary column on its own
        format!("CONVERT(varbinary(max), {})", d.ph(i))
    } else {
        d.ph(i)
    }
}

/// INSERT of `rows` rows into `table` (qualified), with parameters; upsert: the key columns for "insert or update".
/// None when the engine has no upsert we can write.
pub fn insert_sql(d: &dyn Dialect, table: &str, columns: &[(String, String)], rows: usize, upsert: Option<&[String]>) -> Option<String> {
    let names: Vec<String> = columns.iter().map(|(n, _)| d.q(n)).collect();
    let mut groups = Vec::with_capacity(rows);
    let mut i = 0;
    for _ in 0..rows {
        let phs: Vec<String> = columns
            .iter()
            .map(|(_, t)| {
                i += 1;
                placeholder(d, i, t)
            })
            .collect();
        groups.push(format!("({})", phs.join(", ")));
    }
    let mut sql = format!("INSERT INTO {table} ({}) VALUES {}", names.join(", "), groups.join(", "));
    if let Some(key) = upsert {
        sql.push_str(&upsert_clause(d, &columns.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), key)?);
    }
    Some(sql)
}

/// What follows the VALUES of an upsert; None when the engine has none we can write here.
pub fn upsert_clause(d: &dyn Dialect, columns: &[String], key: &[String]) -> Option<String> {
    let rest: Vec<&String> = columns.iter().filter(|c| !key.contains(c)).collect();
    match d.kind().family() {
        Kind::Mysql => {
            let set: Vec<String> = if rest.is_empty() { key.iter().map(|k| format!("{0} = {0}", d.q(k))).collect() } else { rest.iter().map(|c| format!("{0} = VALUES({0})", d.q(c))).collect() };
            Some(format!(" ON DUPLICATE KEY UPDATE {}", set.join(", ")))
        }
        Kind::Postgres | Kind::Sqlite | Kind::Duckdb => {
            if key.is_empty() {
                return None;
            }
            let k: Vec<String> = key.iter().map(|k| d.q(k)).collect();
            if rest.is_empty() {
                return Some(format!(" ON CONFLICT ({}) DO NOTHING", k.join(", ")));
            }
            let set: Vec<String> = rest.iter().map(|c| format!("{0} = excluded.{0}", d.q(c))).collect();
            Some(format!(" ON CONFLICT ({}) DO UPDATE SET {}", k.join(", "), set.join(", ")))
        }
        _ => None,
    }
}

/// What a column type holds, to bring a value of another engine into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    Bool,
    Int,
    Num,
    Bin,
    Time,
    Text,
}

pub fn holds(type_: &str) -> Holds {
    let t = type_.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    if t == "tinyint(1)" || t == "bit" || t == "bit(1)" || matches!(base, "bool" | "boolean") {
        return Holds::Bool;
    }
    if base.contains("int") || matches!(base, "serial" | "bigserial" | "smallserial" | "year") {
        return Holds::Int;
    }
    if matches!(base, "decimal" | "numeric" | "real" | "float" | "double" | "float4" | "float8" | "money" | "number" | "smallmoney") || base.starts_with("float") || base.starts_with("decimal") {
        return Holds::Num;
    }
    if base.contains("blob") || base.contains("binary") || matches!(base, "bytea" | "image") {
        return Holds::Bin;
    }
    if base.starts_with("timestamp") || base.starts_with("datetime") || matches!(base, "date" | "time" | "timetz" | "smalldatetime" | "datetimeoffset") {
        return Holds::Time;
    }
    Holds::Text
}

/// A value of the source made fit for a target column (booleans as numbers and back, time zones the target type
/// cannot hold, text in binary columns).
pub fn coerce(v: Value, target_type: &str, to: Kind) -> Value {
    match (holds(target_type), v) {
        (_, Value::Null) => Value::Null,
        (Holds::Bool, Value::Int(i)) => Value::Bool(i != 0),
        (Holds::Bool, Value::Float(f)) => Value::Bool(f != 0.0),
        (Holds::Bool, Value::Text(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "t" | "true" | "y" | "yes" | "on" => Value::Bool(true),
            "0" | "f" | "false" | "n" | "no" | "off" => Value::Bool(false),
            _ => Value::Text(s),
        },
        (Holds::Bool, Value::Bin { bytes, .. }) if bytes.len() == 1 => Value::Bool(bytes[0] != 0),
        (Holds::Int | Holds::Num, Value::Bool(b)) => Value::Int(b as i64),
        (Holds::Int, Value::Float(f)) if f.fract() == 0.0 && f.abs() < 9.0e18 => Value::Int(f as i64),
        (Holds::Bin, Value::Text(s)) => Value::Bin { size: s.len(), bytes: s.into_bytes() },
        (Holds::Text, Value::Bool(b)) if to.family() != Kind::Postgres => Value::Text(if b { "1".into() } else { "0".into() }),
        (Holds::Time, Value::Text(s)) if !matches!(to.family(), Kind::Postgres | Kind::Mssql) => Value::Text(strip_zone(&s)),
        (_, Value::Cut { text, .. }) => Value::Text(text),
        (_, v) => v,
    }
}

/// "2026-01-02 03:04:05.5+00" -> "2026-01-02 03:04:05.5" (for MySQL / SQLite types without a time zone).
fn strip_zone(s: &str) -> String {
    let t = s.trim();
    if t.len() < 19 || !t.as_bytes()[..4].iter().all(u8::is_ascii_digit) || t.as_bytes()[4] != b'-' || !t.is_char_boundary(19) {
        return t.to_string();
    }
    let body = t.replacen('T', " ", 1);
    match body[19..].find(['+', '-', 'Z']).map(|i| i + 19) {
        Some(i) => body[..i].trim_end().to_string(),
        None => body,
    }
}

// ---------- saved progress (resume) ----------

/// The progress of one target table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableProgress {
    pub rows: u64,
    pub last_key: Option<Vec<Value>>,
    pub done: bool,
    /// rows that could not be written (in this run or an earlier one): a table with any is never "done"
    pub failed: u64,
}

pub fn value_json(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(f) => json!(f),
        Value::Text(s) => json!(s),
        Value::Cut { text, .. } => json!(text),
        Value::Bin { bytes, .. } => json!({ "hex": hex(bytes) }),
    }
}

pub fn json_value(j: &J) -> Value {
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
        J::String(s) => Value::Text(s.clone()),
        J::Object(o) => {
            let h = o.get("hex").and_then(|h| h.as_str()).unwrap_or("");
            let bytes: Vec<u8> = (0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect();
            Value::Bin { size: bytes.len(), bytes }
        }
        other => Value::Text(other.to_string()),
    }
}

fn progress_file(key: &str) -> std::path::PathBuf {
    records::sql_dir().join("transfers").join(format!("{:08x}.json", super::transfer::crc32(0, key.as_bytes())))
}

/// The saved progress of a transfer, by target table.
pub fn load_progress(key: &str) -> HashMap<String, TableProgress> {
    let Ok(text) = crate::os::fs::read_to_string(progress_file(key)) else { return HashMap::new() };
    let Ok(v) = serde_json::from_str::<J>(&text) else { return HashMap::new() };
    if v["key"].as_str() != Some(key) {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    if let Some(t) = v["tables"].as_object() {
        for (name, p) in t {
            out.insert(name.clone(), TableProgress { rows: p["rows"].as_u64().unwrap_or(0), last_key: p["lastKey"].as_array().map(|a| a.iter().map(json_value).collect()), done: p["done"].as_bool().unwrap_or(false), failed: p["failed"].as_u64().unwrap_or(0) });
        }
    }
    out
}

pub fn save_progress(key: &str, p: &HashMap<String, TableProgress>) {
    let file = progress_file(key);
    if let Some(dir) = file.parent() {
        let _ = crate::os::fs::create_dir_all(dir);
    }
    let tables: serde_json::Map<String, J> = p.iter().map(|(k, t)| (k.clone(), json!({ "rows": t.rows, "done": t.done, "failed": t.failed, "lastKey": t.last_key.as_ref().map(|k| k.iter().map(value_json).collect::<Vec<_>>()) }))).collect();
    let _ = crate::os::fs::write(&file, json!({ "key": key, "at": records::now_iso(), "tables": tables }).to_string());
}

pub fn clear_progress(key: &str) {
    let _ = crate::os::fs::remove_file(progress_file(key));
}

/// "rows after this key" for a key of one or more columns: a > x OR (a = x AND b > y) (every engine reads it).
pub fn after_key(d: &dyn Dialect, key: &[String], last: &[Value]) -> String {
    let mut ors = Vec::new();
    for i in 0..key.len().min(last.len()) {
        let mut ands: Vec<String> = (0..i).map(|j| format!("{} = {}", d.q(&key[j]), d.lit(&last[j]))).collect();
        ands.push(format!("{} > {}", d.q(&key[i]), d.lit(&last[i])));
        ors.push(if ands.len() == 1 { ands.remove(0) } else { format!("({})", ands.join(" AND ")) });
    }
    ors.join(" OR ")
}

// ---------- running a transfer ----------

/// What a running transfer tells its screen.
#[derive(Debug, Clone)]
pub enum XEv {
    Log(String),
    /// table index (in cfg.tables), rows done, rows in the source (when counted), rows per second
    Progress { table: usize, rows: u64, total: Option<u64>, rate: f64 },
    /// table index, finished without error
    Done { table: usize, ok: bool },
}

/// Runs a transfer. Stops between batches when `cancel` is set (the progress so far is saved).
/// It is listed in Background tasks while it runs (crate::tasks::adhoc); its Cancel there stops it the same way.
pub fn run_transfer(cfg: &TransferCfg, cancel: &AtomicBool, ev: &mut dyn FnMut(XEv)) -> Res<()> {
    let name = |id: &str| manager::live(id).ok().map(|l| l.name.lock().map(|n| n.clone()).unwrap_or_default()).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
    let title = format!("{} table{} to {}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.target.db.clone().unwrap_or_else(|| name(&cfg.target.conn)));
    let tracked = crate::tasks::adhoc::track("SQL transfer", &title, &format!("{} → {}", name(&cfg.source.conn), name(&cfg.target.conn)), crate::tasks::OpenTarget::new("sql", "", "sql", "SQL"), true);
    let tables = cfg.tables.len().max(1);
    let mut finished = 0usize;
    let r = run_transfer_body(cfg, cancel, &mut |e: XEv| {
        match &e {
            XEv::Log(s) => tracked.log(s),
            XEv::Progress { table, rows, total, rate } => {
                let part = total.filter(|t| *t > 0).map(|t| (*rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                tracked.progress(Some((finished as f32 + part) / tables as f32));
                let tname = cfg.tables.get(*table).map(|t| t.target.as_str()).unwrap_or("");
                tracked.status(&format!("{tname}: {rows}{} rows", total.map(|t| format!(" of {t}")).unwrap_or_default()), Some(*rate), "rows");
            }
            XEv::Done { .. } => finished += 1,
        }
        if tracked.cancelled() {
            cancel.store(true, Ordering::SeqCst);
        }
        ev(e)
    });
    tracked.finish(r.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    r
}

fn run_transfer_body(cfg: &TransferCfg, cancel: &AtomicBool, ev: &mut dyn FnMut(XEv)) -> Res<()> {
    if cfg.tables.is_empty() {
        return Err(SqlError::bad("Pick at least one table to transfer."));
    }
    let slive = manager::live(&cfg.source.conn)?;
    let tlive = manager::live(&cfg.target.conn)?;
    if tlive.read_only() {
        return Err(SqlError::new(403, "The target connection is read-only."));
    }
    let (from, to) = (slive.kind, tlive.kind);
    let (sd, td) = (dialect(from), dialect(to));
    if cfg.mode == Mode::Upsert && upsert_clause(td, &["a".into(), "b".into()], &["a".into()]).is_none() {
        return Err(SqlError::bad(format!("Upsert is not available for {}: choose Append or Truncate first.", to.label())));
    }
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let r = transfer_with(cfg, (from, to), (sd, td), (&src, &tgt), cancel, ev);
    src.close();
    tgt.close();
    r
}

fn transfer_with(cfg: &TransferCfg, kinds: (Kind, Kind), dialects: (&dyn Dialect, &dyn Dialect), clients: (&Client, &Client), cancel: &AtomicBool, ev: &mut dyn FnMut(XEv)) -> Res<()> {
    let (from, to) = kinds;
    // the structure of every source table first (for the order and the foreign keys)
    let mut infos = Vec::new();
    for t in &cfg.tables {
        infos.push(table_info(clients.0, dialects.0, &cfg.source.ctx(&t.source))?);
    }
    let maps: Vec<TableMap> = cfg.tables.iter().zip(&infos).map(|(t, info)| TableMap { columns: merge_columns(&t.columns, default_columns(from, to, info)), ..t.clone() }).collect();
    let names: HashMap<String, &TableMap> = maps.iter().map(|m| (m.source.clone(), m)).collect();
    let index: HashMap<&str, usize> = maps.iter().enumerate().map(|(i, m)| (m.source.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = infos.iter().map(|i| i.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
    let key = cfg.key();
    let mut progress = if cfg.resume { load_progress(&key) } else { HashMap::new() };
    if progress.values().any(|p| p.rows > 0 || p.done) {
        ev(XEv::Log(format!("Continuing an interrupted transfer ({} tables already started).", progress.len())));
    }
    let order = topo_order(&deps);
    // what replaces or empties tables goes first, children before parents (their foreign keys allow no other way)
    let fresh: Vec<usize> = order.iter().copied().filter(|&i| progress.get(&maps[i].target).is_none_or(|p| p.rows == 0 && p.last_key.is_none() && !p.done)).collect();
    prepare_targets(cfg, dialects.1, clients.1, &maps, &fresh, ev)?;
    let mut failed = 0;
    for i in order {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let map = &maps[i];
        let prog = progress.get(&map.target).cloned().unwrap_or_default();
        if prog.done {
            ev(XEv::Log(format!("{}: already copied ({} rows), skipped.", map.target, prog.rows)));
            ev(XEv::Done { table: i, ok: true });
            continue;
        }
        let job = TableJob { cfg, kinds, dialects, clients, info: &infos[i], map, names: &names };
        let r = job.run(
            prog,
            cancel,
            &mut |p: &TableProgress| {
                progress.insert(map.target.clone(), p.clone());
                save_progress(&key, &progress);
            },
            &mut |e| match e {
                XEv::Progress { rows, total, rate, .. } => ev(XEv::Progress { table: i, rows, total, rate }),
                other => ev(other),
            },
        );
        match r {
            Ok(()) => ev(XEv::Done { table: i, ok: true }),
            Err(e) => {
                failed += 1;
                ev(XEv::Log(format!("{}: {}", map.target, e.message)));
                ev(XEv::Done { table: i, ok: false });
                if cfg.stop_on_error {
                    return Err(SqlError::new(e.status, format!("{} failed: {}", map.target, e.message)));
                }
            }
        }
    }
    if cancel.load(Ordering::SeqCst) {
        ev(XEv::Log("Stopped. Start it again (with \"Continue where it stopped\") to go on from here.".into()));
        return Err(SqlError::new(499, "Stopped."));
    }
    if failed > 0 {
        return Err(SqlError::bad(format!("{failed} table{} failed.", if failed == 1 { "" } else { "s" })));
    }
    clear_progress(&key);
    let _ = to;
    Ok(())
}

/// Replace: drops the target tables that exist; Truncate: empties them (children first). The tables are those of
/// `fresh` (not started before).
fn prepare_targets(cfg: &TransferCfg, td: &dyn Dialect, tgt: &Client, maps: &[TableMap], fresh: &[usize], ev: &mut dyn FnMut(XEv)) -> Res<()> {
    if !matches!(cfg.mode, Mode::Replace | Mode::Truncate) || (cfg.mode == Mode::Truncate && !cfg.data) {
        return Ok(());
    }
    let mut there = Vec::new();
    for &i in fresh.iter().rev() {
        let ctx = cfg.target.ctx(&maps[i].target);
        if exists(td, tgt, &ctx)? {
            there.push(ctx);
        }
    }
    if there.is_empty() {
        return Ok(());
    }
    let run = |sql: String, ev: &mut dyn FnMut(XEv)| -> Res<()> {
        ev(XEv::Log(format!("{sql};")));
        tgt.exec(&sql, &[]).map(|_| ())
    };
    if cfg.mode == Mode::Replace {
        for ctx in &there {
            run(td.drop_sql(ctx, "table")?, ev)?;
        }
        return Ok(());
    }
    match td.kind().family() {
        Kind::Postgres => {
            let names = there.iter().map(|c| td.name(c)).collect::<Res<Vec<_>>>()?;
            run(format!("TRUNCATE TABLE {}", names.join(", ")), ev)?;
        }
        Kind::Mysql => {
            tgt.exec("SET FOREIGN_KEY_CHECKS = 0", &[])?;
            let r = there.iter().try_for_each(|ctx| run(td.truncate_sql(ctx)?, ev));
            let _ = tgt.exec("SET FOREIGN_KEY_CHECKS = 1", &[]);
            r?;
        }
        _ => {
            for ctx in &there {
                run(td.truncate_sql(ctx)?, ev)?;
            }
        }
    }
    Ok(())
}

fn exists(d: &dyn Dialect, c: &Client, ctx: &Ctx) -> Res<bool> {
    match d.table(c, ctx) {
        Ok(_) => Ok(true),
        Err(e) if e.status == 404 => Ok(false),
        Err(e) => Err(e),
    }
}

/// One table of a running transfer.
struct TableJob<'a> {
    cfg: &'a TransferCfg,
    kinds: (Kind, Kind),
    dialects: (&'a dyn Dialect, &'a dyn Dialect),
    clients: (&'a Client, &'a Client),
    info: &'a TableInfo,
    map: &'a TableMap,
    names: &'a HashMap<String, &'a TableMap>,
}

impl TableJob<'_> {
    fn run(&self, mut prog: TableProgress, cancel: &AtomicBool, save: &mut dyn FnMut(&TableProgress), ev: &mut dyn FnMut(XEv)) -> Res<()> {
        let (cfg, map, info) = (self.cfg, self.map, self.info);
        let ((from, to), (sd, td), (src, tgt)) = (self.kinds, self.dialects, self.clients);
        let tctx = cfg.target.ctx(&map.target);
        let tname = td.name(&tctx)?;
        let started = prog.rows > 0 || prog.last_key.is_some();
        // the structure
        let mut notes = Vec::new();
        let spec = common::clean_spec(&target_spec(from, to, info, map, self.names, cfg.foreign_keys, &mut notes))?;
        for n in &notes {
            ev(XEv::Log(format!("Note: {n}")));
        }
        if !started {
            let there = exists(td, tgt, &tctx)?;
            let create = |ev: &mut dyn FnMut(XEv)| -> Res<()> {
                for s in td.create_sql(&cfg.target.base(), &spec)? {
                    ev(XEv::Log(format!("{};", s.shown)));
                    tgt.exec(&s.sql, &[])?;
                }
                Ok(())
            };
            // Replace and Truncate did their part before (prepare_targets)
            match (cfg.mode, there) {
                (Mode::Create, true) => return Err(SqlError::new(409, format!("{} already exists on the target (choose Replace, Append or Truncate first).", map.target))),
                (_, false) => create(ev)?,
                _ => {}
            }
        }
        if !cfg.data {
            prog.done = true;
            save(&prog);
            ev(XEv::Log(format!("{}: structure created.", map.target)));
            return Ok(());
        }
        // the rows
        let cols: Vec<&ColMap> = map.columns.iter().filter(|c| c.include).collect();
        if cols.is_empty() {
            return Err(SqlError::bad("No column is copied."));
        }
        let tcols: Vec<(String, String)> = cols.iter().map(|c| (c.target.clone(), c.type_.clone())).collect();
        let key = info.key().unwrap_or_default();
        let key_at: Vec<usize> = key.iter().filter_map(|k| cols.iter().position(|c| &c.source == k)).collect();
        let keyed = !key.is_empty() && key_at.len() == key.len();
        let upsert_key: Option<Vec<String>> = (cfg.mode == Mode::Upsert).then(|| key.iter().filter_map(|k| cols.iter().find(|c| &c.source == k).map(|c| c.target.clone())).collect());
        if upsert_key.as_ref().is_some_and(|k| k.is_empty()) {
            return Err(SqlError::bad(format!("{} has no key to upsert by.", map.source)));
        }
        let sctx = cfg.source.ctx(&map.source);
        let sname = sd.name(&sctx)?;
        let total = src.exec(&common::count_sql(sd, &sctx, "")?, &[]).ok().and_then(|r| r.rows.first().and_then(|r| r.first()).and_then(|v| v.full_text().parse::<u64>().ok()));
        let list: Vec<String> = cols.iter().map(|c| sd.q(&c.source)).collect();
        let mut sql = format!("SELECT {} FROM {sname}", list.join(", "));
        if keyed {
            if let Some(last) = prog.last_key.as_ref().filter(|l| l.len() == key.len()) {
                sql.push_str(&format!(" WHERE {}", after_key(sd, &key, last)));
            }
            sql.push_str(&format!(" ORDER BY {}", key.iter().map(|k| sd.q(k)).collect::<Vec<_>>().join(", ")));
        }
        let mut skip = if keyed { 0 } else { prog.rows };
        if skip > 0 {
            ev(XEv::Log(format!("{}: no key, skipping the {skip} rows copied before (in the order the database reads them).", map.target)));
        }
        let auto: Vec<String> = info.columns.iter().filter(|c| c.auto_increment).filter_map(|c| cols.iter().find(|m| m.source == c.name).map(|m| m.target.clone())).collect();
        if to == Kind::Mssql && !auto.is_empty() {
            let _ = tgt.exec(&format!("SET IDENTITY_INSERT {tname} ON"), &[]);
        }
        let per = rows_per_insert(to, tcols.len(), cfg.batch);
        let t0 = Instant::now();
        let base = prog.rows;
        let mut reader = src.run(&sql, true)?;
        let mut buf: Vec<Vec<Value>> = Vec::new();
        let mut errors = 0usize;
        let mut finished = false;
        while !finished {
            if cancel.load(Ordering::SeqCst) {
                reader.close();
                break;
            }
            match reader.read(cfg.batch.max(1))? {
                Ev::Rows(rows) => {
                    for r in rows {
                        if skip > 0 {
                            skip -= 1;
                        } else {
                            buf.push(r);
                        }
                    }
                }
                Ev::Done => finished = true,
                _ => {}
            }
            while buf.len() >= cfg.batch || (finished && !buf.is_empty()) {
                let n = buf.len().min(cfg.batch);
                let chunk: Vec<Vec<Value>> = buf.drain(..n).collect();
                let last: Option<Vec<Value>> = chunk.last().map(|r| key_at.iter().map(|&i| r.get(i).cloned().unwrap_or(Value::Null)).collect());
                let bad = write_batch(td, tgt, &tname, &tcols, &chunk, per, upsert_key.as_deref(), cfg.stop_on_error, ev)?;
                errors += bad;
                prog.failed += bad as u64;
                // (the rows that were written: the failed ones are not counted as copied)
                prog.rows += (chunk.len() - bad.min(chunk.len())) as u64;
                if keyed {
                    prog.last_key = last;
                }
                save(&prog);
                let secs = t0.elapsed().as_secs_f64().max(0.001);
                ev(XEv::Progress { table: 0, rows: prog.rows, total, rate: (prog.rows - base) as f64 / secs });
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
        if to == Kind::Mssql && !auto.is_empty() {
            let _ = tgt.exec(&format!("SET IDENTITY_INSERT {tname} OFF"), &[]);
        }
        if !finished {
            return Ok(()); // stopped: the progress is saved
        }
        // identity columns of PostgreSQL go on after the copied values
        if to.family() == Kind::Postgres && to != Kind::Cockroach {
            for col in &auto {
                let sql = format!("SELECT setval(pg_get_serial_sequence({}, {}), GREATEST(COALESCE(MAX({}), 0), 1)) FROM {tname}", td.str_lit(&tname), td.str_lit(col), td.q(col));
                if let Err(e) = tgt.exec(&sql, &[]) {
                    ev(XEv::Log(format!("{}: could not move the sequence of {col} on: {}", map.target, e.message)));
                }
            }
        }
        // done only when every row went in: a table with failed rows was saved as done, and the next run (resume is
        // the default, also for scheduled tasks) said "already copied" and reported success with those rows missing
        prog.done = prog.failed == 0;
        save(&prog);
        ev(XEv::Log(format!("{}: {} rows in {:.1} s{}.", map.target, prog.rows, t0.elapsed().as_secs_f64(), if errors > 0 { format!(", {errors} rows failed") } else { String::new() })));
        if errors > 0 {
            return Err(SqlError::bad(format!("{errors} rows could not be written.")));
        }
        if prog.failed > 0 {
            return Err(SqlError::bad(format!("{} rows could not be written in an earlier run and are still missing: fix their cause and run the transfer again from the start (without \"resume\").", prog.failed)));
        }
        Ok(())
    }
}

/// Writes rows in one transaction (several INSERTs when the engine limits the parameters). When it fails and the
/// transfer goes on after errors, the rows are written one by one and the failing ones counted.
#[allow(clippy::too_many_arguments)]
fn write_batch(td: &dyn Dialect, tgt: &Client, table: &str, cols: &[(String, String)], rows: &[Vec<Value>], per: usize, upsert: Option<&[String]>, stop_on_error: bool, ev: &mut dyn FnMut(XEv)) -> Res<usize> {
    let kind = td.kind();
    let params_of = |rows: &[Vec<Value>]| -> Vec<Value> { rows.iter().flat_map(|r| r.iter().cloned().zip(cols).map(|(v, (_, t))| coerce(v, t, kind))).collect() };
    let tx = kind != Kind::Clickhouse;
    let run = || -> Res<()> {
        if tx {
            tgt.exec(td.begin(), &[])?;
        }
        for chunk in rows.chunks(per.max(1)) {
            let sql = insert_sql(td, table, cols, chunk.len(), upsert).ok_or_else(|| SqlError::bad("Upsert is not available here."))?;
            tgt.exec(&sql, &params_of(chunk))?;
        }
        if tx {
            tgt.exec(td.commit(), &[])?;
        }
        Ok(())
    };
    match run() {
        Ok(()) => Ok(0),
        Err(e) => {
            if tx {
                let _ = tgt.exec(td.rollback(), &[]);
            }
            if stop_on_error {
                return Err(e);
            }
            ev(XEv::Log(format!("A batch failed ({}); writing its rows one by one.", e.message)));
            let one = insert_sql(td, table, cols, 1, upsert).unwrap_or_default();
            let mut failed = 0;
            for r in rows {
                if let Err(e) = tgt.exec(&one, &params_of(std::slice::from_ref(r))) {
                    failed += 1;
                    if failed <= 20 {
                        ev(XEv::Log(format!("Row failed: {}", e.message)));
                    }
                }
            }
            Ok(failed)
        }
    }
}

/// Runs a saved transfer task (headless: no UI). The task's config is `TransferCfg::to_json`.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = TransferCfg::from_json(&task.config);
    if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
        return Err(SqlError::bad("The task has no source or target connection."));
    }
    ensure_connected(&cfg.source.conn)?;
    ensure_connected(&cfg.target.conn)?;
    log(&format!("Transfer of {} table{} ({}).", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.mode.label()));
    let mut last_log = Instant::now();
    run_transfer(&cfg, cancel, &mut |e| match e {
        XEv::Log(s) => log(&s),
        XEv::Progress { table, rows, total, rate } => {
            if last_log.elapsed().as_secs() >= 10 {
                last_log = Instant::now();
                let name = cfg.tables.get(table).map(|t| t.target.as_str()).unwrap_or("");
                log(&format!("{name}: {rows}{} rows, {rate:.0} rows/s", total.map(|t| format!(" of {t}")).unwrap_or_default()));
            }
        }
        XEv::Done { .. } => {}
    })
}

/// Live checks against the shared test servers (NX_T_LIVE=1 cargo test sql_live -- --ignored --test-threads=1).
#[cfg(test)]
mod live;

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, t: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: t.into(), nullable: true, ..Default::default() }
    }

    #[test]
    fn sql_transfer_cfg_roundtrip() {
        let cfg = TransferCfg {
            source: Place { conn: "a".into(), db: Some("shop".into()), schema: None },
            target: Place { conn: "b".into(), db: None, schema: Some("public".into()) },
            tables: vec![TableMap { source: "t".into(), target: "t2".into(), columns: vec![ColMap { source: "id".into(), source_type: "int".into(), target: "ident".into(), type_: "bigint".into(), include: true, note: None }] }],
            mode: Mode::Upsert,
            batch: 250,
            stop_on_error: false,
            data: true,
            resume: false,
            foreign_keys: false,
        };
        assert_eq!(TransferCfg::from_json(&cfg.to_json()), cfg);
        assert_eq!(Mode::parse("truncate"), Mode::Truncate);
        assert_eq!(Mode::parse("?"), Mode::Create);
    }

    #[test]
    fn sql_transfer_defaults() {
        assert_eq!(map_default(Kind::Postgres, Kind::Mysql, "'abc'::character varying").unwrap(), "'abc'");
        assert_eq!(map_default(Kind::Postgres, Kind::Sqlite, "now()").unwrap(), "CURRENT_TIMESTAMP");
        assert_eq!(map_default(Kind::Mysql, Kind::Postgres, "current_timestamp()").unwrap(), "CURRENT_TIMESTAMP");
        assert_eq!(map_default(Kind::Postgres, Kind::Mysql, "(-1)").unwrap(), "-1");
        assert_eq!(map_default(Kind::Postgres, Kind::Mysql, "true").unwrap(), "1");
        assert_eq!(map_default(Kind::Mysql, Kind::Postgres, "b'1'").unwrap(), "TRUE");
        assert_eq!(map_default(Kind::Mysql, Kind::Postgres, "'it''s'").unwrap(), "'it''s'");
        assert_eq!(map_default(Kind::Postgres, Kind::Mysql, "'a\\b'::text").unwrap(), "'a\\\\b'");
        assert!(map_default(Kind::Postgres, Kind::Mysql, "nextval('t_id_seq'::regclass)").is_err());
        assert!(map_default(Kind::Postgres, Kind::Mysql, "gen_random_uuid()").is_err());
        assert_eq!(map_default(Kind::Mysql, Kind::Tidb, "uuid()").unwrap(), "uuid()");
        assert_eq!(fit_default("1", "boolean", Kind::Postgres), "TRUE");
        assert_eq!(fit_default("FALSE", "tinyint(1)", Kind::Mysql), "0");
        assert_eq!(fit_default("1", "int", Kind::Postgres), "1");
        assert!(is_number("12.5") && is_number("-3") && !is_number("1.2.3") && !is_number("."));
    }

    #[test]
    fn sql_transfer_insert_text() {
        let pg = dialect(Kind::Postgres);
        let cols = vec![("id".to_string(), "integer".to_string()), ("name".to_string(), "text".to_string())];
        assert_eq!(insert_sql(pg, "\"public\".\"t\"", &cols, 2, None).unwrap(), "INSERT INTO \"public\".\"t\" (\"id\", \"name\") VALUES (CAST($1 AS integer), CAST($2 AS text)), (CAST($3 AS integer), CAST($4 AS text))");
        assert_eq!(insert_sql(pg, "t", &cols, 1, Some(&["id".to_string()])).unwrap(), "INSERT INTO t (\"id\", \"name\") VALUES (CAST($1 AS integer), CAST($2 AS text)) ON CONFLICT (\"id\") DO UPDATE SET \"name\" = excluded.\"name\"");
        let my = dialect(Kind::Mysql);
        assert_eq!(insert_sql(my, "`d`.`t`", &cols, 2, Some(&["id".to_string()])).unwrap(), "INSERT INTO `d`.`t` (`id`, `name`) VALUES (?, ?), (?, ?) ON DUPLICATE KEY UPDATE `name` = VALUES(`name`)");
        let lite = dialect(Kind::Sqlite);
        assert!(insert_sql(lite, "\"t\"", &cols, 1, None).unwrap().ends_with("VALUES (?, ?)"));
        assert_eq!(cast_type("bigserial"), "bigint");
        assert_eq!(rows_per_insert(Kind::Mssql, 10, 5000), 200);
        assert_eq!(rows_per_insert(Kind::Mysql, 10, 500), 500);
        assert_eq!(rows_per_insert(Kind::Sqlite, 40_000, 500), 1);
    }

    #[test]
    fn sql_transfer_coerce() {
        assert_eq!(coerce(Value::Int(1), "boolean", Kind::Postgres), Value::Bool(true));
        assert_eq!(coerce(Value::Text("f".into()), "tinyint(1)", Kind::Mysql), Value::Bool(false));
        assert_eq!(coerce(Value::Bool(true), "int", Kind::Mysql), Value::Int(1));
        assert_eq!(coerce(Value::Text("2026-01-02 03:04:05+00".into()), "datetime", Kind::Mysql), Value::Text("2026-01-02 03:04:05".into()));
        assert_eq!(coerce(Value::Text("2026-01-02T03:04:05.25Z".into()), "TEXT", Kind::Sqlite), Value::Text("2026-01-02T03:04:05.25Z".into()));
        assert_eq!(coerce(Value::Text("2026-01-02 03:04:05-07:00".into()), "timestamp", Kind::Postgres), Value::Text("2026-01-02 03:04:05-07:00".into()));
        assert_eq!(coerce(Value::Text("ab".into()), "bytea", Kind::Postgres), Value::Bin { bytes: b"ab".to_vec(), size: 2 });
        assert_eq!(holds("numeric(10,2)"), Holds::Num);
        assert_eq!(holds("bigint unsigned"), Holds::Int);
        assert_eq!(holds("character varying(20)"), Holds::Text);
        assert_eq!(holds("timestamp with time zone"), Holds::Time);
        assert_eq!(holds("longblob"), Holds::Bin);
    }

    #[test]
    fn sql_transfer_spec_and_order() {
        let parent = TableInfo { kind: "table".into(), name: "customers".into(), columns: vec![ColumnInfo { pk: true, nullable: false, auto_increment: true, ..col("id", "int") }, col("name", "varchar(50)")], ..Default::default() };
        let child = TableInfo {
            kind: "table".into(),
            name: "orders".into(),
            columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "int") }, col("customer_id", "int"), ColumnInfo { generated: Some("x".into()), ..col("twice", "int") }],
            indexes: vec![IndexInfo { name: "by_c".into(), columns: vec!["customer_id".into()], ..Default::default() }, IndexInfo { name: "PRIMARY".into(), columns: vec!["id".into()], primary: true, unique: true, ..Default::default() }],
            foreign_keys: vec![FkInfo { name: "fk_c".into(), columns: vec!["customer_id".into()], ref_table: "customers".into(), ref_columns: vec!["id".into()], on_update: "NO ACTION".into(), on_delete: "CASCADE".into(), ..Default::default() }],
            ..Default::default()
        };
        let mut pm = TableMap { source: "customers".into(), target: "clients".into(), columns: default_columns(Kind::Mysql, Kind::Postgres, &parent) };
        pm.columns[0].target = "client_id".into();
        let cm = TableMap { source: "orders".into(), target: "orders".into(), columns: default_columns(Kind::Mysql, Kind::Postgres, &child) };
        assert!(!cm.columns[2].include);
        let names: HashMap<String, &TableMap> = [("customers".to_string(), &pm), ("orders".to_string(), &cm)].into_iter().collect();
        let mut notes = Vec::new();
        let spec = target_spec(Kind::Mysql, Kind::Postgres, &child, &cm, &names, true, &mut notes);
        assert_eq!(spec.columns.len(), 2);
        assert_eq!(spec.indexes.len(), 1);
        assert_eq!(spec.foreign_keys[0].ref_table, "clients");
        assert_eq!(spec.foreign_keys[0].ref_columns, vec!["client_id".to_string()]);
        let pspec = target_spec(Kind::Mysql, Kind::Postgres, &parent, &pm, &names, true, &mut notes);
        assert!(pspec.columns[0].pk && pspec.columns[0].auto_increment && pspec.columns[0].name == "client_id");
        assert!(common::clean_spec(&spec).is_ok());
        let lone: HashMap<String, &TableMap> = [("orders".to_string(), &cm)].into_iter().collect();
        let mut notes = Vec::new();
        assert!(target_spec(Kind::Mysql, Kind::Postgres, &child, &cm, &lone, true, &mut notes).foreign_keys.is_empty());
        assert!(notes.iter().any(|n| n.contains("fk_c")));
        assert_eq!(topo_order(&[vec![1], vec![], vec![0, 1]]), vec![1, 0, 2]);
        assert_eq!(topo_order(&[vec![1], vec![0]]).len(), 2);
        // saved columns survive, new ones are added
        let mut saved = default_columns(Kind::Mysql, Kind::Postgres, &parent);
        saved[1].type_ = "text".into();
        saved.retain(|c| c.source != "id");
        let merged = merge_columns(&saved, default_columns(Kind::Mysql, Kind::Postgres, &parent));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].type_, "text");
    }

    #[test]
    fn sql_transfer_resume_bits() {
        let d = dialect(Kind::Postgres);
        assert_eq!(after_key(d, &["a".into()], &[Value::Int(5)]), "\"a\" > 5");
        assert_eq!(after_key(d, &["a".into(), "b".into()], &[Value::Int(5), Value::Text("x".into())]), "\"a\" > 5 OR (\"a\" = 5 AND \"b\" > 'x')");
        for v in [Value::Null, Value::Int(3), Value::Float(1.5), Value::Text("t".into()), Value::Bool(true), Value::Bin { bytes: vec![0, 255], size: 2 }] {
            assert_eq!(json_value(&value_json(&v)), v);
        }
        assert_eq!(strip_zone("2026-01-02T03:04:05"), "2026-01-02 03:04:05");
    }
}
