//! Running a migration: the target database / schema (new, or checked and backed up when it is not empty), the
//! tables without secondary indexes and foreign keys, the rows (copy.rs, in the order of the foreign keys), the
//! identities moved past the copied ids, then the indexes, foreign keys, checks, sequences, views, routines and
//! triggers, each with its outcome in the report. Every object created is written to the journal at once, so
//! Rollback can drop exactly that (or restore the backup when tables of the target were replaced).
//!
//! A dry run does the same into a throw-away database (or schema, or a temporary SQLite / DuckDB file when the
//! target cannot have one), reports, and drops it.
use super::super::client::Client;
use super::super::copy::{self, Place, TableMap, TransferCfg, XEv};
use super::super::dialect::{dialect, Dialect};
use super::super::diff::{self, Schema};
use super::super::dump;
use super::plan::{self, Names};
use super::verify::{self, TableCheck, VerifyCfg};
use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a running migration tells its screen.
#[derive(Debug, Clone)]
pub enum MEv {
    Log(String),
    /// the step now running and the share of the whole done (0..1)
    Phase(String, f32),
    /// table index (in the report's tables), rows done, rows in the source (when counted), rows per second
    Table { index: usize, rows: u64, total: Option<u64>, rate: f64 },
    TableDone { index: usize, ok: bool },
    /// an object got its outcome
    Item(Item),
}

// ---------- the journal ----------

/// Something the migration created, with the statement that drops it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Created {
    pub kind: String,
    pub name: String,
    pub table: String,
    pub drop: String,
}

/// What a run did to the target, kept with its report (Rollback reads it).
#[derive(Debug, Clone, Default)]
pub struct Journal {
    /// the database / schema the run created ("database" | "schema", name); Rollback drops it whole
    pub container: Option<(String, String)>,
    /// the backup of the target taken before (a local path)
    pub backup: Option<String>,
    /// tables of the target that were dropped to be replaced
    pub replaced: Vec<String>,
    pub created: Vec<Created>,
    pub rolled_back: bool,
}

impl Journal {
    fn to_json(&self) -> J {
        json!({
            "container": self.container.as_ref().map(|(k, n)| json!({ "kind": k, "name": n })),
            "backup": self.backup, "replaced": self.replaced, "rolledBack": self.rolled_back,
            "created": self.created.iter().map(|c| json!({ "kind": c.kind, "name": c.name, "table": c.table, "drop": c.drop })).collect::<Vec<_>>(),
        })
    }
    fn from_json(v: &J) -> Journal {
        let s = |j: &J, k: &str| j[k].as_str().unwrap_or("").to_string();
        Journal {
            container: v["container"].as_object().map(|_| (s(&v["container"], "kind"), s(&v["container"], "name"))),
            backup: v["backup"].as_str().map(String::from),
            replaced: v["replaced"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            created: v["created"].as_array().map(|a| a.iter().map(|c| Created { kind: s(c, "kind"), name: s(c, "name"), table: s(c, "table"), drop: s(c, "drop") }).collect()).unwrap_or_default(),
            rolled_back: v["rolledBack"].as_bool().unwrap_or(false),
        }
    }
}

/// One table of a report.
#[derive(Debug, Clone, Default)]
pub struct TableRow {
    pub source: String,
    pub target: String,
    pub rows: u64,
    pub total: Option<u64>,
    pub ok: Option<bool>,
}

/// The outcome of a migration (or a dry run), saved in the migrations folder.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub id: String,
    pub dry: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub started: i64,
    pub ended: i64,
    pub source: Place,
    pub target: Place,
    pub source_label: String,
    pub target_label: String,
    pub from: String,
    pub to: String,
    /// where the dry run went ("a temporary database nx_dryrun_ab12" ...)
    pub dry_place: String,
    pub tables: Vec<TableRow>,
    pub items: Vec<Item>,
    pub verify: Vec<TableCheck>,
    pub notes: Vec<String>,
    pub journal: Journal,
    /// the configuration it ran with
    pub cfg: J,
}

impl Report {
    pub fn summary_line(&self) -> String {
        let n = |s: Status| self.items.iter().filter(|i| i.status == s).count();
        let rows: u64 = self.tables.iter().map(|t| t.rows).sum();
        let bad = self.verify.iter().filter(|c| !c.equal).count();
        format!(
            "{}{} tables ({} rows) · {} objects created, {} with notes, {} not converted, {} failed{}",
            if self.dry { "Dry run: " } else { "" },
            self.tables.len(),
            rows,
            n(Status::Created),
            n(Status::Notes),
            n(Status::NotConverted),
            n(Status::Failed),
            if self.verify.is_empty() { String::new() } else if bad == 0 { " · verified: every table equal".into() } else { format!(" · verified: {bad} tables differ") }
        )
    }
    pub fn to_json(&self) -> J {
        json!({
            "id": self.id, "dry": self.dry, "ok": self.ok, "error": self.error, "started": self.started, "ended": self.ended,
            "source": self.source.to_json(), "target": self.target.to_json(), "sourceLabel": self.source_label, "targetLabel": self.target_label,
            "from": self.from, "to": self.to, "dryPlace": self.dry_place,
            "tables": self.tables.iter().map(|t| json!({ "source": t.source, "target": t.target, "rows": t.rows, "total": t.total, "ok": t.ok })).collect::<Vec<_>>(),
            "items": self.items.iter().map(Item::to_json).collect::<Vec<_>>(),
            "summary": summary(&self.items), "summaryLine": self.summary_line(),
            "verify": self.verify.iter().map(TableCheck::to_json).collect::<Vec<_>>(),
            "notes": self.notes, "journal": self.journal.to_json(), "cfg": self.cfg,
            "canRollback": !self.dry && !self.journal.rolled_back && (self.journal.container.is_some() || !self.journal.created.is_empty()),
        })
    }
    pub fn from_json(v: &J) -> Report {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Report {
            id: s("id"),
            dry: v["dry"].as_bool().unwrap_or(false),
            ok: v["ok"].as_bool().unwrap_or(false),
            error: v["error"].as_str().map(String::from),
            started: v["started"].as_i64().unwrap_or(0),
            ended: v["ended"].as_i64().unwrap_or(0),
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            source_label: s("sourceLabel"),
            target_label: s("targetLabel"),
            from: s("from"),
            to: s("to"),
            dry_place: s("dryPlace"),
            tables: v["tables"].as_array().map(|a| a.iter().map(|t| TableRow { source: t["source"].as_str().unwrap_or("").into(), target: t["target"].as_str().unwrap_or("").into(), rows: t["rows"].as_u64().unwrap_or(0), total: t["total"].as_u64(), ok: t["ok"].as_bool() }).collect()).unwrap_or_default(),
            items: v["items"].as_array().map(|a| a.iter().map(Item::from_json).collect()).unwrap_or_default(),
            verify: v["verify"].as_array().map(|a| a.iter().map(TableCheck::from_json).collect()).unwrap_or_default(),
            notes: v["notes"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            journal: Journal::from_json(&v["journal"]),
            cfg: v["cfg"].clone(),
        }
    }
    fn save(&self) {
        let _ = crate::os::fs::write(report_file(&self.id), serde_json::to_string_pretty(&self.to_json()).unwrap_or_default());
    }
}

fn report_file(id: &str) -> std::path::PathBuf {
    dir().join(format!("run-{}.json", id.replace(['/', '\\', '.'], "_")))
}

/// The saved reports, newest first (without their items, for a list).
pub fn reports() -> Vec<J> {
    let mut out: Vec<J> = crate::os::fs::read_dir(dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("run-"))
                .filter_map(|e| crate::os::fs::read_to_string(e.path()).ok())
                .filter_map(|t| serde_json::from_str::<J>(&t).ok())
                .map(|v| {
                    let r = Report::from_json(&v);
                    json!({ "id": r.id, "dry": r.dry, "ok": r.ok, "error": r.error, "started": r.started, "ended": r.ended, "sourceLabel": r.source_label, "targetLabel": r.target_label, "from": r.from, "to": r.to, "summary": summary(&r.items), "summaryLine": r.summary_line(), "rolledBack": r.journal.rolled_back, "canRollback": v["canRollback"] })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|v| std::cmp::Reverse(v["started"].as_i64().unwrap_or(0)));
    out
}

pub fn report(id: &str) -> Option<Report> {
    let t = crate::os::fs::read_to_string(report_file(id)).ok()?;
    Some(Report::from_json(&serde_json::from_str::<J>(&t).ok()?))
}

pub fn delete_report(id: &str) {
    if let Some(r) = report(id) {
        if let Some(b) = &r.journal.backup {
            let _ = crate::os::fs::remove_file(b);
            let _ = crate::os::fs::remove_file(format!("{b}.sha256"));
            // (the folder of the run's backup, when it is empty now)
            let _ = crate::os::fs::remove_dir(dir().join("backups").join(&r.id));
        }
    }
    let _ = crate::os::fs::remove_file(report_file(id));
}

// ---------- where a dry run goes ----------

enum Cleanup {
    None,
    Database { conn: String, db: String },
    Schema { conn: String, db: Option<String>, schema: String },
    File { conn: String, path: std::path::PathBuf },
}

/// A throw-away place on the target for a dry run: a new database, else a new schema, else a temporary SQLite /
/// DuckDB file (for file targets, and when the target cannot create either).
fn dry_place(cfg: &MigrationCfg, to: Kind, id: &str, log: &mut dyn FnMut(&str)) -> Res<(Place, Kind, Cleanup, String)> {
    let short: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>().to_ascii_lowercase();
    let name = format!("nx_dryrun_{short}");
    let td = dialect(to);
    if !to.single_db() && !to.is_http() || to == Kind::Clickhouse {
        // (the target database of a new-database migration does not exist yet: the connection's own one runs it)
        let home = if cfg.new_database { None } else { cfg.target.db.as_deref() };
        if let Some(Ok(sql)) = td.create_database_sql(&name) {
            match manager::temp(&cfg.target.conn, None).and_then(|c| {
                let r = c.exec(&sql, &[]);
                c.close();
                r
            }) {
                Ok(_) => {
                    let schema = td.default_schema().map(String::from);
                    return Ok((Place { conn: cfg.target.conn.clone(), db: Some(name.clone()), schema }, to, Cleanup::Database { conn: cfg.target.conn.clone(), db: name.clone() }, format!("a temporary database {name} on the target")));
                }
                Err(e) => log(&format!("A temporary database could not be created ({}).", e.message)),
            }
        }
        if let Some(Ok(sql)) = td.create_schema_sql(&name) {
            match manager::temp(&cfg.target.conn, home).and_then(|c| {
                let r = c.exec(&sql, &[]);
                c.close();
                r
            }) {
                Ok(_) => {
                    let db = home.map(String::from);
                    return Ok((Place { conn: cfg.target.conn.clone(), db: db.clone(), schema: Some(name.clone()) }, to, Cleanup::Schema { conn: cfg.target.conn.clone(), db, schema: name.clone() }, format!("a temporary schema {name} on the target")));
                }
                Err(e) => log(&format!("A temporary schema could not be created ({}).", e.message)),
            }
        }
    }
    // a file of our own
    let file_kind = if to == Kind::Duckdb { Kind::Duckdb } else { Kind::Sqlite };
    let try_file = |kind: Kind| -> Res<(Place, std::path::PathBuf, String)> {
        let path = dir().join(format!("{name}.{}", if kind == Kind::Duckdb { "duckdb" } else { "db" }));
        let _ = crate::os::fs::remove_file(&path);
        let conn = format!("nx-migration-dry-{short}");
        let rec = records::ConnRec { id: conn.clone(), kind: Some(kind), name: "Dry run of a migration".into(), file: path.to_string_lossy().into_owned(), create_if_missing: true, auto_reconnect: true, ssl: "off".into(), ..Default::default() };
        manager::connect(&rec, &manager::Opening::default())?;
        Ok((Place { conn: conn.clone(), db: None, schema: None }, path, conn))
    };
    let (place, path, conn, kind) = match try_file(file_kind) {
        Ok((p, path, conn)) => (p, path, conn, file_kind),
        Err(e) if file_kind == Kind::Duckdb => {
            log(&format!("A DuckDB file could not be opened ({}): the dry run uses SQLite.", e.message));
            let (p, path, conn) = try_file(Kind::Sqlite)?;
            (p, path, conn, Kind::Sqlite)
        }
        Err(e) => return Err(e),
    };
    let what = if kind == to.family() || kind == to { format!("a temporary {} file", kind.label()) } else { format!("a temporary {} file ({} could not hold a temporary database: the conversions are those for {})", kind.label(), to.label(), kind.label()) };
    Ok((place, kind, Cleanup::File { conn, path }, what))
}

fn cleanup(c: Cleanup, log: &mut dyn FnMut(&str)) {
    match c {
        Cleanup::None => {}
        Cleanup::Database { conn, db } => {
            manager::drop_database_clients(&conn, &db);
            if let Err(e) = drop_database(&conn, &db) {
                log(&format!("The temporary database {db} could not be dropped: {} (drop it by hand)", e.message));
            } else {
                log(&format!("The temporary database {db} was dropped."));
            }
        }
        Cleanup::Schema { conn, db, schema } => {
            let r = manager::temp(&conn, db.as_deref()).and_then(|c| {
                let kind = manager::live(&conn)?.kind;
                let sql = if kind.family() == Kind::Mssql { format!("DROP SCHEMA {}", dialect(kind).q(&schema)) } else { format!("DROP SCHEMA {} CASCADE", dialect(kind).q(&schema)) };
                let r = c.exec(&sql, &[]);
                c.close();
                r
            });
            match r {
                Ok(_) => log(&format!("The temporary schema {schema} was dropped.")),
                Err(e) => log(&format!("The temporary schema {schema} could not be dropped: {} (drop it by hand)", e.message)),
            }
        }
        Cleanup::File { conn, path } => {
            manager::disconnect(&conn);
            for ext in ["", "-journal", "-wal", "-shm", ".wal"] {
                let _ = crate::os::fs::remove_file(format!("{}{ext}", path.to_string_lossy()));
            }
            log("The temporary file was deleted.");
        }
    }
}

/// Drops a database of a connection (its clients closed first; PostgreSQL forced when sessions hold it).
pub fn drop_database(conn: &str, db: &str) -> Res<()> {
    let live = manager::live(conn)?;
    let d = live.dialect();
    manager::drop_database_clients(conn, db);
    let ctx = Ctx { db: Some(db.into()), ..Default::default() };
    let sql = d.drop_sql(&ctx, "database")?;
    // a client of another database runs the DROP
    let other = if live.kind.family() == Kind::Postgres { Some("postgres") } else if live.kind.family() == Kind::Mssql { Some("master") } else { None };
    let c = manager::temp(conn, other.or(Some(live.default_db.as_str())).filter(|x| *x != db))?;
    let mut r = c.exec(&sql, &[]);
    if r.is_err() && live.kind == Kind::Postgres {
        r = c.exec(&format!("{sql} WITH (FORCE)"), &[]);
    }
    if r.is_err() && live.kind.family() == Kind::Mssql {
        let _ = c.exec(&format!("ALTER DATABASE {} SET SINGLE_USER WITH ROLLBACK IMMEDIATE", d.q(db)), &[]);
        r = c.exec(&sql, &[]);
    }
    c.close();
    r.map(|_| ())
}

// ---------- the run ----------

/// A client of the target place (PostgreSQL: its schema first on the search path, so the unqualified names of
/// views and routines land there).
fn target_client(place: &Place, to: Kind) -> Res<Client> {
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    if to.family() == Kind::Postgres {
        if let Some(s) = place.schema.as_deref().filter(|s| *s != "public") {
            let _ = c.exec(&format!("SET search_path TO {}, public", dialect(to).q(s)), &[]);
        }
    }
    if to == Kind::Duckdb {
        if let Some(s) = place.schema.as_deref().filter(|s| *s != "main") {
            let _ = c.exec(&format!("SET schema = {}", dialect(to).str_lit(s)), &[]);
        }
    }
    Ok(c)
}

/// Runs a migration (dry: into a throw-away place, dropped afterwards). The report is saved and returned also
/// when the run fails (Err only when it could not start at all).
pub fn migrate(cfg: &MigrationCfg, dry: bool, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Report> {
    if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
        return Err(SqlError::bad("Pick the source and the target first."));
    }
    let slive = manager::live(&cfg.source.conn)?;
    let tlive = manager::live(&cfg.target.conn)?;
    if !dry {
        tlive.ensure_writable("Migrating into it")?;
    }
    if cfg.source == cfg.target {
        return Err(SqlError::bad("The source and the target are the same database."));
    }
    let id = records::uuid();
    let mut rep = Report {
        id: id.clone(),
        dry,
        started: records::now_ms(),
        source: cfg.source.clone(),
        target: cfg.target.clone(),
        source_label: place_label(&cfg.source),
        target_label: place_label(&cfg.target),
        from: slive.kind.as_str().into(),
        to: tlive.kind.as_str().into(),
        cfg: cfg.to_json(),
        ..Default::default()
    };
    let tracked = crate::tasks::adhoc::track("SQL migration", &format!("{}{} → {}", if dry { "Dry run: " } else { "" }, rep.source_label, rep.target_label), &format!("{} → {}", slive.kind.label(), tlive.kind.label()), crate::tasks::OpenTarget::new("sql", "", "sql", "SQL"), true);
    let r = {
        let mut both = |e: MEv| {
            match &e {
                MEv::Log(s) => tracked.log(s),
                MEv::Phase(s, p) => {
                    tracked.progress(Some(*p));
                    tracked.status(s, None, "");
                }
                _ => {}
            }
            if tracked.cancelled() {
                cancel.store(true, Ordering::SeqCst);
            }
            ev(e)
        };
        run_body(cfg, dry, slive.kind, tlive.kind, &mut rep, cancel, &mut both)
    };
    rep.ended = records::now_ms();
    match &r {
        Ok(()) => rep.ok = !rep.items.iter().any(|i| i.status == Status::Failed && i.kind == "table") && !rep.tables.iter().any(|t| t.ok == Some(false)),
        Err(e) => {
            rep.ok = false;
            rep.error = Some(e.message.clone());
        }
    }
    rep.save();
    ev(MEv::Log(rep.summary_line()));
    tracked.finish(if rep.ok { Ok(()) } else { Err(rep.error.clone().unwrap_or_else(|| "Some objects failed.".into())) });
    Ok(rep)
}

fn run_body(cfg: &MigrationCfg, dry: bool, from: Kind, to_real: Kind, rep: &mut Report, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<()> {
    let stopped = || cancel.load(Ordering::SeqCst);
    ev(MEv::Phase("Reading the source".into(), 0.02));
    let source = diff::load_schema(&cfg.source, cancel, &mut |s| ev(MEv::Phase(s.to_string(), 0.03)))?;
    for n in &source.notes {
        rep.notes.push(n.clone());
    }
    if stopped() {
        return Err(SqlError::new(499, "Stopped."));
    }
    // where the objects go
    let mut clean = Cleanup::None;
    let (place, to) = if dry {
        let (p, k, c, what) = dry_place(cfg, to_real, &rep.id, &mut |s| ev(MEv::Log(s.to_string())))?;
        ev(MEv::Log(format!("Dry run into {what}.")));
        rep.dry_place = what;
        clean = c;
        (p, k)
    } else {
        (cfg.target.clone(), to_real)
    };
    let r = run_into(cfg, dry, from, to, &place, source, rep, cancel, ev);
    if dry {
        // a dry run leaves nothing behind
        if let Cleanup::Schema { .. } = clean {
            // SQL Server drops a schema only when it is empty: drop what the run created first
            if to.family() == Kind::Mssql {
                let _ = rollback_created(&place, to, &rep.journal.created, &mut |s| ev(MEv::Log(s.to_string())));
            }
        }
        cleanup(clean, &mut |s| ev(MEv::Log(s.to_string())));
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn run_into(cfg: &MigrationCfg, dry: bool, from: Kind, to: Kind, place: &Place, source: Schema, rep: &mut Report, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<()> {
    let stopped = || cancel.load(Ordering::SeqCst);
    let td = dialect(to);
    let mut plan = plan::build(cfg, from, to, source, place)?;
    if plan.tables.is_empty() {
        return Err(SqlError::bad("The source has no tables to migrate."));
    }
    // tables of the same name on the target: refused before anything is written (not even a backup)
    let clashes = |place: &Place| -> Res<Vec<String>> {
        let (exists, existing, _) = plan::target_state(&MigrationCfg { target: place.clone(), ..cfg.clone() }, to)?;
        Ok(if exists { plan.tables.iter().filter(|t| existing.iter().any(|e| e.eq_ignore_ascii_case(&t.map.target))).map(|t| t.map.target.clone()).collect() } else { Vec::new() })
    };
    let refuse = |clash: &[String]| SqlError::new(409, format!("The target has tables of the same name already: {}. Tick \"Replace tables that exist\" (a backup is taken first) or pick another target.", clash.join(", ")));
    if !cfg.replace_existing {
        let clash = clashes(place)?;
        if !clash.is_empty() {
            return Err(refuse(&clash));
        }
    }
    // the target database / schema: new, or checked (and backed up when it holds something)
    if !dry {
        prepare_target(cfg, to, rep, ev)?;
    }
    let clash = clashes(place)?;
    if !clash.is_empty() {
        if !cfg.replace_existing {
            return Err(refuse(&clash));
        }
        let c = target_client(place, to)?;
        // children first: their foreign keys hold the parents
        let r = (|| -> Res<()> {
            if to.family() == Kind::Mysql {
                c.exec("SET FOREIGN_KEY_CHECKS = 0", &[])?;
            }
            for t in &clash {
                let mut sql = td.drop_sql(&place.ctx(t), "table")?;
                if to.family() == Kind::Postgres {
                    sql.push_str(" CASCADE");
                }
                ev(MEv::Log(format!("{sql};")));
                c.exec(&sql, &[])?;
                rep.journal.replaced.push(t.clone());
                rep.save();
            }
            if to.family() == Kind::Mysql {
                c.exec("SET FOREIGN_KEY_CHECKS = 1", &[])?;
            }
            Ok(())
        })();
        c.close();
        r?;
    }
    let tc = target_client(place, to)?;
    let r = (|| -> Res<()> {
        // ---- tables, parents first, without secondary indexes (and foreign keys where they can come later)
        ev(MEv::Phase("Creating the tables".into(), 0.08));
        let maps: Vec<TableMap> = plan.tables.iter().map(|t| t.map.clone()).collect();
        let names: HashMap<String, &TableMap> = maps.iter().map(|m| (m.source.clone(), m)).collect();
        let index: HashMap<&str, usize> = plan.tables.iter().enumerate().map(|(i, t)| (t.map.source.as_str(), i)).collect();
        let deps: Vec<Vec<usize>> = plan.tables.iter().map(|t| t.info.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
        let order = copy::topo_order(&deps);
        rep.tables = plan.tables.iter().map(|t| TableRow { source: t.map.source.clone(), target: t.map.target.clone(), ..Default::default() }).collect();
        let fk_items: Vec<Item> = plan.items.iter().filter(|i| i.kind == "foreign key").cloned().collect();
        let mut table_items: Vec<Item> = Vec::new();
        for &i in &order {
            if stopped() {
                return Err(SqlError::new(499, "Stopped."));
            }
            let t = &plan.tables[i];
            let mut notes = Vec::new();
            let inline = plan::inline_fks(to) && cfg.objects.foreign_keys;
            let mut spec = copy::target_spec(from, to, &t.info, &t.map, &names, inline, &mut notes);
            spec.indexes.clear();
            // MySQL wants the precision of a DATETIME(6) in its CURRENT_TIMESTAMP default too
            if to.family() == Kind::Mysql {
                for c in spec.columns.iter_mut() {
                    let t = c.type_.to_ascii_lowercase();
                    if let (Some(open), true) = (t.find('('), c.default.eq_ignore_ascii_case("CURRENT_TIMESTAMP")) {
                        if t.starts_with("datetime") || t.starts_with("timestamp") {
                            c.default = format!("CURRENT_TIMESTAMP{}", &c.type_[open..]);
                        }
                    }
                }
            }
            if inline {
                // only the keys the plan kept (not left out by hand)
                spec.foreign_keys.retain(|f| fk_items.iter().any(|it| it.table == t.map.target && it.name == f.name && it.status != Status::Skipped));
            }
            let spec = common::clean_spec(&spec)?;
            let mut it = Item::new("table", &t.map.target, "");
            it.original = format!("TABLE {}", t.map.source);
            it.notes = t.notes.clone();
            let stmts = td.create_sql(&place.base(), &spec)?;
            it.sql = stmts.iter().map(|s| s.shown.clone()).collect();
            let mut failed = None;
            for s in &stmts {
                ev(MEv::Log(format!("{};", s.shown)));
                if let Err(e) = tc.exec(&s.sql, &[]) {
                    failed = Some(e.message);
                    break;
                }
            }
            match failed {
                None => {
                    it.status = if it.notes.is_empty() { Status::Created } else { Status::Notes };
                    record(rep, "table", &t.map.target, "", td.drop_sql(&place.ctx(&t.map.target), "table").unwrap_or_default());
                    // DuckDB's sequences of its auto-increment columns go with the table
                    if to == Kind::Duckdb {
                        for c in spec.columns.iter().filter(|c| c.auto_increment) {
                            let seq = Ctx { kind: Some("sequence".into()), ..place.ctx(&format!("{}_{}_seq", spec.name, c.name)) };
                            record(rep, "sequence", &format!("{}_{}_seq", spec.name, c.name), "", td.drop_sql(&seq, "sequence").unwrap_or_default());
                        }
                    }
                }
                Some(e) => {
                    it.status = Status::Failed;
                    it.error = e.clone();
                    ev(MEv::Item(it.clone()));
                    rep.items.push(it);
                    rep.save();
                    return Err(SqlError::bad(format!("{} could not be created: {e}", t.map.target)));
                }
            }
            ev(MEv::Item(it.clone()));
            table_items.push(it);
        }
        // in the order of the plan
        table_items.sort_by_key(|it| plan.tables.iter().position(|t| t.map.target == it.name));
        rep.items.extend(table_items);
        rep.save();
        // ---- the rows
        if cfg.objects.data {
            ev(MEv::Phase("Copying the rows".into(), 0.12));
            if !cfg.catchup.is_empty() && !dry {
                super::catchup::start_marks(cfg, &plan.tables, &mut |s| ev(MEv::Log(s.to_string())));
            }
            let xcfg = TransferCfg { source: cfg.source.clone(), target: place.clone(), tables: maps.clone(), mode: copy::Mode::Append, batch: cfg.batch, stop_on_error: true, data: true, resume: false, foreign_keys: false };
            copy::clear_progress(&xcfg.key());
            let n = maps.len().max(1);
            let mut done = 0usize;
            let r = copy::run_transfer(&xcfg, cancel, &mut |e| match e {
                XEv::Log(s) => {
                    // the transfer's own notes repeat the plan's
                    if !s.starts_with("Note: ") {
                        ev(MEv::Log(s))
                    }
                }
                XEv::Progress { table, rows, total, rate } => {
                    if let Some(t) = rep.tables.get_mut(table) {
                        t.rows = rows;
                        t.total = total;
                    }
                    let part = total.filter(|t| *t > 0).map(|t| (rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                    ev(MEv::Phase(format!("Copying {}: {rows} rows", maps.get(table).map(|m| m.source.as_str()).unwrap_or("")), 0.12 + 0.6 * (done as f32 + part) / n as f32));
                    ev(MEv::Table { index: table, rows, total, rate });
                }
                XEv::Done { table, ok } => {
                    done += 1;
                    if let Some(t) = rep.tables.get_mut(table) {
                        t.ok = Some(ok);
                    }
                    ev(MEv::TableDone { index: table, ok });
                }
            });
            for (row, it) in rep.tables.iter().zip(rep.items.iter_mut().filter(|i| i.kind == "table")) {
                it.rows = Some(row.rows);
            }
            rep.save();
            r?;
            // identities go on after the copied ids
            for it in advance_identities(&tc, to, place, &plan.tables) {
                ev(MEv::Item(it.clone()));
                rep.items.push(it);
            }
        } else {
            for t in rep.tables.iter_mut() {
                t.ok = Some(true);
            }
        }
        // ---- indexes, foreign keys, checks, sequences, views, routines, triggers
        ev(MEv::Phase("Creating indexes, keys and other objects".into(), 0.75));
        let mut rest: Vec<Item> = std::mem::take(&mut plan.items);
        rest.sort_by_key(|i| plan::kind_order(&i.kind));
        let total = rest.len().max(1);
        let mut views: Vec<Item> = Vec::new();
        for (k, mut it) in rest.into_iter().enumerate() {
            if stopped() {
                return Err(SqlError::new(499, "Stopped."));
            }
            ev(MEv::Phase(format!("Creating {}", it.label()), 0.75 + 0.15 * k as f32 / total as f32));
            if it.status == Status::Skipped || it.status == Status::NotConverted {
                ev(MEv::Item(it.clone()));
                rep.items.push(it);
                continue;
            }
            if it.kind == "foreign key" && plan::inline_fks(to) {
                it.status = if it.notes.is_empty() { Status::Created } else { Status::Notes };
                ev(MEv::Item(it.clone()));
                rep.items.push(it);
                continue;
            }
            if it.kind == "view" {
                // views may need other views: tried in rounds below
                views.push(it);
                continue;
            }
            let seq = source_seq(&cfg.source, &it);
            run_item(&tc, to, place, &mut it, &seq, ev);
            if it.status != Status::Failed {
                record_item(rep, to, place, &it);
            }
            ev(MEv::Item(it.clone()));
            rep.items.push(it);
            rep.save();
        }
        // views in rounds until no more can be made (one may read another)
        let mut pending = views;
        loop {
            let before = pending.len();
            let mut next = Vec::new();
            for mut it in pending {
                run_item(&tc, to, place, &mut it, &None, &mut |_| {});
                if it.status == Status::Failed {
                    next.push(it);
                } else {
                    ev(MEv::Log(it.sql.iter().map(|s| format!("{s};")).collect::<Vec<_>>().join("\n")));
                    record_item(rep, to, place, &it);
                    ev(MEv::Item(it.clone()));
                    rep.items.push(it);
                }
            }
            if next.is_empty() || next.len() == before {
                for it in next {
                    ev(MEv::Log(format!("{} failed: {}", it.label(), it.error)));
                    ev(MEv::Item(it.clone()));
                    rep.items.push(it);
                }
                break;
            }
            pending = next.into_iter().map(|mut i| {
                i.status = Status::Pending;
                i.error.clear();
                i
            }).collect();
        }
        rep.save();
        // ---- verification
        if cfg.verify && cfg.objects.data {
            ev(MEv::Phase("Verifying the rows".into(), 0.92));
            let vcfg = VerifyCfg { source: cfg.source.clone(), target: place.clone(), tables: plan.tables.iter().map(|t| (t.map.source.clone(), t.map.target.clone())).collect(), samples: 5 };
            match verify::verify(&vcfg, cancel, &mut |s| ev(MEv::Phase(s.to_string(), 0.95))) {
                Ok(checks) => {
                    for c in &checks {
                        ev(MEv::Log(c.line()));
                    }
                    rep.verify = checks;
                }
                Err(e) => rep.notes.push(format!("The verification could not run: {}", e.message)),
            }
        }
        ev(MEv::Phase("Done".into(), 1.0));
        Ok(())
    })();
    tc.close();
    rep.save();
    r
}

/// The source's sequence for a sequence item (its current value is carried over).
fn source_seq(source: &Place, it: &Item) -> Option<(Place, String)> {
    (it.kind == "sequence").then(|| (source.clone(), it.name.clone()))
}

fn record(rep: &mut Report, kind: &str, name: &str, table: &str, drop: String) {
    rep.journal.created.push(Created { kind: kind.into(), name: name.into(), table: table.into(), drop });
    rep.save();
}

/// The statement that drops an object the run created.
fn drop_of(to: Kind, place: &Place, it: &Item) -> String {
    let td = dialect(to);
    let tname = || td.name(&place.ctx(&it.table)).unwrap_or_else(|_| td.q(&it.table));
    match it.kind.as_str() {
        "index" => match to.family() {
            Kind::Mysql | Kind::Mssql => format!("DROP INDEX {} ON {}", td.q(&it.name), tname()),
            _ => format!("DROP INDEX {}", td.name(&Ctx { kind: Some("index".into()), ..place.ctx(&it.name) }).unwrap_or_else(|_| td.q(&it.name))),
        },
        "foreign key" if to.family() == Kind::Mysql => format!("ALTER TABLE {} DROP FOREIGN KEY {}", tname(), td.q(&it.name)),
        "check" if to.family() == Kind::Mysql => format!("ALTER TABLE {} DROP CHECK {}", tname(), td.q(&it.name)),
        "foreign key" | "check" => format!("ALTER TABLE {} DROP CONSTRAINT {}", tname(), td.q(&it.name)),
        "trigger" => {
            let ctx = Ctx { kind: Some("trigger".into()), table: Some(it.table.clone()), ..place.ctx(&it.name) };
            td.drop_sql(&ctx, "trigger").unwrap_or_default()
        }
        k @ ("procedure" | "function") => {
            // without the arguments: PostgreSQL finds a routine by its name alone when the name is unique
            let name = it.name.split('(').next().unwrap_or(&it.name).trim();
            let ctx = Ctx { kind: Some(k.into()), ..place.ctx(name) };
            format!("DROP {} {}", k.to_uppercase(), td.name(&ctx).unwrap_or_else(|_| td.q(name)))
        }
        k @ ("view" | "sequence") => {
            let ctx = Ctx { kind: Some(k.into()), ..place.ctx(&it.name) };
            td.drop_sql(&ctx, k).unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn record_item(rep: &mut Report, to: Kind, place: &Place, it: &Item) {
    if it.kind == "identity" {
        return;
    }
    // a PostgreSQL routine is dropped with its arguments: the name of the item carries them ("f(integer)")
    record(rep, &it.kind.clone(), &it.name.clone(), &it.table.clone(), drop_of(to, place, it));
}

/// Runs the statements of an item on the target and sets its outcome.
fn run_item(c: &Client, to: Kind, place: &Place, it: &mut Item, seq: &Option<(Place, String)>, ev: &mut dyn FnMut(MEv)) {
    for s in &it.sql {
        ev(MEv::Log(format!("{s};")));
        if let Err(e) = c.exec(s, &[]) {
            it.status = Status::Failed;
            it.error = e.message;
            ev(MEv::Log(format!("  failed: {}", it.error)));
            return;
        }
    }
    it.status = if it.notes.is_empty() { Status::Created } else { Status::Notes };
    // a sequence goes on from where the source's is
    if let Some((src, name)) = seq {
        match sequence_value(src, name) {
            Ok(Some(v)) => {
                let td = dialect(to);
                let sname = td.name(&Ctx { kind: Some("sequence".into()), ..place.ctx(name) }).unwrap_or_else(|_| td.q(name));
                let sql = match to.family() {
                    Kind::Postgres => format!("SELECT setval({}, {v})", td.str_lit(&sname)),
                    Kind::Mssql => format!("ALTER SEQUENCE {sname} RESTART WITH {}", v + 1),
                    _ => String::new(),
                };
                if !sql.is_empty() {
                    match c.exec(&sql, &[]) {
                        Ok(_) => it.notes.push(format!("set to {v}, as on the source")),
                        Err(e) => it.notes.push(format!("its value could not be set to {v}: {}", e.message)),
                    }
                    if it.status == Status::Created {
                        it.status = Status::Notes;
                    }
                }
            }
            Ok(None) => {}
            Err(e) => it.notes.push(format!("its value on the source could not be read: {}", e.message)),
        }
    }
}

/// The last value a sequence of the source handed out (None: never used).
fn sequence_value(src: &Place, name: &str) -> Res<Option<i64>> {
    let live = manager::live(&src.conn)?;
    let d = live.dialect();
    let c = manager::temp(&src.conn, src.db.as_deref())?;
    let r = (|| -> Res<Option<i64>> {
        let sname = d.name(&Ctx { kind: Some("sequence".into()), ..src.ctx(name) })?;
        match live.kind.family() {
            Kind::Postgres => {
                let r = c.exec(&format!("SELECT last_value, is_called FROM {sname}"), &[])?;
                let called = r.text(0, 1) == "true" || r.text(0, 1) == "t";
                Ok(r.text(0, 0).parse::<i64>().ok().filter(|_| called))
            }
            Kind::Mssql => {
                let r = c.exec("SELECT CAST(current_value AS bigint) FROM sys.sequences WHERE name = @P1", &[Value::Text(name.into())])?;
                Ok(r.text(0, 0).parse::<i64>().ok())
            }
            _ => Ok(None),
        }
    })();
    c.close();
    r
}

/// Moves the auto-increment / identity of every copied table past its highest value (PostgreSQL setval, SQL
/// Server DBCC CHECKIDENT, DuckDB's sequences); MySQL and SQLite do it on their own.
pub fn advance_identities(c: &Client, to: Kind, place: &Place, tables: &[plan::TablePlan]) -> Vec<Item> {
    let td = dialect(to);
    let mut out = Vec::new();
    for t in tables {
        for col in t.info.columns.iter().filter(|c| c.auto_increment) {
            let Some(target_col) = plan::col_target(&t.map, &col.name) else { continue };
            let Ok(tname) = td.name(&place.ctx(&t.map.target)) else { continue };
            let qc = td.q(&target_col);
            let sql = match to {
                Kind::Postgres | Kind::Cockroach => format!("SELECT setval(pg_get_serial_sequence({}, {}), GREATEST(COALESCE(MAX({qc}), 0), 1), COALESCE(MAX({qc}), 0) > 0) FROM {tname}", td.str_lit(&tname), td.str_lit(&target_col)),
                Kind::Mssql => format!("DBCC CHECKIDENT ({}, RESEED)", td.str_lit(&tname)),
                Kind::Duckdb => {
                    let seq = format!("{}_{}_seq", t.map.target, target_col);
                    let schema = place.schema.clone().unwrap_or_else(|| "main".into());
                    format!(
                        "SELECT count(nextval({})) FROM range(GREATEST(0, (SELECT COALESCE(MAX({qc}), 0) FROM {tname}) - (SELECT COALESCE(last_value, start_value - 1) FROM duckdb_sequences() WHERE schema_name = {} AND sequence_name = {})))",
                        td.str_lit(&format!("{schema}.{seq}")),
                        td.str_lit(&schema),
                        td.str_lit(&seq)
                    )
                }
                _ => continue,
            };
            let mut it = Item::new("identity", &target_col, &t.map.target);
            it.sql = vec![sql.clone()];
            match c.exec(&sql, &[]) {
                Ok(_) => {
                    let max = c.exec(&format!("SELECT MAX({qc}) FROM {tname}"), &[]).ok().map(|r| r.text(0, 0)).unwrap_or_default();
                    it.status = Status::Created;
                    it.notes.push(if max.is_empty() { "the table is empty: it starts at 1".into() } else { format!("goes on after {max}") });
                }
                Err(e) => {
                    it.status = Status::Failed;
                    it.error = format!("the auto-increment could not be moved past the copied ids: {} (new rows may collide)", e.message);
                }
            }
            out.push(it);
        }
    }
    out
}

/// The target: a new database / schema (created and recorded), or an existing one backed up first when it is not
/// empty.
fn prepare_target(cfg: &MigrationCfg, to: Kind, rep: &mut Report, ev: &mut dyn FnMut(MEv)) -> Res<()> {
    let td = dialect(to);
    let (exists, tables, objects) = plan::target_state(cfg, to)?;
    if cfg.new_database && !exists {
        // a new schema when the place names one (PostgreSQL, SQL Server, DuckDB), else a new database
        let db_new = cfg.target.db.as_deref().filter(|d| !d.is_empty()).map(|db| {
            let dbs = manager::databases(&cfg.target.conn).unwrap_or_default();
            !dbs.iter().any(|x| x.name == db)
        });
        let (kind, name, sql) = if db_new == Some(true) {
            let db = cfg.target.db.clone().unwrap_or_default();
            ("database", db.clone(), td.create_database_sql(&db))
        } else {
            let sc = cfg.target.schema.clone().unwrap_or_default();
            ("schema", sc.clone(), if sc.is_empty() { None } else { td.create_schema_sql(&sc) })
        };
        let Some(sql) = sql else { return Err(SqlError::bad(format!("{} cannot create a {kind} from here: create it first, or pick an existing one.", to.label()))) };
        let sql = sql?;
        ev(MEv::Log(format!("{sql};")));
        let base = if kind == "database" { None } else { cfg.target.db.as_deref() };
        let c = manager::temp(&cfg.target.conn, base)?;
        let r = c.exec(&sql, &[]);
        c.close();
        r?;
        rep.journal.container = Some((kind.into(), name));
        rep.save();
        return Ok(());
    }
    if !exists {
        return Err(SqlError::bad("The target database / schema does not exist: tick \"Create it\" or pick an existing one."));
    }
    let empty = tables.is_empty() && objects == 0;
    if empty {
        ev(MEv::Log("The target is empty.".into()));
        return Ok(());
    }
    ev(MEv::Log(format!("The target holds {} tables and {objects} other objects.", tables.len())));
    if !cfg.backup {
        ev(MEv::Log("No backup of the target is taken (not asked for).".into()));
        return Ok(());
    }
    ev(MEv::Phase("Backing up the target first".into(), 0.05));
    let opts = dump::BackupOpts {
        db: cfg.target.db.clone().unwrap_or_default(),
        engine: "native".into(),
        compression: "gzip".into(),
        layout: "file".into(),
        name: "before-migration".into(),
        dest: dump::Dest { kind: "local".into(), dir: dir().join("backups").join(&rep.id).to_string_lossy().into_owned(), ..Default::default() },
        ..Default::default()
    };
    let _ = crate::os::fs::create_dir_all(dir().join("backups").join(&rep.id));
    let job = dump::register_job(&cfg.target.conn, "backup", &opts.db, "", None);
    let r = dump::run_backup(&cfg.target.conn, &opts, &job);
    dump::finish_job(&job, &r);
    let out = r.map_err(|e| SqlError::new(e.status, format!("The backup of the target failed, so nothing was written: {}", e.message)))?;
    let path = out.into_iter().next().unwrap_or_default();
    ev(MEv::Log(format!("Backup of the target: {path}")));
    rep.journal.backup = Some(path);
    rep.save();
    Ok(())
}

// ---------- rollback ----------

/// Drops what a run created (in reverse: triggers, views, routines, keys, indexes, tables, sequences, the
/// database / schema it made), or, when it replaced tables of the target and `use_backup`, restores the backup
/// taken before over the whole target database.
pub fn rollback(id: &str, use_backup: bool, log: &mut dyn FnMut(&str)) -> Res<Report> {
    let mut rep = report(id).ok_or_else(|| SqlError::new(404, "That migration is no longer known."))?;
    if rep.dry {
        return Err(SqlError::bad("A dry run leaves nothing behind: there is nothing to roll back."));
    }
    if rep.journal.rolled_back {
        return Err(SqlError::bad("This migration was rolled back already."));
    }
    let live = manager::live(&rep.target.conn)?;
    live.ensure_writable("Rolling back")?;
    let to = live.kind;
    let place = rep.target.clone();
    if let Some((kind, name)) = rep.journal.container.clone() {
        log(&format!("Dropping the {kind} {name} the migration created…"));
        if kind == "database" {
            drop_database(&place.conn, &name)?;
        } else {
            let c = manager::temp(&place.conn, place.db.as_deref())?;
            let sql = if to.family() == Kind::Mssql {
                rollback_created(&place, to, &rep.journal.created, log)?;
                format!("DROP SCHEMA {}", dialect(to).q(&name))
            } else {
                format!("DROP SCHEMA {} CASCADE", dialect(to).q(&name))
            };
            let r = c.exec(&sql, &[]);
            c.close();
            r?;
        }
    } else if use_backup && rep.journal.backup.is_some() {
        let path = rep.journal.backup.clone().unwrap_or_default();
        log(&format!("Restoring the backup taken before the migration ({path})…"));
        let db = place.db.clone().unwrap_or_default();
        let confirm = if to.single_db() { std::path::Path::new(&live.cfg.file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { db.clone() };
        let req = dump::RestoreReq {
            source: dump::Source { kind: "local".into(), path: path.clone(), dest: dump::Dest::default() },
            engine: "native".into(),
            target: "replace".into(),
            target_db: if to.single_db() { live.cfg.file.clone() } else { db.clone() },
            confirm,
            tables: Vec::new(),
            other_objects: true,
            continue_on_error: false,
            transaction: true,
            passphrase: String::new(),
            ignore_checksum: false,
            jobs: 1,
        };
        let job = dump::register_job(&place.conn, "restore", &req.target_db, &path, None);
        let r = dump::run_restore(&place.conn, &req, &job);
        dump::finish_job(&job, &r.as_ref().map(|_| Vec::new()).map_err(|e| e.clone()));
        r?;
    } else {
        rollback_created(&place, to, &rep.journal.created, log)?;
        if !rep.journal.replaced.is_empty() {
            log(&format!("Note: the tables {} were replaced by the migration; they come back only from the backup{}.", rep.journal.replaced.join(", "), rep.journal.backup.as_ref().map(|b| format!(" ({b})")).unwrap_or_default()));
        }
    }
    rep.journal.rolled_back = true;
    rep.notes.push(format!("Rolled back at {}.", records::now_iso()));
    rep.save();
    log("Rolled back.");
    Ok(rep)
}

/// Drops created objects, newest first by kind (a table takes its indexes and keys with it: a drop that fails
/// because its object is gone already is not an error).
fn rollback_created(place: &Place, to: Kind, created: &[Created], log: &mut dyn FnMut(&str)) -> Res<()> {
    let c = target_client(place, to)?;
    let rank = |k: &str| match k {
        "trigger" => 0,
        "view" => 1,
        "procedure" | "function" => 2,
        "foreign key" => 3,
        "check" => 4,
        "index" => 5,
        "table" => 6,
        "sequence" => 7,
        _ => 8,
    };
    let mut list: Vec<&Created> = created.iter().filter(|c| !c.drop.is_empty()).collect();
    list.reverse();
    list.sort_by_key(|c| rank(&c.kind));
    if to.family() == Kind::Mysql {
        let _ = c.exec("SET FOREIGN_KEY_CHECKS = 0", &[]);
    }
    let mut failed = 0;
    for x in list {
        log(&format!("{};", x.drop));
        if let Err(e) = c.exec(&x.drop, &[]) {
            // gone with its table
            let gone = matches!(x.kind.as_str(), "index" | "foreign key" | "check" | "trigger" | "sequence");
            if !gone {
                failed += 1;
            }
            log(&format!("  {}: {}", if gone { "skipped" } else { "failed" }, e.message));
        }
    }
    if to.family() == Kind::Mysql {
        let _ = c.exec("SET FOREIGN_KEY_CHECKS = 1", &[]);
    }
    c.close();
    if failed > 0 {
        return Err(SqlError::bad(format!("{failed} objects could not be dropped: see the log.")));
    }
    Ok(())
}

/// For the screens: the names the run would use for indexes are decided by the plan (Names); exported so the
/// tests can check them.
pub fn names_for(to: Kind, tables: &[&str]) -> Names {
    Names::new(to, tables.iter().map(|t| t.to_string()))
}

/// Statements of a dialect for one table (used by the tests).
pub fn table_name(d: &dyn Dialect, place: &Place, t: &str) -> String {
    d.name(&place.ctx(t)).unwrap_or_else(|_| d.q(t))
}
