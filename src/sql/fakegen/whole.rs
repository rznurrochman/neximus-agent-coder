//! Fake data for a whole database at once: many tables (all by default), rows per table (one number for all, or per
//! table), the rules of their columns, a locale, and the AI for text columns. Tables are filled in foreign-key order,
//! parents first, so the children pick from the parents' real key values (also keys of several columns, as whole
//! tuples). Self-references and cycles: a foreign key inside a cycle whose columns may be NULL is left NULL in the
//! first pass and filled in a second pass (UPDATE of the new rows; a table that references itself becomes a tree:
//! each row points to an earlier one); a cycle of NOT NULL foreign keys cannot be filled and is reported. One job
//! with progress per table, Stop, and a summary. `run_task` runs a saved "generate" task.
use super::super::client::Client;
use super::super::copy::{self, Place};
use super::super::dialect::Dialect;
use super::super::tasks::Task;
use super::super::{manager, Ctx, FkInfo, Kind, Res, SqlError, TableInfo, Value};
use super::ai::{self, AiCol, AiOpts, Pool};
use super::locale::Locale;
use super::rules::ColRule;
use super::{rules, Gen, Generator, Rng};
use serde_json::{json, Value as J};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Parent key values read for a foreign key.
pub const PARENTS: usize = 5000;

/// One table of the job.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableCfg {
    pub name: String,
    /// None: the job's number of rows
    pub rows: Option<u64>,
    pub rules: Vec<ColRule>,
    /// the AI fills the table's text columns (those `ai::suitable` picks; a rule's `ai` picks one column)
    pub ai: bool,
}

/// A whole job, as the screen edits it and a task saves it.
#[derive(Debug, Clone, PartialEq)]
pub struct GenCfg {
    pub place: Place,
    pub tables: Vec<TableCfg>,
    /// rows of a table that does not say
    pub rows: u64,
    pub locale: Locale,
    pub seed: u64,
    pub batch: usize,
    /// the AI may be asked at all (then per table / per column)
    pub ai: bool,
    pub ai_opts: AiOpts,
    /// stop at the first table that fails (else go on with the others)
    pub stop_on_error: bool,
}

impl Default for GenCfg {
    fn default() -> Self {
        GenCfg { place: Place::default(), tables: Vec::new(), rows: 100, locale: Locale::En, seed: 1, batch: 500, ai: false, ai_opts: AiOpts::default(), stop_on_error: false }
    }
}

impl GenCfg {
    pub fn to_json(&self) -> J {
        json!({
            "place": self.place.to_json(), "rows": self.rows, "locale": self.locale.as_str(), "seed": self.seed, "batch": self.batch,
            "ai": self.ai, "aiOpts": self.ai_opts.to_json(), "stopOnError": self.stop_on_error,
            "tables": self.tables.iter().map(|t| json!({ "name": t.name, "rows": t.rows, "ai": t.ai, "columns": ColRule::list_json(&t.rules) })).collect::<Vec<_>>(),
        })
    }
    pub fn from_json(v: &J) -> GenCfg {
        let d = GenCfg::default();
        GenCfg {
            place: Place::from_json(&v["place"]),
            rows: v["rows"].as_u64().unwrap_or(d.rows).min(10_000_000),
            locale: Locale::parse(v["locale"].as_str().unwrap_or("")),
            seed: v["seed"].as_u64().unwrap_or(d.seed),
            batch: v["batch"].as_u64().map(|b| b as usize).unwrap_or(d.batch).clamp(1, 50_000),
            ai: v["ai"].as_bool().unwrap_or(false),
            ai_opts: AiOpts::from_json(&v["aiOpts"]),
            stop_on_error: v["stopOnError"].as_bool().unwrap_or(false),
            tables: v["tables"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| {
                            let name = t["name"].as_str().or_else(|| t.as_str())?.to_string();
                            Some(TableCfg { name, rows: t["rows"].as_u64().map(|n| n.min(10_000_000)), ai: t["ai"].as_bool().unwrap_or(false), rules: ColRule::list_from(&t["columns"]) })
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
    pub fn rows_of(&self, t: &TableCfg) -> u64 {
        t.rows.unwrap_or(self.rows)
    }
    /// The AI requests the job may make at most (tables that use the AI).
    pub fn ai_requests(&self) -> usize {
        if !self.ai {
            return 0;
        }
        self.tables.iter().filter(|t| t.ai || t.rules.iter().any(|r| r.ai)).map(|t| ai::requests_needed(self.rows_of(t), &self.ai_opts)).sum()
    }
}

// ---------- the order ----------

/// A foreign key filled in the second pass.
#[derive(Debug, Clone, PartialEq)]
pub struct Deferred {
    /// the table (index in the job's tables) that holds the foreign key
    pub table: usize,
    pub fk: FkInfo,
}

/// In which order the tables are filled, which foreign keys wait for the second pass, which tables cannot be filled.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Order {
    pub order: Vec<usize>,
    pub deferred: Vec<Deferred>,
    /// table index, why
    pub blocked: Vec<(usize, String)>,
}

/// Strongly connected components (Tarjan): the component of every node.
fn components(n: usize, adj: &[Vec<usize>]) -> Vec<usize> {
    struct T<'a> {
        adj: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on: Vec<bool>,
        stack: Vec<usize>,
        comp: Vec<usize>,
        next: usize,
        comps: usize,
    }
    fn visit(t: &mut T, v: usize) {
        t.index[v] = Some(t.next);
        t.low[v] = t.next;
        t.next += 1;
        t.stack.push(v);
        t.on[v] = true;
        for &w in &t.adj[v] {
            match t.index[w] {
                None => {
                    visit(t, w);
                    t.low[v] = t.low[v].min(t.low[w]);
                }
                Some(iw) if t.on[w] => t.low[v] = t.low[v].min(iw),
                _ => {}
            }
        }
        if Some(t.low[v]) == t.index[v] {
            while let Some(w) = t.stack.pop() {
                t.on[w] = false;
                t.comp[w] = t.comps;
                if w == v {
                    break;
                }
            }
            t.comps += 1;
        }
    }
    let mut t = T { adj, index: vec![None; n], low: vec![0; n], on: vec![false; n], stack: Vec::new(), comp: vec![0; n], next: 0, comps: 0 };
    for v in 0..n {
        if t.index[v].is_none() {
            visit(&mut t, v);
        }
    }
    t.comp
}

fn fk_nullable(t: &TableInfo, f: &FkInfo) -> bool {
    f.columns.iter().all(|c| t.columns.iter().find(|x| &x.name == c).is_some_and(|x| x.nullable && !x.pk))
}

/// The order of the tables: parents first. A foreign key inside a cycle (or to its own table) whose columns may be
/// NULL is deferred to the second pass; a cycle that still remains is made of NOT NULL foreign keys: its tables are
/// blocked. Foreign keys to tables outside the job do not order anything (their parents' rows are read as they are).
pub fn order_tables(infos: &[TableInfo]) -> Order {
    let n = infos.len();
    let at: HashMap<&str, usize> = infos.iter().enumerate().map(|(i, t)| (t.name.as_str(), i)).collect();
    // edges: child -> parent, with the foreign key
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    for (i, t) in infos.iter().enumerate() {
        for (k, f) in t.foreign_keys.iter().enumerate() {
            if let Some(&j) = at.get(f.ref_table.as_str()) {
                edges.push((i, j, k));
            }
        }
    }
    let adj = |es: &[(usize, usize, usize)]| -> Vec<Vec<usize>> {
        let mut a = vec![Vec::new(); n];
        for &(i, j, _) in es {
            a[i].push(j);
        }
        a
    };
    let comp = components(n, &adj(&edges));
    let size = |c: usize, comp: &[usize]| comp.iter().filter(|x| **x == c).count();
    let mut out = Order::default();
    let mut kept = Vec::new();
    for &(i, j, k) in &edges {
        let in_cycle = i == j || (comp[i] == comp[j] && size(comp[i], &comp) > 1);
        if in_cycle && fk_nullable(&infos[i], &infos[i].foreign_keys[k]) {
            out.deferred.push(Deferred { table: i, fk: infos[i].foreign_keys[k].clone() });
        } else {
            kept.push((i, j, k));
        }
    }
    // what is left of a cycle is NOT NULL all the way round
    let comp2 = components(n, &adj(&kept));
    let mut blocked: HashSet<usize> = HashSet::new();
    for &(i, j, k) in &kept {
        if i == j {
            if blocked.insert(i) {
                let f = &infos[i].foreign_keys[k];
                out.blocked.push((i, format!("{}.{} references its own table and cannot be NULL: the first row has nothing to point to. Make the column nullable, or add a first row by hand.", infos[i].name, f.columns.join(", "))));
            }
        } else if comp2[i] == comp2[j] {
            let members: Vec<usize> = (0..n).filter(|x| comp2[*x] == comp2[i]).collect();
            let names: Vec<&str> = members.iter().map(|x| infos[*x].name.as_str()).collect();
            for m in members {
                if blocked.insert(m) {
                    out.blocked.push((m, format!("{} is in a cycle of NOT NULL foreign keys ({} → {}): no table of it can be filled first. Make one of those foreign key columns nullable.", infos[m].name, names.join(" → "), names[0])));
                }
            }
        }
    }
    let deps: Vec<Vec<usize>> = (0..n).map(|i| kept.iter().filter(|e| e.0 == i && e.1 != i && !blocked.contains(&e.1)).map(|e| e.1).collect()).collect();
    out.order = copy::topo_order(&deps).into_iter().filter(|i| !blocked.contains(i)).collect();
    out
}

// ---------- running ----------

/// What a running job tells its screen.
#[derive(Debug, Clone)]
pub enum GEv {
    Log(String),
    /// table index (in cfg.tables), rows done, rows wanted, rows per second
    Progress { table: usize, rows: u64, total: u64, rate: f64 },
    /// table index, finished without error, rows inserted
    Done { table: usize, ok: bool, rows: u64 },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableSummary {
    pub name: String,
    pub wanted: u64,
    pub inserted: u64,
    pub ok: bool,
    pub skipped: bool,
    pub message: String,
    pub ms: u64,
    /// rows whose deferred foreign keys were filled in the second pass
    pub updated: u64,
    pub ai_requests: usize,
    pub ai_values: usize,
    pub ai_invalid: usize,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub tables: Vec<TableSummary>,
    pub order: Vec<String>,
    pub deferred: Vec<String>,
    pub blocked: Vec<String>,
    pub ai_requests: usize,
    pub ms: u64,
    pub stopped: bool,
}

impl Summary {
    pub fn to_json(&self) -> J {
        json!({
            "order": self.order, "deferred": self.deferred, "blocked": self.blocked, "aiRequests": self.ai_requests, "ms": self.ms, "stopped": self.stopped,
            "inserted": self.tables.iter().map(|t| t.inserted).sum::<u64>(),
            "failed": self.tables.iter().filter(|t| !t.ok && !t.skipped).count(),
            "tables": self.tables.iter().map(|t| json!({
                "name": t.name, "wanted": t.wanted, "inserted": t.inserted, "ok": t.ok, "skipped": t.skipped, "message": t.message, "ms": t.ms,
                "updated": t.updated, "aiRequests": t.ai_requests, "aiValues": t.ai_values, "aiInvalid": t.ai_invalid, "notes": t.notes,
            })).collect::<Vec<_>>(),
        })
    }
    pub fn failed(&self) -> usize {
        self.tables.iter().filter(|t| !t.ok && !t.skipped).count()
    }
    /// The summary as lines of text (the log, a task's log).
    pub fn text(&self) -> String {
        let mut out = String::new();
        for t in &self.tables {
            let state = if t.skipped { "skipped" } else if t.ok { "ok" } else { "FAILED" };
            out.push_str(&format!("{}: {state}, {} of {} rows", t.name, t.inserted, t.wanted));
            if t.updated > 0 {
                out.push_str(&format!(", {} foreign keys filled in the second pass", t.updated));
            }
            if t.ai_requests > 0 {
                out.push_str(&format!(", AI: {} requests, {} values ({} did not fit)", t.ai_requests, t.ai_values, t.ai_invalid));
            }
            if !t.message.is_empty() {
                out.push_str(&format!(" — {}", t.message));
            }
            out.push('\n');
            for n in &t.notes {
                out.push_str(&format!("  note: {n}\n"));
            }
        }
        out.push_str(&format!("{} rows in {} tables, {} AI requests, {:.1} s{}.\n", self.tables.iter().map(|t| t.inserted).sum::<u64>(), self.tables.iter().filter(|t| t.inserted > 0).count(), self.ai_requests, self.ms as f64 / 1000.0, if self.stopped { " (stopped)" } else { "" }));
        out
    }
}

/// The AI provider: its settings and the decrypted Anthropic key.
pub type Provider = (crate::views::code::codecore::ai::Settings, Option<String>);

fn mix(seed: u64, name: &str) -> u64 {
    name.bytes().fold(seed ^ 0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Runs a job. Stops between batches when `cancel` is set. Listed in Background tasks while it runs.
pub fn run_generate(cfg: &GenCfg, provider: Option<Provider>, cancel: &AtomicBool, ev: &mut dyn FnMut(GEv)) -> Res<Summary> {
    let conn_name = manager::live(&cfg.place.conn).ok().map(|l| l.name.lock().map(|n| n.clone()).unwrap_or_default()).unwrap_or_default();
    let title = format!("{} table{} of {}", cfg.tables.len(), if cfg.tables.len() == 1 { "" } else { "s" }, cfg.place.db.clone().unwrap_or(conn_name.clone()));
    let tracked = crate::tasks::adhoc::track("SQL generate data", &title, &conn_name, crate::tasks::OpenTarget::new("sql", "", "sql", "SQL"), true);
    let n = cfg.tables.len().max(1);
    let mut finished = 0usize;
    let r = run_body(cfg, provider, cancel, &mut |e: GEv| {
        match &e {
            GEv::Log(s) => tracked.log(s),
            GEv::Progress { table, rows, total, rate } => {
                tracked.progress(Some((finished as f32 + *rows as f32 / (*total).max(1) as f32) / n as f32));
                tracked.status(&format!("{}: {rows} of {total} rows", cfg.tables.get(*table).map(|t| t.name.as_str()).unwrap_or("")), Some(*rate), "rows");
            }
            GEv::Done { .. } => finished += 1,
        }
        if tracked.cancelled() {
            cancel.store(true, Ordering::SeqCst);
        }
        ev(e)
    });
    tracked.finish(match &r {
        Ok(s) if s.failed() > 0 => Err(format!("{} table(s) failed", s.failed())),
        Ok(_) => Ok(()),
        Err(e) => Err(e.message.clone()),
    });
    r
}

fn run_body(cfg: &GenCfg, provider: Option<Provider>, cancel: &AtomicBool, ev: &mut dyn FnMut(GEv)) -> Res<Summary> {
    if cfg.tables.is_empty() {
        return Err(SqlError::bad("Pick at least one table."));
    }
    let live = manager::live(&cfg.place.conn)?;
    if live.read_only() {
        return Err(SqlError::new(403, "The connection is read-only."));
    }
    let d = live.dialect();
    let c = manager::temp(&cfg.place.conn, cfg.place.db.as_deref())?;
    let r = generate_with(&c, d, cfg, provider, cancel, ev);
    c.close();
    r
}

/// How the rows a table got can be found again (for the second pass).
enum NewRows {
    None,
    /// an auto-increment key: the rows above the largest key from before
    After { key: String, max: Option<Value> },
    /// the keys the generator made
    Keys { cols: Vec<String>, keys: Vec<Vec<Value>> },
}

fn read_tuples(c: &Client, d: &dyn Dialect, ctx: &Ctx, cols: &[String], max: usize) -> Res<Vec<Vec<Value>>> {
    let list: Vec<String> = cols.iter().map(|n| d.q(n)).collect();
    let sql = format!("SELECT DISTINCT {} FROM {}", list.join(", "), d.name(ctx)?);
    let r = c.exec(&d.page(&sql, "", max.max(1), 0), &[])?;
    Ok(r.rows.into_iter().filter(|r| !r.iter().any(|v| v.is_null())).collect())
}

fn parent_ctx(place: &Place, f: &FkInfo) -> Ctx {
    Ctx { schema: f.ref_schema.clone().or(place.schema.clone()), ..place.ctx(&f.ref_table) }
}

fn generate_with(c: &Client, d: &dyn Dialect, cfg: &GenCfg, provider: Option<Provider>, cancel: &AtomicBool, ev: &mut dyn FnMut(GEv)) -> Res<Summary> {
    let started = Instant::now();
    let mut infos = Vec::new();
    for t in &cfg.tables {
        let info = copy::table_info(c, d, &cfg.place.ctx(&t.name))?;
        if info.kind != "table" {
            return Err(SqlError::bad(format!("{} is not a table.", t.name)));
        }
        infos.push(info);
    }
    let ord = order_tables(&infos);
    let mut sum = Summary { order: ord.order.iter().map(|&i| cfg.tables[i].name.clone()).collect(), ..Default::default() };
    sum.tables = cfg.tables.iter().map(|t| TableSummary { name: t.name.clone(), wanted: cfg.rows_of(t), ..Default::default() }).collect();
    sum.deferred = ord.deferred.iter().map(|x| format!("{}.{} → {}", cfg.tables[x.table].name, x.fk.columns.join(", "), x.fk.ref_table)).collect();
    ev(GEv::Log(format!("Order: {}", sum.order.join(" → "))));
    if !sum.deferred.is_empty() {
        ev(GEv::Log(format!("Filled in a second pass (NULL first): {}", sum.deferred.join("; "))));
    }
    for (i, why) in &ord.blocked {
        sum.blocked.push(why.clone());
        sum.tables[*i].skipped = true;
        sum.tables[*i].message = why.clone();
        ev(GEv::Log(format!("Skipped: {why}")));
        ev(GEv::Done { table: *i, ok: false, rows: 0 });
    }
    let mut ask = provider.map(|(s, k)| ai::asker(s, k));
    let mut new_rows: HashMap<usize, NewRows> = HashMap::new();
    for &i in &ord.order {
        if cancel.load(Ordering::SeqCst) {
            sum.stopped = true;
            break;
        }
        let t0 = Instant::now();
        let deferred: Vec<&Deferred> = ord.deferred.iter().filter(|x| x.table == i).collect();
        let needs_keys = ord.deferred.iter().any(|x| x.table == i);
        let r = gen_table(c, d, cfg, i, &infos[i], &deferred, needs_keys, ask.as_mut().map(|a| a as &mut dyn FnMut(&str, &str) -> Result<String, String>), cancel, ev);
        let ts = &mut sum.tables[i];
        ts.ms = t0.elapsed().as_millis() as u64;
        match r {
            Ok(out) => {
                ts.inserted = out.inserted;
                ts.ok = out.inserted == ts.wanted;
                ts.notes = out.notes;
                ts.ai_requests = out.pool.requests;
                ts.ai_values = out.pool.valid;
                ts.ai_invalid = out.pool.invalid;
                sum.ai_requests += out.pool.requests;
                if out.inserted < ts.wanted {
                    ts.message = "stopped".into();
                }
                new_rows.insert(i, out.new_rows);
                ev(GEv::Log(format!("{}: {} rows in {:.1} s.", ts.name, out.inserted, ts.ms as f64 / 1000.0)));
                ev(GEv::Done { table: i, ok: ts.ok, rows: out.inserted });
            }
            Err(e) => {
                ts.message = e.message.clone();
                ev(GEv::Log(format!("{}: {}", ts.name, e.message)));
                ev(GEv::Done { table: i, ok: false, rows: 0 });
                if cfg.stop_on_error {
                    sum.ms = started.elapsed().as_millis() as u64;
                    return Err(SqlError::new(e.status, format!("{} failed: {}", cfg.tables[i].name, e.message)));
                }
            }
        }
    }
    // the second pass: the foreign keys that were left NULL
    for x in &ord.deferred {
        if cancel.load(Ordering::SeqCst) {
            sum.stopped = true;
            break;
        }
        let Some(nr) = new_rows.get(&x.table) else { continue };
        match fill_deferred(c, d, cfg, &infos[x.table], x, nr, cancel) {
            Ok((n, note)) => {
                sum.tables[x.table].updated += n;
                if let Some(note) = note {
                    sum.tables[x.table].notes.push(note);
                }
                ev(GEv::Log(format!("{}.{}: {n} rows point to {} now.", cfg.tables[x.table].name, x.fk.columns.join(", "), x.fk.ref_table)));
            }
            Err(e) => {
                let ts = &mut sum.tables[x.table];
                ts.ok = false;
                ts.message = format!("the second pass of {} failed: {}", x.fk.columns.join(", "), e.message);
                ev(GEv::Log(format!("{}: {}", ts.name, ts.message)));
            }
        }
    }
    sum.ms = started.elapsed().as_millis() as u64;
    Ok(sum)
}

struct TableOut {
    inserted: u64,
    notes: Vec<String>,
    pool: Pool,
    new_rows: NewRows,
}

#[allow(clippy::too_many_arguments)]
fn gen_table(c: &Client, d: &dyn Dialect, cfg: &GenCfg, i: usize, info: &TableInfo, deferred: &[&Deferred], needs_keys: bool, ask: Option<&mut dyn FnMut(&str, &str) -> Result<String, String>>, cancel: &AtomicBool, ev: &mut dyn FnMut(GEv)) -> Res<TableOut> {
    let t = &cfg.tables[i];
    let ctx = cfg.place.ctx(&t.name);
    let rows = cfg.rows_of(t);
    let mut notes = Vec::new();
    if rows == 0 {
        return Ok(TableOut { inserted: 0, notes, pool: Pool::default(), new_rows: NewRows::None });
    }
    // the plan reads the parents' keys now: they were filled before
    let plan = super::plan(c, d, &ctx, PARENTS)?;
    notes.extend(plan.notes.iter().cloned());
    let mut cols = plan.cols.clone();
    let mut unique = plan.unique.clone();
    rules::apply(&mut cols, &mut unique, &t.rules).map_err(SqlError::bad)?;
    // the second pass fills these
    let later: HashSet<&str> = deferred.iter().flat_map(|x| x.fk.columns.iter().map(|s| s.as_str())).collect();
    for col in cols.iter_mut().filter(|c| later.contains(c.name.as_str())) {
        col.gen = Gen::Null;
        col.nulls = 0.0;
    }
    // foreign keys of several columns: whole tuples of the parent
    let mut tuples: Vec<(Vec<usize>, Vec<Vec<Value>>)> = Vec::new();
    for f in info.foreign_keys.iter().filter(|f| f.columns.len() > 1 && !f.columns.iter().any(|c| later.contains(c.as_str()))) {
        let at: Option<Vec<usize>> = f.columns.iter().map(|n| cols.iter().position(|c| &c.name == n)).collect();
        let Some(at) = at else { continue };
        let list = read_tuples(c, d, &parent_ctx(&cfg.place, f), &f.ref_columns, PARENTS)?;
        if list.is_empty() {
            if fk_nullable(info, f) {
                for &k in &at {
                    cols[k].gen = Gen::Null;
                }
                notes.push(format!("{}: the parent {} has no rows, so it stays NULL", f.columns.join(", "), f.ref_table));
            } else {
                return Err(SqlError::bad(format!("The parent table {} of {} has no rows: fill it first (or add it to this job).", f.ref_table, f.columns.join(", "))));
            }
        } else {
            tuples.push((at, list));
        }
    }
    // a NOT NULL foreign key whose parent has no rows cannot get any row in
    for f in info.foreign_keys.iter().filter(|f| f.columns.len() == 1 && !later.contains(f.columns[0].as_str())) {
        if let Some(col) = cols.iter().find(|c| c.name == f.columns[0]) {
            if !col.nullable && !matches!(col.gen, Gen::Pick(_)) && matches!(col.gen, Gen::Int { min: 1, max: 10 }) {
                return Err(SqlError::bad(format!("The parent table {} of {} has no rows: fill it first (or add it to this job).", f.ref_table, col.name)));
            }
        }
    }
    let seed = mix(cfg.seed, &t.name);
    // the AI columns
    let ai_at: Vec<usize> = if cfg.ai && ask.is_some() {
        cols.iter().enumerate().filter(|(_, col)| !matches!(col.gen, Gen::Skip | Gen::Pick(_) | Gen::Null) && !later.contains(col.name.as_str()) && (t.rules.iter().any(|r| r.name == col.name && r.ai) || (t.ai && ai::suitable(col)))).map(|(k, _)| k).collect()
    } else {
        Vec::new()
    };
    if cfg.ai && ask.is_none() && (t.ai || t.rules.iter().any(|r| r.ai)) {
        notes.push("the AI is off in Settings: the generator filled the AI columns".into());
    }
    let pool = match ask {
        Some(ask) if !ai_at.is_empty() => {
            let acols: Vec<AiCol> = ai_at.iter().map(|&k| AiCol::of(&cols[k], unique.iter().any(|g| g.len() == 1 && g[0] == cols[k].name))).collect();
            let samples = if cfg.ai_opts.samples { read_samples(c, d, &ctx, &acols).unwrap_or_default() } else { Vec::new() };
            let want = rows.min((cfg.ai_opts.per_request * cfg.ai_opts.max_requests) as u64);
            let mut log = |s: &str| ev(GEv::Log(s.to_string()));
            ai::fetch(ask, &t.name, &acols, ai_at.clone(), want, &cfg.ai_opts, cfg.locale, &samples, cancel, &mut log)
        }
        _ => Pool::default(),
    };
    let mut g = Generator::new(cols, &unique, seed).with_locale(cfg.locale);
    super::load_existing(c, d, &ctx, &mut g, 200_000)?;
    // how the new rows are found again by the second pass
    let key = info.key().unwrap_or_default();
    let auto_key = (key.len() == 1).then(|| info.columns.iter().find(|c| c.name == key[0] && c.auto_increment)).flatten();
    let mut new_rows = NewRows::None;
    let ins: Vec<(String, String)> = g.insert_columns().iter().map(|c| (c.name.clone(), c.type_.clone())).collect();
    let key_pos: Vec<usize> = key.iter().filter_map(|k| ins.iter().position(|(n, _)| n == k)).collect();
    let collect = needs_keys && auto_key.is_none() && !key.is_empty() && key_pos.len() == key.len();
    if needs_keys {
        if let Some(k) = auto_key {
            let r = c.exec(&format!("SELECT MAX({}) FROM {}", d.q(&k.name), d.name(&ctx)?), &[])?;
            new_rows = NewRows::After { key: k.name.clone(), max: r.rows.first().and_then(|r| r.first()).cloned().filter(|v| !v.is_null()) };
        } else if !collect {
            notes.push(format!("{} has no key to find its new rows again: its deferred foreign keys stay NULL", t.name));
        }
    }
    let mut keys: Vec<Vec<Value>> = Vec::new();
    let mut rng = Rng::new(seed ^ 0xA5A5);
    let t1 = Instant::now();
    let inserted = super::insert_rows(
        c,
        d,
        &ctx,
        &ins,
        rows,
        cfg.batch,
        cancel,
        &mut |k| {
            let mut over = pool.overrides(k, &mut rng);
            for (at, list) in &tuples {
                let tup = rng.pick(list);
                over.extend(at.iter().copied().zip(tup.iter().cloned()));
            }
            let r = g.row_with(&over)?;
            if collect {
                keys.push(key_pos.iter().map(|&p| r[p].clone()).collect());
            }
            Ok(r)
        },
        &mut |done| ev(GEv::Progress { table: i, rows: done, total: rows, rate: done as f64 / t1.elapsed().as_secs_f64().max(0.001) }),
    )?;
    if collect {
        new_rows = NewRows::Keys { cols: key, keys };
    }
    Ok(TableOut { inserted, notes, pool, new_rows })
}

/// Up to 5 existing rows of the AI columns (only when the user ticked "send 5 sample rows").
fn read_samples(c: &Client, d: &dyn Dialect, ctx: &Ctx, cols: &[AiCol]) -> Res<Vec<Vec<String>>> {
    let list: Vec<String> = cols.iter().map(|c| d.q(&c.name)).collect();
    let r = c.exec(&d.page(&format!("SELECT {} FROM {}", list.join(", "), d.name(ctx)?), "", 5, 0), &[])?;
    Ok(r.rows.iter().map(|row| row.iter().map(|v| if v.is_null() { String::new() } else { v.full_text() }).collect()).collect())
}

/// The second pass of one foreign key: the new rows of the table get parent keys (a table that references itself:
/// an earlier row, so the rows make a tree). Returns the rows updated.
fn fill_deferred(c: &Client, d: &dyn Dialect, cfg: &GenCfg, info: &TableInfo, x: &Deferred, nr: &NewRows, cancel: &AtomicBool) -> Res<(u64, Option<String>)> {
    let t = &cfg.tables[x.table];
    let ctx = cfg.place.ctx(&t.name);
    let table = d.name(&ctx)?;
    let (key_cols, keys): (Vec<String>, Vec<Vec<Value>>) = match nr {
        NewRows::None => return Ok((0, None)),
        NewRows::Keys { cols, keys } => (cols.clone(), keys.clone()),
        NewRows::After { key, max } => {
            let mut sql = format!("SELECT {} FROM {table}", d.q(key));
            if let Some(m) = max {
                sql.push_str(&format!(" WHERE {} > {}", d.q(key), d.lit(m)));
            }
            sql.push_str(&format!(" ORDER BY {}", d.q(key)));
            (vec![key.clone()], c.exec(&sql, &[])?.rows)
        }
    };
    if keys.is_empty() {
        return Ok((0, None));
    }
    let self_ref = x.fk.ref_table == t.name && x.fk.ref_schema.as_ref().is_none_or(|s| Some(s) == cfg.place.schema.as_ref());
    let parents = read_tuples(c, d, &parent_ctx(&cfg.place, &x.fk), &x.fk.ref_columns, 100_000)?;
    if parents.is_empty() {
        return Ok((0, Some(format!("{}: {} has no rows to point to, so it stays NULL", x.fk.columns.join(", "), x.fk.ref_table))));
    }
    let nulls = t.rules.iter().find(|r| x.fk.columns.len() == 1 && r.name == x.fk.columns[0]).and_then(|r| r.nulls).map(|n| if n > 1.0 { n / 100.0 } else { n }).unwrap_or(if self_ref { 0.1 } else { 0.0 });
    // a tree: the rows that were there before, then each new row may point to the new rows before it
    let tree = self_ref && x.fk.ref_columns == key_cols;
    let fresh: HashSet<Vec<String>> = keys.iter().map(|k| k.iter().map(super::super::diff::canon).collect()).collect();
    let old: Vec<Vec<Value>> = if tree { parents.iter().filter(|p| !fresh.contains(&p.iter().map(super::super::diff::canon).collect::<Vec<_>>())).cloned().collect() } else { parents.clone() };
    let types = |names: &[String]| -> Vec<String> { names.iter().map(|n| info.columns.iter().find(|c| &c.name == n).map(|c| c.type_.clone()).unwrap_or_default()).collect() };
    let (ftypes, ktypes) = (types(&x.fk.columns), types(&key_cols));
    let mut p = 0;
    let mut ph = |ty: &str| {
        p += 1;
        copy::placeholder(d, p, ty)
    };
    let set: Vec<String> = x.fk.columns.iter().zip(&ftypes).map(|(n, ty)| format!("{} = {}", d.q(n), ph(ty))).collect();
    let cond: Vec<String> = key_cols.iter().zip(&ktypes).map(|(n, ty)| format!("{} = {}", d.q(n), ph(ty))).collect();
    let sql = format!("UPDATE {table} SET {} WHERE {}", set.join(", "), cond.join(" AND "));
    let mut rng = Rng::new(mix(cfg.seed, &format!("{}/{}", t.name, x.fk.columns.join(","))));
    let tx = d.kind() != Kind::Clickhouse;
    let mut done = 0u64;
    for (b, chunk) in keys.chunks(cfg.batch.max(1)).enumerate() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        if tx {
            c.exec(d.begin(), &[])?;
        }
        let r = (|| -> Res<u64> {
            let mut n = 0;
            for (j, k) in chunk.iter().enumerate() {
                let at = b * cfg.batch.max(1) + j;
                let target = if tree {
                    let span = old.len() + at;
                    if span == 0 || rng.chance(nulls) {
                        continue;
                    }
                    let pick = rng.range(0, span as i64 - 1) as usize;
                    if pick < old.len() { old[pick].clone() } else { keys[pick - old.len()].clone() }
                } else {
                    if rng.chance(nulls) {
                        continue;
                    }
                    rng.pick(&parents).clone()
                };
                let params: Vec<Value> = target.into_iter().zip(&ftypes).map(|(v, ty)| copy::coerce(v, ty, d.kind())).chain(k.iter().cloned().zip(&ktypes).map(|(v, ty)| copy::coerce(v, ty, d.kind()))).collect();
                c.exec(&sql, &params)?;
                n += 1;
            }
            Ok(n)
        })();
        match r {
            Ok(n) => {
                if tx {
                    c.exec(d.commit(), &[])?;
                }
                done += n;
            }
            Err(e) => {
                if tx {
                    let _ = c.exec(d.rollback(), &[]);
                }
                return Err(e);
            }
        }
    }
    Ok((done, None))
}

/// Runs a saved "generate" task (headless: no UI). Its config is `GenCfg::to_json`; the AI provider is the one of
/// Settings at the time of the run.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = GenCfg::from_json(&task.config);
    if cfg.place.conn.is_empty() {
        return Err(SqlError::bad("The task has no connection."));
    }
    copy::ensure_connected(&cfg.place.conn)?;
    let provider = if cfg.ai { ai::load_provider() } else { None };
    log(&format!("Generate data: {} tables, {} rows each unless set, locale {}, AI {}.\n", cfg.tables.len(), cfg.rows, cfg.locale.label(), if provider.is_some() { "on" } else { "off" }));
    let mut last = Instant::now();
    let sum = run_generate(&cfg, provider, cancel, &mut |e| match e {
        GEv::Log(s) => log(&format!("{s}\n")),
        GEv::Progress { table, rows, total, .. } => {
            if last.elapsed().as_secs() >= 10 {
                last = Instant::now();
                log(&format!("{}: {rows} of {total} rows\n", cfg.tables.get(table).map(|t| t.name.as_str()).unwrap_or("")));
            }
        }
        GEv::Done { .. } => {}
    })?;
    log(&sum.text());
    if sum.stopped {
        return Err(SqlError::new(499, "Stopped."));
    }
    if sum.failed() > 0 {
        return Err(SqlError::bad(format!("{} table(s) failed.", sum.failed())));
    }
    Ok(())
}

/// Live checks against throwaway servers (whole_live.rs; the masked copy's live checks use its helpers).
#[cfg(test)]
#[path = "whole_live.rs"]
pub(crate) mod live;

#[cfg(test)]
mod tests {
    use super::super::super::{ColumnInfo, IndexInfo};
    use super::*;

    fn col(n: &str, nullable: bool) -> ColumnInfo {
        ColumnInfo { name: n.into(), type_: "int".into(), nullable, ..Default::default() }
    }
    fn table(n: &str, cols: Vec<ColumnInfo>, fks: &[(&str, &str)]) -> TableInfo {
        let mut cs = vec![ColumnInfo { pk: true, auto_increment: true, ..col("id", false) }];
        cs.extend(cols);
        TableInfo {
            kind: "table".into(),
            name: n.into(),
            columns: cs,
            indexes: vec![IndexInfo { name: "pk".into(), columns: vec!["id".into()], primary: true, unique: true, ..Default::default() }],
            foreign_keys: fks.iter().map(|(c, p)| FkInfo { name: format!("fk_{n}_{c}"), columns: vec![c.to_string()], ref_table: p.to_string(), ref_columns: vec!["id".into()], ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn sql_gen_fk_order_and_cycles() {
        // order_items -> orders -> customers, order_items -> products; listed children first
        let infos = vec![
            table("order_items", vec![col("order_id", false), col("product_id", false)], &[("order_id", "orders"), ("product_id", "products")]),
            table("orders", vec![col("customer_id", false)], &[("customer_id", "customers")]),
            table("customers", vec![col("country_id", true)], &[("country_id", "countries")]), // countries is not in the job
            table("products", vec![], &[]),
        ];
        let o = order_tables(&infos);
        let pos = |n: &str| o.order.iter().position(|&i| infos[i].name == n).unwrap();
        assert!(pos("customers") < pos("orders") && pos("orders") < pos("order_items") && pos("products") < pos("order_items"));
        assert!(o.deferred.is_empty() && o.blocked.is_empty());
        assert_eq!(o.order.len(), 4);

        // a nullable self-reference: deferred, the table is filled
        let infos = vec![table("employees", vec![col("manager_id", true)], &[("manager_id", "employees")])];
        let o = order_tables(&infos);
        assert_eq!(o.order, vec![0]);
        assert_eq!(o.deferred.len(), 1);
        assert_eq!(o.deferred[0].fk.columns, vec!["manager_id".to_string()]);

        // a NOT NULL self-reference: blocked, said why
        let infos = vec![table("nodes", vec![col("parent_id", false)], &[("parent_id", "nodes")]), table("tags", vec![], &[])];
        let o = order_tables(&infos);
        assert_eq!(o.order, vec![1]);
        assert_eq!(o.blocked.len(), 1);
        assert!(o.blocked[0].1.contains("nodes.parent_id") && o.blocked[0].1.contains("cannot be NULL"));

        // a cycle with one nullable link: that link waits, the rest is ordered
        // departments.head_id -> employees (nullable), employees.dept_id -> departments (NOT NULL)
        let infos = vec![table("employees", vec![col("dept_id", false)], &[("dept_id", "departments")]), table("departments", vec![col("head_id", true)], &[("head_id", "employees")])];
        let o = order_tables(&infos);
        assert_eq!(o.order, vec![1, 0], "departments first, then employees");
        assert_eq!(o.deferred.len(), 1);
        assert_eq!((o.deferred[0].table, o.deferred[0].fk.columns[0].as_str()), (1, "head_id"));
        assert!(o.blocked.is_empty());

        // a cycle of NOT NULL foreign keys: blocked (and a table that hangs off it still goes)
        let infos = vec![table("a", vec![col("b_id", false)], &[("b_id", "b")]), table("b", vec![col("c_id", false)], &[("c_id", "c")]), table("c", vec![col("a_id", false)], &[("a_id", "a")]), table("d", vec![col("a_id", false)], &[("a_id", "a")])];
        let o = order_tables(&infos);
        assert_eq!(o.blocked.len(), 3);
        assert!(o.blocked[0].1.contains("cycle of NOT NULL"));
        assert_eq!(o.order, vec![3]);

        // a cycle where every link may be NULL: all deferred, both filled
        let infos = vec![table("x", vec![col("y_id", true)], &[("y_id", "y")]), table("y", vec![col("x_id", true)], &[("x_id", "x")])];
        let o = order_tables(&infos);
        assert_eq!(o.deferred.len(), 2);
        assert_eq!(o.order.len(), 2);
        // a primary key column that is a foreign key is never deferred (it cannot be NULL)
        let mut t = table("p", vec![], &[]);
        t.columns[0].auto_increment = false;
        t.foreign_keys.push(FkInfo { name: "self".into(), columns: vec!["id".into()], ref_table: "p".into(), ref_columns: vec!["id".into()], ..Default::default() });
        assert_eq!(order_tables(&[t]).blocked.len(), 1);
    }

    #[test]
    fn sql_gen_cfg_round_trip() {
        let cfg = GenCfg {
            place: Place { conn: "c".into(), db: Some("shop".into()), schema: Some("public".into()) },
            tables: vec![TableCfg { name: "users".into(), rows: Some(50), ai: true, rules: vec![ColRule { name: "email".into(), kind: "template".into(), params: "{first_name}@x.io".into(), nulls: Some(0.0), unique: true, ai: false }] }, TableCfg { name: "orders".into(), ..Default::default() }],
            rows: 300,
            locale: Locale::Id,
            seed: 9,
            batch: 250,
            ai: true,
            ai_opts: AiOpts { per_request: 10, max_requests: 3, samples: true },
            stop_on_error: true,
        };
        assert_eq!(GenCfg::from_json(&cfg.to_json()), cfg);
        assert_eq!(cfg.rows_of(&cfg.tables[1]), 300);
        assert_eq!(cfg.ai_requests(), 3);
        assert_eq!(GenCfg { ai: false, ..cfg.clone() }.ai_requests(), 0);
        // tables as plain names
        let v = json!({ "place": { "conn": "c" }, "tables": ["a", "b"], "rows": 5 });
        let c = GenCfg::from_json(&v);
        assert_eq!(c.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(c.locale, Locale::En);
        let s = Summary { tables: vec![TableSummary { name: "a".into(), wanted: 5, inserted: 5, ok: true, ..Default::default() }, TableSummary { name: "b".into(), wanted: 5, message: "boom".into(), ..Default::default() }], ..Default::default() };
        assert_eq!(s.failed(), 1);
        assert!(s.text().contains("b: FAILED, 0 of 5 rows — boom"));
        assert_eq!(s.to_json()["inserted"], 5);
    }
}
