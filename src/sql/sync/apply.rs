//! Applying a plan: the typed-confirmation check, the backup of the tables that will change, the statements in one
//! transaction per side (where the engine has transactions), the snapshot of a two-way sync, the summary.
//!
//! Backups go to <data>/sql/sync-backups: through dump.rs's built-in engine (MySQL / MariaDB / TiDB, PostgreSQL /
//! CockroachDB, SQLite / libSQL, SQL Server, DuckDB: the chosen tables, structure and rows, gzip, with a .sha256),
//! else (ClickHouse) a plain script of INSERT statements of those tables written here.
use super::*;
use crate::views::sql::sqlcore::dump::{self, BackupOpts, Dest};

pub fn backup_dir() -> std::path::PathBuf {
    records::sql_dir().join("sync-backups")
}

fn file_word(s: &str) -> String {
    let w: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' { c } else { '-' }).collect();
    let w = w.trim_matches(['-', '.']).to_string();
    if w.is_empty() {
        "sync".into()
    } else {
        w
    }
}

/// Backs up these tables of a place (target-side names). Returns what was written.
pub fn backup_tables(place: &Place, tables: &[String], label: &str, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Vec<String>> {
    if tables.is_empty() {
        return Ok(Vec::new());
    }
    let live = manager::live(&place.conn)?;
    let kind = live.kind;
    let dir = backup_dir();
    crate::os::fs::create_dir_all(&dir).map_err(|e| SqlError::bad(format!("Cannot make {}: {e}", dir.display())))?;
    let word = if label.is_empty() { confirm_word(place) } else { label.to_string() };
    let name = format!("sync-{}", file_word(&word));
    log(&format!("Backing up {} of {} to {}…\n", plural(tables.len(), "table"), place_label(place), dir.display()));
    if dump::native::supported(kind) {
        let d = live.dialect();
        let schema = place.schema.clone().or_else(|| d.default_schema().map(String::from));
        let with_schema = matches!(kind.family(), Kind::Postgres | Kind::Mssql) || kind == Kind::Duckdb;
        let keys: Vec<String> = tables.iter().map(|t| if with_schema { format!("{}.{t}", schema.clone().unwrap_or_default()) } else { t.clone() }).collect();
        let opts = BackupOpts {
            db: if kind.single_db() { String::new() } else { place.db.clone().unwrap_or_default() },
            engine: "native".into(),
            content: "both".into(),
            tables: keys,
            schemas: if with_schema { schema.into_iter().collect() } else { Vec::new() },
            compression: "gzip".into(),
            layout: "file".into(),
            dest: Dest { kind: "local".into(), dir: dir.to_string_lossy().into_owned(), ..Default::default() },
            name,
            ..Default::default()
        };
        // two backups in the same second (the source's and the target's of one pair): the next name
        let mut r = Err(SqlError::new(412, ""));
        for n in 1..=5 {
            let o = BackupOpts { name: if n == 1 { opts.name.clone() } else { format!("{}-{n}", opts.name) }, ..opts.clone() };
            let job = dump::register_job(&place.conn, "backup", &o.db, &dir.to_string_lossy(), None);
            r = dump::run_backup(&place.conn, &o, &job);
            dump::finish_job(&job, &r);
            if !matches!(&r, Err(e) if e.status == 412) {
                break;
            }
        }
        let out = r.map_err(|e| SqlError::new(e.status, format!("The backup before the sync failed, so nothing was changed: {}", e.message)))?;
        for o in &out {
            log(&format!("Backup: {o}\n"));
        }
        return Ok(out);
    }
    // engines the built-in dump does not cover: the rows as INSERT statements
    let d = live.dialect();
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    let r = (|| {
        let stamp = dump::stamp_of(records::now_ms());
        let mut file = dir.join(format!("{name}-{stamp}.sql"));
        for n in 2..100 {
            if !file.exists() {
                break;
            }
            file = dir.join(format!("{name}-{stamp}-{n}.sql"));
        }
        let mut text = format!("-- Neximus sync backup of {} ({}) before a sync, {}\n", place_label(place), kind.label(), records::now_iso());
        for t in tables {
            let ctx = place.ctx(t);
            let info = copy::table_info(&c, d, &ctx)?;
            let cols: Vec<&str> = info.columns.iter().filter(|x| x.generated.is_none()).map(|x| x.name.as_str()).collect();
            let columns: Vec<(String, String, String)> = info.columns.iter().filter(|x| x.generated.is_none()).map(|x| (x.name.clone(), x.name.clone(), x.type_.clone())).collect();
            let mut rows = Vec::new();
            stream(&c, &select_sql(d, &ctx, &cols, "", &[])?, cancel, |r| {
                rows.push(RowDiff::Insert(r));
                Ok(())
            })?;
            text.push_str(&format!("\n-- {t}: {} rows\n", rows.len()));
            let res = DataResult { columns, key: Vec::new(), diffs: rows, ..Default::default() };
            for s in diff::data_script(d, &ctx, &res, true, false, false)? {
                text.push_str(&s);
                text.push_str(";\n");
            }
        }
        crate::os::fs::write(&file, text).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", file.display())))?;
        Ok(vec![file.to_string_lossy().into_owned()])
    })();
    c.close();
    let out = r.map_err(|e: SqlError| SqlError::new(e.status, format!("The backup before the sync failed, so nothing was changed: {}", e.message)))?;
    for o in &out {
        log(&format!("Backup: {o}\n"));
    }
    Ok(out)
}

/// Runs statements on a place in one transaction (ClickHouse: one by one). Returns how many ran.
pub fn exec_statements(place: &Place, stmts: &[String], cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<usize> {
    if stmts.is_empty() {
        return Ok(0);
    }
    let live = manager::live(&place.conn)?;
    if live.read_only() {
        return Err(SqlError::new(403, format!("{} is read-only.", place_label(place))));
    }
    let d = live.dialect();
    let wrap = live.kind != Kind::Clickhouse;
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    let n = stmts.len();
    let r = (|| {
        if wrap {
            c.exec(d.begin(), &[])?;
        }
        for (i, sql) in stmts.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, format!("Stopped before statement {} of {n}.{}", i + 1, if wrap { " Nothing was changed (rolled back)." } else { "" })));
            }
            if let Err(e) = c.exec(sql, &[]) {
                let undone = if wrap { "Nothing was changed (rolled back).".to_string() } else if i == 0 { "Nothing was changed.".to_string() } else { format!("The {i} statements before it stay applied.") };
                return Err(SqlError::new(e.status, format!("Statement {} of {n} failed: {}\n{undone}\n{}", i + 1, e.message, diff_one_line(sql, 300))));
            }
            if (i + 1) % 1000 == 0 {
                log(&format!("{} of {n} statements ran\n", i + 1));
            }
        }
        if wrap {
            c.exec(d.commit(), &[])?;
        }
        Ok(n)
    })();
    if r.is_err() && wrap {
        let _ = c.exec(d.rollback(), &[]);
    }
    c.close();
    r
}

fn count_diffs(list: &[RowDiff]) -> (u64, u64, u64) {
    let mut c = (0, 0, 0);
    for d in list {
        match d {
            RowDiff::Insert(_) => c.0 += 1,
            RowDiff::Update { .. } => c.1 += 1,
            RowDiff::Delete { .. } => c.2 += 1,
        }
    }
    c
}

/// Applies a one-way or two-way plan.
pub fn apply(plan: &Plan, cfg: &SyncCfg, opts: &ApplyOpts, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Summary> {
    check_confirm(cfg, &plan.impact(), opts)?;
    copy::ensure_connected(&cfg.source.conn)?;
    copy::ensure_connected(&cfg.target.conn)?;
    manager::ensure_writable(&cfg.target.conn, "Syncing")?;
    if cfg.mode == "twoway" {
        manager::ensure_writable(&cfg.source.conn, "A two-way sync")?;
    }
    let mut sum = Summary::default();
    for t in &plan.tables {
        if let Some(e) = &t.error {
            sum.notes.push(format!("{}: {e}", t.source));
        }
    }
    let label = if opts.label.is_empty() { confirm_word(&cfg.target) } else { opts.label.clone() };
    let schema: Vec<String> = plan.schema.iter().filter(|s| !s.starts_with("--")).cloned().collect();
    let (to_t, to_s) = plan_statements(plan, &opts.resolutions)?;
    // the backups: the existing target tables the plan changes (and the source's, two-way)
    if cfg.backup {
        let mut tt: Vec<String> = Vec::new();
        for t in &plan.tables {
            let (a, b) = if cfg.mode == "twoway" { twoway::with_resolutions(t, &opts.resolutions) } else { (t.to_target.clone(), Vec::new()) };
            if !a.is_empty() && t.create_rows.is_none() {
                tt.push(t.target.clone());
            }
            let _ = b;
        }
        if !schema.is_empty() {
            tt.extend(plan.schema_tables.iter().cloned());
        }
        tt.sort();
        tt.dedup();
        sum.backups.extend(backup_tables(&cfg.target, &tt, &label, cancel, log)?);
        if cfg.mode == "twoway" {
            let mut st: Vec<String> = plan.tables.iter().filter(|t| !twoway::with_resolutions(t, &opts.resolutions).1.is_empty()).map(|t| t.source.clone()).collect();
            st.dedup();
            sum.backups.extend(backup_tables(&cfg.source, &st, &format!("{label}-source"), cancel, log)?);
        }
    } else {
        log("No backup (turned off for this sync).\n");
    }
    // the structure first (its own run: some engines cannot roll structure changes back)
    let mut data_tables: Vec<TablePlan> = plan.tables.clone();
    let mut target_statements = to_t;
    if !schema.is_empty() {
        let tk = manager::live(&cfg.target.conn)?.kind;
        log(&format!("Changing the structure of the target ({}).\n", plural(schema.len(), "statement")));
        sum.schema_statements = diff::run_script(&cfg.target, &diff::script_text(tk, &schema), false, cancel, &mut |m| log(&format!("{m}\n")))?;
        if cfg.data {
            // the tables changed: the rows are compared again against what the target is now
            log("Comparing the rows again on the changed structure.\n");
            let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
            let rules = super::rules(cfg, &src);
            src.close();
            let created: HashSet<String> = HashSet::new();
            data_tables = oneway::plan_rows(cfg, &rules?, &created, cancel, log)?;
            let again = Plan { cfg: Some(cfg.clone()), tables: data_tables.clone(), ..Default::default() };
            let imp = again.impact();
            if imp.destructive && !plan.impact().destructive && !opts.allow_destructive {
                return Err(SqlError::new(409, format!("The structure was changed, but the rows now need {} deletes, more than the preview showed: preview again before syncing the rows.", imp.deletes)));
            }
            target_statements = plan_statements(&again, &opts.resolutions)?.0;
        }
    }
    for t in &data_tables {
        let (a, b) = if cfg.mode == "twoway" { twoway::with_resolutions(t, &opts.resolutions) } else { (t.to_target.clone(), Vec::new()) };
        let (i, u, d) = count_diffs(&a);
        let (si, su, sd) = count_diffs(&b);
        sum.counts.insert += i;
        sum.counts.update += u;
        sum.counts.delete += d;
        sum.counts.src_insert += si;
        sum.counts.src_update += su;
        sum.counts.src_delete += sd;
        sum.counts.same += t.counts.same;
        sum.counts.skipped += t.counts.skipped;
        sum.counts.conflicts += t.counts.conflicts;
        if cfg.mode == "twoway" {
            sum.conflicts_skipped.extend(twoway::skipped(t, &opts.resolutions));
        }
        if t.capped {
            sum.notes.push(format!("{}: more changes than one run takes; run the sync again for the rest.", t.source));
        }
    }
    if !target_statements.is_empty() {
        log(&format!("Writing the target ({}).\n", plural(target_statements.len(), "statement")));
        sum.target_statements = exec_statements(&cfg.target, &target_statements, cancel, log)?;
    }
    if !to_s.is_empty() {
        log(&format!("Writing the source ({}).\n", plural(to_s.len(), "statement")));
        sum.source_statements = exec_statements(&cfg.source, &to_s, cancel, log).map_err(|e| SqlError::new(e.status, format!("The target was written, the source was not: {} The next run picks it up again.", e.message)))?;
    }
    if cfg.mode == "twoway" {
        for t in &plan.tables {
            if t.error.is_none() {
                twoway::write_snapshot(t, &opts.resolutions)?;
            }
        }
    }
    log(&format!("{}\n", sum.text()));
    Ok(sum)
}
