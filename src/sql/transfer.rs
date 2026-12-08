//! Export (a query result, a table or rows in hand to CSV, Excel, JSON, SQL INSERT, Markdown or HTML) and import
//! (CSV, Excel, JSON, SQL dumps) of the SQL menu
//! (legacy/server/sql/transfer.js). Exports stream from a connection of their own straight into the file, so their
//! size is not limited by memory. Imports go into the table in batches inside one transaction.
use super::client::Ev;
use super::dialect::Dialect;
use super::*;
use crate::os::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};


// ---------- CSV ----------

/// A streaming CSV parser: push(text) and end() return the rows that are complete.
pub struct CsvParser {
    delimiter: char,
    field: String,
    row: Vec<String>,
    quoted: bool,
    was_quoted: bool,
    quote_pending: bool,
    cr: bool,
}

impl CsvParser {
    pub fn new(delimiter: char) -> CsvParser {
        CsvParser { delimiter, field: String::new(), row: Vec::new(), quoted: false, was_quoted: false, quote_pending: false, cr: false }
    }

    fn end_field(&mut self) {
        self.row.push(std::mem::take(&mut self.field));
        self.was_quoted = false;
    }

    fn end_row(&mut self, rows: &mut Vec<Vec<String>>) {
        self.end_field();
        let row = std::mem::take(&mut self.row);
        if row.len() > 1 || row.first().is_some_and(|f| !f.is_empty()) {
            rows.push(row);
        }
    }

    pub fn push(&mut self, text: &str) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for ch in text.chars() {
            if self.quoted {
                if self.quote_pending {
                    self.quote_pending = false;
                    if ch == '"' {
                        self.field.push('"');
                        continue;
                    }
                    self.quoted = false; // the quote closed the field; handle ch below
                } else {
                    if ch == '"' {
                        self.quote_pending = true;
                    } else {
                        self.field.push(ch);
                    }
                    continue;
                }
            }
            if self.cr {
                self.cr = false;
                if ch == '\n' {
                    continue;
                }
            }
            if ch == '"' && self.field.is_empty() && !self.was_quoted {
                self.quoted = true;
                self.was_quoted = true;
            } else if ch == self.delimiter {
                self.end_field();
            } else if ch == '\n' {
                self.end_row(&mut rows);
            } else if ch == '\r' {
                self.cr = true;
                self.end_row(&mut rows);
            } else {
                self.field.push(ch);
            }
        }
        rows
    }

    pub fn end(&mut self) -> Vec<Vec<String>> {
        if self.field.is_empty() && self.row.is_empty() && !self.was_quoted {
            return Vec::new();
        }
        self.end_field();
        vec![std::mem::take(&mut self.row)]
    }
}

/// The delimiter that splits the first line into the most fields.
pub fn guess_delimiter(sample: &str) -> char {
    let line = sample.split('\n').next().unwrap_or("").trim_end_matches('\r');
    let mut best = ',';
    let mut max = 0;
    for d in [',', ';', '\t', '|'] {
        let n = CsvParser::new(d).push(&format!("{line}\n")).first().map(|r| r.len()).unwrap_or(0);
        if n > max {
            max = n;
            best = d;
        }
    }
    best
}

pub fn delimiter_char(name: &str) -> char {
    match name {
        "tab" | "\\t" | "\t" => '\t',
        "" => ',',
        other => other.chars().next().unwrap_or(','),
    }
}

fn csv_field(v: &str, d: char) -> String {
    let needs = v.contains('"') || v.contains(d) || v.contains('\r') || v.contains('\n') || v.starts_with(char::is_whitespace) || v.ends_with(char::is_whitespace) || v.is_empty();
    if needs {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

fn numeric(s: &str) -> bool {
    let t = s.strip_prefix('-').unwrap_or(s);
    let (mant, exp) = match t.find(['e', 'E']) {
        Some(i) => (&t[..i], Some(&t[i + 1..])),
        None => (t, None),
    };
    let mut parts = mant.splitn(2, '.');
    let int = parts.next().unwrap_or("");
    let frac = parts.next();
    !int.is_empty() && int.chars().all(|c| c.is_ascii_digit()) && frac.is_none_or(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_digit())) && exp.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && e.chars().all(|c| c.is_ascii_digit())
    })
}

// ---------- a zip written as a stream (enough for .xlsx; entries are stored, not compressed) ----------

fn crc_table() -> &'static [u32; 256] {
    use std::sync::OnceLock;
    static T: OnceLock<[u32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    })
}

pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = !crc;
    for b in data {
        c = t[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

struct Entry {
    name: Vec<u8>,
    offset: u64,
    crc: u32,
    size: u64,
}

pub struct ZipWriter<W: Write> {
    out: W,
    offset: u64,
    entries: Vec<Entry>,
    current: Option<Entry>,
}

impl<W: Write> ZipWriter<W> {
    pub fn new(out: W) -> ZipWriter<W> {
        ZipWriter { out, offset: 0, entries: Vec::new(), current: None }
    }

    fn emit(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.offset += b.len() as u64;
        self.out.write_all(b)
    }

    /// Starts an entry; its sizes and CRC follow its data (a data descriptor).
    pub fn start(&mut self, name: &str) -> std::io::Result<()> {
        self.finish_entry()?;
        let name = name.as_bytes().to_vec();
        let mut head = Vec::with_capacity(30 + name.len());
        head.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        head.extend_from_slice(&20u16.to_le_bytes());
        head.extend_from_slice(&0x0808u16.to_le_bytes()); // data descriptor + UTF-8 names
        head.extend_from_slice(&0u16.to_le_bytes()); // stored
        head.extend_from_slice(&0u16.to_le_bytes());
        head.extend_from_slice(&0x21u16.to_le_bytes()); // 1980-01-01
        head.extend_from_slice(&[0u8; 12]);
        head.extend_from_slice(&(name.len() as u16).to_le_bytes());
        head.extend_from_slice(&0u16.to_le_bytes());
        head.extend_from_slice(&name);
        let offset = self.offset;
        self.emit(&head)?;
        self.current = Some(Entry { name, offset, crc: 0, size: 0 });
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        if let Some(e) = self.current.as_mut() {
            e.crc = crc32(e.crc, data);
            e.size += data.len() as u64;
        }
        self.emit(data)
    }

    fn finish_entry(&mut self) -> std::io::Result<()> {
        if let Some(e) = self.current.take() {
            let mut tail = Vec::with_capacity(16);
            tail.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
            tail.extend_from_slice(&e.crc.to_le_bytes());
            tail.extend_from_slice(&(e.size as u32).to_le_bytes());
            tail.extend_from_slice(&(e.size as u32).to_le_bytes());
            self.emit(&tail)?;
            self.entries.push(e);
        }
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<W> {
        self.finish_entry()?;
        let start = self.offset;
        let entries = std::mem::take(&mut self.entries);
        for e in &entries {
            let mut c = Vec::with_capacity(46 + e.name.len());
            c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            c.extend_from_slice(&20u16.to_le_bytes());
            c.extend_from_slice(&20u16.to_le_bytes());
            c.extend_from_slice(&0x0808u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0x21u16.to_le_bytes());
            c.extend_from_slice(&e.crc.to_le_bytes());
            c.extend_from_slice(&(e.size as u32).to_le_bytes());
            c.extend_from_slice(&(e.size as u32).to_le_bytes());
            c.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            c.extend_from_slice(&[0u8; 12]);
            c.extend_from_slice(&(e.offset as u32).to_le_bytes());
            c.extend_from_slice(&e.name);
            self.emit(&c)?;
        }
        let mut end = Vec::with_capacity(22);
        end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        end.extend_from_slice(&[0u8; 4]);
        end.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        end.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        end.extend_from_slice(&((self.offset - start) as u32).to_le_bytes());
        end.extend_from_slice(&(start as u32).to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.out.write_all(&end)?;
        Ok(self.out)
    }
}

// ---------- export ----------

/// What to export: a query, a table with its filter and order, or rows already in hand (the selected rows of a
/// grid).
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub sql: Option<String>,
    pub table: Option<Ctx>,
    pub where_: String,
    pub order_by: Vec<OrderBy>,
    /// rows in hand: written as they are, no statement runs
    pub rows: Option<std::sync::Arc<(Vec<Col>, Vec<Vec<Value>>)>>,
}

#[derive(Debug, Clone, Default)]
pub struct ExportOpts {
    /// csv | xlsx | json | jsonl | sql | md | html
    pub format: String,
    pub delimiter: String,
    pub header: bool,
    pub null_text: String,
    pub bom: bool,
    /// the table name in the INSERT statements
    pub table: String,
    /// rows per INSERT statement (0 or 1: one statement per row)
    pub batch: usize,
    /// the title of an HTML page
    pub title: String,
}

/// The formats of the export dialog: (key, label, file extension).
pub const FORMATS: [(&str, &str, &str); 7] = [
    ("csv", "CSV", "csv"),
    ("xlsx", "Excel (.xlsx)", "xlsx"),
    ("json", "JSON (an array of objects)", "json"),
    ("jsonl", "JSON lines (one object per line)", "jsonl"),
    ("sql", "SQL INSERT statements", "sql"),
    ("md", "Markdown table", "md"),
    ("html", "HTML table", "html"),
];

/// The file name the export proposes: name-YYYYMMDD-HHMMSS.ext
pub fn file_name(name: &str, format: &str) -> String {
    let ext = FORMATS.iter().find(|f| f.0 == format).map(|f| f.2).unwrap_or(format);
    let base: String = name.chars().map(|c| if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect::<String>().chars().take(60).collect();
    let base = if base.is_empty() { "result".to_string() } else { base };
    let iso = records::iso(records::now_ms() + records::local_offset() * 1000);
    let stamp = format!("{}{}{}-{}{}{}", &iso[0..4], &iso[5..7], &iso[8..10], &iso[11..13], &iso[14..16], &iso[17..19]);
    format!("{base}-{stamp}.{ext}")
}

/// The statement of an export, and the name the SQL format inserts into.
fn source_sql(d: &dyn Dialect, db: Option<&str>, source: &Source) -> Res<(String, String)> {
    if let Some(t) = &source.table {
        let ctx = Ctx { db: t.db.clone().or(db.map(String::from)), schema: t.schema.clone(), name: Some(common::ident(t.name_str(), "Table")?), ..Default::default() };
        let target = d.name(&ctx)?;
        let mut order = Vec::new();
        for o in &source.order_by {
            order.push(format!("{}{}", d.q(&common::ident(&o.column, "Column")?), if o.desc { " DESC" } else { "" }));
        }
        let w = source.where_.trim();
        let sql = format!("SELECT * FROM {target}{}{}", if w.is_empty() { String::new() } else { format!(" WHERE {w}") }, if order.is_empty() { String::new() } else { format!(" ORDER BY {}", order.join(", ")) });
        return Ok((sql, target));
    }
    let sql = source.sql.clone().unwrap_or_default().trim().trim_end_matches(|c: char| c == ';' || c.is_whitespace()).to_string();
    if sql.is_empty() {
        return Err(SqlError::bad("Nothing to export."));
    }
    Ok((sql, "table_name".into()))
}

fn export_value(v: &Value, cat: Cat, d: &dyn Dialect) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bin { bytes, .. } => match d.kind().family() {
            Kind::Postgres => format!("'\\x{}'", hex(bytes)),
            Kind::Mssql => format!("0x{}", hex(bytes)),
            _ => format!("X'{}'", hex(bytes)),
        },
        Value::Int(i) => i.to_string(),
        Value::Float(f) => float_text(*f),
        Value::Text(s) if cat == Cat::Num && numeric(s) => s.clone(),
        other => d.lit(other),
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::Bin { bytes, .. } => format!("0x{}", hex(bytes)),
        other => other.full_text(),
    }
}

/// INSERT statements for rows: one per row, or `batch` rows per statement (multi-row VALUES).
pub fn insert_sql(d: &dyn Dialect, target: &str, columns: &[Col], rows: &[Vec<Value>], batch: usize) -> String {
    let head = format!("INSERT INTO {target} ({}) VALUES", columns.iter().map(|c| d.q(&c.name)).collect::<Vec<_>>().join(", "));
    let tuple = |r: &Vec<Value>| format!("({})", r.iter().enumerate().map(|(i, v)| export_value(v, columns.get(i).map(|c| c.cat).unwrap_or_default(), d)).collect::<Vec<_>>().join(", "));
    let mut s = String::new();
    // SQL Server takes at most 1000 rows in one VALUES
    let batch = if d.kind() == Kind::Mssql { batch.min(1000) } else { batch };
    if batch <= 1 {
        for r in rows {
            s.push_str(&head);
            s.push(' ');
            s.push_str(&tuple(r));
            s.push_str(";\n");
        }
    } else {
        for chunk in rows.chunks(batch) {
            s.push_str(&head);
            s.push_str("\n  ");
            s.push_str(&chunk.iter().map(tuple).collect::<Vec<_>>().join(",\n  "));
            s.push_str(";\n");
        }
    }
    s
}

/// Writes rows to `out` in one format; `next` gives the rows batch after batch (None at the end).
#[allow(clippy::too_many_arguments)]
fn write_export(d: &dyn Dialect, columns: &[Col], target: &str, opts: &ExportOpts, out: &mut dyn Write, next: &mut dyn FnMut() -> Res<Option<Vec<Vec<Value>>>>, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let io = |e: std::io::Error| SqlError::new(500, format!("Cannot write the file: {e}"));
    let mut count: u64 = 0;
    let stop = || -> Res<()> {
        if cancel.load(Ordering::SeqCst) {
            Err(SqlError::new(499, "Cancelled."))
        } else {
            Ok(())
        }
    };
    if opts.format == "xlsx" {
        let mut x = sheet::XlsxWriter::new(&mut *out, columns).map_err(io)?;
        while let Some(rows) = next()? {
            stop()?;
            let n = rows.len() as u64;
            let room = x.write_rows(&rows).map_err(io)?;
            count = x.rows as u64;
            progress(count);
            if !room {
                let _ = n;
                break;
            }
        }
        x.finish().map_err(io)?;
        return Ok(count);
    }
    let delim = delimiter_char(&opts.delimiter);
    let target = if opts.table.trim().is_empty() { target.to_string() } else { opts.table.trim().to_string() };
    let mut head = String::new();
    match opts.format.as_str() {
        "csv" => {
            if opts.bom {
                head.push('\u{FEFF}');
            }
            if opts.header {
                head.push_str(&columns.iter().map(|c| csv_field(&c.name, delim)).collect::<Vec<_>>().join(&delim.to_string()));
                head.push_str("\r\n");
            }
        }
        "json" => head.push_str("[\n"),
        "md" => head.push_str(&sheet::md_head(columns)),
        "html" => head.push_str(&sheet::html_head(if opts.title.is_empty() { &target } else { &opts.title }, columns)),
        "jsonl" | "sql" => {}
        _ => return Err(SqlError::bad("Unknown export format.")),
    }
    out.write_all(head.as_bytes()).map_err(io)?;
    let mut first_row = true;
    // SQL: rows of a multi-row INSERT may span reads
    let mut pending: Vec<Vec<Value>> = Vec::new();
    let batch = opts.batch.max(1);
    while let Some(rows) = next()? {
        stop()?;
        let mut s = String::new();
        count += rows.len() as u64;
        match opts.format.as_str() {
            "csv" => {
                for r in &rows {
                    let line: Vec<String> = r.iter().map(|v| if v.is_null() { opts.null_text.clone() } else { csv_field(&plain(v), delim) }).collect();
                    s.push_str(&line.join(&delim.to_string()));
                    s.push_str("\r\n");
                }
            }
            "json" | "jsonl" => {
                for r in &rows {
                    if opts.format == "json" {
                        s.push_str(if first_row { "  " } else { ",\n  " });
                    }
                    s.push_str(&sheet::json_row(columns, r));
                    if opts.format == "jsonl" {
                        s.push('\n');
                    }
                    first_row = false;
                }
            }
            "md" => {
                for r in &rows {
                    s.push_str(&sheet::md_row(r, &opts.null_text));
                }
            }
            "html" => {
                for r in &rows {
                    s.push_str(&sheet::html_row(columns, r, &opts.null_text));
                }
            }
            _ => {
                pending.extend(rows);
                let whole = pending.len() / batch * batch;
                if whole > 0 {
                    let rest = pending.split_off(whole);
                    s.push_str(&insert_sql(d, &target, columns, &pending, batch));
                    pending = rest;
                }
            }
        }
        out.write_all(s.as_bytes()).map_err(io)?;
        progress(count);
    }
    let tail = match opts.format.as_str() {
        "json" => "\n]\n".to_string(),
        "html" => sheet::html_tail(count),
        "sql" => insert_sql(d, &target, columns, &pending, batch),
        _ => String::new(),
    };
    out.write_all(tail.as_bytes()).map_err(io)?;
    out.flush().map_err(io)?;
    Ok(count)
}

/// Rows in one of the text formats (for the clipboard): md, html, csv, json, jsonl, sql.
pub fn export_text(d: &dyn Dialect, columns: &[Col], rows: &[Vec<Value>], opts: &ExportOpts) -> Res<String> {
    let mut out: Vec<u8> = Vec::new();
    let mut given = false;
    let all = rows.to_vec();
    let mut next = || -> Res<Option<Vec<Vec<Value>>>> {
        if given {
            return Ok(None);
        }
        given = true;
        Ok(Some(all.clone()))
    };
    write_export(d, columns, "table_name", opts, &mut out, &mut next, &AtomicBool::new(false), &mut |_| {})?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Exports to `path`; progress(rows written so far). Returns the number of rows. id may be a connection that is
/// not connected when the source holds its rows (its SQL then follows PostgreSQL's quoting).
pub fn export(id: &str, db: Option<&str>, source: &Source, opts: &ExportOpts, path: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let io = |e: std::io::Error| SqlError::new(500, format!("Cannot write {}: {e}", path.display()));
    if let Some(data) = &source.rows {
        let d = manager::live(id).map(|l| l.dialect()).unwrap_or_else(|_| dialect::dialect(Kind::Postgres));
        let target = source.table.as_ref().and_then(|t| d.name(t).ok()).unwrap_or_else(|| "table_name".into());
        let file = File::create(path).map_err(io)?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        let mut chunks = data.1.chunks(2000);
        let mut next = || -> Res<Option<Vec<Vec<Value>>>> { Ok(chunks.next().map(|c| c.to_vec())) };
        let r = write_export(d, &data.0, &target, opts, &mut out, &mut next, cancel, progress);
        drop(out);
        if r.is_err() {
            let _ = crate::os::fs::remove_file(path);
        }
        return r;
    }
    let live = manager::live(id)?;
    let d = live.dialect();
    let (sql, source_name) = source_sql(d, db, source)?;
    let db = source.table.as_ref().and_then(|t| t.db.clone()).or(db.map(String::from));
    let client = manager::temp(id, db.as_deref())?;
    let mut reader = client.run(&sql, true)?;
    let first = reader.read(1000)?;
    let Ev::Columns(columns) = first else {
        return Err(SqlError::bad("That statement returns no rows to export."));
    };
    let file = File::create(path).map_err(io)?;
    let mut out = BufWriter::with_capacity(1 << 20, file);
    let mut next = || -> Res<Option<Vec<Vec<Value>>>> {
        match reader.read(2000)? {
            Ev::Rows(rows) => Ok(Some(rows)),
            _ => Ok(None),
        }
    };
    let result = write_export(d, &columns, &source_name, opts, &mut out, &mut next, cancel, progress);
    drop(next);
    reader.close();
    client.close();
    drop(out);
    if result.is_err() {
        // the file breaks off: better no file than one that looks complete
        let _ = crate::os::fs::remove_file(path);
    }
    result
}

// ---------- import ----------

/// The first rows of a CSV file, split with the chosen (or guessed) delimiter.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    pub name: String,
    pub size: u64,
    pub delimiter: char,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// only the first part of the file was read
    pub partial: bool,
}

pub fn preview(path: &Path, delimiter: Option<char>, header: bool) -> Res<Preview> {
    let mut f = File::open(path).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", path.display())))?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = vec![0u8; (size as usize).min(256 * 1024)];
    let n = f.read(&mut buf).map_err(|e| SqlError::bad(e.to_string()))?;
    buf.truncate(n);
    let mut sample = String::from_utf8_lossy(&buf).into_owned();
    if sample.starts_with('\u{FEFF}') {
        sample.remove(0);
    }
    let d = delimiter.unwrap_or_else(|| guess_delimiter(&sample));
    let mut parser = CsvParser::new(d);
    let mut rows = parser.push(&sample);
    let partial = size > 256 * 1024;
    if !partial {
        rows.extend(parser.end());
    }
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let names: Vec<String> = if header { rows.first().cloned().unwrap_or_default() } else { Vec::new() };
    let columns = (0..width).map(|i| names.get(i).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Column {}", i + 1))).collect();
    let skip = if header { 1 } else { 0 };
    let rows = rows.into_iter().skip(skip).take(50).collect();
    Ok(Preview { name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), size, delimiter: d, columns, rows, partial })
}

#[derive(Debug, Clone, Default)]
pub struct ImportReq {
    pub db: Option<String>,
    pub schema: Option<String>,
    pub table: String,
    pub delimiter: char,
    pub header: bool,
    /// (table column, CSV column index)
    pub mapping: Vec<(String, usize)>,
    pub empty_as_null: bool,
    pub empty_first: bool,
    /// what each mapped value is (parallel to mapping; missing: Auto)
    pub hints: Vec<Hint>,
}

/// What an imported value is meant to be: Auto leaves it as the file has it (and the database converts it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hint {
    #[default]
    Auto,
    Text,
    Integer,
    Number,
    Bool,
    Date,
}

impl Hint {
    pub const ALL: [Hint; 6] = [Hint::Auto, Hint::Text, Hint::Integer, Hint::Number, Hint::Bool, Hint::Date];
    pub fn label(self) -> &'static str {
        match self {
            Hint::Auto => "Auto",
            Hint::Text => "Text",
            Hint::Integer => "Integer",
            Hint::Number => "Number",
            Hint::Bool => "Yes / no",
            Hint::Date => "Date / time",
        }
    }
    /// The column type a new table gets for it.
    pub fn sql_type(self, kind: Kind) -> &'static str {
        let k = kind.family();
        match (self, k) {
            (Hint::Integer, Kind::Sqlite) => "INTEGER",
            (Hint::Integer, Kind::Clickhouse) => "Nullable(Int64)",
            (Hint::Integer, _) => "BIGINT",
            (Hint::Number, Kind::Postgres) => "DOUBLE PRECISION",
            (Hint::Number, Kind::Sqlite) => "REAL",
            (Hint::Number, Kind::Mssql) => "FLOAT",
            (Hint::Number, Kind::Clickhouse) => "Nullable(Float64)",
            (Hint::Number, _) => "DOUBLE",
            (Hint::Bool, Kind::Sqlite) => "INTEGER",
            (Hint::Bool, Kind::Mssql) => "BIT",
            (Hint::Bool, Kind::Clickhouse) => "Nullable(Bool)",
            (Hint::Bool, _) => "BOOLEAN",
            (Hint::Date, Kind::Mysql) => "DATETIME",
            (Hint::Date, Kind::Sqlite) => "TEXT",
            (Hint::Date, Kind::Mssql) => "DATETIME2",
            (Hint::Date, Kind::Clickhouse) => "Nullable(DateTime)",
            (Hint::Date, _) => "TIMESTAMP",
            (_, Kind::Mssql) => "NVARCHAR(MAX)",
            (_, Kind::Duckdb) => "VARCHAR",
            (_, Kind::Clickhouse) => "Nullable(String)",
            _ => "TEXT",
        }
    }
}

fn looks_date(s: &str) -> bool {
    let b = s.as_bytes();
    // (on ASCII only: the slices below cut at bytes 4, 7 and 10)
    b.len() >= 10 && b[..10].is_ascii() && b[4] == b'-' && b[7] == b'-' && s[..4].chars().all(|c| c.is_ascii_digit()) && s[5..7].chars().all(|c| c.is_ascii_digit()) && s[8..10].chars().all(|c| c.is_ascii_digit()) && (b.len() == 10 || b[10] == b' ' || b[10] == b'T')
}

/// The type the values of a column look like (for the type of a new table's column).
pub fn infer_hint<'a>(values: impl IntoIterator<Item = &'a Value>) -> Hint {
    let (mut ints, mut nums, mut bools, mut dates, mut seen) = (true, true, true, true, false);
    for v in values {
        let t = match v {
            Value::Null => continue,
            Value::Int(_) => {
                seen = true;
                bools = false;
                dates = false;
                continue;
            }
            Value::Float(_) => {
                seen = true;
                ints = false;
                bools = false;
                dates = false;
                continue;
            }
            Value::Bool(_) => {
                seen = true;
                ints = false;
                nums = false;
                dates = false;
                continue;
            }
            other => other.full_text(),
        };
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        seen = true;
        let int = t.parse::<i64>().is_ok() && !(t.len() > 1 && t.starts_with('0'));
        ints &= int;
        nums &= numeric(t) && !(t.len() > 1 && t.starts_with('0') && !t.starts_with("0."));
        bools &= matches!(t.to_ascii_lowercase().as_str(), "true" | "false" | "yes" | "no");
        dates &= looks_date(t);
    }
    if !seen {
        Hint::Text
    } else if ints {
        Hint::Integer
    } else if nums {
        Hint::Number
    } else if bools {
        Hint::Bool
    } else if dates {
        Hint::Date
    } else {
        Hint::Text
    }
}

/// A value of the file as the hint wants it. Err: it cannot be read that way.
pub fn convert(v: &Value, hint: Hint, empty_as_null: bool) -> Result<Value, String> {
    if v.is_null() {
        return Ok(Value::Null);
    }
    let text = v.full_text();
    let t = text.trim();
    if empty_as_null && text.is_empty() {
        return Ok(Value::Null);
    }
    match hint {
        Hint::Auto => Ok(v.clone()),
        Hint::Text => Ok(Value::Text(text)),
        Hint::Integer => match v {
            Value::Int(_) => Ok(v.clone()),
            Value::Float(f) if f.fract() == 0.0 => Ok(Value::Int(*f as i64)),
            _ => t.parse::<i64>().map(Value::Int).map_err(|_| format!("\"{t}\" is not a whole number")),
        },
        Hint::Number => match v {
            Value::Int(_) | Value::Float(_) => Ok(v.clone()),
            _ if numeric(t) => Ok(Value::Text(t.to_string())),
            // 1,5 written the European way
            _ if numeric(&t.replace(',', ".")) && t.matches(',').count() == 1 && !t.contains('.') => Ok(Value::Text(t.replace(',', "."))),
            _ => Err(format!("\"{t}\" is not a number")),
        },
        Hint::Bool => match v {
            Value::Bool(_) => Ok(v.clone()),
            _ => match t.to_ascii_lowercase().as_str() {
                "true" | "t" | "yes" | "y" | "1" | "on" => Ok(Value::Bool(true)),
                "false" | "f" | "no" | "n" | "0" | "off" => Ok(Value::Bool(false)),
                _ => Err(format!("\"{t}\" is not yes / no")),
            },
        },
        Hint::Date => Ok(Value::Text(t.replace('T', " ").trim_end_matches('Z').to_string())),
    }
}

/// A value as a literal for an import: numbers bare, booleans the dialect's way, the rest quoted.
fn import_lit(d: &dyn Dialect, v: &Value) -> String {
    d.lit(v)
}

/// INSERT of a batch of rows with the values written as literals (every engine converts a quoted literal to the
/// column type, which parameters sent as text do not always get).
fn insert_batch(client: &client::Client, d: &dyn Dialect, target: &str, columns: &str, rows: &[Vec<Value>]) -> Res<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let tuples: Vec<String> = rows.iter().map(|r| format!("({})", r.iter().map(|v| import_lit(d, v)).collect::<Vec<_>>().join(", "))).collect();
    client.exec(&format!("INSERT INTO {target} ({columns}) VALUES {}", tuples.join(", ")), &[])?;
    Ok(())
}

fn per_batch(width: usize, kind: Kind) -> usize {
    let n = (2000 / width.max(1)).clamp(1, 500);
    if kind == Kind::Mssql {
        n.min(1000)
    } else {
        n
    }
}

/// Imports a whole CSV file in one transaction. Returns how many rows went in.
pub fn import_csv(id: &str, path: &Path, req: &ImportReq, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let live = manager::live(id)?;
    if live.read_only() {
        return Err(SqlError::new(403, "Importing is not possible: the connection is read-only."));
    }
    let d = live.dialect();
    if req.mapping.is_empty() {
        return Err(SqlError::bad("Map at least one CSV column to a table column."));
    }
    let target = d.name(&Ctx { db: req.db.clone(), schema: req.schema.clone(), name: Some(common::ident(&req.table, "Table")?), ..Default::default() })?;
    let mut cols = Vec::new();
    for (c, _) in &req.mapping {
        cols.push(d.q(&common::ident(c, "Column")?));
    }
    let columns = cols.join(", ");
    let per_batch = per_batch(req.mapping.len(), d.kind());
    let client = manager::temp(id, req.db.as_deref())?;
    let mut inserted: u64 = 0;
    let mut line: u64 = 0;
    let result = (|| -> Res<()> {
        client.exec(d.begin(), &[])?;
        if req.empty_first {
            client.exec(&format!("DELETE FROM {target}"), &[])?;
        }
        let mut parser = CsvParser::new(req.delimiter);
        let mut batch: Vec<Vec<Value>> = Vec::new();
        let mut skip = req.header;
        let mut flush = |rows: &mut Vec<Vec<Value>>, inserted: &mut u64| -> Res<()> {
            insert_batch(&client, d, &target, &columns, rows)?;
            *inserted += rows.len() as u64;
            rows.clear();
            progress(*inserted);
            Ok(())
        };
        let mut f = File::open(path).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", path.display())))?;
        let mut buf = vec![0u8; 1 << 20];
        let mut carry: Vec<u8> = Vec::new();
        let mut first = true;
        loop {
            let n = f.read(&mut buf).map_err(|e| SqlError::bad(e.to_string()))?;
            let rows = if n == 0 {
                let mut tail = parser.push(&String::from_utf8_lossy(&carry));
                tail.extend(parser.end());
                carry.clear();
                tail
            } else {
                carry.extend_from_slice(&buf[..n]);
                // only whole characters: keep an incomplete UTF-8 sequence for the next read
                let cut = match std::str::from_utf8(&carry) {
                    Ok(_) => carry.len(),
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    Err(_) => carry.len(),
                };
                let mut text = String::from_utf8_lossy(&carry[..cut]).into_owned();
                carry.drain(..cut);
                if first && text.starts_with('\u{FEFF}') {
                    text.remove(0);
                }
                first = false;
                parser.push(&text)
            };
            for row in rows {
                line += 1;
                if skip {
                    skip = false;
                    continue;
                }
                let mut values = Vec::with_capacity(req.mapping.len());
                for (k, (name, i)) in req.mapping.iter().enumerate() {
                    let raw = match row.get(*i) {
                        None => Value::Null,
                        Some(v) => Value::Text(v.clone()),
                    };
                    let hint = req.hints.get(k).copied().unwrap_or_default();
                    values.push(convert(&raw, hint, req.empty_as_null).map_err(|e| SqlError::bad(format!("Line {line}, column {name}: {e}")))?);
                }
                batch.push(values);
                if batch.len() == per_batch {
                    flush(&mut batch, &mut inserted)?;
                }
            }
            if n == 0 {
                break;
            }
        }
        flush(&mut batch, &mut inserted)?;
        client.exec(d.commit(), &[])?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = client.exec(d.rollback(), &[]);
        client.close();
        if e.status == 403 {
            return Err(e);
        }
        let from = line.saturating_sub(per_batch as u64).max(1);
        return Err(SqlError::bad(format!("Import failed near line {from}-{line}: {}\nNothing was imported.", e.message)));
    }
    client.close();
    Ok(inserted)
}

/// Where rows in hand (an Excel sheet, JSON) go: (table column, source column index, hint) for each mapped column.
#[derive(Debug, Clone, Default)]
pub struct RowsImport {
    pub db: Option<String>,
    pub schema: Option<String>,
    pub table: String,
    pub mapping: Vec<(String, usize, Hint)>,
    pub empty_as_null: bool,
    pub empty_first: bool,
}

/// Imports rows in one transaction, in batches. Returns how many went in; stop: cancels (and rolls back).
pub fn import_rows(id: &str, req: &RowsImport, rows: &[Vec<Value>], cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let live = manager::live(id)?;
    if live.read_only() {
        return Err(SqlError::new(403, "Importing is not possible: the connection is read-only."));
    }
    let d = live.dialect();
    if req.mapping.is_empty() {
        return Err(SqlError::bad("Map at least one column of the file to a table column."));
    }
    let target = d.name(&Ctx { db: req.db.clone(), schema: req.schema.clone(), name: Some(common::ident(&req.table, "Table")?), ..Default::default() })?;
    let mut cols = Vec::new();
    for (c, _, _) in &req.mapping {
        cols.push(d.q(&common::ident(c, "Column")?));
    }
    let columns = cols.join(", ");
    let per = per_batch(req.mapping.len(), d.kind());
    let client = manager::temp(id, req.db.as_deref())?;
    let mut done: u64 = 0;
    let result = (|| -> Res<()> {
        client.exec(d.begin(), &[])?;
        if req.empty_first {
            client.exec(&format!("DELETE FROM {target}"), &[])?;
        }
        for (b, chunk) in rows.chunks(per).enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let mut batch = Vec::with_capacity(chunk.len());
            for (i, r) in chunk.iter().enumerate() {
                let mut values = Vec::with_capacity(req.mapping.len());
                for (name, src, hint) in &req.mapping {
                    let raw = r.get(*src).cloned().unwrap_or(Value::Null);
                    values.push(convert(&raw, *hint, req.empty_as_null).map_err(|e| SqlError::bad(format!("Row {}, column {name}: {e}", b * per + i + 1)))?);
                }
                batch.push(values);
            }
            insert_batch(&client, d, &target, &columns, &batch).map_err(|e| SqlError::new(e.status, format!("Rows {}-{}: {}", b * per + 1, b * per + chunk.len(), e.message)))?;
            done += chunk.len() as u64;
            progress(done);
        }
        client.exec(d.commit(), &[])?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = client.exec(d.rollback(), &[]);
        client.close();
        return Err(SqlError::new(e.status, format!("{}\nNothing was imported.", e.message)));
    }
    client.close();
    Ok(done)
}

// ---------- SQL scripts (dumps) ----------

/// psql's COPY ... FROM stdin blocks (pg_dump's plain format) as INSERT statements, and psql's own commands
/// (lines starting with a backslash) left out, so that a dump runs through a plain connection.
pub fn expand_copy(text: &str, d: &dyn Dialect) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    // inside a string that runs over several lines, a line is data whatever it starts with: 'a\n\section{x}\nb'
    // lost its middle line here, and the statement still ran
    let mut inside = Quote::None;
    while let Some(line) = lines.next() {
        let l = line.trim_end_matches(['\n', '\r']);
        if inside != Quote::None {
            inside = quote_after(l, inside);
            out.push_str(line);
            continue;
        }
        let up = l.trim_start().to_ascii_uppercase();
        if up.starts_with("COPY ") && up.trim_end().ends_with("FROM STDIN;") {
            let head = l.trim_start();
            let spec = &head[5..head.len() - "FROM stdin;".len()].trim();
            let (table, cols) = match spec.find('(') {
                Some(i) => (spec[..i].trim().to_string(), spec[i..].trim().to_string()),
                None => (spec.to_string(), String::new()),
            };
            let mut rows: Vec<String> = Vec::new();
            for data in lines.by_ref() {
                let data = data.trim_end_matches(['\n', '\r']);
                if data == "\\." {
                    break;
                }
                let vals: Vec<String> = data.split('\t').map(|f| if f == "\\N" { "NULL".to_string() } else { d.str_lit(&copy_unescape(f)) }).collect();
                rows.push(format!("({})", vals.join(", ")));
            }
            for chunk in rows.chunks(200) {
                out.push_str(&format!("INSERT INTO {table}{} VALUES\n{};\n", if cols.is_empty() { String::new() } else { format!(" {cols}") }, chunk.join(",\n")));
            }
            continue;
        }
        if l.starts_with('\\') {
            continue;
        }
        inside = quote_after(l, inside);
        out.push_str(line);
    }
    out
}

/// Where a line of a script ends: outside a string, inside '...' or inside a $tag$...$tag$ body.
#[derive(Clone, PartialEq, Debug)]
enum Quote {
    None,
    Single,
    Dollar(String),
}

fn quote_after(line: &str, mut q: Quote) -> Quote {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match &q {
            Quote::Single => {
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        i += 1; // '' is a quote inside the string
                    } else {
                        q = Quote::None;
                    }
                }
                i += 1;
            }
            Quote::Dollar(tag) => {
                if b[i..].starts_with(tag.as_bytes()) {
                    i += tag.len();
                    q = Quote::None;
                } else {
                    i += 1;
                }
            }
            Quote::None => {
                if b[i] == b'-' && b.get(i + 1) == Some(&b'-') {
                    break; // a comment to the end of the line
                }
                if b[i] == b'\'' {
                    q = Quote::Single;
                    i += 1;
                } else if b[i] == b'$' {
                    // $$ or $tag$ (a tag is letters, digits and _): $1 is a parameter, not a quote
                    let end = b[i + 1..].iter().position(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).map(|n| i + 1 + n);
                    match end {
                        Some(e) if b[e] == b'$' && !b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) => {
                            q = Quote::Dollar(String::from_utf8_lossy(&b[i..=e]).into_owned());
                            i = e + 1;
                        }
                        _ => i += 1,
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    q
}

/// A field of COPY's text format: \t \n \\ and the like.
fn copy_unescape(f: &str) -> String {
    let mut out = String::with_capacity(f.len());
    let mut it = f.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('v') => out.push('\u{b}'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// The statements of a script for a connection: dump blocks expanded, split the way the engine splits.
pub fn script_statements(text: &str, d: &dyn Dialect) -> Vec<String> {
    let kind = d.kind();
    let text = if kind.family() == Kind::Postgres || text.contains("FROM stdin;") { expand_copy(text, d) } else { text.to_string() };
    split::split_sql(&text, kind.split_dialect(), kind == Kind::Mssql).into_iter().map(|p| p.sql).filter(|s| !split::strip_comments(s).trim().is_empty()).collect()
}

#[derive(Debug, Clone, Default)]
pub struct ScriptOpts {
    /// all or nothing: BEGIN before, ROLLBACK on an error (MySQL commits structure statements anyway)
    pub one_transaction: bool,
    /// go on after a failed statement (its error is listed)
    pub keep_going: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptResult {
    pub ran: usize,
    pub total: usize,
    /// (statement number, the statement, the error)
    pub failed: Vec<(usize, String, String)>,
    pub stopped: bool,
    pub rolled_back: bool,
}

/// Runs the statements of a script on a connection of its own. progress(done, total).
pub fn run_script(id: &str, db: Option<&str>, statements: &[String], opts: &ScriptOpts, cancel: &AtomicBool, progress: &mut dyn FnMut(usize, usize)) -> Res<ScriptResult> {
    let live = manager::live(id)?;
    if live.read_only() {
        return Err(SqlError::new(403, "Running a script is not possible: the connection is read-only."));
    }
    let d = live.dialect();
    let client = manager::temp(id, db)?;
    let mut r = ScriptResult { total: statements.len(), ..Default::default() };
    if opts.one_transaction {
        client.exec(d.begin(), &[])?;
    }
    for (i, sql) in statements.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            r.stopped = true;
            break;
        }
        match client.exec(sql, &[]) {
            Ok(_) => r.ran += 1,
            Err(e) => {
                r.failed.push((i + 1, sql.clone(), e.message));
                if !opts.keep_going || opts.one_transaction {
                    break;
                }
            }
        }
        if i % 20 == 0 || i + 1 == statements.len() {
            progress(i + 1, statements.len());
        }
    }
    if opts.one_transaction {
        if r.failed.is_empty() && !r.stopped {
            client.exec(d.commit(), &[])?;
        } else {
            let _ = client.exec(d.rollback(), &[]);
            r.rolled_back = true;
        }
    }
    client.close();
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_lines_inside_a_string_are_kept() {
        let d = crate::views::sql::sqlcore::dialect::dialect(Kind::Postgres);
        // psql's own commands go, between statements only
        let script = "\\connect shop\nINSERT INTO t VALUES ('a\n\\section{x}\nb');\n-- it's a comment\n\\set x 1\nSELECT $$ it's\n\\not a command\n$$;\n\\unrestrict abc\n";
        let out = expand_copy(script, d);
        assert_eq!(out, "INSERT INTO t VALUES ('a\n\\section{x}\nb');\n-- it's a comment\nSELECT $$ it's\n\\not a command\n$$;\n");
        assert_eq!(quote_after("SELECT 'it''s' , $1, $tag$ open", Quote::None), Quote::Dollar("$tag$".into()));
        assert_eq!(quote_after("done $tag$ 'x", Quote::Dollar("$tag$".into())), Quote::Single);
    }

    #[test]
    fn csv_parsing() {
        let mut p = CsvParser::new(',');
        let rows = p.push("a,b,c\r\n1,\"x, y\",\"he said \"\"hi\"\"\"\n2,,\"multi\nline\"\n");
        assert_eq!(rows, vec![vec!["a", "b", "c"], vec!["1", "x, y", "he said \"hi\""], vec!["2", "", "multi\nline"]]);
        assert!(p.end().is_empty());
        let mut q = CsvParser::new(';');
        assert!(q.push("x;y").is_empty());
        assert_eq!(q.end(), vec![vec!["x", "y"]]);
        assert_eq!(guess_delimiter("a;b;c\n1;2;3"), ';');
        assert_eq!(guess_delimiter("a\tb\n"), '\t');
        assert_eq!(csv_field("plain", ','), "plain");
        assert_eq!(csv_field("a,b", ','), "\"a,b\"");
        assert_eq!(csv_field(" lead", ','), "\" lead\"");
        assert_eq!(csv_field("", ','), "\"\"");
    }

    #[test]
    fn numbers_and_crc() {
        assert!(numeric("12") && numeric("-1.5") && numeric("2e10") && !numeric("1.") && !numeric("abc") && !numeric(""));
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn zip_is_well_formed() {
        let mut z = ZipWriter::new(Vec::new());
        z.start("a.txt").unwrap();
        z.write(b"hello").unwrap();
        let out = z.finish().unwrap();
        assert_eq!(&out[0..4], &[0x50, 0x4b, 0x03, 0x04]);
        let end = out.len() - 22;
        assert_eq!(&out[end..end + 4], &[0x50, 0x4b, 0x05, 0x06]);
    }

    #[test]
    fn sql_insert_batches_and_text_exports() {
        let d = dialect::dialect(Kind::Postgres);
        let cols = vec![Col { name: "id".into(), cat: Cat::Num, ..Default::default() }, Col { name: "name".into(), ..Default::default() }];
        let rows = vec![vec![Value::Int(1), Value::Text("a'b".into())], vec![Value::Int(2), Value::Null], vec![Value::Text("3".into()), Value::Text("c".into())]];
        assert_eq!(insert_sql(d, "t", &cols, &rows[..1], 1), "INSERT INTO t (\"id\", \"name\") VALUES (1, 'a''b');\n");
        assert_eq!(insert_sql(d, "t", &cols, &rows, 2), "INSERT INTO t (\"id\", \"name\") VALUES\n  (1, 'a''b'),\n  (2, NULL);\nINSERT INTO t (\"id\", \"name\") VALUES\n  (3, 'c');\n");
        let sql = export_text(d, &cols, &rows, &ExportOpts { format: "sql".into(), batch: 2, table: "x".into(), ..Default::default() }).unwrap();
        assert_eq!(sql.matches("INSERT INTO x").count(), 2);
        let md = export_text(d, &cols, &rows, &ExportOpts { format: "md".into(), null_text: "NULL".into(), ..Default::default() }).unwrap();
        assert_eq!(md.lines().nth(3), Some("| 2 | NULL |"));
        let jl = export_text(d, &cols, &rows, &ExportOpts { format: "jsonl".into(), ..Default::default() }).unwrap();
        assert_eq!(jl.lines().count(), 3);
        let j: serde_json::Value = serde_json::from_str(&export_text(d, &cols, &rows, &ExportOpts { format: "json".into(), ..Default::default() }).unwrap()).unwrap();
        assert_eq!(j[2]["id"], serde_json::json!(3.0));
        let h = export_text(d, &cols, &rows, &ExportOpts { format: "html".into(), title: "T".into(), ..Default::default() }).unwrap();
        assert!(h.contains("<td>a&#39;b</td>") && h.contains("3 rows"));
        let ms = dialect::dialect(Kind::Mssql);
        let many: Vec<Vec<Value>> = (0..1500).map(|i| vec![Value::Int(i), Value::Null]).collect();
        assert_eq!(insert_sql(ms, "t", &cols, &many, 5000).matches("INSERT").count(), if ms.kind() == Kind::Mssql { 2 } else { 1 });
    }

    #[test]
    fn sql_import_hints() {
        let t = |s: &str| Value::Text(s.into());
        assert_eq!(infer_hint(&[t("1"), t("22"), Value::Null, t("")]), Hint::Integer);
        assert_eq!(infer_hint(&[t("1"), t("2.5")]), Hint::Number);
        assert_eq!(infer_hint(&[t("007"), t("12")]), Hint::Text);
        assert_eq!(infer_hint(&[t("yes"), t("No")]), Hint::Bool);
        assert_eq!(infer_hint(&[t("2026-01-02"), t("2026-01-02 10:00:00")]), Hint::Date);
        assert_eq!(infer_hint(&[Value::Int(1), Value::Float(2.5)]), Hint::Number);
        assert_eq!(infer_hint(&[Value::Null]), Hint::Text);
        assert_eq!(convert(&t(" 12 "), Hint::Integer, true), Ok(Value::Int(12)));
        assert!(convert(&t("12x"), Hint::Integer, true).is_err());
        assert_eq!(convert(&t(""), Hint::Integer, true), Ok(Value::Null));
        assert_eq!(convert(&t(""), Hint::Text, false), Ok(Value::Text(String::new())));
        assert_eq!(convert(&t("1,5"), Hint::Number, true), Ok(Value::Text("1.5".into())));
        assert_eq!(convert(&t("Yes"), Hint::Bool, true), Ok(Value::Bool(true)));
        assert_eq!(convert(&t("2026-01-02T03:04:05Z"), Hint::Date, true), Ok(Value::Text("2026-01-02 03:04:05".into())));
        assert_eq!(convert(&Value::Float(3.0), Hint::Integer, true), Ok(Value::Int(3)));
        assert_eq!(Hint::Integer.sql_type(Kind::Sqlite), "INTEGER");
        assert_eq!(Hint::Number.sql_type(Kind::Cockroach), "DOUBLE PRECISION");
        assert_eq!(Hint::Text.sql_type(Kind::Mssql), "NVARCHAR(MAX)");
    }

    #[test]
    fn sql_dump_statements() {
        let pg = dialect::dialect(Kind::Postgres);
        let dump = "\\restrict abc\nSET x = 1;\nCOPY public.t (id, name) FROM stdin;\n1\tAnn\n2\t\\N\n3\ttab\\there\n\\.\nSELECT 1;\n";
        let st = script_statements(dump, pg);
        assert_eq!(st, vec!["SET x = 1", "INSERT INTO public.t (id, name) VALUES\n('1', 'Ann'),\n('2', NULL),\n('3', 'tab\there')", "SELECT 1"]);
        let my = dialect::dialect(Kind::Mysql);
        let st = script_statements("-- dump\nDELIMITER ;;\nCREATE TRIGGER x BEFORE INSERT ON t FOR EACH ROW BEGIN SET NEW.a = 1; END;;\nDELIMITER ;\nINSERT INTO t VALUES (1);\n/* only a comment */;\n", my);
        assert_eq!(st.len(), 2);
        assert!(st[0].starts_with("CREATE TRIGGER"));
    }
}

/// Against the shared test servers (NX_G_LIVE=1 cargo test sql_live -- --ignored): column filters as WHERE,
/// multi-column ORDER BY, imports (Excel, JSON, CSV with type hints, a new table), SQL scripts, exports read back.
/// Its tables are named g_* and dropped again.
#[cfg(test)]
mod live {
    use super::*;
    use crate::views::sql::sqlcore::filter::{self, Cond, Op};
    use crate::views::sql::sqlcore::{manager, records};

    fn run(kind: &str, host: &str, port: &str, user: &str, password: &str, db: &str, file: &str) {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-g-live-{kind}-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let input = records::ConnInput { kind: kind.into(), host: host.into(), port: port.into(), user: user.into(), database: db.into(), file: file.into(), name: format!("g-{kind}"), ..Default::default() };
        let rec = records::normalize(&input, None, &[]).unwrap();
        manager::connect(&rec, &manager::Opening { password: password.into(), ..Default::default() }).unwrap();
        let id = rec.id.clone();
        let live = manager::live(&id).unwrap();
        let d = live.dialect();
        let place = match d.kind().family() {
            Kind::Mysql => Ctx { db: Some(db.into()), ..Default::default() },
            Kind::Postgres => Ctx { db: Some(db.into()), schema: Some("public".into()), ..Default::default() },
            _ => Ctx::default(),
        };
        let c = manager::temp(&id, place.db.as_deref()).unwrap();
        let tables = ["g_items", "g_xl", "g_json", "g_csv", "g_dump"];
        for t in tables {
            let _ = c.exec(&format!("DROP TABLE IF EXISTS {}", d.q(t)), &[]);
        }
        c.exec("CREATE TABLE g_items (id INTEGER PRIMARY KEY, name VARCHAR(100), total NUMERIC(10,2), at DATE, paid BOOLEAN, note TEXT)", &[]).unwrap();
        let t = d.lit(&Value::Bool(true));
        let f = d.lit(&Value::Bool(false));
        c.exec(&format!("INSERT INTO g_items VALUES (1, 'Anna', 150.50, '2026-01-05', {t}, 'x 50% off'), (2, 'Bob', 20, '2026-01-20', {f}, NULL), (3, 'Hannah', 75, '2026-02-03', {t}, 'a_b'), (4, NULL, NULL, NULL, NULL, 'c'), (5, 'anders', 300, '2026-03-01', {f}, '50% here')"), &[]).unwrap();
        let items = Ctx { name: Some("g_items".into()), ..place.clone() };
        let all = manager::table_data(&id, &items, "", &[], 100, 0).unwrap();
        let cats: std::collections::HashMap<String, Cat> = all.columns.iter().map(|c| (c.name.clone(), c.cat)).collect();
        let cat_of = |c: &str| cats.get(c).copied().unwrap_or_default();
        let ids = |conds: Vec<Cond>, typed: &str, order: &[OrderBy]| -> Vec<i64> {
            let w = filter::combine(typed, &filter::to_sql(d, &conds, &cat_of).unwrap());
            let data = manager::table_data(&id, &items, &w, order, 100, 0).unwrap_or_else(|e| panic!("{kind}: {w}: {}", e.message));
            data.rows.iter().map(|r| num(&r[0])).collect()
        };
        let by_id = [OrderBy { column: "id".into(), desc: false }];
        let between = |col: &str, a: &str, b: &str| Cond { column: col.into(), op: Op::Between, a: a.into(), b: b.into() };
        assert_eq!(ids(vec![Cond::new("name", Op::Contains, "an")], "", &by_id), vec![1, 3, 5], "{kind} contains");
        assert_eq!(ids(vec![Cond::new("note", Op::Contains, "50%")], "", &by_id), vec![1, 5], "{kind} contains %");
        assert_eq!(ids(vec![Cond::new("note", Op::StartsWith, "x_")], "", &by_id), Vec::<i64>::new(), "{kind} _ is not a wildcard");
        assert_eq!(ids(vec![Cond::new("note", Op::EndsWith, "HERE")], "", &by_id), vec![5], "{kind} ends with");
        assert_eq!(ids(vec![Cond::new("total", Op::Gt, "50")], "", &by_id), vec![1, 3, 5], "{kind} >");
        assert_eq!(ids(vec![Cond::new("total", Op::Contains, "50")], "", &by_id), vec![1], "{kind} number as text");
        assert_eq!(ids(vec![between("total", "20", "100")], "", &by_id), vec![2, 3], "{kind} between");
        assert_eq!(ids(vec![between("at", "2026-01-01", "2026-01-31")], "", &by_id), vec![1, 2], "{kind} dates");
        assert_eq!(ids(vec![Cond::new("id", Op::In, "1, 3")], "", &by_id), vec![1, 3], "{kind} in");
        assert_eq!(ids(vec![Cond::new("name", Op::In, "'Bob', \"Anna\"")], "", &by_id), vec![1, 2], "{kind} in text");
        assert_eq!(ids(vec![Cond::new("name", Op::IsNull, "")], "", &by_id), vec![4], "{kind} null");
        assert_eq!(ids(vec![Cond::new("name", Op::Ne, "Bob")], "", &by_id), vec![1, 3, 4, 5], "{kind} ≠ keeps NULL");
        assert_eq!(ids(vec![Cond::new("paid", Op::Eq, "1")], "", &by_id), vec![1, 3], "{kind} bool");
        assert_eq!(ids(vec![Cond::new("total", Op::Gt, "50"), Cond::new("name", Op::Contains, "an")], "id <> 5", &by_id), vec![1, 3], "{kind} AND");
        let sort = [OrderBy { column: "paid".into(), desc: true }, OrderBy { column: "total".into(), desc: true }];
        assert_eq!(ids(vec![Cond::new("paid", Op::NotNull, "")], "", &sort), vec![1, 3, 5, 2], "{kind} two sort keys");
        // an Excel file into a new table
        let xcols = vec![Col { name: "code".into(), ..Default::default() }, Col { name: "qty".into(), cat: Cat::Num, ..Default::default() }, Col { name: "price".into(), cat: Cat::Num, ..Default::default() }, Col { name: "day".into(), ..Default::default() }];
        let xrows: Vec<Vec<Value>> = (1..=250).map(|i| vec![Value::Text(format!("c'{i}")), Value::Int(i), Value::Float(i as f64 / 4.0), Value::Text(format!("2026-01-{:02}", i % 28 + 1))]).collect();
        let xpath = dir.join("in.xlsx");
        let mut w = sheet::XlsxWriter::new(File::create(&xpath).unwrap(), &xcols).unwrap();
        w.write_rows(&xrows).unwrap();
        w.finish().unwrap();
        let s = sheet::read_sheet(&xpath, 0, true, None).unwrap();
        assert_eq!(s.rows.len(), 250);
        let hints: Vec<Hint> = (0..4).map(|i| infer_hint(s.rows.iter().map(|r| &r[i]))).collect();
        assert_eq!(hints, vec![Hint::Text, Hint::Integer, Hint::Number, Hint::Date]);
        let spec = TableInfo { name: "g_xl".into(), columns: s.columns.iter().zip(hints.iter()).map(|(n, h)| ColumnInfo { name: n.clone(), type_: h.sql_type(d.kind()).into(), nullable: true, ..Default::default() }).collect(), ..Default::default() };
        manager::alter_table(&id, &place, None, &spec, true).unwrap_or_else(|e| panic!("{kind} create: {}", e.message));
        let req = RowsImport { db: place.db.clone(), schema: place.schema.clone(), table: "g_xl".into(), mapping: (0..4).map(|i| (s.columns[i].clone(), i, hints[i])).collect(), empty_as_null: true, empty_first: false };
        assert_eq!(import_rows(&id, &req, &s.rows, &AtomicBool::new(false), &mut |_| {}).unwrap(), 250);
        let sum = c.exec("SELECT SUM(qty), MAX(code), COUNT(*) FROM g_xl", &[]).unwrap();
        assert_eq!((num(&sum.rows[0][0]), sum.rows[0][1].full_text(), num(&sum.rows[0][2])), (31375, "c'99".to_string(), 250), "{kind} xlsx import");
        // a bad value: nothing goes in
        let mut bad = s.rows.clone();
        bad[100][1] = Value::Text("many".into());
        let err = import_rows(&id, &req, &bad, &AtomicBool::new(false), &mut |_| {}).unwrap_err();
        assert!(err.message.contains("Row 101") && err.message.contains("Nothing was imported"), "{}", err.message);
        assert_eq!(num(&c.exec("SELECT COUNT(*) FROM g_xl", &[]).unwrap().rows[0][0]), 250);
        // JSON into a new table
        let j = sheet::parse_json(r#"[{"id": 1, "who": {"name": "Ann"}, "tags": ["a"]}, {"id": 2, "who": {"name": "Bo"}, "ok": true}]"#).unwrap();
        let spec = TableInfo { name: "g_json".into(), columns: j.columns.iter().enumerate().map(|(i, n)| ColumnInfo { name: n.clone(), type_: infer_hint(j.rows.iter().map(|r| &r[i])).sql_type(d.kind()).into(), nullable: true, ..Default::default() }).collect(), ..Default::default() };
        manager::alter_table(&id, &place, None, &spec, true).unwrap();
        let req = RowsImport { db: place.db.clone(), schema: place.schema.clone(), table: "g_json".into(), mapping: j.columns.iter().enumerate().map(|(i, n)| (n.clone(), i, Hint::Auto)).collect(), ..Default::default() };
        assert_eq!(import_rows(&id, &req, &j.rows, &AtomicBool::new(false), &mut |_| {}).unwrap(), 2);
        let back = c.exec(&format!("SELECT {} FROM g_json ORDER BY id", d.q("who.name")), &[]).unwrap();
        assert_eq!(back.rows[1][0].full_text(), "Bo");
        // CSV with hints into an integer column
        c.exec("CREATE TABLE g_csv (n INTEGER, label VARCHAR(20), f DOUBLE PRECISION)", &[]).ok();
        if c.exec("SELECT COUNT(*) FROM g_csv", &[]).is_err() {
            c.exec("CREATE TABLE g_csv (n INTEGER, label VARCHAR(20), f DOUBLE)", &[]).unwrap();
        }
        let cpath = dir.join("in.csv");
        crate::os::fs::write(&cpath, "n;label;f\n 7 ;seven;1,5\n8;;2.25\n").unwrap();
        let req = ImportReq { db: place.db.clone(), schema: place.schema.clone(), table: "g_csv".into(), delimiter: ';', header: true, mapping: vec![("n".into(), 0), ("label".into(), 1), ("f".into(), 2)], empty_as_null: true, empty_first: true, hints: vec![Hint::Integer, Hint::Text, Hint::Number] };
        assert_eq!(import_csv(&id, &cpath, &req, &mut |_| {}).unwrap(), 2);
        let r = c.exec("SELECT n, label, f FROM g_csv ORDER BY n", &[]).unwrap();
        assert_eq!((num(&r.rows[0][0]), r.rows[1][1].is_null(), r.rows[0][2].full_text()), (7, true, "1.5".to_string()), "{kind} csv");
        // a script, with a pg_dump COPY block on PostgreSQL
        let script = if d.kind().family() == Kind::Postgres {
            "CREATE TABLE g_dump (id int, name text);\nCOPY public.g_dump (id, name) FROM stdin;\n1\tAnn\n2\t\\N\n\\.\nINSERT INTO g_dump VALUES (3, 'semi;colon');\n".to_string()
        } else {
            "CREATE TABLE g_dump (id int, name varchar(20));\n-- a comment\nINSERT INTO g_dump VALUES (1, 'Ann'), (2, NULL);\nINSERT INTO g_dump VALUES (3, 'semi;colon');\n".to_string()
        };
        let st = script_statements(&script, d);
        assert_eq!(st.len(), 3, "{kind} {st:?}");
        let r = run_script(&id, place.db.as_deref(), &st, &ScriptOpts::default(), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!((r.ran, r.failed.len()), (3, 0), "{kind} {:?}", r.failed);
        assert_eq!(c.exec("SELECT name FROM g_dump WHERE id = 3", &[]).unwrap().rows[0][0].full_text(), "semi;colon");
        let bad = vec!["INSERT INTO g_dump VALUES (4, 'x')".to_string(), "INSERT INTO g_nope VALUES (1)".to_string(), "INSERT INTO g_dump VALUES (5, 'y')".to_string()];
        let r = run_script(&id, place.db.as_deref(), &bad, &ScriptOpts { keep_going: true, one_transaction: false }, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!((r.ran, r.failed.len()), (2, 1));
        let r = run_script(&id, place.db.as_deref(), &bad, &ScriptOpts { keep_going: false, one_transaction: true }, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert!(r.rolled_back && r.ran == 1);
        assert_eq!(num(&c.exec("SELECT COUNT(*) FROM g_dump", &[]).unwrap().rows[0][0]), 5, "{kind} rolled back");
        // exports read back
        let src = Source { table: Some(items.clone()), where_: filter::to_sql(d, &[Cond::new("total", Op::Gt, "50")], &cat_of).unwrap(), order_by: by_id.to_vec(), ..Default::default() };
        let out = dir.join("out.xlsx");
        assert_eq!(export(&id, place.db.as_deref(), &src, &ExportOpts { format: "xlsx".into(), ..Default::default() }, &out, &AtomicBool::new(false), &mut |_| {}).unwrap(), 3);
        let back = sheet::read_sheet(&out, 0, true, None).unwrap();
        assert_eq!(back.columns, vec!["id", "name", "total", "at", "paid", "note"]);
        assert_eq!(back.rows.len(), 3);
        assert_eq!(back.rows[2][1], Value::Text("anders".into()));
        for (format, check) in [("md", "| 1 | Anna |"), ("html", "<td>Hannah</td>"), ("jsonl", "\"name\":\"anders\""), ("sql", "INSERT INTO")] {
            let out = dir.join(format!("out.{format}"));
            export(&id, place.db.as_deref(), &src, &ExportOpts { format: format.into(), batch: 2, ..Default::default() }, &out, &AtomicBool::new(false), &mut |_| {}).unwrap();
            let text = crate::os::fs::read_to_string(&out).unwrap();
            assert!(text.contains(check), "{kind} {format}: {text}");
        }
        // the INSERTs run again into a copy of the table
        let sql = crate::os::fs::read_to_string(dir.join("out.sql")).unwrap();
        assert_eq!(sql.matches("INSERT INTO").count(), 2);
        c.exec("DELETE FROM g_items WHERE total > 50", &[]).unwrap();
        let r = run_script(&id, place.db.as_deref(), &script_statements(&sql, d), &ScriptOpts::default(), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert!(r.failed.is_empty(), "{kind} {:?}", r.failed);
        assert_eq!(num(&c.exec("SELECT COUNT(*) FROM g_items", &[]).unwrap().rows[0][0]), 5);
        for t in tables {
            c.exec(&format!("DROP TABLE IF EXISTS {}", d.q(t)), &[]).unwrap();
        }
        c.close();
        manager::disconnect(&id);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    fn num(v: &Value) -> i64 {
        match v {
            Value::Int(i) => *i,
            Value::Float(f) => *f as i64,
            other => other.full_text().parse::<f64>().map(|f| f as i64).unwrap_or(-1),
        }
    }

    #[test]
    #[ignore]
    fn sql_live_sqlite() {
        let file = format!("/tmp/nx-g-live-{}.db", std::process::id());
        run("sqlite", "", "", "", "", "", &file);
        let _ = crate::os::fs::remove_file(&file);
    }

    #[test]
    #[ignore]
    fn sql_live_postgres() {
        run("postgres", "127.0.0.1", "55432", "nx", "", "shop", "");
    }

    #[test]
    #[ignore]
    fn sql_live_mariadb() {
        run("mysql", "127.0.0.1", "53306", "nx", "nx", "shop", "");
    }
}
