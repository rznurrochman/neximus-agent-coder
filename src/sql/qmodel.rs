//! The model of the visual query builder (sqlui::qbuilder) and the SELECT it writes in the dialect of the
//! connection: tables on the canvas with their aliases, ticked columns (with an aggregate and an alias), joins
//! inferred from foreign keys or drawn by hand, WHERE / GROUP BY / HAVING / ORDER BY, DISTINCT, LIMIT / OFFSET.
//! No UI and no database here: the builder keeps one `Query` and asks `to_sql` after every change.
use super::dialect::Dialect;
use super::{FkInfo, Kind};
use std::collections::{HashMap, HashSet};

/// A column of a table on the canvas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QCol {
    pub name: String,
    pub type_: String,
    pub pk: bool,
}

/// A table (or view) on the canvas. The same table may be there twice (a self join): `id` tells them apart.
#[derive(Debug, Clone, Default)]
pub struct QTable {
    pub id: u32,
    pub schema: Option<String>,
    pub name: String,
    pub alias: String,
    pub columns: Vec<QCol>,
    /// its foreign keys, for the joins drawn by themselves
    pub fks: Vec<FkInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Agg {
    #[default]
    None,
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
}

impl Agg {
    pub const ALL: [Agg; 7] = [Agg::None, Agg::Count, Agg::CountDistinct, Agg::Sum, Agg::Avg, Agg::Min, Agg::Max];
    pub fn label(self) -> &'static str {
        match self {
            Agg::None => "—",
            Agg::Count => "COUNT",
            Agg::CountDistinct => "COUNT DISTINCT",
            Agg::Sum => "SUM",
            Agg::Avg => "AVG",
            Agg::Min => "MIN",
            Agg::Max => "MAX",
        }
    }
    pub fn index(self) -> usize {
        Agg::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }
    pub fn from_index(i: i32) -> Agg {
        Agg::ALL.get(i.max(0) as usize).copied().unwrap_or_default()
    }
    /// `expr` inside the aggregate.
    fn wrap(self, expr: &str) -> String {
        match self {
            Agg::None => expr.to_string(),
            Agg::CountDistinct => format!("COUNT(DISTINCT {expr})"),
            a => format!("{}({expr})", a.label()),
        }
    }
    /// what the alias of an aggregate starts with when the user gave none
    fn word(self) -> &'static str {
        match self {
            Agg::None => "",
            Agg::Count => "count",
            Agg::CountDistinct => "distinct",
            Agg::Sum => "sum",
            Agg::Avg => "avg",
            Agg::Min => "min",
            Agg::Max => "max",
        }
    }
}

/// A ticked column: what the SELECT lists. `column` "*" is every column (or COUNT(*)).
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub table: u32,
    pub column: String,
    pub agg: Agg,
    /// "" for none (aggregates then get one of their own)
    pub alias: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JoinKind {
    #[default]
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

impl JoinKind {
    pub const ALL: [JoinKind; 5] = [JoinKind::Inner, JoinKind::Left, JoinKind::Right, JoinKind::Full, JoinKind::Cross];
    pub fn label(self) -> &'static str {
        match self {
            JoinKind::Inner => "INNER",
            JoinKind::Left => "LEFT",
            JoinKind::Right => "RIGHT",
            JoinKind::Full => "FULL",
            JoinKind::Cross => "CROSS",
        }
    }
    pub fn index(self) -> usize {
        JoinKind::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }
    pub fn from_index(i: i32) -> JoinKind {
        JoinKind::ALL.get(i.max(0) as usize).copied().unwrap_or_default()
    }
    /// The same join seen from its other side.
    fn flipped(self) -> JoinKind {
        match self {
            JoinKind::Left => JoinKind::Right,
            JoinKind::Right => JoinKind::Left,
            k => k,
        }
    }
    fn sql(self) -> &'static str {
        match self {
            JoinKind::Inner => "INNER JOIN",
            JoinKind::Left => "LEFT JOIN",
            JoinKind::Right => "RIGHT JOIN",
            JoinKind::Full => "FULL JOIN",
            JoinKind::Cross => "CROSS JOIN",
        }
    }
}

/// A join between two tables of the canvas: `on` pairs a column of `left` with one of `right`.
#[derive(Debug, Clone, PartialEq)]
pub struct Join {
    pub id: u32,
    pub left: u32,
    pub right: u32,
    pub kind: JoinKind,
    pub on: Vec<(String, String)>,
    /// the foreign key it was drawn from (None: drawn by hand)
    pub fk: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Op {
    #[default]
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    NotLike,
    In,
    NotIn,
    Between,
    IsNull,
    NotNull,
}

impl Op {
    pub const ALL: [Op; 13] = [Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge, Op::Like, Op::NotLike, Op::In, Op::NotIn, Op::Between, Op::IsNull, Op::NotNull];
    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "<>",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Like => "LIKE",
            Op::NotLike => "NOT LIKE",
            Op::In => "IN",
            Op::NotIn => "NOT IN",
            Op::Between => "BETWEEN",
            Op::IsNull => "IS NULL",
            Op::NotNull => "IS NOT NULL",
        }
    }
    pub fn index(self) -> usize {
        Op::ALL.iter().position(|o| *o == self).unwrap_or(0)
    }
    pub fn from_index(i: i32) -> Op {
        Op::ALL.get(i.max(0) as usize).copied().unwrap_or_default()
    }
    /// how many values the operator takes (0, 1, or 2 for BETWEEN)
    pub fn values(self) -> usize {
        match self {
            Op::IsNull | Op::NotNull => 0,
            Op::Between => 2,
            _ => 1,
        }
    }
}

/// A row of WHERE or HAVING: `column op value`, joined to the row before it with AND (or OR).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cond {
    pub or: bool,
    pub table: u32,
    pub column: String,
    /// HAVING: the aggregate of the column
    pub agg: Agg,
    pub op: Op,
    /// a literal: numbers, NULL, TRUE / FALSE stay as they are, other text is quoted; "=expr" is SQL as typed
    pub value: String,
    pub value2: String,
}

/// ORDER BY: a column of a table, or (table 0) a ticked column by its alias.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderItem {
    pub table: u32,
    pub column: String,
    pub agg: Agg,
    pub desc: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub tables: Vec<QTable>,
    pub outputs: Vec<Output>,
    pub joins: Vec<Join>,
    pub wheres: Vec<Cond>,
    /// GROUP BY every ticked column that is not aggregated, as soon as one is
    pub group_auto: bool,
    pub group: Vec<(u32, String)>,
    pub having: Vec<Cond>,
    pub order: Vec<OrderItem>,
    pub distinct: bool,
    pub limit: Option<usize>,
    pub offset: usize,
    next: u32,
    /// joins from foreign keys the user removed: not drawn again
    dismissed: HashSet<(u32, u32, String)>,
}

/// The SELECT and what is odd about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Built {
    pub sql: String,
    pub warnings: Vec<String>,
}

const RESERVED: &[&str] = &[
    "all", "and", "any", "as", "asc", "between", "by", "case", "check", "column", "constraint", "create", "cross", "current", "default", "delete", "desc", "distinct", "do", "drop", "else", "end", "except", "exists", "false", "fetch", "for", "foreign", "from", "full", "grant", "group", "having", "if", "in", "index", "inner", "insert", "intersect", "into", "is", "join", "key", "left", "like", "limit", "natural", "not", "null", "of", "offset", "on", "or", "order", "outer", "primary", "references", "right", "rows", "select", "set", "table", "then", "to", "top", "true", "union", "unique", "update", "user", "using", "values", "when", "where", "window", "with",
];

/// A name as the SELECT writes it: plain when that is safe, else quoted by the dialect.
pub fn ident(kind: Kind, d: &dyn Dialect, name: &str) -> String {
    let lower = name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    // the case of an unquoted name only matters where it is folded or kept exact (PostgreSQL, DuckDB, ClickHouse)
    let any = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let case_free = !matches!(kind.family(), Kind::Postgres | Kind::Duckdb | Kind::Clickhouse);
    if (lower || (case_free && any)) && !RESERVED.contains(&name.to_ascii_lowercase().as_str()) {
        name.to_string()
    } else {
        d.q(name)
    }
}

/// A short alias for a table: the first letters of its words (order_items -> oi, OrderItems -> oi, customers -> c),
/// numbered when it is taken.
pub fn alias_for(name: &str, taken: &[String]) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        cur.push(ch);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let mut base: String = words.iter().filter_map(|w| w.chars().next().filter(|c| c.is_ascii_alphabetic())).map(|c| c.to_ascii_lowercase()).take(4).collect();
    if base.is_empty() {
        base = "t".into();
    }
    let free = |a: &str| !taken.iter().any(|t| t.eq_ignore_ascii_case(a)) && !RESERVED.contains(&a);
    if free(&base) {
        return base;
    }
    (2..).map(|n| format!("{base}{n}")).find(|a| free(a)).unwrap_or(base)
}

/// A value typed in a WHERE row as SQL.
pub fn literal(kind: Kind, d: &dyn Dialect, text: &str) -> String {
    let t = text.trim();
    if let Some(raw) = t.strip_prefix('=') {
        return raw.trim().to_string();
    }
    let lower = t.to_ascii_lowercase();
    if lower == "null" {
        return "NULL".into();
    }
    if lower == "true" || lower == "false" {
        return if kind.family() == Kind::Mssql { if lower == "true" { "1" } else { "0" }.into() } else { lower.to_uppercase() };
    }
    let numeric = {
        let s = t.strip_prefix('-').unwrap_or(t);
        !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.') && s.matches('.').count() <= 1 && !s.starts_with('.') && !s.ends_with('.') && !(s.len() > 1 && s.starts_with('0') && !s.starts_with("0."))
    };
    if numeric {
        t.to_string()
    } else {
        d.str_lit(t)
    }
}

impl Query {
    pub fn new() -> Query {
        Query { group_auto: true, next: 1, ..Default::default() }
    }

    fn take_id(&mut self) -> u32 {
        if self.next == 0 {
            self.next = 1;
        }
        let id = self.next;
        self.next += 1;
        id
    }

    pub fn table(&self, id: u32) -> Option<&QTable> {
        self.tables.iter().find(|t| t.id == id)
    }

    pub fn alias(&self, id: u32) -> String {
        self.table(id).map(|t| t.alias.clone()).unwrap_or_default()
    }

    /// Puts a table on the canvas (its alias chosen, its joins with the tables already there inferred from the
    /// foreign keys of both). Returns its id.
    pub fn add_table(&mut self, schema: Option<String>, name: &str, columns: Vec<QCol>, fks: Vec<FkInfo>) -> u32 {
        let id = self.take_id();
        let taken: Vec<String> = self.tables.iter().map(|t| t.alias.clone()).collect();
        let alias = alias_for(name, &taken);
        self.tables.push(QTable { id, schema, name: name.to_string(), alias, columns, fks });
        self.infer_joins(id);
        id
    }

    /// Takes a table off the canvas with everything that names it.
    pub fn remove_table(&mut self, id: u32) {
        self.tables.retain(|t| t.id != id);
        self.outputs.retain(|o| o.table != id);
        self.joins.retain(|j| j.left != id && j.right != id);
        self.wheres.retain(|c| c.table != id);
        self.having.retain(|c| c.table != id);
        self.group.retain(|g| g.0 != id);
        self.order.retain(|o| o.table != id);
        self.dismissed.retain(|d| d.0 != id && d.1 != id);
    }

    /// Renames a table's alias (a plain name, not taken by another table).
    pub fn set_alias(&mut self, id: u32, alias: &str) -> Result<(), String> {
        let a = alias.trim();
        let ok = a.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok || RESERVED.contains(&a.to_ascii_lowercase().as_str()) {
            return Err(format!("\"{a}\" is not a plain name (letters, digits and _)."));
        }
        if self.tables.iter().any(|t| t.id != id && t.alias.eq_ignore_ascii_case(a)) {
            return Err(format!("Another table is already called {a}."));
        }
        if let Some(t) = self.tables.iter_mut().find(|t| t.id == id) {
            t.alias = a.to_string();
        }
        Ok(())
    }

    /// Joins from the foreign keys between table `id` and every other table of the canvas (the first key between
    /// two tables; none where the two are already joined or the user removed that join).
    pub fn infer_joins(&mut self, id: u32) {
        let Some(new) = self.table(id).cloned() else { return };
        let others: Vec<QTable> = self.tables.iter().filter(|t| t.id != id).cloned().collect();
        let refers = |fk: &FkInfo, to: &QTable| fk.ref_table == to.name && fk.ref_schema.as_deref().is_none_or(|s| to.schema.as_deref().is_none_or(|ts| ts == s));
        for o in &others {
            if self.joins.iter().any(|j| (j.left == id && j.right == o.id) || (j.left == o.id && j.right == id)) {
                continue;
            }
            let mut found: Option<(u32, u32, &FkInfo)> = new.fks.iter().find(|fk| refers(fk, o)).map(|fk| (id, o.id, fk));
            if found.is_none() && o.name != new.name {
                found = o.fks.iter().find(|fk| refers(fk, &new)).map(|fk| (o.id, id, fk));
            }
            if let Some((left, right, fk)) = found {
                if self.dismissed.contains(&(left, right, fk.name.clone())) {
                    continue;
                }
                let on: Vec<(String, String)> = fk.columns.iter().cloned().zip(fk.ref_columns.iter().cloned()).collect();
                let jid = self.take_id();
                self.joins.push(Join { id: jid, left, right, kind: JoinKind::Inner, on, fk: Some(fk.name.clone()) });
            }
        }
    }

    /// A join drawn by hand from `left.lcol` to `right.rcol`: added to the join of those two tables when there is
    /// one, else a new INNER join. Returns the join's id.
    pub fn link(&mut self, left: u32, lcol: &str, right: u32, rcol: &str) -> Option<u32> {
        if left == right || self.table(left).is_none() || self.table(right).is_none() {
            return None;
        }
        if let Some(j) = self.joins.iter_mut().find(|j| (j.left == left && j.right == right) || (j.left == right && j.right == left)) {
            let pair = if j.left == left { (lcol.to_string(), rcol.to_string()) } else { (rcol.to_string(), lcol.to_string()) };
            if !j.on.contains(&pair) {
                j.on.push(pair);
            }
            if j.kind == JoinKind::Cross {
                j.kind = JoinKind::Inner;
            }
            return Some(j.id);
        }
        let id = self.take_id();
        self.joins.push(Join { id, left, right, kind: JoinKind::Inner, on: vec![(lcol.to_string(), rcol.to_string())], fk: None });
        Some(id)
    }

    pub fn join_mut(&mut self, id: u32) -> Option<&mut Join> {
        self.joins.iter_mut().find(|j| j.id == id)
    }

    /// Removes a join (one from a foreign key does not come back by itself).
    pub fn unjoin(&mut self, id: u32) {
        if let Some(j) = self.joins.iter().find(|j| j.id == id) {
            if let Some(fk) = &j.fk {
                self.dismissed.insert((j.left, j.right, fk.clone()));
            }
        }
        self.joins.retain(|j| j.id != id);
    }

    pub fn is_ticked(&self, table: u32, column: &str) -> bool {
        self.outputs.iter().any(|o| o.table == table && o.column == column)
    }

    /// Ticks or unticks a column; true when it is ticked now.
    pub fn toggle(&mut self, table: u32, column: &str) -> bool {
        if self.is_ticked(table, column) {
            self.outputs.retain(|o| !(o.table == table && o.column == column));
            false
        } else {
            self.outputs.push(Output { table, column: column.to_string(), agg: Agg::None, alias: String::new() });
            true
        }
    }

    pub fn has_aggregates(&self) -> bool {
        self.outputs.iter().any(|o| o.agg != Agg::None) || self.having.iter().any(|h| h.agg != Agg::None)
    }

    /// GROUP BY as the SELECT will have it: suggested from the ticked columns while `group_auto` is on.
    pub fn group_by(&self) -> Vec<(u32, String)> {
        if self.group_auto {
            self.suggested_group()
        } else {
            self.group.clone()
        }
    }

    /// The ticked columns that are not aggregated, when some are (what GROUP BY needs).
    pub fn suggested_group(&self) -> Vec<(u32, String)> {
        if !self.has_aggregates() {
            return Vec::new();
        }
        let mut out: Vec<(u32, String)> = Vec::new();
        for o in &self.outputs {
            let g = (o.table, o.column.clone());
            if o.agg == Agg::None && o.column != "*" && !out.contains(&g) {
                out.push(g);
            }
        }
        out
    }

    /// The alias an output is written with ("" for none).
    pub fn output_alias(&self, o: &Output) -> String {
        if !o.alias.trim().is_empty() {
            return o.alias.trim().to_string();
        }
        if o.agg == Agg::None {
            return String::new();
        }
        let base: String = if o.column == "*" { "all".to_string() } else { o.column.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect() };
        format!("{}_{base}", o.agg.word())
    }

    /// The SELECT in the dialect of `kind` (d: its quoting, string literals and paging).
    pub fn to_sql(&self, kind: Kind, d: &dyn Dialect) -> Built {
        let mut warnings = Vec::new();
        if self.tables.is_empty() {
            return Built { sql: "-- add tables to the canvas".into(), warnings };
        }
        let id = |n: &str| ident(kind, d, n);
        let col = |t: u32, c: &str| -> String {
            let a = self.alias(t);
            if c == "*" {
                format!("{a}.*")
            } else {
                format!("{a}.{}", id(c))
            }
        };
        let agg_expr = |t: u32, c: &str, agg: Agg| -> String {
            if c == "*" && matches!(agg, Agg::Count) {
                "COUNT(*)".into()
            } else {
                agg.wrap(&col(t, c))
            }
        };
        let mssql = kind.family() == Kind::Mssql;
        let top = if mssql && self.offset == 0 { self.limit } else { None };

        // SELECT
        let mut sql = String::from("SELECT");
        if self.distinct {
            sql.push_str(" DISTINCT");
        }
        if let Some(n) = top {
            sql.push_str(&format!(" TOP {n}"));
        }
        let list: Vec<String> = self
            .outputs
            .iter()
            .filter(|o| self.table(o.table).is_some())
            .map(|o| {
                let e = agg_expr(o.table, &o.column, o.agg);
                let a = self.output_alias(o);
                if a.is_empty() {
                    e
                } else {
                    format!("{e} AS {}", id(&a))
                }
            })
            .collect();
        if list.is_empty() {
            sql.push_str(" *");
        } else {
            sql.push_str(&format!("\n  {}", list.join(",\n  ")));
        }

        // FROM and the joins, breadth first from the first table
        let table_sql = |t: &QTable| -> String {
            let mut name = String::new();
            if let Some(s) = t.schema.as_deref().filter(|s| !s.is_empty() && Some(*s) != d.default_schema()) {
                name.push_str(&id(s));
                name.push('.');
            }
            name.push_str(&id(&t.name));
            if t.alias.is_empty() {
                name
            } else {
                format!("{name} {}", t.alias)
            }
        };
        let cond_of = |j: &Join| -> Vec<String> { j.on.iter().map(|(l, r)| format!("{} = {}", col(j.left, l), col(j.right, r))).collect() };
        let mut placed: Vec<u32> = vec![self.tables[0].id];
        // the clauses after FROM; per table: the index of the clause that brought it
        let mut clauses: Vec<(String, Vec<String>)> = Vec::new();
        let mut brought: HashMap<u32, usize> = HashMap::new();
        let mut used: HashSet<u32> = HashSet::new();
        loop {
            let mut progressed = false;
            for j in &self.joins {
                if used.contains(&j.id) || self.table(j.left).is_none() || self.table(j.right).is_none() {
                    continue;
                }
                let (l_in, r_in) = (placed.contains(&j.left), placed.contains(&j.right));
                if l_in == r_in {
                    continue;
                }
                let (new, kind_here) = if l_in { (j.right, j.kind) } else { (j.left, j.kind.flipped()) };
                let t = self.table(new).expect("checked");
                let conds = if j.kind == JoinKind::Cross { Vec::new() } else { cond_of(j) };
                let k = if conds.is_empty() && kind_here != JoinKind::Cross {
                    warnings.push(format!("The join of {} and {} has no columns: it pairs every row with every row (CROSS JOIN).", self.alias(j.left), self.alias(j.right)));
                    JoinKind::Cross
                } else {
                    kind_here
                };
                if k == JoinKind::Full && kind.family() == Kind::Mysql {
                    warnings.push("MySQL and MariaDB have no FULL JOIN: this statement will fail there. Use LEFT or RIGHT.".into());
                }
                clauses.push((format!("{} {}", k.sql(), table_sql(t)), conds));
                brought.insert(new, clauses.len() - 1);
                placed.push(new);
                used.insert(j.id);
                progressed = true;
            }
            if !progressed {
                // a table that no join reaches: every row with every row
                match self.tables.iter().find(|t| !placed.contains(&t.id)) {
                    Some(t) => {
                        warnings.push(format!("{} is not joined to the other tables: every row pairs with every row (CROSS JOIN).", t.alias));
                        clauses.push((format!("CROSS JOIN {}", table_sql(t)), Vec::new()));
                        brought.insert(t.id, clauses.len() - 1);
                        placed.push(t.id);
                    }
                    None => break,
                }
            }
        }
        // joins between tables already placed (a cycle): their columns go to the join that came last
        for j in &self.joins {
            if used.contains(&j.id) || j.kind == JoinKind::Cross {
                continue;
            }
            let at = brought.get(&j.left).copied().max(brought.get(&j.right).copied());
            if let Some(i) = at {
                clauses[i].1.extend(cond_of(j));
                if clauses[i].0.starts_with("CROSS JOIN") {
                    clauses[i].0 = clauses[i].0.replacen("CROSS JOIN", "INNER JOIN", 1);
                }
            }
        }
        sql.push_str(&format!("\nFROM {}", table_sql(&self.tables[0])));
        for (head, conds) in &clauses {
            sql.push_str(&format!("\n  {head}"));
            if !conds.is_empty() {
                sql.push_str(&format!(" ON {}", conds.join(" AND ")));
            }
        }

        // WHERE / GROUP BY / HAVING
        let cond_sql = |c: &Cond, having: bool| -> Option<String> {
            self.table(c.table)?;
            if c.column.is_empty() {
                return None;
            }
            let left = if having { agg_expr(c.table, &c.column, c.agg) } else { col(c.table, &c.column) };
            let lit = |v: &str| literal(kind, d, v);
            Some(match c.op {
                Op::IsNull | Op::NotNull => format!("{left} {}", c.op.label()),
                Op::Between => format!("{left} BETWEEN {} AND {}", lit(&c.value), lit(&c.value2)),
                Op::In | Op::NotIn => {
                    let list: Vec<String> = if c.value.trim().starts_with('=') { vec![lit(&c.value)] } else { c.value.split(',').map(str::trim).filter(|v| !v.is_empty()).map(lit).collect() };
                    format!("{left} {} ({})", c.op.label(), if list.is_empty() { "NULL".to_string() } else { list.join(", ") })
                }
                op => format!("{left} {} {}", op.label(), lit(&c.value)),
            })
        };
        let conds = |list: &[Cond], having: bool| -> String {
            let mut out = String::new();
            let mut first = true;
            for c in list {
                let Some(s) = cond_sql(c, having) else { continue };
                if first {
                    out.push_str(&s);
                    first = false;
                } else {
                    out.push_str(&format!("\n  {} {s}", if c.or { "OR" } else { "AND" }));
                }
            }
            out
        };
        let w = conds(&self.wheres, false);
        if !w.is_empty() {
            sql.push_str(&format!("\nWHERE {w}"));
        }
        let group: Vec<String> = self.group_by().iter().filter(|g| self.table(g.0).is_some()).map(|(t, c)| col(*t, c)).collect();
        if !group.is_empty() {
            sql.push_str(&format!("\nGROUP BY {}", group.join(", ")));
        } else if self.has_aggregates() && self.outputs.iter().any(|o| o.agg == Agg::None && o.column != "*") {
            warnings.push("Some columns are aggregated and others not: GROUP BY the others (Group by tab).".into());
        }
        let h = conds(&self.having, true);
        if !h.is_empty() {
            sql.push_str(&format!("\nHAVING {h}"));
        }

        // ORDER BY and the page
        let order: Vec<String> = self
            .order
            .iter()
            .filter_map(|o| {
                let e = if o.table == 0 {
                    id(&o.column)
                } else {
                    self.table(o.table)?;
                    agg_expr(o.table, &o.column, o.agg)
                };
                Some(format!("{e}{}", if o.desc { " DESC" } else { "" }))
            })
            .collect();
        let order = order.join(", ");
        let paged = self.limit.is_some() || self.offset > 0;
        if mssql {
            if !order.is_empty() || (paged && top.is_none()) {
                sql.push_str(&format!("\nORDER BY {}", if order.is_empty() { "(SELECT NULL)" } else { &order }));
            }
            if top.is_none() && paged {
                sql.push_str(&format!("\nOFFSET {} ROWS", self.offset));
                if let Some(n) = self.limit {
                    sql.push_str(&format!(" FETCH NEXT {n} ROWS ONLY"));
                }
            }
        } else if paged {
            // the dialect's own paging after the statement (an offset alone: no limit, as each engine writes it)
            let limit = self.limit.unwrap_or(usize::MAX);
            let marker = "\u{1}";
            let mut p = d.page(marker, "", limit, self.offset);
            if self.limit.is_none() && kind.family() != Kind::Mysql {
                p = p.replace(&format!(" LIMIT {}", usize::MAX), if kind.family() == Kind::Sqlite { " LIMIT -1" } else { "" });
            }
            match p.strip_prefix(marker) {
                Some(tail) => {
                    if !order.is_empty() {
                        sql.push_str(&format!("\nORDER BY {order}"));
                    }
                    let tail = tail.trim();
                    if !tail.is_empty() {
                        sql.push_str(&format!("\n{tail}"));
                    }
                }
                None => sql = d.page(&sql, &order, limit, self.offset),
            }
        } else if !order.is_empty() {
            sql.push_str(&format!("\nORDER BY {order}"));
        }
        Built { sql, warnings }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::sql::sqlcore::dialect::dialect;

    fn shop(q: &mut Query) -> (u32, u32) {
        let cols = |n: &[&str]| n.iter().map(|c| QCol { name: c.to_string(), type_: "int".into(), pk: *c == "id" }).collect::<Vec<_>>();
        let c = q.add_table(None, "customers", cols(&["id", "name", "email"]), vec![]);
        let fk = FkInfo { name: "orders_customer_fk".into(), columns: vec!["customer_id".into()], ref_table: "customers".into(), ref_columns: vec!["id".into()], ..Default::default() };
        let o = q.add_table(None, "orders", cols(&["id", "customer_id", "total"]), vec![fk]);
        (c, o)
    }

    #[test]
    fn sql_qb_aliases_from_names() {
        assert_eq!(alias_for("customers", &[]), "c");
        assert_eq!(alias_for("order_items", &[]), "oi");
        assert_eq!(alias_for("OrderItems", &[]), "oi");
        assert_eq!(alias_for("customers", &["c".into()]), "c2");
        assert_eq!(alias_for("orders", &["o".into(), "o2".into()]), "o3");
        // "on" / "as" are words of SQL
        assert_eq!(alias_for("order_numbers", &[]), "on2");
        assert_eq!(alias_for("123", &[]), "t");
    }

    #[test]
    fn sql_qb_joins_from_foreign_keys() {
        let mut q = Query::new();
        let (c, o) = shop(&mut q);
        assert_eq!(q.joins.len(), 1);
        let j = &q.joins[0];
        assert_eq!((j.left, j.right), (o, c));
        assert_eq!(j.on, vec![("customer_id".to_string(), "id".to_string())]);
        // removed by the user: not inferred again
        let jid = j.id;
        q.unjoin(jid);
        q.infer_joins(o);
        assert!(q.joins.is_empty());
        // a self join: the second copy joins the first through the key to itself
        let mut q = Query::new();
        let fk = FkInfo { name: "parent".into(), columns: vec!["parent_id".into()], ref_table: "nodes".into(), ref_columns: vec!["id".into()], ..Default::default() };
        let a = q.add_table(None, "nodes", vec![], vec![fk.clone()]);
        let b = q.add_table(None, "nodes", vec![], vec![fk]);
        assert_eq!(q.joins.len(), 1);
        assert_eq!((q.joins[0].left, q.joins[0].right), (b, a));
        assert_eq!(q.tables[1].alias, "n2");
    }

    #[test]
    fn sql_qb_select_for_postgres() {
        let pg = dialect(Kind::Postgres);
        let mut q = Query::new();
        let (c, o) = shop(&mut q);
        q.toggle(c, "name");
        q.toggle(o, "total");
        q.outputs[1].agg = Agg::Sum;
        q.wheres.push(Cond { table: o, column: "total".into(), op: Op::Gt, value: "100".into(), ..Default::default() });
        q.wheres.push(Cond { or: true, table: c, column: "name".into(), op: Op::Like, value: "A%".into(), ..Default::default() });
        q.having.push(Cond { table: o, column: "*".into(), agg: Agg::Count, op: Op::Ge, value: "2".into(), ..Default::default() });
        q.order.push(OrderItem { table: 0, column: "sum_total".into(), agg: Agg::None, desc: true });
        q.limit = Some(10);
        let b = q.to_sql(Kind::Postgres, pg);
        assert_eq!(
            b.sql,
            "SELECT\n  c.name,\n  SUM(o.total) AS sum_total\nFROM customers c\n  INNER JOIN orders o ON o.customer_id = c.id\nWHERE o.total > 100\n  OR c.name LIKE 'A%'\nGROUP BY c.name\nHAVING COUNT(*) >= 2\nORDER BY sum_total DESC\nLIMIT 10"
        );
        assert!(b.warnings.is_empty(), "{:?}", b.warnings);
        // CockroachDB writes the same
        assert_eq!(q.to_sql(Kind::Cockroach, dialect(Kind::Cockroach)).sql, b.sql);
        // an offset alone
        q.limit = None;
        q.offset = 5;
        assert!(q.to_sql(Kind::Postgres, pg).sql.ends_with("ORDER BY sum_total DESC\nOFFSET 5"));
        assert!(q.to_sql(Kind::Sqlite, dialect(Kind::Sqlite)).sql.ends_with("\nLIMIT -1 OFFSET 5"));
    }

    #[test]
    fn sql_qb_quoting_paging_and_joins_per_engine() {
        let mut q = Query::new();
        let (c, _) = shop(&mut q);
        q.tables[0].name = "Customer List".into();
        q.toggle(c, "name");
        q.joins[0].kind = JoinKind::Left;
        q.limit = Some(5);
        q.offset = 20;
        q.distinct = true;
        // MySQL: backticks, the LEFT join turned around (orders comes second)
        let my = q.to_sql(Kind::Mysql, dialect(Kind::Mysql)).sql;
        assert!(my.starts_with("SELECT DISTINCT\n  c.name\nFROM `Customer List` c\n  RIGHT JOIN orders o ON o.customer_id = c.id"), "{my}");
        assert!(my.ends_with("\nLIMIT 5 OFFSET 20"), "{my}");
        let lite = q.to_sql(Kind::Sqlite, dialect(Kind::Sqlite)).sql;
        assert!(lite.contains("FROM \"Customer List\" c"), "{lite}");
        // SQL Server: TOP without an offset, OFFSET / FETCH with one
        let d = dialect(Kind::Mssql);
        let ms = q.to_sql(Kind::Mssql, d).sql;
        assert!(ms.contains(&format!("FROM {} c", d.q("Customer List"))), "{ms}");
        assert!(ms.ends_with("ORDER BY (SELECT NULL)\nOFFSET 20 ROWS FETCH NEXT 5 ROWS ONLY"), "{ms}");
        q.offset = 0;
        let ms = q.to_sql(Kind::Mssql, d).sql;
        assert!(ms.starts_with("SELECT DISTINCT TOP 5\n"), "{ms}");
        assert!(!ms.contains("LIMIT"), "{ms}");
        for k in [Kind::Duckdb, Kind::Clickhouse, Kind::Tidb, Kind::Libsql] {
            let s = q.to_sql(k, dialect(k)).sql;
            assert!(s.ends_with("LIMIT 5"), "{k:?}: {s}");
            assert!(s.contains(&format!("FROM {} c", dialect(k).q("Customer List"))), "{k:?}: {s}");
        }
    }

    #[test]
    fn sql_qb_full_join_on_mysql_and_loose_tables() {
        let mut q = Query::new();
        let (_, o) = shop(&mut q);
        q.joins[0].kind = JoinKind::Full;
        let b = q.to_sql(Kind::Mysql, dialect(Kind::Mysql));
        assert!(b.warnings.iter().any(|w| w.contains("FULL JOIN")));
        let loose = q.add_table(None, "products", vec![], vec![]);
        let b = q.to_sql(Kind::Postgres, dialect(Kind::Postgres));
        assert!(b.sql.contains("CROSS JOIN products p"), "{}", b.sql);
        assert!(b.warnings.iter().any(|w| w.contains("not joined")));
        // a hand-drawn link joins it after all
        q.link(loose, "id", o, "id");
        let b = q.to_sql(Kind::Postgres, dialect(Kind::Postgres));
        assert!(b.sql.contains("INNER JOIN products p ON p.id = o.id"), "{}", b.sql);
        q.remove_table(loose);
        assert_eq!(q.joins.len(), 1);
    }

    #[test]
    fn sql_qb_cycles_literals_and_group_suggestions() {
        let mut q = Query::new();
        let (c, o) = shop(&mut q);
        // a second link between the same two tables adds a column to their join
        q.link(c, "email", o, "id");
        assert_eq!(q.joins.len(), 1);
        assert_eq!(q.joins[0].on.len(), 2);
        let pg = dialect(Kind::Postgres);
        assert_eq!(literal(Kind::Postgres, pg, "42"), "42");
        assert_eq!(literal(Kind::Postgres, pg, "-1.5"), "-1.5");
        assert_eq!(literal(Kind::Postgres, pg, "007"), "'007'");
        assert_eq!(literal(Kind::Postgres, pg, "it's"), "'it''s'");
        assert_eq!(literal(Kind::Postgres, pg, "null"), "NULL");
        assert_eq!(literal(Kind::Mssql, pg, "true"), "1");
        assert_eq!(literal(Kind::Postgres, pg, "=now()"), "now()");
        q.toggle(c, "name");
        q.toggle(o, "*");
        assert!(q.suggested_group().is_empty());
        q.outputs[1].agg = Agg::Count;
        assert_eq!(q.suggested_group(), vec![(c, "name".to_string())]);
        q.wheres.push(Cond { table: c, column: "id".into(), op: Op::In, value: "1, 2,3".into(), ..Default::default() });
        q.wheres.push(Cond { table: o, column: "total".into(), op: Op::Between, value: "1".into(), value2: "9".into(), ..Default::default() });
        q.wheres.push(Cond { table: o, column: "total".into(), op: Op::NotNull, ..Default::default() });
        let s = q.to_sql(Kind::Postgres, pg).sql;
        assert!(s.contains("COUNT(*) AS count_all"), "{s}");
        assert!(s.contains("ON o.customer_id = c.id AND o.id = c.email"), "{s}");
        assert!(s.contains("WHERE c.id IN (1, 2, 3)\n  AND o.total BETWEEN 1 AND 9\n  AND o.total IS NOT NULL"), "{s}");
        assert!(s.contains("GROUP BY c.name"), "{s}");
        // reserved words and mixed case are quoted on PostgreSQL, not on MySQL (it ignores the case)
        assert_eq!(ident(Kind::Postgres, pg, "Order"), "\"Order\"");
        assert_eq!(ident(Kind::Mysql, dialect(Kind::Mysql), "OrderId"), "OrderId");
        assert_eq!(ident(Kind::Mysql, dialect(Kind::Mysql), "order"), "`order`");
        assert!(q.set_alias(c, "o").is_err());
        assert!(q.set_alias(c, "cust").is_ok());
        assert!(q.to_sql(Kind::Postgres, pg).sql.contains("FROM customers cust"));
    }
}
