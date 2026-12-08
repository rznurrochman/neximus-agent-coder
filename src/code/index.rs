//! The project index: the names that the files of a project declare (functions, classes, fields, CSS classes, SQL
//! tables...) and how often each word is used, read by hand-written scanners for many languages. The editors of the
//! agent window propose them as the user types, next to what a language server knows, with nothing to install.
//!
//! One index per project folder (`for_root`), built on a background thread and kept up to date file by file
//! (`update_file` when an editor saves or changes a file, `remove_file`). `suggest` answers the completion callback;
//! `document_symbols` lists the symbols of one text for "Go to Symbol in File" without a language server.
//!
//! The scanners do not parse: they read line by line, with strings and comments blanked out first, and follow the
//! brackets (or the indentation) to know whether a line is at the top of the file, in a class, in a function... so
//! a few names are missed and a few odd ones come in. Names inside function bodies are left out (locals); the word
//! table still knows them.
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Folders never indexed (dependencies, build output, caches), whatever .gitignore says.
pub const SKIP_DIRS: &[&str] =
    &[".git", "node_modules", "target", "build", "dist", ".dart_tool", "vendor", "__pycache__", ".venv", "venv", ".next", ".nuxt", ".svelte-kit", ".gradle", ".idea", ".cache", "coverage", "Pods"];
/// At most this many files are read for one project (the first ones the walk finds).
pub const MAX_FILES: usize = 20_000;
/// Larger files are left out (generated code, data).
pub const MAX_FILE_BYTES: u64 = 1 << 20;
/// A build stops reading files after this long (what was read so far is kept).
pub const BUILD_TIME: Duration = Duration::from_secs(30);
/// At most this many proposals per question.
pub const MAX_ITEMS: usize = 50;

/// Files that are not text, or text nobody completes from (lock files, logs, source maps, keys).
const SKIP_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "ico", "icns", "webp", "avif", "tif", "tiff", "psd", "xcf", "svg", "pdf", "zip", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "jar", "war", "apk", "aab",
    "ipa", "dmg", "iso", "img", "exe", "dll", "so", "dylib", "a", "o", "obj", "lib", "class", "pyc", "pyo", "wasm", "bin", "dat", "db", "sqlite", "sqlite3", "woff", "woff2", "ttf", "otf", "eot",
    "ttc", "mp3", "mp4", "m4a", "wav", "ogg", "flac", "webm", "mov", "avi", "mkv", "lock", "map", "log", "csv", "tsv", "keystore", "jks", "p12", "pfx", "pem", "der", "crt", "key", "appimage", "deb",
    "rpm", "snap", "pdb", "glb", "blend", "fbx", "heic", "sketch", "fig",
];
const SKIP_NAMES: &[&str] = &["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lockb", "composer.lock", "poetry.lock", "Podfile.lock", "pubspec.lock", "Cargo.lock"];

// ---------- languages, kinds, symbols ----------

/// The families of languages the scanners know (TypeScript, JSX, Vue and Svelte are read as JavaScript).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Js,
    Python,
    Go,
    Php,
    Dart,
    Java,
    Kotlin,
    CSharp,
    C,
    Swift,
    Ruby,
    Lua,
    Css,
    Html,
    Shell,
    Sql,
    Markdown,
    Other,
}

/// The language family of a file extension ("rs", "tsx"; any case).
pub fn lang_of(ext: &str) -> Lang {
    match ext.to_ascii_lowercase().as_str() {
        "rs" => Lang::Rust,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" | "astro" => Lang::Js,
        "py" | "pyi" | "pyw" => Lang::Python,
        "go" => Lang::Go,
        "php" | "phtml" => Lang::Php,
        "dart" => Lang::Dart,
        "java" => Lang::Java,
        "kt" | "kts" => Lang::Kotlin,
        "cs" => Lang::CSharp,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" | "ino" => Lang::C,
        "swift" => Lang::Swift,
        "rb" | "rake" | "gemspec" => Lang::Ruby,
        "lua" => Lang::Lua,
        "css" | "scss" | "sass" | "less" => Lang::Css,
        "html" | "htm" | "xhtml" => Lang::Html,
        "sh" | "bash" | "zsh" | "ksh" | "fish" => Lang::Shell,
        "sql" | "psql" | "ddl" => Lang::Sql,
        "md" | "markdown" | "mdx" => Lang::Markdown,
        _ => Lang::Other,
    }
}

/// The extension of a path, lowercased ("" for "Makefile").
pub fn ext_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Function,
    Method,
    Class,
    Struct,
    Interface,
    Enum,
    /// a value of an enum
    Member,
    Type,
    Constant,
    Variable,
    Field,
    Module,
    Macro,
    /// a CSS custom property (--x)
    Property,
    /// a CSS class or id (in a stylesheet or a class= / id= of HTML)
    Selector,
    Table,
    /// a Markdown heading (document symbols only)
    Heading,
    /// a word used in the project, not known as a declaration
    Word,
    File,
    Folder,
}

impl Kind {
    /// The CompletionItemKind of LSP that shows the same icon / word.
    #[allow(dead_code)] // public API (tests, later callers)
    pub fn lsp(self) -> u32 {
        match self {
            Kind::Word => 1,
            Kind::Method => 2,
            Kind::Function | Kind::Macro => 3,
            Kind::Field => 5,
            Kind::Variable => 6,
            Kind::Class => 7,
            Kind::Interface => 8,
            Kind::Module | Kind::Heading => 9,
            Kind::Property => 10,
            Kind::Selector => 12,
            Kind::Enum => 13,
            Kind::File => 17,
            Kind::Folder => 19,
            Kind::Member => 20,
            Kind::Constant => 21,
            Kind::Struct | Kind::Table => 22,
            Kind::Type => 25,
        }
    }
    /// A word for it, shown beside a proposal.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::Method => "method",
            Kind::Class => "class",
            Kind::Struct => "struct",
            Kind::Interface => "interface",
            Kind::Enum => "enum",
            Kind::Member => "enum member",
            Kind::Type => "type",
            Kind::Constant => "constant",
            Kind::Variable => "variable",
            Kind::Field => "field",
            Kind::Module => "module",
            Kind::Macro => "macro",
            Kind::Property => "property",
            Kind::Selector => "selector",
            Kind::Table => "table",
            Kind::Heading => "heading",
            Kind::Word => "word",
            Kind::File => "file",
            Kind::Folder => "folder",
        }
    }
}

/// A declared name.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sym {
    pub name: String,
    pub kind: Kind,
    /// 0-based line
    pub line: u32,
    /// byte column of the name in its line (UTF-8)
    pub col: u32,
    /// the declaring line, trimmed and cut to about 60 characters
    pub detail: String,
    /// the class / struct / module / table it belongs to ("" at the top of the file)
    pub container: String,
}

/// A completion proposal.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Item {
    /// what is shown and matched
    pub label: String,
    /// a few words beside it (the declaring line and the file)
    pub detail: String,
    /// what is written: the whole name for names; for paths and module names, only the part not typed yet
    pub insert: String,
    pub kind: Kind,
    /// higher first
    pub score: i32,
}

/// Where the user is typing.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    /// the file, relative to the project root ("src/main.rs")
    pub file: String,
    /// its extension ("rs")
    pub ext: String,
    /// the text of the line before the cursor
    pub line_before: String,
}

impl Ctx {
    pub fn new(file: &str, line_before: &str) -> Ctx {
        Ctx { file: file.to_string(), ext: ext_of(file), line_before: line_before.to_string() }
    }
}

// ---------- text helpers ----------

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// The identifier at the start of `s` (letters, digits, `_`, and `$` for JS / PHP) and the rest, trimmed.
fn word(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && (is_ident_byte(b[i]) || b[i] == b'$') {
        i += 1;
    }
    (&s[..i], s[i..].trim_start())
}

/// `s` without the keyword `kw` at its start (the keyword must end there), trimmed.
fn kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let r = s.strip_prefix(kw)?;
    if r.bytes().next().is_some_and(|b| is_ident_byte(b) || b == b'$') {
        return None;
    }
    Some(r.trim_start())
}

/// The identifier at the end of `s` and what is before it.
fn trailing_ident(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    let mut i = b.len();
    while i > 0 && (is_ident_byte(b[i - 1]) || b[i - 1] == b'$') {
        i -= 1;
    }
    (&s[i..], s[..i].trim_end())
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 120 && !n.as_bytes()[0].is_ascii_digit()
}

fn all_caps(n: &str) -> bool {
    n.len() > 1 && n.bytes().any(|b| b.is_ascii_uppercase()) && !n.bytes().any(|b| b.is_ascii_lowercase())
}

/// Skips a bracketed part at the start of `s` (`<T, U>`, `(a, b)`): the rest after it.
fn skip_balanced(s: &str, open: u8, close: u8) -> &str {
    let b = s.as_bytes();
    if b.first() != Some(&open) {
        return s;
    }
    let mut depth = 0;
    for (i, c) in b.iter().enumerate() {
        if *c == open {
            depth += 1;
        } else if *c == close {
            depth -= 1;
            if depth == 0 {
                return s[i + 1..].trim_start();
            }
        }
    }
    ""
}

/// The index of the bracket that closes the one at `at`.
fn matching(s: &str, at: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.as_bytes().iter().enumerate().skip(at) {
        if *c == open {
            depth += 1;
        } else if *c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The declaring line as a detail: trimmed, without its opening brace, spaces collapsed, about 60 characters.
fn sig(orig: &str) -> String {
    let t = orig.trim();
    let t = t.strip_suffix('{').unwrap_or(t).trim_end();
    let mut out = String::new();
    let mut space = false;
    for c in t.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(c);
        if out.len() >= 60 {
            out.push('…');
            break;
        }
    }
    out
}

/// The text with the contents of strings and comments replaced by spaces (same length, same line breaks), so
/// that brackets and words in them do not count. The quotes themselves stay.
pub(crate) fn clean(text: &str, lang: Lang) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let slash = matches!(lang, Lang::Rust | Lang::Js | Lang::Go | Lang::Php | Lang::Dart | Lang::Java | Lang::Kotlin | Lang::CSharp | Lang::C | Lang::Swift | Lang::Css);
    let hash = matches!(lang, Lang::Python | Lang::Ruby | Lang::Shell | Lang::Php);
    let dashdash = matches!(lang, Lang::Sql | Lang::Lua);
    let dq = !matches!(lang, Lang::Sql);
    let sq = !matches!(lang, Lang::Rust);
    let backtick = matches!(lang, Lang::Js | Lang::Go | Lang::Shell);
    let triple = matches!(lang, Lang::Python | Lang::Dart | Lang::Kotlin | Lang::Swift | Lang::Java);
    // the languages whose ordinary strings may run over several lines
    let multiline = matches!(lang, Lang::Rust | Lang::Php | Lang::Shell | Lang::Ruby | Lang::Sql);
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for c in out.iter_mut().take(to.min(b.len())).skip(from) {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    let eol = |i: usize| b[i..].iter().position(|c| *c == b'\n').map(|p| i + p).unwrap_or(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        let prev = if i > 0 { b[i - 1] } else { b'\n' };
        if slash && c == b'/' && next == b'/' && (lang != Lang::Css || prev.is_ascii_whitespace() || prev == b';' || prev == b'{' || prev == b'}') {
            let e = eol(i);
            blank(&mut out, i, e);
            i = e;
            continue;
        }
        if slash && c == b'/' && next == b'*' {
            let e = text[i + 2..].find("*/").map(|p| i + 2 + p + 2).unwrap_or(b.len());
            blank(&mut out, i, e);
            i = e;
            continue;
        }
        if hash && c == b'#' && !(lang == Lang::Php && next == b'[') && !(lang == Lang::Shell && !(prev.is_ascii_whitespace() || prev == b';')) {
            let e = eol(i);
            blank(&mut out, i, e);
            i = e;
            continue;
        }
        if dashdash && c == b'-' && next == b'-' {
            let e = eol(i);
            blank(&mut out, i, e);
            i = e;
            continue;
        }
        // Rust raw strings: r"..", r#".."#, br".."
        if lang == Lang::Rust && (c == b'r' || (c == b'b' && next == b'r')) && !is_ident_byte(prev) {
            let mut j = if c == b'b' { i + 2 } else { i + 1 };
            let mut hashes = 0;
            while j < b.len() && b[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < b.len() && b[j] == b'"' {
                let close = format!("\"{}", "#".repeat(hashes));
                let e = text[j + 1..].find(&close).map(|p| j + 1 + p).unwrap_or(b.len());
                blank(&mut out, j + 1, e);
                i = (e + close.len()).min(b.len());
                continue;
            }
        }
        // Rust: 'x' and '\n' are characters, 'a is a lifetime
        if lang == Lang::Rust && c == b'\'' {
            let end = if next == b'\\' {
                b[i + 2..].iter().take(12).position(|c| *c == b'\'').map(|p| i + 2 + p)
            } else {
                let n = text[i + 1..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
                (b.get(i + 1 + n) == Some(&b'\'')).then_some(i + 1 + n)
            };
            if let Some(e) = end {
                blank(&mut out, i + 1, e);
                i = e + 1;
            } else {
                i += 1;
            }
            continue;
        }
        if (c == b'"' && dq) || (c == b'\'' && sq) || (c == b'`' && backtick) {
            if triple && c != b'`' && b.get(i + 1) == Some(&c) && b.get(i + 2) == Some(&c) {
                let q = &text[i..i + 3];
                let e = text[i + 3..].find(q).map(|p| i + 3 + p).unwrap_or(b.len());
                blank(&mut out, i + 3, e);
                i = (e + 3).min(b.len());
                continue;
            }
            let ml = multiline || c == b'`';
            let mut j = i + 1;
            while j < b.len() {
                if b[j] == b'\\' && !(lang == Lang::Shell && c == b'\'') {
                    j += 2;
                    continue;
                }
                if b[j] == c || (b[j] == b'\n' && !ml) {
                    break;
                }
                j += 1;
            }
            let j = j.min(b.len());
            blank(&mut out, i + 1, j);
            i = if j < b.len() && b[j] == c { j + 1 } else { j };
            continue;
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

// ---------- the scanners ----------

/// The kind of block a `{` opened.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Blk {
    Class,
    Struct,
    Enum,
    Module,
    Func,
    Object,
    Other,
}

struct Frame {
    blk: Blk,
    name: String,
}

/// What one line declares.
#[derive(Default)]
struct Out<'a> {
    decls: Vec<(&'a str, Kind)>,
    /// the kind (and name) of the block its first `{` opens
    opens: Option<(Blk, &'a str)>,
    /// Go: `const (` starts a group whose lines are each a declaration
    group: Option<Kind>,
    /// Dart / Java: the values of an enum end at a `;`, members follow
    enum_done: bool,
}

impl<'a> Out<'a> {
    fn decl(name: &'a str, kind: Kind, opens: Option<Blk>) -> Out<'a> {
        let mut o = Out::default();
        if valid_name(name) {
            o.decls.push((name, kind));
        }
        o.opens = opens.map(|b| (b, name));
        o
    }
    fn opens(blk: Blk, name: &'a str) -> Out<'a> {
        Out { opens: Some((blk, name)), ..Default::default() }
    }
}

/// Words that start statements, never declarations.
const CONTROL: &[&str] = &[
    "if", "else", "for", "while", "do", "switch", "case", "catch", "try", "return", "throw", "new", "delete", "await", "yield", "goto", "sizeof", "typeof", "function", "super", "this", "using",
    "import", "package", "library", "part", "break", "continue", "match", "loop", "assert", "print", "echo", "elif", "with", "in", "of", "not", "and", "or", "is", "as",
];

fn byte_off(line: &str, part: &str) -> usize {
    (part.as_ptr() as usize).saturating_sub(line.as_ptr() as usize).min(line.len())
}

/// The scanner of the languages with braces: Rust, the JavaScript family, Go, PHP, Dart, Java, Kotlin, C#, C / C++,
/// Swift. Follows the `{ }` to know the block a line is in; declarations are read at the top, in classes / structs
/// / enums / modules and in object literals, never in function bodies.
fn scan_braces(text: &str, cl: &str, lang: Lang, out: &mut Vec<Sym>) {
    let mut stack: Vec<Frame> = Vec::new();
    let mut paren = 0i32;
    let mut pending: Option<(Blk, String)> = None;
    let mut group: Option<Kind> = None;
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let start_paren = paren;
        let mut t = line.trim_start();
        // the braces that start the line end their blocks before the line is read
        while let Some(r) = t.strip_prefix('}') {
            stack.pop();
            t = r.trim_start();
        }
        let t = t.trim_end();
        let continuation = [":", "where", "extends", "implements", "with", "->", "throws", "on ", ",", ")", "+", "&", "|", "=>", "#", "@"];
        if pending.is_some() && start_paren == 0 && !t.is_empty() && !t.starts_with('{') && !continuation.iter().any(|c| t.starts_with(c)) {
            pending = None;
        }
        let in_func = stack.iter().any(|f| f.blk == Blk::Func);
        let ctx = stack.last().map(|f| f.blk);
        let o = if t.is_empty() || in_func {
            Out::default()
        } else if start_paren == 0 {
            let container = stack.iter().rev().find(|f| f.blk != Blk::Other && f.blk != Blk::Object).map(|f| f.name.as_str()).unwrap_or("");
            match lang {
                Lang::Rust => rust_line(t, ctx),
                Lang::Js => js_line(t, ctx),
                Lang::Go => go_line(t, ctx),
                Lang::Php => php_line(t, ctx),
                _ => clike_line(t, ctx, lang, container),
            }
        } else if start_paren == 1 && group.is_some() {
            let mut o = Out::default();
            let (w, _) = word(t);
            if valid_name(w) {
                o.decls.push((w, group.unwrap_or(Kind::Constant)));
            }
            o
        } else {
            Out::default()
        };
        if !o.decls.is_empty() {
            let container = stack.iter().rev().find(|f| matches!(f.blk, Blk::Class | Blk::Struct | Blk::Enum | Blk::Module)).map(|f| f.name.clone()).unwrap_or_default();
            for (name, kind) in &o.decls {
                out.push(Sym { name: name.to_string(), kind: *kind, line: ln as u32, col: byte_off(line, name) as u32, detail: sig(orig), container: container.clone() });
            }
        }
        // `enum Mode { light, dark }`: the values on the same line
        if o.opens.is_some_and(|(b, _)| b == Blk::Enum) {
            if let Some(open) = t.find('{') {
                let inner = &t[open + 1..];
                let inner = &inner[..inner.find('}').unwrap_or(inner.len())];
                let container = o.opens.map(|(_, n)| n).unwrap_or("");
                for n in enum_values(inner) {
                    out.push(Sym { name: n.to_string(), kind: Kind::Member, line: ln as u32, col: byte_off(line, n) as u32, detail: sig(orig), container: container.to_string() });
                }
            }
        }
        if o.enum_done {
            if let Some(f) = stack.last_mut() {
                f.blk = Blk::Class;
            }
        }
        if o.group.is_some() {
            group = o.group;
        }
        let mut first = o.opens.map(|(b, n)| (b, n.to_string())).or_else(|| pending.take());
        let tb = t.as_bytes();
        for (i, c) in tb.iter().enumerate() {
            match c {
                b'{' => {
                    let declared = if paren == 0 { first.take() } else { None };
                    let (blk, name) = declared.unwrap_or_else(|| (default_blk(lang, &t[..i]), String::new()));
                    stack.push(Frame { blk, name });
                }
                b'}' => {
                    stack.pop();
                }
                b'(' | b'[' => paren += 1,
                b')' | b']' => {
                    paren = (paren - 1).max(0);
                    if paren == 0 {
                        group = None;
                    }
                }
                b';' if paren == 0 => first = None,
                _ => {}
            }
        }
        pending = first;
    }
}

/// The values of an enum in a list: `A, B(1), C = 2;` (up to a `;`).
fn enum_values(s: &str) -> Vec<&str> {
    let s = &s[..s.find(';').unwrap_or(s.len())];
    let s = kw(s, "case").unwrap_or(s);
    let mut out = Vec::new();
    let mut depth = 0;
    let mut startp = 0;
    let b = s.as_bytes();
    for i in 0..=b.len() {
        match b.get(i).copied().unwrap_or(b',') {
            b'(' | b'{' | b'[' | b'<' => depth += 1,
            b')' | b'}' | b']' | b'>' => depth -= 1,
            b',' if depth <= 0 => {
                let part = s[startp..i].trim();
                let part = part.strip_prefix('@').map(|p| word(p).1).unwrap_or(part);
                let part = kw(part, "case").unwrap_or(part);
                let (n, r) = word(part);
                if valid_name(n) && !CONTROL.contains(&n) && (r.is_empty() || r.starts_with(['(', '=', '{'])) {
                    out.push(n);
                }
                startp = i + 1;
            }
            _ => {}
        }
    }
    out
}

/// The kind of a `{` no declaration opened: an object literal in JavaScript (`= {`, `({`, `: {`, `export default {`).
fn default_blk(lang: Lang, before: &str) -> Blk {
    if lang != Lang::Js {
        return Blk::Other;
    }
    let b = before.trim_end();
    if b.is_empty() || b.ends_with('=') || b.ends_with('(') || b.ends_with(':') || b.ends_with(',') || b.ends_with('[') || b.ends_with("return") || b.ends_with("default") || b.ends_with('?') {
        if b.ends_with("=>") {
            return Blk::Func;
        }
        return Blk::Object;
    }
    Blk::Other
}

fn strip_vis(s: &str) -> &str {
    if let Some(r) = kw(s, "pub") {
        if r.starts_with('(') {
            return skip_balanced(r, b'(', b')');
        }
        return r;
    }
    s
}

fn rust_line(t: &str, ctx: Option<Blk>) -> Out<'_> {
    if let Some(r) = t.strip_prefix("macro_rules!") {
        let (n, _) = word(r.trim_start());
        return Out::decl(n, Kind::Macro, Some(Blk::Other));
    }
    if t.starts_with('#') {
        return Out::default();
    }
    let mut s = strip_vis(t);
    match ctx {
        Some(Blk::Struct) => {
            let (n, r) = word(s);
            if r.starts_with(':') && !r.starts_with("::") {
                return Out::decl(n, Kind::Field, None);
            }
            return Out::default();
        }
        Some(Blk::Enum) => {
            let (n, r) = word(s);
            if n.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase()) && (r.is_empty() || r.starts_with([',', '(', '{', '='])) {
                return Out::decl(n, Kind::Member, Some(Blk::Struct));
            }
            return Out::default();
        }
        Some(Blk::Object) | Some(Blk::Other) => return Out::default(),
        _ => {}
    }
    loop {
        if let Some(r) = kw(s, "async").or_else(|| kw(s, "unsafe")).or_else(|| kw(s, "default")) {
            s = r;
        } else if let Some(r) = kw(s, "extern") {
            s = if r.starts_with('"') { r[1..].find('"').map(|p| r[p + 2..].trim_start()).unwrap_or("") } else { r };
        } else if let Some(r) = kw(s, "const").filter(|r| r.starts_with("fn") || r.starts_with("unsafe") || r.starts_with("async") || r.starts_with("extern")) {
            s = r;
        } else {
            break;
        }
    }
    let (w, r) = word(s);
    match w {
        "fn" => {
            let (n, _) = word(r);
            let kind = if ctx == Some(Blk::Class) { Kind::Method } else { Kind::Function };
            Out::decl(n, kind, Some(Blk::Func))
        }
        "struct" | "union" => Out::decl(word(r).0, Kind::Struct, Some(Blk::Struct)),
        "enum" => Out::decl(word(r).0, Kind::Enum, Some(Blk::Enum)),
        "trait" => Out::decl(word(r).0, Kind::Interface, Some(Blk::Class)),
        "type" => Out::decl(word(r).0, Kind::Type, None),
        "mod" => Out::decl(word(r).0, Kind::Module, Some(Blk::Module)),
        "const" | "static" => {
            let r = kw(r, "mut").unwrap_or(r);
            let (n, _) = word(r);
            if n == "_" {
                return Out::default();
            }
            Out::decl(n, Kind::Constant, None)
        }
        "impl" => {
            let r = skip_balanced(r, b'<', b'>');
            let target = match r.find(" for ") {
                Some(i) => &r[i + 5..],
                None => r,
            };
            let target = target.trim_start().trim_start_matches(['&', '*']).trim_start();
            let target = kw(target, "dyn").unwrap_or(target);
            let end = target.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(target.len());
            let path = &target[..end];
            let n = path.rsplit("::").next().unwrap_or(path);
            Out::opens(Blk::Class, n)
        }
        _ => Out::default(),
    }
}

fn js_fn_value(v: &str) -> bool {
    let v = v.trim_start();
    let v = kw(v, "async").unwrap_or(v);
    v.starts_with("function")
        || (v.starts_with('(') && v.contains("=>"))
        || {
            let (w, r) = word(v);
            !w.is_empty() && r.starts_with("=>")
        }
        || v.starts_with("React.memo")
        || v.starts_with("memo(")
        || v.starts_with("forwardRef")
        || v.starts_with("React.forwardRef")
}

fn js_line(t: &str, ctx: Option<Blk>) -> Out<'_> {
    if t.starts_with('@') || t.starts_with('<') || t.starts_with('.') {
        return Out::default();
    }
    let mut s = t;
    loop {
        if let Some(r) = kw(s, "export").or_else(|| kw(s, "default")).or_else(|| kw(s, "declare")).or_else(|| kw(s, "abstract")) {
            s = r;
        } else {
            break;
        }
    }
    match ctx {
        None | Some(Blk::Module) => {}
        Some(Blk::Class) | Some(Blk::Object) | Some(Blk::Struct) => {
            let mut m = s;
            loop {
                let (w, r) = word(m);
                let modifier = matches!(w, "public" | "private" | "protected" | "static" | "readonly" | "override" | "async" | "declare" | "accessor" | "abstract")
                    || (matches!(w, "get" | "set") && r.as_bytes().first().is_some_and(|b| is_ident_byte(*b) || *b == b'#' || *b == b'['));
                if modifier && !r.is_empty() && !r.starts_with(['(', ':', '=', '?', ';']) {
                    m = r;
                } else {
                    break;
                }
            }
            let m = m.trim_start_matches(['*', '#']).trim_start();
            let (n, r) = word(m);
            if n.is_empty() || CONTROL.contains(&n) || n == "constructor" {
                return Out::opens(Blk::Func, "");
            }
            let r = r.trim_start_matches(['?', '!']).trim_start();
            if r.starts_with('(') || r.starts_with('<') {
                let kind = if ctx == Some(Blk::Struct) || ctx == Some(Blk::Class) || ctx == Some(Blk::Object) { Kind::Method } else { Kind::Function };
                return Out::decl(n, kind, Some(Blk::Func));
            }
            if let Some(v) = r.strip_prefix('=').or_else(|| r.strip_prefix(':')) {
                if js_fn_value(v) {
                    return Out::decl(n, Kind::Method, Some(Blk::Func));
                }
                let mut o = Out::decl(n, Kind::Field, None);
                o.opens = None;
                return o;
            }
            if r.is_empty() || r.starts_with(';') || r.starts_with(',') {
                if ctx != Some(Blk::Object) {
                    return Out::decl(n, Kind::Field, None);
                }
            }
            return Out::default();
        }
        Some(Blk::Enum) => {
            let (n, r) = word(s);
            if valid_name(n) && (r.is_empty() || r.starts_with([',', '='])) {
                return Out::decl(n, Kind::Member, None);
            }
            return Out::default();
        }
        _ => return Out::default(),
    }
    let s = kw(s, "async").unwrap_or(s);
    let (w, r) = word(s);
    match w {
        "function" => {
            let r = r.trim_start_matches('*').trim_start();
            Out::decl(word(r).0, Kind::Function, Some(Blk::Func))
        }
        "class" => Out::decl(word(r).0, Kind::Class, Some(Blk::Class)),
        "interface" => Out::decl(word(r).0, Kind::Interface, Some(Blk::Struct)),
        "type" => {
            let (n, rr) = word(r);
            if rr.starts_with('=') || rr.starts_with('<') {
                return Out::decl(n, Kind::Type, Some(Blk::Struct));
            }
            Out::default()
        }
        "enum" => Out::decl(word(r).0, Kind::Enum, Some(Blk::Enum)),
        "const" if r.starts_with("enum") => Out::decl(word(kw(r, "enum").unwrap_or("")).0, Kind::Enum, Some(Blk::Enum)),
        "namespace" | "module" if !r.starts_with('.') && !r.starts_with('=') => Out::decl(word(r).0, Kind::Module, Some(Blk::Module)),
        "const" | "let" | "var" => {
            let mut o = Out::default();
            if r.starts_with('{') || r.starts_with('[') {
                // destructuring: { a, b: c, ...d } names a, c, d
                let close = if r.starts_with('{') { '}' } else { ']' };
                let inner = &r[1..r.find(close).unwrap_or(r.len())];
                for part in inner.split(',') {
                    let p = part.rsplit(':').next().unwrap_or(part).trim().trim_start_matches("...");
                    let p = p.split('=').next().unwrap_or(p).trim();
                    let (n, _) = word(p);
                    if valid_name(n) && n.len() == p.len() {
                        o.decls.push((n, Kind::Variable));
                    }
                }
                return o;
            }
            let (n, rest) = word(r);
            let value = rest.split_once('=').map(|(_, v)| v).unwrap_or("");
            if js_fn_value(value) {
                return Out::decl(n, Kind::Function, Some(Blk::Func));
            }
            let kind = if all_caps(n) || (w == "const" && n.len() > 1 && n.bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())) { Kind::Constant } else { Kind::Variable };
            let mut o = Out::decl(n, kind, None);
            o.opens = None;
            o
        }
        _ => Out::default(),
    }
}

fn go_line(t: &str, ctx: Option<Blk>) -> Out<'_> {
    match ctx {
        Some(Blk::Struct) => {
            let (n, r) = word(t);
            if valid_name(n) && !r.is_empty() && !r.starts_with(['.', '(', '=', ':']) {
                return Out::decl(n, Kind::Field, Some(Blk::Struct));
            }
            return Out::default();
        }
        Some(Blk::Class) => {
            let (n, r) = word(t);
            if r.starts_with('(') {
                return Out::decl(n, Kind::Method, None);
            }
            return Out::default();
        }
        None => {}
        _ => return Out::default(),
    }
    let (w, r) = word(t);
    match w {
        "func" => {
            if r.starts_with('(') {
                let after = skip_balanced(r, b'(', b')');
                return Out::decl(word(after).0, Kind::Method, Some(Blk::Func));
            }
            Out::decl(word(r).0, Kind::Function, Some(Blk::Func))
        }
        "type" => {
            if r.starts_with('(') {
                return Out { group: Some(Kind::Type), ..Default::default() };
            }
            let (n, rr) = word(r);
            let rr = skip_balanced(rr, b'[', b']');
            if rr.starts_with("struct") {
                return Out::decl(n, Kind::Struct, Some(Blk::Struct));
            }
            if rr.starts_with("interface") {
                return Out::decl(n, Kind::Interface, Some(Blk::Class));
            }
            Out::decl(n, Kind::Type, None)
        }
        "const" | "var" => {
            let kind = if w == "const" { Kind::Constant } else { Kind::Variable };
            if r.starts_with('(') {
                return Out { group: Some(kind), ..Default::default() };
            }
            // var x, y int = ...: the names before the type
            let mut o = Out::default();
            for part in r.split('=').next().unwrap_or("").split(',') {
                let (n, _) = word(part.trim());
                if valid_name(n) {
                    o.decls.push((n, kind));
                }
            }
            o
        }
        _ => Out::default(),
    }
}

fn php_line(t: &str, ctx: Option<Blk>) -> Out<'_> {
    if t.starts_with("<?") || t.starts_with('#') || t.starts_with('<') {
        return Out::default();
    }
    if !matches!(ctx, None | Some(Blk::Class) | Some(Blk::Enum) | Some(Blk::Module)) {
        return Out::default();
    }
    let mut s = t;
    loop {
        let (w, r) = word(s);
        if matches!(w, "abstract" | "final" | "readonly" | "public" | "private" | "protected" | "static" | "var") && !r.is_empty() {
            s = r;
        } else {
            break;
        }
    }
    let (w, r) = word(s);
    let in_class = matches!(ctx, Some(Blk::Class) | Some(Blk::Enum));
    match w {
        "function" => {
            let r = r.trim_start_matches('&').trim_start();
            Out::decl(word(r).0, if in_class { Kind::Method } else { Kind::Function }, Some(Blk::Func))
        }
        "class" | "trait" => Out::decl(word(r).0, Kind::Class, Some(Blk::Class)),
        "interface" => Out::decl(word(r).0, Kind::Interface, Some(Blk::Class)),
        "enum" => Out::decl(word(r).0, Kind::Enum, Some(Blk::Enum)),
        "namespace" => {
            let end = r.find([';', ' ', '{']).unwrap_or(r.len());
            Out::decl(&r[..end], Kind::Module, Some(Blk::Module))
        }
        "const" => {
            // const NAME = or const TYPE NAME =
            let lhs = r.split('=').next().unwrap_or("").trim_end();
            let (n, _) = trailing_ident(lhs);
            Out::decl(n, Kind::Constant, None)
        }
        "case" if ctx == Some(Blk::Enum) => Out::decl(word(r).0, Kind::Member, None),
        _ if in_class => {
            // typed properties: ?int $count = 0;
            let end = s.find(['=', ';']).unwrap_or(s.len());
            if let Some(d) = s[..end].find('$') {
                let (n, _) = word(&s[d + 1..]);
                return Out::decl(n, Kind::Field, None);
            }
            Out::default()
        }
        _ => Out::default(),
    }
}

const CLIKE_MODS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "abstract",
    "sealed",
    "base",
    "virtual",
    "override",
    "async",
    "constexpr",
    "inline",
    "extern",
    "external",
    "unsafe",
    "partial",
    "readonly",
    "volatile",
    "required",
    "open",
    "data",
    "value",
    "inner",
    "lateinit",
    "suspend",
    "tailrec",
    "infix",
    "operator",
    "companion",
    "annotation",
    "mutating",
    "nonmutating",
    "fileprivate",
    "lazy",
    "weak",
    "unowned",
    "dynamic",
    "explicit",
    "friend",
    "export",
    "covariant",
    "synchronized",
    "native",
    "transient",
    "strictfp",
    "default",
    "new",
    "implicit",
    "actual",
    "expect",
    "factory",
    "final",
    "mixin",
    "interface",
    "noinline",
    "crossinline",
    "convenience",
    "indirect",
    "nonisolated",
    "throws",
    "async",
];
const TYPE_KWS: &[&str] = &["class", "struct", "interface", "enum", "record", "union", "object", "protocol", "extension", "mixin", "namespace", "typedef", "trait", "actor"];

/// Dart, Java, Kotlin, C#, C / C++, Swift.
fn clike_line<'a>(t: &'a str, ctx: Option<Blk>, lang: Lang, container: &str) -> Out<'a> {
    if !matches!(ctx, None | Some(Blk::Class) | Some(Blk::Struct) | Some(Blk::Enum) | Some(Blk::Module)) {
        return Out::default();
    }
    let mut s = t;
    // annotations: @Override, @JsonProperty("x"), [Attribute] (C#)
    while let Some(r) = s.strip_prefix('@') {
        let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(r.len());
        s = skip_balanced(r[end..].trim_start(), b'(', b')');
    }
    if lang == Lang::CSharp && s.starts_with('[') {
        s = skip_balanced(s, b'[', b']');
    }
    if s.is_empty() {
        return Out::default();
    }
    if s.starts_with('#') {
        if let Some(r) = kw(s[1..].trim_start(), "define") {
            return Out::decl(word(r).0, Kind::Macro, None);
        }
        return Out::default();
    }
    if ctx == Some(Blk::Enum) {
        let mut o = Out::default();
        for n in enum_values(s) {
            o.decls.push((n, Kind::Member));
        }
        // after the `;` come fields and methods (Java, Dart)
        o.enum_done = s.contains(';');
        return o;
    }
    let mut varish = false;
    let mut constant = false;
    loop {
        let (w, rest) = word(s);
        if w.is_empty() {
            break;
        }
        if TYPE_KWS.contains(&w) {
            let (n, r2) = word(rest);
            if w == "enum" && (n == "class" || n == "struct") {
                return Out::decl(word(r2).0, Kind::Enum, Some(Blk::Enum));
            }
            if w == "typedef" && TYPE_KWS.contains(&n) {
                // typedef struct { ... } Name; (the name comes after the block)
                return Out::opens(Blk::Class, "");
            }
            // `struct node *next;` is a field of type struct node, not a declaration of it
            let fits = r2.is_empty()
                || r2.starts_with(['{', ':', '<', '(', ';', '=', ','])
                || ["extends", "implements", "on", "with", "where", "private", "public", "internal", "constructor", "@"].iter().any(|k| r2.starts_with(k));
            if (!TYPE_KWS.contains(&n) || n.is_empty()) && (fits || w == "typedef") {
                let n = if w == "typedef" { trailing_ident(s.trim_end_matches(';').trim_end()).0 } else { n };
                return match w {
                    "class" | "record" | "object" | "actor" | "mixin" | "trait" => Out::decl(n, Kind::Class, Some(Blk::Class)),
                    "struct" | "union" => Out::decl(n, Kind::Struct, Some(Blk::Class)),
                    "interface" | "protocol" => Out::decl(n, Kind::Interface, Some(Blk::Class)),
                    "enum" => Out::decl(n, Kind::Enum, Some(Blk::Enum)),
                    "namespace" => Out::decl(n, Kind::Module, Some(Blk::Module)),
                    "extension" => {
                        if n == "on" || n.is_empty() {
                            return Out::opens(Blk::Class, "");
                        }
                        Out::decl(n, Kind::Class, Some(Blk::Class))
                    }
                    _ => Out::decl(n, Kind::Type, None),
                };
            }
            if !fits && !TYPE_KWS.contains(&n) {
                break;
            }
        }
        if matches!(w, "var" | "val" | "let" | "final" | "const" | "late") {
            varish = true;
            constant |= w == "const";
            s = rest;
            continue;
        }
        if CLIKE_MODS.contains(&w) && !rest.is_empty() && !rest.starts_with(['(', '=', ';', ':', '.']) {
            s = rest;
            continue;
        }
        if (lang == Lang::Kotlin && w == "fun") || (lang == Lang::Swift && w == "func") {
            let r = skip_balanced(rest, b'<', b'>');
            let mut pre = r[..r.find('(').unwrap_or(r.len())].trim_end();
            if pre.ends_with('>') {
                pre = pre[..pre.rfind('<').unwrap_or(0)].trim_end();
            }
            let (n, _) = trailing_ident(pre);
            let kind = if matches!(ctx, Some(Blk::Class) | Some(Blk::Struct)) { Kind::Method } else { Kind::Function };
            return Out::decl(n, kind, Some(Blk::Func));
        }
        if lang == Lang::Swift && (w == "init" || w == "deinit" || w == "subscript") {
            return Out::opens(Blk::Func, "");
        }
        break;
    }
    let in_type = matches!(ctx, Some(Blk::Class) | Some(Blk::Struct));
    if matches!(lang, Lang::Kotlin | Lang::Swift) {
        if varish {
            let (n, _) = word(s);
            let kind = if in_type {
                Kind::Field
            } else if constant || all_caps(n) {
                Kind::Constant
            } else {
                Kind::Variable
            };
            return Out::decl(n, kind, Some(Blk::Func));
        }
        return Out::default();
    }
    let first_word = word(s).0;
    if CONTROL.contains(&first_word) {
        return Out::default();
    }
    // a function or a method: Type name(...) {
    if let Some(p) = s.find('(') {
        let pre = s[..p].trim_end();
        if !pre.contains('=') {
            let mut pre = pre;
            if pre.ends_with('>') {
                // name<T>(
                if let Some(lt) = pre.rfind('<') {
                    pre = pre[..lt].trim_end();
                }
            }
            let (n, before) = trailing_ident(pre);
            let typed = !before.is_empty() && before.as_bytes().last().is_some_and(|b| is_ident_byte(*b) || matches!(b, b'>' | b']' | b'*' | b'&' | b'?' | b':'));
            let ok_before = typed || (lang == Lang::Dart && before.is_empty());
            let close = matching(s, p, b'(', b')');
            let rest = close.map(|c| s[c + 1..].trim()).unwrap_or("");
            let rest_ok = rest.is_empty()
                || ["{", "=>", "async", "const", "throws", "noexcept", "override", "final", "->", ":", "where", "sync", "=", "try"].iter().any(|k| rest.starts_with(k))
                || (rest.starts_with(';') && (lang == Lang::C || in_type));
            // a constructor (Foo(...) in class Foo, Foo::Foo(...) in C++): its body is a function's
            if valid_name(n) && rest_ok && (n == container || (lang == Lang::C && before.ends_with("::") && before.trim_end_matches("::").ends_with(n))) {
                return Out::opens(Blk::Func, "");
            }
            if valid_name(n) && ok_before && rest_ok && !before.ends_with('.') && !before.contains("->") && !CONTROL.contains(&n) && word(before).0 != "set" {
                let kind = if in_type { Kind::Method } else { Kind::Function };
                return Out::decl(n, kind, Some(Blk::Func));
            }
            if !rest_ok || n.is_empty() {
                return Out::default();
            }
        }
    }
    // a field or a variable: Type name; / Type name = ...; / C#'s Type Name { get; set; } / Dart's Type get name =>
    if in_type || (ctx.is_none() || ctx == Some(Blk::Module)) && (varish || lang == Lang::C || lang == Lang::Dart) {
        let term = s.find(['=', ';', '{']);
        let Some(term) = term else {
            return Out::default();
        };
        if s[..term].contains('(') || (s.as_bytes()[term] == b'=' && s.as_bytes().get(term + 1) == Some(&b'>') && !s[..term].contains(" get")) && !s[..term].trim_end().ends_with("get") {
            return Out::default();
        }
        let mut pre = s[..term].trim_end();
        if pre.ends_with(']') {
            if let Some(i) = pre.rfind('[') {
                pre = pre[..i].trim_end();
            }
        }
        let pre = pre.trim_end_matches(['?', '!']);
        let (n, before) = trailing_ident(pre);
        let before = before.strip_suffix("get").map(|b| b.trim_end()).unwrap_or(before);
        let typed = !before.is_empty() && before.as_bytes().last().is_some_and(|b| is_ident_byte(*b) || matches!(b, b'>' | b']' | b'*' | b'&' | b'?'));
        if valid_name(n) && (varish || typed) && !CONTROL.contains(&word(before).0) {
            let kind = if in_type {
                Kind::Field
            } else if constant || all_caps(n) {
                Kind::Constant
            } else {
                Kind::Variable
            };
            let opens = if s.as_bytes()[term] == b'{' { Some(Blk::Func) } else { None };
            let mut o = Out::decl(n, kind, opens);
            if opens.is_none() {
                o.opens = None;
            }
            return o;
        }
    }
    Out::default()
}

/// Python: the indentation tells the blocks.
fn scan_python(text: &str, cl: &str, out: &mut Vec<Sym>) {
    let mut stack: Vec<(usize, Blk, String)> = Vec::new();
    let mut paren = 0i32;
    let mut cont = false;
    let mut seen_self: HashSet<(String, String)> = HashSet::new();
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let start_paren = paren;
        let was_cont = cont;
        for c in line.bytes() {
            match c {
                b'(' | b'[' | b'{' => paren += 1,
                b')' | b']' | b'}' => paren = (paren - 1).max(0),
                _ => {}
            }
        }
        cont = line.trim_end().ends_with('\\');
        let t = line.trim();
        if start_paren > 0 || was_cont || t.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        while stack.last().is_some_and(|f| f.0 >= indent) {
            stack.pop();
        }
        let ctx = stack.last().map(|f| f.1);
        let class = stack.iter().rev().find(|f| f.1 == Blk::Class).map(|f| f.2.clone()).unwrap_or_default();
        let push = |name: &str, kind: Kind, container: &str, out: &mut Vec<Sym>| {
            if valid_name(name) {
                out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: byte_off(line, name) as u32, detail: sig(orig), container: container.to_string() });
            }
        };
        let s = kw(t, "async").unwrap_or(t);
        if let Some(r) = kw(s, "def") {
            let (n, _) = word(r);
            match ctx {
                None => push(n, Kind::Function, "", out),
                Some(Blk::Class) => push(n, Kind::Method, &class, out),
                _ => {}
            }
            stack.push((indent, Blk::Func, n.to_string()));
            continue;
        }
        if let Some(r) = kw(s, "class") {
            let (n, _) = word(r);
            if matches!(ctx, None | Some(Blk::Class)) {
                push(n, Kind::Class, &class, out);
            }
            stack.push((indent, Blk::Class, n.to_string()));
            continue;
        }
        if t.starts_with('@') {
            continue;
        }
        match ctx {
            None | Some(Blk::Class) => {
                for n in py_targets(t) {
                    let kind = if ctx.is_some() {
                        Kind::Field
                    } else if all_caps(n) {
                        Kind::Constant
                    } else {
                        Kind::Variable
                    };
                    push(n, kind, &class, out);
                }
            }
            Some(Blk::Func) if !class.is_empty() => {
                if let Some(r) = t.strip_prefix("self.") {
                    let (n, rest) = word(r);
                    let assigned = (rest.starts_with('=') && !rest.starts_with("==")) || rest.starts_with(':');
                    if assigned && seen_self.insert((class.clone(), n.to_string())) {
                        push(n, Kind::Field, &class, out);
                    }
                }
            }
            _ => {}
        }
        if t.ends_with(':') {
            stack.push((indent, Blk::Other, String::new()));
        }
    }
}

/// The names a Python statement assigns at its level: `a = `, `a, b = `, `a: int = `, `a: int`.
fn py_targets(t: &str) -> Vec<&str> {
    let b = t.as_bytes();
    let mut eq = None;
    for i in 0..b.len() {
        if b[i] == b'=' && b.get(i + 1) != Some(&b'=') && (i == 0 || !b"=!<>+-*/%&|^:@".contains(&b[i - 1])) {
            eq = Some(i);
            break;
        }
        if b[i] == b'(' || b[i] == b'[' {
            break;
        }
    }
    let lhs = match eq {
        Some(i) => &t[..i],
        None => {
            // an annotation without a value
            match t.split_once(':') {
                Some((l, r)) if !r.trim().is_empty() && !l.contains(' ') => l,
                _ => return Vec::new(),
            }
        }
    };
    let mut out = Vec::new();
    for part in lhs.split(',') {
        let p = part.split(':').next().unwrap_or(part).trim();
        let (n, rest) = word(p);
        if rest.is_empty() && valid_name(n) && !CONTROL.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// Ruby: def / class / module / attr_accessor and CONSTANTS, the nesting from the indentation.
fn scan_ruby(text: &str, cl: &str, out: &mut Vec<Sym>) {
    let mut stack: Vec<(usize, String)> = Vec::new();
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        while stack.last().is_some_and(|f| f.0 >= indent) {
            stack.pop();
        }
        let container = stack.last().map(|f| f.1.clone()).unwrap_or_default();
        let mut push = |name: &str, kind: Kind| {
            if valid_name(name) {
                out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: byte_off(line, name) as u32, detail: sig(orig), container: container.clone() });
            }
        };
        if let Some(r) = kw(t, "def") {
            let r = r.strip_prefix("self.").unwrap_or(r);
            let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '?' || c == '!' || c == '=')).unwrap_or(r.len());
            push(&r[..end], if indent > 0 { Kind::Method } else { Kind::Function });
        } else if let Some(r) = kw(t, "class").or_else(|| kw(t, "module")) {
            let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(r.len());
            let n = r[..end].rsplit("::").next().unwrap_or("");
            push(n, if t.starts_with("class") { Kind::Class } else { Kind::Module });
            stack.push((indent, n.to_string()));
        } else if let Some(r) = kw(t, "attr_accessor").or_else(|| kw(t, "attr_reader")).or_else(|| kw(t, "attr_writer")) {
            for p in r.split(',') {
                push(word(p.trim().trim_start_matches(':')).0, Kind::Field);
            }
        } else {
            let (n, r) = word(t);
            if r.starts_with('=') && !r.starts_with("==") && n.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase()) {
                push(n, Kind::Constant);
            }
        }
    }
}

fn scan_lua(text: &str, cl: &str, out: &mut Vec<Sym>) {
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let t = line.trim();
        let local = kw(t, "local");
        let s = local.unwrap_or(t);
        let mut push = |name: &str, kind: Kind, container: &str| {
            if valid_name(name) {
                out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: byte_off(line, name) as u32, detail: sig(orig), container: container.to_string() });
            }
        };
        if let Some(r) = kw(s, "function") {
            let end = r.find('(').unwrap_or(r.len());
            let path = r[..end].trim();
            match path.rfind([':', '.']) {
                Some(i) => push(&path[i + 1..], Kind::Method, &path[..i]),
                None => push(path, Kind::Function, ""),
            }
        } else if line.len() == t.len() || local.is_some() && line.len() - line.trim_start().len() == 0 {
            let (n, r) = word(s);
            if r.starts_with('=') && !r.starts_with("==") {
                let kind = if kw(r[1..].trim_start(), "function").is_some() { Kind::Function } else { Kind::Variable };
                push(n, kind, "");
            }
        }
    }
}

fn scan_shell(text: &str, cl: &str, out: &mut Vec<Sym>) {
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let t = line.trim();
        let top = line.len() == line.trim_start().len();
        let mut push = |name: &str, kind: Kind| {
            if valid_name(name) {
                out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: byte_off(line, name) as u32, detail: sig(orig), container: String::new() });
            }
        };
        let fname = |r: &str| -> usize { r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == ':' || c == '.')).unwrap_or(r.len()) };
        if let Some(r) = kw(t, "function") {
            push(&r[..fname(r)], Kind::Function);
            continue;
        }
        let end = fname(t);
        if end > 0 && t[end..].trim_start().starts_with("()") {
            push(&t[..end], Kind::Function);
            continue;
        }
        if let Some(r) = kw(t, "alias") {
            if let Some((n, _)) = r.split_once('=') {
                push(n.trim(), Kind::Macro);
            }
            continue;
        }
        let mut s = t;
        let mut exported = false;
        for k in ["export", "readonly", "declare", "typeset"] {
            if let Some(r) = kw(s, k) {
                exported = true;
                s = r;
                while s.starts_with('-') {
                    s = s.split_once(' ').map(|(_, r)| r.trim_start()).unwrap_or("");
                }
            }
        }
        if exported || top {
            let (n, r) = word(s);
            if r.starts_with('=') && s.as_bytes().get(n.len()) == Some(&b'=') {
                push(n, if all_caps(n) { Kind::Constant } else { Kind::Variable });
            }
        }
    }
}

const SQL_COLUMN_SKIP: &[&str] = &["primary", "constraint", "foreign", "unique", "key", "index", "check", "exclude", "like", "period", "fulltext", "spatial"];

/// SQL: CREATE TABLE / VIEW / FUNCTION... and the columns of the tables (also ALTER TABLE ... ADD COLUMN).
fn scan_sql(text: &str, cl: &str, out: &mut Vec<Sym>) {
    // tokens: words (with dots and quoted identifiers) and the punctuation that matters
    let b = cl.as_bytes();
    let mut toks: Vec<(usize, &str)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if is_ident_byte(c) || c == b'"' || c == b'`' || c == b'[' {
            let st = i;
            while i < b.len() {
                let c = b[i];
                if c == b'"' || c == b'`' {
                    let q = c;
                    i += 1;
                    while i < b.len() && b[i] != q && b[i] != b'\n' {
                        i += 1;
                    }
                    i += 1;
                } else if c == b'[' && i == st {
                    while i < b.len() && b[i] != b']' && b[i] != b'\n' {
                        i += 1;
                    }
                    i += 1;
                } else if is_ident_byte(c) || c == b'.' || c == b'$' {
                    i += 1;
                } else {
                    break;
                }
            }
            toks.push((st, &cl[st..i.min(b.len())]));
            continue;
        }
        if matches!(c, b'(' | b')' | b',' | b';') {
            toks.push((i, &cl[i..i + 1]));
        }
        i += 1;
    }
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut push = |off: usize, raw: &str, kind: Kind, container: &str| {
        let last = raw.rsplit('.').next().unwrap_or(raw);
        let name = last.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
        if !valid_name(name) {
            return;
        }
        let ln = starts.partition_point(|s| *s <= off).saturating_sub(1);
        let col = off - starts[ln] + (raw.len() - last.len()) + (last.len() - last.trim_start_matches(['"', '`', '[']).len());
        out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: col as u32, detail: sig(lines.get(ln).copied().unwrap_or("")), container: container.to_string() });
    };
    let is = |k: usize, w: &str| toks.get(k).is_some_and(|t| t.1.eq_ignore_ascii_case(w));
    let mut k = 0;
    while k < toks.len() {
        if is(k, "create") {
            let mut j = k + 1;
            while toks.get(j).is_some_and(|t| {
                ["or", "replace", "temp", "temporary", "unlogged", "global", "local", "virtual", "materialized", "unique", "external", "recursive", "definer", "algorithm"]
                    .iter()
                    .any(|m| t.1.eq_ignore_ascii_case(m))
            }) {
                j += 1;
            }
            let Some(what) = toks.get(j).map(|t| t.1.to_ascii_lowercase()) else { break };
            j += 1;
            if is(j, "if") {
                j += if is(j + 1, "not") { 3 } else { 2 };
            }
            let kind = match what.as_str() {
                "table" | "view" => Some(Kind::Table),
                "function" | "procedure" => Some(Kind::Function),
                "type" | "domain" => Some(Kind::Type),
                "sequence" | "trigger" | "index" => Some(Kind::Constant),
                "schema" | "database" => Some(Kind::Module),
                _ => None,
            };
            if let (Some(kind), Some(&(off, raw))) = (kind, toks.get(j)) {
                push(off, raw, kind, "");
                let table = raw.rsplit('.').next().unwrap_or(raw).trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']').to_string();
                if what == "table" && is(j + 1, "(") {
                    let mut depth = 1;
                    let mut expect = true;
                    let mut m = j + 2;
                    while m < toks.len() && depth > 0 {
                        let t = toks[m].1;
                        match t {
                            "(" => depth += 1,
                            ")" => depth -= 1,
                            "," if depth == 1 => expect = true,
                            ";" => break,
                            _ if depth == 1 && expect => {
                                if !SQL_COLUMN_SKIP.iter().any(|s| t.eq_ignore_ascii_case(s)) {
                                    push(toks[m].0, t, Kind::Field, &table);
                                }
                                expect = false;
                            }
                            _ => {}
                        }
                        m += 1;
                    }
                    k = m;
                    continue;
                }
            }
            k = j + 1;
            continue;
        }
        if is(k, "alter") && is(k + 1, "table") {
            let mut j = k + 2;
            if is(j, "if") {
                j += 2;
            }
            if is(j, "only") {
                j += 1;
            }
            let table = toks.get(j).map(|t| t.1.rsplit('.').next().unwrap_or(t.1).trim_matches(|c| c == '"' || c == '`').to_string()).unwrap_or_default();
            let mut m = j + 1;
            while m < toks.len() && toks[m].1 != ";" {
                if is(m, "add") {
                    let mut n = m + 1;
                    if is(n, "column") {
                        n += 1;
                    }
                    if is(n, "if") {
                        n += 3;
                    }
                    if let Some(&(off, raw)) = toks.get(n) {
                        if !SQL_COLUMN_SKIP.iter().any(|s| raw.eq_ignore_ascii_case(s)) {
                            push(off, raw, Kind::Field, &table);
                        }
                    }
                }
                m += 1;
            }
            k = m;
            continue;
        }
        k += 1;
    }
}

fn css_name_end(b: &[u8], st: usize) -> usize {
    let mut i = st;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-' || b[i] >= 0x80) {
        i += 1;
    }
    i
}

/// CSS / SCSS / Less: classes and ids of the selectors, custom properties, $variables, @variables, mixins.
fn scan_css(text: &str, cl: &str, out: &mut Vec<Sym>) {
    let mut seen: HashSet<(String, Kind)> = HashSet::new();
    for (ln, (orig, line)) in text.split('\n').zip(cl.split('\n')).enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let b = line.as_bytes();
        let mut push = |st: usize, en: usize, kind: Kind, detail: String| {
            let name = &line[st..en];
            if name.is_empty() || name.len() > 120 || !seen.insert((name.to_string(), kind)) {
                return;
            }
            out.push(Sym { name: name.to_string(), kind, line: ln as u32, col: st as u32, detail, container: String::new() });
        };
        // the statements of the line: --x: / $x: / @x:
        let mut st = 0;
        for i in 0..=b.len() {
            if i == b.len() || matches!(b[i], b';' | b'{' | b'}') {
                let part = &line[st..i];
                let p = part.trim_start();
                let off = st + (part.len() - p.len());
                let pb = p.as_bytes();
                let sigil = if p.starts_with("--") {
                    Some((2, Kind::Property))
                } else if pb.first() == Some(&b'$') {
                    Some((1, Kind::Variable))
                } else if pb.first() == Some(&b'@') {
                    Some((1, Kind::Variable))
                } else {
                    None
                };
                if let Some((n, kind)) = sigil {
                    let en = css_name_end(pb, n);
                    if en > n && p[en..].trim_start().starts_with(':') {
                        push(off, off + en, kind, sig(&orig[off.min(orig.len())..]));
                    }
                }
                st = i + 1;
            }
        }
        let t = line.trim_start();
        let off = line.len() - t.len();
        for (k, kind) in [("@mixin", Kind::Function), ("@function", Kind::Function), ("@keyframes", Kind::Constant)] {
            if let Some(r) = kw(t, k) {
                let s = off + (t.len() - r.len());
                push(s, css_name_end(b, s), kind, sig(orig));
            }
        }
        // the selectors: what is before a `{`, or a line of a list of selectors
        // (a line of a declaration ends with a comma too: `transition: a 1s,` — a word, a colon and a space)
        let decl_line = {
            let (w, r) = (t.split(':').next().unwrap_or(""), t.split_once(':').map(|x| x.1).unwrap_or("x"));
            !w.is_empty() && w.bytes().all(|c| c.is_ascii_alphabetic() || c == b'-') && (r.is_empty() || r.starts_with(' '))
        };
        let sel_end = match line.find('{') {
            Some(i) => i,
            None if t.trim_end().ends_with(',') && !decl_line => line.len(),
            None => 0,
        };
        if sel_end == 0 || t.starts_with('@') {
            continue;
        }
        let mut i = 0;
        while i < sel_end {
            let c = b[i];
            if (c == b'.' || c == b'#') && i + 1 < sel_end {
                let n = b[i + 1];
                let starts = n.is_ascii_alphabetic() || n == b'_' || (n == b'-' && b.get(i + 2).is_some_and(|x| !x.is_ascii_digit())) || n >= 0x80;
                let number = c == b'.' && i > 0 && b[i - 1].is_ascii_digit();
                if starts && !number {
                    let en = css_name_end(b, i + 1);
                    let what = if c == b'.' { "." } else { "#" };
                    push(i + 1, en, Kind::Selector, format!("{what}{}", &line[i + 1..en]));
                    i = en;
                    continue;
                }
            }
            i += 1;
        }
    }
}

/// id="x" and class="a b" (className= in JSX) of HTML, Vue, Svelte, JSX and PHP templates.
fn scan_html_attrs(text: &str, out: &mut Vec<Sym>) {
    let mut seen: HashSet<String> = HashSet::new();
    for (ln, line) in text.split('\n').enumerate() {
        for attr in ["id=", "class=", "className="] {
            let mut from = 0;
            while let Some(p) = line[from..].find(attr) {
                let at = from + p;
                from = at + attr.len();
                if at > 0 && !line.as_bytes()[at - 1].is_ascii_whitespace() {
                    continue;
                }
                let Some(&q) = line.as_bytes().get(from) else { break };
                if q != b'"' && q != b'\'' {
                    continue;
                }
                let vs = from + 1;
                let Some(ve) = line[vs..].find(q as char).map(|e| vs + e) else { break };
                let value = &line[vs..ve];
                let mut off = vs;
                for part in value.split(' ') {
                    let ok = !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') && !part.as_bytes()[0].is_ascii_digit();
                    if ok && seen.insert(format!("{attr}{part}")) {
                        let what = if attr == "id=" { "#" } else { "." };
                        out.push(Sym { name: part.to_string(), kind: Kind::Selector, line: ln as u32, col: off as u32, detail: format!("{what}{part}"), container: String::new() });
                    }
                    off += part.len() + 1;
                }
                from = ve + 1;
            }
        }
    }
}

fn scan_markdown(text: &str, out: &mut Vec<Sym>) {
    let mut fence = false;
    for (ln, line) in text.split('\n').enumerate() {
        let t = line.trim_end_matches('\r');
        if t.trim_start().starts_with("```") || t.trim_start().starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let hashes = t.bytes().take_while(|c| *c == b'#').count();
        if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
            let name = t[hashes..].trim().trim_end_matches('#').trim();
            if !name.is_empty() {
                let col = t.len() - t[hashes..].trim_start().len();
                out.push(Sym { name: name.chars().take(80).collect(), kind: Kind::Heading, line: ln as u32, col: col as u32, detail: "#".repeat(hashes), container: String::new() });
            }
        }
    }
}

fn html_like(ext: &str) -> bool {
    matches!(ext, "html" | "htm" | "xhtml" | "vue" | "svelte" | "astro" | "jsx" | "tsx" | "php" | "phtml" | "erb" | "hbs" | "handlebars" | "njk" | "twig" | "blade")
}

/// The symbols of a text and its text with strings and comments blanked (None for the languages read as they are).
fn scan_all(text: &str, ext: &str) -> (Vec<Sym>, Option<String>) {
    let lang = lang_of(ext);
    let mut out = Vec::new();
    let cleaned = match lang {
        Lang::Html | Lang::Markdown | Lang::Other => None,
        _ => Some(clean(text, lang)),
    };
    let cl = cleaned.as_deref().unwrap_or(text);
    match lang {
        Lang::Python => scan_python(text, cl, &mut out),
        Lang::Ruby => scan_ruby(text, cl, &mut out),
        Lang::Lua => scan_lua(text, cl, &mut out),
        Lang::Shell => scan_shell(text, cl, &mut out),
        Lang::Sql => scan_sql(text, cl, &mut out),
        Lang::Css => scan_css(text, cl, &mut out),
        Lang::Markdown => scan_markdown(text, &mut out),
        Lang::Html | Lang::Other => {}
        _ => scan_braces(text, cl, lang, &mut out),
    }
    if html_like(ext) {
        scan_html_attrs(text, &mut out);
    }
    // the same name declared twice in one place (overloads, #ifdef branches): the first
    let mut seen = HashSet::new();
    out.retain(|s| seen.insert((s.name.clone(), s.kind, s.container.clone())));
    out.truncate(5000);
    (out, cleaned)
}

/// The symbols of a file's text, in order, for "Go to Symbol in File" without a language server. `ext` is the
/// file's extension ("rs", "tsx").
pub fn document_symbols(text: &str, ext: &str) -> Vec<Sym> {
    let mut v = scan_all(text, &ext.to_ascii_lowercase()).0;
    v.sort_by_key(|s| (s.line, s.col));
    v
}

/// The words of a text: identifiers of 3 to 64 bytes (with `-` inside for CSS and HTML), and how often each is used.
fn words(text: &str, dash: bool) -> HashMap<&str, u32> {
    let b = text.as_bytes();
    let mut m: HashMap<&str, u32> = HashMap::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if is_ident_byte(c) || c == b'$' {
            let st = i;
            while i < b.len() && (is_ident_byte(b[i]) || b[i] == b'$' || (dash && b[i] == b'-' && b.get(i + 1).is_some_and(|n| is_ident_byte(*n)))) {
                i += 1;
            }
            let w = &text[st..i];
            if (3..=64).contains(&w.len()) && !b[st].is_ascii_digit() && w.bytes().any(|c| c.is_ascii_alphabetic() || c >= 0x80) {
                *m.entry(w).or_insert(0) += 1;
            }
            continue;
        }
        i += 1;
    }
    m
}

// ---------- the index ----------

/// A file as read: its symbols and its words (owned, before they are interned).
struct Analysis {
    lang: Lang,
    syms: Vec<Sym>,
    words: Vec<(String, u32)>,
    /// pubspec.yaml: the name of the Dart package
    dart: Option<String>,
}

fn analyze(rel: &str, text: &str) -> Analysis {
    let ext = ext_of(rel);
    let lang = lang_of(&ext);
    let (syms, cleaned) = scan_all(text, &ext);
    let dash = matches!(lang, Lang::Css | Lang::Html);
    let words = words(cleaned.as_deref().unwrap_or(text), dash).into_iter().map(|(w, n)| (w.to_string(), n)).collect();
    let dart = (rel == "pubspec.yaml" || rel.ends_with("/pubspec.yaml")).then(|| text.lines().find_map(|l| l.strip_prefix("name:").map(|n| n.trim().trim_matches(['"', '\'']).to_string()))).flatten();
    Analysis { lang, syms, words, dart }
}

struct FileData {
    lang: Lang,
    syms: Vec<Sym>,
    /// (word id, uses)
    words: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Inner {
    files: HashMap<String, FileData>,
    /// the interned words
    names: Vec<Arc<str>>,
    ids: HashMap<Arc<str>, u32>,
    /// uses of each word in the project
    count: Vec<u32>,
    /// Dart packages: name → the folder of its pubspec.yaml (relative)
    dart: HashMap<String, String>,
    /// the files changed or removed while the index was being built (the build's older copy must not win)
    touched: HashSet<String>,
}

impl Inner {
    fn intern(&mut self, w: &str) -> u32 {
        if let Some(id) = self.ids.get(w) {
            return *id;
        }
        let a: Arc<str> = Arc::from(w);
        let id = self.names.len() as u32;
        self.names.push(a.clone());
        self.ids.insert(a, id);
        self.count.push(0);
        id
    }
    fn drop_file(&mut self, rel: &str) {
        if let Some(old) = self.files.remove(rel) {
            for (id, n) in old.words {
                let c = &mut self.count[id as usize];
                *c = c.saturating_sub(n);
            }
        }
        self.dart.retain(|_, d| !(rel == "pubspec.yaml" && d.is_empty() || rel.strip_suffix("/pubspec.yaml") == Some(d.as_str())));
    }
    fn put(&mut self, rel: String, a: Analysis) {
        self.drop_file(&rel);
        let mut ws = Vec::with_capacity(a.words.len());
        for (w, n) in &a.words {
            let id = self.intern(w);
            self.count[id as usize] += n;
            ws.push((id, *n));
        }
        if let Some(name) = a.dart {
            self.dart.insert(name, parent(&rel).to_string());
        }
        self.files.insert(rel, FileData { lang: a.lang, syms: a.syms, words: ws });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// files are still being read (what was read so far is already used)
    Building,
    Ready,
}

pub struct Index {
    root: PathBuf,
    inner: RwLock<Inner>,
    /// 0 building, 1 ready
    state: AtomicU8,
    /// bumped at each change (patterns are computed again when it moved)
    generation: AtomicU64,
    cancel: AtomicBool,
}

/// The text of a file worth indexing: not binary, not larger than MAX_FILE_BYTES.
pub fn read_source(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return None;
    }
    Some(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}

/// Whether a file (relative path) is one the index reads, from its name alone.
pub fn wanted(rel: &str) -> bool {
    if rel.split('/').any(|c| SKIP_DIRS.contains(&c)) {
        return false;
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if SKIP_NAMES.contains(&name) || name.ends_with(".min.js") || name.ends_with(".min.css") || name.ends_with(".bundle.js") {
        return false;
    }
    !SKIP_EXT.contains(&ext_of(name).as_str())
}

/// The files of a project the index reads: the walk of `search` (.gitignore / .ignore, no hidden files) without
/// the SKIP_DIRS, at most `max`, in the order found.
pub fn project_files(root: &Path, max: usize, deadline: Instant, cancel: &AtomicBool) -> Vec<String> {
    let walk = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .ignore(true)
        .parents(true)
        .require_git(false)
        .max_filesize(Some(MAX_FILE_BYTES))
        .filter_entry(|e| !(e.file_type().is_some_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(|n| SKIP_DIRS.contains(&n))))
        .build();
    let mut out = Vec::new();
    for e in walk.flatten() {
        if cancel.load(Ordering::Relaxed) || Instant::now() > deadline {
            break;
        }
        if !e.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if wanted(&rel) {
            out.push(rel);
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

impl Index {
    /// An empty index of a project folder (`build` fills it).
    pub fn new(root: &Path) -> Index {
        Index { root: root.to_path_buf(), inner: RwLock::new(Inner::default()), state: AtomicU8::new(0), generation: AtomicU64::new(0), cancel: AtomicBool::new(false) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Building or ready, and the number of files indexed.
    pub fn status(&self) -> (Status, usize) {
        let st = if self.state.load(Ordering::Acquire) == 1 { Status::Ready } else { Status::Building };
        (st, self.inner.read().files.len())
    }

    /// A number that changes each time the index does.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Stops a build that is running (the files read so far stay).
    #[allow(dead_code)] // public API (tests, later callers)
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Reads the project (blocking: call it on a background thread). Several threads read the files; what they
    /// read is merged in batches, so `suggest` already answers while it runs.
    pub fn build(&self) {
        let start = Instant::now();
        let deadline = start + BUILD_TIME;
        self.state.store(0, Ordering::Release);
        let files = project_files(&self.root, MAX_FILES, deadline, &self.cancel);
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
        let (tx, rx) = std::sync::mpsc::sync_channel::<(String, Analysis)>(512);
        std::thread::scope(|s| {
            for _ in 0..threads {
                let tx = tx.clone();
                let (next, files, root, cancel) = (&next, &files, &self.root, &self.cancel);
                s.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= files.len() || cancel.load(Ordering::Relaxed) || Instant::now() > deadline {
                        break;
                    }
                    let rel = &files[i];
                    if let Some(text) = read_source(&root.join(rel)) {
                        if tx.send((rel.clone(), analyze(rel, &text))).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            let mut batch = Vec::with_capacity(256);
            let merge = |batch: &mut Vec<(String, Analysis)>| {
                if batch.is_empty() {
                    return;
                }
                let mut inner = self.inner.write();
                for (rel, a) in batch.drain(..) {
                    if !inner.touched.contains(&rel) {
                        inner.put(rel, a);
                    }
                }
                drop(inner);
                self.generation.fetch_add(1, Ordering::AcqRel);
            };
            for item in rx {
                batch.push(item);
                if batch.len() >= 256 {
                    merge(&mut batch);
                }
            }
            merge(&mut batch);
        });
        self.inner.write().touched.clear();
        self.state.store(1, Ordering::Release);
    }

    /// The path relative to the root of an absolute (or already relative) path; None outside the project or in a
    /// folder never indexed.
    fn rel_of(&self, path: &Path) -> Option<String> {
        let rel = if path.is_absolute() { path.strip_prefix(&self.root).ok()? } else { path };
        let rel = rel.to_string_lossy().replace('\\', "/");
        (!rel.is_empty() && wanted(&rel)).then_some(rel)
    }

    /// A file was saved or changed in an editor: reads its new text (absolute path, or relative to the root).
    pub fn update_file(&self, path: &Path, text: &str) {
        let Some(rel) = self.rel_of(path) else { return };
        if text.len() as u64 > MAX_FILE_BYTES {
            return;
        }
        let a = analyze(&rel, text);
        let mut inner = self.inner.write();
        if self.state.load(Ordering::Acquire) == 0 {
            inner.touched.insert(rel.clone());
        }
        inner.put(rel, a);
        drop(inner);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// A file was deleted (or renamed away).
    #[allow(dead_code)] // public API (tests, later callers)
    pub fn remove_file(&self, path: &Path) {
        let Some(rel) = self.rel_of(path) else { return };
        let mut inner = self.inner.write();
        if self.state.load(Ordering::Acquire) == 0 {
            inner.touched.insert(rel.clone());
        }
        inner.drop_file(&rel);
        drop(inner);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// The indexed files (relative), of one language family or all.
    pub fn files(&self, lang: Option<Lang>) -> Vec<String> {
        let inner = self.inner.read();
        let mut v: Vec<String> = inner.files.iter().filter(|(_, f)| lang.is_none_or(|l| f.lang == l)).map(|(r, _)| r.clone()).collect();
        v.sort();
        v
    }

    /// The symbols of an indexed file (relative path).
    pub fn symbols_of(&self, rel: &str) -> Vec<Sym> {
        self.inner.read().files.get(rel).map(|f| f.syms.clone()).unwrap_or_default()
    }

    /// Every symbol of the project with that exact name: (file, symbol) — for "go to definition" without a server.
    pub fn find(&self, name: &str) -> Vec<(String, Sym)> {
        let inner = self.inner.read();
        let mut v: Vec<(String, Sym)> = inner.files.iter().flat_map(|(r, f)| f.syms.iter().filter(|s| s.name == name).map(move |s| (r.clone(), s.clone()))).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.line.cmp(&b.1.line)));
        v
    }

    /// The proposals for what is typed: `prefix` is the word before the cursor. In a path or an import (see
    /// `Ctx::line_before`) the files and folders, module names or module symbols that fit; else the project's
    /// symbols and words, best first, at most MAX_ITEMS. Nothing for an empty prefix outside paths.
    pub fn suggest(&self, prefix: &str, ctx: &Ctx) -> Vec<Item> {
        if let Some(items) = self.path_items(ctx) {
            return items;
        }
        if prefix.is_empty() {
            return Vec::new();
        }
        let lang = lang_of(&ctx.ext);
        let dir = parent(&ctx.file);
        let inner = self.inner.read();
        let mut best: HashMap<String, Item> = HashMap::new();
        let offer = |best: &mut HashMap<String, Item>, item: Item| match best.get(&item.label) {
            Some(b) if b.score >= item.score => {}
            _ => {
                best.insert(item.label.clone(), item);
            }
        };
        for (rel, f) in &inner.files {
            for s in &f.syms {
                if s.kind == Kind::Heading {
                    continue;
                }
                let Some(m) = match_score(&s.name, prefix) else { continue };
                let mut sc = m + 100;
                if *rel == ctx.file {
                    sc += 120;
                } else if parent(rel) == dir {
                    sc += 60;
                }
                sc += lang_boost(f.lang, lang);
                if let Some(id) = inner.ids.get(s.name.as_str()) {
                    sc += freq_boost(inner.count[*id as usize]);
                }
                let file = rel.rsplit('/').next().unwrap_or(rel);
                let detail = if s.detail.is_empty() { format!("{} · {file}", s.kind.label()) } else { format!("{} · {file}", s.detail) };
                offer(&mut best, Item { label: s.name.clone(), detail, insert: s.name.clone(), kind: s.kind, score: sc });
            }
        }
        let here: HashSet<u32> = inner.files.get(&ctx.file).map(|f| f.words.iter().map(|w| w.0).collect()).unwrap_or_default();
        for (id, name) in inner.names.iter().enumerate() {
            let n = inner.count[id];
            if n == 0 || &**name == prefix || best.contains_key(&**name) {
                continue;
            }
            let Some(m) = match_score(name, prefix) else { continue };
            let sc = m + freq_boost(n) + if here.contains(&(id as u32)) { 80 } else { 0 };
            offer(&mut best, Item { label: name.to_string(), detail: format!("word · ×{n}"), insert: name.to_string(), kind: Kind::Word, score: sc });
        }
        let mut v: Vec<Item> = best.into_values().collect();
        v.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.len().cmp(&b.label.len())).then(a.label.cmp(&b.label)));
        v.truncate(MAX_ITEMS);
        v
    }

    // ----- paths and imports -----

    fn path_items(&self, ctx: &Ctx) -> Option<Vec<Item>> {
        let lang = lang_of(&ctx.ext);
        if lang == Lang::Rust {
            if let Some(v) = self.rust_use_items(ctx) {
                return Some(v);
            }
        }
        if lang == Lang::Python {
            if let Some(v) = self.python_import_items(ctx) {
                return Some(v);
            }
        }
        let (head, typed) = open_string(&ctx.line_before)?;
        let importish = is_importish(head);
        let pathlike = ["./", "../", "@/", "~/", "/", "package:", "src/"].iter().any(|p| typed.starts_with(p)) || typed.contains('/') || typed == "." || typed == "..";
        if !(importish || pathlike) || (typed.contains(':') && !typed.starts_with("package:")) {
            return None;
        }
        let file_dir = parent(&ctx.file);
        let (dir_part, leaf) = match typed.rfind('/') {
            Some(i) => (&typed[..i + 1], &typed[i + 1..]),
            None => ("", typed),
        };
        let base: Option<String> = if let Some(p) = typed.strip_prefix("package:") {
            let inner = self.inner.read();
            match p.split_once('/') {
                None => {
                    // the package names
                    let mut v: Vec<Item> = inner
                        .dart
                        .keys()
                        .filter(|n| n.starts_with(p))
                        .map(|n| Item { label: format!("{n}/"), detail: "Dart package".into(), insert: format!("{}/", &n[p.len()..]), kind: Kind::Module, score: 500 })
                        .collect();
                    v.sort_by(|a, b| a.label.cmp(&b.label));
                    return Some(v);
                }
                Some((pkg, _)) => {
                    let pdir = inner.dart.get(pkg).cloned();
                    pdir.map(|d| {
                        let lib = if d.is_empty() { "lib".to_string() } else { format!("{d}/lib") };
                        format!("{lib}/{}", &dir_part["package:".len() + pkg.len() + 1..])
                    })
                }
            }
        } else if let Some(r) = dir_part.strip_prefix("@/").or_else(|| dir_part.strip_prefix("~/")) {
            let src = if self.root.join("src").is_dir() { "src/" } else { "" };
            Some(format!("{src}{r}"))
        } else if let Some(r) = dir_part.strip_prefix('/') {
            Some(r.to_string())
        } else if dir_part.starts_with('.') || typed.starts_with('.') {
            norm_join(file_dir, dir_part)
        } else {
            let here = norm_join(file_dir, dir_part);
            match here {
                Some(h) if self.root.join(&h).is_dir() => Some(h),
                _ => norm_join("", dir_part),
            }
        };
        let base = base?;
        let js_import = lang == Lang::Js && (head.contains("import") || head.contains("from") || head.contains("require") || head.trim_end().ends_with("export"));
        Some(self.dir_items(&base, leaf, js_import, &ctx.ext))
    }

    /// The entries of a folder of the project whose names start with `leaf`.
    fn dir_items(&self, base: &str, leaf: &str, drop_js_ext: bool, cur_ext: &str) -> Vec<Item> {
        let dir = self.root.join(base.trim_end_matches('/'));
        let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
        let mut v = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(leaf) || (name.starts_with('.') && !leaf.starts_with('.')) {
                continue;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false) || (e.file_type().is_ok_and(|t| t.is_symlink()) && e.path().is_dir());
            if is_dir && SKIP_DIRS.contains(&name.as_str()) && leaf.is_empty() {
                continue;
            }
            let (label, insert_name, kind, mut score) = if is_dir {
                (format!("{name}/"), format!("{name}/"), Kind::Folder, 500)
            } else {
                let e = ext_of(&name);
                let shown = if drop_js_ext && matches!(e.as_str(), "js" | "ts" | "jsx" | "tsx" | "mjs" | "mts") { name[..name.len() - e.len() - 1].to_string() } else { name.clone() };
                (name.clone(), shown, Kind::File, 400)
            };
            if kind == Kind::File && ext_of(&name) == cur_ext {
                score += 50;
            }
            let insert = insert_name.get(leaf.len()..).unwrap_or("").to_string();
            v.push(Item { label, detail: kind.label().to_string(), insert, kind, score });
        }
        v.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
        v.truncate(MAX_ITEMS);
        v
    }

    /// `use crate::a::b::` / `use super::` / `use self::` in Rust: the modules (files and folders) of that module
    /// and the symbols its file declares.
    fn rust_use_items(&self, ctx: &Ctx) -> Option<Vec<Item>> {
        let t = ctx.line_before.trim_start();
        let t = strip_vis(t);
        let rest = kw(t, "use")?;
        let path = match rest.rfind('{') {
            Some(i) => format!("{}{}", &rest[..i], rest[i + 1..].rsplit(',').next().unwrap_or("").trim()),
            None => rest.to_string(),
        };
        if path.contains(' ') {
            return None;
        }
        let segs: Vec<&str> = path.split("::").collect();
        let (partial, mods) = segs.split_last()?;
        let first = *mods.first()?;
        let file = &ctx.file;
        let fdir = parent(file);
        let stem = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".rs");
        let own_dir = if matches!(stem, "mod" | "lib" | "main") { fdir.to_string() } else { join_rel(fdir, stem) };
        let mut dir = match first {
            "crate" => {
                // the src folder of the nearest Cargo.toml
                let mut d = fdir.to_string();
                loop {
                    if self.root.join(&d).join("Cargo.toml").is_file() {
                        break join_rel(&d, "src");
                    }
                    if d.is_empty() {
                        break "src".to_string();
                    }
                    d = parent(&d).to_string();
                }
            }
            "self" => own_dir,
            "super" => parent(&own_dir).to_string(),
            _ => return None,
        };
        for m in &mods[1..] {
            dir = if *m == "super" { parent(&dir).to_string() } else { join_rel(&dir, m) };
        }
        let mut v = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join(&dir)) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let is_dir = e.path().is_dir();
                let module = if is_dir {
                    (std::fs::read_dir(e.path()).map(|r| r.flatten().any(|f| f.file_name().to_string_lossy().ends_with(".rs"))).unwrap_or(false)).then_some(name.clone())
                } else {
                    name.strip_suffix(".rs").filter(|s| !matches!(*s, "mod" | "lib" | "main")).map(String::from)
                };
                if let Some(m) = module.filter(|m| m.starts_with(partial) && !m.contains('.')) {
                    v.push(Item { label: m.clone(), detail: "module".into(), insert: m[partial.len()..].to_string(), kind: Kind::Module, score: 500 });
                }
            }
        }
        // the module's own file
        let files = [join_rel(&dir, "mod.rs"), format!("{dir}.rs"), join_rel(&dir, "lib.rs"), join_rel(&dir, "main.rs")];
        let inner = self.inner.read();
        if let Some(f) = files.iter().find_map(|f| inner.files.get(f)) {
            for s in &f.syms {
                if s.container.is_empty() && s.name.starts_with(partial) && !matches!(s.kind, Kind::Field | Kind::Member | Kind::Heading) {
                    v.push(Item { label: s.name.clone(), detail: format!("{} · {}", s.detail, s.kind.label()), insert: s.name[partial.len()..].to_string(), kind: s.kind, score: 450 });
                }
            }
        }
        v.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
        v.dedup_by(|a, b| a.label == b.label);
        v.truncate(MAX_ITEMS);
        Some(v)
    }

    /// `from a.b import x` / `import a.b` / `from .x import` in Python: modules (files and packages) and the
    /// top-level names of a module.
    fn python_import_items(&self, ctx: &Ctx) -> Option<Vec<Item>> {
        let t = ctx.line_before.trim_start();
        let (module, names) = if let Some(r) = kw(t, "from") {
            match r.find(" import ") {
                Some(i) => (&r[..i], Some(r[i + 8..].trim_start_matches('(').rsplit(',').next().unwrap_or("").trim())),
                None if r.ends_with(" import") => (r[..r.len() - 7].trim(), Some("")),
                None => (r, None),
            }
        } else if let Some(r) = kw(t, "import") {
            (r.rsplit(',').next().unwrap_or("").trim(), None)
        } else {
            return None;
        };
        if module.contains(' ') {
            return None;
        }
        // the folders a module path can start from: relative (dots) or the root / src
        let dots = module.bytes().take_while(|c| *c == b'.').count();
        let bases: Vec<String> = if dots > 0 {
            let mut d = parent(&ctx.file).to_string();
            for _ in 1..dots {
                d = parent(&d).to_string();
            }
            vec![d]
        } else {
            vec![String::new(), "src".to_string()]
        };
        let path = &module[dots..];
        let mut v = Vec::new();
        match names {
            Some(partial) => {
                let rel = path.replace('.', "/");
                let inner = self.inner.read();
                for b in &bases {
                    let d = join_rel(b, &rel);
                    for f in [format!("{d}.py"), join_rel(&d, "__init__.py")] {
                        if let Some(fd) = inner.files.get(&f) {
                            for s in &fd.syms {
                                if s.container.is_empty() && s.name.starts_with(partial) {
                                    v.push(Item {
                                        label: s.name.clone(), detail: format!("{} · {}", s.detail, s.kind.label()), insert: s.name[partial.len()..].to_string(), kind: s.kind, score: 450
                                    });
                                }
                            }
                        }
                    }
                }
                drop(inner);
                for b in &bases {
                    v.extend(py_modules(&self.root, &join_rel(b, &rel), partial));
                }
            }
            None => {
                let (dirpath, partial) = match path.rfind('.') {
                    Some(i) => (path[..i].replace('.', "/"), &path[i + 1..]),
                    None => (String::new(), path),
                };
                for b in &bases {
                    v.extend(py_modules(&self.root, &join_rel(b, &dirpath), partial));
                }
            }
        }
        v.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
        v.dedup_by(|a, b| a.label == b.label);
        v.truncate(MAX_ITEMS);
        Some(v)
    }
}

/// The Python modules of a folder: *.py files and folders holding .py files.
fn py_modules(root: &Path, dir: &str, partial: &str) -> Vec<Item> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else { return v };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let m = if e.path().is_dir() {
            (!SKIP_DIRS.contains(&name.as_str()) && std::fs::read_dir(e.path()).map(|r| r.flatten().any(|f| f.file_name().to_string_lossy().ends_with(".py"))).unwrap_or(false)).then_some(name)
        } else {
            name.strip_suffix(".py").filter(|s| *s != "__init__").map(String::from)
        };
        if let Some(m) = m.filter(|m| m.starts_with(partial) && !m.contains('.') && !m.starts_with('.')) {
            v.push(Item { label: m.clone(), detail: "module".into(), insert: m[partial.len()..].to_string(), kind: Kind::Module, score: 500 });
        }
    }
    v
}

fn join_rel(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else if b.is_empty() {
        a.to_string()
    } else {
        format!("{a}/{b}")
    }
}

/// `base` (a folder relative to the root) joined with a relative path with `.` / `..`; None above the root.
fn norm_join(base: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// When the line ends inside a string: the text before its opening quote and the string typed so far. `#include <`
/// counts as a string.
fn open_string(lb: &str) -> Option<(&str, &str)> {
    let mut q: Option<(char, usize)> = None;
    let mut esc = false;
    for (i, c) in lb.char_indices() {
        match q {
            Some((qc, _)) => {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == qc {
                    q = None;
                }
            }
            None => {
                if c == '"' || c == '\'' || c == '`' {
                    q = Some((c, i));
                }
            }
        }
    }
    if let Some((_, i)) = q {
        return Some((&lb[..i], &lb[i + 1..]));
    }
    let t = lb.trim_start();
    if (t.starts_with("#include") || t.starts_with("#import")) && lb.contains('<') && !lb.contains('>') {
        let i = lb.find('<')?;
        return Some((&lb[..i], &lb[i + 1..]));
    }
    None
}

fn is_importish(head: &str) -> bool {
    let h = head.trim_end().to_ascii_lowercase();
    const ENDS: &[&str] = &[
        "import",
        "from",
        "require(",
        "import(",
        "require",
        "require_once",
        "include",
        "include_once",
        "src=",
        "href=",
        "url(",
        "@import",
        "@use",
        "@forward",
        "part",
        "part of",
        "export",
        "load(",
        "source",
        "#include",
        "#import",
        "path =",
        "path=",
        "templateurl:",
        "styleurl:",
        "import_tasks:",
        "include_tasks:",
    ];
    ENDS.iter().any(|e| h.ends_with(e)) || h.trim_start().starts_with("import ") || h.contains(" from")
}

fn lang_boost(of: Lang, here: Lang) -> i32 {
    let web = |l: Lang| matches!(l, Lang::Js | Lang::Html | Lang::Css | Lang::Php);
    if of == here {
        60
    } else if web(of) && web(here) {
        30
    } else {
        -40
    }
}

fn freq_boost(n: u32) -> i32 {
    (((n as f32) + 1.0).ln() * 15.0).min(90.0) as i32
}

fn eq_ci(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Where a new "word" starts in an identifier: the first letter, an upper case after a lower case, a letter after
/// `_` / `-` / `$`, the last capital of a run before a lower case (HTTPServer: S).
fn hump(l: &[char], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let (p, c) = (l[i - 1], l[i]);
    (c.is_uppercase() && !p.is_uppercase())
        || (!p.is_alphanumeric() && c.is_alphanumeric())
        || (c.is_ascii_digit() && !p.is_ascii_digit())
        || (c.is_uppercase() && p.is_uppercase() && l.get(i + 1).is_some_and(|n| n.is_lowercase()))
}

fn humps(l: &[char], t: &[char], ti: usize, li: usize, seen: &mut HashSet<(usize, usize)>) -> bool {
    if ti == t.len() {
        return true;
    }
    if !seen.insert((ti, li)) {
        return false;
    }
    if li < l.len() && eq_ci(l[li], t[ti]) && humps(l, t, ti + 1, li + 1, seen) {
        return true;
    }
    for j in li + 1..l.len() {
        if hump(l, j) && eq_ci(l[j], t[ti]) && humps(l, t, ti + 1, j + 1, seen) {
            return true;
        }
    }
    false
}

/// How well a name matches what was typed, or None: 1000 same-case prefix (900 the whole name), 800 prefix in any
/// case, about 600 the initials of its words ("gUN" → getUserName, "gun" too), about 300 a subsequence starting at
/// its first letter. A leading sigil of the name ($, @, --, ., #) may be left out.
pub fn match_score(label: &str, typed: &str) -> Option<i32> {
    if typed.is_empty() {
        return None;
    }
    if let Some(r) = label.strip_prefix(typed) {
        return Some(if r.is_empty() { 900 } else { 1000 });
    }
    let bare = label.trim_start_matches(['$', '@', '-', '.', '#']);
    if bare.len() != label.len() && !typed.starts_with(['$', '@', '-', '.', '#']) {
        return match_score(bare, typed).map(|s| s - 20);
    }
    let mut lc = label.chars();
    let mut tcs = typed.chars();
    let (Some(l0), Some(t0)) = (lc.next(), tcs.next()) else { return None };
    if !eq_ci(l0, t0) {
        return None;
    }
    let l: Vec<char> = label.chars().collect();
    let t: Vec<char> = typed.chars().collect();
    if l.len() < t.len() {
        return None;
    }
    if l.iter().zip(&t).all(|(a, b)| eq_ci(*a, *b)) {
        return Some(800);
    }
    let extra = (l.len() - t.len()).min(100) as i32;
    if humps(&l, &t, 1, 1, &mut HashSet::new()) {
        return Some(600 - extra);
    }
    let mut it = l.iter().skip(1);
    if t[1..].iter().all(|c| it.any(|x| eq_ci(*x, *c))) {
        return Some(300 - extra);
    }
    None
}

// ---------- one index per project ----------

fn registry() -> &'static Mutex<HashMap<PathBuf, Arc<Index>>> {
    static REG: OnceLock<Mutex<HashMap<PathBuf, Arc<Index>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The index of a project folder, shared: the first call starts building it on a background thread (see
/// `Index::status`), the next ones return the same.
pub fn for_root(root: &Path) -> Arc<Index> {
    let key: PathBuf = root.components().collect();
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ix) = reg.get(&key) {
        return ix.clone();
    }
    let ix = Arc::new(Index::new(&key));
    reg.insert(key, ix.clone());
    drop(reg);
    let job = ix.clone();
    let _ = std::thread::Builder::new().name("nx-code-index".into()).spawn(move || job.build());
    ix
}

/// The index of a project folder if one was started.
pub fn existing(root: &Path) -> Option<Arc<Index>> {
    let key: PathBuf = root.components().collect();
    registry().lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned()
}

/// Forgets the index of a project (closed): a build still running is stopped.
#[allow(dead_code)] // public API (tests, later callers)
pub fn forget(root: &Path) {
    let key: PathBuf = root.components().collect();
    if let Some(ix) = registry().lock().unwrap_or_else(|e| e.into_inner()).remove(&key) {
        ix.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(syms: &[Sym]) -> Vec<String> {
        syms.iter().map(|s| format!("{}:{}", s.kind.label(), s.name)).collect()
    }

    fn has(syms: &[Sym], kind: Kind, name: &str) -> bool {
        syms.iter().any(|s| s.kind == kind && s.name == name)
    }

    #[test]
    fn rust_symbols() {
        let src = r#"
use std::fmt;
/// doc "with quotes" { }
pub struct Point { pub x: i32, y: i32 }
pub(crate) struct Wide {
    pub width: u32,
    height: u32,
}
enum Shape {
    Circle(f32),
    Square { side: f32 },
    Empty,
}
pub trait Draw { fn draw(&self); }
impl<T: Clone> fmt::Display for Wide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = "}{";
        fn nested() {}
        Ok(())
    }
}
pub const MAX: usize = 3;
static mut COUNTER: u32 = 0;
type Alias = Vec<u8>;
macro_rules! shout { () => {} }
pub async fn fetch(
    url: &str,
) -> String { String::new() }
mod tests {
    #[test]
    fn works() {}
}
"#;
        let s = document_symbols(src, "rs");
        for (k, n) in [
            (Kind::Struct, "Point"),
            (Kind::Struct, "Wide"),
            (Kind::Field, "width"),
            (Kind::Field, "height"),
            (Kind::Enum, "Shape"),
            (Kind::Member, "Circle"),
            (Kind::Member, "Square"),
            (Kind::Member, "Empty"),
            (Kind::Interface, "Draw"),
            (Kind::Method, "fmt"),
            (Kind::Constant, "MAX"),
            (Kind::Constant, "COUNTER"),
            (Kind::Type, "Alias"),
            (Kind::Macro, "shout"),
            (Kind::Function, "fetch"),
            (Kind::Module, "tests"),
            (Kind::Function, "works"),
        ] {
            assert!(has(&s, k, n), "missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "nested" || x.name == "inner" || x.name == "url"), "{:?}", names(&s));
        let fmt = s.iter().find(|x| x.name == "fmt").unwrap();
        assert_eq!(fmt.container, "Wide");
        assert_eq!((fmt.line, fmt.col), (15, 7));
        assert!(fmt.detail.starts_with("fn fmt(&self"));
        let works = s.iter().find(|x| x.name == "works").unwrap();
        assert_eq!(works.container, "tests");
    }

    #[test]
    fn js_ts_symbols() {
        let src = r#"
import React, { useState } from "react";
export default function App({ title }) {
  const [count, setCount] = useState(0);
  return <div className="app-root">{title}</div>;
}
export const Button = ({ label }) => <button>{label}</button>;
const API_URL = "https://x";
let { alpha, beta: gamma } = obj;
export interface User {
  id: number;
  name?: string;
}
export type Id = string | number;
enum Color { Red, Green = 2 }
class Store extends Base {
  #secret = 1;
  items = [];
  static create() { return new Store(); }
  async load(id) {
    if (id) { return 1; }
  }
  get size() { return this.items.length; }
  handler = (e) => { this.x = e; };
}
module.exports = { helper };
export default {
  name: "comp",
  data() { return { a: 1 }; },
  methods: {
    save() {},
    remove: function () {},
  },
};
"#;
        let s = document_symbols(src, "tsx");
        for (k, n) in [
            (Kind::Function, "App"),
            (Kind::Function, "Button"),
            (Kind::Constant, "API_URL"),
            (Kind::Variable, "alpha"),
            (Kind::Variable, "gamma"),
            (Kind::Interface, "User"),
            (Kind::Field, "id"),
            (Kind::Type, "Id"),
            (Kind::Enum, "Color"),
            (Kind::Member, "Red"),
            (Kind::Member, "Green"),
            (Kind::Class, "Store"),
            (Kind::Field, "secret"),
            (Kind::Field, "items"),
            (Kind::Method, "create"),
            (Kind::Method, "load"),
            (Kind::Method, "size"),
            (Kind::Method, "handler"),
            (Kind::Method, "save"),
            (Kind::Method, "remove"),
            (Kind::Method, "data"),
            (Kind::Selector, "app-root"),
        ] {
            assert!(has(&s, k, n), "missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "count" || x.name == "setCount" || x.name == "if"), "{:?}", names(&s));
    }

    #[test]
    fn python_go_php_symbols() {
        let py = "import os\nMAX_SIZE = 10\nname: str = 'x'\n\nclass Repo(Base):\n    kind = 'git'\n    def __init__(self, path):\n        self.path = path\n        local = 1\n    async def fetch(self,\n            depth=1):\n        pass\n\ndef main():\n    x = 2\n    def inner():\n        pass\n";
        let s = document_symbols(py, "py");
        for (k, n) in [
            (Kind::Constant, "MAX_SIZE"),
            (Kind::Variable, "name"),
            (Kind::Class, "Repo"),
            (Kind::Field, "kind"),
            (Kind::Method, "__init__"),
            (Kind::Field, "path"),
            (Kind::Method, "fetch"),
            (Kind::Function, "main"),
        ] {
            assert!(has(&s, k, n), "py missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "local" || x.name == "x" || x.name == "inner" || x.name == "depth"), "{:?}", names(&s));
        assert_eq!(s.iter().find(|x| x.name == "path").unwrap().container, "Repo");

        let go = "package main\n\nimport \"fmt\"\n\nconst (\n\tA = iota\n\tB\n)\nvar x, y int\ntype Server struct {\n\tAddr string\n\tport int\n}\ntype Handler interface {\n\tServe(w Writer)\n}\nfunc (s *Server) Start() error {\n\tz := 1\n\treturn nil\n}\nfunc main() {}\n";
        let s = document_symbols(go, "go");
        for (k, n) in [
            (Kind::Constant, "A"),
            (Kind::Constant, "B"),
            (Kind::Variable, "x"),
            (Kind::Variable, "y"),
            (Kind::Struct, "Server"),
            (Kind::Field, "Addr"),
            (Kind::Field, "port"),
            (Kind::Interface, "Handler"),
            (Kind::Method, "Serve"),
            (Kind::Method, "Start"),
            (Kind::Function, "main"),
        ] {
            assert!(has(&s, k, n), "go missing {n} in {:?}", names(&s));
        }

        let php = "<?php\nnamespace App\\Http;\nclass UserController extends Controller {\n    public const LIMIT = 5;\n    private ?int $count = 0;\n    public static function index(Request $r) {\n        $x = 1;\n    }\n}\nfunction helper() {}\nenum Suit {\n    case Hearts;\n}\n";
        let s = document_symbols(php, "php");
        for (k, n) in
            [(Kind::Class, "UserController"), (Kind::Constant, "LIMIT"), (Kind::Field, "count"), (Kind::Method, "index"), (Kind::Function, "helper"), (Kind::Enum, "Suit"), (Kind::Member, "Hearts")]
        {
            assert!(has(&s, k, n), "php missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "x"));
    }

    #[test]
    fn dart_java_c_kotlin_symbols() {
        let dart = "import 'package:flutter/material.dart';\n\nconst kPad = 8.0;\nfinal logger = Logger();\n\nclass HomePage extends StatelessWidget {\n  const HomePage({super.key, required this.title});\n  final String title;\n  static const route = '/home';\n  int get count => 3;\n\n  @override\n  Widget build(BuildContext context) {\n    final x = 1;\n    return Text(title);\n  }\n\n  Future<void> _load<T>() async {}\n}\n\nenum Mode { light, dark }\nmixin Logs on Object {}\nextension StrX on String {}\nvoid main() => runApp(App());\n";
        let s = document_symbols(dart, "dart");
        for (k, n) in [
            (Kind::Constant, "kPad"),
            (Kind::Variable, "logger"),
            (Kind::Class, "HomePage"),
            (Kind::Field, "title"),
            (Kind::Field, "route"),
            (Kind::Field, "count"),
            (Kind::Method, "build"),
            (Kind::Method, "_load"),
            (Kind::Enum, "Mode"),
            (Kind::Member, "light"),
            (Kind::Member, "dark"),
            (Kind::Class, "Logs"),
            (Kind::Class, "StrX"),
            (Kind::Function, "main"),
        ] {
            assert!(has(&s, k, n), "dart missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "x" || x.name == "HomePage" && x.kind == Kind::Method), "{:?}", names(&s));

        let java = "package a.b;\nimport java.util.List;\n@Service\npublic class Users {\n    private final List<String> names = new ArrayList<>();\n    public Users(int x) { }\n    @Override\n    public String toString() {\n        int local = 0;\n        return \"\";\n    }\n}\ninterface Repo {\n    void save(User u);\n}\n";
        let s = document_symbols(java, "java");
        for (k, n) in [(Kind::Class, "Users"), (Kind::Field, "names"), (Kind::Method, "toString"), (Kind::Interface, "Repo"), (Kind::Method, "save")] {
            assert!(has(&s, k, n), "java missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "local" || x.name == "Users" && x.kind == Kind::Method), "{:?}", names(&s));

        let c = "#include <stdio.h>\n#define MAX_LEN 64\nstatic int counter = 0;\nstruct node {\n    int value;\n    struct node *next;\n};\nint add(int a, int b);\nint main(int argc, char **argv) {\n    int i = 0;\n    return 0;\n}\n";
        let s = document_symbols(c, "c");
        for (k, n) in [(Kind::Macro, "MAX_LEN"), (Kind::Variable, "counter"), (Kind::Struct, "node"), (Kind::Field, "value"), (Kind::Field, "next"), (Kind::Function, "add"), (Kind::Function, "main")]
        {
            assert!(has(&s, k, n), "c missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "i"));

        let kt = "data class User(val id: Int)\nobject Registry {\n    val users = mutableListOf<User>()\n    fun add(u: User) { val tmp = 1 }\n}\nfun <T> List<T>.second(): T = this[1]\nconst val LIMIT = 3\n";
        let s = document_symbols(kt, "kt");
        for (k, n) in [(Kind::Class, "User"), (Kind::Class, "Registry"), (Kind::Field, "users"), (Kind::Method, "add"), (Kind::Function, "second"), (Kind::Constant, "LIMIT")] {
            assert!(has(&s, k, n), "kt missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "tmp"));
    }

    #[test]
    fn css_html_sql_shell_md_symbols() {
        let css = ":root { --main-color: #fff; --gap: 4px }\n$radius: 3px;\n@mixin card($p) { padding: $p; }\n.btn, .btn-primary:hover,\n#header > .nav-item { color: var(--main-color); margin: 1.5em; }\n@media (max-width: 10px) { .small { x: 1 } }\n";
        let s = document_symbols(css, "scss");
        for (k, n) in [
            (Kind::Property, "--main-color"),
            (Kind::Property, "--gap"),
            (Kind::Variable, "$radius"),
            (Kind::Function, "card"),
            (Kind::Selector, "btn"),
            (Kind::Selector, "btn-primary"),
            (Kind::Selector, "header"),
            (Kind::Selector, "nav-item"),
        ] {
            assert!(has(&s, k, n), "css missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "5em" || x.name == "fff"), "{:?}", names(&s));

        let html = "<div id=\"main\" class=\"card shadow-lg\"><p class='note'>x</p></div>";
        let s = document_symbols(html, "html");
        assert_eq!(names(&s), vec!["selector:main", "selector:card", "selector:shadow-lg", "selector:note"]);

        let sql = "-- users\nCREATE TABLE IF NOT EXISTS public.users (\n  id SERIAL PRIMARY KEY,\n  \"email\" TEXT NOT NULL,\n  created_at TIMESTAMP DEFAULT now(),\n  CONSTRAINT u UNIQUE (email)\n);\ncreate view active_users as select * from users;\nALTER TABLE users ADD COLUMN last_login timestamp;\n";
        let s = document_symbols(sql, "sql");
        for (k, n) in [(Kind::Table, "users"), (Kind::Field, "id"), (Kind::Field, "email"), (Kind::Field, "created_at"), (Kind::Table, "active_users"), (Kind::Field, "last_login")] {
            assert!(has(&s, k, n), "sql missing {n} in {:?}", names(&s));
        }
        assert!(!s.iter().any(|x| x.name == "u" || x.name.eq_ignore_ascii_case("constraint")), "{:?}", names(&s));
        assert_eq!(s.iter().find(|x| x.name == "email").unwrap().container, "users");

        let sh = "#!/bin/bash\nexport API_KEY=\"x\"\nCOUNT=3\nbuild() {\n  local tmp=1\n}\nfunction deploy-all {\n  :\n}\nalias ll='ls -l'\n";
        let s = document_symbols(sh, "sh");
        for (k, n) in [(Kind::Constant, "API_KEY"), (Kind::Constant, "COUNT"), (Kind::Function, "build"), (Kind::Function, "deploy-all"), (Kind::Macro, "ll")] {
            assert!(has(&s, k, n), "sh missing {n} in {:?}", names(&s));
        }

        let md = "# Title\n\n```\n# not a heading\n```\n## Install ##\n";
        assert_eq!(names(&document_symbols(md, "md")), vec!["heading:Title", "heading:Install"]);
    }

    #[test]
    fn matching_and_ranking_rules() {
        assert_eq!(match_score("getUserName", "get"), Some(1000));
        assert_eq!(match_score("getUserName", "GET"), Some(800));
        assert!(match_score("getUserName", "gUN").unwrap() >= 590);
        assert!(match_score("getUserName", "gun").unwrap() >= 590);
        assert!(match_score("get_user_name", "gun").unwrap() >= 590);
        let sub = match_score("getUserName", "gtsr").unwrap();
        assert!((250..=300).contains(&sub));
        assert_eq!(match_score("getUserName", "x"), None);
        assert_eq!(match_score("abc", "abcd"), None);
        assert!(match_score("$radius", "rad").is_some());
        assert!(match_score("--main-color", "main").is_some());
        assert!(match_score("HTTPServer", "HS").unwrap() >= 590);
    }

    fn tmp_project(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("nx-code-index-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn write(base: &Path, rel: &str, text: &[u8]) {
        let p = base.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn builds_ranks_and_updates() {
        let base = tmp_project("build");
        write(&base, ".gitignore", b"ignored/\n");
        write(&base, "src/user.ts", b"export function getUserName(u) { return u.name; }\nexport const getUserAge = (u) => u.age;\nexport class UserStore {}\n");
        write(&base, "src/app.ts", b"import { getUserName } from './user';\nconst greeting = getUserName(me);\n");
        write(&base, "src/util/helpers.py", b"def get_user_names():\n    pass\n");
        write(&base, "node_modules/lib/index.js", b"export function getUserFromModules() {}\n");
        write(&base, "ignored/x.ts", b"export function getUserIgnored() {}\n");
        write(&base, "logo.png", b"\x89PNG\0\0getUserBinary");
        write(&base, "notes.txt", b"the getterSetterWord appears here getterSetterWord\n");
        write(&base, "big.ts", &vec![b'a'; (MAX_FILE_BYTES + 10) as usize]);
        let ix = Index::new(&base);
        ix.build();
        let (st, n) = ix.status();
        assert_eq!(st, Status::Ready);
        assert_eq!(ix.files(None), vec!["notes.txt", "src/app.ts", "src/user.ts", "src/util/helpers.py"], "{n}");
        let ctx = Ctx::new("src/app.ts", "const x = getU");
        let items = ix.suggest("getU", &ctx);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.starts_with(&["getUserName"]), "{labels:?}");
        assert!(labels.contains(&"getUserAge"));
        assert!(!labels.iter().any(|l| l.contains("Modules") || l.contains("Ignored") || l.contains("Binary")), "{labels:?}");
        // the TypeScript names rank above the Python one in a .ts file
        let py = labels.iter().position(|l| *l == "get_user_names").unwrap();
        assert!(py > labels.iter().position(|l| *l == "getUserAge").unwrap());
        assert!(items[0].detail.contains("user.ts") && items[0].kind == Kind::Function, "{:?}", items[0]);
        // initials
        assert_eq!(ix.suggest("gUA", &ctx)[0].label, "getUserAge");
        // a plain word
        let w = ix.suggest("getterS", &ctx);
        assert_eq!(w[0].label, "getterSetterWord");
        assert_eq!(w[0].kind, Kind::Word);
        assert!(ix.suggest("", &ctx).is_empty());
        // incremental
        ix.update_file(&base.join("src/user.ts"), "export function fetchUserName() {}\n");
        let labels: Vec<String> = ix.suggest("getU", &ctx).into_iter().map(|i| i.label).collect();
        assert!(!labels.contains(&"getUserAge".to_string()), "{labels:?}");
        // still a word of app.ts
        assert!(labels.contains(&"getUserName".to_string()));
        assert_eq!(ix.suggest("fetchU", &ctx)[0].label, "fetchUserName");
        ix.remove_file(Path::new("src/user.ts"));
        assert!(ix.suggest("fetchU", &ctx).is_empty());
        assert!(ix.find("get_user_names")[0].0 == "src/util/helpers.py");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn path_and_import_context() {
        let base = tmp_project("paths");
        write(&base, "src/components/Button.tsx", b"export const Button = () => null;\n");
        write(&base, "src/components/Card.tsx", b"export function Card() {}\n");
        write(&base, "src/pages/home.ts", b"\n");
        write(&base, "src/main.rs", b"mod code;\npub fn start() {}\n");
        write(&base, "src/code/mod.rs", b"pub mod index;\n");
        write(&base, "src/code/index.rs", b"pub struct Index;\npub fn for_root() {}\nfn private_helper() {}\n");
        write(&base, "Cargo.toml", b"[package]\nname = \"x\"\n");
        write(&base, "app/pubspec.yaml", b"name: my_app\n");
        write(&base, "app/lib/src/widgets.dart", b"class Big {}\n");
        write(&base, "py/pkg/__init__.py", b"");
        write(&base, "py/pkg/models.py", b"class User:\n    pass\ndef load_user():\n    pass\n");
        write(&base, "web/index.html", b"<img src=\"img/logo.png\">");
        write(&base, "web/img/logo.png", b"\x89PNG\0");
        let ix = Index::new(&base);
        ix.build();
        let labels = |v: &[Item]| v.iter().map(|i| format!("{}={}", i.label, i.insert)).collect::<Vec<_>>();

        let v = ix.suggest("", &Ctx::new("src/pages/home.ts", "import { Button } from '../components/B"));
        assert_eq!(labels(&v), vec!["Button.tsx=utton"]);
        let v = ix.suggest("", &Ctx::new("src/pages/home.ts", "import x from '../"));
        assert_eq!(labels(&v), vec!["code/=code/", "components/=components/", "pages/=pages/", "main.rs=main.rs"]);
        let v = ix.suggest("", &Ctx::new("src/pages/home.ts", "import x from '@/comp"));
        assert_eq!(labels(&v), vec!["components/=onents/"]);
        let v = ix.suggest("", &Ctx::new("web/index.html", "<img src=\"img/"));
        assert_eq!(labels(&v), vec!["logo.png=logo.png"]);
        // a string that is not a path: the usual proposals
        assert!(ix.suggest("Butt", &Ctx::new("src/pages/home.ts", "const s = 'Butt")).iter().any(|i| i.label == "Button"));

        let v = ix.suggest("", &Ctx::new("app/lib/main.dart", "import 'package:my"));
        assert_eq!(labels(&v), vec!["my_app/=_app/"]);
        let v = ix.suggest("", &Ctx::new("app/lib/main.dart", "import 'package:my_app/src/w"));
        assert_eq!(labels(&v), vec!["widgets.dart=idgets.dart"]);

        let v = ix.suggest("", &Ctx::new("src/main.rs", "use crate::code::"));
        assert_eq!(labels(&v), vec!["index=index"]);
        let v = ix.suggest("", &Ctx::new("src/main.rs", "use crate::code::index::{Index, f"));
        assert_eq!(labels(&v), vec!["for_root=or_root"]);
        let v = ix.suggest("", &Ctx::new("src/code/mod.rs", "use super::st"));
        assert_eq!(labels(&v), vec!["start=art"]);

        let v = ix.suggest("", &Ctx::new("py/main.py", "from pkg.models import lo"));
        assert!(v.is_empty(), "{:?}", labels(&v));
        let v = ix.suggest("", &Ctx::new("py/pkg/views.py", "from .models import "));
        assert_eq!(labels(&v), vec!["User=User", "load_user=load_user"]);
        let v = ix.suggest("", &Ctx::new("py/main.py", "import py.pkg.mo"));
        assert_eq!(labels(&v), vec!["models=dels"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn registry_builds_once() {
        let base = tmp_project("reg");
        write(&base, "a.rs", b"fn alpha_beta() {}\n");
        let a = for_root(&base);
        let b = for_root(&base);
        assert!(Arc::ptr_eq(&a, &b));
        let t = Instant::now();
        while a.status().0 != Status::Ready && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(a.status(), (Status::Ready, 1));
        assert_eq!(a.suggest("alpha", &Ctx::new("b.rs", ""))[0].label, "alpha_beta");
        forget(&base);
        assert!(existing(&base).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Timing on a real project: NX_INDEX_BENCH=/path cargo test ... index::tests::bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench() {
        let Ok(root) = std::env::var("NX_INDEX_BENCH") else { return };
        let rss = || std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).map(|l| l.to_string())).unwrap_or_default();
        let before = rss();
        let t = Instant::now();
        let ix = Index::new(Path::new(&root));
        ix.build();
        let built = t.elapsed();
        let inner = ix.inner.read();
        let syms: usize = inner.files.values().map(|f| f.syms.len()).sum();
        let words = inner.names.len();
        drop(inner);
        let after = rss();
        let t = Instant::now();
        let mut n = 0;
        for p in ["get", "set", "re", "build", "St", "nm", "x", "useS", "Widget", "cfg"] {
            n += ix.suggest(p, &Ctx::new("src/main.rs", "")).len();
        }
        let q = t.elapsed() / 10;
        println!("{root}: {} files, {syms} symbols, {words} words, built in {built:?}; a question {q:?} ({n} items); RSS {before} -> {after}", ix.status().1);
    }
}
