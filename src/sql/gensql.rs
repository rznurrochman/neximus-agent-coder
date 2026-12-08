//! Generate SQL: CREATE / SELECT / INSERT / UPDATE / DELETE / UPSERT for a table per dialect, statements for rows
//! of a grid, and the DDL of a whole database or schema in dependency order (tables sorted by their foreign keys,
//! cycles broken with ALTER TABLE ... ADD CONSTRAINT afterwards). Nothing here runs a changing statement: the text
//! goes to an editor for review.
use super::dialect::Dialect;
use super::typemap;
use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

/// The statements Generate SQL offers for a table.
pub const TABLE_KINDS: [&str; 6] = ["create", "select", "insert", "update", "delete", "upsert"];

/// Rows per INSERT when several rows go into one statement.
pub const BATCH: usize = 100;

/// A generator for one engine. `kind` is the connection's engine: it decides the forms (UPSERT, paging, literals)
/// even while the engine borrows another family's dialect.
pub struct Gen<'a> {
    pub d: &'a dyn Dialect,
    pub kind: Kind,
}

impl<'a> Gen<'a> {
    pub fn new(d: &'a dyn Dialect, kind: Kind) -> Gen<'a> {
        Gen { d, kind }
    }

    fn fam(&self) -> Kind {
        self.kind.family()
    }

    /// The dialect is the engine's own (not one borrowed from its family until its port lands).
    fn own(&self) -> bool {
        self.d.kind().family() == self.fam()
    }

    // ----- names and literals -----

    pub fn q(&self, name: &str) -> String {
        if self.fam() == Kind::Mssql && !self.own() {
            return format!("[{}]", name.replace(']', "]]"));
        }
        self.d.q(name)
    }

    pub fn name(&self, ctx: &Ctx) -> Res<String> {
        if self.fam() == Kind::Mssql && !self.own() {
            let schema = ctx
                .schema
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("dbo");
            return Ok(format!(
                "{}.{}",
                self.q(schema),
                self.q(&common::ident_opt(ctx.name.as_deref(), "Table")?)
            ));
        }
        self.d.name(ctx)
    }

    pub fn str_lit(&self, s: &str) -> String {
        match self.fam() {
            Kind::Mssql => format!(
                "{}'{}'",
                if s.is_ascii() { "" } else { "N" },
                s.replace('\'', "''")
            ),
            Kind::Clickhouse => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
            _ => self.d.str_lit(s),
        }
    }

    fn bin_lit(&self, bytes: &[u8]) -> String {
        match self.fam() {
            Kind::Mssql => format!("0x{}", hex(bytes)),
            Kind::Duckdb => format!(
                "'{}'::BLOB",
                bytes
                    .iter()
                    .map(|b| format!("\\x{b:02X}"))
                    .collect::<String>()
            ),
            Kind::Clickhouse => format!("unhex('{}')", hex(bytes)),
            _ => self.d.lit(&Value::Bin {
                bytes: bytes.to_vec(),
                size: bytes.len(),
            }),
        }
    }

    fn bool_lit(&self, b: bool) -> String {
        match self.fam() {
            Kind::Mssql | Kind::Sqlite | Kind::Mysql => if b { "1" } else { "0" }.into(),
            Kind::Clickhouse => if b { "true" } else { "false" }.into(),
            _ => if b { "TRUE" } else { "FALSE" }.into(),
        }
    }

    /// A cell as a literal of the column's type. Err: the value was cut for the grid (its size).
    pub fn value_lit(&self, v: &Value, type_: &str, cat: Cat) -> Result<String, usize> {
        Ok(match v {
            Value::Null => "NULL".into(),
            Value::Bool(b) => self.bool_lit(*b),
            Value::Int(i) if cat == Cat::Bool => self.bool_lit(*i != 0),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float_text(*f),
            Value::Bin { bytes, size } => {
                if *size > bytes.len() {
                    return Err(*size);
                }
                self.bin_lit(bytes)
            }
            Value::Cut { size, .. } => return Err(*size),
            Value::Text(s) => {
                let t = s.trim();
                match cat {
                    Cat::Num
                        if t.parse::<f64>().is_ok()
                            && t.chars().all(|c| c.is_ascii_digit() || "+-.".contains(c)) =>
                    {
                        t.to_string()
                    }
                    Cat::Bool
                        if ["t", "true", "1", "y", "yes"].contains(&t.to_lowercase().as_str()) =>
                    {
                        self.bool_lit(true)
                    }
                    Cat::Bool
                        if ["f", "false", "0", "n", "no"].contains(&t.to_lowercase().as_str()) =>
                    {
                        self.bool_lit(false)
                    }
                    Cat::Bin
                        if t.starts_with("\\x")
                            && t.len() % 2 == 0
                            && t[2..].chars().all(|c| c.is_ascii_hexdigit()) =>
                    {
                        // PostgreSQL bytea in its text form
                        let bytes: Vec<u8> = (2..t.len())
                            .step_by(2)
                            .filter_map(|i| u8::from_str_radix(&t[i..i + 2], 16).ok())
                            .collect();
                        self.bin_lit(&bytes)
                    }
                    _ if self.fam() == Kind::Postgres
                        && type_.to_lowercase().starts_with("jsonb") =>
                    {
                        format!("{}::jsonb", self.str_lit(s))
                    }
                    _ => self.str_lit(s),
                }
            }
        })
    }

    /// A sample value for a column of this type (INSERT / UPDATE templates).
    pub fn sample(&self, type_: &str, key: bool) -> String {
        let t = type_.trim().to_lowercase();
        let has = |w: &str| t.contains(w);
        if let Some(v) = typemap::enum_values(type_).and_then(|v| v.into_iter().next()) {
            return self.str_lit(&v);
        }
        if t.ends_with("[]") || t.starts_with("array(") {
            return if self.fam() == Kind::Clickhouse {
                "[]".into()
            } else {
                "'{}'".into()
            };
        }
        if typemap::is_bool(self.kind, type_) || has("bool") {
            return self.bool_lit(false);
        }
        if has("int") || has("serial") || t == "number" || has("bit") || t == "year" {
            return if key { "1".into() } else { "0".into() };
        }
        if has("dec")
            || has("numeric")
            || has("real")
            || has("float")
            || has("double")
            || has("money")
        {
            return "0.0".into();
        }
        if has("uuid") || has("uniqueidentifier") {
            return self.str_lit("00000000-0000-0000-0000-000000000000");
        }
        if has("json") {
            return self.str_lit("{}");
        }
        if has("blob") || has("bytea") || has("binary") || t == "image" {
            return self.bin_lit(&[]);
        }
        if has("interval") {
            return self.str_lit("1 day");
        }
        if has("timestamp") || has("datetime") {
            let tz = has("tz") || has("time zone") || has("offset");
            return self.str_lit(if tz {
                "2026-01-01 12:00:00+00:00"
            } else {
                "2026-01-01 12:00:00"
            });
        }
        if t.starts_with("date") {
            return self.str_lit("2026-01-01");
        }
        if t.starts_with("time") {
            return self.str_lit("12:00:00");
        }
        self.str_lit("")
    }

    fn sample_of(&self, c: &ColumnInfo, key: bool) -> String {
        format!(
            "{} /* {} */",
            self.sample(&c.type_, key),
            c.type_.replace("*/", "* /")
        )
    }

    /// A sample for a column of t: NULL for a nullable foreign key (a made-up id would have no parent row).
    fn sample_in(&self, t: &TableInfo, c: &ColumnInfo, key: bool) -> String {
        match t.foreign_keys.iter().find(|f| f.columns.contains(&c.name)) {
            Some(f) if c.nullable && !key => format!(
                "NULL /* {}, references {} */",
                c.type_.replace("*/", "* /"),
                f.ref_table.replace("*/", "* /")
            ),
            _ => self.sample_of(c, key),
        }
    }

    fn cols(&self, names: &[&str]) -> String {
        names
            .iter()
            .map(|n| self.q(n))
            .collect::<Vec<_>>()
            .join(", ")
    }

    // ----- statements for a table -----

    /// SELECT every column, ordered by the key, one page.
    pub fn select(&self, ctx: &Ctx, t: &TableInfo, limit: usize) -> Res<String> {
        let table = self.name(ctx)?;
        let list = if t.columns.is_empty() {
            "*".to_string()
        } else {
            t.columns
                .iter()
                .map(|c| self.q(&c.name))
                .collect::<Vec<_>>()
                .join(",\n       ")
        };
        let order = t
            .key()
            .map(|k| k.iter().map(|c| self.q(c)).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        if self.fam() == Kind::Mssql {
            return Ok(format!(
                "SELECT TOP ({limit}) {list}\nFROM {table}{};",
                if order.is_empty() {
                    String::new()
                } else {
                    format!("\nORDER BY {order}")
                }
            ));
        }
        let base = format!("SELECT {list}\nFROM {table}");
        let paged = self.d.page(&base, &order, limit, 0);
        Ok(format!(
            "{};",
            paged
                .replacen(" ORDER BY ", "\nORDER BY ", 1)
                .replacen(" LIMIT ", "\nLIMIT ", 1)
        ))
    }

    /// The columns an INSERT writes: not the computed ones, not auto-increment ones unless asked.
    fn insertable<'t>(&self, t: &'t TableInfo, with_auto: bool) -> Vec<&'t ColumnInfo> {
        // serial columns (DEFAULT nextval(...)) number themselves too
        t.columns
            .iter()
            .filter(|c| {
                c.generated.is_none()
                    && (with_auto
                        || !(c.auto_increment || c.default.to_lowercase().contains("nextval(")))
            })
            .collect()
    }

    pub fn insert(&self, ctx: &Ctx, t: &TableInfo) -> Res<String> {
        let table = self.name(ctx)?;
        let cols = self.insertable(t, false);
        if cols.is_empty() {
            return Ok(format!("{};", self.d.insert_defaults(&table)));
        }
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let values: Vec<String> = cols.iter().map(|c| self.sample_in(t, c, c.pk)).collect();
        let mut out = String::from("-- Sample values: replace them before running.\n");
        let skipped: Vec<&str> = t
            .columns
            .iter()
            .filter(|c| !cols.iter().any(|x| x.name == c.name))
            .map(|c| c.name.as_str())
            .collect();
        if !skipped.is_empty() {
            out.push_str(&format!(
                "-- Left out (filled by the database): {}\n",
                skipped.join(", ")
            ));
        }
        out.push_str(&format!(
            "INSERT INTO {table} ({})\nVALUES ({});",
            self.cols(&names),
            values.join(",\n        ")
        ));
        Ok(out)
    }

    /// The key of a table, or every column (with a warning) when it has none.
    fn key_or_all<'t>(&self, t: &'t TableInfo) -> (Vec<&'t ColumnInfo>, Option<String>) {
        match t.key() {
            Some(k) => (t.columns.iter().filter(|c| k.contains(&c.name)).collect(), None),
            None => (
                t.columns.iter().filter(|c| c.generated.is_none()).collect(),
                Some(format!("-- WARNING: {} has no primary key or unique index: the WHERE compares every column and may match more than one row.", t.name)),
            ),
        }
    }

    fn where_sample(&self, key: &[&ColumnInfo]) -> String {
        key.iter()
            .map(|c| format!("{} = {}", self.q(&c.name), self.sample_of(c, true)))
            .collect::<Vec<_>>()
            .join("\n  AND ")
    }

    pub fn update(&self, ctx: &Ctx, t: &TableInfo) -> Res<String> {
        let table = self.name(ctx)?;
        let (key, warn) = self.key_or_all(t);
        let keyset: HashSet<&str> = if warn.is_some() {
            HashSet::new()
        } else {
            key.iter().map(|c| c.name.as_str()).collect()
        };
        let set: Vec<String> = t
            .columns
            .iter()
            .filter(|c| {
                c.generated.is_none() && !c.auto_increment && !keyset.contains(c.name.as_str())
            })
            .map(|c| format!("{} = {}", self.q(&c.name), self.sample_in(t, c, false)))
            .collect();
        if set.is_empty() {
            return Ok(format!(
                "-- {} has no column to change besides its key.",
                t.name
            ));
        }
        let mut out = String::from("-- Sample values: replace them before running.\n");
        if let Some(w) = warn {
            out.push_str(&w);
            out.push('\n');
        }
        if self.fam() == Kind::Clickhouse {
            out.push_str(&format!(
                "ALTER TABLE {table} UPDATE {}\nWHERE {};",
                set.join(",\n    "),
                self.where_sample(&key)
            ));
        } else {
            out.push_str(&format!(
                "UPDATE {table}\nSET {}\nWHERE {};",
                set.join(",\n    "),
                self.where_sample(&key)
            ));
        }
        Ok(out)
    }

    pub fn delete(&self, ctx: &Ctx, t: &TableInfo) -> Res<String> {
        let table = self.name(ctx)?;
        let (key, warn) = self.key_or_all(t);
        let mut out = String::from("-- Sample values: replace them before running.\n");
        if let Some(w) = warn {
            out.push_str(&w);
            out.push('\n');
        }
        if self.fam() == Kind::Clickhouse {
            out.push_str(&format!(
                "ALTER TABLE {table} DELETE\nWHERE {};",
                self.where_sample(&key)
            ));
        } else {
            out.push_str(&format!(
                "DELETE FROM {table}\nWHERE {};",
                self.where_sample(&key)
            ));
        }
        Ok(out)
    }

    /// INSERT ... or UPDATE when the key exists: ON DUPLICATE KEY / ON CONFLICT / MERGE per engine.
    pub fn upsert(&self, ctx: &Ctx, t: &TableInfo) -> Res<String> {
        let table = self.name(ctx)?;
        let cols = self.insertable(t, true);
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        let values: Vec<String> = cols.iter().map(|c| self.sample_in(t, c, c.pk)).collect();
        let head = String::from("-- Sample values: replace them before running.\n");
        let insert = format!(
            "INSERT INTO {table} ({})\nVALUES ({})",
            self.cols(&names),
            values.join(",\n        ")
        );
        let Some(key) = t.key() else {
            return Ok(format!("{head}-- WARNING: {} has no primary key or unique index: an UPSERT needs one to find the row. A plain INSERT instead:\n{insert};", t.name));
        };
        let rest: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| !key.iter().any(|k| k == n))
            .collect();
        let keys: Vec<&str> = key.iter().map(|s| s.as_str()).collect();
        let sql = match self.kind {
            Kind::Mysql | Kind::Tidb => {
                let set = if rest.is_empty() { format!("{0} = {0}", self.q(keys[0])) } else { rest.iter().map(|c| format!("{0} = VALUES({0})", self.q(c))).collect::<Vec<_>>().join(",\n    ") };
                format!("{insert}\nON DUPLICATE KEY UPDATE\n    {set};")
            }
            Kind::Postgres | Kind::Cockroach | Kind::Sqlite | Kind::Libsql | Kind::Duckdb => {
                let action = if rest.is_empty() { "DO NOTHING".to_string() } else { format!("DO UPDATE SET\n    {}", rest.iter().map(|c| format!("{0} = EXCLUDED.{0}", self.q(c))).collect::<Vec<_>>().join(",\n    ")) };
                format!("{insert}\nON CONFLICT ({}) {action};", self.cols(&keys))
            }
            Kind::Mssql => {
                let on = keys.iter().map(|k| format!("target.{0} = source.{0}", self.q(k))).collect::<Vec<_>>().join(" AND ");
                let mut s = String::new();
                let identity = t.columns.iter().any(|c| c.auto_increment);
                if identity {
                    s.push_str(&format!("SET IDENTITY_INSERT {table} ON;\n"));
                }
                s.push_str(&format!("MERGE INTO {table} AS target\nUSING (VALUES ({})) AS source ({})\nON {on}\n", values.join(", "), self.cols(&names)));
                if !rest.is_empty() {
                    s.push_str(&format!("WHEN MATCHED THEN\n    UPDATE SET {}\n", rest.iter().map(|c| format!("{0} = source.{0}", self.q(c))).collect::<Vec<_>>().join(", ")));
                }
                s.push_str(&format!("WHEN NOT MATCHED THEN\n    INSERT ({}) VALUES ({});", self.cols(&names), names.iter().map(|c| format!("source.{}", self.q(c))).collect::<Vec<_>>().join(", ")));
                if identity {
                    s.push_str(&format!("\nSET IDENTITY_INSERT {table} OFF;"));
                }
                s
            }
            Kind::Clickhouse => format!(
                "-- ClickHouse has no UPSERT. A ReplacingMergeTree table (ENGINE = ReplacingMergeTree ORDER BY ({})) keeps the last\n-- row per sorting key: insert the new version and read with FINAL. A plain INSERT:\n{insert};",
                self.cols(&keys)
            ),
        };
        Ok(format!("{head}{sql}"))
    }

    // ----- rows of a grid -----

    /// INSERT / UPDATE / DELETE for exactly these rows. `key`: the columns that identify a row (None: every
    /// column, NULL-safe, with a warning). `skip`: computed columns that cannot be written.
    pub fn rows(
        &self,
        table: &str,
        columns: &[Col],
        rows: &[Vec<Value>],
        key: Option<&[String]>,
        what: &str,
        multi: bool,
        skip: &[String],
    ) -> String {
        let mut warn: Vec<String> = Vec::new();
        let idx = |name: &str| columns.iter().position(|c| c.name == name);
        let key_idx: Option<Vec<usize>> = key
            .filter(|k| !k.is_empty())
            .and_then(|k| k.iter().map(|n| idx(n)).collect::<Option<Vec<_>>>());
        if what != "insert" {
            match (key, &key_idx) {
                (Some(k), None) if !k.is_empty() => warn.push(format!("-- WARNING: the key ({}) is not among the columns: the WHERE compares every column (NULL-safe) and may match more than one row.", k.join(", "))),
                (_, None) => warn.push("-- WARNING: no primary key: the WHERE compares every column (NULL-safe) and may match more than one identical row.".to_string()),
                _ => {}
            }
        }
        let cut = |r: usize, c: usize, size: usize, warn: &mut Vec<String>| {
            warn.push(format!("-- WARNING: row {} column {}: the grid holds only part of this value ({size} in all); it is left out.", r + 1, columns[c].name))
        };
        let writable: Vec<usize> = (0..columns.len())
            .filter(|&i| !skip.contains(&columns[i].name))
            .collect();
        let lit = |v: &Value, c: usize| self.value_lit(v, &columns[c].type_, columns[c].cat);
        let mut stmts: Vec<String> = Vec::new();
        match what {
            "insert" => {
                let names = writable
                    .iter()
                    .map(|&i| self.q(&columns[i].name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut tuples = Vec::new();
                for (r, row) in rows.iter().enumerate() {
                    let vals: Vec<String> = writable
                        .iter()
                        .map(|&c| match lit(row.get(c).unwrap_or(&Value::Null), c) {
                            Ok(s) => s,
                            Err(size) => {
                                cut(r, c, size, &mut warn);
                                "NULL /* NOT INCLUDED: the value was cut for the grid */".into()
                            }
                        })
                        .collect();
                    tuples.push(format!("({})", vals.join(", ")));
                }
                if multi {
                    for chunk in tuples.chunks(BATCH) {
                        stmts.push(format!(
                            "INSERT INTO {table} ({names}) VALUES\n    {};",
                            chunk.join(",\n    ")
                        ));
                    }
                } else {
                    stmts.extend(
                        tuples
                            .iter()
                            .map(|t| format!("INSERT INTO {table} ({names}) VALUES {t};")),
                    );
                }
            }
            _ => {
                let by: Vec<usize> = key_idx.clone().unwrap_or_else(|| writable.clone());
                let one = key_idx.is_none();
                for (r, row) in rows.iter().enumerate() {
                    let mut cond = Vec::new();
                    for &c in &by {
                        let col = self.q(&columns[c].name);
                        match row.get(c).unwrap_or(&Value::Null) {
                            Value::Null => cond.push(format!("{col} IS NULL")),
                            v => match lit(v, c) {
                                Ok(s) => {
                                    if one && matches!(v, Value::Float(_)) {
                                        warn.push(format!("-- NOTE: column {} is a floating-point number: comparing it with = may miss the row.", columns[c].name));
                                    }
                                    cond.push(format!("{col} = {s}"))
                                }
                                Err(size) => cut(r, c, size, &mut warn),
                            },
                        }
                    }
                    let where_ = if cond.is_empty() {
                        "1 = 0 /* no column to find the row by */".to_string()
                    } else {
                        cond.join(" AND ")
                    };
                    if what == "update" {
                        let keys: HashSet<usize> =
                            key_idx.clone().unwrap_or_default().into_iter().collect();
                        let mut set = Vec::new();
                        for &c in writable.iter().filter(|c| !keys.contains(c)) {
                            match lit(row.get(c).unwrap_or(&Value::Null), c) {
                                Ok(s) => set.push(format!("{} = {s}", self.q(&columns[c].name))),
                                Err(size) => cut(r, c, size, &mut warn),
                            }
                        }
                        if set.is_empty() {
                            continue;
                        }
                        stmts.push(self.update_stmt(table, &set.join(", "), &where_, one));
                    } else {
                        stmts.push(self.delete_stmt(table, &where_, one));
                    }
                }
            }
        }
        warn.dedup();
        let mut out = warn.join("\n");
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&stmts.join("\n"));
        out.push('\n');
        out
    }

    /// UPDATE of one row; `one`: there is no key, so limit it to one row where the engine can.
    fn update_stmt(&self, table: &str, set: &str, where_: &str, one: bool) -> String {
        match self.fam() {
            Kind::Clickhouse => format!("ALTER TABLE {table} UPDATE {set} WHERE {where_};"),
            Kind::Mssql if one => format!("UPDATE TOP (1) {table} SET {set} WHERE {where_};"),
            Kind::Mysql if one => format!("UPDATE {table} SET {set} WHERE {where_} LIMIT 1;"),
            _ => format!("UPDATE {table} SET {set} WHERE {where_};"),
        }
    }

    fn delete_stmt(&self, table: &str, where_: &str, one: bool) -> String {
        match self.fam() {
            Kind::Clickhouse => format!("ALTER TABLE {table} DELETE WHERE {where_};"),
            Kind::Mssql if one => format!("DELETE TOP (1) FROM {table} WHERE {where_};"),
            Kind::Mysql if one => format!("DELETE FROM {table} WHERE {where_} LIMIT 1;"),
            _ => format!("DELETE FROM {table} WHERE {where_};"),
        }
    }

    // ----- full DDL from the catalog -----

    /// The complete CREATE of a table: the engine's own DDL when it gives one, else built from TableInfo, plus
    /// the triggers (and, PostgreSQL, the sequences its defaults use) when `extras`.
    pub fn table_ddl(
        &self,
        c: &dyn Conn,
        ctx: &Ctx,
        info: &TableInfo,
        extras: bool,
    ) -> Res<String> {
        let tctx = Ctx {
            kind: Some(info.kind.clone())
                .filter(|k| !k.is_empty())
                .or(Some("table".into())),
            ..ctx.clone()
        };
        let mut out: Vec<String> = Vec::new();
        let ddl = self
            .d
            .ddl(c, &tctx)
            .ok()
            .filter(|s| !s.trim().is_empty() && self.own());
        let base = match ddl {
            Some(text) => text,
            None => {
                let stmts = self.d.create_sql(ctx, info)?;
                let mut text: Vec<String> = stmts
                    .iter()
                    .map(|s| format!("{};", s.sql.trim_end_matches(';')))
                    .collect();
                text.extend(self.checks(c, ctx).into_iter().map(|s| format!("{s};")));
                text.join("\n\n")
            }
        };
        if extras && self.fam() == Kind::Postgres {
            // a serial column's sequence must exist before the table
            let re = regex::Regex::new(r"nextval\('([^']+)'(?:::regclass)?\)").expect("regex");
            for col in &info.columns {
                if let Some(m) = re.captures(&col.default) {
                    out.push(format!("CREATE SEQUENCE IF NOT EXISTS {};", &m[1]));
                }
            }
        }
        out.push(base.trim_end().to_string());
        if extras {
            out.extend(self.triggers(c, ctx, info));
        }
        let mut text = out.join("\n\n");
        if !text.trim_end().ends_with(';') && !text.trim_end().ends_with("$$") {
            text.push(';');
        }
        Ok(text)
    }

    /// CHECK constraints the structure editor does not know (for DDL built from TableInfo).
    fn checks(&self, c: &dyn Conn, ctx: &Ctx) -> Vec<String> {
        let Ok(table) = self.name(ctx) else {
            return Vec::new();
        };
        let res = match self.fam() {
            Kind::Mssql => c.exec(&format!("SELECT name, definition FROM sys.check_constraints WHERE parent_object_id = OBJECT_ID({})", self.d.ph(1)), &[Value::Text(table.clone())]),
            Kind::Postgres => c.exec("SELECT conname, pg_get_constraintdef(oid, true) FROM pg_constraint WHERE contype = 'c' AND conrelid = to_regclass($1) ORDER BY conname", &[Value::Text(table.clone())]),
            _ => return Vec::new(),
        };
        let Ok(res) = res else { return Vec::new() };
        res.rows
            .iter()
            .map(|r| {
                let def = common::text_at(r, 1);
                let def = if def.to_uppercase().starts_with("CHECK") {
                    def
                } else {
                    format!("CHECK {def}")
                };
                format!(
                    "ALTER TABLE {table} ADD CONSTRAINT {} {def}",
                    self.q(&common::text_at(r, 0))
                )
            })
            .collect()
    }

    /// CREATE TRIGGER statements of a table (SQLite's DDL has them already).
    pub fn triggers(&self, c: &dyn Conn, ctx: &Ctx, info: &TableInfo) -> Vec<String> {
        let Ok(table) = self.name(ctx) else {
            return Vec::new();
        };
        let res = match self.fam() {
            Kind::Postgres => c.exec("SELECT pg_get_triggerdef(t.oid, true) FROM pg_trigger t WHERE t.tgrelid = to_regclass($1) AND NOT t.tgisinternal ORDER BY t.tgname", &[Value::Text(table)]),
            Kind::Mysql => {
                let names = c.exec("SELECT TRIGGER_NAME FROM information_schema.TRIGGERS WHERE EVENT_OBJECT_SCHEMA = COALESCE(?, DATABASE()) AND EVENT_OBJECT_TABLE = ? ORDER BY ACTION_ORDER, TRIGGER_NAME", &[common::param(ctx.db.as_deref()), Value::Text(info.name.clone())]);
                let Ok(names) = names else { return Vec::new() };
                let mut out = Vec::new();
                for n in names.first_column() {
                    let tctx = Ctx { name: Some(n.clone()), kind: Some("trigger".into()), table: Some(info.name.clone()), ..ctx.clone() };
                    match self.d.ddl(c, &tctx) {
                        Ok(t) => out.push(mysql_block(&t)),
                        Err(e) => out.push(format!("-- trigger {n}: {}", e.message)),
                    }
                }
                return out;
            }
            Kind::Mssql => c.exec(&format!("SELECT OBJECT_DEFINITION(t.object_id) FROM sys.triggers t WHERE t.parent_id = OBJECT_ID({})", self.d.ph(1)), &[Value::Text(table)]),
            _ => return Vec::new(),
        };
        match res {
            Ok(r) => r
                .first_column()
                .into_iter()
                .filter(|t| !t.trim().is_empty())
                .map(|t| {
                    if self.fam() == Kind::Mssql {
                        format!("GO\n{}\nGO", t.trim())
                    } else {
                        format!("{};", t.trim().trim_end_matches(';'))
                    }
                })
                .collect(),
            Err(e) => vec![format!("-- the triggers could not be read: {}", e.message)],
        }
    }
}

/// A MySQL routine / trigger body wrapped in DELIMITER lines so the editor runs it as one statement.
pub fn mysql_block(ddl: &str) -> String {
    let body = ddl.trim().trim_end_matches(';').trim_end();
    // $$ on a line of its own: right after END it would read as part of the word
    format!("DELIMITER $$\n{body}\n$$\nDELIMITER ;")
}

// ---------- catalog reads ----------

/// A connection whose catalog text values are cleaned: the PostgreSQL driver hands an empty "char" (attidentity,
/// attgenerated) over as "\0", which the catalog code then takes for a flag that is set.
pub struct Clean<'a>(pub &'a dyn Conn);

impl Conn for Clean<'_> {
    fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult> {
        let mut r = self.0.exec(sql, params)?;
        for row in &mut r.rows {
            for v in row.iter_mut() {
                if let Value::Text(t) = v {
                    if t.contains('\0') && t.trim_matches('\0').is_empty() {
                        *v = Value::Text(String::new());
                    }
                }
            }
        }
        Ok(r)
    }
    fn mariadb(&self) -> bool {
        self.0.mariadb()
    }
}

// ---------- dependency order ----------

/// A table and the tables its foreign keys point to (fk name, referenced table).
#[derive(Debug, Clone, Default)]
pub struct TableDeps {
    pub name: String,
    pub fks: Vec<(String, String)>,
}

/// Tables in an order where every table comes after the tables it references. Cycles are broken by taking out
/// foreign keys, returned as (table, fk name) to add with ALTER TABLE afterwards. Self references and references
/// to tables outside the list do not count.
pub fn order_tables(tables: &[TableDeps]) -> (Vec<String>, Vec<(String, String)>) {
    let names: HashSet<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    // table -> (fk, referenced table) still waiting
    let mut wait: HashMap<&str, Vec<(&str, &str)>> = tables
        .iter()
        .map(|t| {
            (
                t.name.as_str(),
                t.fks
                    .iter()
                    .filter(|(_, r)| r != &t.name && names.contains(r.as_str()))
                    .map(|(f, r)| (f.as_str(), r.as_str()))
                    .collect(),
            )
        })
        .collect();
    let mut done: Vec<String> = Vec::new();
    let mut placed: HashSet<&str> = HashSet::new();
    let mut deferred: Vec<(String, String)> = Vec::new();
    while placed.len() < tables.len() {
        let ready: Vec<&str> = tables
            .iter()
            .map(|t| t.name.as_str())
            .filter(|n| {
                !placed.contains(n)
                    && wait
                        .get(n)
                        .is_none_or(|w| w.iter().all(|(_, r)| placed.contains(r)))
            })
            .collect();
        if !ready.is_empty() {
            for n in ready {
                placed.insert(n);
                done.push(n.to_string());
            }
            continue;
        }
        // a cycle: the table waiting for the fewest others goes now, its open foreign keys later
        let pick = tables
            .iter()
            .map(|t| t.name.as_str())
            .filter(|n| !placed.contains(n))
            .min_by_key(|n| {
                wait.get(n)
                    .map(|w| w.iter().filter(|(_, r)| !placed.contains(r)).count())
                    .unwrap_or(0)
            })
            .unwrap_or("");
        if let Some(w) = wait.get_mut(pick) {
            for (f, r) in w.iter() {
                if !placed.contains(r) {
                    deferred.push((pick.to_string(), f.to_string()));
                }
            }
            w.clear();
        }
        placed.insert(pick);
        done.push(pick.to_string());
    }
    (done, deferred)
}

/// Views in an order where a view comes after the views its definition names (by word); a cycle keeps the
/// original order. Returns indexes into `views` (name, definition).
pub fn order_by_text(views: &[(String, String)]) -> Vec<usize> {
    let words = |text: &str| -> HashSet<String> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase())
            .collect()
    };
    let uses: Vec<HashSet<usize>> = views
        .iter()
        .enumerate()
        .map(|(i, (_, def))| {
            // the definition without its own CREATE ... name AS header
            let body = def.find(" AS").map(|p| &def[p..]).unwrap_or(def);
            let w = words(body);
            views
                .iter()
                .enumerate()
                .filter(|(j, (n, _))| *j != i && w.contains(&n.to_lowercase()))
                .map(|(j, _)| j)
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    let mut placed = vec![false; views.len()];
    while out.len() < views.len() {
        let next = (0..views.len())
            .find(|&i| !placed[i] && uses[i].iter().all(|&j| placed[j]))
            .or_else(|| (0..views.len()).find(|&i| !placed[i]));
        let Some(i) = next else { break };
        placed[i] = true;
        out.push(i);
    }
    out
}

/// Takes the line `CONSTRAINT <name> FOREIGN KEY ...` out of a CREATE TABLE text (PostgreSQL and MySQL write each
/// constraint on its own line). None when it is not there.
pub fn strip_fk(ddl: &str, quoted_name: &str) -> Option<String> {
    let mut lines: Vec<String> = ddl.lines().map(String::from).collect();
    let pos = lines.iter().position(|l| {
        let t = l.trim_start();
        t.starts_with(&format!("CONSTRAINT {quoted_name} FOREIGN KEY"))
            || t.starts_with(&format!("CONSTRAINT {quoted_name} REFERENCES"))
    })?;
    let was_last = !lines[pos].trim_end().ends_with(',');
    lines.remove(pos);
    if was_last {
        if let Some(prev) = lines[..pos].iter_mut().rev().find(|l| !l.trim().is_empty()) {
            let t = prev.trim_end().trim_end_matches(',').to_string();
            *prev = t;
        }
    }
    Some(lines.join("\n"))
}

// ---------- the DDL of a database ----------

/// The DDL of every object of a database / schema: sequences, tables (by their foreign keys; cycles closed with
/// ALTER TABLE at the end), functions, views (by dependency), procedures, triggers. `progress` gets what is being
/// read; `cancel` stops between objects.
pub fn database_script(
    c: &dyn Conn,
    d: &dyn Dialect,
    kind: Kind,
    ctx: &Ctx,
    progress: &mut dyn FnMut(&str),
    cancel: &AtomicBool,
) -> Res<String> {
    let clean = Clean(c);
    let c: &dyn Conn = &clean;
    let g = Gen::new(d, kind);
    let fam = kind.family();
    let base = Ctx {
        db: ctx.db.clone(),
        schema: ctx.schema.clone(),
        ..Default::default()
    };
    progress("Reading the list of objects…");
    let objs = d.objects(c, &base)?;
    let stopped = || cancel.load(Ordering::SeqCst);
    let where_ = [ctx.db.as_deref(), ctx.schema.as_deref()]
        .iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(".");
    let mut out: Vec<String> = vec![format!(
        "-- DDL of {} ({}), generated by Neximus. Review it before running.",
        if where_.is_empty() {
            "the database".to_string()
        } else {
            where_
        },
        kind.label()
    )];
    let mut errors: Vec<String> = Vec::new();
    let named = |kind_: &str, it: &ObjItem| Ctx {
        name: Some(it.name.clone()),
        kind: Some(kind_.into()),
        id: it.id.clone(),
        args: it.args.clone(),
        table: it.table.clone(),
        info: Some(it.info.clone()).filter(|s| !s.is_empty()),
        ..base.clone()
    };
    let ddl_of = |kind_: &str, it: &ObjItem, errors: &mut Vec<String>| -> Option<String> {
        match d.ddl(c, &named(kind_, it)) {
            Ok(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            Ok(_) => None,
            Err(e) => {
                errors.push(format!("-- {kind_} {}: {}", it.name, e.message));
                None
            }
        }
    };
    let block = |t: String| -> String {
        if fam == Kind::Mysql {
            mysql_block(&t)
        } else if fam == Kind::Mssql {
            format!("GO\n{}\nGO", t.trim_end_matches(';'))
        } else if t.trim_end().ends_with(';') {
            t
        } else {
            format!("{t};")
        }
    };
    // ----- sequences (PostgreSQL: not those of identity columns, which the tables create) -----
    if let Some(seqs) = &objs.sequences {
        let identity: HashSet<String> = if fam == Kind::Postgres {
            c.exec(
                "SELECT s.relname FROM pg_class s JOIN pg_depend dp ON dp.objid = s.oid AND dp.deptype = 'i' JOIN pg_namespace n ON n.oid = s.relnamespace WHERE s.relkind = 'S' AND n.nspname = $1",
                &[common::param(Some(ctx.schema.as_deref().unwrap_or("public")))],
            )
            .map(|r| r.first_column().into_iter().collect())
            .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let list: Vec<String> = seqs
            .iter()
            .filter(|s| !identity.contains(&s.name))
            .filter_map(|s| ddl_of("sequence", s, &mut errors))
            .map(|t| if t.ends_with(';') { t } else { format!("{t};") })
            .collect();
        if !list.is_empty() {
            out.push(format!("-- Sequences\n\n{}", list.join("\n\n")));
        }
    }
    // ----- tables -----
    let tables = objs.tables.clone().unwrap_or_default();
    let mut infos: HashMap<String, TableInfo> = HashMap::new();
    let mut ddls: HashMap<String, String> = HashMap::new();
    for (i, t) in tables.iter().enumerate() {
        if stopped() {
            return Err(SqlError::new(499, "Stopped."));
        }
        progress(&format!("Table {} of {}: {}", i + 1, tables.len(), t.name));
        let tctx = named("table", t);
        match d.table(c, &tctx) {
            Ok(info) => {
                match g.table_ddl(c, &tctx, &info, false) {
                    Ok(text) => {
                        ddls.insert(t.name.clone(), text);
                    }
                    Err(e) => errors.push(format!("-- table {}: {}", t.name, e.message)),
                }
                infos.insert(t.name.clone(), info);
            }
            Err(e) => errors.push(format!("-- table {}: {}", t.name, e.message)),
        }
    }
    let deps: Vec<TableDeps> = tables
        .iter()
        .filter(|t| infos.contains_key(&t.name))
        .map(|t| TableDeps {
            name: t.name.clone(),
            fks: infos[&t.name]
                .foreign_keys
                .iter()
                .filter(|f| f.ref_schema.is_none())
                .map(|f| (f.name.clone(), f.ref_table.clone()))
                .collect(),
        })
        .collect();
    let (order, deferred) = order_tables(&deps);
    // SQLite checks foreign keys only when rows change: the order is enough there
    let deferred: Vec<(String, String)> = if fam == Kind::Sqlite {
        Vec::new()
    } else {
        deferred
    };
    let mut later: Vec<String> = Vec::new();
    for (table, fk) in &deferred {
        let Some(info) = infos.get(table) else {
            continue;
        };
        let Some(f) = info.foreign_keys.iter().find(|f| &f.name == fk) else {
            continue;
        };
        if let Some(text) = ddls.get(table).and_then(|t| strip_fk(t, &g.q(fk))) {
            ddls.insert(table.clone(), text);
            let tname = g.name(&named(
                "table",
                &ObjItem {
                    name: table.clone(),
                    ..Default::default()
                },
            ))?;
            let rname = g.name(&Ctx {
                name: Some(f.ref_table.clone()),
                schema: f.ref_schema.clone().or(base.schema.clone()),
                ..base.clone()
            })?;
            let mut s = format!(
                "ALTER TABLE {tname} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {rname} ({})",
                g.q(fk),
                f.columns
                    .iter()
                    .map(|x| g.q(x))
                    .collect::<Vec<_>>()
                    .join(", "),
                f.ref_columns
                    .iter()
                    .map(|x| g.q(x))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if !f.on_update.is_empty() && f.on_update != "NO ACTION" {
                s.push_str(&format!(" ON UPDATE {}", f.on_update));
            }
            if !f.on_delete.is_empty() && f.on_delete != "NO ACTION" {
                s.push_str(&format!(" ON DELETE {}", f.on_delete));
            }
            later.push(format!("{s};"));
        } else {
            errors.push(format!("-- foreign key {fk} of {table} closes a cycle but could not be moved out of its CREATE TABLE"));
        }
    }
    let table_text: Vec<String> = order.iter().filter_map(|n| ddls.get(n).cloned()).collect();
    if !table_text.is_empty() {
        out.push(format!(
            "-- Tables (in the order of their foreign keys)\n\n{}",
            table_text.join("\n\n")
        ));
    }
    if !later.is_empty() {
        out.push(format!(
            "-- Foreign keys that close a cycle between tables\n\n{}",
            later.join("\n")
        ));
    }
    // ----- functions, views, procedures, triggers -----
    let routines = |kind_: &str,
                    title: &str,
                    list: &Option<Vec<ObjItem>>,
                    out: &mut Vec<String>,
                    errors: &mut Vec<String>,
                    progress: &mut dyn FnMut(&str)| {
        let Some(list) = list else { return };
        let mut texts = Vec::new();
        for (i, it) in list.iter().enumerate() {
            if stopped() {
                return;
            }
            progress(&format!("{title} {} of {}: {}", i + 1, list.len(), it.name));
            if let Some(t) = ddl_of(kind_, it, errors) {
                texts.push(block(t));
            }
        }
        if !texts.is_empty() {
            out.push(format!("-- {title}\n\n{}", texts.join("\n\n")));
        }
    };
    routines(
        "function",
        "Functions",
        &objs.functions,
        &mut out,
        &mut errors,
        progress,
    );
    if let Some(views) = &objs.views {
        let mut defs: Vec<(String, String)> = Vec::new();
        for (i, v) in views.iter().enumerate() {
            if stopped() {
                return Err(SqlError::new(499, "Stopped."));
            }
            progress(&format!("View {} of {}: {}", i + 1, views.len(), v.name));
            if let Some(t) = ddl_of("view", v, &mut errors) {
                defs.push((v.name.clone(), t));
            }
        }
        let ordered: Vec<String> = order_by_text(&defs)
            .into_iter()
            .map(|i| {
                if fam == Kind::Mssql {
                    format!("GO\n{}\nGO", defs[i].1.trim_end_matches(';'))
                } else if defs[i].1.ends_with(';') {
                    defs[i].1.clone()
                } else {
                    format!("{};", defs[i].1)
                }
            })
            .collect();
        if !ordered.is_empty() {
            out.push(format!(
                "-- Views (in the order they use each other)\n\n{}",
                ordered.join("\n\n")
            ));
        }
    }
    routines(
        "procedure",
        "Procedures",
        &objs.procedures,
        &mut out,
        &mut errors,
        progress,
    );
    // SQLite: each table's DDL has its triggers already
    if fam != Kind::Sqlite {
        routines(
            "trigger",
            "Triggers",
            &objs.triggers,
            &mut out,
            &mut errors,
            progress,
        );
    }
    if stopped() {
        return Err(SqlError::new(499, "Stopped."));
    }
    if !errors.is_empty() {
        out.push(format!("-- Not included\n{}", errors.join("\n")));
    }
    Ok(out.join("\n\n") + "\n")
}

/// The statement of kind `what` for a table or view, read from the catalog through `c`.
pub fn table_statement(
    c: &dyn Conn,
    d: &dyn Dialect,
    kind: Kind,
    ctx: &Ctx,
    object: &str,
    what: &str,
) -> Res<String> {
    let clean = Clean(c);
    let c: &dyn Conn = &clean;
    let g = Gen::new(d, kind);
    let ctx = Ctx {
        kind: Some(object.to_string()),
        ..ctx.clone()
    };
    if what == "create" && !matches!(object, "table" | "") {
        let text = d.ddl(c, &ctx)?;
        return Ok(if fam_block(kind, object) {
            mysql_block(&text)
        } else {
            text
        });
    }
    let info = d.table(c, &ctx)?;
    let name = g.name(&ctx)?;
    let head = format!("-- {} {name} ({})\n", what.to_uppercase(), kind.label());
    let body = match what {
        "create" => g.table_ddl(c, &ctx, &info, true)?,
        "select" => g.select(&ctx, &info, 100)?,
        "insert" => g.insert(&ctx, &info)?,
        "update" => g.update(&ctx, &info)?,
        "delete" => g.delete(&ctx, &info)?,
        "upsert" => g.upsert(&ctx, &info)?,
        _ => return Err(SqlError::bad(format!("Unknown statement: {what}"))),
    };
    if info.kind == "view" && what != "select" && what != "create" {
        return Ok(format!("{head}-- NOTE: {} is a view: changing it works only where the engine can update the view.\n{body}\n", ctx.name_str()));
    }
    Ok(format!("{head}{body}\n"))
}

fn fam_block(kind: Kind, object: &str) -> bool {
    kind.family() == Kind::Mysql && matches!(object, "procedure" | "function" | "trigger")
}

#[cfg(test)]
mod tests {
    use super::super::dialect::dialect;
    use super::*;

    fn col(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            type_: type_.into(),
            nullable: true,
            ..Default::default()
        }
    }

    fn table() -> TableInfo {
        TableInfo {
            kind: "table".into(),
            name: "customers".into(),
            columns: vec![
                ColumnInfo {
                    pk: true,
                    auto_increment: true,
                    nullable: false,
                    ..col("id", "integer")
                },
                ColumnInfo {
                    nullable: false,
                    ..col("name", "varchar(50)")
                },
                col("active", "boolean"),
                col("born", "date"),
                ColumnInfo {
                    generated: Some("upper(name)".into()),
                    ..col("upper_name", "text")
                },
            ],
            ..Default::default()
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            name: Some("customers".into()),
            schema: Some("public".into()),
            db: Some("shop".into()),
            ..Default::default()
        }
    }

    #[test]
    fn sql_gensql_upsert_forms() {
        let t = table();
        let pg = Gen::new(dialect(Kind::Postgres), Kind::Postgres)
            .upsert(&ctx(), &t)
            .unwrap();
        assert!(pg.contains("ON CONFLICT (\"id\") DO UPDATE SET"), "{pg}");
        assert!(pg.contains("\"name\" = EXCLUDED.\"name\""));
        assert!(
            !pg.contains("upper_name"),
            "generated columns are not written"
        );
        let my = Gen::new(dialect(Kind::Mysql), Kind::Mysql)
            .upsert(&ctx(), &t)
            .unwrap();
        assert!(
            my.contains("ON DUPLICATE KEY UPDATE") && my.contains("`name` = VALUES(`name`)"),
            "{my}"
        );
        let ti = Gen::new(dialect(Kind::Tidb), Kind::Tidb)
            .upsert(&ctx(), &t)
            .unwrap();
        assert!(ti.contains("ON DUPLICATE KEY UPDATE"));
        for k in [Kind::Sqlite, Kind::Libsql, Kind::Duckdb, Kind::Cockroach] {
            let s = Gen::new(dialect(k), k).upsert(&ctx(), &t).unwrap();
            assert!(
                s.contains("ON CONFLICT (\"id\") DO UPDATE SET") && s.contains("EXCLUDED."),
                "{k:?}: {s}"
            );
        }
        let ms = Gen::new(dialect(Kind::Mssql), Kind::Mssql)
            .upsert(&ctx(), &t)
            .unwrap();
        assert!(
            ms.contains("MERGE INTO [public].[customers] AS target")
                && ms.contains("WHEN MATCHED THEN")
                && ms.contains("WHEN NOT MATCHED THEN")
                && ms.contains("ON target.[id] = source.[id]"),
            "{ms}"
        );
        assert!(ms.contains("SET IDENTITY_INSERT"));
        let ch = Gen::new(dialect(Kind::Clickhouse), Kind::Clickhouse)
            .upsert(&ctx(), &t)
            .unwrap();
        assert!(
            ch.contains("no UPSERT")
                && ch.contains("ReplacingMergeTree")
                && ch.contains("INSERT INTO"),
            "{ch}"
        );
        // only a key: DO NOTHING
        let only_key = TableInfo {
            columns: vec![ColumnInfo {
                pk: true,
                ..col("id", "integer")
            }],
            ..table()
        };
        assert!(Gen::new(dialect(Kind::Postgres), Kind::Postgres)
            .upsert(&ctx(), &only_key)
            .unwrap()
            .contains("DO NOTHING"));
        // no key: a warning and an INSERT
        let nokey = TableInfo {
            columns: vec![col("a", "int"), col("b", "text")],
            ..table()
        };
        let s = Gen::new(dialect(Kind::Postgres), Kind::Postgres)
            .upsert(&ctx(), &nokey)
            .unwrap();
        assert!(s.contains("WARNING") && !s.contains("ON CONFLICT"));
    }

    #[test]
    fn sql_gensql_table_statements() {
        let t = table();
        let g = Gen::new(dialect(Kind::Postgres), Kind::Postgres);
        let s = g.select(&ctx(), &t, 100).unwrap();
        assert!(
            s.starts_with("SELECT \"id\",")
                && s.contains("ORDER BY \"id\"")
                && s.contains("LIMIT 100"),
            "{s}"
        );
        let i = g.insert(&ctx(), &t).unwrap();
        assert!(
            i.contains("INSERT INTO \"public\".\"customers\" (\"name\", \"active\", \"born\")"),
            "{i}"
        );
        assert!(i.contains("FALSE /* boolean */") && i.contains("'2026-01-01' /* date */"));
        let u = g.update(&ctx(), &t).unwrap();
        assert!(
            u.contains("WHERE \"id\" = 1") && u.contains("SET \"name\" = ''"),
            "{u}"
        );
        let d = g.delete(&ctx(), &t).unwrap();
        assert!(
            d.contains("DELETE FROM \"public\".\"customers\"\nWHERE \"id\" = 1"),
            "{d}"
        );
        let ms = Gen::new(dialect(Kind::Mssql), Kind::Mssql)
            .select(&ctx(), &t, 50)
            .unwrap();
        assert!(ms.starts_with("SELECT TOP (50)"), "{ms}");
        let my = Gen::new(dialect(Kind::Mysql), Kind::Mysql)
            .insert(&ctx(), &t)
            .unwrap();
        assert!(my.contains("0 /* boolean */"), "{my}");
        // no key: a warning, every column in the WHERE
        let nokey = TableInfo {
            columns: vec![col("a", "int"), col("b", "text")],
            ..table()
        };
        let d = g.delete(&ctx(), &nokey).unwrap();
        assert!(d.contains("WARNING") && d.contains("\"a\" = ") && d.contains("\"b\" = "));
    }

    #[test]
    fn sql_gensql_rows_literals_and_no_key() {
        let cols = vec![
            Col {
                name: "id".into(),
                type_: "int".into(),
                cat: Cat::Num,
                ..Default::default()
            },
            Col {
                name: "name".into(),
                type_: "text".into(),
                cat: Cat::Text,
                ..Default::default()
            },
            Col {
                name: "ok".into(),
                type_: "boolean".into(),
                cat: Cat::Bool,
                ..Default::default()
            },
            Col {
                name: "data".into(),
                type_: "bytea".into(),
                cat: Cat::Bin,
                ..Default::default()
            },
            Col {
                name: "doc".into(),
                type_: "jsonb".into(),
                cat: Cat::Json,
                ..Default::default()
            },
            Col {
                name: "price".into(),
                type_: "numeric".into(),
                cat: Cat::Num,
                ..Default::default()
            },
        ];
        let rows = vec![
            vec![
                Value::Int(1),
                Value::Text("O'Brien".into()),
                Value::Bool(true),
                Value::Bin {
                    bytes: vec![0, 255],
                    size: 2,
                },
                Value::Text("{\"a\":1}".into()),
                Value::Text("12.50".into()),
            ],
            vec![
                Value::Int(2),
                Value::Null,
                Value::Text("f".into()),
                Value::Bin {
                    bytes: vec![1],
                    size: 9000,
                },
                Value::Null,
                Value::Null,
            ],
        ];
        let pg = Gen::new(dialect(Kind::Postgres), Kind::Postgres);
        let ins = pg.rows(
            "t",
            &cols,
            &rows,
            Some(&["id".to_string()]),
            "insert",
            false,
            &[],
        );
        assert!(
            ins.contains(
                "VALUES (1, 'O''Brien', TRUE, '\\x00ff'::bytea, '{\"a\":1}'::jsonb, 12.50);"
            ),
            "{ins}"
        );
        assert!(
            ins.contains("NOT INCLUDED") && ins.contains("WARNING: row 2 column data"),
            "{ins}"
        );
        let multi = pg.rows("t", &cols, &rows, None, "insert", true, &[]);
        assert_eq!(multi.matches("INSERT INTO").count(), 1);
        let my = Gen::new(dialect(Kind::Mysql), Kind::Mysql);
        let upd = my.rows(
            "t",
            &cols,
            &rows[..1],
            Some(&["id".to_string()]),
            "update",
            false,
            &[],
        );
        assert!(
            upd.contains("UPDATE t SET `name` = 'O''Brien', `ok` = 1, `data` = X'00ff'")
                && upd.contains("WHERE `id` = 1;"),
            "{upd}"
        );
        // the cut value stays out of the SET
        let upd2 = my.rows(
            "t",
            &cols,
            &rows[1..],
            Some(&["id".to_string()]),
            "update",
            false,
            &[],
        );
        assert!(
            !upd2.contains("`data` =")
                && upd2.contains("`ok` = 0")
                && upd2.contains("`name` = NULL"),
            "{upd2}"
        );
        // no key: warning, every column NULL-safe, one row only
        let del = my.rows("t", &cols, &rows[1..], None, "delete", false, &[]);
        assert!(del.contains("WARNING: no primary key"), "{del}");
        assert!(
            del.contains("`name` IS NULL") && del.contains("`id` = 2") && del.contains("LIMIT 1"),
            "{del}"
        );
        let ms = Gen::new(dialect(Kind::Mssql), Kind::Mssql).rows(
            "t",
            &cols,
            &rows[..1],
            None,
            "delete",
            false,
            &[],
        );
        assert!(
            ms.contains("DELETE TOP (1) FROM t") && ms.contains("0x00ff"),
            "{ms}"
        );
        // a key that is not among the columns
        let w = pg.rows(
            "t",
            &cols[1..],
            &[rows[0][1..].to_vec()],
            Some(&["id".to_string()]),
            "update",
            false,
            &[],
        );
        assert!(w.contains("not among the columns"), "{w}");
        // computed columns are not written
        let skip = pg.rows(
            "t",
            &cols,
            &rows[..1],
            None,
            "insert",
            false,
            &["price".to_string()],
        );
        assert!(!skip.contains("price"));
        let ch = Gen::new(dialect(Kind::Clickhouse), Kind::Clickhouse).rows(
            "t",
            &cols,
            &rows[..1],
            Some(&["id".to_string()]),
            "delete",
            false,
            &[],
        );
        assert!(ch.contains("ALTER TABLE t DELETE WHERE"), "{ch}");
    }

    #[test]
    fn sql_gensql_dependency_order_with_cycles() {
        let t = |n: &str, fks: &[(&str, &str)]| TableDeps {
            name: n.into(),
            fks: fks
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        // a chain, given backwards
        let (order, deferred) = order_tables(&[
            t("order_items", &[("fk_o", "orders"), ("fk_p", "products")]),
            t("orders", &[("fk_c", "customers")]),
            t("products", &[]),
            t("customers", &[]),
        ]);
        let at = |n: &str| order.iter().position(|x| x == n).unwrap();
        assert!(
            at("customers") < at("orders")
                && at("orders") < at("order_items")
                && at("products") < at("order_items")
        );
        assert!(deferred.is_empty());
        // a self reference does not count
        let (order, deferred) = order_tables(&[t("emp", &[("fk_boss", "emp")])]);
        assert_eq!(order, vec!["emp"]);
        assert!(deferred.is_empty());
        // a cycle a -> b -> a, and c depending on both
        let (order, deferred) = order_tables(&[
            t("a", &[("a_b", "b")]),
            t("b", &[("b_a", "a")]),
            t("c", &[("c_a", "a"), ("c_b", "b")]),
            t("x", &[("x_other", "elsewhere")]),
        ]);
        assert_eq!(order.len(), 4);
        assert_eq!(deferred.len(), 1);
        let (first, _) = &deferred[0];
        let other = if first == "a" { "b" } else { "a" };
        assert!(order.iter().position(|x| x == first) < order.iter().position(|x| x == other));
        assert!(order.iter().position(|x| x == "c") > order.iter().position(|x| x == other));
        // a three-table cycle
        let (order, deferred) = order_tables(&[
            t("p", &[("p_q", "q")]),
            t("q", &[("q_r", "r")]),
            t("r", &[("r_p", "p")]),
        ]);
        assert_eq!((order.len(), deferred.len()), (3, 1));
        // views by the names in their definitions
        let views = vec![
            (
                "v_top".to_string(),
                "CREATE VIEW v_top AS SELECT * FROM v_base WHERE x > 1".to_string(),
            ),
            (
                "v_base".to_string(),
                "CREATE VIEW v_base AS SELECT * FROM t".to_string(),
            ),
        ];
        assert_eq!(order_by_text(&views), vec![1, 0]);
    }

    #[test]
    fn sql_gensql_strip_fk() {
        let pg = "CREATE TABLE \"public\".\"a\" (\n    \"id\" integer NOT NULL,\n    \"b_id\" integer,\n    CONSTRAINT \"a_pkey\" PRIMARY KEY (id),\n    CONSTRAINT \"a_b\" FOREIGN KEY (b_id) REFERENCES b(id)\n);";
        let s = strip_fk(pg, "\"a_b\"").unwrap();
        assert!(
            !s.contains("FOREIGN KEY") && s.contains("PRIMARY KEY (id)\n);"),
            "{s}"
        );
        let my = "CREATE TABLE `a` (\n  `id` int NOT NULL,\n  CONSTRAINT `a_b` FOREIGN KEY (`b_id`) REFERENCES `b` (`id`),\n  CONSTRAINT `a_c` FOREIGN KEY (`c_id`) REFERENCES `c` (`id`)\n) ENGINE=InnoDB";
        let s = strip_fk(my, "`a_b`").unwrap();
        assert!(!s.contains("`a_b`") && s.contains("`a_c`"));
        assert!(strip_fk(my, "`zz`").is_none());
        assert_eq!(mysql_block("CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = 1; END;"), "DELIMITER $$\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = 1; END\n$$\nDELIMITER ;");
    }
}

// live checks against the shared test servers: cargo test sql_live -- --ignored --test-threads=1
#[cfg(test)]
#[path = "gensql_live.rs"]
mod live;
