//! libSQL / Turso: SQLite's SQL (sqlite_master, the pragma table functions, EXPLAIN QUERY PLAN), reached over HTTP
//! (drv_libsql). What differs from a local file: one database ("main", no ATTACH on Turso), no file to back up or
//! open read-only (a read-only connection is kept read-only by Neximus), and every statement is a round trip.
use super::d_sqlite::SQLITE;
use super::dialect::Dialect;
use super::*;

pub struct LibsqlDialect;
pub static LIBSQL: LibsqlDialect = LibsqlDialect;

pub fn dialect() -> &'static dyn Dialect {
    &LIBSQL
}

fn lite() -> &'static dyn Dialect {
    &SQLITE
}

impl Dialect for LibsqlDialect {
    fn kind(&self) -> Kind {
        Kind::Libsql
    }
    fn has_databases(&self) -> bool {
        false
    }
    fn has_schemas(&self) -> bool {
        false
    }
    fn ddl_transactional(&self) -> bool {
        lite().ddl_transactional()
    }
    /// the rebuild of a table brings its own BEGIN / COMMIT around PRAGMA foreign_keys (the stream keeps both)
    fn own_transaction(&self) -> bool {
        lite().own_transaction()
    }
    fn no_comments(&self) -> bool {
        true
    }
    fn q(&self, name: &str) -> String {
        lite().q(name)
    }
    fn str_lit(&self, text: &str) -> String {
        lite().str_lit(text)
    }
    fn lit(&self, v: &Value) -> String {
        lite().lit(v)
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        lite().name(ctx)
    }
    fn ph(&self, i: usize) -> String {
        lite().ph(i)
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        lite().page(sql, order, limit, offset)
    }
    fn insert_defaults(&self, table: &str) -> String {
        lite().insert_defaults(table)
    }
    fn begin(&self) -> &'static str {
        lite().begin()
    }
    fn commit(&self) -> &'static str {
        lite().commit()
    }
    fn rollback(&self) -> &'static str {
        lite().rollback()
    }
    fn types(&self) -> &'static [&'static str] {
        lite().types()
    }
    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        lite().databases(c)
    }
    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        lite().objects(c, ctx)
    }
    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        lite().table(c, ctx)
    }
    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        lite().ddl(c, ctx)
    }
    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion> {
        lite().completion(c, db)
    }
    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        lite().er(c, ctx)
    }
    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        lite().create_sql(ctx, spec)
    }
    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        lite().alter_sql(ctx, original, spec)
    }
    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        lite().drop_sql(ctx, kind)
    }
    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        lite().truncate_sql(ctx)
    }
    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        lite().explain(c, sql, analyze)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_libsql_dialect() {
        let d = &LIBSQL;
        assert_eq!(d.kind(), Kind::Libsql);
        assert_eq!(d.label(), "libSQL / Turso");
        assert_eq!(d.name(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap(), "\"t\"");
        assert_eq!(d.ph(1), "?");
        assert!(!d.has_sessions() && !d.has_users() && d.create_database_sql("x").is_none());
        assert_eq!(d.truncate_sql(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap(), SQLITE.truncate_sql(&Ctx { name: Some("t".into()), ..Default::default() }).unwrap());
    }
}
