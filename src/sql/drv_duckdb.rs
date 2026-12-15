//! DuckDB through its command-line program (there is no DuckDB crate in this build): one `duckdb` process per
//! connection, fed statements on stdin, answering on stdout in JSON mode, errors on stderr.
//!
//! Framing: every statement is sent as `<sql>\n;\n.print <marker>\n` with a marker unique to the connection and the
//! statement, so its output ends at the marker line whatever it printed (JSON strings never hold a raw newline, so a
//! marker cannot appear inside them). Errors are what stderr holds once the marker came (the program writes the
//! error before it reads the next line). The rows of a query are JSON objects ({"col": value, ...}, in column order,
//! duplicate names kept); their types come from `DESCRIBE <query>` sent first, so an empty result still has its
//! columns. Parameters ($1, $2...) are written into the text as literals (the program cannot bind them).
//!
//! Cancel: SIGINT to the process, which interrupts the statement. If the program ends instead, it is started again
//! for the next statement (temporary tables and settings are then gone; the file is not). stdout is unbuffered
//! through `stdbuf -o0` when it is installed, so rows arrive while a long query still runs.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::client::{Canceller, Cfg, Driver, Push};
use super::*;
use std::io::{Read, Write};
use crate::os::posix::io::AsRawFd;
use std::path::PathBuf;
use crate::os::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;

pub const MISSING: &str = "The DuckDB command-line program is not installed. Install the DuckDB CLI: curl https://install.duckdb.org | sh — or your package manager.";

/// The duckdb program: $NEXIMUS_DUCKDB, the PATH, or where the official installer puts it.
pub fn find_cli() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NEXIMUS_DUCKDB").map(PathBuf::from).filter(|p| p.nx_is_file()) {
        return Some(p);
    }
    if let Some(p) = which("duckdb") {
        return Some(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let p = home.join(".duckdb/cli/latest/duckdb");
    p.nx_is_file().then_some(p)
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| crate::os::first_file(&std::env::split_paths(&paths).map(|d| d.join(name)).collect::<Vec<_>>(), false))
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
    out: Vec<u8>,
    err: Vec<u8>,
    eof: bool,
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Duckdb {
    exe: PathBuf,
    file: String,
    read_only: bool,
    proc: Option<Proc>,
    version: String,
    pid: Arc<AtomicI32>,
    running: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    tag: String,
    seq: u64,
    in_tx: bool,
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let exe = find_cli().ok_or_else(|| SqlError::new(501, MISSING))?;
    Ok(Box::new(open(exe, cfg)?))
}

/// Starts the program `exe` on the file of cfg.
fn open(exe: PathBuf, cfg: &Cfg) -> Res<Duckdb> {
    let file = if cfg.file.trim().is_empty() { ":memory:".to_string() } else { cfg.file.clone() };
    let mut d = Duckdb {
        exe,
        file,
        read_only: cfg.read_only,
        proc: None,
        version: String::new(),
        pid: Arc::new(AtomicI32::new(0)),
        running: Arc::new(AtomicBool::new(false)),
        cancelled: Arc::new(AtomicBool::new(false)),
        tag: super::drv_clickhouse::random_id()[..12].to_string(),
        seq: 0,
        in_tx: false,
    };
    d.start().map_err(|e| SqlError::new(if e.status == 501 { 501 } else { 502 }, format!("Cannot open {}: {}", d.file, e.message)))?;
    let v = d.exec("SELECT version() AS v", &[])?;
    d.version = format!("DuckDB {}", v.text(0, 0));
    Ok(d)
}

// ---------- the JSON of the output ----------

/// A JSON value as the program printed it: numbers keep their text (decimals and big integers stay exact).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Jv {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    /// an array or object, as text
    Raw(String),
}

/// What the output holds next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// a row: (column, value) in column order
    Row(Vec<(String, Jv)>),
    /// a line that is not JSON
    Text(String),
    /// the statement is done
    Mark,
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// A JSON string at b[i] (a quote): its text and the position after it; None when it is not complete yet.
fn json_string(b: &[u8], mut i: usize) -> Option<(String, usize)> {
    i += 1;
    let mut out: Vec<u8> = Vec::new();
    while i < b.len() {
        match b[i] {
            b'"' => return Some((String::from_utf8_lossy(&out).into_owned(), i + 1)),
            b'\\' => {
                let e = *b.get(i + 1)?;
                i += 2;
                match e {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'u' => {
                        let hex4 = |at: usize| -> Option<u32> { std::str::from_utf8(b.get(at..at + 4)?).ok().and_then(|h| u32::from_str_radix(h, 16).ok()) };
                        let mut code = hex4(i)?;
                        i += 4;
                        if (0xD800..0xDC00).contains(&code) && b.get(i) == Some(&b'\\') && b.get(i + 1) == Some(&b'u') {
                            let low = hex4(i + 2)?;
                            if (0xDC00..0xE000).contains(&low) {
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                i += 6;
                            }
                        }
                        let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    other => out.push(other),
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    None
}

/// The end of a nested array / object starting at b[i]; None when it is not complete yet.
fn nested_end(b: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0i32;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i = json_string(b, i)?.1;
                continue;
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn json_value(b: &[u8], i: usize) -> Option<(Jv, usize)> {
    let i = skip_ws(b, i);
    match *b.get(i)? {
        b'"' => json_string(b, i).map(|(s, e)| (Jv::Str(s), e)),
        b'[' | b'{' => nested_end(b, i).map(|e| (Jv::Raw(String::from_utf8_lossy(&b[i..e]).into_owned()), e)),
        b't' if b.len() >= i + 4 => b[i..].starts_with(b"true").then_some((Jv::Bool(true), i + 4)),
        b'f' if b.len() >= i + 5 => b[i..].starts_with(b"false").then_some((Jv::Bool(false), i + 5)),
        b'n' if b.len() >= i + 4 => b[i..].starts_with(b"null").then_some((Jv::Null, i + 4)),
        b'-' | b'0'..=b'9' => {
            let mut e = i + 1;
            while e < b.len() && matches!(b[e], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                e += 1;
            }
            // a number may go on in the next read
            if e == b.len() {
                return None;
            }
            Some((Jv::Num(String::from_utf8_lossy(&b[i..e]).into_owned()), e))
        }
        b'N' if b[i..].starts_with(b"NaN") => Some((Jv::Num("NaN".into()), i + 3)),
        b'I' if b[i..].starts_with(b"Infinity") => Some((Jv::Num("Infinity".into()), i + 8)),
        _ => None,
    }
}

/// A JSON object at b[i] ('{'): its members in order; None when it is not complete yet.
fn json_object(b: &[u8], i: usize) -> Option<(Vec<(String, Jv)>, usize)> {
    let mut members = Vec::new();
    let mut i = skip_ws(b, i + 1);
    if *b.get(i)? == b'}' {
        return Some((members, i + 1));
    }
    loop {
        i = skip_ws(b, i);
        if *b.get(i)? != b'"' {
            return None;
        }
        let (key, e) = json_string(b, i)?;
        i = skip_ws(b, e);
        if *b.get(i)? != b':' {
            return None;
        }
        let (v, e) = json_value(b, i + 1)?;
        members.push((key, v));
        i = skip_ws(b, e);
        match *b.get(i)? {
            b',' => i += 1,
            b'}' => return Some((members, i + 1)),
            _ => return None,
        }
    }
}

/// The next item of the output in `b` and how many bytes it took; None when more output is needed.
pub(crate) fn next_item(b: &[u8], marker: &str) -> Option<(Item, usize)> {
    let mut i = 0;
    // between rows: the brackets and commas of the JSON array
    while i < b.len() && (b[i].is_ascii_whitespace() || matches!(b[i], b'[' | b']' | b',')) {
        i += 1;
    }
    if i == b.len() {
        return None;
    }
    let rest = &b[i..];
    let m = marker.as_bytes();
    if rest.len() <= m.len() && m.starts_with(rest) {
        return None;
    }
    if rest.starts_with(m) && rest.get(m.len()).is_some_and(|c| *c == b'\n' || *c == b'\r') {
        return Some((Item::Mark, i + m.len() + 1));
    }
    if rest[0] == b'{' {
        let (members, e) = json_object(b, i)?;
        return Some((Item::Row(members), e));
    }
    let nl = rest.iter().position(|c| *c == b'\n')?;
    // output that did not end its last line: the marker follows it on the same line
    if let Some(at) = rest[..nl].windows(m.len()).position(|w| w == m).filter(|at| *at > 0) {
        return Some((Item::Text(String::from_utf8_lossy(&rest[..at]).to_string()), i + at));
    }
    Some((Item::Text(String::from_utf8_lossy(&rest[..nl]).trim_end_matches('\r').to_string()), i + nl + 1))
}

// ---------- types and values ----------

pub(crate) fn cat_of(t: &str) -> Cat {
    let u = t.trim().to_ascii_uppercase();
    let head = u.split('(').next().unwrap_or("").trim();
    if u.ends_with(']') || ["STRUCT", "MAP", "UNION", "JSON", "LIST"].contains(&head) {
        Cat::Json
    } else if ["TINYINT", "SMALLINT", "INTEGER", "INT", "BIGINT", "HUGEINT", "UTINYINT", "USMALLINT", "UINTEGER", "UBIGINT", "UHUGEINT", "FLOAT", "DOUBLE", "REAL", "DECIMAL", "NUMERIC", "VARINT", "BIGNUM"].contains(&head) {
        Cat::Num
    } else if head.starts_with("TIMESTAMP") || ["DATE", "TIME", "TIMETZ", "TIME WITH TIME ZONE", "INTERVAL"].contains(&head) {
        Cat::Date
    } else if head == "BOOLEAN" || head == "BOOL" {
        Cat::Bool
    } else if head == "BLOB" || head == "BIT" || head == "BYTEA" {
        Cat::Bin
    } else {
        Cat::Text
    }
}

fn int_type(t: &str) -> bool {
    let u = t.to_ascii_uppercase();
    ["TINYINT", "SMALLINT", "INTEGER", "INT", "BIGINT", "HUGEINT", "UTINYINT", "USMALLINT", "UINTEGER", "UBIGINT", "UHUGEINT"].contains(&u.trim())
}

fn float_type(t: &str) -> bool {
    matches!(t.trim().to_ascii_uppercase().as_str(), "FLOAT" | "DOUBLE" | "REAL")
}

fn blob_type(t: &str) -> bool {
    matches!(t.trim().to_ascii_uppercase().split('(').next().unwrap_or("").trim(), "BLOB" | "BYTEA" | "BINARY" | "VARBINARY")
}

/// The bytes of a BLOB as DuckDB prints it: \xHH for a byte that is not a plain printable character (a backslash
/// and the quotes are written that way too), the character itself otherwise.
fn blob_bytes(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && (b[i + 1] == b'x' || b[i + 1] == b'X') {
            if let (Some(h), Some(l)) = (hex(b[i + 2]), hex(b[i + 3])) {
                out.push(h * 16 + l);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// A printed value of a column of type `ty` (None: not known).
pub(crate) fn value(v: &Jv, ty: Option<&str>, full: bool) -> Value {
    let t = ty.unwrap_or("");
    match v {
        Jv::Null => Value::Null,
        Jv::Bool(b) => Value::Bool(*b),
        Jv::Num(n) | Jv::Str(n) if int_type(t) => n.parse::<i64>().map(Value::Int).unwrap_or_else(|_| Value::Text(n.clone())),
        Jv::Num(n) | Jv::Str(n) if float_type(t) => n.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::Float).unwrap_or_else(|| Value::Text(n.clone())),
        Jv::Num(n) | Jv::Str(n) if cat_of(t) == Cat::Bool => Value::Bool(matches!(n.as_str(), "true" | "1")),
        // decimals and numbers of an unknown type: exact text, or a number when it is one
        Jv::Num(n) if t.is_empty() => n.parse::<i64>().map(Value::Int).or_else(|_| n.parse::<f64>().map(Value::Float)).unwrap_or_else(|_| Value::Text(n.clone())),
        Jv::Num(n) => Value::Text(n.clone()),
        // a BLOB comes printed ('\xDE\xAD', plain for the bytes that are printable): as bytes again, or a transfer
        // stored that text (eight characters for two bytes) in the other database
        Jv::Str(s) if blob_type(t) => Value::bin(blob_bytes(s), full),
        Jv::Str(s) => Value::text(s.clone(), full),
        Jv::Raw(r) => Value::text(r.clone(), full),
    }
}

/// The literal of a value in DuckDB's SQL.
pub(crate) fn lit(v: &Value) -> String {
    let s = |t: &str| format!("'{}'", t.replace('\'', "''"));
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => float_text(*f),
        Value::Float(f) => format!("'{f}'::DOUBLE"),
        Value::Text(t) | Value::Cut { text: t, .. } => s(t),
        Value::Bin { bytes, .. } => format!("'{}'::BLOB", bytes.iter().map(|b| format!("\\x{b:02X}")).collect::<String>()),
    }
}

/// Scans SQL text outside of quotes and comments: f gets every byte offset where code is.
fn code_positions(sql: &str) -> Vec<bool> {
    let b = sql.as_bytes();
    let mut code = vec![false; b.len()];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' => {
                let q = b[i];
                i += 1;
                while i < b.len() {
                    if b[i] == q {
                        if b.get(i + 1) == Some(&q) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 2;
            }
            _ => {
                code[i] = true;
                i += 1;
            }
        }
    }
    code
}

/// The statement with its $1, $2... placeholders written out as literals.
pub(crate) fn bind(sql: &str, params: &[Value]) -> String {
    let code = code_positions(sql);
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        if b[i] == b'$' && code[i] && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
            let mut e = i + 1;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            if let Some(v) = sql[i + 1..e].parse::<usize>().ok().and_then(|n| params.get(n.wrapping_sub(1))) {
                out.push_str(&sql[last..i]);
                out.push_str(&lit(v));
                last = e;
            }
            i = e;
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[last..]);
    out
}

/// A quote or a block comment that is never closed: the program would wait for the rest forever.
pub(crate) fn unterminated(sql: &str) -> bool {
    let b = sql.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' => {
                let q = b[i];
                i += 1;
                loop {
                    if i >= b.len() {
                        return true;
                    }
                    if b[i] == q {
                        if b.get(i + 1) == Some(&q) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => match sql[i + 2..].find("*/") {
                Some(e) => i += e + 4,
                None => return true,
            },
            _ => i += 1,
        }
    }
    false
}

/// The error DuckDB printed: "Catalog Error: Table with name x does not exist!\n...\nLINE 1: SELECT * FROM x".
pub(crate) fn duck_error(text: &str) -> SqlError {
    let text = text.trim();
    let text = text.strip_prefix("Error: ").unwrap_or(text);
    let line = text.lines().find_map(|l| l.trim_start().strip_prefix("LINE ").and_then(|r| r.split(':').next()).and_then(|n| n.trim().parse().ok()));
    let (message, detail) = match text.split_once("\n") {
        Some((first, rest)) if !rest.trim().is_empty() => (first.trim().to_string(), Some(rest.trim_end().to_string())),
        _ => (text.to_string(), None),
    };
    SqlError { status: 400, message, line, detail, ..Default::default() }
}

/// The statement returns rows whose types DESCRIBE can tell.
fn describable(sql: &str) -> bool {
    matches!(super::split::classify(sql).word.as_str(), "select" | "with" | "values" | "table" | "from" | "pivot" | "unpivot")
}

impl Duckdb {
    fn start(&mut self) -> Res<()> {
        let mut cmd = match which("stdbuf") {
            Some(sb) => {
                let mut c = Command::new(sb);
                c.args(["-o0", "-e0"]).arg(&self.exe);
                c
            }
            None => Command::new(&self.exe),
        };
        cmd.args(["-batch", "-init", "/dev/null"]);
        if self.read_only && self.file != ":memory:" {
            cmd.arg("-readonly");
        }
        cmd.arg(&self.file).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("NO_COLOR", "1");
        let mut child = cmd.spawn().map_err(|e| SqlError::new(501, format!("Cannot start {}: {e}. {MISSING}", self.exe.display())))?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            return Err(SqlError::new(500, "Cannot talk to the DuckDB program."));
        };
        self.pid.store(child.id() as i32, Ordering::SeqCst);
        self.proc = Some(Proc { child, stdin, stdout, stderr, out: Vec::new(), err: Vec::new(), eof: false });
        self.in_tx = false;
        // JSON rows, no progress bar on the terminal it does not have
        let (items, err) = self.send_collect(".mode json\nSET enable_progress_bar = false")?;
        let _ = items;
        if !err.trim().is_empty() {
            self.proc = None;
            return Err(duck_error(&err));
        }
        Ok(())
    }

    fn next_marker(&mut self) -> String {
        self.seq += 1;
        format!("__NX_{}_{}__", self.tag, self.seq)
    }

    /// Writes a statement and its marker.
    fn send(&mut self, sql: &str) -> Res<String> {
        if self.proc.as_ref().is_none_or(|p| p.eof) {
            self.proc = None;
            self.start()?;
        }
        let marker = self.next_marker();
        let p = self.proc.as_mut().ok_or_else(|| SqlError::new(502, "DuckDB is not running."))?;
        p.err.clear();
        let text = format!("{sql}\n;\n.print {marker}\n");
        if let Err(e) = p.stdin.write_all(text.as_bytes()).and_then(|_| p.stdin.flush()) {
            let why = String::from_utf8_lossy(&p.err).trim().to_string();
            self.proc = None;
            return Err(SqlError::new(502, format!("DuckDB stopped ({e}){}", if why.is_empty() { String::new() } else { format!(": {why}") })));
        }
        Ok(marker)
    }

    /// Waits up to `ms` for output and reads what came. False when the program has ended.
    fn pump(&mut self, ms: i32) -> bool {
        let Some(p) = self.proc.as_mut() else { return false };
        if p.eof {
            return false;
        }
        let mut fds = [libc::pollfd { fd: p.stdout.as_raw_fd(), events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: p.stderr.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, ms) };
        if n <= 0 {
            return true;
        }
        let mut buf = [0u8; 64 * 1024];
        if fds[1].revents != 0 {
            match p.stderr.read(&mut buf) {
                Ok(n) if n > 0 => p.err.extend_from_slice(&buf[..n]),
                _ => {}
            }
        }
        if fds[0].revents != 0 {
            match p.stdout.read(&mut buf) {
                Ok(0) | Err(_) => p.eof = true,
                Ok(n) => p.out.extend_from_slice(&buf[..n]),
            }
        }
        !p.eof
    }

    /// What stderr holds now (read without waiting).
    fn drain_err(&mut self) -> String {
        while self.pump(0) {
            let Some(p) = self.proc.as_ref() else { break };
            let mut fds = [libc::pollfd { fd: p.stderr.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            if unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) } <= 0 {
                break;
            }
        }
        self.proc.as_mut().map(|p| String::from_utf8_lossy(&std::mem::take(&mut p.err)).into_owned()).unwrap_or_default()
    }

    /// The next item of the statement's output (waiting for it); Err when the program ended.
    fn item(&mut self, marker: &str) -> Res<Item> {
        loop {
            if let Some(p) = self.proc.as_mut() {
                if let Some((item, used)) = next_item(&p.out, marker) {
                    p.out.drain(..used);
                    return Ok(item);
                }
            }
            if !self.pump(200) {
                let why = self.proc.as_mut().map(|p| String::from_utf8_lossy(&p.err).trim().to_string()).unwrap_or_default();
                self.proc = None;
                self.in_tx = false;
                if self.cancelled.load(Ordering::SeqCst) {
                    return Err(SqlError::bad("The statement was cancelled. DuckDB was started again: temporary tables and settings are gone."));
                }
                return Err(SqlError::new(502, format!("DuckDB stopped{}", if why.is_empty() { ".".to_string() } else { format!(": {why}") })));
            }
        }
    }

    /// Runs a statement and collects its rows (small answers: DESCRIBE, the setup).
    fn send_collect(&mut self, sql: &str) -> Res<(Vec<Vec<(String, Jv)>>, String)> {
        let marker = self.send(sql)?;
        let mut rows = Vec::new();
        loop {
            match self.item(&marker)? {
                Item::Row(r) => rows.push(r),
                Item::Text(_) => {}
                Item::Mark => break,
            }
        }
        Ok((rows, self.drain_err()))
    }

    /// Skips what is left of a statement's output (after the reader stopped).
    fn skip_rest(&mut self, marker: &str) {
        while let Ok(item) = self.item(marker) {
            if item == Item::Mark {
                break;
            }
        }
        let _ = self.drain_err();
    }

    fn statement(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<bool> {
        if sql.trim_start().starts_with('.') {
            return Err(SqlError::bad("DuckDB dot commands (.tables, .read...) cannot run here: use SQL (SHOW TABLES, SELECT * FROM read_csv(...))."));
        }
        if unterminated(sql) {
            return Err(SqlError::bad("This statement has a quote or a comment that is never closed."));
        }
        // the columns and their types, even when there will be no rows
        let mut types: Option<Vec<(String, String)>> = None;
        if describable(sql) {
            if let Ok((rows, err)) = self.send_collect(&format!("DESCRIBE {sql}")) {
                if err.trim().is_empty() {
                    let field = |r: &Vec<(String, Jv)>, k: &str| r.iter().find(|(n, _)| n == k).map(|(_, v)| if let Jv::Str(s) = v { s.clone() } else { String::new() }).unwrap_or_default();
                    types = Some(rows.iter().map(|r| (field(r, "column_name"), field(r, "column_type"))).collect());
                }
            }
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(SqlError::bad("The statement was cancelled."));
        }
        let class = super::split::classify(sql);
        let marker = self.send(sql)?;
        let mut cols_sent = false;
        let mut col_types: Vec<Option<String>> = Vec::new();
        // a statement that is not a query: its rows are held until the end (DuckDB answers INSERT with a Count)
        let mut held: Vec<Vec<(String, Jv)>> = Vec::new();
        let query = types.is_some() || class.word == "explain" || class.word == "show" || class.word == "describe" || class.word == "summarize" || class.word == "pragma" || class.word == "call";
        loop {
            let row = match self.item(&marker)? {
                Item::Mark => break,
                Item::Text(t) => vec![("result".to_string(), Jv::Str(t))],
                Item::Row(r) => r,
            };
            if !query {
                held.push(row);
                continue;
            }
            if !cols_sent {
                let cols = self.columns_of(&row, types.as_deref(), &mut col_types);
                cols_sent = true;
                if !sink(Push::Columns(cols)) {
                    self.abandon(&marker);
                    return Ok(false);
                }
            }
            let values = row.iter().enumerate().map(|(i, (_, v))| value(v, col_types.get(i).and_then(|t| t.as_deref()), full)).collect();
            if !sink(Push::Row(values)) {
                self.abandon(&marker);
                return Ok(false);
            }
        }
        let err = self.drain_err();
        if !err.trim().is_empty() {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(SqlError::bad("The statement was cancelled."));
            }
            return Err(duck_error(&err));
        }
        match class.tx {
            Some("begin") => self.in_tx = true,
            Some(_) => self.in_tx = false,
            None => {}
        }
        let end = Push::End { affected: None, insert_id: None, command: None, info: String::new() };
        if query {
            if !cols_sent {
                let cols = types.unwrap_or_default().into_iter().map(|(n, t)| Col { cat: cat_of(&t), name: n, type_: t, ..Default::default() }).collect::<Vec<_>>();
                if !cols.is_empty() && !sink(Push::Columns(cols)) {
                    return Ok(false);
                }
            }
            return Ok(sink(end));
        }
        // INSERT / UPDATE / DELETE: one row {"Count": n}
        if held.len() == 1 && held[0].len() == 1 && held[0][0].0 == "Count" {
            let n = match &held[0][0].1 {
                Jv::Num(n) | Jv::Str(n) => n.parse::<u64>().ok(),
                _ => None,
            };
            return Ok(sink(Push::End { affected: n, insert_id: None, command: None, info: String::new() }));
        }
        if held.is_empty() {
            return Ok(sink(end));
        }
        // rows of a statement that is not a query (RETURNING...)
        let mut col_types = Vec::new();
        let cols = self.columns_of(&held[0], None, &mut col_types);
        if !sink(Push::Columns(cols)) {
            return Ok(false);
        }
        for row in held {
            if !sink(Push::Row(row.iter().map(|(_, v)| value(v, None, full)).collect())) {
                return Ok(false);
            }
        }
        Ok(sink(end))
    }

    /// The columns of a result from DESCRIBE (when it matches the row) or from the row's names.
    fn columns_of(&self, row: &[(String, Jv)], types: Option<&[(String, String)]>, col_types: &mut Vec<Option<String>>) -> Vec<Col> {
        match types.filter(|t| t.len() == row.len()) {
            Some(t) => {
                *col_types = t.iter().map(|(_, ty)| Some(ty.clone())).collect();
                t.iter().map(|(n, ty)| Col { name: n.clone(), type_: ty.clone(), cat: cat_of(ty), ..Default::default() }).collect()
            }
            None => {
                *col_types = vec![None; row.len()];
                row.iter()
                    .map(|(n, v)| Col { name: n.clone(), cat: if matches!(v, Jv::Num(_)) { Cat::Num } else if matches!(v, Jv::Bool(_)) { Cat::Bool } else { Cat::Text }, ..Default::default() })
                    .collect()
            }
        }
    }

    /// The reader stopped: interrupt the statement and skip the rest of its output.
    fn abandon(&mut self, marker: &str) {
        let pid = self.pid.load(Ordering::SeqCst);
        if pid > 0 {
            unsafe {
                crate::os::kill(pid, libc::SIGINT);
            }
        }
        self.skip_rest(marker);
    }
}

impl Driver for Duckdb {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            client::buffer_run(self, sql)
        } else {
            client::buffer_run(self, &bind(sql, params))
        }
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        self.cancelled.store(false, Ordering::SeqCst);
        self.running.store(true, Ordering::SeqCst);
        let mut out = Ok(());
        for p in super::split::split_sql(sql, Kind::Duckdb.split_dialect(), false) {
            match self.statement(&p.sql, full, sink) {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    out = Err(e);
                    break;
                }
            }
        }
        self.running.store(false, Ordering::SeqCst);
        out
    }

    fn in_transaction(&mut self) -> bool {
        self.in_tx
    }

    /// a program that ended is started again by the next statement
    fn is_dead(&mut self) -> bool {
        false
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        None
    }

    fn canceller(&self) -> Canceller {
        let (pid, running, cancelled) = (self.pid.clone(), self.running.clone(), self.cancelled.clone());
        Arc::new(move || {
            let p = pid.load(Ordering::SeqCst);
            if running.load(Ordering::SeqCst) && p > 0 {
                cancelled.store(true, Ordering::SeqCst);
                unsafe {
                    crate::os::kill(p, libc::SIGINT);
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Items of a recorded output, fed in pieces of `step` bytes as a pipe would hand them over.
    fn items(out: &str, marker: &str, step: usize) -> Vec<Item> {
        let bytes = out.as_bytes();
        let mut buf: Vec<u8> = Vec::new();
        let mut got = Vec::new();
        let mut at = 0;
        loop {
            while let Some((item, used)) = next_item(&buf, marker) {
                buf.drain(..used);
                let done = item == Item::Mark;
                got.push(item);
                if done {
                    return got;
                }
            }
            if at >= bytes.len() {
                return got;
            }
            let end = (at + step).min(bytes.len());
            buf.extend_from_slice(&bytes[at..end]);
            at = end;
        }
    }

    #[test]
    fn sql_duckdb_framing() {
        let m = "__NX_ab12_3__";
        // DuckDB's JSON mode: an array of objects, one per line, then the marker of .print
        let out = "[{\"id\":1,\"name\":\"a\",\"price\":9.90,\"tags\":\"[x, y]\"},\n{\"id\":2,\"name\":\"b \\\"q\\\" \\u00e9 \\ud83d\\ude00\",\"price\":null,\"tags\":\"[]\"}]\n__NX_ab12_3__\nleft";
        for step in [1, 3, 7, 1000] {
            let got = items(out, m, step);
            assert_eq!(got.len(), 3, "step {step}: {got:?}");
            assert_eq!(got[0], Item::Row(vec![("id".into(), Jv::Num("1".into())), ("name".into(), Jv::Str("a".into())), ("price".into(), Jv::Num("9.90".into())), ("tags".into(), Jv::Str("[x, y]".into()))]));
            let Item::Row(r) = &got[1] else { panic!() };
            assert_eq!(r[1].1, Jv::Str("b \"q\" é 😀".into()));
            assert_eq!(r[2].1, Jv::Null);
            assert_eq!(got[2], Item::Mark);
        }
        // nothing but the marker (a statement without rows); a marker of another statement is not ours
        assert_eq!(items("__NX_ab12_3__\n", m, 2), vec![Item::Mark]);
        assert_eq!(items("__NX_ab12_30__\n__NX_ab12_3__\n", m, 1000), vec![Item::Text("__NX_ab12_30__".into()), Item::Mark]);
        assert_eq!(next_item(b"__NX_ab", m), None);
        assert_eq!(items("tail without newline__NX_ab12_3__\n", m, 4), vec![Item::Text("tail without newline".into()), Item::Mark]);
        // duplicate column names stay, in order; nested values are kept as text
        let out = "[{\"a\":1,\"a\":true,\"s\":{\"k\":[1,\"]\"]}}]\n__NX_ab12_3__\n";
        let got = items(out, m, 5);
        assert_eq!(got[0], Item::Row(vec![("a".into(), Jv::Num("1".into())), ("a".into(), Jv::Bool(true)), ("s".into(), Jv::Raw("{\"k\":[1,\"]\"]}".into()))]));
        // a number cut by the pipe waits for the rest
        assert_eq!(next_item(b"[{\"n\":12", m), None);
        assert_eq!(next_item(b"{\"n\":-1.5e3}", m), Some((Item::Row(vec![("n".into(), Jv::Num("-1.5e3".into()))]), 12)));
    }

    #[test]
    fn sql_duckdb_values_and_errors() {
        assert_eq!(value(&Jv::Num("12".into()), Some("BIGINT"), false), Value::Int(12));
        assert_eq!(value(&Jv::Num("170141183460469231731687303715884105727".into()), Some("HUGEINT"), false), Value::Text("170141183460469231731687303715884105727".into()));
        assert_eq!(value(&Jv::Num("9.90".into()), Some("DECIMAL(10,2)"), false), Value::Text("9.90".into()));
        assert_eq!(value(&Jv::Num("2.5".into()), Some("DOUBLE"), false), Value::Float(2.5));
        assert_eq!(value(&Jv::Str("true".into()), Some("BOOLEAN"), false), Value::Bool(true));
        assert_eq!(value(&Jv::Num("2".into()), None, false), Value::Int(2));
        assert_eq!(value(&Jv::Str("2024-01-02".into()), Some("DATE"), false), Value::Text("2024-01-02".into()));
        assert_eq!(cat_of("INTEGER[]"), Cat::Json);
        assert_eq!(cat_of("STRUCT(a INTEGER)"), Cat::Json);
        assert_eq!(cat_of("DECIMAL(18,3)"), Cat::Num);
        assert_eq!(cat_of("TIMESTAMP WITH TIME ZONE"), Cat::Date);
        assert_eq!(cat_of("VARCHAR"), Cat::Text);
        assert_eq!(cat_of("BLOB"), Cat::Bin);
        assert_eq!(blob_bytes("\\xDE\\xADhi\\x5C\\x00"), vec![0xDE, 0xAD, b'h', b'i', b'\\', 0]);
        assert!(matches!(value(&Jv::Str("\\x01ab".into()), Some("BLOB"), true), Value::Bin { ref bytes, .. } if bytes == &vec![1, b'a', b'b']));
        assert!(matches!(value(&Jv::Str("0101".into()), Some("BIT"), true), Value::Text(_)));
        let e = duck_error("Error: Catalog Error: Table with name nope does not exist!\nDid you mean \"temp.information_schema.tables\"?\n\nLINE 1: SELECT * FROM nope\n                      ^\n");
        assert_eq!(e.message, "Catalog Error: Table with name nope does not exist!");
        assert_eq!(e.line, Some(1));
        assert!(e.detail.unwrap().contains("Did you mean"));
        assert_eq!(duck_error("Parser Error: syntax error at or near \"FRM\"").message, "Parser Error: syntax error at or near \"FRM\"");
        assert_eq!(bind("SELECT $1, '$2', $2 -- $3\n, \"$1\", $10", &[Value::Text("it's".into()), Value::Int(5)]), "SELECT 'it''s', '$2', 5 -- $3\n, \"$1\", $10");
        assert_eq!(lit(&Value::Bin { bytes: vec![0xab, 1], size: 2 }), "'\\xAB\\x01'::BLOB");
        assert_eq!(lit(&Value::Bool(false)), "false");
        assert!(unterminated("SELECT 'abc"));
        assert!(unterminated("SELECT 1 /* x"));
        assert!(!unterminated("SELECT 'a''b', \"c\" -- 'x\n/* ' */"));
        assert!(describable("FROM t") && describable("select 1") && !describable("INSERT INTO t VALUES (1)"));
    }

    #[test]
    fn sql_duckdb_missing_cli() {
        // without the program, connecting says how to install it
        if find_cli().is_none() {
            let e = connect(&Cfg { kind: Some(Kind::Duckdb), file: "/tmp/nx-e-missing.duckdb".into(), ..Default::default() }).err().unwrap();
            assert_eq!(e.status, 501);
            assert!(e.message.contains("curl https://install.duckdb.org | sh"));
        }
    }
    /// A stand-in for the duckdb program that speaks its JSON mode (the real one is not installed here).
    const FAKE: &str = r#"#!/usr/bin/env python3
import sys, signal, time, json
interrupted = [False]
def on_int(*a):
    interrupted[0] = True
signal.signal(signal.SIGINT, on_int)
out = sys.stdout
buf = []
def answer(sql):
    if sql.startswith("SET") or sql == "": return
    if sql.startswith("DESCRIBE SELECT version()"): out.write('[{"column_name":"v","column_type":"VARCHAR","null":"YES"}]\n'); return
    if sql.startswith("SELECT version()"): out.write('[{"v":"v1.1.3"}]\n'); return
    if sql.startswith("DESCRIBE SELECT 1 AS n"): out.write('[{"column_name":"n","column_type":"INTEGER"},\n{"column_name":"d","column_type":"DECIMAL(10,2)"}]\n'); return
    if sql.startswith("SELECT 1 AS n") and "false" in sql: return
    if sql.startswith("SELECT 1 AS n"): out.write('[{"n":1,"d":9.90},\n{"n":2,"d":null}]\n'); return
    if sql.startswith("INSERT"): out.write('[{"Count":2}]\n'); return
    if "boom" in sql:
        sys.stderr.write('Binder Error: Referenced column "boom" not found in FROM clause!\nLINE 1: SELECT boom\n'); sys.stderr.flush(); return
    if "slow" in sql and sql.startswith("DESCRIBE"):
        out.write('[{"column_name":"x","column_type":"INTEGER"}]\n'); return
    if "slow" in sql:
        for _ in range(300):
            if interrupted[0]:
                interrupted[0] = False
                sys.stderr.write("INTERRUPT Error: Interrupted!\n"); sys.stderr.flush(); return
            time.sleep(0.01)
        return
    if sql.startswith("BEGIN") or sql.startswith("COMMIT"): return
    sys.stderr.write("Parser Error: unknown " + sql + "\n"); sys.stderr.flush()
for line in sys.stdin:
    line = line.rstrip("\n")
    if not buf and line.startswith(".print "): out.write(line[7:] + "\n"); out.flush(); continue
    if not buf and line.startswith(".mode"): continue
    if line == ";":
        answer("\n".join(buf).strip()); out.flush(); buf = []; continue
    buf.append(line)
"#;

    #[test]
    fn sql_duckdb_process() {
        if which("python3").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nx-e-duck-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("duckdb");
        crate::os::fs::write(&exe, FAKE).unwrap();
        {
            use crate::os::posix::fs::PermissionsExt;
            crate::os::fs::set_permissions(&exe, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut d = open(exe, &Cfg { kind: Some(Kind::Duckdb), file: dir.join("x.duckdb").display().to_string(), ..Default::default() }).unwrap();
        assert_eq!(d.version(), "DuckDB v1.1.3");
        let r = d.exec("SELECT 1 AS n, d FROM t", &[]).unwrap();
        assert_eq!(r.columns.iter().map(|c| (c.name.as_str(), c.type_.as_str(), c.cat)).collect::<Vec<_>>(), vec![("n", "INTEGER", Cat::Num), ("d", "DECIMAL(10,2)", Cat::Num)]);
        assert_eq!(r.rows, vec![vec![Value::Int(1), Value::Text("9.90".into())], vec![Value::Int(2), Value::Null]]);
        // no rows: the columns are still there
        let r = d.exec("SELECT 1 AS n, d FROM t WHERE false", &[]).unwrap();
        assert_eq!(r.columns.len(), 2);
        assert!(r.rows.is_empty());
        assert_eq!(d.exec("INSERT INTO t VALUES (1), (2)", &[]).unwrap().affected, Some(2));
        let e = d.exec("SELECT boom", &[]).unwrap_err();
        assert!(e.message.starts_with("Binder Error"), "{}", e.message);
        assert_eq!(e.line, Some(1));
        // the connection goes on after an error, and a text of several statements runs them all
        let r = d.exec("BEGIN TRANSACTION; INSERT INTO t VALUES (3); SELECT version() AS v", &[]).unwrap();
        assert_eq!(r.text(0, 0), "v1.1.3");
        assert!(d.in_transaction());
        d.exec("COMMIT", &[]).unwrap();
        assert!(!d.in_transaction());
        assert!(d.exec(".tables", &[]).unwrap_err().message.contains("dot commands"));
        assert!(d.exec("SELECT 'open", &[]).unwrap_err().message.contains("never closed"));
        // cancel: SIGINT stops the statement, the program goes on
        let cancel = d.canceller();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            cancel().unwrap();
        });
        let started = std::time::Instant::now();
        let e = d.exec("SELECT slow()", &[]).unwrap_err();
        t.join().unwrap();
        assert_eq!(e.message, "The statement was cancelled.");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(d.exec("SELECT version() AS v", &[]).unwrap().text(0, 0), "v1.1.3");
        // the program ended: the next statement starts it again
        let old = d.pid.load(Ordering::SeqCst);
        unsafe {
            crate::os::kill(old, libc::SIGKILL);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(d.exec("SELECT version() AS v", &[]).unwrap().text(0, 0), "v1.1.3");
        assert_ne!(d.pid.load(Ordering::SeqCst), old);
        drop(d);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
