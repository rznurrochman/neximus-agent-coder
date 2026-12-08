//! CockroachDB: the PostgreSQL dialect (same wire protocol and pg_catalog) with CockroachDB's own ways where they
//! differ: SHOW CREATE for DDL, its EXPLAIN tree, sessions from SHOW CLUSTER SESSIONS stopped with CANCEL QUERY /
//! CANCEL SESSION, SHOW GRANTS, the hidden rowid column, no SUPERUSER (the admin role), default database defaultdb.
use super::common::{as_bool, cell, ident, ident_opt, opt_at, text_at};
use super::d_postgres::POSTGRES;
use super::dialect::Dialect;
use super::*;

pub struct CockroachDialect;
pub static COCKROACH: CockroachDialect = CockroachDialect;

pub fn dialect() -> &'static dyn Dialect {
    &COCKROACH
}

fn pg() -> &'static dyn Dialect {
    &POSTGRES
}

fn schema_of(ctx: &Ctx) -> &str {
    ctx.schema.as_deref().filter(|s| !s.is_empty()).unwrap_or("public")
}

/// Drops the hidden rowid column (and the primary key on it) CockroachDB adds to a table without a primary key.
fn without_rowid(mut t: TableInfo) -> TableInfo {
    let hidden = |c: &ColumnInfo| c.name == "rowid" && c.default.contains("unique_rowid()");
    if t.columns.iter().any(hidden) {
        t.columns.retain(|c| !hidden(c));
        t.indexes.retain(|i| !(i.primary && i.columns == ["rowid"]));
        if !t.columns.iter().any(|c| c.pk) {
            t.pk_name = None;
        }
    }
    t
}

/// The table from information_schema and SHOW INDEXES, when the pg_catalog queries of the PostgreSQL dialect fail
/// on this version.
fn table_fallback(c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
    let rel = pg().name(ctx)?;
    let schema = schema_of(ctx).to_string();
    let name = ident_opt(ctx.name.as_deref(), "Table")?;
    let args = [Value::Text(schema.clone()), Value::Text(name.clone())];
    let head = c.exec("SELECT table_type FROM information_schema.tables WHERE table_schema = $1 AND table_name = $2", &args)?;
    let Some(h) = head.rows.first() else {
        return Err(SqlError::new(404, format!("{rel} does not exist (any more).")));
    };
    let columns = c.exec(
        "SELECT column_name, crdb_sql_type, is_nullable = 'YES', column_default, is_hidden = 'YES', generation_expression, is_identity = 'YES' FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 ORDER BY ordinal_position",
        &args,
    )?;
    let idx = c.exec(&format!("SELECT index_name, non_unique, column_name FROM [SHOW INDEXES FROM {rel}] WHERE NOT storing AND NOT implicit ORDER BY index_name, seq_in_index"), &[])?;
    let fks = c.exec(
        "SELECT k.constraint_name, k.column_name, r.unique_constraint_schema, u.table_name, u.column_name, r.update_rule, r.delete_rule FROM information_schema.key_column_usage k \
         JOIN information_schema.referential_constraints r ON r.constraint_schema = k.constraint_schema AND r.constraint_name = k.constraint_name \
         JOIN information_schema.key_column_usage u ON u.constraint_schema = r.unique_constraint_schema AND u.constraint_name = r.unique_constraint_name AND u.ordinal_position = k.position_in_unique_constraint \
         WHERE k.table_schema = $1 AND k.table_name = $2 ORDER BY k.constraint_name, k.ordinal_position",
        &args,
    )?;
    let mut indexes: Vec<IndexInfo> = Vec::new();
    for r in &idx.rows {
        let iname = text_at(r, 0);
        let at = match indexes.iter().position(|i| i.name == iname) {
            Some(at) => at,
            None => {
                let primary = iname.ends_with("_pkey") || iname == "primary";
                indexes.push(IndexInfo { unique: !as_bool(cell(r, 1)), primary, constraint: primary.then(|| iname.clone()), name: iname, ..Default::default() });
                indexes.len() - 1
            }
        };
        indexes[at].columns.push(text_at(r, 2));
    }
    let mut foreign_keys: Vec<FkInfo> = Vec::new();
    for r in &fks.rows {
        let fk = text_at(r, 0);
        let at = match foreign_keys.iter().position(|f| f.name == fk) {
            Some(at) => at,
            None => {
                foreign_keys.push(FkInfo { name: fk, ref_schema: opt_at(r, 2).filter(|s| *s != schema), ref_table: text_at(r, 3), on_update: common::fk_action(&text_at(r, 5)), on_delete: common::fk_action(&text_at(r, 6)), ..Default::default() });
                foreign_keys.len() - 1
            }
        };
        foreign_keys[at].columns.push(text_at(r, 1));
        foreign_keys[at].ref_columns.push(text_at(r, 4));
    }
    let pk_index = indexes.iter().find(|i| i.primary).cloned();
    let pk = pk_index.as_ref().map(|i| i.columns.clone()).unwrap_or_default();
    let t = TableInfo { unkept: Vec::new(),
        kind: if text_at(h, 0).contains("VIEW") { "view" } else { "table" }.into(),
        name,
        comment: String::new(),
        pk_name: pk_index.map(|i| i.name),
        columns: columns
            .rows
            .iter()
            .filter(|r| !as_bool(cell(r, 4)) || text_at(r, 0) != "rowid")
            .map(|r| {
                let generated = opt_at(r, 5).filter(|g| !g.is_empty());
                let identity = as_bool(cell(r, 6));
                ColumnInfo {
                    name: text_at(r, 0),
                    type_: text_at(r, 1),
                    nullable: as_bool(cell(r, 2)),
                    default: if generated.is_some() || identity { String::new() } else { text_at(r, 3) },
                    auto_increment: identity,
                    pk: pk.contains(&text_at(r, 0)),
                    generated,
                    ..Default::default()
                }
            })
            .collect(),
        indexes,
        foreign_keys,
        triggers: Vec::new(),
    };
    Ok(without_rowid(t))
}

/// The DDL of an object with SHOW CREATE (its second column).
fn show_create(c: &dyn Conn, what: &str, rel: &str) -> Res<String> {
    let res = c.exec(&format!("SHOW CREATE {what}{rel}"), &[])?;
    res.rows.iter().map(|r| opt_at(r, 1)).next().flatten().map(|s| format!("{};", s.trim_end().trim_end_matches(';'))).ok_or_else(|| SqlError::new(404, format!("{rel} does not exist (any more).")))
}

/// The plan of EXPLAIN [ANALYZE] as CockroachDB writes it: a tree of "• operator" lines with "key: value" lines
/// under each, after a few lines about the whole plan (planning time, distribution...).
pub(crate) fn parse_plan(lines: &[String], analyze: bool) -> Plan {
    let mut rows: Vec<PlanRow> = Vec::new();
    let mut details: Vec<Vec<(String, String)>> = Vec::new();
    let mut header: Vec<String> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for line in lines {
        if let Some(at) = line.find('•') {
            let indent = line[..at].chars().count();
            while stack.last().is_some_and(|&top| top >= indent) {
                stack.pop();
            }
            rows.push(PlanRow { depth: stack.len(), cells: vec![line[at + '•'.len_utf8()..].trim().to_string()] });
            details.push(Vec::new());
            stack.push(indent);
            continue;
        }
        let text = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '├' | '└' | '─')).trim_end();
        if text.is_empty() {
            continue;
        }
        let (k, v) = text.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).unwrap_or((String::new(), text.to_string()));
        match details.last_mut() {
            Some(d) => d.push((k, v)),
            None => header.push(text.to_string()),
        }
    }
    let mut columns = vec!["Operation".to_string(), "Est. rows".to_string()];
    if analyze {
        columns.push("Rows".into());
    }
    columns.push("Details".into());
    for (row, props) in rows.iter_mut().zip(details) {
        let take = |key: &str| props.iter().find(|(k, _)| k == key).map(|(_, v)| v.split_whitespace().next().unwrap_or("").to_string()).unwrap_or_default();
        row.cells.push(take("estimated row count"));
        if analyze {
            row.cells.push(take("actual row count"));
        }
        let rest: Vec<String> = props.iter().filter(|(k, _)| k != "estimated row count" && (!analyze || k != "actual row count")).map(|(k, v)| if k.is_empty() { v.clone() } else { format!("{k}: {v}") }).collect();
        row.cells.push(rest.join("; "));
    }
    Plan { columns, rows, text: header.join("\n"), analyzed: analyze, rolled_back: false }
}

/// A session id of SHOW SESSIONS: hex digits only.
fn session_id(id: &str) -> Option<&str> {
    let id = id.trim();
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit())).then_some(id)
}

impl Dialect for CockroachDialect {
    fn kind(&self) -> Kind {
        Kind::Cockroach
    }
    fn has_databases(&self) -> bool {
        true
    }
    fn has_schemas(&self) -> bool {
        true
    }
    fn default_schema(&self) -> Option<&'static str> {
        Some("public")
    }
    /// schema changes in a transaction are not all-or-nothing in CockroachDB: run them one by one
    fn ddl_transactional(&self) -> bool {
        false
    }
    fn q(&self, name: &str) -> String {
        pg().q(name)
    }
    fn str_lit(&self, text: &str) -> String {
        pg().str_lit(text)
    }
    fn lit(&self, v: &Value) -> String {
        pg().lit(v)
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        pg().name(ctx)
    }
    fn ph(&self, i: usize) -> String {
        pg().ph(i)
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        pg().page(sql, order, limit, offset)
    }
    fn insert_defaults(&self, table: &str) -> String {
        pg().insert_defaults(table)
    }
    fn begin(&self) -> &'static str {
        "BEGIN"
    }
    fn read_only_sql(&self) -> Option<&'static str> {
        Some("SET default_transaction_read_only = on")
    }
    fn types(&self) -> &'static [&'static str] {
        &["int8", "int4", "int2", "decimal(10,2)", "float8", "bool", "string", "varchar(255)", "uuid", "date", "timestamp", "timestamptz", "time", "interval", "jsonb", "bytes", "inet", "serial8"]
    }
    fn privileges(&self) -> &'static [&'static str] {
        &["ALL", "SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "DROP", "CONNECT", "USAGE", "ZONECONFIG"]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        pg().grant_levels()
    }

    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT database_name FROM [SHOW DATABASES] ORDER BY database_name = 'system', database_name", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { system: name == "system", name }).collect())
    }

    fn schemas(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SELECT nspname FROM pg_namespace ORDER BY nspname IN ('crdb_internal', 'information_schema', 'pg_catalog', 'pg_extension'), nspname", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { system: ["crdb_internal", "information_schema", "pg_catalog", "pg_extension"].contains(&name.as_str()), name }).collect())
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let schema = [Value::Text(schema_of(ctx).to_string())];
        let rels = c.exec("SELECT table_name, table_type FROM information_schema.tables WHERE table_schema = $1 AND table_catalog = current_database() ORDER BY table_name", &schema)?;
        // comments and row estimates where pg_catalog has them (not on every version)
        let comments: HashMap<String, String> = c
            .exec("SELECT c.relname, obj_description(c.oid) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1", &schema)
            .map(|r| r.rows.iter().filter_map(|x| opt_at(x, 1).map(|d| (text_at(x, 0), d))).collect())
            .unwrap_or_default();
        let routines = c.exec("SELECT routine_name, routine_type FROM information_schema.routines WHERE routine_schema = $1 AND routine_catalog = current_database() ORDER BY routine_name", &schema).unwrap_or_default();
        let triggers = c.exec("SELECT t.tgname, c.relname FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 ORDER BY t.tgname", &schema).unwrap_or_default();
        let of = |types: &[&str]| -> Vec<ObjItem> {
            rels.rows.iter().filter(|r| types.contains(&text_at(r, 1).as_str())).map(|r| ObjItem { name: text_at(r, 0), comment: comments.get(&text_at(r, 0)).cloned().unwrap_or_default(), info: if text_at(r, 1) == "MATERIALIZED VIEW" { "materialized".into() } else { String::new() }, ..Default::default() }).collect()
        };
        let routine = |kind: &str| -> Vec<ObjItem> { routines.rows.iter().filter(|r| text_at(r, 1).eq_ignore_ascii_case(kind)).map(|r| ObjItem { name: text_at(r, 0), ..Default::default() }).collect() };
        Ok(Objects {
            tables: Some(of(&["BASE TABLE"])),
            views: Some(of(&["VIEW", "MATERIALIZED VIEW"])),
            sequences: Some(of(&["SEQUENCE"])),
            functions: Some(routine("FUNCTION")),
            procedures: Some(routine("PROCEDURE")),
            triggers: Some(triggers.rows.iter().map(|r| ObjItem { name: text_at(r, 0), table: opt_at(r, 1), ..Default::default() }).collect()),
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        match pg().table(c, ctx) {
            Ok(t) => Ok(without_rowid(t)),
            Err(e) if e.status == 404 => Err(e),
            Err(_) => table_fallback(c, ctx),
        }
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        let rel = self.name(ctx)?;
        match ctx.kind.as_deref().unwrap_or("table") {
            "function" => show_create(c, "FUNCTION ", &rel).or_else(|_| pg().ddl(c, ctx)),
            "procedure" => show_create(c, "PROCEDURE ", &rel).or_else(|_| pg().ddl(c, ctx)),
            "trigger" => {
                let table = Ctx { name: ctx.table.clone(), ..ctx.clone() };
                show_create(c, "TRIGGER ", &format!("{} ON {}", pg().q(&ident_opt(ctx.name.as_deref(), "Trigger")?), self.name(&table)?)).or_else(|_| pg().ddl(c, ctx))
            }
            // tables, views and sequences: SHOW CREATE writes the whole thing, indexes and comments included
            _ => show_create(c, "", &rel),
        }
    }

    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion> {
        let mut all = pg().completion(c, db)?;
        all.remove("crdb_internal");
        all.remove("pg_extension");
        Ok(all)
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        let mut m = pg().er(c, ctx)?;
        for t in &mut m.tables {
            t.columns.retain(|col| col.name != "rowid");
        }
        Ok(m)
    }

    fn origins(&self, c: &dyn Conn, oids: &[u32]) -> Res<HashMap<u32, Origin>> {
        pg().origins(c, oids)
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        pg().create_sql(ctx, spec)
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        pg().alter_sql(ctx, original, spec)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        pg().drop_sql(ctx, kind)
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        pg().truncate_sql(ctx)
    }

    fn create_database_sql(&self, db: &str) -> Option<Res<String>> {
        pg().create_database_sql(db)
    }

    fn create_schema_sql(&self, schema: &str) -> Option<Res<String>> {
        pg().create_schema_sql(schema)
    }

    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        let res = c.exec(&format!("EXPLAIN {}{sql}", if analyze { "ANALYZE " } else { "" }), &[])?;
        let lines: Vec<String> = res.rows.iter().map(|r| text_at(r, 0)).collect();
        Ok(parse_plan(&lines, analyze))
    }

    fn has_sessions(&self) -> bool {
        true
    }

    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        let res = c.exec(
            "SELECT session_id, node_id, user_name, client_address, application_name, active_queries, last_active_query, session_start::STRING FROM [SHOW CLUSTER SESSIONS] ORDER BY session_start",
            &[],
        )?;
        Ok(Sessions {
            columns: ["Session", "Node", "User", "Client", "Application", "Running", "Last statement", "Started"].map(String::from).to_vec(),
            rows: res.rows,
            can_cancel: true,
            own: Vec::new(),
        })
    }

    /// The sessions have text ids: see kill_sql_id.
    fn kill_sql(&self, _id: i64, _cancel: bool) -> Option<String> {
        None
    }

    fn kill_sql_id(&self, id: &str, cancel: bool) -> Option<String> {
        let id = session_id(id)?;
        Some(if cancel { format!("CANCEL QUERIES (SELECT query_id FROM [SHOW CLUSTER QUERIES] WHERE session_id = '{id}')") } else { format!("CANCEL SESSION '{id}'") })
    }

    fn has_users(&self) -> bool {
        true
    }

    fn users_roles(&self) -> bool {
        true
    }

    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        match pg().users_list(c) {
            Ok(l) => Ok(l),
            Err(_) => {
                let res = c.exec("SELECT username, options, array_to_string(member_of, ', ') FROM [SHOW USERS] ORDER BY username", &[])?;
                Ok(UsersList { columns: ["Role", "Options", "Member of"].map(String::from).to_vec(), rows: res.rows.into_iter().map(|r| UserRow { id: text_at(&r, 0), cells: r }).collect() })
            }
        }
    }

    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        let role = pg().q(&ident(id, "Role")?);
        let res = c.exec(&format!("SELECT database_name, schema_name, object_name, object_type, privilege_type, is_grantable FROM [SHOW GRANTS FOR {role}]"), &[])?;
        let mut grants: Vec<String> = res
            .rows
            .iter()
            .map(|r| {
                let path: Vec<String> = [0, 1, 2].iter().filter_map(|&i| opt_at(r, i)).filter(|s| !s.is_empty()).map(|s| pg().q(&s)).collect();
                format!("{} ON {} {}{}", text_at(r, 4), text_at(r, 3).to_lowercase(), path.join("."), if as_bool(cell(r, 5)) { " (with grant option)" } else { "" })
            })
            .collect();
        if let Ok(roles) = c.exec(&format!("SELECT role_name FROM [SHOW GRANTS ON ROLE FOR {role}]"), &[]) {
            grants.extend(roles.first_column().into_iter().map(|r| format!("member of {r}")));
        }
        Ok(grants)
    }

    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        // no SUPERUSER in CockroachDB: a member of the admin role is one
        if action == "create" && input.superuser {
            let mut out = pg().user_action(action, &UserInput { superuser: false, ..input.clone() })?;
            out.push(Stmt::new(format!("GRANT admin TO {}", pg().q(&ident(&input.name, "Role name")?))));
            return Ok(out);
        }
        pg().user_action(action, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_cockroach_overrides() {
        let d = &COCKROACH;
        assert_eq!(d.kind(), Kind::Cockroach);
        assert_eq!(d.label(), "CockroachDB");
        assert!(!d.ddl_transactional());
        assert_eq!(d.name(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap(), "\"public\".\"t\"");
        assert_eq!(d.kill_sql(5, false), None);
        assert_eq!(d.kill_sql_id("16f5b6e5d1d0a8a80000000000000001", false).unwrap(), "CANCEL SESSION '16f5b6e5d1d0a8a80000000000000001'");
        assert!(d.kill_sql_id("abc", true).unwrap().starts_with("CANCEL QUERIES (SELECT query_id FROM [SHOW CLUSTER QUERIES] WHERE session_id = 'abc')"));
        assert_eq!(d.kill_sql_id("x'; DROP", false), None);
        assert_eq!(super::super::d_postgres::POSTGRES.kill_sql_id("42", true).unwrap(), "SELECT pg_cancel_backend(42)");
        let create = d.user_action("create", &UserInput { name: "ann".into(), login: true, superuser: true, ..Default::default() }).unwrap();
        assert_eq!(create.len(), 2);
        assert!(!create[0].sql.contains("SUPERUSER"));
        assert_eq!(create[1].sql, "GRANT admin TO \"ann\"");
        let t = TableInfo {
            kind: "table".into(),
            name: "t".into(),
            pk_name: Some("t_pkey".into()),
            columns: vec![ColumnInfo { name: "a".into(), type_: "int8".into(), ..Default::default() }, ColumnInfo { name: "rowid".into(), type_: "int8".into(), default: "unique_rowid()".into(), pk: true, ..Default::default() }],
            indexes: vec![IndexInfo { name: "t_pkey".into(), columns: vec!["rowid".into()], primary: true, unique: true, ..Default::default() }],
            ..Default::default()
        };
        let t = without_rowid(t);
        assert_eq!(t.columns.len(), 1);
        assert!(t.indexes.is_empty() && t.pk_name.is_none() && t.key().is_none());
        assert_eq!(super::super::drv_postgres::cockroach_version("CockroachDB CCL v24.1.0 (x86_64-pc-linux-gnu, built 2024/05/15)"), "CockroachDB v24.1.0");
    }

    #[test]
    fn sql_cockroach_plan() {
        let text = "distribution: local\nvectorized: true\n\n• sort\n│ estimated row count: 3\n│ order: +a\n│\n└── • filter\n    │ estimated row count: 3\n    │ filter: b > 1\n    │\n    └── • scan\n          estimated row count: 10 (100% of the table; stats collected 1 minute ago)\n          table: t@t_pkey\n          spans: FULL SCAN";
        let lines: Vec<String> = text.lines().map(String::from).collect();
        let p = parse_plan(&lines, false);
        assert_eq!(p.columns, vec!["Operation", "Est. rows", "Details"]);
        assert_eq!(p.text, "distribution: local\nvectorized: true");
        assert_eq!(p.rows.iter().map(|r| (r.depth, r.cells[0].as_str())).collect::<Vec<_>>(), vec![(0, "sort"), (1, "filter"), (2, "scan")]);
        assert_eq!(p.rows[2].cells[1], "10");
        assert_eq!(p.rows[2].cells[2], "table: t@t_pkey; spans: FULL SCAN");
        let analyzed = "planning time: 1ms\nexecution time: 2ms\n\n• hash join\n│ actual row count: 4\n│ estimated row count: 5\n│\n├── • scan\n│     actual row count: 2\n│     table: a@a_pkey\n│\n└── • scan\n      actual row count: 3\n      table: b@b_pkey";
        let p = parse_plan(&analyzed.lines().map(String::from).collect::<Vec<_>>(), true);
        assert_eq!(p.columns, vec!["Operation", "Est. rows", "Rows", "Details"]);
        assert_eq!(p.rows.iter().map(|r| r.depth).collect::<Vec<_>>(), vec![0, 1, 1]);
        assert_eq!(p.rows[0].cells, vec!["hash join", "5", "4", ""]);
        assert_eq!(p.rows[2].cells, vec!["scan", "", "3", "table: b@b_pkey"]);
        assert!(p.analyzed && p.text.starts_with("planning time"));
    }
}
