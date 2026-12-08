//! Monitoring queries per engine (item 12 of phase 2): server overview (version, uptime, connections, a query
//! counter for QPS, cache hit ratio), sessions counted by state / user / database, running queries with their
//! duration, blocking (who waits for whom), the largest tables and indexes; and the shaping of their results.
//! Every part is None where an engine has no way to tell ("not available"), and a part that fails (a missing
//! privilege, an old version) is reported as such without stopping the others.
use super::*;

/// The SQL of one part, per engine family (and MariaDB / MySQL where they differ).
#[derive(Debug, Clone, Default)]
pub struct Queries {
    /// one row: version, uptime seconds, connections, max connections, a counter of queries (or transactions),
    /// cache hits, cache reads / misses / base (see `cache_ratio`)
    pub overview: Option<String>,
    /// MySQL family: SHOW GLOBAL STATUS after the overview (name / value rows)
    pub status: Option<String>,
    /// state, user, database, count
    pub sessions: Option<String>,
    /// id, user, database, state, milliseconds, wait, query
    pub running: Option<String>,
    /// waiting id, blocking id, user, query, milliseconds
    pub locks: Option<String>,
    /// schema, table, total bytes, data bytes, index bytes, rows
    pub tables: Option<String>,
    /// schema, table, index, bytes, scans
    pub indexes: Option<String>,
    /// the counter of the overview counts transactions, not statements (PostgreSQL)
    pub tps: bool,
}

/// The monitoring queries of an engine. `top`: how many tables / indexes.
pub fn queries(kind: Kind, mariadb: bool, top: usize) -> Queries {
    let n = top.clamp(1, 1000);
    match kind {
        Kind::Postgres => Queries {
            overview: Some("SELECT version(), EXTRACT(EPOCH FROM now() - pg_postmaster_start_time())::float8, (SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend'), current_setting('max_connections')::int, (SELECT sum(xact_commit + xact_rollback) FROM pg_stat_database)::float8, (SELECT sum(blks_hit) FROM pg_stat_database)::float8, (SELECT sum(blks_read) FROM pg_stat_database)::float8".into()),
            status: None,
            sessions: Some("SELECT coalesce(state, backend_type), coalesce(usename, ''), coalesce(datname, ''), count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC".into()),
            running: Some("SELECT pid, coalesce(usename, ''), coalesce(datname, ''), state, EXTRACT(EPOCH FROM now() - query_start)::float8 * 1000, coalesce(wait_event_type || ': ' || wait_event, ''), left(query, 1000) FROM pg_stat_activity WHERE state IS NOT NULL AND state <> 'idle' AND pid <> pg_backend_pid() ORDER BY 5 DESC NULLS LAST".into()),
            locks: Some("SELECT a.pid, b.pid, coalesce(a.usename, ''), left(a.query, 300), EXTRACT(EPOCH FROM now() - a.query_start)::float8 * 1000 FROM pg_stat_activity a CROSS JOIN LATERAL unnest(pg_blocking_pids(a.pid)) AS b(pid) ORDER BY 5 DESC NULLS LAST".into()),
            tables: Some(format!("SELECT n.nspname, c.relname, pg_total_relation_size(c.oid), pg_relation_size(c.oid), pg_indexes_size(c.oid), c.reltuples::bigint FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind IN ('r', 'm', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg_toast%' ORDER BY 3 DESC LIMIT {n}")),
            indexes: Some(format!("SELECT n.nspname, t.relname, i.relname, pg_relation_size(i.oid), s.idx_scan FROM pg_index x JOIN pg_class i ON i.oid = x.indexrelid JOIN pg_class t ON t.oid = x.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace LEFT JOIN pg_stat_all_indexes s ON s.indexrelid = x.indexrelid WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg_toast%' ORDER BY 4 DESC LIMIT {n}")),
            tps: true,
        },
        Kind::Cockroach => Queries {
            overview: Some("SELECT version(), NULL, (SELECT count(*) FROM crdb_internal.cluster_sessions), NULL, NULL, NULL, NULL".into()),
            status: None,
            sessions: Some("SELECT status, user_name, '', count(*) FROM crdb_internal.cluster_sessions GROUP BY 1, 2 ORDER BY 4 DESC".into()),
            running: Some("SELECT query_id, user_name, '', phase, EXTRACT(EPOCH FROM now() - start)::float8 * 1000, '', left(query, 1000) FROM crdb_internal.cluster_queries WHERE query NOT LIKE '%crdb_internal.cluster_queries%' ORDER BY 5 DESC".into()),
            locks: None,
            tables: Some(format!("SELECT schema_name, table_name, NULL, NULL, NULL, estimated_row_count FROM crdb_internal.table_row_statistics s JOIN crdb_internal.tables t ON t.table_id = s.table_id WHERE t.database_name = current_database() ORDER BY 6 DESC LIMIT {n}")),
            indexes: None,
            tps: false,
        },
        Kind::Mysql | Kind::Tidb => {
            let time = if mariadb { "TIME_MS" } else { "TIME * 1000" };
            let locks = if kind == Kind::Tidb {
                "SELECT r.SESSION_ID, b.SESSION_ID, r.USER, LEFT(r.CURRENT_SQL_DIGEST_TEXT, 300), NULL FROM information_schema.DATA_LOCK_WAITS w JOIN information_schema.CLUSTER_TIDB_TRX r ON r.ID = w.TRX_ID JOIN information_schema.CLUSTER_TIDB_TRX b ON b.ID = w.CURRENT_HOLDING_TRX_ID"
            } else if mariadb {
                "SELECT r.trx_mysql_thread_id, b.trx_mysql_thread_id, '', LEFT(r.trx_query, 300), TIMESTAMPDIFF(MICROSECOND, r.trx_wait_started, NOW()) / 1000 FROM information_schema.INNODB_LOCK_WAITS w JOIN information_schema.INNODB_TRX b ON b.trx_id = w.blocking_trx_id JOIN information_schema.INNODB_TRX r ON r.trx_id = w.requesting_trx_id"
            } else {
                "SELECT r.trx_mysql_thread_id, b.trx_mysql_thread_id, '', LEFT(r.trx_query, 300), TIMESTAMPDIFF(MICROSECOND, r.trx_wait_started, NOW()) / 1000 FROM performance_schema.data_lock_waits w JOIN information_schema.INNODB_TRX b ON b.trx_id = w.BLOCKING_ENGINE_TRANSACTION_ID JOIN information_schema.INNODB_TRX r ON r.trx_id = w.REQUESTING_ENGINE_TRANSACTION_ID"
            };
            Queries {
                overview: Some("SELECT VERSION(), NULL, NULL, @@max_connections, NULL, NULL, NULL".into()),
                status: Some("SHOW GLOBAL STATUS".into()),
                sessions: Some("SELECT COMMAND, USER, COALESCE(DB, ''), COUNT(*) FROM information_schema.PROCESSLIST GROUP BY COMMAND, USER, DB ORDER BY 4 DESC".into()),
                running: Some(format!("SELECT ID, USER, COALESCE(DB, ''), COMMAND, {time}, COALESCE(STATE, ''), LEFT(INFO, 1000) FROM information_schema.PROCESSLIST WHERE COMMAND NOT IN ('Sleep', 'Daemon', 'Binlog Dump') AND ID <> CONNECTION_ID() ORDER BY 5 DESC")),
                locks: Some(locks.into()),
                tables: Some(format!("SELECT TABLE_SCHEMA, TABLE_NAME, DATA_LENGTH + INDEX_LENGTH, DATA_LENGTH, INDEX_LENGTH, TABLE_ROWS FROM information_schema.TABLES WHERE TABLE_TYPE = 'BASE TABLE' AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') ORDER BY 3 DESC LIMIT {n}")),
                indexes: (kind == Kind::Mysql).then(|| format!("SELECT database_name, table_name, index_name, stat_value * @@innodb_page_size, NULL FROM mysql.innodb_index_stats WHERE stat_name = 'size' AND database_name NOT IN ('mysql', 'sys') ORDER BY 4 DESC LIMIT {n}")),
                tps: false,
            }
        }
        Kind::Mssql => Queries {
            overview: Some("SELECT @@VERSION, (SELECT DATEDIFF(SECOND, sqlserver_start_time, SYSDATETIME()) FROM sys.dm_os_sys_info), (SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE is_user_process = 1), @@MAX_CONNECTIONS, (SELECT cntr_value FROM sys.dm_os_performance_counters WHERE counter_name = 'Batch Requests/sec'), (SELECT cntr_value FROM sys.dm_os_performance_counters WHERE counter_name = 'Buffer cache hit ratio' AND object_name LIKE '%Buffer Manager%'), (SELECT cntr_value FROM sys.dm_os_performance_counters WHERE counter_name = 'Buffer cache hit ratio base' AND object_name LIKE '%Buffer Manager%')".into()),
            status: None,
            sessions: Some("SELECT status, login_name, DB_NAME(database_id), COUNT(*) FROM sys.dm_exec_sessions WHERE is_user_process = 1 GROUP BY status, login_name, database_id ORDER BY 4 DESC".into()),
            running: Some("SELECT r.session_id, s.login_name, DB_NAME(r.database_id), r.status, r.total_elapsed_time, COALESCE(r.wait_type, ''), SUBSTRING(t.text, 1, 1000) FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions s ON s.session_id = r.session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE r.session_id <> @@SPID AND s.is_user_process = 1 ORDER BY r.total_elapsed_time DESC".into()),
            locks: Some("SELECT r.session_id, r.blocking_session_id, s.login_name, SUBSTRING(t.text, 1, 300), r.wait_time FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions s ON s.session_id = r.session_id OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t WHERE r.blocking_session_id <> 0".into()),
            tables: Some(format!("SELECT TOP {n} s.name, t.name, SUM(p.reserved_page_count) * 8192, SUM(CASE WHEN p.index_id < 2 THEN p.used_page_count ELSE 0 END) * 8192, SUM(CASE WHEN p.index_id >= 2 THEN p.used_page_count ELSE 0 END) * 8192, SUM(CASE WHEN p.index_id < 2 THEN p.row_count ELSE 0 END) FROM sys.dm_db_partition_stats p JOIN sys.tables t ON t.object_id = p.object_id JOIN sys.schemas s ON s.schema_id = t.schema_id GROUP BY s.name, t.name ORDER BY 3 DESC")),
            indexes: Some(format!("SELECT TOP {n} s.name, t.name, i.name, SUM(p.used_page_count) * 8192, MAX(u.user_seeks + u.user_scans + u.user_lookups) FROM sys.dm_db_partition_stats p JOIN sys.indexes i ON i.object_id = p.object_id AND i.index_id = p.index_id JOIN sys.tables t ON t.object_id = p.object_id JOIN sys.schemas s ON s.schema_id = t.schema_id LEFT JOIN sys.dm_db_index_usage_stats u ON u.object_id = i.object_id AND u.index_id = i.index_id AND u.database_id = DB_ID() WHERE i.index_id >= 1 GROUP BY s.name, t.name, i.name ORDER BY 4 DESC")),
            tps: false,
        },
        Kind::Clickhouse => Queries {
            overview: Some("SELECT version(), uptime(), (SELECT sum(value) FROM system.metrics WHERE metric IN ('TCPConnection', 'HTTPConnection', 'MySQLConnection', 'PostgreSQLConnection')), NULL, (SELECT value FROM system.events WHERE event = 'Query'), (SELECT value FROM system.events WHERE event = 'MarkCacheHits'), (SELECT value FROM system.events WHERE event = 'MarkCacheMisses')".into()),
            status: None,
            sessions: Some("SELECT 'running', user, current_database, count() FROM system.processes GROUP BY user, current_database ORDER BY 4 DESC".into()),
            running: Some("SELECT query_id, user, current_database, 'running', elapsed * 1000, '', substring(query, 1, 1000) FROM system.processes WHERE query NOT LIKE '%system.processes%' ORDER BY elapsed DESC".into()),
            locks: None,
            tables: Some(format!("SELECT database, table, sum(bytes_on_disk), sum(data_compressed_bytes), sum(primary_key_bytes_in_memory), sum(rows) FROM system.parts WHERE active GROUP BY database, table ORDER BY 3 DESC LIMIT {n}")),
            indexes: None,
            tps: false,
        },
        Kind::Duckdb => Queries {
            overview: Some("SELECT version(), NULL, NULL, NULL, NULL, NULL, NULL".into()),
            tables: Some(format!("SELECT schema_name, table_name, NULL, NULL, NULL, estimated_size FROM duckdb_tables() ORDER BY estimated_size DESC LIMIT {n}")),
            ..Default::default()
        },
        Kind::Sqlite | Kind::Libsql => Queries {
            overview: Some("SELECT 'SQLite ' || sqlite_version(), NULL, NULL, NULL, NULL, NULL, NULL".into()),
            tables: Some(format!("SELECT '', m.tbl_name, SUM(d.pgsize), SUM(CASE WHEN m.type = 'table' THEN d.pgsize ELSE 0 END), SUM(CASE WHEN m.type = 'index' THEN d.pgsize ELSE 0 END), NULL FROM dbstat d JOIN sqlite_master m ON m.name = d.name GROUP BY m.tbl_name ORDER BY 3 DESC LIMIT {n}")),
            indexes: Some(format!("SELECT '', m.tbl_name, m.name, SUM(d.pgsize), NULL FROM dbstat d JOIN sqlite_master m ON m.name = d.name WHERE m.type = 'index' GROUP BY m.name ORDER BY 4 DESC LIMIT {n}")),
            ..Default::default()
        },
    }
}

/// The statement that stops a query (cancel) or ends a session; None where the engine cannot.
pub fn kill_sql(kind: Kind, id: &str, cancel: bool) -> Option<String> {
    let num = id.trim().parse::<i64>().ok();
    let text = id.replace('\'', "''");
    match kind {
        Kind::Postgres => num.map(|n| if cancel { format!("SELECT pg_cancel_backend({n})") } else { format!("SELECT pg_terminate_backend({n})") }),
        Kind::Mysql | Kind::Tidb => num.map(|n| if cancel { format!("KILL QUERY {n}") } else { format!("KILL {n}") }),
        Kind::Mssql => num.map(|n| format!("KILL {n}")),
        Kind::Cockroach => cancel.then(|| format!("CANCEL QUERY '{text}'")),
        Kind::Clickhouse => Some(format!("KILL QUERY WHERE query_id = '{text}' ASYNC")),
        _ => None,
    }
}

// ---------- the results ----------

/// The server as a whole.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overview {
    pub version: String,
    pub uptime: Option<f64>,
    pub connections: Option<f64>,
    pub max_connections: Option<f64>,
    /// a counter of statements (or transactions): QPS from two snapshots
    pub queries: Option<f64>,
    /// 0..1
    pub cache_hit: Option<f64>,
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Null => None,
        v => v.full_text().trim().parse().ok(),
    }
}

/// The cache hit ratio from the two numbers of the overview: PostgreSQL hits / reads, MySQL read requests /
/// disk reads, SQL Server ratio / base, ClickHouse mark cache hits / misses.
pub fn cache_ratio(kind: Kind, a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let (a, b) = (a?, b?);
    let r = match kind {
        Kind::Mssql => {
            if b <= 0.0 {
                return None;
            }
            a / b
        }
        Kind::Mysql | Kind::Tidb => {
            // a: read requests, b: reads from disk
            if a <= 0.0 {
                return None;
            }
            1.0 - b / a
        }
        _ => {
            if a + b <= 0.0 {
                return None;
            }
            a / (a + b)
        }
    };
    Some(r.clamp(0.0, 1.0))
}

/// The overview row (and SHOW GLOBAL STATUS for the MySQL family).
pub fn shape_overview(kind: Kind, row: &QResult, status: Option<&QResult>) -> Overview {
    let r = row.rows.first();
    let cell = |i: usize| r.and_then(|r| r.get(i));
    let mut o = Overview { version: cell(0).map(|v| v.full_text()).unwrap_or_default(), uptime: num(cell(1)), connections: num(cell(2)), max_connections: num(cell(3)), queries: num(cell(4)), cache_hit: cache_ratio(kind, num(cell(5)), num(cell(6))) };
    if let Some(s) = status {
        let get = |name: &str| s.rows.iter().find(|r| r.first().is_some_and(|v| v.full_text().eq_ignore_ascii_case(name))).and_then(|r| num(r.get(1)));
        o.uptime = o.uptime.or(get("Uptime"));
        o.connections = o.connections.or(get("Threads_connected"));
        o.queries = o.queries.or(get("Questions")).or(get("Queries"));
        o.cache_hit = o.cache_hit.or(cache_ratio(kind, get("Innodb_buffer_pool_read_requests"), get("Innodb_buffer_pool_reads")));
    }
    o
}

/// A running statement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Running {
    pub id: String,
    pub user: String,
    pub db: String,
    pub state: String,
    pub ms: Option<f64>,
    pub wait: String,
    pub query: String,
}

pub fn shape_running(r: &QResult) -> Vec<Running> {
    r.rows
        .iter()
        .map(|row| {
            let t = |i: usize| row.get(i).map(|v| if v.is_null() { String::new() } else { v.full_text() }).unwrap_or_default();
            Running { id: t(0), user: t(1), db: t(2), state: t(3), ms: num(row.get(4)), wait: t(5), query: t(6) }
        })
        .collect()
}

/// One session waiting for another.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    pub waiting: String,
    pub blocking: String,
    pub user: String,
    pub query: String,
    pub ms: Option<f64>,
}

pub fn shape_locks(r: &QResult) -> Vec<Block> {
    r.rows
        .iter()
        .map(|row| {
            let t = |i: usize| row.get(i).map(|v| if v.is_null() { String::new() } else { v.full_text() }).unwrap_or_default();
            Block { waiting: t(0), blocking: t(1), user: t(2), query: t(3), ms: num(row.get(4)) }
        })
        .filter(|b| !b.waiting.is_empty() && !b.blocking.is_empty())
        .collect()
}

/// The blocking chains, from the session that blocks and waits for nobody to the last one waiting: "12 → 15 → 18"
/// (12 blocks 15, which blocks 18). A cycle (a deadlock about to be broken) is written once with "(cycle)".
pub fn chains(blocks: &[Block]) -> Vec<String> {
    let waits: std::collections::HashSet<&str> = blocks.iter().map(|b| b.waiting.as_str()).collect();
    let mut roots: Vec<&str> = blocks.iter().map(|b| b.blocking.as_str()).filter(|b| !waits.contains(b)).collect();
    roots.sort();
    roots.dedup();
    let mut out = Vec::new();
    fn walk<'a>(at: &'a str, path: &mut Vec<&'a str>, blocks: &'a [Block], out: &mut Vec<String>) {
        let next: Vec<&str> = {
            let mut n: Vec<&str> = blocks.iter().filter(|b| b.blocking == at).map(|b| b.waiting.as_str()).collect();
            n.sort();
            n.dedup();
            n
        };
        path.push(at);
        let fresh: Vec<&str> = next.iter().copied().filter(|n| !path.contains(n)).collect();
        if fresh.is_empty() {
            let cyc = next.iter().any(|n| path.contains(n));
            out.push(format!("{}{}", path.join(" → "), if cyc { " (cycle)" } else { "" }));
        }
        for n in fresh {
            walk(n, path, blocks, out);
        }
        path.pop();
    }
    for r in roots {
        walk(r, &mut Vec::new(), blocks, &mut out);
    }
    if out.is_empty() && !blocks.is_empty() {
        // only cycles
        let mut p = Vec::new();
        walk(blocks[0].blocking.as_str(), &mut p, blocks, &mut out);
    }
    out
}

/// One part of a snapshot.
#[derive(Debug, Clone)]
pub enum Part {
    /// this engine cannot tell
    NotAvailable,
    Failed(String),
    Rows(QResult),
}

impl Part {
    pub fn rows(&self) -> Option<&QResult> {
        match self {
            Part::Rows(r) => Some(r),
            _ => None,
        }
    }
}

/// Everything the dashboard shows at one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub overview: Result<Overview, String>,
    pub sessions: Part,
    pub running: Part,
    pub locks: Part,
    pub tables: Part,
    pub indexes: Part,
    pub tps: bool,
}

/// Runs the queries of an engine on one connection. `sizes`: also the (slower) table and index sizes.
pub fn snapshot(c: &dyn Conn, kind: Kind, top: usize, sizes: bool) -> Snapshot {
    let q = queries(kind, c.mariadb(), top);
    let part = |sql: &Option<String>| match sql {
        None => Part::NotAvailable,
        Some(s) => match c.exec(s, &[]) {
            Ok(r) => Part::Rows(r),
            Err(e) => Part::Failed(e.message),
        },
    };
    let overview = match &q.overview {
        None => Err("not available".to_string()),
        Some(s) => c.exec(s, &[]).map_err(|e| e.message).map(|r| {
            let status = q.status.as_ref().and_then(|s| c.exec(s, &[]).ok());
            shape_overview(kind, &r, status.as_ref())
        }),
    };
    Snapshot {
        overview,
        sessions: part(&q.sessions),
        running: part(&q.running),
        locks: part(&q.locks),
        tables: if sizes { part(&q.tables) } else { Part::NotAvailable },
        indexes: if sizes { part(&q.indexes) } else { Part::NotAvailable },
        tps: q.tps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A connection that answers by the start of the statement.
    struct Fake(Vec<(&'static str, QResult)>, RefCell<Vec<String>>);

    impl Conn for Fake {
        fn exec(&self, sql: &str, _: &[Value]) -> Res<QResult> {
            self.1.borrow_mut().push(sql.to_string());
            self.0.iter().find(|(p, _)| sql.starts_with(p)).map(|(_, r)| r.clone()).ok_or_else(|| SqlError::bad("permission denied"))
        }
    }

    fn rows(r: Vec<Vec<Value>>) -> QResult {
        QResult { rows: r, ..Default::default() }
    }

    #[test]
    fn sql_stats_query_text() {
        for k in Kind::ALL {
            let q = queries(k, false, 10);
            assert!(q.overview.is_some(), "{k:?}");
            if let Some(t) = &q.tables {
                assert!(t.contains("10"), "{k:?}");
            }
        }
        let pg = queries(Kind::Postgres, false, 5);
        assert!(pg.running.unwrap().contains("pg_backend_pid()"));
        assert!(pg.locks.unwrap().contains("pg_blocking_pids"));
        assert!(pg.tps);
        assert!(queries(Kind::Mysql, true, 5).running.unwrap().contains("TIME_MS"));
        assert!(queries(Kind::Mysql, false, 5).locks.unwrap().contains("performance_schema.data_lock_waits"));
        assert!(queries(Kind::Mysql, true, 5).locks.unwrap().contains("INNODB_LOCK_WAITS"));
        assert!(queries(Kind::Tidb, false, 5).locks.unwrap().contains("DATA_LOCK_WAITS"));
        assert!(queries(Kind::Mssql, false, 7).tables.unwrap().starts_with("SELECT TOP 7"));
        assert!(queries(Kind::Clickhouse, false, 5).running.unwrap().contains("system.processes"));
        assert!(queries(Kind::Sqlite, false, 5).sessions.is_none());
        assert!(queries(Kind::Duckdb, false, 5).locks.is_none());
        assert_eq!(kill_sql(Kind::Postgres, "42", true).unwrap(), "SELECT pg_cancel_backend(42)");
        assert_eq!(kill_sql(Kind::Tidb, "42", false).unwrap(), "KILL 42");
        assert_eq!(kill_sql(Kind::Clickhouse, "a'b", true).unwrap(), "KILL QUERY WHERE query_id = 'a''b' ASYNC");
        assert_eq!(kill_sql(Kind::Cockroach, "x", false), None);
        assert_eq!(kill_sql(Kind::Postgres, "x", true), None);
        assert_eq!(kill_sql(Kind::Sqlite, "1", true), None);
    }

    #[test]
    fn sql_stats_shaping() {
        assert_eq!(cache_ratio(Kind::Postgres, Some(90.0), Some(10.0)), Some(0.9));
        assert_eq!(cache_ratio(Kind::Mysql, Some(1000.0), Some(50.0)), Some(0.95));
        assert_eq!(cache_ratio(Kind::Mssql, Some(98.0), Some(100.0)), Some(0.98));
        assert_eq!(cache_ratio(Kind::Postgres, Some(0.0), Some(0.0)), None);
        let o = shape_overview(Kind::Mysql, &rows(vec![vec![Value::Text("11.4.2-MariaDB".into()), Value::Null, Value::Null, Value::Int(151), Value::Null, Value::Null, Value::Null]]), Some(&rows(vec![
            vec![Value::Text("Uptime".into()), Value::Text("3600".into())],
            vec![Value::Text("Threads_connected".into()), Value::Text("4".into())],
            vec![Value::Text("Questions".into()), Value::Text("1234".into())],
            vec![Value::Text("Innodb_buffer_pool_read_requests".into()), Value::Text("200".into())],
            vec![Value::Text("Innodb_buffer_pool_reads".into()), Value::Text("20".into())],
        ])));
        assert_eq!(o, Overview { version: "11.4.2-MariaDB".into(), uptime: Some(3600.0), connections: Some(4.0), max_connections: Some(151.0), queries: Some(1234.0), cache_hit: Some(0.9) });
        let r = shape_running(&rows(vec![vec![Value::Int(7), Value::Text("nx".into()), Value::Null, Value::Text("active".into()), Value::Float(1500.0), Value::Text("".into()), Value::Text("SELECT 1".into())]]));
        assert_eq!(r[0].id, "7");
        assert_eq!(r[0].ms, Some(1500.0));
        assert_eq!(r[0].db, "");
        let b = |w: &str, by: &str| Block { waiting: w.into(), blocking: by.into(), ..Default::default() };
        assert_eq!(chains(&[b("15", "12"), b("18", "15"), b("20", "12")]), vec!["12 → 15 → 18".to_string(), "12 → 20".to_string()]);
        assert_eq!(chains(&[b("1", "2"), b("2", "1")]), vec!["2 → 1 (cycle)".to_string()]);
        assert!(chains(&[]).is_empty());
        assert_eq!(shape_locks(&rows(vec![vec![Value::Int(3), Value::Null]])).len(), 0);
    }

    #[test]
    fn sql_stats_snapshot_parts() {
        let fake = Fake(
            vec![
                ("SELECT 'SQLite '", rows(vec![vec![Value::Text("SQLite 3.46".into()), Value::Null, Value::Null, Value::Null, Value::Null, Value::Null, Value::Null]])),
                ("SELECT '', m.tbl_name, SUM", rows(vec![vec![Value::Text("".into()), Value::Text("t".into()), Value::Int(4096)]])),
            ],
            RefCell::new(Vec::new()),
        );
        let s = snapshot(&fake, Kind::Sqlite, 10, true);
        assert_eq!(s.overview.unwrap().version, "SQLite 3.46");
        assert!(matches!(s.sessions, Part::NotAvailable));
        assert!(matches!(s.tables, Part::Rows(_)));
        assert!(matches!(s.indexes, Part::Failed(_)));
        let s = snapshot(&fake, Kind::Sqlite, 10, false);
        assert!(matches!(s.tables, Part::NotAvailable));
        assert_eq!(fake.1.borrow().len(), 4);
    }
}
