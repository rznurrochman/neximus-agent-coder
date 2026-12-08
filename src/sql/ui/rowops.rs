//! Whole rows in the SQL grids: the typed fields of the "Edit row…" form, the "Select" mode (a check box per row)
//! with its action bar - delete, download, copy or duplicate the ticked rows - and how their statements run. The
//! statements come from common::edit_statements (the path of the grid's staged edits: rows are found by their key
//! as loaded), are shown for confirmation (in red on a production connection), refused on a read-only connection,
//! and run in one transaction on a thread (manager::apply_edits, which also checks each one changed exactly one row).
use super::kit;
use super::Grid;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::gensql::Gen;
use crate::views::sql::sqlcore::transfer::{self, ExportOpts, Source};
use crate::views::sql::sqlcore::{dialect, manager, records, Cat, Change, Col, Ctx, Kind, Value};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};

// ---------- the typed fields of the row form ----------

/// What a column's value is typed in with.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Field {
    Bool,
    Int,
    Num,
    Date,
    Time,
    DateTime,
    Json,
    /// long text: a multi-line editor
    Long,
    Text,
}

impl Field {
    /// By the column's type name (the table's when known, else the result's), its category and the value shown.
    pub fn of(type_: &str, cat: Cat, text: &str) -> Field {
        let t = type_.trim().to_lowercase();
        let base = t.split('(').next().unwrap_or("").trim();
        let long = text.contains('\n') || text.chars().count() > 80;
        if cat == Cat::Bool || matches!(base, "bool" | "boolean") || t == "bit" || t == "bit(1)" || t == "tinyint(1)" {
            return Field::Bool;
        }
        if cat == Cat::Json || base.contains("json") {
            return Field::Json;
        }
        if base.contains("xml") {
            return Field::Long;
        }
        if base == "date" {
            return Field::Date;
        }
        if (base == "time" || base.starts_with("time ") || base == "timetz") && !base.starts_with("timestamp") {
            return Field::Time;
        }
        if base.contains("timestamp") || base.contains("datetime") || (cat == Cat::Date && base != "year") {
            return Field::DateTime;
        }
        let numeric = ["int", "integer", "bigint", "smallint", "tinyint", "mediumint", "serial", "bigserial", "smallserial", "decimal", "numeric", "real", "float", "double", "money", "number", "smallmoney"];
        if cat == Cat::Num || numeric.iter().any(|w| base == *w || base.starts_with(&format!("{w} ")) || (base.starts_with(w) && base[w.len()..].chars().all(|c| c.is_ascii_digit()))) {
            let whole = (base.contains("int") || base.contains("serial")) && base != "interval";
            return if whole { Field::Int } else { Field::Num };
        }
        if long || ((base.contains("text") || base.contains("clob")) && text.chars().count() > 40) {
            return Field::Long;
        }
        Field::Text
    }

    /// The hint in an empty field.
    pub fn placeholder(self) -> &'static str {
        match self {
            Field::Int => "a whole number",
            Field::Num => "a number, e.g. 12.5",
            Field::Date => "YYYY-MM-DD",
            Field::Time => "HH:MM:SS",
            Field::DateTime => "YYYY-MM-DD HH:MM:SS",
            _ => "",
        }
    }

    /// The value typed, checked against the field (booleans come from their check box).
    pub fn parse(self, text: &str) -> Result<Value, String> {
        let t = text.trim();
        match self {
            Field::Bool => match t.to_lowercase().as_str() {
                "t" | "true" | "1" | "y" | "yes" | "on" => Ok(Value::Bool(true)),
                "f" | "false" | "0" | "n" | "no" | "off" => Ok(Value::Bool(false)),
                _ => Err(format!("\"{t}\" is not true or false")),
            },
            Field::Int => {
                let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    Ok(Value::Text(t.to_string()))
                } else {
                    Err(format!("\"{t}\" is not a whole number"))
                }
            }
            Field::Num => {
                if !t.is_empty() && t.parse::<f64>().is_ok_and(|f| f.is_finite()) && t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) {
                    Ok(Value::Text(t.to_string()))
                } else {
                    Err(format!("\"{t}\" is not a number"))
                }
            }
            Field::Date => {
                if is_date(t) {
                    Ok(Value::Text(t.to_string()))
                } else {
                    Err(format!("\"{t}\" is not a date (YYYY-MM-DD)"))
                }
            }
            Field::Time => {
                if is_time(t) {
                    Ok(Value::Text(t.to_string()))
                } else {
                    Err(format!("\"{t}\" is not a time (HH:MM or HH:MM:SS)"))
                }
            }
            Field::DateTime => {
                let ok = t.len() >= 10 && t.is_char_boundary(10) && is_date(&t[..10]) && {
                    let rest = t[10..].trim_start_matches([' ', 'T']);
                    rest.is_empty() || is_time(rest)
                };
                if ok {
                    Ok(Value::Text(t.to_string()))
                } else {
                    Err(format!("\"{t}\" is not a date and time (YYYY-MM-DD HH:MM:SS)"))
                }
            }
            Field::Json => serde_json::from_str::<serde_json::Value>(text).map(|_| Value::Text(text.to_string())).map_err(|e| format!("not valid JSON: {e}")),
            Field::Long | Field::Text => Ok(Value::Text(text.to_string())),
        }
    }

    /// The local date / time now, in the field's format ("Now" / "Today" buttons).
    pub fn now(self) -> String {
        let iso = records::iso(records::now_ms() + records::local_offset() * 1000);
        match self {
            Field::Date => iso[..10].to_string(),
            Field::Time => iso[11..19].to_string(),
            _ => format!("{} {}", &iso[..10], &iso[11..19]),
        }
    }

    pub fn multi_line(self) -> bool {
        matches!(self, Field::Json | Field::Long)
    }
}

fn is_date(t: &str) -> bool {
    let p: Vec<&str> = t.split('-').collect();
    if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 || !p.iter().all(|x| x.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    let (m, d): (u32, u32) = (p[1].parse().unwrap_or(0), p[2].parse().unwrap_or(0));
    (1..=12).contains(&m) && (1..=31).contains(&d)
}

/// HH:MM[:SS[.fraction]] with an optional zone (Z, +07, +07:00).
fn is_time(t: &str) -> bool {
    let t = t.trim();
    let (clock, _zone) = match t.find(['+', '-', 'Z', 'z']) {
        Some(i) => {
            let z = &t[i..];
            let zok = z.eq_ignore_ascii_case("z") || z[1..].replace(':', "").chars().all(|c| c.is_ascii_digit()) && (2..=4).contains(&z[1..].replace(':', "").len());
            if !zok {
                return false;
            }
            (t[..i].trim(), z)
        }
        None => (t, ""),
    };
    let (main, frac) = clock.split_once('.').unwrap_or((clock, ""));
    if !frac.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let p: Vec<&str> = main.split(':').collect();
    if !(2..=3).contains(&p.len()) || !p.iter().all(|x| x.len() == 2 && x.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    let n: Vec<u32> = p.iter().map(|x| x.parse().unwrap_or(99)).collect();
    n[0] <= 24 && n[1] < 60 && n.get(2).is_none_or(|s| *s < 61)
}

/// A value read as a check box.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Text(t) => matches!(t.trim().to_lowercase().as_str(), "t" | "true" | "1" | "y" | "yes" | "on"),
        _ => false,
    }
}

// ---------- the changes ----------

/// Two values that write the same (the text of a number or a date as loaded and as typed).
fn same(a: &Value, b: &Value) -> bool {
    a == b || (!a.is_null() && !b.is_null() && !a.is_special() && !b.is_special() && a.full_text() == b.full_text())
}

/// The UPDATE of one loaded row: its key as loaded finds it, `set` (column, value) says what changes; values equal
/// to what the row holds are left out. None: nothing changes.
pub fn update_change(names: &[String], key: &[usize], original: &[Value], set: impl IntoIterator<Item = (usize, Value)>) -> Option<Change> {
    let set: BTreeMap<usize, Value> = set.into_iter().filter(|(c, v)| original.get(*c).is_some_and(|o| !same(o, v))).collect();
    if set.is_empty() || key.is_empty() {
        return None;
    }
    Some(Change::Update { key: key.iter().map(|&c| (names[c].clone(), original[c].clone())).collect(), set: set.into_iter().map(|(c, v)| (names[c].clone(), v)).collect() })
}

/// DELETE of rows by their key as loaded.
pub fn delete_changes(names: &[String], key: &[usize], rows: &[&[Value]]) -> Vec<Change> {
    if key.is_empty() {
        return Vec::new();
    }
    rows.iter().map(|r| Change::Delete { key: key.iter().map(|&c| (names[c].clone(), r[c].clone())).collect() }).collect()
}

/// INSERT copies of rows: the key and the columns the database computes (`skip`) are left out so their defaults /
/// auto-increment fill them; binary and cut-off values (the grid has only part of them) too. Returns the changes
/// and how many values were left out for that reason.
pub fn insert_changes(names: &[String], skip: &HashSet<usize>, rows: &[&[Value]]) -> (Vec<Change>, usize) {
    let mut lost = 0;
    let changes = rows
        .iter()
        .map(|r| {
            let values = (0..names.len())
                .filter(|c| !skip.contains(c))
                .filter(|&c| {
                    let special = r[c].is_special();
                    lost += special as usize;
                    !special
                })
                .map(|c| (names[c].clone(), r[c].clone()))
                .collect();
            Change::Insert { values }
        })
        .collect();
    (changes, lost)
}

/// What a grid asks its host to run: the changes and a note for the confirmation.
pub struct RunReq {
    /// update | delete | insert
    pub what: &'static str,
    pub changes: Vec<Change>,
    pub note: String,
}

/// The host's part of a run: shows the statements (values written out) for confirmation, then runs them in one
/// transaction on a thread and calls `after` when they are saved. False when nothing will run (refused or
/// cancelled), so a form can open again with what was typed.
pub fn run_changes(conn: &str, ctx: &Ctx, req: &RunReq, after: impl Fn() + 'static) -> bool {
    let Some(c) = menu::conn(conn) else {
        crate::views::toast_error("Unknown connection.");
        return false;
    };
    if c.read_only {
        crate::views::toast_error(&format!("{} is a read-only connection: rows cannot be changed.", c.name));
        return false;
    }
    let (c1, x1, ch1) = (conn.to_string(), ctx.clone(), req.changes.clone());
    let list = match kit::wait(move || manager::preview_edits(&c1, &x1, &ch1)) {
        Ok(l) => l,
        Err(e) => {
            crate::views::toast_error(&e.message);
            return false;
        }
    };
    if list.is_empty() {
        crate::views::toast("Nothing to change.");
        return false;
    }
    if req.what == "delete" {
        return delete_rows(conn, ctx, &c, &req.changes, &list, &req.note, after);
    }
    let prod = c.env == "prod";
    let rows = kit::plural(req.changes.len(), "row", "rows");
    let (title, label) = match req.what {
        "delete" => (format!("Delete {rows}"), format!("Delete {rows}")),
        "insert" => (format!("Duplicate {rows}"), format!("Insert {rows}")),
        _ => ("Save the row".to_string(), "Save".to_string()),
    };
    let intro = format!(
        "{} in one transaction{}:",
        if list.len() == 1 { "This statement runs".to_string() } else { format!("These {} statements run", list.len()) },
        if prod { format!(" on {}, a production connection", c.name) } else { String::new() }
    );
    let mut note = req.note.clone();
    if prod {
        note = format!("{}PRODUCTION: check the statements before they run.", if note.is_empty() { String::new() } else { format!("{note} ") });
    }
    if !kit::confirm_statements(&if prod { format!("{title} on production?") } else { title }, &intro, &list, &label, req.what == "delete" || prod, &note) {
        return false;
    }
    let (c2, x2, ch2, what) = (conn.to_string(), ctx.clone(), req.changes.clone(), req.what);
    let name = ctx.name_str().to_string();
    kit::bg(
        move || manager::apply_edits(&c2, &x2, &ch2),
        move |r| match r {
            Ok(n) => {
                let done = match what {
                    "delete" => format!("Deleted {} from {name}", kit::plural(n, "row", "rows")),
                    "insert" => format!("Inserted {} into {name}", kit::plural(n, "row", "rows")),
                    _ => format!("Saved the row of {name}"),
                };
                crate::views::toast(&done);
                after();
            }
            Err(e) => kit::show_text("Not saved", &e.message),
        },
    );
    true
}

/// The bulk key of the rows a grid deletes (src/views/bulk.rs; registered again for each run).
pub const BULK_ROWS: &str = "sql.rows";

/// Deleting rows goes through the shared bulk dialog: each row with its DELETE (values written out), then one row
/// after the other, each in a transaction of its own that must remove exactly one row (sqlcore::bulkops), with a
/// result per row and "Retry failed". `after` (load the rows again) runs once at the end.
fn delete_rows(conn: &str, ctx: &Ctx, c: &records::ConnRec, changes: &[Change], shown: &[String], note: &str, after: impl Fn() + 'static) -> bool {
    use crate::views::bulk::{self, Action, List};
    use crate::views::sql::sqlcore::bulkops;
    let mut cols: Vec<String> = Vec::new();
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut stmt: HashMap<String, String> = HashMap::new();
    for (i, ch) in changes.iter().enumerate() {
        let Change::Delete { key } = ch else { continue };
        cols = key.iter().map(|k| k.0.clone()).collect();
        let vals: Vec<Value> = key.iter().map(|k| k.1.clone()).collect();
        let Some(id) = bulkops::row_id(&vals) else {
            crate::views::toast_error("A row's key holds a binary or cut-off value: it cannot be found by it.");
            return false;
        };
        stmt.insert(id.clone(), shown.get(i).cloned().unwrap_or_default());
        rows.push((id, bulkops::row_label(&cols, &vals)));
    }
    if cols.is_empty() {
        crate::views::toast_error("These rows have no key to find them by.");
        return false;
    }
    let prod = c.env == "prod";
    let (name, cname) = (ctx.name_str().to_string(), c.name.clone());
    let note = note.to_string();
    let (conn2, ctx2, cols2) = (conn.to_string(), ctx.clone(), cols.clone());
    let mut del = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle(&format!("From {name}. Each row is found by its key as loaded and deleted in a transaction of its own, rolled back unless exactly one row goes. This cannot be undone."))
        .detail(move |id, _| stmt.get(id).cloned())
        .notes(move |_, _| {
            let mut out = Vec::new();
            if prod {
                out.push(format!("{cname} is a production connection: check the statements before they run."));
            }
            if !note.is_empty() {
                out.push(note.clone());
            }
            out
        })
        .each(move |id, _| bulkops::delete_row(&conn2, &ctx2, &cols2, id).map(|_| String::new()).map_err(|e| e.message));
    if prod {
        // on production the connection's name is typed first
        del = del.word(&c.name);
    }
    bulk::register(BULK_ROWS, List::new("row", "rows").action(del).done(move |_| after()));
    let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    bulk::update(BULK_ROWS, rows, ids.clone());
    bulk::open(BULK_ROWS, "delete", ids, None);
    true
}

// ---------- text formats of rows (download, copy) ----------

/// INSERT or UPDATE statements for rows of `table` (None: a placeholder name, with a warning), by `key` (None:
/// every column, NULL-safe, with a warning), without the computed columns `skip`.
pub fn rows_sql(kind: Kind, table: Option<&Ctx>, columns: &[Col], rows: &[Vec<Value>], key: Option<&[String]>, skip: &[String], what: &str) -> String {
    let g = Gen::new(dialect::dialect(kind), kind);
    let (name, warn) = match table.filter(|t| t.name.is_some()).map(|t| g.name(t)) {
        Some(Ok(n)) => (n, ""),
        _ => ("table_name".to_string(), "-- WARNING: replace table_name with the table these rows come from.\n"),
    };
    format!("{warn}{}", g.rows(&name, columns, rows, key, what, true, skip))
}

/// Tab-separated rows with a line of column names (what a spreadsheet pastes as cells); NULL as NULL.
pub fn tsv(columns: &[Col], rows: &[Vec<Value>]) -> String {
    let clean = |v: &Value| if v.is_null() { "NULL".to_string() } else { v.full_text().split(['\t', '\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ") };
    let mut lines = vec![columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>().join("\t")];
    lines.extend(rows.iter().map(|r| r.iter().map(clean).collect::<Vec<_>>().join("\t")));
    lines.join("\n")
}

/// Rows as text in a format of the export code (csv, json...).
pub fn rows_text(kind: Kind, format: &str, columns: &[Col], rows: &[Vec<Value>]) -> Result<String, String> {
    let opts = ExportOpts { format: format.into(), header: true, delimiter: ",".into(), batch: 100, title: "Rows".into(), ..Default::default() };
    transfer::export_text(dialect::dialect(kind), columns, rows, &opts).map_err(|e| e.message)
}

/// The formats of Download: (key, menu label, file extension).
pub const DOWNLOADS: [(&str, &str, &str); 5] = [("csv", "CSV", "csv"), ("json", "JSON", "json"), ("xlsx", "Excel (.xlsx)", "xlsx"), ("insert", "SQL INSERT", "sql"), ("update", "SQL UPDATE", "sql")];

/// Writes rows to a file in one of DOWNLOADS (called on a thread). Returns the number of rows.
#[allow(clippy::too_many_arguments)]
pub fn write_rows(conn: &str, kind: Kind, table: Option<&Ctx>, format: &str, columns: &[Col], rows: &[Vec<Value>], key: Option<&[String]>, skip: &[String], path: &std::path::Path) -> Result<usize, String> {
    match format {
        "insert" | "update" => {
            let text = rows_sql(kind, table, columns, rows, key, skip, format);
            crate::os::fs::write(path, text).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
            Ok(rows.len())
        }
        _ => {
            let source = Source { table: table.cloned(), rows: Some(std::sync::Arc::new((columns.to_vec(), rows.to_vec()))), ..Default::default() };
            let opts = ExportOpts { format: format.into(), header: true, delimiter: ",".into(), batch: 100, title: table.map(|t| t.name_str().to_string()).unwrap_or_else(|| "Rows".into()), ..Default::default() };
            transfer::export(conn, None, &source, &opts, path, &std::sync::atomic::AtomicBool::new(false), &mut |_| {}).map(|n| n as usize).map_err(|e| e.message)
        }
    }
}

// ---------- the Select mode's button and action bar ----------

struct Bar {
    grid: Weak<Grid>,
    toggle: Rid,
    bar: Rid,
}

thread_local! {
    static BARS: RefCell<HashMap<u64, Bar>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

fn grid_of(n: &str) -> Option<Rc<Grid>> {
    let n: u64 = n.parse().ok()?;
    BARS.with(|b| b.borrow().get(&n).and_then(|x| x.grid.upgrade()))
}

fn init_actions() {
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let bind = |name: &str, f: fn(&Rc<Grid>)| {
        rt::on_arg(name, move |n, _| {
            if let Some(g) = grid_of(n) {
                f(&g);
            }
        });
    };
    bind("sqlpick.toggle", |g| g.set_picking(!g.picking()));
    bind("sqlpick.all", |g| g.pick_all(true));
    bind("sqlpick.none", |g| g.pick_all(false));
    bind("sqlpick.del", |g| change_rows(g, "delete"));
    bind("sqlpick.dup", |g| change_rows(g, "insert"));
    bind("sqlpick.dl", |g| {
        let at = kit::mouse();
        let items = DOWNLOADS
            .iter()
            .map(|(k, label, _)| {
                let (g, k) = (g.clone(), *k);
                kit::item(label, move || download(&g, k))
            })
            .collect();
        kit::menu_at(at.0, at.1, items);
    });
    bind("sqlpick.copy", |g| {
        let at = kit::mouse();
        let items = [("tsv", "Tab-separated (TSV)"), ("json", "JSON"), ("insert", "SQL INSERT")]
            .iter()
            .map(|(k, label)| {
                let (g, k) = (g.clone(), *k);
                kit::item(label, move || copy(&g, k))
            })
            .collect();
        kit::menu_at(at.0, at.1, items);
    });
}

/// Puts the "Select" toggle into `toggle_host` and the action bar into `bar` (hidden until the mode is on).
pub fn attach(g: &Rc<Grid>, toggle_host: Rid, bar: Rid) {
    init_actions();
    let n = NEXT.with(|x| {
        let v = x.get();
        x.set(v + 1);
        v
    });
    ui::clear(toggle_host);
    let toggle = ui::add_xml(toggle_host, &format!(r#"<Button Name="sqlpick.t{n}" Text="&#xf046;  Select" Tooltip="Tick rows to delete, download, copy or duplicate them (Esc leaves)" OnClicked="sqlpick.toggle:{n}"/>"#));
    ui::clear(bar);
    ui::add_xml(
        bar,
        &format!(
            r#"<WrapBox Spacing="6">
  <Label Name="sqlpick.n{n}" Text="0 selected" Tooltip="The box above the row numbers ticks every row shown, or none" Slot.VAlign="Center"/>
  <Button Name="sqlpick.del{n}" Text="&#xf1f8;  Delete" Class="danger" Tooltip="Delete the ticked rows from the table (the statements are shown first)" OnClicked="sqlpick.del:{n}"/>
  <Button Name="sqlpick.dl{n}" Text="&#xf019;  Download" Tooltip="Save the ticked rows as CSV, JSON, Excel or SQL" OnClicked="sqlpick.dl:{n}"/>
  <Button Name="sqlpick.cp{n}" Text="&#xf0c5;  Copy" Tooltip="Copy the ticked rows as TSV, JSON or SQL INSERT" OnClicked="sqlpick.copy:{n}"/>
  <Button Name="sqlpick.dup{n}" Text="&#xf24d;  Duplicate" Tooltip="Insert copies of the ticked rows (keys left to the database)" OnClicked="sqlpick.dup:{n}"/>
  <Label Name="sqlpick.why{n}" Class="muted" Text="" Slot.VAlign="Center"/>
  <Button Text="✕" Style="Flat" Tooltip="Leave the Select mode (Esc)" OnClicked="sqlpick.toggle:{n}"/>
</WrapBox>"#
        ),
    );
    BARS.with(|b| b.borrow_mut().insert(n, Bar { grid: Rc::downgrade(g), toggle, bar }));
    g.set_pick_bar(n);
    refresh(n);
}

/// The toggle and the bar after the ticks or the mode changed.
pub fn refresh(n: u64) {
    let Some((g, toggle, bar)) = BARS.with(|b| b.borrow().get(&n).and_then(|x| x.grid.upgrade().map(|g| (g, x.toggle, x.bar)))) else { return };
    let on = g.picking();
    let count = g.picked_count();
    ui::set_attr(toggle, "Style", if on { "Primary" } else { "Default" });
    ui::visible(bar, on);
    if !on {
        return;
    }
    ui::set_text(find(bar, &format!("sqlpick.n{n}")), &format!("{} selected", kit::count(count as u64)));
    let can = g.editable();
    for (name, ok) in [("del", can && count > 0), ("dup", can && count > 0), ("dl", count > 0), ("cp", count > 0)] {
        unsafe { Rwidget_set_enabled(find(bar, &format!("sqlpick.{name}{n}")), ok as i32) };
    }
    let why = find(bar, &format!("sqlpick.why{n}"));
    ui::set_text(why, if can { "" } else { "read only here: Delete and Duplicate need an editable result" });
    ui::visible(why, !can);
}

/// Delete or duplicate the ticked rows (the host confirms and runs them).
fn change_rows(g: &Rc<Grid>, what: &'static str) {
    if !g.editable() {
        return crate::views::toast_error("These rows cannot be changed here: the result has no key, is a view, or the connection is read-only.");
    }
    let staged = g.change_count();
    if staged > 0 {
        return crate::views::toast_error(&format!("Save or cancel the {} first.", kit::plural(staged, "staged change", "staged changes")));
    }
    let Some((changes, lost)) = g.picked_changes(what) else { return };
    if changes.is_empty() {
        return crate::views::toast("Tick the rows first.");
    }
    let note = if lost > 0 { format!("{} binary or cut-off values are left out (the grid holds only part of them): those columns get their defaults.", lost) } else { String::new() };
    g.run_changes(RunReq { what, changes, note });
}

fn kind_of(conn: Option<&str>) -> Kind {
    conn.and_then(menu::conn).map(|c| c.kind()).unwrap_or(Kind::Postgres)
}

fn download(g: &Rc<Grid>, format: &'static str) {
    let (conn, table) = g.source();
    let sql = matches!(format, "insert" | "update");
    let (columns, rows) = g.picked_rows(sql);
    if rows.is_empty() {
        return crate::views::toast("Tick the rows first.");
    }
    let ext = DOWNLOADS.iter().find(|d| d.0 == format).map(|d| d.2).unwrap_or("txt");
    let name = table.as_ref().map(|t| t.name_str().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "rows".into());
    let file = transfer::file_name(&name, ext);
    let home = crate::store::home().to_string_lossy().into_owned();
    let Some(path) = kit::save_file("Download the selected rows", &file, &home) else { return };
    let (key, skip) = (g.key_names(), g.readonly_names());
    let kind = kind_of(conn.as_deref());
    let shown = path.clone();
    kit::bg(
        move || write_rows(conn.as_deref().unwrap_or(""), kind, table.as_ref(), format, &columns, &rows, key.as_deref(), &skip, std::path::Path::new(&path)),
        move |r| match r {
            Ok(n) => crate::views::toast(&format!("Saved {} to {shown}", kit::plural(n, "row", "rows"))),
            Err(e) => crate::views::toast_error(&e),
        },
    );
}

fn copy(g: &Rc<Grid>, format: &str) {
    let (conn, table) = g.source();
    let (columns, rows) = g.picked_rows(format == "insert");
    if rows.is_empty() {
        return crate::views::toast("Tick the rows first.");
    }
    let kind = kind_of(conn.as_deref());
    let text = match format {
        "tsv" => Ok(tsv(&columns, &rows)),
        "insert" => Ok(rows_sql(kind, table.as_ref(), &columns, &rows, g.key_names().as_deref(), &g.readonly_names(), "insert")),
        f => rows_text(kind, f, &columns, &rows),
    };
    match text {
        Ok(t) => {
            ui::clipboard_set(&t);
            crate::views::toast(&format!("Copied {}", kit::plural(rows.len(), "row", "rows")));
        }
        Err(e) => crate::views::toast_error(&e),
    }
}

/// The XML of one field of the row form: the input fitting the field, a Now / Today button for dates and times,
/// and the NULL check box when the column may be NULL.
pub fn field_xml(c: usize, field: Field, text: &str, on: bool, null: bool, locked: bool, nullable: bool, placeholder: &str) -> String {
    let input = match field {
        Field::Bool => format!(r#"<Checkbox Name="sgf.v{c}" Text="Yes" Checked="{on}" Enabled="{}" Slot.VAlign="Center"/>"#, !null && !locked),
        f if f.multi_line() => format!(
            r#"<TextEditor Name="sgf.v{c}" Height="{}" Wrap="true" ReadOnly="{locked}" Enabled="{}"{} Slot.Fill="1"/>"#,
            text.lines().count().clamp(3, 8) * 18 + 10,
            !null,
            if f == Field::Json { r#" Language="JSON""# } else { "" }
        ),
        Field::Text => format!(r#"<TextInput Name="sgf.v{c}" Text="{}" Placeholder="{}" ReadOnly="{locked}" Enabled="{}" Slot.Fill="1"/>"#, esc(text), esc(placeholder), !null && !locked),
        f => format!(r#"<TextInput Name="sgf.v{c}" Text="{}" Placeholder="{}" ReadOnly="{locked}" Enabled="{}" Width="230"/>"#, esc(text), esc(if placeholder.is_empty() { f.placeholder() } else { placeholder }), !null && !locked),
    };
    let now = match field {
        Field::Date | Field::Time | Field::DateTime if !locked => format!(
            r#"<Button Name="sgf.now{c}" Text="{}" Style="Flat" Tooltip="{}" OnClicked="sgf.now:{c}" Enabled="{}"/>"#,
            if field == Field::Date { "&#xf073;  Today" } else { "&#xf017;  Now" },
            if field == Field::Date { "Today's date" } else { "The local time now" },
            !null
        ),
        _ => String::new(),
    };
    let null_box = if locked || !nullable { String::new() } else { format!(r#"<Checkbox Name="sgf.n{c}" Text="NULL" Checked="{null}" Tooltip="Set the value to NULL" Slot.VAlign="Center"/>"#) };
    let wrap = if field == Field::Text || field.multi_line() { "HBox" } else { "WrapBox" };
    format!(r#"<{wrap} Spacing="8">{input}{now}{null_box}</{wrap}>"#)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::sql::sqlcore::common::edit_statements;

    fn shown(kind: Kind, ctx: &Ctx, changes: &[Change]) -> Vec<String> {
        edit_statements(dialect::dialect(kind), ctx, changes).unwrap().into_iter().map(|s| s.shown).collect()
    }

    fn names() -> Vec<String> {
        ["id", "name", "note", "paid", "pic"].iter().map(|s| s.to_string()).collect()
    }

    fn rows() -> Vec<Vec<Value>> {
        vec![
            vec![Value::Int(1), Value::Text("O'Neil".into()), Value::Null, Value::Bool(true), Value::Bin { bytes: vec![1, 2], size: 9 }],
            vec![Value::Int(2), Value::Text("Bob".into()), Value::Text("x".into()), Value::Bool(false), Value::Null],
        ]
    }

    #[test]
    fn sql_rowops_fields() {
        assert_eq!(Field::of("INTEGER", Cat::Num, "1"), Field::Int);
        assert_eq!(Field::of("bigserial", Cat::Text, ""), Field::Int);
        assert_eq!(Field::of("numeric(10,2)", Cat::Num, ""), Field::Num);
        assert_eq!(Field::of("interval", Cat::Text, ""), Field::Text);
        assert_eq!(Field::of("boolean", Cat::Text, ""), Field::Bool);
        assert_eq!(Field::of("tinyint(1)", Cat::Num, ""), Field::Bool);
        assert_eq!(Field::of("date", Cat::Date, ""), Field::Date);
        assert_eq!(Field::of("time without time zone", Cat::Date, ""), Field::Time);
        assert_eq!(Field::of("timestamp with time zone", Cat::Date, ""), Field::DateTime);
        assert_eq!(Field::of("DATETIME", Cat::Text, ""), Field::DateTime);
        assert_eq!(Field::of("jsonb", Cat::Json, ""), Field::Json);
        assert_eq!(Field::of("text", Cat::Text, &"a".repeat(50)), Field::Long);
        assert_eq!(Field::of("varchar(20)", Cat::Text, "short"), Field::Text);
        assert_eq!(Field::of("varchar(200)", Cat::Text, "a\nb"), Field::Long);
        assert_eq!(Field::Int.parse(" -42 "), Ok(Value::Text("-42".into())));
        assert!(Field::Int.parse("4.2").is_err());
        assert_eq!(Field::Num.parse("1e3"), Ok(Value::Text("1e3".into())));
        assert!(Field::Num.parse("12,5").is_err());
        assert!(Field::Date.parse("2026-02-30").is_ok());
        assert!(Field::Date.parse("2026-13-01").is_err());
        assert!(Field::Date.parse("26-1-1").is_err());
        assert!(Field::Time.parse("23:59").is_ok());
        assert!(Field::Time.parse("23:59:60.123+07:00").is_ok());
        assert!(Field::Time.parse("25:00").is_err());
        assert!(Field::DateTime.parse("2026-01-02 03:04:05").is_ok());
        assert!(Field::DateTime.parse("2026-01-02T03:04:05.123Z").is_ok());
        assert!(Field::DateTime.parse("2026-01-02").is_ok());
        assert!(Field::DateTime.parse("yesterday").is_err());
        assert!(Field::Json.parse("{\"a\": [1, 2]}").is_ok());
        assert!(Field::Json.parse("{a: 1}").is_err());
        assert_eq!(Field::Bool.parse("yes"), Ok(Value::Bool(true)));
        assert!(truthy(&Value::Int(1)) && truthy(&Value::Text("t".into())) && !truthy(&Value::Null) && !truthy(&Value::Text("0".into())));
        assert_eq!(Field::Date.now().len(), 10);
        assert_eq!(Field::Time.now().len(), 8);
        assert!(Field::DateTime.parse(&Field::DateTime.now()).is_ok());
        // the field markup: a check box for booleans, a Now button for times, the NULL box only when nullable
        let x = field_xml(3, Field::Bool, "", true, false, false, true, "");
        assert!(x.contains(r#"<Checkbox Name="sgf.v3""#) && x.contains(r#"Checked="true""#) && x.contains("sgf.n3"));
        let x = field_xml(4, Field::DateTime, "2026-01-02 03:04:05", false, false, false, false, "");
        assert!(x.contains("sgf.now:4") && !x.contains("sgf.n4"));
        assert!(!field_xml(4, Field::Date, "", false, false, true, true, "").contains("sgf.now"));
        assert!(field_xml(5, Field::Json, "{}", false, false, false, true, "").contains(r#"Language="JSON""#));
    }

    #[test]
    fn sql_rowops_statements() {
        let n = names();
        let rows = rows();
        let ctx = Ctx { name: Some("people".into()), ..Default::default() };
        // UPDATE of one row: by its key as loaded, values equal to the row's left out, NULL written as NULL
        let ch = update_change(&n, &[0], &rows[0], vec![(1, Value::Text("Ann".into())), (2, Value::Null), (3, Value::Bool(true))]);
        assert!(update_change(&n, &[0], &rows[0], vec![(1, Value::Text("O'Neil".into()))]).is_none());
        let ch = ch.unwrap();
        assert_eq!(shown(Kind::Sqlite, &ctx, std::slice::from_ref(&ch)), vec!["UPDATE \"people\" SET \"name\" = 'Ann' WHERE \"id\" = 1"]);
        let ch = update_change(&n, &[0], &rows[1], vec![(1, Value::Text("It's".into())), (2, Value::Null)]).unwrap();
        let my = Ctx { db: Some("shop".into()), ..ctx.clone() };
        assert_eq!(shown(Kind::Mysql, &my, &[ch.clone()]), vec!["UPDATE `shop`.`people` SET `name` = 'It''s', `note` = NULL WHERE `id` = 2"]);
        assert_eq!(shown(Kind::Postgres, &Ctx { schema: Some("app".into()), ..ctx.clone() }, &[ch]), vec!["UPDATE \"app\".\"people\" SET \"name\" = 'It''s', \"note\" = NULL WHERE \"id\" = 2"]);
        // a composite key, one part NULL
        let ch = update_change(&n, &[0, 2], &rows[0], vec![(1, Value::Text("Z".into()))]).unwrap();
        assert_eq!(shown(Kind::Sqlite, &ctx, &[ch]), vec!["UPDATE \"people\" SET \"name\" = 'Z' WHERE \"id\" = 1 AND \"note\" IS NULL"]);
        // DELETE of several
        let refs: Vec<&[Value]> = rows.iter().map(|r| r.as_slice()).collect();
        let del = delete_changes(&n, &[0], &refs);
        assert_eq!(shown(Kind::Sqlite, &ctx, &del), vec!["DELETE FROM \"people\" WHERE \"id\" = 1", "DELETE FROM \"people\" WHERE \"id\" = 2"]);
        assert_eq!(shown(Kind::Mssql, &ctx, &del[..1]), vec!["DELETE FROM [dbo].[people] WHERE [id] = 1"]);
        assert!(delete_changes(&n, &[], &refs).is_empty());
        // INSERT copies of several: the key left to the database, the cut-off binary left out and counted
        let skip: HashSet<usize> = [0].into_iter().collect();
        let (ins, lost) = insert_changes(&n, &skip, &refs);
        assert_eq!(lost, 1);
        let sql = shown(Kind::Sqlite, &ctx, &ins);
        assert_eq!(sql[0], "INSERT INTO \"people\" (\"name\", \"note\", \"paid\") VALUES ('O''Neil', NULL, 1)");
        assert_eq!(sql[1], "INSERT INTO \"people\" (\"name\", \"note\", \"paid\", \"pic\") VALUES ('Bob', 'x', 0, NULL)");
        let pg = shown(Kind::Postgres, &ctx, &ins[1..]);
        assert_eq!(pg, vec!["INSERT INTO \"public\".\"people\" (\"name\", \"note\", \"paid\", \"pic\") VALUES ('Bob', 'x', FALSE, NULL)"]);
    }

    #[test]
    fn sql_rowops_formats() {
        let col = |n: &str, cat: Cat, t: &str| Col { name: n.into(), cat, type_: t.into(), ..Default::default() };
        let cols = vec![col("id", Cat::Num, "integer"), col("name", Cat::Text, "text"), col("note", Cat::Text, "text"), col("paid", Cat::Bool, "boolean")];
        let rows = vec![vec![Value::Int(1), Value::Text("O'Neil\tJr".into()), Value::Null, Value::Bool(true)], vec![Value::Int(2), Value::Text("Bob".into()), Value::Text("a\nb".into()), Value::Bool(false)]];
        assert_eq!(tsv(&cols, &rows), "id\tname\tnote\tpaid\n1\tO'Neil Jr\tNULL\ttrue\n2\tBob\ta b\tfalse");
        let json: serde_json::Value = serde_json::from_str(&rows_text(Kind::Postgres, "json", &cols, &rows).unwrap()).unwrap();
        assert_eq!(json[0]["name"], "O'Neil\tJr");
        assert!(json[0]["note"].is_null());
        assert_eq!(json[1]["paid"], false);
        let csv = rows_text(Kind::Postgres, "csv", &cols, &rows).unwrap();
        assert!(csv.starts_with("id,name,note,paid\r\n1,O'Neil\tJr,,true\r\n2,Bob,\"a\nb\",false"), "{csv:?}");
        let ctx = Ctx { name: Some("people".into()), ..Default::default() };
        let key = vec!["id".to_string()];
        let my = Ctx { db: Some("shop".into()), ..ctx.clone() };
        let ins = rows_sql(Kind::Mysql, Some(&my), &cols, &rows, Some(&key), &[], "insert");
        assert!(ins.contains("INSERT INTO `shop`.`people` (`id`, `name`, `note`, `paid`) VALUES\n    (1, 'O''Neil\tJr', NULL, 1),\n    (2, 'Bob', 'a\nb', 0);"), "{ins}");
        let upd = rows_sql(Kind::Postgres, Some(&ctx), &cols, &rows, Some(&key), &[], "update");
        assert!(upd.contains("UPDATE \"public\".\"people\" SET \"name\" = 'O''Neil\tJr', \"note\" = NULL, \"paid\" = TRUE WHERE \"id\" = 1;"), "{upd}");
        assert!(upd.contains("WHERE \"id\" = 2;"));
        // no key: every column, with a warning; no table: a placeholder, with a warning
        let nokey = rows_sql(Kind::Sqlite, None, &cols, &rows[..1], None, &["paid".to_string()], "update");
        assert!(nokey.contains("WARNING: replace table_name") && nokey.contains("no primary key") && nokey.contains("\"note\" IS NULL") && !nokey.contains("\"paid\" ="), "{nokey}");
        // the files: CSV, JSON, Excel, SQL INSERT / UPDATE
        let dir = std::env::temp_dir().join(format!("nx-rowops-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        for (format, _, ext) in DOWNLOADS {
            let path = dir.join(format!("rows-{format}.{ext}"));
            let n = write_rows("", Kind::Sqlite, Some(&ctx), format, &cols, &rows, Some(&key), &[], &path).unwrap();
            assert_eq!(n, 2, "{format}");
            let bytes = crate::os::fs::read(&path).unwrap();
            match format {
                "xlsx" => assert!(bytes.starts_with(b"PK"), "xlsx is a zip"),
                "csv" => assert!(String::from_utf8_lossy(&bytes).starts_with("id,name,note,paid")),
                "json" => assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap().as_array().map(|a| a.len()), Some(2)),
                "insert" => assert!(String::from_utf8_lossy(&bytes).contains("INSERT INTO \"people\"")),
                _ => assert_eq!(String::from_utf8_lossy(&bytes).matches("UPDATE \"people\"").count(), 2),
            }
        }
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
