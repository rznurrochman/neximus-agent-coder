//! Per-column filters of a grid / table (=, ≠, <, ≤, >, ≥, contains, starts with, ends with, between, in, null /
//! not null), combined with AND: as a WHERE condition in the dialect of a connection (table tabs filter on the
//! server) and as a test of a value (result grids filter in memory). Also the order of multi-column sorts and the
//! column layout of a grid (order, hidden, pinned, widths) that is remembered per table.
use super::common;
use super::dialect::Dialect;
use super::{Cat, Kind, Res, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Between,
    In,
    IsNull,
    NotNull,
}

impl Op {
    pub const ALL: [Op; 14] = [Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge, Op::Contains, Op::NotContains, Op::StartsWith, Op::EndsWith, Op::Between, Op::In, Op::IsNull, Op::NotNull];

    /// What the filter menu shows.
    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "= equals",
            Op::Ne => "≠ does not equal",
            Op::Lt => "< less than",
            Op::Le => "≤ at most",
            Op::Gt => "> greater than",
            Op::Ge => "≥ at least",
            Op::Contains => "contains",
            Op::NotContains => "does not contain",
            Op::StartsWith => "starts with",
            Op::EndsWith => "ends with",
            Op::Between => "between",
            Op::In => "is one of (list)",
            Op::IsNull => "is NULL",
            Op::NotNull => "is not NULL",
        }
    }
    /// A short form for chips: "=", "contains"...
    pub fn sign(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "≠",
            Op::Lt => "<",
            Op::Le => "≤",
            Op::Gt => ">",
            Op::Ge => "≥",
            Op::Contains => "contains",
            Op::NotContains => "not contains",
            Op::StartsWith => "starts with",
            Op::EndsWith => "ends with",
            Op::Between => "between",
            Op::In => "in",
            Op::IsNull => "is NULL",
            Op::NotNull => "is not NULL",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Op::Eq => "eq",
            Op::Ne => "ne",
            Op::Lt => "lt",
            Op::Le => "le",
            Op::Gt => "gt",
            Op::Ge => "ge",
            Op::Contains => "contains",
            Op::NotContains => "notcontains",
            Op::StartsWith => "starts",
            Op::EndsWith => "ends",
            Op::Between => "between",
            Op::In => "in",
            Op::IsNull => "null",
            Op::NotNull => "notnull",
        }
    }
    pub fn parse(key: &str) -> Option<Op> {
        Op::ALL.iter().copied().find(|o| o.key() == key)
    }
    /// how many values it takes: 0, 1, 2 (between) or a list (in: 3)
    pub fn arity(self) -> u8 {
        match self {
            Op::IsNull | Op::NotNull => 0,
            Op::Between => 2,
            Op::In => 3,
            _ => 1,
        }
    }
}

/// One filter of a column. `a` is the value (the list for In: comma or line separated), `b` the end of Between.
#[derive(Debug, Clone, PartialEq)]
pub struct Cond {
    pub column: String,
    pub op: Op,
    pub a: String,
    pub b: String,
}

impl Cond {
    pub fn new(column: &str, op: Op, a: &str) -> Cond {
        Cond { column: column.into(), op, a: a.into(), b: String::new() }
    }
    /// What a chip of the filter bar shows: `total > 100`, `name contains "an"`.
    pub fn describe(&self) -> String {
        let show = |v: &str| if numeric(v) { v.to_string() } else { format!("\"{v}\"") };
        match self.op.arity() {
            0 => format!("{} {}", self.column, self.op.sign()),
            2 => format!("{} between {} and {}", self.column, show(&self.a), show(&self.b)),
            3 => format!("{} in ({})", self.column, parse_list(&self.a).iter().map(|v| show(v)).collect::<Vec<_>>().join(", ")),
            _ => format!("{} {} {}", self.column, self.op.sign(), show(&self.a)),
        }
    }
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "column": self.column, "op": self.op.key(), "a": self.a, "b": self.b })
    }
    pub fn from_json(v: &serde_json::Value) -> Option<Cond> {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        Some(Cond { column: s("column"), op: Op::parse(&s("op"))?, a: s("a"), b: s("b") }).filter(|c| !c.column.is_empty())
    }
}

/// The items of an In list: separated by commas or new lines; 'quoted' or "quoted" items may hold commas.
pub fn parse_list(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut was_quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    if chars.peek() == Some(&q) {
                        cur.push(q);
                        chars.next();
                    } else {
                        quote = None;
                    }
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if (ch == '\'' || ch == '"') && !was_quoted && cur.trim().is_empty() {
                    cur.clear();
                    quote = Some(ch);
                    was_quoted = true;
                } else if ch == ',' || ch == '\n' || ch == '\r' {
                    let item = if was_quoted { cur.clone() } else { cur.trim().to_string() };
                    if was_quoted || !item.is_empty() {
                        out.push(item);
                    }
                    cur.clear();
                    was_quoted = false;
                } else if !(was_quoted && ch.is_whitespace()) {
                    cur.push(ch);
                }
            }
        }
    }
    let item = if was_quoted { cur } else { cur.trim().to_string() };
    if was_quoted || !item.is_empty() {
        out.push(item);
    }
    out
}

/// A list for an In filter from values: items with commas, quotes or outer spaces are "quoted".
pub fn format_list(items: &[String]) -> String {
    items
        .iter()
        .map(|i| if i.is_empty() || i.contains([',', '"', '\'', '\n', '\r']) || i.trim() != i { format!("\"{}\"", i.replace('"', "\"\"")) } else { i.clone() })
        .collect::<Vec<_>>()
        .join(", ")
}

fn numeric(s: &str) -> bool {
    let t = s.trim();
    let l = t.to_ascii_lowercase();
    !t.is_empty() && t.parse::<f64>().is_ok() && !l.contains("nan") && !l.contains("inf")
}

/// A value typed in a filter as a literal of the column: numbers stay numbers in numeric columns, booleans become
/// the dialect's booleans, everything else a quoted string.
fn literal(d: &dyn Dialect, cat: Cat, text: &str) -> String {
    let t = text.trim();
    if cat == Cat::Num && numeric(t) {
        return t.to_string();
    }
    if cat == Cat::Bool {
        if let Some(b) = bool_word(t) {
            return d.lit(&Value::Bool(b));
        }
    }
    // MySQL's booleans are numbers (tinyint(1)): true / false as 1 / 0
    if cat == Cat::Num {
        if let Some(b) = bool_word(t) {
            return if b { "1" } else { "0" }.to_string();
        }
    }
    d.str_lit(text)
}

/// The column as text, for LIKE on a column that is not text (numbers, dates, JSON).
fn as_text(kind: Kind, q: &str, cat: Cat) -> String {
    if cat == Cat::Text {
        return q.to_string();
    }
    match kind.family() {
        Kind::Postgres => format!("CAST({q} AS TEXT)"),
        Kind::Duckdb => format!("CAST({q} AS VARCHAR)"),
        Kind::Mssql => format!("CAST({q} AS NVARCHAR(MAX))"),
        Kind::Clickhouse => format!("toString({q})"),
        _ => q.to_string(),
    }
}

/// `text LIKE pattern` without the wildcards of the value: case-insensitive where the engine has ILIKE.
fn like(d: &dyn Dialect, expr: &str, value: &str, pre: bool, post: bool, negate: bool) -> String {
    let kind = d.kind().family();
    if kind == Kind::Clickhouse {
        let v = d.str_lit(&value.to_lowercase());
        let e = format!("lower({expr})");
        let test = match (pre, post) {
            (true, true) => format!("position({e}, {v}) > 0"),
            (false, true) => format!("startsWith({e}, {v})"),
            (true, false) => format!("endsWith({e}, {v})"),
            _ => format!("{e} = {v}"),
        };
        return if negate { format!("NOT ({test})") } else { test };
    }
    let mut p = String::new();
    if pre {
        p.push('%');
    }
    for ch in value.chars() {
        if ch == '!' || ch == '%' || ch == '_' || (ch == '[' && kind == Kind::Mssql) {
            p.push('!');
        }
        p.push(ch);
    }
    if post {
        p.push('%');
    }
    let op = match (kind, negate) {
        (Kind::Postgres | Kind::Duckdb, false) => "ILIKE",
        (Kind::Postgres | Kind::Duckdb, true) => "NOT ILIKE",
        (_, false) => "LIKE",
        (_, true) => "NOT LIKE",
    };
    format!("{expr} {op} {} ESCAPE '!'", d.str_lit(&p))
}

/// One filter as SQL. cat: what the column holds.
pub fn cond_sql(d: &dyn Dialect, c: &Cond, cat: Cat) -> Res<String> {
    let q = d.q(&common::ident(&c.column, "Column")?);
    let lit = |t: &str| literal(d, cat, t);
    let text = || as_text(d.kind(), &q, cat);
    Ok(match c.op {
        Op::IsNull => format!("{q} IS NULL"),
        Op::NotNull => format!("{q} IS NOT NULL"),
        Op::Eq => format!("{q} = {}", lit(&c.a)),
        // spreadsheet-like: "not equal to x" keeps the empty cells too
        Op::Ne => format!("({q} <> {} OR {q} IS NULL)", lit(&c.a)),
        Op::Lt => format!("{q} < {}", lit(&c.a)),
        Op::Le => format!("{q} <= {}", lit(&c.a)),
        Op::Gt => format!("{q} > {}", lit(&c.a)),
        Op::Ge => format!("{q} >= {}", lit(&c.a)),
        Op::Between => format!("{q} BETWEEN {} AND {}", lit(&c.a), lit(&c.b)),
        Op::In => {
            let items = parse_list(&c.a);
            if items.is_empty() {
                "1 = 0".to_string()
            } else {
                format!("{q} IN ({})", items.iter().map(|i| lit(i)).collect::<Vec<_>>().join(", "))
            }
        }
        Op::Contains => like(d, &text(), &c.a, true, true, false),
        Op::NotContains => format!("({} OR {q} IS NULL)", like(d, &text(), &c.a, true, true, true)),
        Op::StartsWith => like(d, &text(), &c.a, false, true, false),
        Op::EndsWith => like(d, &text(), &c.a, true, false, false),
    })
}

/// All filters combined with AND ("" for none). cat_of: what a column holds (Text when unknown).
pub fn to_sql(d: &dyn Dialect, conds: &[Cond], cat_of: &dyn Fn(&str) -> Cat) -> Res<String> {
    let parts = conds.iter().map(|c| cond_sql(d, c, cat_of(&c.column))).collect::<Res<Vec<_>>>()?;
    Ok(match parts.len() {
        0 => String::new(),
        1 => parts.into_iter().next().unwrap_or_default(),
        _ => parts.iter().map(|p| if p.starts_with('(') && p.ends_with(')') { p.clone() } else { format!("({p})") }).collect::<Vec<_>>().join(" AND "),
    })
}

/// The WHERE text a user typed and the filters, together.
pub fn combine(user: &str, filters: &str) -> String {
    match (user.trim(), filters.trim()) {
        ("", f) => f.to_string(),
        (u, "") => u.to_string(),
        (u, f) => format!("({u}) AND {f}"),
    }
}

// ---------- in memory ----------

/// Numbers compare as numbers, the rest as text without case (ISO dates sort right as text).
pub fn compare_text(a: &str, b: &str, num: bool) -> Ordering {
    if num || (numeric(a) && numeric(b)) {
        if let (Ok(x), Ok(y)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            return x.partial_cmp(&y).unwrap_or(Ordering::Equal);
        }
    }
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn same(v: &str, t: &str, num: bool) -> bool {
    if (num || numeric(v)) && numeric(t) && numeric(v) {
        return compare_text(v, t, true) == Ordering::Equal;
    }
    v == t || v == t.trim()
}

fn bool_word(t: &str) -> Option<bool> {
    match t.trim().to_ascii_lowercase().as_str() {
        "true" | "t" | "yes" | "1" => Some(true),
        "false" | "f" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// Whether a value passes a filter (num: the column is numeric).
pub fn matches(c: &Cond, v: &Value, num: bool) -> bool {
    match c.op {
        Op::IsNull => return v.is_null(),
        Op::NotNull => return !v.is_null(),
        _ => {}
    }
    if v.is_null() {
        return matches!(c.op, Op::Ne | Op::NotContains);
    }
    if let Value::Bool(b) = v {
        if matches!(c.op, Op::Eq | Op::Ne) {
            let eq = bool_word(&c.a) == Some(*b);
            return eq == (c.op == Op::Eq);
        }
    }
    let text = v.full_text();
    let lower = text.to_lowercase();
    let a = c.a.to_lowercase();
    match c.op {
        Op::Eq => same(&text, &c.a, num),
        Op::Ne => !same(&text, &c.a, num),
        Op::Lt => compare_text(&text, &c.a, num) == Ordering::Less,
        Op::Le => compare_text(&text, &c.a, num) != Ordering::Greater,
        Op::Gt => compare_text(&text, &c.a, num) == Ordering::Greater,
        Op::Ge => compare_text(&text, &c.a, num) != Ordering::Less,
        Op::Between => compare_text(&text, &c.a, num) != Ordering::Less && compare_text(&text, &c.b, num) != Ordering::Greater,
        Op::In => parse_list(&c.a).iter().any(|i| same(&text, i, num)),
        Op::Contains => lower.contains(&a),
        Op::NotContains => !lower.contains(&a),
        Op::StartsWith => lower.starts_with(&a),
        Op::EndsWith => lower.ends_with(&a),
        Op::IsNull | Op::NotNull => false,
    }
}

// ---------- sorting ----------

/// The sort after a click on a column header. A plain click sorts on that column alone (ascending, then
/// descending, then not at all); with add (Shift) the column is added as the next key, or flipped / removed.
pub fn toggle_sort(keys: &[(usize, bool)], col: usize, add: bool) -> Vec<(usize, bool)> {
    if add {
        let mut out = keys.to_vec();
        match out.iter().position(|k| k.0 == col) {
            Some(i) if !out[i].1 => out[i].1 = true,
            Some(i) => {
                out.remove(i);
            }
            None => out.push((col, false)),
        }
        return out;
    }
    match keys {
        [(c, false)] if *c == col => vec![(col, true)],
        [(c, true)] if *c == col => Vec::new(),
        _ => vec![(col, false)],
    }
}

// ---------- column layout ----------

/// How a grid shows its columns, by name: the order the user dragged them into, the hidden ones, the pinned
/// (frozen) ones, the widths. Kept per table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColPrefs {
    pub order: Vec<String>,
    pub hidden: Vec<String>,
    pub pinned: Vec<String>,
    pub widths: HashMap<String, f32>,
}

impl ColPrefs {
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.hidden.is_empty() && self.pinned.is_empty() && self.widths.is_empty()
    }
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "order": self.order, "hidden": self.hidden, "pinned": self.pinned, "widths": self.widths })
    }
    pub fn from_json(v: &serde_json::Value) -> ColPrefs {
        let list = |k: &str| v.get(k).and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        let widths = v.get("widths").and_then(|x| x.as_object()).map(|o| o.iter().filter_map(|(k, w)| w.as_f64().map(|w| (k.clone(), w as f32))).collect()).unwrap_or_default();
        ColPrefs { order: list("order"), hidden: list("hidden"), pinned: list("pinned"), widths }
    }

    /// The shown columns in display order (indices into `names`) and how many of them are pinned on the left.
    /// Columns the prefs do not know (new ones) come after the known ones, in their own order.
    pub fn display(&self, names: &[String]) -> (Vec<usize>, usize) {
        let mut order: Vec<usize> = Vec::new();
        for n in &self.order {
            if let Some(i) = names.iter().position(|x| x == n) {
                if !order.contains(&i) {
                    order.push(i);
                }
            }
        }
        for i in 0..names.len() {
            if !order.contains(&i) {
                order.push(i);
            }
        }
        order.retain(|&i| !self.hidden.contains(&names[i]));
        if order.is_empty() {
            // never hide everything
            return ((0..names.len()).collect(), 0);
        }
        let (mut pinned, rest): (Vec<usize>, Vec<usize>) = order.into_iter().partition(|&i| self.pinned.contains(&names[i]));
        let n = pinned.len();
        pinned.extend(rest);
        (pinned, n)
    }
}

/// Moves the item at `from` to `to` (positions in a list).
pub fn move_item<T>(list: &mut Vec<T>, from: usize, to: usize) {
    if from >= list.len() || from == to {
        return;
    }
    let item = list.remove(from);
    let to = to.min(list.len());
    list.insert(to, item);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::sql::sqlcore::dialect::dialect;

    fn cats(c: &str) -> Cat {
        match c {
            "total" | "id" => Cat::Num,
            "paid" => Cat::Bool,
            "at" => Cat::Date,
            _ => Cat::Text,
        }
    }

    #[test]
    fn sql_filter_per_dialect() {
        let pg = dialect(Kind::Postgres);
        let my = dialect(Kind::Mysql);
        let lite = dialect(Kind::Sqlite);
        let ms = dialect(Kind::Mssql);
        let conds = vec![Cond::new("total", Op::Gt, "100"), Cond::new("name", Op::Contains, "50%_o'k")];
        assert_eq!(to_sql(pg, &conds, &cats).unwrap(), "(\"total\" > 100) AND (\"name\" ILIKE '%50!%!_o''k%' ESCAPE '!')");
        assert_eq!(to_sql(my, &conds, &cats).unwrap(), "(`total` > 100) AND (`name` LIKE '%50!%!_o''k%' ESCAPE '!')");
        assert_eq!(cond_sql(lite, &Cond::new("name", Op::StartsWith, "a\\b"), Cat::Text).unwrap(), "\"name\" LIKE 'a\\b%' ESCAPE '!'");
        assert_eq!(cond_sql(my, &Cond::new("name", Op::StartsWith, "a\\b"), Cat::Text).unwrap(), "`name` LIKE 'a\\\\b%' ESCAPE '!'");
        if ms.kind() == Kind::Mssql {
            // SQL Server writes text as N'' (Unicode) literals
            assert_eq!(cond_sql(ms, &Cond::new("name", Op::EndsWith, "[x"), Cat::Text).unwrap(), "[name] LIKE N'%![x' ESCAPE '!'");
        }
        // a number column searched as text
        assert_eq!(cond_sql(pg, &Cond::new("total", Op::Contains, "5"), Cat::Num).unwrap(), "CAST(\"total\" AS TEXT) ILIKE '%5%' ESCAPE '!'");
        assert_eq!(cond_sql(my, &Cond::new("total", Op::Contains, "5"), Cat::Num).unwrap(), "`total` LIKE '%5%' ESCAPE '!'");
        // literals: numbers only in numeric columns, booleans per dialect
        assert_eq!(cond_sql(pg, &Cond::new("name", Op::Eq, "12"), Cat::Text).unwrap(), "\"name\" = '12'");
        assert_eq!(cond_sql(pg, &Cond::new("total", Op::Eq, "x"), Cat::Num).unwrap(), "\"total\" = 'x'");
        assert_eq!(cond_sql(pg, &Cond::new("paid", Op::Eq, "yes"), Cat::Bool).unwrap(), "\"paid\" = TRUE");
        assert_eq!(cond_sql(my, &Cond::new("paid", Op::Eq, "true"), Cat::Bool).unwrap(), "`paid` = 1");
        assert_eq!(cond_sql(pg, &Cond::new("name", Op::Ne, "a"), Cat::Text).unwrap(), "(\"name\" <> 'a' OR \"name\" IS NULL)");
        let between = Cond { column: "at".into(), op: Op::Between, a: "2026-01-01".into(), b: "2026-02-01".into() };
        assert_eq!(cond_sql(pg, &between, Cat::Date).unwrap(), "\"at\" BETWEEN '2026-01-01' AND '2026-02-01'");
        assert_eq!(cond_sql(pg, &Cond::new("id", Op::In, "1, 2,3"), Cat::Num).unwrap(), "\"id\" IN (1, 2, 3)");
        assert_eq!(cond_sql(pg, &Cond::new("name", Op::In, "'a, b', c"), Cat::Text).unwrap(), "\"name\" IN ('a, b', 'c')");
        assert_eq!(cond_sql(pg, &Cond::new("name", Op::In, ""), Cat::Text).unwrap(), "1 = 0");
        assert_eq!(cond_sql(pg, &Cond::new("name", Op::IsNull, ""), Cat::Text).unwrap(), "\"name\" IS NULL");
        assert_eq!(cond_sql(my, &Cond::new("na`me", Op::NotNull, ""), Cat::Text).unwrap(), "`na``me` IS NOT NULL");
        assert_eq!(to_sql(pg, &[], &cats).unwrap(), "");
        assert_eq!(to_sql(pg, &conds[..1], &cats).unwrap(), "\"total\" > 100");
        assert!(cond_sql(pg, &Cond::new("", Op::Eq, "1"), Cat::Text).is_err());
        assert_eq!(combine("a = 1", "\"b\" > 2"), "(a = 1) AND \"b\" > 2");
        assert_eq!(combine(" ", "x"), "x");
        assert_eq!(combine("y", ""), "y");
    }

    #[test]
    fn sql_filter_in_memory() {
        let t = |s: &str| Value::Text(s.into());
        assert!(matches(&Cond::new("x", Op::Eq, "10"), &Value::Int(10), true));
        assert!(matches(&Cond::new("x", Op::Eq, "10.0"), &t("10"), true));
        assert!(!matches(&Cond::new("x", Op::Eq, "ann"), &t("Anna"), false));
        assert!(matches(&Cond::new("x", Op::Contains, "NN"), &t("Anna"), false));
        assert!(matches(&Cond::new("x", Op::StartsWith, "an"), &t("Anna"), false));
        assert!(matches(&Cond::new("x", Op::EndsWith, "NA"), &t("Anna"), false));
        assert!(matches(&Cond::new("x", Op::Gt, "9"), &Value::Int(10), true));
        assert!(!matches(&Cond::new("x", Op::Lt, "9"), &t("10"), false));
        assert!(matches(&Cond::new("x", Op::Lt, "b"), &t("a"), false));
        let between = Cond { column: "x".into(), op: Op::Between, a: "2026-01-01".into(), b: "2026-01-31".into() };
        assert!(matches(&between, &t("2026-01-15"), false));
        assert!(!matches(&between, &t("2026-02-01"), false));
        assert!(matches(&Cond::new("x", Op::In, "1,2,3"), &Value::Int(2), true));
        assert!(!matches(&Cond::new("x", Op::In, "1,2,3"), &Value::Int(4), true));
        assert!(matches(&Cond::new("x", Op::IsNull, ""), &Value::Null, false));
        assert!(!matches(&Cond::new("x", Op::NotNull, ""), &Value::Null, false));
        assert!(matches(&Cond::new("x", Op::Ne, "a"), &Value::Null, false));
        assert!(!matches(&Cond::new("x", Op::Eq, "a"), &Value::Null, false));
        assert!(matches(&Cond::new("x", Op::Eq, "yes"), &Value::Bool(true), false));
        assert!(matches(&Cond::new("x", Op::Ne, "yes"), &Value::Bool(false), false));
        assert!(matches(&Cond::new("x", Op::NotContains, "z"), &t("abc"), false));
        assert_eq!(parse_list("a,\"b,c\", 'd''e' ,\n f"), vec!["a", "b,c", "d'e", "f"]);
        let items: Vec<String> = vec!["x".into(), "a, b".into(), " sp".into(), "q\"t".into(), "it's".into(), String::new()];
        assert_eq!(parse_list(&format_list(&items)), items);
        let c = Cond { column: "n".into(), op: Op::Between, a: "1".into(), b: "x".into() };
        assert_eq!(Cond::from_json(&c.to_json()), Some(c.clone()));
        assert_eq!(c.describe(), "n between 1 and \"x\"");
    }

    #[test]
    fn sql_sort_keys_and_columns() {
        assert_eq!(toggle_sort(&[], 2, false), vec![(2, false)]);
        assert_eq!(toggle_sort(&[(2, false)], 2, false), vec![(2, true)]);
        assert_eq!(toggle_sort(&[(2, true)], 2, false), vec![]);
        assert_eq!(toggle_sort(&[(1, false), (2, true)], 2, false), vec![(2, false)]);
        assert_eq!(toggle_sort(&[(1, false)], 2, true), vec![(1, false), (2, false)]);
        assert_eq!(toggle_sort(&[(1, false), (2, false)], 2, true), vec![(1, false), (2, true)]);
        assert_eq!(toggle_sort(&[(1, false), (2, true)], 2, true), vec![(1, false)]);
        let names: Vec<String> = ["id", "name", "email", "note"].iter().map(|s| s.to_string()).collect();
        let p = ColPrefs { order: vec!["email".into(), "gone".into(), "id".into()], hidden: vec!["note".into()], pinned: vec!["id".into()], ..Default::default() };
        assert_eq!(p.display(&names), (vec![0, 2, 1], 1));
        let all_hidden = ColPrefs { hidden: names.clone(), ..Default::default() };
        assert_eq!(all_hidden.display(&names), (vec![0, 1, 2, 3], 0));
        assert_eq!(ColPrefs::default().display(&names), (vec![0, 1, 2, 3], 0));
        let mut w = ColPrefs::default();
        w.widths.insert("id".into(), 80.0);
        assert_eq!(ColPrefs::from_json(&p.to_json()), p);
        assert_eq!(ColPrefs::from_json(&w.to_json()), w);
        let mut v = vec![1, 2, 3, 4];
        move_item(&mut v, 0, 2);
        assert_eq!(v, vec![2, 3, 1, 4]);
        move_item(&mut v, 3, 0);
        assert_eq!(v, vec![4, 2, 3, 1]);
    }
}
