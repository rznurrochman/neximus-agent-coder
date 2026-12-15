//! Natural language to SQL with an agent CLI that is installed (claude -p, codex exec, gemini -p), without any UI:
//! which agents are on PATH, a summary of the schema to send (tables, columns with types, primary and foreign keys;
//! capped, the tables named in the request first), the prompts, running the agent non-interactively with a timeout
//! and a stop flag, and reading the SQL out of its answer. The SQL is never run here: the editor shows it.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{ErModel, Kind};
use std::collections::HashSet;
use std::io::Read;
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The agents, how each runs a prompt without asking anything back.
pub const AGENTS: [(&str, &[&str]); 3] = [("claude", &["-p"]), ("codex", &["exec"]), ("gemini", &["-p"])];

/// Test runs set this to a program that stands in for the agents (it gets the prompt as its last argument), so
/// that no real agent is started.
pub const TEST_ENV: &str = "NEXIMUS_SQL_AI_CMD";

/// The size of the schema summary, in characters.
pub const SUMMARY_CAP: usize = 12_000;

/// Is `name` an executable file in one of the folders of `path` (a PATH value)?
pub fn on_path(path: &str, name: &str) -> bool {
    let candidates: Vec<std::path::PathBuf> = std::env::split_paths(path).map(|d| d.join(name)).collect();
    crate::os::first_file(&candidates, true).is_some()
}

/// The agents found on `path`, in the order of AGENTS.
pub fn available_in(path: &str) -> Vec<String> {
    AGENTS.iter().filter(|(n, _)| on_path(path, n)).map(|(n, _)| n.to_string()).collect()
}

/// The agents the user can pick (the stand-in of TEST_ENV alone when it is set).
pub fn available() -> Vec<String> {
    if std::env::var_os(TEST_ENV).is_some() {
        return vec!["test".to_string()];
    }
    available_in(&std::env::var("PATH").unwrap_or_default())
}

/// The program and the arguments that run `prompt` with `agent`.
pub fn command(agent: &str, prompt: &str) -> Option<(String, Vec<String>)> {
    if let Some(p) = std::env::var_os(TEST_ENV) {
        return Some((p.to_string_lossy().into_owned(), vec![prompt.to_string()]));
    }
    let (name, args) = AGENTS.iter().find(|(n, _)| *n == agent)?;
    let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    a.push(prompt.to_string());
    Some((name.to_string(), a))
}

// ---------- the schema summary ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColSum {
    pub name: String,
    pub type_: String,
    pub pk: bool,
    /// "customers.id"
    pub fk: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableSum {
    pub schema: String,
    pub name: String,
    pub columns: Vec<ColSum>,
}

/// The tables of an ER model (types, keys, relations) in a schema.
pub fn from_er(schema: &str, er: &ErModel) -> Vec<TableSum> {
    er.tables
        .iter()
        .map(|t| TableSum {
            schema: schema.to_string(),
            name: t.name.clone(),
            columns: t
                .columns
                .iter()
                .map(|c| {
                    let fk = er.relations.iter().find(|r| r.from == t.name && r.columns.iter().any(|x| x == &c.name)).and_then(|r| {
                        let i = r.columns.iter().position(|x| x == &c.name)?;
                        Some(format!("{}.{}", r.to, r.ref_columns.get(i).cloned().unwrap_or_default()))
                    });
                    ColSum { name: c.name.clone(), type_: c.type_.clone(), pk: c.pk, fk }
                })
                .collect(),
        })
        .collect()
}

/// Lower-case words of a text (letters, digits, _).
fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect()
}

/// Does the request name this table (as written, or as "order" for "orders", "categories" for "category")?
pub fn named(table: &str, words: &HashSet<String>) -> bool {
    let t = table.to_lowercase();
    let singular = t.strip_suffix("ies").map(|s| format!("{s}y")).or_else(|| t.strip_suffix('s').map(String::from)).unwrap_or_else(|| t.clone());
    words.contains(&t) || words.contains(&singular) || words.contains(&format!("{t}s")) || t.split('_').filter(|p| p.len() > 3).any(|p| words.contains(p) || words.contains(&format!("{p}s")))
}

fn table_line(kind: Kind, t: &TableSum) -> String {
    let name = if t.schema.is_empty() { t.name.clone() } else { format!("{}.{}", t.schema, t.name) };
    let cols: Vec<String> = t
        .columns
        .iter()
        .map(|c| {
            let mut s = c.name.clone();
            if !c.type_.is_empty() {
                s.push(' ');
                s.push_str(&c.type_);
            }
            if c.pk {
                s.push_str(" PK");
            }
            if let Some(f) = &c.fk {
                s.push_str(&format!(" -> {f}"));
            }
            s
        })
        .collect();
    let _ = kind;
    format!("{name}({})", cols.join(", "))
}

/// The schema as lines `table(col type PK, col type -> other.id, ...)`, the tables named in `request` first, at
/// most `cap` characters; the tables that do not fit are listed by name as long as there is room.
pub fn summary(kind: Kind, tables: &[TableSum], request: &str, cap: usize) -> String {
    let w = words(request);
    let mut order: Vec<&TableSum> = tables.iter().collect();
    order.sort_by_key(|t| (!named(&t.name, &w), t.schema.clone(), t.name.to_lowercase()));
    let mut out = String::new();
    let mut left: Vec<String> = Vec::new();
    for t in order {
        let line = table_line(kind, t);
        if left.is_empty() && out.len() + line.len() + 1 <= cap {
            out.push_str(&line);
            out.push('\n');
        } else {
            left.push(if t.schema.is_empty() { t.name.clone() } else { format!("{}.{}", t.schema, t.name) });
        }
    }
    if !left.is_empty() {
        let mut more = format!("-- {} more tables:", left.len());
        for n in &left {
            if out.len() + more.len() + n.len() + 2 > cap + 2000 {
                more.push_str(" ...");
                break;
            }
            more.push(' ');
            more.push_str(n);
        }
        out.push_str(&more);
        out.push('\n');
    }
    out
}

// ---------- prompts ----------

fn engine(kind: Kind, version: &str) -> String {
    if version.is_empty() {
        kind.label().to_string()
    } else {
        format!("{} {version}", kind.label())
    }
}

/// Asks for one query that does what the user wrote.
pub fn prompt_sql(kind: Kind, version: &str, db: &str, schema: &str, request: &str) -> String {
    format!(
        "You write SQL for {} (database \"{db}\"). The schema (table(column type, PK = primary key, -> = foreign key)):\n{schema}\nWrite one SQL query for this request: {request}\n\nUse only tables and columns of the schema and the SQL dialect of {}. Answer with the SQL in one ```sql block and nothing else. Do not run anything.",
        engine(kind, version),
        kind.label()
    )
}

/// Asks what a query does.
pub fn prompt_explain(kind: Kind, version: &str, schema: &str, sql: &str) -> String {
    format!("Explain in plain English, briefly, what this {} query does and what it returns. Point out anything that could be wrong or slow. The schema:\n{schema}\nThe query:\n```sql\n{sql}\n```\nDo not run anything.", engine(kind, version))
}

/// Asks for a faster version of a query.
pub fn prompt_optimize(kind: Kind, version: &str, schema: &str, sql: &str) -> String {
    format!("Suggest a faster version of this {} query that returns the same result, and the indexes that would help (as CREATE INDEX statements, commented out). Explain the changes in a few short SQL comments. The schema:\n{schema}\nThe query:\n```sql\n{sql}\n```\nAnswer with the SQL in one ```sql block. Do not run anything.", engine(kind, version))
}

// ---------- the answer ----------

/// Removes terminal colour codes.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The SQL of an answer: its ```sql blocks (joined), else its first ``` block, else the whole text.
pub fn extract_sql(answer: &str) -> String {
    let text = strip_ansi(answer).replace("\r\n", "\n");
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let t = l.trim_start();
        if let Some(lang) = t.strip_prefix("```") {
            let lang = lang.trim().to_lowercase();
            let mut body = Vec::new();
            for b in lines.by_ref() {
                if b.trim_start().starts_with("```") {
                    break;
                }
                body.push(b);
            }
            blocks.push((lang, body.join("\n")));
        }
    }
    let sql: Vec<&str> = blocks.iter().filter(|(l, _)| matches!(l.as_str(), "sql" | "postgresql" | "postgres" | "mysql" | "sqlite" | "tsql" | "duckdb" | "clickhouse" | "plsql")).map(|(_, b)| b.trim()).filter(|b| !b.is_empty()).collect();
    if !sql.is_empty() {
        return sql.join("\n\n");
    }
    if let Some((_, b)) = blocks.iter().find(|(_, b)| !b.trim().is_empty()) {
        return b.trim().to_string();
    }
    text.trim().to_string()
}

// ---------- running an agent ----------

/// Runs a program without input, gives back what it printed; stops it when `stop` is set or after `timeout`.
pub fn run(program: &str, args: &[String], timeout: Duration, stop: Arc<AtomicBool>) -> Result<String, String> {
    run_in(program, args, None, timeout, stop)
}

/// `run` in a folder (an agent that reads a project).
pub fn run_in(program: &str, args: &[String], cwd: Option<&std::path::Path>, timeout: Duration, stop: Arc<AtomicBool>) -> Result<String, String> {
    let mut cmd = Command::new(program);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{program} could not be started: {e}"))?;
    let mut out = child.stdout.take().ok_or("no output")?;
    let mut err = child.stderr.take().ok_or("no output")?;
    let t_out = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let t_err = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e.to_string()),
        }
        if stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            break Err("Stopped.".to_string());
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break Err(format!("{program} did not answer within {} s and was stopped.", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    let status = status?;
    if !status.success() {
        let why = strip_ansi(stderr.trim());
        let why = if why.is_empty() { strip_ansi(stdout.trim()) } else { why };
        let why: String = why.chars().rev().take(800).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("{program} failed ({status}){}", if why.is_empty() { String::new() } else { format!(": {why}") }));
    }
    let answer = strip_ansi(&stdout);
    if answer.trim().is_empty() {
        return Err(format!("{program} gave no answer."));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::sql::sqlcore::{ErCol, ErRel, ErTable};

    fn model() -> ErModel {
        let col = |n: &str, t: &str, pk: bool| ErCol { name: n.into(), type_: t.into(), pk, nullable: !pk, fk: false };
        ErModel {
            tables: vec![
                ErTable { name: "orders".into(), columns: vec![col("id", "int", true), col("customer_id", "int", false), col("total", "numeric(10,2)", false)] },
                ErTable { name: "customers".into(), columns: vec![col("id", "int", true), col("name", "text", false)] },
                ErTable { name: "categories".into(), columns: vec![col("id", "int", true)] },
            ],
            relations: vec![ErRel { name: "fk".into(), from: "orders".into(), columns: vec!["customer_id".into()], to: "customers".into(), ref_columns: vec!["id".into()] }],
        }
    }

    #[test]
    fn sql_nl_summary() {
        let t = from_er("", &model());
        assert_eq!(t[0].columns[1].fk.as_deref(), Some("customers.id"));
        let s = summary(Kind::Postgres, &t, "total per customer", 10_000);
        // the named table first
        assert!(s.starts_with("customers(id int PK, name text)\n"), "{s}");
        assert!(s.contains("orders(id int PK, customer_id int -> customers.id, total numeric(10,2))"));
        // capped: the rest by name
        let s = summary(Kind::Postgres, &t, "a category", 40);
        assert!(s.starts_with("categories(id int PK)\n"), "{s}");
        assert!(s.contains("-- 2 more tables: customers orders"), "{s}");
        assert!(named("order_items", &words("list the items")));
        assert!(!named("orders", &words("list the customers")));
    }

    #[test]
    fn sql_nl_extract() {
        assert_eq!(extract_sql("Here you go:\n```sql\nSELECT 1;\n```\nThat's it."), "SELECT 1;");
        assert_eq!(extract_sql("```sql\nSELECT 1;\n```\nand\n```SQL\nSELECT 2;\n```"), "SELECT 1;\n\nSELECT 2;");
        assert_eq!(extract_sql("```\nSELECT 3\n```"), "SELECT 3");
        assert_eq!(extract_sql("  SELECT 4  \n"), "SELECT 4");
        assert_eq!(extract_sql("\u{1b}[1mSELECT 5\u{1b}[0m"), "SELECT 5");
    }

    #[test]
    fn sql_nl_commands_and_prompts() {
        // the agents found on a PATH (a folder with a fake `gemini`)
        let dir = std::env::temp_dir().join(format!("nx-sql-nl-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        let f = dir.join("gemini");
        crate::os::fs::write(&f, "#!/bin/sh\necho hi\n").unwrap();
        use crate::os::posix::fs::PermissionsExt;
        crate::os::fs::set_permissions(&f, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
        crate::os::fs::write(dir.join("claude"), "not executable").unwrap();
        assert_eq!(available_in(dir.to_str().unwrap()), vec!["gemini".to_string()]);
        let p = prompt_sql(Kind::Mysql, "8.0", "shop", "orders(id int PK)\n", "count the orders");
        assert!(p.contains("MySQL / MariaDB 8.0") && p.contains("count the orders") && p.contains("```sql"));
        assert!(prompt_explain(Kind::Sqlite, "", "", "SELECT 1").contains("SELECT 1"));
        assert!(prompt_optimize(Kind::Postgres, "18", "", "SELECT 1").contains("CREATE INDEX"));
        // running: the answer, a failure, the timeout and the stop flag (with sh, never an agent)
        let sh = |script: &str| vec!["-c".to_string(), script.to_string()];
        let never = Arc::new(AtomicBool::new(false));
        assert_eq!(run("sh", &sh("echo '```sql'; echo 'SELECT 1;'; echo '```'"), Duration::from_secs(5), never.clone()).map(|a| extract_sql(&a)), Ok("SELECT 1;".to_string()));
        assert!(run("sh", &sh("echo nope >&2; exit 3"), Duration::from_secs(5), never.clone()).unwrap_err().contains("nope"));
        assert!(run("sh", &sh("sleep 5"), Duration::from_millis(300), never.clone()).unwrap_err().contains("did not answer"));
        let stop = Arc::new(AtomicBool::new(true));
        assert_eq!(run("sh", &sh("sleep 5"), Duration::from_secs(5), stop), Err("Stopped.".to_string()));
        // in a folder
        let here = run_in("sh", &sh("pwd"), Some(&dir), Duration::from_secs(5), never.clone()).unwrap();
        assert_eq!(std::path::Path::new(here.trim()).canonicalize().unwrap(), dir.canonicalize().unwrap());
        // stdin is closed: a program that reads it ends at once
        assert_eq!(run("sh", &sh("cat; echo done"), Duration::from_secs(5), never).map(|s| s.trim().to_string()), Ok("done".to_string()));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
