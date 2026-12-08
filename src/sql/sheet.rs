//! Spreadsheet and text formats for import / export: xlsx / xls / ods read with calamine, an xlsx writer that
//! streams (inline strings in a stored zip), JSON (an array of objects, JSON lines, nested objects flattened to
//! dotted names), Markdown and HTML tables with their escaping. No database here: rows in, rows or text out.
use super::transfer::ZipWriter;
use super::{float_text, Cat, Col, Res, SqlError, Value};
use std::io::Write;
use std::path::Path;

/// A table read from a file: column names and rows of values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sheet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// Names of columns that are unique and never empty ("Column 3", "name_2").
pub fn clean_names(names: &[String], width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in 0..width {
        let base = names.get(i).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Column {}", i + 1));
        let mut name = base.clone();
        let mut n = 2;
        while out.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        out.push(name);
    }
    out
}

// ---------- xlsx / xls / ods ----------

/// The sheets of a workbook.
pub fn sheet_names(path: &Path) -> Res<Vec<String>> {
    use calamine::Reader;
    let wb = calamine::open_workbook_auto(path).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", path.display())))?;
    Ok(wb.sheet_names().to_vec())
}

fn two(n: u8) -> String {
    format!("{n:02}")
}

/// A cell of calamine as a value: dates become ISO text, errors their text, empty cells NULL.
pub fn cell_value(d: &calamine::Data) -> Value {
    use calamine::Data;
    match d {
        Data::Empty => Value::Null,
        Data::Int(i) => Value::Int(*i),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 9.0e15 {
                Value::Int(*f as i64)
            } else {
                Value::Float(*f)
            }
        }
        Data::Bool(b) => Value::Bool(*b),
        Data::String(s) => Value::Text(s.clone()),
        Data::DateTime(dt) => {
            if dt.is_duration() {
                let secs = (dt.as_f64() * 86400.0).round() as i64;
                return Value::Text(format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60));
            }
            let (y, mo, da, h, mi, s, ms) = dt.to_ymd_hms_milli();
            if h == 0 && mi == 0 && s == 0 && ms == 0 {
                Value::Text(format!("{y:04}-{}-{}", two(mo), two(da)))
            } else {
                Value::Text(format!("{y:04}-{}-{} {}:{}:{}", two(mo), two(da), two(h), two(mi), two(s)))
            }
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => Value::Text(s.replace('T', " ")),
        Data::Error(e) => Value::Text(format!("#{e:?}")),
    }
}

/// One sheet (by position) of a workbook. header: the first row has the names. max: at most that many rows.
pub fn read_sheet(path: &Path, sheet: usize, header: bool, max: Option<usize>) -> Res<Sheet> {
    use calamine::Reader;
    let mut wb = calamine::open_workbook_auto(path).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", path.display())))?;
    let range = wb.worksheet_range_at(sheet).ok_or_else(|| SqlError::bad("The workbook has no such sheet."))?.map_err(|e| SqlError::bad(format!("Cannot read the sheet: {e}")))?;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let width = range.width();
    for (i, r) in range.rows().enumerate() {
        if i == 0 && header {
            names = r.iter().map(|c| cell_value(c).full_text()).collect();
            continue;
        }
        let row: Vec<Value> = r.iter().map(cell_value).collect();
        if row.iter().all(|v| v.is_null()) {
            continue; // empty lines between blocks
        }
        rows.push(row);
        if max.is_some_and(|m| rows.len() >= m) {
            break;
        }
    }
    // a range starting right of column A: calamine gives the used range only
    Ok(Sheet { columns: clean_names(&names, width), rows })
}

// ---------- xlsx writer ----------

const XLSX_MAX_CELL: usize = 32_767;
pub const XLSX_MAX_ROWS: usize = 1_048_575;

const XLSX_PARTS: [(&str, &str); 5] = [
    ("[Content_Types].xml", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#),
    ("_rels/.rels", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
    ("xl/workbook.xml", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#),
    ("xl/_rels/workbook.xml.rels", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#),
    ("xl/styles.xml", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#),
];

/// Text for XML: the markup characters escaped, characters XML cannot hold dropped.
pub fn xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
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

fn plain(v: &Value) -> String {
    match v {
        Value::Bin { bytes, .. } => format!("0x{}", super::hex(bytes)),
        other => other.full_text(),
    }
}

/// An .xlsx file written row by row: one sheet "Data", the header in bold and frozen.
pub struct XlsxWriter<W: Write> {
    zip: ZipWriter<W>,
    cats: Vec<Cat>,
    pub rows: usize,
}

impl<W: Write> XlsxWriter<W> {
    pub fn new(out: W, columns: &[Col]) -> std::io::Result<XlsxWriter<W>> {
        let mut zip = ZipWriter::new(out);
        for (name, content) in XLSX_PARTS {
            zip.start(name)?;
            zip.write(content.as_bytes())?;
        }
        zip.start("xl/worksheets/sheet1.xml")?;
        zip.write(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><sheetData>"#)?;
        let head: String = columns.iter().map(|c| text_cell(&c.name, r#" s="1""#)).collect();
        zip.write(format!("<row>{head}</row>").as_bytes())?;
        Ok(XlsxWriter { zip, cats: columns.iter().map(|c| c.cat).collect(), rows: 0 })
    }

    /// Writes rows; false once the sheet is full (Excel's row limit), the rest is left out.
    pub fn write_rows(&mut self, rows: &[Vec<Value>]) -> std::io::Result<bool> {
        let mut s = String::new();
        for r in rows {
            if self.rows >= XLSX_MAX_ROWS {
                self.zip.write(s.as_bytes())?;
                return Ok(false);
            }
            self.rows += 1;
            s.push_str("<row>");
            for (i, v) in r.iter().enumerate() {
                match v {
                    Value::Null => s.push_str("<c/>"),
                    Value::Bool(b) => s.push_str(&format!(r#"<c t="b"><v>{}</v></c>"#, *b as u8)),
                    Value::Int(n) => s.push_str(&format!("<c><v>{n}</v></c>")),
                    Value::Float(f) if f.is_finite() => s.push_str(&format!("<c><v>{}</v></c>", float_text(*f))),
                    // numbers Excel can hold exactly; longer ones stay text so no digit is lost
                    Value::Text(t) if self.cats.get(i) == Some(&Cat::Num) && numeric(t) && t.replace(['-', '.'], "").len() <= 15 => s.push_str(&format!("<c><v>{t}</v></c>")),
                    other => s.push_str(&text_cell(&plain(other), "")),
                }
            }
            s.push_str("</row>");
        }
        self.zip.write(s.as_bytes())?;
        Ok(true)
    }

    pub fn finish(mut self) -> std::io::Result<W> {
        self.zip.write(b"</sheetData></worksheet>")?;
        self.zip.finish()
    }
}

fn text_cell(v: &str, style: &str) -> String {
    let t: String = v.chars().take(XLSX_MAX_CELL).collect();
    format!(r#"<c t="inlineStr"{style}><is><t xml:space="preserve">{}</t></is></c>"#, xml_text(&t))
}

// ---------- JSON ----------

/// A JSON value as a cell: strings and numbers as they are, nested arrays as their JSON text.
fn json_cell(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => Value::Int(i),
            None => n.as_f64().map(Value::Float).unwrap_or_else(|| Value::Text(n.to_string())),
        },
        serde_json::Value::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// Puts the fields of an object into `out` under dotted names ({"a": {"b": 1}} gives a.b = 1). Nested objects are
/// flattened down to `depth` levels, deeper ones and arrays stay JSON text.
fn flatten(prefix: &str, v: &serde_json::Value, depth: usize, out: &mut Vec<(String, Value)>) {
    match v {
        serde_json::Value::Object(map) if depth > 0 && !map.is_empty() => {
            for (k, x) in map {
                let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&name, x, depth - 1, out);
            }
        }
        other => out.push((if prefix.is_empty() { "value".into() } else { prefix.to_string() }, json_cell(other))),
    }
}

/// Rows from JSON text: an array of objects (or of arrays, or of plain values), JSON lines (one object per line),
/// one object holding an array of objects ({"data": [...]}), or a single object (one row). Columns come in the
/// order they first appear (the fields of one object in name order: serde_json sorts them).
pub fn parse_json(text: &str) -> Res<Sheet> {
    let text = text.trim_start_matches('\u{FEFF}').trim();
    let items: Vec<serde_json::Value> = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(a)) => a,
        Ok(serde_json::Value::Object(o)) => {
            // {"rows": [...]} or the like: the one array of objects inside
            let arrays: Vec<&Vec<serde_json::Value>> = o.values().filter_map(|v| v.as_array()).filter(|a| a.iter().all(|x| x.is_object()) && !a.is_empty()).collect();
            if arrays.len() == 1 && o.len() <= 3 {
                arrays[0].clone()
            } else {
                vec![serde_json::Value::Object(o)]
            }
        }
        Ok(other) => vec![other],
        Err(first) => {
            // JSON lines
            let mut items = Vec::new();
            for (i, line) in text.lines().enumerate() {
                let l = line.trim();
                if l.is_empty() {
                    continue;
                }
                match serde_json::from_str::<serde_json::Value>(l) {
                    Ok(v) => items.push(v),
                    Err(e) => return Err(SqlError::bad(if i == 0 { format!("This is not JSON: {first}") } else { format!("Line {}: not JSON: {e}", i + 1) })),
                }
            }
            items
        }
    };
    let mut columns: Vec<String> = Vec::new();
    let mut rows_named: Vec<Vec<(String, Value)>> = Vec::new();
    for item in &items {
        let mut fields = Vec::new();
        match item {
            serde_json::Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    fields.push((format!("Column {}", i + 1), json_cell(x)));
                }
            }
            other => flatten("", other, 3, &mut fields),
        }
        for (k, _) in &fields {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
        rows_named.push(fields);
    }
    let rows = rows_named
        .into_iter()
        .map(|fields| {
            let mut row = vec![Value::Null; columns.len()];
            for (k, v) in fields {
                if let Some(i) = columns.iter().position(|c| *c == k) {
                    row[i] = v;
                }
            }
            row
        })
        .collect();
    Ok(Sheet { columns, rows })
}

/// A value for a JSON export: numbers, booleans and NULL as JSON, binary as 0x hex, the rest strings.
pub fn json_value(v: &Value, cat: Cat) -> serde_json::Value {
    match v {
        Value::Bin { .. } => serde_json::Value::String(plain(v)),
        Value::Text(t) if cat == Cat::Num && numeric(t) && t.parse::<f64>().map(|f| float_text(f) == *t).unwrap_or(false) => t.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(serde_json::Value::Number).unwrap_or(serde_json::Value::String(t.clone())),
        Value::Text(t) if cat == Cat::Json => serde_json::from_str(t).unwrap_or_else(|_| serde_json::Value::String(t.clone())),
        other => other.to_json(),
    }
}

/// One row as a JSON object.
pub fn json_row(columns: &[Col], row: &[Value]) -> String {
    let mut obj = serde_json::Map::new();
    for (i, v) in row.iter().enumerate() {
        if let Some(c) = columns.get(i) {
            obj.insert(c.name.clone(), json_value(v, c.cat));
        }
    }
    serde_json::Value::Object(obj).to_string()
}

// ---------- Markdown ----------

/// A cell of a Markdown table: pipes and backslashes escaped, line breaks as <br>.
pub fn md_cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace("\r\n", "<br>").replace(['\n', '\r'], "<br>")
}

/// The head of a Markdown table: the names and the alignment line (numbers right-aligned).
pub fn md_head(columns: &[Col]) -> String {
    let names: Vec<String> = columns.iter().map(|c| md_cell(&c.name)).collect();
    let align: Vec<&str> = columns.iter().map(|c| if c.cat == Cat::Num { "---:" } else { "---" }).collect();
    format!("| {} |\n| {} |\n", names.join(" | "), align.join(" | "))
}

pub fn md_row(row: &[Value], null_text: &str) -> String {
    let cells: Vec<String> = row.iter().map(|v| if v.is_null() { md_cell(null_text) } else { md_cell(&plain(v)) }).collect();
    format!("| {} |\n", cells.join(" | "))
}

pub fn markdown(columns: &[Col], rows: &[Vec<Value>]) -> String {
    let mut s = md_head(columns);
    for r in rows {
        s.push_str(&md_row(r, ""));
    }
    s
}

// ---------- HTML ----------

pub fn html_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The start of an HTML document with a table (its header row); title: the page title.
pub fn html_head(title: &str, columns: &[Col]) -> String {
    let heads: String = columns.iter().map(|c| format!("<th>{}</th>", html_esc(&c.name))).collect();
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{t}</title>\n<style>\nbody{{font-family:system-ui,sans-serif;margin:16px;color:#1f2937;background:#fff}}\n@media (prefers-color-scheme: dark){{body{{color:#e5e7eb;background:#111827}}th{{background:#1f2937!important}}td,th{{border-color:#374151!important}}}}\ntable{{border-collapse:collapse;font-size:13px}}\nth,td{{border:1px solid #d1d5db;padding:4px 8px;text-align:left;vertical-align:top}}\nth{{background:#f3f4f6;position:sticky;top:0}}\ntd.num{{text-align:right;font-variant-numeric:tabular-nums}}\ntd.null{{color:#9ca3af;font-style:italic}}\n</style></head><body>\n<h3>{t}</h3>\n<table>\n<thead><tr>{heads}</tr></thead>\n<tbody>\n",
        t = html_esc(title)
    )
}

pub fn html_row(columns: &[Col], row: &[Value], null_text: &str) -> String {
    let mut s = String::from("<tr>");
    for (i, v) in row.iter().enumerate() {
        let num = columns.get(i).is_some_and(|c| c.cat == Cat::Num) || matches!(v, Value::Int(_) | Value::Float(_));
        if v.is_null() {
            s.push_str(&format!("<td class=\"null\">{}</td>", html_esc(if null_text.is_empty() { "NULL" } else { null_text })));
        } else {
            s.push_str(&format!("<td{}>{}</td>", if num { " class=\"num\"" } else { "" }, html_esc(&plain(v)).replace('\n', "<br>")));
        }
    }
    s.push_str("</tr>\n");
    s
}

pub fn html_tail(rows: u64) -> String {
    format!("</tbody>\n</table>\n<p style=\"color:#9ca3af;font-size:12px\">{rows} rows</p>\n</body></html>\n")
}

pub fn html(title: &str, columns: &[Col], rows: &[Vec<Value>]) -> String {
    let mut s = html_head(title, columns);
    for r in rows {
        s.push_str(&html_row(columns, r, ""));
    }
    s.push_str(&html_tail(rows.len() as u64));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str, cat: Cat) -> Col {
        Col { name: n.into(), cat, ..Default::default() }
    }

    #[test]
    fn sql_xlsx_round_trip() {
        let columns = vec![col("id", Cat::Num), col("name", Cat::Text), col("price", Cat::Num), col("ok", Cat::Bool), col("note", Cat::Text)];
        let rows = vec![
            vec![Value::Int(1), Value::Text("Ann & <Bob>".into()), Value::Text("12.50".into()), Value::Bool(true), Value::Null],
            vec![Value::Int(2), Value::Text("Zoë\nline".into()), Value::Float(3.25), Value::Bool(false), Value::Text("12345678901234567890".into())],
        ];
        let mut w = XlsxWriter::new(Vec::new(), &columns).unwrap();
        assert!(w.write_rows(&rows).unwrap());
        let bytes = w.finish().unwrap();
        let path = std::env::temp_dir().join(format!("nx-g-sheet-{}.xlsx", std::process::id()));
        crate::os::fs::write(&path, &bytes).unwrap();
        assert_eq!(sheet_names(&path).unwrap(), vec!["Data".to_string()]);
        let s = read_sheet(&path, 0, true, None).unwrap();
        let _ = crate::os::fs::remove_file(&path);
        assert_eq!(s.columns, vec!["id", "name", "price", "ok", "note"]);
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.rows[0][0], Value::Int(1));
        assert_eq!(s.rows[0][1], Value::Text("Ann & <Bob>".into()));
        assert_eq!(s.rows[0][2], Value::Float(12.5));
        assert_eq!(s.rows[0][3], Value::Bool(true));
        assert!(s.rows[0].get(4).is_none_or(|v| v.is_null()));
        assert_eq!(s.rows[1][1], Value::Text("Zoë\nline".into()));
        assert_eq!(s.rows[1][2], Value::Float(3.25));
        // too long for a double: kept as text
        assert_eq!(s.rows[1][4], Value::Text("12345678901234567890".into()));
    }

    #[test]
    fn sql_json_rows() {
        let s = parse_json(r#"[{"id": 1, "name": "a", "tags": [1, 2], "addr": {"city": "X", "geo": {"lat": 1.5}}}, {"id": 2, "extra": null, "ok": true}]"#).unwrap();
        // (serde_json keeps the keys of an object in name order)
        assert_eq!(s.columns, vec!["addr.city", "addr.geo.lat", "id", "name", "tags", "extra", "ok"]);
        assert_eq!(s.rows[0][4], Value::Text("[1,2]".into()));
        assert_eq!(s.rows[0][1], Value::Float(1.5));
        assert_eq!(s.rows[1][3], Value::Null);
        assert_eq!(s.rows[1][6], Value::Bool(true));
        let l = parse_json("{\"a\": 1}\n\n{\"a\": 2, \"b\": \"x\"}\n").unwrap();
        assert_eq!(l.columns, vec!["a", "b"]);
        assert_eq!(l.rows, vec![vec![Value::Int(1), Value::Null], vec![Value::Int(2), Value::Text("x".into())]]);
        let w = parse_json(r#"{"data": [{"x": 1}, {"x": 2}], "count": 2}"#).unwrap();
        assert_eq!(w.rows.len(), 2);
        let arr = parse_json("[[1, \"a\"], [2, \"b\"]]").unwrap();
        assert_eq!(arr.columns, vec!["Column 1", "Column 2"]);
        let one = parse_json("[1, 2]").unwrap();
        assert_eq!(one.columns, vec!["value"]);
        assert!(parse_json("{\"a\": 1}\nnope").is_err());
        assert_eq!(clean_names(&["a".into(), "".into(), "a".into()], 4), vec!["a", "Column 2", "a_2", "Column 4"]);
        let cols = vec![col("n", Cat::Num), col("j", Cat::Json)];
        let row: serde_json::Value = serde_json::from_str(&json_row(&cols, &[Value::Text("1.5".into()), Value::Text("{\"k\":1}".into())])).unwrap();
        assert_eq!(row, serde_json::json!({"n": 1.5, "j": {"k": 1}}));
    }

    #[test]
    fn sql_markdown_and_html() {
        let cols = vec![col("a|b", Cat::Text), col("n", Cat::Num)];
        let rows = vec![vec![Value::Text("x|y\\z\nw".into()), Value::Int(3)], vec![Value::Null, Value::Float(1.5)]];
        assert_eq!(markdown(&cols, &rows), "| a\\|b | n |\n| --- | ---: |\n| x\\|y\\\\z<br>w | 3 |\n|  | 1.5 |\n");
        let h = html("T <1>", &cols, &rows);
        assert!(h.contains("<title>T &lt;1&gt;</title>"));
        assert!(h.contains("<th>a|b</th><th>n</th>"));
        assert!(h.contains("<td>x|y\\z<br>w</td><td class=\"num\">3</td>"));
        assert!(h.contains("<td class=\"null\">NULL</td>"));
        assert_eq!(html_esc("<a href=\"x\">'&'</a>"), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
    }
}
