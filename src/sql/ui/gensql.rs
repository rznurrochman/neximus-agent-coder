//! Generate SQL: statements for a table (CREATE, SELECT, INSERT, UPDATE, DELETE, UPSERT), for selected grid rows,
//! the DDL of a whole database, the dialect converter and the editable type mapping. Everything goes to an editor;
//! nothing runs by itself.
use super::kit::{self, Step};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::dialect::dialect;
use crate::views::sql::sqlcore::gensql::{self, Gen};
use crate::views::sql::sqlcore::typemap::{self, Rule};
use crate::views::sql::sqlcore::{convert, manager, Col, Ctx, Kind, Res, TableInfo, Value};
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The engine of a connection (connected or not).
fn kind_of(conn: &str) -> Option<Kind> {
    manager::live(conn)
        .ok()
        .map(|l| l.kind)
        .or_else(|| menu::conn(conn).and_then(|c| c.kind))
}

fn title_of(what: &str, ctx: &Ctx) -> String {
    format!("{} {}", what.to_uppercase(), ctx.name_str())
}

/// A statement for the table / view of ctx. what: create | select | insert | update | delete | upsert
pub fn table_sql(conn: &str, ctx: &Ctx, kind: &str, what: &str) {
    let (id, ctx2, object, what2) = (
        conn.to_string(),
        ctx.clone(),
        kind.to_string(),
        what.to_string(),
    );
    kit::bg(move || generate_table(&id, &ctx2, &object, &what2), {
        let (id, ctx, what) = (conn.to_string(), ctx.clone(), what.to_string());
        move |r: Res<String>| match r {
            Ok(text) => {
                menu::open_editor(
                    Some(id),
                    ctx.db.clone(),
                    &text,
                    Some(title_of(&what, &ctx)),
                    None,
                );
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    });
}

/// The text table_sql puts in the editor (on a worker thread).
pub fn generate_table(conn: &str, ctx: &Ctx, object: &str, what: &str) -> Res<String> {
    let (live, c) = manager::main(conn, ctx.db.as_deref())?;
    gensql::table_statement(
        &c,
        live.dialect(),
        live.kind,
        ctx,
        if object.is_empty() { "table" } else { object },
        what,
    )
}

// ---------- rows of a grid ----------

/// INSERT / UPDATE / DELETE for exactly these rows (by key; warns when there is none). what: insert | update | delete
pub fn rows_sql(
    conn: &str,
    ctx: Option<Ctx>,
    columns: Vec<Col>,
    rows: Vec<Vec<Value>>,
    key: Option<Vec<String>>,
    what: &str,
) {
    let Some(kind) = kind_of(conn) else {
        return crate::views::toast_error("Unknown connection.");
    };
    if rows.is_empty() {
        return crate::views::toast("Select the rows to write statements for.");
    }
    let ctx = ctx.or_else(|| table_of(&columns, kind));
    let start = ["insert", "update", "delete"]
        .iter()
        .position(|w| *w == what)
        .unwrap_or(0);
    let table = ctx
        .as_ref()
        .map(|c| c.name_str().to_string())
        .unwrap_or_else(|| "(several tables)".into());
    let no_key = key.as_ref().is_none_or(|k| k.is_empty());
    let body = format!(
        r#"<Label Text="{}" Wrap="true"/>
{}
<Checkbox Name="sqlgr.multi" Text="INSERT: up to {} rows per statement" Checked="true"/>
<Label Class="bad" Wrap="true" Text="{}" Visibility="{}"/>
<Label Class="muted" Wrap="true" Text="The statements open in an editor; nothing runs until you run it."/>"#,
        esc(&format!("{} of {table}", kit::plural(rows.len(), "row", "rows"))),
        kit::field("Statement", &kit::combo_xml("sqlgr.what", &["INSERT", "UPDATE", "DELETE"], start, r#"Width="200""#)),
        gensql::BATCH,
        esc("No primary key is known for these rows: UPDATE and DELETE find each row by all of its columns (NULL-safe), and may change more than one identical row. The statements say so too."),
        if no_key { "Visible" } else { "Collapsed" }
    );
    let chosen: Rc<RefCell<Option<(String, bool)>>> = Rc::new(RefCell::new(None));
    let ch = chosen.clone();
    kit::dialog(
        "Generate SQL for rows",
        480,
        &body,
        &[("go", "Open in editor", "primary")],
        "Cancel",
        |_| {},
        move |_, c| {
            let what =
                ["insert", "update", "delete"][kit::combo(c, "sqlgr.what").clamp(0, 2) as usize];
            *ch.borrow_mut() = Some((what.to_string(), kit::checked(c, "sqlgr.multi")));
            Step::Close(1)
        },
    );
    let Some((what, multi)) = chosen.borrow_mut().take() else {
        return;
    };
    let id = conn.to_string();
    let db = ctx.as_ref().and_then(|c| c.db.clone());
    let title = format!(
        "{} {}",
        what.to_uppercase(),
        ctx.as_ref()
            .map(|c| c.name_str().to_string())
            .unwrap_or_default()
    );
    kit::bg(
        move || {
            // the table's key and computed columns, when the grid did not know them
            let info: Option<TableInfo> = ctx.as_ref().filter(|c| c.name.is_some()).and_then(|c| {
                let (live, client) = manager::main(&id, c.db.as_deref()).ok()?;
                live.dialect().table(&gensql::Clean(&client), c).ok()
            });
            let key = key.filter(|k| !k.is_empty()).or_else(|| {
                info.as_ref()
                    .and_then(|i| i.key())
                    .filter(|k| k.iter().all(|n| columns.iter().any(|c| &c.name == n)))
            });
            let skip: Vec<String> = info
                .as_ref()
                .map(|i| {
                    i.columns
                        .iter()
                        .filter(|c| c.generated.is_some())
                        .map(|c| c.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            let g = Gen::new(dialect(kind), kind);
            let (table, warn) = match &ctx {
                Some(c) => match g.name(c) {
                    Ok(n) => (n, None),
                    Err(_) => (
                        "table_name".to_string(),
                        Some(
                            "-- WARNING: replace table_name with the table these rows come from.\n",
                        ),
                    ),
                },
                None => (
                    "table_name".to_string(),
                    Some("-- WARNING: the rows do not come from one table: replace table_name.\n"),
                ),
            };
            let text = g.rows(&table, &columns, &rows, key.as_deref(), &what, multi, &skip);
            (id, format!("{}{text}", warn.unwrap_or("")))
        },
        move |(id, text): (String, String)| {
            menu::open_editor(Some(id), db, &text, Some(title), None);
        },
    );
}

/// The table a query result comes from, when every column names the same one.
fn table_of(columns: &[Col], kind: Kind) -> Option<Ctx> {
    let first = columns.first()?;
    let t = first.table.clone().filter(|t| !t.is_empty())?;
    if !columns
        .iter()
        .all(|c| c.table.as_deref() == Some(t.as_str()) && c.schema == first.schema)
    {
        return None;
    }
    Some(if kind.family() == Kind::Mysql {
        Ctx {
            db: first.schema.clone(),
            name: Some(t),
            kind: Some("table".into()),
            ..Default::default()
        }
    } else {
        Ctx {
            schema: first.schema.clone(),
            name: Some(t),
            kind: Some("table".into()),
            ..Default::default()
        }
    })
}

// ---------- the DDL of a database ----------

/// The DDL of a whole database / schema in dependency order (progress in a small dialog with Stop).
pub fn database_ddl(conn: &str, ctx: &Ctx) {
    let Ok(live) = manager::live(conn) else {
        return crate::views::toast_error("Not connected. Connect to the database first.");
    };
    let d = live.dialect();
    let mut ctx = Ctx {
        name: None,
        kind: None,
        ..ctx.clone()
    };
    if d.has_schemas() && ctx.schema.is_none() {
        ctx.schema = d.default_schema().map(String::from);
    }
    let progress = Arc::new(Mutex::new(String::from("Connecting…")));
    let result: Arc<Mutex<Option<Res<String>>>> = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let (id, ctx, progress, result, cancel) = (
            conn.to_string(),
            ctx.clone(),
            progress.clone(),
            result.clone(),
            cancel.clone(),
        );
        let kind = live.kind;
        std::thread::spawn(move || {
            let r = (|| -> Res<String> {
                let c = manager::temp(&id, ctx.db.as_deref())?;
                let d = dialect(kind);
                let d = manager::live(&id).map(|l| l.dialect()).unwrap_or(d);
                gensql::database_script(
                    &c,
                    d,
                    kind,
                    &ctx,
                    &mut |s| *progress.lock().unwrap_or_else(|e| e.into_inner()) = s.to_string(),
                    &cancel,
                )
            })();
            *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            rt::post(|| {});
        });
    }
    let what = [ctx.db.as_deref(), ctx.schema.as_deref()]
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(".");
    let body = format!(
        r#"<Label Text="{}" Wrap="true"/><Label Name="sqlddl.state" Class="muted" Text="Connecting…" Wrap="true"/>"#,
        esc(&format!(
            "Reading every object of {}…",
            if what.is_empty() {
                "the database"
            } else {
                &what
            }
        ))
    );
    let alive = Rc::new(std::cell::Cell::new(true));
    let (p2, r2, a2) = (progress.clone(), result.clone(), alive.clone());
    let r = kit::dialog(
        "Generate DDL script",
        420,
        &body,
        &[],
        "Stop",
        move |c| {
            rt::every(0.15, move || {
                if !a2.get() {
                    return false;
                }
                let label = find(c, "sqlddl.state");
                if label != R_INVALID_ID {
                    ui::set_text(label, &p2.lock().unwrap_or_else(|e| e.into_inner()));
                }
                if r2.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                    a2.set(false);
                    unsafe { Rdialog_close(c, 1) };
                    return false;
                }
                true
            });
        },
        |_, _| Step::Stay(None),
    );
    alive.set(false);
    if r != 1 {
        cancel.store(true, Ordering::SeqCst);
        return crate::views::toast("Stopped.");
    }
    let taken = result.lock().unwrap_or_else(|e| e.into_inner()).take();
    match taken {
        Some(Ok(text)) => {
            menu::open_editor(
                Some(conn.to_string()),
                ctx.db.clone(),
                &text,
                Some(format!(
                    "DDL {}",
                    if what.is_empty() {
                        "database".into()
                    } else {
                        what
                    }
                )),
                None,
            );
        }
        Some(Err(e)) => crate::views::toast_error(&e.message),
        None => {}
    }
}

// ---------- dialect conversion ----------

fn set_editor(c: Rid, name: &str, text: &str) {
    let e = find(c, name);
    if e != R_INVALID_ID {
        unsafe { Rtext_editor_set_text(e, cstr(text).as_ptr()) };
    }
}

fn editor_of(c: Rid, name: &str) -> String {
    let e = find(c, name);
    if e == R_INVALID_ID {
        String::new()
    } else {
        ui::editor_text(e)
    }
}

/// Converts DDL / simple DML to another engine's dialect (sql: the text to start with).
pub fn convert_dialog(conn: Option<String>, sql: &str) {
    kit::register_sql();
    let from = conn.as_deref().and_then(kind_of).unwrap_or(Kind::Mysql);
    let to = if from.family() == Kind::Postgres {
        Kind::Mysql
    } else {
        Kind::Postgres
    };
    let labels: Vec<&str> = Kind::ALL.iter().map(|k| k.label()).collect();
    let at = |k: Kind| Kind::ALL.iter().position(|x| *x == k).unwrap_or(0);
    let body = format!(
        r#"<WrapBox Spacing="10">{}{}<Button Text="⇄ Swap" OnClicked="sqld.btn:swap" Slot.VAlign="Bottom"/></WrapBox>
<Label Class="dim" Text="SQL to convert (CREATE TABLE / INDEX / VIEW, ALTER TABLE, SELECT, INSERT, UPDATE, DELETE)"/>
<TextEditor Name="sqlcv.in" Language="SQL" Height="190" LineNumbers="false" Wrap="true"/>
<WrapBox Spacing="8"><Button Text="Convert" Style="Primary" OnClicked="sqld.btn:convert"/><Button Text="Type mapping…" OnClicked="sqld.btn:types"/><Label Name="sqlcv.sum" Class="muted" Text="" Wrap="true" Slot.VAlign="Center"/></WrapBox>
<Label Class="dim" Text="Result (what could not be converted is marked -- NOT CONVERTED)"/>
<TextEditor Name="sqlcv.out" Language="SQL" ReadOnly="true" Height="230" LineNumbers="false" Wrap="true"/>"#,
        kit::field(
            "From",
            &kit::combo_xml("sqlcv.from", &labels, at(from), r#"Width="200""#)
        ),
        kit::field(
            "To",
            &kit::combo_xml("sqlcv.to", &labels, at(to), r#"Width="200""#)
        ),
    );
    let pick = |c: Rid, name: &str| {
        Kind::ALL[kit::combo(c, name).clamp(0, Kind::ALL.len() as i32 - 1) as usize]
    };
    let run = move |c: Rid| -> String {
        let (f, t) = (pick(c, "sqlcv.from"), pick(c, "sqlcv.to"));
        let r = convert::convert(&editor_of(c, "sqlcv.in"), f, t);
        set_editor(c, "sqlcv.out", &r.sql);
        let sum = format!(
            "{}{}{}",
            kit::plural(r.statements, "statement", "statements"),
            if r.notes > 0 {
                format!(", {} with notes", r.notes)
            } else {
                String::new()
            },
            if r.not_converted > 0 {
                format!(", {} not fully converted", r.not_converted)
            } else {
                String::new()
            }
        );
        ui::set_text(find(c, "sqlcv.sum"), &sum);
        r.sql
    };
    let out: Rc<RefCell<Option<(String, Kind)>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let text = sql.to_string();
    kit::dialog(
        "Convert SQL to another dialect",
        700,
        &body,
        &[("open", "Open in editor", "primary")],
        "Close",
        move |c| {
            set_editor(c, "sqlcv.in", &text);
            for name in ["sqlcv.from", "sqlcv.to"] {
                kit::on_combo(find(c, name), move |_| {
                    run(c);
                });
            }
            if !text.trim().is_empty() {
                run(c);
            }
        },
        move |value, c| match value {
            "convert" => {
                run(c);
                Step::Stay(None)
            }
            "swap" => {
                let (f, t) = (kit::combo(c, "sqlcv.from"), kit::combo(c, "sqlcv.to"));
                kit::set_combo(c, "sqlcv.from", t);
                kit::set_combo(c, "sqlcv.to", f);
                let result = editor_of(c, "sqlcv.out");
                if !result.trim().is_empty() {
                    set_editor(c, "sqlcv.in", &result);
                }
                run(c);
                Step::Stay(None)
            }
            "types" => {
                type_mapping_dialog(pick(c, "sqlcv.from"), pick(c, "sqlcv.to"));
                run(c);
                Step::Stay(None)
            }
            "open" => {
                let sql = run(c);
                if sql.trim().is_empty() {
                    return Step::Stay(Some("Nothing to convert.".into()));
                }
                *o2.borrow_mut() = Some((sql, pick(c, "sqlcv.to")));
                Step::Close(1)
            }
            _ => Step::Stay(None),
        },
    );
    let Some((sql, to)) = out.borrow_mut().take() else {
        return;
    };
    // the editor runs on the connection when it is of the target's engine
    let target = conn.filter(|c| kind_of(c).is_some_and(|k| k.family() == to.family()));
    menu::open_editor(
        target,
        None,
        &sql,
        Some(format!("Converted to {}", to.label())),
        None,
    );
}

// ---------- the type mapping ----------

fn family_label(k: Kind) -> &'static str {
    match k {
        Kind::Mysql => "MySQL / MariaDB / TiDB",
        Kind::Postgres => "PostgreSQL / CockroachDB",
        Kind::Sqlite => "SQLite / libSQL",
        k => k.label(),
    }
}

/// The dialog's working copy: every rule, and the rows of the engine pair shown.
struct TypeMapState {
    rules: Vec<Rule>,
    from: Kind,
    to: Kind,
    /// source type, typed by the user (not one of the common types)
    rows: Vec<(String, bool)>,
}

/// The editable type mapping (shared by the converter and the data transfer). An empty target keeps the built-in
/// mapping, shown in grey; Save puts the rules in use at once.
pub fn type_mapping_dialog(from: Kind, to: Kind) {
    let fams = typemap::FAMILIES;
    let labels: Vec<&str> = fams.iter().map(|k| family_label(*k)).collect();
    let at = |k: Kind| fams.iter().position(|x| *x == k.family()).unwrap_or(0);
    let state = Rc::new(RefCell::new(TypeMapState {
        rules: typemap::rules(),
        from: from.family(),
        to: to.family(),
        rows: Vec::new(),
    }));
    let body = format!(
        r#"<WrapBox Spacing="10">{}{}</WrapBox>
<Label Class="muted" Wrap="true" Text="{}"/>
<VBox Name="sqltm.rows" Spacing="4"/>
<WrapBox Spacing="8"><Button Text="+ Add type" OnClicked="sqld.btn:add"/><Button Text="Reset all to built-in" OnClicked="sqld.btn:resetall"/></WrapBox>"#,
        kit::field("From", &kit::combo_xml("sqltm.from", &labels, at(from), r#"Width="230""#)),
        kit::field("To", &kit::combo_xml("sqltm.to", &labels, at(to), r#"Width="230""#)),
        esc("Each source type becomes the type on the right; leave it empty for the built-in mapping (in grey). A source without parentheses matches any length, * matches anything; in the target {args} is the source's arguments, {1} and {2} the first and second."),
    );
    let s2 = state.clone();
    let s3 = state.clone();
    kit::dialog(
        "Type mapping",
        640,
        &body,
        &[("save", "Save", "primary")],
        "Cancel",
        move |c| {
            build_rows(c, &s2);
            for name in ["sqltm.from", "sqltm.to"] {
                let st = s2.clone();
                kit::on_combo(find(c, name), move |_| {
                    harvest(c, &st);
                    {
                        let mut s = st.borrow_mut();
                        s.from =
                            typemap::FAMILIES[kit::combo(c, "sqltm.from").clamp(0, 5) as usize];
                        s.to = typemap::FAMILIES[kit::combo(c, "sqltm.to").clamp(0, 5) as usize];
                    }
                    build_rows(c, &st);
                });
            }
        },
        move |value, c| {
            match value {
                "save" => {
                    harvest(c, &s3);
                    typemap::set_rules(s3.borrow().rules.clone());
                    crate::views::toast("Type mapping saved.");
                    return Step::Close(1);
                }
                "add" => {
                    harvest(c, &s3);
                    s3.borrow_mut().rows.push((String::new(), true));
                    build_rows(c, &s3);
                }
                "resetall" => {
                    let n = s3.borrow().rows.len();
                    for i in 0..n {
                        kit::set_text_of(c, &format!("sqltm.dst{i}"), "");
                    }
                }
                v if v.starts_with("reset") => {
                    kit::set_text_of(c, &format!("sqltm.dst{}", &v[5..]), "");
                }
                _ => {}
            }
            Step::Stay(None)
        },
    );
}

/// Shows the rows of the pair in the state: the family's common types, then the user's own sources.
fn build_rows(c: Rid, state: &Rc<RefCell<TypeMapState>>) {
    let host = find(c, "sqltm.rows");
    if host == R_INVALID_ID {
        return;
    }
    let mut s = state.borrow_mut();
    let (from, to) = (s.from, s.to);
    let (fs, ts) = (from.as_str(), to.as_str());
    let common: Vec<String> = typemap::common_types(from)
        .iter()
        .map(|t| t.to_string())
        .collect();
    let mut rows: Vec<(String, bool)> = common.iter().map(|t| (t.clone(), false)).collect();
    for r in s.rules.iter().filter(|r| r.from == fs && r.to == ts) {
        if !rows
            .iter()
            .any(|(t, _)| typemap::normalize(t) == typemap::normalize(&r.source))
        {
            rows.push((r.source.clone(), true));
        }
    }
    // rows added in this dialog and not saved yet
    for (t, custom) in s.rows.iter().filter(|(_, c)| *c) {
        if t.is_empty()
            || !rows
                .iter()
                .any(|(x, _)| typemap::normalize(x) == typemap::normalize(t))
        {
            rows.push((t.clone(), *custom));
        }
    }
    s.rows = rows.clone();
    let rules = s.rules.clone();
    drop(s);
    ui::clear(host);
    let mut xml = String::from(
        r#"<VBox Spacing="4"><WrapBox Spacing="8"><Label Class="dim" Text="Source type" Width="190"/><Label Class="dim" Text="Becomes"/></WrapBox>"#,
    );
    for (i, (src, custom)) in rows.iter().enumerate() {
        let b = if src.is_empty() {
            typemap::Mapped::default()
        } else {
            typemap::builtin(from, to, src)
        };
        let source = if *custom {
            format!(
                r#"<TextInput Name="sqltm.src{i}" Width="190" Placeholder="type, e.g. varchar(*)"/>"#
            )
        } else {
            format!(
                r#"<Label Class="mono" Text="{}" Width="190" Slot.VAlign="Center"/>"#,
                esc(src)
            )
        };
        xml.push_str(&format!(
            r#"<WrapBox Spacing="8">{source}<TextInput Name="sqltm.dst{i}" Width="200" Placeholder="{}"/><Button Text="↺" OnClicked="sqld.btn:reset{i}"/><Label Class="muted" Text="{}" Wrap="true" Width="190" Slot.VAlign="Center"/></WrapBox>"#,
            esc(&b.type_),
            esc(b.note.as_deref().unwrap_or(""))
        ));
    }
    xml.push_str("</VBox>");
    ui::add_xml(host, &xml);
    for (i, (src, custom)) in rows.iter().enumerate() {
        if *custom {
            kit::set_text_of(c, &format!("sqltm.src{i}"), src);
        }
        if let Some(r) = rules.iter().find(|r| {
            r.from == fs && r.to == ts && typemap::normalize(&r.source) == typemap::normalize(src)
        }) {
            kit::set_text_of(c, &format!("sqltm.dst{i}"), &r.target);
        }
    }
}

/// Reads the rows of the pair shown back into the state's rules.
fn harvest(c: Rid, state: &Rc<RefCell<TypeMapState>>) {
    let mut s = state.borrow_mut();
    let (from, to) = (s.from, s.to);
    let (fs, ts) = (from.as_str().to_string(), to.as_str().to_string());
    let mut mine: Vec<Rule> = Vec::new();
    let mut rows = s.rows.clone();
    for (i, (src, custom)) in rows.iter_mut().enumerate() {
        if *custom {
            *src = kit::text_of(c, &format!("sqltm.src{i}")).trim().to_string();
        }
        let dst = kit::text_of(c, &format!("sqltm.dst{i}")).trim().to_string();
        if src.is_empty() || dst.is_empty() {
            continue;
        }
        if !*custom
            && typemap::normalize(&dst)
                == typemap::normalize(&typemap::builtin(from, to, src).type_)
        {
            continue;
        }
        mine.push(Rule {
            from: fs.clone(),
            to: ts.clone(),
            source: src.clone(),
            target: dst,
        });
    }
    s.rows = rows;
    s.rules.retain(|r| !(r.from == fs && r.to == ts));
    s.rules.extend(mine);
}

// ---------- self-test ----------

/// Headless self-test (sqlui::selftest): every statement kind against the throwaway table `customers`, the DDL
/// script, a conversion, and each dialog once.
pub fn selftest(conn: &str) {
    let ctx = Ctx {
        name: Some("customers".into()),
        kind: Some("table".into()),
        ..Default::default()
    };
    let mut ok = Vec::new();
    for what in gensql::TABLE_KINDS {
        let (id, c2) = (conn.to_string(), ctx.clone());
        match kit::wait(move || generate_table(&id, &c2, "table", what)) {
            Ok(t) if !t.trim().is_empty() => ok.push(what),
            Ok(_) => eprintln!("sql selftest: gensql {what} is empty"),
            Err(e) => eprintln!("sql selftest: gensql {what} failed: {}", e.message),
        }
    }
    let id = conn.to_string();
    let ddl = kit::wait(move || -> Res<String> {
        let (live, c) = manager::main(&id, None)?;
        gensql::database_script(
            &c,
            live.dialect(),
            live.kind,
            &Ctx::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
    });
    let ddl_ok = match &ddl {
        Ok(t) => {
            t.contains("CREATE TABLE")
                && t.find("\"customers\"").or(t.find("customers")) < t.find("orders")
        }
        Err(e) => {
            eprintln!("sql selftest: gensql ddl failed: {}", e.message);
            false
        }
    };
    let conv = convert::convert("CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(20) NOT NULL) ENGINE=InnoDB;", Kind::Mysql, Kind::Postgres);
    println!(
        "sql selftest gensql: {} ok, ddl {}, convert {}",
        ok.join("/"),
        if ddl_ok { "ok" } else { "FAILED" },
        if conv.sql.contains("GENERATED BY DEFAULT AS IDENTITY") {
            "ok"
        } else {
            "FAILED"
        }
    );
    // the screens, once each
    table_sql(conn, &ctx, "table", "create");
    let columns = vec![
        Col {
            name: "id".into(),
            type_: "INTEGER".into(),
            table: Some("customers".into()),
            ..Default::default()
        },
        Col {
            name: "name".into(),
            type_: "TEXT".into(),
            table: Some("customers".into()),
            ..Default::default()
        },
    ];
    rows_sql(
        conn,
        Some(ctx.clone()),
        columns.clone(),
        vec![vec![Value::Int(1), Value::Text("Ann".into())]],
        Some(vec!["id".into()]),
        "update",
    );
    rows_sql(
        conn,
        None,
        columns,
        vec![vec![Value::Int(1), Value::Null]],
        None,
        "delete",
    );
    database_ddl(conn, &Ctx::default());
    convert_dialog(
        Some(conn.to_string()),
        "SELECT TOP 5 name FROM customers WHERE ISNULL(email, '') = '';",
    );
    type_mapping_dialog(Kind::Mysql, Kind::Postgres);
}
