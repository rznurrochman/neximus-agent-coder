//! Pieces every dialect shares (legacy/server/sql/dialects/common.js): checking names typed in the page, the
//! structure editor's spec and diff, data statements of the grid, the ER model.
use super::dialect::Dialect;
use super::*;
use std::collections::HashSet;

/// A name typed by the user (table, column...): not empty, no NUL, at most 128 characters.
pub fn ident(value: &str, what: &str) -> Res<String> {
    if value.trim().is_empty() || value.contains('\0') || value.encode_utf16().count() > 128 {
        return Err(SqlError::bad(format!("{what} is missing or not a valid name.")));
    }
    Ok(value.to_string())
}

/// ident() of an optional name (None counts as missing).
pub(crate) fn ident_opt(value: Option<&str>, what: &str) -> Res<String> {
    ident(value.unwrap_or(""), what)
}

/// A column type typed by the user: no statement separator or comment in it.
pub fn type_text(value: &str) -> Res<String> {
    let t = value.trim();
    if t.is_empty() || t.encode_utf16().count() > 200 || t.contains(';') || t.contains("--") || t.contains("/*") {
        return Err(SqlError::bad(format!("\"{t}\" is not a column type.")));
    }
    Ok(t.to_string())
}

pub const FK_ACTIONS: [&str; 5] = ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"];

/// "set_null" / "CASCADE" -> one of FK_ACTIONS (NO ACTION when unknown).
pub fn fk_action(value: &str) -> String {
    let a = value.to_uppercase().replace('_', " ");
    let a = a.trim();
    if FK_ACTIONS.contains(&a) {
        a.to_string()
    } else {
        "NO ACTION".to_string()
    }
}

/// "SELECT, INSERT" typed in the grant form.
pub fn privileges(value: &str) -> Res<String> {
    let text = value.trim().to_uppercase();
    let mut chars = text.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_uppercase() || c == ' ' || c == ',' || c == '_');
    if !ok {
        return Err(SqlError::bad("Privileges are words separated by commas, e.g. SELECT, INSERT, UPDATE."));
    }
    Ok(text.split(',').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", "))
}

/// Some(name) when the editor sent one, None for "" (a new item).
fn orig_of(orig: &Option<String>) -> Option<String> {
    orig.as_ref().filter(|o| !o.is_empty()).cloned()
}

/// The checked, cleaned-up version of what the structure editor sends.
pub fn clean_spec(spec: &TableInfo) -> Res<TableInfo> {
    let mut columns = Vec::with_capacity(spec.columns.len());
    for c in &spec.columns {
        columns.push(ColumnInfo {
            name: ident(&c.name, "Column name")?,
            type_: type_text(&c.type_)?,
            nullable: c.nullable,
            default: c.default.trim().to_string(),
            auto_increment: c.auto_increment,
            comment: c.comment.clone(),
            pk: c.pk,
            generated: None,
            orig: orig_of(&c.orig),
        });
    }
    if columns.is_empty() {
        return Err(SqlError::bad("A table needs at least one column."));
    }
    let mut seen = HashSet::new();
    for c in &columns {
        if !seen.insert(c.name.to_lowercase()) {
            return Err(SqlError::bad(format!("Column \"{}\" is listed twice.", c.name)));
        }
    }
    let cols = |list: &[String], what: &str| -> Res<Vec<String>> {
        let out = list.iter().map(|n| ident(n, "Column name")).collect::<Res<Vec<_>>>()?;
        if out.is_empty() {
            return Err(SqlError::bad(format!("{what} needs at least one column.")));
        }
        for n in &out {
            if !columns.iter().any(|c| &c.name == n) {
                return Err(SqlError::bad(format!("{what} uses the column \"{n}\", which the table doesn't have.")));
            }
        }
        Ok(out)
    };
    let mut indexes = Vec::with_capacity(spec.indexes.len());
    for i in &spec.indexes {
        let name = ident(&i.name, "Index name")?;
        let columns = cols(&i.columns, &format!("Index \"{}\"", i.name))?;
        indexes.push(IndexInfo { name, columns, unique: i.unique, orig: orig_of(&i.orig), ..Default::default() });
    }
    let mut foreign_keys = Vec::with_capacity(spec.foreign_keys.len());
    for f in &spec.foreign_keys {
        let columns_of = cols(&f.columns, &format!("Foreign key \"{}\"", f.name))?;
        let ref_columns = f.ref_columns.iter().map(|n| ident(n, "Referenced column")).collect::<Res<Vec<_>>>()?;
        if ref_columns.len() != columns_of.len() {
            return Err(SqlError::bad(format!("Foreign key \"{}\" needs as many referenced columns as columns.", f.name)));
        }
        let name = ident(&f.name, "Foreign key name")?;
        let ref_schema = match f.ref_schema.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => Some(ident(s, "Referenced schema")?),
            None => None,
        };
        foreign_keys.push(FkInfo {
            name,
            columns: columns_of,
            ref_schema,
            ref_table: ident(&f.ref_table, "Referenced table")?,
            ref_columns,
            on_update: fk_action(&f.on_update),
            on_delete: fk_action(&f.on_delete),
            orig: orig_of(&f.orig),
        });
    }
    Ok(TableInfo { unkept: Vec::new(),
        kind: "table".into(),
        name: ident(&spec.name, "Table name")?,
        comment: spec.comment.clone(),
        pk_name: None,
        columns,
        indexes,
        foreign_keys,
        triggers: Vec::new(),
    })
}

// ----- the diff of the structure editor -----

/// What changed in the columns. Spec-side lists point into `spec.columns`, `dropped` into `original.columns`.
pub(crate) struct ColumnsDiff<'a> {
    pub dropped: Vec<&'a ColumnInfo>,
    pub added: Vec<&'a ColumnInfo>,
    pub renamed: Vec<&'a ColumnInfo>,
    pub changed: Vec<&'a ColumnInfo>,
    /// the comment differs (new columns with a comment too)
    pub commented: Vec<&'a ColumnInfo>,
}

/// Indexes or foreign keys: what to drop (from the original) and what to add (from the spec).
pub(crate) struct PartDiff<'a, T> {
    pub dropped: Vec<&'a T>,
    pub added: Vec<&'a T>,
}

/// What changed between the table as it was loaded and the edited spec.
pub(crate) struct TableDiff<'a> {
    pub renamed_table: bool,
    pub columns: ColumnsDiff<'a>,
    pub pk_changed: bool,
    /// the old key's columns by their new names ("\0dropped:x" for a dropped column)
    pub old_pk: Vec<String>,
    pub new_pk: Vec<String>,
    pub indexes: PartDiff<'a, IndexInfo>,
    pub foreign_keys: PartDiff<'a, FkInfo>,
    pub comment_changed: bool,
}

impl<'a> ColumnsDiff<'a> {
    /// The column is one of the list (the same item, not an equal one).
    pub fn has(list: &[&ColumnInfo], c: &ColumnInfo) -> bool {
        list.iter().any(|x| std::ptr::eq(*x, c))
    }
}

/// A non-empty `orig`.
fn orig_name<T: AsRef<str>>(orig: &Option<T>) -> Option<&str> {
    orig.as_ref().map(|o| o.as_ref()).filter(|o| !o.is_empty())
}

/// The original column a spec column was loaded as.
pub(crate) fn orig_col<'a>(original: &'a TableInfo, c: &ColumnInfo) -> Option<&'a ColumnInfo> {
    let o = orig_name(&c.orig)?;
    original.columns.iter().rfind(|x| x.name == o)
}

/// `/\s+/g -> ' '` (the ends are not trimmed)
fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

/// What changed between the table as it was loaded and the edited spec (matched through `orig`).
pub(crate) fn diff_table<'a>(original: &'a TableInfo, spec: &'a TableInfo) -> TableDiff<'a> {
    let kept: HashSet<&str> = spec.columns.iter().filter(|c| orig_col(original, c).is_some()).filter_map(|c| orig_name(&c.orig)).collect();
    let col_key = |c: &ColumnInfo| (collapse_ws(&c.type_.to_lowercase()), c.nullable, c.default.clone(), c.auto_increment);
    let columns = ColumnsDiff {
        dropped: original.columns.iter().filter(|c| !kept.contains(c.name.as_str())).collect(),
        added: spec.columns.iter().filter(|c| orig_col(original, c).is_none()).collect(),
        renamed: spec.columns.iter().filter(|c| orig_col(original, c).is_some() && orig_name(&c.orig) != Some(c.name.as_str())).collect(),
        changed: spec.columns.iter().filter(|c| orig_col(original, c).is_some_and(|o| col_key(c) != col_key(o))).collect(),
        commented: spec.columns.iter().filter(|c| c.comment != orig_col(original, c).map(|o| o.comment.as_str()).unwrap_or("")).collect(),
    };
    // names as they will be after the renames, to compare keys and indexes
    let mut new_name: HashMap<&str, &str> = HashMap::new();
    for c in &spec.columns {
        if let Some(o) = orig_name(&c.orig) {
            new_name.insert(o, c.name.as_str());
        }
    }
    let mapped = |list: &[String]| -> Vec<String> { list.iter().map(|n| new_name.get(n.as_str()).map(|s| s.to_string()).unwrap_or_else(|| format!("\0dropped:{n}"))).collect() };
    let old_pk = mapped(&original.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect::<Vec<_>>());
    let new_pk: Vec<String> = spec.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();

    let orig_indexes: Vec<&IndexInfo> = original.indexes.iter().filter(|i| !i.primary).collect();
    let indexes = part(&orig_indexes, &spec.indexes, |i| (&i.name, &i.orig, &i.columns), |i, cols| (cols.to_vec(), i.unique), &mapped);
    let orig_fks: Vec<&FkInfo> = original.foreign_keys.iter().collect();
    let foreign_keys = part(
        &orig_fks,
        &spec.foreign_keys,
        |f| (&f.name, &f.orig, &f.columns),
        |f, cols| (cols.to_vec(), f.ref_schema.clone(), f.ref_table.clone(), f.ref_columns.clone(), fk_action(&f.on_update), fk_action(&f.on_delete)),
        &mapped,
    );
    TableDiff {
        renamed_table: spec.name != original.name,
        columns,
        pk_changed: old_pk != new_pk,
        old_pk,
        new_pk,
        indexes,
        foreign_keys,
        comment_changed: spec.comment != original.comment,
    }
}

/// Kept: a spec item loaded as an original of the same name whose key (with the original's columns renamed) is
/// the same; everything else of the original is dropped and the rest of the spec added.
/// `parts` gives (name, orig, columns) of an item, `key` its key with the given columns.
fn part<'a, T, K: PartialEq>(
    orig_list: &[&'a T],
    spec_list: &'a [T],
    parts: impl Fn(&T) -> (&String, &Option<String>, &Vec<String>),
    key: impl Fn(&T, &[String]) -> K,
    mapped: &dyn Fn(&[String]) -> Vec<String>,
) -> PartDiff<'a, T> {
    let mut kept_names: HashSet<&String> = HashSet::new();
    let mut added = Vec::new();
    for x in spec_list {
        let (name, orig, columns) = parts(x);
        let o = orig_name(orig).and_then(|on| orig_list.iter().rfind(|o| parts(o).0 == on));
        match o {
            Some(o) if key(x, columns) == key(o, &mapped(parts(o).2)) && name == parts(o).0 => {
                kept_names.insert(parts(o).0);
            }
            _ => added.push(x),
        }
    }
    PartDiff { dropped: orig_list.iter().filter(|o| !kept_names.contains(parts(o).0)).copied().collect(), added }
}

// ----- data statements (the table data view and inline editing) -----

/// SELECT * FROM the table, with a WHERE condition, an order, a limit and an offset.
pub fn select_page(d: &dyn Dialect, ctx: &Ctx, where_: &str, order_by: &[OrderBy], limit: usize, offset: usize) -> Res<String> {
    let order = order_by.iter().map(|o| Ok(format!("{}{}", d.q(&ident(&o.column, "Column")?), if o.desc { " DESC" } else { "" }))).collect::<Res<Vec<_>>>()?.join(", ");
    let filter = where_.trim();
    let limit = if limit == 0 { 200 } else { limit.min(100_000) };
    let sql = format!("SELECT * FROM {}{}", d.name(ctx)?, if filter.is_empty() { String::new() } else { format!(" WHERE {filter}") });
    Ok(d.page(&sql, &order, limit, offset))
}

pub fn count_sql(d: &dyn Dialect, ctx: &Ctx, where_: &str) -> Res<String> {
    let filter = where_.trim();
    Ok(format!("SELECT COUNT(*) FROM {}{}", d.name(ctx)?, if filter.is_empty() { String::new() } else { format!(" WHERE {filter}") }))
}

/// Stands for a value until the statement is complete.
const MARK: char = '\u{1}';

/// The statements that save the staged changes of a grid.
pub fn edit_statements(d: &dyn Dialect, ctx: &Ctx, changes: &[Change]) -> Res<Vec<EditStmt>> {
    let table = d.name(ctx)?;
    let col = |c: &str| -> Res<String> { Ok(d.q(&ident(c, "Name")?)) };
    let mut out = Vec::new();
    for change in changes {
        let mut params: Vec<Value> = Vec::new();
        let mut value = |v: &Value| -> Res<String> {
            if v.is_special() {
                return Err(SqlError::bad("Binary and cut-off values cannot be edited in the grid."));
            }
            params.push(v.clone());
            Ok(MARK.to_string())
        };
        let where_ = |key: &[(String, Value)], value: &mut dyn FnMut(&Value) -> Res<String>| -> Res<String> {
            let mut parts = Vec::new();
            for (c, v) in key {
                parts.push(if v.is_null() { format!("{} IS NULL", col(c)?) } else { format!("{} = {}", col(c)?, value(v)?) });
            }
            if parts.is_empty() {
                return Err(SqlError::bad("This row has no key to find it by."));
            }
            Ok(parts.join(" AND "))
        };
        let (sql, kind) = match change {
            Change::Update { key, set } => {
                let mut sets = Vec::new();
                for (c, v) in set {
                    sets.push(format!("{} = {}", col(c)?, if v.is_null() { "NULL".to_string() } else { value(v)? }));
                }
                if sets.is_empty() {
                    continue;
                }
                (format!("UPDATE {table} SET {} WHERE {}", sets.join(", "), where_(key, &mut value)?), "update")
            }
            Change::Insert { values } if values.is_empty() => (d.insert_defaults(&table), "insert"),
            Change::Insert { values } => {
                let names = values.iter().map(|(c, _)| col(c)).collect::<Res<Vec<_>>>()?;
                let mut vals = Vec::new();
                for (_, v) in values {
                    vals.push(if v.is_null() { "NULL".to_string() } else { value(v)? });
                }
                (format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), vals.join(", ")), "insert")
            }
            Change::Delete { key } => (format!("DELETE FROM {table} WHERE {}", where_(key, &mut value)?), "delete"),
        };
        let (mut run, mut shown) = (String::with_capacity(sql.len()), String::with_capacity(sql.len()));
        let mut n = 0;
        for ch in sql.chars() {
            if ch == MARK {
                n += 1;
                run.push_str(&d.ph(n));
                shown.push_str(&params.get(n - 1).map(|v| d.lit(v)).unwrap_or_else(|| "NULL".into()));
            } else {
                run.push(ch);
                shown.push(ch);
            }
        }
        out.push(EditStmt { sql: run, params, kind, shown });
    }
    Ok(out)
}

/// The depth of each row of a plan whose rows name their parent.
pub fn tree_depths(ids: &[String], parents: &[Option<String>]) -> Vec<usize> {
    let mut depth: HashMap<&str, usize> = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        let d = parents.get(i).and_then(|p| p.as_deref()).and_then(|p| depth.get(p)).map(|d| d + 1).unwrap_or(0);
        depth.insert(id.as_str(), d);
    }
    ids.iter().map(|id| depth.get(id.as_str()).copied().unwrap_or(0)).collect()
}

/// The ER diagram's model from flat rows: columns (table, column, type, pk, nullable),
/// foreign keys (key, table, column, ref table, ref column).
pub fn er_model(columns: Vec<(String, String, String, bool, bool)>, fks: Vec<(String, String, String, String, String)>) -> ErModel {
    let mut tables: Vec<ErTable> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (table, column, type_, pk, nullable) in columns {
        let i = *at.entry(table.clone()).or_insert_with(|| {
            tables.push(ErTable { name: table, columns: Vec::new() });
            tables.len() - 1
        });
        tables[i].columns.push(ErCol { name: column, type_, pk, nullable, fk: false });
    }
    let mut relations: Vec<ErRel> = Vec::new();
    let mut rel_at: HashMap<String, usize> = HashMap::new();
    for (key, table, column, ref_table, ref_column) in fks {
        let (Some(&ti), true) = (at.get(&table), at.contains_key(&ref_table)) else { continue };
        let r = *rel_at.entry(key.clone()).or_insert_with(|| {
            let name = key.rsplit('.').next().unwrap_or_default().to_string();
            relations.push(ErRel { name, from: table, columns: Vec::new(), to: ref_table, ref_columns: Vec::new() });
            relations.len() - 1
        });
        relations[r].ref_columns.push(ref_column);
        if let Some(c) = tables[ti].columns.iter_mut().find(|c| c.name == column) {
            c.fk = true;
        }
        relations[r].columns.push(column);
    }
    ErModel { tables, relations }
}

// ----- reading catalog rows (drivers differ in how they hand numbers and booleans over) -----

/// A truth value: Bool, a number other than 0, or text such as t / true / 1 / YES.
pub(crate) fn as_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Text(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "t" | "true" | "1" | "yes" | "y" | "on"),
        _ => false,
    }
}

/// A number (None for NULL or text that is not one).
pub(crate) fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Float(f) if f.is_finite() => Some(*f as i64),
        Value::Bool(b) => Some(*b as i64),
        Value::Text(s) => {
            let s = s.trim();
            s.parse::<i64>().ok().or_else(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64))
        }
        _ => None,
    }
}

/// JavaScript truthiness of a cell: not NULL, not false / 0, not empty text.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Float(f) => *f != 0.0,
        Value::Text(s) => !s.is_empty(),
        _ => true,
    }
}

/// The cell of a row (NULL when out of range).
pub(crate) fn cell(row: &[Value], i: usize) -> &Value {
    row.get(i).unwrap_or(&Value::Null)
}

/// The cell as text ("" for NULL).
pub(crate) fn text_at(row: &[Value], i: usize) -> String {
    cell(row, i).full_text()
}

/// The cell as text, None for NULL.
pub(crate) fn opt_at(row: &[Value], i: usize) -> Option<String> {
    let v = cell(row, i);
    (!v.is_null()).then(|| v.full_text())
}

/// A parameter from an optional value (NULL when it is missing, as the legacy code passed undefined).
pub(crate) fn param(v: Option<&str>) -> Value {
    v.map(|s| Value::Text(s.to_string())).unwrap_or(Value::Null)
}

/// `a || b` of the legacy code for names: the first one that is set and not empty.
pub(crate) fn or_str<'a>(a: Option<&'a str>, b: &'a str) -> &'a str {
    a.filter(|s| !s.is_empty()).unwrap_or(b)
}

#[cfg(test)]
mod tests {
    use super::super::d_mysql::MYSQL;
    use super::super::d_postgres::POSTGRES;
    use super::super::d_sqlite::SQLITE;
    use super::*;

    fn col(name: &str, type_: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: type_.into(), nullable: true, ..Default::default() }
    }

    fn spec(columns: Vec<ColumnInfo>) -> TableInfo {
        TableInfo { kind: "table".into(), name: "t".into(), columns, ..Default::default() }
    }

    #[test]
    fn sqlcore_ident_and_types() {
        assert_eq!(ident("a b", "Name").unwrap(), "a b");
        assert_eq!(ident("  ", "Table").unwrap_err().message, "Table is missing or not a valid name.");
        assert_eq!(ident("a\0", "Table").unwrap_err().status, 400);
        assert!(ident(&"x".repeat(128), "T").is_ok());
        assert!(ident(&"x".repeat(129), "T").is_err());
        assert_eq!(type_text(" int ").unwrap(), "int");
        assert_eq!(type_text("int; drop").unwrap_err().message, "\"int; drop\" is not a column type.");
        assert!(type_text("int -- x").is_err());
        assert!(type_text("int /* x").is_err());
        assert!(type_text("").is_err());
        assert_eq!(fk_action("set_null"), "SET NULL");
        assert_eq!(fk_action(" cascade "), "CASCADE");
        assert_eq!(fk_action("whatever"), "NO ACTION");
        assert_eq!(privileges(" select,insert , ,update ").unwrap(), "SELECT, INSERT, UPDATE");
        assert_eq!(privileges("all privileges").unwrap(), "ALL PRIVILEGES");
        assert!(privileges("SELECT; DROP").is_err());
        assert!(privileges(", SELECT").is_err());
    }

    #[test]
    fn sqlcore_clean_spec_errors() {
        let err = |s: &TableInfo| clean_spec(s).unwrap_err().message;
        assert_eq!(err(&spec(vec![])), "A table needs at least one column.");
        assert_eq!(err(&spec(vec![col("a", "int"), col("A", "int")])), "Column \"A\" is listed twice.");
        assert_eq!(err(&spec(vec![col("", "int")])), "Column name is missing or not a valid name.");
        assert_eq!(err(&spec(vec![col("a", "")])), "\"\" is not a column type.");
        let mut s = spec(vec![col("a", "int")]);
        s.indexes = vec![IndexInfo { name: "ix".into(), columns: vec![], ..Default::default() }];
        assert_eq!(err(&s), "Index \"ix\" needs at least one column.");
        s.indexes[0].columns = vec!["b".into()];
        assert_eq!(err(&s), "Index \"ix\" uses the column \"b\", which the table doesn't have.");
        s.indexes[0].columns = vec!["A".into()];
        assert_eq!(err(&s), "Index \"ix\" uses the column \"A\", which the table doesn't have.");
        s.indexes[0].columns = vec!["a".into()];
        s.indexes[0].name = "".into();
        assert_eq!(err(&s), "Index name is missing or not a valid name.");
        s.indexes[0].name = "ix".into();
        s.foreign_keys = vec![FkInfo { name: "fk".into(), columns: vec!["a".into()], ref_table: "o".into(), ref_columns: vec![], ..Default::default() }];
        assert_eq!(err(&s), "Foreign key \"fk\" needs as many referenced columns as columns.");
        s.foreign_keys[0].ref_columns = vec!["id".into()];
        s.foreign_keys[0].ref_table = "".into();
        assert_eq!(err(&s), "Referenced table is missing or not a valid name.");
        s.foreign_keys[0].ref_table = "o".into();
        s.name = " ".into();
        assert_eq!(err(&s), "Table name is missing or not a valid name.");
        s.name = "t".into();
        s.columns[0].default = "  5 ".into();
        s.columns[0].orig = Some(String::new());
        s.foreign_keys[0].on_delete = "cascade".into();
        s.foreign_keys[0].ref_schema = Some(String::new());
        let ok = clean_spec(&s).unwrap();
        assert_eq!(ok.columns[0].default, "5");
        assert_eq!(ok.columns[0].orig, None);
        assert_eq!(ok.foreign_keys[0].on_delete, "CASCADE");
        assert_eq!(ok.foreign_keys[0].on_update, "NO ACTION");
        assert_eq!(ok.foreign_keys[0].ref_schema, None);
    }

    #[test]
    fn sqlcore_diff_table() {
        let mut original = spec(vec![col("id", "INT"), col("a", "varchar(10)"), col("b", "int")]);
        original.columns[0].pk = true;
        original.indexes = vec![
            IndexInfo { name: "PRIMARY".into(), columns: vec!["id".into()], unique: true, primary: true, ..Default::default() },
            IndexInfo { name: "ix_a".into(), columns: vec!["a".into()], ..Default::default() },
            IndexInfo { name: "ix_b".into(), columns: vec!["b".into()], ..Default::default() },
        ];
        let mut s = original.clone();
        for c in &mut s.columns {
            c.orig = Some(c.name.clone());
        }
        for i in &mut s.indexes {
            i.orig = Some(i.name.clone());
        }
        s.indexes.remove(0);
        // the case of a type is not a change; a renamed column keeps its index
        s.columns[0].type_ = "int".into();
        s.columns[1].name = "a2".into();
        s.indexes[0].columns = vec!["a2".into()];
        s.columns.remove(2);
        s.indexes.remove(1);
        let d = diff_table(&original, &s);
        assert!(d.columns.changed.is_empty());
        assert_eq!(d.columns.renamed.len(), 1);
        assert_eq!(d.columns.dropped.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["b"]);
        assert!(d.indexes.added.is_empty());
        assert_eq!(d.indexes.dropped.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["ix_b"]);
        assert!(!d.pk_changed);
        assert!(!d.renamed_table && !d.comment_changed);
        // dropping the key column changes the key
        let mut s2 = s.clone();
        s2.columns.remove(0);
        let d = diff_table(&original, &s2);
        assert!(d.pk_changed);
        assert_eq!(d.old_pk, vec!["\0dropped:id".to_string()]);
        assert!(d.new_pk.is_empty());
        assert_eq!(collapse_ws("decimal( 10,  2)"), "decimal( 10, 2)");
        // a type that differs in its spaces only is the same type
        let mut s3 = s.clone();
        s3.columns[1].type_ = "VARCHAR(10)".into();
        assert!(diff_table(&original, &s3).columns.changed.is_empty());
        s3.columns[1].nullable = false;
        assert_eq!(diff_table(&original, &s3).columns.changed.len(), 1);
    }

    #[test]
    fn sqlcore_select_and_count() {
        let ctx = Ctx { db: Some("d".into()), name: Some("t".into()), ..Default::default() };
        let order = [OrderBy { column: "a".into(), desc: true }, OrderBy { column: "b".into(), desc: false }];
        assert_eq!(select_page(&MYSQL, &ctx, " x > 1 ", &order, 0, 0).unwrap(), "SELECT * FROM `d`.`t` WHERE x > 1 ORDER BY `a` DESC, `b` LIMIT 200");
        assert_eq!(select_page(&POSTGRES, &ctx, "", &[], 10, 20).unwrap(), "SELECT * FROM \"public\".\"t\" LIMIT 10 OFFSET 20");
        assert_eq!(select_page(&SQLITE, &ctx, "", &[], 1_000_000, 0).unwrap(), "SELECT * FROM \"t\" LIMIT 100000");
        assert_eq!(count_sql(&SQLITE, &ctx, " a = 1").unwrap(), "SELECT COUNT(*) FROM \"t\" WHERE a = 1");
        assert!(count_sql(&MYSQL, &Ctx::default(), "").is_err());
    }

    #[test]
    fn sqlcore_edit_statements() {
        let ctx = Ctx { db: Some("d".into()), schema: Some("s".into()), name: Some("t".into()), ..Default::default() };
        let changes = vec![
            Change::Update { key: vec![("id".into(), Value::Int(1)), ("k".into(), Value::Null)], set: vec![("a".into(), Value::Text("it's".into())), ("b".into(), Value::Null)] },
            Change::Update { key: vec![("id".into(), Value::Int(2))], set: vec![] },
            Change::Insert { values: vec![] },
            Change::Insert { values: vec![("a".into(), Value::Bool(true)), ("b".into(), Value::Null), ("c".into(), Value::Float(1.5))] },
            Change::Delete { key: vec![("id".into(), Value::Int(3))] },
        ];
        let pg = edit_statements(&POSTGRES, &ctx, &changes).unwrap();
        assert_eq!(pg.len(), 4);
        assert_eq!(pg[0].sql, "UPDATE \"s\".\"t\" SET \"a\" = $1, \"b\" = NULL WHERE \"id\" = $2 AND \"k\" IS NULL");
        assert_eq!(pg[0].params, vec![Value::Text("it's".into()), Value::Int(1)]);
        assert_eq!(pg[0].shown, "UPDATE \"s\".\"t\" SET \"a\" = 'it''s', \"b\" = NULL WHERE \"id\" = 1 AND \"k\" IS NULL");
        assert_eq!(pg[0].kind, "update");
        assert_eq!(pg[1].sql, "INSERT INTO \"s\".\"t\" DEFAULT VALUES");
        assert!(pg[1].params.is_empty());
        assert_eq!(pg[2].sql, "INSERT INTO \"s\".\"t\" (\"a\", \"b\", \"c\") VALUES ($1, NULL, $2)");
        assert_eq!(pg[2].shown, "INSERT INTO \"s\".\"t\" (\"a\", \"b\", \"c\") VALUES (TRUE, NULL, 1.5)");
        assert_eq!(pg[3].sql, "DELETE FROM \"s\".\"t\" WHERE \"id\" = $1");
        assert_eq!(pg[3].kind, "delete");
        let my = edit_statements(&MYSQL, &ctx, &changes).unwrap();
        assert_eq!(my[0].sql, "UPDATE `d`.`t` SET `a` = ?, `b` = NULL WHERE `id` = ? AND `k` IS NULL");
        assert_eq!(my[1].sql, "INSERT INTO `d`.`t` () VALUES ()");
        assert_eq!(my[2].shown, "INSERT INTO `d`.`t` (`a`, `b`, `c`) VALUES (1, NULL, 1.5)");
        let bin = [Change::Update { key: vec![("id".into(), Value::Int(1))], set: vec![("a".into(), Value::Bin { bytes: vec![1], size: 1 })] }];
        assert_eq!(edit_statements(&SQLITE, &ctx, &bin).unwrap_err().message, "Binary and cut-off values cannot be edited in the grid.");
        let cut = [Change::Delete { key: vec![("id".into(), Value::Cut { text: "x".into(), size: 9 })] }];
        assert!(edit_statements(&SQLITE, &ctx, &cut).is_err());
        let nokey = [Change::Delete { key: vec![] }];
        assert_eq!(edit_statements(&SQLITE, &ctx, &nokey).unwrap_err().message, "This row has no key to find it by.");
    }

    #[test]
    fn sqlcore_tree_and_er() {
        let ids: Vec<String> = ["2", "3", "5", "9"].iter().map(|s| s.to_string()).collect();
        let parents = vec![Some("0".to_string()), Some("2".to_string()), Some("3".to_string()), Some("0".to_string())];
        assert_eq!(tree_depths(&ids, &parents), vec![0, 1, 2, 0]);
        assert_eq!(tree_depths(&ids[..1], &[None]), vec![0]);
        let s = |x: &str| x.to_string();
        let m = er_model(
            vec![(s("a"), s("id"), s("int"), true, false), (s("b"), s("id"), s("int"), true, false), (s("b"), s("a_id"), s("int"), false, true)],
            vec![(s("b.fk1"), s("b"), s("a_id"), s("a"), s("id")), (s("b.fk2"), s("b"), s("x"), s("gone"), s("id"))],
        );
        assert_eq!(m.tables.len(), 2);
        assert_eq!(m.relations.len(), 1);
        assert_eq!(m.relations[0].name, "fk1");
        assert_eq!((m.relations[0].from.as_str(), m.relations[0].to.as_str()), ("b", "a"));
        assert_eq!(m.relations[0].columns, vec!["a_id".to_string()]);
        assert!(m.tables[1].columns[1].fk);
        assert!(!m.tables[1].columns[0].fk);
    }
}
