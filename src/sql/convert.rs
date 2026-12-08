//! Dialect conversion of DDL (CREATE TABLE / INDEX / VIEW, ALTER TABLE ADD / DROP COLUMN ...) and simple DML
//! (SELECT / INSERT / UPDATE / DELETE) between engine families. The text is tokenized with the source's rules
//! (quotes, comments, $$ bodies), parenthesized groups become a tree, and each statement is rewritten for the
//! target: identifiers re-quoted, types through typemap::map_type, auto-increment / identity / serial, defaults,
//! common functions, paging (LIMIT / TOP / OFFSET FETCH), string concatenation and booleans. What cannot be
//! converted stays in the output under a `-- NOT CONVERTED: …` comment; lossy changes get a `-- NOTE: …` comment.
use super::split::split_sql;
use super::typemap;
use super::*;

/// The converted script and how many statements needed a note or could not be converted.
#[derive(Debug, Clone, Default)]
pub struct Converted {
    pub sql: String,
    pub statements: usize,
    pub notes: usize,
    pub not_converted: usize,
}

pub const NOT_CONVERTED: &str = "-- NOT CONVERTED:";
pub const NOTE: &str = "-- NOTE:";

/// Converts a script written for `from` into `to`'s dialect.
pub fn convert(sql: &str, from: Kind, to: Kind) -> Converted {
    let mut out = Converted::default();
    let mut parts: Vec<String> = Vec::new();
    let mut views = false;
    let mut last = 0;
    let gap = |a: usize, b: usize| -> String {
        // comments between statements (MySQL /*!...*/ lines, notes) are kept as they are
        let t = sql.get(a..b.max(a)).unwrap_or("");
        let kept: Vec<&str> = t
            .lines()
            .map(|l| l.trim().trim_start_matches(';').trim())
            .filter(|l| !l.is_empty() && *l != ";" && !l.eq_ignore_ascii_case("go"))
            .collect();
        kept.join("\n")
    };
    for piece in split_sql(sql, from.split_dialect(), false) {
        let g = gap(last, piece.start);
        if !g.is_empty() {
            parts.push(g);
        }
        last = piece.end;
        let text = piece.sql.trim();
        if text.is_empty() || text.eq_ignore_ascii_case("go") {
            continue;
        }
        let mut cx = Cx::new(from, to);
        let stmts = cx.statement(text);
        views |= cx.batch_first;
        out.statements += 1;
        if !cx.notes.is_empty() {
            out.notes += 1;
        }
        if !cx.not_converted.is_empty() {
            out.not_converted += 1;
        }
        let mut block = String::new();
        for n in &cx.not_converted {
            block.push_str(&format!("{NOT_CONVERTED} {}\n", one_line(n)));
        }
        for n in &cx.notes {
            block.push_str(&format!("{NOTE} {}\n", one_line(n)));
        }
        let body: Vec<String> = stmts
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| {
                if only_comments(&s) {
                    s
                } else {
                    format!("{s};")
                }
            })
            .collect();
        block.push_str(&body.join("\n"));
        parts.push(block);
    }
    let g = gap(last, sql.len());
    if !g.is_empty() {
        parts.push(g);
    }
    // SQL Server: CREATE VIEW must start a batch
    let sep = if to.family() == Kind::Mssql && views {
        "\nGO\n\n"
    } else {
        "\n\n"
    };
    out.sql = parts.join(sep);
    if !out.sql.is_empty() {
        out.sql.push('\n');
    }
    out
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn only_comments(s: &str) -> bool {
    s.lines().all(|l| {
        let l = l.trim();
        l.is_empty() || l.starts_with("--") || (l.starts_with("/*") && l.ends_with("*/"))
    })
}

// ---------- tokens ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tk {
    Ws(String),
    Comment(String),
    /// a bare word: keyword or identifier
    Word(String),
    /// a quoted identifier (the name, unescaped)
    Ident(String),
    /// a string literal (the text, unescaped); national: N'...'
    Str(String, bool),
    /// X'00ff' / 0x00ff: the hex digits
    Hex(String),
    Num(String),
    /// ?, $1, :name, @var
    Param(String),
    /// text written as it is ($$ bodies, generated pieces)
    Raw(String),
    Op(String),
}

/// Splits SQL into tokens with the quoting and comment rules of `from`.
pub(crate) fn lex(src: &str, from: Kind) -> Vec<Tk> {
    let fam = from.family();
    let backslash = fam == Kind::Mysql || fam == Kind::Clickhouse;
    let c: Vec<char> = src.chars().collect();
    let n = c.len();
    let mut out = Vec::new();
    let mut i = 0;
    let at = |k: usize| -> char {
        if k < n {
            c[k]
        } else {
            '\0'
        }
    };
    let quoted = |i: &mut usize, q: char, esc: bool| -> String {
        // *i is at the opening quote
        let mut s = String::new();
        *i += 1;
        while *i < n {
            let ch = c[*i];
            if esc && ch == '\\' && *i + 1 < n {
                let e = c[*i + 1];
                s.push(match e {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '0' => '\0',
                    'b' => '\u{8}',
                    'Z' => '\u{1a}',
                    other => other,
                });
                *i += 2;
                continue;
            }
            if ch == q {
                if *i + 1 < n && c[*i + 1] == q {
                    s.push(q);
                    *i += 2;
                    continue;
                }
                *i += 1;
                return s;
            }
            s.push(ch);
            *i += 1;
        }
        s
    };
    while i < n {
        let ch = c[i];
        if ch.is_whitespace() {
            let s = i;
            while i < n && c[i].is_whitespace() {
                i += 1;
            }
            out.push(Tk::Ws(c[s..i].iter().collect()));
        } else if (ch == '-' && at(i + 1) == '-') || (ch == '#' && fam == Kind::Mysql) {
            let s = i;
            while i < n && c[i] != '\n' {
                i += 1;
            }
            let text: String = c[s..i].iter().collect();
            out.push(Tk::Comment(if ch == '#' {
                format!("--{}", &text[1..])
            } else {
                text
            }));
        } else if ch == '/' && at(i + 1) == '*' {
            let s = i;
            i += 2;
            while i < n && !(c[i] == '*' && at(i + 1) == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            out.push(Tk::Comment(c[s..i].iter().collect()));
        } else if ch == '\'' {
            let s = quoted(&mut i, '\'', backslash);
            out.push(Tk::Str(s, false));
        } else if (ch == 'E' || ch == 'e') && at(i + 1) == '\'' && fam != Kind::Mysql {
            i += 1;
            let s = quoted(&mut i, '\'', true);
            out.push(Tk::Str(s, false));
        } else if (ch == 'N' || ch == 'n') && at(i + 1) == '\'' {
            i += 1;
            let s = quoted(&mut i, '\'', backslash);
            out.push(Tk::Str(s, true));
        } else if (ch == 'X' || ch == 'x') && at(i + 1) == '\'' {
            i += 1;
            let s = quoted(&mut i, '\'', false);
            out.push(Tk::Hex(s));
        } else if ch == '0'
            && (at(i + 1) == 'x' || at(i + 1) == 'X')
            && at(i + 2).is_ascii_hexdigit()
            && (fam == Kind::Mssql || fam == Kind::Mysql)
        {
            let s = i + 2;
            i += 2;
            while i < n && c[i].is_ascii_hexdigit() {
                i += 1;
            }
            out.push(Tk::Hex(c[s..i].iter().collect()));
        } else if ch == '"' {
            let s = quoted(&mut i, '"', backslash && fam == Kind::Mysql);
            out.push(if fam == Kind::Mysql {
                Tk::Str(s, false)
            } else {
                Tk::Ident(s)
            });
        } else if ch == '`' {
            let s = quoted(&mut i, '`', false);
            out.push(Tk::Ident(s));
        } else if ch == '[' && (fam == Kind::Mssql || fam == Kind::Sqlite) {
            let s = i + 1;
            i += 1;
            while i < n && c[i] != ']' {
                i += 1;
            }
            out.push(Tk::Ident(c[s..i.min(n)].iter().collect()));
            i = (i + 1).min(n);
        } else if ch == '$'
            && (fam == Kind::Postgres || fam == Kind::Duckdb)
            && !at(i + 1).is_ascii_digit()
        {
            // $tag$ ... $tag$
            let mut k = i + 1;
            while k < n && (c[k].is_alphanumeric() || c[k] == '_') {
                k += 1;
            }
            if at(k) == '$' {
                let tag: String = c[i..=k].iter().collect();
                let tl: Vec<char> = tag.chars().collect();
                let mut e = k + 1;
                while e + tl.len() <= n && c[e..e + tl.len()] != tl[..] {
                    e += 1;
                }
                let end = (e + tl.len()).min(n);
                out.push(Tk::Raw(c[i..end].iter().collect()));
                i = end;
            } else {
                out.push(Tk::Op("$".into()));
                i += 1;
            }
        } else if ch == '$' && at(i + 1).is_ascii_digit() {
            let s = i;
            i += 1;
            while i < n && c[i].is_ascii_digit() {
                i += 1;
            }
            out.push(Tk::Param(c[s..i].iter().collect()));
        } else if ch == '?' {
            out.push(Tk::Param("?".into()));
            i += 1;
        } else if ch == '@' && (at(i + 1).is_alphanumeric() || at(i + 1) == '@' || at(i + 1) == '_')
        {
            let s = i;
            i += 1;
            while i < n && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '@' || c[i] == '$') {
                i += 1;
            }
            out.push(Tk::Param(c[s..i].iter().collect()));
        } else if ch == ':'
            && at(i + 1) != ':'
            && (at(i + 1).is_alphabetic() || at(i + 1) == '_')
            && !matches!(out.last(), Some(Tk::Op(o)) if o == ":")
        {
            let s = i;
            i += 1;
            while i < n && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tk::Param(c[s..i].iter().collect()));
        } else if ch.is_ascii_digit() || (ch == '.' && at(i + 1).is_ascii_digit()) {
            let s = i;
            while i < n && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < n
                && (c[i] == 'e' || c[i] == 'E')
                && (at(i + 1).is_ascii_digit()
                    || ((at(i + 1) == '-' || at(i + 1) == '+') && at(i + 2).is_ascii_digit()))
            {
                i += 2;
                while i < n && c[i].is_ascii_digit() {
                    i += 1;
                }
            }
            out.push(Tk::Num(c[s..i].iter().collect()));
        } else if ch.is_alphabetic() || ch == '_' {
            let s = i;
            while i < n && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            out.push(Tk::Word(c[s..i].iter().collect()));
        } else {
            let three: String = c[i..(i + 3).min(n)].iter().collect();
            let two: String = c[i..(i + 2).min(n)].iter().collect();
            if ["<=>", "->>", "#>>"].contains(&three.as_str()) {
                out.push(Tk::Op(three));
                i += 3;
            } else if ["||", "::", "<=", ">=", "<>", "!=", "->", ":=", "&&", "#>"]
                .contains(&two.as_str())
            {
                out.push(Tk::Op(two));
                i += 2;
            } else {
                out.push(Tk::Op(ch.to_string()));
                i += 1;
            }
        }
    }
    out
}

// ---------- the tree of parentheses ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum N {
    T(Tk),
    /// ( ... ) without the parentheses
    G(Vec<N>),
}

pub(crate) fn tree(tokens: Vec<Tk>) -> Vec<N> {
    let mut stack: Vec<Vec<N>> = vec![Vec::new()];
    for t in tokens {
        match &t {
            Tk::Op(o) if o == "(" => stack.push(Vec::new()),
            Tk::Op(o) if o == ")" && stack.len() > 1 => {
                let g = stack.pop().unwrap_or_default();
                if let Some(top) = stack.last_mut() {
                    top.push(N::G(g));
                }
            }
            _ => {
                if let Some(top) = stack.last_mut() {
                    top.push(N::T(t));
                }
            }
        }
    }
    // unclosed parentheses: close them
    while stack.len() > 1 {
        let g = stack.pop().unwrap_or_default();
        if let Some(top) = stack.last_mut() {
            top.push(N::G(g));
        }
    }
    stack.pop().unwrap_or_default()
}

fn is_sig(n: &N) -> bool {
    !matches!(n, N::T(Tk::Ws(_)) | N::T(Tk::Comment(_)))
}

fn sig(nodes: &[N]) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| is_sig(n))
        .map(|(i, _)| i)
        .collect()
}

/// The upper-case word of a node (None for anything else).
fn kw(n: &N) -> Option<String> {
    match n {
        N::T(Tk::Word(w)) => Some(w.to_uppercase()),
        _ => None,
    }
}

fn is_kw(n: Option<&N>, w: &str) -> bool {
    n.and_then(kw).is_some_and(|k| k == w)
}

fn is_op(n: Option<&N>, o: &str) -> bool {
    matches!(n, Some(N::T(Tk::Op(x))) if x == o)
}

fn word(w: &str) -> N {
    N::T(Tk::Word(w.into()))
}

fn raw(s: &str) -> N {
    N::T(Tk::Raw(s.into()))
}

fn sp() -> N {
    N::T(Tk::Ws(" ".into()))
}

fn op(s: &str) -> N {
    N::T(Tk::Op(s.into()))
}

/// The items of a list, split at the commas of its level.
fn split_commas(nodes: &[N]) -> Vec<Vec<N>> {
    let mut out = vec![Vec::new()];
    for n in nodes {
        if is_op(Some(n), ",") {
            out.push(Vec::new());
        } else if let Some(last) = out.last_mut() {
            last.push(n.clone());
        }
    }
    if out.len() == 1 && out[0].iter().all(|n| !is_sig(n)) {
        return Vec::new();
    }
    out
}

/// Items joined with ", ".
fn join(items: Vec<Vec<N>>) -> Vec<N> {
    let mut out = Vec::new();
    for (i, it) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(op(","));
            out.push(sp());
        }
        out.extend(trim(it));
    }
    out
}

/// Without whitespace and comments at both ends.
fn trim(mut nodes: Vec<N>) -> Vec<N> {
    while nodes.last().is_some_and(|n| !is_sig(n)) {
        nodes.pop();
    }
    let start = nodes.iter().position(is_sig).unwrap_or(nodes.len());
    nodes.drain(..start);
    nodes
}

fn call(name: &str, args: Vec<Vec<N>>) -> Vec<N> {
    vec![word(name), N::G(join(args))]
}

/// A cursor over the significant nodes of a list.
struct Cur<'a> {
    nodes: &'a [N],
    sig: Vec<usize>,
    k: usize,
}

impl<'a> Cur<'a> {
    fn new(nodes: &'a [N]) -> Cur<'a> {
        Cur {
            sig: sig(nodes),
            nodes,
            k: 0,
        }
    }
    fn peek(&self) -> Option<&'a N> {
        self.sig.get(self.k).map(|&i| &self.nodes[i])
    }
    fn peek_at(&self, d: usize) -> Option<&'a N> {
        self.sig.get(self.k + d).map(|&i| &self.nodes[i])
    }
    fn kw(&self) -> Option<String> {
        self.peek().and_then(kw)
    }
    fn is(&self, w: &str) -> bool {
        is_kw(self.peek(), w)
    }
    fn next(&mut self) -> Option<&'a N> {
        let n = self.peek();
        if n.is_some() {
            self.k += 1;
        }
        n
    }
    fn eat(&mut self, w: &str) -> bool {
        if self.is(w) {
            self.k += 1;
            true
        } else {
            false
        }
    }
    fn eat_op(&mut self, o: &str) -> bool {
        if is_op(self.peek(), o) {
            self.k += 1;
            true
        } else {
            false
        }
    }
    fn eat_seq(&mut self, ws: &[&str]) -> bool {
        if ws
            .iter()
            .enumerate()
            .all(|(d, w)| is_kw(self.peek_at(d), w))
        {
            self.k += ws.len();
            true
        } else {
            false
        }
    }
    fn done(&self) -> bool {
        self.k >= self.sig.len()
    }
    /// The nodes from the current one to the end (with their whitespace).
    fn rest(&self) -> Vec<N> {
        match self.sig.get(self.k) {
            Some(&i) => self.nodes[i..].to_vec(),
            None => Vec::new(),
        }
    }
    /// The nodes between two cursor positions (with their whitespace).
    fn span(&self, from: usize, to: usize) -> Vec<N> {
        let a = self.sig.get(from).copied().unwrap_or(self.nodes.len());
        let b = if to == 0 {
            a
        } else {
            self.sig
                .get(to - 1)
                .map(|i| i + 1)
                .unwrap_or(self.nodes.len())
        };
        if b <= a {
            Vec::new()
        } else {
            self.nodes[a..b].to_vec()
        }
    }
}

// ---------- names ----------

/// A possibly qualified name: its parts and whether each was quoted.
#[derive(Debug, Clone, Default, PartialEq)]
struct Name {
    parts: Vec<(String, bool)>,
}

impl Name {
    fn last(&self) -> String {
        self.parts.last().map(|p| p.0.clone()).unwrap_or_default()
    }
    fn simple(name: &str, quoted: bool) -> Name {
        Name {
            parts: vec![(name.to_string(), quoted)],
        }
    }
}

fn part_of(n: &N) -> Option<(String, bool)> {
    match n {
        N::T(Tk::Word(w)) => Some((w.clone(), false)),
        N::T(Tk::Ident(w)) => Some((w.clone(), true)),
        N::T(Tk::Str(s, _)) => Some((s.clone(), true)),
        _ => None,
    }
}

fn read_name(cur: &mut Cur) -> Option<Name> {
    let mut parts = vec![part_of(cur.peek()?)?];
    cur.next();
    while is_op(cur.peek(), ".") {
        let Some(p) = cur.peek_at(1).and_then(part_of) else {
            break;
        };
        cur.k += 2;
        parts.push(p);
    }
    Some(Name { parts })
}

/// Words most engines reserve: a bare name like these is quoted in the output.
const RESERVED: &[&str] = &[
    "all",
    "alter",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "between",
    "both",
    "by",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "constraint",
    "create",
    "cross",
    "current_date",
    "current_time",
    "current_timestamp",
    "current_user",
    "database",
    "default",
    "delete",
    "desc",
    "distinct",
    "do",
    "drop",
    "else",
    "end",
    "except",
    "exists",
    "false",
    "fetch",
    "file",
    "for",
    "foreign",
    "from",
    "full",
    "function",
    "grant",
    "group",
    "having",
    "identity",
    "if",
    "in",
    "index",
    "inner",
    "insert",
    "intersect",
    "interval",
    "into",
    "is",
    "join",
    "key",
    "keys",
    "leading",
    "left",
    "like",
    "limit",
    "match",
    "natural",
    "not",
    "null",
    "of",
    "offset",
    "on",
    "open",
    "option",
    "or",
    "order",
    "outer",
    "percent",
    "plan",
    "primary",
    "procedure",
    "public",
    "range",
    "rank",
    "read",
    "references",
    "right",
    "row",
    "rows",
    "schema",
    "select",
    "session_user",
    "set",
    "some",
    "table",
    "then",
    "to",
    "top",
    "trailing",
    "trigger",
    "true",
    "union",
    "unique",
    "update",
    "user",
    "using",
    "values",
    "view",
    "when",
    "where",
    "window",
    "with",
];

// ---------- the conversion of one statement ----------

struct Cx {
    from: Kind,
    to: Kind,
    ff: Kind,
    tf: Kind,
    notes: Vec<String>,
    not_converted: Vec<String>,
    /// SQL Server: the statement must start its own batch
    batch_first: bool,
}

/// A column definition as read from a CREATE TABLE / ADD COLUMN.
#[derive(Debug, Clone, Default)]
struct ColDef {
    name: (String, bool),
    type_text: String,
    not_null: bool,
    default: Option<Vec<N>>,
    auto: bool,
    start: Option<String>,
    pk: bool,
    unique: bool,
    references: Option<FkDef>,
    checks: Vec<(Option<(String, bool)>, Vec<N>)>,
    comment: Option<String>,
    on_update: Option<String>,
    generated: Option<(Vec<N>, bool)>,
}

#[derive(Debug, Clone, Default)]
struct FkDef {
    name: Option<(String, bool)>,
    columns: Vec<(String, bool)>,
    table: Name,
    ref_columns: Vec<(String, bool)>,
    on_delete: Option<String>,
    on_update: Option<String>,
    /// DEFERRABLE INITIALLY DEFERRED (PostgreSQL, SQLite)
    deferrable: Option<String>,
}

/// What a table-level item of CREATE TABLE is.
#[derive(Debug, Clone)]
enum Item {
    Column(ColDef),
    Pk(Option<(String, bool)>, Vec<(String, bool)>),
    Unique(Option<(String, bool)>, Vec<(String, bool)>),
    Index(Option<(String, bool)>, Vec<(String, bool)>, bool),
    Fk(FkDef),
    Check(Option<(String, bool)>, Vec<N>),
    /// kept as written (MySQL FULLTEXT / SPATIAL keys for MySQL)
    Raw(String),
    Other(String),
}

const COL_KW: &[&str] = &[
    "NOT",
    "NULL",
    "DEFAULT",
    "PRIMARY",
    "UNIQUE",
    "REFERENCES",
    "CHECK",
    "CONSTRAINT",
    "AUTO_INCREMENT",
    "AUTOINCREMENT",
    "IDENTITY",
    "GENERATED",
    "COLLATE",
    "COMMENT",
    "ON",
    "CHARACTER",
    "CHARSET",
    "AS",
    "KEY",
    "INVISIBLE",
    "VISIBLE",
    "STORED",
    "VIRTUAL",
    "PERSISTED",
    "SPARSE",
    "ROWGUIDCOL",
    "MATERIALIZED",
    "ALIAS",
    "CODEC",
    "TTL",
    "EPHEMERAL",
    "FILESTREAM",
    "COLUMN_FORMAT",
    "STORAGE",
    "SRID",
];

impl Cx {
    fn new(from: Kind, to: Kind) -> Cx {
        Cx {
            from,
            to,
            ff: from.family(),
            tf: to.family(),
            notes: Vec::new(),
            not_converted: Vec::new(),
            batch_first: false,
        }
    }

    fn note(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.notes.contains(&s) {
            self.notes.push(s);
        }
    }

    fn nc(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.not_converted.contains(&s) {
            self.not_converted.push(s);
        }
    }

    fn pg_like(&self) -> bool {
        self.tf == Kind::Postgres || self.tf == Kind::Duckdb
    }

    // ----- writing -----

    fn qi(&self, name: &str) -> String {
        match self.tf {
            Kind::Mysql => format!("`{}`", name.replace('`', "``")),
            Kind::Mssql => format!("[{}]", name.replace(']', "]]")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// A name part: quoted when it was quoted, is reserved, or is not a plain word.
    fn ident(&self, p: &(String, bool)) -> String {
        let plain =
            p.0.chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
                && p.0.chars().all(|c| c.is_alphanumeric() || c == '_');
        if p.1 || !plain || RESERVED.contains(&p.0.to_lowercase().as_str()) {
            self.qi(&p.0)
        } else {
            p.0.clone()
        }
    }

    fn name_text(&mut self, n: &Name) -> String {
        let mut parts = n.parts.clone();
        if parts.len() > 1 && self.ff != self.tf {
            let q = parts[parts.len() - 2].0.to_lowercase();
            let default =
                self.default_schema(&q) || ["dbo", "public", "main"].contains(&q.as_str());
            if default || self.tf == Kind::Sqlite {
                if !default {
                    self.note(format!(
                        "schema {} dropped from the name {}: {} has no schemas",
                        parts[parts.len() - 2].0,
                        n.last(),
                        self.to.label()
                    ));
                }
                parts.drain(..parts.len() - 1);
            }
        }
        parts
            .iter()
            .map(|p| self.ident(p))
            .collect::<Vec<_>>()
            .join(".")
    }

    fn cols_text(&self, cols: &[(String, bool)]) -> String {
        cols.iter()
            .map(|c| self.ident(c))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn lit(&self, s: &str, national: bool) -> String {
        let mut body = s.replace('\'', "''");
        if self.tf == Kind::Mysql || self.tf == Kind::Clickhouse {
            body = body.replace('\\', "\\\\");
        }
        let n = self.tf == Kind::Mssql && (national || !s.is_ascii());
        format!("{}'{body}'", if n { "N" } else { "" })
    }

    fn hex(&self, h: &str) -> String {
        match self.tf {
            Kind::Postgres => format!("'\\x{h}'::bytea"),
            Kind::Mssql => format!("0x{h}"),
            Kind::Duckdb => {
                let b: String = h
                    .as_bytes()
                    .chunks(2)
                    .map(|p| format!("\\x{}", String::from_utf8_lossy(p)))
                    .collect();
                format!("'{b}'::BLOB")
            }
            Kind::Clickhouse => format!("unhex('{h}')"),
            _ => format!("X'{h}'"),
        }
    }

    fn tk(&self, t: &Tk) -> String {
        match t {
            Tk::Ws(s)
            | Tk::Comment(s)
            | Tk::Word(s)
            | Tk::Num(s)
            | Tk::Param(s)
            | Tk::Raw(s)
            | Tk::Op(s) => s.clone(),
            Tk::Ident(s) => self.qi(s),
            Tk::Str(s, national) => self.lit(s, *national),
            Tk::Hex(h) => self.hex(h),
        }
    }

    fn flat(&self, nodes: &[N]) -> String {
        let mut s = String::new();
        for n in nodes {
            match n {
                N::T(t) => s.push_str(&self.tk(t)),
                N::G(g) => {
                    s.push('(');
                    s.push_str(&self.flat(g));
                    s.push(')');
                }
            }
        }
        s
    }

    /// A type as text, the way typemap reads it.
    fn type_of(&self, nodes: &[N]) -> String {
        let mut s = String::new();
        for n in nodes {
            match n {
                N::T(Tk::Ws(_)) => s.push(' '),
                N::T(Tk::Comment(_)) => {}
                N::T(Tk::Ident(x)) | N::T(Tk::Word(x)) => s.push_str(x),
                N::T(Tk::Str(x, _)) => s.push_str(&format!("'{}'", x.replace('\'', "''"))),
                N::T(t) => s.push_str(&self.tk(t)),
                N::G(g) => {
                    s.push('(');
                    s.push_str(&self.type_of(g));
                    s.push(')');
                }
            }
        }
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn map(&mut self, type_text: &str, what: &str) -> String {
        let m = typemap::map_type(self.from, self.to, type_text);
        if let Some(n) = m.note {
            self.note(format!("{what}: {n}"));
        }
        m.type_
    }

    // ----- statements -----

    /// The statements that replace one source statement.
    fn statement(&mut self, text: &str) -> Vec<String> {
        let nodes = tree(lex(text, self.from));
        let s = sig(&nodes);
        let words: Vec<String> = s
            .iter()
            .take(16)
            .map(|&i| kw(&nodes[i]).unwrap_or_default())
            .collect();
        let w = |i: usize| words.get(i).map(|s| s.as_str()).unwrap_or("");
        if s.is_empty() {
            return vec![text.to_string()];
        }
        // what comes after CREATE [OR REPLACE] [TEMP...] [UNIQUE...]
        let mut k = 1;
        if w(1) == "OR" {
            k = 3;
        }
        let created: Vec<&str> = (k..k + 4).map(w).collect();
        // CREATE ALGORITHM=... DEFINER=... SQL SECURITY ... VIEW
        let routine = ["FUNCTION", "PROCEDURE", "TRIGGER", "EVENT", "PACKAGE"]
            .iter()
            .any(|r| created.iter().take(2).any(|x| x == r));
        let far: Vec<&str> = (k..16).map(w).collect();
        match w(0) {
            "CREATE"
                if created.iter().take(3).any(|x| *x == "TABLE")
                    && !created.contains(&"FUNCTION") =>
            {
                self.create_table(&nodes)
            }
            "CREATE" if created.iter().take(3).any(|x| *x == "INDEX") => self.create_index(&nodes),
            "CREATE" if !routine && far.contains(&"VIEW") && !created.contains(&"MATERIALIZED") => {
                self.create_view(&nodes)
            }
            "CREATE" if created.contains(&"SEQUENCE") => {
                if matches!(self.tf, Kind::Sqlite | Kind::Clickhouse | Kind::Mysql) {
                    self.nc(format!(
                        "{} has no sequences{}",
                        self.to.label(),
                        if self.tf == Kind::Mysql {
                            " (MariaDB 10.3+ has CREATE SEQUENCE)"
                        } else {
                            ""
                        }
                    ));
                    return vec![text.to_string()];
                }
                vec![self.generic(nodes)]
            }
            "CREATE" if created.iter().any(|x| ["SCHEMA", "DATABASE"].contains(x)) => {
                vec![self.generic(nodes)]
            }
            "ALTER" if w(1) == "TABLE" => self.alter_table(&nodes),
            "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "VALUES" => {
                self.dml(nodes)
            }
            "DROP" if ["TABLE", "VIEW"].contains(&w(1)) => vec![self.generic(nodes)],
            "DROP" if w(1) == "INDEX" => self.drop_index(&nodes, text),
            "TRUNCATE" => {
                if self.tf == Kind::Sqlite {
                    let mut cur = Cur::new(&nodes);
                    cur.eat("TRUNCATE");
                    cur.eat("TABLE");
                    if let Some(n) = read_name(&mut cur) {
                        self.note("SQLite has no TRUNCATE: DELETE FROM is used");
                        return vec![format!("DELETE FROM {}", self.name_text(&n))];
                    }
                }
                vec![self.generic(nodes)]
            }
            _ => {
                let what = words
                    .iter()
                    .take(2)
                    .filter(|x| !x.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.nc(format!(
                    "{what} statements are not converted; written as they were"
                ));
                vec![text.to_string()]
            }
        }
    }

    /// Re-quoting and the expression rules only.
    fn generic(&mut self, nodes: Vec<N>) -> String {
        let nodes = self.expr(nodes);
        let mut text = self.flat(&nodes);
        if self.tf == Kind::Mssql
            && text.to_uppercase().contains(" CASCADE")
            && self.ff != Kind::Mssql
        {
            self.note("SQL Server has no DROP ... CASCADE: CASCADE removed");
            text = regex::Regex::new(r"(?i)\s+CASCADE\s*$")
                .expect("regex")
                .replace(&text, "")
                .to_string();
        }
        text
    }

    // ----- expressions -----

    /// Converts the expressions of a list (functions, casts, concatenation, booleans, paging), inner groups first.
    fn expr(&mut self, list: Vec<N>) -> Vec<N> {
        let list: Vec<N> = list
            .into_iter()
            .map(|n| {
                if let N::G(g) = n {
                    N::G(self.expr(g))
                } else {
                    n
                }
            })
            .collect();
        let list = self.schemas(list);
        let list = self.functions(list);
        let list = self.casts(list);
        let list = self.concat(list);
        self.paging(list)
    }

    /// The source's default schema (dbo, public, main) is no schema on the target: dbo.t becomes t.
    fn default_schema(&self, q: &str) -> bool {
        if self.ff == self.tf {
            return false;
        }
        let q = q.to_lowercase();
        (q == "dbo" && self.ff == Kind::Mssql)
            || (q == "public" && self.ff == Kind::Postgres)
            || (q == "main" && matches!(self.ff, Kind::Sqlite | Kind::Duckdb))
    }

    fn schemas(&mut self, list: Vec<N>) -> Vec<N> {
        let mut out: Vec<N> = Vec::with_capacity(list.len());
        let mut i = 0;
        while i < list.len() {
            let drop_it = part_of(&list[i]).is_some_and(|p| self.default_schema(&p.0))
                && is_op(list.get(i + 1), ".")
                && list.get(i + 2).and_then(part_of).is_some()
                && !out
                    .iter()
                    .rev()
                    .find(|n| is_sig(n))
                    .is_some_and(|n| is_op(Some(n), "."));
            if drop_it {
                i += 2;
                continue;
            }
            out.push(list[i].clone());
            i += 1;
        }
        out
    }

    fn now(&self) -> &'static str {
        match self.tf {
            Kind::Mysql => "NOW()",
            Kind::Sqlite => "CURRENT_TIMESTAMP",
            Kind::Mssql => "GETDATE()",
            _ => "now()",
        }
    }

    fn today(&self) -> &'static str {
        match self.tf {
            Kind::Mssql => "CAST(GETDATE() AS date)",
            Kind::Clickhouse => "today()",
            _ => "CURRENT_DATE",
        }
    }

    /// Functions, boolean literals, operators that differ.
    fn functions(&mut self, list: Vec<N>) -> Vec<N> {
        let mut out: Vec<N> = Vec::with_capacity(list.len());
        let mut i = 0;
        while i < list.len() {
            let n = &list[i];
            // the next significant node
            let j = (i + 1..list.len()).find(|&j| is_sig(&list[j]));
            if let (N::T(Tk::Word(name)), Some(j)) = (n, j) {
                if let N::G(args) = &list[j] {
                    // a function call: name(args)
                    let prev_dot = out
                        .iter()
                        .rev()
                        .find(|x| is_sig(x))
                        .is_some_and(|x| is_op(Some(x), "."));
                    if !prev_dot {
                        if let Some(rep) = self.function(name, args) {
                            out.extend(rep);
                            i = j + 1;
                            continue;
                        }
                    }
                }
            }
            match n {
                N::T(Tk::Word(w)) => {
                    let up = w.to_uppercase();
                    match up.as_str() {
                        "TRUE" | "FALSE" if matches!(self.tf, Kind::Mssql | Kind::Sqlite) => {
                            out.push(raw(if up == "TRUE" { "1" } else { "0" }))
                        }
                        "ILIKE" if matches!(self.tf, Kind::Mysql | Kind::Sqlite | Kind::Mssql) => {
                            self.note(format!("ILIKE became LIKE: whether {} compares without case depends on the collation", self.to.label()));
                            out.push(word("LIKE"));
                        }
                        "CURRENT_TIMESTAMP" | "LOCALTIMESTAMP" if self.tf == Kind::Clickhouse => {
                            out.push(raw("now()"))
                        }
                        "CURRENT_DATE" if self.tf == Kind::Clickhouse || self.tf == Kind::Mssql => {
                            out.push(raw(self.today()))
                        }
                        "LOCALTIMESTAMP" if self.tf == Kind::Mssql => out.push(raw("GETDATE()")),
                        _ => out.push(n.clone()),
                    }
                }
                N::T(Tk::Op(o))
                    if self.ff == Kind::Mysql
                        && self.tf != Kind::Mysql
                        && (o == "||" || o == "&&") =>
                {
                    out.push(word(if o == "||" { "OR" } else { "AND" }))
                }
                N::T(Tk::Op(o)) if o == "<=>" && self.tf != Kind::Mysql => {
                    out.push(word(if self.tf == Kind::Sqlite {
                        "IS"
                    } else {
                        "IS NOT DISTINCT FROM"
                    }));
                    if self.tf == Kind::Mssql {
                        self.note(
                            "<=> has no SQL Server equivalent before 2022 (IS NOT DISTINCT FROM)",
                        );
                    }
                }
                N::T(Tk::Op(o)) if o == "!=" && self.tf == Kind::Mssql => out.push(op("<>")),
                N::T(Tk::Op(o)) if o == "+" && self.ff == Kind::Mssql && self.tf != Kind::Mssql => {
                    // string concatenation: one side is a string literal
                    let prev = out.iter().rev().find(|x| is_sig(x));
                    let next = j.map(|j| &list[j]);
                    let text = |x: Option<&N>| matches!(x, Some(N::T(Tk::Str(..))));
                    if text(prev) || text(next) {
                        out.push(op("||"));
                    } else {
                        out.push(n.clone());
                    }
                }
                _ => out.push(n.clone()),
            }
            i += 1;
        }
        out
    }

    /// One function call in the target's spelling (None: unchanged).
    fn function(&mut self, name: &str, args: &[N]) -> Option<Vec<N>> {
        let lower = name.to_lowercase();
        let a = split_commas(args);
        let tf = self.tf;
        let same = |n: &str| -> Option<Vec<N>> { Some(call(n, split_commas(args))) };
        match lower.as_str() {
            "now" | "getdate" | "sysdatetime" | "localtimestamp" | "sysdate"
            | "current_timestamp" | "getutcdate"
                if a.is_empty() || lower == "current_timestamp" =>
            {
                if lower == "getutcdate" {
                    self.note("GETUTCDATE() became the local current time");
                }
                Some(vec![raw(self.now())])
            }
            "curdate" | "current_date" if a.is_empty() => Some(vec![raw(self.today())]),
            "curtime" | "current_time" if a.is_empty() => Some(vec![raw(match tf {
                Kind::Mssql => "CAST(GETDATE() AS time)",
                Kind::Clickhouse => "formatDateTime(now(), '%H:%i:%S')",
                _ => "CURRENT_TIME",
            })]),
            "datetime" | "date"
                if self.ff == Kind::Sqlite
                    && !a.is_empty()
                    && matches!(trim(a[0].clone()).as_slice(), [N::T(Tk::Str(s, _))] if s.eq_ignore_ascii_case("now")) =>
            {
                if a.len() > 1 {
                    self.note(format!("{lower}('now', ...) modifiers are not converted"));
                }
                Some(vec![raw(if lower == "date" {
                    self.today()
                } else {
                    self.now()
                })])
            }
            "ifnull" | "nvl" | "isnull" if a.len() == 2 => same(match tf {
                Kind::Mysql | Kind::Sqlite => "IFNULL",
                Kind::Mssql => "ISNULL",
                Kind::Clickhouse => "ifNull",
                _ => "COALESCE",
            }),
            "isnull" if a.len() == 1 && self.ff == Kind::Mysql => {
                let mut g = trim(a[0].clone());
                g.extend([sp(), word("IS"), sp(), word("NULL")]);
                Some(vec![N::G(g)])
            }
            "len" | "char_length" | "character_length" | "length" if a.len() == 1 => {
                if lower == "length" && self.ff == Kind::Mysql && tf != Kind::Mysql {
                    self.note(
                        "MySQL LENGTH() counts bytes; the converted function counts characters",
                    );
                }
                same(match tf {
                    Kind::Mssql => "LEN",
                    Kind::Mysql => "CHAR_LENGTH",
                    Kind::Clickhouse => "lengthUTF8",
                    _ => "length",
                })
            }
            "substr" | "substring" | "mid" if a.len() >= 2 => {
                if tf == Kind::Mssql && a.len() == 2 {
                    // SUBSTRING needs a length on SQL Server
                    let mut args = a.clone();
                    args.push(call("LEN", vec![a[0].clone()]));
                    return Some(call("SUBSTRING", args));
                }
                same(if tf == Kind::Sqlite {
                    "substr"
                } else if tf == Kind::Clickhouse {
                    "substring"
                } else {
                    "SUBSTRING"
                })
            }
            "concat" if tf == Kind::Sqlite && !a.is_empty() => {
                let mut g = Vec::new();
                for (k, x) in a.into_iter().enumerate() {
                    if k > 0 {
                        g.extend([sp(), op("||"), sp()]);
                    }
                    g.extend(trim(x));
                }
                Some(vec![N::G(g)])
            }
            "rand" | "random" if a.is_empty() => {
                if tf == Kind::Sqlite || tf == Kind::Clickhouse {
                    self.note(format!(
                        "random() of {} returns an integer, not a value between 0 and 1",
                        self.to.label()
                    ));
                }
                Some(vec![raw(match tf {
                    Kind::Mysql | Kind::Mssql => "RAND()",
                    Kind::Clickhouse => "rand()",
                    _ => "random()",
                })])
            }
            "uuid" | "gen_random_uuid" | "newid" | "uuid_generate_v4" | "generateuuidv4"
                if a.is_empty() =>
            {
                if tf == Kind::Sqlite {
                    self.note("SQLite has no UUID function: a random hex text is used");
                }
                Some(vec![raw(match tf {
                    Kind::Mysql => "UUID()",
                    Kind::Postgres => "gen_random_uuid()",
                    Kind::Mssql => "NEWID()",
                    Kind::Duckdb => "uuid()",
                    Kind::Clickhouse => "generateUUIDv4()",
                    _ => "lower(hex(randomblob(16)))",
                })])
            }
            "cast" | "try_cast" => {
                if lower == "try_cast" && tf != Kind::Mssql && tf != Kind::Duckdb {
                    self.note("TRY_CAST became CAST: a value that does not convert now fails");
                }
                let name = if lower == "try_cast" && (tf == Kind::Mssql || tf == Kind::Duckdb) {
                    "TRY_CAST"
                } else {
                    "CAST"
                };
                let inner = self.cast_args(args);
                Some(vec![word(name), N::G(inner)])
            }
            "convert" if self.ff == Kind::Mssql && tf != Kind::Mssql && a.len() >= 2 => {
                if a.len() > 2 {
                    self.note("CONVERT style argument dropped");
                }
                let t = self.type_of(&trim(a[0].clone()));
                let mapped = self.cast_type(&t);
                let mut g = trim(a[1].clone());
                g.extend([sp(), word("AS"), sp(), raw(&mapped)]);
                Some(vec![word("CAST"), N::G(g)])
            }
            "nextval" if !self.pg_like() => {
                self.nc(format!(
                    "sequence function nextval() is not converted for {}",
                    self.to.label()
                ));
                None
            }
            _ => None,
        }
    }

    /// CAST(x AS type): the type mapped.
    fn cast_args(&mut self, args: &[N]) -> Vec<N> {
        let s = sig(args);
        let Some(pos) = s
            .iter()
            .rev()
            .find(|&&i| is_kw(Some(&args[i]), "AS"))
            .copied()
        else {
            return args.to_vec();
        };
        let t = self.type_of(&args[pos + 1..]);
        let mapped = self.cast_type(&t);
        let mut g = args[..pos].to_vec();
        g.extend([word("AS"), sp(), raw(&mapped)]);
        g
    }

    /// A type for CAST: MySQL only casts to a few types.
    fn cast_type(&mut self, t: &str) -> String {
        let mapped = self.map(t, "cast");
        if self.tf != Kind::Mysql {
            return mapped;
        }
        let l = mapped.to_lowercase();
        if l.starts_with("tinyint")
            || l.starts_with("smallint")
            || l.starts_with("mediumint")
            || l.starts_with("int")
            || l.starts_with("bigint")
        {
            return if l.contains("unsigned") {
                "UNSIGNED".into()
            } else {
                "SIGNED".into()
            };
        }
        if l.starts_with("varchar") || l.starts_with("char") || l.contains("text") {
            return "CHAR".into();
        }
        if l.starts_with("datetime") || l.starts_with("timestamp") {
            return "DATETIME".into();
        }
        if l.contains("blob") || l.starts_with("binary") || l.starts_with("varbinary") {
            return "BINARY".into();
        }
        mapped
    }

    /// x::type (PostgreSQL / DuckDB) becomes CAST(x AS type) elsewhere; the type is mapped in both.
    fn casts(&mut self, list: Vec<N>) -> Vec<N> {
        if !list.iter().any(|n| is_op(Some(n), "::")) {
            return list;
        }
        let mut out: Vec<N> = Vec::new();
        let mut i = 0;
        while i < list.len() {
            if !is_op(Some(&list[i]), "::") {
                out.push(list[i].clone());
                i += 1;
                continue;
            }
            // the type after ::
            let mut j = i + 1;
            while j < list.len() && !is_sig(&list[j]) {
                j += 1;
            }
            let tstart = j;
            if j < list.len() && part_of(&list[j]).is_some() {
                j += 1;
                // multi-word types: double precision, character varying, timestamp with time zone
                loop {
                    let mut k = j;
                    while k < list.len() && matches!(list[k], N::T(Tk::Ws(_))) {
                        k += 1;
                    }
                    if k < list.len()
                        && kw(&list[k]).is_some_and(|w| {
                            ["PRECISION", "VARYING", "WITH", "WITHOUT", "TIME", "ZONE"]
                                .contains(&w.as_str())
                        })
                    {
                        j = k + 1;
                    } else {
                        break;
                    }
                }
                if j < list.len() && matches!(list[j], N::G(_)) {
                    j += 1;
                }
                while j + 1 < list.len()
                    && is_op(Some(&list[j]), "[")
                    && is_op(Some(&list[j + 1]), "]")
                {
                    j += 2;
                }
            }
            let t = self.type_of(&list[tstart..j]);
            if t.eq_ignore_ascii_case("regclass") {
                // nextval('seq'::regclass)
                if !self.pg_like() {
                    i = j;
                    continue;
                }
            }
            if self.pg_like() {
                let mapped = self.map(&t, "cast");
                out.push(list[i].clone());
                out.push(raw(&mapped));
                i = j;
                continue;
            }
            // the operand before ::
            while out.last().is_some_and(|n| !is_sig(n)) {
                out.pop();
            }
            let mut operand: Vec<N> = Vec::new();
            if let Some(last) = out.pop() {
                let is_group = matches!(last, N::G(_));
                operand.insert(0, last);
                if is_group && out.last().is_some_and(|n| matches!(n, N::T(Tk::Word(_)))) {
                    operand.insert(0, out.pop().unwrap_or_else(sp));
                }
                // a.b.c
                while out.len() >= 2
                    && is_op(out.last(), ".")
                    && part_of(&out[out.len() - 2]).is_some()
                {
                    operand.insert(0, out.pop().unwrap_or_else(sp));
                    operand.insert(0, out.pop().unwrap_or_else(sp));
                }
            }
            let mapped = self.cast_type(&t);
            let mut g = operand;
            g.extend([sp(), word("AS"), sp(), raw(&mapped)]);
            out.push(word("CAST"));
            out.push(N::G(g));
            i = j;
        }
        out
    }

    /// a || b becomes CONCAT(a, b) where || is not concatenation (MySQL, SQL Server).
    fn concat(&mut self, list: Vec<N>) -> Vec<N> {
        if !matches!(self.tf, Kind::Mysql | Kind::Mssql)
            || !list.iter().any(|n| is_op(Some(n), "||"))
        {
            return list;
        }
        let stop = |n: &N| -> bool {
            match n {
                N::T(Tk::Op(o)) => {
                    [",", "=", "<", ">", "<=", ">=", "<>", "!=", ";"].contains(&o.as_str())
                }
                N::T(Tk::Word(w)) => {
                    let u = w.to_uppercase();
                    [
                        "SELECT",
                        "WHERE",
                        "AND",
                        "OR",
                        "NOT",
                        "ON",
                        "THEN",
                        "ELSE",
                        "WHEN",
                        "AS",
                        "FROM",
                        "SET",
                        "VALUES",
                        "BY",
                        "HAVING",
                        "RETURNING",
                        "CASE",
                        "END",
                        "IS",
                        "LIKE",
                        "IN",
                        "BETWEEN",
                        "DISTINCT",
                        "ALL",
                        "DEFAULT",
                        "CHECK",
                        "ORDER",
                        "GROUP",
                        "LIMIT",
                        "UNION",
                        "JOIN",
                        "INTO",
                    ]
                    .contains(&u.as_str())
                }
                _ => false,
            }
        };
        let mut out: Vec<N> = Vec::new();
        let mut i = 0;
        while i < list.len() {
            if !is_op(Some(&list[i]), "||") {
                out.push(list[i].clone());
                i += 1;
                continue;
            }
            // the first operand: back to a stop
            let mut first: Vec<N> = Vec::new();
            while let Some(last) = out.last() {
                if stop(last) {
                    break;
                }
                first.insert(0, out.pop().unwrap_or_else(sp));
            }
            let lead: Vec<N> = first.iter().take_while(|n| !is_sig(n)).cloned().collect();
            out.extend(lead);
            let mut operands = vec![trim(first)];
            // the next operands, while || follows
            let mut j = i;
            while j < list.len() && is_op(Some(&list[j]), "||") {
                let mut k = j + 1;
                let mut cur: Vec<N> = Vec::new();
                while k < list.len() && !stop(&list[k]) && !is_op(Some(&list[k]), "||") {
                    cur.push(list[k].clone());
                    k += 1;
                }
                operands.push(trim(cur));
                j = k;
            }
            out.extend(call("CONCAT", operands));
            if j < list.len() && !is_sig(&list[j - 1]) {
                out.push(sp());
            }
            i = j;
        }
        out
    }

    /// LIMIT / OFFSET ↔ TOP / OFFSET … FETCH on one level of a statement.
    fn paging(&mut self, mut list: Vec<N>) -> Vec<N> {
        let s = sig(&list);
        let Some(&first) = s.first() else { return list };
        let head = kw(&list[first]).unwrap_or_default();
        if !["SELECT", "WITH", "UPDATE", "DELETE", "INSERT"].contains(&head.as_str())
            && !s.iter().any(|&i| is_kw(Some(&list[i]), "SELECT"))
        {
            return list;
        }
        let pos = |list: &[N], w: &str| sig(list).into_iter().find(|&i| is_kw(Some(&list[i]), w));
        let end = |list: &[N]| sig(list).last().map(|i| i + 1).unwrap_or(list.len());
        let has_order = |list: &[N]| {
            let s = sig(list);
            s.windows(2)
                .any(|w| is_kw(Some(&list[w[0]]), "ORDER") && is_kw(Some(&list[w[1]]), "BY"))
        };
        let dml = head == "UPDATE" || head == "DELETE";
        // ----- TOP n → LIMIT n -----
        if self.tf != Kind::Mssql {
            let key = if dml { head.as_str() } else { "SELECT" };
            if let Some(sel) = pos(&list, key) {
                let s = sig(&list);
                let k = s.iter().position(|&i| i == sel).unwrap_or(0);
                let mut t = k + 1;
                if s.get(t).is_some_and(|&i| {
                    is_kw(Some(&list[i]), "DISTINCT") || is_kw(Some(&list[i]), "ALL")
                }) {
                    t += 1;
                }
                if s.get(t).is_some_and(|&i| is_kw(Some(&list[i]), "TOP")) && s.get(t + 1).is_some()
                {
                    let count_node = list[s[t + 1]].clone();
                    let count = match &count_node {
                        N::G(g) => self.flat(g).trim().to_string(),
                        n => self.flat(std::slice::from_ref(n)),
                    };
                    let mut last = t + 1;
                    let mut extra = Vec::new();
                    if s.get(last + 1)
                        .is_some_and(|&i| is_kw(Some(&list[i]), "PERCENT"))
                    {
                        last += 1;
                        extra.push("PERCENT");
                    }
                    if s.get(last + 1)
                        .is_some_and(|&i| is_kw(Some(&list[i]), "WITH"))
                        && s.get(last + 2)
                            .is_some_and(|&i| is_kw(Some(&list[i]), "TIES"))
                    {
                        last += 2;
                        extra.push("WITH TIES");
                    }
                    if !extra.is_empty() {
                        self.nc(format!(
                            "TOP {count} {}: only TOP {count} is converted",
                            extra.join(" ")
                        ));
                    }
                    let (a, b) = (s[t], s[last]);
                    // remove TOP n (and the whitespace after it)
                    let mut b2 = b + 1;
                    while b2 < list.len() && matches!(list[b2], N::T(Tk::Ws(_))) {
                        b2 += 1;
                    }
                    list.drain(a..b2);
                    if dml && self.tf != Kind::Mysql {
                        self.nc(format!(
                            "{head} TOP ({count}): {} cannot limit an {head}",
                            self.to.label()
                        ));
                    } else {
                        let e = end(&list);
                        list.splice(e..e, [sp(), word("LIMIT"), sp(), raw(&count)]);
                    }
                }
            }
        }
        // ----- LIMIT / OFFSET -----
        let s = sig(&list);
        let at = |i: usize| s.get(i).map(|&x| &list[x]);
        let li = s.iter().position(|&i| is_kw(Some(&list[i]), "LIMIT"));
        let oi = s.iter().position(|&i| is_kw(Some(&list[i]), "OFFSET"));
        let fi = s.iter().position(|&i| is_kw(Some(&list[i]), "FETCH"));
        if li.is_none() && oi.is_none() && fi.is_none() {
            return list;
        }
        let value = |i: usize| {
            at(i)
                .map(|n| self.flat(std::slice::from_ref(n)))
                .unwrap_or_default()
        };
        let (mut count, mut offset) = (None::<String>, None::<String>);
        let mut used: Vec<usize> = Vec::new();
        if let Some(l) = li {
            if at(l + 1).is_some_and(|n| is_kw(Some(n), "ALL")) {
                used.extend([l, l + 1]);
            } else if is_op(at(l + 2), ",") {
                offset = Some(value(l + 1));
                count = Some(value(l + 3));
                used.extend([l, l + 1, l + 2, l + 3]);
            } else {
                count = Some(value(l + 1));
                used.extend([l, l + 1]);
            }
        }
        if let Some(o) = oi {
            offset = Some(value(o + 1));
            used.extend([o, o + 1]);
            if at(o + 2).is_some_and(|n| is_kw(Some(n), "ROWS") || is_kw(Some(n), "ROW")) {
                used.push(o + 2);
            }
        }
        if let Some(f) = fi {
            // FETCH FIRST|NEXT n ROW|ROWS ONLY
            let mut k = f + 1;
            if at(k).is_some_and(|n| is_kw(Some(n), "FIRST") || is_kw(Some(n), "NEXT")) {
                k += 1;
            }
            count = Some(value(k));
            used.extend(f..=k);
            k += 1;
            if at(k).is_some_and(|n| is_kw(Some(n), "ROWS") || is_kw(Some(n), "ROW")) {
                used.push(k);
                k += 1;
            }
            if at(k).is_some_and(|n| is_kw(Some(n), "ONLY")) {
                used.push(k);
            }
        }
        let fetch_style = fi.is_some()
            || (oi.is_some()
                && li.is_none()
                && at(oi.unwrap_or(0) + 2)
                    .is_some_and(|n| is_kw(Some(n), "ROWS") || is_kw(Some(n), "ROW")));
        let mysql_comma = li.is_some_and(|l| is_op(at(l + 2), ","));
        // what is already right for the target
        let fine = match self.tf {
            Kind::Mssql => fetch_style && !dml,
            Kind::Postgres => !mysql_comma && !dml,
            Kind::Mysql if dml => li.is_some() && oi.is_none(),
            Kind::Mysql | Kind::Sqlite | Kind::Clickhouse => !fetch_style,
            _ => !fetch_style && !mysql_comma,
        };
        if fine || (count.is_none() && offset.is_none() && li.is_none()) {
            return list;
        }
        let original: String = {
            let mut u = used.clone();
            u.sort();
            u.iter()
                .filter_map(|&k| at(k))
                .map(|n| self.flat(std::slice::from_ref(n)))
                .collect::<Vec<_>>()
                .join(" ")
        };
        // remove the clause (from its first to its last node)
        let (Some(&lo), Some(&hi)) = (used.iter().min(), used.iter().max()) else {
            return list;
        };
        let (a, b) = (s[lo], s.get(hi).copied().unwrap_or(list.len() - 1) + 1);
        let mut a2 = a;
        while a2 > 0 && matches!(list[a2 - 1], N::T(Tk::Ws(_))) {
            a2 -= 1;
        }
        list.drain(a2..b);
        if dml {
            match (self.tf, &count) {
                (Kind::Mssql, Some(c)) if offset.is_none() => {
                    let kpos = pos(&list, &head).unwrap_or(0);
                    list.splice(
                        kpos + 1..kpos + 1,
                        [sp(), word("TOP"), sp(), N::G(vec![raw(c)])],
                    );
                }
                (Kind::Mysql, Some(c)) if offset.is_none() => {
                    let e = end(&list);
                    list.splice(e..e, [sp(), word("LIMIT"), sp(), raw(c)]);
                }
                _ => self.nc(format!(
                    "{original}: {} cannot limit an {head}",
                    self.to.label()
                )),
            }
            return list;
        }
        if self.tf == Kind::Mssql {
            match (&count, &offset) {
                (Some(c), None) => {
                    let Some(sel) = pos(&list, "SELECT") else {
                        return list;
                    };
                    let s2 = sig(&list);
                    let k = s2.iter().position(|&i| i == sel).unwrap_or(0);
                    let mut at_ = sel + 1;
                    if s2.get(k + 1).is_some_and(|&i| {
                        is_kw(Some(&list[i]), "DISTINCT") || is_kw(Some(&list[i]), "ALL")
                    }) {
                        at_ = s2[k + 1] + 1;
                    }
                    list.splice(at_..at_, [sp(), word("TOP"), sp(), N::G(vec![raw(c)])]);
                }
                (c, Some(o)) => {
                    if !has_order(&list) {
                        let e = end(&list);
                        list.splice(e..e, [sp(), raw("ORDER BY (SELECT NULL)")]);
                        self.note(
                            "SQL Server pages only an ordered result: ORDER BY (SELECT NULL) added",
                        );
                    }
                    let e = end(&list);
                    let mut tail = vec![sp(), raw(&format!("OFFSET {o} ROWS"))];
                    if let Some(c) = c {
                        tail.extend([sp(), raw(&format!("FETCH NEXT {c} ROWS ONLY"))]);
                    }
                    list.splice(e..e, tail);
                }
                _ => {}
            }
            return list;
        }
        let mut tail = Vec::new();
        match (&count, &offset) {
            (Some(c), o) => {
                tail.extend([sp(), raw(&format!("LIMIT {c}"))]);
                if let Some(o) = o {
                    tail.extend([sp(), raw(&format!("OFFSET {o}"))]);
                }
            }
            (None, Some(o)) => {
                tail.extend([
                    sp(),
                    raw(&match self.tf {
                        Kind::Mysql => format!("LIMIT 18446744073709551615 OFFSET {o}"),
                        Kind::Sqlite => format!("LIMIT -1 OFFSET {o}"),
                        _ => format!("OFFSET {o}"),
                    }),
                ]);
            }
            _ => {}
        }
        let e = end(&list);
        list.splice(e..e, tail);
        list
    }

    // ----- DML -----

    fn dml(&mut self, nodes: Vec<N>) -> Vec<String> {
        let s = sig(&nodes);
        let words: Vec<String> = s
            .iter()
            .map(|&i| kw(&nodes[i]).unwrap_or_default())
            .collect();
        let has = |w: &str| words.iter().any(|x| x == w);
        let has_seq = |a: &str, b: &str| words.windows(2).any(|p| p[0] == a && p[1] == b);
        let mut nodes = nodes;
        let mut suffix = String::new();
        if self.ff == Kind::Mysql
            && self.tf != Kind::Mysql
            && words.first().is_some_and(|w| w == "INSERT")
            && words.get(1).is_some_and(|w| w == "IGNORE")
        {
            let at = s[1];
            match self.tf {
                Kind::Sqlite => nodes[at] = raw("OR IGNORE"),
                Kind::Postgres | Kind::Duckdb => {
                    nodes.remove(at);
                    if at < nodes.len() && matches!(nodes[at], N::T(Tk::Ws(_))) {
                        nodes.remove(at);
                    }
                    suffix = " ON CONFLICT DO NOTHING".into();
                }
                _ => self.nc(format!("INSERT IGNORE has no {} form", self.to.label())),
            }
        }
        if words.first().is_some_and(|w| w == "REPLACE")
            && self.tf != Kind::Mysql
            && self.tf != Kind::Sqlite
        {
            self.nc(format!(
                "REPLACE INTO has no {} form (it needs the key: use an UPSERT)",
                self.to.label()
            ));
        }
        if has_seq("DUPLICATE", "KEY") && self.tf != Kind::Mysql {
            self.nc(format!(
                "ON DUPLICATE KEY UPDATE is not converted: {} needs ON CONFLICT (key) / MERGE",
                self.to.label()
            ));
        }
        if has_seq("ON", "CONFLICT")
            && !matches!(self.tf, Kind::Postgres | Kind::Sqlite | Kind::Duckdb)
        {
            self.nc(format!(
                "ON CONFLICT is not converted for {}",
                self.to.label()
            ));
        }
        if has("RETURNING") && matches!(self.tf, Kind::Mssql | Kind::Mysql | Kind::Clickhouse) {
            self.nc(format!(
                "RETURNING is not converted for {}{}",
                self.to.label(),
                if self.tf == Kind::Mssql {
                    " (use OUTPUT inserted.*)"
                } else {
                    ""
                }
            ));
        }
        if has("OUTPUT") && self.ff == Kind::Mssql && self.tf != Kind::Mssql {
            self.nc("OUTPUT is not converted (use RETURNING where the engine has it)");
        }
        let nodes = self.expr(nodes);
        let mut text = self.flat(&nodes);
        text.push_str(&suffix);
        if self.tf == Kind::Clickhouse
            && words
                .first()
                .is_some_and(|w| w == "UPDATE" || w == "DELETE")
        {
            self.note("ClickHouse changes rows with mutations (ALTER TABLE ... UPDATE / DELETE WHERE) or lightweight DELETE / UPDATE on recent versions");
        }
        vec![text]
    }

    // ----- CREATE TABLE -----

    fn create_table(&mut self, nodes: &[N]) -> Vec<String> {
        let mut cur = Cur::new(nodes);
        cur.eat("CREATE");
        let or_replace = cur.eat_seq(&["OR", "REPLACE"]);
        let temp = cur.eat("TEMPORARY") || cur.eat("TEMP");
        let _ = cur.eat("GLOBAL") || cur.eat("LOCAL");
        let temp = temp || cur.eat("TEMPORARY") || cur.eat("TEMP");
        cur.eat("TABLE");
        let if_not = cur.eat_seq(&["IF", "NOT", "EXISTS"]);
        let Some(name) = read_name(&mut cur) else {
            self.nc("the table name could not be read");
            return vec![self.flat(nodes)];
        };
        if cur.is("AS") || cur.is("LIKE") || (!matches!(cur.peek(), Some(N::G(_)))) {
            if cur.is("LIKE") {
                self.nc("CREATE TABLE ... LIKE is not converted");
                return vec![self.flat(nodes)];
            }
            // CREATE TABLE x AS SELECT
            let rest = cur.rest();
            let mut head = format!(
                "CREATE {}TABLE {}",
                if temp { "TEMPORARY " } else { "" },
                self.name_text(&name)
            );
            if self.tf == Kind::Mssql {
                self.nc("CREATE TABLE ... AS SELECT is SELECT ... INTO on SQL Server");
            }
            if if_not && self.tf != Kind::Mssql {
                head = head.replacen("TABLE ", "TABLE IF NOT EXISTS ", 1);
            }
            let body = self.expr(rest);
            return vec![format!("{head} {}", self.flat(&body).trim_start())];
        }
        let Some(N::G(body)) = cur.next() else {
            return vec![self.flat(nodes)];
        };
        let options = cur.rest();
        let table = name.last();
        let mut items: Vec<Item> = Vec::new();
        for it in split_commas(body) {
            let it = trim(it);
            if it.is_empty() {
                continue;
            }
            items.push(self.item(&it));
        }
        // the primary key, wherever it was declared
        let mut pk: Vec<(String, bool)> = Vec::new();
        let mut pk_name = None;
        for it in &items {
            match it {
                Item::Pk(n, cols) => {
                    pk = cols.clone();
                    pk_name = n.clone();
                }
                Item::Column(c) if c.pk && pk.is_empty() => pk = vec![c.name.clone()],
                _ => {}
            }
        }
        let opts = self.table_options(&options);
        if or_replace && self.tf != Kind::Clickhouse && self.tf != Kind::Duckdb {
            self.note(format!(
                "CREATE OR REPLACE TABLE is not known to {}: OR REPLACE removed",
                self.to.label()
            ));
        }
        let mut before: Vec<String> = Vec::new();
        let mut after: Vec<String> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let pk_lower: Vec<String> = pk.iter().map(|p| p.0.to_lowercase()).collect();
        let tname = self.name_text(&name);
        let mut inline_pk = false;
        // MySQL and SQL Server allow one auto-increment / identity column
        if matches!(self.tf, Kind::Mysql | Kind::Mssql) {
            let mut seen = false;
            for it in items.iter_mut() {
                if let Item::Column(c) = it {
                    if c.auto {
                        if seen {
                            self.nc(format!(
                                "{} allows one auto-increment column: {} became a plain column",
                                self.to.label(),
                                c.name.0
                            ));
                            c.auto = false;
                        }
                        seen = true;
                    }
                }
            }
        }
        let mut fks: Vec<FkDef> = Vec::new();
        let mut checks: Vec<(Option<(String, bool)>, Vec<N>)> = Vec::new();
        let mut uniques: Vec<(Option<(String, bool)>, Vec<(String, bool)>)> = Vec::new();
        for it in &items {
            match it {
                Item::Column(c) => {
                    let in_pk = pk_lower.contains(&c.name.0.to_lowercase());
                    let (line, b, a, ipk) =
                        self.column(c, &tname, &table, in_pk, pk.len() == 1, opts.start.clone());
                    inline_pk |= ipk;
                    lines.extend(line);
                    before.extend(b);
                    after.extend(a);
                    if let Some(f) = &c.references {
                        fks.push(FkDef {
                            columns: vec![c.name.clone()],
                            ..f.clone()
                        });
                    }
                    if c.unique {
                        uniques.push((None, vec![c.name.clone()]));
                    }
                    checks.extend(c.checks.iter().cloned());
                    if let Some(values) = typemap::enum_values(&c.type_text) {
                        if !matches!(self.tf, Kind::Mysql | Kind::Clickhouse) && !values.is_empty()
                        {
                            let list = values
                                .iter()
                                .map(|v| self.lit(v, false))
                                .collect::<Vec<_>>()
                                .join(", ");
                            checks.push((
                                None,
                                vec![raw(&format!("{} IN ({list})", self.ident(&c.name)))],
                            ));
                        }
                    }
                }
                Item::Pk(..) => {}
                Item::Unique(n, cols) => uniques.push((n.clone(), cols.clone())),
                Item::Fk(f) => fks.push(f.clone()),
                Item::Check(n, e) => checks.push((n.clone(), e.clone())),
                Item::Index(n, cols, unique) => {
                    if self.tf == Kind::Mysql {
                        lines.push(format!(
                            "{}KEY {}({})",
                            if *unique { "UNIQUE " } else { "" },
                            n.as_ref()
                                .map(|x| format!("{} ", self.ident(x)))
                                .unwrap_or_default(),
                            self.cols_text(cols)
                        ));
                    } else if self.tf == Kind::Clickhouse {
                        self.nc(format!(
                            "index {} on ({}): ClickHouse has no secondary B-tree indexes",
                            n.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                            cols.iter()
                                .map(|c| c.0.clone())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    } else {
                        let iname = n.clone().unwrap_or_else(|| {
                            (
                                format!(
                                    "{}_{}_idx",
                                    table,
                                    cols.iter()
                                        .map(|c| c.0.clone())
                                        .collect::<Vec<_>>()
                                        .join("_")
                                ),
                                false,
                            )
                        });
                        after.push(format!(
                            "CREATE {}INDEX {} ON {tname} ({})",
                            if *unique { "UNIQUE " } else { "" },
                            self.ident(&iname),
                            self.cols_text(cols)
                        ));
                    }
                }
                Item::Raw(text) => lines.push(text.clone()),
                Item::Other(text) => {
                    self.nc(format!("table item not converted: {text}"));
                    lines.push(format!("-- {}", one_line(text)));
                }
            }
        }
        if !pk.is_empty() && !inline_pk && self.tf != Kind::Clickhouse {
            lines.push(format!(
                "{}PRIMARY KEY ({})",
                pk_name
                    .as_ref()
                    .map(|n| format!("CONSTRAINT {} ", self.ident(n)))
                    .unwrap_or_default(),
                self.cols_text(&pk)
            ));
        }
        for (n, cols) in &uniques {
            if self.tf == Kind::Clickhouse {
                self.nc(format!(
                    "UNIQUE ({}): ClickHouse does not enforce unique keys",
                    cols.iter()
                        .map(|c| c.0.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                continue;
            }
            lines.push(format!(
                "{}UNIQUE ({})",
                n.as_ref()
                    .map(|n| format!("CONSTRAINT {} ", self.ident(n)))
                    .unwrap_or_default(),
                self.cols_text(cols)
            ));
        }
        for f in &fks {
            if self.tf == Kind::Clickhouse {
                self.nc(format!(
                    "FOREIGN KEY ({}) REFERENCES {}: ClickHouse has no foreign keys",
                    f.columns
                        .iter()
                        .map(|c| c.0.clone())
                        .collect::<Vec<_>>()
                        .join(", "),
                    f.table.last()
                ));
                continue;
            }
            let text = self.fk_text(f);
            lines.push(text);
        }
        for (n, e) in &checks {
            let e = self.expr(e.clone());
            let body = self.flat(&e);
            let body = body.trim();
            lines.push(format!(
                "{}CHECK ({body})",
                n.as_ref()
                    .map(|n| format!("CONSTRAINT {} ", self.ident(n)))
                    .unwrap_or_default()
            ));
        }
        // the statement
        let mut head = String::from("CREATE ");
        if or_replace && matches!(self.tf, Kind::Clickhouse | Kind::Duckdb) {
            head.push_str("OR REPLACE ");
        }
        if temp {
            if self.tf == Kind::Mssql {
                self.nc("temporary tables are #name tables on SQL Server: TEMPORARY removed");
            } else {
                head.push_str(if self.tf == Kind::Mysql || self.tf == Kind::Clickhouse {
                    "TEMPORARY "
                } else {
                    "TEMP "
                });
            }
        }
        head.push_str("TABLE ");
        if if_not {
            if self.tf == Kind::Mssql {
                self.note("SQL Server has no CREATE TABLE IF NOT EXISTS: IF NOT EXISTS removed");
            } else {
                head.push_str("IF NOT EXISTS ");
            }
        }
        let mut sql = format!("{head}{tname} (\n    {}\n)", join_lines(&lines));
        let mut tail: Vec<String> = Vec::new();
        if self.tf == Kind::Mysql {
            tail.extend(opts.kept.clone());
            if let Some(c) = &opts.comment {
                tail.push(format!("COMMENT = {}", self.lit(c, false)));
            }
            if let Some(s) = &opts.start {
                if !opts
                    .kept
                    .iter()
                    .any(|k| k.to_uppercase().starts_with("AUTO_INCREMENT"))
                {
                    tail.push(format!("AUTO_INCREMENT = {s}"));
                }
            }
        } else if self.tf == Kind::Clickhouse {
            if !opts.kept.is_empty() {
                tail.extend(opts.kept.clone());
            } else {
                let order = if pk.is_empty() {
                    "tuple()".to_string()
                } else {
                    format!("({})", self.cols_text(&pk))
                };
                tail.push(format!("ENGINE = MergeTree\nORDER BY {order}"));
                self.note(if pk.is_empty() { "ENGINE = MergeTree ORDER BY tuple() added (the table had no primary key)".to_string() } else { "ENGINE = MergeTree added; the primary key became the sorting key (ClickHouse does not enforce it as unique)".to_string() });
            }
            if let Some(c) = &opts.comment {
                tail.push(format!("COMMENT {}", self.lit(c, false)));
            }
        } else {
            tail.extend(opts.kept.clone());
            if let Some(c) = &opts.comment {
                self.table_comment(&tname, c, &mut after);
            }
        }
        if !tail.is_empty() {
            sql.push(' ');
            sql.push_str(&tail.join(" "));
        }
        let mut out = before;
        out.push(sql);
        out.extend(after);
        out
    }

    fn table_comment(&mut self, tname: &str, c: &str, after: &mut Vec<String>) {
        match self.tf {
            Kind::Postgres | Kind::Duckdb => after.push(format!("COMMENT ON TABLE {tname} IS {}", self.lit(c, false))),
            Kind::Mssql => self.nc(format!("table comment {}: SQL Server keeps comments as extended properties (sp_addextendedproperty)", self.lit(c, false))),
            _ => self.note(format!("{} has no table comments: {}", self.to.label(), self.lit(c, false))),
        }
    }

    fn fk_text(&mut self, f: &FkDef) -> String {
        let mut s = format!(
            "{}FOREIGN KEY ({}) REFERENCES {}{}",
            f.name
                .as_ref()
                .map(|n| format!("CONSTRAINT {} ", self.ident(n)))
                .unwrap_or_default(),
            self.cols_text(&f.columns),
            self.name_text(&f.table),
            if f.ref_columns.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.cols_text(&f.ref_columns))
            }
        );
        for (what, a) in [("DELETE", &f.on_delete), ("UPDATE", &f.on_update)] {
            let Some(a) = a else { continue };
            let mut a = a.clone();
            if self.tf == Kind::Mssql && a == "RESTRICT" {
                a = "NO ACTION".into();
                self.note("SQL Server has no RESTRICT: NO ACTION is used");
            }
            if self.tf == Kind::Duckdb && !["NO ACTION", "RESTRICT"].contains(&a.as_str()) {
                self.nc(format!(
                    "ON {what} {a}: DuckDB foreign keys have no actions"
                ));
                continue;
            }
            if self.tf == Kind::Mysql && a == "SET DEFAULT" {
                self.note("InnoDB does not support ON ... SET DEFAULT");
            }
            s.push_str(&format!(" ON {what} {a}"));
        }
        if let Some(d) = &f.deferrable {
            s.push_str(&format!(" {d}"));
        }
        s
    }

    /// One item of the column list.
    fn item(&mut self, it: &[N]) -> Item {
        let mut cur = Cur::new(it);
        let mut cname = None;
        if cur.is("CONSTRAINT") {
            cur.next();
            cname = cur.next().and_then(part_of);
        }
        let text = self.flat(it);
        match cur.kw().as_deref() {
            Some("PRIMARY") if is_kw(cur.peek_at(1), "KEY") => {
                cur.k += 2;
                let _ = cur.eat("CLUSTERED") || cur.eat("NONCLUSTERED");
                let cols = self.col_list(&mut cur);
                self.dropped_rest(&cur, "primary key");
                Item::Pk(cname, cols)
            }
            Some("UNIQUE") => {
                cur.next();
                let _ = cur.eat("KEY") || cur.eat("INDEX");
                let _ = cur.eat("CLUSTERED") || cur.eat("NONCLUSTERED");
                let mut n = cname;
                if !matches!(cur.peek(), Some(N::G(_))) {
                    n = cur.next().and_then(part_of).or(n);
                }
                let cols = self.col_list(&mut cur);
                self.dropped_rest(&cur, "unique key");
                Item::Unique(n, cols)
            }
            Some("KEY") | Some("INDEX") => {
                cur.next();
                let n = if !matches!(cur.peek(), Some(N::G(_))) {
                    cur.next().and_then(part_of)
                } else {
                    None
                };
                let cols = self.col_list(&mut cur);
                Item::Index(n, cols, false)
            }
            Some("FULLTEXT") | Some("SPATIAL") if self.tf == Kind::Mysql => Item::Raw(text),
            Some("FOREIGN") if is_kw(cur.peek_at(1), "KEY") => {
                cur.k += 2;
                if !matches!(cur.peek(), Some(N::G(_))) {
                    cur.next();
                }
                let columns = self.col_list(&mut cur);
                let mut f = self.references(&mut cur);
                f.name = cname;
                f.columns = columns;
                Item::Fk(f)
            }
            Some("CHECK") => {
                cur.next();
                let e = match cur.next() {
                    Some(N::G(g)) => g.clone(),
                    _ => Vec::new(),
                };
                Item::Check(cname, e)
            }
            Some("FULLTEXT") | Some("SPATIAL") | Some("PERIOD") | Some("EXCLUDE")
            | Some("LIKE") => Item::Other(text),
            _ if cname.is_some() => Item::Other(text),
            _ => match self.coldef(it) {
                Some(c) => Item::Column(c),
                None => Item::Other(text),
            },
        }
    }

    /// What follows a constraint that only one engine understands (WITH (...), ON [PRIMARY], USING BTREE).
    fn dropped_rest(&mut self, cur: &Cur, what: &str) {
        if !cur.done() && self.ff != self.tf {
            let rest = self.flat(&cur.rest());
            self.note(format!("{what} options dropped: {}", one_line(&rest)));
        }
    }

    /// (a, b DESC, c(10)) -> the names.
    fn col_list(&mut self, cur: &mut Cur) -> Vec<(String, bool)> {
        let Some(N::G(g)) = cur.peek() else {
            return Vec::new();
        };
        cur.next();
        let mut out = Vec::new();
        for c in split_commas(g) {
            let c = trim(c);
            let mut cc = Cur::new(&c);
            if let Some(p) = cc.next().and_then(part_of) {
                if matches!(cc.peek(), Some(N::G(_))) && self.tf != Kind::Mysql {
                    self.note(format!("index prefix length on {} dropped", p.0));
                }
                out.push(p);
            }
        }
        out
    }

    /// REFERENCES t (cols) [ON DELETE a] [ON UPDATE b] ...
    fn references(&mut self, cur: &mut Cur) -> FkDef {
        let mut f = FkDef::default();
        if !cur.eat("REFERENCES") {
            return f;
        }
        f.table = read_name(cur).unwrap_or_default();
        if matches!(cur.peek(), Some(N::G(_))) {
            f.ref_columns = self.col_list(cur);
        }
        loop {
            if cur.eat_seq(&["ON", "DELETE"]) {
                f.on_delete = Some(self.fk_action(cur));
            } else if cur.eat_seq(&["ON", "UPDATE"]) {
                f.on_update = Some(self.fk_action(cur));
            } else if cur.eat("MATCH") {
                let m = cur.next().and_then(kw).unwrap_or_default();
                if self.ff != self.tf {
                    self.note(format!("MATCH {m} dropped"));
                }
            } else if cur.is("DEFERRABLE") || cur.is_seq_not_deferrable() || cur.is("INITIALLY") {
                let mut words = Vec::new();
                while let Some(w) = cur.kw().filter(|w| {
                    ["DEFERRABLE", "NOT", "INITIALLY", "DEFERRED", "IMMEDIATE"]
                        .contains(&w.as_str())
                }) {
                    words.push(w);
                    cur.next();
                }
                if matches!(self.tf, Kind::Postgres | Kind::Sqlite) {
                    f.deferrable = Some(words.join(" "));
                } else {
                    self.note(format!(
                        "{} dropped: {} checks foreign keys at once",
                        words.join(" "),
                        self.to.label()
                    ));
                }
            } else {
                break;
            }
        }
        f
    }

    fn fk_action(&mut self, cur: &mut Cur) -> String {
        let a = cur.next().and_then(kw).unwrap_or_default();
        match a.as_str() {
            "SET" | "NO" => {
                let b = cur.next().and_then(kw).unwrap_or_default();
                format!("{a} {b}")
            }
            _ => a,
        }
    }

    /// name type [constraints...]
    fn coldef(&mut self, it: &[N]) -> Option<ColDef> {
        let mut cur = Cur::new(it);
        let name = part_of(cur.next()?)?;
        let mut c = ColDef {
            name,
            ..Default::default()
        };
        // the type: up to the first constraint word
        let tstart = cur.k;
        let mut first = true;
        while let Some(n) = cur.peek() {
            let stop = match kw(n) {
                Some(w) => COL_KW.contains(&w.as_str()) && !(first && w == "CHARACTER"),
                None => {
                    !(matches!(n, N::G(_) | N::T(Tk::Ident(_)) | N::T(Tk::Num(_)))
                        || is_op(Some(n), "[")
                        || is_op(Some(n), "]"))
                }
            };
            if stop {
                break;
            }
            first = false;
            cur.next();
        }
        c.type_text = self.type_of(&cur.span(tstart, cur.k));
        let tl = c.type_text.to_lowercase();
        if (self.ff == Kind::Postgres || self.ff == Kind::Duckdb)
            && [
                "serial",
                "bigserial",
                "smallserial",
                "serial4",
                "serial8",
                "serial2",
            ]
            .contains(&tl.as_str())
        {
            c.auto = true;
            c.type_text = match tl.as_str() {
                "bigserial" | "serial8" => "bigint",
                "smallserial" | "serial2" => "smallint",
                _ => "integer",
            }
            .into();
            c.not_null = true;
        }
        if self.ff == Kind::Mysql && tl == "serial" {
            c.auto = true;
            c.not_null = true;
            c.unique = true;
            c.type_text = "bigint unsigned".into();
        }
        let mut cname: Option<(String, bool)> = None;
        while !cur.done() {
            let w = cur.kw().unwrap_or_default();
            match w.as_str() {
                "NOT" if is_kw(cur.peek_at(1), "NULL") => {
                    cur.k += 2;
                    c.not_null = true;
                }
                "NULL" => {
                    cur.next();
                }
                "CONSTRAINT" => {
                    cur.next();
                    cname = cur.next().and_then(part_of);
                    continue;
                }
                "DEFAULT" => {
                    cur.next();
                    let start = cur.k;
                    self.skip_expr(&mut cur);
                    let d = cur.span(start, cur.k);
                    c.default = Some(d);
                }
                "PRIMARY" => {
                    cur.k += 2;
                    let _ = cur.eat("ASC") || cur.eat("DESC");
                    let _ = cur.eat("CLUSTERED") || cur.eat("NONCLUSTERED");
                    if cur.eat("AUTOINCREMENT") {
                        c.auto = true;
                    }
                    if cur.eat_seq(&["ON", "CONFLICT"]) {
                        let what = cur.next().and_then(kw).unwrap_or_default();
                        self.note(format!("ON CONFLICT {what} of the primary key dropped"));
                    }
                    c.pk = true;
                    // SQLite: INTEGER PRIMARY KEY is the rowid, which numbers rows by itself
                    if self.ff == Kind::Sqlite
                        && c.type_text.eq_ignore_ascii_case("integer")
                        && !c.auto
                        && self.tf != Kind::Sqlite
                    {
                        c.auto = true;
                        self.note(format!(
                            "{} INTEGER PRIMARY KEY (the rowid) became an auto-increment column",
                            c.name.0
                        ));
                    }
                }
                "KEY" => {
                    cur.next();
                    c.pk = true;
                }
                "UNIQUE" => {
                    cur.next();
                    cur.eat("KEY");
                    c.unique = true;
                }
                "REFERENCES" => {
                    let mut f = self.references(&mut cur);
                    f.name = cname.take();
                    c.references = Some(f);
                }
                "CHECK" => {
                    cur.next();
                    if let Some(N::G(g)) = cur.next() {
                        c.checks.push((cname.take(), g.clone()));
                    }
                }
                "AUTO_INCREMENT" | "AUTOINCREMENT" => {
                    cur.next();
                    c.auto = true;
                }
                "IDENTITY" => {
                    cur.next();
                    c.auto = true;
                    if let Some(N::G(g)) = cur.peek() {
                        let a = split_commas(g);
                        if let Some(s) = a.first() {
                            let s = self.flat(&trim(s.clone()));
                            if s != "1" {
                                c.start = Some(s);
                            }
                        }
                        cur.next();
                    }
                }
                "GENERATED" => {
                    cur.next();
                    let _ = cur.eat("ALWAYS") || cur.eat_seq(&["BY", "DEFAULT"]);
                    cur.eat_seq(&["ON", "NULL"]);
                    cur.eat("AS");
                    if cur.eat("IDENTITY") {
                        c.auto = true;
                        if let Some(N::G(g)) = cur.peek() {
                            let t = self.flat(g);
                            if let Some(m) = regex::Regex::new(r"(?i)start\s+(?:with\s+)?(\d+)")
                                .expect("regex")
                                .captures(&t)
                            {
                                c.start = Some(m[1].to_string());
                            }
                            cur.next();
                        }
                    } else if let Some(N::G(g)) = cur.next() {
                        let stored = cur.eat("STORED") || cur.eat("PERSISTED");
                        cur.eat("VIRTUAL");
                        c.generated = Some((g.clone(), stored));
                    }
                }
                "AS" => {
                    // SQL Server computed column / MySQL short form
                    cur.next();
                    if let Some(N::G(g)) = cur.next() {
                        let stored = cur.eat("STORED") || cur.eat("PERSISTED");
                        cur.eat("VIRTUAL");
                        c.generated = Some((g.clone(), stored));
                    }
                }
                "MATERIALIZED" | "ALIAS" | "EPHEMERAL" => {
                    cur.next();
                    let start = cur.k;
                    self.skip_expr(&mut cur);
                    let e = cur.span(start, cur.k);
                    if w == "MATERIALIZED" {
                        c.generated = Some((e, true));
                    } else {
                        self.nc(format!(
                            "ClickHouse {w} column {} is not converted",
                            c.name.0
                        ));
                    }
                }
                "COLLATE" => {
                    cur.next();
                    let coll = cur
                        .next()
                        .map(|n| self.flat(std::slice::from_ref(n)))
                        .unwrap_or_default();
                    if self.ff != self.tf {
                        self.note(format!("collation {coll} of {} dropped", c.name.0));
                    }
                }
                "CHARACTER" | "CHARSET" => {
                    cur.next();
                    cur.eat("SET");
                    let cs = cur
                        .next()
                        .map(|n| self.flat(std::slice::from_ref(n)))
                        .unwrap_or_default();
                    if self.tf != Kind::Mysql {
                        self.note(format!("character set {cs} of {} dropped", c.name.0));
                    }
                }
                "COMMENT" => {
                    cur.next();
                    if let Some(N::T(Tk::Str(s, _))) = cur.next() {
                        c.comment = Some(s.clone());
                    }
                }
                "ON" if is_kw(cur.peek_at(1), "UPDATE") => {
                    cur.k += 2;
                    let start = cur.k;
                    self.skip_expr(&mut cur);
                    c.on_update = Some(self.flat(&cur.span(start, cur.k)).trim().to_string());
                }
                "STORED" | "VIRTUAL" | "PERSISTED" | "VISIBLE" | "INVISIBLE" | "SPARSE"
                | "ROWGUIDCOL" | "FILESTREAM" => {
                    cur.next();
                    if self.ff != self.tf
                        && !["STORED", "VIRTUAL", "PERSISTED"].contains(&w.as_str())
                    {
                        self.note(format!("{w} of {} dropped", c.name.0));
                    }
                }
                "CODEC" | "TTL" | "COLUMN_FORMAT" | "STORAGE" | "SRID" => {
                    cur.next();
                    let start = cur.k;
                    self.skip_expr(&mut cur);
                    if self.ff != self.tf {
                        let what = self.flat(&cur.span(start, cur.k));
                        self.note(format!("{w} {} of {} dropped", what.trim(), c.name.0));
                    }
                }
                _ => {
                    let n = cur.next();
                    let text = n
                        .map(|n| self.flat(std::slice::from_ref(n)))
                        .unwrap_or_default();
                    self.nc(format!("column {}: {text} is not converted", c.name.0));
                }
            }
        }
        if c.auto {
            c.not_null = true;
        }
        // PostgreSQL / DuckDB: DEFAULT nextval('seq') is a sequence-numbered column
        if let Some(d) = &c.default {
            let t = self.flat(d).to_lowercase();
            if t.contains("nextval(")
                && self.ff != self.tf
                && matches!(self.ff, Kind::Postgres | Kind::Duckdb)
            {
                c.auto = true;
                c.default = None;
                self.note(format!(
                    "{}: DEFAULT {} became an auto-increment column",
                    c.name.0,
                    one_line(&t)
                ));
            }
        }
        Some(c)
    }

    /// Moves the cursor over one expression (DEFAULT, ON UPDATE): a value, a call, a group, with operators.
    fn skip_expr(&mut self, cur: &mut Cur) {
        loop {
            // a sign
            while is_op(cur.peek(), "-") || is_op(cur.peek(), "+") {
                cur.next();
            }
            match cur.next() {
                Some(N::T(Tk::Word(_))) => {
                    if matches!(cur.peek(), Some(N::G(_))) {
                        cur.next();
                    }
                }
                Some(_) => {}
                None => return,
            }
            // :: type
            while is_op(cur.peek(), "::") {
                cur.next();
                cur.next();
                while cur.kw().is_some_and(|w| {
                    ["PRECISION", "VARYING", "WITH", "WITHOUT", "TIME", "ZONE"]
                        .contains(&w.as_str())
                }) {
                    cur.next();
                }
                if matches!(cur.peek(), Some(N::G(_))) {
                    cur.next();
                }
            }
            let more = ["||", "+", "-", "*", "/", "%"]
                .iter()
                .any(|o| is_op(cur.peek(), o));
            if !more {
                return;
            }
            cur.next();
        }
    }

    /// The text of one column (comment lines first), statements before / after the table, and whether the column
    /// carries the primary key itself (SQLite AUTOINCREMENT).
    fn column(
        &mut self,
        c: &ColDef,
        tname: &str,
        table: &str,
        in_pk: bool,
        single_pk: bool,
        start: Option<String>,
    ) -> (Vec<String>, Vec<String>, Vec<String>, bool) {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut lines = Vec::new();
        let col = self.ident(&c.name);
        let mut ty = if c.type_text.is_empty() {
            String::new()
        } else {
            self.map(&c.type_text, &format!("column {}", c.name.0))
        };
        if c.type_text.is_empty() && c.generated.is_none() && self.tf != Kind::Sqlite {
            ty = self.map("text", &format!("column {}", c.name.0));
            self.note(format!("column {} had no type: {ty} used", c.name.0));
        }
        let mut parts: Vec<String> = vec![col.clone()];
        let mut inline_pk = false;
        let start = c.start.clone().or(start);
        // generated columns
        if let Some((e, stored)) = &c.generated {
            let e = self.expr(e.clone());
            let body = self.flat(&e).trim().to_string();
            if ty.is_empty() && self.tf != Kind::Mssql {
                self.nc(format!(
                    "computed column {} AS ({body}) has no type to convert",
                    c.name.0
                ));
                lines.push(format!("-- {} AS ({body})", c.name.0));
                return (lines, before, after, false);
            }
            match self.tf {
                Kind::Mssql => parts.push(format!(
                    "AS ({body}){}",
                    if *stored { " PERSISTED" } else { "" }
                )),
                Kind::Clickhouse => parts.push(format!("{ty} MATERIALIZED {body}")),
                Kind::Postgres => {
                    parts.push(format!("{ty} GENERATED ALWAYS AS ({body}) STORED"));
                    if !stored {
                        self.note(format!("{}: PostgreSQL computes generated columns when they are written (STORED)", c.name.0));
                    }
                }
                Kind::Duckdb => parts.push(format!("{ty} GENERATED ALWAYS AS ({body}) VIRTUAL")),
                _ => parts.push(format!(
                    "{ty} GENERATED ALWAYS AS ({body}) {}",
                    if *stored { "STORED" } else { "VIRTUAL" }
                )),
            }
            if c.not_null && self.tf != Kind::Mssql && self.tf != Kind::Clickhouse {
                parts.push("NOT NULL".into());
            }
            lines.push(parts.join(" "));
            return (lines, before, after, false);
        }
        let mut auto = c.auto;
        if auto {
            match self.tf {
                Kind::Clickhouse => {
                    self.nc(format!("auto-increment of {}: ClickHouse has none (use generateSerialID() or a UUID)", c.name.0));
                    auto = false;
                }
                Kind::Sqlite if !(in_pk && single_pk) => {
                    self.nc(format!("auto-increment of {}: SQLite has it only for a single-column INTEGER PRIMARY KEY", c.name.0));
                    auto = false;
                }
                _ => {}
            }
        }
        // ClickHouse: nullability is part of the type
        if self.tf == Kind::Clickhouse && !c.not_null && !in_pk && !ty.is_empty() {
            ty = typemap::clickhouse_nullable(&ty);
        }
        if auto {
            let int_like = |t: &str| {
                let l = t.to_lowercase();
                [
                    "tinyint",
                    "smallint",
                    "mediumint",
                    "int",
                    "integer",
                    "bigint",
                ]
                .iter()
                .any(|x| l.starts_with(x))
            };
            match self.tf {
                Kind::Mysql => {
                    if !int_like(&ty) {
                        ty = "bigint unsigned".into();
                    }
                    parts.push(ty.clone());
                    parts.push("NOT NULL AUTO_INCREMENT".into());
                    if !in_pk && !c.unique {
                        parts.push("UNIQUE".into());
                    }
                }
                Kind::Postgres => {
                    if !int_like(&ty) {
                        self.note(format!(
                            "{}: identity columns are integers: bigint used instead of {ty}",
                            c.name.0
                        ));
                        ty = "bigint".into();
                    }
                    parts.push(ty.clone());
                    parts.push(format!(
                        "GENERATED BY DEFAULT AS IDENTITY{}",
                        start
                            .as_ref()
                            .map(|s| format!(" (START WITH {s})"))
                            .unwrap_or_default()
                    ));
                    parts.push("NOT NULL".into());
                }
                Kind::Sqlite => {
                    parts.push("INTEGER PRIMARY KEY AUTOINCREMENT".into());
                    inline_pk = true;
                    if start.is_some() {
                        self.note("the start value of AUTOINCREMENT is kept in sqlite_sequence: not converted");
                    }
                }
                Kind::Mssql => {
                    if !int_like(&ty) && !ty.to_lowercase().starts_with("decimal") {
                        ty = "bigint".into();
                    }
                    parts.push(ty.clone());
                    parts.push(format!(
                        "IDENTITY({},1)",
                        start.clone().unwrap_or_else(|| "1".into())
                    ));
                    parts.push("NOT NULL".into());
                }
                Kind::Duckdb => {
                    let seq = format!("{table}_{}_seq", c.name.0);
                    before.push(format!(
                        "CREATE SEQUENCE IF NOT EXISTS {}{}",
                        self.qi(&seq),
                        start
                            .as_ref()
                            .map(|s| format!(" START {s}"))
                            .unwrap_or_default()
                    ));
                    parts.push(ty.clone());
                    parts.push(format!("DEFAULT nextval({})", self.lit(&seq, false)));
                    parts.push("NOT NULL".into());
                }
                _ => {}
            }
        } else {
            if !ty.is_empty() {
                parts.push(ty.clone());
            }
            if let Some(d) = &c.default {
                let d = self.default_text(d, &ty, &c.name.0);
                if !d.is_empty() {
                    parts.push(format!("DEFAULT {d}"));
                }
            }
            if c.not_null && self.tf != Kind::Clickhouse {
                parts.push("NOT NULL".into());
            }
        }
        if let Some(u) = &c.on_update {
            if self.tf == Kind::Mysql {
                parts.push(format!("ON UPDATE {u}"));
            } else {
                self.nc(format!(
                    "ON UPDATE {u} of column {}: {} needs a trigger for it",
                    c.name.0,
                    self.to.label()
                ));
            }
        }
        if let Some(cm) = &c.comment {
            match self.tf {
                Kind::Mysql | Kind::Clickhouse => {
                    parts.push(format!("COMMENT {}", self.lit(cm, false)))
                }
                Kind::Postgres | Kind::Duckdb => after.push(format!(
                    "COMMENT ON COLUMN {tname}.{col} IS {}",
                    self.lit(cm, false)
                )),
                Kind::Mssql => self.nc(format!(
                    "comment of column {}: {} (SQL Server keeps comments as extended properties)",
                    c.name.0,
                    self.lit(cm, false)
                )),
                _ => self.note(format!(
                    "{} has no column comments: {} {}",
                    self.to.label(),
                    c.name.0,
                    self.lit(cm, false)
                )),
            }
        }
        lines.push(parts.join(" "));
        (lines, before, after, inline_pk)
    }

    /// A DEFAULT expression for the target, fitted to the column's new type.
    fn default_text(&mut self, d: &[N], ty: &str, col: &str) -> String {
        let mut d = trim(d.to_vec());
        // ((0)) / ('x'): the parentheses SQL Server adds
        while let [N::G(g)] = d.as_slice() {
            let inner = trim(g.clone());
            let simple = matches!(
                inner.as_slice(),
                [N::G(_)]
                    | [N::T(Tk::Num(_) | Tk::Str(..) | Tk::Word(_))]
                    | [N::T(Tk::Op(_)), N::T(Tk::Num(_))]
            );
            if simple {
                d = inner;
            } else {
                break;
            }
        }
        let mut d = trim(self.expr(d));
        // (now()) after conversion: the target adds parentheses where it needs them
        while let [N::G(g)] = d.as_slice() {
            let inner = trim(g.clone());
            let s = sig(&inner);
            let call = s.len() == 2
                && matches!(inner[s[0]], N::T(Tk::Word(_)))
                && matches!(inner[s[1]], N::G(_));
            if s.len() == 1 || call {
                d = inner;
            } else {
                break;
            }
        }
        let text = self.flat(&d).trim().to_string();
        let tl = ty.to_lowercase();
        let bool_target = tl == "boolean" || tl == "bool" || tl.starts_with("nullable(bool");
        let up = text.to_uppercase();
        if bool_target {
            match up.trim_matches('\'').trim_start_matches("B'") {
                "1" | "TRUE" | "T" | "Y" => {
                    return if self.tf == Kind::Clickhouse {
                        "true".into()
                    } else {
                        "TRUE".into()
                    }
                }
                "0" | "FALSE" | "F" | "N" => {
                    return if self.tf == Kind::Clickhouse {
                        "false".into()
                    } else {
                        "FALSE".into()
                    }
                }
                _ => {}
            }
        }
        if up == "NULL" {
            return "NULL".into();
        }
        let literal = matches!(
            d.as_slice(),
            [N::T(Tk::Num(_) | Tk::Str(..) | Tk::Hex(_))] | [N::T(Tk::Op(_)), N::T(Tk::Num(_))]
        ) || [
            "CURRENT_TIMESTAMP",
            "CURRENT_DATE",
            "CURRENT_TIME",
            "TRUE",
            "FALSE",
            "1",
            "0",
            "LOCALTIMESTAMP",
        ]
        .contains(&up.as_str());
        if literal {
            return text;
        }
        if text.to_lowercase().contains("nextval(") && !self.pg_like() {
            self.nc(format!("DEFAULT {text} of column {col} is not converted"));
            return String::new();
        }
        match self.tf {
            Kind::Sqlite => format!("({text})"),
            Kind::Mysql if !(up == "NOW()" || up.starts_with("CURRENT_TIMESTAMP(")) => {
                format!("({text})")
            }
            _ => text,
        }
    }

    /// The options after the column list: what stays, the table comment, the auto-increment start.
    fn table_options(&mut self, options: &[N]) -> TableOpts {
        let mut o = TableOpts::default();
        let text = self
            .flat(options)
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_string();
        if text.is_empty() {
            return o;
        }
        if self.ff == self.tf {
            o.kept.push(text);
            return o;
        }
        const START: &[&str] = &[
            "ENGINE",
            "DEFAULT",
            "CHARSET",
            "CHARACTER",
            "COLLATE",
            "COMMENT",
            "AUTO_INCREMENT",
            "ROW_FORMAT",
            "ORDER",
            "PRIMARY",
            "PARTITION",
            "SETTINGS",
            "TEXTIMAGE_ON",
            "WITHOUT",
            "STRICT",
            "WITH",
            "ON",
            "TTL",
            "SAMPLE",
            "INHERITS",
            "TABLESPACE",
            "KEY_BLOCK_SIZE",
            "STATS_PERSISTENT",
            "STATS_AUTO_RECALC",
            "MAX_ROWS",
            "MIN_ROWS",
            "PACK_KEYS",
            "CHECKSUM",
            "DELAY_KEY_WRITE",
            "INSERT_METHOD",
            "ENCRYPTION",
            "COMPRESSION",
            "AVG_ROW_LENGTH",
            "USING",
        ];
        // the options: a new one starts at one of START (DEFAULT CHARSET is one option) or after a comma
        let mut groups: Vec<Vec<N>> = Vec::new();
        let mut prev: Option<String> = None;
        for n in options {
            if !is_sig(n) {
                if let Some(g) = groups.last_mut() {
                    g.push(n.clone());
                }
                continue;
            }
            if is_op(Some(n), ",") || is_op(Some(n), ";") {
                groups.push(Vec::new());
                prev = None;
                continue;
            }
            let w = kw(n);
            let starts = w.as_ref().is_some_and(|w| START.contains(&w.as_str()))
                && !prev.as_ref().is_some_and(|p| {
                    p == "DEFAULT"
                        || p == "CHARACTER"
                        || p == "="
                        || p == "ORDER"
                        || p == "PRIMARY"
                        || p == "PARTITION"
                });
            if starts || groups.is_empty() {
                groups.push(Vec::new());
            }
            if let Some(g) = groups.last_mut() {
                g.push(n.clone());
            }
            prev = Some(w.unwrap_or_else(|| {
                if is_op(Some(n), "=") {
                    "=".into()
                } else {
                    String::new()
                }
            }));
        }
        let mut dropped: Vec<String> = Vec::new();
        for g in groups {
            let g = trim(g);
            if g.is_empty() {
                continue;
            }
            let s = sig(&g);
            let first = kw(&g[s[0]]).unwrap_or_default();
            let value = s
                .iter()
                .rev()
                .map(|&i| &g[i])
                .find(|n| !is_op(Some(n), "="));
            match first.as_str() {
                "COMMENT" => {
                    if let Some(N::T(Tk::Str(c, _))) = value {
                        o.comment = Some(c.clone());
                    }
                }
                "AUTO_INCREMENT" => o.start = value.map(|n| self.flat(std::slice::from_ref(n))),
                "PARTITION" | "INHERITS" | "TABLESPACE" => {
                    let t = self.flat(&g);
                    self.nc(format!("table option not converted: {}", one_line(&t)));
                }
                _ => dropped.push(one_line(&self.flat(&g))),
            }
        }
        if !dropped.is_empty() {
            self.note(format!("table options dropped: {}", dropped.join(" ")));
        }
        o
    }

    // ----- CREATE INDEX -----

    fn create_index(&mut self, nodes: &[N]) -> Vec<String> {
        let mut cur = Cur::new(nodes);
        cur.eat("CREATE");
        let unique = cur.eat("UNIQUE");
        let mut kind = None;
        for w in ["CLUSTERED", "NONCLUSTERED", "FULLTEXT", "SPATIAL", "BITMAP"] {
            if cur.eat(w) {
                kind = Some(w);
            }
        }
        cur.eat("INDEX");
        let concurrently = cur.eat("CONCURRENTLY");
        let if_not = cur.eat_seq(&["IF", "NOT", "EXISTS"]);
        let name = if cur.is("ON") {
            None
        } else {
            read_name(&mut cur)
        };
        if !cur.eat("ON") {
            self.nc("the index could not be read");
            return vec![self.flat(nodes)];
        }
        let Some(table) = read_name(&mut cur) else {
            return vec![self.flat(nodes)];
        };
        let mut using = None;
        if cur.eat("USING") {
            using = cur.next().and_then(kw);
        }
        let Some(N::G(cols)) = cur.next() else {
            return vec![self.flat(nodes)];
        };
        let mut ufter = None;
        if cur.eat("USING") {
            ufter = cur.next().and_then(kw);
        }
        let using = using.or(ufter);
        // the columns (with ASC / DESC, expressions converted, prefix lengths dropped)
        let mut col_text = Vec::new();
        for c in split_commas(cols) {
            let c = trim(c);
            let cs = sig(&c);
            let name = cs.first().and_then(|&i| part_of(&c[i]));
            let mut k = 1;
            let mut prefix = None;
            if self.ff == Kind::Mysql && cs.get(1).is_some_and(|&i| matches!(c[i], N::G(_))) {
                prefix = Some(self.flat(std::slice::from_ref(&c[cs[1]])));
                k = 2;
            }
            let dir = cs
                .get(k)
                .and_then(|&i| kw(&c[i]))
                .filter(|w| w == "ASC" || w == "DESC");
            if dir.is_some() {
                k += 1;
            }
            match name {
                Some(p) if k >= cs.len() && !matches!(c[cs[0]], N::T(Tk::Str(..))) => {
                    let mut t = self.ident(&p);
                    if let Some(len) = prefix {
                        if self.tf == Kind::Mysql {
                            t.push_str(&format!("({len})"));
                        } else {
                            self.note(format!("index prefix length on {} dropped", p.0));
                        }
                    }
                    if let Some(d) = dir {
                        t.push(' ');
                        t.push_str(&d);
                    }
                    col_text.push(t);
                }
                _ => {
                    let e = self.expr(c.clone());
                    let mut t = self.flat(&e).trim().to_string();
                    if self.tf == Kind::Mysql {
                        t = format!("({t})");
                    }
                    col_text.push(t);
                }
            }
        }
        let rest = cur.rest();
        let mut include = None;
        let mut where_ = None;
        let mut extra = Vec::new();
        let mut rc = Cur::new(&rest);
        while !rc.done() {
            if rc.eat("INCLUDE") {
                include = rc.next().cloned();
            } else if rc.eat("WHERE") {
                let start = rc.k;
                while !rc.done() && !rc.is("WITH") && !(rc.is("ON") && self.ff == Kind::Mssql) {
                    rc.next();
                }
                where_ = Some(rc.span(start, rc.k));
            } else {
                let n = rc.next();
                extra.push(
                    n.map(|n| self.flat(std::slice::from_ref(n)))
                        .unwrap_or_default(),
                );
            }
        }
        if self.tf == Kind::Clickhouse {
            self.nc("ClickHouse has no secondary B-tree indexes (data skipping indexes: ALTER TABLE ... ADD INDEX ... TYPE minmax)");
            return vec![self.flat(nodes)];
        }
        if let Some(k) = kind {
            if self.ff != self.tf {
                match k {
                    "FULLTEXT" | "SPATIAL" if self.tf != Kind::Mysql => {
                        self.nc(format!("{k} index is not converted"));
                        return vec![self.flat(nodes)];
                    }
                    _ => self.note(format!("{k} dropped")),
                }
            }
        }
        let mut s = format!("CREATE {}INDEX ", if unique { "UNIQUE " } else { "" });
        if concurrently {
            if self.tf == Kind::Postgres {
                s.push_str("CONCURRENTLY ");
            } else {
                self.note("CONCURRENTLY dropped");
            }
        }
        if if_not {
            if matches!(self.tf, Kind::Mssql | Kind::Mysql) {
                self.note(format!(
                    "{} has no CREATE INDEX IF NOT EXISTS (MariaDB has): IF NOT EXISTS removed",
                    self.to.label()
                ));
            } else {
                s.push_str("IF NOT EXISTS ");
            }
        }
        let iname = name
            .clone()
            .unwrap_or_else(|| Name::simple(&format!("{}_idx", table.last()), false));
        // an index name lives in a schema on PostgreSQL, in its table elsewhere
        let iname_text = if self.tf == Kind::Postgres && iname.parts.len() > 1 {
            self.name_text(&iname)
        } else {
            self.ident(iname.parts.last().unwrap_or(&(String::new(), false)))
        };
        s.push_str(&format!("{iname_text} ON {}", self.name_text(&table)));
        if let Some(u) = &using {
            if self.tf == Kind::Postgres {
                s.push_str(&format!(" USING {}", u.to_lowercase()));
            } else if !u.eq_ignore_ascii_case("btree") {
                self.note(format!("index method {u} dropped"));
            }
        }
        s.push_str(&format!(" ({})", col_text.join(", ")));
        if let Some(inc) = include {
            if matches!(self.tf, Kind::Postgres | Kind::Mssql) {
                s.push_str(&format!(
                    " INCLUDE {}",
                    self.flat(std::slice::from_ref(&inc))
                ));
            } else {
                self.note(format!(
                    "INCLUDE {} dropped",
                    self.flat(std::slice::from_ref(&inc))
                ));
            }
        }
        if let Some(w) = where_ {
            let e = self.expr(w);
            let text = self.flat(&e).trim().to_string();
            if matches!(self.tf, Kind::Postgres | Kind::Sqlite | Kind::Mssql) {
                s.push_str(&format!(" WHERE {text}"));
            } else {
                self.nc(format!(
                    "partial index condition WHERE {text}: {} has no partial indexes",
                    self.to.label()
                ));
            }
        }
        if !extra.is_empty() && self.ff != self.tf {
            self.note(format!("index options dropped: {}", extra.join(" ")));
        }
        vec![s]
    }

    // ----- CREATE VIEW -----

    fn create_view(&mut self, nodes: &[N]) -> Vec<String> {
        let mut cur = Cur::new(nodes);
        cur.eat("CREATE");
        let replace = cur.eat_seq(&["OR", "REPLACE"]) || cur.eat_seq(&["OR", "ALTER"]);
        let mut dropped = Vec::new();
        while !cur.done() && !cur.is("VIEW") {
            let n = cur.next();
            dropped.push(
                n.map(|n| self.flat(std::slice::from_ref(n)))
                    .unwrap_or_default(),
            );
        }
        cur.eat("VIEW");
        let if_not = cur.eat_seq(&["IF", "NOT", "EXISTS"]);
        let Some(name) = read_name(&mut cur) else {
            return vec![self.flat(nodes)];
        };
        let mut cols = None;
        if matches!(cur.peek(), Some(N::G(_))) {
            cols = Some(self.col_list(&mut cur));
        }
        while !cur.done() && !cur.is("AS") {
            let n = cur.next();
            dropped.push(
                n.map(|n| self.flat(std::slice::from_ref(n)))
                    .unwrap_or_default(),
            );
        }
        cur.eat("AS");
        if !dropped.is_empty() && self.ff != self.tf {
            self.note(format!("view options dropped: {}", dropped.join(" ")));
        }
        let body = cur.rest();
        let body = self.expr(body);
        let mut body = self.flat(&body).trim().to_string();
        if body.to_uppercase().ends_with("WITH CHECK OPTION")
            && matches!(self.tf, Kind::Sqlite | Kind::Clickhouse | Kind::Duckdb)
        {
            body.truncate(body.len() - "WITH CHECK OPTION".len());
            self.note("WITH CHECK OPTION dropped");
        }
        let head = match self.tf {
            Kind::Sqlite => {
                if replace {
                    self.note("SQLite has no CREATE OR REPLACE VIEW: drop the view first");
                }
                format!("CREATE VIEW {}", if if_not { "IF NOT EXISTS " } else { "" })
            }
            Kind::Mssql => {
                self.batch_first = true;
                if replace {
                    "CREATE OR ALTER VIEW ".to_string()
                } else {
                    "CREATE VIEW ".to_string()
                }
            }
            _ => {
                if replace {
                    "CREATE OR REPLACE VIEW ".to_string()
                } else if if_not && self.tf != Kind::Mysql {
                    "CREATE VIEW IF NOT EXISTS ".to_string()
                } else {
                    "CREATE VIEW ".to_string()
                }
            }
        };
        let cols = cols
            .map(|c| format!(" ({})", self.cols_text(&c)))
            .unwrap_or_default();
        vec![format!("{head}{}{cols} AS\n{body}", self.name_text(&name))]
    }

    // ----- ALTER TABLE -----

    fn alter_table(&mut self, nodes: &[N]) -> Vec<String> {
        let mut cur = Cur::new(nodes);
        cur.eat("ALTER");
        cur.eat("TABLE");
        let if_exists = cur.eat_seq(&["IF", "EXISTS"]);
        cur.eat("ONLY");
        let Some(name) = read_name(&mut cur) else {
            return vec![self.flat(nodes)];
        };
        let tname = self.name_text(&name);
        let table = name.last();
        let head = format!(
            "ALTER TABLE {}{tname}",
            if if_exists
                && matches!(
                    self.tf,
                    Kind::Postgres | Kind::Mssql | Kind::Duckdb | Kind::Clickhouse
                )
            {
                "IF EXISTS "
            } else {
                ""
            }
        );
        let rest = cur.rest();
        let mut out = Vec::new();
        for action in split_commas(&rest) {
            let action = trim(action);
            if action.is_empty() {
                continue;
            }
            let mut a = Cur::new(&action);
            let w0 = a.kw().unwrap_or_default();
            let w1 = a.peek_at(1).and_then(kw).unwrap_or_default();
            let text = self.flat(&action);
            match w0.as_str() {
                "ADD"
                    if [
                        "CONSTRAINT",
                        "PRIMARY",
                        "UNIQUE",
                        "FOREIGN",
                        "CHECK",
                        "INDEX",
                        "KEY",
                    ]
                    .contains(&w1.as_str()) =>
                {
                    a.next();
                    let item = self.item(&a.rest());
                    match (self.tf, item) {
                        (Kind::Sqlite, _) => {
                            self.nc(format!(
                                "SQLite cannot add constraints to a table: {}",
                                one_line(&text)
                            ));
                            out.push(format!("{head} {}", text.trim()));
                        }
                        (_, Item::Index(n, cols, u)) if self.tf != Kind::Mysql => {
                            let iname = n.unwrap_or_else(|| {
                                (
                                    format!(
                                        "{table}_{}_idx",
                                        cols.iter()
                                            .map(|c| c.0.clone())
                                            .collect::<Vec<_>>()
                                            .join("_")
                                    ),
                                    false,
                                )
                            });
                            out.push(format!(
                                "CREATE {}INDEX {} ON {tname} ({})",
                                if u { "UNIQUE " } else { "" },
                                self.ident(&iname),
                                self.cols_text(&cols)
                            ));
                        }
                        (Kind::Clickhouse, Item::Check(n, e)) => {
                            let e = self.expr(e);
                            out.push(format!(
                                "{head} ADD CONSTRAINT {} CHECK {}",
                                self.ident(&n.unwrap_or((format!("{table}_check"), false))),
                                self.flat(&e).trim()
                            ));
                        }
                        (Kind::Clickhouse, _) => {
                            self.nc(format!(
                                "ClickHouse has no keys or foreign keys to add: {}",
                                one_line(&text)
                            ));
                            out.push(format!("{head} {}", text.trim()));
                        }
                        (_, Item::Pk(n, cols)) => out.push(format!(
                            "{head} ADD {}PRIMARY KEY ({})",
                            n.map(|n| format!("CONSTRAINT {} ", self.ident(&n)))
                                .unwrap_or_default(),
                            self.cols_text(&cols)
                        )),
                        (_, Item::Unique(n, cols)) => out.push(format!(
                            "{head} ADD {}UNIQUE ({})",
                            n.map(|n| format!("CONSTRAINT {} ", self.ident(&n)))
                                .unwrap_or_default(),
                            self.cols_text(&cols)
                        )),
                        (_, Item::Fk(f)) => {
                            let t = self.fk_text(&f);
                            out.push(format!("{head} ADD {t}"));
                        }
                        (_, Item::Check(n, e)) => {
                            let e = self.expr(e);
                            out.push(format!(
                                "{head} ADD {}CHECK ({})",
                                n.map(|n| format!("CONSTRAINT {} ", self.ident(&n)))
                                    .unwrap_or_default(),
                                self.flat(&e).trim()
                            ));
                        }
                        (_, Item::Index(n, cols, u)) => out.push(format!(
                            "{head} ADD {}INDEX {}({})",
                            if u { "UNIQUE " } else { "" },
                            n.map(|n| format!("{} ", self.ident(&n)))
                                .unwrap_or_default(),
                            self.cols_text(&cols)
                        )),
                        _ => {
                            self.nc(format!("not converted: {}", one_line(&text)));
                            out.push(format!("{head} {}", text.trim()));
                        }
                    }
                }
                "ADD" => {
                    a.next();
                    a.eat("COLUMN");
                    let if_not = a.eat_seq(&["IF", "NOT", "EXISTS"]);
                    let rest = a.rest();
                    let Some(c) = self.coldef(&rest) else {
                        self.nc(format!("not converted: {}", one_line(&text)));
                        out.push(format!("{head} {}", text.trim()));
                        continue;
                    };
                    let (line, before, after, _) =
                        self.column(&c, &tname, &table, c.pk, true, None);
                    out.extend(before);
                    let kw_ = if self.tf == Kind::Mssql {
                        "ADD"
                    } else {
                        "ADD COLUMN"
                    };
                    let ine = if if_not
                        && matches!(self.tf, Kind::Postgres | Kind::Duckdb | Kind::Clickhouse)
                    {
                        "IF NOT EXISTS "
                    } else {
                        ""
                    };
                    let line: Vec<String> =
                        line.into_iter().filter(|l| !l.starts_with("--")).collect();
                    if let Some(l) = line.first() {
                        let mut stmt = format!("{head} {kw_} {ine}{l}");
                        if c.pk {
                            if self.tf == Kind::Sqlite {
                                self.nc("SQLite cannot add a PRIMARY KEY column");
                            } else {
                                stmt.push_str(" PRIMARY KEY");
                            }
                        }
                        if c.unique && self.tf != Kind::Clickhouse {
                            if self.tf == Kind::Sqlite {
                                self.nc(
                                    "SQLite cannot add a UNIQUE column (create a unique index)",
                                );
                            } else {
                                stmt.push_str(" UNIQUE");
                            }
                        }
                        if let Some(f) = &c.references {
                            if self.tf == Kind::Clickhouse {
                                self.nc("ClickHouse has no foreign keys");
                            } else {
                                let mut f = f.clone();
                                f.columns = vec![c.name.clone()];
                                let t = self.fk_text(&f);
                                let refs = t
                                    .split_once("REFERENCES")
                                    .map(|x| x.1.to_string())
                                    .unwrap_or_default();
                                stmt.push_str(&format!(" REFERENCES{refs}"));
                            }
                        }
                        for (n, e) in &c.checks {
                            let e = self.expr(e.clone());
                            stmt.push_str(&format!(
                                " {}CHECK ({})",
                                n.as_ref()
                                    .map(|n| format!("CONSTRAINT {} ", self.ident(n)))
                                    .unwrap_or_default(),
                                self.flat(&e).trim()
                            ));
                        }
                        if c.auto && self.tf == Kind::Sqlite {
                            self.nc("SQLite cannot add an AUTOINCREMENT column");
                            stmt = stmt.replace(" INTEGER PRIMARY KEY AUTOINCREMENT", " INTEGER");
                        }
                        out.push(stmt);
                    }
                    out.extend(after);
                }
                "DROP"
                    if ![
                        "CONSTRAINT",
                        "PRIMARY",
                        "FOREIGN",
                        "INDEX",
                        "KEY",
                        "CHECK",
                        "DEFAULT",
                    ]
                    .contains(&w1.as_str()) =>
                {
                    a.next();
                    a.eat("COLUMN");
                    let if_exists = a.eat_seq(&["IF", "EXISTS"]);
                    let Some(p) = a.next().and_then(part_of) else {
                        out.push(format!("{head} {}", text.trim()));
                        continue;
                    };
                    let cascade = a.eat("CASCADE") || a.eat("RESTRICT");
                    if cascade && !self.pg_like() {
                        self.note("CASCADE / RESTRICT of DROP COLUMN dropped");
                    }
                    let ie = if if_exists
                        && matches!(
                            self.tf,
                            Kind::Postgres | Kind::Mssql | Kind::Duckdb | Kind::Clickhouse
                        ) {
                        "IF EXISTS "
                    } else {
                        ""
                    };
                    out.push(format!(
                        "{head} DROP COLUMN {ie}{}{}",
                        self.ident(&p),
                        if cascade && self.pg_like() {
                            " CASCADE"
                        } else {
                            ""
                        }
                    ));
                }
                "RENAME"
                    if w1 == "COLUMN" || w1 == "TO" || (self.ff == Kind::Mysql && w1 == "AS") =>
                {
                    a.next();
                    if a.eat("COLUMN") {
                        let old = a.next().and_then(part_of).unwrap_or_default();
                        a.eat("TO");
                        let new = a.next().and_then(part_of).unwrap_or_default();
                        if self.tf == Kind::Mssql {
                            out.push(format!(
                                "EXEC sp_rename {}, {}, 'COLUMN'",
                                self.lit(&format!("{}.{}", name.last(), old.0), false),
                                self.lit(&new.0, false)
                            ));
                        } else {
                            out.push(format!(
                                "{head} RENAME COLUMN {} TO {}",
                                self.ident(&old),
                                self.ident(&new)
                            ));
                        }
                    } else {
                        let _ = a.eat("TO") || a.eat("AS");
                        let new = read_name(&mut a).unwrap_or_default();
                        if self.tf == Kind::Mssql {
                            out.push(format!(
                                "EXEC sp_rename {}, {}",
                                self.lit(&name.last(), false),
                                self.lit(&new.last(), false)
                            ));
                        } else if self.tf == Kind::Clickhouse {
                            out.push(format!("RENAME TABLE {tname} TO {}", self.name_text(&new)));
                        } else {
                            out.push(format!("{head} RENAME TO {}", self.name_text(&new)));
                        }
                    }
                }
                _ => {
                    self.nc(format!(
                        "ALTER TABLE action not converted: {}",
                        one_line(&text)
                    ));
                    out.push(format!("{head} {}", text.trim()));
                }
            }
        }
        out
    }

    fn drop_index(&mut self, nodes: &[N], text: &str) -> Vec<String> {
        let mut cur = Cur::new(nodes);
        cur.eat("DROP");
        cur.eat("INDEX");
        let concurrently = cur.eat("CONCURRENTLY");
        let if_exists = cur.eat_seq(&["IF", "EXISTS"]);
        let Some(name) = read_name(&mut cur) else {
            return vec![text.to_string()];
        };
        let table = if cur.eat("ON") {
            read_name(&mut cur)
        } else {
            None
        };
        let ie = if if_exists && self.tf != Kind::Mysql {
            "IF EXISTS "
        } else {
            ""
        };
        let iname = self.ident(name.parts.last().unwrap_or(&(String::new(), false)));
        if concurrently && self.tf != Kind::Postgres {
            self.note("CONCURRENTLY dropped");
        }
        match (self.tf, table) {
            (Kind::Mysql | Kind::Mssql | Kind::Clickhouse, Some(t)) => {
                vec![format!("DROP INDEX {ie}{iname} ON {}", self.name_text(&t))]
            }
            (Kind::Mysql | Kind::Mssql | Kind::Clickhouse, None) => {
                self.nc(format!(
                    "{} needs the table of the index: DROP INDEX {iname} ON <table>",
                    self.to.label()
                ));
                vec![text.to_string()]
            }
            (_, _) => {
                let n = if name.parts.len() > 1 && self.tf == Kind::Postgres {
                    self.name_text(&name)
                } else {
                    iname
                };
                vec![format!(
                    "DROP INDEX {ie}{}{n}",
                    if concurrently && self.tf == Kind::Postgres {
                        "CONCURRENTLY "
                    } else {
                        ""
                    }
                )]
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct TableOpts {
    kept: Vec<String>,
    comment: Option<String>,
    start: Option<String>,
}

fn join_lines(lines: &[String]) -> String {
    // comment lines carry no comma
    let mut out = String::new();
    let real: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.starts_with("--"))
        .map(|(i, _)| i)
        .collect();
    let last = real.last().copied();
    for (i, l) in lines.iter().enumerate() {
        if i > 0 {
            out.push_str("\n    ");
        }
        out.push_str(l);
        if !l.starts_with("--") && Some(i) != last {
            out.push(',');
        }
    }
    out
}

impl Cur<'_> {
    fn is_seq_not_deferrable(&self) -> bool {
        is_kw(self.peek(), "NOT") && is_kw(self.peek_at(1), "DEFERRABLE")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    fn c(sql: &str, from: Kind, to: Kind) -> String {
        convert(sql, from, to).sql
    }

    const MYSQL_TABLE: &str = "CREATE TABLE `users` (
  `id` int(11) unsigned NOT NULL AUTO_INCREMENT,
  `email` varchar(255) CHARACTER SET utf8mb4 NOT NULL COMMENT 'login',
  `active` tinyint(1) NOT NULL DEFAULT '1',
  `role` enum('admin','user') NOT NULL DEFAULT 'user',
  `created_at` datetime NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
  `group_id` int DEFAULT NULL,
  PRIMARY KEY (`id`),
  UNIQUE KEY `users_email` (`email`),
  KEY `users_group` (`group_id`),
  CONSTRAINT `users_group_fk` FOREIGN KEY (`group_id`) REFERENCES `groups` (`id`) ON DELETE SET NULL
) ENGINE=InnoDB AUTO_INCREMENT=42 DEFAULT CHARSET=utf8mb4 COMMENT='people';";

    #[test]
    fn sql_convert_lexer() {
        let t = lex(
            "SELECT 'it''s', `a b`, \"x\" -- c\n/* d */ $1 ::int",
            Postgres,
        );
        assert!(t.contains(&Tk::Str("it's".into(), false)));
        assert!(t.contains(&Tk::Ident("x".into())));
        assert!(t.contains(&Tk::Param("$1".into())));
        assert!(t.contains(&Tk::Op("::".into())));
        assert!(t.iter().any(|x| matches!(x, Tk::Comment(c) if c == "-- c")));
        let m = lex("SELECT \"str\", 'a\\'b' # note", Mysql);
        assert!(
            m.contains(&Tk::Str("str".into(), false)) && m.contains(&Tk::Str("a'b".into(), false))
        );
        assert!(m
            .iter()
            .any(|x| matches!(x, Tk::Comment(c) if c == "-- note")));
        let s = lex("SELECT [my col], N'ü', 0xFF FROM [dbo].[t]", Mssql);
        assert!(
            s.contains(&Tk::Ident("my col".into()))
                && s.contains(&Tk::Str("ü".into(), true))
                && s.contains(&Tk::Hex("FF".into()))
        );
        let d = lex("SELECT $$a;b$$", Postgres);
        assert!(d.contains(&Tk::Raw("$$a;b$$".into())));
    }

    #[test]
    fn sql_convert_mysql_table_to_postgres() {
        let out = c(MYSQL_TABLE, Mysql, Postgres);
        assert!(out.contains("CREATE TABLE \"users\" ("), "{out}");
        assert!(
            out.contains("\"id\" bigint GENERATED BY DEFAULT AS IDENTITY (START WITH 42) NOT NULL"),
            "{out}"
        );
        assert!(out.contains("\"email\" varchar(255) NOT NULL"));
        assert!(
            out.contains("\"active\" boolean DEFAULT TRUE NOT NULL"),
            "{out}"
        );
        assert!(
            out.contains("\"role\" varchar(5) DEFAULT 'user' NOT NULL"),
            "{out}"
        );
        assert!(
            out.contains("CHECK (\"role\" IN ('admin', 'user'))"),
            "{out}"
        );
        assert!(
            out.contains("\"created_at\" timestamp DEFAULT CURRENT_TIMESTAMP NOT NULL"),
            "{out}"
        );
        assert!(out.contains("PRIMARY KEY (\"id\")"));
        assert!(out.contains("CONSTRAINT \"users_email\" UNIQUE (\"email\")"));
        assert!(out.contains("CONSTRAINT \"users_group_fk\" FOREIGN KEY (\"group_id\") REFERENCES \"groups\" (\"id\") ON DELETE SET NULL"), "{out}");
        assert!(
            out.contains("CREATE INDEX \"users_group\" ON \"users\" (\"group_id\");"),
            "{out}"
        );
        assert!(out.contains("COMMENT ON TABLE \"users\" IS 'people';"));
        assert!(out.contains("COMMENT ON COLUMN \"users\".\"email\" IS 'login';"));
        assert!(
            out.contains("-- NOT CONVERTED: ON UPDATE CURRENT_TIMESTAMP"),
            "{out}"
        );
        assert!(
            out.contains("-- NOTE: table options dropped: ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"),
            "{out}"
        );
        // the reserved word stays quoted
        let r = c(
            "CREATE TABLE `order` (`user` int, `key` int)",
            Mysql,
            Postgres,
        );
        assert!(
            r.contains("CREATE TABLE \"order\" (\n    \"user\" integer,\n    \"key\" integer\n);"),
            "{r}"
        );
    }

    #[test]
    fn sql_convert_mysql_table_to_others() {
        let s = c(MYSQL_TABLE, Mysql, Sqlite);
        assert!(
            s.contains("\"id\" INTEGER PRIMARY KEY AUTOINCREMENT"),
            "{s}"
        );
        assert!(!s.contains("PRIMARY KEY (\"id\")"), "{s}");
        assert!(
            s.contains("\"active\" BOOLEAN DEFAULT TRUE NOT NULL"),
            "{s}"
        );
        let m = c(MYSQL_TABLE, Mysql, Mssql);
        assert!(m.contains("CREATE TABLE [users] ("), "{m}");
        assert!(m.contains("[id] bigint IDENTITY(42,1) NOT NULL"), "{m}");
        assert!(
            m.contains("[email] nvarchar(255) NOT NULL")
                && m.contains("[active] bit DEFAULT '1' NOT NULL"),
            "{m}"
        );
        assert!(
            m.contains("[created_at] datetime2 DEFAULT CURRENT_TIMESTAMP NOT NULL"),
            "{m}"
        );
        assert!(
            m.contains("-- NOT CONVERTED: comment of column email"),
            "{m}"
        );
        let d = c(MYSQL_TABLE, Mysql, Duckdb);
        assert!(
            d.contains("CREATE SEQUENCE IF NOT EXISTS \"users_id_seq\" START 42;"),
            "{d}"
        );
        assert!(
            d.contains("\"id\" UINTEGER DEFAULT nextval('users_id_seq') NOT NULL"),
            "{d}"
        );
        assert!(
            d.contains("-- NOT CONVERTED: ON DELETE SET NULL: DuckDB foreign keys have no actions"),
            "{d}"
        );
        let ch = c(MYSQL_TABLE, Mysql, Clickhouse);
        assert!(ch.contains("ENGINE = MergeTree\nORDER BY (\"id\")"), "{ch}");
        assert!(ch.contains("\"group_id\" Nullable(Int32)"), "{ch}");
        assert!(ch.contains("\"id\" UInt32"), "{ch}");
        assert!(
            ch.contains("\"role\" Enum8('admin' = 1, 'user' = 2)"),
            "{ch}"
        );
        assert!(
            ch.contains("-- NOT CONVERTED: FOREIGN KEY (group_id)"),
            "{ch}"
        );
        assert!(
            ch.contains("-- NOT CONVERTED: auto-increment of id"),
            "{ch}"
        );
        assert!(ch.contains("COMMENT 'people'"));
    }

    #[test]
    fn sql_convert_identity_between_engines() {
        // serial / identity / IDENTITY / AUTOINCREMENT
        let pg = "CREATE TABLE public.items (id serial PRIMARY KEY, code bigint GENERATED ALWAYS AS IDENTITY, price numeric(10,2) DEFAULT 0, made timestamptz DEFAULT now(), ok boolean DEFAULT true, tags text[]);";
        let my = c(pg, Postgres, Mysql);
        assert!(my.contains("CREATE TABLE items ("), "{my}");
        assert!(my.contains("id int NOT NULL AUTO_INCREMENT"), "{my}");
        assert!(
            my.contains("code bigint NOT NULL,")
                && my.contains(
                    "-- NOT CONVERTED: MySQL / MariaDB allows one auto-increment column: code"
                ),
            "{my}"
        );
        assert!(my.contains("price decimal(10,2) DEFAULT 0"), "{my}");
        assert!(my.contains("made datetime DEFAULT NOW()"), "{my}");
        assert!(
            my.contains("ok tinyint(1) DEFAULT true") || my.contains("ok tinyint(1) DEFAULT TRUE"),
            "{my}"
        );
        assert!(my.contains("tags json"), "{my}");
        let ms = c(pg, Postgres, Mssql);
        assert!(
            ms.contains("id int IDENTITY(1,1) NOT NULL")
                && ms.contains("made datetimeoffset DEFAULT GETDATE()")
                && ms.contains("ok bit DEFAULT 1"),
            "{ms}"
        );
        let sq = c("CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL DEFAULT (datetime('now')))", Sqlite, Postgres);
        assert!(
            sq.contains("id bigint GENERATED BY DEFAULT AS IDENTITY NOT NULL"),
            "{sq}"
        );
        assert!(sq.contains("name text DEFAULT now() NOT NULL"), "{sq}");
        let rowid = c(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, n TEXT)",
            Sqlite,
            Mysql,
        );
        assert!(
            rowid.contains("id bigint NOT NULL AUTO_INCREMENT"),
            "{rowid}"
        );
        let mssql = "CREATE TABLE [dbo].[orders] ([id] [int] IDENTITY(1,1) NOT NULL, [total] [money] NULL, [at] [datetime] DEFAULT (getdate()), [paid] [bit] DEFAULT ((0)), CONSTRAINT [PK_orders] PRIMARY KEY CLUSTERED ([id] ASC) WITH (PAD_INDEX = OFF) ON [PRIMARY]) ON [PRIMARY]";
        let p = c(mssql, Mssql, Postgres);
        assert!(p.contains("CREATE TABLE \"orders\" ("), "{p}");
        assert!(
            p.contains("\"id\" integer GENERATED BY DEFAULT AS IDENTITY NOT NULL"),
            "{p}"
        );
        assert!(p.contains("\"total\" numeric(19,4)"), "{p}");
        assert!(p.contains("\"at\" timestamp DEFAULT now()"), "{p}");
        assert!(p.contains("\"paid\" boolean DEFAULT FALSE"), "{p}");
        assert!(
            p.contains("CONSTRAINT \"PK_orders\" PRIMARY KEY (\"id\")"),
            "{p}"
        );
        let s = c(mssql, Mssql, Sqlite);
        assert!(
            s.contains("\"id\" INTEGER PRIMARY KEY AUTOINCREMENT")
                && s.contains("\"at\" DATETIME DEFAULT CURRENT_TIMESTAMP"),
            "{s}"
        );
        // nextval default
        let nv = c("CREATE TABLE a (id integer NOT NULL DEFAULT nextval('a_id_seq'::regclass), PRIMARY KEY (id))", Postgres, Mysql);
        assert!(nv.contains("id int NOT NULL AUTO_INCREMENT"), "{nv}");
        // same family keeps the nextval
        assert!(c(
            "CREATE TABLE a (id integer DEFAULT nextval('s'::regclass))",
            Postgres,
            Cockroach
        )
        .contains("nextval('s'::regclass)"));
    }

    #[test]
    fn sql_convert_limit_top_and_paging() {
        assert_eq!(
            c("SELECT * FROM t ORDER BY id LIMIT 10", Mysql, Mssql).trim(),
            "SELECT TOP (10) * FROM t ORDER BY id;"
        );
        assert_eq!(
            c("SELECT DISTINCT a FROM t LIMIT 5", Postgres, Mssql).trim(),
            "SELECT DISTINCT TOP (5) a FROM t;"
        );
        let off = c(
            "SELECT a FROM t ORDER BY a LIMIT 10 OFFSET 20",
            Postgres,
            Mssql,
        );
        assert!(
            off.contains("SELECT a FROM t ORDER BY a OFFSET 20 ROWS FETCH NEXT 10 ROWS ONLY;"),
            "{off}"
        );
        let off2 = c("SELECT a FROM t LIMIT 20, 10", Mysql, Mssql);
        assert!(
            off2.contains("ORDER BY (SELECT NULL) OFFSET 20 ROWS FETCH NEXT 10 ROWS ONLY"),
            "{off2}"
        );
        assert_eq!(
            c("SELECT TOP 5 name FROM [t] ORDER BY name", Mssql, Postgres).trim(),
            "SELECT name FROM \"t\" ORDER BY name LIMIT 5;"
        );
        assert_eq!(
            c("SELECT TOP (3) * FROM t", Mssql, Mysql).trim(),
            "SELECT * FROM t LIMIT 3;"
        );
        assert_eq!(
            c(
                "SELECT a FROM t ORDER BY a OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
                Mssql,
                Mysql
            )
            .trim(),
            "SELECT a FROM t ORDER BY a LIMIT 10 OFFSET 5;"
        );
        assert_eq!(
            c("SELECT a FROM t LIMIT 20, 10", Mysql, Postgres).trim(),
            "SELECT a FROM t LIMIT 10 OFFSET 20;"
        );
        assert_eq!(
            c("SELECT a FROM t LIMIT 20, 10", Mysql, Sqlite).trim(),
            "SELECT a FROM t LIMIT 20, 10;"
        );
        // in a subquery
        let sub = c(
            "SELECT * FROM (SELECT TOP 2 id FROM t ORDER BY id) x",
            Mssql,
            Postgres,
        );
        assert!(
            sub.contains("(SELECT id FROM t ORDER BY id LIMIT 2) x"),
            "{sub}"
        );
        // DELETE with LIMIT
        assert!(c("DELETE FROM t WHERE a = 1 LIMIT 5", Mysql, Mssql)
            .contains("DELETE TOP (5) FROM t WHERE a = 1;"));
        assert!(c("DELETE FROM t WHERE a = 1 LIMIT 5", Mysql, Postgres)
            .contains("-- NOT CONVERTED: LIMIT 5"));
        assert!(c("SELECT TOP 10 PERCENT a FROM t", Mssql, Postgres)
            .contains("-- NOT CONVERTED: TOP 10 PERCENT"));
    }

    #[test]
    fn sql_convert_functions_and_literals() {
        assert_eq!(
            c(
                "SELECT NOW(), IFNULL(a, 0) FROM t WHERE ok = TRUE",
                Mysql,
                Mssql
            )
            .trim(),
            "SELECT GETDATE(), ISNULL(a, 0) FROM t WHERE ok = 1;"
        );
        assert_eq!(
            c(
                "SELECT GETDATE(), ISNULL(a, 0), LEN(name) FROM t",
                Mssql,
                Postgres
            )
            .trim(),
            "SELECT now(), COALESCE(a, 0), length(name) FROM t;"
        );
        assert_eq!(
            c("SELECT ISNULL(a) FROM t", Mysql, Postgres).trim(),
            "SELECT (a IS NULL) FROM t;"
        );
        assert_eq!(
            c("SELECT first || ' ' || last AS n FROM p", Postgres, Mysql).trim(),
            "SELECT CONCAT(first, ' ', last) AS n FROM p;"
        );
        assert_eq!(
            c("SELECT CONCAT(a, b) FROM t", Mysql, Sqlite).trim(),
            "SELECT (a || b) FROM t;"
        );
        assert_eq!(
            c("SELECT 'a' + name FROM t", Mssql, Postgres).trim(),
            "SELECT 'a' || name FROM t;"
        );
        assert_eq!(
            c("SELECT a FROM t WHERE x = 1 || y = 2", Mysql, Postgres).trim(),
            "SELECT a FROM t WHERE x = 1 OR y = 2;"
        );
        assert_eq!(
            c("SELECT SUBSTRING(name, 2) FROM t", Postgres, Mssql).trim(),
            "SELECT SUBSTRING(name, 2, LEN(name)) FROM t;"
        );
        assert_eq!(
            c("SELECT substring(name, 1, 3) FROM t", Mysql, Sqlite).trim(),
            "SELECT substr(name, 1, 3) FROM t;"
        );
        assert_eq!(
            c(
                "SELECT id::text, (a + b)::numeric(10,2) FROM t",
                Postgres,
                Mssql
            )
            .trim(),
            "SELECT CAST(id AS nvarchar(max)), CAST((a + b) AS decimal(10,2)) FROM t;"
        );
        assert_eq!(
            c("SELECT CAST(x AS integer) FROM t", Postgres, Mysql).trim(),
            "SELECT CAST(x AS SIGNED) FROM t;"
        );
        assert_eq!(
            c("SELECT CONVERT(varchar(10), x) FROM t", Mssql, Postgres).trim(),
            "SELECT CAST(x AS varchar(10)) FROM t;"
        );
        assert_eq!(
            c(
                "SELECT * FROM `my table` WHERE `col` = \"x\"",
                Mysql,
                Postgres
            )
            .trim(),
            "SELECT * FROM \"my table\" WHERE \"col\" = 'x';"
        );
        assert_eq!(
            c("SELECT 'a\\\\b', 'it''s'", Mysql, Postgres).trim(),
            "SELECT 'a\\b', 'it''s';"
        );
        assert_eq!(
            c("SELECT 'a\\b'", Postgres, Mysql).trim(),
            "SELECT 'a\\\\b';"
        );
        assert_eq!(
            c("SELECT X'00ff'", Mysql, Postgres).trim(),
            "SELECT '\\x00ff'::bytea;"
        );
        assert_eq!(c("SELECT x'00ff'", Sqlite, Mssql).trim(), "SELECT 0x00ff;");
        assert_eq!(
            c("SELECT name FROM t WHERE name ILIKE 'a%'", Postgres, Mysql)
                .lines()
                .last()
                .unwrap(),
            "SELECT name FROM t WHERE name LIKE 'a%';"
        );
        assert_eq!(
            c("SELECT [x] FROM [dbo].[t]", Mssql, Mysql).trim(),
            "SELECT `x` FROM `t`;"
        );
        assert_eq!(
            c(
                "SELECT t.a FROM public.t JOIN sales.u ON public.t.id = u.id",
                Postgres,
                Mssql
            )
            .trim(),
            "SELECT t.a FROM t JOIN sales.u ON t.id = u.id;"
        );
        assert_eq!(
            c("SELECT now(), CURRENT_DATE", Postgres, Clickhouse).trim(),
            "SELECT now(), today();"
        );
        assert_eq!(
            c("SELECT gen_random_uuid()", Postgres, Mssql).trim(),
            "SELECT NEWID();"
        );
        // comments and parameters survive
        assert_eq!(
            c("-- hi\nSELECT a FROM t WHERE id = ?", Mysql, Sqlite).trim(),
            "-- hi\nSELECT a FROM t WHERE id = ?;"
        );
    }

    #[test]
    fn sql_convert_index_view_alter() {
        assert_eq!(
            c(
                "CREATE UNIQUE INDEX `ix` ON `t` (`a`, `b`(10) DESC)",
                Mysql,
                Postgres
            )
            .lines()
            .last()
            .unwrap(),
            "CREATE UNIQUE INDEX \"ix\" ON \"t\" (\"a\", \"b\" DESC);"
        );
        assert_eq!(
            c(
                "CREATE INDEX ix ON t USING btree (a) WHERE a > 0",
                Postgres,
                Sqlite
            )
            .trim(),
            "CREATE INDEX ix ON t (a) WHERE a > 0;"
        );
        assert!(c("CREATE INDEX ix ON t (a) WHERE a > 0", Postgres, Mysql)
            .contains("-- NOT CONVERTED: partial index"));
        let inc = c(
            "CREATE NONCLUSTERED INDEX [ix] ON [dbo].[t] ([a]) INCLUDE ([b])",
            Mssql,
            Postgres,
        );
        assert!(
            inc.contains("CREATE INDEX \"ix\" ON \"t\" (\"a\") INCLUDE (\"b\");"),
            "{inc}"
        );
        assert!(c("CREATE INDEX ix ON t (a)", Postgres, Clickhouse)
            .contains("-- NOT CONVERTED: ClickHouse has no secondary"));
        let v = c("CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS select `t`.`a` AS `a` from `t` limit 5", Mysql, Mssql);
        assert!(
            v.contains("CREATE VIEW [v] AS\nselect TOP (5) [t].[a] AS [a] from [t];"),
            "{v}"
        );
        assert!(v.contains("-- NOTE: view options dropped"));
        let v2 = c(
            "CREATE OR REPLACE VIEW v AS SELECT a || b FROM t",
            Postgres,
            Sqlite,
        );
        assert!(
            v2.contains("CREATE VIEW v AS\nSELECT a || b FROM t;") && v2.contains("OR REPLACE"),
            "{v2}"
        );
        let a = c(
            "ALTER TABLE t ADD COLUMN c tinyint(1) NOT NULL DEFAULT 0, DROP COLUMN d",
            Mysql,
            Mssql,
        );
        assert!(
            a.contains("ALTER TABLE t ADD c bit DEFAULT 0 NOT NULL;")
                && a.contains("ALTER TABLE t DROP COLUMN d;"),
            "{a}"
        );
        let a2 = c(
            "ALTER TABLE t ADD COLUMN c tinyint(1) NOT NULL DEFAULT 0",
            Mysql,
            Postgres,
        );
        assert!(
            a2.contains("ALTER TABLE t ADD COLUMN c boolean DEFAULT FALSE NOT NULL;"),
            "{a2}"
        );
        let a3 = c("ALTER TABLE t ADD c NVARCHAR(50) NULL", Mssql, Clickhouse);
        assert!(
            a3.contains("ALTER TABLE t ADD COLUMN c Nullable(String);"),
            "{a3}"
        );
        let a4 = c(
            "ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY (a) REFERENCES u (id)",
            Postgres,
            Sqlite,
        );
        assert!(
            a4.contains("-- NOT CONVERTED: SQLite cannot add constraints"),
            "{a4}"
        );
        let a5 = c("ALTER TABLE t RENAME COLUMN a TO b", Postgres, Mssql);
        assert!(a5.contains("EXEC sp_rename 't.a', 'b', 'COLUMN';"), "{a5}");
        let a6 = c("ALTER TABLE t MODIFY a int", Mysql, Postgres);
        assert!(
            a6.contains("-- NOT CONVERTED: ALTER TABLE action not converted: MODIFY a int")
                && a6.contains("ALTER TABLE t MODIFY a int;"),
            "{a6}"
        );
        assert!(c("ALTER TABLE t ADD INDEX ix (a)", Mysql, Postgres)
            .contains("CREATE INDEX ix ON t (a);"));
        assert!(c("DROP INDEX ix ON t", Mysql, Postgres).contains("DROP INDEX ix;"));
        assert!(c("DROP INDEX ix", Postgres, Mysql).contains("-- NOT CONVERTED"));
        assert!(c("TRUNCATE TABLE t", Mysql, Sqlite).contains("DELETE FROM t;"));
    }

    #[test]
    fn sql_convert_unconvertible_is_marked() {
        let out = convert("CREATE FUNCTION f() RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\nSET search_path = x;\nSELECT 1;", Postgres, Mysql);
        assert_eq!(out.statements, 3);
        assert_eq!(out.not_converted, 2);
        assert!(
            out.sql
                .contains("-- NOT CONVERTED: CREATE FUNCTION statements are not converted"),
            "{}",
            out.sql
        );
        assert!(out.sql.contains("$$ SELECT 1 $$"), "the original stays");
        assert!(out.sql.contains("-- NOT CONVERTED: SET SEARCH_PATH"));
        assert!(c(
            "INSERT INTO t (a) VALUES (1) ON DUPLICATE KEY UPDATE a = 2",
            Mysql,
            Postgres
        )
        .contains("-- NOT CONVERTED: ON DUPLICATE KEY UPDATE"));
        assert!(c("INSERT IGNORE INTO t (a) VALUES (1)", Mysql, Postgres)
            .contains("INSERT INTO t (a) VALUES (1) ON CONFLICT DO NOTHING;"));
        assert!(c("INSERT IGNORE INTO t (a) VALUES (1)", Mysql, Sqlite)
            .contains("INSERT OR IGNORE INTO t"));
        assert!(
            c("INSERT INTO t (a) VALUES (1) RETURNING id", Postgres, Mssql)
                .contains("-- NOT CONVERTED: RETURNING")
        );
        assert!(c(
            "CREATE TABLE t (a int) PARTITION BY RANGE (a)",
            Postgres,
            Mysql
        )
        .contains("-- NOT CONVERTED: table option not converted: PARTITION BY RANGE (a)"));
        assert!(c("CREATE TABLE t (a tsvector)", Postgres, Mysql)
            .contains("-- NOTE: column a: type tsvector is not in the mapping table"));
        assert!(c("CREATE TABLE t (a int, b AS (a * 2))", Mssql, Postgres)
            .contains("-- NOT CONVERTED: computed column b"));
        assert!(c(
            "CREATE TABLE t (a int, b int GENERATED ALWAYS AS (a * 2) STORED)",
            Mysql,
            Postgres
        )
        .contains("b integer GENERATED ALWAYS AS (a * 2) STORED"));
        // MySQL dump noise passes through as comments
        let dump = c(
            "/*!40101 SET NAMES utf8 */;\nCREATE TABLE a (id int);",
            Mysql,
            Postgres,
        );
        assert!(
            dump.starts_with("/*!40101 SET NAMES utf8 */") && dump.contains("CREATE TABLE a"),
            "{dump}"
        );
        // SQL Server: views in their own batch
        let mv = c(
            "CREATE TABLE a (id int); CREATE VIEW v AS SELECT id FROM a;",
            Postgres,
            Mssql,
        );
        assert!(mv.contains("\nGO\n"), "{mv}");
    }

    #[test]
    fn sql_convert_type_rules_apply() {
        typemap::set_rules(vec![typemap::Rule {
            from: "mysql".into(),
            to: "postgres".into(),
            source: "tinyint(1)".into(),
            target: "smallint".into(),
        }]);
        let out = c("CREATE TABLE t (a tinyint(1) DEFAULT 1)", Mysql, Postgres);
        assert!(out.contains("a smallint DEFAULT 1"), "{out}");
        typemap::set_rules(Vec::new());
    }
}
