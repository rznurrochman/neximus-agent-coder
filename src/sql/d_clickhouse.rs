//! ClickHouse: databases hold tables (no schemas); the catalog is system.databases / tables / columns; DDL comes from
//! SHOW CREATE; structure changes are ALTER TABLE actions; there are no foreign keys, auto-increment columns or
//! (outside an experimental mode) transactions. Parameters are written {p1:String} and bound by the driver.
use super::common::{self, as_bool, as_i64, cell, diff_table, ident, ident_opt, opt_at, privileges, text_at};
use super::dialect::Dialect;
use super::drv_clickhouse::{lit, str_lit};
use super::*;

pub struct ClickhouseDialect;
pub static CLICKHOUSE: ClickhouseDialect = ClickhouseDialect;

pub fn dialect() -> &'static dyn Dialect {
    &CLICKHOUSE
}

fn q(name: &str) -> String {
    format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`"))
}

fn qualified(db: Option<&str>, name: Option<&str>) -> Res<String> {
    Ok(format!("{}.{}", q(&ident_opt(db, "Database")?), q(&ident_opt(name, "Table")?)))
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

/// "Nullable(String)" -> ("String", true); other types as they are (LowCardinality(Nullable(..)) stays whole).
fn split_nullable(t: &str) -> (String, bool) {
    match t.strip_prefix("Nullable(").and_then(|r| r.strip_suffix(')')) {
        Some(inner) => (inner.to_string(), true),
        None => (t.to_string(), t.contains("Nullable(")),
    }
}

fn column_def(c: &ColumnInfo) -> String {
    let ty = match c.type_.strip_prefix("LowCardinality(").and_then(|r| r.strip_suffix(')')) {
        _ if !c.nullable || c.type_.contains("Nullable(") => c.type_.clone(),
        // Nullable goes inside LowCardinality
        Some(inner) => format!("LowCardinality(Nullable({inner}))"),
        None => format!("Nullable({})", c.type_),
    };
    let mut s = format!("{} {ty}", q(&c.name));
    match &c.generated {
        Some(g) if !g.is_empty() => s.push_str(&format!(" MATERIALIZED {g}")),
        _ if !c.default.is_empty() => s.push_str(&format!(" DEFAULT {}", c.default)),
        _ => {}
    }
    if !c.comment.is_empty() {
        s.push_str(&format!(" COMMENT {}", str_lit(&c.comment)));
    }
    s
}

fn index_def(i: &IndexInfo) -> String {
    let expr = if i.columns.len() == 1 { q(&i.columns[0]) } else { format!("({})", i.columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ")) };
    format!("INDEX {} {expr} TYPE minmax GRANULARITY 1", q(&i.name))
}

fn grant_target(scope: &GrantScope) -> Res<String> {
    Ok(match scope.level.as_str() {
        "table" => format!("{}.{}", q(&ident(&scope.db, "Database")?), q(&ident(&scope.table, "Table")?)),
        "database" => format!("{}.*", q(&ident(&scope.db, "Database")?)),
        _ => "*.*".into(),
    })
}

const VIEW_ENGINES: [&str; 4] = ["View", "MaterializedView", "LiveView", "WindowView"];

impl Dialect for ClickhouseDialect {
    fn kind(&self) -> Kind {
        Kind::Clickhouse
    }
    fn has_databases(&self) -> bool {
        true
    }
    fn has_schemas(&self) -> bool {
        false
    }
    fn ddl_transactional(&self) -> bool {
        false
    }
    fn q(&self, name: &str) -> String {
        q(name)
    }
    fn str_lit(&self, t: &str) -> String {
        str_lit(t)
    }
    fn lit(&self, v: &Value) -> String {
        lit(v)
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        qualified(ctx.db.as_deref(), ctx.name.as_deref())
    }
    /// bound by the driver as a literal (see drv_clickhouse::bind)
    fn ph(&self, i: usize) -> String {
        format!("{{p{i}:String}}")
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        format!("{sql}{} LIMIT {limit}{}", if order.is_empty() { String::new() } else { format!(" ORDER BY {order}") }, if offset > 0 { format!(" OFFSET {offset}") } else { String::new() })
    }
    fn insert_defaults(&self, table: &str) -> String {
        // an empty JSON object: every column gets its default
        format!("INSERT INTO {table} FORMAT JSONEachRow {{}}")
    }
    /// experimental in ClickHouse (allow_experimental_transactions)
    fn begin(&self) -> &'static str {
        "BEGIN TRANSACTION"
    }
    fn types(&self) -> &'static [&'static str] {
        &["UInt8", "UInt32", "UInt64", "Int32", "Int64", "Float64", "Decimal(18, 2)", "Bool", "String", "FixedString(16)", "LowCardinality(String)", "UUID", "Date", "DateTime", "DateTime64(3)", "Array(String)", "Map(String, String)", "JSON", "IPv4", "IPv6"]
    }
    fn privileges(&self) -> &'static [&'static str] {
        &["ALL", "SELECT", "INSERT", "ALTER", "CREATE", "DROP", "TRUNCATE", "SHOW", "OPTIMIZE", "KILL QUERY"]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        &["global", "database", "table"]
    }

    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT name FROM system.databases ORDER BY name IN ('system', 'INFORMATION_SCHEMA', 'information_schema'), name", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { system: ["system", "INFORMATION_SCHEMA", "information_schema"].contains(&name.as_str()), name }).collect())
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let db = [text(&ident_opt(ctx.db.as_deref(), "Database")?)];
        let res = c.exec("SELECT name, engine, total_rows, total_bytes, comment FROM system.tables WHERE database = {p1:String} AND NOT is_temporary ORDER BY name", &db)?;
        let functions = c.exec("SELECT name FROM system.functions WHERE origin = 'SQLUserDefined' ORDER BY name", &[]).map(|r| r.first_column()).unwrap_or_default();
        let is_view = |r: &Vec<Value>| VIEW_ENGINES.contains(&text_at(r, 1).as_str());
        Ok(Objects {
            tables: Some(
                res.rows
                    .iter()
                    .filter(|r| !is_view(r))
                    .map(|r| ObjItem { name: text_at(r, 0), rows: as_i64(cell(r, 2)), size: as_i64(cell(r, 3)), comment: text_at(r, 4), info: text_at(r, 1), ..Default::default() })
                    .collect(),
            ),
            views: Some(res.rows.iter().filter(|r| is_view(r)).map(|r| ObjItem { name: text_at(r, 0), info: if text_at(r, 1) == "MaterializedView" { "materialized".into() } else { String::new() }, comment: text_at(r, 4), ..Default::default() }).collect()),
            functions: Some(functions.into_iter().map(|name| ObjItem { name, ..Default::default() }).collect()),
            procedures: None,
            sequences: None,
            triggers: None,
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        let (db, name) = (ident_opt(ctx.db.as_deref(), "Database")?, ident_opt(ctx.name.as_deref(), "Table")?);
        let args = [text(&db), text(&name)];
        let head = c.exec("SELECT engine, comment FROM system.tables WHERE database = {p1:String} AND name = {p2:String}", &args)?;
        let Some(h) = head.rows.first() else {
            return Err(SqlError::new(404, format!("{db}.{name} does not exist (any more).")));
        };
        let cols = c.exec("SELECT name, type, default_kind, default_expression, comment, is_in_primary_key FROM system.columns WHERE database = {p1:String} AND table = {p2:String} ORDER BY position", &args)?;
        let indexes = c.exec("SELECT name, expr FROM system.data_skipping_indices WHERE database = {p1:String} AND table = {p2:String} ORDER BY name", &args).unwrap_or_default();
        Ok(TableInfo { unkept: Vec::new(),
            kind: if VIEW_ENGINES.contains(&text_at(h, 0).as_str()) { "view" } else { "table" }.into(),
            name,
            comment: text_at(h, 1),
            pk_name: None,
            columns: cols
                .rows
                .iter()
                .map(|r| {
                    let (type_, nullable) = split_nullable(&text_at(r, 1));
                    let kind = text_at(r, 2);
                    let expr = text_at(r, 3);
                    ColumnInfo {
                        name: text_at(r, 0),
                        type_,
                        nullable,
                        default: if kind == "DEFAULT" { expr.clone() } else { String::new() },
                        auto_increment: false,
                        comment: text_at(r, 4),
                        pk: as_bool(cell(r, 5)),
                        generated: (kind == "MATERIALIZED" || kind == "ALIAS").then_some(expr),
                        orig: None,
                    }
                })
                .collect(),
            indexes: indexes
                .rows
                .iter()
                .map(|r| {
                    let expr = text_at(r, 1);
                    let cols = expr.trim_matches(|c| c == '(' || c == ')').split(',').map(|s| s.trim().trim_matches('`').to_string()).filter(|s| !s.is_empty()).collect();
                    IndexInfo { name: text_at(r, 0), columns: cols, def: Some(expr), ..Default::default() }
                })
                .collect(),
            foreign_keys: Vec::new(),
            triggers: Vec::new(),
        })
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        if ctx.kind.as_deref() == Some("function") {
            let res = c.exec("SELECT create_query FROM system.functions WHERE name = {p1:String}", &[text(&ident_opt(ctx.name.as_deref(), "Function")?)])?;
            return res.rows.first().and_then(|r| opt_at(r, 0)).map(|s| format!("{s};")).ok_or_else(|| SqlError::new(404, format!("{} does not exist (any more).", ctx.name_str())));
        }
        let res = c.exec(&format!("SHOW CREATE TABLE {}", self.name(ctx)?), &[])?;
        res.rows.first().and_then(|r| opt_at(r, 0)).map(|s| format!("{};", s.trim_end())).ok_or_else(|| SqlError::new(404, format!("{} does not exist (any more).", ctx.name_str())))
    }

    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion> {
        let res = c.exec("SELECT table, name FROM system.columns WHERE database = {p1:String} ORDER BY table, position LIMIT 60000", &[common::param(db)])?;
        let mut tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in &res.rows {
            tables.entry(text_at(r, 0)).or_default().push(text_at(r, 1));
        }
        Ok(BTreeMap::from([(String::new(), tables)]))
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        let res = c.exec(
            "SELECT c.table, c.name, c.type, c.is_in_primary_key, startsWith(c.type, 'Nullable(') FROM system.columns c JOIN system.tables t ON t.database = c.database AND t.name = c.table WHERE c.database = {p1:String} AND t.engine NOT IN ('View', 'MaterializedView') ORDER BY c.table, c.position",
            &[common::param(ctx.db.as_deref())],
        )?;
        Ok(common::er_model(res.rows.iter().map(|r| (text_at(r, 0), text_at(r, 1), text_at(r, 2), as_bool(cell(r, 3)), as_bool(cell(r, 4)))).collect(), Vec::new()))
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        if let Some(c) = spec.columns.iter().find(|c| c.auto_increment) {
            return Err(SqlError::bad(format!("ClickHouse has no auto-increment columns (\"{}\").", c.name)));
        }
        if !spec.foreign_keys.is_empty() {
            return Err(SqlError::bad("ClickHouse has no foreign keys."));
        }
        let pk: Vec<String> = spec.columns.iter().filter(|c| c.pk).map(|c| q(&c.name)).collect();
        let mut lines: Vec<String> = spec.columns.iter().map(column_def).collect();
        lines.extend(spec.indexes.iter().map(index_def));
        let order = match pk.len() {
            0 => "tuple()".to_string(),
            1 => pk[0].clone(),
            _ => format!("({})", pk.join(", ")),
        };
        let comment = if spec.comment.is_empty() { String::new() } else { format!("\nCOMMENT {}", str_lit(&spec.comment)) };
        Ok(vec![Stmt::new(format!("CREATE TABLE {} (\n  {}\n)\nENGINE = MergeTree\nORDER BY {order}{comment}", qualified(ctx.db.as_deref(), Some(&spec.name))?, lines.join(",\n  ")))])
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let d = diff_table(original, spec);
        if d.pk_changed {
            return Err(SqlError::bad("ClickHouse cannot change the primary key of a table: create a new table and copy the rows."));
        }
        if !d.foreign_keys.added.is_empty() {
            return Err(SqlError::bad("ClickHouse has no foreign keys."));
        }
        let mut out = Vec::new();
        let mut table = qualified(ctx.db.as_deref(), Some(&original.name))?;
        if d.renamed_table {
            let renamed = qualified(ctx.db.as_deref(), Some(&spec.name))?;
            out.push(Stmt::new(format!("RENAME TABLE {table} TO {renamed}")));
            table = renamed;
        }
        let mut alter = |what: String| out.push(Stmt::new(format!("ALTER TABLE {table} {what}")));
        for i in &d.indexes.dropped {
            alter(format!("DROP INDEX {}", q(&i.name)));
        }
        for c in &d.columns.dropped {
            alter(format!("DROP COLUMN {}", q(&c.name)));
        }
        for c in &d.columns.renamed {
            alter(format!("RENAME COLUMN {} TO {}", q(c.orig.as_deref().unwrap_or_default()), q(&c.name)));
        }
        for c in &d.columns.changed {
            let o = common::orig_col(original, c);
            if c.auto_increment {
                return Err(SqlError::bad(format!("ClickHouse has no auto-increment columns (\"{}\").", c.name)));
            }
            if o.is_some_and(|o| !o.default.is_empty()) && c.default.is_empty() && c.generated.is_none() {
                alter(format!("MODIFY COLUMN {} REMOVE DEFAULT", q(&c.name)));
            }
            alter(format!("MODIFY COLUMN {}", column_def(&ColumnInfo { comment: String::new(), ..(*c).clone() })));
        }
        for c in &d.columns.added {
            if c.auto_increment {
                return Err(SqlError::bad(format!("ClickHouse has no auto-increment columns (\"{}\").", c.name)));
            }
            alter(format!("ADD COLUMN {}", column_def(c)));
        }
        for i in &d.indexes.added {
            alter(format!("ADD {}", index_def(i)));
        }
        if d.comment_changed {
            alter(format!("MODIFY COMMENT {}", str_lit(&spec.comment)));
        }
        for c in d.columns.commented.iter().filter(|c| common::orig_col(original, c).is_some()) {
            alter(format!("COMMENT COLUMN {} {}", q(&c.name), str_lit(&c.comment)));
        }
        Ok(out)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        match kind {
            "database" => Ok(format!("DROP DATABASE {}", q(&ident_opt(ctx.db.as_deref(), "Database")?))),
            "function" => Ok(format!("DROP FUNCTION {}", q(&ident_opt(ctx.name.as_deref(), "Function")?))),
            "table" => Ok(format!("DROP TABLE {}", self.name(ctx)?)),
            "view" => Ok(format!("DROP VIEW {}", self.name(ctx)?)),
            _ => Err(SqlError::bad(format!("Cannot drop a {kind} here."))),
        }
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        Ok(format!("TRUNCATE TABLE {}", self.name(ctx)?))
    }

    fn create_database_sql(&self, db: &str) -> Option<Res<String>> {
        Some(ident(db, "Database").map(|db| format!("CREATE DATABASE {}", q(&db))))
    }

    /// EXPLAIN (with the indexes used); ClickHouse has no EXPLAIN ANALYZE, so "analyze" adds the actions instead.
    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        let res = c.exec(&format!("EXPLAIN indexes = 1{} {sql}", if analyze { ", actions = 1" } else { "" }), &[])?;
        let lines: Vec<String> = res.rows.iter().map(|r| text_at(r, 0)).collect();
        Ok(plan_of(&lines, analyze))
    }

    fn has_sessions(&self) -> bool {
        true
    }

    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        let res = c.exec("SELECT query_id, user, toString(address), round(elapsed, 1), read_rows, formatReadableSize(memory_usage), query FROM system.processes ORDER BY elapsed DESC", &[])?;
        Ok(Sessions {
            columns: ["Query id", "User", "Client", "Running (s)", "Rows read", "Memory", "Statement"].map(String::from).to_vec(),
            rows: res.rows,
            can_cancel: true,
            own: Vec::new(),
        })
    }

    /// queries have text ids: see kill_sql_id
    fn kill_sql(&self, _id: i64, _cancel: bool) -> Option<String> {
        None
    }

    fn kill_sql_id(&self, id: &str, _cancel: bool) -> Option<String> {
        let id = id.trim();
        (!id.is_empty()).then(|| format!("KILL QUERY WHERE query_id = {}", str_lit(id)))
    }

    fn has_users(&self) -> bool {
        true
    }

    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        let res = c.exec("SELECT name, storage, toString(auth_type), arrayStringConcat(host_ip, ', '), arrayStringConcat(host_names, ', ') FROM system.users ORDER BY name", &[])?;
        Ok(UsersList {
            columns: ["User", "Storage", "Authentication", "Host IPs", "Host names"].map(String::from).to_vec(),
            rows: res.rows.into_iter().map(|r| UserRow { id: text_at(&r, 0), cells: r }).collect(),
        })
    }

    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        Ok(c.exec(&format!("SHOW GRANTS FOR {}", q(&ident(id, "User")?)), &[])?.first_column())
    }

    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        let who_of = |id: &str| -> Res<String> { Ok(q(&ident(id, "User")?)) };
        match action {
            "create" => {
                let head = format!("CREATE USER {} IDENTIFIED WITH sha256_password BY ", q(&ident(&input.name, "User name")?));
                Ok(vec![Stmt::hidden(format!("{head}{}", str_lit(&input.password)), format!("{head}{HIDDEN}"))])
            }
            "password" => {
                let head = format!("ALTER USER {} IDENTIFIED WITH sha256_password BY ", who_of(&input.id)?);
                Ok(vec![Stmt::hidden(format!("{head}{}", str_lit(&input.password)), format!("{head}{HIDDEN}"))])
            }
            "grant" if !input.role.is_empty() => Ok(vec![Stmt::new(format!("GRANT {} TO {}", q(&ident(&input.role, "Role")?), who_of(&input.id)?))]),
            "grant" => Ok(vec![Stmt::new(format!("GRANT {} ON {} TO {}{}", privileges(&input.privileges)?, grant_target(&input.scope)?, who_of(&input.id)?, if input.with_grant { " WITH GRANT OPTION" } else { "" }))]),
            "revoke" if !input.role.is_empty() => Ok(vec![Stmt::new(format!("REVOKE {} FROM {}", q(&ident(&input.role, "Role")?), who_of(&input.id)?))]),
            "revoke" => Ok(vec![Stmt::new(format!("REVOKE {} ON {} FROM {}", privileges(&input.privileges)?, grant_target(&input.scope)?, who_of(&input.id)?))]),
            "drop" => Ok(vec![Stmt::new(format!("DROP USER {}", who_of(&input.id)?))]),
            _ => Err(SqlError::bad("Unknown action.")),
        }
    }
}

/// The lines of EXPLAIN as a tree: two spaces of indent per level.
pub(crate) fn plan_of(lines: &[String], analyze: bool) -> Plan {
    let rows = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let body = l.trim_start();
            PlanRow { depth: (l.len() - body.len()) / 2, cells: vec![body.trim_end().to_string()] }
        })
        .collect();
    Plan { columns: vec!["Plan".into()], rows, text: if analyze { "ClickHouse has no EXPLAIN ANALYZE: this is the plan with its actions.".into() } else { String::new() }, analyzed: false, rolled_back: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx { db: Some("logs".into()), name: Some("hits".into()), ..Default::default() }
    }

    fn c(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), orig: Some(name.into()), ..Default::default() }
    }

    #[test]
    fn sql_clickhouse_dialect() {
        let d = &CLICKHOUSE;
        assert_eq!(d.name(&ctx()).unwrap(), "`logs`.`hits`");
        assert_eq!(d.q("a`b"), "`a\\`b`");
        assert_eq!(d.lit(&Value::Text("o'k\\".into())), "'o\\'k\\\\'");
        assert_eq!(d.ph(2), "{p2:String}");
        assert_eq!(d.page("SELECT * FROM t", "`a`", 10, 20), "SELECT * FROM t ORDER BY `a` LIMIT 10 OFFSET 20");
        assert_eq!(d.kill_sql_id("abc-1", true).unwrap(), "KILL QUERY WHERE query_id = 'abc-1'");
        assert_eq!(d.kill_sql(1, true), None);
        assert_eq!(d.drop_sql(&ctx(), "function").unwrap(), "DROP FUNCTION `hits`");
        assert!(d.drop_sql(&ctx(), "trigger").is_err());
        let edits = common::edit_statements(d, &ctx(), &[Change::Delete { key: vec![("id".into(), Value::Int(3))] }]).unwrap();
        assert_eq!(edits[0].sql, "DELETE FROM `logs`.`hits` WHERE `id` = {p1:String}");
        assert_eq!(super::super::drv_clickhouse::bind(&edits[0].sql, &edits[0].params), "DELETE FROM `logs`.`hits` WHERE `id` = 3");
        assert_eq!(split_nullable("Nullable(String)"), ("String".into(), true));
        assert_eq!(split_nullable("LowCardinality(Nullable(String))"), ("LowCardinality(Nullable(String))".into(), true));
        let mut id = c("id", "UInt64");
        id.pk = true;
        let mut name = c("name", "String");
        name.nullable = true;
        name.default = "'x'".into();
        name.comment = "who".into();
        let spec = TableInfo { kind: "table".into(), name: "hits".into(), comment: "all hits".into(), columns: vec![id.clone(), name.clone()], indexes: vec![IndexInfo { name: "ix_name".into(), columns: vec!["name".into()], ..Default::default() }], ..Default::default() };
        assert_eq!(
            d.create_sql(&ctx(), &spec).unwrap()[0].sql,
            "CREATE TABLE `logs`.`hits` (\n  `id` UInt64,\n  `name` Nullable(String) DEFAULT 'x' COMMENT 'who',\n  INDEX `ix_name` `name` TYPE minmax GRANULARITY 1\n)\nENGINE = MergeTree\nORDER BY `id`\nCOMMENT 'all hits'"
        );
        let mut bad = spec.clone();
        bad.columns[0].auto_increment = true;
        assert!(d.create_sql(&ctx(), &bad).is_err());
        let original = TableInfo { kind: "table".into(), name: "hits".into(), columns: vec![id.clone(), name.clone(), c("gone", "UInt8")], ..Default::default() };
        let mut edited = original.clone();
        edited.columns.remove(2);
        edited.columns[1].name = "who".into();
        edited.columns[1].default = String::new();
        edited.columns[1].type_ = "LowCardinality(String)".into();
        edited.columns.push(ColumnInfo { name: "n".into(), type_: "Int32".into(), default: "0".into(), ..Default::default() });
        edited.comment = "c".into();
        let sql: Vec<String> = d.alter_sql(&ctx(), &original, &edited).unwrap().into_iter().map(|s| s.sql).collect();
        assert_eq!(
            sql,
            vec![
                "ALTER TABLE `logs`.`hits` DROP COLUMN `gone`",
                "ALTER TABLE `logs`.`hits` RENAME COLUMN `name` TO `who`",
                "ALTER TABLE `logs`.`hits` MODIFY COLUMN `who` REMOVE DEFAULT",
                "ALTER TABLE `logs`.`hits` MODIFY COLUMN `who` LowCardinality(Nullable(String))",
                "ALTER TABLE `logs`.`hits` ADD COLUMN `n` Int32 DEFAULT 0",
                "ALTER TABLE `logs`.`hits` MODIFY COMMENT 'c'",
            ]
        );
        let mut pk = original.clone();
        pk.columns[1].pk = true;
        assert!(d.alter_sql(&ctx(), &original, &pk).unwrap_err().message.contains("primary key"));
        let plan = plan_of(&["Expression ((Projection + Before ORDER BY))".to_string(), "  Filter (WHERE)".into(), "    ReadFromMergeTree (logs.hits)".into(), "    Indexes:".into(), "      PrimaryKey".into()], false);
        assert_eq!(plan.rows.iter().map(|r| r.depth).collect::<Vec<_>>(), vec![0, 1, 2, 2, 3]);
        assert_eq!(plan.rows[2].cells[0], "ReadFromMergeTree (logs.hits)");
        let u = d.user_action("grant", &UserInput { id: "ann".into(), privileges: "select".into(), scope: GrantScope { level: "database".into(), db: "logs".into(), ..Default::default() }, ..Default::default() }).unwrap();
        assert_eq!(u[0].sql, "GRANT SELECT ON `logs`.* TO `ann`");
        let u = d.user_action("create", &UserInput { name: "ann".into(), password: "pw".into(), ..Default::default() }).unwrap();
        assert_eq!(u[0].shown, "CREATE USER `ann` IDENTIFIED WITH sha256_password BY '********'");
        assert!(!d.has_schemas() && d.has_databases() && d.has_sessions() && d.has_users() && !d.ddl_transactional());
    }
}
