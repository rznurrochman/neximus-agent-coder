//! Two-way sync: rows changed on either side go to the other, matched by key.
//!
//! What changed is told by the snapshot of the last sync: for every key, the hash of the row both sides had then
//! (<data>/sql/sync/<pair>/<source>__<target>.snap, written only after both sides were changed without an error).
//! For a key with source hash s, target hash t and snapshot hash b:
//! - s = t: in sync (also when both changed the same way);
//! - changed on one side only (the other still equals b): the change goes to the other side - an update, an insert
//!   (new on one side: b is none) or a delete (gone on one side, the other side unchanged since the last sync);
//! - changed on both sides, differently (also: new on both sides with different values): a conflict, decided by
//!   the rule of the task: the source wins, the newest wins (the updated-at column of the table; a tie goes to the
//!   source), or ask (the user picks per row; a scheduled run skips them, reports them and leaves them for later).
//!
//! The rule for deletes, chosen to never lose a change: a delete goes to the other side only when that side did not
//! change the row since the last sync. Deleted on one side and changed on the other: the changed row wins and comes
//! back on the side that deleted it. Without a snapshot (the first run, or after the tables, columns or filters of
//! the pair changed) nothing is deleted: rows on one side only are copied to the other.
//!
//! Filters: a row that leaves one side's filter looks deleted there. Before a delete or an insert reaches a side
//! with a filter, the other side's / that side's whole table is asked whether the key is still there; when it is,
//! the row is left alone ("outside the filter") and kept out of the snapshot.
use super::*;
use std::path::PathBuf;

/// Every key of a table pair with its hashes, and the snapshot a successful apply writes.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    pub file: PathBuf,
    pub signature: String,
    /// there was no usable snapshot: nothing is deleted
    pub fresh: bool,
    /// the snapshot after the apply, for every key decided (not the conflicts)
    pub after: HashMap<String, u64>,
    /// the conflicts' hashes by key text: (source, target, snapshot)
    pub conflicts: HashMap<String, (u64, u64, Option<u64>)>,
}

/// The folder of a pair's state (snapshots, continuous marks): by the two places.
pub fn pair_dir(cfg: &SyncCfg) -> PathBuf {
    let text = format!("{}|{}", cfg.source.to_json(), cfg.target.to_json());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    records::sql_dir().join("sync").join(format!("{h:016x}"))
}

fn safe(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

pub fn snapshot_file(cfg: &SyncCfg, m: &Mapped) -> PathBuf {
    pair_dir(cfg).join(format!("{}__{}.snap", safe(&m.source), safe(&m.target)))
}

fn escape(k: &str) -> String {
    k.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")
}

fn unescape(k: &str) -> String {
    let mut out = String::with_capacity(k.len());
    let mut it = k.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

const HEAD: &str = "nxsync-snapshot 1";

/// The snapshot of a pair, when it was written for the same mapping.
pub fn load_snapshot(file: &std::path::Path, signature: &str) -> Option<HashMap<String, u64>> {
    let text = crate::os::fs::read_to_string(file).ok()?;
    let mut lines = text.split('\n');
    let head = lines.next()?;
    if head != format!("{HEAD}\t{}", escape(signature)) {
        return None;
    }
    let mut map = HashMap::new();
    for l in lines {
        if let Some((h, k)) = l.split_once('\t') {
            if let Ok(h) = u64::from_str_radix(h, 16) {
                map.insert(unescape(k), h);
            }
        }
    }
    Some(map)
}

pub fn save_snapshot(file: &std::path::Path, signature: &str, map: &HashMap<String, u64>) -> std::io::Result<()> {
    if let Some(d) = file.parent() {
        crate::os::fs::create_dir_all(d)?;
    }
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut text = format!("{HEAD}\t{}\n", escape(signature));
    for k in keys {
        text.push_str(&format!("{:016x}\t{}\n", map[k], escape(k)));
    }
    let tmp = file.with_extension("snap.part");
    crate::os::fs::write(&tmp, text)?;
    crate::os::fs::rename(&tmp, file)
}

/// What happens to one key (the pure decision, tested on its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decide {
    Same,
    Gone,
    ToTarget,
    ToSource,
    DeleteOnTarget,
    DeleteOnSource,
    Conflict,
}

pub fn decide(s: Option<u64>, t: Option<u64>, b: Option<u64>) -> Decide {
    match (s, t) {
        (None, None) => Decide::Gone,
        (Some(x), Some(y)) if x == y => Decide::Same,
        (Some(x), None) => {
            if b == Some(x) {
                Decide::DeleteOnSource
            } else {
                Decide::ToTarget
            }
        }
        (None, Some(y)) => {
            if b == Some(y) {
                Decide::DeleteOnTarget
            } else {
                Decide::ToSource
            }
        }
        (Some(x), Some(y)) => {
            if b == Some(x) {
                Decide::ToSource
            } else if b == Some(y) {
                Decide::ToTarget
            } else {
                Decide::Conflict
            }
        }
    }
}

/// Greater of two values of the updated-at column: numbers by value, the rest as canonical text.
pub fn newer(a: &Value, b: &Value) -> std::cmp::Ordering {
    let (x, y) = (diff::canon(a), diff::canon(b));
    match (a.is_null(), b.is_null()) {
        (true, true) => return std::cmp::Ordering::Equal,
        (true, false) => return std::cmp::Ordering::Less,
        (false, true) => return std::cmp::Ordering::Greater,
        _ => {}
    }
    match (x.parse::<f64>(), y.parse::<f64>()) {
        (Ok(p), Ok(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
        _ => x.cmp(&y),
    }
}

/// The cells of `from` that differ from `to` (not the key): an UPDATE of the side that has `to`.
fn cells(m: &Mapped, from: &[Value], to: &[Value]) -> Vec<(usize, Value, Value)> {
    from.iter().zip(to).enumerate().filter(|(i, (a, b))| !m.key.contains(i) && diff::canon(a) != diff::canon(b)).map(|(i, (a, b))| (i, a.clone(), b.clone())).collect()
}

/// Every cell but the key (an UPDATE when the other side's row is not at hand).
fn all_cells(m: &Mapped, from: &[Value]) -> Vec<(usize, Value, Value)> {
    from.iter().enumerate().filter(|(i, _)| !m.key.contains(i)).map(|(i, a)| (i, a.clone(), Value::Null)).collect()
}

fn key_of(m: &Mapped, row: &[Value]) -> Vec<Value> {
    m.key.iter().map(|&i| row[i].clone()).collect()
}

pub fn plan(cfg: &SyncCfg, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Plan> {
    let (sl, tl) = (manager::live(&cfg.source.conn)?, manager::live(&cfg.target.conn)?);
    let (sd, td) = (sl.dialect(), tl.dialect());
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let r = (|| {
        let mut p = Plan::default();
        for rule in rules(cfg, &src)? {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let mut tp = TablePlan { source: rule.source.clone(), target: rule.target_name().to_string(), ..Default::default() };
            log(&format!("Reading {} and {}.\n", tp.source, tp.target));
            match plan_table(cfg, &rule, &src, sd, &tgt, td, sl.kind, tl.kind, &mut tp, cancel) {
                Ok(()) => log(&format!("{} ↔ {}: {}{}\n", tp.source, tp.target, counts_text(&tp.counts, None), if tp.keys.as_ref().is_some_and(|k| k.fresh) { " (first sync: nothing is deleted)" } else { "" })),
                Err(e) if e.status == 499 => return Err(e),
                Err(e) => {
                    log(&format!("{}: {}\n", tp.source, e.message));
                    tp.error = Some(e.message);
                }
            }
            p.tables.push(tp);
        }
        Ok(p)
    })();
    src.close();
    tgt.close();
    r
}

#[allow(clippy::too_many_arguments)]
fn plan_table(cfg: &SyncCfg, rule: &TableRule, src: &Client, sd: &dyn Dialect, tgt: &Client, td: &dyn Dialect, sk: Kind, tk: Kind, tp: &mut TablePlan, cancel: &AtomicBool) -> Res<()> {
    let sctx = cfg.source.ctx(&rule.source);
    let tctx = cfg.target.ctx(rule.target_name());
    let si = copy::table_info(src, sd, &sctx)?;
    let ti = copy::table_info(tgt, td, &tctx).map_err(|e| SqlError::bad(format!("Two-way sync needs the table on both sides ({}: {}).", rule.target_name(), e.message)))?;
    let m = resolve(rule, &si, Some(&ti), sk, tk)?;
    if cfg.conflict == "newest" && m.updated.is_none() {
        return Err(SqlError::bad(format!("\"Newest wins\" needs the updated-at column of {}.", m.source)));
    }
    tp.notes.extend(m.notes.clone());
    let file = snapshot_file(cfg, &m);
    let signature = m.signature();
    let snap = load_snapshot(&file, &signature);
    let fresh = snap.is_none();
    let snap = snap.unwrap_or_default();
    // read both sides: every key with its hash, the rows only where they changed since the snapshot
    let read = |c: &Client, d: &dyn Dialect, ctx: &Ctx, names: Vec<&str>, w: &str| -> Res<(HashMap<String, u64>, HashMap<String, Vec<Value>>)> {
        let (mut hashes, mut rows) = (HashMap::new(), HashMap::new());
        stream(c, &select_sql(d, ctx, &names, w, &[])?, cancel, |row| {
            let k = key_text(&row, &m.key);
            let h = row_hash(&row);
            if snap.get(&k) != Some(&h) {
                rows.insert(k.clone(), row);
            }
            hashes.insert(k, h);
            Ok(())
        })?;
        Ok((hashes, rows))
    };
    let (sh, srows) = read(src, sd, &sctx, m.src_names(), &m.src_where)?;
    let (th, trows) = read(tgt, td, &tctx, m.tgt_names(), &m.tgt_where)?;
    let mut all: Vec<&String> = sh.keys().chain(th.keys()).chain(snap.keys()).collect();
    all.sort();
    all.dedup();
    let mut keys = Keys { file, signature, fresh, ..Default::default() };
    // deletes and inserts that a filter may hide: checked against the whole table of that side below
    let (mut del_src, mut del_tgt, mut ins_src, mut ins_tgt): (Vec<String>, Vec<String>, Vec<String>, Vec<String>) = Default::default();
    let mut conflicts = Vec::new();
    for k in all {
        let (s, t, b) = (sh.get(k).copied(), th.get(k).copied(), snap.get(k).copied());
        match decide(s, t, b) {
            Decide::Gone => {}
            Decide::Same => {
                tp.counts.same += 1;
                keys.after.insert(k.clone(), s.unwrap_or_default());
            }
            Decide::ToTarget => {
                let Some(row) = srows.get(k) else { continue };
                keys.after.insert(k.clone(), s.unwrap_or_default());
                if t.is_some() {
                    // the target's row is in memory only when it changed since the snapshot: else write every cell
                    let c = trows.get(k).map(|there| cells(&m, row, there)).unwrap_or_else(|| all_cells(&m, row));
                    if !c.is_empty() {
                        tp.counts.update += 1;
                        tp.to_target.push(RowDiff::Update { key: key_of(&m, row), cells: c });
                    }
                } else {
                    ins_tgt.push(k.clone());
                }
            }
            Decide::ToSource => {
                let Some(row) = trows.get(k) else { continue };
                keys.after.insert(k.clone(), t.unwrap_or_default());
                if s.is_some() {
                    let c = srows.get(k).map(|there| cells(&m, row, there)).unwrap_or_else(|| all_cells(&m, row));
                    if !c.is_empty() {
                        tp.counts.src_update += 1;
                        tp.to_source.push(RowDiff::Update { key: key_of(&m, row), cells: c });
                    }
                } else {
                    ins_src.push(k.clone());
                }
            }
            Decide::DeleteOnSource => del_src.push(k.clone()),
            Decide::DeleteOnTarget => del_tgt.push(k.clone()),
            Decide::Conflict => {
                let (Some(sr), Some(tr)) = (srows.get(k), trows.get(k)) else { continue };
                let (pick, why) = match cfg.conflict.as_str() {
                    "newest" => {
                        let at = m.updated.unwrap_or(0);
                        match newer(&tr[at], &sr[at]) {
                            std::cmp::Ordering::Greater => (Pick::Target, format!("the target's row is newer ({} > {})", tr[at].cell_text(), sr[at].cell_text())),
                            std::cmp::Ordering::Less => (Pick::Source, format!("the source's row is newer ({} > {})", sr[at].cell_text(), tr[at].cell_text())),
                            std::cmp::Ordering::Equal => (Pick::Source, "the same time on both sides: the source wins".to_string()),
                        }
                    }
                    "ask" => (Pick::Skip, if b.is_none() { "new on both sides with different values".to_string() } else { "changed on both sides".to_string() }),
                    _ => (Pick::Source, "the source wins".to_string()),
                };
                keys.conflicts.insert(k.clone(), (s.unwrap_or_default(), t.unwrap_or_default(), b));
                conflicts.push(Conflict { id: format!("{}|{}", m.source, k), key: key_of(&m, sr), source: Some(sr.clone()), target: Some(tr.clone()), pick, why });
            }
        }
    }
    // a key that a side's filter hides is still in that side's table: leave it alone
    let src_types: Vec<&str> = m.cols.iter().map(|c| c.src_type.as_str()).collect();
    let tgt_types: Vec<&str> = m.cols.iter().map(|c| c.tgt_type.as_str()).collect();
    let keys_of = |list: &[String]| -> Vec<Vec<Value>> { list.iter().map(|k| key_values(&m, k)).collect() };
    let present = |c: &Client, d: &dyn Dialect, ctx: &Ctx, names: Vec<&str>, types: &[&str], filtered: bool, list: &[String]| -> Res<HashSet<String>> {
        if !filtered || list.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(fetch_by_keys(c, d, ctx, &names, &m.key, types, &keys_of(list), cancel)?.into_keys().collect())
    };
    // inserts into the target / the source
    let hidden_t = present(tgt, td, &tctx, m.tgt_names(), &tgt_types, !m.tgt_where.is_empty(), &ins_tgt)?;
    for k in &ins_tgt {
        if hidden_t.contains(k) {
            tp.counts.skipped += 1;
            keys.after.remove(k);
            tp.notes.push(format!("Key {} is on the target outside its filter: left alone.", k.replace('\u{1f}', ", ")));
        } else if let Some(r) = srows.get(k) {
            tp.counts.insert += 1;
            tp.to_target.push(RowDiff::Insert(r.clone()));
        }
    }
    let hidden_s = present(src, sd, &sctx, m.src_names(), &src_types, !m.src_where.is_empty(), &ins_src)?;
    for k in &ins_src {
        if hidden_s.contains(k) {
            tp.counts.skipped += 1;
            keys.after.remove(k);
            tp.notes.push(format!("Key {} is on the source outside its filter: left alone.", k.replace('\u{1f}', ", ")));
        } else if let Some(r) = trows.get(k) {
            tp.counts.src_insert += 1;
            tp.to_source.push(RowDiff::Insert(r.clone()));
        }
    }
    // deletes: the row left one side's filtered rows; is it gone from that side's whole table?
    let still_t = present(tgt, td, &tctx, m.tgt_names(), &tgt_types, !m.tgt_where.is_empty(), &del_src)?;
    for k in &del_src {
        if still_t.contains(k) {
            tp.counts.skipped += 1;
            keys.after.remove(k);
        } else {
            tp.counts.src_delete += 1;
            tp.to_source.push(RowDiff::Delete { key: key_values(&m, k), row: Vec::new() });
        }
    }
    let still_s = present(src, sd, &sctx, m.src_names(), &src_types, !m.src_where.is_empty(), &del_tgt)?;
    for k in &del_tgt {
        if still_s.contains(k) {
            tp.counts.skipped += 1;
            keys.after.remove(k);
        } else {
            tp.counts.delete += 1;
            tp.to_target.push(RowDiff::Delete { key: key_values(&m, k), row: Vec::new() });
        }
    }
    tp.counts.conflicts = conflicts.len() as u64;
    tp.conflicts = conflicts;
    tp.keys = Some(keys);
    tp.mapped = Some(m);
    Ok(())
}

/// The key values of a key text (whole numbers in integer columns, else the canonical text).
pub fn key_values(m: &Mapped, k: &str) -> Vec<Value> {
    k.split('\u{1f}')
        .zip(&m.key)
        .map(|(c, &i)| {
            let t = m.cols.get(i).map(|x| x.src_type.to_ascii_lowercase()).unwrap_or_default();
            match c.parse::<i64>() {
                Ok(n) if !(c.len() > 1 && c.starts_with('0')) && (t.contains("int") || t.contains("serial") || t.starts_with("number") || t.starts_with("numeric")) => Value::Int(n),
                _ => Value::Text(c.to_string()),
            }
        })
        .collect()
}

/// The changes of a table with the conflicts decided: the rule's pick, or the user's (by conflict id).
pub fn with_resolutions(t: &TablePlan, res: &HashMap<String, Pick>) -> (Vec<RowDiff>, Vec<RowDiff>) {
    let (mut to_t, mut to_s) = (t.to_target.clone(), t.to_source.clone());
    let Some(m) = &t.mapped else { return (to_t, to_s) };
    for c in &t.conflicts {
        let pick = res.get(&c.id).copied().unwrap_or(c.pick);
        let (Some(s), Some(g)) = (&c.source, &c.target) else { continue };
        match pick {
            Pick::Source => {
                let cl = cells(m, s, g);
                if !cl.is_empty() {
                    to_t.push(RowDiff::Update { key: c.key.clone(), cells: cl });
                }
            }
            Pick::Target => {
                let cl = cells(m, g, s);
                if !cl.is_empty() {
                    to_s.push(RowDiff::Update { key: c.key.clone(), cells: cl });
                }
            }
            Pick::Skip => {}
        }
    }
    (to_t, to_s)
}

/// The conflicts left undecided.
pub fn skipped(t: &TablePlan, res: &HashMap<String, Pick>) -> Vec<Conflict> {
    t.conflicts.iter().filter(|c| res.get(&c.id).copied().unwrap_or(c.pick) == Pick::Skip).cloned().collect()
}

/// Writes the snapshot of a table after both sides were changed.
pub fn write_snapshot(t: &TablePlan, res: &HashMap<String, Pick>) -> Res<()> {
    let Some(k) = &t.keys else { return Ok(()) };
    let mut map = k.after.clone();
    for c in &t.conflicts {
        let text = c.id.split_once('|').map(|(_, x)| x.to_string()).unwrap_or_default();
        let Some(&(s, g, b)) = k.conflicts.get(&text) else { continue };
        match res.get(&c.id).copied().unwrap_or(c.pick) {
            Pick::Source => {
                map.insert(text, s);
            }
            Pick::Target => {
                map.insert(text, g);
            }
            Pick::Skip => {
                if let Some(b) = b {
                    map.insert(text, b);
                }
            }
        }
    }
    save_snapshot(&k.file, &k.signature, &map).map_err(|e| SqlError::bad(format!("Cannot write the sync snapshot {}: {e}", k.file.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_sync_twoway_decisions() {
        use Decide::*;
        // in sync, gone on both sides
        assert_eq!(decide(Some(1), Some(1), Some(9)), Same);
        assert_eq!(decide(None, None, Some(1)), Gone);
        // first run (no snapshot): copies, never deletes; differing rows are conflicts
        assert_eq!(decide(Some(1), None, None), ToTarget);
        assert_eq!(decide(None, Some(1), None), ToSource);
        assert_eq!(decide(Some(1), Some(2), None), Conflict);
        // one side changed
        assert_eq!(decide(Some(2), Some(1), Some(1)), ToTarget);
        assert_eq!(decide(Some(1), Some(2), Some(1)), ToSource);
        // deleted on one side, the other unchanged: the delete goes over
        assert_eq!(decide(Some(1), None, Some(1)), DeleteOnSource);
        assert_eq!(decide(None, Some(1), Some(1)), DeleteOnTarget);
        // deleted on one side, changed on the other: the change wins
        assert_eq!(decide(Some(2), None, Some(1)), ToTarget);
        assert_eq!(decide(None, Some(2), Some(1)), ToSource);
        // both changed differently
        assert_eq!(decide(Some(2), Some(3), Some(1)), Conflict);
    }

    #[test]
    fn sql_sync_twoway_newer_and_snapshot_file() {
        use std::cmp::Ordering::*;
        assert_eq!(newer(&Value::Text("2026-01-02 10:00:00".into()), &Value::Text("2026-01-02T09:00:00".into())), Greater);
        assert_eq!(newer(&Value::Int(5), &Value::Float(10.0)), Less);
        assert_eq!(newer(&Value::Null, &Value::Int(1)), Less);
        let dir = std::env::temp_dir().join(format!("nx-sync-snap-{}", std::process::id()));
        let f = dir.join("a__b.snap");
        let mut m = HashMap::new();
        m.insert("1".to_string(), 0xdead_beef_u64);
        m.insert("a\u{1f}b\nc\\d".to_string(), 7);
        save_snapshot(&f, "sig\twith\ttabs", &m).unwrap();
        assert_eq!(load_snapshot(&f, "sig\twith\ttabs").unwrap(), m);
        assert!(load_snapshot(&f, "other").is_none());
        let _ = crate::os::fs::remove_dir_all(dir);
    }

    #[test]
    fn sql_sync_twoway_resolutions_and_snapshot() {
        let m = Mapped { source: "t".into(), target: "t".into(), cols: vec![MapCol { src: "id".into(), tgt: "id".into(), ..Default::default() }, MapCol { src: "v".into(), tgt: "v".into(), ..Default::default() }], key: vec![0], ..Default::default() };
        let s = vec![Value::Int(1), Value::Text("s".into())];
        let g = vec![Value::Int(1), Value::Text("g".into())];
        let dir = std::env::temp_dir().join(format!("nx-sync-res-{}", std::process::id()));
        let mut keys = Keys { file: dir.join("t__t.snap"), signature: "x".into(), ..Default::default() };
        keys.after.insert("2".into(), 22);
        keys.conflicts.insert("1".into(), (row_hash(&s), row_hash(&g), Some(5)));
        let t = TablePlan { mapped: Some(m), conflicts: vec![Conflict { id: "t|1".into(), key: vec![Value::Int(1)], source: Some(s.clone()), target: Some(g.clone()), pick: Pick::Skip, why: String::new() }], keys: Some(keys), ..Default::default() };
        let none = HashMap::new();
        assert_eq!(with_resolutions(&t, &none), (vec![], vec![]));
        assert_eq!(skipped(&t, &none).len(), 1);
        let mut pick = HashMap::new();
        pick.insert("t|1".to_string(), Pick::Target);
        let (tt, ts) = with_resolutions(&t, &pick);
        assert!(tt.is_empty());
        assert_eq!(ts, vec![RowDiff::Update { key: vec![Value::Int(1)], cells: vec![(1, Value::Text("g".into()), Value::Text("s".into()))] }]);
        // a skipped conflict keeps the old snapshot hash; a picked one takes the winner's
        write_snapshot(&t, &none).unwrap();
        let snap = load_snapshot(&dir.join("t__t.snap"), "x").unwrap();
        assert_eq!((snap["1"], snap["2"]), (5, 22));
        write_snapshot(&t, &pick).unwrap();
        assert_eq!(load_snapshot(&dir.join("t__t.snap"), "x").unwrap()["1"], row_hash(&g));
        let _ = crate::os::fs::remove_dir_all(dir);
    }
}
