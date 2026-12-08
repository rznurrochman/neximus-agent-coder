//! The native restore: a script is split while it streams (split::split_sql on pieces of the text, the last,
//! perhaps unfinished statement carried over), then run statement by statement on a client of its own, with a live
//! log, stop-on-error or continue, a transaction where the engine allows DDL in one, and the `-- nx:` markers of a
//! native dump to restore chosen tables only. Also the preview of a backup's content.
use super::super::client::Client;
use super::super::split;
use super::*;
use regex::Regex;
use serde_json::{json, Value as J};
use std::collections::{HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const PIECE: usize = 4 * 1024 * 1024;

/// The statements of a script, read as it streams.
pub struct Statements<'a> {
    r: &'a mut dyn Read,
    dialect: &'static str,
    batches: bool,
    buf: String,
    raw: Vec<u8>,
    eof: bool,
    queue: VecDeque<String>,
    delimiter: String,
    want: usize,
    chunk: usize,
}

fn delim_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^[ \t]*delimiter[ \t]+(\S+)[ \t]*\r?$").expect("regex"))
}

impl<'a> Statements<'a> {
    pub fn new(r: &'a mut dyn Read, kind: Kind) -> Statements<'a> {
        Statements { r, dialect: kind.split_dialect(), batches: kind.family() == Kind::Mssql, buf: String::new(), raw: Vec::new(), eof: false, queue: VecDeque::new(), delimiter: ";".into(), want: PIECE, chunk: 1024 * 1024 }
    }

    fn read_more(&mut self) -> Res<()> {
        let mut chunk = vec![0u8; self.chunk];
        let n = loop {
            match self.r.read(&mut chunk) {
                Ok(n) => break n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(SqlError::bad(format!("Cannot read the backup: {e}"))),
            }
        };
        if n == 0 {
            self.eof = true;
            if !self.raw.is_empty() {
                self.buf.push_str(&String::from_utf8_lossy(&std::mem::take(&mut self.raw)));
            }
            return Ok(());
        }
        self.raw.extend_from_slice(&chunk[..n]);
        // text up to the last complete character
        let valid = match std::str::from_utf8(&self.raw) {
            Ok(s) => s.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => {
                // not UTF-8: run as it is, every such byte would be stored as the replacement character (a BLOB of a
                // mysqldump made without --hex-blob, a latin1 dump) and the restore would still say it worked
                return Err(SqlError::bad(
                    "The backup holds bytes that are not UTF-8 text (binary values written raw, or another encoding such as latin1). The built-in engine would damage them: restore it with the database's own tool (engine \"Tool\": mysql / psql).",
                ));
            }
        };
        let rest = self.raw.split_off(valid);
        let text = String::from_utf8(std::mem::replace(&mut self.raw, rest)).unwrap_or_default();
        self.buf.push_str(&text);
        Ok(())
    }

    pub fn next_statement(&mut self) -> Res<Option<String>> {
        loop {
            if let Some(s) = self.queue.pop_front() {
                return Ok(Some(s));
            }
            if self.eof && self.buf.trim().is_empty() {
                return Ok(None);
            }
            while !self.eof && self.buf.len() < self.want {
                self.read_more()?;
            }
            let prefix = if self.delimiter != ";" { format!("DELIMITER {}\n", self.delimiter) } else { String::new() };
            let text = format!("{prefix}{}", self.buf);
            let pieces = split::split_sql(&text, self.dialect, self.batches);
            if self.eof {
                self.queue.extend(pieces.into_iter().map(|p| p.sql));
                self.buf.clear();
                continue;
            }
            if pieces.len() <= 1 {
                // one statement longer than what was read: read more
                self.want = self.want.saturating_mul(2);
                continue;
            }
            let last = pieces.last().map(|p| p.start).unwrap_or(text.len());
            if self.dialect == "mysql" {
                for line in text[..last].lines() {
                    if let Some(m) = delim_re().captures(line) {
                        self.delimiter = m[1].to_string();
                    }
                }
            }
            let n = pieces.len();
            self.queue.extend(pieces.into_iter().take(n - 1).map(|p| p.sql));
            self.buf = text[last..].to_string();
            self.want = PIECE.max(self.buf.len() * 2);
        }
    }
}

/// The `-- nx:object {...}` markers at the start of a statement, and the statement without its leading comments.
pub fn markers(sql: &str) -> (Vec<J>, &str) {
    let mut out = Vec::new();
    let mut rest = sql;
    loop {
        let t = rest.trim_start();
        if let Some(line_rest) = t.strip_prefix("--") {
            let end = line_rest.find('\n').map(|i| i + 1).unwrap_or(line_rest.len());
            let line = line_rest[..end].trim();
            if let Some(m) = line.strip_prefix("nx:object ") {
                if let Ok(v) = serde_json::from_str::<J>(m) {
                    out.push(v);
                }
            }
            rest = &line_rest[end..];
            continue;
        }
        if let Some(body) = t.strip_prefix("/*") {
            match body.find("*/") {
                Some(e) => {
                    rest = &body[e + 2..];
                    continue;
                }
                None => return (out, t),
            }
        }
        return (out, t);
    }
}

/// What a restore runs.
#[derive(Debug, Clone, Default)]
pub struct RunOpts {
    pub continue_on_error: bool,
    pub transaction: bool,
    /// table keys to restore; None: everything
    pub tables: Option<HashSet<String>>,
    /// with a table choice: also views, routines, materialized view refreshes
    pub other_objects: bool,
    /// the script goes into another database than the one it came from: USE / CREATE DATABASE are skipped
    pub elsewhere: bool,
}

/// Counts and the state between the parts of a backup.
#[derive(Debug, Default)]
pub struct RunState {
    pub ok: u64,
    pub failed: u64,
    pub skipped: u64,
    pub errors: Vec<String>,
    pub tx_open: bool,
    current: Option<J>,
    last_label: String,
    native: bool,
}

fn first_word(sql: &str) -> String {
    sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("").to_ascii_uppercase()
}

/// Statements a restore that runs its own transaction leaves out.
fn transaction_control(body: &str) -> bool {
    let b = body.trim().trim_end_matches(';').trim().to_ascii_uppercase();
    matches!(b.as_str(), "BEGIN" | "BEGIN TRANSACTION" | "BEGIN WORK" | "START TRANSACTION" | "COMMIT" | "COMMIT TRANSACTION" | "COMMIT WORK" | "END" | "END TRANSACTION" | "ROLLBACK")
}

fn wanted(m: &J, o: &RunOpts) -> Result<(), String> {
    let Some(sel) = &o.tables else { return Ok(()) };
    let ty = m["type"].as_str().unwrap_or("");
    let name = m["name"].as_str().unwrap_or("");
    let table = m["table"].as_str().unwrap_or(name);
    match ty {
        "setup" | "schema" | "extension" | "type" | "sequence" => Ok(()),
        "table" | "data" => if sel.contains(name) { Ok(()) } else { Err(String::new()) },
        "setval" | "owned" | "trigger" => if sel.contains(table) { Ok(()) } else { Err(String::new()) },
        "fk" => {
            if !sel.contains(table) {
                return Err(String::new());
            }
            match m["refs"].as_str() {
                Some(r) if !sel.contains(r) => Err(format!("Skipped the foreign key {name}: {r} is not restored.")),
                _ => Ok(()),
            }
        }
        _ => if o.other_objects { Ok(()) } else { Err(String::new()) },
    }
}

fn savepoint(kind: Kind, what: &str) -> String {
    match (kind.family(), what) {
        (Kind::Mssql, "set") => "SAVE TRANSACTION nx_sp".into(),
        (Kind::Mssql, "undo") => "ROLLBACK TRANSACTION nx_sp".into(),
        (_, "set") => "SAVEPOINT nx_sp".into(),
        (_, "undo") => "ROLLBACK TO SAVEPOINT nx_sp".into(),
        _ => "RELEASE SAVEPOINT nx_sp".into(),
    }
}

fn begin_sql(kind: Kind) -> &'static str {
    match kind.family() {
        Kind::Mssql => "BEGIN TRANSACTION",
        Kind::Mysql => "START TRANSACTION",
        _ => "BEGIN",
    }
}

/// Runs one script (a part of a backup) on `c`.
pub fn run_script(c: &Client, kind: Kind, r: &mut dyn Read, o: &RunOpts, st: &mut RunState, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let mut stmts = Statements::new(r, kind);
    let mut since_log = std::time::Instant::now();
    let mut told_tx = false;
    while let Some(sql) = stmts.next_statement()? {
        if cancel.load(Ordering::SeqCst) {
            return Err(SqlError::new(499, "Cancelled."));
        }
        let (marks, body) = markers(&sql);
        if let Some(m) = marks.into_iter().last() {
            st.native = true;
            st.current = Some(m);
        }
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        if body.starts_with('\\') {
            st.skipped += 1;
            log(&format!("Skipped the psql command {}\n", body.lines().next().unwrap_or("")));
            continue;
        }
        let word = first_word(body);
        if word == "COPY" && body.to_ascii_uppercase().contains("FROM STDIN") {
            return Err(SqlError::bad("The script loads rows with COPY ... FROM stdin (pg_dump's plain format): restore it with psql (the pg_dump / psql tools), not the built-in engine."));
        }
        if o.elsewhere && (word == "USE" || (word == "CREATE" && body.to_ascii_uppercase().split_whitespace().nth(1) == Some("DATABASE"))) {
            st.skipped += 1;
            log(&format!("Skipped (the restore goes into the chosen database): {}\n", kit_line(body)));
            continue;
        }
        let setup = st.current.as_ref().is_some_and(|m| m["type"] == "setup");
        if let Some(m) = &st.current {
            if let Err(why) = wanted(m, o) {
                st.skipped += 1;
                if !why.is_empty() && st.last_label != why {
                    log(&format!("{why}\n"));
                    st.last_label = why;
                }
                continue;
            }
            let label = match (m["type"].as_str().unwrap_or(""), m["name"].as_str().unwrap_or("")) {
                ("setup", _) | ("setval", _) | ("owned", _) => String::new(),
                ("data", n) => format!("Rows of {n}"),
                (t, n) => format!("{t} {n}"),
            };
            if !label.is_empty() && label != st.last_label {
                log(&format!("{label}\n"));
                st.last_label = label;
            }
        } else if o.tables.is_some() {
            return Err(SqlError::bad("Only a backup made by the built-in engine can be restored table by table (this script has no table markers)."));
        }
        if o.transaction {
            if transaction_control(body) {
                st.skipped += 1;
                if !told_tx {
                    log("Skipped the script's own BEGIN / COMMIT: the restore runs in one transaction.\n");
                    told_tx = true;
                }
                continue;
            }
            if !st.tx_open && !setup {
                c.exec(begin_sql(kind), &[])?;
                st.tx_open = true;
                log("Transaction started.\n");
            }
        }
        let guard = o.transaction && st.tx_open && o.continue_on_error;
        if guard {
            c.exec(&savepoint(kind, "set"), &[])?;
        }
        match c.exec(body, &[]) {
            Ok(_) => {
                st.ok += 1;
                if guard && kind.family() != Kind::Mssql {
                    c.exec(&savepoint(kind, "release"), &[])?;
                }
            }
            Err(e) => {
                st.failed += 1;
                let what = format!("Statement failed: {}\n  {}", e.message, kit_line(body));
                log(&format!("{what}\n"));
                if st.errors.len() < 50 {
                    st.errors.push(what);
                }
                if !o.continue_on_error {
                    return Err(SqlError::bad(format!("Stopped at the first error: {}", e.message)));
                }
                if guard {
                    c.exec(&savepoint(kind, "undo"), &[])?;
                }
            }
        }
        if since_log.elapsed().as_secs() >= 3 {
            log(&format!("{} statements run{}\n", st.ok, if st.failed > 0 { format!(", {} failed", st.failed) } else { String::new() }));
            since_log = std::time::Instant::now();
        }
    }
    Ok(())
}

/// Commits (or rolls back) the restore's transaction.
pub fn finish(c: &Client, kind: Kind, st: &mut RunState, ok: bool, log: &mut dyn FnMut(&str)) -> Res<()> {
    if !st.tx_open {
        return Ok(());
    }
    st.tx_open = false;
    if ok {
        c.exec(if kind.family() == Kind::Mssql { "COMMIT TRANSACTION" } else { "COMMIT" }, &[])?;
        log("Committed.\n");
    } else {
        let _ = c.exec(if kind.family() == Kind::Mssql { "ROLLBACK TRANSACTION" } else { "ROLLBACK" }, &[]);
        log("Rolled back: nothing of this restore was kept.\n");
    }
    Ok(())
}

fn kit_line(s: &str) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 300 {
        format!("{}…", flat.chars().take(300).collect::<String>())
    } else {
        flat
    }
}

// ---------- preview ----------

/// What a backup holds, as far as its text tells.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// written by the built-in engine (it has markers)
    pub native: bool,
    /// the nx:dump header
    pub header: J,
    /// a native dump that reached its end marker
    pub complete: bool,
    /// table key and rows (when known)
    pub tables: Vec<(String, Option<u64>)>,
    /// (type, name) of the other objects
    pub objects: Vec<(String, String)>,
    /// who wrote it: native | pg_dump | mysqldump | pg_dump custom | unknown
    pub source: String,
    /// pg_dump plain with COPY blocks
    pub copy_blocks: bool,
    pub statements: u64,
    pub notes: Vec<String>,
    /// holds bytes that are not UTF-8 text (binary values written raw, or another encoding such as latin1)
    pub not_utf8: bool,
}

/// Reads a script (one part of a backup) line by line and adds what it finds to the preview.
pub fn scan(r: &mut dyn Read, pv: &mut Preview) -> Res<()> {
    static CT: OnceLock<Regex> = OnceLock::new();
    static INS: OnceLock<Regex> = OnceLock::new();
    let ct = CT.get_or_init(|| Regex::new(r#"(?i)^\s*CREATE\s+(?:UNLOGGED\s+|TEMP(?:ORARY)?\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?((?:[`"\[]?[^\s(`"\]]+[`"\]]?\.)?[`"\[]?[^\s(`"\]]+[`"\]]?)"#).expect("regex"));
    let ins = INS.get_or_init(|| Regex::new(r#"(?i)^\s*(?:INSERT\s+INTO|COPY)\s+((?:[`"\[]?[^\s(`"\]]+[`"\]]?\.)?[`"\[]?[^\s(`"\]]+[`"\]]?)"#).expect("regex"));
    let unq = |s: &str| s.replace(['`', '"', '[', ']'], "");
    let mut br = BufReader::with_capacity(256 * 1024, r);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = br.read_until(b'\n', &mut line).map_err(|e| SqlError::bad(format!("Cannot read the backup: {e}")))?;
        if n == 0 {
            break;
        }
        if !pv.not_utf8 && std::str::from_utf8(&line).is_err() {
            pv.not_utf8 = true;
        }
        // INSERT rows can be long: only the start of a line matters
        let text = String::from_utf8_lossy(&line[..line.len().min(4096)]);
        let t = text.trim_end();
        if let Some(rest) = t.strip_prefix("-- nx:") {
            pv.native = true;
            pv.source = "native".into();
            let (tag, json_text) = rest.split_once(' ').unwrap_or((rest, ""));
            let v: J = serde_json::from_str(json_text).unwrap_or(J::Null);
            match tag {
                "dump" => pv.header = v,
                "object" => {
                    let ty = v["type"].as_str().unwrap_or("").to_string();
                    let name = v["name"].as_str().unwrap_or("").to_string();
                    match ty.as_str() {
                        "table" => {
                            if !pv.tables.iter().any(|(k, _)| *k == name) {
                                pv.tables.push((name, None));
                            }
                        }
                        "view" | "routine" | "trigger" | "sequence" | "type" | "schema" | "extension" => pv.objects.push((ty, name)),
                        _ => {}
                    }
                }
                "rows" => {
                    let name = v["name"].as_str().unwrap_or("").to_string();
                    let rows = v["rows"].as_u64();
                    match pv.tables.iter_mut().find(|(k, _)| *k == name) {
                        Some(t) => t.1 = rows,
                        None => pv.tables.push((name, rows)),
                    }
                }
                "end" => {
                    pv.complete = true;
                    for t in v["tables"].as_array().cloned().unwrap_or_default() {
                        let name = t["name"].as_str().unwrap_or("").to_string();
                        let rows = t["rows"].as_u64();
                        match pv.tables.iter_mut().find(|(k, _)| *k == name) {
                            Some(x) => x.1 = x.1.or(rows),
                            None => pv.tables.push((name, rows)),
                        }
                    }
                    for n in v["notes"].as_array().cloned().unwrap_or_default() {
                        if let Some(s) = n.as_str() {
                            pv.notes.push(s.to_string());
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if pv.native {
            continue;
        }
        if pv.source.is_empty() || pv.source == "unknown" {
            if t.contains("PostgreSQL database dump") {
                pv.source = "pg_dump".into();
            } else if t.contains("MySQL dump") || t.contains("MariaDB dump") {
                pv.source = "mysqldump".into();
            }
        }
        if let Some(m) = ct.captures(t) {
            let name = unq(&m[1]);
            if !pv.tables.iter().any(|(k, _)| *k == name) {
                pv.tables.push((name, None));
            }
        } else if let Some(m) = ins.captures(t) {
            pv.statements += 1;
            if t.trim_start().to_ascii_uppercase().starts_with("COPY") && t.to_ascii_uppercase().contains("FROM STDIN") {
                pv.copy_blocks = true;
            }
            let name = unq(&m[1]);
            if !pv.tables.iter().any(|(k, _)| *k == name) {
                pv.tables.push((name, None));
            }
        }
    }
    if pv.source.is_empty() {
        pv.source = "unknown".into();
    }
    Ok(())
}

/// The preview as text lines for the screen.
pub fn describe(pv: &Preview) -> String {
    let mut out = Vec::new();
    match pv.source.as_str() {
        "native" => {
            let h = &pv.header;
            out.push(format!(
                "Built-in dump of {} {} ({}), made {}",
                Kind::parse(h["kind"].as_str().unwrap_or("")).map(|k| k.label()).unwrap_or("?"),
                h["db"].as_str().filter(|d| !d.is_empty()).map(|d| format!("database {d}")).unwrap_or_default(),
                match h["content"].as_str().unwrap_or("") { "schema" => "structure only", "data" => "rows only", _ => "structure and rows" },
                h["created"].as_str().unwrap_or("?")
            ));
            if !pv.complete {
                out.push("WARNING: the dump has no end marker: it is incomplete (cut off, or still being written).".into());
            }
        }
        "pg_dump" => out.push("Plain SQL script written by pg_dump.".into()),
        "mysqldump" => out.push("SQL script written by mysqldump / mariadb-dump.".into()),
        "pg_dump custom" => out.push("pg_dump custom-format archive (restored with pg_restore).".into()),
        _ => out.push("SQL script.".into()),
    }
    let rows: u64 = pv.tables.iter().filter_map(|(_, r)| *r).sum();
    out.push(format!("{} table(s){}", pv.tables.len(), if pv.native { format!(", {rows} row(s)") } else if pv.statements > 0 { format!(", {} INSERT / COPY statement(s)", pv.statements) } else { String::new() }));
    let mut counts: Vec<(String, usize)> = Vec::new();
    for (t, _) in &pv.objects {
        match counts.iter_mut().find(|(k, _)| k == t) {
            Some(c) => c.1 += 1,
            None => counts.push((t.clone(), 1)),
        }
    }
    if !counts.is_empty() {
        out.push(counts.iter().map(|(k, n)| format!("{n} {k}(s)")).collect::<Vec<_>>().join(", "));
    }
    if pv.copy_blocks {
        out.push("It loads rows with COPY FROM stdin: restore it with psql.".into());
    }
    for n in &pv.notes {
        out.push(format!("Note: {n}"));
    }
    out.join("\n")
}

/// The preview as JSON (tasks, logs).
pub fn preview_json(pv: &Preview) -> J {
    json!({ "native": pv.native, "complete": pv.complete, "source": pv.source, "tables": pv.tables.iter().map(|(k, r)| json!({"name": k, "rows": r})).collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, kind: Kind, piece: usize) -> Vec<String> {
        let mut r: &[u8] = text.as_bytes();
        let mut s = Statements::new(&mut r, kind);
        s.want = piece;
        s.chunk = piece.min(4096);
        let mut out = Vec::new();
        while let Some(x) = s.next_statement().unwrap() {
            out.push(x);
        }
        out
    }

    #[test]
    fn sql_backup_streaming_split_matches_whole() {
        let mut text = String::from("-- nx:object {\"type\":\"setup\",\"name\":\"setup\"}\nSET NAMES utf8mb4;\n");
        for i in 0..300 {
            text.push_str(&format!("-- nx:object {{\"type\":\"data\",\"name\":\"t\"}}\nINSERT INTO t VALUES ({i}, 'a;b''c', 'liné\nbreak; here');\n"));
        }
        text.push_str("DELIMITER ;;\n-- nx:object {\"type\":\"trigger\",\"name\":\"tr\"}\nCREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW BEGIN SET NEW.a = 1; END;;\nDELIMITER ;\nINSERT INTO t VALUES (1);\n");
        let whole: Vec<String> = split::split_sql(&text, "mysql", false).into_iter().map(|p| p.sql).collect();
        for piece in [64, 200, 1000, 1 << 20] {
            assert_eq!(all(&text, Kind::Mysql, piece), whole, "piece {piece}");
        }
        assert_eq!(whole.len(), 303);
        let pg = "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql;\nSELECT 1;\nSELECT 'x;y';\n";
        assert_eq!(all(pg, Kind::Postgres, 16), vec!["CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql", "SELECT 1", "SELECT 'x;y'"]);
        let ms = "CREATE PROCEDURE p AS BEGIN SELECT 1; SELECT 2; END\nGO\nINSERT INTO t VALUES (1)\nGO\n";
        assert_eq!(all(ms, Kind::Mssql, 10), vec!["CREATE PROCEDURE p AS BEGIN SELECT 1; SELECT 2; END", "INSERT INTO t VALUES (1)"]);
    }

    #[test]
    fn sql_backup_markers_and_selection() {
        let (m, body) = markers("-- nx:object {\"type\":\"fk\",\"name\":\"a.fk\",\"table\":\"a\",\"refs\":\"b\"}\n-- other\nALTER TABLE a ADD x");
        assert_eq!(m.len(), 1);
        assert_eq!(body, "ALTER TABLE a ADD x");
        let mut o = RunOpts { tables: Some(["a".to_string()].into_iter().collect()), ..Default::default() };
        assert!(wanted(&m[0], &o).unwrap_err().contains("b is not restored"));
        o.tables.as_mut().unwrap().insert("b".into());
        assert!(wanted(&m[0], &o).is_ok());
        assert!(wanted(&json!({"type": "view", "name": "v"}), &o).is_err());
        o.other_objects = true;
        assert!(wanted(&json!({"type": "view", "name": "v"}), &o).is_ok());
        assert!(wanted(&json!({"type": "data", "name": "c"}), &o).is_err());
        assert!(wanted(&json!({"type": "setup", "name": "setup"}), &o).is_ok());
        assert!(transaction_control("BEGIN TRANSACTION"));
        assert!(!transaction_control("BEGIN; SELECT 1"));
    }

    #[test]
    fn sql_backup_preview_scan() {
        let text = "-- nx:dump {\"kind\":\"sqlite\",\"content\":\"both\"}\n-- nx:object {\"type\":\"table\",\"name\":\"a\"}\nCREATE TABLE a (x);\n-- nx:object {\"type\":\"view\",\"name\":\"v\"}\nCREATE VIEW v AS SELECT 1;\n-- nx:rows {\"name\":\"a\",\"rows\":3}\n-- nx:end {\"tables\":[{\"name\":\"a\",\"rows\":3}]}\n";
        let mut pv = Preview::default();
        scan(&mut text.as_bytes(), &mut pv).unwrap();
        assert!(pv.native && pv.complete);
        assert_eq!(pv.tables, vec![("a".to_string(), Some(3))]);
        assert_eq!(pv.objects, vec![("view".to_string(), "v".to_string())]);
        let pgd = "-- PostgreSQL database dump\nCREATE TABLE public.t (\n id int\n);\nCOPY public.t (id) FROM stdin;\n1\n\\.\n";
        let mut pv = Preview::default();
        scan(&mut pgd.as_bytes(), &mut pv).unwrap();
        assert_eq!(pv.source, "pg_dump");
        assert!(pv.copy_blocks);
        assert_eq!(pv.tables, vec![("public.t".to_string(), None)]);
        assert!(describe(&pv).contains("psql"));
    }
}
