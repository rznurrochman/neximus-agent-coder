//! SQLite (legacy/server/sql/dialects/sqlite.js): one file, no databases or schemas above the tables, no users.
//! ALTER TABLE can do little, so bigger changes rebuild the table (new table, copy the rows, drop the old one,
//! rename), the way sqlite.org describes it.
use super::common::{self, as_i64, cell, diff_table, fk_action, ident_opt, opt_at, text_at, truthy};
use super::dialect::Dialect;
use super::*;
use std::sync::OnceLock;

pub struct SqliteDialect;
pub static SQLITE: SqliteDialect = SqliteDialect;

fn q(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn str_lit(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn cols(names: &[String]) -> String {
    names.iter().map(|n| q(n)).collect::<Vec<_>>().join(", ")
}

/// The indexes SQLite makes itself for UNIQUE / PRIMARY KEY constraints.
fn is_auto_index(name: &str) -> bool {
    name.starts_with("sqlite_autoindex_")
}

/// SQLite reports a default without the parentheses an expression needs when it is written back.
fn default_sql(text: &str) -> String {
    static SIMPLE: OnceLock<regex::Regex> = OnceLock::new();
    let simple = SIMPLE.get_or_init(|| {
        regex::Regex::new(r#"(?is)^([+-]?[0-9]+(\.[0-9]+)?|'(?:[^']|'')*'|"(?:[^"]|"")*"|null|true|false|current_(time|date|timestamp)|\(.*\))$"#).expect("a valid pattern")
    });
    let t = text.trim();
    if simple.is_match(t) {
        t.to_string()
    } else {
        format!("({t})")
    }
}

/// The word AUTOINCREMENT in a CREATE TABLE statement.
/// What the stored CREATE TABLE (and CREATE INDEX) statements hold that `create_table` and `index_sql` do not write.
/// Words inside quoted names, strings and comments do not count.
fn rebuild_loses(create: &str, indexes: &[String]) -> Vec<String> {
    let bare = |sql: &str| -> String {
        // the statement without its quoted names, strings and comments, upper-cased, with single spaces
        let mut out = String::with_capacity(sql.len());
        let mut it = sql.chars().peekable();
        while let Some(ch) = it.next() {
            match ch {
                '\'' | '"' | '`' => {
                    while let Some(n) = it.next() {
                        if n == ch {
                            if it.peek() == Some(&ch) {
                                it.next();
                            } else {
                                break;
                            }
                        }
                    }
                    out.push('x');
                }
                '[' => {
                    for n in it.by_ref() {
                        if n == ']' {
                            break;
                        }
                    }
                    out.push('x');
                }
                '-' if it.peek() == Some(&'-') => {
                    for n in it.by_ref() {
                        if n == '\n' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                '/' if it.peek() == Some(&'*') => {
                    it.next();
                    let mut prev = ' ';
                    for n in it.by_ref() {
                        if prev == '*' && n == '/' {
                            break;
                        }
                        prev = n;
                    }
                    out.push(' ');
                }
                '(' | ')' | ',' => {
                    out.push(' ');
                    out.push(ch);
                    out.push(' ');
                }
                c => out.extend(c.to_uppercase()),
            }
        }
        format!(" {} ", out.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let t = bare(create);
    let mut out: Vec<String> = Vec::new();
    let mut add = |found: bool, what: &str| {
        if found && !out.iter().any(|o| o == what) {
            out.push(what.to_string());
        }
    };
    add(t.contains(" CHECK ("), "CHECK constraints");
    add(t.contains(" COLLATE "), "column collations (COLLATE)");
    add(t.contains(" GENERATED ALWAYS ") || t.contains(" AS ("), "generated columns");
    add(t.contains(" WITHOUT ROWID "), "WITHOUT ROWID");
    add(t.trim_end().ends_with(" STRICT") || t.contains(" STRICT ,") || t.contains(") STRICT "), "STRICT");
    add(t.contains(" DEFERRABLE "), "deferrable foreign keys");
    add(t.contains(" ON CONFLICT "), "ON CONFLICT clauses");
    for i in indexes {
        let b = bare(i);
        add(b.contains(" WHERE "), "partial indexes (WHERE)");
        // an expression: something else than names between the brackets of the index
        let inner = b.split_once(" ( ").map(|(_, r)| r).unwrap_or("");
        add(inner.contains(" ( ") || b.contains(" COLLATE "), "indexes on expressions or with a collation");
    }
    out
}

fn has_autoincrement(sql: &str) -> bool {
    static WORD: OnceLock<regex::Regex> = OnceLock::new();
    WORD.get_or_init(|| regex::Regex::new(r"(?i)\bAUTOINCREMENT\b").expect("a valid pattern")).is_match(sql)
}

/// fk_<n>: the names table() makes up for keys (SQLite keys have none).
fn is_made_up_fk_name(name: &str) -> bool {
    name.strip_prefix("fk_").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn fk_def(f: &FkInfo) -> String {
    format!(
        "{}FOREIGN KEY ({}) REFERENCES {} ({}){}{}",
        if !f.name.is_empty() && !is_made_up_fk_name(&f.name) { format!("CONSTRAINT {} ", q(&f.name)) } else { String::new() },
        cols(&f.columns),
        q(&f.ref_table),
        cols(&f.ref_columns),
        if f.on_update != "NO ACTION" { format!(" ON UPDATE {}", f.on_update) } else { String::new() },
        if f.on_delete != "NO ACTION" { format!(" ON DELETE {}", f.on_delete) } else { String::new() },
    )
}

fn index_sql(table: &str, i: &IndexInfo) -> String {
    format!("CREATE {}INDEX {} ON {table} ({})", if i.unique { "UNIQUE " } else { "" }, q(&i.name), cols(&i.columns))
}

fn create_table(table_name: &str, spec: &TableInfo) -> String {
    let pk: Vec<&ColumnInfo> = spec.columns.iter().filter(|c| c.pk).collect();
    // AUTOINCREMENT only exists as "INTEGER PRIMARY KEY AUTOINCREMENT" on the column itself
    let inline_pk = if pk.len() == 1 && pk[0].auto_increment { Some(pk[0]) } else { None };
    let mut lines: Vec<String> = spec
        .columns
        .iter()
        .map(|c| {
            let inline = inline_pk.is_some_and(|p| std::ptr::eq(p, c));
            let mut parts = vec![q(&c.name), if inline { "INTEGER".to_string() } else { c.type_.clone() }];
            if inline {
                parts.push("PRIMARY KEY AUTOINCREMENT".into());
            }
            if !c.nullable && !inline {
                parts.push("NOT NULL".into());
            }
            if !c.default.is_empty() {
                parts.push(format!("DEFAULT {}", default_sql(&c.default)));
            }
            parts.join(" ")
        })
        .collect();
    if !pk.is_empty() && inline_pk.is_none() {
        lines.push(format!("PRIMARY KEY ({})", cols(&pk.iter().map(|c| c.name.clone()).collect::<Vec<_>>())));
    }
    for i in &spec.indexes {
        if is_auto_index(&i.name) {
            lines.push(format!("UNIQUE ({})", cols(&i.columns)));
        }
    }
    for f in &spec.foreign_keys {
        lines.push(fk_def(f));
    }
    format!("CREATE TABLE {} (\n  {}\n)", q(table_name), lines.join(",\n  "))
}

fn table_info(c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
    let table = ident_opt(ctx.name.as_deref(), "Table")?;
    let arg = [Value::Text(table.clone())];
    let head = c.exec("SELECT type, sql FROM sqlite_master WHERE name = ? AND type IN ('table', 'view')", &arg)?;
    let Some(h) = head.rows.first() else {
        return Err(SqlError::new(404, format!("{table} does not exist (any more).")));
    };
    let sql = text_at(h, 1);
    let columns = c.exec("SELECT name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?) ORDER BY cid", &arg)?;
    let index_list = c.exec("SELECT name, \"unique\", origin FROM pragma_index_list(?)", &arg)?;
    let mut indexes = Vec::new();
    for r in &index_list.rows {
        let index = text_at(r, 0);
        let info = c.exec("SELECT name FROM pragma_index_info(?) ORDER BY seqno", &[Value::Text(index.clone())])?;
        let origin = text_at(r, 2);
        indexes.push(IndexInfo {
            columns: info.rows.iter().map(|r| opt_at(r, 0).unwrap_or_else(|| "(expression)".into())).collect(),
            unique: truthy(cell(r, 1)),
            primary: origin == "pk",
            constraint: (origin == "u").then(|| index.clone()),
            name: index,
            ..Default::default()
        });
    }
    let fk_rows = c.exec("SELECT id, \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list(?) ORDER BY id, seq", &arg)?;
    let mut foreign_keys: Vec<(String, FkInfo)> = Vec::new();
    for r in &fk_rows.rows {
        let id = text_at(r, 0);
        let at = match foreign_keys.iter().position(|(k, _)| *k == id) {
            Some(at) => at,
            None => {
                let f = FkInfo { name: format!("fk_{id}"), ref_table: text_at(r, 1), on_update: fk_action(&text_at(r, 4)), on_delete: fk_action(&text_at(r, 5)), ..Default::default() };
                foreign_keys.push((id, f));
                foreign_keys.len() - 1
            }
        };
        let f = &mut foreign_keys[at].1;
        f.columns.push(text_at(r, 2));
        if let Some(to) = opt_at(r, 3) {
            f.ref_columns.push(to);
        }
    }
    let mut foreign_keys: Vec<FkInfo> = foreign_keys.into_iter().map(|(_, f)| f).collect();
    // "REFERENCES other" without columns means the other table's primary key
    for f in &mut foreign_keys {
        if !f.ref_columns.is_empty() {
            continue;
        }
        let pk = c.exec("SELECT name FROM pragma_table_info(?) WHERE pk > 0 ORDER BY pk", &[Value::Text(f.ref_table.clone())])?;
        f.ref_columns = pk.first_column();
    }
    let triggers = c.exec("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ? AND sql IS NOT NULL", &arg)?;
    let auto_increment = has_autoincrement(&sql);
    let index_sql_rows = c.exec("SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = ? AND sql IS NOT NULL", &arg)?;
    let unkept = rebuild_loses(&sql, &index_sql_rows.first_column());
    Ok(TableInfo {
        unkept,
        kind: text_at(h, 0),
        name: table,
        comment: String::new(),
        pk_name: None,
        columns: columns
            .rows
            .iter()
            .filter(|r| as_i64(cell(r, 5)) != Some(1))
            .map(|r| {
                let pk = as_i64(cell(r, 4)).unwrap_or(0);
                ColumnInfo {
                    name: text_at(r, 0),
                    type_: text_at(r, 1),
                    nullable: !truthy(cell(r, 2)),
                    default: text_at(r, 3),
                    auto_increment: auto_increment && pk == 1,
                    comment: String::new(),
                    pk: pk > 0,
                    generated: (as_i64(cell(r, 5)).unwrap_or(0) > 1).then(|| "generated".to_string()),
                    orig: None,
                }
            })
            .collect(),
        indexes,
        foreign_keys,
        triggers: triggers.first_column(),
    })
}

impl Dialect for SqliteDialect {
    fn kind(&self) -> Kind {
        Kind::Sqlite
    }
    fn has_databases(&self) -> bool {
        false
    }
    fn has_schemas(&self) -> bool {
        false
    }
    fn ddl_transactional(&self) -> bool {
        true
    }
    /// alter_sql brings its own BEGIN / COMMIT (PRAGMA foreign_keys must sit outside)
    fn own_transaction(&self) -> bool {
        true
    }
    fn no_comments(&self) -> bool {
        true
    }
    fn q(&self, name: &str) -> String {
        q(name)
    }
    fn str_lit(&self, text: &str) -> String {
        str_lit(text)
    }
    fn lit(&self, v: &Value) -> String {
        match v {
            Value::Null => "NULL".into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float_text(*f),
            Value::Bool(b) => if *b { "1" } else { "0" }.into(),
            Value::Text(s) => str_lit(s),
            Value::Bin { bytes, .. } => format!("X'{}'", hex(bytes)),
            Value::Cut { text, .. } => str_lit(text),
        }
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        Ok(q(&ident_opt(ctx.name.as_deref(), "Table")?))
    }
    fn ph(&self, _i: usize) -> String {
        "?".into()
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        format!("{sql}{} LIMIT {limit}{}", if order.is_empty() { String::new() } else { format!(" ORDER BY {order}") }, if offset > 0 { format!(" OFFSET {offset}") } else { String::new() })
    }
    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} DEFAULT VALUES")
    }
    fn begin(&self) -> &'static str {
        "BEGIN"
    }
    fn types(&self) -> &'static [&'static str] {
        &["INTEGER", "REAL", "TEXT", "BLOB", "NUMERIC", "BOOLEAN", "DATE", "DATETIME", "VARCHAR(255)"]
    }

    fn objects(&self, c: &dyn Conn, _ctx: &Ctx) -> Res<Objects> {
        let res = c.exec("SELECT type, name, tbl_name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name", &[])?;
        let of = |type_: &str| res.rows.iter().filter(|r| text_at(r, 0) == type_).collect::<Vec<_>>();
        Ok(Objects {
            tables: Some(of("table").into_iter().map(|r| ObjItem { name: text_at(r, 1), ..Default::default() }).collect()),
            views: Some(of("view").into_iter().map(|r| ObjItem { name: text_at(r, 1), ..Default::default() }).collect()),
            triggers: Some(of("trigger").into_iter().map(|r| ObjItem { name: text_at(r, 1), table: opt_at(r, 2), ..Default::default() }).collect()),
            ..Default::default()
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        table_info(c, ctx)
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        let object = ident_opt(ctx.name.as_deref(), "Name")?;
        let of_table = if ctx.kind.as_deref() == Some("table") { object.clone() } else { String::new() };
        let res = c.exec(
            "SELECT sql FROM sqlite_master WHERE (name = ? OR (tbl_name = ? AND type IN ('index', 'trigger'))) AND sql IS NOT NULL ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, name",
            &[Value::Text(object.clone()), Value::Text(of_table)],
        )?;
        if res.rows.is_empty() {
            return Err(SqlError::new(404, format!("{object} does not exist (any more).")));
        }
        Ok(res.rows.iter().map(|r| format!("{};", text_at(r, 0))).collect::<Vec<_>>().join("\n\n"))
    }

    fn completion(&self, c: &dyn Conn, _db: Option<&str>) -> Res<Completion> {
        let res = c.exec("SELECT m.name, p.name FROM sqlite_master m JOIN pragma_table_info(m.name) p WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid", &[])?;
        let mut tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in &res.rows {
            tables.entry(text_at(r, 0)).or_default().push(text_at(r, 1));
        }
        Ok(BTreeMap::from([(String::new(), tables)]))
    }

    fn er(&self, c: &dyn Conn, _ctx: &Ctx) -> Res<ErModel> {
        let columns = c.exec("SELECT m.name, p.name, p.type, p.pk > 0, NOT p.\"notnull\" FROM sqlite_master m JOIN pragma_table_info(m.name) p WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid", &[])?;
        let fks = c.exec("SELECT m.name || '.fk_' || f.id, m.name, f.\"from\", f.\"table\", f.\"to\" FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table' ORDER BY m.name, f.id, f.seq", &[])?;
        let pk_of = |table: &str| columns.rows.iter().filter(|r| text_at(r, 0) == table && truthy(cell(r, 3))).map(|r| text_at(r, 1)).collect::<Vec<_>>();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let rows = fks
            .rows
            .iter()
            .map(|r| {
                let key = text_at(r, 0);
                let n = seen.get(&key).copied().unwrap_or(0);
                seen.insert(key.clone(), n + 1);
                let to = opt_at(r, 4).unwrap_or_else(|| pk_of(&text_at(r, 3)).get(n).cloned().unwrap_or_default());
                (key, text_at(r, 1), text_at(r, 2), text_at(r, 3), to)
            })
            .collect();
        Ok(common::er_model(columns.rows.iter().map(|r| (text_at(r, 0), text_at(r, 1), text_at(r, 2), truthy(cell(r, 3)), truthy(cell(r, 4)))).collect(), rows))
    }

    fn create_sql(&self, _ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let mut out = vec![Stmt::new(create_table(&spec.name, spec))];
        out.extend(spec.indexes.iter().filter(|i| !is_auto_index(&i.name)).map(|i| Stmt::new(index_sql(&q(&spec.name), i))));
        Ok(out)
    }

    fn alter_sql(&self, _ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let d = diff_table(original, spec);
        let simple = d.columns.dropped.is_empty()
            && d.columns.changed.is_empty()
            && !d.pk_changed
            && d.foreign_keys.dropped.is_empty()
            && d.foreign_keys.added.is_empty()
            && d.columns.added.iter().all(|c| !c.pk && !c.auto_increment && (c.nullable || !c.default.is_empty()))
            && d.indexes.dropped.iter().all(|i| original.indexes.iter().rfind(|o| o.name == i.name).is_none_or(|o| o.constraint.is_none()))
            && d.indexes.added.iter().all(|i| !is_auto_index(&i.name));
        let mut out = Vec::new();
        if simple {
            let mut table = q(&original.name);
            if d.renamed_table {
                out.push(Stmt::new(format!("ALTER TABLE {table} RENAME TO {}", q(&spec.name))));
                table = q(&spec.name);
            }
            for i in &d.indexes.dropped {
                out.push(Stmt::new(format!("DROP INDEX {}", q(&i.name))));
            }
            for c in &d.columns.renamed {
                out.push(Stmt::new(format!("ALTER TABLE {table} RENAME COLUMN {} TO {}", q(c.orig.as_deref().unwrap_or_default()), q(&c.name))));
            }
            for c in &d.columns.added {
                let default = if c.default.is_empty() { String::new() } else { format!(" DEFAULT {}", default_sql(&c.default)) };
                out.push(Stmt::new(format!("ALTER TABLE {table} ADD COLUMN {} {}{}{default}", q(&c.name), c.type_, if c.nullable { "" } else { " NOT NULL" })));
            }
            for i in &d.indexes.added {
                out.push(Stmt::new(index_sql(&table, i)));
            }
            return Ok(out);
        }
        // the table is made again from what the structure editor knows of it: what it does not know would be gone
        // without a word (a CHECK that guards the data, a collation that an index and every ORDER BY rely on)
        if !original.unkept.is_empty() {
            return Err(SqlError::bad(format!(
                "This change needs SQLite to make the table again, and {} has {} that the structure editor cannot put back. Nothing was changed. Make the change with SQL instead (ALTER TABLE ... DROP COLUMN / RENAME COLUMN keep them), or rebuild the table by hand from its CREATE TABLE statement.",
                original.name,
                original.unkept.join(", ")
            )));
        }
        let temp = format!("nx_new_{}", spec.name);
        let kept: Vec<&ColumnInfo> = spec.columns.iter().filter(|c| common::orig_col(original, c).is_some()).collect();
        out.push(Stmt::new("PRAGMA foreign_keys = OFF"));
        out.push(Stmt::new("BEGIN"));
        out.push(Stmt::new(create_table(&temp, spec)));
        if !kept.is_empty() {
            let new_names: Vec<String> = kept.iter().map(|c| c.name.clone()).collect();
            let old_names: Vec<String> = kept.iter().map(|c| c.orig.clone().unwrap_or_default()).collect();
            out.push(Stmt::new(format!("INSERT INTO {} ({})\n  SELECT {} FROM {}", q(&temp), cols(&new_names), cols(&old_names), q(&original.name))));
        }
        out.push(Stmt::new(format!("DROP TABLE {}", q(&original.name))));
        out.push(Stmt::new(format!("ALTER TABLE {} RENAME TO {}", q(&temp), q(&spec.name))));
        for i in spec.indexes.iter().filter(|i| !is_auto_index(&i.name)) {
            out.push(Stmt::new(index_sql(&q(&spec.name), i)));
        }
        // dropping the table dropped its triggers; they come back as they were (they may need editing after a rename)
        for trigger in &original.triggers {
            out.push(Stmt::new(trigger.clone()));
        }
        out.push(Stmt::new("COMMIT"));
        out.push(Stmt::new("PRAGMA foreign_keys = ON"));
        Ok(out)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        let what = match kind {
            "table" => "TABLE",
            "view" => "VIEW",
            "trigger" => "TRIGGER",
            "index" => "INDEX",
            _ => return Err(SqlError::bad(format!("Cannot drop a {kind} here."))),
        };
        Ok(format!("DROP {what} {}", self.name(ctx)?))
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        Ok(format!("DELETE FROM {}", self.name(ctx)?))
    }

    /// SQLite has no analyze: the plan is always EXPLAIN QUERY PLAN.
    fn explain(&self, c: &dyn Conn, sql: &str, _analyze: bool) -> Res<Plan> {
        let res = c.exec(&format!("EXPLAIN QUERY PLAN {sql}"), &[])?;
        let ids: Vec<String> = res.rows.iter().map(|r| text_at(r, 0)).collect();
        let parents: Vec<Option<String>> = res.rows.iter().map(|r| opt_at(r, 1)).collect();
        let depths = common::tree_depths(&ids, &parents);
        Ok(Plan {
            columns: vec!["Step".into()],
            rows: res.rows.iter().zip(depths).map(|(r, depth)| PlanRow { depth, cells: vec![text_at(r, 3)] }).collect(),
            text: String::new(),
            analyzed: false,
            rolled_back: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_rebuild_says_what_it_would_lose() {
        // a plain table: nothing
        assert!(rebuild_loses("CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL DEFAULT 'check (x)', \"collate\" INT, FOREIGN KEY (name) REFERENCES u (n) ON DELETE CASCADE)", &["CREATE INDEX i ON t (name, id)".into()]).is_empty());
        let lost = rebuild_loses(
            "CREATE TABLE t (\n  id INTEGER PRIMARY KEY,\n  price REAL CHECK (price > 0), -- not negative\n  name TEXT COLLATE NOCASE,\n  total REAL GENERATED ALWAYS AS (price * 2) STORED\n) STRICT, WITHOUT ROWID",
            &["CREATE INDEX i ON t (lower(name))".into(), "CREATE INDEX j ON t (id) WHERE price > 0".into()],
        );
        for what in ["CHECK constraints", "column collations (COLLATE)", "generated columns", "WITHOUT ROWID", "STRICT", "partial indexes (WHERE)", "indexes on expressions or with a collation"] {
            assert!(lost.iter().any(|l| l == what), "{what} not in {lost:?}");
        }
        // the rebuild is refused, a change that needs none is not
        let col = |n: &str| ColumnInfo { name: n.into(), orig: Some(n.into()), type_: "TEXT".into(), nullable: true, ..Default::default() };
        let original = TableInfo { kind: "table".into(), name: "t".into(), columns: vec![col("a"), col("b")], unkept: vec!["CHECK constraints".into()], ..Default::default() };
        let d = SqliteDialect;
        let dropped = TableInfo { columns: vec![col("a")], ..original.clone() };
        let e = d.alter_sql(&Ctx::default(), &original, &dropped).unwrap_err();
        assert!(e.message.contains("CHECK constraints") && e.message.contains("Nothing was changed"), "{}", e.message);
        let added = TableInfo { columns: vec![col("a"), col("b"), ColumnInfo { name: "c".into(), type_: "TEXT".into(), nullable: true, ..Default::default() }], ..original.clone() };
        assert!(d.alter_sql(&Ctx::default(), &original, &added).is_ok());
    }
    use rusqlite::types::{Value as SqlValue, ValueRef};

    /// A Conn over an in-memory database.
    struct Mem(rusqlite::Connection);

    fn to_sql(v: &Value) -> SqlValue {
        match v {
            Value::Null => SqlValue::Null,
            Value::Bool(b) => SqlValue::Integer(*b as i64),
            Value::Int(i) => SqlValue::Integer(*i),
            Value::Float(f) => SqlValue::Real(*f),
            Value::Text(s) => SqlValue::Text(s.clone()),
            Value::Cut { text, .. } => SqlValue::Text(text.clone()),
            Value::Bin { bytes, .. } => SqlValue::Blob(bytes.clone()),
        }
    }

    fn from_sql(v: ValueRef<'_>) -> Value {
        match v {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(i) => Value::Int(i),
            ValueRef::Real(f) => Value::Float(f),
            ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::bin(b.to_vec(), true),
        }
    }

    impl Conn for Mem {
        fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult> {
            let err = |e: rusqlite::Error| SqlError::bad(e.to_string());
            let mut stmt = self.0.prepare(sql).map_err(err)?;
            let columns: Vec<Col> = stmt.column_names().into_iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect();
            let n = columns.len();
            let mut rows = stmt.query(rusqlite::params_from_iter(params.iter().map(to_sql))).map_err(err)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(err)? {
                out.push((0..n).map(|i| row.get_ref(i).map(from_sql).unwrap_or(Value::Null)).collect());
            }
            drop(rows);
            Ok(QResult { columns, rows: out, affected: Some(self.0.changes()), ..Default::default() })
        }
    }

    fn mem(sql: &str) -> Mem {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(sql).unwrap();
        Mem(c)
    }

    fn named(name: &str) -> Ctx {
        Ctx { name: Some(name.into()), kind: Some("table".into()), ..Default::default() }
    }

    const SCHEMA: &str = "
        CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL UNIQUE, age INT DEFAULT 18, total REAL GENERATED ALWAYS AS (age * 2) VIRTUAL);
        CREATE TABLE orders (id INTEGER NOT NULL, line INT NOT NULL, user_id INT REFERENCES users ON DELETE CASCADE, note TEXT DEFAULT 'n/a',
            PRIMARY KEY (id, line), CONSTRAINT fk_named FOREIGN KEY (note) REFERENCES users (email) ON UPDATE SET NULL);
        CREATE INDEX ix_orders_user ON orders (user_id);
        CREATE VIEW v_users AS SELECT id, email FROM users;
        CREATE TRIGGER tr_orders AFTER INSERT ON orders BEGIN UPDATE users SET age = age WHERE id = NEW.user_id; END;
        INSERT INTO users (email) VALUES ('a@x'), ('b@x');
        INSERT INTO orders VALUES (1, 1, 1, 'a@x'), (1, 2, 2, NULL);
    ";

    #[test]
    fn sqlcore_sqlite_quoting() {
        assert_eq!(SQLITE.q("a\"b"), "\"a\"\"b\"");
        assert_eq!(SQLITE.str_lit("it's \\"), "'it''s \\'");
        assert_eq!(SQLITE.lit(&Value::Bool(true)), "1");
        assert_eq!(SQLITE.lit(&Value::Float(3.0)), "3");
        assert_eq!(SQLITE.lit(&Value::Bin { bytes: vec![0, 255], size: 2 }), "X'00ff'");
        assert_eq!(SQLITE.lit(&Value::Text("x".into())), "'x'");
        assert_eq!(SQLITE.name(&Ctx { db: Some("main".into()), schema: Some("s".into()), name: Some("t".into()), ..Default::default() }).unwrap(), "\"t\"");
        assert!(SQLITE.name(&Ctx::default()).is_err());
        assert_eq!(SQLITE.ph(2), "?");
        assert_eq!(SQLITE.page("SELECT * FROM t", "\"a\"", 50, 100), "SELECT * FROM t ORDER BY \"a\" LIMIT 50 OFFSET 100");
        assert_eq!(SQLITE.truncate_sql(&named("t")).unwrap(), "DELETE FROM \"t\"");
        assert_eq!(SQLITE.drop_sql(&named("ix"), "index").unwrap(), "DROP INDEX \"ix\"");
        assert_eq!(SQLITE.drop_sql(&named("t"), "database").unwrap_err().message, "Cannot drop a database here.");
        assert!(SQLITE.create_database_sql("x").is_none());
        assert!(SQLITE.own_transaction() && SQLITE.no_comments());
        assert_eq!(default_sql("5"), "5");
        assert_eq!(default_sql(" 'a''b' "), "'a''b'");
        assert_eq!(default_sql("CURRENT_TIMESTAMP"), "CURRENT_TIMESTAMP");
        assert_eq!(default_sql("(1 + 2)"), "(1 + 2)");
        assert_eq!(default_sql("1 + 2"), "(1 + 2)");
        assert_eq!(default_sql("-1.5"), "-1.5");
    }

    #[test]
    fn sqlcore_sqlite_edit_statements_run() {
        let c = mem(SCHEMA);
        let changes = vec![
            Change::Update { key: vec![("id".into(), Value::Int(1))], set: vec![("age".into(), Value::Null)] },
            Change::Insert { values: vec![] },
            Change::Insert { values: vec![("email".into(), Value::Text("o'k@x".into())), ("age".into(), Value::Int(30))] },
            Change::Delete { key: vec![("id".into(), Value::Int(2))] },
        ];
        let st = common::edit_statements(&SQLITE, &named("users"), &changes).unwrap();
        assert_eq!(st[0].sql, "UPDATE \"users\" SET \"age\" = NULL WHERE \"id\" = ?");
        assert_eq!(st[2].shown, "INSERT INTO \"users\" (\"email\", \"age\") VALUES ('o''k@x', 30)");
        // the default-values insert fails on NOT NULL email: run the others
        for s in st.iter().filter(|s| s.kind != "insert" || !s.params.is_empty()) {
            let res = c.exec(&s.sql, &s.params).unwrap();
            assert_eq!(res.affected, Some(1), "{}", s.shown);
        }
        let n = c.exec("SELECT COUNT(*) FROM users WHERE age IS NULL OR email = 'o''k@x'", &[]).unwrap();
        assert_eq!(n.text(0, 0), "2");
    }

    #[test]
    fn sqlcore_sqlite_catalog() {
        let c = mem(SCHEMA);
        let o = SQLITE.objects(&c, &Ctx::default()).unwrap();
        assert_eq!(o.tables.as_ref().unwrap().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["orders", "users"]);
        assert_eq!(o.views.as_ref().unwrap()[0].name, "v_users");
        assert_eq!(o.triggers.as_ref().unwrap()[0].table.as_deref(), Some("orders"));
        assert!(o.procedures.is_none() && o.sequences.is_none());

        let users = SQLITE.table(&c, &named("users")).unwrap();
        assert_eq!(users.kind, "table");
        assert_eq!(users.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id", "email", "age", "total"]);
        assert!(users.columns[0].pk && users.columns[0].auto_increment);
        assert!(!users.columns[1].nullable && users.columns[2].nullable);
        assert_eq!(users.columns[2].default, "18");
        assert_eq!(users.columns[3].generated.as_deref(), Some("generated"));
        assert_eq!(users.columns[1].generated, None);
        let auto = users.indexes.iter().find(|i| i.name.starts_with("sqlite_autoindex_")).unwrap();
        assert!(auto.unique && auto.constraint.is_some() && !auto.primary);
        assert_eq!(auto.columns, vec!["email".to_string()]);
        assert_eq!(users.key(), Some(vec!["id".to_string()]));

        let orders = SQLITE.table(&c, &named("orders")).unwrap();
        assert_eq!(orders.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id", "line"]);
        assert!(!orders.columns[0].auto_increment);
        assert_eq!(orders.columns[3].default, "'n/a'");
        let pk_index = orders.indexes.iter().find(|i| i.primary).unwrap();
        assert_eq!(pk_index.columns, vec!["id".to_string(), "line".to_string()]);
        let ix = orders.indexes.iter().find(|i| i.name == "ix_orders_user").unwrap();
        assert!(!ix.unique && ix.constraint.is_none());
        assert_eq!(orders.foreign_keys.len(), 2);
        // REFERENCES users without columns: the key of users
        let to_users = orders.foreign_keys.iter().find(|f| f.columns == ["user_id"]).unwrap();
        assert_eq!(to_users.ref_columns, vec!["id".to_string()]);
        assert_eq!(to_users.on_delete, "CASCADE");
        assert!(to_users.name.starts_with("fk_"));
        let named_fk = orders.foreign_keys.iter().find(|f| f.columns == ["note"]).unwrap();
        assert_eq!((named_fk.ref_table.as_str(), named_fk.on_update.as_str()), ("users", "SET NULL"));
        assert_eq!(orders.triggers.len(), 1);
        assert_eq!(orders.key(), Some(vec!["id".to_string(), "line".to_string()]));

        let view = SQLITE.table(&c, &named("v_users")).unwrap();
        assert_eq!(view.kind, "view");
        assert_eq!(view.key(), None);
        let err = SQLITE.table(&c, &named("nope")).unwrap_err();
        assert_eq!((err.status, err.message.as_str()), (404, "nope does not exist (any more)."));

        let ddl = SQLITE.ddl(&c, &named("orders")).unwrap();
        assert!(ddl.starts_with("CREATE TABLE orders"));
        assert!(ddl.contains("CREATE INDEX ix_orders_user ON orders (user_id);"));
        assert!(ddl.contains("CREATE TRIGGER tr_orders"));
        let view_ddl = SQLITE.ddl(&c, &Ctx { kind: Some("view".into()), ..named("v_users") }).unwrap();
        assert_eq!(view_ddl, "CREATE VIEW v_users AS SELECT id, email FROM users;");
        assert_eq!(SQLITE.ddl(&c, &named("nope")).unwrap_err().status, 404);

        let comp = SQLITE.completion(&c, None).unwrap();
        let tables = &comp[""];
        // pragma_table_info leaves generated columns out
        assert_eq!(tables["users"], vec!["id", "email", "age"]);
        assert_eq!(tables["v_users"], vec!["id", "email"]);

        let er = SQLITE.er(&c, &Ctx::default()).unwrap();
        assert_eq!(er.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["orders", "users"]);
        assert_eq!(er.relations.len(), 2);
        let rel = er.relations.iter().find(|r| r.columns == ["user_id"]).unwrap();
        assert_eq!((rel.from.as_str(), rel.to.as_str()), ("orders", "users"));
        assert_eq!(rel.ref_columns, vec!["id".to_string()]);
        assert!(er.tables[0].columns.iter().find(|c| c.name == "user_id").unwrap().fk);
        assert!(er.tables[1].columns[0].pk);

        let plan = SQLITE.explain(&c, "SELECT * FROM orders o JOIN users u ON u.id = o.user_id WHERE u.id IN (SELECT user_id FROM orders WHERE note = 'x')", false).unwrap();
        assert_eq!(plan.columns, vec!["Step"]);
        assert!(!plan.rows.is_empty());
        assert!(plan.rows.iter().any(|r| r.depth > 0), "{:?}", plan.rows);
        assert!(plan.rows.iter().all(|r| !r.cells[0].is_empty()));
    }

    fn c(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), nullable: true, orig: Some(name.into()), ..Default::default() }
    }

    #[test]
    fn sqlcore_sqlite_create() {
        let spec = TableInfo {
            name: "items".into(),
            columns: vec![
                ColumnInfo { pk: true, auto_increment: true, nullable: false, ..c("id", "int") },
                ColumnInfo { nullable: false, default: "'x'".into(), ..c("code", "TEXT") },
                ColumnInfo { default: "1 + 2".into(), ..c("n", "INTEGER") },
                c("user_id", "INTEGER"),
            ],
            indexes: vec![IndexInfo { name: "ix_code".into(), columns: vec!["code".into()], unique: true, ..Default::default() }],
            foreign_keys: vec![FkInfo { name: "fk_0".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], on_update: "NO ACTION".into(), on_delete: "SET NULL".into(), ..Default::default() }],
            ..Default::default()
        };
        let spec = common::clean_spec(&spec).unwrap();
        let st = SQLITE.create_sql(&Ctx::default(), &spec).unwrap();
        assert_eq!(
            st[0].sql,
            "CREATE TABLE \"items\" (\n  \"id\" INTEGER PRIMARY KEY AUTOINCREMENT,\n  \"code\" TEXT NOT NULL DEFAULT 'x',\n  \"n\" INTEGER DEFAULT (1 + 2),\n  \"user_id\" INTEGER,\n  FOREIGN KEY (\"user_id\") REFERENCES \"users\" (\"id\") ON DELETE SET NULL\n)"
        );
        assert_eq!(st[1].sql, "CREATE UNIQUE INDEX \"ix_code\" ON \"items\" (\"code\")");
        let db = mem(SCHEMA);
        for s in &st {
            db.exec(&s.sql, &[]).unwrap();
        }
        let back = SQLITE.table(&db, &named("items")).unwrap();
        assert!(back.columns[0].pk && back.columns[0].auto_increment);
        assert_eq!(back.columns[2].default, "1 + 2");
        // a key of two columns is a table constraint; a named key keeps its name
        let mut two = spec.clone();
        two.name = "pairs".into();
        two.columns[0].auto_increment = false;
        two.columns[1].pk = true;
        two.foreign_keys[0].name = "to_users".into();
        let st = SQLITE.create_sql(&Ctx::default(), &two).unwrap();
        assert!(st[0].sql.contains("  \"id\" int NOT NULL,\n"));
        assert!(st[0].sql.contains("PRIMARY KEY (\"id\", \"code\")"));
        assert!(st[0].sql.contains("CONSTRAINT \"to_users\" FOREIGN KEY"));
        for s in &st {
            db.exec(&s.sql.replace("\"ix_code\"", "\"ix_code2\""), &[]).unwrap();
        }
    }

    /// The editor's copy of a loaded table, every item with its orig.
    fn editable(t: &TableInfo) -> TableInfo {
        let mut s = t.clone();
        for col in &mut s.columns {
            col.orig = Some(col.name.clone());
        }
        s.indexes.retain(|i| !i.primary);
        for i in &mut s.indexes {
            i.orig = Some(i.name.clone());
        }
        for f in &mut s.foreign_keys {
            f.orig = Some(f.name.clone());
        }
        s
    }

    fn run(db: &Mem, st: &[Stmt]) {
        for s in st {
            db.exec(&s.sql, &[]).unwrap_or_else(|e| panic!("{e}\n{}", s.sql));
        }
    }

    #[test]
    fn sqlcore_sqlite_alter_simple() {
        let db = mem(SCHEMA);
        let original = SQLITE.table(&db, &named("orders")).unwrap();
        assert!(SQLITE.alter_sql(&Ctx::default(), &original, &common::clean_spec(&editable(&original)).unwrap()).unwrap().is_empty());
        let mut s = editable(&original);
        s.name = "orders2".into();
        s.columns[3].name = "remark".into();
        s.columns.push(ColumnInfo { orig: None, nullable: false, default: "0".into(), ..c("qty", "INT") });
        s.indexes.retain(|i| i.name != "ix_orders_user");
        s.indexes.push(IndexInfo { name: "ix_qty".into(), columns: vec!["qty".into()], ..Default::default() });
        // the key on note follows the rename
        s.foreign_keys.iter_mut().filter(|f| f.columns == ["note"]).for_each(|f| f.columns = vec!["remark".into()]);
        let spec = common::clean_spec(&s).unwrap();
        let st = SQLITE.alter_sql(&Ctx::default(), &original, &spec).unwrap();
        let sql: Vec<&str> = st.iter().map(|s| s.sql.as_str()).collect();
        assert_eq!(
            sql,
            vec![
                "ALTER TABLE \"orders\" RENAME TO \"orders2\"",
                "DROP INDEX \"ix_orders_user\"",
                "ALTER TABLE \"orders2\" RENAME COLUMN \"note\" TO \"remark\"",
                "ALTER TABLE \"orders2\" ADD COLUMN \"qty\" INT NOT NULL DEFAULT 0",
                "CREATE INDEX \"ix_qty\" ON \"orders2\" (\"qty\")",
            ]
        );
        run(&db, &st);
        let after = SQLITE.table(&db, &named("orders2")).unwrap();
        assert_eq!(after.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id", "line", "user_id", "remark", "qty"]);
    }

    #[test]
    fn sqlcore_sqlite_alter_rebuild() {
        let db = mem(SCHEMA);
        let original = SQLITE.table(&db, &named("orders")).unwrap();
        // drop a column, change a type, move the key: the table is rebuilt
        let mut s = editable(&original);
        s.columns.retain(|c| c.name != "line");
        s.columns[0].pk = true;
        s.columns.iter_mut().filter(|c| c.name == "note").for_each(|c| {
            c.type_ = "VARCHAR(20)".into();
            c.name = "remark".into();
        });
        s.foreign_keys.iter_mut().filter(|f| f.columns == ["note"]).for_each(|f| f.columns = vec!["remark".into()]);
        s.columns.push(ColumnInfo { orig: None, ..c("extra", "TEXT") });
        // unique constraint of the table: written into the CREATE TABLE
        s.indexes.push(IndexInfo { name: "sqlite_autoindex_orders_9".into(), columns: vec!["extra".into()], unique: true, ..Default::default() });
        let spec = common::clean_spec(&s).unwrap();
        let st = SQLITE.alter_sql(&Ctx::default(), &original, &spec).unwrap();
        let sql: Vec<&str> = st.iter().map(|s| s.sql.as_str()).collect();
        assert_eq!(sql[0], "PRAGMA foreign_keys = OFF");
        assert_eq!(sql[1], "BEGIN");
        assert!(sql[2].starts_with("CREATE TABLE \"nx_new_orders\" (\n  \"id\" INTEGER NOT NULL,"), "{}", sql[2]);
        assert!(sql[2].contains("PRIMARY KEY (\"id\")"));
        assert!(sql[2].contains("UNIQUE (\"extra\")"));
        assert!(sql[2].contains("FOREIGN KEY (\"user_id\") REFERENCES \"users\" (\"id\") ON DELETE CASCADE"));
        assert_eq!(sql[3], "INSERT INTO \"nx_new_orders\" (\"id\", \"user_id\", \"remark\")\n  SELECT \"id\", \"user_id\", \"note\" FROM \"orders\"");
        assert_eq!(sql[4], "DROP TABLE \"orders\"");
        assert_eq!(sql[5], "ALTER TABLE \"nx_new_orders\" RENAME TO \"orders\"");
        assert_eq!(sql[6], "CREATE INDEX \"ix_orders_user\" ON \"orders\" (\"user_id\")");
        assert!(sql[7].starts_with("CREATE TRIGGER tr_orders"));
        assert_eq!(&sql[8..], &["COMMIT", "PRAGMA foreign_keys = ON"]);
        // the new key is id alone: keep one row per id
        db.exec("DELETE FROM orders WHERE line = 2", &[]).unwrap();
        run(&db, &st);
        let after = SQLITE.table(&db, &named("orders")).unwrap();
        assert_eq!(after.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["id", "user_id", "remark", "extra"]);
        assert_eq!(after.columns[2].type_, "VARCHAR(20)");
        assert_eq!(after.key(), Some(vec!["id".to_string()]));
        assert_eq!(after.triggers.len(), 1);
        assert_eq!(db.exec("SELECT remark FROM orders", &[]).unwrap().text(0, 0), "a@x");
        assert_eq!(db.exec("PRAGMA foreign_keys", &[]).unwrap().text(0, 0), "1");

        // a new NOT NULL column without a default also needs the rebuild
        let o2 = SQLITE.table(&db, &named("users")).unwrap();
        let mut s2 = editable(&o2);
        s2.columns.push(ColumnInfo { orig: None, nullable: false, ..c("x", "INT") });
        // (users has a generated column, whose expression the editor does not know: its rebuild is refused)
        let refused = SQLITE.alter_sql(&Ctx::default(), &o2, &common::clean_spec(&s2).unwrap()).unwrap_err();
        assert!(refused.message.contains("generated columns"), "{}", refused.message);
        let st2 = SQLITE.alter_sql(&Ctx::default(), &TableInfo { unkept: Vec::new(), ..o2.clone() }, &common::clean_spec(&s2).unwrap()).unwrap();
        assert_eq!(st2[0].sql, "PRAGMA foreign_keys = OFF");
    }
}
