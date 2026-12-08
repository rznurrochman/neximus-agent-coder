//! One-way sync: the structure and / or the rows of the source made the target's, through the compare of diff.rs.
//!
//! Structure: both sides are read (diff::load_schema), the source's tables are mapped by the rules (only the chosen
//! tables, renamed tables and columns, chosen / ignored columns left out on both sides, so an ignored target column
//! is never dropped), compared, and the target-dialect script of every difference is the plan (drops only when the
//! configuration asks, and only among the chosen tables).
//!
//! Rows: per table pair, both sides are read ordered by the key with their filters and matched by diff::Matcher;
//! the differences become INSERT / UPDATE / DELETE of the target (what the configuration allows). A row the target's
//! filter hides but whose key exists on the target is updated, not inserted again.
use super::*;
use crate::views::sql::sqlcore::diff::{Matcher, Schema, Status};

/// Differences kept per table and run; more: the plan says so and the next run does the rest.
pub const KEEP: usize = 200_000;

pub fn plan(cfg: &SyncCfg, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Plan> {
    let mut p = Plan::default();
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let rules = rules(cfg, &src);
    src.close();
    let rules = rules?;
    let mut created: HashSet<String> = HashSet::new();
    if cfg.schema {
        log("Reading the source structure.\n");
        let s = diff::load_schema(&cfg.source, cancel, &mut |_| {})?;
        log("Reading the target structure.\n");
        let t = diff::load_schema(&cfg.target, cancel, &mut |_| {})?;
        let (s2, t2) = map_schema(cfg, &rules, &s, &t);
        p.notes.extend(s.notes.iter().map(|n| format!("Source: {n}")));
        p.notes.extend(t.notes.iter().map(|n| format!("Target: {n}")));
        let items = diff::compare_schemas(&s2, &t2, false);
        let ticks = ticks(&items, cfg.drops);
        p.schema = diff::schema_script(&s2, &t2, &items, &ticks)?;
        for (i, it) in items.iter().enumerate() {
            if it.parent.is_some() || !ticks[i] {
                continue;
            }
            if it.kind == "table" && it.status == Status::OnlySource {
                created.insert(it.name.clone());
            }
            if it.kind == "table" && matches!(it.status, Status::Different | Status::OnlyTarget) {
                p.schema_tables.push(it.name.clone());
            }
            p.schema_items.push(format!("{} {} {}{}", it.status.mark(), it.kind, it.name, if it.detail.is_empty() { String::new() } else { format!(" ({})", it.detail) }));
        }
        let skipped = items.iter().filter(|i| i.parent.is_none() && i.status == Status::OnlyTarget).count() - items.iter().enumerate().filter(|(i, it)| it.parent.is_none() && it.status == Status::OnlyTarget && ticks[*i]).count();
        if skipped > 0 {
            p.notes.push(format!("{} only on the target {} left alone (tick \"drop what only the target has\" to drop {}).", plural(skipped, "object"), if skipped == 1 { "is" } else { "are" }, if skipped == 1 { "it" } else { "them" }));
        }
        log(&format!("Structure: {}.\n", if p.schema.is_empty() { "the same".to_string() } else { plural(p.schema.iter().filter(|s| !s.starts_with("--")).count(), "statement") }));
    }
    if cfg.data {
        p.tables = plan_rows(cfg, &rules, &created, cancel, log)?;
    }
    Ok(p)
}

/// What the structure script does: every difference, drops (also of columns, indexes...) only when asked. A
/// changed table whose only differences are drops is left alone without them (schema_script would take all of a
/// ticked table's parts when none is ticked).
pub fn ticks(items: &[diff::Item], drops: bool) -> Vec<bool> {
    let mut t: Vec<bool> = items.iter().map(|it| it.status != Status::Same && (drops || it.status != Status::OnlyTarget)).collect();
    for (i, it) in items.iter().enumerate() {
        if it.parent.is_none() && it.status == Status::Different {
            let any = items.iter().enumerate().any(|(j, c)| c.parent == Some(i) && t[j]);
            let has_children = items.iter().any(|c| c.parent == Some(i));
            if has_children && !any {
                t[i] = false;
            }
        }
    }
    t
}

/// The rows part of a plan (also run again after the structure script, when the target's tables changed).
pub fn plan_rows(cfg: &SyncCfg, rules: &[TableRule], created: &HashSet<String>, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Vec<TablePlan>> {
    let (sl, tl) = (manager::live(&cfg.source.conn)?, manager::live(&cfg.target.conn)?);
    let (sd, td) = (sl.dialect(), tl.dialect());
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let r = (|| {
        let target_tables: HashSet<String> = td.objects(&tgt, &cfg.target.base())?.tables.unwrap_or_default().into_iter().map(|t| t.name).collect();
        let mut out = Vec::new();
        for rule in rules {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let tname = rule.target_name().to_string();
            let mut tp = TablePlan { source: rule.source.clone(), target: tname.clone(), ..Default::default() };
            log(&format!("Comparing the rows of {} with {tname}.\n", rule.source));
            let sctx = cfg.source.ctx(&rule.source);
            let tctx = cfg.target.ctx(&tname);
            let result = (|| -> Res<()> {
                let si = copy::table_info(&src, sd, &sctx)?;
                let exists = target_tables.contains(&tname) || target_tables.iter().any(|t| t.eq_ignore_ascii_case(&tname));
                if !exists {
                    let m = resolve(rule, &si, None, sl.kind, tl.kind)?;
                    if !created.contains(&tname) {
                        return Err(SqlError::bad(format!("The target has no table {tname}: tick the structure to create it.")));
                    }
                    let mut sql = format!("SELECT COUNT(*) FROM {}", sd.name(&sctx)?);
                    if !m.src_where.is_empty() {
                        sql.push_str(&format!(" WHERE ({})", m.src_where));
                    }
                    tp.create_rows = Some(src.exec(&sql, &[])?.text(0, 0).parse().unwrap_or(0));
                    tp.mapped = Some(m);
                    return Ok(());
                }
                let ti = copy::table_info(&tgt, td, &tctx)?;
                let m = resolve(rule, &si, Some(&ti), sl.kind, tl.kind)?;
                tp.notes.extend(m.notes.clone());
                let r = compare_table(&src, sd, &sctx, &tgt, td, &tctx, &m, KEEP, cancel)?;
                let st = &r.stats;
                tp.counts = Counts { insert: if cfg.insert { st.only_source } else { 0 }, update: if cfg.update { st.different } else { 0 }, delete: if cfg.delete { st.only_target } else { 0 }, same: st.same, ..Default::default() };
                tp.counts.skipped = st.only_source + st.different + st.only_target - tp.counts.insert - tp.counts.update - tp.counts.delete;
                tp.capped = r.capped;
                let mut diffs: Vec<RowDiff> = r
                    .diffs
                    .into_iter()
                    .filter(|d| match d {
                        RowDiff::Insert(_) => cfg.insert,
                        RowDiff::Update { .. } => cfg.update,
                        RowDiff::Delete { .. } => cfg.delete,
                    })
                    .collect();
                if !m.tgt_where.is_empty() && cfg.insert {
                    hidden_rows_to_updates(&tgt, td, &tctx, &m, &mut diffs, &mut tp.counts, cancel)?;
                }
                tp.to_target = diffs;
                tp.mapped = Some(m);
                Ok(())
            })();
            if let Err(e) = result {
                if e.status == 499 {
                    return Err(e);
                }
                log(&format!("{}: {}\n", rule.source, e.message));
                tp.error = Some(e.message);
            } else {
                log(&format!("{} → {tname}: {}\n", rule.source, counts_text(&tp.counts, tp.create_rows)));
            }
            out.push(tp);
        }
        Ok(out)
    })();
    src.close();
    tgt.close();
    r
}

/// Inserts whose key exists on the target outside its filter become updates (or nothing, when the row is the same).
pub(crate) fn hidden_rows_to_updates(tgt: &Client, td: &dyn Dialect, tctx: &Ctx, m: &Mapped, diffs: &mut Vec<RowDiff>, counts: &mut Counts, cancel: &AtomicBool) -> Res<()> {
    let keys: Vec<Vec<Value>> = diffs.iter().filter_map(|d| if let RowDiff::Insert(r) = d { Some(m.key.iter().map(|&i| r[i].clone()).collect()) } else { None }).collect();
    if keys.is_empty() {
        return Ok(());
    }
    let types: Vec<&str> = m.cols.iter().map(|c| c.tgt_type.as_str()).collect();
    let found = fetch_by_keys(tgt, td, tctx, &m.tgt_names(), &m.key, &types, &keys, cancel)?;
    if found.is_empty() {
        return Ok(());
    }
    let mut out = Vec::with_capacity(diffs.len());
    for d in diffs.drain(..) {
        match d {
            RowDiff::Insert(row) => match found.get(&key_text(&row, &m.key)) {
                Some(there) => {
                    counts.insert -= 1;
                    let cells: Vec<(usize, Value, Value)> = row.iter().zip(there).enumerate().filter(|(i, (a, b))| !m.key.contains(i) && diff::canon(a) != diff::canon(b)).map(|(i, (a, b))| (i, a.clone(), b.clone())).collect();
                    if cells.is_empty() {
                        counts.same += 1;
                    } else {
                        counts.update += 1;
                        out.push(RowDiff::Update { key: m.key.iter().map(|&i| row[i].clone()).collect(), cells });
                    }
                }
                None => out.push(RowDiff::Insert(row)),
            },
            d => out.push(d),
        }
    }
    *diffs = out;
    Ok(())
}

/// Compares the rows of a table pair (both read ordered by the key, with their filters).
pub fn compare_table(src: &Client, sd: &dyn Dialect, sctx: &Ctx, tgt: &Client, td: &dyn Dialect, tctx: &Ctx, m: &Mapped, keep: usize, cancel: &AtomicBool) -> Res<DataResult> {
    let ssql = select_sql(sd, sctx, &m.src_names(), &m.src_where, &m.key_src())?;
    let tsql = select_sql(td, tctx, &m.tgt_names(), &m.tgt_where, &m.key_tgt())?;
    let mut mt = Matcher::new(m.key.clone(), keep);
    let (mut sr, mut tr) = (src.run(&ssql, true)?, tgt.run(&tsql, true)?);
    let r = (|| {
        let (mut s_done, mut t_done) = (false, false);
        while !(s_done && t_done) {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let from_source = !s_done && (t_done || mt.source_next());
            let reader = if from_source { &mut sr } else { &mut tr };
            let mut got = 0;
            while got < 2000 {
                match reader.read(2000 - got)? {
                    Ev::Rows(rows) => {
                        got += rows.len();
                        for r in rows {
                            if from_source {
                                mt.push_source(r);
                            } else {
                                mt.push_target(r);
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
            if mt.waiting() > 1_000_000 {
                return Err(SqlError::bad("More than a million rows could not be matched yet: the two databases sort the key differently (collation)."));
            }
        }
        mt.finish();
        Ok(())
    })();
    sr.close();
    tr.close();
    r?;
    Ok(DataResult { columns: m.to_target(), key: m.key.clone(), stats: mt.stats.clone(), capped: mt.capped, diffs: std::mem::take(&mut mt.diffs), partial: false })
}

/// The two structures as the rules see them: only the chosen tables, renamed, without the columns left out.
pub fn map_schema(cfg: &SyncCfg, rules: &[TableRule], src: &Schema, tgt: &Schema) -> (Schema, Schema) {
    let mut s = src.clone();
    let mut t = tgt.clone();
    let chosen = !cfg.tables.is_empty();
    if !cfg.objects {
        s.objects.clear();
        t.objects.clear();
    }
    let by_source: HashMap<&str, &TableRule> = rules.iter().map(|r| (r.source.as_str(), r)).collect();
    if chosen {
        s.tables.retain(|x| by_source.contains_key(x.name.as_str()));
        let targets: HashSet<&str> = rules.iter().map(|r| r.target_name()).collect();
        t.tables.retain(|x| targets.contains(x.name.as_str()));
    }
    // table and column renames, for the references of foreign keys too
    let table_name = |n: &str| by_source.get(n).map(|r| r.target_name().to_string()).unwrap_or_else(|| n.to_string());
    let col_name = |table: &str, c: &str| by_source.get(table).and_then(|r| r.rename.get(c).cloned()).unwrap_or_else(|| c.to_string());
    let mut checks = HashMap::new();
    for x in s.tables.iter_mut() {
        let Some(rule) = by_source.get(x.name.as_str()).copied() else { continue };
        let key = x.key().unwrap_or_default();
        let keep = |c: &str| key.iter().any(|k| k == c) || rule.updated_at.eq_ignore_ascii_case(c) || ((rule.columns.is_empty() || rule.columns.iter().any(|y| y.eq_ignore_ascii_case(c))) && !rule.ignore.iter().any(|y| y.eq_ignore_ascii_case(c)));
        let gone: Vec<String> = x.columns.iter().filter(|c| !keep(&c.name)).map(|c| c.name.clone()).collect();
        x.columns.retain(|c| !gone.contains(&c.name));
        x.indexes.retain(|i| !i.columns.iter().any(|c| gone.contains(c)));
        x.foreign_keys.retain(|f| !f.columns.iter().any(|c| gone.contains(c)));
        let old = x.name.clone();
        for c in x.columns.iter_mut() {
            c.name = col_name(&old, &c.name);
        }
        for i in x.indexes.iter_mut() {
            i.columns = i.columns.iter().map(|c| col_name(&old, c)).collect();
        }
        for f in x.foreign_keys.iter_mut() {
            f.columns = f.columns.iter().map(|c| col_name(&old, c)).collect();
            f.ref_columns = f.ref_columns.iter().map(|c| col_name(&f.ref_table, c)).collect();
            f.ref_table = table_name(&f.ref_table);
        }
        x.name = rule.target_name().to_string();
        // checks name columns in their own SQL: kept only when no column is renamed
        if let Some(ch) = src.checks.get(&old) {
            if rule.rename.is_empty() {
                checks.insert(x.name.clone(), ch.clone());
            }
        }
        // the target's columns this rule leaves out are not compared (never dropped or changed)
        if let Some(tt) = t.tables.iter_mut().find(|y| y.name == x.name) {
            let mapped: HashSet<String> = x.columns.iter().map(|c| c.name.to_ascii_lowercase()).collect();
            if !rule.columns.is_empty() || !rule.ignore.is_empty() {
                let hide: Vec<String> = tt.columns.iter().filter(|c| !mapped.contains(&c.name.to_ascii_lowercase())).map(|c| c.name.clone()).collect();
                tt.columns.retain(|c| !hide.contains(&c.name));
                tt.indexes.retain(|i| !i.columns.iter().any(|c| hide.contains(c)));
                tt.foreign_keys.retain(|f| !f.columns.iter().any(|c| hide.contains(c)));
            }
        }
    }
    s.checks = if chosen || rules.iter().any(|r| r.target_name() != r.source) { checks } else { src.checks.clone() };
    (s, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, t: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: t.into(), nullable: true, ..Default::default() }
    }

    #[test]
    fn sql_sync_map_schema_renames_and_hides() {
        let users = TableInfo { kind: "table".into(), name: "users".into(), columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "integer") }, col("email", "text"), col("secret", "text")], ..Default::default() };
        let orders = TableInfo {
            kind: "table".into(),
            name: "orders".into(),
            columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "integer") }, col("user_id", "integer")],
            foreign_keys: vec![FkInfo { name: "fk".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], ..Default::default() }],
            ..Default::default()
        };
        let other = TableInfo { kind: "table".into(), name: "other".into(), columns: vec![col("x", "int")], ..Default::default() };
        let people = TableInfo { kind: "table".into(), name: "people".into(), columns: vec![ColumnInfo { pk: true, nullable: false, ..col("id", "integer") }, col("mail", "text"), col("local_note", "text")], ..Default::default() };
        let src = Schema { kind: Some(Kind::Sqlite), tables: vec![users, orders], ..Default::default() };
        let tgt = Schema { kind: Some(Kind::Sqlite), tables: vec![people, other], ..Default::default() };
        let mut ru = TableRule::new("users");
        ru.target = "people".into();
        ru.rename.insert("email".into(), "mail".into());
        ru.ignore = vec!["secret".into()];
        let ro = TableRule::new("orders");
        let cfg = SyncCfg { tables: vec![ru.clone(), ro.clone()], schema: true, drops: true, ..Default::default() };
        let (s, t) = map_schema(&cfg, &[ru, ro], &src, &tgt);
        let p = s.table("people").unwrap();
        assert_eq!(p.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id", "mail"]);
        assert_eq!(s.table("orders").unwrap().foreign_keys[0].ref_table, "people");
        // the target's table not chosen is not there (never dropped); its extra column is hidden
        assert!(t.table("other").is_none());
        assert_eq!(t.table("people").unwrap().columns.len(), 2);
        let items = diff::compare_schemas(&s, &t, false);
        let script = diff::schema_script(&s, &t, &items, &ticks(&items, true)).unwrap().join(";\n");
        assert!(script.contains("CREATE TABLE \"orders\""), "{script}");
        assert!(!script.contains("DROP"), "{script}");
        assert!(!script.contains("local_note"), "{script}");
        // without drops, a table whose only difference is an extra target column is left alone
        let (s, t) = map_schema(&SyncCfg::default(), &[], &Schema { kind: Some(Kind::Sqlite), tables: vec![TableInfo { kind: "table".into(), name: "a".into(), columns: vec![col("x", "int")], ..Default::default() }], ..Default::default() }, &Schema { kind: Some(Kind::Sqlite), tables: vec![TableInfo { kind: "table".into(), name: "a".into(), columns: vec![col("x", "int"), col("y", "int")], ..Default::default() }], ..Default::default() });
        let items = diff::compare_schemas(&s, &t, false);
        assert!(diff::schema_script(&s, &t, &items, &ticks(&items, false)).unwrap().is_empty());
        assert!(diff::schema_script(&s, &t, &items, &ticks(&items, true)).unwrap().join(" ").contains("DROP"));
    }
}
