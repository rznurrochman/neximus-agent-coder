//! Plans as trees, for the visual EXPLAIN (sqlui::plan): the structured plan of every engine parsed to one
//! `PlanNode` tree with rows, cost, time and loops, the share of each node in the whole (what is drawn red), and
//! hints (a full scan with a filter wants an index, a row estimate that is far off wants fresh statistics, SQL
//! Server's missing indexes, sorts and hashes that spill). `run` asks the database on a client of its own; the
//! parsers below are pure and tested on recorded outputs.
//!
//! PostgreSQL: EXPLAIN (FORMAT JSON[, ANALYZE, BUFFERS]); CockroachDB: EXPLAIN [ANALYZE] (VERBOSE) as text;
//! MySQL: EXPLAIN FORMAT=JSON, EXPLAIN ANALYZE as its tree text; MariaDB: EXPLAIN / ANALYZE FORMAT=JSON;
//! TiDB: EXPLAIN [ANALYZE] rows; SQLite / libSQL: EXPLAIN QUERY PLAN; SQL Server: SHOWPLAN_XML / STATISTICS XML;
//! DuckDB: EXPLAIN (FORMAT JSON) / EXPLAIN (ANALYZE, FORMAT JSON); ClickHouse: EXPLAIN json = 1, indexes = 1.
use super::client::Client;
use super::*;
use regex::Regex;
use serde_json::Value as J;
use std::sync::OnceLock;

/// One step of a plan.
#[derive(Debug, Clone, Default)]
pub struct PlanNode {
    /// preorder number in the tree (set by `finish`)
    pub id: usize,
    /// what it does: "Seq Scan", "Hash Join (Left)", "Full table scan", "Clustered Index Seek"
    pub op: String,
    /// the table (or view, CTE, function) it reads
    pub object: String,
    pub index: String,
    /// its condition, on one line
    pub detail: String,
    /// everything the engine says about it
    pub props: Vec<(String, String)>,
    /// rows per loop: estimated and measured
    pub est_rows: Option<f64>,
    pub act_rows: Option<f64>,
    pub loops: Option<f64>,
    /// cost of the node with its children, and of the node alone
    pub cost: Option<f64>,
    pub self_cost: Option<f64>,
    /// milliseconds with its children (all loops), and of the node alone
    pub time_ms: Option<f64>,
    pub self_time: Option<f64>,
    /// reads every row of `object`
    pub full_scan: bool,
    /// columns a filter of this node compares (for an index hint)
    pub filter_cols: Vec<String>,
    pub warnings: Vec<String>,
    pub children: Vec<PlanNode>,
    /// share of the whole plan's time (analyzed) or cost, 0..1 (set by `finish`)
    pub share: f64,
}

/// Something worth changing, at a node.
#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    pub node: usize,
    pub text: String,
    /// a big table, a large share or a missing index: shown first
    pub severe: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PlanTree {
    /// what the plan was read from ("PostgreSQL JSON", "SQLite query plan"...)
    pub format: String,
    pub roots: Vec<PlanNode>,
    pub analyzed: bool,
    pub rolled_back: bool,
    /// the engine's output as it came
    pub raw: String,
    /// planning / execution times, the total cost
    pub footer: String,
    pub hints: Vec<Hint>,
    /// shares are of the time (else of the cost)
    pub by_time: bool,
    /// why this is the plain plan and not a structured one
    pub note: String,
    /// the statement (to find the table behind an alias)
    pub sql: String,
}

impl PlanTree {
    /// Every node with its depth, in preorder.
    pub fn flat(&self) -> Vec<(usize, &PlanNode)> {
        fn walk<'a>(n: &'a PlanNode, d: usize, out: &mut Vec<(usize, &'a PlanNode)>) {
            out.push((d, n));
            for c in &n.children {
                walk(c, d + 1, out);
            }
        }
        let mut out = Vec::new();
        for r in &self.roots {
            walk(r, 0, &mut out);
        }
        out
    }

    pub fn node(&self, id: usize) -> Option<&PlanNode> {
        self.flat().into_iter().map(|(_, n)| n).find(|n| n.id == id)
    }

    pub fn count(&self) -> usize {
        self.flat().len()
    }
}

// ---------- small readers ----------

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a valid pattern"))
}

/// A number from JSON: a number, or a text like "1,234.5" / "5.00" (None for anything else).
fn num(v: &J) -> Option<f64> {
    match v {
        J::Number(n) => n.as_f64(),
        J::String(s) => s.trim().replace(',', "").parse::<f64>().ok(),
        _ => None,
    }
}

fn num_text(s: &str) -> Option<f64> {
    s.trim().replace(',', "").parse::<f64>().ok()
}

fn js_text(v: &J) -> String {
    match v {
        J::String(s) => s.clone(),
        J::Array(a) if a.iter().all(|x| !x.is_object() && !x.is_array()) => a.iter().map(js_text).collect::<Vec<_>>().join(", "),
        J::Null => String::new(),
        v => v.to_string(),
    }
}

/// The scalar properties of a JSON object (nested objects compact, `skip` left out).
fn props_of(o: &serde_json::Map<String, J>, skip: &[&str]) -> Vec<(String, String)> {
    o.iter().filter(|(k, v)| !skip.contains(&k.as_str()) && !(v.is_array() && v.as_array().is_some_and(|a| a.iter().any(|x| x.is_object())))).map(|(k, v)| (k.clone(), js_text(v))).filter(|(_, v)| !v.is_empty()).collect()
}

const NOT_COLUMNS: &[&str] = &["and", "or", "not", "null", "true", "false", "case", "when", "then", "else", "end", "is", "in", "like", "between", "any", "all", "as", "select", "where", "exists"];

/// The columns a condition compares: the name right before an operator (or the first argument of TiDB's
/// gt(a, 1) form), without casts, quotes and qualifiers.
pub fn filter_columns(expr: &str) -> Vec<String> {
    static CAST: OnceLock<Regex> = OnceLock::new();
    static CMP: OnceLock<Regex> = OnceLock::new();
    static FUNC: OnceLock<Regex> = OnceLock::new();
    static AFTER: OnceLock<Regex> = OnceLock::new();
    let clean = re(&CAST, r"::[A-Za-z_][\w ]*(\[\])?").replace_all(expr, "");
    let clean = clean.replace(['`', '"', '[', ']'], "");
    let mut out: Vec<String> = Vec::new();
    let mut push = |c: &str| {
        let c = c.to_string();
        if !NOT_COLUMNS.contains(&c.to_lowercase().as_str()) && !c.chars().next().is_some_and(|x| x.is_ascii_digit()) && !out.contains(&c) {
            out.push(c);
        }
    };
    for m in re(&CMP, r"(?i)([A-Za-z_][\w$]*)\s*(?:=|<>|!=|<=|>=|<|>|~~\*?|!~~|\bnot\s+like\b|\blike\b|\bilike\b|\bin\s*\(|\bbetween\b|\bis\b|=\s*any)").captures_iter(&clean) {
        push(&m[1]);
    }
    // a column on the right of a comparison with a constant on the left: 100 < total
    for m in re(&AFTER, r"(?:^|[(\s])(?:'[^']*'|\d[\d.]*)\s*(?:=|<>|!=|<=|>=|<|>)\s*(?:[A-Za-z_][\w$]*\.)*([A-Za-z_][\w$]*)").captures_iter(&clean) {
        push(&m[1]);
    }
    for m in re(&FUNC, r"\b(?:eq|ne|gt|ge|lt|le|like|in|isnull|greater|less|equals|notEquals|greaterOrEquals|lessOrEquals)\(\s*(?:[A-Za-z_][\w$]*\.)*([A-Za-z_][\w$]*)\s*[,)]").captures_iter(&clean) {
        push(&m[1]);
    }
    out
}

/// The table an alias of the statement stands for (FROM orders o / JOIN orders AS o).
pub fn table_of_alias(sql: &str, alias: &str) -> Option<String> {
    if alias.is_empty() {
        return None;
    }
    let pattern = format!(r#"(?i)\b(?:from|join)\s+([`"\[\]\w.]+)\s+(?:as\s+)?[`"\[]?{}[`"\]]?(?:\s|,|\)|$)"#, regex::escape(alias));
    let r = Regex::new(&pattern).ok()?;
    let t = r.captures(sql)?.get(1)?.as_str().replace(['`', '"', '[', ']'], "");
    let t = t.rsplit('.').next().unwrap_or(&t).to_string();
    (!t.eq_ignore_ascii_case(alias)).then_some(t)
}

fn fmt_num(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        kit_count(f as i64)
    } else if f.abs() >= 100.0 {
        format!("{f:.0}")
    } else if f.abs() >= 1.0 {
        format!("{f:.2}")
    } else {
        format!("{f:.3}")
    }
}

/// 1,234,567
fn kit_count(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// A number as the plan shows it.
pub fn show_num(f: f64) -> String {
    fmt_num(f)
}

// ---------- PostgreSQL ----------

fn pg_node(o: &serde_json::Map<String, J>) -> PlanNode {
    let s = |k: &str| o.get(k).map(js_text).unwrap_or_default();
    let n = |k: &str| o.get(k).and_then(num);
    let mut op = s("Node Type");
    let jt = s("Join Type");
    if !jt.is_empty() && jt != "Inner" {
        op = format!("{op} ({jt})");
    }
    if op == "Aggregate" {
        let st = s("Strategy");
        if !st.is_empty() && st != "Plain" {
            op = format!("{st} Aggregate");
        }
    }
    let object = [s("Relation Name"), s("CTE Name"), s("Function Name")].into_iter().find(|x| !x.is_empty()).unwrap_or_default();
    let alias = s("Alias");
    let detail = ["Index Cond", "Filter", "Hash Cond", "Merge Cond", "Join Filter", "Recheck Cond", "Sort Key", "Group Key", "One-Time Filter"].iter().map(|k| (k, s(k))).find(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}: {v}")).unwrap_or_default();
    let loops = n("Actual Loops");
    let mut node = PlanNode {
        op,
        object: if !alias.is_empty() && alias != s("Relation Name") && !s("Relation Name").is_empty() { format!("{} {alias}", s("Relation Name")) } else { object },
        index: s("Index Name"),
        detail,
        props: props_of(o, &["Plans"]),
        est_rows: n("Plan Rows"),
        act_rows: n("Actual Rows"),
        loops,
        cost: n("Total Cost"),
        time_ms: n("Actual Total Time").map(|t| t * loops.unwrap_or(1.0).max(1.0)),
        full_scan: s("Node Type") == "Seq Scan",
        filter_cols: filter_columns(&s("Filter")),
        ..Default::default()
    };
    if s("Sort Method").contains("external") || s("Sort Space Type") == "Disk" {
        node.warnings.push(format!("The sort spilled to disk ({}, {} kB): more work_mem or an index in this order avoids it.", s("Sort Method"), s("Sort Space Used")));
    }
    if n("Hash Batches").is_some_and(|b| b > 1.0) {
        node.warnings.push(format!("The hash table was split in {} batches (written to disk): more work_mem avoids it.", s("Hash Batches")));
    }
    if let Some(removed) = n("Rows Removed by Filter").filter(|r| *r >= 1000.0) {
        if node.full_scan {
            node.warnings.push(format!("{} rows were read and thrown away by the filter.", fmt_num(removed)));
        }
    }
    if let Some(plans) = o.get("Plans").and_then(|p| p.as_array()) {
        node.children = plans.iter().filter_map(|p| p.as_object()).map(pg_node).collect();
    }
    node
}

/// EXPLAIN (FORMAT JSON) of PostgreSQL (the rows of the result joined).
pub fn parse_postgres(json: &str, analyzed: bool) -> Res<PlanTree> {
    let parsed: J = serde_json::from_str(json.trim()).map_err(|e| SqlError::bad(format!("The plan could not be read: {e}")))?;
    let top = parsed.get(0).or(Some(&parsed)).and_then(|v| v.as_object()).ok_or_else(|| SqlError::bad("The plan could not be read."))?;
    let plan = top.get("Plan").and_then(|p| p.as_object()).ok_or_else(|| SqlError::bad("The plan has no Plan."))?;
    let mut footer = Vec::new();
    for k in ["Planning Time", "Execution Time"] {
        if let Some(t) = top.get(k).and_then(num) {
            footer.push(format!("{} {} ms", k.split(' ').next().unwrap_or(k), fmt_num(t)));
        }
    }
    if let Some(trig) = top.get("Triggers").and_then(|t| t.as_array()).filter(|t| !t.is_empty()) {
        footer.push(format!("{} trigger runs", trig.len()));
    }
    let root = pg_node(plan);
    if let Some(c) = root.cost {
        footer.insert(0, format!("Total cost {}", fmt_num(c)));
    }
    Ok(PlanTree { format: "PostgreSQL JSON".into(), roots: vec![root], analyzed, raw: json.to_string(), footer: footer.join(" · "), ..Default::default() })
}

// ---------- CockroachDB (text tree with bullets) ----------

/// EXPLAIN (VERBOSE) / EXPLAIN ANALYZE of CockroachDB: "• scan" lines with "key: value" lines under them.
pub fn parse_cockroach(lines: &[String], analyzed: bool) -> PlanTree {
    let mut roots: Vec<PlanNode> = Vec::new();
    // the open nodes: (column of the bullet, node)
    let mut stack: Vec<(usize, PlanNode)> = Vec::new();
    let mut footer = Vec::new();
    fn close(stack: &mut Vec<(usize, PlanNode)>, roots: &mut Vec<PlanNode>, col: usize) {
        while stack.last().is_some_and(|(c, _)| *c >= col) {
            let (_, n) = stack.pop().expect("checked");
            match stack.last_mut() {
                Some((_, p)) => p.children.push(n),
                None => roots.push(n),
            }
        }
    }
    for line in lines {
        let chars: Vec<char> = line.chars().collect();
        if let Some(b) = chars.iter().position(|c| *c == '•') {
            close(&mut stack, &mut roots, b);
            let op: String = chars[b + 1..].iter().collect::<String>().trim().to_string();
            stack.push((b, PlanNode { op, ..Default::default() }));
            continue;
        }
        let body: String = line.trim_start_matches(|c: char| c == ' ' || c == '│' || c == '├' || c == '└' || c == '─').trim().to_string();
        let Some((k, v)) = body.split_once(':') else { continue };
        let (k, v) = (k.trim().to_string(), v.trim().to_string());
        let Some((_, n)) = stack.last_mut() else {
            if !v.is_empty() && !k.is_empty() {
                footer.push(format!("{k}: {v}"));
            }
            continue;
        };
        let first_num = || num_text(v.split_whitespace().next().unwrap_or(""));
        match k.as_str() {
            "estimated row count" => n.est_rows = first_num(),
            "actual row count" => n.act_rows = first_num(),
            "execution time" => n.time_ms = duration_ms(&v),
            "table" => {
                let (t, i) = v.split_once('@').unwrap_or((&v, ""));
                n.object = t.to_string();
                n.index = i.to_string();
            }
            "spans" if v.contains("FULL SCAN") => n.full_scan = true,
            "filter" => {
                n.filter_cols = filter_columns(&v);
                n.detail = format!("filter: {v}");
            }
            "equality" | "pred" if n.detail.is_empty() => n.detail = format!("{k}: {v}"),
            _ => {}
        }
        n.props.push((k, v));
    }
    close(&mut stack, &mut roots, 0);
    PlanTree { format: "CockroachDB plan".into(), roots, analyzed, raw: lines.join("\n"), footer: footer.join(" · "), ..Default::default() }
}

/// "1.2ms", "350µs", "2s", "1m3s" as milliseconds.
fn duration_ms(s: &str) -> Option<f64> {
    static D: OnceLock<Regex> = OnceLock::new();
    let r = re(&D, r"([\d.]+)\s*(ns|µs|us|ms|s|m|h)");
    let mut total = 0.0;
    let mut any = false;
    for c in r.captures_iter(s.split(',').next().unwrap_or(s)) {
        let v: f64 = c[1].parse().unwrap_or(0.0);
        total += match &c[2] {
            "ns" => v / 1e6,
            "µs" | "us" => v / 1e3,
            "ms" => v,
            "s" => v * 1e3,
            "m" => v * 60e3,
            _ => v * 3600e3,
        };
        any = true;
    }
    any.then_some(total)
}

// ---------- MySQL / MariaDB ----------

fn my_label(key: &str) -> String {
    match key {
        "query_block" => "Query block",
        "ordering_operation" => "Order by",
        "grouping_operation" => "Group by",
        "duplicates_removal" => "Distinct",
        "filesort" => "Filesort",
        "temporary_table" => "Temporary table",
        "read_sorted_file" => "Read sorted file",
        "union_result" => "Union",
        "materialized_from_subquery" => "Materialized subquery",
        "block-nl-join" => "Block nested loop",
        "windowing" | "window" => "Window",
        "buffer_result" => "Buffer result",
        "nested_loop" => "Nested loop",
        "expression_cache" => "Expression cache",
        k => return k.replace(['_', '-'], " "),
    }
    .to_string()
}

const MY_ACCESS: &[(&str, &str)] = &[
    ("ALL", "Full table scan"),
    ("index", "Full index scan"),
    ("range", "Index range scan"),
    ("ref", "Index lookup"),
    ("eq_ref", "Unique index lookup"),
    ("ref_or_null", "Index lookup (or NULL)"),
    ("const", "Constant row"),
    ("system", "Constant row"),
    ("fulltext", "Full-text index"),
    ("index_merge", "Index merge"),
    ("unique_subquery", "Unique subquery lookup"),
    ("index_subquery", "Subquery index lookup"),
    ("hash", "Hash join"),
];

fn my_table(o: &serde_json::Map<String, J>) -> PlanNode {
    let s = |k: &str| o.get(k).map(js_text).unwrap_or_default();
    let n = |k: &str| o.get(k).and_then(num);
    let access = s("access_type");
    let op = MY_ACCESS.iter().find(|(a, _)| *a == access).map(|(_, l)| l.to_string()).unwrap_or_else(|| if access.is_empty() { s("message").chars().take(80).collect() } else { access.clone() });
    let cost_info = o.get("cost_info").and_then(|c| c.as_object());
    let ci = |k: &str| cost_info.and_then(|c| c.get(k)).and_then(num);
    let self_cost = match (ci("read_cost"), ci("eval_cost")) {
        (None, None) => n("cost"),
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    };
    let time = match (n("r_table_time_ms"), n("r_other_time_ms")) {
        (None, None) => n("r_total_time_ms"),
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    };
    let cond = s("attached_condition");
    let mut node = PlanNode {
        op: if op.is_empty() { "Table".into() } else { op },
        object: s("table_name"),
        index: s("key"),
        detail: if cond.is_empty() { s("ref") } else { cond.clone() },
        props: props_of(o, &[]),
        est_rows: n("rows_examined_per_scan").or_else(|| n("rows")),
        act_rows: n("r_rows"),
        loops: n("r_loops"),
        self_cost,
        self_time: time,
        full_scan: access == "ALL",
        filter_cols: filter_columns(&cond),
        ..Default::default()
    };
    if access == "index" {
        node.warnings.push("Reads the whole index.".into());
    }
    if o.get("using_join_buffer").is_some() {
        node.warnings.push(format!("Joined through a join buffer ({}): no index for this join.", s("using_join_buffer")));
    }
    // the tables of a derived table, a subquery
    for (k, v) in o {
        if let Some(c) = v.as_object() {
            if k != "cost_info" && k != "r_engine_stats" {
                node.children.push(my_obj(k, c));
            }
        }
    }
    node
}

fn my_obj(key: &str, o: &serde_json::Map<String, J>) -> PlanNode {
    if key == "table" {
        return my_table(o);
    }
    let n = |k: &str| o.get(k).and_then(num);
    let mut node = PlanNode { op: my_label(key), props: props_of(o, &[]), ..Default::default() };
    if key == "query_block" {
        node.op = format!("Query block #{}", o.get("select_id").map(js_text).unwrap_or_default());
        node.cost = o.get("cost_info").and_then(|c| c.get("query_cost")).and_then(num).or_else(|| n("cost"));
        node.time_ms = n("r_total_time_ms");
        if let Some(m) = o.get("message") {
            node.detail = js_text(m);
        }
    } else {
        node.self_cost = o.get("cost_info").and_then(|c| c.get("sort_cost")).and_then(num);
        node.self_time = n("r_total_time_ms");
        if let Some(k) = o.get("sort_key") {
            node.detail = js_text(k);
        }
        if let Some(c) = o.get("having_condition") {
            node.detail = format!("having {}", js_text(c));
        }
    }
    if o.get("using_filesort").and_then(|v| v.as_bool()) == Some(true) || key == "filesort" {
        node.warnings.push("Sorts the rows (filesort): an index in this order avoids it.".into());
    }
    if o.get("using_temporary_table").and_then(|v| v.as_bool()) == Some(true) {
        node.warnings.push("Uses a temporary table.".into());
    }
    for (k, v) in o {
        match v {
            J::Object(c) if k != "cost_info" && k != "r_engine_stats" => node.children.push(my_obj(k, c)),
            J::Array(list) if list.iter().any(|x| x.is_object()) => {
                let mut kids: Vec<PlanNode> = Vec::new();
                for el in list.iter().filter_map(|x| x.as_object()) {
                    for (k2, v2) in el {
                        if let Some(c2) = v2.as_object() {
                            kids.push(my_obj(k2, c2));
                        }
                    }
                }
                if k == "nested_loop" && kids.len() > 1 {
                    node.children.push(PlanNode { op: "Nested loop".into(), children: kids, ..Default::default() });
                } else {
                    node.children.extend(kids);
                }
            }
            _ => {}
        }
    }
    node
}

/// EXPLAIN FORMAT=JSON of MySQL, EXPLAIN / ANALYZE FORMAT=JSON of MariaDB.
pub fn parse_mysql_json(json: &str, analyzed: bool) -> Res<PlanTree> {
    let parsed: J = serde_json::from_str(json.trim()).map_err(|e| SqlError::bad(format!("The plan could not be read: {e}")))?;
    let o = parsed.as_object().ok_or_else(|| SqlError::bad("The plan could not be read."))?;
    let qb = o.get("query_block").and_then(|q| q.as_object()).ok_or_else(|| SqlError::bad("The plan has no query block."))?;
    let root = my_obj("query_block", qb);
    let mut footer = Vec::new();
    if let Some(c) = root.cost {
        footer.push(format!("Query cost {}", fmt_num(c)));
    }
    if let Some(t) = o.get("query_optimization").and_then(|q| q.get("r_total_time_ms")).and_then(num) {
        footer.push(format!("Optimizing {} ms", fmt_num(t)));
    }
    if let Some(t) = root.time_ms {
        footer.push(format!("Execution {} ms", fmt_num(t)));
    }
    Ok(PlanTree { format: "MySQL JSON".into(), roots: vec![root], analyzed, raw: json.to_string(), footer: footer.join(" · "), ..Default::default() })
}

/// The tree text of MySQL's EXPLAIN ANALYZE / FORMAT=TREE: "-> Table scan on o  (cost=.. rows=..) (actual ..)".
pub fn parse_mysql_tree(text: &str, analyzed: bool) -> PlanTree {
    static COST: OnceLock<Regex> = OnceLock::new();
    static ACT: OnceLock<Regex> = OnceLock::new();
    static ON: OnceLock<Regex> = OnceLock::new();
    let cost_re = re(&COST, r"\(cost=([\d.e+]+)(?:\.\.([\d.e+]+))? rows=([\d.e+]+)\)");
    let act_re = re(&ACT, r"\(actual time=([\d.e+]+)\.\.([\d.e+]+) rows=([\d.e+]+) loops=([\d.e+]+)\)");
    let on_re = re(&ON, r"\bon (\S+?)(?: using (\S+))?(?:\s|$)");
    let mut items: Vec<(usize, PlanNode)> = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("->") else { continue };
        let indent = line[..at].chars().count() / 4;
        let body = line[at + 2..].trim();
        let op_end = body.find("  (").or_else(|| body.find(" (cost=")).or_else(|| body.find(" (actual")).unwrap_or(body.len());
        let op = body[..op_end].trim().to_string();
        let mut n = PlanNode { op: op.clone(), props: vec![("Step".into(), body.to_string())], ..Default::default() };
        if let Some(c) = cost_re.captures(body) {
            n.cost = c.get(2).or(c.get(1)).and_then(|m| m.as_str().parse().ok());
            n.est_rows = c[3].parse().ok();
        }
        if let Some(c) = act_re.captures(body) {
            n.loops = c[4].parse().ok();
            n.act_rows = c[3].parse().ok();
            n.time_ms = c[2].parse::<f64>().ok().map(|t| t * n.loops.unwrap_or(1.0).max(1.0));
        }
        if let Some(c) = on_re.captures(&op) {
            n.object = c[1].trim_matches('`').to_string();
            n.index = c.get(2).map(|m| m.as_str().to_string()).unwrap_or_default();
        }
        if let Some(f) = op.strip_prefix("Filter:") {
            n.filter_cols = filter_columns(f);
            n.detail = f.trim().to_string();
        }
        n.full_scan = op.starts_with("Table scan on") && !op.contains("<temporary>");
        if op.starts_with("Sort") && !op.contains("index") {
            n.warnings.push("Sorts the rows: an index in this order avoids it.".into());
        }
        items.push((indent, n));
    }
    PlanTree { format: "MySQL tree".into(), roots: nest(items), analyzed, raw: text.to_string(), ..Default::default() }
}

/// Nodes with their depth (in order) as a tree.
fn nest(items: Vec<(usize, PlanNode)>) -> Vec<PlanNode> {
    let mut roots: Vec<PlanNode> = Vec::new();
    let mut stack: Vec<(usize, PlanNode)> = Vec::new();
    let close = |stack: &mut Vec<(usize, PlanNode)>, roots: &mut Vec<PlanNode>, depth: usize| {
        while stack.last().is_some_and(|(d, _)| *d >= depth) {
            let (_, n) = stack.pop().expect("checked");
            match stack.last_mut() {
                Some((_, p)) => p.children.push(n),
                None => roots.push(n),
            }
        }
    };
    for (d, n) in items {
        close(&mut stack, &mut roots, d);
        stack.push((d, n));
    }
    close(&mut stack, &mut roots, 0);
    roots
}

/// TiDB's EXPLAIN [ANALYZE] rows: the tree is drawn in the id column ("└─TableFullScan_19").
pub fn parse_tidb(columns: &[String], rows: &[Vec<String>], analyzed: bool) -> PlanTree {
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    static LOOPS: OnceLock<Regex> = OnceLock::new();
    let col = |name: &str| columns.iter().position(|c| c.eq_ignore_ascii_case(name));
    let (id_c, est_c, act_c, obj_c, exec_c, info_c, cost_c) = (col("id").unwrap_or(0), col("estRows").or(col("count")), col("actRows"), col("access object"), col("execution info"), col("operator info"), col("estCost"));
    let mut items = Vec::new();
    for r in rows {
        let id = r.get(id_c).cloned().unwrap_or_default();
        let start = id.chars().position(|c| c.is_alphanumeric()).unwrap_or(0);
        let name: String = id.chars().skip(start).collect();
        let base = re(&SUFFIX, r"_\d+(\(\w+\))?$").replace(&name, "").to_string();
        let get = |c: Option<usize>| c.and_then(|i| r.get(i)).cloned().unwrap_or_default();
        let info = get(info_c);
        let obj = get(obj_c);
        let exec = get(exec_c);
        let mut n = PlanNode {
            op: base.clone(),
            detail: info.clone(),
            props: columns.iter().cloned().zip(r.iter().cloned()).filter(|(_, v)| !v.is_empty()).collect(),
            est_rows: num_text(&get(est_c)),
            act_rows: num_text(&get(act_c)),
            cost: num_text(&get(cost_c)),
            ..Default::default()
        };
        for part in obj.split(',') {
            if let Some(t) = part.trim().strip_prefix("table:") {
                n.object = t.trim().to_string();
            } else if let Some(i) = part.trim().strip_prefix("index:") {
                n.index = i.trim().to_string();
            }
        }
        if !exec.is_empty() {
            let head = exec.split("loops:").next().unwrap_or("");
            n.time_ms = head.strip_prefix("time:").and_then(duration_ms);
            n.loops = re(&LOOPS, r"loops:(\d+)").captures(&exec).and_then(|c| c[1].parse().ok());
        }
        n.full_scan = base == "TableFullScan";
        if base == "Selection" {
            n.filter_cols = filter_columns(&info);
        }
        // the operator draws its depth with two characters a level
        items.push((start / 2, n));
    }
    PlanTree { format: "TiDB plan".into(), roots: nest(items), analyzed, raw: rows.iter().map(|r| r.join(" | ")).collect::<Vec<_>>().join("\n"), ..Default::default() }
}

// ---------- SQLite ----------

/// EXPLAIN QUERY PLAN rows (id, parent, detail) of SQLite and libSQL. `sql` names the tables behind aliases.
pub fn parse_sqlite(rows: &[(String, Option<String>, String)], sql: &str) -> PlanTree {
    static USING: OnceLock<Regex> = OnceLock::new();
    static PAREN: OnceLock<Regex> = OnceLock::new();
    let using = re(&USING, r"USING (?:(?:AUTOMATIC )?(?:COVERING |PARTIAL )*INDEX(?: ([^\s(]\S*))?|INTEGER PRIMARY KEY|PRIMARY KEY)");
    let has_where = sql.to_lowercase().contains("where");
    let mut nodes: Vec<(String, Option<String>, PlanNode)> = Vec::new();
    for (id, parent, detail) in rows {
        let words: Vec<&str> = detail.split_whitespace().collect();
        let verb = words.first().copied().unwrap_or("");
        let mut n = PlanNode { op: detail.clone(), props: vec![("Step".into(), detail.clone())], ..Default::default() };
        if verb == "SCAN" || verb == "SEARCH" {
            let mut i = 1;
            if words.get(i) == Some(&"TABLE") {
                i += 1;
            }
            let name = words.get(i).copied().unwrap_or("").to_string();
            let alias = if words.get(i + 1) == Some(&"AS") { words.get(i + 2).copied().unwrap_or("").to_string() } else { String::new() };
            n.op = if verb == "SCAN" { "Scan".into() } else { "Search".into() };
            n.object = if alias.is_empty() { name.clone() } else { format!("{name} {alias}") };
            if let Some(c) = using.captures(detail) {
                n.index = c.get(1).map(|m| m.as_str().to_string()).unwrap_or_else(|| "primary key".into());
                n.op = format!("{} using {}", n.op, if detail.contains("COVERING") { "covering index" } else if detail.contains("PRIMARY KEY") { "primary key" } else { "index" });
            }
            if let Some(c) = re(&PAREN, r"\(([^)]*)\)\s*$").captures(detail) {
                n.detail = c[1].to_string();
            }
            n.full_scan = verb == "SCAN" && !detail.contains("USING") && name != "CONSTANT";
            if detail.contains("AUTOMATIC") {
                let cols = filter_columns(&n.detail);
                let table = table_of_alias(sql, &name).unwrap_or(name.clone());
                n.warnings.push(format!("SQLite builds a temporary index on {table}({}) each time this runs: CREATE INDEX on those columns.", cols.join(", ")));
            }
            if n.full_scan && has_where {
                n.filter_cols = sqlite_where_columns(sql, &name);
            }
        } else if detail.starts_with("USE TEMP B-TREE") {
            n.op = "Temp B-tree".into();
            n.detail = detail.trim_start_matches("USE TEMP B-TREE ").to_string();
            n.warnings.push(format!("Sorts in a temporary B-tree ({}): an index in that order avoids it.", n.detail.to_lowercase()));
        }
        nodes.push((id.clone(), parent.clone().filter(|p| p != "0" && !p.is_empty()), n));
    }
    // the tree by parent ids (children follow their parent)
    fn build(id: &str, nodes: &mut Vec<(String, Option<String>, PlanNode)>) -> Vec<PlanNode> {
        let mine: Vec<usize> = nodes.iter().enumerate().filter(|(_, (cid, p, _))| p.as_deref() == Some(id) && cid != id).map(|(i, _)| i).collect();
        let mut out = Vec::new();
        for i in mine {
            let (cid, _, n) = nodes[i].clone();
            let mut n = n;
            n.children = build(&cid, nodes);
            out.push(n);
        }
        out
    }
    let ids: Vec<String> = nodes.iter().map(|(i, _, _)| i.clone()).collect();
    let mut roots = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let parent_known = nodes[i].1.as_ref().is_some_and(|p| ids.contains(p));
        if !parent_known {
            let mut n = nodes[i].2.clone();
            n.children = build(id, &mut nodes);
            roots.push(n);
        }
    }
    let roots = if roots.len() > 1 { vec![PlanNode { op: "Query".into(), children: roots, ..Default::default() }] } else { roots };
    PlanTree { format: "SQLite query plan".into(), roots, raw: rows.iter().map(|(i, p, d)| format!("{i}\t{}\t{d}", p.clone().unwrap_or_default())).collect::<Vec<_>>().join("\n"), ..Default::default() }
}

/// The columns of `name` (a table or alias) compared in the WHERE of the statement.
fn sqlite_where_columns(sql: &str, name: &str) -> Vec<String> {
    let lower = sql.to_lowercase();
    let Some(w) = lower.find("where") else { return Vec::new() };
    let end = ["group by", "order by", "limit", "having", "window"].iter().filter_map(|k| lower[w..].find(k).map(|i| w + i)).min().unwrap_or(sql.len());
    let part = &sql[w + 5..end];
    let q = regex::escape(name);
    let cmp = r"(?:=|<>|!=|<=|>=|<|>|\blike\b|\bin\b|\bbetween\b|\bis\b|\bglob\b)";
    let mut out: Vec<String> = Vec::new();
    for p in [format!(r#"(?i)\b{q}\.["`]?(\w+)["`]?\s*{cmp}"#), format!(r#"(?i){cmp}\s*\b{q}\.["`]?(\w+)"#)] {
        if let Ok(r) = Regex::new(&p) {
            for c in r.captures_iter(part) {
                let c = c[1].to_string();
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        }
    }
    out
}

// ---------- SQL Server ----------

/// An element of an XML document (text content is not kept).
#[derive(Debug, Clone, Default)]
pub struct El {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<El>,
}

impl El {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn walk<'a>(&'a self, out: &mut Vec<&'a El>, name: &str, stop: &str) {
        for k in &self.kids {
            if k.name == name {
                out.push(k);
            } else if k.name != stop {
                k.walk(out, name, stop);
            }
        }
    }
    /// Descendants called `name`, not looking inside elements called `stop` (and not inside the ones found).
    pub fn find_all(&self, name: &str, stop: &str) -> Vec<&El> {
        let mut out = Vec::new();
        self.walk(&mut out, name, stop);
        out
    }
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e < 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A small XML reader: elements and attributes (namespace prefixes dropped); a root holding the top elements.
pub fn parse_xml(text: &str) -> Res<El> {
    let b = text.as_bytes();
    let mut stack: Vec<El> = vec![El { name: "#document".into(), ..Default::default() }];
    let mut i = 0;
    let bad = |m: &str| SqlError::bad(format!("The plan XML could not be read: {m}"));
    let skip_to = |i: usize, end: &str| text[i..].find(end).map(|p| i + p + end.len());
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if text[i..].starts_with("<?") {
            i = skip_to(i, "?>").ok_or_else(|| bad("an unfinished <?"))?;
        } else if text[i..].starts_with("<!--") {
            i = skip_to(i, "-->").ok_or_else(|| bad("an unfinished comment"))?;
        } else if text[i..].starts_with("<![CDATA[") {
            i = skip_to(i, "]]>").ok_or_else(|| bad("an unfinished CDATA"))?;
        } else if text[i..].starts_with("<!") {
            i = skip_to(i, ">").ok_or_else(|| bad("an unfinished <!"))?;
        } else if text[i..].starts_with("</") {
            i = skip_to(i, ">").ok_or_else(|| bad("an unfinished end tag"))?;
            if stack.len() > 1 {
                let el = stack.pop().expect("checked");
                stack.last_mut().expect("the root").kids.push(el);
            }
        } else {
            i += 1;
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'/' && b[i] != b'>' {
                i += 1;
            }
            let full = &text[start..i];
            let mut el = El { name: full.rsplit(':').next().unwrap_or(full).to_string(), ..Default::default() };
            let mut closed = false;
            loop {
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= b.len() {
                    return Err(bad("an unfinished tag"));
                }
                if b[i] == b'/' {
                    closed = true;
                    i = skip_to(i, ">").ok_or_else(|| bad("an unfinished tag"))?;
                    break;
                }
                if b[i] == b'>' {
                    i += 1;
                    break;
                }
                let ks = i;
                while i < b.len() && b[i] != b'=' && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
                    i += 1;
                }
                let key = text[ks..i].to_string();
                while i < b.len() && b[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < b.len() && b[i] == b'=' {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    let q = *b.get(i).ok_or_else(|| bad("an unfinished attribute"))?;
                    if q != b'"' && q != b'\'' {
                        return Err(bad("an attribute without quotes"));
                    }
                    let vs = i + 1;
                    let ve = text[vs..].find(q as char).map(|p| vs + p).ok_or_else(|| bad("an unfinished attribute"))?;
                    el.attrs.push((key.rsplit(':').next().unwrap_or(&key).to_string(), unescape(&text[vs..ve])));
                    i = ve + 1;
                } else {
                    el.attrs.push((key, String::new()));
                }
            }
            if closed {
                stack.last_mut().expect("the root").kids.push(el);
            } else {
                stack.push(el);
            }
        }
    }
    while stack.len() > 1 {
        let el = stack.pop().expect("checked");
        stack.last_mut().expect("the root").kids.push(el);
    }
    Ok(stack.pop().expect("the root"))
}

fn strip_brackets(s: &str) -> String {
    s.replace(['[', ']'], "")
}

fn ms_warning(name: &str) -> String {
    match name {
        "NoJoinPredicate" => "No join predicate: every row pairs with every row.".into(),
        "ColumnsWithNoStatistics" => "Columns without statistics: estimates may be wrong.".into(),
        "SpillToTempDb" => "Spilled to tempdb (not enough memory granted).".into(),
        "PlanAffectingConvert" => "An implicit conversion keeps an index from being used.".into(),
        "MemoryGrantWarning" => "The memory grant was off.".into(),
        "HashSpillDetails" | "SortSpillDetails" => "Spilled to tempdb.".into(),
        n => n.to_string(),
    }
}

fn ms_relop(r: &El) -> PlanNode {
    let a = |k: &str| r.attr(k).unwrap_or("").to_string();
    let f = |k: &str| r.attr(k).and_then(num_text);
    let physical = a("PhysicalOp");
    let logical = a("LogicalOp");
    let op = if logical.is_empty() || logical == physical { physical.clone() } else { format!("{physical} ({logical})") };
    let mut n = PlanNode { op, props: r.attrs.clone(), est_rows: f("EstimateRows"), cost: f("EstimatedTotalSubtreeCost"), ..Default::default() };
    // what belongs to this operator, not to the operators under it
    if let Some(o) = r.find_all("Object", "RelOp").first() {
        n.object = strip_brackets(o.attr("Table").unwrap_or(""));
        n.index = strip_brackets(o.attr("Index").unwrap_or(""));
        if let Some(al) = o.attr("Alias") {
            n.props.push(("Alias".into(), strip_brackets(al)));
        }
    }
    let preds: Vec<String> = ["Predicate", "SeekPredicates", "SeekPredicateNew", "ProbeResidual"].iter().flat_map(|p| r.find_all(p, "RelOp")).flat_map(|p| p.find_all("ScalarOperator", "RelOp").into_iter().take(1)).filter_map(|s| s.attr("ScalarString").map(String::from)).collect();
    if let Some(p) = preds.first() {
        n.detail = strip_brackets(p);
    }
    if let Some(p) = r.find_all("Predicate", "RelOp").first().and_then(|p| p.find_all("ScalarOperator", "RelOp").first().and_then(|s| s.attr("ScalarString"))) {
        n.filter_cols = filter_columns(&strip_brackets(p).replace(" as ", " ~ "));
    }
    n.full_scan = matches!(physical.as_str(), "Table Scan" | "Clustered Index Scan");
    if physical == "Index Scan" {
        n.warnings.push("Reads the whole index.".into());
    }
    let counters = r.find_all("RunTimeCountersPerThread", "RelOp");
    if !counters.is_empty() {
        let sum = |k: &str| counters.iter().filter_map(|c| c.attr(k).and_then(num_text)).sum::<f64>();
        let max = |k: &str| counters.iter().filter_map(|c| c.attr(k).and_then(num_text)).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        let execs = sum("ActualExecutions").max(1.0);
        n.loops = Some(execs);
        n.act_rows = Some(sum("ActualRows") / execs);
        n.time_ms = max("ActualElapsedms");
        n.props.push(("Actual rows (all)".into(), fmt_num(sum("ActualRows"))));
    }
    for w in r.find_all("Warnings", "RelOp") {
        for k in &w.kids {
            n.warnings.push(ms_warning(&k.name));
        }
        for (k, v) in &w.attrs {
            if v == "true" || v == "1" {
                n.warnings.push(ms_warning(k));
            }
        }
    }
    n.children = r.find_all("RelOp", "RelOp").into_iter().map(ms_relop).collect();
    n
}

/// SET SHOWPLAN_XML / STATISTICS XML of SQL Server: the RelOp tree of every statement, under a node for the
/// statement; the missing indexes it reports as hints.
pub fn parse_showplan(xml: &str, analyzed: bool) -> Res<PlanTree> {
    let doc = parse_xml(xml)?;
    let stmts = doc.find_all("StmtSimple", "#none");
    if stmts.is_empty() {
        return Err(SqlError::bad("The showplan has no statement."));
    }
    let mut roots = Vec::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    let mut footer = Vec::new();
    for s in stmts {
        let a = |k: &str| s.attr(k).unwrap_or("").to_string();
        let mut root = PlanNode { op: if a("StatementType").is_empty() { "Statement".into() } else { a("StatementType") }, detail: a("StatementText").split_whitespace().collect::<Vec<_>>().join(" "), props: s.attrs.clone(), est_rows: num_text(&a("StatementEstRows")), cost: num_text(&a("StatementSubTreeCost")), ..Default::default() };
        if let Some(qp) = s.find_all("QueryPlan", "#none").first() {
            for k in ["CompileTime", "DegreeOfParallelism", "MemoryGrant"] {
                if let Some(v) = qp.attr(k) {
                    footer.push(format!("{k} {v}"));
                }
            }
            for qts in qp.find_all("QueryTimeStats", "RelOp") {
                if let Some(e) = qts.attr("ElapsedTime") {
                    footer.push(format!("Elapsed {e} ms"));
                }
            }
            root.children = qp.find_all("RelOp", "RelOp").into_iter().map(ms_relop).collect();
            for g in qp.find_all("MissingIndexGroup", "RelOp") {
                let impact = g.attr("Impact").unwrap_or("?").to_string();
                for mi in g.find_all("MissingIndex", "#none") {
                    let table = strip_brackets(mi.attr("Table").unwrap_or(""));
                    let schema = strip_brackets(mi.attr("Schema").unwrap_or("dbo"));
                    let (mut keys, mut include) = (Vec::new(), Vec::new());
                    for cg in mi.find_all("ColumnGroup", "#none") {
                        let cols: Vec<String> = cg.find_all("Column", "#none").iter().filter_map(|c| c.attr("Name")).map(strip_brackets).collect();
                        if cg.attr("Usage") == Some("INCLUDE") {
                            include.extend(cols);
                        } else {
                            keys.extend(cols);
                        }
                    }
                    let name = format!("ix_{table}_{}", keys.join("_"));
                    let mut ddl = format!("CREATE INDEX {name} ON {schema}.{table} ({})", keys.join(", "));
                    if !include.is_empty() {
                        ddl.push_str(&format!(" INCLUDE ({})", include.join(", ")));
                    }
                    missing.push((table, format!("SQL Server reports a missing index (impact {impact}%): {ddl}")));
                }
            }
        }
        roots.push(root);
    }
    let mut tree = PlanTree { format: "SQL Server showplan".into(), roots, analyzed, raw: xml.to_string(), footer: footer.join(" · "), ..Default::default() };
    // a missing index belongs to the scan of its table
    for (table, text) in missing {
        let mut placed = false;
        fn place(n: &mut PlanNode, table: &str, text: &str, placed: &mut bool) {
            if *placed {
                return;
            }
            if n.object.eq_ignore_ascii_case(table) && (n.full_scan || n.op.contains("Scan")) {
                n.warnings.push(text.to_string());
                *placed = true;
                return;
            }
            for c in &mut n.children {
                place(c, table, text, placed);
            }
        }
        for r in &mut tree.roots {
            place(r, &table, &text, &mut placed);
        }
        if !placed {
            if let Some(r) = tree.roots.first_mut() {
                r.warnings.push(text);
            }
        }
    }
    Ok(tree)
}

// ---------- DuckDB ----------

fn duck_node(o: &serde_json::Map<String, J>) -> PlanNode {
    let name = o.get("name").or(o.get("operator_name")).or(o.get("operator_type")).map(js_text).unwrap_or_default().trim().to_string();
    let extra = o.get("extra_info");
    let ex = |k: &str| extra.and_then(|e| e.get(k)).map(js_text).unwrap_or_default();
    let mut n = PlanNode { op: name.clone(), props: props_of(o, &["children", "extra_info"]), ..Default::default() };
    match extra {
        Some(J::Object(e)) => {
            n.props.extend(e.iter().map(|(k, v)| (k.clone(), js_text(v))));
            n.object = ex("Table");
            n.est_rows = num_text(&ex("Estimated Cardinality"));
            let filters = ex("Filters");
            n.detail = [ex("Conditions"), filters.clone(), ex("Join Type")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            n.filter_cols = filter_columns(&filters);
        }
        Some(J::String(s)) if !s.is_empty() => {
            n.props.push(("Info".into(), s.clone()));
            n.detail = s.lines().next().unwrap_or("").to_string();
            if let Some(ec) = s.lines().find_map(|l| l.trim().strip_prefix("EC:")) {
                n.est_rows = num_text(ec);
            }
        }
        _ => {}
    }
    n.act_rows = o.get("operator_cardinality").or(o.get("cardinality")).and_then(num);
    n.self_time = o.get("operator_timing").or(o.get("timing")).and_then(num).map(|s| s * 1000.0);
    n.full_scan = matches!(name.as_str(), "SEQ_SCAN" | "TABLE_SCAN");
    if let Some(kids) = o.get("children").and_then(|c| c.as_array()) {
        n.children = kids.iter().filter_map(|k| k.as_object()).map(duck_node).collect();
    }
    n
}

/// EXPLAIN (FORMAT JSON) and EXPLAIN (ANALYZE, FORMAT JSON) of DuckDB.
pub fn parse_duckdb(json: &str, analyzed: bool) -> Res<PlanTree> {
    let parsed: J = serde_json::from_str(json.trim()).map_err(|e| SqlError::bad(format!("The plan could not be read: {e}")))?;
    let mut footer = String::new();
    let roots: Vec<PlanNode> = match &parsed {
        J::Array(list) => list.iter().filter_map(|x| x.as_object()).map(duck_node).collect(),
        J::Object(o) if o.get("name").is_none() && o.get("operator_name").is_none() => {
            if let Some(l) = o.get("latency").and_then(num) {
                footer = format!("Latency {} ms", fmt_num(l * 1000.0));
            }
            o.get("children").and_then(|c| c.as_array()).map(|c| c.iter().filter_map(|x| x.as_object()).map(duck_node).collect()).unwrap_or_default()
        }
        J::Object(o) => vec![duck_node(o)],
        _ => Vec::new(),
    };
    if roots.is_empty() {
        return Err(SqlError::bad("The plan has no operators."));
    }
    Ok(PlanTree { format: "DuckDB JSON".into(), roots, analyzed, raw: json.to_string(), footer, ..Default::default() })
}

// ---------- ClickHouse ----------

fn ch_node(o: &serde_json::Map<String, J>) -> PlanNode {
    let s = |k: &str| o.get(k).map(js_text).unwrap_or_default();
    let op = s("Node Type");
    let mut n = PlanNode { op: op.clone(), detail: s("Description"), props: props_of(o, &["Plans", "Indexes", "Header", "Actions"]), ..Default::default() };
    if op.starts_with("ReadFrom") {
        n.object = s("Description");
    }
    if let Some(ix) = o.get("Indexes").and_then(|i| i.as_array()) {
        for i in ix.iter().filter_map(|i| i.as_object()) {
            let g = |k: &str| i.get(k).and_then(num);
            let ty = i.get("Type").map(js_text).unwrap_or_default();
            n.props.push((format!("Index {ty}"), format!("condition {}, granules {} of {}, parts {} of {}", i.get("Condition").map(js_text).unwrap_or_default(), g("Selected Granules").map(fmt_num).unwrap_or_default(), g("Initial Granules").map(fmt_num).unwrap_or_default(), g("Selected Parts").map(fmt_num).unwrap_or_default(), g("Initial Parts").map(fmt_num).unwrap_or_default())));
            if ty == "PrimaryKey" {
                let (sel, init) = (g("Selected Granules"), g("Initial Granules"));
                n.est_rows = sel.map(|x| x * 8192.0);
                if let (Some(sel), Some(init)) = (sel, init) {
                    if init > 1.0 && sel >= init {
                        n.full_scan = true;
                        n.warnings.push(format!("The primary key does not narrow the read: all {} granules of {} are read. Filter on the first columns of its ORDER BY key.", fmt_num(init), n.object));
                    }
                }
            }
        }
    }
    if let Some(kids) = o.get("Plans").and_then(|p| p.as_array()) {
        n.children = kids.iter().filter_map(|k| k.as_object()).map(ch_node).collect();
    }
    n
}

/// EXPLAIN json = 1, indexes = 1 of ClickHouse.
pub fn parse_clickhouse(json: &str) -> Res<PlanTree> {
    let parsed: J = serde_json::from_str(json.trim()).map_err(|e| SqlError::bad(format!("The plan could not be read: {e}")))?;
    let roots: Vec<PlanNode> = parsed.as_array().map(|l| l.iter().filter_map(|x| x.get("Plan").and_then(|p| p.as_object())).map(ch_node).collect()).unwrap_or_default();
    if roots.is_empty() {
        return Err(SqlError::bad("The plan has no steps."));
    }
    Ok(PlanTree { format: "ClickHouse JSON".into(), roots, raw: json.to_string(), ..Default::default() })
}

// ---------- the plain plan of phase 1 ----------

/// The rows of `manager::explain` as a tree (engines without a structured plan, or when it failed).
pub fn from_rows(plan: &Plan) -> PlanTree {
    let col = |names: &[&str]| plan.columns.iter().position(|c| names.iter().any(|n| c.eq_ignore_ascii_case(n)));
    let (est_c, act_c, cost_c, time_c, loops_c, rel_c) = (col(&["Est. rows", "rows", "estRows"]), col(&["Rows", "r_rows", "actRows"]), col(&["Cost", "estCost"]), col(&["Time (ms)"]), col(&["Loops"]), col(&["Relation", "table"]));
    let items: Vec<(usize, PlanNode)> = plan
        .rows
        .iter()
        .map(|r| {
            let get = |c: Option<usize>| c.and_then(|i| r.cells.get(i)).and_then(|v| num_text(v));
            let op = r.cells.first().cloned().unwrap_or_default();
            let n = PlanNode {
                op: op.chars().take(120).collect(),
                object: rel_c.and_then(|i| r.cells.get(i)).cloned().unwrap_or_default(),
                props: plan.columns.iter().cloned().zip(r.cells.iter().cloned()).filter(|(_, v)| !v.is_empty()).collect(),
                est_rows: get(est_c),
                act_rows: if act_c == est_c { None } else { get(act_c) },
                cost: get(cost_c),
                time_ms: get(time_c),
                loops: get(loops_c),
                full_scan: op.starts_with("SCAN ") && !op.contains("USING") || op.starts_with("Seq Scan"),
                ..Default::default()
            };
            (r.depth, n)
        })
        .collect();
    PlanTree { format: "Plan rows".into(), roots: nest(items), analyzed: plan.analyzed, rolled_back: plan.rolled_back, raw: plan.rows.iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.cells.join(" | "))).collect::<Vec<_>>().join("\n"), footer: plan.text.clone(), ..Default::default() }
}

// ---------- shares and hints ----------

/// Numbers the nodes, works out what each costs alone and its share of the whole, and writes the hints.
/// index_hints: the engine uses indexes for filters (not DuckDB / ClickHouse).
pub fn finish(t: &mut PlanTree, index_hints: bool) {
    fn number(n: &mut PlanNode, next: &mut usize) {
        n.id = *next;
        *next += 1;
        for c in &mut n.children {
            number(c, next);
        }
    }
    // a filter step over a full scan (MySQL tree, TiDB, CockroachDB): its columns are the scan's
    fn push_down(n: &mut PlanNode) {
        if !n.filter_cols.is_empty() && !n.full_scan && n.children.len() == 1 {
            let only = &mut n.children[0];
            if only.full_scan && only.filter_cols.is_empty() {
                only.filter_cols = n.filter_cols.clone();
            } else if !only.full_scan && only.children.len() == 1 && only.children[0].full_scan && only.children[0].filter_cols.is_empty() {
                // TiDB: Selection under a TableReader over the scan
                only.children[0].filter_cols = n.filter_cols.clone();
            }
        }
        for c in &mut n.children {
            push_down(c);
        }
    }
    // (subtree cost, subtree time)
    fn fill(n: &mut PlanNode) -> (Option<f64>, Option<f64>) {
        let (mut cc, mut ct, mut any_c, mut any_t) = (0.0, 0.0, false, false);
        for c in &mut n.children {
            let (a, b) = fill(c);
            if let Some(a) = a {
                cc += a;
                any_c = true;
            }
            if let Some(b) = b {
                ct += b;
                any_t = true;
            }
        }
        if n.self_cost.is_none() {
            n.self_cost = n.cost.map(|c| (c - cc).max(0.0));
        }
        if n.self_time.is_none() {
            n.self_time = n.time_ms.map(|t| (t - ct).max(0.0));
        }
        let cost = n.cost.or_else(|| n.self_cost.map(|s| s + cc)).or(any_c.then_some(cc));
        let time = n.time_ms.or_else(|| n.self_time.map(|s| s + ct)).or(any_t.then_some(ct));
        (cost, time)
    }
    let mut next = 0;
    for r in &mut t.roots {
        number(r, &mut next);
        push_down(r);
        fill(r);
    }
    t.by_time = t.flat().iter().any(|(_, n)| n.self_time.is_some_and(|x| x > 0.0));
    let metric = |n: &PlanNode, by_time: bool| if by_time { n.self_time } else { n.self_cost }.unwrap_or(0.0).max(0.0);
    let total: f64 = t.flat().iter().map(|(_, n)| metric(n, t.by_time)).sum();
    fn set_share(n: &mut PlanNode, total: f64, by_time: bool) {
        let m = if by_time { n.self_time } else { n.self_cost }.unwrap_or(0.0).max(0.0);
        n.share = if total > 0.0 { m / total } else { 0.0 };
        for c in &mut n.children {
            set_share(c, total, by_time);
        }
    }
    for r in &mut t.roots {
        set_share(r, total, t.by_time);
    }
    // hints
    let mut hints: Vec<(Hint, f64)> = Vec::new();
    for (_, n) in t.flat() {
        for w in &n.warnings {
            let severe = w.contains("missing index") || n.share >= 0.25;
            hints.push((Hint { node: n.id, text: format!("{}: {w}", label(n)), severe }, n.share));
        }
        let rows = n.act_rows.or(n.est_rows).unwrap_or(0.0) * n.loops.unwrap_or(1.0).max(1.0);
        if index_hints && n.full_scan && !n.filter_cols.is_empty() {
            let shown = n.object.split_whitespace().next().unwrap_or("").to_string();
            let table = table_of_alias(&t.sql, &shown).unwrap_or(shown);
            if !table.is_empty() {
                let size = if rows > 0.0 { format!(" (about {} rows)", fmt_num(rows)) } else { String::new() };
                hints.push((Hint { node: n.id, text: format!("Full scan of {table}{size} filtered on {}: consider an index on {table}({}).", n.filter_cols.join(", "), n.filter_cols.join(", ")), severe: rows >= 1000.0 || n.share >= 0.25 }, n.share));
            }
        } else if index_hints && n.full_scan && rows >= 10_000.0 && !n.object.is_empty() {
            hints.push((Hint { node: n.id, text: format!("Full scan of {} reads about {} rows.", n.object, fmt_num(rows)), severe: n.share >= 0.25 }, n.share));
        }
        if let (Some(e), Some(a)) = (n.est_rows, n.act_rows) {
            let (hi, lo) = (e.max(a), e.min(a).max(1.0));
            if hi >= 10.0 && hi / lo > 10.0 && n.loops.unwrap_or(1.0) > 0.0 {
                hints.push((Hint { node: n.id, text: format!("{}: the row estimate is off by {:.0}× (planned {}, got {}). Fresh statistics (ANALYZE) may help.", label(n), hi / lo, fmt_num(e), fmt_num(a)), severe: hi / lo > 100.0 }, n.share));
            }
        }
    }
    hints.sort_by(|a, b| b.0.severe.cmp(&a.0.severe).then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)));
    let mut seen = std::collections::HashSet::new();
    t.hints = hints.into_iter().map(|(h, _)| h).filter(|h| seen.insert(h.text.clone())).collect();
}

/// "Seq Scan on orders"
pub fn label(n: &PlanNode) -> String {
    let first = n.object.split_whitespace().next().unwrap_or("");
    if n.object.is_empty() || n.op.split_whitespace().any(|w| w == first || w == n.object) {
        n.op.clone()
    } else {
        format!("{} on {}", n.op, n.object)
    }
}

// ---------- asking the database ----------

/// The engine can measure a plan by running the statement.
pub fn can_analyze(kind: Kind) -> bool {
    !matches!(kind.family(), Kind::Sqlite | Kind::Clickhouse)
}

fn cells(res: &QResult) -> Vec<Vec<String>> {
    res.rows.iter().map(|r| r.iter().map(|v| v.full_text()).collect()).collect()
}

/// The cell of a result that holds a JSON / XML document (the first that starts like one), else all the first
/// cells joined.
fn document(res: &QResult, starts: &[char]) -> String {
    for r in &res.rows {
        for v in r {
            let t = v.full_text();
            if t.trim_start().starts_with(starts) {
                return t;
            }
        }
    }
    res.rows.iter().map(|r| r.first().map(|v| v.full_text()).unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

fn explain_on(c: &Client, kind: Kind, mariadb: bool, sql: &str, analyze: bool) -> Res<PlanTree> {
    match kind {
        Kind::Postgres => {
            let res = c.exec(&format!("EXPLAIN (FORMAT JSON{}) {sql}", if analyze { ", ANALYZE, BUFFERS" } else { "" }), &[])?;
            let json: String = res.rows.iter().map(|r| r.first().map(|v| v.full_text()).unwrap_or_default()).collect();
            parse_postgres(&json, analyze)
        }
        Kind::Cockroach => {
            let res = c.exec(&format!("EXPLAIN {}(VERBOSE) {sql}", if analyze { "ANALYZE " } else { "" }), &[])?;
            let lines: Vec<String> = res.rows.iter().map(|r| r.first().map(|v| v.full_text()).unwrap_or_default()).collect();
            Ok(parse_cockroach(&lines, analyze))
        }
        Kind::Tidb => {
            let res = c.exec(&format!("EXPLAIN {}{sql}", if analyze { "ANALYZE " } else { "" }), &[])?;
            Ok(parse_tidb(&res.columns.iter().map(|x| x.name.clone()).collect::<Vec<_>>(), &cells(&res), analyze))
        }
        Kind::Mysql if analyze && !mariadb => {
            let res = c.exec(&format!("EXPLAIN ANALYZE {sql}"), &[])?;
            Ok(parse_mysql_tree(&document(&res, &['-']), true))
        }
        Kind::Mysql => {
            let res = c.exec(&format!("{} FORMAT=JSON {sql}", if analyze { "ANALYZE" } else { "EXPLAIN" }), &[])?;
            let mut t = parse_mysql_json(&document(&res, &['{']), analyze)?;
            if mariadb {
                t.format = format!("MariaDB {}", if analyze { "ANALYZE JSON" } else { "JSON" });
            }
            Ok(t)
        }
        Kind::Sqlite | Kind::Libsql => {
            let res = c.exec(&format!("EXPLAIN QUERY PLAN {sql}"), &[])?;
            let rows: Vec<(String, Option<String>, String)> = res.rows.iter().map(|r| (r.first().map(|v| v.full_text()).unwrap_or_default(), r.get(1).filter(|v| !v.is_null()).map(|v| v.full_text()), r.last().map(|v| v.full_text()).unwrap_or_default())).collect();
            Ok(parse_sqlite(&rows, sql))
        }
        Kind::Mssql => {
            let set = if analyze { "STATISTICS XML" } else { "SHOWPLAN_XML" };
            c.exec(&format!("SET {set} ON"), &[])?;
            let res = c.exec(sql, &[]);
            let _ = c.exec(&format!("SET {set} OFF"), &[]);
            let xml = document(&res?, &['<']);
            parse_showplan(&xml, analyze)
        }
        Kind::Duckdb => {
            let res = c.exec(&format!("EXPLAIN ({}FORMAT JSON) {sql}", if analyze { "ANALYZE, " } else { "" }), &[])?;
            parse_duckdb(&document(&res, &['[', '{']), analyze)
        }
        Kind::Clickhouse => {
            let res = c.exec(&format!("EXPLAIN json = 1, indexes = 1, description = 1 {sql}"), &[])?;
            let json: String = res.rows.iter().map(|r| r.first().map(|v| v.full_text()).unwrap_or_default()).collect::<Vec<_>>().join("\n");
            parse_clickhouse(&json)
        }
    }
}

/// The plan of a statement as a tree, on a client of its own. analyze: run it and measure; what a writing
/// statement changes is rolled back (and refused on a read-only connection). Engines without a structured plan,
/// or when it fails, give the plain plan of manager::explain.
pub fn run(id: &str, db: Option<&str>, sql: &str, analyze: bool) -> Res<PlanTree> {
    let live = manager::live(id)?;
    let statement = sql.trim().trim_end_matches(|c: char| c == ';' || c.is_whitespace()).to_string();
    if statement.is_empty() {
        return Err(SqlError::bad("Nothing to explain."));
    }
    let cls = split::classify(&statement);
    if cls.tx.is_some() || ["create", "alter", "drop", "truncate", "grant", "revoke", "use", "set"].contains(&cls.word.as_str()) {
        return Err(SqlError::bad(format!("There is no plan for {} statements.", cls.word.to_uppercase())));
    }
    let kind = live.kind;
    let really = analyze && can_analyze(kind);
    if really && cls.write && live.read_only() {
        return Err(SqlError::new(403, "Analyze would run this statement, and the connection is read-only."));
    }
    let d = live.dialect();
    let c = manager::temp(id, db)?;
    let undo = really && cls.write;
    if undo {
        if let Err(e) = c.exec(d.begin(), &[]) {
            c.close();
            return Err(e);
        }
    }
    let got = explain_on(&c, kind, live.mariadb, &statement, really);
    if undo {
        let _ = c.exec(d.rollback(), &[]);
    }
    c.close();
    let mut tree = match got {
        Ok(t) => t,
        Err(e) if e.status == 403 => return Err(e),
        Err(e) => {
            // the plain plan, when there is one
            match manager::explain(id, db, &statement, analyze) {
                Ok(p) => {
                    let mut t = from_rows(&p);
                    t.note = format!("The structured plan is not available here ({}); this is the plain plan.", e.message.lines().next().unwrap_or(""));
                    t
                }
                Err(_) => return Err(e),
            }
        }
    };
    if !tree.analyzed {
        tree.analyzed = really;
    }
    tree.rolled_back = tree.rolled_back || undo;
    if analyze && !really {
        tree.note = format!("{} cannot measure a plan: this is the estimate.", kind.label());
    }
    tree.sql = statement;
    finish(&mut tree, !matches!(kind, Kind::Duckdb | Kind::Clickhouse));
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXPLAIN (FORMAT JSON, ANALYZE, BUFFERS) recorded on PostgreSQL 18 (v_orders 5,000 rows, v_customers 200),
    /// buffer counters left out.
    pub const PG_ANALYZE: &str = r#"[{"Plan":{"Node Type":"Limit","Parallel Aware":false,"Startup Cost":114.43,"Total Cost":114.44,"Plan Rows":5,"Plan Width":36,"Actual Startup Time":0.618,"Actual Total Time":0.619,"Actual Rows":5.00,"Actual Loops":1,"Plans":[{"Node Type":"Sort","Parent Relationship":"Outer","Startup Cost":114.43,"Total Cost":114.93,"Plan Rows":200,"Plan Width":36,"Actual Startup Time":0.617,"Actual Total Time":0.618,"Actual Rows":5.00,"Actual Loops":1,"Sort Key":["(sum(o.total)) DESC"],"Sort Method":"top-N heapsort","Sort Space Used":25,"Sort Space Type":"Memory","Plans":[{"Node Type":"Aggregate","Strategy":"Hashed","Partial Mode":"Simple","Parent Relationship":"Outer","Startup Cost":108.11,"Total Cost":111.11,"Plan Rows":200,"Plan Width":36,"Actual Startup Time":0.585,"Actual Total Time":0.6,"Actual Rows":200.00,"Actual Loops":1,"Group Key":["c.name"],"Plans":[{"Node Type":"Hash Join","Parent Relationship":"Outer","Join Type":"Inner","Startup Cost":6.5,"Total Cost":103.16,"Plan Rows":990,"Plan Width":13,"Actual Startup Time":0.06,"Actual Total Time":0.52,"Actual Rows":990.00,"Actual Loops":1,"Inner Unique":true,"Hash Cond":"(o.customer_id = c.id)","Plans":[{"Node Type":"Seq Scan","Parent Relationship":"Outer","Relation Name":"v_orders","Alias":"o","Startup Cost":0.0,"Total Cost":94.0,"Plan Rows":990,"Plan Width":9,"Actual Startup Time":0.009,"Actual Total Time":0.401,"Actual Rows":990.00,"Actual Loops":1,"Filter":"(total > '400'::numeric)","Rows Removed by Filter":4010},{"Node Type":"Hash","Parent Relationship":"Inner","Startup Cost":4.0,"Total Cost":4.0,"Plan Rows":200,"Plan Width":12,"Actual Startup Time":0.045,"Actual Total Time":0.045,"Actual Rows":200.00,"Actual Loops":1,"Hash Buckets":1024,"Hash Batches":1,"Peak Memory Usage":17,"Plans":[{"Node Type":"Seq Scan","Parent Relationship":"Outer","Relation Name":"v_customers","Alias":"c","Startup Cost":0.0,"Total Cost":4.0,"Plan Rows":200,"Plan Width":12,"Actual Startup Time":0.004,"Actual Total Time":0.019,"Actual Rows":200.00,"Actual Loops":1}]}]}]}]}]},"Planning Time":0.31,"Execution Time":0.672}]"#;

    /// MariaDB 12 EXPLAIN FORMAT=JSON and ANALYZE FORMAT=JSON of the same join, as recorded.
    const MARIA_EXPLAIN: &str = r#"{"query_block":{"select_id":1,"cost":5.1907444,"filesort":{"sort_key":"sum(o.total) desc","temporary_table":{"nested_loop":[{"table":{"table_name":"c","access_type":"ALL","possible_keys":["PRIMARY"],"loops":1,"rows":200,"cost":0.0434548,"filtered":100}},{"table":{"table_name":"o","access_type":"ref","possible_keys":["customer_id"],"key":"customer_id","key_length":"5","used_key_parts":["customer_id"],"ref":["shop.c.id"],"loops":200,"rows":25,"cost":5.1472896,"filtered":100,"attached_condition":"o.total > 400"}}]}}}}"#;
    const MARIA_ANALYZE: &str = r#"{"query_optimization":{"r_total_time_ms":0.202510988},"query_block":{"select_id":1,"cost":5.1907444,"r_loops":1,"r_total_time_ms":3.633954395,"filesort":{"sort_key":"sum(o.total) desc","r_loops":1,"r_total_time_ms":0.033393641,"r_limit":5,"r_used_priority_queue":true,"r_output_rows":6,"r_sort_mode":"sort_key,rowid","temporary_table":{"nested_loop":[{"table":{"table_name":"c","access_type":"ALL","possible_keys":["PRIMARY"],"loops":1,"r_loops":1,"rows":200,"r_rows":200,"cost":0.0434548,"r_table_time_ms":0.040930066,"r_other_time_ms":0.02187801,"r_engine_stats":{"pages_accessed":1},"filtered":100,"r_total_filtered":100,"r_filtered":100}},{"table":{"table_name":"o","access_type":"ref","possible_keys":["customer_id"],"key":"customer_id","key_length":"5","used_key_parts":["customer_id"],"ref":["shop.c.id"],"loops":200,"r_loops":200,"rows":25,"r_rows":25,"cost":5.1472896,"r_table_time_ms":2.658414023,"r_other_time_ms":0.857210719,"r_engine_stats":{"pages_accessed":10408},"filtered":100,"r_total_filtered":19.8,"attached_condition":"o.total > 400","r_filtered":19.8}}]}}}}"#;
    const MARIA_SIMPLE: &str = r#"{"query_block":{"select_id":1,"cost":0.0434548,"nested_loop":[{"table":{"table_name":"v_customers","access_type":"ALL","loops":1,"rows":200,"cost":0.0434548,"filtered":100,"attached_condition":"v_customers.`name` = 'c5'"}}]}}"#;

    /// MySQL 8 EXPLAIN FORMAT=JSON (as documented).
    const MYSQL_JSON: &str = r#"{"query_block":{"select_id":1,"cost_info":{"query_cost":"1169.70"},"ordering_operation":{"using_filesort":true,"grouping_operation":{"using_temporary_table":true,"using_filesort":false,"nested_loop":[{"table":{"table_name":"o","access_type":"ALL","possible_keys":["customer_id"],"rows_examined_per_scan":5000,"rows_produced_per_join":1666,"filtered":"33.33","cost_info":{"read_cost":"420.00","eval_cost":"166.60","prefix_cost":"586.60","data_read_per_join":"39K"},"used_columns":["id","customer_id","total"],"attached_condition":"(`shop`.`o`.`total` > 400)"}},{"table":{"table_name":"c","access_type":"eq_ref","possible_keys":["PRIMARY"],"key":"PRIMARY","used_key_parts":["id"],"key_length":"4","ref":["shop.o.customer_id"],"rows_examined_per_scan":1,"rows_produced_per_join":1666,"filtered":"100.00","cost_info":{"read_cost":"416.50","eval_cost":"166.60","prefix_cost":"1169.70","data_read_per_join":"78K"},"used_columns":["id","name"]}}]}}}}"#;

    const MYSQL_TREE: &str = "-> Limit: 5 row(s)  (actual time=3.1..3.1 rows=5 loops=1)\n    -> Sort: `sum(o.total)` DESC, limit input to 5 row(s) per chunk  (actual time=3.1..3.1 rows=5 loops=1)\n        -> Table scan on <temporary>  (actual time=2.9..3 rows=200 loops=1)\n            -> Aggregate using temporary table  (actual time=2.9..2.9 rows=200 loops=1)\n                -> Nested loop inner join  (cost=1169.70 rows=1666) (actual time=0.1..2.5 rows=990 loops=1)\n                    -> Filter: (o.total > 400.00)  (cost=586.60 rows=1666) (actual time=0.05..1.5 rows=990 loops=1)\n                        -> Table scan on o  (cost=586.60 rows=5000) (actual time=0.04..1.2 rows=5000 loops=1)\n                    -> Single-row index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.25 rows=1) (actual time=0.001..0.001 rows=1 loops=990)\n";

    /// SET SHOWPLAN_XML / STATISTICS XML output written from the documented format (showplanxml.xsd).
    const SHOWPLAN: &str = r#"<?xml version="1.0" encoding="utf-16"?>
<ShowPlanXML xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" Version="1.564" Build="16.0.1000.6" xmlns="http://schemas.microsoft.com/sqlserver/2004/07/showplan">
  <BatchSequence><Batch><Statements>
    <StmtSimple StatementText="SELECT c.name, o.total FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total &gt; 400" StatementId="1" StatementCompId="1" StatementType="SELECT" StatementSubTreeCost="0.0563" StatementEstRows="990" StatementOptmLevel="FULL">
      <StatementSetOptions ANSI_NULLS="true" QUOTED_IDENTIFIER="true"/>
      <QueryPlan DegreeOfParallelism="1" CachedPlanSize="32" CompileTime="2" CompileCPU="2" CompileMemory="280">
        <MissingIndexes>
          <MissingIndexGroup Impact="72.5">
            <MissingIndex Database="[shop]" Schema="[dbo]" Table="[orders]">
              <ColumnGroup Usage="INEQUALITY"><Column Name="[total]" ColumnId="3"/></ColumnGroup>
              <ColumnGroup Usage="INCLUDE"><Column Name="[customer_id]" ColumnId="2"/></ColumnGroup>
            </MissingIndex>
          </MissingIndexGroup>
        </MissingIndexes>
        <QueryTimeStats CpuTime="3" ElapsedTime="4"/>
        <RelOp NodeId="0" PhysicalOp="Hash Match" LogicalOp="Inner Join" EstimateRows="990" EstimateIO="0" EstimateCPU="0.0123" AvgRowSize="40" EstimatedTotalSubtreeCost="0.0563" Parallel="0" EstimateRebinds="0" EstimateRewinds="0">
          <OutputList><ColumnReference Database="[shop]" Schema="[dbo]" Table="[customers]" Alias="[c]" Column="name"/></OutputList>
          <RunTimeInformation><RunTimeCountersPerThread Thread="0" ActualRows="990" ActualEndOfScans="1" ActualExecutions="1" ActualElapsedms="4" ActualCPUms="3"/></RunTimeInformation>
          <Hash>
            <DefinedValues/>
            <HashKeysBuild><ColumnReference Database="[shop]" Schema="[dbo]" Table="[customers]" Alias="[c]" Column="id"/></HashKeysBuild>
            <RelOp NodeId="1" PhysicalOp="Clustered Index Scan" LogicalOp="Clustered Index Scan" EstimateRows="200" EstimateIO="0.003" EstimateCPU="0.0004" AvgRowSize="20" EstimatedTotalSubtreeCost="0.0034" Parallel="0">
              <RunTimeInformation><RunTimeCountersPerThread Thread="0" ActualRows="200" ActualEndOfScans="1" ActualExecutions="1" ActualElapsedms="0"/></RunTimeInformation>
              <IndexScan Ordered="0" ForcedIndex="0" ForceScan="0" NoExpandHint="0" Storage="RowStore">
                <DefinedValues/>
                <Object Database="[shop]" Schema="[dbo]" Table="[customers]" Index="[PK_customers]" Alias="[c]" IndexKind="Clustered" Storage="RowStore"/>
              </IndexScan>
            </RelOp>
            <RelOp NodeId="2" PhysicalOp="Table Scan" LogicalOp="Table Scan" EstimateRows="90" EstimateIO="0.03" EstimateCPU="0.0056" AvgRowSize="17" EstimatedTotalSubtreeCost="0.0401" Parallel="0">
              <Warnings><ColumnsWithNoStatistics><ColumnReference Database="[shop]" Schema="[dbo]" Table="[orders]" Alias="[o]" Column="total"/></ColumnsWithNoStatistics></Warnings>
              <RunTimeInformation><RunTimeCountersPerThread Thread="0" ActualRows="990" ActualEndOfScans="1" ActualExecutions="1" ActualElapsedms="3"/></RunTimeInformation>
              <TableScan Ordered="0" ForcedIndex="0" ForceScan="0" NoExpandHint="0" Storage="RowStore">
                <DefinedValues/>
                <Object Database="[shop]" Schema="[dbo]" Table="[orders]" Alias="[o]" IndexKind="Heap" Storage="RowStore"/>
                <Predicate><ScalarOperator ScalarString="[shop].[dbo].[orders].[total] as [o].[total]&gt;(400.00)"><Compare CompareOp="GT"/></ScalarOperator></Predicate>
              </TableScan>
            </RelOp>
          </Hash>
        </RelOp>
      </QueryPlan>
    </StmtSimple>
  </Statements></Batch></BatchSequence>
</ShowPlanXML>"#;

    #[test]
    fn sql_plan_postgres_json() {
        let mut t = parse_postgres(PG_ANALYZE, true).unwrap();
        t.sql = "SELECT c.name, sum(o.total) FROM v_orders o JOIN v_customers c ON c.id = o.customer_id WHERE o.total > 400 GROUP BY c.name ORDER BY 2 DESC LIMIT 5".into();
        finish(&mut t, true);
        assert_eq!(t.count(), 7);
        assert!(t.by_time);
        let flat = t.flat();
        assert_eq!(flat[0].1.op, "Limit");
        assert_eq!(flat[2].1.op, "Hashed Aggregate");
        let scan = flat.iter().find(|(_, n)| n.object.starts_with("v_orders")).unwrap().1;
        assert_eq!(scan.object, "v_orders o");
        assert!(scan.full_scan);
        assert_eq!(scan.filter_cols, vec!["total"]);
        // the scan of orders is the slowest step
        let hottest = flat.iter().max_by(|a, b| a.1.share.partial_cmp(&b.1.share).unwrap()).unwrap().1;
        assert_eq!(hottest.id, scan.id);
        assert!(scan.share > 0.5, "{}", scan.share);
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on v_orders(total)") && h.node == scan.id), "{:?}", t.hints);
        assert!(t.footer.contains("Execution 0.672 ms"), "{}", t.footer);
        let shares: f64 = flat.iter().map(|(_, n)| n.share).sum();
        assert!((shares - 1.0).abs() < 1e-6);
    }

    #[test]
    fn sql_plan_mariadb_and_mysql_json() {
        let mut t = parse_mysql_json(MARIA_EXPLAIN, false).unwrap();
        finish(&mut t, true);
        let ops: Vec<String> = t.flat().iter().map(|(d, n)| format!("{d}{}", n.op)).collect();
        assert_eq!(ops, vec!["0Query block #1", "1Filesort", "2Temporary table", "3Nested loop", "4Full table scan", "4Index lookup"]);
        assert!(!t.by_time);
        let o = t.flat().iter().find(|(_, n)| n.object == "o").unwrap().1.clone();
        assert!(o.share > 0.9, "{}", o.share);
        assert_eq!(o.index, "customer_id");
        let mut t = parse_mysql_json(MARIA_ANALYZE, true).unwrap();
        finish(&mut t, true);
        assert!(t.by_time);
        let o = t.flat().iter().find(|(_, n)| n.object == "o").unwrap().1.clone();
        assert_eq!(o.act_rows, Some(25.0));
        assert_eq!(o.loops, Some(200.0));
        assert!(o.share > 0.8, "{}", o.share);
        assert!(t.footer.contains("Execution 3.63 ms"), "{}", t.footer);
        // a full scan with a filter on a name: the index hint
        let mut t = parse_mysql_json(MARIA_SIMPLE, false).unwrap();
        t.sql = "SELECT * FROM v_customers WHERE name = 'c5'".into();
        finish(&mut t, true);
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on v_customers(name)")), "{:?}", t.hints);
        // MySQL: costs from cost_info, the alias resolved to its table
        let mut t = parse_mysql_json(MYSQL_JSON, false).unwrap();
        t.sql = "SELECT c.name, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 400 GROUP BY c.name ORDER BY 2 DESC".into();
        finish(&mut t, true);
        let scan = t.flat().iter().find(|(_, n)| n.full_scan).unwrap().1.clone();
        assert_eq!(scan.est_rows, Some(5000.0));
        assert!((scan.self_cost.unwrap() - 586.6).abs() < 1e-6);
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on orders(total)") && h.severe), "{:?}", t.hints);
        assert!(t.hints.iter().any(|h| h.text.contains("filesort")), "{:?}", t.hints);
    }

    #[test]
    fn sql_plan_mysql_tree_and_tidb() {
        let mut t = parse_mysql_tree(MYSQL_TREE, true);
        t.sql = "SELECT c.name, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 400 GROUP BY c.name".into();
        finish(&mut t, true);
        assert_eq!(t.count(), 8);
        let scan = t.flat().iter().find(|(_, n)| n.op == "Table scan on o").unwrap().1.clone();
        assert!(scan.full_scan);
        assert_eq!(scan.filter_cols, vec!["total"]);
        let lookup = t.flat().iter().find(|(_, n)| n.object == "c").unwrap().1.clone();
        assert_eq!(lookup.index, "PRIMARY");
        assert_eq!(lookup.loops, Some(990.0));
        assert!(t.hints.iter().any(|h| h.text.contains("orders(total)")), "{:?}", t.hints);
        let cols: Vec<String> = ["id", "estRows", "actRows", "task", "access object", "execution info", "operator info", "memory", "disk"].map(String::from).to_vec();
        let row = |c: &[&str]| c.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rows = vec![
            row(&["HashAgg_15", "200.00", "200", "root", "", "time:3.2ms, loops:2", "group by:shop.c.name", "10 KB", "N/A"]),
            row(&["└─HashJoin_17", "990.00", "990", "root", "", "time:2.5ms, loops:2", "inner join, equal:[eq(shop.c.id, shop.o.customer_id)]", "", ""]),
            row(&["  ├─TableReader_20(Build)", "200.00", "200", "root", "", "time:0.5ms, loops:2", "data:TableFullScan_19", "", ""]),
            row(&["  │ └─TableFullScan_19", "200.00", "200", "cop[tikv]", "table:c", "tikv_task:{time:0s, loops:1}", "keep order:false", "", ""]),
            row(&["  └─TableReader_23(Probe)", "990.00", "990", "root", "", "time:1.9ms, loops:2", "data:Selection_22", "", ""]),
            row(&["    └─Selection_22", "10.00", "990", "cop[tikv]", "", "tikv_task:{time:1ms, loops:5}", "gt(shop.o.total, 400)", "", ""]),
            row(&["      └─TableFullScan_21", "5000.00", "5000", "cop[tikv]", "table:o", "tikv_task:{time:1ms, loops:5}", "keep order:false", "", ""]),
        ];
        let mut t = parse_tidb(&cols, &rows, true);
        t.sql = "SELECT c.name FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 400".into();
        finish(&mut t, true);
        let ops: Vec<String> = t.flat().iter().map(|(d, n)| format!("{d}{}", n.op)).collect();
        assert_eq!(ops, vec!["0HashAgg", "1HashJoin", "2TableReader", "3TableFullScan", "2TableReader", "3Selection", "4TableFullScan"]);
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on orders(total)")), "{:?}", t.hints);
        assert!(t.hints.iter().any(|h| h.text.contains("off by 99×")), "{:?}", t.hints);
        assert_eq!(t.flat()[0].1.time_ms, Some(3.2));
    }

    #[test]
    fn sql_plan_sqlite_query_plan() {
        let rows: Vec<(String, Option<String>, String)> = [("2", "0", "SCAN o"), ("4", "0", "SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"), ("7", "0", "USE TEMP B-TREE FOR GROUP BY"), ("20", "0", "USE TEMP B-TREE FOR ORDER BY")].iter().map(|(a, b, c)| (a.to_string(), Some(b.to_string()), c.to_string())).collect();
        let sql = "SELECT c.name, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 100 GROUP BY c.name ORDER BY 2 DESC";
        let mut t = parse_sqlite(&rows, sql);
        t.sql = sql.into();
        finish(&mut t, true);
        assert_eq!(t.roots.len(), 1);
        assert_eq!(t.roots[0].op, "Query");
        assert_eq!(t.count(), 5);
        let scan = t.flat().iter().find(|(_, n)| n.op == "Scan").unwrap().1.clone();
        assert!(scan.full_scan);
        assert_eq!(scan.filter_cols, vec!["total"]);
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on orders(total)")), "{:?}", t.hints);
        assert!(t.hints.iter().any(|h| h.text.contains("temporary B-tree")), "{:?}", t.hints);
        let search = t.flat().iter().find(|(_, n)| n.op.starts_with("Search")).unwrap().1.clone();
        assert_eq!(search.op, "Search using primary key");
        assert!(!search.full_scan);
        // a nested plan, and an automatic index
        let rows: Vec<(String, Option<String>, String)> = [("1", "0", "CO-ROUTINE sub"), ("3", "1", "SCAN t"), ("9", "0", "SCAN sub"), ("11", "0", "SEARCH u USING AUTOMATIC COVERING INDEX (t_id=?)")].iter().map(|(a, b, c)| (a.to_string(), Some(b.to_string()), c.to_string())).collect();
        let mut t = parse_sqlite(&rows, "SELECT * FROM (SELECT * FROM t) sub JOIN u ON u.t_id = sub.id");
        finish(&mut t, true);
        assert_eq!(t.roots[0].children[0].children.len(), 1);
        assert!(t.hints.iter().any(|h| h.text.contains("temporary index on u(t_id)")), "{:?}", t.hints);
    }

    #[test]
    fn sql_plan_sqlserver_showplan() {
        let mut t = parse_showplan(SHOWPLAN, true).unwrap();
        t.sql = "SELECT c.name, o.total FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.total > 400".into();
        finish(&mut t, true);
        let ops: Vec<String> = t.flat().iter().map(|(d, n)| format!("{d}{}", n.op)).collect();
        assert_eq!(ops, vec!["0SELECT", "1Hash Match (Inner Join)", "2Clustered Index Scan", "2Table Scan"]);
        let scan = t.flat().iter().find(|(_, n)| n.op == "Table Scan").unwrap().1.clone();
        assert_eq!(scan.object, "orders");
        assert_eq!(scan.filter_cols, vec!["total"]);
        assert_eq!(scan.act_rows, Some(990.0));
        assert!(scan.warnings.iter().any(|w| w.contains("missing index (impact 72.5%): CREATE INDEX ix_orders_total ON dbo.orders (total) INCLUDE (customer_id)")), "{:?}", scan.warnings);
        assert!(scan.warnings.iter().any(|w| w.contains("without statistics")));
        assert!(t.hints[0].severe);
        assert!(t.hints.iter().any(|h| h.text.contains("off by 11×")), "{:?}", t.hints);
        assert_eq!(t.flat()[2].1.index, "PK_customers");
        assert!(t.footer.contains("Elapsed 4 ms"), "{}", t.footer);
        assert!(parse_xml("<a><b x='1 &amp; 2'/></a>").unwrap().kids[0].kids[0].attr("x") == Some("1 & 2"));
    }

    #[test]
    fn sql_plan_duckdb_clickhouse_cockroach_and_rows() {
        let duck = r#"[{"name":"PROJECTION","children":[{"name":"HASH_JOIN","children":[{"name":"SEQ_SCAN ","children":[],"extra_info":{"Table":"orders","Type":"Sequential Scan","Projections":["customer_id","total"],"Filters":"total>400.0 AND total IS NOT NULL","Estimated Cardinality":"1000"}},{"name":"SEQ_SCAN ","children":[],"extra_info":{"Table":"customers","Estimated Cardinality":"200"}}],"extra_info":{"Join Type":"INNER","Conditions":"customer_id = id","Estimated Cardinality":"1000"}}],"extra_info":{"Projections":["name"],"Estimated Cardinality":"1000"}}]"#;
        let mut t = parse_duckdb(duck, false).unwrap();
        finish(&mut t, false);
        assert_eq!(t.count(), 4);
        assert_eq!(t.flat()[2].1.op, "SEQ_SCAN");
        assert_eq!(t.flat()[2].1.object, "orders");
        assert!(t.hints.is_empty(), "{:?}", t.hints);
        let analyzed = r#"{"query_name":"SELECT 1","latency":0.002,"children":[{"operator_name":"PROJECTION","operator_timing":0.0005,"operator_cardinality":3,"extra_info":{},"children":[{"operator_name":"TABLE_SCAN","operator_timing":0.0015,"operator_cardinality":3,"extra_info":{"Table":"t"},"children":[]}]}]}"#;
        let mut t = parse_duckdb(analyzed, true).unwrap();
        finish(&mut t, false);
        assert!(t.by_time);
        assert!((t.flat()[1].1.share - 0.75).abs() < 1e-9);
        assert_eq!(t.footer, "Latency 2 ms");
        let ch = r#"[{"Plan":{"Node Type":"Expression","Description":"(Projection + Before ORDER BY)","Plans":[{"Node Type":"Filter","Description":"WHERE","Plans":[{"Node Type":"ReadFromMergeTree","Description":"default.orders","Indexes":[{"Type":"MinMax","Condition":"true","Initial Parts":3,"Selected Parts":3,"Initial Granules":12,"Selected Granules":12},{"Type":"PrimaryKey","Keys":["id"],"Condition":"true","Initial Parts":3,"Selected Parts":3,"Initial Granules":12,"Selected Granules":12}]}]}]}}]"#;
        let mut t = parse_clickhouse(ch).unwrap();
        finish(&mut t, false);
        assert_eq!(t.count(), 3);
        assert!(t.hints.iter().any(|h| h.text.contains("all 12 granules of default.orders")), "{:?}", t.hints);
        let lines: Vec<String> = "distribution: local\nvectorized: true\n\n• group (hash)\n│ estimated row count: 200\n│ group by: name\n│\n└── • hash join\n    │ estimated row count: 990\n    │ equality: (customer_id) = (id)\n    │\n    ├── • filter\n    │   │ estimated row count: 990\n    │   │ filter: total > 400\n    │   │\n    │   └── • scan\n    │         estimated row count: 5,000 (100% of the table; stats collected 3 minutes ago)\n    │         table: v_orders@v_orders_pkey\n    │         spans: FULL SCAN\n    │\n    └── • scan\n          estimated row count: 200 (100% of the table; stats collected 3 minutes ago)\n          table: v_customers@v_customers_pkey\n          spans: FULL SCAN".lines().map(String::from).collect();
        let mut t = parse_cockroach(&lines, false);
        finish(&mut t, true);
        let ops: Vec<String> = t.flat().iter().map(|(d, n)| format!("{d}{}", n.op)).collect();
        assert_eq!(ops, vec!["0group (hash)", "1hash join", "2filter", "3scan", "2scan"]);
        assert_eq!(t.flat()[3].1.est_rows, Some(5000.0));
        assert!(t.hints.iter().any(|h| h.text.contains("consider an index on v_orders(total)")), "{:?}", t.hints);
        assert!(t.footer.contains("distribution: local"));
        let plan = Plan { columns: vec!["Step".into()], rows: vec![PlanRow { depth: 0, cells: vec!["SCAN t".into()] }, PlanRow { depth: 1, cells: vec!["SEARCH u USING INDEX i (a=?)".into()] }], ..Default::default() };
        let mut t = from_rows(&plan);
        finish(&mut t, true);
        assert_eq!(t.roots[0].children.len(), 1);
        assert!(t.roots[0].full_scan);
    }


    /// Against the shared test servers (cargo test sql_plan_live -- --ignored): PostgreSQL 127.0.0.1:55432 and
    /// MariaDB 127.0.0.1:53306 (it makes v_orders / v_customers in shop and drops them), and a SQLite file in /tmp.
    #[test]
    #[ignore]
    fn sql_plan_live() {
        let sql = "SELECT c.name, sum(o.total) FROM v_orders o JOIN v_customers c ON c.id = o.customer_id WHERE o.total > 400 GROUP BY c.name ORDER BY 2 DESC LIMIT 5";
        let show = |t: &PlanTree| {
            for (d, n) in t.flat() {
                println!("{}{} [{}] est {:?} act {:?} cost {:?} time {:?} share {:.2}", "  ".repeat(d), label(n), n.index, n.est_rows, n.act_rows, n.self_cost, n.self_time, n.share);
            }
            for h in &t.hints {
                println!("  hint{}: {}", if h.severe { "!" } else { "" }, h.text);
            }
            println!("  {} · {}", t.format, t.footer);
        };
        let pg = client::open(&client::Cfg { kind: Some(Kind::Postgres), host: "127.0.0.1".into(), port: 55432, user: "nx".into(), database: Some("shop".into()), ..Default::default() }).expect("postgres");
        for q in ["DROP TABLE IF EXISTS v_orders", "DROP TABLE IF EXISTS v_customers", "CREATE TABLE v_customers (id serial PRIMARY KEY, name text NOT NULL, email text)", "CREATE TABLE v_orders (id serial PRIMARY KEY, customer_id int REFERENCES v_customers(id), total numeric(10,2), at timestamp)", "INSERT INTO v_customers (name, email) SELECT 'c' || g, 'c' || g || '@x.org' FROM generate_series(1, 200) g", "INSERT INTO v_orders (customer_id, total, at) SELECT 1 + (g % 200), (g % 500)::numeric, now() FROM generate_series(1, 5000) g", "ANALYZE v_customers", "ANALYZE v_orders"] {
            pg.exec(q, &[]).expect(q);
        }
        for analyze in [false, true] {
            let mut t = explain_on(&pg, Kind::Postgres, false, sql, analyze).expect("pg plan");
            t.sql = sql.into();
            finish(&mut t, true);
            show(&t);
            assert!(t.hints.iter().any(|h| h.text.contains("v_orders(total)")));
            assert_eq!(t.by_time, analyze);
        }
        // a write measured inside a transaction that is rolled back
        pg.exec("BEGIN", &[]).unwrap();
        let mut t = explain_on(&pg, Kind::Postgres, false, "UPDATE v_orders SET total = total + 1 WHERE id < 10", true).unwrap();
        pg.exec("ROLLBACK", &[]).unwrap();
        finish(&mut t, true);
        show(&t);
        pg.exec("DROP TABLE v_orders", &[]).unwrap();
        pg.exec("DROP TABLE v_customers", &[]).unwrap();
        pg.close();
        let my = client::open(&client::Cfg { kind: Some(Kind::Mysql), host: "127.0.0.1".into(), port: 53306, user: "nx".into(), password: "nx".into(), database: Some("shop".into()), ..Default::default() }).expect("mariadb");
        let maria = my.is_mariadb();
        for q in ["DROP TABLE IF EXISTS v_orders", "DROP TABLE IF EXISTS v_customers", "CREATE TABLE v_customers (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50) NOT NULL, email VARCHAR(80))", "CREATE TABLE v_orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, total DECIMAL(10,2), at DATETIME, FOREIGN KEY (customer_id) REFERENCES v_customers(id))", "INSERT INTO v_customers (name, email) SELECT concat('c', seq), concat('c', seq, '@x.org') FROM seq_1_to_200", "INSERT INTO v_orders (customer_id, total, at) SELECT 1 + (seq % 200), seq % 500, now() FROM seq_1_to_5000", "ANALYZE TABLE v_customers, v_orders"] {
            my.exec(q, &[]).expect(q);
        }
        for analyze in [false, true] {
            let mut t = explain_on(&my, Kind::Mysql, maria, sql, analyze).expect("mariadb plan");
            t.sql = sql.into();
            finish(&mut t, true);
            show(&t);
            assert!(t.count() >= 4);
            assert_eq!(t.by_time, analyze);
        }
        let mut t = explain_on(&my, Kind::Mysql, maria, "SELECT * FROM v_customers WHERE name = 'c5'", false).unwrap();
        t.sql = "SELECT * FROM v_customers WHERE name = 'c5'".into();
        finish(&mut t, true);
        show(&t);
        assert!(t.hints.iter().any(|h| h.text.contains("v_customers(name)")));
        my.exec("DROP TABLE v_orders", &[]).unwrap();
        my.exec("DROP TABLE v_customers", &[]).unwrap();
        my.close();
        let file = "/tmp/nx-v-plan-live.db";
        let _ = crate::os::fs::remove_file(file);
        {
            let db = rusqlite::Connection::open(file).unwrap();
            db.execute_batch("CREATE TABLE v_customers (id INTEGER PRIMARY KEY, name TEXT); CREATE TABLE v_orders (id INTEGER PRIMARY KEY, customer_id INTEGER, total REAL);").unwrap();
        }
        let lite = client::open(&client::Cfg { kind: Some(Kind::Sqlite), file: file.into(), ..Default::default() }).expect("sqlite");
        let mut t = explain_on(&lite, Kind::Sqlite, false, sql, false).unwrap();
        t.sql = sql.into();
        finish(&mut t, true);
        show(&t);
        assert!(t.hints.iter().any(|h| h.text.contains("v_orders(total)")));
        lite.close();
        let _ = crate::os::fs::remove_file(file);
    }

    #[test]
    fn sql_plan_filter_columns() {
        assert_eq!(filter_columns("((total > '100'::numeric) AND (name ~~ 'A%'::text))"), vec!["total", "name"]);
        assert_eq!(filter_columns("(`shop`.`o`.`total` > 400)"), vec!["total"]);
        assert_eq!(filter_columns("gt(shop.o.total, 400)"), vec!["total"]);
        assert_eq!(filter_columns("(100 < price)"), vec!["price"]);
        assert_eq!(filter_columns("status IS NOT NULL AND id IN (1,2)"), vec!["status", "id"]);
        assert_eq!(table_of_alias("select * from shop.orders as o join x on 1=1", "o").as_deref(), Some("orders"));
        assert_eq!(table_of_alias("select * from orders where 1", "orders"), None);
        assert_eq!(duration_ms("1.5ms"), Some(1.5));
        assert_eq!(duration_ms("350µs"), Some(0.35));
    }
}
