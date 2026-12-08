//! SQL text helpers (legacy/server/sql/shared/split.js): splitting a script into statements and telling what a
//! statement does. Offsets are byte offsets into the text (every character the splitter looks at is ASCII).
use regex::Regex;
use std::sync::OnceLock;

/// One statement of a script: its text (trimmed, without the delimiter) and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub sql: String,
    pub start: usize,
    pub end: usize,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("regex"))
}

fn block_object() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^\s*create\s+(?:or\s+(?:replace|alter)\s+)?(?:definer\s*=\s*\S+\s+)?(?:temp(?:orary)?\s+)?(trigger|procedure|function|event|package)\b")
}

/// `text[a..b]`, with both ends moved to character boundaries.
fn slice(text: &str, a: usize, b: usize) -> &str {
    let n = text.len();
    let mut a = a.min(n);
    let mut b = b.min(n);
    while a < n && !text.is_char_boundary(a) {
        a += 1;
    }
    while b > a && !text.is_char_boundary(b) {
        b -= 1;
    }
    if b < a {
        b = a;
    }
    &text[a..b]
}

fn is_word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

/// Splits `text` into statements. Understands quotes ('..', "..", `..`, [..] for SQL Server and SQLite), comments,
/// PostgreSQL $tag$ bodies, MySQL's DELIMITER command, SQL Server's GO lines, and BEGIN ... END bodies of triggers
/// and routines (their inner ";" don't split). batches: only split at GO (SQL Server scripts), so variables declared
/// in a batch stay visible in it.
pub fn split_sql(text: &str, dialect: &str, batches: bool) -> Vec<Piece> {
    static GO: OnceLock<Regex> = OnceLock::new();
    static DELIM: OnceLock<Regex> = OnceLock::new();
    let go_re = re(&GO, r"(?i)^[ \t]*go(?:[ \t]+\d+)?[ \t]*(?:--.*)?\r?$");
    let delim_re = re(&DELIM, r"(?i)^[ \t]*delimiter[ \t]+(\S+)[ \t]*\r?$");
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut delimiter = ";".to_string();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut block = false;
    let mut word = String::new();
    let mut saw_code = false;

    let push = |out: &mut Vec<Piece>, start: usize, end: usize| {
        let raw = slice(text, start, end);
        let lead = raw.len() - raw.trim_start().len();
        let sql = raw.trim();
        if !sql.is_empty() && !strip_comments(sql).trim().is_empty() {
            out.push(Piece { sql: sql.to_string(), start: start + lead, end: start + lead + sql.len() });
        }
    };
    let line_end = |at: usize| -> usize { b[at..].iter().position(|&c| c == b'\n').map(|p| at + p).unwrap_or(n) };

    while i < n {
        let ch = b[i];
        let next = if i + 1 < n { b[i + 1] } else { 0 };

        // whole-line commands
        if i == 0 || b[i - 1] == b'\n' {
            let rest = slice(text, i, line_end(i));
            if dialect == "mssql" && go_re.is_match(rest) {
                push(&mut out, start, i);
                i = line_end(i) + 1;
                start = i;
                depth = 0;
                block = false;
                saw_code = false;
                continue;
            }
            if dialect == "mysql" && !saw_code {
                if let Some(m) = delim_re.captures(rest) {
                    push(&mut out, start, i);
                    delimiter = m[1].to_string();
                    i = line_end(i) + 1;
                    start = i;
                    depth = 0;
                    block = false;
                    saw_code = false;
                    continue;
                }
            }
        }

        // comments
        if ch == b'-' && next == b'-' {
            i = line_end(i);
            continue;
        }
        if ch == b'#' && dialect == "mysql" {
            i = line_end(i);
            continue;
        }
        if ch == b'/' && next == b'*' {
            i = find(b, b"*/", i + 2).map(|e| e + 2).unwrap_or(n);
            continue;
        }

        // quoted text
        if ch == b'\'' || ch == b'"' || (ch == b'`' && dialect != "mssql" && dialect != "postgres") {
            saw_code = true;
            i = skip_quoted(b, i, ch, dialect == "mysql" && ch != b'`');
            word.clear();
            continue;
        }
        if ch == b'[' && (dialect == "mssql" || dialect == "sqlite") {
            saw_code = true;
            i = find(b, b"]", i + 1).map(|e| e + 1).unwrap_or(n);
            word.clear();
            continue;
        }
        if ch == b'$' && dialect == "postgres" {
            if let Some(tag) = dollar_tag(b, i) {
                saw_code = true;
                i = find(b, tag, i + tag.len()).map(|e| e + tag.len()).unwrap_or(n);
                word.clear();
                continue;
            }
        }

        // the delimiter
        if !batches && b[i..].starts_with(delimiter.as_bytes()) && (delimiter != ";" || depth == 0) {
            push(&mut out, start, i);
            i += delimiter.len();
            start = i;
            depth = 0;
            block = false;
            saw_code = false;
            word.clear();
            continue;
        }

        // words: BEGIN / CASE ... END inside a routine body
        if is_word_start(ch) {
            let from = i;
            // under DELIMITER $$ (or another delimiter that starts with $), END$$ is a word and the delimiter
            let dollar_delim = delimiter.starts_with('$');
            while i < n && is_word(b[i]) && !(dollar_delim && b[i] == b'$') {
                i += 1;
            }
            let prev = std::mem::take(&mut word);
            word = slice(text, from, i).to_ascii_lowercase();
            if !saw_code {
                saw_code = true;
                // T-SQL has BEGIN ... END blocks in plain statements too (IF ... BEGIN ... END)
                block = dialect == "mssql" || (dialect != "postgres" && block_object().is_match(slice(text, from, from + 200)));
            }
            if block && delimiter == ";" {
                if word == "begin" || word == "case" {
                    depth += 1;
                } else if word == "end" {
                    // "END IF", "END LOOP" ... close blocks that were never counted; a bare END closes BEGIN / CASE
                    match end_suffix(slice(text, i, i + 20)) {
                        Some((len, w)) => {
                            i += len;
                            if w == "case" {
                                depth = (depth - 1).max(0);
                            }
                        }
                        None => depth = (depth - 1).max(0),
                    }
                } else if prev == "begin" && matches!(word.as_str(), "transaction" | "tran" | "work" | "distributed") {
                    depth = (depth - 1).max(0); // BEGIN TRANSACTION opens no block
                }
            }
            continue;
        }
        if !ch.is_ascii_whitespace() {
            saw_code = true;
        }
        i += 1;
    }
    push(&mut out, start, n);
    out
}

/// "  if" / " loop" ... after END: (length matched, the word)
fn end_suffix(s: &str) -> Option<(usize, String)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"(?i)^\s*(if|loop|while|repeat|case)\b");
    r.captures(s).map(|c| (c[0].len(), c[1].to_ascii_lowercase()))
}

fn find(b: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > b.len() || needle.is_empty() {
        return None;
    }
    b[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// `$tag$` at i (PostgreSQL dollar quoting).
fn dollar_tag(b: &[u8], i: usize) -> Option<&[u8]> {
    let mut j = i + 1;
    while j < b.len() && j < i + 80 && (b[j].is_ascii_alphabetic() || b[j] == b'_') {
        j += 1;
    }
    (j < b.len() && b[j] == b'$').then(|| &b[i..=j])
}

fn skip_quoted(b: &[u8], at: usize, quote: u8, backslash: bool) -> usize {
    let n = b.len();
    let mut i = at + 1;
    while i < n {
        let ch = b[i];
        if backslash && ch == b'\\' {
            i += 2;
        } else if ch == quote {
            if i + 1 < n && b[i + 1] == quote {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    n
}

/// The statement at a cursor offset (the one the cursor is in, or the one right before it).
pub fn statement_at(text: &str, offset: usize, dialect: &str) -> Option<Piece> {
    let list = split_sql(text, dialect, false);
    let mut best: Option<Piece> = None;
    for s in list {
        if offset >= s.start && offset <= s.end {
            return Some(s);
        }
        if s.end <= offset {
            best = Some(s);
        } else if best.is_none() {
            return Some(s);
        }
    }
    best
}

/// The text without its comments (quoted text is kept as it is).
pub fn strip_comments(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let ch = b[i];
        if ch == b'-' && i + 1 < n && b[i + 1] == b'-' {
            i = b[i..].iter().position(|&c| c == b'\n').map(|p| i + p).unwrap_or(n);
        } else if ch == b'/' && i + 1 < n && b[i + 1] == b'*' {
            i = find(b, b"*/", i + 2).map(|e| e + 2).unwrap_or(n);
            out.push(b' ');
        } else if ch == b'\'' || ch == b'"' || ch == b'`' {
            let e = skip_quoted(b, i, ch, false);
            out.extend_from_slice(&b[i..e]);
            i = e;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The statement without comments, quoted text and dollar-quoted bodies: enough to look for keywords.
fn skeleton(sql: &str) -> String {
    let s = strip_comments(sql);
    let b = s.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let ch = b[i];
        match ch {
            b'\'' | b'"' => {
                i = skip_quoted(b, i, ch, false);
                out.extend_from_slice(&[ch, ch]);
            }
            b'`' => {
                i = find(b, b"`", i + 1).map(|e| e + 1).unwrap_or(n);
                out.extend_from_slice(b"``");
            }
            b'$' => match dollar_tag(b, i).and_then(|tag| find(b, tag, i + tag.len()).map(|e| e + tag.len())) {
                Some(e) => {
                    out.extend_from_slice(b"''");
                    i = e;
                }
                None => {
                    out.push(b'$');
                    i += 1;
                }
            },
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const READ_WORDS: &[&str] = &[
    "select", "show", "explain", "describe", "desc", "values", "table", "help", "use", "set", "pragma", "analyze", "fetch", "declare", "print", "begin", "start", "commit", "rollback", "end", "savepoint", "release", "reset", "listen", "unlisten", "checkpoint", "waitfor",
];

/// What a statement does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Class {
    /// the first word, lower case
    pub word: String,
    /// it changes data or structure
    pub write: bool,
    /// begin | commit | rollback
    pub tx: Option<&'static str>,
    /// why it deserves a confirmation (set for every destructive statement; the caller decides when to ask)
    pub danger: Option<String>,
    /// UPDATE / DELETE without WHERE
    pub no_where: bool,
    /// DROP DATABASE / SCHEMA
    pub drop_all: bool,
}

/// `word` appears in `text` as a whole word (\bword\b).
fn has_word(text: &str, word: &str) -> bool {
    let b = text.as_bytes();
    let w = word.as_bytes();
    let wordy = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut from = 0;
    while let Some(p) = find(b, w, from) {
        let before = p == 0 || !wordy(b[p - 1]);
        let after = p + w.len() >= b.len() || !wordy(b[p + w.len()]);
        if before && after {
            return true;
        }
        from = p + 1;
    }
    false
}

/// SELECT ... INTO new_table FROM ...: creates a table (SQL Server, PostgreSQL); INTO @variable or OUTFILE does not.
fn select_into_table(lower: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"\binto\s+(\S+)");
    let word_after = |t: &str, w: &str| t.strip_prefix(w).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
    let target_ok = r.captures_iter(lower).any(|c| {
        let target = &c[1];
        let first = target.as_bytes()[0];
        first != b'@' && !word_after(target, "outfile") && !word_after(target, "dumpfile") && (first.is_ascii_alphanumeric() || matches!(first, b'_' | b'"' | b'`' | b'[' | b'#'))
    });
    // and a FROM after the INTO
    target_ok && lower.find("into").is_some_and(|at| has_word(&lower[at..], "from"))
}

/// What a statement does: its word, whether it writes, transaction control, and what makes it dangerous.
pub fn classify(sql: &str) -> Class {
    static EXPLAIN: OnceLock<Regex> = OnceLock::new();
    static END: OnceLock<Regex> = OnceLock::new();
    static BEGIN: OnceLock<Regex> = OnceLock::new();
    static BEGIN_BODY: OnceLock<Regex> = OnceLock::new();
    static START: OnceLock<Regex> = OnceLock::new();
    static DROP: OnceLock<Regex> = OnceLock::new();
    let sk = skeleton(sql);
    let s = sk.trim().trim_start_matches(|c: char| c == '(' || c.is_whitespace());
    let word: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase();
    let lower = s.to_lowercase();
    let mut write = !READ_WORDS.contains(&word.as_str());
    match word.as_str() {
        "with" => write = ["insert", "update", "delete", "merge"].iter().any(|w| has_word(&lower, w)),
        "select" => write = select_into_table(&lower),
        "explain" => write = re(&EXPLAIN, r"^explain\s+(?:\([^)]*\banalyze\b[^)]*\)|analyze)\s+(insert|update|delete|merge)").is_match(&lower),
        "pragma" => write = lower.contains('='),
        "set" => write = false,
        _ => {}
    }
    let tx = if word == "commit" || (word == "end" && re(&END, r"^end\s*(transaction|work)?\s*$").is_match(&lower)) {
        Some("commit")
    } else if word == "rollback" && !has_word(&lower, "to") {
        Some("rollback")
    } else if (word == "begin" && re(&BEGIN, r"^begin\s*(transaction|tran|work|deferred|immediate|exclusive)?\b[^;]*$").is_match(&lower) && !re(&BEGIN_BODY, r"^begin\s+\S+[\s\S]*\bend\b").is_match(&lower))
        || re(&START, r"^start\s+transaction").is_match(&lower)
    {
        Some("begin")
    } else {
        None
    };
    let has_where = has_word(&lower, "where");
    let danger = match word.as_str() {
        "drop" => {
            let what = re(&DROP, r"^drop\s+(\w+)").captures(&lower).map(|c| c[1].to_uppercase()).unwrap_or_default();
            Some(format!("DROP {what}").trim().to_string())
        }
        "truncate" => Some("TRUNCATE".into()),
        "delete" => Some(if has_where { "DELETE".into() } else { "DELETE without WHERE".into() }),
        "update" => (!has_where).then(|| "UPDATE without WHERE".into()),
        "alter" => Some("ALTER".into()),
        _ => None,
    };
    let drop_all = word == "drop" && (lower.starts_with("drop") && {
        let rest = lower[4..].trim_start();
        rest.len() < lower.len() - 4 && (has_prefix_word(rest, "database") || has_prefix_word(rest, "schema"))
    });
    Class { no_where: (word == "delete" || word == "update") && !has_where, drop_all, word, write, tx, danger }
}

fn has_prefix_word(text: &str, word: &str) -> bool {
    text.strip_prefix(word).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// Does the statement return rows worth a LIMIT / paging?
pub fn is_query(sql: &str) -> bool {
    matches!(classify(sql).word.as_str(), "select" | "with" | "values" | "table" | "show")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sqls(text: &str, dialect: &str) -> Vec<String> {
        split_sql(text, dialect, false).into_iter().map(|p| p.sql).collect()
    }

    #[test]
    fn splits_simple_statements() {
        assert_eq!(sqls("select 1; select 2;\n\nselect 3", "mysql"), vec!["select 1", "select 2", "select 3"]);
        let p = split_sql("  select 1 ;  select 2", "postgres", false);
        assert_eq!(p[0], Piece { sql: "select 1".into(), start: 2, end: 10 });
        assert_eq!(p[1].start, 14);
    }

    #[test]
    fn quotes_and_comments_do_not_split() {
        assert_eq!(sqls("select ';' as a; -- x; y\nselect \"b;c\"", "postgres"), vec!["select ';' as a", "-- x; y\nselect \"b;c\""]);
        assert_eq!(sqls("select 'it''s; fine'; select 2", "sqlite"), vec!["select 'it''s; fine'", "select 2"]);
        assert_eq!(sqls("select 'a\\'; b'; select 2", "mysql"), vec!["select 'a\\'; b'", "select 2"]);
        assert_eq!(sqls("/* a; b */ select 1; # c;\nselect 2", "mysql"), vec!["/* a; b */ select 1", "# c;\nselect 2"]);
        assert_eq!(sqls("select `a;b` from t; select 2", "mysql").len(), 2);
        assert_eq!(sqls("select [x;y]; select 2", "sqlite"), vec!["select [x;y]", "select 2"]);
        // a statement made only of comments is not a statement
        assert_eq!(sqls("select 1; -- the end", "mysql"), vec!["select 1"]);
    }

    #[test]
    fn postgres_dollar_bodies() {
        let text = "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql; SELECT f();";
        assert_eq!(sqls(text, "postgres"), vec!["CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql", "SELECT f()"]);
        assert_eq!(sqls("DO $body$ BEGIN PERFORM 1; END $body$; SELECT 2", "postgres").len(), 2);
    }

    #[test]
    fn mysql_delimiter_and_trigger_bodies() {
        let text = "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END//\nDELIMITER ;\nCALL p();";
        assert_eq!(sqls(text, "mysql"), vec!["CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END", "CALL p()"]);
        let trig = "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN IF NEW.a > 1 THEN SET NEW.b = 2; END IF; END; SELECT 1;";
        assert_eq!(sqls(trig, "mysql"), vec!["CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN IF NEW.a > 1 THEN SET NEW.b = 2; END IF; END", "SELECT 1"]);
        let sqlite = "CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE y SET n = n + 1; DELETE FROM z; END; SELECT 1";
        assert_eq!(sqls(sqlite, "sqlite").len(), 2);
        // BEGIN TRANSACTION opens no block
        assert_eq!(sqls("BEGIN; INSERT INTO a VALUES (1); COMMIT;", "sqlite").len(), 3);
    }

    #[test]
    fn mssql_go_batches() {
        let text = "DECLARE @a int = 1;\nSELECT @a;\nGO\nSELECT 2\ngo 2\nSELECT 3";
        let batches: Vec<String> = split_sql(text, "mssql", true).into_iter().map(|p| p.sql).collect();
        assert_eq!(batches, vec!["DECLARE @a int = 1;\nSELECT @a;", "SELECT 2", "SELECT 3"]);
        // T-SQL IF ... BEGIN ... END keeps its inner statements together
        assert_eq!(sqls("IF 1 = 1 BEGIN SELECT 1; SELECT 2; END; SELECT 3", "mssql").len(), 2);
    }

    #[test]
    fn sql_split_dollar_delimiter() {
        let text = "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; END$$\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = 1; END$$\nDELIMITER ;\nCALL p();";
        assert_eq!(sqls(text, "mysql"), vec!["CREATE PROCEDURE p() BEGIN SELECT 1; END", "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = 1; END", "CALL p()"]);
        // a $ inside a name still belongs to it with the usual delimiter
        assert_eq!(sqls("SELECT a$b FROM t; SELECT 2", "mysql"), vec!["SELECT a$b FROM t", "SELECT 2"]);
    }

    #[test]
    fn sql_split_engines() {
        use super::super::Kind;
        // ClickHouse (mysql rules): backslash escapes, backticks, # comments, lambdas and CASE in functions
        let ch = Kind::Clickhouse.split_dialect();
        assert_eq!(
            sqls("SELECT 'a\\'; b', `x;y` FROM t FORMAT JSON; # c;\nCREATE FUNCTION f AS (x) -> CASE WHEN x > 1 THEN 1 ELSE 0 END; INSERT INTO t FORMAT JSONEachRow {\"a\": \";\"}", ch),
            vec!["SELECT 'a\\'; b', `x;y` FROM t FORMAT JSON", "# c;\nCREATE FUNCTION f AS (x) -> CASE WHEN x > 1 THEN 1 ELSE 0 END", "INSERT INTO t FORMAT JSONEachRow {\"a\": \";\"}"]
        );
        // DuckDB (postgres rules): $$ strings, macros, FROM-first queries
        let duck = Kind::Duckdb.split_dialect();
        assert_eq!(sqls("CREATE MACRO m(a) AS a + 1; FROM t SELECT $$x;y$$; PIVOT t ON k USING sum(v);", duck), vec!["CREATE MACRO m(a) AS a + 1", "FROM t SELECT $$x;y$$", "PIVOT t ON k USING sum(v)"]);
        // SQL Server: GO batches, [names], BEGIN TRY blocks stay whole
        let ms = Kind::Mssql.split_dialect();
        assert_eq!(split_sql("SELECT [a;b] FROM t\nGO\nBEGIN TRY SELECT 1; END TRY BEGIN CATCH SELECT 2; END CATCH", ms, true).len(), 2);
        assert_eq!(Kind::Cockroach.split_dialect(), "postgres");
        assert_eq!(Kind::Tidb.split_dialect(), "mysql");
        assert_eq!(sqls("SELECT 1; SELECT 2", Kind::Libsql.split_dialect()).len(), 2);
    }

    #[test]
    fn statement_at_cursor() {
        let text = "select 1;\nselect 2;\n\nselect 3";
        assert_eq!(statement_at(text, 3, "mysql").unwrap().sql, "select 1");
        assert_eq!(statement_at(text, 9, "mysql").unwrap().sql, "select 1");
        assert_eq!(statement_at(text, 15, "mysql").unwrap().sql, "select 2");
        assert_eq!(statement_at(text, 20, "mysql").unwrap().sql, "select 2");
        assert_eq!(statement_at(text, text.len(), "mysql").unwrap().sql, "select 3");
        assert_eq!(statement_at("", 0, "mysql"), None);
    }

    #[test]
    fn utf8_text_is_safe() {
        let text = "select 'héllo; wörld' as ü; select '日本'";
        let parts = split_sql(text, "postgres", false);
        assert_eq!(parts.len(), 2);
        assert_eq!(&text[parts[1].start..parts[1].end], "select '日本'");
        assert_eq!(classify("select 'é' from t").word, "select");
        assert_eq!(classify("select * from tëst where ü = 1").word, "select");
    }

    #[test]
    fn classifies_statements() {
        let c = classify("SELECT * FROM t");
        assert_eq!((c.word.as_str(), c.write, c.danger.clone()), ("select", false, None));
        assert!(classify("insert into t values (1)").write);
        assert!(classify("WITH x AS (SELECT 1) DELETE FROM t WHERE a IN (SELECT * FROM x)").write);
        assert!(!classify("WITH x AS (SELECT 1) SELECT * FROM x").write);
        assert!(classify("SELECT a INTO new_t FROM t").write);
        assert!(!classify("SELECT a INTO @v FROM t").write);
        assert!(!classify("SELECT a INTO OUTFILE '/tmp/x' FROM t").write);
        assert!(classify("EXPLAIN ANALYZE DELETE FROM t").write);
        assert!(!classify("EXPLAIN SELECT 1").write);
        assert!(!classify("PRAGMA table_info(t)").write);
        assert!(classify("PRAGMA foreign_keys = ON").write);
        assert!(!classify("SET search_path TO x").write);
        assert!(!classify("-- comment\n(SELECT 1)").write);
    }

    #[test]
    fn transactions_and_danger() {
        assert_eq!(classify("BEGIN").tx, Some("begin"));
        assert_eq!(classify("begin transaction").tx, Some("begin"));
        assert_eq!(classify("START TRANSACTION").tx, Some("begin"));
        assert_eq!(classify("COMMIT").tx, Some("commit"));
        assert_eq!(classify("END").tx, Some("commit"));
        assert_eq!(classify("ROLLBACK").tx, Some("rollback"));
        assert_eq!(classify("ROLLBACK TO SAVEPOINT a").tx, None);
        assert_eq!(classify("BEGIN SELECT 1; END").tx, None);
        let d = classify("DELETE FROM t");
        assert!(d.no_where && d.danger.as_deref() == Some("DELETE without WHERE"));
        let d = classify("delete from t where id = 1");
        assert!(!d.no_where && d.danger.as_deref() == Some("DELETE"));
        assert!(classify("UPDATE t SET a = 1").no_where);
        assert_eq!(classify("UPDATE t SET a = 1 WHERE b = 'where'").danger, None);
        assert_eq!(classify("UPDATE t SET a = 'where'").danger.as_deref(), Some("UPDATE without WHERE"));
        let d = classify("DROP DATABASE shop");
        assert!(d.drop_all && d.danger.as_deref() == Some("DROP DATABASE"));
        assert!(!classify("DROP TABLE schema_x").drop_all);
        assert_eq!(classify("drop table x").danger.as_deref(), Some("DROP TABLE"));
        assert_eq!(classify("TRUNCATE t").danger.as_deref(), Some("TRUNCATE"));
        assert_eq!(classify("ALTER TABLE t ADD c int").danger.as_deref(), Some("ALTER"));
        assert!(is_query("select 1") && is_query("WITH a AS (SELECT 1) SELECT * FROM a") && !is_query("insert into t values (1)"));
    }

    #[test]
    fn strips_comments_but_not_strings() {
        assert_eq!(strip_comments("select 1 -- x\n, '--y' /* z */"), "select 1 \n, '--y'  ");
    }
}
