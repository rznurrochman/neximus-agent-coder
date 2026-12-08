//! The engine of the SQL menu, without any UI: saved connections, database clients behind one interface
//! (`client`), the SQL of each database (`dialect` and the `d_*` modules), the statement splitter, SSH tunnels,
//! exports and imports, backups. Ported from legacy/server/sql/. The menu itself is src/views/sql.rs.
//!
//! Every function that talks to a database blocks: call it from a thread (std::thread::spawn) and hand the result
//! to the UI thread with crate::rt::post.

// a full data model: some fields are only for later screens or the SQL Server driver
#![allow(dead_code)]

pub mod bulkops;
pub mod client;
pub mod convert;
pub mod gensql;
pub mod tasks;
pub mod typemap;
pub mod autocomplete;
pub mod bookmarks;
pub mod connio;
pub mod copy;
pub mod diff;
pub mod fakegen;
pub mod mask;
pub mod filter;
pub mod http;
pub mod nl;
pub mod plantree;
pub mod qmodel;
pub mod sheet;
pub mod stats;
pub mod common;
pub mod d_clickhouse;
pub mod d_cockroach;
pub mod d_duckdb;
pub mod d_libsql;
pub mod d_mssql;
pub mod d_mysql;
pub mod d_postgres;
pub mod d_sqlite;
pub mod d_tidb;
pub mod dialect;
pub mod drv_clickhouse;
pub mod drv_duckdb;
pub mod drv_libsql;
pub mod drv_mssql;
pub mod drv_mysql;
pub mod drv_postgres;
pub mod drv_sqlite;
pub mod drv_remote;
pub mod dump;
pub mod manager;
pub mod migration;
pub mod records;
pub mod split;
pub mod sync;
pub mod transfer;
pub mod tunnel;

use std::collections::{BTreeMap, HashMap};
use std::fmt;

// ---------- errors ----------

/// What went wrong, with the HTTP-like status the legacy server used (400 bad input, 401 login, 403 read-only,
/// 404 gone, 409 conflict / needs a confirmation, 502 cannot reach) and where the database says the error is.
#[derive(Debug, Clone, Default)]
pub struct SqlError {
    pub status: u16,
    pub message: String,
    /// 1-based character position in the statement (PostgreSQL)
    pub position: Option<usize>,
    /// 1-based line in the statement (MySQL, SQL Server)
    pub line: Option<usize>,
    pub detail: Option<String>,
    /// an SSH host key to confirm before the tunnel opens
    pub host_key: Option<HostKey>,
}

#[derive(Debug, Clone, Default)]
pub struct HostKey {
    pub fingerprint: String,
    pub key_type: String,
    pub host: String,
    pub port: u16,
    pub changed: bool,
}

impl SqlError {
    pub fn new(status: u16, message: impl Into<String>) -> SqlError {
        SqlError { status, message: message.into(), ..Default::default() }
    }
    /// 400: the input is wrong
    pub fn bad(message: impl Into<String>) -> SqlError {
        SqlError::new(400, message)
    }
}

impl fmt::Display for SqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SqlError {}

pub type Res<T> = Result<T, SqlError>;

// ---------- kinds of database ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Mysql,
    Postgres,
    Sqlite,
    /// SQL Server (driver: tiberius on a small tokio runtime, drv_mssql)
    Mssql,
    /// DuckDB: a database file (or :memory:), driver drv_duckdb
    Duckdb,
    /// ClickHouse over its HTTP interface (port 8123, 8443 with TLS), driver drv_clickhouse
    Clickhouse,
    /// CockroachDB: the PostgreSQL driver with its own dialect quirks
    Cockroach,
    /// TiDB: the MySQL driver with its own dialect quirks
    Tidb,
    /// libSQL / Turso over HTTP (the "hrana" pipeline API): the URL is `host`, the auth token the password
    Libsql,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "mysql" => Some(Kind::Mysql),
            "postgres" => Some(Kind::Postgres),
            "sqlite" => Some(Kind::Sqlite),
            "mssql" => Some(Kind::Mssql),
            "duckdb" => Some(Kind::Duckdb),
            "clickhouse" => Some(Kind::Clickhouse),
            "cockroach" => Some(Kind::Cockroach),
            "tidb" => Some(Kind::Tidb),
            "libsql" => Some(Kind::Libsql),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Mysql => "mysql",
            Kind::Postgres => "postgres",
            Kind::Sqlite => "sqlite",
            Kind::Mssql => "mssql",
            Kind::Duckdb => "duckdb",
            Kind::Clickhouse => "clickhouse",
            Kind::Cockroach => "cockroach",
            Kind::Tidb => "tidb",
            Kind::Libsql => "libsql",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Mysql => "MySQL / MariaDB",
            Kind::Postgres => "PostgreSQL",
            Kind::Sqlite => "SQLite",
            Kind::Mssql => "SQL Server",
            Kind::Duckdb => "DuckDB",
            Kind::Clickhouse => "ClickHouse",
            Kind::Cockroach => "CockroachDB",
            Kind::Tidb => "TiDB",
            Kind::Libsql => "libSQL / Turso",
        }
    }
    pub fn default_port(self) -> Option<u16> {
        match self {
            Kind::Mysql => Some(3306),
            Kind::Postgres => Some(5432),
            Kind::Mssql => Some(1433),
            Kind::Clickhouse => Some(8123),
            Kind::Cockroach => Some(26257),
            Kind::Tidb => Some(4000),
            Kind::Sqlite | Kind::Duckdb | Kind::Libsql => None,
        }
    }
    pub fn default_color(self) -> &'static str {
        match self {
            Kind::Mysql => "#38bdf8",
            Kind::Postgres => "#818cf8",
            Kind::Sqlite => "#a3e635",
            Kind::Mssql => "#f87171",
            Kind::Duckdb => "#facc15",
            Kind::Clickhouse => "#fb923c",
            Kind::Cockroach => "#6366f1",
            Kind::Tidb => "#ef4444",
            Kind::Libsql => "#2dd4bf",
        }
    }
    /// The engine whose wire protocol, catalog and SQL this one shares (CockroachDB -> PostgreSQL, TiDB -> MySQL,
    /// libSQL -> SQLite); itself for the others. Code that asks "is this PostgreSQL-like?" compares the family.
    pub fn family(self) -> Kind {
        match self {
            Kind::Cockroach => Kind::Postgres,
            Kind::Tidb => Kind::Mysql,
            Kind::Libsql => Kind::Sqlite,
            k => k,
        }
    }
    /// The database is a local file (no host, user, password or SSH tunnel).
    pub fn is_file(self) -> bool {
        matches!(self, Kind::Sqlite | Kind::Duckdb)
    }
    /// Reached over HTTP(S) at a URL (no SSH tunnel through the native protocol, an auth token or a password).
    pub fn is_http(self) -> bool {
        matches!(self, Kind::Clickhouse | Kind::Libsql)
    }
    /// One client reaches every database (MySQL with its USE) or there is only one database (SQLite, DuckDB): no
    /// client per database.
    pub fn one_client(self) -> bool {
        matches!(self.family(), Kind::Mysql | Kind::Sqlite) || self == Kind::Duckdb
    }
    /// A single database: the database picker has nothing to choose.
    pub fn single_db(self) -> bool {
        self.family() == Kind::Sqlite || self == Kind::Duckdb
    }
    /// The dialect name of the statement splitter.
    pub fn split_dialect(self) -> &'static str {
        match self {
            Kind::Cockroach | Kind::Duckdb => "postgres",
            Kind::Tidb | Kind::Clickhouse => "mysql",
            Kind::Libsql => "sqlite",
            k => k.as_str(),
        }
    }
    pub const ALL: [Kind; 9] = [Kind::Mysql, Kind::Postgres, Kind::Sqlite, Kind::Mssql, Kind::Duckdb, Kind::Clickhouse, Kind::Cockroach, Kind::Tidb, Kind::Libsql];
}

// ---------- values ----------

/// Longer text is cut for the grid (exports read it in full).
pub const MAX_TEXT: usize = 200_000;
/// Bytes of a binary value kept for the grid.
pub const MAX_BIN: usize = 4096;

/// One cell. Numbers that do not fit i64 / f64, dates and decimals stay the text the database sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    /// binary: the first bytes (all of them in a full read) and the whole size
    Bin { bytes: Vec<u8>, size: usize },
    /// text cut for the grid: the start and the whole length in characters
    Cut { text: String, size: usize },
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    /// Binary and cut-off values: shown, never edited in the grid.
    pub fn is_special(&self) -> bool {
        matches!(self, Value::Bin { .. } | Value::Cut { .. })
    }
    /// A text value, cut when it is too long for the grid (full: never cut).
    pub fn text(s: String, full: bool) -> Value {
        if !full && s.len() > MAX_TEXT {
            let size = s.chars().count();
            if size > MAX_TEXT {
                return Value::Cut { text: s.chars().take(MAX_TEXT).collect(), size };
            }
        }
        Value::Text(s)
    }
    pub fn bin(b: Vec<u8>, full: bool) -> Value {
        let size = b.len();
        if !full && size > MAX_BIN {
            return Value::Bin { bytes: b[..MAX_BIN].to_vec(), size };
        }
        Value::Bin { bytes: b, size }
    }
    /// The whole value as text, for copying, filtering and the value viewer ("" for NULL).
    pub fn full_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float_text(*f),
            Value::Text(s) => s.clone(),
            Value::Bin { bytes, size } => format!("0x{}{}", hex(bytes), if *size > bytes.len() { "…" } else { "" }),
            Value::Cut { text, .. } => text.clone(),
        }
    }
    /// What a grid cell shows (one line).
    pub fn cell_text(&self) -> String {
        match self {
            Value::Null => "NULL".into(),
            Value::Bin { bytes, size } => {
                let h = hex(&bytes[..bytes.len().min(24)]);
                format!("[{size} bytes] {h}{}", if *size > 24 { "…" } else { "" })
            }
            Value::Cut { text, .. } => format!("{}…", text.chars().take(300).collect::<String>()),
            v => {
                let s = v.full_text();
                if s.chars().count() > 400 {
                    format!("{}…", s.chars().take(400).collect::<String>())
                } else {
                    s
                }
            }
        }
    }
    /// The value as JSON (for "Copy as JSON" and the JSON export).
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::json!(i),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(serde_json::Value::Number).unwrap_or_else(|| serde_json::Value::String(float_text(*f))),
            v => serde_json::Value::String(v.full_text()),
        }
    }
}

pub fn float_text(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// What a column holds, for sorting, alignment and exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cat {
    Num,
    Date,
    Json,
    Bin,
    Bool,
    #[default]
    Text,
}

impl Cat {
    pub fn as_str(self) -> &'static str {
        match self {
            Cat::Num => "num",
            Cat::Date => "date",
            Cat::Json => "json",
            Cat::Bin => "bin",
            Cat::Bool => "bool",
            Cat::Text => "text",
        }
    }
}

/// A column of a result.
#[derive(Debug, Clone, Default)]
pub struct Col {
    pub name: String,
    pub type_: String,
    pub cat: Cat,
    /// where the column comes from, when the driver knows (MySQL, SQLite with column metadata)
    pub schema: Option<String>,
    pub table: Option<String>,
    pub column: Option<String>,
    /// PostgreSQL: the table and the attribute number the column comes from
    pub table_oid: Option<u32>,
    pub attnum: Option<i16>,
}

/// A buffered result: the last result set that has columns, else the last one.
#[derive(Debug, Clone, Default)]
pub struct QResult {
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<Value>>,
    pub affected: Option<u64>,
    pub insert_id: Option<String>,
    pub command: Option<String>,
}

impl QResult {
    /// The first column of every row, as text.
    pub fn first_column(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.first().map(|v| v.full_text()).unwrap_or_default()).collect()
    }
    /// The cell at (row, column) as text ("" for NULL or out of range).
    pub fn text(&self, row: usize, col: usize) -> String {
        self.rows.get(row).and_then(|r| r.get(col)).map(|v| v.full_text()).unwrap_or_default()
    }
    /// The cell at (row, column) as an option (None for NULL).
    pub fn opt(&self, row: usize, col: usize) -> Option<String> {
        self.rows.get(row).and_then(|r| r.get(col)).filter(|v| !v.is_null()).map(|v| v.full_text())
    }
}

/// Something that runs a buffered statement: a client, or a test connection.
pub trait Conn {
    fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult>;
    /// MySQL: the server is MariaDB
    fn mariadb(&self) -> bool {
        false
    }
}

// ---------- what the navigator and the editors work with ----------

/// Where an object is: database, schema, name (and for routines / triggers what tells them apart).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Ctx {
    pub db: Option<String>,
    pub schema: Option<String>,
    pub name: Option<String>,
    /// table | view | procedure | function | sequence | trigger | database | schema
    pub kind: Option<String>,
    /// PostgreSQL: the oid of a routine
    pub id: Option<String>,
    /// PostgreSQL: the arguments of a routine (to drop it)
    pub args: Option<String>,
    /// the table of a trigger
    pub table: Option<String>,
    /// "materialized" for a materialized view
    pub info: Option<String>,
}

impl Ctx {
    pub fn db(db: Option<&str>) -> Ctx {
        Ctx { db: db.map(String::from), ..Default::default() }
    }
    pub fn named(&self, name: &str) -> Ctx {
        Ctx { name: Some(name.to_string()), ..self.clone() }
    }
    pub fn db_str(&self) -> &str {
        self.db.as_deref().unwrap_or("")
    }
    pub fn schema_str(&self) -> &str {
        self.schema.as_deref().unwrap_or("")
    }
    pub fn name_str(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }
}

#[derive(Debug, Clone, Default)]
pub struct DbItem {
    pub name: String,
    pub system: bool,
}

/// One object of the navigator.
#[derive(Debug, Clone, Default)]
pub struct ObjItem {
    pub name: String,
    /// estimated rows of a table
    pub rows: Option<i64>,
    pub comment: String,
    /// engine, "partitioned", "materialized", "BEFORE INSERT"...
    pub info: String,
    /// bytes of a table
    pub size: Option<i64>,
    /// what the tree shows when it is not the name (PostgreSQL routines with their arguments)
    pub label: Option<String>,
    pub id: Option<String>,
    pub args: Option<String>,
    /// the table of a trigger
    pub table: Option<String>,
}

/// The objects of a database or schema, by group. None: the database has no such group.
#[derive(Debug, Clone, Default)]
pub struct Objects {
    pub tables: Option<Vec<ObjItem>>,
    pub views: Option<Vec<ObjItem>>,
    pub procedures: Option<Vec<ObjItem>>,
    pub functions: Option<Vec<ObjItem>>,
    pub sequences: Option<Vec<ObjItem>>,
    pub triggers: Option<Vec<ObjItem>>,
}

/// A column as the structure editor knows it. `default` is SQL text, exactly what follows DEFAULT.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub type_: String,
    pub nullable: bool,
    pub default: String,
    pub auto_increment: bool,
    pub comment: String,
    pub pk: bool,
    /// computed by the database: its expression (or "generated")
    pub generated: Option<String>,
    /// structure editor: the name the column had when the table was loaded (None: a new column)
    pub orig: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    /// the index backs a UNIQUE / PRIMARY KEY constraint of this name
    pub constraint: Option<String>,
    /// PostgreSQL: CREATE INDEX statement
    pub def: Option<String>,
    pub orig: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FkInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_update: String,
    pub on_delete: String,
    pub orig: Option<String>,
}

/// A table as loaded for the structure editor, and what the editor sends back (with `orig` set).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableInfo {
    /// table | view
    pub kind: String,
    pub name: String,
    pub comment: String,
    pub pk_name: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<FkInfo>,
    /// SQLite: the CREATE TRIGGER statements, put back after a rebuild
    pub triggers: Vec<String>,
    /// SQLite: what the table has that a rebuild (drop a column, change a type or a key) would not put back, since
    /// the structure editor does not know it: CHECK constraints, collations, generated columns... Empty: nothing.
    pub unkept: Vec<String>,
}

impl TableInfo {
    /// The columns that identify a row: the primary key, else the first unique index without nullable columns.
    pub fn key(&self) -> Option<Vec<String>> {
        if self.kind != "table" {
            return None;
        }
        let pk: Vec<String> = self.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
        if !pk.is_empty() {
            return Some(pk);
        }
        let not_null: std::collections::HashSet<&str> = self.columns.iter().filter(|c| !c.nullable).map(|c| c.name.as_str()).collect();
        self.indexes.iter().find(|i| i.unique && !i.columns.is_empty() && i.columns.iter().all(|c| not_null.contains(c.as_str()))).map(|i| i.columns.clone())
    }
}

/// Tables and columns for the editor's autocomplete: schema ("" when there are none) -> table -> columns.
pub type Completion = BTreeMap<String, BTreeMap<String, Vec<String>>>;

#[derive(Debug, Clone, Default)]
pub struct ErCol {
    pub name: String,
    pub type_: String,
    pub pk: bool,
    pub nullable: bool,
    pub fk: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ErTable {
    pub name: String,
    pub columns: Vec<ErCol>,
}

#[derive(Debug, Clone, Default)]
pub struct ErRel {
    pub name: String,
    pub from: String,
    pub columns: Vec<String>,
    pub to: String,
    pub ref_columns: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ErModel {
    pub tables: Vec<ErTable>,
    pub relations: Vec<ErRel>,
}

/// PostgreSQL: where the columns of a query result come from.
#[derive(Debug, Clone, Default)]
pub struct Origin {
    pub schema: String,
    pub table: String,
    pub columns: HashMap<i16, String>,
}

#[derive(Debug, Clone, Default)]
pub struct PlanRow {
    pub depth: usize,
    pub cells: Vec<String>,
}

/// A plan as a tree of rows.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub columns: Vec<String>,
    pub rows: Vec<PlanRow>,
    /// a footer: planning / execution times
    pub text: String,
    pub analyzed: bool,
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Sessions {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub can_cancel: bool,
    /// ids of Neximus' own connections
    pub own: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UserRow {
    /// what the actions name the user by: 'name'@'host' (MySQL), the role (PostgreSQL)
    pub id: String,
    pub cells: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct UsersList {
    pub columns: Vec<String>,
    pub rows: Vec<UserRow>,
}

#[derive(Debug, Clone, Default)]
pub struct GrantScope {
    /// global | database | schema | tables | table
    pub level: String,
    pub db: String,
    pub schema: String,
    pub table: String,
}

/// What the users forms send: create, password, grant, revoke, drop.
#[derive(Debug, Clone, Default)]
pub struct UserInput {
    pub name: String,
    pub host: String,
    pub password: String,
    pub login: bool,
    pub superuser: bool,
    pub createdb: bool,
    pub createrole: bool,
    pub db_user: bool,
    pub id: String,
    pub privileges: String,
    pub scope: GrantScope,
    pub with_grant: bool,
    pub role: String,
    pub owned: bool,
}

/// A statement as it runs and as it is shown (they differ only where a password is hidden).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stmt {
    pub sql: String,
    pub shown: String,
}

impl Stmt {
    pub fn new(sql: impl Into<String>) -> Stmt {
        let sql = sql.into();
        Stmt { shown: sql.clone(), sql }
    }
    pub fn hidden(sql: impl Into<String>, shown: impl Into<String>) -> Stmt {
        Stmt { sql: sql.into(), shown: shown.into() }
    }
}

pub const HIDDEN: &str = "'********'";

/// A staged change of a grid: column names with their values.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Update { key: Vec<(String, Value)>, set: Vec<(String, Value)> },
    Insert { values: Vec<(String, Value)> },
    Delete { key: Vec<(String, Value)> },
}

/// A data statement with its parameters, and the same statement with the values written out.
#[derive(Debug, Clone, PartialEq)]
pub struct EditStmt {
    pub sql: String,
    pub params: Vec<Value>,
    /// update | insert | delete
    pub kind: &'static str,
    pub shown: String,
}

/// The data of a page of a table, with what is needed to edit it.
#[derive(Debug, Clone, Default)]
pub struct TableData {
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<Value>>,
    pub more: bool,
    /// table | view
    pub kind: String,
    pub key: Option<Vec<String>>,
    pub meta: Vec<ColumnInfo>,
    pub sql: String,
}

/// Sort order of a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBy {
    pub column: String,
    pub desc: bool,
}
