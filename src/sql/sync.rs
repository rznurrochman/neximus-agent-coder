//! Sync of the SQL menu: what the compare finds, applied to the databases, once, both ways, or every few minutes.
//!
//! Three modes, one configuration (`SyncCfg`, also the config of a saved task of kind "sync"):
//! - **oneway** (`oneway.rs`): the structure (tables only, or with views / routines) and / or the rows of the source
//!   are made the target's. A plan (the preview, "dry run") lists what would change; `apply` backs up the affected
//!   target tables first (dump.rs, built-in engine; a plain INSERT script for the engines it does not cover), runs
//!   the structure script, then the row statements in one transaction where the engine has them.
//! - **twoway** (`twoway.rs`): rows changed on either side go to the other, matched by key. What "changed" means
//!   comes from the last-sync snapshot of keys and row hashes kept per table pair in the data folder
//!   (<data>/sql/sync/<pair>/<table>.snap). Conflicts (changed on both sides, differently) follow the task's rule:
//!   source wins, newest wins (an updated-at column per table) or ask (the user picks per row; a scheduled run skips
//!   them and reports them). Deletes: see twoway.rs - a delete never wins over a change, and the first run never
//!   deletes anything.
//! - **continuous** (`continuous.rs`): every N minutes the new / changed rows of the source are copied to the
//!   target, found by a growing key (auto increment) or an updated-at column per table; a background job of the
//!   app (Background tasks menu) or the scheduled task. Deletes are not copied.
//!
//! Filters and mapping (`TableRule`, per table): which tables and columns, a WHERE per side, a table renamed on the
//! target, columns renamed, columns ignored in the compare and the sync.
//!
//! Safety: only the two places of the configuration are ever read or written (the source is written only in two-way
//! mode); a plan that drops something or deletes many rows is "destructive" and needs the typed name of the
//! database that loses data (`confirm_word`); a saved task runs destructive changes only when that was confirmed
//! when it was saved (`allow_destructive`), otherwise it stops and says so.
pub mod apply;
pub mod continuous;
#[cfg(test)]
mod live;
pub mod oneway;
pub mod twoway;

use super::client::{Client, Ev};
use super::copy::{self, Place};
use super::diff::{self, DataResult, RowDiff};
use super::dialect::{dialect, Dialect};
use super::tasks::Task;
use super::*;
use serde_json::{json, Value as J};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

// ---------- configuration ----------

/// The filters and the mapping of one table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableRule {
    /// the source table
    pub source: String,
    /// the target table ("" = the same name)
    pub target: String,
    /// the source columns synced (empty = all)
    pub columns: Vec<String>,
    /// source columns left out of the compare and the sync
    pub ignore: Vec<String>,
    /// source column -> target column
    pub rename: BTreeMap<String, String>,
    /// a WHERE on the source (SQL of the source, without the word WHERE)
    pub where_: String,
    /// a WHERE on the target ("" = the source's, when no column is renamed)
    pub target_where: String,
    /// the source column that holds when a row last changed (newest wins, continuous "updated")
    pub updated_at: String,
    /// continuous: key | updated
    pub detect: String,
}

impl TableRule {
    pub fn new(table: &str) -> TableRule {
        TableRule { source: table.into(), ..Default::default() }
    }
    pub fn target_name(&self) -> &str {
        if self.target.trim().is_empty() {
            &self.source
        } else {
            self.target.trim()
        }
    }
    pub fn to_json(&self) -> J {
        json!({ "source": self.source, "target": self.target, "columns": self.columns, "ignore": self.ignore, "rename": self.rename,
                "where": self.where_, "targetWhere": self.target_where, "updatedAt": self.updated_at, "detect": self.detect })
    }
    pub fn from_json(v: &J) -> TableRule {
        let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
        let rename = v["rename"].as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|x| (k.trim().to_string(), x.trim().to_string()))).filter(|(k, x)| !k.is_empty() && !x.is_empty() && k != x).collect()).unwrap_or_default();
        TableRule {
            source: s("source"),
            target: s("target"),
            columns: list("columns"),
            ignore: list("ignore"),
            rename,
            where_: s("where"),
            target_where: s("targetWhere"),
            updated_at: s("updatedAt"),
            detect: if s("detect") == "updated" { "updated".into() } else { "key".into() },
        }
    }
}

/// A sync: where from, where to, how, and which tables.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncCfg {
    /// oneway | twoway | continuous
    pub mode: String,
    pub source: Place,
    pub target: Place,
    /// empty = every table of the source
    pub tables: Vec<TableRule>,
    /// oneway: make the target's structure like the source's first (tables)
    pub schema: bool,
    /// oneway structure: views, routines, triggers and sequences too
    pub objects: bool,
    /// oneway structure: drop what only the target has (only among the chosen tables)
    pub drops: bool,
    /// oneway: the rows
    pub data: bool,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
    /// twoway: source | newest | ask
    pub conflict: String,
    /// back up the affected tables before changing them
    pub backup: bool,
    /// continuous: minutes between runs
    pub interval_min: u32,
    /// continuous: rows read per table and query
    pub batch: u64,
    /// a saved task that only reports what would change
    pub dry_run: bool,
    /// a saved task may run destructive changes (confirmed by typing the name when it was saved)
    pub allow_destructive: bool,
}

impl Default for SyncCfg {
    fn default() -> SyncCfg {
        SyncCfg {
            mode: "oneway".into(),
            source: Place::default(),
            target: Place::default(),
            tables: Vec::new(),
            schema: false,
            objects: false,
            drops: false,
            data: true,
            insert: true,
            update: true,
            delete: false,
            conflict: "source".into(),
            backup: true,
            interval_min: 5,
            batch: 50_000,
            dry_run: false,
            allow_destructive: false,
        }
    }
}

impl SyncCfg {
    pub fn to_json(&self) -> J {
        json!({
            "mode": self.mode, "source": self.source.to_json(), "target": self.target.to_json(),
            "tables": self.tables.iter().map(TableRule::to_json).collect::<Vec<_>>(),
            "schema": self.schema, "objects": self.objects, "drops": self.drops, "data": self.data,
            "insert": self.insert, "update": self.update, "delete": self.delete, "conflict": self.conflict,
            "backup": self.backup, "intervalMin": self.interval_min, "batch": self.batch, "dryRun": self.dry_run,
            "allowDestructive": self.allow_destructive,
        })
    }
    pub fn from_json(v: &J) -> SyncCfg {
        let d = SyncCfg::default();
        let b = |k: &str, def: bool| v[k].as_bool().unwrap_or(def);
        let mode = match v["mode"].as_str().unwrap_or("") {
            "twoway" => "twoway",
            "continuous" => "continuous",
            _ => "oneway",
        };
        let conflict = match v["conflict"].as_str().unwrap_or("") {
            "newest" => "newest",
            "ask" => "ask",
            _ => "source",
        };
        SyncCfg {
            mode: mode.into(),
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            tables: v["tables"].as_array().map(|a| a.iter().map(TableRule::from_json).filter(|r| !r.source.is_empty()).collect()).unwrap_or_default(),
            schema: b("schema", d.schema),
            objects: b("objects", d.objects),
            drops: b("drops", d.drops),
            data: b("data", d.data),
            insert: b("insert", d.insert),
            update: b("update", d.update),
            delete: b("delete", d.delete),
            conflict: conflict.into(),
            backup: b("backup", d.backup),
            interval_min: v["intervalMin"].as_u64().map(|n| n.clamp(1, 24 * 60) as u32).unwrap_or(d.interval_min),
            batch: v["batch"].as_u64().map(|n| n.clamp(100, 1_000_000)).unwrap_or(d.batch),
            dry_run: b("dryRun", d.dry_run),
            allow_destructive: b("allowDestructive", d.allow_destructive),
        }
    }

    /// The same two places (the checks of "never touch a database the user did not pick").
    pub fn check(&self) -> Res<()> {
        if self.source.conn.is_empty() || self.target.conn.is_empty() {
            return Err(SqlError::bad("Choose the source and the target."));
        }
        if self.source == self.target {
            let same_tables = self.tables.is_empty() || self.tables.iter().any(|r| r.source == r.target_name());
            if same_tables {
                return Err(SqlError::bad("The source and the target are the same database: choose another target (or rename every table on the target)."));
            }
        }
        if self.mode == "oneway" && !self.schema && !self.data {
            return Err(SqlError::bad("Tick the structure, the rows or both."));
        }
        let mut seen = HashSet::new();
        for r in &self.tables {
            if !seen.insert(r.target_name().to_string()) {
                return Err(SqlError::bad(format!("Two tables go to the same target table {}.", r.target_name())));
            }
            for w in [&r.where_, &r.target_where] {
                if w.contains(';') {
                    return Err(SqlError::bad(format!("The filter of {} has a ';': write one condition, without WHERE.", r.source)));
                }
            }
        }
        Ok(())
    }

    /// A short line: "shop (MySQL) → shop_copy (PostgreSQL), 3 tables".
    pub fn label(&self) -> String {
        format!("{} → {}{}", place_label(&self.source), place_label(&self.target), if self.tables.is_empty() { String::new() } else { format!(", {}", plural(self.tables.len(), "table")) })
    }
}

pub fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The connection's saved name (works without the app).
pub fn conn_name(id: &str) -> String {
    if let Ok(l) = manager::live(id) {
        if let Ok(n) = l.name.lock() {
            if !n.is_empty() {
                return n.clone();
            }
        }
    }
    super::tasks::store_items("databases").into_iter().find(|d| d["id"].as_str() == Some(id)).and_then(|d| d["name"].as_str().map(String::from)).unwrap_or_else(|| id.to_string())
}

/// "connection / db.schema" as people read it.
pub fn place_label(p: &Place) -> String {
    let mut s = conn_name(&p.conn);
    if let Some(db) = &p.db {
        s.push_str(&format!(" / {db}"));
    }
    if let Some(sc) = &p.schema {
        s.push_str(&format!(".{sc}"));
    }
    s
}

/// The word to type before a destructive apply: the name of the database that loses data.
pub fn confirm_word(p: &Place) -> String {
    p.db.clone().or_else(|| p.schema.clone()).unwrap_or_else(|| conn_name(&p.conn))
}

// ---------- the columns of a table pair ----------

/// One synced column.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MapCol {
    pub src: String,
    pub tgt: String,
    pub src_type: String,
    pub tgt_type: String,
    /// the target column is filled by the database (identity / auto increment)
    pub tgt_auto: bool,
    /// the source column is (two-way: the source gets inserts too)
    pub src_auto: bool,
}

/// A table pair with its rule worked out against both structures.
#[derive(Debug, Clone, Default)]
pub struct Mapped {
    pub source: String,
    pub target: String,
    pub cols: Vec<MapCol>,
    /// indexes of the key columns in `cols`
    pub key: Vec<usize>,
    /// index of the updated-at column in `cols`
    pub updated: Option<usize>,
    pub src_where: String,
    pub tgt_where: String,
    /// the target table does not exist (yet)
    pub target_missing: bool,
    pub notes: Vec<String>,
}

impl Mapped {
    pub fn src_names(&self) -> Vec<&str> {
        self.cols.iter().map(|c| c.src.as_str()).collect()
    }
    pub fn tgt_names(&self) -> Vec<&str> {
        self.cols.iter().map(|c| c.tgt.as_str()).collect()
    }
    pub fn key_src(&self) -> Vec<&str> {
        self.key.iter().map(|&i| self.cols[i].src.as_str()).collect()
    }
    pub fn key_tgt(&self) -> Vec<&str> {
        self.key.iter().map(|&i| self.cols[i].tgt.as_str()).collect()
    }
    /// For diff::data_script writing the TARGET: (source name, target name, target type).
    pub fn to_target(&self) -> Vec<(String, String, String)> {
        self.cols.iter().map(|c| (c.src.clone(), c.tgt.clone(), c.tgt_type.clone())).collect()
    }
    /// For diff::data_script writing the SOURCE (two-way): (target name, source name, source type).
    pub fn to_source(&self) -> Vec<(String, String, String)> {
        self.cols.iter().map(|c| (c.tgt.clone(), c.src.clone(), c.src_type.clone())).collect()
    }
    /// A stable text of what decides the rows and their hashes (a changed mapping starts the state again).
    pub fn signature(&self) -> String {
        format!("{}>{}|{}|{}|{}|{}", self.source, self.target, self.cols.iter().map(|c| format!("{}>{}", c.src, c.tgt)).collect::<Vec<_>>().join(","), self.key.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(","), self.src_where, self.tgt_where)
    }
}

/// Works the rule out: the columns both sides have (renamed, chosen, ignored), the key of the source, the filters.
/// `t` None: the target table does not exist (its types come from the type mapping).
pub fn resolve(rule: &TableRule, s: &TableInfo, t: Option<&TableInfo>, from: Kind, to: Kind) -> Res<Mapped> {
    let key = s.key().ok_or_else(|| SqlError::bad(format!("{} has no primary key or unique key without NULLs: its rows cannot be matched.", s.name)))?;
    let find_src = |n: &str| s.columns.iter().find(|c| c.name == n).or_else(|| s.columns.iter().find(|c| c.name.eq_ignore_ascii_case(n)));
    for n in rule.columns.iter().chain(&rule.ignore).chain(rule.rename.keys()) {
        if find_src(n).is_none() {
            return Err(SqlError::bad(format!("{} has no column {n}.", s.name)));
        }
    }
    for k in &key {
        if rule.ignore.iter().any(|i| i.eq_ignore_ascii_case(k)) {
            return Err(SqlError::bad(format!("The key column {k} of {} cannot be ignored: rows are matched by it.", s.name)));
        }
    }
    let mut m = Mapped { source: s.name.clone(), target: rule.target_name().to_string(), target_missing: t.is_none(), ..Default::default() };
    let mapped_types = copy::default_columns(from, to, s);
    for c in &s.columns {
        if c.generated.is_some() {
            continue;
        }
        let is_key = key.contains(&c.name);
        let is_upd = !rule.updated_at.is_empty() && rule.updated_at.eq_ignore_ascii_case(&c.name);
        if !is_key && !is_upd {
            if !rule.columns.is_empty() && !rule.columns.iter().any(|x| x.eq_ignore_ascii_case(&c.name)) {
                continue;
            }
            if rule.ignore.iter().any(|x| x.eq_ignore_ascii_case(&c.name)) {
                continue;
            }
        }
        let want = rule.rename.get(&c.name).cloned().unwrap_or_else(|| c.name.clone());
        let (tgt, tgt_type, tgt_auto) = match t {
            Some(t) => match t.columns.iter().find(|x| x.name == want).or_else(|| t.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&want))) {
                Some(x) if x.generated.is_some() => {
                    m.notes.push(format!("{}.{} is computed on the target: left out.", m.target, x.name));
                    continue;
                }
                Some(x) => (x.name.clone(), x.type_.clone(), x.auto_increment),
                None => {
                    if is_key {
                        return Err(SqlError::bad(format!("The target table {} has no column {want} for the key.", m.target)));
                    }
                    m.notes.push(format!("The target table {} has no column {want}: left out.", m.target));
                    continue;
                }
            },
            None => (want.clone(), mapped_types.iter().find(|x| x.source == c.name).map(|x| x.type_.clone()).unwrap_or_else(|| c.type_.clone()), c.auto_increment),
        };
        m.cols.push(MapCol { src: c.name.clone(), tgt, src_type: c.type_.clone(), tgt_type, tgt_auto, src_auto: c.auto_increment });
    }
    m.key = key.iter().filter_map(|k| m.cols.iter().position(|c| &c.src == k)).collect();
    if m.key.len() != key.len() {
        return Err(SqlError::bad(format!("The key of {} ({}) is not among the synced columns.", s.name, key.join(", "))));
    }
    if !rule.updated_at.is_empty() {
        m.updated = m.cols.iter().position(|c| c.src.eq_ignore_ascii_case(&rule.updated_at));
        if m.updated.is_none() {
            return Err(SqlError::bad(format!("{} has no column {} (the updated-at column).", s.name, rule.updated_at)));
        }
    }
    m.src_where = rule.where_.trim().to_string();
    m.tgt_where = rule.target_where.trim().to_string();
    if m.tgt_where.is_empty() && !m.src_where.is_empty() {
        let renamed = m.cols.iter().any(|c| c.src != c.tgt);
        if renamed {
            return Err(SqlError::bad(format!("{}: columns are renamed on the target, so write the target's filter too.", s.name)));
        }
        m.tgt_where = m.src_where.clone();
    }
    Ok(m)
}

// ---------- reading rows ----------

/// SELECT the columns of a table, filtered, ordered.
pub fn select_sql(d: &dyn Dialect, ctx: &Ctx, cols: &[&str], where_: &str, order: &[&str]) -> Res<String> {
    let mut sql = format!("SELECT {} FROM {}", cols.iter().map(|c| d.q(c)).collect::<Vec<_>>().join(", "), d.name(ctx)?);
    if !where_.trim().is_empty() {
        sql.push_str(&format!(" WHERE ({})", where_.trim()));
    }
    if !order.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", order.iter().map(|c| d.q(c)).collect::<Vec<_>>().join(", ")));
    }
    Ok(sql)
}

/// Streams the rows of a statement to `f`.
pub fn stream(c: &Client, sql: &str, cancel: &AtomicBool, mut f: impl FnMut(Vec<Value>) -> Res<()>) -> Res<u64> {
    let mut r = c.run(sql, true)?;
    let mut n = 0u64;
    let out = (|| {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            match r.read(5000)? {
                Ev::Rows(rows) => {
                    for row in rows {
                        n += 1;
                        f(row)?;
                    }
                }
                Ev::Done => return Ok(n),
                _ => {}
            }
        }
    })();
    r.close();
    out
}

/// A row's key as one text (canonical cells joined by U+001F).
pub fn key_text(row: &[Value], key: &[usize]) -> String {
    key.iter().map(|&i| row.get(i).map(diff::canon).unwrap_or_default()).collect::<Vec<_>>().join("\u{1f}")
}

/// A stable 64-bit hash of a row (FNV-1a over the canonical cells; kept in snapshot files, so not std's hasher).
pub fn row_hash(row: &[Value]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in row {
        for b in diff::canon(v).bytes().chain(std::iter::once(0x1e)) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// A WHERE that matches these keys (key column names of that side, their types for the literals).
pub fn keys_where(d: &dyn Dialect, names: &[&str], types: &[&str], keys: &[Vec<Value>]) -> String {
    let lit = |v: &Value, i: usize| d.lit(&copy::coerce(v.clone(), types.get(i).copied().unwrap_or(""), d.kind()));
    if names.len() == 1 {
        return format!("{} IN ({})", d.q(names[0]), keys.iter().map(|k| lit(&k[0], 0)).collect::<Vec<_>>().join(", "));
    }
    keys.iter().map(|k| format!("({})", names.iter().enumerate().map(|(i, n)| format!("{} = {}", d.q(n), lit(&k[i], i))).collect::<Vec<_>>().join(" AND "))).collect::<Vec<_>>().join(" OR ")
}

/// The rows (these columns) of a table whose keys are among `keys`, by key text. No filter: the whole table.
/// `key_at`: where the key columns are in `cols`.
pub fn fetch_by_keys(c: &Client, d: &dyn Dialect, ctx: &Ctx, cols: &[&str], key_at: &[usize], types: &[&str], keys: &[Vec<Value>], cancel: &AtomicBool) -> Res<HashMap<String, Vec<Value>>> {
    let mut out = HashMap::new();
    let names: Vec<&str> = key_at.iter().map(|&i| cols[i]).collect();
    let ktypes: Vec<&str> = key_at.iter().map(|&i| types.get(i).copied().unwrap_or("")).collect();
    for part in keys.chunks(200) {
        let sql = select_sql(d, ctx, cols, &keys_where(d, &names, &ktypes, part), &[])?;
        stream(c, &sql, cancel, |row| {
            out.insert(key_text(&row, key_at), row);
            Ok(())
        })?;
    }
    Ok(out)
}

// ---------- a plan ----------

/// What happens to the rows of one table pair. Rows are in the order of `mapped.cols`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub insert: u64,
    pub update: u64,
    pub delete: u64,
    /// two-way: what the source gets
    pub src_insert: u64,
    pub src_update: u64,
    pub src_delete: u64,
    pub same: u64,
    pub conflicts: u64,
    /// rows left alone (outside a filter on the other side, a conflict skipped...)
    pub skipped: u64,
}

impl Counts {
    pub fn changes(&self) -> u64 {
        self.insert + self.update + self.delete + self.src_insert + self.src_update + self.src_delete
    }
    pub fn to_json(&self) -> J {
        json!({ "insert": self.insert, "update": self.update, "delete": self.delete, "sourceInsert": self.src_insert, "sourceUpdate": self.src_update, "sourceDelete": self.src_delete, "same": self.same, "conflicts": self.conflicts, "skipped": self.skipped })
    }
}

/// Who wins a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Source,
    Target,
    Skip,
}

impl Pick {
    pub fn key(self) -> &'static str {
        match self {
            Pick::Source => "source",
            Pick::Target => "target",
            Pick::Skip => "skip",
        }
    }
    pub fn parse(s: &str) -> Option<Pick> {
        match s {
            "source" => Some(Pick::Source),
            "target" => Some(Pick::Target),
            "skip" => Some(Pick::Skip),
            _ => None,
        }
    }
}

/// A row changed on both sides (two-way). `source` / `target`: the row there (None: deleted there).
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    /// "<source table>|<key text>": what a resolution names
    pub id: String,
    pub key: Vec<Value>,
    pub source: Option<Vec<Value>>,
    pub target: Option<Vec<Value>>,
    /// what the task's rule picks (ask: Skip)
    pub pick: Pick,
    pub why: String,
}

#[derive(Debug, Clone, Default)]
pub struct TablePlan {
    pub source: String,
    pub target: String,
    pub mapped: Option<Mapped>,
    /// what the target gets (values of the source, in `mapped.cols` order)
    pub to_target: Vec<RowDiff>,
    /// two-way: what the source gets (values of the target, in `mapped.cols` order)
    pub to_source: Vec<RowDiff>,
    pub counts: Counts,
    pub conflicts: Vec<Conflict>,
    /// oneway: the target table is created by the structure script first; its rows come after it
    pub create_rows: Option<u64>,
    /// more changes than one run keeps: the next run does the rest
    pub capped: bool,
    pub notes: Vec<String>,
    pub error: Option<String>,
    /// two-way: every key with its hashes (source, target, snapshot) and the snapshot to write
    pub keys: Option<twoway::Keys>,
}

/// A whole plan: the preview of a sync and what `apply` runs.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub cfg: Option<SyncCfg>,
    /// oneway: the structure script (target dialect) and its items in words
    pub schema: Vec<String>,
    pub schema_items: Vec<String>,
    /// oneway: the existing target tables the structure script changes or drops (they are backed up)
    pub schema_tables: Vec<String>,
    pub tables: Vec<TablePlan>,
    pub notes: Vec<String>,
    pub made_at: i64,
}

/// The size of the changes and whether they need the typed confirmation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Impact {
    pub changes: u64,
    pub deletes: u64,
    pub src_deletes: u64,
    pub drops: Vec<String>,
    pub destructive: bool,
    /// the place that loses data (the word to type is its name)
    pub victim_source: bool,
}

/// Destructive: any DROP, or deletes of 100 rows or more, or of 5 or more that are a fifth of the changes or more.
pub fn is_heavy(deletes: u64, changes: u64) -> bool {
    deletes >= 100 || (deletes >= 5 && deletes * 5 >= changes)
}

impl Plan {
    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for t in &self.tables {
            c.insert += t.counts.insert;
            c.update += t.counts.update;
            c.delete += t.counts.delete;
            c.src_insert += t.counts.src_insert;
            c.src_update += t.counts.src_update;
            c.src_delete += t.counts.src_delete;
            c.same += t.counts.same;
            c.conflicts += t.counts.conflicts;
            c.skipped += t.counts.skipped;
        }
        c
    }

    pub fn impact(&self) -> Impact {
        let c = self.counts();
        let drops: Vec<String> = self.schema.iter().filter(|s| is_drop(s)).map(|s| diff_one_line(s, 160)).collect();
        let changes = c.changes() + self.schema.iter().filter(|s| !s.starts_with("--")).count() as u64;
        let destructive = !drops.is_empty() || is_heavy(c.delete + c.src_delete, changes);
        Impact { changes, deletes: c.delete, src_deletes: c.src_delete, drops, destructive, victim_source: c.src_delete > c.delete }
    }

    /// Nothing would change.
    pub fn empty(&self) -> bool {
        self.schema.iter().all(|s| s.starts_with("--")) && self.tables.iter().all(|t| t.counts.changes() == 0 && t.create_rows.is_none_or(|n| n == 0))
    }
}

/// A statement that drops something (a table, a column, an object).
pub fn is_drop(sql: &str) -> bool {
    let u = sql.trim_start().to_ascii_uppercase();
    !u.starts_with("--") && (u.starts_with("DROP") || u.contains(" DROP COLUMN") || u.contains(" DROP ") && u.starts_with("ALTER TABLE") && !u.contains(" DROP DEFAULT") && !u.contains(" DROP NOT NULL") && !u.contains(" DROP CONSTRAINT") && !u.contains(" DROP INDEX") && !u.contains(" DROP CHECK") && !u.contains(" DROP FOREIGN KEY") && !u.contains(" DROP PRIMARY KEY"))
}

pub fn diff_one_line(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > n {
        format!("{}…", flat.chars().take(n).collect::<String>())
    } else {
        flat
    }
}

/// The rules of a configuration: its tables, or every table of the source.
pub fn rules(cfg: &SyncCfg, src: &Client) -> Res<Vec<TableRule>> {
    if !cfg.tables.is_empty() {
        return Ok(cfg.tables.clone());
    }
    let live = manager::live(&cfg.source.conn)?;
    let objs = live.dialect().objects(src, &cfg.source.base())?;
    Ok(objs.tables.unwrap_or_default().iter().map(|t| TableRule::new(&t.name)).collect())
}

/// The statements that write one side, from a table's changes. `cols`: (from name, written name, written type).
/// Adds what the engine needs around inserts: SQL Server's IDENTITY_INSERT, PostgreSQL's sequence after explicit
/// ids.
pub fn side_statements(d: &dyn Dialect, ctx: &Ctx, cols: Vec<(String, String, String)>, key: &[usize], diffs: &[RowDiff], auto: Option<&str>) -> Res<Vec<String>> {
    if diffs.is_empty() {
        return Ok(Vec::new());
    }
    let r = DataResult { columns: cols, key: key.to_vec(), diffs: diffs.to_vec(), ..Default::default() };
    let body = diff::data_script(d, ctx, &r, true, true, true)?;
    let inserts = diffs.iter().any(|x| matches!(x, RowDiff::Insert(_)));
    let mut out = Vec::new();
    let table = d.name(ctx)?;
    if inserts && auto.is_some() && d.kind() == Kind::Mssql {
        out.push(format!("SET IDENTITY_INSERT {table} ON"));
    }
    out.extend(body);
    if inserts {
        if let Some(col) = auto {
            match d.kind() {
                Kind::Mssql => out.push(format!("SET IDENTITY_INSERT {table} OFF")),
                Kind::Postgres => out.push(format!("SELECT setval(pg_get_serial_sequence({}, {}), GREATEST(COALESCE((SELECT MAX({}) FROM {table}), 0), 1))", d.str_lit(&table), d.str_lit(col), d.q(col))),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// The statements a plan runs on the target (and, two-way, on the source).
pub fn plan_statements(plan: &Plan, resolutions: &HashMap<String, Pick>) -> Res<(Vec<String>, Vec<String>)> {
    let cfg = plan.cfg.as_ref().ok_or_else(|| SqlError::bad("The plan has no configuration."))?;
    let (sk, tk) = (manager::live(&cfg.source.conn)?.kind, manager::live(&cfg.target.conn)?.kind);
    let (sd, td) = (dialect(sk), dialect(tk));
    let (mut to_t, mut to_s) = (Vec::new(), Vec::new());
    for t in &plan.tables {
        let Some(m) = &t.mapped else { continue };
        let (tt, ts) = if cfg.mode == "twoway" { twoway::with_resolutions(t, resolutions) } else { (t.to_target.clone(), t.to_source.clone()) };
        let auto_t = m.cols.iter().find(|c| c.tgt_auto).map(|c| c.tgt.as_str());
        to_t.extend(side_statements(td, &cfg.target.ctx(&m.target), m.to_target(), &m.key, &tt, auto_t)?);
        if !ts.is_empty() {
            let auto_s = m.cols.iter().find(|c| c.src_auto).map(|c| c.src.as_str());
            to_s.extend(side_statements(sd, &cfg.source.ctx(&m.source), m.to_source(), &m.key, &ts, auto_s)?);
        }
    }
    Ok((to_t, to_s))
}

// ---------- plan and apply, whatever the mode ----------

/// Makes the plan (the preview: nothing is changed). Continuous mode: what the next run would copy.
pub fn plan(cfg: &SyncCfg, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Plan> {
    cfg.check()?;
    copy::ensure_connected(&cfg.source.conn)?;
    copy::ensure_connected(&cfg.target.conn)?;
    let mut p = match cfg.mode.as_str() {
        "twoway" => twoway::plan(cfg, cancel, log)?,
        "continuous" => continuous::plan(cfg, cancel, log)?,
        _ => oneway::plan(cfg, cancel, log)?,
    };
    p.cfg = Some(cfg.clone());
    p.made_at = records::now_ms();
    Ok(p)
}

/// What an apply did.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub backups: Vec<String>,
    pub schema_statements: usize,
    pub target_statements: usize,
    pub source_statements: usize,
    pub counts: Counts,
    pub conflicts_skipped: Vec<Conflict>,
    pub notes: Vec<String>,
    pub ms: i64,
}

impl Summary {
    pub fn text(&self) -> String {
        let c = &self.counts;
        let mut s = format!("Target: {} inserted, {} updated, {} deleted.", c.insert, c.update, c.delete);
        if c.src_insert + c.src_update + c.src_delete > 0 {
            s.push_str(&format!(" Source: {} inserted, {} updated, {} deleted.", c.src_insert, c.src_update, c.src_delete));
        }
        if self.schema_statements > 0 {
            s.push_str(&format!(" {} structure statement{}.", self.schema_statements, if self.schema_statements == 1 { "" } else { "s" }));
        }
        if !self.conflicts_skipped.is_empty() {
            s.push_str(&format!(" {} conflict{} left for you to pick.", self.conflicts_skipped.len(), if self.conflicts_skipped.len() == 1 { "" } else { "s" }));
        }
        if !self.backups.is_empty() {
            s.push_str(&format!(" Backup: {}", self.backups.join(", ")));
        }
        s
    }
    pub fn to_json(&self) -> J {
        json!({
            "backups": self.backups, "schemaStatements": self.schema_statements, "targetStatements": self.target_statements,
            "sourceStatements": self.source_statements, "counts": self.counts.to_json(),
            "conflictsSkipped": self.conflicts_skipped.iter().map(|c| conflict_json(c, &[])).collect::<Vec<_>>(),
            "notes": self.notes, "ms": self.ms, "text": self.text(),
        })
    }
}

/// How an apply goes.
#[derive(Debug, Clone, Default)]
pub struct ApplyOpts {
    /// the typed word (compared with `confirm_word` of the side that loses data when the plan is destructive)
    pub confirm: String,
    /// a saved task whose destructive changes were confirmed when it was saved
    pub allow_destructive: bool,
    /// two-way, ask: the user's picks by conflict id
    pub resolutions: HashMap<String, Pick>,
    /// the label of the backup files ("" = the target's name)
    pub label: String,
}

/// Applies a plan (oneway / twoway). Continuous mode: copies (one run).
pub fn apply(plan: &Plan, opts: &ApplyOpts, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Summary> {
    let cfg = plan.cfg.clone().ok_or_else(|| SqlError::bad("The plan has no configuration."))?;
    let started = records::now_ms();
    let mut s = match cfg.mode.as_str() {
        "continuous" => continuous::run_once(&cfg, "", cancel, log)?,
        _ => apply::apply(plan, &cfg, opts, cancel, log)?,
    };
    s.ms = records::now_ms() - started;
    Ok(s)
}

/// The typed-confirmation check: Ok when the plan is not destructive, or the word / the task allows it.
pub fn check_confirm(cfg: &SyncCfg, impact: &Impact, opts: &ApplyOpts) -> Res<()> {
    if !impact.destructive || opts.allow_destructive {
        return Ok(());
    }
    let word = confirm_word(if impact.victim_source { &cfg.source } else { &cfg.target });
    if opts.confirm.trim() == word {
        return Ok(());
    }
    let what = if impact.drops.is_empty() { format!("deletes {} rows", impact.deletes + impact.src_deletes) } else { format!("drops {}", plural(impact.drops.len(), "object")) };
    Err(SqlError { detail: Some(word.clone()), ..SqlError::new(409, format!("This sync {what}. Type {word} to confirm.")) })
}

// ---------- JSON of a plan (the API, the reports) ----------

pub fn conflict_json(c: &Conflict, cols: &[MapCol]) -> J {
    let row = |r: &Option<Vec<Value>>| r.as_ref().map(|r| J::Array(r.iter().map(copy::value_json).collect())).unwrap_or(J::Null);
    json!({
        "id": c.id, "key": c.key.iter().map(copy::value_json).collect::<Vec<_>>(), "source": row(&c.source), "target": row(&c.target),
        "pick": c.pick.key(), "why": c.why, "columns": cols.iter().map(|m| m.src.clone()).collect::<Vec<_>>(),
    })
}

fn diff_json(d: &RowDiff) -> J {
    let row = |r: &[Value]| J::Array(r.iter().map(copy::value_json).collect());
    match d {
        RowDiff::Insert(r) => json!({ "kind": "insert", "row": row(r) }),
        RowDiff::Update { key, cells } => json!({ "kind": "update", "key": row(key), "cells": cells.iter().map(|(i, a, b)| json!({ "column": i, "new": copy::value_json(a), "old": copy::value_json(b) })).collect::<Vec<_>>() }),
        RowDiff::Delete { key, row: r } => json!({ "kind": "delete", "key": row(key), "row": row(r) }),
    }
}

/// The plan as the API answers it (rows shown up to `shown` per table and side).
pub fn plan_json(plan: &Plan, shown: usize) -> J {
    let impact = plan.impact();
    let cfg = plan.cfg.clone().unwrap_or_default();
    let word = confirm_word(if impact.victim_source { &cfg.source } else { &cfg.target });
    let tables: Vec<J> = plan
        .tables
        .iter()
        .map(|t| {
            let cols = t.mapped.as_ref().map(|m| m.cols.clone()).unwrap_or_default();
            json!({
                "source": t.source, "target": t.target, "counts": t.counts.to_json(), "createRows": t.create_rows, "capped": t.capped,
                "notes": t.notes, "error": t.error,
                "columns": cols.iter().map(|c| json!({ "source": c.src, "target": c.tgt, "sourceType": c.src_type, "targetType": c.tgt_type })).collect::<Vec<_>>(),
                "key": t.mapped.as_ref().map(|m| m.key.clone()).unwrap_or_default(),
                "toTarget": t.to_target.iter().take(shown).map(diff_json).collect::<Vec<_>>(),
                "toSource": t.to_source.iter().take(shown).map(diff_json).collect::<Vec<_>>(),
                "conflicts": t.conflicts.iter().take(shown.max(500)).map(|c| conflict_json(c, &cols)).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "mode": cfg.mode, "schema": plan.schema, "schemaItems": plan.schema_items, "tables": tables, "notes": plan.notes,
        "counts": plan.counts().to_json(), "empty": plan.empty(), "madeAt": plan.made_at,
        "impact": { "changes": impact.changes, "deletes": impact.deletes, "sourceDeletes": impact.src_deletes, "drops": impact.drops, "destructive": impact.destructive, "confirmWord": if impact.destructive { J::String(word) } else { J::Null } },
    })
}

/// The scripts of a plan as text (what the preview's Script view shows).
pub fn plan_script(plan: &Plan, resolutions: &HashMap<String, Pick>) -> Res<(String, String)> {
    let cfg = plan.cfg.as_ref().ok_or_else(|| SqlError::bad("The plan has no configuration."))?;
    let tk = manager::live(&cfg.target.conn)?.kind;
    let sk = manager::live(&cfg.source.conn)?.kind;
    let (t, s) = plan_statements(plan, resolutions)?;
    let mut target = String::new();
    if !plan.schema.is_empty() {
        target.push_str(&format!("-- structure\n{}\n\n", diff::script_text(tk, &plan.schema)));
    }
    if plan.tables.iter().any(|t| t.create_rows.is_some()) {
        target.push_str("-- the rows of the new tables are read again once they exist\n");
    }
    if !t.is_empty() {
        target.push_str(&format!("-- rows\n{}\n", diff::script_text(tk, &t)));
    }
    Ok((target, if s.is_empty() { String::new() } else { diff::script_text(sk, &s) }))
}

// ---------- saved tasks ----------

/// What the last run of each sync task found (counts, conflicts), for the screens and the API.
pub fn report_file(task_id: &str) -> std::path::PathBuf {
    records::sql_dir().join("sync").join("reports").join(format!("{}.json", task_id.replace(['/', '\\', '.'], "_")))
}

pub fn last_report(task_id: &str) -> Option<J> {
    crate::os::fs::read_to_string(report_file(task_id)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn write_report(task_id: &str, v: &J) {
    let p = report_file(task_id);
    if let Some(d) = p.parent() {
        let _ = crate::os::fs::create_dir_all(d);
    }
    let _ = crate::os::fs::write(p, serde_json::to_string_pretty(v).unwrap_or_default());
}

fn notify(title: &str, body: &str) {
    if !cfg!(test) && super::dump::find_local("notify-send").is_some() {
        let _ = crate::os::process::Command::new("notify-send").args(["-a", "Neximus", title, body]).status();
    }
}

/// The runner of the "sync" kind (tasks.rs): a dry run reports, a run applies (destructive changes only when the task
/// allows them), "ask" conflicts are skipped and reported; continuous: one incremental run.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = SyncCfg::from_json(&task.config);
    log(&format!("{} sync: {}\n", match cfg.mode.as_str() {
        "twoway" => "Two-way",
        "continuous" => "Continuous",
        _ => "One-way",
    }, cfg.label()));
    if cfg.mode == "continuous" && !cfg.dry_run {
        cfg.check()?;
        copy::ensure_connected(&cfg.source.conn)?;
        copy::ensure_connected(&cfg.target.conn)?;
        let s = continuous::run_once(&cfg, &task.id, cancel, log)?;
        write_report(&task.id, &json!({ "at": records::now_ms(), "summary": s.to_json() }));
        continuous::remember(&task.id, &s);
        return Ok(());
    }
    let p = plan(&cfg, cancel, log)?;
    let c = p.counts();
    for t in &p.tables {
        if let Some(e) = &t.error {
            log(&format!("{}: {e}\n", t.source));
        } else if t.counts.changes() > 0 || t.counts.conflicts > 0 || t.create_rows.is_some() {
            log(&format!("{} → {}: {}\n", t.source, t.target, counts_text(&t.counts, t.create_rows)));
        }
    }
    for n in &p.notes {
        log(&format!("Note: {n}\n"));
    }
    if cfg.dry_run || cfg.mode == "continuous" {
        let (script, sscript) = plan_script(&p, &HashMap::new()).unwrap_or_default();
        log(&format!("Dry run: nothing was changed.\n{}{}\n", script, if sscript.is_empty() { String::new() } else { format!("\n-- on the source\n{sscript}") }));
        write_report(&task.id, &json!({ "at": records::now_ms(), "dryRun": true, "plan": plan_json(&p, 50) }));
        return Ok(());
    }
    if p.empty() && c.conflicts == 0 {
        log("Already in sync.\n");
        write_report(&task.id, &json!({ "at": records::now_ms(), "summary": Summary::default().to_json() }));
        return Ok(());
    }
    let opts = ApplyOpts { allow_destructive: cfg.allow_destructive, label: task.name.clone(), ..Default::default() };
    let s = apply(&p, &opts, cancel, log)?;
    log(&format!("{}\n", s.text()));
    write_report(&task.id, &json!({ "at": records::now_ms(), "summary": s.to_json(), "conflicts": p.tables.iter().flat_map(|t| t.conflicts.iter().filter(|c| c.pick == Pick::Skip).map(|c| conflict_json(c, &t.mapped.as_ref().map(|m| m.cols.clone()).unwrap_or_default()))).take(500).collect::<Vec<_>>() }));
    if !s.conflicts_skipped.is_empty() {
        notify(&format!("SQL sync: {} conflicts to pick", s.conflicts_skipped.len()), &format!("{} - open the task in the SQL menu to choose per row.", task.name));
    }
    Ok(())
}

pub fn counts_text(c: &Counts, create: Option<u64>) -> String {
    let mut parts = Vec::new();
    if let Some(n) = create {
        parts.push(format!("created, {n} rows to copy"));
    }
    if c.insert + c.update + c.delete > 0 {
        parts.push(format!("+{} ~{} -{}", c.insert, c.update, c.delete));
    }
    if c.src_insert + c.src_update + c.src_delete > 0 {
        parts.push(format!("source +{} ~{} -{}", c.src_insert, c.src_update, c.src_delete));
    }
    if c.conflicts > 0 {
        parts.push(format!("{} conflict{}", c.conflicts, if c.conflicts == 1 { "" } else { "s" }));
    }
    if c.skipped > 0 {
        parts.push(format!("{} skipped", c.skipped));
    }
    if parts.is_empty() {
        "in sync".into()
    } else {
        parts.join(", ")
    }
}

/// The config of a saved sync task as the API takes it: "allowDestructive" only with the typed word (or kept from
/// the task it replaces when the places did not change).
pub fn cfg_for_api(b: &J, old: Option<&Task>) -> J {
    let mut cfg = SyncCfg::from_json(&b["config"]);
    if cfg.allow_destructive {
        let old_cfg = old.map(|o| SyncCfg::from_json(&o.config));
        let kept = old_cfg.is_some_and(|o| o.allow_destructive && o.source == cfg.source && o.target == cfg.target && o.mode == cfg.mode);
        let word = confirm_word(if cfg.mode == "twoway" { &cfg.source } else { &cfg.target });
        let typed = b["confirm"].as_str().is_some_and(|w| w.trim() == word) || b["config"]["confirm"].as_str().is_some_and(|w| w.trim() == word);
        if !kept && !typed {
            cfg.allow_destructive = false;
        }
    }
    cfg.to_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, t: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: t.into(), nullable: true, ..Default::default() }
    }

    fn table(name: &str, cols: Vec<ColumnInfo>) -> TableInfo {
        TableInfo { kind: "table".into(), name: name.into(), columns: cols, ..Default::default() }
    }

    #[test]
    fn sql_sync_cfg_round_trip() {
        let mut r = TableRule::new("users");
        r.target = "people".into();
        r.columns = vec!["id".into(), "email".into()];
        r.ignore = vec!["secret".into()];
        r.rename.insert("email".into(), "mail".into());
        r.where_ = "active = 1".into();
        r.updated_at = "changed".into();
        r.detect = "updated".into();
        let c = SyncCfg { mode: "twoway".into(), source: Place { conn: "a".into(), db: Some("shop".into()), schema: None }, target: Place { conn: "b".into(), db: None, schema: Some("public".into()) }, tables: vec![r], conflict: "newest".into(), interval_min: 7, ..Default::default() };
        assert_eq!(SyncCfg::from_json(&c.to_json()), c);
        let d = SyncCfg::from_json(&json!({}));
        assert_eq!((d.mode.as_str(), d.conflict.as_str(), d.backup, d.insert, d.delete, d.interval_min), ("oneway", "source", true, true, false, 5));
        assert_eq!(SyncCfg::from_json(&json!({"mode": "nope", "conflict": "x", "intervalMin": 0})).interval_min, 1);
    }

    #[test]
    fn sql_sync_check_never_the_same_place() {
        let p = Place { conn: "a".into(), db: Some("x".into()), schema: None };
        let mut c = SyncCfg { source: p.clone(), target: p.clone(), ..Default::default() };
        assert!(c.check().is_err());
        c.tables = vec![TableRule { source: "t".into(), target: "t_copy".into(), ..Default::default() }];
        assert!(c.check().is_ok());
        c.tables[0].where_ = "1=1; DROP TABLE t".into();
        assert!(c.check().is_err());
        c.tables[0].where_.clear();
        c.data = false;
        assert!(c.check().is_err());
    }

    #[test]
    fn sql_sync_resolve_mapping() {
        let s = table("users", vec![ColumnInfo { pk: true, nullable: false, auto_increment: true, ..col("id", "integer") }, col("email", "text"), col("secret", "text"), col("changed", "timestamp"), ColumnInfo { generated: Some("x".into()), ..col("calc", "int") }]);
        let t = table("people", vec![ColumnInfo { pk: true, nullable: false, ..col("ID", "bigint") }, col("mail", "varchar(100)"), col("secret", "text"), col("changed", "timestamp")]);
        let mut r = TableRule::new("users");
        r.target = "people".into();
        r.ignore = vec!["secret".into()];
        r.rename.insert("email".into(), "mail".into());
        r.updated_at = "changed".into();
        let m = resolve(&r, &s, Some(&t), Kind::Sqlite, Kind::Postgres).unwrap();
        assert_eq!(m.src_names(), vec!["id", "email", "changed"]);
        assert_eq!(m.tgt_names(), vec!["ID", "mail", "changed"]);
        assert_eq!(m.key, vec![0]);
        assert_eq!(m.updated, Some(2));
        assert_eq!(m.cols[1].tgt_type, "varchar(100)");
        // a filter with renamed columns needs the target's own
        r.where_ = "email LIKE '%@x'".into();
        assert!(resolve(&r, &s, Some(&t), Kind::Sqlite, Kind::Postgres).is_err());
        r.target_where = "mail LIKE '%@x'".into();
        assert_eq!(resolve(&r, &s, Some(&t), Kind::Sqlite, Kind::Postgres).unwrap().tgt_where, "mail LIKE '%@x'");
        // the key cannot be ignored; unknown columns are named
        let mut bad = TableRule::new("users");
        bad.ignore = vec!["id".into()];
        assert!(resolve(&bad, &s, Some(&t), Kind::Sqlite, Kind::Sqlite).is_err());
        bad.ignore = vec!["nope".into()];
        assert!(resolve(&bad, &s, Some(&t), Kind::Sqlite, Kind::Sqlite).unwrap_err().message.contains("nope"));
        // chosen columns: the key comes along; a missing target table maps the types
        let mut only = TableRule::new("users");
        only.columns = vec!["email".into()];
        let m = resolve(&only, &s, None, Kind::Sqlite, Kind::Sqlite).unwrap();
        assert_eq!(m.src_names(), vec!["id", "email"]);
        assert!(m.target_missing && m.cols[0].tgt_auto);
        // no key
        assert!(resolve(&TableRule::new("x"), &table("x", vec![col("a", "int")]), None, Kind::Sqlite, Kind::Sqlite).is_err());
    }

    #[test]
    fn sql_sync_hash_and_keys() {
        let a = vec![Value::Int(1), Value::Text("x".into())];
        let b = vec![Value::Float(1.0), Value::Text("x".into())];
        assert_eq!(row_hash(&a), row_hash(&b));
        assert_ne!(row_hash(&a), row_hash(&[Value::Int(1), Value::Text("y".into())]));
        // stable across builds (a snapshot file outlives the program)
        assert_eq!(row_hash(&[Value::Int(1)]), 0x07f8_a807_b4ba_2e06);
        assert_eq!(key_text(&a, &[0, 1]), "1\u{1f}x");
        let pg = dialect(Kind::Postgres);
        assert_eq!(keys_where(pg, &["id"], &["integer"], &[vec![Value::Int(1)], vec![Value::Int(2)]]), "\"id\" IN (1, 2)");
        assert_eq!(keys_where(pg, &["a", "b"], &["int", "text"], &[vec![Value::Int(1), Value::Text("x".into())]]), "(\"a\" = 1 AND \"b\" = 'x')");
        assert_eq!(select_sql(pg, &Ctx { name: Some("t".into()), ..Default::default() }, &["id", "n"], "n > 1", &["id"]).unwrap(), "SELECT \"id\", \"n\" FROM \"public\".\"t\" WHERE (n > 1) ORDER BY \"id\"");
    }

    #[test]
    fn sql_sync_destructive_rule_and_confirm() {
        assert!(!is_heavy(0, 10));
        assert!(!is_heavy(4, 4));
        assert!(is_heavy(5, 20));
        assert!(!is_heavy(5, 30));
        assert!(is_heavy(100, 100_000));
        assert!(is_drop("DROP TABLE \"x\""));
        assert!(is_drop("ALTER TABLE t DROP COLUMN c"));
        assert!(!is_drop("ALTER TABLE t ALTER COLUMN c DROP NOT NULL"));
        assert!(!is_drop("ALTER TABLE t DROP CONSTRAINT c"));
        assert!(!is_drop("-- DROP TABLE x"));
        let cfg = SyncCfg { target: Place { conn: "c".into(), db: Some("shop".into()), schema: None }, ..Default::default() };
        let imp = Impact { destructive: true, deletes: 200, ..Default::default() };
        let e = check_confirm(&cfg, &imp, &ApplyOpts::default()).unwrap_err();
        assert_eq!(e.status, 409);
        assert_eq!(e.detail.as_deref(), Some("shop"));
        assert!(check_confirm(&cfg, &imp, &ApplyOpts { confirm: "shop".into(), ..Default::default() }).is_ok());
        assert!(check_confirm(&cfg, &imp, &ApplyOpts { allow_destructive: true, ..Default::default() }).is_ok());
        assert!(check_confirm(&cfg, &Impact::default(), &ApplyOpts::default()).is_ok());
    }

    #[test]
    fn sql_sync_side_statements() {
        let pg = dialect(Kind::Postgres);
        let ctx = Ctx { schema: Some("public".into()), name: Some("t".into()), ..Default::default() };
        let cols = vec![("id".to_string(), "id".to_string(), "integer".to_string()), ("n".to_string(), "name".to_string(), "text".to_string())];
        let diffs = vec![RowDiff::Insert(vec![Value::Int(1), Value::Text("a".into())]), RowDiff::Update { key: vec![Value::Int(2)], cells: vec![(1, Value::Text("b".into()), Value::Text("c".into()))] }, RowDiff::Delete { key: vec![Value::Int(3)], row: vec![] }];
        let s = side_statements(pg, &ctx, cols.clone(), &[0], &diffs, Some("id")).unwrap();
        assert_eq!(s[0], "INSERT INTO \"public\".\"t\" (\"id\", \"name\") VALUES (1, 'a')");
        assert_eq!(s[1], "UPDATE \"public\".\"t\" SET \"name\" = 'b' WHERE \"id\" = 2");
        assert_eq!(s[2], "DELETE FROM \"public\".\"t\" WHERE \"id\" = 3");
        assert!(s[3].starts_with("SELECT setval(pg_get_serial_sequence('\"public\".\"t\"', 'id')"), "{}", s[3]);
        let ms = dialect(Kind::Mssql);
        let s = side_statements(ms, &Ctx { schema: Some("dbo".into()), name: Some("t".into()), ..Default::default() }, cols, &[0], &diffs[..1], Some("id")).unwrap();
        assert!(s[0].starts_with("SET IDENTITY_INSERT") && s[0].ends_with(" ON") && s[2].ends_with(" OFF"), "{s:?}");
    }

    #[test]
    fn sql_sync_api_cfg_keeps_destructive_only_when_typed() {
        let t = json!({ "config": { "mode": "oneway", "source": {"conn": "a"}, "target": {"conn": "b", "db": "shop"}, "allowDestructive": true } });
        assert_eq!(cfg_for_api(&t, None)["allowDestructive"], false);
        let mut typed = t.clone();
        typed["confirm"] = json!("shop");
        assert_eq!(cfg_for_api(&typed, None)["allowDestructive"], true);
        let old = Task { kind: "sync".into(), config: cfg_for_api(&typed, None), ..Default::default() };
        assert_eq!(cfg_for_api(&t, Some(&old))["allowDestructive"], true);
    }
}
