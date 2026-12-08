//! Tools of the SQL menu that sit beside the editor and the table tabs (legacy/public/js/sql-tools.js): the value
//! viewer, export (CSV, Excel, JSON, SQL, Markdown, HTML) and import (CSV, Excel, JSON with a column mapping and a
//! preview; SQL scripts and dumps), the plan viewer, and the tabs for sessions, users and privileges, and backups.
use super::grid::{Grid, Hooks};
use super::kit::{self, Step};
use super::Tab;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::transfer::{self, ExportOpts, ImportReq, Source};
use crate::views::sql::sqlcore::{manager, sheet, Col, ColumnInfo, Ctx, Kind, Plan, Sessions, TableInfo, UserInput, UsersList, Value};
use raven::*;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", crate::views::sql::sqlcore::records::uuid())
}

// ---------- value viewer ----------

fn hex_dump(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    for (i, chunk) in bytes.chunks(16).enumerate() {
        let hexes: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
        out.push(format!("{:08x}  {:<47}  {ascii}", i * 16, hexes.join(" ")));
    }
    out.join("\n")
}

/// Shows one value in full. can_set: the cell can be edited (text only). Returns the value to set.
pub fn view_value(value: &Value, col: &Col, can_set: bool) -> Option<Value> {
    let binary = matches!(value, Value::Bin { .. });
    let cut = matches!(value, Value::Cut { .. });
    let text = match value {
        Value::Bin { bytes, .. } => hex_dump(bytes),
        v => v.full_text(),
    };
    let size = match value {
        Value::Bin { bytes, size } => format!("{size} bytes{}", if *size > bytes.len() { format!(", the first {} shown", bytes.len()) } else { String::new() }),
        Value::Cut { text, size } => format!("{size} characters, the first {} shown", text.chars().count()),
        Value::Null => "NULL".into(),
        _ => format!("{} characters", text.chars().count()),
    };
    let json = if !binary && !value.is_null() && text.trim_start().starts_with(['{', '[']) { serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|j| serde_json::to_string_pretty(&j).ok()) } else { None };
    let editable = can_set && !binary && !cut;
    let body = format!(
        r#"<Label Class="muted" Text="{}"/>
<TextEditor Name="sqlv.text" Height="320" Wrap="true" ReadOnly="{}"/>
<HBox Spacing="6"><Button Text="Copy" OnClicked="sqlv.copy"/>{}<Checkbox Name="sqlv.wrap" Text="Wrap lines" Checked="true" Slot.VAlign="Center"/></HBox>"#,
        esc(&format!("{}{}{size}", col.type_, if col.type_.is_empty() { "" } else { " · " })),
        !editable,
        if json.is_some() { r#"<Button Text="Format JSON" OnClicked="sqlv.json"/>"# } else { "" }
    );
    let out: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let buttons: Vec<(&str, &str, &str)> = if editable { vec![("save", "Set value", "primary"), ("null", "Set NULL", "")] } else { vec![] };
    kit::dialog(
        if col.name.is_empty() { "Value" } else { &col.name },
        680,
        &body,
        &buttons,
        if editable { "Cancel" } else { "Close" },
        move |c| {
            let ed = find(c, "sqlv.text");
            unsafe { Rtext_editor_set_text(ed, cstr(&text).as_ptr()) };
            rt::on("sqlv.copy", move || {
                ui::clipboard_set(&ui::editor_text(ed));
                crate::views::toast("Copied");
            });
            let json = json.clone();
            rt::on("sqlv.json", move || {
                if let Some(j) = &json {
                    unsafe { Rtext_editor_set_text(ed, cstr(j).as_ptr()) };
                }
            });
            ui::on_check(find(c, "sqlv.wrap"), move |on| unsafe { Rtext_editor_set_word_wrap(ed, on as i32) });
        },
        move |button, c| {
            *o2.borrow_mut() = Some(if button == "null" { Value::Null } else { Value::Text(ui::editor_text(find(c, "sqlv.text"))) });
            Step::Close(1)
        },
    );
    out.take()
}

// ---------- export ----------

/// Export a query or a table to a file: CSV, Excel, JSON, JSON lines, SQL INSERT statements, Markdown or HTML.
pub fn export_dialog(conn_id: &str, db: Option<String>, source: Source, name: &str) {
    export_dialog_ex(conn_id, db, source, name, None);
}

/// Rows in hand (the selected rows of a grid) to a file. conn: whose quoting the SQL format uses.
pub fn export_rows_dialog(conn: Option<&str>, table: Option<Ctx>, columns: Vec<Col>, rows: Vec<Vec<Value>>, name: &str) {
    let source = Source { table, rows: Some(std::sync::Arc::new((columns, rows))), ..Default::default() };
    export_dialog_ex(conn.unwrap_or(""), None, source, name, None);
}

const BATCHES: [usize; 6] = [1, 10, 50, 100, 500, 1000];

/// The export dialog; selected: rows the user selected in the grid, offered beside the whole source.
pub fn export_dialog_ex(conn_id: &str, db: Option<String>, source: Source, name: &str, selected: Option<(Vec<Col>, Vec<Vec<Value>>)>) {
    let what = if let Some(rows) = &source.rows {
        format!("{} of the grid.", kit::plural(rows.1.len(), "row", "rows"))
    } else {
        match &source.table {
            Some(t) => format!("Table {}{}.", t.name_str(), if source.where_.trim().is_empty() { ", all rows" } else { ", the rows that match the filter" }),
            None => "All rows of the query (it runs again for the export, without the row limit).".into(),
        }
    };
    let table_hint = source.table.as_ref().map(|t| t.name_str().to_string()).unwrap_or_else(|| "table_name".into());
    let formats: Vec<&str> = transfer::FORMATS.iter().map(|f| f.1).collect();
    let batches: Vec<String> = BATCHES.iter().map(|b| if *b == 1 { "1 (one INSERT per row)".to_string() } else { format!("{b} rows per INSERT") }).collect();
    let pick = match &selected {
        Some((_, rows)) if !rows.is_empty() => kit::field("Rows", &kit::combo_xml("sqlx.which", &[&what, &format!("Only the {} selected in the grid", kit::plural(rows.len(), "row", "rows"))], 0, r#"Width="380""#)),
        _ => format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(&what)),
    };
    let body = format!(
        r#"{pick}
<WrapBox Spacing="10">{}</WrapBox>
<VBox Name="sqlx.csv" Spacing="6">
  <WrapBox Spacing="10">{}</WrapBox>
  <Checkbox Name="sqlx.header" Text="First line has the column names" Checked="true"/>
  <Checkbox Name="sqlx.bom" Text="Add a byte order mark (older Excel then reads UTF-8 right)"/>
</VBox>
<VBox Name="sqlx.nullbox" Spacing="6">{}</VBox>
<VBox Name="sqlx.sql" Spacing="6" Visibility="Collapsed"><WrapBox Spacing="10">{}{}</WrapBox><Label Class="muted" Wrap="true" Text="Several rows per INSERT load much faster; SQL Server takes at most 1000."/></VBox>
<VBox Name="sqlx.html" Spacing="6" Visibility="Collapsed">{}</VBox>"#,
        kit::field("Format", &kit::combo_xml("sqlx.format", &formats, 0, r#"Width="280""#)),
        kit::field("Delimiter", &kit::combo_xml("sqlx.delim", &["Comma ,", "Semicolon ;", "Tab", "Pipe"], 0, r#"Width="180""#)),
        kit::field("NULL is written as", r#"<TextInput Name="sqlx.null" Placeholder="(empty)" Width="180"/>"#),
        kit::field("Table name in the INSERT statements", &format!(r#"<TextInput Name="sqlx.table" Placeholder="{}" Width="240"/>"#, esc(&table_hint))),
        kit::field("Rows per statement", &kit::combo_xml("sqlx.batch", &batches.iter().map(|s| s.as_str()).collect::<Vec<_>>(), 0, r#"Width="200""#)),
        kit::field("Page title", &format!(r#"<TextInput Name="sqlx.title" Text="{}" Width="280"/>"#, esc(name))),
    );
    let (id, name) = (conn_id.to_string(), name.to_string());
    let selected = selected.map(std::sync::Arc::new);
    kit::dialog(
        "Export",
        500,
        &body,
        &[("go", "Export", "primary")],
        "Cancel",
        |c| {
            let sync = move |i: i32| {
                let f = transfer::FORMATS.get(i.max(0) as usize).map(|f| f.0).unwrap_or("csv");
                ui::visible(find(c, "sqlx.csv"), f == "csv");
                ui::visible(find(c, "sqlx.nullbox"), matches!(f, "csv" | "md" | "html"));
                ui::visible(find(c, "sqlx.sql"), f == "sql");
                ui::visible(find(c, "sqlx.html"), f == "html");
            };
            sync(0);
            kit::on_combo(find(c, "sqlx.format"), sync);
        },
        move |_, c| {
            let format = transfer::FORMATS[kit::combo(c, "sqlx.format").clamp(0, transfer::FORMATS.len() as i32 - 1) as usize].0;
            let opts = ExportOpts {
                format: format.into(),
                delimiter: [",", ";", "tab", "|"][kit::combo(c, "sqlx.delim").clamp(0, 3) as usize].into(),
                header: kit::checked(c, "sqlx.header"),
                null_text: kit::text_of(c, "sqlx.null"),
                bom: kit::checked(c, "sqlx.bom"),
                table: kit::text_of(c, "sqlx.table"),
                batch: BATCHES[kit::combo(c, "sqlx.batch").clamp(0, BATCHES.len() as i32 - 1) as usize],
                title: kit::text_of(c, "sqlx.title"),
            };
            let mut source = source.clone();
            if kit::combo(c, "sqlx.which") == 1 {
                if let Some(sel) = &selected {
                    source.rows = Some(std::sync::Arc::new((sel.0.clone(), sel.1.clone())));
                }
            }
            let file = transfer::file_name(&name, format);
            let home = crate::store::home().to_string_lossy().into_owned();
            let Some(path) = kit::save_file("Export to", &file, &home) else { return Step::Stay(None) };
            let (id, db) = (id.clone(), db.clone());
            let shown = path.clone();
            crate::views::toast(&format!("Exporting to {shown}"));
            kit::bg(
                move || transfer::export(&id, db.as_deref(), &source, &opts, std::path::Path::new(&path), &AtomicBool::new(false), &mut |_| {}),
                move |r| match r {
                    Ok(n) => crate::views::toast(&format!("Exported {} to {shown}", kit::plural(n as usize, "row", "rows"))),
                    Err(e) => crate::views::toast_error(&e.message),
                },
            );
            Step::Close(1)
        },
    );
}

// ---------- import: CSV, Excel, JSON, SQL scripts ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fmt {
    Csv,
    Xlsx,
    Json,
    Sql,
}

impl Fmt {
    fn of_path(p: &str) -> Fmt {
        let l = p.to_lowercase();
        if l.ends_with(".xlsx") || l.ends_with(".xlsm") || l.ends_with(".xls") || l.ends_with(".ods") {
            Fmt::Xlsx
        } else if l.ends_with(".json") || l.ends_with(".jsonl") || l.ends_with(".ndjson") {
            Fmt::Json
        } else if l.ends_with(".sql") || l.ends_with(".dump") {
            Fmt::Sql
        } else {
            Fmt::Csv
        }
    }
}

/// What the import dialog has read from the file.
#[derive(Default)]
struct Loaded {
    fmt: Option<Fmt>,
    path: String,
    /// the source columns and the rows: all of them for Excel and JSON, the first ones for CSV
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    csv: Option<transfer::Preview>,
    statements: Vec<String>,
    /// the mapping shown is for a new table
    new_table: bool,
}

/// A file's rows as a table in a grid (the preview).
fn preview_grid(grid: &Grid, columns: &[String], rows: &[Vec<Value>]) {
    let cols = columns.iter().map(|c| Col { name: c.clone(), ..Default::default() }).collect();
    grid.set_data(cols, rows.iter().take(50).cloned().collect(), None, false);
}

thread_local! {
    /// the import dialog that a script run reports to (its content), so that late progress goes nowhere
    static IMPORTING: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

/// Import a file into a table (or a new one): CSV, Excel (.xlsx / .xls / .ods), JSON (an array of objects or JSON
/// lines) with a preview and a mapping of its columns; or run a SQL script / dump on the connection.
/// columns: the table's columns (name, type); none and no table name: only a new table.
pub fn import_dialog(conn_id: &str, ctx: Ctx, columns: Vec<(String, String)>, on_done: impl Fn() + 'static) {
    import_dialog_with(conn_id, ctx, columns, None, on_done);
}

thread_local! {
    /// what the import dialog last said about a file it read (the self-test checks it)
    static LAST_READ: RefCell<Result<String, String>> = RefCell::new(Ok(String::new()));
}

/// The import dialog with a file already chosen (preset), read at once.
pub fn import_dialog_with(conn_id: &str, ctx: Ctx, columns: Vec<(String, String)>, preset: Option<String>, on_done: impl Fn() + 'static) {
    let table = ctx.name.clone().unwrap_or_default();
    let has_table = !table.is_empty() && !columns.is_empty();
    let targets: Vec<String> = if has_table { vec![format!("Table {table}"), "A new table".into()] } else { vec!["A new table".into()] };
    let body = format!(
        r#"<VBox Spacing="3"><Label Class="dim" Text="File (CSV, Excel, JSON, SQL script)"/><HBox Spacing="6"><TextInput Name="sqli.file" Placeholder="/home/me/data.xlsx" Slot.Fill="1"/><Button Text="Browse…" OnClicked="sqli.browse"/></HBox></VBox>
<WrapBox Spacing="10">{}<VBox Name="sqli.csvopts" Spacing="3"><Label Class="dim" Text="Delimiter"/>{}</VBox><VBox Name="sqli.sheetbox" Spacing="3" Visibility="Collapsed"><Label Class="dim" Text="Sheet"/><ComboBox Name="sqli.sheet" Items="-" Selected="0" Width="200"/></VBox><Checkbox Name="sqli.header" Text="First row has names" Checked="true" Slot.VAlign="Bottom"/></WrapBox>
<Label Name="sqli.info" Class="muted" Text="Choose a file to see what is in it." Wrap="true" Selectable="true"/>
<VBox Name="sqli.tablebox" Spacing="8" Visibility="Collapsed">
  <WrapBox Spacing="10">{}<VBox Name="sqli.newbox" Spacing="3"><Label Class="dim" Text="Name of the new table"/><TextInput Name="sqli.newname" Text="{}" Width="220"/></VBox></WrapBox>
  <Label Class="dim" Text="The first rows of the file"/>
  <Custom Name="sqli.preview" Height="170" Clip="true"/>
  <Label Class="dim" Text="Columns: what each column of the file goes into" Wrap="true"/>
  <VBox Name="sqli.map" Spacing="4"/>
  <Checkbox Name="sqli.null" Text="An empty value becomes NULL" Checked="true"/>
  <Checkbox Name="sqli.empty" Text="Delete every row of the table first"/>
  <Label Class="muted" Wrap="true" Text="Everything is imported in one transaction: if a row fails, nothing is imported."/>
</VBox>
<VBox Name="sqli.sqlbox" Spacing="6" Visibility="Collapsed">
  <TextEditor Name="sqli.script" Language="SQL" ReadOnly="true" Height="170" LineNumbers="false" Wrap="true"/>
  <Checkbox Name="sqli.onetx" Text="All or nothing (one transaction; MySQL still commits each structure statement)"/>
  <Checkbox Name="sqli.keepgoing" Text="Go on after a statement fails (the errors are listed)"/>
  <Label Name="sqli.progress" Class="muted" Text="" Wrap="true" Selectable="true"/>
  <TextEditor Name="sqli.errors" ReadOnly="true" Height="110" Wrap="true" Visibility="Collapsed"/>
</VBox>"#,
        kit::field("Format", &kit::combo_xml("sqli.fmt", &["Detect from the file name", "CSV", "Excel (.xlsx, .xls, .ods)", "JSON / JSON lines", "SQL script / dump"], 0, r#"Width="240""#)),
        kit::combo_xml("sqli.delim", &["Detect", "Comma ,", "Semicolon ;", "Tab", "Pipe"], 0, r#"Width="150""#),
        kit::field("Into", &kit::combo_xml("sqli.target", &targets.iter().map(|s| s.as_str()).collect::<Vec<_>>(), 0, r#"Width="220""#)),
        esc(&if has_table { format!("{table}_import") } else { "imported".to_string() }),
    );
    let loaded: Rc<RefCell<Loaded>> = Rc::new(RefCell::new(Loaded::default()));
    let grid_cell: Rc<RefCell<Option<Rc<Grid>>>> = Rc::new(RefCell::new(None));
    let kind = menu::meta(conn_id).map(|m| m.kind).unwrap_or(Kind::Postgres);
    let cancel = Arc::new(AtomicBool::new(false));
    let running = Rc::new(Cell::new(false));
    let (l1, g1, cols1) = (loaded.clone(), grid_cell.clone(), columns.clone());
    let setup = move |c: Rid| {
        *g1.borrow_mut() = Some(Grid::new(find(c, "sqli.preview"), Hooks::default()));
        IMPORTING.with(|i| i.set(c));
        let render_map = {
            let loaded = l1.clone();
            let cols = cols1.clone();
            Rc::new(move || {
                let mut l = loaded.borrow_mut();
                let new_table = !has_table || kit::combo(c, "sqli.target") == 1;
                l.new_table = new_table;
                ui::visible(find(c, "sqli.newbox"), new_table);
                ui::visible(find(c, "sqli.empty"), !new_table);
                let host = find(c, "sqli.map");
                ui::clear(host);
                let mut targets = vec!["(skip)".to_string()];
                targets.extend(cols.iter().map(|(n, t)| format!("{n}  {t}")));
                let lower: Vec<String> = cols.iter().map(|(n, _)| n.to_lowercase()).collect();
                let hints: Vec<&str> = transfer::Hint::ALL.iter().map(|h| h.label()).collect();
                let header = kit::checked(c, "sqli.header");
                let names = sheet::clean_names(&l.columns, l.columns.len());
                let mut x = String::new();
                for (i, src) in names.iter().enumerate() {
                    let sample: Vec<String> = l.rows.iter().take(3).map(|r| r.get(i).map(|v| if v.is_null() { "∅".into() } else { kit::one_line(&v.full_text(), 24) }).unwrap_or_default()).collect();
                    let target = if new_table {
                        format!(r#"<Checkbox Name="sqli.k{i}" Text="" Checked="true" Tooltip="Import this column" Slot.VAlign="Center"/><TextInput Name="sqli.n{i}" Text="{}" Width="170"/>"#, esc(&src.replace(['.', ' '], "_")))
                    } else {
                        let guess = lower.iter().position(|n| *n == src.to_lowercase()).map(|g| g + 1).unwrap_or(if !header && i < cols.len() { i + 1 } else { 0 });
                        kit::combo_xml(&format!("sqli.t{i}"), &targets.iter().map(|s| s.as_str()).collect::<Vec<_>>(), guess, r#"Width="200""#)
                    };
                    let hint = if new_table { transfer::infer_hint(l.rows.iter().take(500).filter_map(|r| r.get(i))) } else { transfer::Hint::Auto };
                    let hi = transfer::Hint::ALL.iter().position(|h| *h == hint).unwrap_or(0);
                    x.push_str(&format!(
                        r#"<Border Class="card" Padding="4"><WrapBox Spacing="8"><Label Class="mono" Text="{}" Width="150" Slot.VAlign="Center"/><Label Class="dim" Text="→" Slot.VAlign="Center"/>{target}{}<Label Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox></Border>"#,
                        esc(&kit::one_line(src, 30)),
                        kit::combo_xml(&format!("sqli.h{i}"), &hints, hi, r#"Width="120" Tooltip="What the values are""#),
                        esc(&sample.join("  ·  "))
                    ));
                }
                ui::add_xml(host, &format!(r#"<VBox Spacing="4">{x}</VBox>"#));
            })
        };
        let load = {
            let loaded = l1.clone();
            let grid = g1.clone();
            let render_map = render_map.clone();
            Rc::new(move || {
                let path = kit::text_of(c, "sqli.file").trim().to_string();
                if path.is_empty() {
                    return;
                }
                let fmt = match kit::combo(c, "sqli.fmt") {
                    1 => Fmt::Csv,
                    2 => Fmt::Xlsx,
                    3 => Fmt::Json,
                    4 => Fmt::Sql,
                    _ => Fmt::of_path(&path),
                };
                ui::visible(find(c, "sqli.csvopts"), fmt == Fmt::Csv);
                ui::visible(find(c, "sqli.sheetbox"), fmt == Fmt::Xlsx);
                ui::visible(find(c, "sqli.header"), matches!(fmt, Fmt::Csv | Fmt::Xlsx));
                let header = kit::checked(c, "sqli.header");
                let p = std::path::Path::new(&path);
                let mut l = Loaded { fmt: Some(fmt), path: path.clone(), ..Default::default() };
                let result: Result<String, String> = (|| match fmt {
                    Fmt::Csv => {
                        let delim = match kit::combo(c, "sqli.delim") {
                            1 => Some(','),
                            2 => Some(';'),
                            3 => Some('\t'),
                            4 => Some('|'),
                            _ => None,
                        };
                        let pv = transfer::preview(p, delim, header).map_err(|e| e.message)?;
                        l.columns = pv.columns.clone();
                        l.rows = pv.rows.iter().map(|r| r.iter().map(|v| Value::Text(v.clone())).collect()).collect();
                        let info = format!("{} · {} · {}{} {}", pv.name, kit::bytes(pv.size), if pv.partial { "more than " } else { "" }, pv.rows.len(), if pv.partial { "rows in the first part of the file" } else { "rows read for this preview" });
                        l.csv = Some(pv);
                        Ok(info)
                    }
                    Fmt::Xlsx => {
                        let names = sheet::sheet_names(p).map_err(|e| e.message)?;
                        let combo = find(c, "sqli.sheet");
                        let current = unsafe { Rcombo_box_get_selected(combo) }.max(0) as usize;
                        let pick = if current < names.len() && unsafe { Rcombo_box_get_item_count(combo) } as usize == names.len() { current } else { 0 };
                        kit::fill_combo(combo, &names, pick as i32);
                        let s = sheet::read_sheet(p, pick, header, None).map_err(|e| e.message)?;
                        l.columns = s.columns;
                        l.rows = s.rows;
                        Ok(format!("Sheet {} of {}: {} and {}", names.get(pick).cloned().unwrap_or_default(), names.len(), kit::plural(l.rows.len(), "row", "rows"), kit::plural(l.columns.len(), "column", "columns")))
                    }
                    Fmt::Json => {
                        let text = crate::os::fs::read_to_string(p).map_err(|e| format!("Cannot read {path}: {e}"))?;
                        let s = sheet::parse_json(&text).map_err(|e| e.message)?;
                        l.columns = s.columns;
                        l.rows = s.rows;
                        Ok(format!("{} and {} (nested objects become a.b columns)", kit::plural(l.rows.len(), "row", "rows"), kit::plural(l.columns.len(), "column", "columns")))
                    }
                    Fmt::Sql => {
                        let text = crate::os::fs::read_to_string(p).map_err(|e| format!("Cannot read {path}: {e}"))?;
                        let d = crate::views::sql::sqlcore::dialect::dialect(kind);
                        l.statements = transfer::script_statements(&text, d);
                        let shown: String = l.statements.iter().take(30).map(|s| format!("{};\n", kit::one_line(s, 300))).collect();
                        unsafe { Rtext_editor_set_text(find(c, "sqli.script"), cstr(&format!("{shown}{}", if l.statements.len() > 30 { format!("-- … and {} more\n", l.statements.len() - 30) } else { String::new() })).as_ptr()) };
                        Ok(format!("{} · {} to run on this connection", kit::bytes(text.len() as u64), kit::plural(l.statements.len(), "statement", "statements")))
                    }
                })();
                match result {
                    Ok(info) => {
                        ui::set_attr(find(c, "sqli.info"), "Class", "muted");
                        ui::set_text(find(c, "sqli.info"), &info);
                        ui::visible(find(c, "sqli.tablebox"), fmt != Fmt::Sql);
                        ui::visible(find(c, "sqli.sqlbox"), fmt == Fmt::Sql);
                        if fmt != Fmt::Sql {
                            if let Some(g) = grid.borrow().as_ref() {
                                preview_grid(g, &sheet::clean_names(&l.columns, l.columns.len()), &l.rows);
                            }
                        }
                        LAST_READ.with(|r| *r.borrow_mut() = Ok(info.clone()));
                        *loaded.borrow_mut() = l;
                        if fmt != Fmt::Sql {
                            render_map();
                        }
                    }
                    Err(e) => {
                        ui::set_attr(find(c, "sqli.info"), "Class", "bad");
                        ui::set_text(find(c, "sqli.info"), &e);
                        LAST_READ.with(|r| *r.borrow_mut() = Err(e.clone()));
                        ui::visible(find(c, "sqli.tablebox"), false);
                        ui::visible(find(c, "sqli.sqlbox"), false);
                        *loaded.borrow_mut() = Loaded::default();
                    }
                }
            })
        };
        let l1 = load.clone();
        rt::on("sqli.browse", move || {
            if let Some(f) = kit::open_file("File to import") {
                kit::set_text_of(c, "sqli.file", &f);
                l1();
            }
        });
        let l2 = load.clone();
        ui::on_text_committed(find(c, "sqli.file"), move |_| l2());
        for name in ["sqli.fmt", "sqli.delim", "sqli.sheet"] {
            let l = load.clone();
            kit::on_combo(find(c, name), move |_| l());
        }
        let l4 = load.clone();
        ui::on_check(find(c, "sqli.header"), move |_| l4());
        let r2 = render_map.clone();
        kit::on_combo(find(c, "sqli.target"), move |_| r2());
        ui::visible(find(c, "sqli.newbox"), !has_table);
        if let Some(f) = &preset {
            kit::set_text_of(c, "sqli.file", f);
            load();
        }
    };
    let (id, done) = (conn_id.to_string(), Rc::new(on_done));
    let result = Rc::new(RefCell::new(String::new()));
    let res2 = result.clone();
    let (cancel2, running2) = (cancel.clone(), running.clone());
    let done2 = done.clone();
    let title = if table.is_empty() { "Import".to_string() } else { format!("Import into {table}") };
    let r = kit::dialog(&title, 700, &body, &[("go", "Import", "primary"), ("stop", "Stop", "")], "Close", setup, move |button, c| {
        if button == "stop" {
            cancel2.store(true, Ordering::SeqCst);
            return Step::Stay(None);
        }
        if running2.get() {
            return Step::Stay(Some("The script is still running (Stop ends it).".into()));
        }
        let l = loaded.borrow();
        let Some(fmt) = l.fmt else { return Step::Stay(Some("Choose a file first.".into())) };
        if fmt == Fmt::Sql {
            if l.statements.is_empty() {
                return Step::Stay(Some("The file has no statements.".into()));
            }
            if !kit::confirm_action("Run the script", &format!("Run {} on this connection?", kit::plural(l.statements.len(), "statement", "statements")), "Run", true) {
                return Step::Stay(None);
            }
            let opts = transfer::ScriptOpts { one_transaction: kit::checked(c, "sqli.onetx"), keep_going: kit::checked(c, "sqli.keepgoing") };
            let statements = l.statements.clone();
            let (id2, db, cancel3) = (id.clone(), ctx.db.clone(), cancel2.clone());
            cancel3.store(false, Ordering::SeqCst);
            running2.set(true);
            ui::set_text(find(c, "sqli.progress"), "Running…");
            ui::visible(find(c, "sqli.errors"), false);
            let (running3, done3) = (running2.clone(), done2.clone());
            kit::bg(
                move || {
                    transfer::run_script(&id2, db.as_deref(), &statements, &opts, &cancel3, &mut |n, total| {
                        rt::post(move || {
                            if IMPORTING.with(|i| i.get()) == c {
                                ui::set_text(find(c, "sqli.progress"), &format!("{n} of {total} statements…"));
                            }
                        })
                    })
                },
                move |r| {
                    running3.set(false);
                    let open = IMPORTING.with(|i| i.get()) == c;
                    match r {
                        Ok(res) => {
                            let text = format!(
                                "{} of {} statements ran{}{}{}.",
                                res.ran,
                                res.total,
                                if res.failed.is_empty() { String::new() } else { format!(", {} failed", res.failed.len()) },
                                if res.stopped { ", stopped" } else { "" },
                                if res.rolled_back { ", everything was rolled back" } else { "" }
                            );
                            done3();
                            if open {
                                ui::set_text(find(c, "sqli.progress"), &text);
                                if !res.failed.is_empty() {
                                    let errs: String = res.failed.iter().map(|(n, sql, e)| format!("-- statement {n}: {e}\n{};\n\n", kit::one_line(sql, 400))).collect();
                                    let ed = find(c, "sqli.errors");
                                    unsafe { Rtext_editor_set_text(ed, cstr(&errs).as_ptr()) };
                                    ui::visible(ed, true);
                                }
                            } else {
                                crate::views::toast(&text);
                            }
                        }
                        Err(e) => {
                            if open {
                                ui::set_text(find(c, "sqli.progress"), &e.message);
                            } else {
                                crate::views::toast_error(&e.message);
                            }
                        }
                    }
                },
            );
            return Step::Stay(None);
        }
        // the mapping
        let empty_as_null = kit::checked(c, "sqli.null");
        let mut mapping: Vec<(String, usize, transfer::Hint)> = Vec::new();
        for i in 0..l.columns.len() {
            let hint = transfer::Hint::ALL[kit::combo(c, &format!("sqli.h{i}")).clamp(0, 5) as usize];
            if l.new_table {
                let name = kit::text_of(c, &format!("sqli.n{i}")).trim().to_string();
                if kit::checked(c, &format!("sqli.k{i}")) && !name.is_empty() {
                    mapping.push((name, i, hint));
                }
            } else {
                let sel = kit::combo(c, &format!("sqli.t{i}"));
                if sel > 0 {
                    if let Some((name, _)) = columns.get(sel as usize - 1) {
                        mapping.push((name.clone(), i, hint));
                    }
                }
            }
        }
        if mapping.is_empty() {
            return Step::Stay(Some("Map at least one column of the file.".into()));
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(dup) = mapping.iter().find(|m| !seen.insert(m.0.to_lowercase())) {
            return Step::Stay(Some(format!("Two columns of the file go into {}.", dup.0)));
        }
        // a new table first
        let mut target = ctx.clone();
        let mut created = false;
        if l.new_table {
            let name = kit::text_of(c, "sqli.newname").trim().to_string();
            if name.is_empty() {
                return Step::Stay(Some("Name the new table.".into()));
            }
            let spec = TableInfo {
                name: name.clone(),
                columns: mapping.iter().map(|(n, i, h)| {
                    let hint = if *h == transfer::Hint::Auto { transfer::infer_hint(l.rows.iter().take(1000).filter_map(|r| r.get(*i))) } else { *h };
                    ColumnInfo { name: n.clone(), type_: hint.sql_type(kind).to_string(), nullable: true, ..Default::default() }
                }).collect(),
                ..Default::default()
            };
            let place = Ctx { db: ctx.db.clone(), schema: ctx.schema.clone(), ..Default::default() };
            let (c1, p1, s1) = (id.clone(), place.clone(), spec.clone());
            let statements = match kit::wait(move || manager::alter_table(&c1, &p1, None, &s1, false)) {
                Ok((st, _)) => st,
                Err(e) => return Step::Stay(Some(e.message)),
            };
            if !kit::confirm_statements("Create the table", "The import first creates the table:", &statements, "Create and import", false, "") {
                return Step::Stay(None);
            }
            let (c2, p2) = (id.clone(), place.clone());
            match kit::wait(move || manager::alter_table(&c2, &p2, None, &spec, true)) {
                Ok((_, n)) => {
                    target = Ctx { name: Some(n), ..place };
                    created = true;
                    menu::structure_changed(&id);
                }
                Err(e) => return Step::Stay(Some(e.message)),
            }
        }
        ui::set_text(find(c, "sqli.info"), "Importing…");
        let id2 = id.clone();
        let outcome = if fmt == Fmt::Csv {
            let Some(pv) = l.csv.clone() else { return Step::Stay(Some("Choose a file first.".into())) };
            let req = ImportReq {
                db: target.db.clone(),
                schema: target.schema.clone(),
                table: target.name_str().to_string(),
                delimiter: pv.delimiter,
                header: kit::checked(c, "sqli.header"),
                mapping: mapping.iter().map(|(n, i, _)| (n.clone(), *i)).collect(),
                hints: mapping.iter().map(|m| m.2).collect(),
                empty_as_null,
                empty_first: !l.new_table && kit::checked(c, "sqli.empty"),
            };
            let path = l.path.clone();
            kit::wait(move || transfer::import_csv(&id2, std::path::Path::new(&path), &req, &mut |_| {}))
        } else {
            let req = transfer::RowsImport { db: target.db.clone(), schema: target.schema.clone(), table: target.name_str().to_string(), mapping, empty_as_null, empty_first: !l.new_table && kit::checked(c, "sqli.empty") };
            let rows = l.rows.clone();
            kit::wait(move || transfer::import_rows(&id2, &req, &rows, &AtomicBool::new(false), &mut |_| {}))
        };
        match outcome {
            Ok(n) => {
                *res2.borrow_mut() = format!("Imported {} into {}", kit::plural(n as usize, "row", "rows"), target.name_str());
                Step::Close(1)
            }
            Err(e) => {
                if created {
                    // the new table goes again: nothing was imported into it
                    let (c3, t3) = (id.clone(), target.clone());
                    let _ = kit::wait(move || manager::object_action(&c3, "drop", "table", &t3, true));
                    menu::structure_changed(&id);
                }
                Step::Stay(Some(e.message))
            }
        }
    });
    IMPORTING.with(|i| i.set(R_INVALID_ID));
    cancel.store(true, Ordering::SeqCst);
    if r == 1 {
        crate::views::toast(&result.borrow());
        done();
    }
}

// ---------- plan viewer ----------

/// A plan as grid rows: the first cell indented by its depth.
pub fn plan_data(plan: &Plan) -> (Vec<Col>, Vec<Vec<Value>>) {
    let columns = plan.columns.iter().map(|c| Col { name: c.clone(), ..Default::default() }).collect();
    let rows = plan
        .rows
        .iter()
        .map(|r| {
            r.cells
                .iter()
                .enumerate()
                .map(|(i, v)| if i == 0 && r.depth > 0 { Value::Text(format!("{}└ {v}", "   ".repeat(r.depth - 1))) } else { Value::Text(v.clone()) })
                .collect()
        })
        .collect();
    (columns, rows)
}

pub fn plan_note(plan: &Plan) -> String {
    format!(
        "{}{}.{}",
        if plan.analyzed { "Measured: the statement was run" } else { "Estimated: the statement was not run" },
        if plan.rolled_back { ", and what it changed was rolled back" } else { "" },
        if !plan.text.is_empty() && plan.columns.len() > 1 { format!(" {}", plan.text) } else { String::new() }
    )
}

// ---------- a base for the tool tabs ----------

fn offline_xml(conn: &str, action: &str) -> String {
    let name = menu::conn(conn).map(|c| c.name).unwrap_or_else(|| "This connection".into());
    format!(r#"<VBox Spacing="8" Slot.HAlign="Center" Slot.VAlign="Center"><Label Text="{}" TextSize="15" Slot.HAlign="Center"/><Label Class="muted" Text="Not connected." Slot.HAlign="Center"/><Button Text="Connect" Style="Primary" OnClicked="{action}" Slot.HAlign="Center"/></VBox>"#, esc(&name))
}

fn grid_xml(name: &str) -> String {
    format!(r#"<Custom Name="{name}" Clip="true" Slot.Fill="1"/>"#)
}

fn cell_text(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "yes".into() } else { String::new() },
        Value::Null => String::new(),
        v => v.full_text(),
    }
}

// ---------- sessions ----------

thread_local! {
    static SESSIONS: RefCell<HashMap<String, Rc<SessionsTab>>> = RefCell::new(HashMap::new());
    static USERS: RefCell<HashMap<String, Rc<UsersTab>>> = RefCell::new(HashMap::new());
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    rt::on_arg("sqls.refresh", |id, _| {
        if let Some(t) = SESSIONS.with(|m| m.borrow().get(id).cloned()) {
            t.refresh(false);
        }
    });
    rt::on_arg("sqls.connect", |id, _| {
        if let Some(t) = SESSIONS.with(|m| m.borrow().get(id).cloned()) {
            if menu::connect(&t.conn) {
                t.refresh(false);
            }
        }
    });
    rt::on_arg("sqls.cancel", |id, _| {
        if let Some(t) = SESSIONS.with(|m| m.borrow().get(id).cloned()) {
            t.kill(true);
        }
    });
    rt::on_arg("sqls.kill", |id, _| {
        if let Some(t) = SESSIONS.with(|m| m.borrow().get(id).cloned()) {
            t.kill(false);
        }
    });
    rt::on_arg("sqlu.refresh", |id, _| {
        if let Some(t) = USERS.with(|m| m.borrow().get(id).cloned()) {
            t.refresh();
        }
    });
    rt::on_arg("sqlu.connect", |id, _| {
        if let Some(t) = USERS.with(|m| m.borrow().get(id).cloned()) {
            if menu::connect(&t.conn) {
                t.refresh();
            }
        }
    });
    rt::on_arg("sqlu.new", |id, _| {
        if let Some(t) = USERS.with(|m| m.borrow().get(id).cloned()) {
            t.create();
        }
    });
    for act in ["grants", "password", "drop"] {
        rt::on_arg(&format!("sqlu.{act}"), move |id, _| {
            if let Some(t) = USERS.with(|m| m.borrow().get(id).cloned()) {
                match t.selected() {
                    Some(user) => match act {
                        "grants" => t.grants(&user),
                        "password" => t.password(&user),
                        _ => t.drop_user(&user),
                    },
                    None => crate::views::toast("Pick a row first"),
                }
            }
        });
    }
}

pub struct SessionsTab {
    id: String,
    conn: String,
    root: Rid,
    grid: RefCell<Option<Rc<Grid>>>,
    data: RefCell<Option<Sessions>>,
    auto: Cell<bool>,
    timer: Cell<Rid>,
    visible: Cell<bool>,
}

impl SessionsTab {
    pub fn new(conn: &str) -> Rc<SessionsTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        let t = Rc::new(SessionsTab { id: new_id("sessions"), conn: conn.into(), root, grid: RefCell::new(None), data: RefCell::new(None), auto: Cell::new(false), timer: Cell::new(R_INVALID_ID), visible: Cell::new(false) });
        SESSIONS.with(|m| m.borrow_mut().insert(t.id.clone(), t.clone()));
        t
    }

    fn build(&self) {
        ui::clear(self.root);
        let id = &self.id;
        let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
        ui::add_xml(
            self.root,
            &format!(
                r#"<VBox Spacing="6" Slot.Fill="1" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="{}" TextSize="15"/><Label Name="sqls.count" Class="muted" Text="" Slot.VAlign="Center"/>
    <Checkbox Name="sqls.auto" Text="Refresh every 5 s"/><Button Text="Refresh" OnClicked="sqls.refresh:{id}"/>
    <Button Name="sqls.cancelbtn" Text="Cancel query" Tooltip="Stop the statement the selected session is running" OnClicked="sqls.cancel:{id}"/>
    <Button Text="Kill" Class="danger" Tooltip="End the selected session" OnClicked="sqls.kill:{id}"/></WrapBox>
  {}
</VBox>"#,
                esc(&name),
                grid_xml("sqls.grid")
            ),
        );
        let grid = Grid::new(find(self.root, "sqls.grid"), Hooks::default());
        grid.set_empty_text("\u{f110}  Loading…");
        *self.grid.borrow_mut() = Some(grid);
        let tid = self.id.clone();
        ui::on_check(find(self.root, "sqls.auto"), move |on| {
            if let Some(t) = SESSIONS.with(|m| m.borrow().get(&tid).cloned()) {
                t.auto.set(on);
                t.timer_on(on);
            }
        });
    }

    fn timer_on(&self, on: bool) {
        let old = self.timer.replace(R_INVALID_ID);
        if old != R_INVALID_ID {
            crate::rt::cancel(old);
        }
        if on && self.visible.get() {
            let tid = self.id.clone();
            self.timer.set(rt::every(5.0, move || {
                SESSIONS.with(|m| m.borrow().get(&tid).cloned()).map(|t| {
                    t.refresh(true);
                    true
                }) == Some(true)
            }));
        }
    }

    fn refresh(&self, quiet: bool) {
        if !menu::is_connected(&self.conn) {
            ui::clear(self.root);
            *self.grid.borrow_mut() = None;
            ui::add_xml(self.root, &offline_xml(&self.conn, &format!("sqls.connect:{}", self.id)));
            return;
        }
        if self.grid.borrow().is_none() {
            self.build();
        }
        let (conn, tid) = (self.conn.clone(), self.id.clone());
        kit::bg(
            move || manager::sessions(&conn),
            move |r| {
                let Some(t) = SESSIONS.with(|m| m.borrow().get(&tid).cloned()) else { return };
                match r {
                    Ok(s) => t.show_data(s),
                    Err(e) => {
                        if !quiet {
                            if let Some(g) = t.grid.borrow().as_ref() {
                                g.set_data(Vec::new(), Vec::new(), None, false);
                                g.set_empty_text(&e.message);
                            }
                        }
                    }
                }
            },
        );
    }

    fn show_data(&self, s: Sessions) {
        let Some(grid) = self.grid.borrow().clone() else { return };
        ui::set_text(find(self.root, "sqls.count"), &kit::plural(s.rows.len(), "session", "sessions"));
        ui::visible(find(self.root, "sqls.cancelbtn"), s.can_cancel);
        let mut columns: Vec<Col> = s.columns.iter().map(|c| Col { name: c.clone(), ..Default::default() }).collect();
        columns.insert(1, Col { name: "Neximus".into(), ..Default::default() });
        let rows: Vec<Vec<Value>> = s
            .rows
            .iter()
            .map(|r| {
                let own = r.first().is_some_and(|v| s.own.contains(&v.full_text()));
                let mut row: Vec<Value> = r.iter().map(|v| Value::Text(kit::one_line(&cell_text(v), 300))).collect();
                row.insert(1, Value::Text(if own { "● own".into() } else { String::new() }));
                row
            })
            .collect();
        grid.set_data(columns, rows, None, true);
        grid.set_empty_text("No sessions.");
        *self.data.borrow_mut() = Some(s);
    }

    fn kill(&self, cancel: bool) {
        let Some(grid) = self.grid.borrow().clone() else { return };
        let text = grid.selected_text(false, false);
        let pid = text.split('\t').next().unwrap_or("").trim().to_string();
        let Ok(pid_n) = pid.parse::<i64>() else { return crate::views::toast("Pick a session first (click its row)") };
        if !cancel && !kit::confirm_action("Kill session", &format!("End session {pid}? Its open transaction is rolled back."), "Kill session", true) {
            return;
        }
        let conn = self.conn.clone();
        match kit::wait(move || manager::kill_session(&conn, pid_n, cancel)) {
            Ok(()) => {
                crate::views::toast(&if cancel { format!("Asked session {pid} to stop its statement") } else { format!("Session {pid} was killed") });
                let tid = self.id.clone();
                rt::later(0.4, move || {
                    if let Some(t) = SESSIONS.with(|m| m.borrow().get(&tid).cloned()) {
                        t.refresh(true);
                    }
                });
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }
}

impl Tab for SessionsTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "sessions"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Sessions".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        self.visible.set(true);
        self.refresh(false);
        self.timer_on(self.auto.get());
    }
    fn hide(&self) {
        self.visible.set(false);
        self.timer_on(false);
    }
    fn close(&self) -> bool {
        self.hide();
        SESSIONS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if self.visible.get() && !menu::is_connected(&self.conn) {
            self.refresh(true);
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---------- users and privileges ----------

pub struct UsersTab {
    id: String,
    conn: String,
    db: Option<String>,
    root: Rid,
    grid: RefCell<Option<Rc<Grid>>>,
    data: RefCell<Option<UsersList>>,
    loaded: Cell<bool>,
}

impl UsersTab {
    pub fn new(conn: &str, db: Option<String>) -> Rc<UsersTab> {
        init_actions();
        let root = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        let t = Rc::new(UsersTab { id: new_id("users"), conn: conn.into(), db, root, grid: RefCell::new(None), data: RefCell::new(None), loaded: Cell::new(false) });
        USERS.with(|m| m.borrow_mut().insert(t.id.clone(), t.clone()));
        t
    }

    pub fn db(&self) -> Option<String> {
        self.db.clone()
    }

    fn noun(&self) -> &'static str {
        match menu::meta(&self.conn).map(|m| m.kind) {
            Some(k) if k.family() == Kind::Postgres => "role",
            Some(Kind::Mssql) => "login",
            _ => "user",
        }
    }

    fn refresh(&self) {
        if !menu::is_connected(&self.conn) {
            ui::clear(self.root);
            *self.grid.borrow_mut() = None;
            ui::add_xml(self.root, &offline_xml(&self.conn, &format!("sqlu.connect:{}", self.id)));
            return;
        }
        if self.grid.borrow().is_none() {
            ui::clear(self.root);
            let id = &self.id;
            let noun = self.noun();
            let name = menu::conn(&self.conn).map(|c| c.name).unwrap_or_default();
            ui::add_xml(
                self.root,
                &format!(
                    r#"<VBox Spacing="6" Slot.Fill="1" Slot.Padding="8">
  <WrapBox Spacing="8"><Label Text="{}" TextSize="15"/><Label Name="sqlu.count" Class="muted" Text="" Slot.VAlign="Center"/>
    <Button Text="+ New {noun}" Style="Primary" OnClicked="sqlu.new:{id}"/><Button Text="Refresh" OnClicked="sqlu.refresh:{id}"/>
    <Button Text="Privileges…" OnClicked="sqlu.grants:{id}"/><Button Text="Password…" OnClicked="sqlu.password:{id}"/><Button Text="Drop…" Class="danger" OnClicked="sqlu.drop:{id}"/></WrapBox>
  {}
</VBox>"#,
                    esc(&name),
                    grid_xml("sqlu.grid")
                ),
            );
            let grid = Grid::new(find(self.root, "sqlu.grid"), Hooks::default());
            grid.set_empty_text("\u{f110}  Loading…");
            *self.grid.borrow_mut() = Some(grid);
        }
        let (conn, db, tid) = (self.conn.clone(), self.db.clone(), self.id.clone());
        kit::bg(
            move || manager::users(&conn, db.as_deref()),
            move |r| {
                let Some(t) = USERS.with(|m| m.borrow().get(&tid).cloned()) else { return };
                let Some(grid) = t.grid.borrow().clone() else { return };
                match r {
                    Ok(u) => {
                        let noun = t.noun();
                        let extra = if menu::meta(&t.conn).is_some_and(|m| m.kind == Kind::Mssql) { format!(" · database {}", t.db.clone().unwrap_or_default()) } else { String::new() };
                        ui::set_text(find(t.root, "sqlu.count"), &format!("{}{extra}", kit::plural(u.rows.len(), noun, &format!("{noun}s"))));
                        let columns = u.columns.iter().map(|c| Col { name: c.clone(), ..Default::default() }).collect();
                        let rows = u.rows.iter().map(|r| r.cells.iter().map(|v| Value::Text(cell_text(v))).collect()).collect();
                        grid.set_data(columns, rows, None, true);
                        grid.set_empty_text("None.");
                        *t.data.borrow_mut() = Some(u);
                        t.loaded.set(true);
                    }
                    Err(e) => {
                        grid.set_data(Vec::new(), Vec::new(), None, false);
                        grid.set_empty_text(&e.message);
                    }
                }
            },
        );
    }

    /// The user of the selected row (the id the actions name it by).
    fn selected(&self) -> Option<String> {
        let grid = self.grid.borrow().clone()?;
        let data = self.data.borrow();
        let first = grid.selected_text(false, false);
        let first = first.lines().next()?.to_string();
        data.as_ref()?.rows.iter().find(|r| r.cells.iter().map(cell_text).collect::<Vec<_>>().join("\t").starts_with(&first) || first.starts_with(&cell_text(&r.cells[0]))).map(|r| r.id.clone())
    }

    /// Shows the statements (passwords hidden), then runs them.
    fn apply(&self, action: &str, input: &UserInput, title: &str) -> Result<bool, String> {
        let (conn, db, a, i) = (self.conn.clone(), self.db.clone(), action.to_string(), input.clone());
        let statements = kit::wait(move || manager::user_action(&conn, db.as_deref(), &a, &i, false)).map_err(|e| e.message)?;
        if !kit::confirm_statements(title, "", &statements, "Run", action == "drop", "") {
            return Ok(false);
        }
        let (conn, db, a, i) = (self.conn.clone(), self.db.clone(), action.to_string(), input.clone());
        kit::wait(move || manager::user_action(&conn, db.as_deref(), &a, &i, true)).map_err(|e| e.message)?;
        Ok(true)
    }

    fn create(self: &Rc<Self>) {
        let kind = menu::meta(&self.conn).map(|m| m.kind).unwrap_or(Kind::Mysql);
        let noun = self.noun();
        let db = self.db.clone().or_else(|| menu::meta(&self.conn).map(|m| m.default_db)).unwrap_or_default();
        let body = format!(
            r#"<WrapBox Spacing="10">{}{}</WrapBox>{}{}{}"#,
            kit::field("Name", r#"<TextInput Name="sqlu.name" Width="220"/>"#),
            if kind.family() == Kind::Mysql { kit::field("May connect from (host)", r#"<TextInput Name="sqlu.host" Text="%" Width="220"/>"#) } else { String::new() },
            kit::field(if kind.family() == Kind::Postgres { "Password (empty: a role that cannot log in with a password)" } else { "Password" }, r#"<TextInput Name="sqlu.pw" Password="true"/>"#),
            if kind.family() == Kind::Postgres { r#"<Checkbox Name="sqlu.login" Text="Can log in" Checked="true"/><Checkbox Name="sqlu.createdb" Text="Can create databases"/><Checkbox Name="sqlu.createrole" Text="Can create roles"/><Checkbox Name="sqlu.super" Text="Superuser"/>"#.to_string() } else { String::new() },
            if kind == Kind::Mssql { format!(r#"<Checkbox Name="sqlu.dbuser" Text="Also create a user for it in the database {}" Checked="true"/>"#, esc(&db)) } else { String::new() },
        );
        let me = self.clone();
        let r = kit::dialog(&format!("New {noun}"), 480, &body, &[("go", "Continue", "primary")], "Cancel", |_| {}, move |_, c| {
            let input = UserInput {
                name: kit::text_of(c, "sqlu.name").trim().to_string(),
                password: kit::text_of(c, "sqlu.pw"),
                host: kit::text_of(c, "sqlu.host"),
                login: kit::checked(c, "sqlu.login"),
                createdb: kit::checked(c, "sqlu.createdb"),
                createrole: kit::checked(c, "sqlu.createrole"),
                superuser: kit::checked(c, "sqlu.super"),
                db_user: kit::checked(c, "sqlu.dbuser"),
                ..Default::default()
            };
            match me.apply("create", &input, &format!("Create {noun}")) {
                Ok(true) => Step::Close(1),
                Ok(false) => Step::Stay(None),
                Err(e) => Step::Stay(Some(e)),
            }
        });
        if r == 1 {
            crate::views::toast(&format!("Created the {noun}"));
            self.refresh();
        }
    }

    fn password(self: &Rc<Self>, user: &str) {
        let me = self.clone();
        let u = user.to_string();
        let r = kit::dialog(&format!("Password of {user}"), 440, &kit::field("New password", r#"<TextInput Name="sqlu.pw" Password="true"/>"#), &[("go", "Continue", "primary")], "Cancel", |_| {}, move |_, c| {
            let input = UserInput { id: u.clone(), password: kit::text_of(c, "sqlu.pw"), ..Default::default() };
            match me.apply("password", &input, "Change password") {
                Ok(true) => Step::Close(1),
                Ok(false) => Step::Stay(None),
                Err(e) => Step::Stay(Some(e)),
            }
        });
        if r == 1 {
            crate::views::toast("Password changed");
        }
    }

    fn drop_user(self: &Rc<Self>, user: &str) {
        let pg = menu::meta(&self.conn).is_some_and(|m| m.kind.family() == Kind::Postgres);
        let noun = self.noun();
        let db = self.db.clone().or_else(|| menu::meta(&self.conn).map(|m| m.default_db)).unwrap_or_default();
        let body = format!(
            r#"<Label Text="Drop {}?" Wrap="true"/>{}"#,
            esc(user),
            if pg { format!(r#"<Checkbox Name="sqlu.owned" Text="First remove its privileges and drop what it owns in the database {} (DROP OWNED BY)"/><Label Class="muted" Wrap="true" Text="PostgreSQL refuses to drop a role that still has privileges or owns objects."/>"#, esc(&db)) } else { String::new() }
        );
        let me = self.clone();
        let u = user.to_string();
        let r = kit::dialog(&format!("Drop {noun}"), 460, &body, &[("go", "Continue", "danger")], "Cancel", |_| {}, move |_, c| {
            let input = UserInput { id: u.clone(), owned: kit::checked(c, "sqlu.owned"), ..Default::default() };
            match me.apply("drop", &input, &format!("Drop {noun}")) {
                Ok(true) => Step::Close(1),
                Ok(false) => Step::Stay(None),
                Err(e) => Step::Stay(Some(e)),
            }
        });
        if r == 1 {
            crate::views::toast(&format!("Dropped {user}"));
            self.refresh();
        }
    }

    fn grants(self: &Rc<Self>, user: &str) {
        let Some(m) = menu::meta(&self.conn) else { return };
        let labels: HashMap<&str, &str> = [("global", "Everything (*.*)"), ("database", "A database"), ("schema", "A schema"), ("tables", "All tables of a schema"), ("table", "One table")].into_iter().collect();
        let levels: Vec<&str> = m.levels.iter().map(|l| *labels.get(l).unwrap_or(l)).collect();
        let roles = m.users_roles || m.db_roles.is_some();
        let body = format!(
            r#"<TextEditor Name="sqlu.grants" ReadOnly="true" Height="160" Wrap="true"/>
<Label Text="Grant or revoke" TextSize="14"/>
<WrapBox Spacing="10">{}{}<VBox Name="sqlu.p-db">{}</VBox><VBox Name="sqlu.p-schema">{}</VBox><VBox Name="sqlu.p-table">{}</VBox></WrapBox>
<Label Class="muted" Wrap="true" Text="Privileges: {}"/>
<Checkbox Name="sqlu.with" Text="May grant these to others (WITH GRANT OPTION)"/>
<HBox Spacing="6"><Button Text="Grant…" Style="Primary" OnClicked="sqld.btn:grant"/><Button Text="Revoke…" OnClicked="sqld.btn:revoke"/></HBox>
{}"#,
            kit::field("Privileges", r#"<TextInput Name="sqlu.privs" Placeholder="SELECT, INSERT, UPDATE" Width="240"/>"#),
            kit::field("On", &kit::combo_xml("sqlu.level", &levels, 0, r#"Width="200""#)),
            kit::field("Database", &format!(r#"<TextInput Name="sqlu.db" Text="{}" Width="160"/>"#, esc(&self.db.clone().unwrap_or(m.default_db.clone())))),
            kit::field("Schema", &format!(r#"<TextInput Name="sqlu.schema" Text="{}" Width="160"/>"#, esc(m.default_schema.unwrap_or("")))),
            kit::field("Table", r#"<TextInput Name="sqlu.table" Width="160"/>"#),
            esc(&m.privileges.join(", ")),
            if roles {
                format!(
                    r#"<Label Text="{}" TextSize="14"/><WrapBox Spacing="10">{}</WrapBox>{}<HBox Spacing="6"><Button Text="Add to role…" Style="Primary" OnClicked="sqld.btn:grant-role"/><Button Text="Remove from role…" OnClicked="sqld.btn:revoke-role"/></HBox>"#,
                    if m.db_roles.is_some() { "Database role" } else { "Role membership" },
                    kit::field("Role", r#"<TextInput Name="sqlu.role" Width="240"/>"#),
                    m.db_roles.map(|r| format!(r#"<Label Class="muted" Wrap="true" Text="Roles: {}"/>"#, esc(&r.join(", ")))).unwrap_or_default()
                )
            } else {
                String::new()
            }
        );
        let me = self.clone();
        let u = user.to_string();
        let level_keys: Vec<String> = m.levels.iter().map(|l| l.to_string()).collect();
        let kind = m.kind;
        let load = {
            let me = self.clone();
            let u = user.to_string();
            move |c: Rid| {
                let (conn, db, user) = (me.conn.clone(), me.db.clone(), u.clone());
                let text = match kit::wait(move || manager::user_detail(&conn, db.as_deref(), &user)) {
                    Ok(g) if g.is_empty() => "(no privileges)".to_string(),
                    Ok(g) => g.join("\n"),
                    Err(e) => e.message,
                };
                unsafe { Rtext_editor_set_text(find(c, "sqlu.grants"), cstr(&text).as_ptr()) };
            }
        };
        let load2 = load.clone();
        let keys2 = level_keys.clone();
        kit::dialog(
            &format!("Privileges of {user}"),
            640,
            &body,
            &[],
            "Close",
            move |c| {
                let sync = {
                    let keys = keys2.clone();
                    move |c: Rid| {
                        let level = keys.get(kit::combo(c, "sqlu.level").max(0) as usize).cloned().unwrap_or_default();
                        let db = (level == "database" || (level == "table" && kind.family() == Kind::Mysql)) && kind != Kind::Mssql;
                        let schema = level == "schema" || level == "tables" || (level == "table" && kind.family() != Kind::Mysql);
                        ui::visible(find(c, "sqlu.p-db"), db);
                        ui::visible(find(c, "sqlu.p-schema"), schema);
                        ui::visible(find(c, "sqlu.p-table"), level == "table");
                    }
                };
                sync(c);
                kit::on_combo(find(c, "sqlu.level"), move |_| sync(c));
                rt::later(0.0, move || load2(c));
            },
            move |act, c| {
                let role = act.ends_with("-role");
                let input = if role {
                    UserInput { id: u.clone(), role: kit::text_of(c, "sqlu.role").trim().to_string(), ..Default::default() }
                } else {
                    UserInput {
                        id: u.clone(),
                        privileges: kit::text_of(c, "sqlu.privs"),
                        with_grant: kit::checked(c, "sqlu.with"),
                        scope: crate::views::sql::sqlcore::GrantScope { level: level_keys.get(kit::combo(c, "sqlu.level").max(0) as usize).cloned().unwrap_or_default(), db: kit::text_of(c, "sqlu.db").trim().into(), schema: kit::text_of(c, "sqlu.schema").trim().into(), table: kit::text_of(c, "sqlu.table").trim().into() },
                        ..Default::default()
                    }
                };
                if role && input.role.is_empty() {
                    return Step::Stay(Some("Type the role.".into()));
                }
                let grant = act.starts_with("grant");
                match me.apply(if grant { "grant" } else { "revoke" }, &input, if grant { "Grant" } else { "Revoke" }) {
                    Ok(true) => {
                        crate::views::toast("Done");
                        load(c);
                        Step::Stay(None)
                    }
                    Ok(false) => Step::Stay(None),
                    Err(e) => Step::Stay(Some(e)),
                }
            },
        );
        self.refresh();
    }
}

impl Tab for UsersTab {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn kind(&self) -> &'static str {
        "users"
    }
    fn conn_id(&self) -> Option<String> {
        Some(self.conn.clone())
    }
    fn title(&self) -> String {
        "Users".into()
    }
    fn root(&self) -> Rid {
        self.root
    }
    fn show(&self) {
        if !self.loaded.get() {
            self.refresh();
        }
    }
    fn close(&self) -> bool {
        USERS.with(|m| m.borrow_mut().remove(&self.id));
        true
    }
    fn on_state(&self) {
        if !menu::is_connected(&self.conn) && self.grid.borrow().is_some() {
            self.loaded.set(false);
            self.refresh();
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}


/// Headless self-test (from grid::selftest): the import dialog reading an Excel file, JSON, a SQL script and a
/// CSV file (its preview and mapping), and the export dialog with selected rows and with rows in hand.
pub fn selftest_io(conn: &str) {
    let fail = |w: &str| eprintln!("sql selftest import/export: {w}");
    let cols = vec![Col { name: "name".into(), ..Default::default() }, Col { name: "n".into(), cat: crate::views::sql::sqlcore::Cat::Num, ..Default::default() }];
    let rows = vec![vec![Value::Text("Ann".into()), Value::Int(1)], vec![Value::Text("Bob".into()), Value::Int(2)]];
    let xlsx = "/tmp/nx-g-import.xlsx";
    match crate::os::fs::File::create(xlsx).map(|f| sheet::XlsxWriter::new(f, &cols)) {
        Ok(Ok(mut w)) => {
            let _ = w.write_rows(&rows);
            let _ = w.finish();
        }
        _ => fail("cannot write the sample xlsx"),
    }
    let files = [
        (xlsx.to_string(), None),
        ("/tmp/nx-g-import.json".to_string(), Some("[{\"name\": \"Cy\", \"n\": 3}, {\"name\": \"Di\", \"meta\": {\"a\": 1}}]")),
        ("/tmp/nx-g-import.jsonl".to_string(), Some("{\"name\": \"Ed\"}\n{\"name\": \"Fay\", \"n\": 5}\n")),
        ("/tmp/nx-g-import.sql".to_string(), Some("INSERT INTO customers (name) VALUES ('Gil');\nINSERT INTO customers (name) VALUES ('semi;colon');\n")),
        ("/tmp/nx-g-import.csv".to_string(), Some("name;email\nHal;hal@example.com\n")),
    ];
    let ctx = Ctx { name: Some("customers".into()), ..Default::default() };
    let tcols = vec![("name".to_string(), "TEXT".to_string()), ("email".to_string(), "TEXT".to_string())];
    for (path, text) in &files {
        if let Some(t) = text {
            let _ = crate::os::fs::write(path, t);
        }
        LAST_READ.with(|r| *r.borrow_mut() = Ok(String::new()));
        import_dialog_with(conn, ctx.clone(), tcols.clone(), Some(path.clone()), || {});
        match LAST_READ.with(|r| r.borrow().clone()) {
            Ok(info) if !info.is_empty() => {}
            Ok(_) => fail(&format!("{path} was not read")),
            Err(e) => fail(&format!("{path}: {e}")),
        }
        // a new table (no columns given)
        import_dialog_with(conn, Ctx::default(), Vec::new(), Some(path.clone()), || {});
        let _ = crate::os::fs::remove_file(path);
    }
    export_dialog_ex(conn, None, Source { table: Some(ctx.clone()), ..Default::default() }, "customers", Some((cols.clone(), rows.clone())));
    export_rows_dialog(Some(conn), Some(ctx), cols, rows, "rows");
}

