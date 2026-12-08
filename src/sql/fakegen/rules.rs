//! Per-column rules of the generator beyond the guessed one: a list of values with weights ("list"), a pattern
//! ("regex": a small regular expression turned into text that matches it), a template over the other columns of the
//! row ("template": `{first_name}.{last_name}@example.com`), and the rule of a column as the screens and presets keep
//! it (`ColRule`: kind, settings, share of NULLs, unique, AI). Presets of a table or a whole database are saved in the
//! store ("sqlGenPresets").
use super::super::tasks::{store_delete, store_items, store_put};
use super::super::{records, Res, SqlError, Value};
use super::{ColSpec, Gen, Rng};
use super::locale::Locale;
use serde_json::{json, Value as J};
use std::collections::BTreeMap;

// ---------- a list with weights ----------

/// "red:5|green:3|blue" -> [(red, 5), (green, 3), (blue, 1)]
pub fn parse_weighted(p: &str) -> Result<Vec<(String, f64)>, String> {
    let mut out = Vec::new();
    for part in p.split('|') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // a weight is a number after the last colon ("12:30" stays a value when the part after it is no weight)
        let (v, w) = match part.rsplit_once(':') {
            Some((v, w)) if !v.is_empty() && w.trim().parse::<f64>().is_ok() => (v.trim().to_string(), w.trim().parse::<f64>().unwrap_or(1.0)),
            _ => (part.to_string(), 1.0),
        };
        if !(w >= 0.0 && w.is_finite()) {
            return Err(format!("The weight of {v} is not a number of 0 or more."));
        }
        out.push((v, w));
    }
    if out.is_empty() {
        return Err("List the values: red:5|green:3|blue (the number after : is the weight, 1 when left out)".into());
    }
    if out.iter().all(|(_, w)| *w == 0.0) {
        return Err("At least one value needs a weight above 0.".into());
    }
    Ok(out)
}

pub fn weighted_text(v: &[(String, f64)]) -> String {
    v.iter().map(|(s, w)| if *w == 1.0 { s.clone() } else { format!("{s}:{}", super::super::float_text(*w)) }).collect::<Vec<_>>().join("|")
}

pub fn pick_weighted<'a>(rng: &mut Rng, v: &'a [(String, f64)]) -> &'a str {
    let total: f64 = v.iter().map(|(_, w)| w).sum();
    let mut x = rng.float() * total;
    for (s, w) in v {
        if x < *w {
            return s;
        }
        x -= w;
    }
    v.iter().rev().find(|(_, w)| *w > 0.0).map(|(s, _)| s.as_str()).unwrap_or("")
}

// ---------- a pattern ----------

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Lit(char),
    Class(Vec<char>),
    /// alternatives, each a sequence
    Group(Vec<Vec<Node>>),
    Repeat(Box<Node>, u32, u32),
}

/// A small regular expression that makes text: literals, `.`, classes `[a-z0-9_-]` (and `[^…]`), `\d \w \s` (and
/// their capitals), groups `( … | … )`, quantifiers `? * + {n} {n,} {n,m}`; anchors are ignored. Unbounded
/// repeats stop at 8 more than their minimum.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern(Vec<Vec<Node>>);

const PRINTABLE: std::ops::RangeInclusive<u8> = 32..=126;

fn digits() -> Vec<char> {
    ('0'..='9').collect()
}
fn word() -> Vec<char> {
    ('a'..='z').chain('A'..='Z').chain('0'..='9').chain(['_']).collect()
}
fn not(set: &[char]) -> Vec<char> {
    PRINTABLE.map(|b| b as char).filter(|c| !set.contains(c)).collect()
}

struct P<'a> {
    s: &'a [char],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.i += 1;
        c
    }
    fn alt(&mut self, depth: usize) -> Result<Vec<Vec<Node>>, String> {
        if depth > 20 {
            return Err("The pattern nests too deep.".into());
        }
        let mut alts = vec![Vec::new()];
        while let Some(c) = self.peek() {
            match c {
                '|' => {
                    self.i += 1;
                    alts.push(Vec::new());
                }
                ')' => break,
                _ => {
                    let atom = self.atom(depth)?;
                    let Some(atom) = atom else { continue };
                    let node = self.quant(atom)?;
                    alts.last_mut().unwrap().push(node);
                }
            }
        }
        Ok(alts)
    }
    fn escape(&mut self) -> Result<Vec<char>, String> {
        let c = self.next().ok_or("The pattern ends with a \\.")?;
        Ok(match c {
            'd' => digits(),
            'D' => not(&digits()),
            'w' => word(),
            'W' => not(&word()),
            's' => vec![' '],
            'S' => not(&[' ']),
            'n' => vec!['\n'],
            't' => vec!['\t'],
            c => vec![c],
        })
    }
    fn class(&mut self) -> Result<Node, String> {
        let negate = self.peek() == Some('^');
        if negate {
            self.i += 1;
        }
        let mut set: Vec<char> = Vec::new();
        let mut first = true;
        loop {
            let c = self.next().ok_or("A [ of the pattern is not closed.")?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let items = if c == '\\' { self.escape()? } else { vec![c] };
            if items.len() == 1 && self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|n| *n != ']') {
                self.i += 1;
                let hi = match self.next() {
                    Some('\\') => *self.escape()?.first().unwrap_or(&items[0]),
                    Some(h) => h,
                    None => return Err("A [ of the pattern is not closed.".into()),
                };
                if hi < items[0] {
                    return Err(format!("The range {}-{hi} goes backwards.", items[0]));
                }
                set.extend(items[0]..=hi);
            } else {
                set.extend(items);
            }
        }
        set.sort_unstable();
        set.dedup();
        let set = if negate { not(&set) } else { set };
        if set.is_empty() {
            return Err("A class of the pattern matches nothing.".into());
        }
        Ok(Node::Class(set))
    }
    fn atom(&mut self, depth: usize) -> Result<Option<Node>, String> {
        let c = self.next().unwrap_or('\0');
        Ok(Some(match c {
            '(' => {
                if self.peek() == Some('?') {
                    // (?: …) and the like: the group
                    self.i += 1;
                    self.next();
                }
                let alts = self.alt(depth + 1)?;
                if self.next() != Some(')') {
                    return Err("A ( of the pattern is not closed.".into());
                }
                Node::Group(alts)
            }
            '[' => self.class()?,
            '.' => Node::Class(('a'..='z').chain('0'..='9').collect()),
            '\\' => {
                let set = self.escape()?;
                if set.len() == 1 {
                    Node::Lit(set[0])
                } else {
                    Node::Class(set)
                }
            }
            '^' | '$' => return Ok(None),
            '*' | '+' | '?' => return Err(format!("Nothing to repeat before {c}.")),
            c => Node::Lit(c),
        }))
    }
    fn quant(&mut self, atom: Node) -> Result<Node, String> {
        let (lo, hi) = match self.peek() {
            Some('*') => (0, 8),
            Some('+') => (1, 9),
            Some('?') => (0, 1),
            Some('{') => {
                let rest: String = self.s[self.i + 1..].iter().take_while(|c| **c != '}').collect();
                let closed = self.s.get(self.i + 1 + rest.chars().count()) == Some(&'}');
                let parsed = if !closed {
                    None
                } else if let Some((a, b)) = rest.split_once(',') {
                    let a: Option<u32> = a.trim().parse().ok();
                    let b: Option<u32> = if b.trim().is_empty() { a.map(|a| a + 8) } else { b.trim().parse().ok() };
                    a.zip(b)
                } else {
                    rest.trim().parse::<u32>().ok().map(|n| (n, n))
                };
                match parsed {
                    Some((a, b)) => {
                        if a > b {
                            return Err(format!("{{{rest}}}: the smaller number comes first."));
                        }
                        if b > 1000 {
                            return Err("A repeat of the pattern goes up to 1000.".into());
                        }
                        self.i += rest.chars().count() + 1;
                        (a, b)
                    }
                    None => return Ok(atom), // a { that is no quantifier is the next literal
                }
            }
            _ => return Ok(atom),
        };
        self.i += 1;
        if self.peek() == Some('?') {
            self.i += 1; // lazy: the same here
        }
        Ok(Node::Repeat(Box::new(atom), lo, hi))
    }
}

pub fn parse_pattern(s: &str) -> Result<Pattern, String> {
    if s.trim().is_empty() {
        return Err("Write a pattern, e.g. [A-Z]{3}-\\d{4}".into());
    }
    let chars: Vec<char> = s.chars().collect();
    let mut p = P { s: &chars, i: 0 };
    let alts = p.alt(0)?;
    if p.i < chars.len() {
        return Err("A ) of the pattern has no (.".into());
    }
    Ok(Pattern(alts))
}

fn gen_node(n: &Node, rng: &mut Rng, out: &mut String) {
    match n {
        Node::Lit(c) => out.push(*c),
        Node::Class(set) => out.push(*rng.pick(set)),
        Node::Group(alts) => {
            for x in rng.pick(alts).clone().iter() {
                gen_node(x, rng, out);
            }
        }
        Node::Repeat(x, lo, hi) => {
            for _ in 0..rng.range(*lo as i64, *hi as i64) {
                gen_node(x, rng, out);
            }
        }
    }
}

impl Pattern {
    pub fn gen(&self, rng: &mut Rng) -> String {
        let mut out = String::new();
        let alt = rng.pick(&self.0).clone();
        for n in &alt {
            gen_node(n, rng, &mut out);
        }
        out
    }
}

// ---------- a template ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Lit(String),
    /// a column of the row, with filters (lower, upper, ascii, slug, initial)
    Col(String, Vec<String>),
    /// the number of the row (1, 2, …)
    Row,
}

pub const FILTERS: &[&str] = &["lower", "upper", "ascii", "slug", "initial", "digits"];

/// `{first_name|lower}.{last_name|lower|ascii}{#}@example.com`: {{ and }} are braces.
pub fn parse_template(s: &str) -> Result<Vec<Part>, String> {
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' if it.peek() == Some(&'{') => {
                it.next();
                lit.push('{');
            }
            '}' if it.peek() == Some(&'}') => {
                it.next();
                lit.push('}');
            }
            '{' => {
                let mut inner = String::new();
                let mut closed = false;
                for c in it.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    inner.push(c);
                }
                if !closed {
                    return Err("A { of the template is not closed (write {{ for a brace).".into());
                }
                if !lit.is_empty() {
                    out.push(Part::Lit(std::mem::take(&mut lit)));
                }
                let mut bits = inner.split('|').map(|b| b.trim().to_string());
                let name = bits.next().unwrap_or_default();
                if name.is_empty() {
                    return Err("{} names no column.".into());
                }
                let filters: Vec<String> = bits.collect();
                if let Some(f) = filters.iter().find(|f| !FILTERS.contains(&f.as_str())) {
                    return Err(format!("Unknown filter |{f} (there are: {}).", FILTERS.join(", ")));
                }
                out.push(if name == "#" { Part::Row } else { Part::Col(name, filters) });
            }
            '}' => return Err("A } of the template has no { (write }} for a brace).".into()),
            c => lit.push(c),
        }
    }
    if !lit.is_empty() {
        out.push(Part::Lit(lit));
    }
    Ok(out)
}

/// The columns a template uses.
pub fn template_columns(parts: &[Part]) -> Vec<String> {
    parts.iter().filter_map(|p| if let Part::Col(n, _) = p { Some(n.clone()) } else { None }).collect()
}

/// ä -> a, ß -> ss … (enough for names), other non-ASCII dropped.
pub fn ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => out.push('A'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'È' | 'É' | 'Ê' | 'Ë' => out.push('E'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => out.push('O'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'Ù' | 'Ú' | 'Û' | 'Ü' => out.push('U'),
            'ñ' => out.push('n'),
            'ç' => out.push('c'),
            'ß' => out.push_str("ss"),
            c if c.is_ascii() => out.push(c),
            _ => {}
        }
    }
    out
}

fn filter(v: String, f: &str) -> String {
    match f {
        "lower" => v.to_lowercase(),
        "upper" => v.to_uppercase(),
        "ascii" => ascii(&v),
        "slug" => {
            let a = ascii(&v).to_lowercase();
            let mut out = String::new();
            for c in a.chars() {
                if c.is_ascii_alphanumeric() {
                    out.push(c);
                } else if !out.ends_with('-') && !out.is_empty() {
                    out.push('-');
                }
            }
            out.trim_end_matches('-').to_string()
        }
        "initial" => v.chars().next().map(|c| c.to_string()).unwrap_or_default(),
        "digits" => v.chars().filter(|c| c.is_ascii_digit()).collect(),
        _ => v,
    }
}

/// The text of a template: `value(column)` gives a column's text of this row ("" for NULL).
pub fn render(parts: &[Part], value: &dyn Fn(&str) -> String, row: u64) -> String {
    let mut out = String::new();
    for p in parts {
        match p {
            Part::Lit(s) => out.push_str(s),
            Part::Row => out.push_str(&row.to_string()),
            Part::Col(n, fs) => out.push_str(&fs.iter().fold(value(n), |v, f| filter(v, f))),
        }
    }
    out
}

// ---------- the rule of a column ----------

/// What the screen (or a preset, or the API) says about a column. An empty kind keeps the guessed generator.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColRule {
    pub name: String,
    pub kind: String,
    pub params: String,
    /// 0..1; None keeps the guessed share
    pub nulls: Option<f64>,
    pub unique: bool,
    /// filled by the AI provider (the generator stays the fallback)
    pub ai: bool,
}

impl ColRule {
    pub fn to_json(&self) -> J {
        json!({ "name": self.name, "kind": self.kind, "params": self.params, "nulls": self.nulls, "unique": self.unique, "ai": self.ai })
    }
    pub fn from_json(v: &J) -> ColRule {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        ColRule { name: s("name"), kind: s("kind"), params: s("params"), nulls: v["nulls"].as_f64().map(|n| if n > 1.0 { n / 100.0 } else { n }.clamp(0.0, 1.0)), unique: v["unique"].as_bool().unwrap_or(false), ai: v["ai"].as_bool().unwrap_or(false) }
    }
    pub fn list_json(rules: &[ColRule]) -> J {
        J::Array(rules.iter().map(|r| r.to_json()).collect())
    }
    pub fn list_from(v: &J) -> Vec<ColRule> {
        v.as_array().map(|a| a.iter().map(ColRule::from_json).filter(|r| !r.name.is_empty()).collect()).unwrap_or_default()
    }
}

/// Puts the rules over a table's guessed columns: generators, NULL shares, unique groups of one column. Checks
/// that templates name columns of the table and that NOT NULL columns get no NULL generator.
pub fn apply(cols: &mut [ColSpec], unique: &mut Vec<Vec<String>>, rules: &[ColRule]) -> Result<(), String> {
    let names: Vec<String> = cols.iter().map(|c| c.name.clone()).collect();
    for r in rules {
        let Some(col) = cols.iter_mut().find(|c| c.name == r.name) else { continue };
        if !r.kind.is_empty() && (r.kind != col.gen.kind() || r.params != col.gen.params()) {
            let pick: Vec<Value> = if let Gen::Pick(v) = &col.gen { v.clone() } else { Vec::new() };
            col.gen = Gen::parse(&r.kind, &r.params, &pick).map_err(|e| format!("{}: {e}", col.name))?;
        }
        if let Gen::Template(t) = &col.gen {
            let parts = parse_template(t).map_err(|e| format!("{}: {e}", col.name))?;
            if let Some(bad) = template_columns(&parts).into_iter().find(|n| !names.contains(n)) {
                return Err(format!("{}: the template names {bad}, which is not a column of this table.", col.name));
            }
        }
        if let Some(n) = r.nulls {
            // 25 is 25 %
            let n = if n > 1.0 { n / 100.0 } else { n };
            col.nulls = if col.nullable { n.clamp(0.0, 1.0) } else { 0.0 };
        }
        if !col.nullable && col.gen == Gen::Null {
            return Err(format!("{} cannot be NULL.", col.name));
        }
        if r.unique && !unique.iter().any(|g| g.len() == 1 && g[0] == r.name) {
            unique.push(vec![r.name.clone()]);
        }
    }
    Ok(())
}

/// The rules that say what the columns are now (to show, or to save as a preset).
pub fn rules_of(cols: &[ColSpec], unique: &[Vec<String>]) -> Vec<ColRule> {
    cols.iter()
        .map(|c| ColRule { name: c.name.clone(), kind: c.gen.kind().to_string(), params: if matches!(c.gen, Gen::Pick(_)) { String::new() } else { c.gen.params() }, nulls: Some(c.nulls), unique: unique.iter().any(|g| g.len() == 1 && g[0] == c.name), ai: false })
        .collect()
}

// ---------- presets ----------

pub const PRESETS: &str = "sqlGenPresets";

/// Saved rules: of one table ("table": its rules can go onto any table with those columns) or of a whole database
/// ("database": every table's rules and rows, the locale).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    /// table | database
    pub scope: String,
    /// the table it was made from (scope "table")
    pub table: String,
    pub locale: Locale,
    /// rows per table (scope "database"; "*": the default for all)
    pub rows: BTreeMap<String, u64>,
    pub tables: BTreeMap<String, Vec<ColRule>>,
    /// tables whose text columns the AI fills
    pub ai: BTreeMap<String, bool>,
    pub at: i64,
}

impl Preset {
    pub fn to_json(&self) -> J {
        json!({
            "id": self.id, "name": self.name, "scope": self.scope, "table": self.table, "locale": self.locale.as_str(), "rows": self.rows, "at": self.at,
            "tables": self.tables.iter().map(|(k, v)| (k.clone(), ColRule::list_json(v))).collect::<serde_json::Map<_, _>>(),
            "ai": self.ai,
        })
    }
    pub fn from_json(v: &J) -> Preset {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Preset {
            id: s("id"),
            name: s("name"),
            scope: if s("scope") == "table" { "table".into() } else { "database".into() },
            table: s("table"),
            locale: Locale::parse(&s("locale")),
            rows: v["rows"].as_object().map(|o| o.iter().filter_map(|(k, n)| n.as_u64().map(|n| (k.clone(), n))).collect()).unwrap_or_default(),
            tables: v["tables"].as_object().map(|o| o.iter().map(|(k, r)| (k.clone(), ColRule::list_from(r))).collect()).unwrap_or_default(),
            ai: v["ai"].as_object().map(|o| o.iter().filter_map(|(k, b)| b.as_bool().map(|b| (k.clone(), b))).collect()).unwrap_or_default(),
            at: v["at"].as_i64().unwrap_or(0),
        }
    }
    /// The rules for `table`: its own, or (a table preset) the preset's one table's.
    pub fn rules_for(&self, table: &str) -> Option<&Vec<ColRule>> {
        self.tables.get(table).or_else(|| if self.scope == "table" { self.tables.values().next() } else { None })
    }
}

pub fn presets(scope: Option<&str>) -> Vec<Preset> {
    let mut v: Vec<Preset> = store_items(PRESETS).iter().map(Preset::from_json).filter(|p| scope.is_none_or(|s| p.scope == s)).collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

/// Saves a preset (a new id when it has none; a preset of the same name and scope is replaced). Returns its id.
pub fn save_preset(p: &Preset) -> Res<String> {
    if p.name.trim().is_empty() {
        return Err(SqlError::bad("Give the preset a name."));
    }
    if p.tables.is_empty() {
        return Err(SqlError::bad("The preset has no table rules."));
    }
    let mut p = p.clone();
    if p.id.is_empty() {
        p.id = presets(Some(&p.scope)).into_iter().find(|o| o.name.trim().eq_ignore_ascii_case(p.name.trim())).map(|o| o.id).unwrap_or_else(records::uuid);
    }
    p.at = records::now_ms();
    store_put(PRESETS, &p.id, &p.to_json());
    Ok(p.id)
}

pub fn delete_preset(id: &str) {
    store_delete(PRESETS, id);
}

#[cfg(test)]
mod tests {
    use super::super::super::ColumnInfo;
    use super::*;

    #[test]
    fn sql_gen_rules_weighted_and_patterns() {
        let w = parse_weighted("red:5|green:3|blue| 12:30 ").unwrap();
        assert_eq!(w, vec![("red".into(), 5.0), ("green".into(), 3.0), ("blue".into(), 1.0), ("12".into(), 30.0)]);
        assert_eq!(parse_weighted(&weighted_text(&w)).unwrap(), w);
        assert!(parse_weighted("").is_err());
        assert!(parse_weighted("a:0|b:0").is_err());
        assert_eq!(parse_weighted("10:30:x").unwrap(), vec![("10:30:x".into(), 1.0)]);
        let mut r = Rng::new(1);
        let w = parse_weighted("a:9|b:1|c:0").unwrap();
        let mut n = [0; 3];
        for _ in 0..10_000 {
            let got = pick_weighted(&mut r, &w);
            n[["a", "b", "c"].iter().position(|x| *x == got).unwrap()] += 1;
        }
        assert!(n[0] > 8500 && n[1] > 600 && n[2] == 0, "{n:?}");

        let re = regex::Regex::new(r"^([A-Z]{3}-\d{4}|X[a-c_]+)(\.[0-9a-f]{2,4})?$").unwrap();
        let p = parse_pattern(r"^([A-Z]{3}-\d{4}|X[a-c_]+)(\.[0-9a-f]{2,4})?$").unwrap();
        for _ in 0..2000 {
            let s = p.gen(&mut r);
            assert!(re.is_match(&s), "{s}");
        }
        for (pat, check) in [(r"[^a-z]{5}", r"^[^a-z]{5}$"), (r"\w+@\w+\.com", r"^\w+@\w+\.com$"), (r"(?:ab|cd){2,}", r"^(?:ab|cd){2,10}$"), (r"a{2}b{0,1}c*", r"^aab?c{0,8}$"), (r"[\d-]{3}x{", r"^[\d-]{3}x\{$"), (r"ID-\d{6}", r"^ID-\d{6}$")] {
            let p = parse_pattern(pat).unwrap();
            let re = regex::Regex::new(check).unwrap();
            for _ in 0..300 {
                let s = p.gen(&mut r);
                assert!(re.is_match(&s), "{pat}: {s}");
            }
        }
        for bad in ["", "(ab", "ab)", "[a-", "*a", "a{3,1}", "[z-a]", "a{1,5000}", "\\"] {
            assert!(parse_pattern(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sql_gen_rules_templates() {
        let t = parse_template("{first_name|lower}.{last_name|lower|ascii}{#}@example.com {{x}}").unwrap();
        assert_eq!(template_columns(&t), vec!["first_name".to_string(), "last_name".to_string()]);
        let v = |n: &str| match n {
            "first_name" => "Ánna".to_string(),
            "last_name" => "Müller Ståhl".to_string(),
            _ => String::new(),
        };
        assert_eq!(render(&t, &v, 7), "ánna.muller ståhl7@example.com {x}".replace("ståhl", "stahl"));
        let t = parse_template("{last_name|slug}-{first_name|initial|upper}").unwrap();
        assert_eq!(render(&t, &v, 1), "muller-stahl-Á");
        for bad in ["{a", "a}", "{}", "{a|shout}"] {
            assert!(parse_template(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sql_gen_rules_apply_and_json() {
        let c = |n: &str, t: &str, nullable: bool| ColSpec::new(&ColumnInfo { name: n.into(), type_: t.into(), nullable, ..Default::default() }, Gen::Lorem { words: 3 });
        let mut cols = vec![c("first_name", "text", false), c("last_name", "text", false), c("email", "varchar(80)", true), c("code", "text", true), c("tier", "text", false)];
        let mut unique = vec![];
        let rules = vec![
            ColRule { name: "email".into(), kind: "template".into(), params: "{first_name|lower}.{last_name|lower}@example.com".into(), nulls: Some(0.0), unique: true, ai: false },
            ColRule { name: "code".into(), kind: "regex".into(), params: "[A-Z]{2}\\d{3}".into(), nulls: Some(25.0), ..Default::default() },
            ColRule { name: "tier".into(), kind: "list".into(), params: "gold:1|silver:3".into(), ..Default::default() },
            ColRule { name: "nope".into(), kind: "email".into(), ..Default::default() },
        ];
        apply(&mut cols, &mut unique, &rules).unwrap();
        assert!(matches!(cols[2].gen, Gen::Template(_)));
        assert_eq!(cols[3].gen, Gen::Regex("[A-Z]{2}\\d{3}".into()));
        assert_eq!(cols[3].nulls, 0.25, "25 means 25 %");
        assert_eq!(cols[4].gen, Gen::Weighted(vec![("gold".into(), 1.0), ("silver".into(), 3.0)]));
        assert_eq!(unique, vec![vec!["email".to_string()]]);
        // a template over a column that is not there, a NULL into NOT NULL, a bad pattern
        assert!(apply(&mut cols.clone(), &mut vec![], &[ColRule { name: "email".into(), kind: "template".into(), params: "{nick}".into(), ..Default::default() }]).unwrap_err().contains("nick"));
        assert!(apply(&mut cols.clone(), &mut vec![], &[ColRule { name: "tier".into(), kind: "null".into(), ..Default::default() }]).is_err());
        assert!(apply(&mut cols.clone(), &mut vec![], &[ColRule { name: "code".into(), kind: "regex".into(), params: "(x".into(), ..Default::default() }]).is_err());
        // rules -> json -> rules, and the rules of the columns as they are
        let back = ColRule::list_from(&ColRule::list_json(&rules));
        assert_eq!(back.len(), 4);
        assert_eq!(back[1].nulls, Some(0.25));
        let now = rules_of(&cols, &unique);
        assert!(now[2].unique && now[2].kind == "template");
        let p = Preset { id: "p".into(), name: "Shop".into(), scope: "database".into(), locale: Locale::Id, rows: [("*".to_string(), 50u64), ("orders".to_string(), 500)].into_iter().collect(), tables: [("users".to_string(), rules.clone())].into_iter().collect(), ai: [("products".to_string(), true)].into_iter().collect(), ..Default::default() };
        assert_eq!(Preset::from_json(&p.to_json()), rules_ok(&p));
        assert!(p.rules_for("users").is_some() && p.rules_for("x").is_none());
        let tp = Preset { scope: "table".into(), ..p.clone() };
        assert!(tp.rules_for("customers").is_some(), "a table preset goes onto any table");
    }

    fn rules_ok(p: &Preset) -> Preset {
        let mut q = p.clone();
        for r in q.tables.values_mut() {
            for x in r.iter_mut() {
                x.nulls = x.nulls.map(|n| if n > 1.0 { n / 100.0 } else { n });
            }
        }
        q
    }
}
