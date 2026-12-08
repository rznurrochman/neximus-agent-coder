//! Versioned migrations, Flyway style: numbered scripts `V001__add_orders.sql` in a folder per connection (or a
//! project folder the user picks), and a history table `neximus_schema_history` in the target database that
//! records what was applied (version, description, checksum, applied_at, success). The table is created only
//! when the user applies a migration to that database; listing what is pending never creates anything.
use super::super::copy::Place;
use super::super::dialect::Dialect;
use super::super::split::{split_sql, strip_comments};
use super::super::*;
use serde_json::{json, Value as J};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const HISTORY: &str = "neximus_schema_history";

// ---------- the files ----------

/// A migration file.
#[derive(Debug, Clone, PartialEq)]
pub struct Migration {
    /// "1", "2.1" (the part between V and __)
    pub version: String,
    pub description: String,
    pub file: PathBuf,
    pub checksum: i64,
}

/// "V012__add_orders.sql" -> ("012", "add orders").
pub fn parse_name(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix('V').or_else(|| name.strip_prefix('v'))?;
    let stem = rest.strip_suffix(".sql").or_else(|| rest.strip_suffix(".SQL"))?;
    let (version, desc) = stem.split_once("__")?;
    let ok = !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_') && version.chars().next().is_some_and(|c| c.is_ascii_digit());
    ok.then(|| (version.replace('_', "."), desc.replace('_', " ").trim().to_string()))
}

/// Versions in numeric order: 1 < 2 < 10, 1.1 < 1.2.
pub fn cmp_version(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect() };
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let o = pa.get(i).unwrap_or(&0).cmp(pb.get(i).unwrap_or(&0));
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}

/// The checksum of a script: CRC-32 of its lines (line ends and a byte order mark do not count), as a signed number
/// like Flyway's.
pub fn checksum(text: &str) -> i64 {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut crc = 0u32;
    for line in t.lines() {
        crc = super::super::transfer::crc32(crc, line.trim_end_matches('\r').as_bytes());
    }
    crc as i32 as i64
}

/// The migrations of a folder, in version order.
pub fn list(dir: &Path) -> Vec<Migration> {
    let mut out = Vec::new();
    if let Ok(rd) = crate::os::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some((version, description)) = parse_name(&name) {
                let text = crate::os::fs::read_to_string(e.path()).unwrap_or_default();
                out.push(Migration { version, description, checksum: checksum(&text), file: e.path() });
            }
        }
    }
    out.sort_by(|a, b| cmp_version(&a.version, &b.version));
    out
}

/// The next version number of a folder, with as many digits as its files use (at least 3).
pub fn next_version(existing: &[Migration]) -> String {
    let top = existing.iter().filter_map(|m| m.version.split('.').next().and_then(|v| v.parse::<u64>().ok())).max().unwrap_or(0);
    let width = existing.iter().map(|m| m.version.split('.').next().unwrap_or("").len()).max().unwrap_or(3).max(3);
    format!("{:0width$}", top + 1)
}

/// "Add orders table!" -> "add_orders_table".
pub fn slug(description: &str) -> String {
    let mut s = String::new();
    for c in description.trim().chars() {
        if c.is_alphanumeric() {
            s.extend(c.to_lowercase());
        } else if !s.ends_with('_') && !s.is_empty() {
            s.push('_');
        }
    }
    let s: String = s.trim_end_matches('_').chars().take(60).collect();
    if s.is_empty() {
        "migration".into()
    } else {
        s
    }
}

/// Writes a script as the next migration of the folder. Returns the file.
pub fn save_new(dir: &Path, description: &str, script: &str) -> Res<PathBuf> {
    crate::os::fs::create_dir_all(dir).map_err(|e| SqlError::new(500, format!("Cannot create {}: {e}", dir.display())))?;
    let existing = list(dir);
    let file = dir.join(format!("V{}__{}.sql", next_version(&existing), slug(description)));
    let head = format!("-- {}\n-- written by Neximus on {}\n\n", description.trim(), records::now_iso());
    crate::os::fs::write(&file, format!("{head}{}\n", script.trim_end())).map_err(|e| SqlError::new(500, format!("Cannot write {}: {e}", file.display())))?;
    Ok(file)
}

fn folders_file() -> PathBuf {
    records::sql_dir().join("migrations").join("folders.json")
}

/// The migrations folder of a connection: the one the user picked, else one under the data folder.
pub fn folder(conn: &str) -> PathBuf {
    let saved: J = crate::os::fs::read_to_string(folders_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    if let Some(p) = saved[conn].as_str().filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let name = manager::live(conn).map(|l| l.name.lock().map(|n| n.clone()).unwrap_or_default()).unwrap_or_default();
    let short: String = conn.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    records::sql_dir().join("migrations").join(if name.is_empty() { short } else { format!("{}-{short}", slug(&name)) })
}

/// Picks the migrations folder of a connection (None: back to the default).
pub fn set_folder(conn: &str, dir: Option<&Path>) {
    let file = folders_file();
    let mut saved: J = crate::os::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    if !saved.is_object() {
        saved = json!({});
    }
    match dir {
        Some(d) => saved[conn] = json!(d.to_string_lossy()),
        None => {
            if let Some(o) = saved.as_object_mut() {
                o.remove(conn);
            }
        }
    }
    if let Some(p) = file.parent() {
        let _ = crate::os::fs::create_dir_all(p);
    }
    let _ = crate::os::fs::write(&file, saved.to_string());
}

// ---------- the history table ----------

/// A row of the history table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Applied {
    pub rank: i64,
    pub version: String,
    pub description: String,
    pub checksum: Option<i64>,
    pub applied_at: String,
    pub success: bool,
}

/// CREATE TABLE of the history table for an engine.
pub fn create_history_sql(d: &dyn Dialect, table: &str) -> String {
    let (boolean, time, now, engine) = match d.kind().family() {
        Kind::Mssql => ("BIT", "DATETIME2", "SYSDATETIME()", ""),
        Kind::Clickhouse => ("UInt8", "DateTime", "now()", " ENGINE = MergeTree ORDER BY installed_rank"),
        Kind::Mysql => ("BOOLEAN", "TIMESTAMP", "CURRENT_TIMESTAMP", ""),
        _ => ("BOOLEAN", "TIMESTAMP", "CURRENT_TIMESTAMP", ""),
    };
    if d.kind().family() == Kind::Clickhouse {
        return format!("CREATE TABLE {table} (installed_rank Int64, version String, description String, script String, checksum Nullable(Int64), applied_at DateTime DEFAULT now(), execution_ms Int64, success UInt8){engine}");
    }
    let _ = time;
    format!(
        "CREATE TABLE {table} ({} INTEGER NOT NULL PRIMARY KEY, {} VARCHAR(50) NOT NULL, {} VARCHAR(200) NOT NULL, {} VARCHAR(1000) NOT NULL, {} BIGINT, {} {time} NOT NULL DEFAULT {now}, {} BIGINT NOT NULL, {} {boolean} NOT NULL)",
        d.q("installed_rank"),
        d.q("version"),
        d.q("description"),
        d.q("script"),
        d.q("checksum"),
        d.q("applied_at"),
        d.q("execution_ms"),
        d.q("success")
    )
}

fn history_ctx(place: &Place) -> Ctx {
    place.ctx(HISTORY)
}

/// The rows of the history table; None when the database has none (nothing is created).
pub fn applied(place: &Place) -> Res<Option<Vec<Applied>>> {
    let live = manager::live(&place.conn)?;
    let d = live.dialect();
    let (_, c) = manager::main(&place.conn, place.db.as_deref())?;
    let ctx = history_ctx(place);
    match d.table(&c, &ctx) {
        Ok(_) => {}
        Err(e) if e.status == 404 => return Ok(None),
        Err(e) => return Err(e),
    }
    let sql = format!("SELECT {}, {}, {}, {}, {}, {} FROM {} ORDER BY {}", d.q("installed_rank"), d.q("version"), d.q("description"), d.q("checksum"), d.q("applied_at"), d.q("success"), d.name(&ctx)?, d.q("installed_rank"));
    let r = c.exec(&sql, &[])?;
    Ok(Some(r.rows.iter().map(|row| {
        let t = |i: usize| row.get(i).map(|v| v.full_text()).unwrap_or_default();
        Applied {
            rank: t(0).parse().unwrap_or(0),
            version: t(1),
            description: t(2),
            checksum: row.get(3).filter(|v| !v.is_null()).and_then(|v| v.full_text().parse().ok()),
            applied_at: t(4),
            success: matches!(row.get(5), Some(Value::Bool(true))) || matches!(t(5).as_str(), "1" | "t" | "true"),
        }
    }).collect()))
}

/// Files and history side by side.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overview {
    pub pending: Vec<Migration>,
    pub applied: Vec<Applied>,
    /// applied versions whose file changed since: (version, checksum of the file, checksum recorded)
    pub mismatches: Vec<(String, i64, Option<i64>)>,
    /// applied versions without a file any more
    pub missing: Vec<String>,
    /// a pending version older than the newest applied one (applied out of order)
    pub out_of_order: Vec<String>,
    /// the database has the history table
    pub has_table: bool,
}

/// What is pending and what was applied, from the files and the history rows (pure).
pub fn overview(files: &[Migration], history: Option<&[Applied]>) -> Overview {
    let hist = history.unwrap_or(&[]);
    let ok: Vec<&Applied> = hist.iter().filter(|a| a.success).collect();
    let mut o = Overview { applied: hist.to_vec(), has_table: history.is_some(), ..Default::default() };
    let newest = ok.iter().map(|a| a.version.as_str()).max_by(|a, b| cmp_version(a, b));
    for f in files {
        match ok.iter().find(|a| cmp_version(&a.version, &f.version) == std::cmp::Ordering::Equal) {
            Some(a) => {
                if a.checksum != Some(f.checksum) {
                    o.mismatches.push((f.version.clone(), f.checksum, a.checksum));
                }
            }
            None => {
                if newest.is_some_and(|n| cmp_version(&f.version, n) == std::cmp::Ordering::Less) {
                    o.out_of_order.push(f.version.clone());
                }
                o.pending.push(f.clone());
            }
        }
    }
    for a in &ok {
        if !files.iter().any(|f| cmp_version(&f.version, &a.version) == std::cmp::Ordering::Equal) {
            o.missing.push(a.version.clone());
        }
    }
    o
}

/// Applies the pending migrations of `dir` to the target, in order, each in its own transaction where the engine
/// can roll back structure changes. Creates the history table first when it is missing. Stops at the first failure
/// (recorded with success = false). Returns how many were applied.
pub fn apply_pending(place: &Place, dir: &Path, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<usize> {
    let live = manager::live(&place.conn)?;
    if live.read_only() {
        return Err(SqlError::new(403, "The target connection is read-only."));
    }
    let d = live.dialect();
    let kind = live.kind;
    let files = list(dir);
    let hist = applied(place)?;
    let ov = overview(&files, hist.as_deref());
    for (v, file, db) in &ov.mismatches {
        log(&format!("Warning: V{v} changed after it was applied (checksum {file}, recorded {}).", db.map(|c| c.to_string()).unwrap_or_else(|| "none".into())));
    }
    if ov.pending.is_empty() {
        log("Nothing is pending.");
        return Ok(0);
    }
    let c = manager::temp(&place.conn, place.db.as_deref())?;
    let ctx = history_ctx(place);
    let table = d.name(&ctx)?;
    let r = (|| {
        if hist.is_none() {
            let sql = create_history_sql(d, &table);
            log(&format!("Creating {HISTORY}."));
            c.exec(&sql, &[])?;
        }
        let mut rank = hist.as_ref().map(|h| h.iter().map(|a| a.rank).max().unwrap_or(0)).unwrap_or(0);
        let mut done = 0;
        for m in &ov.pending {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let text = crate::os::fs::read_to_string(&m.file).map_err(|e| SqlError::new(500, format!("Cannot read {}: {e}", m.file.display())))?;
            let script = m.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // a failed attempt before: its row goes, this one is recorded instead
            let del = format!("DELETE FROM {table} WHERE {} = {} AND {} = {}", d.q("version"), d.str_lit(&m.version), d.q("success"), d.lit(&Value::Bool(false)));
            let _ = c.exec(&del, &[]);
            let pieces: Vec<String> = split_sql(&text, kind.split_dialect(), kind == Kind::Mssql).into_iter().map(|p| p.sql.trim().to_string()).filter(|s| !strip_comments(s).trim().is_empty()).collect();
            let wrap = d.ddl_transactional() && kind != Kind::Clickhouse && !pieces.iter().any(|p| p.to_ascii_uppercase().starts_with("PRAGMA"));
            log(&format!("Applying V{} {} ({} statements{}).", m.version, m.description, pieces.len(), if wrap { ", in a transaction" } else { "" }));
            let t0 = std::time::Instant::now();
            if wrap {
                c.exec(d.begin(), &[])?;
            }
            let mut failed: Option<SqlError> = None;
            for (i, p) in pieces.iter().enumerate() {
                if let Err(e) = c.exec(p, &[]) {
                    failed = Some(SqlError::new(e.status, format!("V{} statement {} failed: {}", m.version, i + 1, e.message)));
                    break;
                }
            }
            rank += 1;
            let ms = t0.elapsed().as_millis() as i64;
            let insert = |ok: bool| {
                format!(
                    "INSERT INTO {table} ({}, {}, {}, {}, {}, {}, {}) VALUES ({rank}, {}, {}, {}, {}, {ms}, {})",
                    d.q("installed_rank"),
                    d.q("version"),
                    d.q("description"),
                    d.q("script"),
                    d.q("checksum"),
                    d.q("execution_ms"),
                    d.q("success"),
                    d.str_lit(&m.version),
                    d.str_lit(&m.description),
                    d.str_lit(&script),
                    m.checksum,
                    d.lit(&Value::Bool(ok))
                )
            };
            match failed {
                None => {
                    c.exec(&insert(true), &[])?;
                    if wrap {
                        c.exec(d.commit(), &[])?;
                    }
                    done += 1;
                }
                Some(e) => {
                    if wrap {
                        let _ = c.exec(d.rollback(), &[]);
                    }
                    let _ = c.exec(&insert(false), &[]);
                    let undone = if wrap { "It was rolled back." } else { "This database cannot roll back structure changes: what ran before the failing statement stays." };
                    return Err(SqlError::new(e.status, format!("{} {undone}", e.message)));
                }
            }
        }
        Ok(done)
    })();
    c.close();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(v: &str, sum: i64) -> Migration {
        Migration { version: v.into(), description: String::new(), file: PathBuf::from(format!("V{v}__x.sql")), checksum: sum }
    }

    fn a(v: &str, sum: i64, ok: bool) -> Applied {
        Applied { version: v.into(), checksum: Some(sum), success: ok, ..Default::default() }
    }

    #[test]
    fn sql_migrate_names_and_versions() {
        assert_eq!(parse_name("V001__add_orders.sql"), Some(("001".into(), "add orders".into())));
        assert_eq!(parse_name("V2_1__x.sql"), Some(("2.1".into(), "x".into())));
        assert_eq!(parse_name("V1_add.sql"), None);
        assert_eq!(parse_name("R__views.sql"), None);
        assert_eq!(parse_name("Vx__a.sql"), None);
        assert_eq!(cmp_version("2", "10"), std::cmp::Ordering::Less);
        assert_eq!(cmp_version("001", "1"), std::cmp::Ordering::Equal);
        assert_eq!(cmp_version("1.2", "1.10"), std::cmp::Ordering::Less);
        assert_eq!(next_version(&[]), "001");
        assert_eq!(next_version(&[m("009", 0), m("2", 0)]), "010");
        assert_eq!(next_version(&[m("0041", 0)]), "0042");
        assert_eq!(slug("Add orders table!"), "add_orders_table");
        assert_eq!(slug("  "), "migration");
    }

    #[test]
    fn sql_migrate_checksum() {
        assert_eq!(checksum("a\nb\n"), checksum("a\r\nb\r\n"));
        assert_eq!(checksum("\u{feff}a\nb"), checksum("a\nb"));
        assert_ne!(checksum("a\nb"), checksum("a\nc"));
        assert_eq!(checksum(""), 0);
    }

    #[test]
    fn sql_migrate_overview() {
        let files = vec![m("001", 10), m("002", 20), m("003", 30), m("004", 40)];
        let hist = vec![a("001", 10, true), a("003", 31, true), a("004", 40, false), a("009", 90, true)];
        let o = overview(&files, Some(&hist));
        assert_eq!(o.pending.iter().map(|p| p.version.as_str()).collect::<Vec<_>>(), vec!["002", "004"]);
        assert_eq!(o.mismatches, vec![("003".to_string(), 30, Some(31))]);
        assert_eq!(o.missing, vec!["009".to_string()]);
        assert_eq!(o.out_of_order, vec!["002".to_string(), "004".to_string()]);
        assert!(o.has_table);
        let none = overview(&files, None);
        assert_eq!(none.pending.len(), 4);
        assert!(!none.has_table);
    }

    #[test]
    fn sql_migrate_files_and_table() {
        let dir = std::env::temp_dir().join(format!("nx-t-migrate-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        let f1 = save_new(&dir, "First one", "CREATE TABLE a (x int);").unwrap();
        let f2 = save_new(&dir, "Second", "CREATE TABLE b (x int);").unwrap();
        assert!(f1.ends_with("V001__first_one.sql") && f2.ends_with("V002__second.sql"));
        let l = list(&dir);
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].description, "second");
        let _ = crate::os::fs::remove_dir_all(&dir);
        let pg = super::super::super::dialect::dialect(Kind::Postgres);
        let sql = create_history_sql(pg, "\"public\".\"neximus_schema_history\"");
        assert!(sql.contains("\"success\" BOOLEAN NOT NULL") && sql.contains("\"applied_at\" TIMESTAMP"));
        let my = super::super::super::dialect::dialect(Kind::Mysql);
        assert!(create_history_sql(my, "`d`.`h`").contains("`checksum` BIGINT"));
    }
}
