//! Migration of a whole database to another connection, across engines (MySQL -> PostgreSQL, SQLite -> SQL Server
//! ...). Not to be confused with `diff::migrate` (versioned V001__name.sql files of one database).
//!
//!   plan.rs     what would happen, without writing: the tables with the type of every column on the target, the
//!               indexes / foreign keys / checks, and each view, routine, trigger and sequence converted with
//!               convert.rs (converted / converted with notes / not converted); the target checked for emptiness
//!   run.rs      the migration: tables without secondary indexes and foreign keys, the rows (copy.rs), then
//!               indexes, foreign keys, checks, sequences (set past the copied ids), views, routines, triggers;
//!               a report per object; a dry run into a throw-away database / schema / file; every object it
//!               creates is recorded (journal) so Rollback can drop it, or restore the backup taken before
//!   verify.rs   row counts and a checksum of the rows of every table on both sides, values normalized across
//!               engines, with sample keys of the rows that differ
//!   catchup.rs  minimal downtime: incremental catch-up runs after the full copy (by key, or by an "updated at"
//!               column per table), the lag per table, and the cutover (last catch-up, verification, optionally
//!               the source made read-only)
//!
//! Everything here blocks: call it from a thread. A migration can be saved as a task (kind "migration").
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod catchup;
pub mod plan;
pub mod run;
pub mod verify;

use super::copy::{ColMap, Place, TableMap};
use super::tasks::Task;
use super::*;
use serde_json::{json, Value as J};
use std::sync::atomic::AtomicBool;

// ---------- what to migrate ----------

/// The kinds of objects a migration carries over (tables and their rows are always part of it).
#[derive(Debug, Clone, PartialEq)]
pub struct Objects {
    pub data: bool,
    pub indexes: bool,
    pub foreign_keys: bool,
    pub checks: bool,
    pub views: bool,
    pub routines: bool,
    pub triggers: bool,
    pub sequences: bool,
}

impl Default for Objects {
    fn default() -> Self {
        Objects { data: true, indexes: true, foreign_keys: true, checks: true, views: true, routines: true, triggers: true, sequences: true }
    }
}

/// How a table is caught up after the full copy (minimal downtime).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatchUp {
    /// the source table
    pub table: String,
    /// "" = by the key (new rows: key above the highest key on the target); else a column that holds the time of
    /// the last change ("updated_at"): rows changed since the last run are inserted or updated
    pub column: String,
}

/// A whole-database migration, as the screen edits it and a task saves it.
#[derive(Debug, Clone, PartialEq)]
pub struct MigrationCfg {
    pub source: Place,
    pub target: Place,
    /// create the target database (or schema, or SQLite / DuckDB file) first
    pub new_database: bool,
    /// the tables (with their names and column types on the target); empty = every table of the source
    pub tables: Vec<TableMap>,
    pub objects: Objects,
    /// objects left out by name: "view:v_x", "trigger:trg", "index:t.idx" ...
    pub skip: Vec<String>,
    pub batch: usize,
    /// back up the target before writing when it is not empty
    pub backup: bool,
    /// tables that exist on the target with the same name are dropped first (else the migration stops)
    pub replace_existing: bool,
    /// verify every table after the copy
    pub verify: bool,
    /// minimal downtime: how each table is caught up (tables not listed: by key)
    pub catchup: Vec<CatchUp>,
    /// a saved task: what it does when it runs (migrate | catchup | verify)
    pub task_action: String,
}

impl Default for MigrationCfg {
    fn default() -> Self {
        MigrationCfg { source: Place::default(), target: Place::default(), new_database: false, tables: Vec::new(), objects: Objects::default(), skip: Vec::new(), batch: 1000, backup: true, replace_existing: false, verify: true, catchup: Vec::new(), task_action: "migrate".into() }
    }
}

impl MigrationCfg {
    pub fn to_json(&self) -> J {
        let o = &self.objects;
        json!({
            "source": self.source.to_json(), "target": self.target.to_json(), "newDatabase": self.new_database,
            "tables": self.tables.iter().map(|t| json!({
                "source": t.source, "target": t.target,
                "columns": t.columns.iter().map(|c| json!({ "source": c.source, "sourceType": c.source_type, "target": c.target, "type": c.type_, "include": c.include })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "objects": { "data": o.data, "indexes": o.indexes, "foreignKeys": o.foreign_keys, "checks": o.checks, "views": o.views, "routines": o.routines, "triggers": o.triggers, "sequences": o.sequences },
            "skip": self.skip, "batch": self.batch, "backup": self.backup, "replaceExisting": self.replace_existing, "verify": self.verify,
            "catchup": self.catchup.iter().map(|c| json!({ "table": c.table, "column": c.column })).collect::<Vec<_>>(),
            "taskAction": self.task_action,
        })
    }

    pub fn from_json(v: &J) -> MigrationCfg {
        let d = MigrationCfg::default();
        let s = |j: &J| j.as_str().unwrap_or("").to_string();
        let b = |j: &J, def: bool| j.as_bool().unwrap_or(def);
        let o = &v["objects"];
        let od = Objects::default();
        MigrationCfg {
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            new_database: b(&v["newDatabase"], false),
            tables: v["tables"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| {
                            // a plain name is a table with its own name and the mapped types
                            if let Some(name) = t.as_str() {
                                return TableMap { source: name.into(), target: name.into(), columns: Vec::new() };
                            }
                            TableMap {
                                source: s(&t["source"]),
                                target: Some(s(&t["target"])).filter(|x| !x.is_empty()).unwrap_or_else(|| s(&t["source"])),
                                columns: t["columns"]
                                    .as_array()
                                    .map(|c| c.iter().map(|c| ColMap { source: s(&c["source"]), source_type: s(&c["sourceType"]), target: Some(s(&c["target"])).filter(|x| !x.is_empty()).unwrap_or_else(|| s(&c["source"])), type_: s(&c["type"]), include: c["include"].as_bool().unwrap_or(true), note: None }).collect())
                                    .unwrap_or_default(),
                            }
                        })
                        .filter(|t| !t.source.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            objects: Objects {
                data: b(&o["data"], od.data),
                indexes: b(&o["indexes"], od.indexes),
                foreign_keys: b(&o["foreignKeys"], od.foreign_keys),
                checks: b(&o["checks"], od.checks),
                views: b(&o["views"], od.views),
                routines: b(&o["routines"], od.routines),
                triggers: b(&o["triggers"], od.triggers),
                sequences: b(&o["sequences"], od.sequences),
            },
            skip: v["skip"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            batch: v["batch"].as_u64().map(|n| n as usize).unwrap_or(d.batch).clamp(1, 100_000),
            backup: b(&v["backup"], d.backup),
            replace_existing: b(&v["replaceExisting"], false),
            verify: b(&v["verify"], d.verify),
            catchup: v["catchup"].as_array().map(|a| a.iter().map(|c| CatchUp { table: s(&c["table"]), column: s(&c["column"]).trim().to_string() }).filter(|c| !c.table.is_empty()).collect()).unwrap_or_default(),
            task_action: Some(s(&v["taskAction"])).filter(|a| matches!(a.as_str(), "migrate" | "catchup" | "verify")).unwrap_or(d.task_action),
        }
    }

    /// An object is left out ("view:v_x").
    pub fn skipped(&self, kind: &str, name: &str) -> bool {
        let key = format!("{kind}:{name}");
        self.skip.iter().any(|s| *s == key)
    }

    /// The catch-up column of a source table ("" = by key).
    pub fn catchup_column(&self, table: &str) -> String {
        self.catchup.iter().find(|c| c.table == table).map(|c| c.column.clone()).unwrap_or_default()
    }
}

// ---------- the report ----------

/// What became of one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    /// planned, not run yet
    #[default]
    Pending,
    /// created as it is (or converted without a loss)
    Created,
    /// converted and created, with notes on what changed
    Notes,
    /// could not be converted: the original DDL is in the report, to be written by hand
    NotConverted,
    /// converted, but the target refused it
    Failed,
    /// left out (not ticked, or the target has no such thing)
    Skipped,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Created => "created",
            Status::Notes => "notes",
            Status::NotConverted => "not_converted",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
        }
    }
    pub fn parse(s: &str) -> Status {
        match s {
            "created" => Status::Created,
            "notes" => Status::Notes,
            "not_converted" => Status::NotConverted,
            "failed" => Status::Failed,
            "skipped" => Status::Skipped,
            _ => Status::Pending,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "to do",
            Status::Created => "created",
            Status::Notes => "converted with notes",
            Status::NotConverted => "not converted",
            Status::Failed => "failed",
            Status::Skipped => "left out",
        }
    }
    /// needs a hand: the original DDL is to be fixed and run by hand
    pub fn needs_hand(self) -> bool {
        matches!(self, Status::NotConverted | Status::Failed)
    }
}

/// One object of a migration: a table, index, foreign key, check, view, routine, trigger or sequence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// table | index | foreign key | check | view | procedure | function | trigger | sequence | identity
    pub kind: String,
    pub name: String,
    /// the table it belongs to (indexes, keys, checks, triggers, identities)
    pub table: String,
    pub status: Status,
    /// the statements for the target (converted), as run or as they would run
    pub sql: Vec<String>,
    /// the DDL on the source
    pub original: String,
    pub notes: Vec<String>,
    /// why it failed / could not be converted
    pub error: String,
    /// tables: rows copied
    pub rows: Option<u64>,
    /// what leaves it out in `MigrationCfg::skip` with its kind ("orders.by_customer" for an index, the name
    /// on the source for the others)
    pub key: String,
}

impl Item {
    pub fn new(kind: &str, name: &str, table: &str) -> Item {
        Item { kind: kind.into(), name: name.into(), table: table.into(), key: name.into(), ..Default::default() }
    }
    /// "view v_orders", "index orders.by_customer"
    pub fn label(&self) -> String {
        if !self.table.is_empty() && self.kind != "table" {
            format!("{} {}.{}", self.kind, self.table, self.name)
        } else {
            format!("{} {}", self.kind, self.name)
        }
    }
    pub fn to_json(&self) -> J {
        json!({ "kind": self.kind, "name": self.name, "table": self.table, "status": self.status.as_str(), "statusLabel": self.status.label(), "sql": self.sql, "original": self.original, "notes": self.notes, "error": self.error, "rows": self.rows, "key": self.key, "skipKey": format!("{}:{}", self.kind, self.key) })
    }
    pub fn from_json(v: &J) -> Item {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        Item { kind: s("kind"), name: s("name"), table: s("table"), status: Status::parse(&s("status")), sql: list("sql"), original: s("original"), notes: list("notes"), error: s("error"), rows: v["rows"].as_u64(), key: s("key") }
    }
}

/// Counts of a report by status.
pub fn summary(items: &[Item]) -> J {
    let n = |s: Status| items.iter().filter(|i| i.status == s).count();
    json!({ "created": n(Status::Created), "notes": n(Status::Notes), "notConverted": n(Status::NotConverted), "failed": n(Status::Failed), "skipped": n(Status::Skipped), "pending": n(Status::Pending), "total": items.len() })
}

/// The objects that need a hand, as an SQL file: why, then the original DDL (and what the converter made of it).
pub fn export_not_converted(items: &[Item], from: &str, to: &str) -> String {
    let mut out = format!("-- Objects of the migration {from} -> {to} that were not converted or that the target refused.\n-- Write each of them for the target by hand and run it there.\n\n");
    let mut n = 0;
    for i in items.iter().filter(|i| i.status.needs_hand()) {
        n += 1;
        out.push_str(&format!("-- ===== {} ({}) =====\n", i.label(), i.status.label()));
        if !i.error.is_empty() {
            out.push_str(&format!("-- why: {}\n", one_line(&i.error)));
        }
        for note in &i.notes {
            out.push_str(&format!("-- note: {}\n", one_line(note)));
        }
        out.push_str("-- the original (source) DDL:\n");
        let orig = i.original.trim().trim_end_matches(';');
        out.push_str(orig);
        out.push_str(";\n");
        if !i.sql.is_empty() {
            out.push_str("-- what the converter wrote (commented out):\n");
            for s in &i.sql {
                for line in s.lines() {
                    out.push_str(&format!("-- {line}\n"));
                }
            }
        }
        out.push('\n');
    }
    if n == 0 {
        out.push_str("-- Nothing: every object was converted.\n");
    }
    out
}

pub(crate) fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where the reports, journals, backups and catch-up marks of migrations are kept.
pub fn dir() -> std::path::PathBuf {
    let d = records::sql_dir().join("migrations");
    let _ = crate::os::fs::create_dir_all(&d);
    d
}

/// A short readable name of a connection (for titles and reports).
pub fn conn_name(id: &str) -> String {
    manager::live(id).ok().map(|l| l.name.lock().map(|n| n.clone()).unwrap_or_default()).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string())
}

/// "MySQL shop" / "PostgreSQL shop.public"
pub fn place_label(p: &Place) -> String {
    let mut s = conn_name(&p.conn);
    if let Some(db) = &p.db {
        s.push_str(&format!(" · {db}"));
    }
    if let Some(sc) = &p.schema {
        s.push_str(&format!(".{sc}"));
    }
    s
}

// ---------- the saved task ----------

/// Runs a saved migration task (headless). Its config is `MigrationCfg::to_json`; `taskAction` says what it does:
/// migrate (the whole migration), catchup (one catch-up run), verify.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = MigrationCfg::from_json(&task.config);
    if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
        return Err(SqlError::bad("The task has no source or target connection."));
    }
    super::copy::ensure_connected(&cfg.source.conn)?;
    super::copy::ensure_connected(&cfg.target.conn)?;
    match cfg.task_action.as_str() {
        "catchup" => {
            let r = catchup::catch_up(&cfg, cancel, &mut |e| {
                if let run::MEv::Log(s) = e {
                    log(&s)
                }
            })?;
            log(&format!("Lag after the run: {} rows.", r.iter().map(|t| t.lag).sum::<u64>()));
            Ok(())
        }
        "verify" => {
            let checks = verify::verify(&verify::VerifyCfg::of_migration(&cfg), cancel, &mut |s| log(s))?;
            let bad = checks.iter().filter(|c| !c.equal).count();
            for c in &checks {
                log(&c.line());
            }
            if bad > 0 {
                return Err(SqlError::bad(format!("{bad} table{} differ.", if bad == 1 { "" } else { "s" })));
            }
            Ok(())
        }
        _ => {
            let rep = run::migrate(&cfg, false, cancel, &mut |e| {
                if let run::MEv::Log(s) = e {
                    log(&s)
                }
            })?;
            log(&rep.summary_line());
            if !rep.ok {
                return Err(SqlError::bad(rep.error.clone().unwrap_or_else(|| "The migration did not finish.".into())));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "live.rs"]
mod live;
