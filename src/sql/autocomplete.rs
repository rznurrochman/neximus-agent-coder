//! Schema-aware autocomplete for the SQL editor, without any UI: what the statement at the cursor is about (its
//! tables and their aliases, CTE names, subquery aliases), what is expected there (a table, a column, anything),
//! and the proposals in the order they are shown (columns of the tables in scope first, then tables, functions and
//! keywords of the dialect). Also what a name under the pointer stands for (hover, Ctrl+click).
use super::Kind;
use std::collections::HashSet;

// ---------- the schema the editor knows ----------

/// A table (or view) and its columns; `types` runs parallel to `columns` ("" when not known yet).
#[derive(Debug, Clone, Default)]
pub struct TableDef {
    pub schema: String,
    pub name: String,
    pub columns: Vec<String>,
    pub types: Vec<String>,
}

impl TableDef {
    pub fn type_of(&self, column: &str) -> &str {
        self.columns.iter().position(|c| c.eq_ignore_ascii_case(column)).and_then(|i| self.types.get(i)).map(|s| s.as_str()).unwrap_or("")
    }
    pub fn has_column(&self, column: &str) -> bool {
        self.columns.iter().any(|c| c.eq_ignore_ascii_case(column))
    }
}

/// The tables of the database the editor works in.
#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub tables: Vec<TableDef>,
    /// the schema whose names need no prefix (public, dbo, main); "" when the database has no schemas
    pub default_schema: String,
}

impl Schema {
    /// The table a written name stands for: in the schema when one is written, else the default schema, else any.
    pub fn find(&self, schema: Option<&str>, name: &str) -> Option<&TableDef> {
        let named = |t: &&TableDef| t.name.eq_ignore_ascii_case(name);
        match schema {
            Some(s) => self.tables.iter().filter(named).find(|t| t.schema.eq_ignore_ascii_case(s)),
            None => self.tables.iter().filter(named).find(|t| t.schema.is_empty() || t.schema.eq_ignore_ascii_case(&self.default_schema)).or_else(|| self.tables.iter().find(named)),
        }
    }
    fn schemas(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in &self.tables {
            if !t.schema.is_empty() && !out.iter().any(|s| s.eq_ignore_ascii_case(&t.schema)) {
                out.push(t.schema.clone());
            }
        }
        out
    }
}

// ---------- tokens ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tk {
    Word,
    /// "name", `name`, [name]
    Quoted,
    Str,
    Num,
    Comment,
    Punct,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Tk,
    pub text: String,
    pub start: usize,
    pub end: usize,
    /// a string or a comment that is not closed
    pub open: bool,
}

impl Token {
    /// The name the token stands for, quotes removed.
    pub fn ident(&self) -> String {
        match self.kind {
            Tk::Quoted => unquote(&self.text),
            _ => self.text.clone(),
        }
    }
    fn is(&self, word: &str) -> bool {
        self.kind == Tk::Word && self.text.eq_ignore_ascii_case(word)
    }
    fn is_name(&self) -> bool {
        matches!(self.kind, Tk::Word | Tk::Quoted)
    }
    fn punct(&self, c: &str) -> bool {
        self.kind == Tk::Punct && self.text == c
    }
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2 {
        let (o, c) = (b[0], b[b.len() - 1]);
        if (o == b'"' && c == b'"') || (o == b'`' && c == b'`') {
            let q = o as char;
            return s[1..s.len() - 1].replace(&format!("{q}{q}"), &q.to_string());
        }
        if o == b'[' && c == b']' {
            return s[1..s.len() - 1].replace("]]", "]");
        }
    }
    s.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']').to_string()
}

fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The tokens of a text; comments are kept (as Tk::Comment) so the cursor can be found inside one.
pub fn lex(text: &str, kind: Kind) -> Vec<Token> {
    let fam = kind.family();
    let b: Vec<(usize, char)> = text.char_indices().collect();
    let n = b.len();
    let end_of = |i: usize| if i < n { b[i].0 } else { text.len() };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let (start, c) = b[i];
        let next = if i + 1 < n { b[i + 1].1 } else { '\0' };
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let push = |out: &mut Vec<Token>, kind: Tk, j: usize, open: bool| out.push(Token { kind, text: text[start..end_of(j)].to_string(), start, end: end_of(j), open });
        if (c == '-' && next == '-') || (c == '#' && fam == Kind::Mysql) {
            let mut j = i;
            while j < n && b[j].1 != '\n' {
                j += 1;
            }
            push(&mut out, Tk::Comment, j, j >= n);
            i = j;
            continue;
        }
        if c == '/' && next == '*' {
            let mut j = i + 2;
            let mut closed = false;
            while j < n {
                if b[j].1 == '*' && j + 1 < n && b[j + 1].1 == '/' {
                    j += 2;
                    closed = true;
                    break;
                }
                j += 1;
            }
            push(&mut out, Tk::Comment, j, !closed);
            i = j;
            continue;
        }
        if c == '\'' {
            let mut j = i + 1;
            let mut closed = false;
            while j < n {
                let ch = b[j].1;
                if ch == '\\' && fam == Kind::Mysql {
                    j += 2;
                    continue;
                }
                if ch == '\'' {
                    if j + 1 < n && b[j + 1].1 == '\'' {
                        j += 2;
                        continue;
                    }
                    j += 1;
                    closed = true;
                    break;
                }
                j += 1;
            }
            let j = j.min(n);
            push(&mut out, Tk::Str, j, !closed);
            i = j;
            continue;
        }
        if c == '$' && matches!(fam, Kind::Postgres | Kind::Duckdb) && (next == '$' || is_word_start(next)) {
            // $tag$ ... $tag$
            let mut j = i + 1;
            while j < n && b[j].1 != '$' && is_word_char(b[j].1) {
                j += 1;
            }
            if j < n && b[j].1 == '$' {
                let tag = &text[start..end_of(j + 1)];
                let body = end_of(j + 1);
                let (stop, closed) = match text[body..].find(tag) {
                    Some(p) => (body + p + tag.len(), true),
                    None => (text.len(), false),
                };
                out.push(Token { kind: Tk::Str, text: text[start..stop].to_string(), start, end: stop, open: !closed });
                while i < n && b[i].0 < stop {
                    i += 1;
                }
                continue;
            }
        }
        if c == '"' || c == '`' || (c == '[' && matches!(fam, Kind::Mssql | Kind::Sqlite)) {
            let close = if c == '[' { ']' } else { c };
            let mut j = i + 1;
            let mut closed = false;
            while j < n {
                if b[j].1 == close {
                    if close != ']' && j + 1 < n && b[j + 1].1 == close {
                        j += 2;
                        continue;
                    }
                    j += 1;
                    closed = true;
                    break;
                }
                j += 1;
            }
            let j = j.min(n);
            push(&mut out, Tk::Quoted, j, !closed);
            i = j;
            continue;
        }
        if c.is_ascii_digit() {
            let mut j = i;
            while j < n && (b[j].1.is_ascii_alphanumeric() || b[j].1 == '.' || b[j].1 == '_') {
                j += 1;
            }
            push(&mut out, Tk::Num, j, false);
            i = j;
            continue;
        }
        if is_word_start(c) || (c == '@' && fam == Kind::Mssql) {
            let mut j = i + 1;
            while j < n && is_word_char(b[j].1) {
                j += 1;
            }
            push(&mut out, Tk::Word, j, false);
            i = j;
            continue;
        }
        if c == ':' && next == ':' {
            push(&mut out, Tk::Punct, i + 2, false);
            i += 2;
            continue;
        }
        push(&mut out, Tk::Punct, i + 1, false);
        i += 1;
    }
    out
}

// ---------- the statement at the cursor ----------

/// A table the statement reads or writes: `FROM shop.orders AS o`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
}

/// A name the statement makes itself: a CTE (`WITH totals AS (...)`) or a subquery alias (`(...) t`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Derived {
    pub name: String,
    pub columns: Vec<String>,
    pub cte: bool,
}

/// What is expected at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// nothing: inside a string or a comment
    Nothing,
    /// the first word of a statement
    Statement,
    Table,
    Column,
    Any,
}

#[derive(Debug, Clone)]
pub struct Context {
    /// the word being typed (before the cursor)
    pub prefix: String,
    /// `alias.` or `schema.` before the word (the names, without quotes)
    pub qualifier: Vec<String>,
    pub expect: Expect,
    pub tables: Vec<TableRef>,
    pub derived: Vec<Derived>,
}

impl Context {
    /// The table an alias or a table name of the statement stands for.
    pub fn resolve(&self, name: &str) -> Option<&TableRef> {
        self.tables
            .iter()
            .find(|t| t.alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(name)))
            .or_else(|| self.tables.iter().find(|t| t.alias.is_none() && t.name.eq_ignore_ascii_case(name)))
            .or_else(|| self.tables.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
    }
    pub fn derived(&self, name: &str) -> Option<&Derived> {
        self.derived.iter().find(|d| d.name.eq_ignore_ascii_case(name))
    }
}

/// Words that end a table reference (they cannot be its alias).
const STOP: &[&str] = &[
    "where",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "on",
    "using",
    "group",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "intersect",
    "except",
    "window",
    "set",
    "values",
    "select",
    "from",
    "returning",
    "fetch",
    "for",
    "lateral",
    "straight_join",
    "into",
    "as",
    "with",
    "when",
    "then",
    "else",
    "end",
    "and",
    "or",
    "not",
    "default",
    "partition",
    "qualify",
    "sample",
    "final",
    "prewhere",
    "format",
    "settings",
    "top",
    "output",
    "option",
    "pivot",
    "unpivot",
    "apply",
    "do",
    "update",
    "delete",
    "insert",
    "tablesample",
    "use",
    "force",
    "ignore",
    "index",
    "key",
    "by",
    "asc",
    "desc",
    "go",
    "begin",
    "commit",
    "rollback",
    "is",
    "in",
    "like",
    "between",
    "exists",
    "case",
    "array",
    "global",
    "any",
    "all",
    "asof",
    "positional",
    "semi",
    "anti",
];

fn is_stop(t: &Token) -> bool {
    t.kind == Tk::Word && STOP.iter().any(|w| t.text.eq_ignore_ascii_case(w))
}

/// The tokens of the statement around `offset` (split at `;` outside strings), comments left out.
fn statement_tokens(all: &[Token], offset: usize) -> Vec<Token> {
    let mut start = 0;
    let mut end = all.len();
    for (i, t) in all.iter().enumerate() {
        if t.punct(";") {
            if t.end <= offset {
                start = i + 1;
            } else {
                end = i;
                break;
            }
        }
    }
    all[start..end].iter().filter(|t| t.kind != Tk::Comment).cloned().collect()
}

/// The index of the `)` that closes the `(` at `open` (the end when it is not closed).
fn closing(toks: &[Token], open: usize) -> usize {
    let mut depth = 0i32;
    for (i, t) in toks.iter().enumerate().skip(open) {
        if t.punct("(") {
            depth += 1;
        } else if t.punct(")") {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    toks.len()
}

fn names_in(toks: &[Token], open: usize) -> (Vec<String>, usize) {
    let close = closing(toks, open);
    (toks[open + 1..close.min(toks.len())].iter().filter(|t| t.is_name()).map(|t| t.ident()).collect(), close + 1)
}

/// The names of the columns a SELECT gives back: its aliases, else the last name of each item.
pub fn select_columns(toks: &[Token]) -> Vec<String> {
    let Some(sel) = toks.iter().position(|t| t.is("select")) else { return Vec::new() };
    let mut items: Vec<Vec<&Token>> = vec![Vec::new()];
    let mut depth = 0;
    for t in &toks[sel + 1..] {
        if depth == 0 && (t.is("from") || t.is("into") || t.is("where") || t.is("union")) {
            break;
        }
        if t.punct("(") {
            depth += 1;
        } else if t.punct(")") {
            depth -= 1;
            if depth < 0 {
                break;
            }
        }
        if depth == 0 && t.punct(",") {
            items.push(Vec::new());
            continue;
        }
        if let Some(last) = items.last_mut() {
            last.push(t);
        }
    }
    let mut out = Vec::new();
    for item in items {
        let item: Vec<&Token> = item.into_iter().filter(|t| !(t.is("distinct") || t.is("all"))).collect();
        let Some(last) = item.last() else { continue };
        if !last.is_name() || last.is("end") {
            continue;
        }
        let before = item.len().checked_sub(2).map(|i| item[i]);
        // `expr AS name`, `expr name`, `t.name`, `name`
        let plain = item.len() == 1 || before.is_some_and(|b| b.punct(".") || b.is("as") || b.punct(")") || b.is_name() || b.kind == Tk::Num || b.kind == Tk::Str);
        if plain {
            out.push(last.ident());
        }
    }
    out
}

/// Reads `name`, `schema.name`, `db.schema.name` at `i`: (the parts, the index after it).
fn dotted(toks: &[Token], mut i: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    while i < toks.len() && toks[i].is_name() {
        parts.push(toks[i].ident());
        if toks.get(i + 1).is_some_and(|t| t.punct(".")) && toks.get(i + 2).is_some_and(|t| t.is_name()) {
            i += 2;
        } else {
            i += 1;
            break;
        }
    }
    (parts, i)
}

/// An alias after a table or a subquery: `AS x`, `x` (not a keyword that goes on with the statement).
fn alias_at(toks: &[Token], i: usize) -> (Option<String>, usize) {
    match toks.get(i) {
        Some(t) if t.is("as") => match toks.get(i + 1) {
            Some(a) if a.is_name() => (Some(a.ident()), i + 2),
            _ => (None, i + 1),
        },
        Some(t) if t.is_name() && !is_stop(t) => (Some(t.ident()), i + 1),
        _ => (None, i),
    }
}

/// The CTEs of a statement: `WITH [RECURSIVE] name [(cols)] AS [NOT] [MATERIALIZED] (...), ...`.
fn ctes(toks: &[Token]) -> Vec<Derived> {
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if !t.is("with") {
            continue;
        }
        let mut j = i + 1;
        if toks.get(j).is_some_and(|t| t.is("recursive")) {
            j += 1;
        }
        loop {
            let Some(name) = toks.get(j).filter(|t| t.is_name()) else { break };
            let name = name.ident();
            j += 1;
            let mut cols = Vec::new();
            if toks.get(j).is_some_and(|t| t.punct("(")) {
                (cols, j) = names_in(toks, j);
            }
            if !toks.get(j).is_some_and(|t| t.is("as")) {
                break;
            }
            j += 1;
            while toks.get(j).is_some_and(|t| t.is("not") || t.is("materialized")) {
                j += 1;
            }
            if !toks.get(j).is_some_and(|t| t.punct("(")) {
                break;
            }
            let close = closing(toks, j);
            if cols.is_empty() {
                cols = select_columns(&toks[j + 1..close.min(toks.len())]);
            }
            out.push(Derived { name, columns: cols, cte: true });
            j = close + 1;
            if toks.get(j).is_some_and(|t| t.punct(",")) {
                j += 1;
            } else {
                break;
            }
        }
    }
    out
}

/// One table reference at `j` (after FROM, JOIN, a comma of the FROM list...).
fn table_ref(toks: &[Token], mut j: usize, into: bool, tables: &mut Vec<TableRef>, derived: &mut Vec<Derived>) {
    while toks.get(j).is_some_and(|x| x.is("only") || x.is("lateral") || x.is("ignore") || x.is("low_priority")) {
        j += 1;
    }
    if toks.get(j).is_some_and(|x| x.punct("(")) {
        // a subquery: `(SELECT ...) AS t [(cols)]`
        let close = closing(toks, j);
        let inner = &toks[j + 1..close.min(toks.len())];
        let (alias, next) = alias_at(toks, close + 1);
        if let Some(a) = alias {
            let mut cols = select_columns(inner);
            if toks.get(next).is_some_and(|x| x.punct("(")) {
                cols = names_in(toks, next).0;
            }
            derived.push(Derived { name: a, columns: cols, cte: false });
        }
        return;
    }
    if !toks.get(j).is_some_and(|x| x.is_name() && !is_stop(x)) {
        return;
    }
    let (parts, mut next) = dotted(toks, j);
    // a table function: `read_csv('x.csv') t`, `generate_series(1, 9) g`
    let func = !into && toks.get(next).is_some_and(|x| x.punct("("));
    if func {
        next = closing(toks, next) + 1;
    }
    let (alias, _) = if into { (None, next) } else { alias_at(toks, next) };
    let Some(name) = parts.last().cloned() else { return };
    if func {
        if let Some(a) = alias {
            derived.push(Derived { name: a, columns: Vec::new(), cte: false });
        }
        return;
    }
    if parts.len() == 1 {
        if let Some(cte) = derived.iter().find(|d| d.cte && d.name.eq_ignore_ascii_case(&name)).cloned() {
            // `FROM totals t`: the alias stands for the CTE
            if let Some(a) = alias {
                derived.push(Derived { name: a, columns: cte.columns, cte: false });
            }
            return;
        }
    }
    let schema = if parts.len() >= 2 { Some(parts[parts.len() - 2].clone()) } else { None };
    let r = TableRef { schema, name, alias };
    if !tables.contains(&r) {
        tables.push(r);
    }
}

/// The tables, CTEs and subquery aliases of a statement's tokens (at every depth: subqueries included).
pub fn scope(toks: &[Token]) -> (Vec<TableRef>, Vec<Derived>) {
    let mut tables = Vec::new();
    let mut derived = ctes(toks);
    let has_delete = toks.iter().any(|t| t.is("delete"));
    // the last clause word at each parenthesis depth: a comma in a FROM list starts another table
    let mut clause: Vec<String> = vec![String::new()];
    for (i, t) in toks.iter().enumerate() {
        if t.punct("(") {
            clause.push(String::new());
            continue;
        }
        if t.punct(")") {
            if clause.len() > 1 {
                clause.pop();
            }
            continue;
        }
        let current = clause.last().cloned().unwrap_or_default();
        let prev_is = |w: &str| i > 0 && toks[i - 1].is(w);
        let starter = t.is("from") || t.is("join") || t.is("update") || t.is("into") || (t.is("table") && (prev_is("truncate") || prev_is("alter") || prev_is("lock"))) || t.is("describe") || (t.is("using") && has_delete);
        let comma = t.punct(",") && matches!(current.as_str(), "from" | "join" | "on" | "using");
        if t.kind == Tk::Word {
            let l = t.text.to_ascii_lowercase();
            if matches!(l.as_str(), "from" | "join" | "on" | "using" | "where" | "group" | "order" | "having" | "limit" | "select" | "set" | "values" | "union" | "returning" | "window" | "into" | "update" | "qualify") {
                if let Some(c) = clause.last_mut() {
                    *c = l;
                }
            }
        }
        if starter || comma {
            table_ref(toks, i + 1, t.is("into"), &mut tables, &mut derived);
        }
    }
    (tables, derived)
}

/// The context of the cursor at byte `offset` of `text`.
pub fn context(text: &str, offset: usize, kind: Kind) -> Context {
    let offset = floor(text, offset);
    let all = lex(text, kind);
    let empty = |expect| Context { prefix: String::new(), qualifier: Vec::new(), expect, tables: Vec::new(), derived: Vec::new() };
    if let Some(t) = all.iter().find(|t| t.start < offset && (offset < t.end || (t.open && offset == t.end))) {
        if matches!(t.kind, Tk::Comment | Tk::Str) {
            return empty(Expect::Nothing);
        }
    }
    let toks = statement_tokens(&all, offset);
    let (tables, derived) = scope(&toks);
    // the word being typed
    let before = &text[..offset];
    let word_start = before.char_indices().rev().take_while(|(_, c)| is_word_char(*c)).last().map(|(i, _)| i).unwrap_or(offset);
    let prefix = text[word_start..offset].to_string();
    let prev: Vec<&Token> = toks.iter().filter(|t| t.end <= word_start).collect();
    let mut qualifier = Vec::new();
    let mut k = prev.len();
    let mut edge = word_start;
    while k >= 2 && prev[k - 1].punct(".") && prev[k - 1].end == edge && prev[k - 2].is_name() && prev[k - 2].end == prev[k - 1].start {
        qualifier.insert(0, prev[k - 2].ident());
        edge = prev[k - 2].start;
        k -= 2;
    }
    let expect = if !qualifier.is_empty() { Expect::Column } else { expect_after(&prev[..k]) };
    Context { prefix, qualifier, expect, tables, derived }
}

fn expect_after(prev: &[&Token]) -> Expect {
    let Some(last) = prev.last() else { return Expect::Statement };
    let w = |s: &str| last.is(s);
    if w("from") || w("join") || w("update") || w("into") || w("table") || w("truncate") || w("describe") || (w("using") && prev.iter().any(|t| t.is("delete"))) || w("lateral") || w("only") {
        return Expect::Table;
    }
    // `FROM a, |` and `FROM a x, |`: another table
    if last.punct(",") {
        let mut depth = 0;
        for t in prev.iter().rev().skip(1) {
            if t.punct(")") {
                depth += 1;
            } else if t.punct("(") {
                if depth == 0 {
                    return Expect::Column;
                }
                depth -= 1;
            } else if depth == 0 && t.kind == Tk::Word {
                let l = t.text.to_ascii_lowercase();
                if l == "from" {
                    return Expect::Table;
                }
                if matches!(l.as_str(), "select" | "where" | "on" | "set" | "by" | "having" | "values" | "returning" | "join" | "and" | "or") {
                    return Expect::Column;
                }
            }
        }
        return Expect::Column;
    }
    if ["(", "=", "<", ">", "+", "-", "*", "/", "|", "::", "%"].iter().any(|p| last.punct(p)) {
        return Expect::Column;
    }
    if last.kind == Tk::Word {
        let l = last.text.to_ascii_lowercase();
        if matches!(
            l.as_str(),
            "select" | "where" | "on" | "and" | "or" | "not" | "by" | "having" | "set" | "when" | "then" | "else" | "case" | "distinct" | "returning" | "like" | "ilike" | "in" | "between" | "is" | "qualify" | "prewhere" | "over" | "partition"
        ) {
            return Expect::Column;
        }
    }
    Expect::Any
}

fn floor(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ---------- proposals ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ItemKind {
    Column,
    Alias,
    Table,
    Schema,
    Function,
    Keyword,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// what is listed and matched on
    pub label: String,
    /// a few words beside it (a column's type and table)
    pub detail: String,
    /// what is written when it differs from the label (a quoted name, `count(`)
    pub insert: Option<String>,
    pub kind: ItemKind,
}

/// A name as it is written in this dialect: plain when it can be, quoted otherwise.
pub fn quote_ident(kind: Kind, name: &str) -> String {
    let fam = kind.family();
    let lower_only = fam == Kind::Postgres || kind == Kind::Duckdb;
    let simple = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !(lower_only && name.chars().any(|c| c.is_ascii_uppercase())) && !is_reserved(name);
    if simple {
        return name.to_string();
    }
    match fam {
        Kind::Mysql | Kind::Clickhouse => format!("`{}`", name.replace('`', "``")),
        Kind::Mssql => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn is_reserved(name: &str) -> bool {
    const R: &[&str] = &[
        "select",
        "from",
        "where",
        "group",
        "order",
        "user",
        "table",
        "index",
        "key",
        "default",
        "limit",
        "offset",
        "join",
        "on",
        "as",
        "and",
        "or",
        "not",
        "null",
        "case",
        "when",
        "end",
        "desc",
        "asc",
        "check",
        "column",
        "primary",
        "references",
        "union",
        "all",
        "to",
        "in",
        "is",
        "by",
        "having",
        "into",
        "values",
        "set",
        "update",
        "delete",
        "insert",
        "create",
        "drop",
        "alter",
        "grant",
        "with",
        "range",
        "rows",
        "window",
        "both",
        "constraint",
        "distinct",
        "foreign",
        "unique",
        "between",
        "like",
        "exists",
        "true",
        "false",
    ];
    R.iter().any(|r| r.eq_ignore_ascii_case(name))
}

fn starts(label: &str, prefix: &str) -> bool {
    prefix.is_empty() || (label.len() >= prefix.len() && label.is_char_boundary(prefix.len()) && label[..prefix.len()].eq_ignore_ascii_case(prefix))
}

/// The columns (name, type) of what `alias.`, `table.`, `schema.table.` stands for in the statement.
pub fn columns_of(ctx: &Context, schema: &Schema, qualifier: &[String]) -> Option<(String, Vec<(String, String)>)> {
    let last = qualifier.last()?;
    let of = |def: &TableDef| (def.name.clone(), def.columns.iter().enumerate().map(|(i, c)| (c.clone(), def.types.get(i).cloned().unwrap_or_default())).collect());
    if qualifier.len() == 1 {
        if let Some(d) = ctx.derived(last) {
            return Some((d.name.clone(), d.columns.iter().map(|c| (c.clone(), String::new())).collect()));
        }
        if let Some(t) = ctx.resolve(last) {
            return schema.find(t.schema.as_deref(), &t.name).map(of);
        }
    }
    let sch = if qualifier.len() >= 2 { Some(qualifier[qualifier.len() - 2].as_str()) } else { None };
    schema.find(sch, last).map(of)
}

/// The proposals at the cursor, in the order they are listed; only those that start with the word being typed.
pub fn suggest(ctx: &Context, schema: &Schema, kind: Kind, max: usize) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    if ctx.expect == Expect::Nothing {
        return out;
    }
    let mut seen: HashSet<(String, ItemKind)> = HashSet::new();
    let prefix = ctx.prefix.clone();
    let mut add = move |out: &mut Vec<Item>, label: &str, detail: String, insert: Option<String>, k: ItemKind| {
        if out.len() >= max || !starts(label, &prefix) || !seen.insert((label.to_lowercase(), k)) {
            return;
        }
        out.push(Item { label: label.to_string(), detail, insert: insert.filter(|i| i != label), kind: k });
    };
    if !ctx.qualifier.is_empty() {
        // after `alias.`: that table's columns only; after `schema.`: that schema's tables
        if let Some((table, cols)) = columns_of(ctx, schema, &ctx.qualifier) {
            for (c, ty) in cols {
                let detail = if ty.is_empty() { table.clone() } else { format!("{ty} · {table}") };
                add(&mut out, &c, detail, Some(quote_ident(kind, &c)), ItemKind::Column);
            }
            return out;
        }
        let q = ctx.qualifier.last().map(|s| s.as_str()).unwrap_or("");
        let mut list: Vec<&TableDef> = schema.tables.iter().filter(|t| t.schema.eq_ignore_ascii_case(q)).collect();
        list.sort_by_key(|t| t.name.to_lowercase());
        for t in list {
            add(&mut out, &t.name, format!("table · {}", t.schema), Some(quote_ident(kind, &t.name)), ItemKind::Table);
        }
        return out;
    }
    let tables_items = |out: &mut Vec<Item>, add: &mut dyn FnMut(&mut Vec<Item>, &str, String, Option<String>, ItemKind)| {
        for d in ctx.derived.iter().filter(|d| d.cte) {
            add(out, &d.name, "CTE".into(), None, ItemKind::Table);
        }
        let def = schema.default_schema.as_str();
        let plain = |t: &TableDef| t.schema.is_empty() || t.schema.eq_ignore_ascii_case(def);
        let mut list: Vec<&TableDef> = schema.tables.iter().collect();
        list.sort_by_key(|t| (!plain(t), t.schema.to_lowercase(), t.name.to_lowercase()));
        for t in list {
            if plain(t) {
                add(out, &t.name, if t.schema.is_empty() { "table".into() } else { format!("table · {}", t.schema) }, Some(quote_ident(kind, &t.name)), ItemKind::Table);
            } else {
                let label = format!("{}.{}", t.schema, t.name);
                add(out, &label, "table".into(), Some(format!("{}.{}", quote_ident(kind, &t.schema), quote_ident(kind, &t.name))), ItemKind::Table);
            }
        }
        for s in schema.schemas() {
            if !s.eq_ignore_ascii_case(def) {
                add(out, &s, "schema".into(), Some(quote_ident(kind, &s)), ItemKind::Schema);
            }
        }
    };
    match ctx.expect {
        Expect::Table => {
            tables_items(&mut out, &mut add);
            for k in ["SELECT", "LATERAL"] {
                add(&mut out, k, "keyword".into(), None, ItemKind::Keyword);
            }
        }
        Expect::Statement => {
            for k in STATEMENT_WORDS.iter().chain(keywords(kind).iter()) {
                add(&mut out, &k.to_uppercase(), "keyword".into(), None, ItemKind::Keyword);
            }
        }
        Expect::Column | Expect::Any => {
            // the columns of the tables in scope, then their aliases
            for t in &ctx.tables {
                if let Some(def) = schema.find(t.schema.as_deref(), &t.name) {
                    let owner = t.alias.clone().unwrap_or_else(|| def.name.clone());
                    for (i, c) in def.columns.iter().enumerate() {
                        let ty = def.types.get(i).map(|s| s.as_str()).unwrap_or("");
                        add(&mut out, c, if ty.is_empty() { owner.clone() } else { format!("{ty} · {owner}") }, Some(quote_ident(kind, c)), ItemKind::Column);
                    }
                }
            }
            for d in &ctx.derived {
                for c in &d.columns {
                    add(&mut out, c, d.name.clone(), Some(quote_ident(kind, c)), ItemKind::Column);
                }
            }
            for t in &ctx.tables {
                if let Some(a) = &t.alias {
                    add(&mut out, a, format!("alias of {}", t.name), None, ItemKind::Alias);
                }
            }
            for d in ctx.derived.iter().filter(|d| !d.cte) {
                add(&mut out, &d.name, "subquery".into(), None, ItemKind::Alias);
            }
            let in_scope = !ctx.tables.is_empty() || !ctx.derived.is_empty();
            if !in_scope {
                // no FROM yet: the tables can still help
                tables_items(&mut out, &mut add);
            }
            for f in functions(kind) {
                add(&mut out, f, "function".into(), Some(format!("{f}(")), ItemKind::Function);
            }
            for k in keywords(kind) {
                add(&mut out, &k.to_uppercase(), "keyword".into(), None, ItemKind::Keyword);
            }
            if in_scope && ctx.expect == Expect::Any {
                tables_items(&mut out, &mut add);
            }
        }
        Expect::Nothing => {}
    }
    out
}

// ---------- hover and Ctrl+click ----------

/// What a name in the text stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Table {
        schema: Option<String>,
        name: String,
        alias: Option<String>,
    },
    Column {
        schema: Option<String>,
        table: String,
        column: String,
    },
    /// a CTE or a subquery alias, or one of its columns
    Derived {
        name: String,
        column: Option<String>,
    },
}

/// The name at byte `offset` (with what is written before it: `o.total`), resolved against its statement.
pub fn target_at(text: &str, offset: usize, kind: Kind, schema: &Schema) -> Option<Target> {
    let all = lex(text, kind);
    let offset = floor(text, offset);
    let idx = all.iter().position(|t| (t.start <= offset && offset < t.end) || (t.end == offset && t.is_name()))?;
    if !all[idx].is_name() {
        return None;
    }
    // the whole dotted name, and which part of it is under the pointer
    let mut first = idx;
    while first >= 2 && all[first - 1].punct(".") && all[first - 2].is_name() {
        first -= 2;
    }
    let mut parts: Vec<String> = Vec::new();
    let mut at = 0;
    let mut k = first;
    loop {
        if k == idx {
            at = parts.len();
        }
        parts.push(all[k].ident());
        if k + 2 < all.len() && all[k + 1].punct(".") && all[k + 2].is_name() {
            k += 2;
        } else {
            break;
        }
    }
    let ctx = context(text, all[first].start, kind);
    let word = parts[at].clone();
    let quals = &parts[..at];
    if let Some(q) = quals.last() {
        // `alias.column`, `table.column`, `schema.table`
        if quals.len() == 1 {
            if let Some(d) = ctx.derived(q) {
                return Some(Target::Derived { name: d.name.clone(), column: Some(word) });
            }
            if let Some(t) = ctx.resolve(q) {
                return Some(Target::Column { schema: t.schema.clone(), table: t.name.clone(), column: word });
            }
            if let Some(def) = schema.find(None, q).filter(|d| d.has_column(&word)) {
                return Some(Target::Column { schema: Some(def.schema.clone()).filter(|s| !s.is_empty()), table: def.name.clone(), column: word });
            }
            if schema.find(Some(q), &word).is_some() {
                return Some(Target::Table { schema: Some(q.clone()), name: word, alias: None });
            }
            return None;
        }
        let sch = quals[quals.len() - 2].clone();
        return schema.find(Some(&sch), q).filter(|d| d.has_column(&word)).map(|d| Target::Column { schema: Some(sch), table: d.name.clone(), column: word });
    }
    if parts.len() > at + 1 {
        // the first part of `x.y`: an alias, a table or a schema
        if let Some(t) = ctx.resolve(&word) {
            return Some(Target::Table { schema: t.schema.clone(), name: t.name.clone(), alias: t.alias.clone() });
        }
        if ctx.derived(&word).is_some() {
            return Some(Target::Derived { name: word, column: None });
        }
        if schema.find(None, &word).is_some() {
            return Some(Target::Table { schema: None, name: word, alias: None });
        }
        return None;
    }
    if let Some(t) = ctx.tables.iter().find(|t| t.alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&word))) {
        return Some(Target::Table { schema: t.schema.clone(), name: t.name.clone(), alias: t.alias.clone() });
    }
    if ctx.derived(&word).is_some() {
        return Some(Target::Derived { name: word, column: None });
    }
    if let Some(t) = ctx.tables.iter().find(|t| t.name.eq_ignore_ascii_case(&word)) {
        return Some(Target::Table { schema: t.schema.clone(), name: t.name.clone(), alias: None });
    }
    // a column of a table in scope
    for t in &ctx.tables {
        if schema.find(t.schema.as_deref(), &t.name).is_some_and(|d| d.has_column(&word)) {
            return Some(Target::Column { schema: t.schema.clone(), table: t.name.clone(), column: word });
        }
    }
    for d in &ctx.derived {
        if d.columns.iter().any(|c| c.eq_ignore_ascii_case(&word)) {
            return Some(Target::Derived { name: d.name.clone(), column: Some(word) });
        }
    }
    if schema.find(None, &word).is_some() {
        return Some(Target::Table { schema: None, name: word, alias: None });
    }
    None
}

// ---------- the words of each dialect ----------

const STATEMENT_WORDS: &[&str] = &["select", "insert", "update", "delete", "with", "create", "alter", "drop", "truncate", "explain", "begin", "commit", "rollback", "grant", "revoke"];

const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "like",
    "between",
    "exists",
    "as",
    "on",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "using",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "all",
    "distinct",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "alter",
    "drop",
    "table",
    "view",
    "index",
    "unique",
    "primary",
    "key",
    "foreign",
    "references",
    "constraint",
    "default",
    "check",
    "column",
    "add",
    "rename",
    "to",
    "database",
    "schema",
    "if",
    "begin",
    "commit",
    "rollback",
    "transaction",
    "case",
    "when",
    "then",
    "else",
    "end",
    "with",
    "recursive",
    "asc",
    "desc",
    "grant",
    "revoke",
    "truncate",
    "explain",
    "over",
    "partition",
    "window",
    "true",
    "false",
    "intersect",
    "except",
    "cascade",
    "restrict",
    "trigger",
    "procedure",
    "function",
    "temporary",
    "any",
    "some",
];

/// The keywords of a dialect (lower case).
pub fn keywords(kind: Kind) -> Vec<&'static str> {
    let extra: &[&str] = match kind.family() {
        Kind::Mysql => &[
            "auto_increment",
            "engine",
            "charset",
            "collate",
            "show",
            "describe",
            "replace",
            "ignore",
            "duplicate",
            "straight_join",
            "lock",
            "unlock",
            "tables",
            "use",
            "databases",
            "regexp",
            "rlike",
            "div",
            "unsigned",
            "zerofill",
            "modify",
            "change",
            "after",
            "first",
            "status",
            "processlist",
            "variables",
            "interval",
        ],
        Kind::Postgres => &[
            "returning",
            "ilike",
            "similar",
            "lateral",
            "materialized",
            "concurrently",
            "vacuum",
            "analyze",
            "cluster",
            "reindex",
            "notify",
            "listen",
            "copy",
            "do",
            "language",
            "plpgsql",
            "conflict",
            "nothing",
            "excluded",
            "only",
            "nulls",
            "first",
            "last",
            "filter",
            "within",
            "fetch",
            "next",
            "rows",
            "interval",
            "sequence",
            "extension",
            "type",
            "domain",
        ],
        Kind::Sqlite => &["pragma", "autoincrement", "glob", "without", "rowid", "vacuum", "attach", "detach", "indexed", "conflict", "abort", "fail", "ignore", "replace", "strict", "returning", "nulls", "first", "last", "filter", "virtual"],
        Kind::Mssql => &[
            "top",
            "identity",
            "go",
            "nolock",
            "output",
            "merge",
            "matched",
            "pivot",
            "unpivot",
            "apply",
            "exec",
            "execute",
            "declare",
            "print",
            "raiserror",
            "throw",
            "try",
            "catch",
            "fetch",
            "next",
            "rows",
            "only",
            "percent",
            "ties",
            "use",
            "proc",
            "nvarchar",
        ],
        Kind::Duckdb => {
            &["pivot", "unpivot", "qualify", "asof", "positional", "copy", "export", "import", "attach", "install", "load", "describe", "summarize", "returning", "ilike", "nulls", "first", "last", "filter", "macro", "struct", "list", "map"]
        }
        Kind::Clickhouse => {
            &["final", "sample", "prewhere", "array", "engine", "mergetree", "replacingmergetree", "summingmergetree", "ttl", "settings", "format", "optimize", "system", "global", "asof", "show", "describe", "materialized", "dictionary", "cluster"]
        }
        _ => &[],
    };
    KEYWORDS.iter().chain(extra.iter()).copied().collect()
}

const FUNCTIONS: &[&str] = &[
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "coalesce",
    "nullif",
    "cast",
    "abs",
    "round",
    "floor",
    "ceil",
    "lower",
    "upper",
    "length",
    "trim",
    "ltrim",
    "rtrim",
    "replace",
    "substr",
    "substring",
    "concat",
    "current_date",
    "current_timestamp",
    "greatest",
    "least",
];

/// The functions of a dialect, as they are written.
pub fn functions(kind: Kind) -> Vec<&'static str> {
    let extra: &[&str] = match kind.family() {
        Kind::Mysql => &[
            "now",
            "ifnull",
            "if",
            "concat_ws",
            "group_concat",
            "date_format",
            "str_to_date",
            "datediff",
            "date_add",
            "date_sub",
            "timestampdiff",
            "unix_timestamp",
            "from_unixtime",
            "curdate",
            "curtime",
            "last_insert_id",
            "json_extract",
            "json_object",
            "json_array",
            "json_unquote",
            "json_contains",
            "locate",
            "instr",
            "left",
            "right",
            "lpad",
            "rpad",
            "format",
            "md5",
            "sha1",
            "sha2",
            "uuid",
            "rand",
            "row_number",
            "rank",
            "dense_rank",
            "lag",
            "lead",
            "found_rows",
            "database",
            "version",
            "char_length",
            "regexp_replace",
            "year",
            "month",
            "day",
            "hour",
            "date",
        ],
        Kind::Postgres => &[
            "now",
            "string_agg",
            "array_agg",
            "jsonb_build_object",
            "json_build_object",
            "jsonb_agg",
            "json_agg",
            "to_char",
            "to_date",
            "to_timestamp",
            "date_trunc",
            "date_part",
            "extract",
            "age",
            "generate_series",
            "unnest",
            "array_length",
            "position",
            "split_part",
            "regexp_replace",
            "regexp_matches",
            "format",
            "md5",
            "gen_random_uuid",
            "random",
            "row_number",
            "rank",
            "dense_rank",
            "lag",
            "lead",
            "first_value",
            "last_value",
            "nextval",
            "currval",
            "setval",
            "pg_size_pretty",
            "pg_total_relation_size",
            "left",
            "right",
            "lpad",
            "rpad",
            "initcap",
            "char_length",
            "jsonb_set",
            "to_jsonb",
            "array_to_string",
            "string_to_array",
            "clock_timestamp",
            "bool_and",
            "bool_or",
        ],
        Kind::Sqlite => &[
            "ifnull",
            "iif",
            "instr",
            "printf",
            "format",
            "strftime",
            "date",
            "time",
            "datetime",
            "julianday",
            "unixepoch",
            "group_concat",
            "json_extract",
            "json_object",
            "json_array",
            "json_group_array",
            "typeof",
            "random",
            "randomblob",
            "hex",
            "quote",
            "total",
            "changes",
            "last_insert_rowid",
            "sqlite_version",
            "zeroblob",
            "glob",
            "unicode",
            "char",
            "row_number",
            "rank",
            "dense_rank",
            "lag",
            "lead",
        ],
        Kind::Mssql => &[
            "isnull",
            "getdate",
            "getutcdate",
            "sysdatetime",
            "dateadd",
            "datediff",
            "datepart",
            "datename",
            "format",
            "convert",
            "try_convert",
            "try_cast",
            "iif",
            "len",
            "charindex",
            "patindex",
            "stuff",
            "string_agg",
            "string_split",
            "newid",
            "row_number",
            "rank",
            "dense_rank",
            "ntile",
            "lag",
            "lead",
            "scope_identity",
            "object_id",
            "db_name",
            "eomonth",
            "concat_ws",
            "left",
            "right",
            "replicate",
            "reverse",
            "year",
            "month",
            "day",
        ],
        Kind::Duckdb => &[
            "now",
            "string_agg",
            "list",
            "array_agg",
            "struct_pack",
            "date_trunc",
            "date_part",
            "strftime",
            "strptime",
            "regexp_matches",
            "regexp_replace",
            "read_csv",
            "read_csv_auto",
            "read_parquet",
            "read_json_auto",
            "epoch_ms",
            "generate_series",
            "range",
            "unnest",
            "list_value",
            "list_contains",
            "median",
            "quantile",
            "mode",
            "approx_count_distinct",
            "arg_max",
            "arg_min",
            "first",
            "last",
            "any_value",
            "row_number",
            "rank",
            "lag",
            "lead",
        ],
        Kind::Clickhouse => &[
            "now",
            "uniq",
            "uniqExact",
            "groupArray",
            "groupUniqArray",
            "any",
            "anyLast",
            "argMax",
            "argMin",
            "toDate",
            "toDateTime",
            "toStartOfDay",
            "toStartOfHour",
            "toStartOfMonth",
            "toYYYYMM",
            "today",
            "yesterday",
            "formatDateTime",
            "toString",
            "toInt32",
            "toInt64",
            "toUInt32",
            "toFloat64",
            "arrayJoin",
            "arrayMap",
            "arrayFilter",
            "has",
            "empty",
            "notEmpty",
            "if",
            "multiIf",
            "quantile",
            "quantiles",
            "median",
            "sumIf",
            "countIf",
            "avgIf",
            "JSONExtractString",
            "JSONExtractInt",
            "splitByChar",
            "replaceAll",
            "match",
            "extract",
            "dictGet",
        ],
        _ => &[],
    };
    FUNCTIONS.iter().chain(extra.iter()).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Schema {
        let t = |schema: &str, name: &str, cols: &[&str]| TableDef {
            schema: schema.into(),
            name: name.into(),
            columns: cols.iter().map(|c| c.to_string()).collect(),
            types: cols.iter().map(|c| if *c == "id" { "integer".to_string() } else { String::new() }).collect(),
        };
        Schema { tables: vec![t("public", "orders", &["id", "customer_id", "total"]), t("public", "customers", &["id", "name", "email"]), t("audit", "log", &["id", "at", "what"])], default_schema: "public".into() }
    }

    fn at(sql: &str) -> (String, usize) {
        let i = sql.find('|').expect("cursor");
        (sql.replacen('|', "", 1), i)
    }

    fn labels(sql: &str, kind: Kind) -> Vec<String> {
        let (text, i) = at(sql);
        let ctx = context(&text, i, kind);
        suggest(&ctx, &shop(), kind, 500).into_iter().map(|i| i.label).collect()
    }

    #[test]
    fn sql_ac_scope_aliases_and_joins() {
        let toks = lex("SELECT * FROM orders o JOIN public.customers AS c ON c.id = o.customer_id, audit.log l WHERE 1", Kind::Postgres);
        let (tables, _) = scope(&toks);
        assert_eq!(
            tables,
            vec![
                TableRef { schema: None, name: "orders".into(), alias: Some("o".into()) },
                TableRef { schema: Some("public".into()), name: "customers".into(), alias: Some("c".into()) },
                TableRef { schema: Some("audit".into()), name: "log".into(), alias: Some("l".into()) }
            ]
        );
        let (tables, _) = scope(&lex("UPDATE orders SET total = 1 WHERE id = 2", Kind::Mysql));
        assert_eq!(tables, vec![TableRef { schema: None, name: "orders".into(), alias: None }]);
        let (tables, _) = scope(&lex("INSERT INTO `orders` (id, total) VALUES (1, 2)", Kind::Mysql));
        assert_eq!(tables, vec![TableRef { schema: None, name: "orders".into(), alias: None }]);
        let (tables, _) = scope(&lex("SELECT a, b FROM x, y AS z WHERE a IN (1, 2)", Kind::Mysql));
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[1].alias.as_deref(), Some("z"));
    }

    #[test]
    fn sql_ac_ctes_and_subqueries() {
        let sql = "WITH t (cid, n) AS (SELECT customer_id, count(*) FROM orders GROUP BY 1), big AS (SELECT id, total AS amount FROM orders) SELECT * FROM t JOIN (SELECT id AS cust, name FROM customers) s ON s.cust = t.cid JOIN big b ON true";
        let (tables, derived) = scope(&lex(sql, Kind::Postgres));
        assert!(tables.iter().any(|t| t.name == "orders"));
        assert!(tables.iter().any(|t| t.name == "customers"));
        assert!(!tables.iter().any(|t| t.name == "t" || t.name == "big"));
        let get = |n: &str| derived.iter().find(|d| d.name == n).map(|d| d.columns.clone());
        assert_eq!(get("t"), Some(vec!["cid".to_string(), "n".to_string()]));
        assert_eq!(get("big"), Some(vec!["id".to_string(), "amount".to_string()]));
        assert_eq!(get("s"), Some(vec!["cust".to_string(), "name".to_string()]));
        assert_eq!(get("b"), Some(vec!["id".to_string(), "amount".to_string()]));
    }

    #[test]
    fn sql_ac_alias_dot_only_that_table() {
        assert_eq!(labels("SELECT o.| FROM orders o JOIN customers c ON true", Kind::Postgres), vec!["id", "customer_id", "total"]);
        assert_eq!(labels("SELECT c.na| FROM orders o JOIN customers c ON true", Kind::Postgres), vec!["name"]);
        // a schema: its tables
        assert_eq!(labels("SELECT * FROM audit.|", Kind::Postgres), vec!["log"]);
        // the cursor before the FROM still sees the statement's tables
        assert_eq!(labels("SELECT s.| FROM (SELECT id AS cust FROM customers) s", Kind::Postgres), vec!["cust"]);
        // the table's own name
        assert_eq!(labels("SELECT orders.tot| FROM orders", Kind::Mysql), vec!["total"]);
    }

    #[test]
    fn sql_ac_expectations() {
        let e = |s: &str| {
            let (t, i) = at(s);
            context(&t, i, Kind::Mysql).expect
        };
        assert_eq!(e("SELECT * FROM |"), Expect::Table);
        assert_eq!(e("SELECT * FROM orders o, |"), Expect::Table);
        assert_eq!(e("SELECT * FROM orders o JOIN |"), Expect::Table);
        assert_eq!(e("SELECT id, | FROM orders"), Expect::Column);
        assert_eq!(e("sel|"), Expect::Statement);
        assert_eq!(e("SELECT 'abc| ' FROM x"), Expect::Nothing);
        assert_eq!(e("SELECT 1; -- a comm|ent"), Expect::Nothing);
        let (t, i) = at("SELECT 1 FROM a; SELECT * FROM orders WHERE |");
        let c = context(&t, i, Kind::Mysql);
        assert_eq!(c.expect, Expect::Column);
        assert_eq!(c.tables, vec![TableRef { schema: None, name: "orders".into(), alias: None }]);
    }

    #[test]
    fn sql_ac_suggest_ranking() {
        let l = labels("SELECT * FROM orders o WHERE t|", Kind::Postgres);
        // the table's column first, then functions and keywords
        assert_eq!(l.first().map(|s| s.as_str()), Some("total"));
        assert!(l.iter().any(|s| s == "trim"));
        assert!(l.iter().any(|s| s == "THEN"));
        // tables of the default schema plain, the others qualified
        let l = labels("SELECT * FROM |", Kind::Postgres);
        assert!(l.contains(&"orders".to_string()));
        assert!(l.contains(&"audit.log".to_string()));
        assert!(!l.contains(&"log".to_string()));
        assert!(!l.contains(&"count".to_string()));
        // the functions of each dialect
        assert!(labels("SELECT group_c|", Kind::Mysql).contains(&"group_concat".to_string()));
        assert!(!labels("SELECT group_c|", Kind::Postgres).contains(&"group_concat".to_string()));
        assert!(labels("SELECT getd|", Kind::Mssql).contains(&"getdate".to_string()));
        assert!(labels("SELECT uniqE|", Kind::Clickhouse).contains(&"uniqExact".to_string()));
        assert!(labels("SELECT read_pa|", Kind::Duckdb).contains(&"read_parquet".to_string()));
        assert!(labels("SELECT julian|", Kind::Sqlite).contains(&"julianday".to_string()));
        assert!(labels("SELECT group_c|", Kind::Tidb).contains(&"group_concat".to_string()));
        assert!(labels("PRAG|", Kind::Sqlite).contains(&"PRAGMA".to_string()));
    }

    #[test]
    fn sql_ac_detail_and_quoting() {
        let (t, i) = at("SELECT o.| FROM orders o");
        let items = suggest(&context(&t, i, Kind::Postgres), &shop(), Kind::Postgres, 50);
        assert_eq!(items[0].detail, "integer · orders");
        assert_eq!(items[1].detail, "orders");
        assert_eq!(quote_ident(Kind::Postgres, "Name"), "\"Name\"");
        assert_eq!(quote_ident(Kind::Mysql, "Name"), "Name");
        assert_eq!(quote_ident(Kind::Mysql, "order"), "`order`");
        assert_eq!(quote_ident(Kind::Mssql, "my col"), "[my col]");
        let f = suggest(&context("SELECT cou", 10, Kind::Postgres), &shop(), Kind::Postgres, 50);
        assert_eq!(f.iter().find(|i| i.label == "count").and_then(|i| i.insert.clone()), Some("count(".into()));
    }

    #[test]
    fn sql_ac_targets() {
        let s = shop();
        let sql = "SELECT o.total, name FROM orders o JOIN customers c ON c.id = o.customer_id";
        let pos = |w: &str| sql.find(w).unwrap() + 1;
        assert_eq!(target_at(sql, pos("total"), Kind::Postgres, &s), Some(Target::Column { schema: None, table: "orders".into(), column: "total".into() }));
        assert_eq!(target_at(sql, pos("name"), Kind::Postgres, &s), Some(Target::Column { schema: None, table: "customers".into(), column: "name".into() }));
        assert_eq!(target_at(sql, pos("orders"), Kind::Postgres, &s), Some(Target::Table { schema: None, name: "orders".into(), alias: None }));
        assert_eq!(target_at(sql, sql.find(" c ON").unwrap() + 1, Kind::Postgres, &s), Some(Target::Table { schema: None, name: "customers".into(), alias: Some("c".into()) }));
        assert_eq!(target_at(sql, pos("o.customer_id"), Kind::Postgres, &s), Some(Target::Table { schema: None, name: "orders".into(), alias: Some("o".into()) }));
        let sql2 = "SELECT * FROM audit.log";
        assert_eq!(target_at(sql2, sql2.find("log").unwrap() + 1, Kind::Postgres, &s), Some(Target::Table { schema: Some("audit".into()), name: "log".into(), alias: None }));
        assert_eq!(target_at("SELECT 1 + 2", 8, Kind::Postgres, &s), None);
    }

    #[test]
    fn sql_ac_lexer_quotes() {
        let t = lex("SELECT \"a\"\"b\", `x`, [y z], $$ body; $$, 'it''s' -- c\n/* d */ 1", Kind::Postgres);
        assert_eq!(t[1].ident(), "a\"b");
        assert!(t.iter().any(|x| x.kind == Tk::Str && x.text == "$$ body; $$"));
        assert!(t.iter().any(|x| x.kind == Tk::Str && x.text == "'it''s'"));
        assert_eq!(t.iter().filter(|x| x.kind == Tk::Comment).count(), 2);
        assert_eq!(lex("SELECT [y z]", Kind::Mssql)[1].ident(), "y z");
        // a statement inside a dollar string is not split
        let (txt, i) = at("DO $$ BEGIN; END $$; SELECT * FROM orders WHERE |");
        assert_eq!(context(&txt, i, Kind::Postgres).tables.len(), 1);
    }
}
