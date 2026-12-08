//! SQL Server (legacy/server/sql/dialects/mssql.js). Databases hold schemas; every database gets a client of its
//! own (connected to it), so the names here are schema.object.
use super::common::{self, as_bool, as_i64, cell, diff_table, fk_action, ident, ident_opt, opt_at, privileges, text_at};
use super::dialect::Dialect;
use super::*;

pub struct MssqlDialect;
pub static MSSQL: MssqlDialect = MssqlDialect;

pub fn dialect() -> &'static dyn Dialect {
    &MSSQL
}

fn q(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn str_lit(text: &str) -> String {
    format!("N'{}'", text.replace('\'', "''"))
}

fn schema_of(ctx: &Ctx) -> &str {
    ctx.schema.as_deref().filter(|s| !s.is_empty()).unwrap_or("dbo")
}

/// [schema].[name] of the ctx's schema (dbo when none) and the given name
fn qualified(ctx: &Ctx, name: Option<&str>) -> Res<String> {
    Ok(format!("{}.{}", q(&ident(schema_of(ctx), "Schema")?), q(&ident_opt(name, "Table")?)))
}

fn cols(names: &[String]) -> String {
    names.iter().map(|n| q(n)).collect::<Vec<_>>().join(", ")
}

/// SQL Server has no RESTRICT; NO ACTION behaves the same
fn action(a: &str) -> &str {
    if a == "RESTRICT" {
        "NO ACTION"
    } else {
        a
    }
}

/// The type as it is written in DDL, from sys.columns / sys.types.
fn type_of(type_: &str, max_length: i64, precision: i64, scale: i64) -> String {
    let t = type_.to_lowercase();
    let len = |n: i64| if max_length == -1 { "max".to_string() } else { n.to_string() };
    match t.as_str() {
        "varchar" | "char" | "varbinary" | "binary" => format!("{t}({})", len(max_length)),
        "nvarchar" | "nchar" => format!("{t}({})", len(max_length / 2)),
        "decimal" | "numeric" => format!("{t}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" if scale != 7 => format!("{t}({scale})"),
        _ => t,
    }
}

fn column_def(c: &ColumnInfo) -> String {
    if let Some(expr) = c.generated.as_deref().filter(|g| *g != "computed" && !g.is_empty()) {
        return format!("{} AS {expr}", q(&c.name));
    }
    format!(
        "{} {}{} {}{}",
        q(&c.name),
        c.type_,
        if c.auto_increment { " IDENTITY(1,1)" } else { "" },
        if c.nullable { "NULL" } else { "NOT NULL" },
        if !c.default.is_empty() && !c.auto_increment { format!(" DEFAULT {}", c.default) } else { String::new() }
    )
}

fn fk_def(ctx: &Ctx, f: &FkInfo) -> String {
    let (upd, del) = (action(&f.on_update), action(&f.on_delete));
    format!(
        "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}){}{}",
        q(&f.name),
        cols(&f.columns),
        q(f.ref_schema.as_deref().filter(|s| !s.is_empty()).unwrap_or(schema_of(ctx))),
        q(&f.ref_table),
        cols(&f.ref_columns),
        if upd != "NO ACTION" { format!(" ON UPDATE {upd}") } else { String::new() },
        if del != "NO ACTION" { format!(" ON DELETE {del}") } else { String::new() },
    )
}

fn index_sql(table: &str, i: &IndexInfo) -> String {
    format!("CREATE {}INDEX {} ON {table} ({})", if i.unique { "UNIQUE " } else { "" }, q(&i.name), cols(&i.columns))
}

/// MS_Description is where SQL Server tools keep comments.
fn comment_sql(ctx: &Ctx, table: &str, column: Option<&str>, text: &str, had: bool) -> String {
    let proc = if text.is_empty() {
        "sp_dropextendedproperty"
    } else if had {
        "sp_updateextendedproperty"
    } else {
        "sp_addextendedproperty"
    };
    let value = if text.is_empty() { String::new() } else { format!(", @value = {}", str_lit(text)) };
    let level2 = column.map(|c| format!(", @level2type = N'COLUMN', @level2name = {}", str_lit(c))).unwrap_or_default();
    format!("EXEC sys.{proc} @name = N'MS_Description'{value}, @level0type = N'SCHEMA', @level0name = {}, @level1type = N'TABLE', @level1name = {}{level2}", str_lit(schema_of(ctx)), str_lit(table))
}

/// Drops the default constraint of a column, whatever SQL Server named it (it must go before the column's type
/// changes or the column is dropped).
fn drop_default_sql(table: &str, column: &str) -> String {
    format!(
        "DECLARE @df sysname = (SELECT dc.name FROM sys.default_constraints dc JOIN sys.columns c ON c.object_id = dc.parent_object_id AND c.column_id = dc.parent_column_id WHERE dc.parent_object_id = OBJECT_ID({}) AND c.name = {}); IF @df IS NOT NULL BEGIN DECLARE @s nvarchar(max) = {} + QUOTENAME(@df); EXEC sp_executesql @s END",
        str_lit(table),
        str_lit(column),
        str_lit(&format!("ALTER TABLE {table} DROP CONSTRAINT "))
    )
}

fn table_info(c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
    let rel = qualified(ctx, ctx.name.as_deref())?;
    let arg = [Value::Text(rel.clone())];
    let head = c.exec("SELECT o.type, CAST(ep.value AS nvarchar(4000)) FROM sys.objects o LEFT JOIN sys.extended_properties ep ON ep.major_id = o.object_id AND ep.minor_id = 0 AND ep.class = 1 AND ep.name = 'MS_Description' WHERE o.object_id = OBJECT_ID(@p1)", &arg)?;
    let Some(h) = head.rows.first() else {
        return Err(SqlError::new(404, format!("{rel} does not exist (any more).")));
    };
    let columns = c.exec(
        "SELECT c.name, t.name, CAST(c.max_length AS int), CAST(c.precision AS int), CAST(c.scale AS int), c.is_nullable, dc.definition, c.is_identity, c.is_computed, CAST(ep.value AS nvarchar(4000)), cc.definition \
         FROM sys.columns c JOIN sys.types t ON t.user_type_id = c.user_type_id LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
         LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
         LEFT JOIN sys.extended_properties ep ON ep.major_id = c.object_id AND ep.minor_id = c.column_id AND ep.class = 1 AND ep.name = 'MS_Description' \
         WHERE c.object_id = OBJECT_ID(@p1) ORDER BY c.column_id",
        &arg,
    )?;
    let idx = c.exec(
        "SELECT i.name, i.is_unique, i.is_primary_key, i.is_unique_constraint, c.name FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id WHERE i.object_id = OBJECT_ID(@p1) AND i.type > 0 AND ic.is_included_column = 0 ORDER BY i.name, ic.key_ordinal",
        &arg,
    )?;
    let fks = c.exec(
        "SELECT fk.name, pc.name, rs.name, rt.name, rc.name, fk.update_referential_action_desc, fk.delete_referential_action_desc FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id JOIN sys.schemas rs ON rs.schema_id = rt.schema_id JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id WHERE fk.parent_object_id = OBJECT_ID(@p1) ORDER BY fk.name, fkc.constraint_column_id",
        &arg,
    )?;
    let mut indexes: Vec<IndexInfo> = Vec::new();
    for r in &idx.rows {
        let name = text_at(r, 0);
        let at = match indexes.iter().position(|i| i.name == name) {
            Some(at) => at,
            None => {
                indexes.push(IndexInfo { unique: as_bool(cell(r, 1)), primary: as_bool(cell(r, 2)), constraint: as_bool(cell(r, 3)).then(|| name.clone()), name, ..Default::default() });
                indexes.len() - 1
            }
        };
        indexes[at].columns.push(text_at(r, 4));
    }
    let schema = schema_of(ctx).to_string();
    let mut foreign_keys: Vec<FkInfo> = Vec::new();
    for r in &fks.rows {
        let name = text_at(r, 0);
        let at = match foreign_keys.iter().position(|f| f.name == name) {
            Some(at) => at,
            None => {
                foreign_keys.push(FkInfo { name, ref_schema: opt_at(r, 2).filter(|s| *s != schema), ref_table: text_at(r, 3), on_update: fk_action(&text_at(r, 5)), on_delete: fk_action(&text_at(r, 6)), ..Default::default() });
                foreign_keys.len() - 1
            }
        };
        foreign_keys[at].columns.push(text_at(r, 1));
        foreign_keys[at].ref_columns.push(text_at(r, 4));
    }
    let pk_index = indexes.iter().find(|i| i.primary).cloned();
    let pk: Vec<String> = pk_index.as_ref().map(|i| i.columns.clone()).unwrap_or_default();
    Ok(TableInfo { unkept: Vec::new(),
        kind: if text_at(h, 0).trim() == "V" { "view" } else { "table" }.into(),
        name: ctx.name_str().to_string(),
        comment: text_at(h, 1),
        pk_name: pk_index.map(|i| i.name),
        columns: columns
            .rows
            .iter()
            .map(|r| {
                let n = |i: usize| as_i64(cell(r, i)).unwrap_or(0);
                let name = text_at(r, 0);
                ColumnInfo {
                    pk: pk.contains(&name),
                    type_: type_of(&text_at(r, 1), n(2), n(3), n(4)),
                    nullable: as_bool(cell(r, 5)),
                    default: text_at(r, 6),
                    auto_increment: as_bool(cell(r, 7)),
                    comment: text_at(r, 9),
                    generated: as_bool(cell(r, 8)).then(|| opt_at(r, 10).unwrap_or_else(|| "computed".into())),
                    orig: None,
                    name,
                }
            })
            .collect(),
        indexes,
        foreign_keys,
        triggers: Vec::new(),
    })
}

fn grant_target(scope: &GrantScope) -> Res<String> {
    let schema = if scope.schema.is_empty() { "dbo" } else { &scope.schema };
    Ok(match scope.level.as_str() {
        "table" => format!(" ON {}.{}", q(&ident(schema, "Schema")?), q(&ident(&scope.table, "Table")?)),
        "schema" => format!(" ON SCHEMA::{}", q(&ident(schema, "Schema")?)),
        _ => String::new(), // the whole (current) database
    })
}

/// A number of a plan with 6 significant digits (as toPrecision(6) in the Electron app).
fn prec6(v: &Value) -> String {
    match v {
        Value::Float(f) if f.is_finite() && *f != 0.0 => format!("{f:.5e}").parse::<f64>().map(float_text).unwrap_or_else(|_| float_text(*f)),
        other => other.full_text(),
    }
}

/// The rows of SHOWPLAN_ALL / STATISTICS PROFILE as a plan tree.
fn plan_of(res: &QResult, analyze: bool) -> Res<Plan> {
    let at = |label: &str| res.columns.iter().position(|c| c.name == label);
    let Some(stmt) = at("StmtText") else {
        return Err(SqlError::bad("SQL Server returned no plan for this statement."));
    };
    let ids: Vec<String> = res.rows.iter().map(|r| at("NodeId").map(|i| text_at(r, i)).unwrap_or_default()).collect();
    let parents: Vec<Option<String>> = res.rows.iter().map(|r| at("Parent").and_then(|i| opt_at(r, i))).collect();
    let depths = common::tree_depths(&ids, &parents);
    let mut pick = vec!["PhysicalOp", "EstimateRows", "TotalSubtreeCost"];
    if analyze {
        pick.extend(["Rows", "Executes"]);
    }
    pick.push("Argument");
    let mut columns: Vec<String> = ["Operation", "Operator", "Est. rows", "Subtree cost"].map(String::from).to_vec();
    if analyze {
        columns.extend(["Rows".to_string(), "Executes".to_string()]);
    }
    columns.push("Argument".into());
    let rows = res
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let op = text_at(r, stmt);
            let op = op.trim_start_matches(|c: char| c.is_whitespace() || c == '|');
            let op = op.strip_prefix("--").unwrap_or(op).to_string();
            let mut cells = vec![op];
            cells.extend(pick.iter().map(|p| at(p).map(|i| prec6(cell(r, i))).unwrap_or_default()));
            PlanRow { depth: depths[i], cells }
        })
        .collect();
    Ok(Plan { columns, rows, text: String::new(), analyzed: analyze, rolled_back: false })
}

/// TOP (n) after SELECT [DISTINCT] when the query can take it.
fn with_top(sql: &str, limit: usize) -> Option<String> {
    let trimmed = sql.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    let head = if lower.starts_with("select distinct ") {
        "select distinct ".len()
    } else if lower.starts_with("select ") {
        "select ".len()
    } else {
        return None;
    };
    if lower[head..].trim_start().starts_with("top") {
        return None;
    }
    Some(format!("{}TOP ({limit}) {}", &trimmed[..head], &trimmed[head..]))
}

impl Dialect for MssqlDialect {
    fn kind(&self) -> Kind {
        Kind::Mssql
    }
    fn has_databases(&self) -> bool {
        true
    }
    fn has_schemas(&self) -> bool {
        true
    }
    fn default_schema(&self) -> Option<&'static str> {
        Some("dbo")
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
        match v {
            Value::Null => "NULL".into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float_text(*f),
            Value::Bool(b) => if *b { "1" } else { "0" }.into(),
            Value::Text(s) => str_lit(s),
            Value::Bin { bytes, .. } => format!("0x{}", hex(bytes)),
            Value::Cut { text, .. } => str_lit(text),
        }
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        qualified(ctx, ctx.name.as_deref())
    }
    fn ph(&self, i: usize) -> String {
        format!("@p{i}")
    }
    /// The first page takes TOP (n) (any version, no ORDER BY needed); later pages OFFSET / FETCH (2012 and later).
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        if offset == 0 {
            if let Some(top) = with_top(sql, limit) {
                return if order.is_empty() { top } else { format!("{top} ORDER BY {order}") };
            }
        }
        format!("{sql} ORDER BY {} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY", if order.is_empty() { "(SELECT NULL)" } else { order })
    }
    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} DEFAULT VALUES")
    }
    fn begin(&self) -> &'static str {
        "BEGIN TRANSACTION"
    }
    fn commit(&self) -> &'static str {
        "IF @@TRANCOUNT > 0 COMMIT TRANSACTION"
    }
    fn rollback(&self) -> &'static str {
        "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"
    }
    fn types(&self) -> &'static [&'static str] {
        &["int", "bigint", "smallint", "tinyint", "bit", "decimal(10,2)", "float", "nvarchar(255)", "nvarchar(max)", "varchar(255)", "date", "datetime2", "datetimeoffset", "time", "uniqueidentifier", "varbinary(max)"]
    }
    fn privileges(&self) -> &'static [&'static str] {
        &["SELECT", "INSERT", "UPDATE", "DELETE", "EXECUTE", "ALTER", "CONTROL", "REFERENCES", "VIEW DEFINITION", "CREATE TABLE", "CREATE VIEW", "CREATE PROCEDURE"]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        &["database", "schema", "table"]
    }
    fn db_roles(&self) -> Option<&'static [&'static str]> {
        Some(&["db_owner", "db_datareader", "db_datawriter", "db_ddladmin", "db_securityadmin", "db_backupoperator"])
    }

    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT name, database_id FROM sys.databases WHERE state = 0 ORDER BY CASE WHEN database_id <= 4 THEN 1 ELSE 0 END, name", &[])?;
        Ok(res.rows.iter().map(|r| DbItem { name: text_at(r, 0), system: as_i64(cell(r, 1)).is_some_and(|i| i <= 4) }).collect())
    }

    fn schemas(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT name FROM sys.schemas WHERE name NOT LIKE 'db[_]%' AND name NOT IN ('guest', 'INFORMATION_SCHEMA', 'sys') ORDER BY CASE name WHEN 'dbo' THEN 0 ELSE 1 END, name", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { name, system: false }).collect())
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let res = c.exec(
            "SELECT o.name, RTRIM(o.type), (SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)), parent.name, \
             (SELECT SUM(a.total_pages) * 8192 FROM sys.partitions p JOIN sys.allocation_units a ON a.container_id = p.partition_id WHERE p.object_id = o.object_id), CAST(ep.value AS nvarchar(4000)) \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id LEFT JOIN sys.objects parent ON parent.object_id = o.parent_object_id \
             LEFT JOIN sys.extended_properties ep ON ep.major_id = o.object_id AND ep.minor_id = 0 AND ep.class = 1 AND ep.name = 'MS_Description' \
             WHERE s.name = @p1 AND o.type IN ('U', 'V', 'P', 'FN', 'IF', 'TF', 'SO', 'TR') AND o.is_ms_shipped = 0 ORDER BY o.name",
            &[Value::Text(schema_of(ctx).to_string())],
        )?;
        let of = |types: &[&str]| res.rows.iter().filter(|r| types.contains(&text_at(r, 1).as_str())).collect::<Vec<_>>();
        let named = |r: &&Vec<Value>| ObjItem { name: text_at(r, 0), ..Default::default() };
        Ok(Objects {
            tables: Some(of(&["U"]).into_iter().map(|r| ObjItem { name: text_at(r, 0), rows: as_i64(cell(r, 2)), size: as_i64(cell(r, 4)), comment: text_at(r, 5), ..Default::default() }).collect()),
            views: Some(of(&["V"]).iter().map(named).collect()),
            procedures: Some(of(&["P"]).iter().map(named).collect()),
            functions: Some(of(&["FN", "IF", "TF"]).iter().map(named).collect()),
            sequences: Some(of(&["SO"]).iter().map(named).collect()),
            triggers: Some(of(&["TR"]).into_iter().map(|r| ObjItem { name: text_at(r, 0), table: opt_at(r, 3), ..Default::default() }).collect()),
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        table_info(c, ctx)
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        let rel = qualified(ctx, ctx.name.as_deref())?;
        let arg = [Value::Text(rel.clone())];
        match ctx.kind.as_deref().unwrap_or("table") {
            "table" => {}
            "sequence" => {
                let res = c.exec("SELECT TYPE_NAME(user_type_id), CAST(start_value AS nvarchar(40)), CAST(increment AS nvarchar(40)), CAST(minimum_value AS nvarchar(40)), CAST(maximum_value AS nvarchar(40)), is_cycling FROM sys.sequences WHERE object_id = OBJECT_ID(@p1)", &arg)?;
                let Some(r) = res.rows.first() else {
                    return Err(SqlError::new(404, format!("{rel} does not exist (any more).")));
                };
                return Ok(format!(
                    "CREATE SEQUENCE {rel}\n    AS {}\n    START WITH {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}{};",
                    text_at(r, 0),
                    text_at(r, 1),
                    text_at(r, 2),
                    text_at(r, 3),
                    text_at(r, 4),
                    if as_bool(cell(r, 5)) { "\n    CYCLE" } else { "" }
                ));
            }
            _ => {
                let res = c.exec("SELECT OBJECT_DEFINITION(OBJECT_ID(@p1))", &arg)?;
                return res.rows.first().and_then(|r| opt_at(r, 0)).ok_or_else(|| SqlError::new(403, format!("The definition of {rel} is not visible to this login (or it is encrypted).")));
            }
        }
        let t = table_info(c, ctx)?;
        let pk = t.indexes.iter().find(|i| i.primary);
        let mut lines: Vec<String> = t.columns.iter().map(column_def).collect();
        if let Some(pk) = pk {
            lines.push(format!("CONSTRAINT {} PRIMARY KEY ({})", q(&pk.name), cols(&pk.columns)));
        }
        let mut out = vec![format!("CREATE TABLE {rel} (\n    {}\n);", lines.join(",\n    "))];
        for i in t.indexes.iter().filter(|i| !i.primary) {
            out.push(if i.constraint.is_some() { format!("ALTER TABLE {rel} ADD CONSTRAINT {} UNIQUE ({});", q(&i.name), cols(&i.columns)) } else { format!("{};", index_sql(&rel, i)) });
        }
        for f in &t.foreign_keys {
            out.push(format!("ALTER TABLE {rel} ADD {};", fk_def(ctx, f)));
        }
        if !t.comment.is_empty() {
            out.push(format!("{};", comment_sql(ctx, &t.name, None, &t.comment, false)));
        }
        for col in t.columns.iter().filter(|c| !c.comment.is_empty()) {
            out.push(format!("{};", comment_sql(ctx, &t.name, Some(&col.name), &col.comment, false)));
        }
        Ok(out.join("\n\n"))
    }

    fn completion(&self, c: &dyn Conn, _db: Option<&str>) -> Res<Completion> {
        let res = c.exec("SELECT TOP 60000 s.name, o.name, c.name FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id JOIN sys.schemas s ON s.schema_id = o.schema_id WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 ORDER BY s.name, o.name, c.column_id", &[])?;
        let mut schemas: Completion = BTreeMap::new();
        for r in &res.rows {
            schemas.entry(text_at(r, 0)).or_default().entry(text_at(r, 1)).or_default().push(text_at(r, 2));
        }
        Ok(schemas)
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        let schema = [Value::Text(schema_of(ctx).to_string())];
        let columns = c.exec(
            "SELECT o.name, c.name, t.name, CAST(c.max_length AS int), CAST(c.precision AS int), CAST(c.scale AS int), CASE WHEN EXISTS (SELECT 1 FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id WHERE i.is_primary_key = 1 AND i.object_id = c.object_id AND ic.column_id = c.column_id) THEN 1 ELSE 0 END, c.is_nullable \
             FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id JOIN sys.schemas s ON s.schema_id = o.schema_id JOIN sys.types t ON t.user_type_id = c.user_type_id WHERE s.name = @p1 AND o.type = 'U' AND o.is_ms_shipped = 0 ORDER BY o.name, c.column_id",
            &schema,
        )?;
        let fks = c.exec(
            "SELECT fk.name, pt.name, pc.name, rt.name, rc.name FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id JOIN sys.tables pt ON pt.object_id = fkc.parent_object_id JOIN sys.schemas s ON s.schema_id = pt.schema_id JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id AND rt.schema_id = pt.schema_id JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id WHERE s.name = @p1 ORDER BY pt.name, fk.name, fkc.constraint_column_id",
            &schema,
        )?;
        let n = |r: &[Value], i: usize| as_i64(cell(r, i)).unwrap_or(0);
        Ok(common::er_model(
            columns.rows.iter().map(|r| (text_at(r, 0), text_at(r, 1), type_of(&text_at(r, 2), n(r, 3), n(r, 4), n(r, 5)), as_bool(cell(r, 6)), as_bool(cell(r, 7)))).collect(),
            fks.rows.iter().map(|r| (format!("{}.{}", text_at(r, 1), text_at(r, 0)), text_at(r, 1), text_at(r, 2), text_at(r, 3), text_at(r, 4))).collect(),
        ))
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let table = qualified(ctx, Some(&spec.name))?;
        let pk: Vec<String> = spec.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        let mut lines: Vec<String> = spec.columns.iter().map(column_def).collect();
        if !pk.is_empty() {
            lines.push(format!("CONSTRAINT {} PRIMARY KEY ({})", q(&format!("PK_{}", spec.name)), cols(&pk)));
        }
        lines.extend(spec.foreign_keys.iter().map(|f| fk_def(ctx, f)));
        let mut out = vec![Stmt::new(format!("CREATE TABLE {table} (\n  {}\n)", lines.join(",\n  ")))];
        out.extend(spec.indexes.iter().map(|i| Stmt::new(index_sql(&table, i))));
        if !spec.comment.is_empty() {
            out.push(Stmt::new(comment_sql(ctx, &spec.name, None, &spec.comment, false)));
        }
        out.extend(spec.columns.iter().filter(|c| !c.comment.is_empty()).map(|c| Stmt::new(comment_sql(ctx, &spec.name, Some(&c.name), &c.comment, false))));
        Ok(out)
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let d = diff_table(original, spec);
        let schema = schema_of(ctx).to_string();
        let mut out: Vec<Stmt> = Vec::new();
        let mut table = qualified(ctx, Some(&original.name))?;
        if d.renamed_table {
            out.push(Stmt::new(format!("EXEC sp_rename {}, {}", str_lit(&format!("{schema}.{}", original.name)), str_lit(&spec.name))));
            table = qualified(ctx, Some(&spec.name))?;
        }
        let alter = |out: &mut Vec<Stmt>, what: String| out.push(Stmt::new(format!("ALTER TABLE {table} {what}")));
        let orig_of = |name: &str| original.columns.iter().find(|c| c.name == name);
        for f in &d.foreign_keys.dropped {
            alter(&mut out, format!("DROP CONSTRAINT {}", q(&f.name)));
        }
        for i in &d.indexes.dropped {
            if i.constraint.is_some() {
                alter(&mut out, format!("DROP CONSTRAINT {}", q(&i.name)));
            } else {
                out.push(Stmt::new(format!("DROP INDEX {} ON {table}", q(&i.name))));
            }
        }
        if d.pk_changed && !d.old_pk.is_empty() {
            if let Some(pk) = original.pk_name.as_deref().filter(|p| !p.is_empty()) {
                alter(&mut out, format!("DROP CONSTRAINT {}", q(pk)));
            }
        }
        for c in &d.columns.dropped {
            if !c.default.is_empty() {
                out.push(Stmt::new(drop_default_sql(&table, &c.name)));
            }
            alter(&mut out, format!("DROP COLUMN {}", q(&c.name)));
        }
        for c in &d.columns.renamed {
            let orig = c.orig.as_deref().unwrap_or_default();
            out.push(Stmt::new(format!("EXEC sp_rename {}, {}, N'COLUMN'", str_lit(&format!("{schema}.{}.{orig}", spec.name)), str_lit(&c.name))));
        }
        for c in &d.columns.changed {
            let Some(o) = c.orig.as_deref().and_then(orig_of) else { continue };
            if o.auto_increment != c.auto_increment {
                return Err(SqlError::bad(format!(
                    "SQL Server cannot {} the existing column \"{}\". Add a new column instead.",
                    if c.auto_increment { "add IDENTITY to" } else { "remove IDENTITY from" },
                    c.name
                )));
            }
            let type_changed = o.type_.to_lowercase() != c.type_.to_lowercase() || o.nullable != c.nullable;
            let default_changed = o.default != c.default;
            // a default is a constraint that depends on the column: it goes before the column's type changes
            let had_default = !o.default.is_empty();
            if had_default && (default_changed || type_changed) {
                out.push(Stmt::new(drop_default_sql(&table, &c.name)));
            }
            if type_changed {
                alter(&mut out, format!("ALTER COLUMN {} {} {}", q(&c.name), c.type_, if c.nullable { "NULL" } else { "NOT NULL" }));
            }
            if !c.default.is_empty() && (default_changed || (type_changed && had_default)) {
                alter(&mut out, format!("ADD DEFAULT {} FOR {}", c.default, q(&c.name)));
            }
        }
        for c in &d.columns.added {
            alter(&mut out, format!("ADD {}", column_def(c)));
        }
        if d.pk_changed && !d.new_pk.is_empty() {
            alter(&mut out, format!("ADD CONSTRAINT {} PRIMARY KEY ({})", q(&format!("PK_{}", spec.name)), cols(&d.new_pk)));
        }
        for i in &d.indexes.added {
            out.push(Stmt::new(index_sql(&table, i)));
        }
        for f in &d.foreign_keys.added {
            alter(&mut out, format!("ADD {}", fk_def(ctx, f)));
        }
        if d.comment_changed {
            out.push(Stmt::new(comment_sql(ctx, &spec.name, None, &spec.comment, !original.comment.is_empty())));
        }
        for c in &d.columns.commented {
            let had = c.orig.as_deref().and_then(orig_of).is_some_and(|o| !o.comment.is_empty());
            out.push(Stmt::new(comment_sql(ctx, &spec.name, Some(&c.name), &c.comment, had)));
        }
        Ok(out)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        let what = match kind {
            "database" => return Ok(format!("DROP DATABASE {}", q(&ident_opt(ctx.db.as_deref(), "Database")?))),
            "schema" => return Ok(format!("DROP SCHEMA {}", q(&ident_opt(ctx.schema.as_deref(), "Schema")?))),
            "table" => "TABLE",
            "view" => "VIEW",
            "procedure" => "PROCEDURE",
            "function" => "FUNCTION",
            "trigger" => "TRIGGER",
            "sequence" => "SEQUENCE",
            _ => return Err(SqlError::bad(format!("Cannot drop a {kind} here."))),
        };
        Ok(format!("DROP {what} {}", self.name(ctx)?))
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        Ok(format!("TRUNCATE TABLE {}", self.name(ctx)?))
    }

    fn create_database_sql(&self, db: &str) -> Option<Res<String>> {
        Some(ident(db, "Database").map(|db| format!("CREATE DATABASE {}", q(&db))))
    }

    fn create_schema_sql(&self, schema: &str) -> Option<Res<String>> {
        Some(ident(schema, "Schema").map(|s| format!("CREATE SCHEMA {}", q(&s))))
    }

    /// SHOWPLAN_ALL (estimated) or STATISTICS PROFILE (actual): session settings, each in a batch of its own.
    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        let setting = if analyze { "STATISTICS PROFILE" } else { "SHOWPLAN_ALL" };
        c.exec(&format!("SET {setting} ON"), &[])?;
        let res = c.exec(sql, &[]);
        let _ = c.exec(&format!("SET {setting} OFF"), &[]);
        plan_of(&res?, analyze)
    }

    fn has_sessions(&self) -> bool {
        true
    }

    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        let res = c.exec(
            "SELECT s.session_id, s.login_name, DB_NAME(s.database_id), s.host_name, s.program_name, s.status, ISNULL(r.command, ''), ISNULL(r.wait_type, ''), CONVERT(varchar(19), s.login_time, 120), t.text FROM sys.dm_exec_sessions s LEFT JOIN sys.dm_exec_requests r ON r.session_id = s.session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE s.is_user_process = 1 ORDER BY s.session_id",
            &[],
        )?;
        Ok(Sessions {
            columns: ["Session", "Login", "Database", "Host", "Program", "Status", "Command", "Waiting on", "Logged in", "Statement"].map(String::from).to_vec(),
            rows: res.rows,
            // KILL ends the whole session: there is no "stop the statement only"
            can_cancel: false,
            own: Vec::new(),
        })
    }

    fn kill_sql(&self, id: i64, _cancel: bool) -> Option<String> {
        Some(format!("KILL {id}"))
    }

    fn has_users(&self) -> bool {
        true
    }

    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        let res = c.exec(
            "SELECT p.name, p.type_desc, p.is_disabled, ISNULL(p.default_database_name, ''), CONVERT(varchar(19), p.create_date, 120), CASE WHEN EXISTS (SELECT 1 FROM sys.database_principals d WHERE d.sid = p.sid) THEN 1 ELSE 0 END FROM sys.server_principals p WHERE p.type IN ('S', 'U', 'G') AND p.name NOT LIKE '##%' AND p.name NOT LIKE 'NT %' ORDER BY p.name",
            &[],
        )?;
        Ok(UsersList {
            columns: ["Login", "Type", "Disabled", "Default database", "Created", "User in this database"].map(String::from).to_vec(),
            rows: res
                .rows
                .iter()
                .map(|r| UserRow {
                    id: text_at(r, 0),
                    cells: vec![cell(r, 0).clone(), Value::Text(text_at(r, 1).replace('_', " ").to_lowercase()), Value::Bool(as_bool(cell(r, 2))), cell(r, 3).clone(), cell(r, 4).clone(), Value::Bool(as_bool(cell(r, 5)))],
                })
                .collect(),
        })
    }

    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        let login = [Value::Text(ident(id, "Login")?)];
        let server = c.exec("SELECT r.name FROM sys.server_role_members m JOIN sys.server_principals r ON r.principal_id = m.role_principal_id JOIN sys.server_principals p ON p.principal_id = m.member_principal_id WHERE p.name = @p1 ORDER BY r.name", &login)?;
        let roles = c.exec("SELECT r.name FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id JOIN sys.database_principals u ON u.principal_id = m.member_principal_id JOIN sys.server_principals p ON p.sid = u.sid WHERE p.name = @p1 ORDER BY r.name", &login)?;
        let perms = c.exec(
            "SELECT d.state_desc, d.permission_name, d.class_desc, ISNULL(OBJECT_SCHEMA_NAME(d.major_id), ''), ISNULL(CASE d.class WHEN 3 THEN SCHEMA_NAME(d.major_id) ELSE OBJECT_NAME(d.major_id) END, '') FROM sys.database_permissions d JOIN sys.database_principals u ON u.principal_id = d.grantee_principal_id JOIN sys.server_principals p ON p.sid = u.sid WHERE p.name = @p1 ORDER BY d.class, 4, 5, d.permission_name",
            &login,
        )?;
        let mut grants: Vec<String> = server.rows.iter().map(|r| format!("server role {}", text_at(r, 0))).collect();
        grants.extend(roles.rows.iter().map(|r| format!("database role {} (this database)", text_at(r, 0))));
        grants.extend(perms.rows.iter().map(|r| {
            let on = match text_at(r, 2).as_str() {
                "DATABASE" => " (this database)".to_string(),
                "SCHEMA" => format!(" ON SCHEMA::{}", q(&text_at(r, 4))),
                _ => format!(" ON {}.{}", q(&text_at(r, 3)), q(&text_at(r, 4))),
            };
            format!("{} {}{on}", text_at(r, 0), text_at(r, 1))
        }));
        Ok(grants)
    }

    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        let who_of = |id: &str| -> Res<String> { Ok(q(&ident(id, "Login")?)) };
        match action {
            "create" => {
                let who = q(&ident(&input.name, "Login name")?);
                let head = format!("CREATE LOGIN {who} WITH PASSWORD = ");
                let mut out = vec![Stmt::hidden(format!("{head}{}", str_lit(&input.password)), format!("{head}{HIDDEN}"))];
                if input.db_user {
                    out.push(Stmt::new(format!("CREATE USER {who} FOR LOGIN {who}")));
                }
                Ok(out)
            }
            "password" => {
                let head = format!("ALTER LOGIN {} WITH PASSWORD = ", who_of(&input.id)?);
                Ok(vec![Stmt::hidden(format!("{head}{}", str_lit(&input.password)), format!("{head}{HIDDEN}"))])
            }
            "grant" if !input.role.is_empty() => Ok(vec![Stmt::new(format!("ALTER ROLE {} ADD MEMBER {}", q(&ident(&input.role, "Role")?), who_of(&input.id)?))]),
            "grant" => Ok(vec![Stmt::new(format!("GRANT {}{} TO {}{}", privileges(&input.privileges)?, grant_target(&input.scope)?, who_of(&input.id)?, if input.with_grant { " WITH GRANT OPTION" } else { "" }))]),
            "revoke" if !input.role.is_empty() => Ok(vec![Stmt::new(format!("ALTER ROLE {} DROP MEMBER {}", q(&ident(&input.role, "Role")?), who_of(&input.id)?))]),
            "revoke" => Ok(vec![Stmt::new(format!("REVOKE {}{} FROM {}", privileges(&input.privileges)?, grant_target(&input.scope)?, who_of(&input.id)?))]),
            "drop" => {
                let who = who_of(&input.id)?;
                Ok(vec![Stmt::new(format!("IF EXISTS (SELECT 1 FROM sys.database_principals WHERE name = {}) DROP USER {who}", str_lit(&input.id))), Stmt::new(format!("DROP LOGIN {who}"))])
            }
            _ => Err(SqlError::bad("Unknown action.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn ctx() -> Ctx {
        Ctx { db: Some("shop".into()), schema: Some("sales".into()), name: Some("t".into()), ..Default::default() }
    }

    fn c(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), nullable: true, orig: Some(name.into()), ..Default::default() }
    }

    #[test]
    fn sql_mssql_quoting() {
        let d = &MSSQL;
        assert_eq!(d.q("a]b"), "[a]]b]");
        assert_eq!(d.str_lit("it's"), "N'it''s'");
        assert_eq!(d.lit(&Value::Bool(true)), "1");
        assert_eq!(d.lit(&Value::Bin { bytes: vec![0xab, 1], size: 2 }), "0xab01");
        assert_eq!(d.lit(&Value::Float(2.5)), "2.5");
        assert_eq!(d.name(&ctx()).unwrap(), "[sales].[t]");
        assert_eq!(d.name(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap(), "[dbo].[t]");
        assert!(d.name(&Ctx::default()).is_err());
        assert_eq!(d.ph(2), "@p2");
        assert_eq!(d.insert_defaults("[dbo].[t]"), "INSERT INTO [dbo].[t] DEFAULT VALUES");
        assert_eq!(type_of("NVARCHAR", 100, 0, 0), "nvarchar(50)");
        assert_eq!(type_of("varchar", -1, 0, 0), "varchar(max)");
        assert_eq!(type_of("decimal", 9, 10, 2), "decimal(10,2)");
        assert_eq!(type_of("datetime2", 8, 27, 7), "datetime2");
        assert_eq!(type_of("datetime2", 8, 23, 3), "datetime2(3)");
        assert_eq!(type_of("int", 4, 10, 0), "int");
    }

    #[test]
    fn sql_mssql_paging() {
        let d = &MSSQL;
        assert_eq!(d.page("SELECT * FROM [dbo].[t]", "", 200, 0), "SELECT TOP (200) * FROM [dbo].[t]");
        assert_eq!(d.page("SELECT * FROM [dbo].[t] WHERE a = 1", "[a] DESC", 10, 0), "SELECT TOP (10) * FROM [dbo].[t] WHERE a = 1 ORDER BY [a] DESC");
        assert_eq!(d.page("select distinct a FROM t", "", 5, 0), "select distinct TOP (5) a FROM t");
        assert_eq!(d.page("SELECT * FROM [dbo].[t]", "", 200, 400), "SELECT * FROM [dbo].[t] ORDER BY (SELECT NULL) OFFSET 400 ROWS FETCH NEXT 200 ROWS ONLY");
        assert_eq!(d.page("SELECT TOP 5 * FROM t", "[a]", 10, 0), "SELECT TOP 5 * FROM t ORDER BY [a] OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY");
        assert_eq!(d.page("WITH x AS (SELECT 1 a) SELECT * FROM x", "", 3, 0), "WITH x AS (SELECT 1 a) SELECT * FROM x ORDER BY (SELECT NULL) OFFSET 0 ROWS FETCH NEXT 3 ROWS ONLY");
        assert_eq!(common::select_page(d, &ctx(), "", &[OrderBy { column: "id".into(), desc: false }], 50, 100).unwrap(), "SELECT * FROM [sales].[t] ORDER BY [id] OFFSET 100 ROWS FETCH NEXT 50 ROWS ONLY");
    }

    #[test]
    fn sql_mssql_create() {
        let mut id = c("id", "int");
        id.pk = true;
        id.nullable = false;
        id.auto_increment = true;
        let mut name = c("name", "nvarchar(50)");
        name.default = "N'x'".into();
        name.comment = "the name".into();
        let spec = TableInfo {
            kind: "table".into(),
            name: "t".into(),
            comment: "items".into(),
            columns: vec![id, name],
            indexes: vec![IndexInfo { name: "ix_name".into(), columns: vec!["name".into()], unique: true, ..Default::default() }],
            foreign_keys: vec![FkInfo { name: "fk_o".into(), columns: vec!["id".into()], ref_table: "o".into(), ref_columns: vec!["id".into()], on_update: "RESTRICT".into(), on_delete: "CASCADE".into(), ..Default::default() }],
            ..Default::default()
        };
        let sql: Vec<String> = MSSQL.create_sql(&ctx(), &spec).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(
            sql[0],
            "CREATE TABLE [sales].[t] (\n  [id] int IDENTITY(1,1) NOT NULL,\n  [name] nvarchar(50) NULL DEFAULT N'x',\n  CONSTRAINT [PK_t] PRIMARY KEY ([id]),\n  CONSTRAINT [fk_o] FOREIGN KEY ([id]) REFERENCES [sales].[o] ([id]) ON DELETE CASCADE\n)"
        );
        assert_eq!(sql[1], "CREATE UNIQUE INDEX [ix_name] ON [sales].[t] ([name])");
        assert_eq!(sql[2], "EXEC sys.sp_addextendedproperty @name = N'MS_Description', @value = N'items', @level0type = N'SCHEMA', @level0name = N'sales', @level1type = N'TABLE', @level1name = N't'");
        assert!(sql[3].ends_with("@level1name = N't', @level2type = N'COLUMN', @level2name = N'name'"));
        assert_eq!(sql.len(), 4);
        let computed = ColumnInfo { name: "total".into(), generated: Some("([a]*[b])".into()), ..Default::default() };
        assert_eq!(column_def(&computed), "[total] AS ([a]*[b])");
    }

    #[test]
    fn sql_mssql_alter() {
        let mut id = c("id", "int");
        id.pk = true;
        id.nullable = false;
        let mut a = c("a", "int");
        a.default = "((0))".into();
        let original = TableInfo {
            kind: "table".into(),
            name: "t".into(),
            pk_name: Some("PK__t__123".into()),
            columns: vec![id.clone(), a.clone(), c("b", "varchar(10)"), c("gone", "int")],
            indexes: vec![
                IndexInfo { name: "PK__t__123".into(), columns: vec!["id".into()], unique: true, primary: true, constraint: Some("PK__t__123".into()), ..Default::default() },
                IndexInfo { name: "ix_b".into(), columns: vec!["b".into()], ..Default::default() },
                IndexInfo { name: "uq_b".into(), columns: vec!["b".into()], unique: true, constraint: Some("uq_b".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        let mut gone = original.columns[3].clone();
        gone.default = "((1))".into();
        let original = TableInfo { columns: vec![id.clone(), a.clone(), c("b", "varchar(10)"), gone], ..original };
        let mut spec = original.clone();
        spec.name = "t2".into();
        spec.columns.remove(3);
        spec.columns[1].type_ = "bigint".into();
        spec.columns[2].name = "b2".into();
        spec.columns[2].comment = "bee".into();
        spec.columns.push(ColumnInfo { name: "c".into(), type_: "bit".into(), nullable: false, default: "0".into(), ..Default::default() });
        spec.indexes = vec![IndexInfo { name: "ix_c".into(), columns: vec!["c".into()], ..Default::default() }];
        let sql: Vec<String> = MSSQL.alter_sql(&ctx(), &original, &spec).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(sql[0], "EXEC sp_rename N'sales.t', N't2'");
        assert_eq!(sql[1], "DROP INDEX [ix_b] ON [sales].[t2]");
        assert_eq!(sql[2], "ALTER TABLE [sales].[t2] DROP CONSTRAINT [uq_b]");
        assert!(sql[3].starts_with("DECLARE @df sysname = (SELECT dc.name FROM sys.default_constraints"), "{}", sql[3]);
        assert!(sql[3].contains("OBJECT_ID(N'[sales].[t2]') AND c.name = N'gone'"));
        assert!(sql[3].contains("N'ALTER TABLE [sales].[t2] DROP CONSTRAINT ' + QUOTENAME(@df)"));
        assert_eq!(sql[4], "ALTER TABLE [sales].[t2] DROP COLUMN [gone]");
        assert_eq!(sql[5], "EXEC sp_rename N'sales.t2.b', N'b2', N'COLUMN'");
        // the type of a column with a default: drop the default, change the type, put the default back
        assert!(sql[6].contains("c.name = N'a'"));
        assert_eq!(sql[7], "ALTER TABLE [sales].[t2] ALTER COLUMN [a] bigint NULL");
        assert_eq!(sql[8], "ALTER TABLE [sales].[t2] ADD DEFAULT ((0)) FOR [a]");
        assert_eq!(sql[9], "ALTER TABLE [sales].[t2] ADD [c] bit NOT NULL DEFAULT 0");
        assert_eq!(sql[10], "CREATE INDEX [ix_c] ON [sales].[t2] ([c])");
        assert!(sql[11].starts_with("EXEC sys.sp_addextendedproperty @name = N'MS_Description', @value = N'bee'"));
        assert_eq!(sql.len(), 12);
        // IDENTITY cannot be added to an existing column
        let mut bad = original.clone();
        bad.columns[1].auto_increment = true;
        assert!(MSSQL.alter_sql(&ctx(), &original, &bad).unwrap_err().message.contains("cannot add IDENTITY"));
        // a new primary key replaces the old constraint
        let mut pk = original.clone();
        pk.columns[0].pk = false;
        pk.columns[2].pk = true;
        for i in &mut pk.indexes {
            i.orig = Some(i.name.clone());
        }
        pk.indexes.retain(|i| !i.primary);
        let sql: Vec<String> = MSSQL.alter_sql(&ctx(), &original, &pk).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(sql, vec!["ALTER TABLE [sales].[t] DROP CONSTRAINT [PK__t__123]".to_string(), "ALTER TABLE [sales].[t] ADD CONSTRAINT [PK_t] PRIMARY KEY ([b])".to_string()]);
    }

    #[test]
    fn sql_mssql_drop_users_and_grants() {
        let d = &MSSQL;
        assert_eq!(d.drop_sql(&ctx(), "procedure").unwrap(), "DROP PROCEDURE [sales].[t]");
        assert_eq!(d.drop_sql(&ctx(), "database").unwrap(), "DROP DATABASE [shop]");
        assert_eq!(d.drop_sql(&ctx(), "schema").unwrap(), "DROP SCHEMA [sales]");
        assert!(d.drop_sql(&ctx(), "index").is_err());
        assert_eq!(d.truncate_sql(&ctx()).unwrap(), "TRUNCATE TABLE [sales].[t]");
        assert_eq!(d.create_database_sql("x]y").unwrap().unwrap(), "CREATE DATABASE [x]]y]");
        assert_eq!(d.kill_sql(53, true).unwrap(), "KILL 53");
        let create = d.user_action("create", &UserInput { name: "bob".into(), password: "p'w".into(), db_user: true, ..Default::default() }).unwrap();
        assert_eq!(create[0].sql, "CREATE LOGIN [bob] WITH PASSWORD = N'p''w'");
        assert_eq!(create[0].shown, "CREATE LOGIN [bob] WITH PASSWORD = '********'");
        assert_eq!(create[1].sql, "CREATE USER [bob] FOR LOGIN [bob]");
        let scope = GrantScope { level: "table".into(), schema: "".into(), table: "t".into(), ..Default::default() };
        let g = d.user_action("grant", &UserInput { id: "bob".into(), privileges: "select, insert".into(), scope: scope.clone(), with_grant: true, ..Default::default() }).unwrap();
        assert_eq!(g[0].sql, "GRANT SELECT, INSERT ON [dbo].[t] TO [bob] WITH GRANT OPTION");
        let r = d.user_action("revoke", &UserInput { id: "bob".into(), privileges: "SELECT".into(), scope: GrantScope { level: "schema".into(), schema: "s".into(), ..Default::default() }, ..Default::default() }).unwrap();
        assert_eq!(r[0].sql, "REVOKE SELECT ON SCHEMA::[s] FROM [bob]");
        let role = d.user_action("grant", &UserInput { id: "bob".into(), role: "db_datareader".into(), ..Default::default() }).unwrap();
        assert_eq!(role[0].sql, "ALTER ROLE [db_datareader] ADD MEMBER [bob]");
        let drop = d.user_action("drop", &UserInput { id: "bob".into(), ..Default::default() }).unwrap();
        assert_eq!(drop.len(), 2);
        assert_eq!(drop[1].sql, "DROP LOGIN [bob]");
        assert_eq!(d.db_roles().unwrap()[0], "db_owner");
        assert!(d.has_databases() && d.has_schemas() && d.has_sessions() && d.has_users() && d.ddl_transactional());
    }

    /// A connection that answers from a list, in order.
    struct Canned(RefCell<Vec<Res<QResult>>>, RefCell<Vec<String>>);

    impl Conn for Canned {
        fn exec(&self, sql: &str, _params: &[Value]) -> Res<QResult> {
            self.1.borrow_mut().push(sql.to_string());
            self.0.borrow_mut().remove(0)
        }
    }

    fn named(names: &[&str]) -> Vec<Col> {
        names.iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect()
    }

    #[test]
    fn sql_mssql_explain_and_table() {
        let t = |s: &str| Value::Text(s.into());
        let plan = QResult {
            columns: named(&["StmtText", "NodeId", "Parent", "PhysicalOp", "EstimateRows", "TotalSubtreeCost", "Argument"]),
            rows: vec![
                vec![t("SELECT * FROM t WHERE a = 1"), Value::Int(1), Value::Int(0), Value::Null, Value::Float(12.0), Value::Float(0.003_283_123_4), Value::Null],
                vec![t("  |--Clustered Index Scan(OBJECT:([t].[PK]))"), Value::Int(2), Value::Int(1), t("Clustered Index Scan"), Value::Float(12.0), Value::Float(0.003_283_123_4), t("OBJECT:([t].[PK])")],
            ],
            ..Default::default()
        };
        let c = Canned(RefCell::new(vec![Ok(QResult::default()), Ok(plan), Ok(QResult::default())]), RefCell::new(Vec::new()));
        let p = MSSQL.explain(&c, "SELECT * FROM t WHERE a = 1", false).unwrap();
        assert_eq!(*c.1.borrow(), vec!["SET SHOWPLAN_ALL ON".to_string(), "SELECT * FROM t WHERE a = 1".to_string(), "SET SHOWPLAN_ALL OFF".to_string()]);
        assert_eq!(p.columns, vec!["Operation", "Operator", "Est. rows", "Subtree cost", "Argument"]);
        assert_eq!(p.rows[1].depth, 1);
        assert_eq!(p.rows[1].cells, vec!["Clustered Index Scan(OBJECT:([t].[PK]))", "Clustered Index Scan", "12", "0.00328312", "OBJECT:([t].[PK])"]);
        // an error still turns the setting off
        let c = Canned(RefCell::new(vec![Ok(QResult::default()), Err(SqlError::bad("bad")), Ok(QResult::default())]), RefCell::new(Vec::new()));
        assert!(MSSQL.explain(&c, "SELEC", true).is_err());
        assert_eq!(c.1.borrow()[2], "SET STATISTICS PROFILE OFF");

        let head = QResult { rows: vec![vec![t("U "), t("the table")]], ..Default::default() };
        let columns = QResult {
            rows: vec![
                vec![t("id"), t("int"), Value::Int(4), Value::Int(10), Value::Int(0), Value::Bool(false), Value::Null, Value::Bool(true), Value::Bool(false), Value::Null, Value::Null],
                vec![t("name"), t("nvarchar"), Value::Int(-1), Value::Int(0), Value::Int(0), Value::Bool(true), t("(N'x')"), Value::Bool(false), Value::Bool(false), t("a name"), Value::Null],
                vec![t("total"), t("int"), Value::Int(4), Value::Int(10), Value::Int(0), Value::Bool(true), Value::Null, Value::Bool(false), Value::Bool(true), Value::Null, t("([id]*(2))")],
            ],
            ..Default::default()
        };
        let idx = QResult { rows: vec![vec![t("PK_t"), Value::Bool(true), Value::Bool(true), Value::Bool(false), t("id")]], ..Default::default() };
        let fks = QResult { rows: vec![vec![t("fk"), t("id"), t("dbo"), t("o"), t("oid"), t("NO_ACTION"), t("SET_NULL")]], ..Default::default() };
        let c = Canned(RefCell::new(vec![Ok(head), Ok(columns), Ok(idx), Ok(fks)]), RefCell::new(Vec::new()));
        let info = MSSQL.table(&c, &Ctx { name: Some("t".into()), ..Default::default() }).unwrap();
        assert_eq!(info.kind, "table");
        assert_eq!(info.comment, "the table");
        assert_eq!(info.pk_name.as_deref(), Some("PK_t"));
        assert!(info.columns[0].pk && info.columns[0].auto_increment && !info.columns[0].nullable);
        assert_eq!(info.columns[1].type_, "nvarchar(max)");
        assert_eq!(info.columns[1].default, "(N'x')");
        assert_eq!(info.columns[2].generated.as_deref(), Some("([id]*(2))"));
        assert_eq!(info.foreign_keys[0].ref_schema, None);
        assert_eq!(info.foreign_keys[0].on_delete, "SET NULL");
        assert_eq!(info.key(), Some(vec!["id".to_string()]));
    }
}
