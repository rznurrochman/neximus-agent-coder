//! MySQL and MariaDB (legacy/server/sql/dialects/mysql.js). A "database" is the only level above tables (there
//! are no separate schemas).
use super::common::{self, as_i64, cell, diff_table, fk_action, ident, ident_opt, opt_at, or_str, param, privileges, text_at, ColumnsDiff};
use super::dialect::Dialect;
use super::*;

pub struct MysqlDialect;
pub static MYSQL: MysqlDialect = MysqlDialect;

fn q(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

fn str_lit(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

/// `db`.`name` of the ctx's database and the given name
fn qualified(db: Option<&str>, name: Option<&str>) -> Res<String> {
    Ok(format!("{}.{}", q(&ident_opt(db, "Database")?), q(&ident_opt(name, "Table")?)))
}

const NUMERIC_TYPES: [&str; 15] = ["tinyint", "smallint", "mediumint", "int", "integer", "bigint", "decimal", "numeric", "float", "double", "real", "bit", "year", "bool", "boolean"];

fn starts_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len() && text.is_char_boundary(prefix.len()) && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// information_schema gives MySQL defaults as bare values and MariaDB's as SQL text
fn default_sql(value: Option<&str>, extra: &str, type_: &str, mariadb: bool) -> String {
    let Some(value) = value else { return String::new() };
    if mariadb {
        return if value.eq_ignore_ascii_case("null") { String::new() } else { value.to_string() };
    }
    if extra.to_ascii_lowercase().contains("default_generated") {
        return if starts_ci(value, "current_timestamp") { value.to_string() } else { format!("({value})") };
    }
    if starts_ci(value, "current_timestamp") && (starts_ci(type_, "timestamp") || starts_ci(type_, "datetime")) {
        return value.to_string();
    }
    if NUMERIC_TYPES.iter().any(|t| starts_ci(type_, t)) {
        value.to_string()
    } else {
        str_lit(value)
    }
}

fn column_def(c: &ColumnInfo) -> String {
    let mut parts = vec![q(&c.name), c.type_.clone(), if c.nullable { "NULL" } else { "NOT NULL" }.to_string()];
    if !c.default.is_empty() && !c.auto_increment {
        parts.push(format!("DEFAULT {}", c.default));
    }
    if c.auto_increment {
        parts.push("AUTO_INCREMENT".into());
    }
    if !c.comment.is_empty() {
        parts.push(format!("COMMENT {}", str_lit(&c.comment)));
    }
    parts.join(" ")
}

fn cols(list: &[String]) -> String {
    list.iter().map(|n| q(n)).collect::<Vec<_>>().join(", ")
}

fn index_def(i: &IndexInfo) -> String {
    format!("{}INDEX {} ({})", if i.unique { "UNIQUE " } else { "" }, q(&i.name), cols(&i.columns))
}

fn fk_def(ctx: &Ctx, f: &FkInfo) -> String {
    format!(
        "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}){}{}",
        q(&f.name),
        cols(&f.columns),
        q(or_str(f.ref_schema.as_deref(), ctx.db_str())),
        q(&f.ref_table),
        cols(&f.ref_columns),
        if f.on_update != "NO ACTION" { format!(" ON UPDATE {}", f.on_update) } else { String::new() },
        if f.on_delete != "NO ACTION" { format!(" ON DELETE {}", f.on_delete) } else { String::new() },
    )
}

/// A quoted part of 'user'@'host' ('' inside is a quote): the text and what follows it.
fn quoted_part(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('\'')?;
    let mut out = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '\'' {
            if chars.peek().map(|(_, c)| *c) == Some('\'') {
                chars.next();
                out.push('\'');
            } else {
                return Some((out, &rest[i + 1..]));
            }
        } else {
            out.push(ch);
        }
    }
    None
}

/// 'user'@'host' or user@host -> (user, host); an empty host is %.
fn user_parts(id: &str) -> Res<(String, String)> {
    let quoted = quoted_part(id).and_then(|(user, rest)| {
        let (host, rest) = quoted_part(rest.strip_prefix('@')?)?;
        rest.is_empty().then_some((user, host))
    });
    let (user, host) = match quoted {
        Some(p) => p,
        None => match id.find('@') {
            Some(at) if at > 0 => (id[..at].replace("''", "'"), id[at + 1..].replace("''", "'")),
            _ => return Err(SqlError::bad("Not a user: expected user@host.")),
        },
    };
    Ok((user, if host.is_empty() { "%".into() } else { host }))
}

fn account(user: &str, host: &str) -> String {
    format!("{}@{}", str_lit(user), str_lit(host))
}

fn account_of(id: &str) -> Res<String> {
    let (user, host) = user_parts(id)?;
    Ok(account(&user, &host))
}

fn grant_target(scope: &GrantScope) -> Res<String> {
    Ok(match scope.level.as_str() {
        "table" => format!("{}.{}", q(&ident(&scope.db, "Database")?), q(&ident(&scope.table, "Table")?)),
        "database" => format!("{}.*", q(&ident(&scope.db, "Database")?)),
        _ => "*.*".into(),
    })
}

fn is_view(type_: &str) -> bool {
    type_.to_ascii_uppercase().contains("VIEW")
}

impl Dialect for MysqlDialect {
    fn kind(&self) -> Kind {
        Kind::Mysql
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
        qualified(ctx.db.as_deref(), ctx.name.as_deref())
    }
    fn ph(&self, _i: usize) -> String {
        "?".into()
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        format!("{sql}{} LIMIT {limit}{}", if order.is_empty() { String::new() } else { format!(" ORDER BY {order}") }, if offset > 0 { format!(" OFFSET {offset}") } else { String::new() })
    }
    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} () VALUES ()")
    }
    fn begin(&self) -> &'static str {
        "START TRANSACTION"
    }
    fn read_only_sql(&self) -> Option<&'static str> {
        Some("SET SESSION TRANSACTION READ ONLY")
    }
    fn types(&self) -> &'static [&'static str] {
        &["int", "bigint", "smallint", "tinyint(1)", "decimal(10,2)", "double", "varchar(255)", "char(36)", "text", "longtext", "date", "datetime", "timestamp", "time", "json", "blob", "longblob", "boolean"]
    }
    fn privileges(&self) -> &'static [&'static str] {
        &["ALL PRIVILEGES", "SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "ALTER", "DROP", "INDEX", "REFERENCES", "EXECUTE", "CREATE VIEW", "SHOW VIEW", "TRIGGER"]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        &["global", "database", "table"]
    }

    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let res = c.exec("SHOW DATABASES", &[])?;
        Ok(res.first_column().into_iter().map(|name| DbItem { system: ["information_schema", "mysql", "performance_schema", "sys"].contains(&name.as_str()), name }).collect())
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let db = [param(ctx.db.as_deref())];
        let tables = c.exec("SELECT TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT, ENGINE, DATA_LENGTH + INDEX_LENGTH FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME", &db)?;
        let routines = c.exec("SELECT ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME", &db)?;
        let triggers = c.exec("SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, ACTION_TIMING, EVENT_MANIPULATION FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = ? ORDER BY TRIGGER_NAME", &db)?;
        let named = |r: &Vec<Value>| ObjItem { name: text_at(r, 0), ..Default::default() };
        let routine = |kind: &str| routines.rows.iter().filter(|r| text_at(r, 1) == kind).map(named).collect();
        Ok(Objects {
            tables: Some(
                tables
                    .rows
                    .iter()
                    .filter(|r| !is_view(&text_at(r, 1)))
                    .map(|r| ObjItem { name: text_at(r, 0), rows: as_i64(cell(r, 2)), comment: text_at(r, 3), info: text_at(r, 4), size: as_i64(cell(r, 5)), ..Default::default() })
                    .collect(),
            ),
            views: Some(tables.rows.iter().filter(|r| is_view(&text_at(r, 1))).map(named).collect()),
            procedures: Some(routine("PROCEDURE")),
            functions: Some(routine("FUNCTION")),
            sequences: None,
            triggers: Some(
                triggers.rows.iter().map(|r| ObjItem { name: text_at(r, 0), table: opt_at(r, 1), info: format!("{} {}", text_at(r, 2), text_at(r, 3)), ..Default::default() }).collect(),
            ),
        })
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        let (db, table) = (ctx.db_str(), ctx.name_str());
        let args = [param(ctx.db.as_deref()), param(ctx.name.as_deref())];
        let head = c.exec("SELECT TABLE_TYPE, TABLE_COMMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?", &args)?;
        let Some(h) = head.rows.first() else {
            return Err(SqlError::new(404, format!("{db}.{table} does not exist (any more).")));
        };
        let columns = c.exec("SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_DEFAULT, EXTRA, COLUMN_KEY, COLUMN_COMMENT FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION", &args)?;
        let stats = c.exec("SELECT INDEX_NAME, NON_UNIQUE, COLUMN_NAME FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY INDEX_NAME, SEQ_IN_INDEX", &args)?;
        let fks = c.exec(
            "SELECT k.CONSTRAINT_NAME, k.COLUMN_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME, r.UPDATE_RULE, r.DELETE_RULE \
             FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.REFERENTIAL_CONSTRAINTS r ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
             WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL ORDER BY k.CONSTRAINT_NAME, k.ORDINAL_POSITION",
            &args,
        )?;
        let mut indexes: Vec<IndexInfo> = Vec::new();
        for r in &stats.rows {
            let index = text_at(r, 0);
            let at = match indexes.iter().position(|i| i.name == index) {
                Some(at) => at,
                None => {
                    indexes.push(IndexInfo { unique: as_i64(cell(r, 1)) == Some(0), primary: index == "PRIMARY", name: index, ..Default::default() });
                    indexes.len() - 1
                }
            };
            if let Some(column) = opt_at(r, 2) {
                indexes[at].columns.push(column);
            }
        }
        let mut foreign_keys: Vec<FkInfo> = Vec::new();
        for r in &fks.rows {
            let fk = text_at(r, 0);
            let at = match foreign_keys.iter().position(|f| f.name == fk) {
                Some(at) => at,
                None => {
                    let ref_schema = opt_at(r, 2).filter(|s| s != db);
                    foreign_keys.push(FkInfo { name: fk, ref_schema, ref_table: text_at(r, 3), on_update: fk_action(&text_at(r, 5)), on_delete: fk_action(&text_at(r, 6)), ..Default::default() });
                    foreign_keys.len() - 1
                }
            };
            foreign_keys[at].columns.push(text_at(r, 1));
            foreign_keys[at].ref_columns.push(text_at(r, 4));
        }
        let mariadb = c.mariadb();
        Ok(TableInfo { unkept: Vec::new(),
            kind: if is_view(&text_at(h, 0)) { "view" } else { "table" }.into(),
            name: table.to_string(),
            comment: text_at(h, 1),
            pk_name: Some("PRIMARY".into()),
            columns: columns
                .rows
                .iter()
                .map(|r| {
                    let extra = text_at(r, 4);
                    ColumnInfo {
                        name: text_at(r, 0),
                        type_: text_at(r, 1),
                        nullable: text_at(r, 2) == "YES",
                        default: default_sql(opt_at(r, 3).as_deref(), &extra, &text_at(r, 1), mariadb),
                        auto_increment: extra.to_ascii_lowercase().contains("auto_increment"),
                        comment: text_at(r, 6),
                        pk: text_at(r, 5) == "PRI",
                        generated: None,
                        orig: None,
                    }
                })
                .collect(),
            indexes,
            foreign_keys,
            triggers: Vec::new(),
        })
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        let kind = ctx.kind.as_deref().unwrap_or("");
        let what = match kind {
            "table" => "TABLE",
            "view" => "VIEW",
            "procedure" => "PROCEDURE",
            "function" => "FUNCTION",
            "trigger" => "TRIGGER",
            _ => return Err(SqlError::bad(format!("No DDL for a {kind}."))),
        };
        let res = c.exec(&format!("SHOW CREATE {what} {}.{}", q(&ident_opt(ctx.db.as_deref(), "Database")?), q(&ident_opt(ctx.name.as_deref(), "Name")?)), &[])?;
        let at = if what == "TABLE" || what == "VIEW" { 1 } else { 2 };
        match res.rows.first().and_then(|r| opt_at(r, at)) {
            Some(text) => Ok(format!("{text};")),
            None => Err(SqlError::new(403, format!("The {kind}'s definition is not visible to this user."))),
        }
    }

    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion> {
        let res = c.exec("SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION LIMIT 60000", &[param(db)])?;
        let mut tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in &res.rows {
            tables.entry(text_at(r, 0)).or_default().push(text_at(r, 1));
        }
        Ok(BTreeMap::from([(String::new(), tables)]))
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        let db = param(ctx.db.as_deref());
        let columns = c.exec(
            "SELECT c.TABLE_NAME, c.COLUMN_NAME, c.COLUMN_TYPE, c.COLUMN_KEY, c.IS_NULLABLE FROM information_schema.COLUMNS c JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME WHERE c.TABLE_SCHEMA = ? AND t.TABLE_TYPE = 'BASE TABLE' ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION",
            std::slice::from_ref(&db),
        )?;
        let fks = c.exec(
            "SELECT CONSTRAINT_NAME, TABLE_NAME, COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA = ? AND REFERENCED_TABLE_SCHEMA = ? ORDER BY CONSTRAINT_NAME, ORDINAL_POSITION",
            &[db.clone(), db],
        )?;
        Ok(common::er_model(
            columns.rows.iter().map(|r| (text_at(r, 0), text_at(r, 1), text_at(r, 2), text_at(r, 3) == "PRI", text_at(r, 4) == "YES")).collect(),
            fks.rows.iter().map(|r| (format!("{}.{}", text_at(r, 1), text_at(r, 0)), text_at(r, 1), text_at(r, 2), text_at(r, 3), text_at(r, 4))).collect(),
        ))
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let pk: Vec<String> = spec.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        let mut lines: Vec<String> = spec.columns.iter().map(column_def).collect();
        if !pk.is_empty() {
            lines.push(format!("PRIMARY KEY ({})", cols(&pk)));
        }
        lines.extend(spec.indexes.iter().map(index_def));
        lines.extend(spec.foreign_keys.iter().map(|f| fk_def(ctx, f)));
        let comment = if spec.comment.is_empty() { String::new() } else { format!(" COMMENT={}", str_lit(&spec.comment)) };
        Ok(vec![Stmt::new(format!("CREATE TABLE {} (\n  {}\n){comment}", qualified(ctx.db.as_deref(), Some(&spec.name))?, lines.join(",\n  ")))])
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        let d = diff_table(original, spec);
        let mut out = Vec::new();
        let mut table = qualified(ctx.db.as_deref(), Some(&original.name))?;
        if d.renamed_table {
            let renamed = qualified(ctx.db.as_deref(), Some(&spec.name))?;
            out.push(Stmt::new(format!("RENAME TABLE {table} TO {renamed}")));
            table = renamed;
        }
        let mut parts: Vec<String> = Vec::new();
        for f in &d.foreign_keys.dropped {
            parts.push(format!("DROP FOREIGN KEY {}", q(&f.name)));
        }
        for i in &d.indexes.dropped {
            parts.push(format!("DROP INDEX {}", q(&i.name)));
        }
        // an AUTO_INCREMENT column must stay part of a key, so the key is replaced in the same statement
        if d.pk_changed && !d.old_pk.is_empty() {
            parts.push("DROP PRIMARY KEY".into());
        }
        for c in &d.columns.dropped {
            parts.push(format!("DROP COLUMN {}", q(&c.name)));
        }
        let commented: Vec<&ColumnInfo> = d.columns.commented.iter().copied().filter(|c| c.orig.as_deref().is_some_and(|o| !o.is_empty())).collect();
        for c in &spec.columns {
            if ColumnsDiff::has(&d.columns.renamed, c) || ColumnsDiff::has(&d.columns.changed, c) || ColumnsDiff::has(&commented, c) {
                let orig = c.orig.as_deref().unwrap_or_default();
                parts.push(if orig != c.name { format!("CHANGE COLUMN {} {}", q(orig), column_def(c)) } else { format!("MODIFY COLUMN {}", column_def(c)) });
            }
        }
        for c in &d.columns.added {
            parts.push(format!("ADD COLUMN {}", column_def(c)));
        }
        if d.pk_changed && !d.new_pk.is_empty() {
            parts.push(format!("ADD PRIMARY KEY ({})", cols(&d.new_pk)));
        }
        for i in &d.indexes.added {
            parts.push(format!("ADD {}", index_def(i)));
        }
        for f in &d.foreign_keys.added {
            parts.push(format!("ADD {}", fk_def(ctx, f)));
        }
        if d.comment_changed {
            parts.push(format!("COMMENT={}", str_lit(&spec.comment)));
        }
        // dropped foreign keys first, on their own: MySQL refuses to drop and re-add the same name in one statement
        let (drops_fk, rest): (Vec<String>, Vec<String>) = parts.iter().cloned().partition(|p| p.starts_with("DROP FOREIGN KEY"));
        if !drops_fk.is_empty() && !d.foreign_keys.added.is_empty() {
            out.push(Stmt::new(format!("ALTER TABLE {table}\n  {}", drops_fk.join(",\n  "))));
            if !rest.is_empty() {
                out.push(Stmt::new(format!("ALTER TABLE {table}\n  {}", rest.join(",\n  "))));
            }
        } else if !parts.is_empty() {
            out.push(Stmt::new(format!("ALTER TABLE {table}\n  {}", parts.join(",\n  "))));
        }
        Ok(out)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        let what = match kind {
            "table" => "TABLE",
            "view" => "VIEW",
            "procedure" => "PROCEDURE",
            "function" => "FUNCTION",
            "trigger" => "TRIGGER",
            "database" => return Ok(format!("DROP DATABASE {}", q(&ident_opt(ctx.db.as_deref(), "Database")?))),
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

    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        if analyze && !c.mariadb() {
            let res = c.exec(&format!("EXPLAIN ANALYZE {sql}"), &[])?;
            let text = res.rows.first().map(|r| text_at(r, 0)).unwrap_or_default();
            let lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
            let rows = lines
                .iter()
                .map(|l| {
                    let body = l.trim_start();
                    let indent = l.chars().count() - body.chars().count();
                    let cell = body.trim_end();
                    let cell = cell.strip_prefix("->").map(|s| s.trim_start()).unwrap_or(cell);
                    PlanRow { depth: indent / 4, cells: vec![cell.to_string()] }
                })
                .collect();
            return Ok(Plan { columns: vec!["Plan".into()], rows, text: lines.join("\n"), analyzed: true, rolled_back: false });
        }
        let res = c.exec(&format!("{} {sql}", if analyze { "ANALYZE" } else { "EXPLAIN" }), &[])?;
        Ok(Plan {
            columns: res.columns.iter().map(|x| x.name.clone()).collect(),
            rows: res.rows.iter().map(|r| PlanRow { depth: 0, cells: r.iter().map(Value::full_text).collect() }).collect(),
            text: String::new(),
            analyzed: analyze,
            rolled_back: false,
        })
    }

    fn has_sessions(&self) -> bool {
        true
    }

    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        let res = c.exec("SELECT ID, USER, HOST, DB, COMMAND, TIME, STATE, INFO FROM information_schema.PROCESSLIST ORDER BY ID", &[])?;
        Ok(Sessions {
            columns: ["Id", "User", "Host", "Database", "Command", "Time (s)", "State", "Statement"].map(String::from).to_vec(),
            rows: res.rows,
            can_cancel: true,
            own: Vec::new(),
        })
    }

    fn kill_sql(&self, id: i64, cancel: bool) -> Option<String> {
        Some(format!("KILL {}{id}", if cancel { "QUERY " } else { "" }))
    }

    fn has_users(&self) -> bool {
        true
    }

    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        let res = c.exec("SELECT User, Host, plugin FROM mysql.user ORDER BY User, Host", &[])?;
        Ok(UsersList {
            columns: ["User", "Host", "Authentication"].map(String::from).to_vec(),
            rows: res.rows.into_iter().map(|r| UserRow { id: account(&text_at(&r, 0), &text_at(&r, 1)), cells: r }).collect(),
        })
    }

    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        Ok(c.exec(&format!("SHOW GRANTS FOR {}", account_of(id)?), &[])?.first_column())
    }

    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        match action {
            "create" => {
                let who = account(&ident(&input.name, "User name")?, if input.host.is_empty() { "%" } else { &input.host });
                Ok(vec![Stmt::hidden(format!("CREATE USER {who} IDENTIFIED BY {}", str_lit(&input.password)), format!("CREATE USER {who} IDENTIFIED BY {HIDDEN}"))])
            }
            "password" => {
                let who = account_of(&input.id)?;
                Ok(vec![Stmt::hidden(format!("ALTER USER {who} IDENTIFIED BY {}", str_lit(&input.password)), format!("ALTER USER {who} IDENTIFIED BY {HIDDEN}"))])
            }
            "grant" => {
                let (privs, target, who) = (privileges(&input.privileges)?, grant_target(&input.scope)?, account_of(&input.id)?);
                Ok(vec![Stmt::new(format!("GRANT {privs} ON {target} TO {who}{}", if input.with_grant { " WITH GRANT OPTION" } else { "" }))])
            }
            "revoke" => {
                let (privs, target, who) = (privileges(&input.privileges)?, grant_target(&input.scope)?, account_of(&input.id)?);
                Ok(vec![Stmt::new(format!("REVOKE {privs} ON {target} FROM {who}"))])
            }
            "drop" => Ok(vec![Stmt::new(format!("DROP USER {}", account_of(&input.id)?))]),
            _ => Err(SqlError::bad("Unknown action.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn ctx() -> Ctx {
        Ctx { db: Some("shop".into()), name: Some("t".into()), ..Default::default() }
    }

    fn c(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), nullable: true, orig: Some(name.into()), ..Default::default() }
    }

    /// A loaded table: id (key, auto increment), name, price; an index on name; a key to the users table.
    fn original() -> TableInfo {
        let mut id = c("id", "int");
        id.pk = true;
        id.nullable = false;
        id.auto_increment = true;
        TableInfo {
            kind: "table".into(),
            name: "t".into(),
            pk_name: Some("PRIMARY".into()),
            columns: vec![ColumnInfo { orig: None, ..id }, ColumnInfo { orig: None, ..c("name", "varchar(50)") }, ColumnInfo { orig: None, ..c("user_id", "int") }],
            indexes: vec![
                IndexInfo { name: "PRIMARY".into(), columns: vec!["id".into()], unique: true, primary: true, ..Default::default() },
                IndexInfo { name: "ix_name".into(), columns: vec!["name".into()], ..Default::default() },
            ],
            foreign_keys: vec![FkInfo { name: "fk_user".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], on_update: "NO ACTION".into(), on_delete: "CASCADE".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    /// The editor's copy of the original, every item with its orig.
    fn edited() -> TableInfo {
        let mut s = original();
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

    fn alter(s: &TableInfo) -> Vec<String> {
        let spec = common::clean_spec(s).unwrap();
        MYSQL.alter_sql(&ctx(), &original(), &spec).unwrap().into_iter().map(|s| s.sql).collect()
    }

    #[test]
    fn sqlcore_mysql_quoting() {
        assert_eq!(MYSQL.q("a`b"), "`a``b`");
        assert_eq!(MYSQL.str_lit("it's a \\ path"), "'it''s a \\\\ path'");
        assert_eq!(MYSQL.lit(&Value::Null), "NULL");
        assert_eq!(MYSQL.lit(&Value::Int(-3)), "-3");
        assert_eq!(MYSQL.lit(&Value::Float(2.5)), "2.5");
        assert_eq!(MYSQL.lit(&Value::Bool(true)), "1");
        assert_eq!(MYSQL.lit(&Value::Bool(false)), "0");
        assert_eq!(MYSQL.lit(&Value::Text("o'k".into())), "'o''k'");
        assert_eq!(MYSQL.lit(&Value::Bin { bytes: vec![0xde, 0xad], size: 2 }), "X'dead'");
        assert_eq!(MYSQL.lit(&Value::Cut { text: "ab".into(), size: 10 }), "'ab'");
        assert_eq!(MYSQL.name(&ctx()).unwrap(), "`shop`.`t`");
        assert_eq!(MYSQL.name(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap_err().message, "Database is missing or not a valid name.");
        assert_eq!(MYSQL.ph(3), "?");
        assert_eq!(MYSQL.page("SELECT 1", "", 10, 0), "SELECT 1 LIMIT 10");
        assert_eq!(MYSQL.page("SELECT 1", "`a`", 10, 5), "SELECT 1 ORDER BY `a` LIMIT 10 OFFSET 5");
        assert_eq!(MYSQL.drop_sql(&ctx(), "database").unwrap(), "DROP DATABASE `shop`");
        assert_eq!(MYSQL.drop_sql(&ctx(), "view").unwrap(), "DROP VIEW `shop`.`t`");
        assert_eq!(MYSQL.drop_sql(&ctx(), "schema").unwrap_err().message, "Cannot drop a schema here.");
        assert_eq!(MYSQL.truncate_sql(&ctx()).unwrap(), "TRUNCATE TABLE `shop`.`t`");
        assert_eq!(MYSQL.create_database_sql("x").unwrap().unwrap(), "CREATE DATABASE `x`");
        assert_eq!(MYSQL.kill_sql(7, true).unwrap(), "KILL QUERY 7");
    }

    #[test]
    fn sqlcore_mysql_defaults() {
        assert_eq!(default_sql(None, "", "int", false), "");
        assert_eq!(default_sql(Some("0"), "", "int(11)", false), "0");
        assert_eq!(default_sql(Some("abc"), "", "varchar(5)", false), "'abc'");
        assert_eq!(default_sql(Some("CURRENT_TIMESTAMP"), "DEFAULT_GENERATED", "timestamp", false), "CURRENT_TIMESTAMP");
        assert_eq!(default_sql(Some("uuid()"), "DEFAULT_GENERATED", "char(36)", false), "(uuid())");
        assert_eq!(default_sql(Some("b'1'"), "", "bit(1)", false), "b'1'");
        assert_eq!(default_sql(Some("NULL"), "", "int", true), "");
        assert_eq!(default_sql(Some("'x'"), "", "varchar(5)", true), "'x'");
    }

    #[test]
    fn sqlcore_mysql_users() {
        assert_eq!(user_parts("'bob'@'%'").unwrap(), ("bob".into(), "%".into()));
        assert_eq!(user_parts("'o''neil'@'local''host'").unwrap(), ("o'neil".into(), "local'host".into()));
        assert_eq!(user_parts("bob@").unwrap(), ("bob".into(), "%".into()));
        assert_eq!(user_parts("bob@10.0.0.1").unwrap(), ("bob".into(), "10.0.0.1".into()));
        assert_eq!(user_parts("bob").unwrap_err().message, "Not a user: expected user@host.");
        let input = UserInput { name: "bob".into(), password: "p'w".into(), ..Default::default() };
        let s = MYSQL.user_action("create", &input).unwrap();
        assert_eq!(s[0].sql, "CREATE USER 'bob'@'%' IDENTIFIED BY 'p''w'");
        assert_eq!(s[0].shown, "CREATE USER 'bob'@'%' IDENTIFIED BY '********'");
        let input = UserInput { id: "'bob'@'%'".into(), privileges: "select, insert".into(), scope: GrantScope { level: "database".into(), db: "shop".into(), ..Default::default() }, with_grant: true, ..Default::default() };
        assert_eq!(MYSQL.user_action("grant", &input).unwrap()[0].sql, "GRANT SELECT, INSERT ON `shop`.* TO 'bob'@'%' WITH GRANT OPTION");
        let input = UserInput { scope: GrantScope { level: "table".into(), db: "shop".into(), table: "t".into(), ..Default::default() }, ..input };
        assert_eq!(MYSQL.user_action("revoke", &input).unwrap()[0].sql, "REVOKE SELECT, INSERT ON `shop`.`t` FROM 'bob'@'%'");
        assert_eq!(MYSQL.user_action("drop", &input).unwrap()[0].sql, "DROP USER 'bob'@'%'");
        assert_eq!(MYSQL.user_action("password", &UserInput { id: "bob@h".into(), password: "x".into(), ..Default::default() }).unwrap()[0].shown, "ALTER USER 'bob'@'h' IDENTIFIED BY '********'");
        assert_eq!(MYSQL.user_action("nope", &input).unwrap_err().message, "Unknown action.");
    }

    #[test]
    fn sqlcore_mysql_create() {
        let mut s = edited();
        s.comment = "items".into();
        s.columns[1].comment = "the name".into();
        s.columns[1].default = "'x'".into();
        let spec = common::clean_spec(&s).unwrap();
        let sql = &MYSQL.create_sql(&ctx(), &spec).unwrap()[0].sql;
        assert_eq!(
            sql,
            "CREATE TABLE `shop`.`t` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `name` varchar(50) NULL DEFAULT 'x' COMMENT 'the name',\n  `user_id` int NULL,\n  PRIMARY KEY (`id`),\n  INDEX `ix_name` (`name`),\n  CONSTRAINT `fk_user` FOREIGN KEY (`user_id`) REFERENCES `shop`.`users` (`id`) ON DELETE CASCADE\n) COMMENT='items'"
        );
    }

    #[test]
    fn sqlcore_mysql_alter() {
        // nothing changed: nothing to run
        assert!(alter(&edited()).is_empty());
        // rename the table
        let mut s = edited();
        s.name = "t2".into();
        assert_eq!(alter(&s), vec!["RENAME TABLE `shop`.`t` TO `shop`.`t2`"]);
        // add, drop, rename and modify columns
        let mut s = edited();
        s.columns[1].name = "title".into();
        s.indexes[0].columns = vec!["title".into()];
        s.columns[2].type_ = "bigint".into();
        s.columns.push(ColumnInfo { orig: None, default: "0".into(), ..c("qty", "int") });
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  CHANGE COLUMN `name` `title` varchar(50) NULL,\n  MODIFY COLUMN `user_id` bigint NULL,\n  ADD COLUMN `qty` int NULL DEFAULT 0"]);
        let mut s = edited();
        s.columns.remove(1);
        s.indexes.clear();
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  DROP INDEX `ix_name`,\n  DROP COLUMN `name`"]);
        // a comment alone redefines the column
        let mut s = edited();
        s.columns[1].comment = "n".into();
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  MODIFY COLUMN `name` varchar(50) NULL COMMENT 'n'"]);
        // primary key change
        let mut s = edited();
        s.columns[1].pk = true;
        s.columns[1].nullable = false;
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  DROP PRIMARY KEY,\n  MODIFY COLUMN `name` varchar(50) NOT NULL,\n  ADD PRIMARY KEY (`id`, `name`)"]);
        // index add / drop (a changed index is dropped and added again)
        let mut s = edited();
        s.indexes[0].unique = true;
        s.indexes.push(IndexInfo { name: "ix_user".into(), columns: vec!["user_id".into()], ..Default::default() });
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  DROP INDEX `ix_name`,\n  ADD UNIQUE INDEX `ix_name` (`name`),\n  ADD INDEX `ix_user` (`user_id`)"]);
        // a foreign key that changes: dropped in its own statement, then added again
        let mut s = edited();
        s.foreign_keys[0].on_delete = "SET NULL".into();
        s.comment = "c".into();
        assert_eq!(
            alter(&s),
            vec!["ALTER TABLE `shop`.`t`\n  DROP FOREIGN KEY `fk_user`", "ALTER TABLE `shop`.`t`\n  ADD CONSTRAINT `fk_user` FOREIGN KEY (`user_id`) REFERENCES `shop`.`users` (`id`) ON DELETE SET NULL,\n  COMMENT='c'"]
        );
        // a foreign key dropped for good stays in one statement
        let mut s = edited();
        s.foreign_keys.clear();
        s.indexes.clear();
        assert_eq!(alter(&s), vec!["ALTER TABLE `shop`.`t`\n  DROP FOREIGN KEY `fk_user`,\n  DROP INDEX `ix_name`"]);
    }

    /// Answers each statement with the next prepared result, and keeps what was asked.
    struct Fake {
        results: RefCell<Vec<QResult>>,
        asked: RefCell<Vec<(String, Vec<Value>)>>,
        mariadb: bool,
    }

    impl Conn for Fake {
        fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult> {
            self.asked.borrow_mut().push((sql.to_string(), params.to_vec()));
            let mut r = self.results.borrow_mut();
            Ok(if r.is_empty() { QResult::default() } else { r.remove(0) })
        }
        fn mariadb(&self) -> bool {
            self.mariadb
        }
    }

    fn rows(rows: Vec<Vec<Value>>) -> QResult {
        QResult { rows, ..Default::default() }
    }

    fn t(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn sqlcore_mysql_table_info() {
        let fake = Fake {
            results: RefCell::new(vec![
                rows(vec![vec![t("BASE TABLE"), t("")]]),
                rows(vec![
                    vec![t("id"), t("int"), t("NO"), Value::Null, t("auto_increment"), t("PRI"), t("")],
                    vec![t("name"), t("varchar(9)"), t("YES"), t("x"), t(""), t(""), t("c")],
                    vec![t("user_id"), t("int"), t("YES"), Value::Null, t(""), t("MUL"), t("")],
                ]),
                rows(vec![vec![t("PRIMARY"), Value::Int(0), t("id")], vec![t("ix"), t("1"), t("name")]]),
                rows(vec![vec![t("fk"), t("user_id"), t("shop"), t("users"), t("id"), t("CASCADE"), t("RESTRICT")]]),
            ]),
            asked: RefCell::new(Vec::new()),
            mariadb: false,
        };
        let info = MYSQL.table(&fake, &ctx()).unwrap();
        assert_eq!(fake.asked.borrow()[0].1, vec![t("shop"), t("t")]);
        assert_eq!(info.kind, "table");
        assert!(info.columns[0].pk && info.columns[0].auto_increment && !info.columns[0].nullable);
        assert_eq!(info.columns[1].default, "'x'");
        assert_eq!(info.indexes.len(), 2);
        assert!(info.indexes[0].primary && info.indexes[0].unique);
        assert!(!info.indexes[1].unique);
        assert_eq!(info.foreign_keys[0].ref_schema, None);
        assert_eq!(info.foreign_keys[0].on_delete, "RESTRICT");
        assert_eq!(info.key(), Some(vec!["id".to_string()]));
        let gone = Fake { results: RefCell::new(vec![]), asked: RefCell::new(Vec::new()), mariadb: false };
        let err = MYSQL.table(&gone, &ctx()).unwrap_err();
        assert_eq!((err.status, err.message.as_str()), (404, "shop.t does not exist (any more)."));
    }

    #[test]
    fn sqlcore_mysql_explain() {
        let text = "-> Nested loop  (cost=1)\n    -> Table scan on a\n        -> Index lookup on b\n";
        let fake = Fake { results: RefCell::new(vec![rows(vec![vec![t(text)]])]), asked: RefCell::new(Vec::new()), mariadb: false };
        let plan = MYSQL.explain(&fake, "SELECT 1", true).unwrap();
        assert_eq!(fake.asked.borrow()[0].0, "EXPLAIN ANALYZE SELECT 1");
        assert_eq!(plan.rows.iter().map(|r| r.depth).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(plan.rows[1].cells, vec!["Table scan on a".to_string()]);
        let maria = Fake { results: RefCell::new(vec![]), asked: RefCell::new(Vec::new()), mariadb: true };
        MYSQL.explain(&maria, "SELECT 1", true).unwrap();
        assert_eq!(maria.asked.borrow()[0].0, "ANALYZE SELECT 1");
    }
}
