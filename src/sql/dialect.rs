//! What differs from one database to the other: quoting, the catalog queries of the navigator, the statements of
//! the structure editor, plans, sessions, users. One implementation per database (d_mysql, d_postgres, d_sqlite,
//! d_mssql, d_duckdb, d_clickhouse, d_cockroach, d_tidb, d_libsql).
use super::*;

pub trait Dialect: Sync {
    fn kind(&self) -> Kind;
    fn label(&self) -> &'static str {
        self.kind().label()
    }
    /// databases above the schemas / tables (MySQL, PostgreSQL)
    fn has_databases(&self) -> bool;
    /// schemas between databases and tables (PostgreSQL)
    fn has_schemas(&self) -> bool;
    fn default_schema(&self) -> Option<&'static str> {
        None
    }
    /// structure statements can be rolled back
    fn ddl_transactional(&self) -> bool;
    /// alter_sql brings its own BEGIN / COMMIT (SQLite: PRAGMA foreign_keys must sit outside)
    fn own_transaction(&self) -> bool {
        false
    }
    /// no table or column comments (SQLite)
    fn no_comments(&self) -> bool {
        false
    }

    // ----- text of statements -----
    /// a quoted identifier
    fn q(&self, name: &str) -> String;
    /// a quoted string literal
    fn str_lit(&self, text: &str) -> String;
    /// a value as a literal
    fn lit(&self, v: &Value) -> String;
    /// the qualified name of the table of ctx (database or schema, and name); checks the names
    fn name(&self, ctx: &Ctx) -> Res<String>;
    /// the placeholder of the i-th parameter (1-based)
    fn ph(&self, i: usize) -> String;
    /// a query with its order, limit and offset
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String;
    fn insert_defaults(&self, table: &str) -> String;
    fn begin(&self) -> &'static str;
    fn commit(&self) -> &'static str {
        "COMMIT"
    }
    fn rollback(&self) -> &'static str {
        "ROLLBACK"
    }
    /// run once on the editor connections of a read-only connection
    fn read_only_sql(&self) -> Option<&'static str> {
        None
    }
    /// types offered by the structure editor
    fn types(&self) -> &'static [&'static str];

    // ----- navigator -----
    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let _ = c;
        Ok(vec![DbItem { name: "main".into(), system: false }])
    }
    fn schemas(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let _ = c;
        Ok(Vec::new())
    }
    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects>;
    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo>;
    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String>;
    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion>;
    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel>;
    /// PostgreSQL: where the columns of a result come from, by table oid
    fn origins(&self, c: &dyn Conn, oids: &[u32]) -> Res<HashMap<u32, Origin>> {
        let _ = (c, oids);
        Ok(HashMap::new())
    }

    // ----- structure -----
    /// CREATE TABLE (and its indexes, comments) from a checked spec (common::clean_spec)
    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>>;
    /// what turns `original` into `spec` (columns, indexes and keys matched through `orig`)
    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>>;
    /// kind: table | view | procedure | function | sequence | trigger | database | schema
    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String>;
    fn truncate_sql(&self, ctx: &Ctx) -> Res<String>;
    /// None: this database cannot create databases here
    fn create_database_sql(&self, db: &str) -> Option<Res<String>> {
        let _ = db;
        None
    }
    fn create_schema_sql(&self, schema: &str) -> Option<Res<String>> {
        let _ = schema;
        None
    }

    // ----- plans -----
    /// the plan of a statement; analyze: run it and measure (the caller rolls back what it changes)
    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan>;

    // ----- sessions and users -----
    fn has_sessions(&self) -> bool {
        false
    }
    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        let _ = c;
        Err(SqlError::bad(format!("{} has no sessions to list.", self.label())))
    }
    /// KILL / pg_terminate_backend; cancel: only stop the running statement
    fn kill_sql(&self, id: i64, cancel: bool) -> Option<String> {
        let _ = (id, cancel);
        None
    }
    /// The same for a session id as the sessions list shows it (its first column). CockroachDB's session ids are
    /// hex text, not numbers; the others use kill_sql.
    fn kill_sql_id(&self, id: &str, cancel: bool) -> Option<String> {
        id.trim().parse::<i64>().ok().and_then(|n| self.kill_sql(n, cancel))
    }
    fn has_users(&self) -> bool {
        false
    }
    /// users are roles that can be members of each other (PostgreSQL)
    fn users_roles(&self) -> bool {
        false
    }
    /// fixed database roles (SQL Server)
    fn db_roles(&self) -> Option<&'static [&'static str]> {
        None
    }
    fn privileges(&self) -> &'static [&'static str] {
        &[]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        &[]
    }
    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        let _ = c;
        Err(SqlError::bad(format!("{} has no users.", self.label())))
    }
    /// the grants of a user, one per line
    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        let _ = (c, id);
        Err(SqlError::bad(format!("{} has no users.", self.label())))
    }
    /// action: create | password | grant | revoke | drop
    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        let _ = (action, input);
        Err(SqlError::bad("Unknown action."))
    }
}

pub fn dialect(kind: Kind) -> &'static dyn Dialect {
    match kind {
        Kind::Mysql => &super::d_mysql::MYSQL,
        Kind::Postgres => &super::d_postgres::POSTGRES,
        Kind::Sqlite => &super::d_sqlite::SQLITE,
        Kind::Mssql => super::d_mssql::dialect(),
        Kind::Duckdb => super::d_duckdb::dialect(),
        Kind::Clickhouse => super::d_clickhouse::dialect(),
        Kind::Cockroach => super::d_cockroach::dialect(),
        Kind::Tidb => super::d_tidb::dialect(),
        Kind::Libsql => super::d_libsql::dialect(),
    }
}
