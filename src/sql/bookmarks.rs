//! Saved queries ("bookmarks", the Saved side tab) without any UI: the stored record (the store collection
//! "sqlQueries"), `{{name}}` / `{{name:default}}` parameters and how they are written into the SQL, the folder tree,
//! matching a search, and the full-text search of the query history (the sql_history table, all connections).
use super::records::{self, HistoryEntry};
use super::Res;
use regex::Regex;
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::sync::OnceLock;

pub const COLLECTION: &str = "sqlQueries";

/// One saved query, as the store keeps it: {id, name, folder, connId, sql, favorite, createdAt, updatedAt}.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bookmark {
    pub id: String,
    pub name: String,
    /// "Reports/Monthly"; "" files it under its connection
    pub folder: String,
    pub conn_id: Option<String>,
    pub sql: String,
    pub favorite: bool,
    pub created_at: String,
    pub updated_at: String,
    /// when it was last opened (ms; 0: never), for the "Last used" sort of the Saved tab
    pub last_used: i64,
}

impl Bookmark {
    pub fn from_json(v: &J) -> Bookmark {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Bookmark {
            id: s("id"),
            name: s("name"),
            folder: clean_folder(&s("folder")),
            conn_id: v["connId"].as_str().filter(|c| !c.is_empty()).map(String::from),
            sql: s("sql"),
            favorite: v["favorite"].as_bool().unwrap_or(false),
            created_at: s("createdAt"),
            updated_at: s("updatedAt"),
            last_used: v["lastUsed"].as_f64().map(|x| x as i64).unwrap_or(0),
        }
    }
    pub fn to_json(&self) -> J {
        let mut v = json!({ "id": self.id, "name": self.name, "folder": self.folder, "connId": self.conn_id, "sql": self.sql, "favorite": self.favorite, "createdAt": self.created_at, "updatedAt": self.updated_at });
        if self.last_used > 0 {
            v["lastUsed"] = json!(self.last_used);
        }
        v
    }
    /// A new saved query (its id and times set).
    pub fn new(name: &str, folder: &str, conn_id: Option<String>, sql: &str) -> Bookmark {
        let now = records::now_iso();
        Bookmark { id: records::uuid(), name: name.trim().to_string(), folder: clean_folder(folder), conn_id, sql: sql.to_string(), favorite: false, created_at: now.clone(), updated_at: now, last_used: 0 }
    }
}

/// "a / b//c " -> "a/b/c"
pub fn clean_folder(folder: &str) -> String {
    folder.split('/').map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/")
}

/// Checks a name before it is saved.
pub fn check_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("Give the query a name.".into());
    }
    if n.chars().count() > 120 {
        return Err("The name is too long (120 characters at most).".into());
    }
    Ok(n.to_string())
}

// ---------- parameters ----------

/// A `{{name}}` or `{{name:default}}` of a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub default: Option<String>,
}

fn param_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*(?::([^}]*))?\}\}").expect("regex"))
}

/// The parameters of a query, each once, in the order they first appear (the first default written wins).
pub fn params(sql: &str) -> Vec<Param> {
    let mut out: Vec<Param> = Vec::new();
    for c in param_re().captures_iter(sql) {
        let name = c[1].to_string();
        let default = c.get(2).map(|d| d.as_str().trim().to_string());
        match out.iter_mut().find(|p| p.name == name) {
            Some(p) => {
                if p.default.is_none() {
                    p.default = default;
                }
            }
            None => out.push(Param { name, default }),
        }
    }
    out
}

/// A value that is written as a number: 42, -1.5, 2e3 (not 007, which is kept as text).
pub fn looks_numeric(v: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$").expect("regex"));
    r.is_match(v.trim())
}

/// Writes the values into the query: a number as it is, any other value as a string literal of the dialect
/// (`quote`); inside a string literal of the query the value goes in as text, its quotes doubled.
pub fn substitute(sql: &str, values: &HashMap<String, String>, quote: &dyn Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(sql.len() + 32);
    let mut last = 0;
    for m in param_re().captures_iter(sql) {
        let whole = m.get(0).expect("match");
        let name = &m[1];
        let default = m.get(2).map(|d| d.as_str().trim().to_string());
        let value = values.get(name).cloned().or(default).unwrap_or_default();
        out.push_str(&sql[last..whole.start()]);
        if in_string(sql, whole.start()) {
            out.push_str(&value.replace('\'', "''"));
        } else if looks_numeric(&value) {
            out.push_str(value.trim());
        } else {
            out.push_str(&quote(&value));
        }
        last = whole.end();
    }
    out.push_str(&sql[last..]);
    out
}

/// Is byte `at` inside a '...' string literal (comments skipped)?
fn in_string(sql: &str, at: usize) -> bool {
    let b = sql.as_bytes();
    let mut i = 0;
    let mut inside = false;
    while i < at && i < b.len() {
        let c = b[i];
        if inside {
            if c == b'\'' {
                if i + 1 < b.len() && b[i + 1] == b'\'' && i + 1 < at {
                    i += 2;
                    continue;
                }
                inside = false;
            }
        } else if c == b'\'' {
            inside = true;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < at && i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && i < at && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    inside
}

// ---------- the folder tree ----------

/// A folder of the Saved tab: its subfolders and its queries (indexes into the list given to `tree`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Folder {
    pub name: String,
    /// "Reports/Monthly"; for a connection's folder "@<connection id>"
    pub path: String,
    pub folders: Vec<Folder>,
    pub items: Vec<usize>,
}

/// The folders of a list of saved queries: by their folder, else under their connection's name (`conn_name`).
/// Folders sort by name, queries favourites first, then by name.
pub fn tree(list: &[Bookmark], conn_name: &dyn Fn(Option<&str>) -> String) -> Vec<Folder> {
    tree_in_order(list, conn_name, &[])
}

/// `tree`, the queries of a folder in the order the user dragged them to (`order`: ids), favourites still first.
pub fn tree_in_order(list: &[Bookmark], conn_name: &dyn Fn(Option<&str>) -> String, order: &[String]) -> Vec<Folder> {
    let mut root = Folder::default();
    for (i, b) in list.iter().enumerate() {
        let parts: Vec<(String, String)> = if b.folder.is_empty() {
            vec![(conn_name(b.conn_id.as_deref()), format!("@{}", b.conn_id.clone().unwrap_or_default()))]
        } else {
            let segs: Vec<&str> = b.folder.split('/').collect();
            (0..segs.len()).map(|k| (segs[k].to_string(), segs[..=k].join("/"))).collect()
        };
        let mut node = &mut root;
        for (name, path) in parts {
            let at = match node.folders.iter().position(|f| f.path == path) {
                Some(at) => at,
                None => {
                    node.folders.push(Folder { name, path, ..Default::default() });
                    node.folders.len() - 1
                }
            };
            node = &mut node.folders[at];
        }
        node.items.push(i);
    }
    let pos: std::collections::HashMap<&str, usize> = order.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    fn sort(f: &mut Folder, list: &[Bookmark], pos: &std::collections::HashMap<&str, usize>) {
        f.folders.sort_by_key(|x| (x.path.starts_with('@'), x.name.to_lowercase()));
        f.items.sort_by_key(|&i| (!list[i].favorite, pos.get(list[i].id.as_str()).copied().unwrap_or(usize::MAX), list[i].name.to_lowercase()));
        for c in f.folders.iter_mut() {
            sort(c, list, pos);
        }
    }
    sort(&mut root, list, &pos);
    root.folders
}

/// The folder names already in use (to offer them when saving or moving).
pub fn folders(list: &[Bookmark]) -> Vec<String> {
    let mut out: Vec<String> = list.iter().filter(|b| !b.folder.is_empty()).map(|b| b.folder.clone()).collect();
    out.sort_by_key(|f| f.to_lowercase());
    out.dedup();
    out
}

// ---------- search ----------

/// The words of a search (lower case).
pub fn words(filter: &str) -> Vec<String> {
    filter.split_whitespace().map(|w| w.to_lowercase()).collect()
}

/// Every word is in the name, the folder or the SQL.
pub fn matches(b: &Bookmark, words: &[String]) -> bool {
    let hay = format!("{}\n{}\n{}", b.name, b.folder, b.sql).to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// A LIKE pattern that matches the word anywhere (its % _ and \ escaped with \).
pub fn like_pattern(word: &str) -> String {
    let mut s = String::from("%");
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

/// The statement that searches the history for every word, newest first.
pub fn history_sql(words: usize, limit: usize) -> String {
    let conds: Vec<String> = (1..=words).map(|i| format!("sql LIKE ?{i} ESCAPE '\\'")).collect();
    format!("SELECT connection_id, data FROM sql_history{} ORDER BY id DESC LIMIT {limit}", if conds.is_empty() { String::new() } else { format!(" WHERE {}", conds.join(" AND ")) })
}

/// A statement of the history found by a search.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub conn_id: String,
    pub entry: HistoryEntry,
}

/// Searches the query history of every connection (read only): all words, newest first, 200 at most.
pub fn search_history(filter: &str) -> Res<Vec<Found>> {
    let w = words(filter);
    if w.is_empty() {
        return Ok(Vec::new());
    }
    let db = records::history_db()?;
    let sql = history_sql(w.len(), 200);
    let pats: Vec<String> = w.iter().map(|x| like_pattern(x)).collect();
    let refs: Vec<&dyn rusqlite::ToSql> = pats.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
    let rows = db.query_map(&sql, &refs, |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?))).map_err(|e| super::SqlError::new(500, e.to_string()))?;
    Ok(rows
        .filter_map(Result::ok)
        .map(|(conn_id, data)| {
            let d: J = serde_json::from_str(&data).unwrap_or(J::Null);
            Found {
                conn_id,
                entry: HistoryEntry {
                    sql: d["sql"].as_str().unwrap_or("").to_string(),
                    at: d["at"].as_i64().unwrap_or(0),
                    ms: d["ms"].as_i64().unwrap_or(0),
                    ok: d["ok"].as_bool().unwrap_or(true),
                    db: d["db"].as_str().unwrap_or("").to_string(),
                    rows: d["rows"].as_i64(),
                    affected: d["affected"].as_i64(),
                    error: d["error"].as_str().map(String::from),
                    ..Default::default()
                },
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }

    #[test]
    fn sql_bm_params() {
        let p = params("SELECT * FROM t WHERE id = {{id}} AND name = {{ name : Ann }} OR id = {{id:5}} AND x = {{1bad}}");
        assert_eq!(p, vec![Param { name: "id".into(), default: Some("5".into()) }, Param { name: "name".into(), default: Some("Ann".into()) }]);
        assert!(params("SELECT 1").is_empty());
    }

    #[test]
    fn sql_bm_substitute() {
        let mut v = HashMap::new();
        v.insert("id".to_string(), "42".to_string());
        v.insert("name".to_string(), "O'Brien".to_string());
        v.insert("code".to_string(), "007".to_string());
        let sql = "SELECT * FROM t WHERE id = {{id}} AND name = {{name}} AND code = {{code}} AND note LIKE '%{{name}}%' AND n = {{n:-1.5}} AND e = {{empty}}";
        assert_eq!(substitute(sql, &v, &q), "SELECT * FROM t WHERE id = 42 AND name = 'O''Brien' AND code = '007' AND note LIKE '%O''Brien%' AND n = -1.5 AND e = ''");
        // a comment with a quote does not open a string
        assert_eq!(substitute("-- it's\nSELECT {{id}}", &v, &q), "-- it's\nSELECT 42");
        // the dialect's own quoting (MySQL backslashes)
        let my = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
        assert_eq!(substitute("SELECT {{name}}", &v, &my), "SELECT 'O\\'Brien'");
    }

    #[test]
    fn sql_bm_numeric() {
        for n in ["0", "42", "-7", "3.14", "1e10", "-2.5E-3"] {
            assert!(looks_numeric(n), "{n}");
        }
        for t in ["007", "", "abc", "1.", "1,5", "0x10", "12abc"] {
            assert!(!looks_numeric(t), "{t}");
        }
    }

    #[test]
    fn sql_bm_tree() {
        let b = |name: &str, folder: &str, conn: Option<&str>, fav: bool| Bookmark { name: name.into(), folder: clean_folder(folder), conn_id: conn.map(String::from), favorite: fav, ..Default::default() };
        let list = vec![b("zeta", "Reports / Monthly", None, false), b("alpha", "Reports/Monthly", None, false), b("beta", "Reports", None, true), b("gamma", "", Some("c1"), false), b("delta", "", Some("c1"), true), b("eps", "", None, false)];
        let names = |c: Option<&str>| match c {
            Some("c1") => "Shop".to_string(),
            _ => "No connection".to_string(),
        };
        let t = tree(&list, &names);
        assert_eq!(t.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["Reports", "No connection", "Shop"]);
        assert_eq!(t[0].items, vec![2]);
        assert_eq!(t[0].folders[0].name, "Monthly");
        assert_eq!(t[0].folders[0].path, "Reports/Monthly");
        assert_eq!(t[0].folders[0].items, vec![1, 0]);
        // favourites first
        assert_eq!(t[2].items, vec![4, 3]);
        assert_eq!(folders(&list), vec!["Reports", "Reports/Monthly"]);
    }

    #[test]
    fn sql_bm_search_and_json() {
        let b = Bookmark { id: "x".into(), name: "Big orders".into(), folder: "Sales".into(), conn_id: Some("c".into()), sql: "SELECT * FROM orders WHERE total > 100".into(), favorite: true, created_at: "a".into(), updated_at: "b".into(), last_used: 7 };
        assert!(matches(&b, &words("ORDERS total")));
        assert!(matches(&b, &words("sales")));
        assert!(!matches(&b, &words("orders customers")));
        assert_eq!(Bookmark::from_json(&b.to_json()), b);
        assert_eq!(like_pattern("50%_a\\"), "%50\\%\\_a\\\\%");
        assert_eq!(history_sql(2, 200), "SELECT connection_id, data FROM sql_history WHERE sql LIKE ?1 ESCAPE '\\' AND sql LIKE ?2 ESCAPE '\\' ORDER BY id DESC LIMIT 200");
        assert_eq!(check_name("  "), Err("Give the query a name.".into()));
    }

    #[test]
    fn sql_bm_history_like_on_sqlite() {
        // the LIKE statement against an in-memory copy of the history table
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sql_history (id INTEGER PRIMARY KEY AUTOINCREMENT, connection_id TEXT, at INTEGER, sql TEXT, data TEXT); INSERT INTO sql_history (connection_id, at, sql, data) VALUES ('a', 1, 'SELECT * FROM orders', '{}'), ('b', 2, 'select total from ORDERS where x = ''50%''', '{}'), ('a', 3, 'SELECT 1', '{}');").unwrap();
        let count = |w: &[&str]| {
            let mut s = db.prepare(&history_sql(w.len(), 200)).unwrap();
            let pats: Vec<String> = w.iter().map(|x| like_pattern(x)).collect();
            s.query_map(rusqlite::params_from_iter(pats.iter()), |r| r.get::<_, String>(0)).unwrap().filter_map(Result::ok).collect::<Vec<_>>()
        };
        assert_eq!(count(&["orders"]), vec!["b", "a"]);
        assert_eq!(count(&["orders", "total"]), vec!["b"]);
        assert_eq!(count(&["50%"]), vec!["b"]);
        assert_eq!(count(&["5_%"]).len(), 0);
    }
}
