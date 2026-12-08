//! Snippets from the patterns of a project: code shapes that repeat (a test function, a route handler, a Flutter
//! widget, a component, a migration...) offered as snippets in the VS Code body syntax of `snippets`.
//!
//! How: the files of one language are cut into blocks (a declaration with its body, by braces or indentation, 3 to
//! 40 lines; a SQL statement), each block is read as tokens, and blocks whose tokens are the same once names, strings
//! and numbers are set aside fall in one group. A group of at least 3 blocks from at least 2 files makes a pattern:
//! what is the same in every block stays as it is (with the spacing of one block, the "example"), what differs
//! becomes a placeholder `${1:value}` whose value is the example's, and a name that differs the same way in several
//! places is the same placeholder (`${1}` again). The largest, most repeated ones come first.
use super::index::{self, Index, Lang};
use super::snippets::Snippet;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// At most this many patterns per language.
pub const MAX_PATTERNS: usize = 40;
/// Blocks of this many lines (with their attributes / decorators).
pub const MIN_LINES: usize = 3;
pub const MAX_LINES: usize = 40;
/// The work is capped: files read per language, bytes per file, total time.
const MAX_FILES: usize = 4000;
const MAX_FILE_BYTES: usize = 512 * 1024;
const TIME: Duration = Duration::from_secs(4);
/// A group is checked on at most this many of its blocks.
const MAX_MEMBERS: usize = 60;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pattern {
    /// what is typed to insert it ("test", "widget", "route")
    pub prefix: String,
    /// "Pattern: #[test] fn parses_lines() { · ×12 in project"
    pub title: String,
    /// the language family ("rust", "javascript", "dart"...)
    pub language: String,
    /// the extension of the example file ("tsx")
    pub ext: String,
    /// the snippet, VS Code syntax (`${1:name}`, `${1}` mirrors, `$0`)
    pub body: String,
    /// how many blocks of the project have this shape
    pub count: usize,
    /// the file the example (the values of the placeholders) comes from, relative to the root
    pub example: String,
    /// its 0-based line there
    pub example_line: u32,
    /// lines of the snippet
    pub lines: usize,
}

impl Pattern {
    /// As a snippet of the library (to save it, or to insert it the same way).
    #[allow(dead_code)] // public API (tests, later callers)
    pub fn to_snippet(&self) -> Snippet {
        Snippet {
            title: self.title.clone(),
            language: self.language.clone(),
            body: self.body.clone(),
            prefix: self.prefix.clone(),
            description: format!("{} blocks of the project have this shape, e.g. {}:{}", self.count, self.example, self.example_line + 1),
            tags: vec!["pattern".into()],
            ..Default::default()
        }
    }
}

/// The name of a language family, as `Pattern::language` (None: patterns are not looked for in it).
pub fn language_name(lang: Lang) -> Option<&'static str> {
    Some(match lang {
        Lang::Rust => "rust",
        Lang::Js => "javascript",
        Lang::Python => "python",
        Lang::Go => "go",
        Lang::Php => "php",
        Lang::Dart => "dart",
        Lang::Java => "java",
        Lang::Kotlin => "kotlin",
        Lang::CSharp => "csharp",
        Lang::C => "c",
        Lang::Swift => "swift",
        Lang::Shell => "shell",
        Lang::Sql => "sql",
        _ => return None,
    })
}

// ---------- blocks ----------

/// The blocks of a file: (first line, last line), 0-based, inclusive.
fn blocks(cl: &str, lang: Lang) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = cl.split('\n').collect();
    let mut out = Vec::new();
    match lang {
        Lang::Python => indent_blocks(&lines, 0, lines.len(), 0, &mut out),
        Lang::Sql => sql_blocks(&lines, &mut out),
        _ => {
            // the brace depth at the start and at the end of each line
            let mut depth = 0i32;
            let mut info = Vec::with_capacity(lines.len());
            for l in &lines {
                let d0 = depth;
                for b in l.bytes() {
                    match b {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                }
                info.push((d0, depth));
            }
            brace_blocks(&lines, &info, 0, lines.len(), 0, 0, &mut out);
        }
    }
    out
}

fn header_line(l: &str) -> bool {
    let t = l.trim();
    !t.is_empty() && !t.ends_with(';') && !t.ends_with('}') && !t.ends_with('{')
}

fn brace_blocks(lines: &[&str], info: &[(i32, i32)], from: usize, to: usize, d: i32, level: u8, out: &mut Vec<(usize, usize)>) {
    let mut i = from;
    while i < to {
        let (d0, d1) = info[i];
        if d0 == d && d1 > d {
            let mut e = i + 1;
            while e < to && info[e].1 > d {
                e += 1;
            }
            if e >= to {
                break;
            }
            // the lines above that belong to it: attributes, decorators, a signature over several lines
            let mut start = i;
            while start > from && i - start < 6 && info[start - 1].0 == d && info[start - 1].1 == d && header_line(lines[start - 1]) {
                start -= 1;
            }
            let len = e - start + 1;
            if (MIN_LINES..=MAX_LINES).contains(&len) {
                out.push((start, e));
            } else if len > MAX_LINES && level == 0 {
                brace_blocks(lines, info, i + 1, e, d + 1, 1, out);
            }
            i = e + 1;
            continue;
        }
        i += 1;
    }
}

fn indent_of(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// Python: a line ending with `:` and the more indented lines under it (decorators above it included).
fn indent_blocks(lines: &[&str], from: usize, to: usize, level: u8, out: &mut Vec<(usize, usize)>) {
    let mut i = from;
    let base = (from..to).find(|k| !lines[*k].trim().is_empty()).map(|k| indent_of(lines[k])).unwrap_or(0);
    while i < to {
        let l = lines[i];
        let t = l.trim();
        if t.is_empty() || indent_of(l) != base || !t.ends_with(':') || t.starts_with('@') {
            i += 1;
            continue;
        }
        let mut e = i;
        let mut k = i + 1;
        while k < to && (lines[k].trim().is_empty() || indent_of(lines[k]) > base) {
            if !lines[k].trim().is_empty() {
                e = k;
            }
            k += 1;
        }
        if e == i {
            i += 1;
            continue;
        }
        let mut start = i;
        while start > from && lines[start - 1].trim_start().starts_with('@') && indent_of(lines[start - 1]) == base {
            start -= 1;
        }
        let len = e - start + 1;
        if (MIN_LINES..=MAX_LINES).contains(&len) {
            out.push((start, e));
        } else if len > MAX_LINES && level == 0 {
            indent_blocks(lines, i + 1, e + 1, 1, out);
        }
        i = e + 1;
    }
}

fn sql_blocks(lines: &[&str], out: &mut Vec<(usize, usize)>) {
    let mut start: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if start.is_none() && !l.trim().is_empty() {
            start = Some(i);
        }
        if l.contains(';') {
            if let Some(s) = start.take() {
                if (MIN_LINES..=MAX_LINES).contains(&(i - s + 1)) {
                    out.push((s, i));
                }
            }
        }
    }
}

// ---------- tokens ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tk {
    Ident,
    /// a keyword of a language: part of the shape
    Kw,
    Str,
    Num,
    Punct,
}

#[derive(Clone, Copy, Debug)]
struct Tok {
    kind: Tk,
    s: usize,
    e: usize,
}

/// Keywords of the languages (all together: a name of one language that is a keyword of another only makes the
/// grouping a little stricter).
const KEYWORDS: &[&str] = &[
    "fn",
    "pub",
    "let",
    "mut",
    "const",
    "static",
    "struct",
    "enum",
    "impl",
    "trait",
    "mod",
    "use",
    "crate",
    "self",
    "Self",
    "super",
    "where",
    "async",
    "await",
    "move",
    "return",
    "if",
    "else",
    "match",
    "for",
    "while",
    "loop",
    "in",
    "break",
    "continue",
    "as",
    "dyn",
    "ref",
    "type",
    "unsafe",
    "extern",
    "true",
    "false",
    "None",
    "Some",
    "Ok",
    "Err",
    "function",
    "var",
    "class",
    "extends",
    "implements",
    "interface",
    "export",
    "import",
    "from",
    "default",
    "new",
    "this",
    "null",
    "undefined",
    "typeof",
    "instanceof",
    "try",
    "catch",
    "finally",
    "throw",
    "throws",
    "switch",
    "case",
    "yield",
    "of",
    "def",
    "lambda",
    "pass",
    "elif",
    "with",
    "not",
    "and",
    "or",
    "is",
    "raise",
    "except",
    "assert",
    "func",
    "package",
    "go",
    "chan",
    "select",
    "defer",
    "range",
    "map",
    "final",
    "void",
    "private",
    "protected",
    "public",
    "abstract",
    "override",
    "required",
    "late",
    "factory",
    "get",
    "set",
    "namespace",
    "using",
    "foreach",
    "echo",
    "require",
    "include",
    "nil",
    "True",
    "False",
    "val",
    "fun",
    "object",
    "data",
    "when",
    "init",
    "guard",
    "it",
    "do",
    "then",
    "fi",
    "done",
    "esac",
    "local",
    "create",
    "table",
    "CREATE",
    "TABLE",
    "insert",
    "INSERT",
    "into",
    "INTO",
    "values",
    "VALUES",
    "select",
    "SELECT",
    "FROM",
    "where",
    "WHERE",
    "alter",
    "ALTER",
    "add",
    "ADD",
    "column",
    "COLUMN",
    "primary",
    "PRIMARY",
    "key",
    "KEY",
    "references",
    "REFERENCES",
    "not",
    "NOT",
    "NULL",
    "default",
    "DEFAULT",
];

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// The tokens of `orig[from..to]`, read on its cleaned copy (strings and comments blanked: comments are skipped,
/// a string is one token from quote to quote).
fn tokenize(cl: &str, from: usize, to: usize) -> Vec<Tok> {
    let b = cl.as_bytes();
    let mut out = Vec::new();
    let mut i = from;
    while i < to {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let st = i;
        if c.is_ascii_digit() {
            while i < to && (is_word_byte(b[i]) || b[i] == b'.') {
                i += 1;
            }
            out.push(Tok { kind: Tk::Num, s: st, e: i });
            continue;
        }
        if is_word_byte(c) {
            while i < to && is_word_byte(b[i]) {
                i += 1;
            }
            let w = &cl[st..i];
            out.push(Tok { kind: if KEYWORDS.contains(&w) { Tk::Kw } else { Tk::Ident }, s: st, e: i });
            continue;
        }
        if c == b'"' || c == b'\'' || c == b'`' {
            // a string: its content is blanked, so the next same quote closes it (a triple quote: the next three)
            let triple = b.get(i + 1) == Some(&c) && b.get(i + 2) == Some(&c);
            let (open, close_len) = if triple { (3, 3) } else { (1, 1) };
            let mut j = i + open;
            while j < to && b[j] != c {
                if b[j] != b' ' && b[j] != b'\n' && b[j] != b'\t' && b[j] != b'\r' {
                    break;
                }
                j += 1;
            }
            if j < to && b[j] == c && (!triple || (b.get(j + 1) == Some(&c) && b.get(j + 2) == Some(&c))) {
                i = j + close_len;
                out.push(Tok { kind: Tk::Str, s: st, e: i });
                continue;
            }
            // a lifetime ('a) or a lone quote
            i = st + 1;
            out.push(Tok { kind: Tk::Punct, s: st, e: i });
            continue;
        }
        // one character of punctuation (a whole UTF-8 character)
        i += 1;
        while i < to && (b[i] & 0xC0) == 0x80 {
            i += 1;
        }
        out.push(Tok { kind: Tk::Punct, s: st, e: i });
    }
    out
}

fn shape_hash(cl: &str, toks: &[Tok]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for t in toks {
        t.kind.hash(&mut h);
        if matches!(t.kind, Tk::Kw | Tk::Punct) {
            cl[t.s..t.e].hash(&mut h);
        }
    }
    toks.len().hash(&mut h);
    h.finish()
}

fn same_shape(cl_a: &str, a: &[Tok], cl_b: &str, b: &[Tok]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.kind == y.kind && (!matches!(x.kind, Tk::Kw | Tk::Punct) || cl_a[x.s..x.e] == cl_b[y.s..y.e]))
}

// ---------- patterns ----------

struct Source {
    rel: String,
    text: String,
    cl: String,
    line_starts: Vec<usize>,
}

impl Source {
    fn new(rel: String, text: String, lang: Lang) -> Source {
        let cl = index::clean(&text, lang);
        let line_starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        Source { rel, text, cl, line_starts }
    }
    fn range(&self, a: usize, b: usize) -> (usize, usize) {
        let s = self.line_starts[a];
        let e = self.line_starts.get(b + 1).map(|x| x - 1).unwrap_or(self.text.len());
        (s, e)
    }
    fn line_of(&self, off: usize) -> usize {
        self.line_starts.partition_point(|s| *s <= off).saturating_sub(1)
    }
}

#[derive(Clone, Copy)]
struct BlockRef {
    file: usize,
    a: usize,
    b: usize,
}

/// `\`, `$` and `}` are written `\\`, `\$`, `\}` in a snippet body.
fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '$' | '}') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

const ATTR_SKIP: &[&str] = &[
    "override",
    "Override",
    "inline",
    "derive",
    "allow",
    "cfg",
    "must_use",
    "doc",
    "deprecated",
    "SuppressWarnings",
    "pragma",
    "visibleForTesting",
    "immutable",
    "staticmethod",
    "classmethod",
    "property",
    "dataclass",
];
const NAME_STOP: &[&str] = &[
    "String", "str", "int", "bool", "void", "Vec", "Option", "Result", "Future", "Promise", "Object", "Map", "List", "Box", "Arc", "usize", "u32", "i32", "u64", "i64", "f64", "f32", "u8", "dynamic",
    "any", "number", "string", "boolean",
];

/// The word typed to insert a pattern: an attribute or decorator of the block (`#[test]` → "test", `@Get(...)` →
/// "get"), else a name all the blocks share (`extends StatelessWidget` → "widget"), else its first keyword ("fn").
fn trigger(cl: &str, toks: &[Tok], literal: &[bool], lang: Lang) -> String {
    let text = |t: &Tok| &cl[t.s..t.e];
    // the head: up to the first `{` (or the `:` that ends a Python header)
    let mut depth = 0;
    let mut head = toks.len();
    for (i, t) in toks.iter().enumerate() {
        match text(t) {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "{" if depth == 0 => {
                head = i;
                break;
            }
            ":" if depth == 0 && toks.get(i + 1).is_none_or(|n| cl[t.e..n.s].contains('\n')) => {
                head = i;
                break;
            }
            _ => {}
        }
    }
    let head = &toks[..head];
    let mut word = String::new();
    // attributes: #[a::b] and @a.b(...); their tokens are not names of the block
    let mut in_attr = vec![false; head.len()];
    let mut i = 0;
    while i < head.len() {
        let t = text(&head[i]);
        if t == "#" && head.get(i + 1).is_some_and(|n| text(n) == "[") || t == "@" {
            let mut j = i + if t == "#" { 2 } else { 1 };
            // a path of names: a.b.c / a::b (a name right after a name is the next thing)
            let mut last = None;
            let mut want_name = true;
            while j < head.len() {
                let named = head[j].kind == Tk::Ident || head[j].kind == Tk::Kw;
                if named && want_name {
                    last = Some(j);
                    want_name = false;
                } else if !named && matches!(text(&head[j]), ":" | ".") {
                    want_name = true;
                } else {
                    break;
                }
                j += 1;
            }
            if let Some(l) = last {
                let w = text(&head[l]);
                if word.is_empty() && literal[l] && !ATTR_SKIP.contains(&w) {
                    word = w.to_string();
                }
            }
            // the arguments of the attribute, and the `]` of Rust's
            if j < head.len() && text(&head[j]) == "(" {
                let mut depth = 0;
                while j < head.len() {
                    match text(&head[j]) {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            if t == "#" && j < head.len() && text(&head[j]) == "]" {
                j += 1;
            }
            for f in in_attr.iter_mut().take(j).skip(i) {
                *f = true;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    if word.is_empty() {
        if let Some((_, t)) = head.iter().enumerate().find(|(k, t)| lang != Lang::Sql && !in_attr[*k] && t.kind == Tk::Ident && literal[*k] && !NAME_STOP.contains(&text(t)) && text(t).len() > 1) {
            let w = text(t);
            let parts = split_words(w);
            word = if w.as_bytes()[0].is_ascii_uppercase() { parts.last().cloned().unwrap_or_default() } else { parts.first().cloned().unwrap_or_default() };
        }
    }
    if word.is_empty() {
        if let Some((_, t)) = head
            .iter()
            .enumerate()
            .find(|(k, t)| !in_attr[*k] && t.kind == Tk::Kw && !matches!(text(t), "pub" | "export" | "default" | "async" | "public" | "private" | "protected" | "static" | "final" | "const"))
        {
            word = text(t).to_string();
        }
    }
    let w: String = word.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '_').take(16).collect();
    if w.is_empty() {
        "pattern".into()
    } else {
        w
    }
}

/// The words of an identifier: getUserName → get, user, name; get_user → get, user.
fn split_words(w: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let cs: Vec<char> = w.chars().collect();
    for (i, c) in cs.iter().enumerate() {
        if *c == '_' || *c == '$' || *c == '-' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if c.is_uppercase() && i > 0 && (cs[i - 1].is_lowercase() || cs.get(i + 1).is_some_and(|n| n.is_lowercase())) && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(*c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn abbreviate(s: &str, n: usize) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= n {
        t
    } else {
        format!("{}…", t.chars().take(n).collect::<String>())
    }
}

/// The pattern of a group of blocks with the same shape, or None when it is not worth one.
fn build(srcs: &[Source], members: &[(BlockRef, Vec<Tok>)], lang: Lang, total: usize) -> Option<Pattern> {
    let (rep, rep_toks) = &members[0];
    let rs = &srcs[rep.file];
    let n = rep_toks.len();
    let text = |m: usize, i: usize| {
        let (r, t) = &members[m];
        let s = &srcs[r.file];
        &s.text[t[i].s..t[i].e]
    };
    // literal: the same text in every block
    let literal: Vec<bool> = (0..n).map(|i| (1..members.len()).all(|m| text(m, i) == text(0, i))).collect();
    let fixed = literal.iter().filter(|l| **l).count();
    let holes = n - fixed;
    if holes == 0 || n < 10 || fixed * 10 < n * 4 {
        return None;
    }
    // the same differing values in several places: one placeholder
    let mut numbers: HashMap<Vec<&str>, u32> = HashMap::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let first_line = &rs.text[rs.line_starts[rep.a]..];
    let base = &first_line[..first_line.len() - first_line.trim_start().len()];
    let base = &base[..base.find('\n').unwrap_or(base.len())];
    let dedent = |g: &str| -> String {
        // after each line break, the indentation of the block's first line goes
        let mut o = String::new();
        for (k, part) in g.split('\n').enumerate() {
            if k > 0 {
                o.push('\n');
                o.push_str(part.strip_prefix(base).unwrap_or(part));
            } else {
                o.push_str(part);
            }
        }
        o
    };
    let mut body = String::new();
    for i in 0..n {
        let t = &rep_toks[i];
        if i > 0 {
            let p = &rep_toks[i - 1];
            let g = &rs.text[p.e..t.s];
            let gc = &rs.cl[p.e..t.s];
            let g = if g == gc {
                dedent(g)
            } else {
                // a comment was there: it goes, with its line; the blank lines and the next line's indentation stay
                let segs: Vec<&str> = g.split('\n').collect();
                if segs.len() == 1 {
                    " ".to_string()
                } else {
                    let blanks = segs[1..segs.len() - 1].iter().filter(|x| x.trim().is_empty()).count();
                    let ls = rs.line_starts[rs.line_of(t.s)];
                    let ind = &rs.text[ls..t.s];
                    let ind = &ind[..ind.len() - ind.trim_start().len()];
                    dedent(&format!("{}{}", "\n".repeat((1 + blanks).min(2)), ind))
                }
            };
            body.push_str(&g);
        }
        if literal[i] {
            body.push_str(&esc(text(0, i)));
            continue;
        }
        let key: Vec<&str> = (0..members.len()).map(|m| text(m, i)).collect();
        let next = numbers.len() as u32 + 1;
        let num = *numbers.entry(key).or_insert(next);
        let v = text(0, i);
        let (open, inner, close) = if t.kind == Tk::Str {
            // the quotes stay outside the placeholder when every block uses the same
            let q = |s: &str| -> (usize, usize) {
                let b = s.as_bytes();
                let c = b[0];
                let n = if b.len() >= 6 && b[1] == c && b[2] == c { 3 } else { 1 };
                let prefix_ok = matches!(c, b'"' | b'\'' | b'`');
                if prefix_ok {
                    (n, n)
                } else {
                    (0, 0)
                }
            };
            let (o, c) = q(v);
            let same = (0..members.len()).all(|m| {
                let s = text(m, i);
                s.len() >= o + c && s[..o] == v[..o] && s[s.len() - c..] == v[v.len() - c..]
            });
            if same && v.len() >= o + c {
                (&v[..o], &v[o..v.len() - c], &v[v.len() - c..])
            } else {
                ("", v, "")
            }
        } else {
            ("", v, "")
        };
        body.push_str(&esc(open));
        if seen.insert(num) && !inner.is_empty() {
            body.push_str(&format!("${{{num}:{}}}", esc(inner)));
        } else {
            body.push_str(&format!("${{{num}}}"));
        }
        body.push_str(&esc(close));
    }
    if numbers.len() > 12 {
        return None;
    }
    body.push_str("$0");
    let lines = body.matches('\n').count() + 1;
    let start_line = rs.line_of(rep_toks[0].s);
    let shown = rs.text[rs.line_starts[start_line]..].lines().map(str::trim).find(|l| !(l.starts_with("#[") || l.starts_with('@'))).unwrap_or("");
    let prefix = trigger(&rs.cl, rep_toks, &literal, lang);
    let language = language_name(lang).unwrap_or("").to_string();
    Some(Pattern {
        title: format!("Pattern: {} · ×{total} in project", abbreviate(shown, 40)),
        prefix,
        language,
        ext: index::ext_of(&rs.rel),
        body,
        count: total,
        example: rs.rel.clone(),
        example_line: start_line as u32,
        lines,
    })
}

/// The patterns of some files of one language (relative path, text): the pure part of `patterns_for`.
#[allow(dead_code)] // public API (tests, later callers)
pub fn find_patterns(files: &[(String, String)], lang: Lang) -> Vec<Pattern> {
    find_patterns_until(files, lang, Instant::now() + TIME)
}

fn find_patterns_until(files: &[(String, String)], lang: Lang, deadline: Instant) -> Vec<Pattern> {
    if language_name(lang).is_none() {
        return Vec::new();
    }
    let mut srcs: Vec<Source> = Vec::new();
    let mut groups: HashMap<u64, Vec<BlockRef>> = HashMap::new();
    for (rel, text) in files.iter().take(MAX_FILES) {
        if Instant::now() > deadline {
            break;
        }
        if text.len() > MAX_FILE_BYTES {
            continue;
        }
        let src = Source::new(rel.clone(), text.clone(), lang);
        let fi = srcs.len();
        for (a, b) in blocks(&src.cl, lang) {
            let (s, e) = src.range(a, b);
            let toks = tokenize(&src.cl, s, e);
            if toks.len() < 10 {
                continue;
            }
            let first = &src.cl[toks[0].s..toks[0].e];
            if matches!(first, "import" | "use" | "package" | "from" | "include" | "require" | "extern" | "#") && !src.cl[toks[0].s..].starts_with("#[") {
                continue;
            }
            groups.entry(shape_hash(&src.cl, &toks)).or_default().push(BlockRef { file: fi, a, b });
        }
        srcs.push(src);
    }
    let mut out: Vec<(usize, Pattern)> = Vec::new();
    for refs in groups.values() {
        if refs.len() < 3 {
            continue;
        }
        let files_in: HashSet<usize> = refs.iter().map(|r| r.file).collect();
        if files_in.len() < 2 {
            continue;
        }
        // the members, the same shape as the first (a hash can collide), identical copies once
        let mut members: Vec<(BlockRef, Vec<Tok>)> = Vec::new();
        let mut texts: HashSet<&str> = HashSet::new();
        let mut total = 0;
        for r in refs {
            let s = &srcs[r.file];
            let (a, b) = s.range(r.a, r.b);
            let toks = tokenize(&s.cl, a, b);
            if let Some((f, ft)) = members.first() {
                if !same_shape(&srcs[f.file].cl, ft, &s.cl, &toks) {
                    continue;
                }
            }
            total += 1;
            if texts.insert(&s.text[a..b]) && members.len() < MAX_MEMBERS {
                members.push((*r, toks));
            }
        }
        if total < 3 || members.len() < 2 || members.iter().map(|m| m.0.file).collect::<HashSet<_>>().len() < 2 {
            continue;
        }
        if let Some(p) = build(&srcs, &members, lang, total) {
            out.push((p.count * p.lines, p));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.example.cmp(&b.1.example)).then(a.1.example_line.cmp(&b.1.example_line)));
    out.into_iter().map(|(_, p)| p).take(MAX_PATTERNS).collect()
}

fn read_files(root: &Path, rels: &[String], deadline: Instant) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for rel in rels.iter().take(MAX_FILES) {
        if Instant::now() > deadline {
            break;
        }
        if let Some(t) = index::read_source(&root.join(rel)).filter(|t| t.len() <= MAX_FILE_BYTES) {
            v.push((rel.clone(), t));
        }
    }
    v
}

struct Cached {
    generation: u64,
    at: Instant,
    list: Arc<Vec<Pattern>>,
}

fn cache() -> &'static Mutex<HashMap<(PathBuf, &'static str), Cached>> {
    static C: OnceLock<Mutex<HashMap<(PathBuf, &'static str), Cached>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The patterns of the language of `ext` in the project of an index (blocking, up to a few seconds: call it on a
/// background thread). Kept: computed again only when the index changed and the last time is 2 minutes old.
pub fn patterns_for(ix: &Index, ext: &str) -> Arc<Vec<Pattern>> {
    let lang = index::lang_of(ext);
    let Some(name) = language_name(lang) else { return Arc::new(Vec::new()) };
    let key = (ix.root().to_path_buf(), name);
    let generation = ix.generation();
    if let Some(c) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if c.generation == generation || c.at.elapsed() < Duration::from_secs(120) {
            return c.list.clone();
        }
    }
    let deadline = Instant::now() + TIME;
    let files = read_files(ix.root(), &ix.files(Some(lang)), deadline);
    let list = Arc::new(find_patterns_until(&files, lang, deadline + Duration::from_secs(2)));
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, Cached { generation, at: Instant::now(), list: list.clone() });
    list
}

/// The same for a project folder without an index (walks it the way the index does).
#[allow(dead_code)] // public API (tests, later callers)
pub fn patterns_for_root(root: &Path, ext: &str) -> Vec<Pattern> {
    let lang = index::lang_of(ext);
    if language_name(lang).is_none() {
        return Vec::new();
    }
    let deadline = Instant::now() + TIME;
    let rels: Vec<String> = index::project_files(root, index::MAX_FILES, deadline, &AtomicBool::new(false)).into_iter().filter(|r| index::lang_of(&index::ext_of(r)) == lang).collect();
    let files = read_files(root, &rels, deadline);
    find_patterns_until(&files, lang, deadline + Duration::from_secs(2))
}

/// The patterns whose trigger fits what is typed (a prefix, or the initials / letters in order), best first.
pub fn complete<'a>(patterns: &'a [Pattern], typed: &str) -> Vec<&'a Pattern> {
    if typed.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<(i32, &Pattern)> = patterns.iter().filter_map(|p| index::match_score(&p.prefix, typed).map(|s| (s, p))).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.count.cmp(&a.1.count)));
    v.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn rust_tests(names: &[(&str, &str, i32)]) -> String {
        let mut s = String::from("use super::*;\n\n");
        for (name, arg, n) in names {
            s.push_str(&format!("#[test]\nfn {name}() {{\n    // checks {name}\n    let v = parse(\"{arg}\");\n    assert_eq!(v.len(), {n});\n    assert!(v.is_ok());\n}}\n\n"));
        }
        s
    }

    #[test]
    fn rust_test_functions_make_a_pattern() {
        let files = vec![
            ("src/a.rs".to_string(), rust_tests(&[("parses_lines", "a\\nb", 2), ("parses_empty", "", 0)])),
            ("src/b.rs".to_string(), rust_tests(&[("reads_one", "x", 1)])),
            ("src/c.rs".to_string(), "fn main() {\n    println!(\"hi\");\n}\n".to_string()),
        ];
        let ps = find_patterns(&files, Lang::Rust);
        assert_eq!(ps.len(), 1, "{ps:#?}");
        let p = &ps[0];
        assert_eq!(p.prefix, "test");
        assert_eq!(p.count, 3);
        assert_eq!(p.language, "rust");
        assert_eq!(p.ext, "rs");
        assert_eq!(p.example, "src/a.rs");
        assert_eq!(p.example_line, 2);
        assert!(p.title.starts_with("Pattern: fn parses_lines() { · ×3 in project"), "{}", p.title);
        // the name, the string and the number differ; the comment's name was the function's: not kept
        assert_eq!(p.body, "#[test]\nfn ${1:parses_lines}() {\n    let v = parse(\"${2:a\\\\nb}\");\n    assert_eq!(v.len(), ${3:2});\n    assert!(v.is_ok());\n\\}$0");
        let expanded = super::super::snippets::expand(&p.body, &BTreeMap::new(), &|_| None);
        assert_eq!(expanded, "#[test]\nfn parses_lines() {\n    let v = parse(\"a\\nb\");\n    assert_eq!(v.len(), 2);\n    assert!(v.is_ok());\n}");
        assert_eq!(complete(&ps, "te").len(), 1);
        assert!(complete(&ps, "zz").is_empty());
        assert_eq!(p.to_snippet().prefix, "test");
    }

    #[test]
    fn mirrors_and_widgets() {
        let widget = |name: &str, text: &str| {
            format!("import 'package:flutter/material.dart';\n\nclass {name} extends StatelessWidget {{\n  const {name}({{super.key}});\n\n  @override\n  Widget build(BuildContext context) {{\n    return Text('{text}');\n  }}\n}}\n")
        };
        let files: Vec<(String, String)> = [("Home", "home"), ("About", "about"), ("Help", "help")].iter().enumerate().map(|(i, (n, t))| (format!("lib/w{i}.dart"), widget(n, t))).collect();
        let ps = find_patterns(&files, Lang::Dart);
        assert_eq!(ps.len(), 1, "{ps:#?}");
        let p = &ps[0];
        assert_eq!(p.prefix, "widget");
        // the class name comes back as the same placeholder in the constructor
        assert!(p.body.starts_with("class ${1:Home} extends StatelessWidget {\n  const ${1}({super.key\\});"), "{}", p.body);
        assert!(p.body.contains("return Text('${2:home}');"), "{}", p.body);
        let expanded = super::super::snippets::expand(&p.body, &BTreeMap::from([(1, "Card".to_string())]), &|_| None);
        assert!(expanded.starts_with("class Card extends StatelessWidget {\n  const Card({super.key});"), "{expanded}");
    }

    #[test]
    fn needs_three_blocks_from_two_files_and_skips_trivial() {
        let one = rust_tests(&[("a1", "x", 1), ("a2", "y", 2), ("a3", "z", 3)]);
        assert!(find_patterns(&[("a.rs".into(), one.clone())], Lang::Rust).is_empty());
        let two = rust_tests(&[("b1", "x", 1)]);
        assert_eq!(find_patterns(&[("a.rs".into(), one), ("b.rs".into(), two)], Lang::Rust).len(), 1);
        // identical blocks are not a pattern (nothing to fill)
        let same = rust_tests(&[("same", "x", 1)]);
        assert!(find_patterns(&[("a.rs".into(), same.clone()), ("b.rs".into(), same.clone()), ("c.rs".into(), same)], Lang::Rust).is_empty());
        // languages without patterns
        assert!(find_patterns(&[("a.css".into(), ".a { x: 1 }".into())], Lang::Css).is_empty());
    }

    #[test]
    fn python_and_sql_blocks() {
        let py = |n: &str, v: i32| format!("import pytest\n\n@pytest.mark.slow\ndef test_{n}(client):\n    res = client.get(\"/{n}\")\n    assert res.status == {v}\n\n");
        let files = vec![("t/a.py".to_string(), py("users", 200) + &py("items", 404)), ("t/b.py".to_string(), py("orders", 200))];
        let ps = find_patterns(&files, Lang::Python);
        assert_eq!(ps.len(), 1, "{ps:#?}");
        assert_eq!(ps[0].prefix, "slow");
        assert!(ps[0].body.starts_with("@pytest.mark.slow\ndef ${1:test_users}(client):\n    res = client.get(\"${2:/users}\")"), "{}", ps[0].body);

        let sql = |t: &str| format!("CREATE TABLE {t} (\n  id SERIAL PRIMARY KEY,\n  name TEXT NOT NULL\n);\n");
        let files = vec![("m/1.sql".to_string(), sql("users") + &sql("teams")), ("m/2.sql".to_string(), sql("posts"))];
        let ps = find_patterns(&files, Lang::Sql);
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].prefix, "create");
        assert!(ps[0].body.starts_with("CREATE TABLE ${1:users} (\n  id SERIAL"), "{}", ps[0].body);
    }

    #[test]
    fn from_a_project_folder() {
        let base = std::env::temp_dir().join(format!("nx-code-patterns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::write(base.join("src/a.rs"), rust_tests(&[("a1", "x", 1), ("a2", "y", 2)])).unwrap();
        std::fs::write(base.join("src/b.rs"), rust_tests(&[("b1", "z", 3)])).unwrap();
        let ps = patterns_for_root(&base, "rs");
        assert_eq!(ps.len(), 1);
        let ix = Index::new(&base);
        ix.build();
        let ps = patterns_for(&ix, "rs");
        assert_eq!(ps.len(), 1);
        assert!(Arc::ptr_eq(&ps, &patterns_for(&ix, "rs")));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// NX_INDEX_BENCH=/path cargo test ... patterns::tests::bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench() {
        let Ok(root) = std::env::var("NX_INDEX_BENCH") else { return };
        for ext in ["rs", "ts", "dart", "py", "go", "c", "sh", "sql", "kt", "php"] {
            let t = Instant::now();
            let ps = patterns_for_root(Path::new(&root), ext);
            println!("{ext}: {} patterns in {:?}", ps.len(), t.elapsed());
            for p in ps.iter().take(6) {
                println!("  [{}] {}  ({}:{}, {} lines)", p.prefix, p.title, p.example, p.example_line + 1, p.lines);
            }
            if let Some(p) = ps.first() {
                println!("{}\n", p.body);
            }
        }
    }
}
