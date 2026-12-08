//! TiDB: the MySQL dialect (same protocol and information_schema) with TiDB's own ways where they differ: its
//! EXPLAIN tree (id / estRows / task / access object / operator info), KILL TIDB, AUTO_RANDOM keys, sequences, no
//! stored procedures, functions or triggers, no session read-only mode.
use super::common::{opt_at, param, text_at};
use super::d_mysql::MYSQL;
use super::dialect::Dialect;
use super::*;
use regex::Regex;

pub struct TidbDialect;
pub static TIDB: TidbDialect = TidbDialect;

pub fn dialect() -> &'static dyn Dialect {
    &TIDB
}

fn my() -> &'static dyn Dialect {
    &MYSQL
}

/// The depth of a TiDB plan row from the tree drawn in its id ("└─TableReader_7" is one level down, "  └─..."
/// two), and the operator without the drawing.
pub(crate) fn plan_id(id: &str) -> (usize, String) {
    let lead: String = id.chars().take_while(|c| matches!(c, ' ' | '│' | '├' | '└' | '─')).collect();
    let n = lead.chars().count();
    (n.div_ceil(2), id[lead.len()..].to_string())
}

/// The plan of TiDB's EXPLAIN [ANALYZE]: a table whose id column draws the tree.
pub(crate) fn plan_of(res: &QResult, analyze: bool) -> Plan {
    let columns: Vec<String> = res.columns.iter().map(|c| c.name.clone()).collect();
    let rows = res
        .rows
        .iter()
        .map(|r| {
            let (depth, op) = plan_id(&text_at(r, 0));
            let mut cells = vec![op];
            cells.extend(r.iter().skip(1).map(Value::full_text));
            PlanRow { depth, cells }
        })
        .collect();
    Plan { columns, rows, text: String::new(), analyzed: analyze, rolled_back: false }
}

/// AUTO_RANDOM(n) of each column, from SHOW CREATE TABLE ("`id` bigint(20) NOT NULL /*T![auto_rand] AUTO_RANDOM(5) */").
pub(crate) fn auto_random(create: &str) -> HashMap<String, String> {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?m)^\s*`((?:[^`]|``)+)`[^\n]*?\bAUTO_RANDOM(\(\s*\d+(?:\s*,\s*\d+)?\s*\))?").expect("regex"));
    re.captures_iter(create).map(|c| (c[1].replace("``", "`"), format!("AUTO_RANDOM{}", c.get(2).map(|m| m.as_str()).unwrap_or("")))).collect()
}

impl Dialect for TidbDialect {
    fn kind(&self) -> Kind {
        Kind::Tidb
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
        my().q(name)
    }
    fn str_lit(&self, text: &str) -> String {
        my().str_lit(text)
    }
    fn lit(&self, v: &Value) -> String {
        my().lit(v)
    }
    fn name(&self, ctx: &Ctx) -> Res<String> {
        my().name(ctx)
    }
    fn ph(&self, i: usize) -> String {
        my().ph(i)
    }
    fn page(&self, sql: &str, order: &str, limit: usize, offset: usize) -> String {
        my().page(sql, order, limit, offset)
    }
    fn insert_defaults(&self, table: &str) -> String {
        my().insert_defaults(table)
    }
    fn begin(&self) -> &'static str {
        "START TRANSACTION"
    }
    /// SET SESSION TRANSACTION READ ONLY is a no-op that TiDB refuses by default: read-only is kept by Neximus only
    fn read_only_sql(&self) -> Option<&'static str> {
        None
    }
    fn types(&self) -> &'static [&'static str] {
        &["int", "bigint", "bigint AUTO_RANDOM", "smallint", "tinyint(1)", "decimal(10,2)", "double", "varchar(255)", "char(36)", "text", "longtext", "date", "datetime", "timestamp", "time", "json", "blob", "longblob", "boolean"]
    }
    fn privileges(&self) -> &'static [&'static str] {
        &["ALL PRIVILEGES", "SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "ALTER", "DROP", "INDEX", "REFERENCES", "CREATE VIEW", "SHOW VIEW"]
    }
    fn grant_levels(&self) -> &'static [&'static str] {
        my().grant_levels()
    }

    fn databases(&self, c: &dyn Conn) -> Res<Vec<DbItem>> {
        let mut dbs = my().databases(c)?;
        for d in &mut dbs {
            d.system = d.system || ["METRICS_SCHEMA", "PERFORMANCE_SCHEMA", "INFORMATION_SCHEMA", "mysql", "sys"].iter().any(|s| s.eq_ignore_ascii_case(&d.name));
        }
        Ok(dbs)
    }

    fn objects(&self, c: &dyn Conn, ctx: &Ctx) -> Res<Objects> {
        let mut o = my().objects(c, ctx)?;
        // sequences are tables of type SEQUENCE in information_schema
        let seqs = c.exec("SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_TYPE = 'SEQUENCE' ORDER BY TABLE_NAME", &[param(ctx.db.as_deref())])?.first_column();
        if let Some(tables) = &mut o.tables {
            tables.retain(|t| !seqs.contains(&t.name));
        }
        o.sequences = Some(seqs.into_iter().map(|name| ObjItem { name, ..Default::default() }).collect());
        o.procedures = None;
        o.functions = None;
        o.triggers = None;
        Ok(o)
    }

    fn table(&self, c: &dyn Conn, ctx: &Ctx) -> Res<TableInfo> {
        let mut t = my().table(c, ctx)?;
        if t.kind == "table" {
            // AUTO_RANDOM keys stay part of the type, so the structure editor keeps them
            if let Ok(res) = c.exec(&format!("SHOW CREATE TABLE {}", self.name(ctx)?), &[]) {
                let ar = auto_random(&res.rows.first().map(|r| text_at(r, 1)).unwrap_or_default());
                for col in &mut t.columns {
                    if let Some(a) = ar.get(&col.name) {
                        col.type_ = format!("{} {a}", col.type_);
                    }
                }
            }
        }
        Ok(t)
    }

    fn ddl(&self, c: &dyn Conn, ctx: &Ctx) -> Res<String> {
        match ctx.kind.as_deref().unwrap_or("") {
            "sequence" => {
                let res = c.exec(&format!("SHOW CREATE SEQUENCE {}", self.name(ctx)?), &[])?;
                res.rows.first().and_then(|r| opt_at(r, 1)).map(|s| format!("{s};")).ok_or_else(|| SqlError::new(404, format!("{} does not exist (any more).", ctx.name_str())))
            }
            k @ ("procedure" | "function" | "trigger") => Err(SqlError::bad(format!("TiDB has no stored {k}s."))),
            _ => my().ddl(c, ctx),
        }
    }

    fn completion(&self, c: &dyn Conn, db: Option<&str>) -> Res<Completion> {
        my().completion(c, db)
    }

    fn er(&self, c: &dyn Conn, ctx: &Ctx) -> Res<ErModel> {
        my().er(c, ctx)
    }

    fn create_sql(&self, ctx: &Ctx, spec: &TableInfo) -> Res<Vec<Stmt>> {
        my().create_sql(ctx, spec)
    }

    fn alter_sql(&self, ctx: &Ctx, original: &TableInfo, spec: &TableInfo) -> Res<Vec<Stmt>> {
        my().alter_sql(ctx, original, spec)
    }

    fn drop_sql(&self, ctx: &Ctx, kind: &str) -> Res<String> {
        match kind {
            "sequence" => Ok(format!("DROP SEQUENCE {}", self.name(ctx)?)),
            "procedure" | "function" | "trigger" => Err(SqlError::bad(format!("TiDB has no stored {kind}s."))),
            _ => my().drop_sql(ctx, kind),
        }
    }

    fn truncate_sql(&self, ctx: &Ctx) -> Res<String> {
        my().truncate_sql(ctx)
    }

    fn create_database_sql(&self, db: &str) -> Option<Res<String>> {
        my().create_database_sql(db)
    }

    fn explain(&self, c: &dyn Conn, sql: &str, analyze: bool) -> Res<Plan> {
        let res = c.exec(&format!("EXPLAIN {}{sql}", if analyze { "ANALYZE " } else { "" }), &[])?;
        Ok(plan_of(&res, analyze))
    }

    fn has_sessions(&self) -> bool {
        true
    }

    fn sessions(&self, c: &dyn Conn) -> Res<Sessions> {
        my().sessions(c)
    }

    /// KILL TIDB works with and without global kill (TiDB 6.1 and later route plain KILL too)
    fn kill_sql(&self, id: i64, cancel: bool) -> Option<String> {
        Some(format!("KILL TIDB {}{id}", if cancel { "QUERY " } else { "" }))
    }

    fn has_users(&self) -> bool {
        true
    }

    fn users_list(&self, c: &dyn Conn) -> Res<UsersList> {
        my().users_list(c)
    }

    fn users_detail(&self, c: &dyn Conn, id: &str) -> Res<Vec<String>> {
        my().users_detail(c, id)
    }

    fn user_action(&self, action: &str, input: &UserInput) -> Res<Vec<Stmt>> {
        my().user_action(action, input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_tidb_overrides() {
        let d = &TIDB;
        assert_eq!(d.kind(), Kind::Tidb);
        assert_eq!(d.read_only_sql(), None);
        assert_eq!(d.kill_sql(9, true).unwrap(), "KILL TIDB QUERY 9");
        assert_eq!(d.kill_sql(9, false).unwrap(), "KILL TIDB 9");
        let ctx = Ctx { db: Some("shop".into()), name: Some("s".into()), ..Default::default() };
        assert_eq!(d.drop_sql(&ctx, "sequence").unwrap(), "DROP SEQUENCE `shop`.`s`");
        assert!(d.drop_sql(&ctx, "trigger").is_err());
        assert_eq!(d.drop_sql(&ctx, "table").unwrap(), "DROP TABLE `shop`.`s`");
        assert_eq!(plan_id("Projection_4"), (0, "Projection_4".to_string()));
        assert_eq!(plan_id("└─TableReader_7"), (1, "TableReader_7".to_string()));
        assert_eq!(plan_id("  └─Selection_6"), (2, "Selection_6".to_string()));
        assert_eq!(plan_id("│ ├─IndexRangeScan_8(Build)"), (2, "IndexRangeScan_8(Build)".to_string()));
        assert_eq!(plan_id("    └─TableFullScan_5"), (3, "TableFullScan_5".to_string()));
        let t = |s: &str| Value::Text(s.into());
        let res = QResult {
            columns: ["id", "estRows", "task", "access object", "operator info"].iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect(),
            rows: vec![
                vec![t("TableReader_7"), t("10.00"), t("root"), t(""), t("data:Selection_6")],
                vec![t("└─Selection_6"), t("10.00"), t("cop[tikv]"), t(""), t("eq(test.t.a, 1)")],
                vec![t("  └─TableFullScan_5"), t("10000.00"), t("cop[tikv]"), t("table:t"), t("keep order:false")],
            ],
            ..Default::default()
        };
        let p = plan_of(&res, false);
        assert_eq!(p.columns[0], "id");
        assert_eq!(p.rows.iter().map(|r| r.depth).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(p.rows[2].cells, vec!["TableFullScan_5", "10000.00", "cop[tikv]", "table:t", "keep order:false"]);
        let create = "CREATE TABLE `t` (\n  `id` bigint(20) NOT NULL /*T![auto_rand] AUTO_RANDOM(5) */,\n  `we``ird` bigint NOT NULL /*T![auto_rand] AUTO_RANDOM(6, 64) */,\n  `name` varchar(20) DEFAULT NULL,\n  PRIMARY KEY (`id`) /*T![clustered_index] CLUSTERED */\n)";
        let ar = auto_random(create);
        assert_eq!(ar.get("id").map(String::as_str), Some("AUTO_RANDOM(5)"));
        assert_eq!(ar.get("we`ird").map(String::as_str), Some("AUTO_RANDOM(6, 64)"));
        assert!(!ar.contains_key("name"));
    }
}
