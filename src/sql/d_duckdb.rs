//! DuckDB: one database file with schemas (main by default). The catalog comes from duckdb_tables(),
//! duckdb_columns(), duckdb_constraints(), duckdb_indexes(), duckdb_views(), duckdb_sequences() and
//! duckdb_functions() (macros); DDL from their sql columns; plans from EXPLAIN (FORMAT JSON) where the version has
//! it, else the text of EXPLAIN. No sessions and no users. Lists are read joined with chr(31).
use super::common::{self, as_bool, as_i64, cell, diff_table, ident, ident_opt, opt_at, text_at};
use super::dialect::Dialect;
use super::drv_duckdb::lit;
use super::*;

pub struct DuckdbDialect;
pub static DUCKDB: DuckdbDialect = DuckdbDialect;

pub fn dialect() -> &'static dyn Dialect {
    &DUCKDB
}

const SEP: char = '\u{1f}';

fn q(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn str_lit(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn schema_of(ctx: &Ctx) -> &str {
    ctx.schema.as_deref().filter(|s| !s.is_empty()).unwrap_or("main")
}

fn qualified(ctx: &Ctx, name: Option<&str>) -> Res<String> {
    Ok(format!("{}.{}", q(&ident(schema_of(ctx), "Schema")?), q(&ident_opt(name, "Table")?)))
}

fn list(v: Option<String>) -> Vec<String> {
    v.map(|s| s.split(SEP).filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default()
}

fn cols(names: &[String]) -> String {
    names.iter().map(|n| q(n)).collect::<Vec<_>>().join(", ")
}

fn t(s: &str) -> Value {
    Value::Text(s.to_string())
}

/// The sequence that stands in for an auto-increment column (DuckDB has no SERIAL).
fn seq_name(table: &str, column: &str) -> String {
    format!("{table}_{column}_seq")
}

fn column_def(ctx: &Ctx, table: &str, c: &ColumnInfo) -> String {
    let mut s = format!("{} {}", q(&c.name), c.type_);
    if let Some(g) = c.generated.as_deref().filter(|g| !g.is_empty()) {
        s.push_str(&format!(" GENERATED ALWAYS AS ({g}) VIRTUAL"));
    } else if c.auto_increment {
        s.push_str(&format!(" DEFAULT nextval({})", str_lit(&format!("{}.{}", schema_of(ctx), seq_name(table, &c.name)))));
    } else if !c.default.is_empty() {
        s.push_str(&format!(" DEFAULT {}", c.default));
    }
    if !c.nullable {
        s.push_str(" NOT NULL");
    }
    s
}

fn fk_def(ctx: &Ctx, f: &FkInfo) -> String {
    format!("FOREIGN KEY ({}) REFERENCES {}.{} ({})", cols(&f.columns), q(f.ref_schema.as_deref().filter(|s| !s.is_empty()).unwrap_or(schema_of(ctx))), q(&f.ref_table), cols(&f.ref_columns))
}

fn index_sql(table: &str, i: &IndexInfo) -> Res<String> {
    Ok(format!("CREATE {}INDEX {} ON {table} ({})", if i.unique { "UNIQUE " } else { "" }, q(&i.name), cols(&i.columns)))
}

fn table_info(c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
    let schema = schema_of(ctx).to_string();
    let name = ident_opt(ctx.name.as_deref(), "Table")?;
    let args = [t(&schema), t(&name)];
    let head = c.exec(
        "SELECT 'table', comment FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2 UNION ALL SELECT 'view', comment FROM duckdb_views() WHERE database_name = current_database() AND schema_name = $1 AND view_name = $2",
        &args,
    )?;
    let Some(h) = head.rows.first() else {
        return Err(SqlError::new(404, format!("{schema}.{name} does not exist (any more).")));
    };
    let columns = c.exec(
        "SELECT column_name, data_type, is_nullable, column_default, comment FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2 ORDER BY column_index",
        &args,
    )?;
    let cons = c.exec(
        "SELECT constraint_type, array_to_string(constraint_column_names, chr(31)), referenced_table, array_to_string(referenced_column_names, chr(31)), constraint_name FROM duckdb_constraints() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2 AND constraint_type IN ('PRIMARY KEY', 'UNIQUE', 'FOREIGN KEY') ORDER BY constraint_index",
        &args,
    )?;
    let idx = c.exec("SELECT index_name, is_unique, expressions, sql FROM duckdb_indexes() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2 ORDER BY index_name", &args).unwrap_or_default();
    let pk: Vec<String> = cons.rows.iter().find(|r| text_at(r, 0) == "PRIMARY KEY").map(|r| list(opt_at(r, 1))).unwrap_or_default();
    let mut indexes: Vec<IndexInfo> = Vec::new();
    for r in cons.rows.iter().filter(|r| text_at(r, 0) != "FOREIGN KEY") {
        let primary = text_at(r, 0) == "PRIMARY KEY";
        let cname = opt_at(r, 4).unwrap_or_else(|| format!("{name}_{}", if primary { "pkey" } else { "key" }));
        indexes.push(IndexInfo { name: cname.clone(), columns: list(opt_at(r, 1)), unique: true, primary, constraint: Some(cname), ..Default::default() });
    }
    for r in &idx.rows {
        let exprs = text_at(r, 2);
        let columns = exprs.trim_matches(|c| c == '[' || c == ']').split(',').map(|s| s.trim().trim_matches('\'').trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect();
        indexes.push(IndexInfo { name: text_at(r, 0), columns, unique: as_bool(cell(r, 1)), def: opt_at(r, 3), ..Default::default() });
    }
    let foreign_keys = cons
        .rows
        .iter()
        .filter(|r| text_at(r, 0) == "FOREIGN KEY")
        .map(|r| FkInfo { name: opt_at(r, 4).unwrap_or_else(|| format!("{name}_fk")), columns: list(opt_at(r, 1)), ref_schema: None, ref_table: text_at(r, 2), ref_columns: list(opt_at(r, 3)), on_update: "NO ACTION".into(), on_delete: "NO ACTION".into(), orig: None })
        .collect();
    Ok(TableInfo { unkept: Vec::new(),
        kind: text_at(h, 0),
        name: name.clone(),
        comment: text_at(h, 1),
        pk_name: (!pk.is_empty()).then(|| format!("{name}_pkey")),
        columns: columns
            .rows
            .iter()
            .map(|r| {
                let default = text_at(r, 3);
                let auto = default.starts_with("nextval(");
                ColumnInfo { name: text_at(r, 0), type_: text_at(r, 1), nullable: as_bool(cell(r, 2)), default: if auto { String::new() } else { default }, auto_increment: auto, comment: text_at(r, 4), pk: pk.contains(&text_at(r, 0)), generated: None, orig: None }
            })
            .collect(),
        indexes,
        foreign_keys,
        triggers: Vec::new(),
    })
}

/// One node of EXPLAIN (FORMAT JSON) and its children as plan rows.
fn plan_rows(node: &serde_json::Value, depth: usize, analyze: bool, out: &mut Vec<PlanRow>) {
    let name = node.get("name").or_else(|| node.get("operator_name")).or_else(|| node.get("operator_type")).and_then(|n| n.as_str()).unwrap_or("").trim().to_string();
    let extra = node.get("extra_info");
    let field = |k: &str| extra.and_then(|e| e.get(k)).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_default();
    let details: Vec<String> = match extra {
        Some(serde_json::Value::Object(m)) => m.iter().filter(|(k, _)| k.as_str() != "Estimated Cardinality").map(|(k, v)| format!("{k}: {}", v.as_str().map(String::from).unwrap_or_else(|| v.to_string()).replace('\n', ", "))).collect(),
        Some(serde_json::Value::String(s)) => vec![s.replace('\n', ", ")],
        _ => Vec::new(),
    };
    let named = !name.is_empty();
    if named {
        let mut cells = vec![name, field("Estimated Cardinality")];
        if analyze {
            cells.push(node.get("operator_cardinality").map(|v| v.to_string()).unwrap_or_default());
            cells.push(node.get("operator_timing").and_then(|v| v.as_f64()).map(|s| format!("{:.3} ms", s * 1000.0)).unwrap_or_default());
        }
        cells.push(details.join("; "));
        out.push(PlanRow { depth, cells });
    }
    let next = if named { depth + 1 } else { depth };
    for ch in node.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
        plan_rows(ch, next, analyze, out);
    }
}

/// The JSON plan of DuckDB (a list of root nodes, or a profile object with children).
pub(crate) fn parse_plan(json: &str, analyze: bool) -> Res<Plan> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| SqlError::bad(format!("DuckDB returned a plan that cannot be read: {e}")))?;
    let mut rows = Vec::new();
    match &v {
        serde_json::Value::Array(nodes) => nodes.iter().for_each(|n| plan_rows(n, 0, analyze, &mut rows)),
        node => plan_rows(node, 0, analyze, &mut rows),
    }
    let mut columns = vec!["Operator".to_string(), "Est. rows".to_string()];
    if analyze {
        columns.extend(["Rows".to_string(), "Time".to_string()]);
    }
    columns.push("Details".into());
    let text = v.get("latency").and_then(|l| l.as_f64()).map(|l| format!("Total time: {:.3} ms", l * 1000.0)).unwrap_or_default();
    Ok(Plan { columns, rows, text, analyzed: analyze, rolled_back: false })
}

impl Dialect for DuckdbDialect {
    fn kind(&self) -> Kind {
        Kind::Duckdb
    }
    fn has_databases(&self) -> bool {
        false
    }
    fn has_schemas(&self) -> bool {
        true
    }
    fn default_schema(&self) -> Option<&'static str> {
        Some("main")
    }
    fn ddl_transactional(&self) -> bool {
        true
    }
    fn q(&self, name: &str) -> String {
        q(name)
    }
    fn str_lit(&self, text: &str) -> String {
        str_lit(text)
    }
    fn lit(&self, v: &Value) -> String {
        lit(v)
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        qualified(ctx, ctx.name.as_deref())
    }
    fn ph(&self, i: usize) -> String {
        format!("${i}")
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        format!("{sql}{} LIMIT {limit}{}", if order.is_empty() { String::new() } else { format!(" ORDER BY {order}") }, if offset > 0 { format!(" OFFSET {offset}") } else { String::new() })
    }
    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} DEFAULT VALUES")
    }
    fn begin(&self) -> &'static str {
        "BEGIN TRANSACTION"
    }
    fn types(&self) -> &'static [&'static str] {
        &["INTEGER", "BIGINT", "SMALLINT", "HUGEINT", "DOUBLE", "DECIMAL(18,3)", "BOOLEAN", "VARCHAR", "DATE", "TIME", "TIMESTAMP", "TIMESTAMPTZ", "INTERVAL", "UUID", "JSON", "BLOB", "INTEGER[]", "VARCHAR[]", "MAP(VARCHAR, VARCHAR)"]
    }

    fn databases(&self, _c: &dyn Conn) -> Res<Vec<DbItem>> {
        Ok(vec![DbItem { name: "main".into(), system: false }])
    }

    fn schemas(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT schema_name FROM duckdb_schemas() WHERE database_name = current_database() ORDER BY schema_name IN ('information_schema', 'pg_catalog'), schema_name <> 'main', schema_name", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { system: name == "information_schema" || name == "pg_catalog", name }).collect())
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let s = [t(schema_of(ctx))];
        let tables = c.exec("SELECT table_name, estimated_size, comment FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = $1 ORDER BY table_name", &s)?;
        let views = c.exec("SELECT view_name, comment FROM duckdb_views() WHERE database_name = current_database() AND schema_name = $1 AND NOT internal ORDER BY view_name", &s)?;
        let seqs = c.exec("SELECT sequence_name FROM duckdb_sequences() WHERE database_name = current_database() AND schema_name = $1 ORDER BY sequence_name", &s).unwrap_or_default();
        let macros = c.exec("SELECT DISTINCT function_name, function_type FROM duckdb_functions() WHERE database_name = current_database() AND schema_name = $1 AND NOT internal AND function_type IN ('macro', 'table_macro') ORDER BY function_name", &s).unwrap_or_default();
        Ok(Objects {
            tables: Some(tables.rows.iter().map(|r| ObjItem { name: text_at(r, 0), rows: as_i64(cell(r, 1)), comment: text_at(r, 2), ..Default::default() }).collect()),
            views: Some(views.rows.iter().map(|r| ObjItem { name: text_at(r, 0), comment: text_at(r, 1), ..Default::default() }).collect()),
            sequences: Some(seqs.first_column().into_iter().map(|name| ObjItem { name, ..Default::default() }).collect()),
            functions: Some(macros.rows.iter().map(|r| ObjItem { name: text_at(r, 0), info: if text_at(r, 1) == "table_macro" { "table macro".into() } else { "macro".into() }, ..Default::default() }).collect()),
            procedures: None,
            triggers: None,
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        table_info(c, ctx)
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        let rel = self.name(ctx)?;
        let args = [t(schema_of(ctx)), t(&ident_opt(ctx.name.as_deref(), "Name")?)];
        let one = |sql: &str| -> Res<String> {
            let res = c.exec(sql, &args)?;
            let text: Vec<String> = res.rows.iter().filter_map(|r| opt_at(r, 0)).map(|s| if s.trim_end().ends_with(';') { s } else { format!("{s};") }).collect();
            if text.is_empty() {
                Err(SqlError::new(404, format!("{rel} does not exist (any more).")))
            } else {
                Ok(text.join("\n\n"))
            }
        };
        match ctx.kind.as_deref().unwrap_or("table") {
            "view" => one("SELECT sql FROM duckdb_views() WHERE database_name = current_database() AND schema_name = $1 AND view_name = $2"),
            "sequence" => {
                let res = c.exec("SELECT start_value, increment_by, min_value, max_value, cycle FROM duckdb_sequences() WHERE database_name = current_database() AND schema_name = $1 AND sequence_name = $2", &args)?;
                let r = res.rows.first().ok_or_else(|| SqlError::new(404, format!("{rel} does not exist (any more).")))?;
                Ok(format!("CREATE SEQUENCE {rel} START WITH {} INCREMENT BY {} MINVALUE {} MAXVALUE {}{};", text_at(r, 0), text_at(r, 1), text_at(r, 2), text_at(r, 3), if as_bool(cell(r, 4)) { " CYCLE" } else { "" }))
            }
            "function" => {
                let res = c.exec("SELECT function_type, array_to_string(parameters, ', '), macro_definition FROM duckdb_functions() WHERE database_name = current_database() AND schema_name = $1 AND function_name = $2 AND NOT internal", &args)?;
                let defs: Vec<String> = res.rows.iter().map(|r| format!("CREATE OR REPLACE MACRO {rel}({}) AS {}{};", text_at(r, 1), if text_at(r, 0) == "table_macro" { "TABLE " } else { "" }, text_at(r, 2))).collect();
                if defs.is_empty() {
                    Err(SqlError::new(404, format!("{rel} does not exist (any more).")))
                } else {
                    Ok(defs.join("\n\n"))
                }
            }
            _ => {
                let table = one("SELECT sql FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2")?;
                let indexes = one("SELECT sql FROM duckdb_indexes() WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2 AND sql IS NOT NULL").unwrap_or_default();
                Ok([table, indexes].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"))
            }
        }
    }

    fn completion(&self, c: &dyn Conn, _db: Option<&str>) -> Res<Completion> {
        let res = c.exec("SELECT schema_name, table_name, column_name FROM duckdb_columns() WHERE database_name = current_database() AND NOT internal ORDER BY schema_name, table_name, column_index LIMIT 60000", &[])?;
        let mut schemas: Completion = BTreeMap::new();
        for r in &res.rows {
            schemas.entry(text_at(r, 0)).or_default().entry(text_at(r, 1)).or_default().push(text_at(r, 2));
        }
        Ok(schemas)
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        let s = [t(schema_of(ctx))];
        let columns = c.exec(
            "SELECT c.table_name, c.column_name, c.data_type, EXISTS (SELECT 1 FROM duckdb_constraints() k WHERE k.database_name = c.database_name AND k.schema_name = c.schema_name AND k.table_name = c.table_name AND k.constraint_type = 'PRIMARY KEY' AND list_contains(k.constraint_column_names, c.column_name)), c.is_nullable \
             FROM duckdb_columns() c JOIN duckdb_tables() t ON t.database_name = c.database_name AND t.schema_name = c.schema_name AND t.table_name = c.table_name WHERE c.database_name = current_database() AND c.schema_name = $1 ORDER BY c.table_name, c.column_index",
            &s,
        )?;
        let fks = c.exec(
            "SELECT table_name, array_to_string(constraint_column_names, chr(31)), referenced_table, array_to_string(referenced_column_names, chr(31)), constraint_index FROM duckdb_constraints() WHERE database_name = current_database() AND schema_name = $1 AND constraint_type = 'FOREIGN KEY' ORDER BY table_name, constraint_index",
            &s,
        )?;
        let mut rels = Vec::new();
        for r in &fks.rows {
            let key = format!("{}.fk_{}", text_at(r, 0), text_at(r, 4));
            for (from, to) in list(opt_at(r, 1)).into_iter().zip(list(opt_at(r, 3))) {
                rels.push((key.clone(), text_at(r, 0), from, text_at(r, 2), to));
            }
        }
        Ok(common::er_model(columns.rows.iter().map(|r| (text_at(r, 0), text_at(r, 1), text_at(r, 2), as_bool(cell(r, 3)), as_bool(cell(r, 4)))).collect(), rels))
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let table = qualified(ctx, Some(&spec.name))?;
        let mut out = Vec::new();
        for c in spec.columns.iter().filter(|c| c.auto_increment) {
            out.push(Stmt::new(format!("CREATE SEQUENCE IF NOT EXISTS {}.{}", q(schema_of(ctx)), q(&seq_name(&spec.name, &c.name)))));
        }
        let pk: Vec<String> = spec.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        let mut lines: Vec<String> = spec.columns.iter().map(|c| column_def(ctx, &spec.name, c)).collect();
        if !pk.is_empty() {
            lines.push(format!("PRIMARY KEY ({})", cols(&pk)));
        }
        lines.extend(spec.foreign_keys.iter().map(|f| fk_def(ctx, f)));
        out.push(Stmt::new(format!("CREATE TABLE {table} (\n  {}\n)", lines.join(",\n  "))));
        for i in &spec.indexes {
            out.push(Stmt::new(index_sql(&table, i)?));
        }
        if !spec.comment.is_empty() {
            out.push(Stmt::new(format!("COMMENT ON TABLE {table} IS {}", str_lit(&spec.comment))));
        }
        for c in spec.columns.iter().filter(|c| !c.comment.is_empty()) {
            out.push(Stmt::new(format!("COMMENT ON COLUMN {table}.{} IS {}", q(&c.name), str_lit(&c.comment))));
        }
        Ok(out)
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let d = diff_table(original, spec);
        if d.pk_changed || !d.foreign_keys.added.is_empty() || !d.foreign_keys.dropped.is_empty() {
            return Err(SqlError::bad("DuckDB cannot change the primary or foreign keys of an existing table: create a new table and copy the rows."));
        }
        let mut out = Vec::new();
        let mut table = qualified(ctx, Some(&original.name))?;
        if d.renamed_table {
            out.push(Stmt::new(format!("ALTER TABLE {table} RENAME TO {}", q(&spec.name))));
            table = qualified(ctx, Some(&spec.name))?;
        }
        for i in d.indexes.dropped.iter() {
            if i.constraint.is_some() {
                return Err(SqlError::bad(format!("DuckDB cannot drop the constraint \"{}\" of an existing table.", i.name)));
            }
            out.push(Stmt::new(format!("DROP INDEX {}.{}", q(schema_of(ctx)), q(&i.name))));
        }
        for c in &d.columns.dropped {
            out.push(Stmt::new(format!("ALTER TABLE {table} DROP COLUMN {}", q(&c.name))));
        }
        for c in &d.columns.renamed {
            out.push(Stmt::new(format!("ALTER TABLE {table} RENAME COLUMN {} TO {}", q(c.orig.as_deref().unwrap_or_default()), q(&c.name))));
        }
        for c in &d.columns.changed {
            let Some(o) = common::orig_col(original, c) else { continue };
            let col = q(&c.name);
            if o.auto_increment != c.auto_increment {
                return Err(SqlError::bad(format!("DuckDB cannot make the existing column \"{}\" {} auto-increment.", c.name, if c.auto_increment { "" } else { "stop being" })));
            }
            if o.type_.to_lowercase() != c.type_.to_lowercase() {
                out.push(Stmt::new(format!("ALTER TABLE {table} ALTER COLUMN {col} TYPE {}", c.type_)));
            }
            if o.default != c.default {
                out.push(Stmt::new(if c.default.is_empty() { format!("ALTER TABLE {table} ALTER COLUMN {col} DROP DEFAULT") } else { format!("ALTER TABLE {table} ALTER COLUMN {col} SET DEFAULT {}", c.default) }));
            }
            if o.nullable != c.nullable {
                out.push(Stmt::new(format!("ALTER TABLE {table} ALTER COLUMN {col} {} NOT NULL", if c.nullable { "DROP" } else { "SET" })));
            }
        }
        for c in &d.columns.added {
            if c.auto_increment {
                out.push(Stmt::new(format!("CREATE SEQUENCE IF NOT EXISTS {}.{}", q(schema_of(ctx)), q(&seq_name(&spec.name, &c.name)))));
            }
            out.push(Stmt::new(format!("ALTER TABLE {table} ADD COLUMN {}", column_def(ctx, &spec.name, c))));
        }
        for i in &d.indexes.added {
            out.push(Stmt::new(index_sql(&table, i)?));
        }
        if d.comment_changed {
            out.push(Stmt::new(format!("COMMENT ON TABLE {table} IS {}", if spec.comment.is_empty() { "NULL".into() } else { str_lit(&spec.comment) })));
        }
        for c in &d.columns.commented {
            out.push(Stmt::new(format!("COMMENT ON COLUMN {table}.{} IS {}", q(&c.name), if c.comment.is_empty() { "NULL".into() } else { str_lit(&c.comment) })));
        }
        Ok(out)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        let what = match kind {
            "schema" => return Ok(format!("DROP SCHEMA {}", q(&ident_opt(ctx.schema.as_deref(), "Schema")?))),
            "table" => "TABLE",
            "view" => "VIEW",
            "sequence" => "SEQUENCE",
            "function" => "MACRO",
            _ => return Err(SqlError::bad(format!("Cannot drop a {kind} here."))),
        };
        Ok(format!("DROP {what} {}", self.name(ctx)?))
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        Ok(format!("TRUNCATE {}", self.name(ctx)?))
    }

    fn create_schema_sql(&self, schema: &str) -> Option<Res<String>> {
        Some(ident(schema, "Schema").map(|s| format!("CREATE SCHEMA {}", q(&s))))
    }

    /// EXPLAIN (FORMAT JSON) (DuckDB 1.1 and later), else the text tree of EXPLAIN, one row per line.
    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        let json = c.exec(&format!("EXPLAIN ({}FORMAT JSON) {sql}", if analyze { "ANALYZE, " } else { "" }), &[]);
        if let Ok(res) = json {
            let text: String = res.rows.iter().map(|r| text_at(r, r.len().saturating_sub(1))).collect();
            if let Ok(p) = parse_plan(&text, analyze) {
                return Ok(p);
            }
        }
        let res = c.exec(&format!("EXPLAIN {}{sql}", if analyze { "ANALYZE " } else { "" }), &[])?;
        let text: Vec<String> = res.rows.iter().map(|r| text_at(r, r.len().saturating_sub(1))).collect();
        let rows = text.join("\n").lines().filter(|l| !l.trim().is_empty()).map(|l| PlanRow { depth: 0, cells: vec![l.to_string()] }).collect();
        Ok(Plan { columns: vec!["Plan".into()], rows, text: String::new(), analyzed: analyze, rolled_back: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx { schema: Some("main".into()), name: Some("t".into()), ..Default::default() }
    }

    fn c(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), nullable: true, orig: Some(name.into()), ..Default::default() }
    }

    #[test]
    fn sql_duckdb_dialect() {
        let d = &DUCKDB;
        assert_eq!(d.name(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap(), "\"main\".\"t\"");
        assert_eq!(d.ph(2), "$2");
        assert_eq!(d.lit(&Value::Text("o'k".into())), "'o''k'");
        assert_eq!(d.drop_sql(&ctx(), "function").unwrap(), "DROP MACRO \"main\".\"t\"");
        assert_eq!(d.truncate_sql(&ctx()).unwrap(), "TRUNCATE \"main\".\"t\"");
        assert!(!d.has_databases() && d.has_schemas() && !d.has_sessions() && !d.has_users() && d.create_database_sql("x").is_none());
        let edits = common::edit_statements(d, &ctx(), &[Change::Update { key: vec![("id".into(), Value::Int(1))], set: vec![("a".into(), Value::Text("x".into()))] }]).unwrap();
        assert_eq!(super::super::drv_duckdb::bind(&edits[0].sql, &edits[0].params), "UPDATE \"main\".\"t\" SET \"a\" = 'x' WHERE \"id\" = 1");
        let mut id = c("id", "INTEGER");
        id.pk = true;
        id.nullable = false;
        id.auto_increment = true;
        let mut name = c("name", "VARCHAR");
        name.comment = "who".into();
        let spec = TableInfo { kind: "table".into(), name: "t".into(), columns: vec![id.clone(), name.clone()], indexes: vec![IndexInfo { name: "ix_name".into(), columns: vec!["name".into()], ..Default::default() }], ..Default::default() };
        let sql: Vec<String> = d.create_sql(&ctx(), &spec).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(
            sql,
            vec![
                "CREATE SEQUENCE IF NOT EXISTS \"main\".\"t_id_seq\"",
                "CREATE TABLE \"main\".\"t\" (\n  \"id\" INTEGER DEFAULT nextval('main.t_id_seq') NOT NULL,\n  \"name\" VARCHAR,\n  PRIMARY KEY (\"id\")\n)",
                "CREATE INDEX \"ix_name\" ON \"main\".\"t\" (\"name\")",
                "COMMENT ON COLUMN \"main\".\"t\".\"name\" IS 'who'",
            ]
        );
        let original = TableInfo { kind: "table".into(), name: "t".into(), columns: vec![id.clone(), c("a", "INTEGER"), c("gone", "VARCHAR")], ..Default::default() };
        let mut e = original.clone();
        e.columns.remove(2);
        e.columns[1].name = "b".into();
        e.columns[1].type_ = "BIGINT".into();
        e.columns[1].nullable = false;
        e.columns[1].default = "0".into();
        let sql: Vec<String> = d.alter_sql(&ctx(), &original, &e).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(
            sql,
            vec![
                "ALTER TABLE \"main\".\"t\" DROP COLUMN \"gone\"",
                "ALTER TABLE \"main\".\"t\" RENAME COLUMN \"a\" TO \"b\"",
                "ALTER TABLE \"main\".\"t\" ALTER COLUMN \"b\" TYPE BIGINT",
                "ALTER TABLE \"main\".\"t\" ALTER COLUMN \"b\" SET DEFAULT 0",
                "ALTER TABLE \"main\".\"t\" ALTER COLUMN \"b\" SET NOT NULL",
            ]
        );
        let mut pk = original.clone();
        pk.columns[1].pk = true;
        assert!(d.alter_sql(&ctx(), &original, &pk).is_err());
    }

    #[test]
    fn sql_duckdb_plan() {
        let json = r#"[{"name": "PROJECTION", "children": [{"name": "FILTER", "children": [{"name": "SEQ_SCAN ", "children": [], "extra_info": {"Table": "t", "Projections": "a\nb", "Estimated Cardinality": "3"}}], "extra_info": {"Expressions": "(a > 1)", "Estimated Cardinality": "1"}}], "extra_info": {"Projections": "a"}}]"#;
        let p = parse_plan(json, false).unwrap();
        assert_eq!(p.columns, vec!["Operator", "Est. rows", "Details"]);
        assert_eq!(p.rows.iter().map(|r| (r.depth, r.cells[0].as_str())).collect::<Vec<_>>(), vec![(0, "PROJECTION"), (1, "FILTER"), (2, "SEQ_SCAN")]);
        assert_eq!(p.rows[2].cells[1], "3");
        assert_eq!(p.rows[2].cells[2], "Projections: a, b; Table: t");
        // EXPLAIN ANALYZE: a profile with the query's time and its operators below
        let json = r#"{"latency": 0.0021, "children": [{"operator_name": "SEQ_SCAN ", "operator_timing": 0.0005, "operator_cardinality": 10, "extra_info": {"Table": "t"}, "children": []}]}"#;
        let p = parse_plan(json, true).unwrap();
        assert_eq!(p.columns, vec!["Operator", "Est. rows", "Rows", "Time", "Details"]);
        assert_eq!(p.rows[0].cells, vec!["SEQ_SCAN", "", "10", "0.500 ms", "Table: t"]);
        assert_eq!(p.rows[0].depth, 0);
        assert_eq!(p.text, "Total time: 2.100 ms");
        assert!(parse_plan("not json", false).is_err());
    }
}
