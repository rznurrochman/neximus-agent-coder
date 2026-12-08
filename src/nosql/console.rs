//! What the console types: Redis command lines (split as redis-cli does), and MongoDB in the shell's form -
//! db.coll.find({...}).sort({...}).limit(n), aggregate([...]), countDocuments, insertOne / insertMany, updateOne /
//! updateMany / replaceOne, deleteOne / deleteMany, indexes, db.runCommand({...}), show dbs, use <db> - read into
//! operations and run on a connection.
use super::bson::{Bson, Doc};
use super::ejson::{ParseError, Parser};
use super::mongo::Mongo;
use super::{bad, Res};

#[derive(Debug, Clone, PartialEq)]
pub enum MOp {
    Use(String),
    ShowDbs,
    ShowCollections,
    CurrentDb,
    /// a command on a database (runCommand, adminCommand and the helpers made of one)
    Command { db: Option<String>, cmd: Doc },
    Find { coll: String, filter: Doc, projection: Doc, sort: Doc, skip: i64, limit: i64, one: bool, count: bool },
    Aggregate { coll: Option<String>, pipeline: Vec<Bson> },
    Count { coll: String, filter: Doc },
    Estimated { coll: String },
    Distinct { coll: String, field: String, filter: Doc },
    Insert { coll: String, docs: Vec<Doc> },
    Update { coll: String, filter: Doc, update: Bson, multi: bool, upsert: bool },
    Delete { coll: String, filter: Doc, many: bool },
    CreateIndex { coll: String, keys: Doc, options: Doc },
    DropIndex { coll: String, index: Bson },
    GetIndexes { coll: String },
    Drop { coll: String },
    CollectionNames,
}

impl MOp {
    /// It changes data (refused on a read-only connection).
    pub fn writes(&self) -> bool {
        match self {
            MOp::Insert { .. } | MOp::Update { .. } | MOp::Delete { .. } | MOp::CreateIndex { .. } | MOp::DropIndex { .. } | MOp::Drop { .. } => true,
            MOp::Aggregate { pipeline, .. } => pipeline.iter().any(|s| s.as_doc().is_some_and(|d| d.get("$out").is_some() || d.get("$merge").is_some())),
            MOp::Command { cmd, .. } => {
                let name = cmd.keys().next().unwrap_or("").to_ascii_lowercase();
                ["insert", "update", "delete", "drop", "dropdatabase", "create", "createindexes", "dropindexes", "findandmodify", "renamecollection", "collmod", "createuser", "dropuser", "updateuser", "shutdown", "killop", "compact"].contains(&name.as_str())
            }
            _ => false,
        }
    }
}

fn perr(e: ParseError) -> super::Error {
    bad(e.to_string())
}

fn args(p: &mut Parser) -> Result<Vec<Bson>, ParseError> {
    p.expect('(')?;
    let mut out = Vec::new();
    loop {
        if p.eat(')') {
            return Ok(out);
        }
        out.push(p.value()?);
        if p.eat(',') {
            continue;
        }
        p.expect(')')?;
        return Ok(out);
    }
}

fn doc_arg(a: &[Bson], i: usize, what: &str) -> Res<Doc> {
    match a.get(i) {
        None | Some(Bson::Null) | Some(Bson::Undefined) => Ok(Doc::new()),
        Some(Bson::Document(d)) => Ok(d.clone()),
        Some(_) => Err(bad(format!("{what} must be a document {{ ... }}."))),
    }
}

fn str_arg(a: &[Bson], i: usize, what: &str) -> Res<String> {
    a.get(i).and_then(|v| v.as_str()).map(String::from).ok_or_else(|| bad(format!("{what} must be a text in quotes.")))
}

fn int_arg(a: &[Bson], i: usize, what: &str) -> Res<i64> {
    a.get(i).and_then(|v| v.as_i64()).ok_or_else(|| bad(format!("{what} must be a whole number.")))
}

/// Reads one statement of the shell. `db`: the database in use.
pub fn parse_mongo(input: &str) -> Res<MOp> {
    let text = input.trim().trim_end_matches(';').trim();
    if text.is_empty() {
        return Err(bad("Type a query, e.g. db.users.find({ age: { $gt: 30 } })"));
    }
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("show ") {
        return match rest.trim() {
            "dbs" | "databases" => Ok(MOp::ShowDbs),
            "collections" | "tables" => Ok(MOp::ShowCollections),
            other => Err(bad(format!("show {other} is not known: show dbs, show collections."))),
        };
    }
    if lower.starts_with("use ") {
        let name = text[4..].trim().trim_matches(|c| c == '"' || c == '\'');
        if name.is_empty() || name.contains([' ', '/', '\\', '.', '"', '$']) {
            return Err(bad("use takes a database name."));
        }
        return Ok(MOp::Use(name.to_string()));
    }
    let mut p = Parser::new(text);
    let first = p.ident().ok_or_else(|| bad("A query starts with db. (or show / use)."))?;
    if first != "db" {
        return Err(bad(format!("A query starts with db. - '{first}' is not known.")));
    }
    if p.at_end() {
        return Ok(MOp::CurrentDb);
    }
    // the accessors: names until a call
    let mut names: Vec<String> = Vec::new();
    let mut coll: Option<String> = None;
    let method: String;
    let margs: Vec<Bson>;
    loop {
        p.ws();
        if p.eat('[') {
            let n = p.string().map_err(perr)?;
            p.expect(']').map_err(perr)?;
            names.push(n);
            continue;
        }
        if !p.eat('.') {
            return Err(bad(p.err("Expected .method(...)").to_string()));
        }
        let n = p.ident().ok_or_else(|| bad(p.err("Expected a name after the dot").to_string()))?;
        p.ws();
        if p.peek() == Some('(') {
            let a = args(&mut p).map_err(perr)?;
            if n == "getCollection" && coll.is_none() && names.is_empty() {
                coll = Some(str_arg(&a, 0, "getCollection's name")?);
                continue;
            }
            method = n;
            margs = a;
            break;
        }
        names.push(n);
    }
    if !names.is_empty() {
        let joined = names.join(".");
        coll = Some(match coll {
            Some(c) => format!("{c}.{joined}"),
            None => joined,
        });
    }
    // the chained cursor methods
    let mut chain: Vec<(String, Vec<Bson>)> = Vec::new();
    while !p.at_end() {
        if !p.eat('.') {
            return Err(bad(p.err("Unexpected text").to_string()));
        }
        let n = p.ident().ok_or_else(|| bad(p.err("Expected a method after the dot").to_string()))?;
        let a = args(&mut p).map_err(perr)?;
        chain.push((n, a));
    }
    let a = &margs;
    let op = match coll {
        None => match method.as_str() {
            "runCommand" => MOp::Command { db: None, cmd: command_arg(a)? },
            "adminCommand" => MOp::Command { db: Some("admin".into()), cmd: command_arg(a)? },
            "getCollectionNames" | "getCollectionInfos" => MOp::CollectionNames,
            "stats" => MOp::Command { db: None, cmd: Doc::new().with("dbStats", 1) },
            "dropDatabase" => MOp::Command { db: None, cmd: Doc::new().with("dropDatabase", 1) },
            "createCollection" => {
                let mut cmd = Doc::new().with("create", str_arg(a, 0, "The collection name")?);
                for (k, v) in doc_arg(a, 1, "The options")?.0 {
                    cmd.insert(k, v);
                }
                MOp::Command { db: None, cmd }
            }
            "serverStatus" => MOp::Command { db: Some("admin".into()), cmd: Doc::new().with("serverStatus", 1) },
            "currentOp" => MOp::Command { db: Some("admin".into()), cmd: Doc::new().with("currentOp", 1) },
            "hostInfo" => MOp::Command { db: Some("admin".into()), cmd: Doc::new().with("hostInfo", 1) },
            "version" => MOp::Command { db: Some("admin".into()), cmd: Doc::new().with("buildInfo", 1) },
            "aggregate" => MOp::Aggregate { coll: None, pipeline: pipeline_arg(a)? },
            "getName" => MOp::CurrentDb,
            other => return Err(bad(format!("db.{other}() is not supported here; db.runCommand({{...}}) runs any command."))),
        },
        Some(coll) => match method.as_str() {
            "find" | "findOne" => MOp::Find { coll, filter: doc_arg(a, 0, "The filter")?, projection: doc_arg(a, 1, "The projection")?, sort: Doc::new(), skip: 0, limit: if method == "findOne" { 1 } else { 0 }, one: method == "findOne", count: false },
            "aggregate" => MOp::Aggregate { coll: Some(coll), pipeline: pipeline_arg(a)? },
            "countDocuments" | "count" => MOp::Count { coll, filter: doc_arg(a, 0, "The filter")? },
            "estimatedDocumentCount" => MOp::Estimated { coll },
            "distinct" => MOp::Distinct { coll, field: str_arg(a, 0, "The field")?, filter: doc_arg(a, 1, "The filter")? },
            "insertOne" | "insert" if matches!(a.first(), Some(Bson::Document(_))) => MOp::Insert { coll, docs: vec![doc_arg(a, 0, "The document")?] },
            "insertMany" | "insert" => match a.first() {
                Some(Bson::Array(items)) => MOp::Insert { coll, docs: items.iter().map(|x| x.as_doc().cloned().ok_or_else(|| bad("insertMany takes an array of documents."))).collect::<Res<Vec<_>>>()? },
                _ => return Err(bad("insertMany takes an array of documents.")),
            },
            "updateOne" | "updateMany" => {
                let update = match a.get(1) {
                    Some(Bson::Document(d)) => {
                        if !d.keys().all(|k| k.starts_with('$')) {
                            return Err(bad("An update uses operators ($set, $inc, ...); use replaceOne to replace a document."));
                        }
                        Bson::Document(d.clone())
                    }
                    Some(Bson::Array(p)) => Bson::Array(p.clone()),
                    _ => return Err(bad(format!("{method} takes a filter and an update."))),
                };
                let opts = doc_arg(a, 2, "The options")?;
                MOp::Update { coll, filter: doc_arg(a, 0, "The filter")?, update, multi: method == "updateMany", upsert: opts.bool("upsert").unwrap_or(false) }
            }
            "replaceOne" => {
                let doc = doc_arg(a, 1, "The replacement")?;
                if doc.keys().any(|k| k.starts_with('$')) {
                    return Err(bad("A replacement cannot use $ operators."));
                }
                let opts = doc_arg(a, 2, "The options")?;
                MOp::Update { coll, filter: doc_arg(a, 0, "The filter")?, update: Bson::Document(doc), multi: false, upsert: opts.bool("upsert").unwrap_or(false) }
            }
            "deleteOne" | "deleteMany" | "remove" => MOp::Delete { coll, filter: doc_arg(a, 0, "The filter")?, many: method != "deleteOne" },
            "createIndex" | "ensureIndex" => MOp::CreateIndex { coll, keys: doc_arg(a, 0, "The keys")?, options: doc_arg(a, 1, "The options")? },
            "dropIndex" => MOp::DropIndex { coll, index: a.first().cloned().ok_or_else(|| bad("dropIndex takes the index name or its keys."))? },
            "getIndexes" | "indexes" => MOp::GetIndexes { coll },
            "drop" => MOp::Drop { coll },
            "stats" => MOp::Command { db: None, cmd: Doc::new().with("collStats", coll) },
            other => return Err(bad(format!("db.{coll}.{other}() is not supported here."))),
        },
    };
    apply_chain(op, &chain)
}

fn command_arg(a: &[Bson]) -> Res<Doc> {
    match a.first() {
        Some(Bson::Document(d)) if !d.is_empty() => Ok(d.clone()),
        Some(Bson::String(s)) => Ok(Doc::new().with(s.clone(), 1)),
        _ => Err(bad("runCommand takes a command document, e.g. db.runCommand({ ping: 1 })")),
    }
}

fn pipeline_arg(a: &[Bson]) -> Res<Vec<Bson>> {
    match a.first() {
        Some(Bson::Array(p)) => Ok(p.clone()),
        Some(Bson::Document(_)) => Ok(a.to_vec()),
        None => Ok(Vec::new()),
        _ => Err(bad("aggregate takes an array of stages.")),
    }
}

fn apply_chain(mut op: MOp, chain: &[(String, Vec<Bson>)]) -> Res<MOp> {
    for (m, a) in chain {
        match (&mut op, m.as_str()) {
            (MOp::Find { sort, .. }, "sort") => *sort = doc_arg(a, 0, "sort")?,
            (MOp::Find { limit, .. }, "limit") => *limit = int_arg(a, 0, "limit")?.abs(),
            (MOp::Find { skip, .. }, "skip") => *skip = int_arg(a, 0, "skip")?.max(0),
            (MOp::Find { projection, .. }, "projection" | "project") => *projection = doc_arg(a, 0, "projection")?,
            (MOp::Find { count, .. }, "count" | "itcount" | "size") => *count = true,
            (_, "toArray" | "pretty" | "batchSize" | "maxTimeMS" | "hint" | "allowDiskUse" | "comment" | "readPref") => {}
            (_, other) => return Err(bad(format!(".{other}() cannot follow here."))),
        }
    }
    Ok(op)
}

/// What a statement gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MResult {
    pub docs: Vec<Doc>,
    /// more documents were there (the result was cut at the console's limit)
    pub more: bool,
    pub note: String,
    /// `use` switched to this database
    pub new_db: Option<String>,
}

fn note(n: impl Into<String>) -> MResult {
    MResult { note: n.into(), ..Default::default() }
}

/// Runs a statement on database `db`; at most `max` documents come back.
pub fn run_mongo(m: &mut Mongo, db: &str, op: MOp, max: usize) -> Res<MResult> {
    Ok(match op {
        MOp::Use(d) => MResult { note: format!("switched to db {d}"), new_db: Some(d), ..Default::default() },
        MOp::CurrentDb => note(db.to_string()),
        MOp::ShowDbs => MResult { docs: m.databases()?.into_iter().map(|(n, s)| Doc::new().with("name", n).with("sizeOnDisk", Bson::Int64(s))).collect(), ..Default::default() },
        MOp::ShowCollections | MOp::CollectionNames => MResult { docs: m.collections(db)?.into_iter().map(|c| Doc::new().with("name", c.str("name").unwrap_or("")).with("type", c.str("type").unwrap_or("collection"))).collect(), ..Default::default() },
        MOp::Command { db: d, cmd } => MResult { docs: vec![m.command(d.as_deref().unwrap_or(db), cmd)?], ..Default::default() },
        MOp::Find { coll, filter, projection, sort, skip, limit, one, count } => {
            if count {
                let n = m.count(db, &coll, &filter)?;
                return Ok(MResult { docs: vec![Doc::new().with("count", Bson::Int64(n))], ..Default::default() });
            }
            let want = if limit > 0 { (limit as usize).min(max) } else { max };
            let q = super::mongo::Query { filter, projection, sort, skip, limit: want as i64 + if one { 0 } else { 1 } };
            let mut docs = m.find(db, &coll, &q)?;
            let more = docs.len() > want;
            docs.truncate(want);
            MResult { more: more && (limit == 0 || limit as usize > want), note: if one && docs.is_empty() { "null".into() } else { String::new() }, docs, ..Default::default() }
        }
        MOp::Aggregate { coll, pipeline } => {
            let (docs, more) = m.aggregate(db, coll.as_deref(), pipeline, max)?;
            MResult { docs, more, ..Default::default() }
        }
        MOp::Count { coll, filter } => note(m.count(db, &coll, &filter)?.to_string()),
        MOp::Estimated { coll } => note(m.estimated_count(db, &coll)?.to_string()),
        MOp::Distinct { coll, field, filter } => {
            let r = m.command(db, Doc::new().with("distinct", coll).with("key", field).with("query", filter))?;
            MResult { docs: vec![Doc::new().with("values", r.get("values").cloned().unwrap_or(Bson::Array(vec![])))], ..Default::default() }
        }
        MOp::Insert { coll, docs } => {
            let mut docs = docs;
            let mut ids = Vec::new();
            for d in docs.iter_mut() {
                if d.get("_id").is_none() {
                    d.0.insert(0, ("_id".into(), Bson::ObjectId(super::bson::oid_new())));
                }
                ids.push(d.get("_id").cloned().unwrap_or(Bson::Null));
            }
            let n = m.insert(db, &coll, docs)?;
            MResult { docs: vec![Doc::new().with("acknowledged", true).with("insertedCount", Bson::Int64(n)).with("insertedIds", ids)], ..Default::default() }
        }
        MOp::Update { coll, filter, update, multi, upsert } => {
            let (matched, modified, upserted) = m.update(db, &coll, filter, update, multi, upsert)?;
            MResult { docs: vec![Doc::new().with("acknowledged", true).with("matchedCount", Bson::Int64(matched)).with("modifiedCount", Bson::Int64(modified)).with("upsertedCount", Bson::Int64(upserted))], ..Default::default() }
        }
        MOp::Delete { coll, filter, many } => MResult { docs: vec![Doc::new().with("acknowledged", true).with("deletedCount", Bson::Int64(m.delete(db, &coll, filter, many)?))], ..Default::default() },
        MOp::CreateIndex { coll, keys, options } => note(m.create_index(db, &coll, keys, options)?),
        MOp::DropIndex { coll, index } => {
            m.command(db, Doc::new().with("dropIndexes", coll).with("index", index))?;
            note("ok")
        }
        MOp::GetIndexes { coll } => MResult { docs: m.indexes(db, &coll)?, ..Default::default() },
        MOp::Drop { coll } => {
            m.drop_collection(db, &coll)?;
            note("true")
        }
    })
}

/// A Redis command line: the arguments (several lines: several commands).
pub fn parse_redis(input: &str) -> Res<Vec<Vec<Vec<u8>>>> {
    let mut out = Vec::new();
    for line in input.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let a = super::resp::split_args(t).map_err(bad)?;
        if !a.is_empty() {
            out.push(a);
        }
    }
    if out.is_empty() {
        return Err(bad("Type a command, e.g. GET mykey"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> MOp {
        parse_mongo(s).unwrap_or_else(|e| panic!("{s}: {}", e.message))
    }

    #[test]
    fn shell_statements() {
        assert_eq!(p("show dbs"), MOp::ShowDbs);
        assert_eq!(p("use shop;"), MOp::Use("shop".into()));
        assert_eq!(p("db"), MOp::CurrentDb);
        match p("db.users.find({ age: { $gt: 30 } }, { name: 1 }).sort({ age: -1 }).skip(5).limit(10)") {
            MOp::Find { coll, filter, projection, sort, skip, limit, .. } => {
                assert_eq!(coll, "users");
                assert!(filter.doc("age").is_some());
                assert_eq!(projection.int("name"), Some(1));
                assert_eq!(sort.int("age"), Some(-1));
                assert_eq!((skip, limit), (5, 10));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(p("db.getCollection('a b').findOne()"), MOp::Find { coll, one: true, .. } if coll == "a b"));
        assert!(matches!(p("db['orders'].countDocuments({status: 'A'})"), MOp::Count { coll, .. } if coll == "orders"));
        assert!(matches!(p("db.system.users.find()"), MOp::Find { coll, .. } if coll == "system.users"));
        assert!(matches!(p("db.orders.aggregate([{ $match: {a: 1} }, { $group: { _id: '$b', n: { $sum: 1 } } }])"), MOp::Aggregate { pipeline, .. } if pipeline.len() == 2));
        assert!(matches!(p("db.c.insertOne({ _id: ObjectId(), at: ISODate('2024-01-01') })"), MOp::Insert { docs, .. } if docs.len() == 1));
        assert!(matches!(p("db.c.insertMany([{a: 1}, {a: 2}])"), MOp::Insert { docs, .. } if docs.len() == 2));
        assert!(matches!(p("db.c.updateMany({}, { $set: { x: 1 } }, { upsert: true })"), MOp::Update { multi: true, upsert: true, .. }));
        assert!(matches!(p("db.c.deleteOne({ a: 1 })"), MOp::Delete { many: false, .. }));
        assert!(matches!(p("db.runCommand({ ping: 1 })"), MOp::Command { db: None, .. }));
        assert!(matches!(p("db.adminCommand('listDatabases')"), MOp::Command { db: Some(d), .. } if d == "admin"));
        assert!(matches!(p("db.c.find().count()"), MOp::Find { count: true, .. }));
        assert!(matches!(p("db.c.createIndex({ a: 1 }, { unique: true })"), MOp::CreateIndex { .. }));
        assert!(p("db.c.deleteMany({})").writes());
        assert!(!p("db.c.find()").writes());
        assert!(p("db.c.aggregate([{ $out: 'x' }])").writes());
        assert!(p("db.runCommand({ drop: 'x' })").writes());
    }

    #[test]
    fn shell_errors() {
        for bad in ["", "x.find()", "db.c.find({a: })", "db.c.updateOne({}, { a: 1 })", "db.c.replaceOne({}, { $set: {a: 1} })", "db.c.nope()", "db.c.find().foo()", "use", "show x", "db.c.find() junk"] {
            assert!(parse_mongo(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn redis_lines() {
        let c = parse_redis("SET a \"b c\"\n# comment\nGET a").unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0][2], b"b c".to_vec());
        assert!(parse_redis("  ").is_err());
        assert!(parse_redis("GET \"a").is_err());
    }

    #[test]
    fn runs_on_the_fake_server() {
        let (port, _) = super::super::mongo::fake::start(None);
        let u = super::super::uri::parse_mongo(&format!("mongodb://127.0.0.1:{port}/shop")).unwrap();
        let mut m = Mongo::connect(&super::super::net::Dialer::direct(), &super::super::mongo::MongoCfg { uri: u, ..Default::default() }).unwrap();
        let r = run_mongo(&mut m, "shop", p("db.c.insertMany([{a: 1}, {a: 2}, {a: 1}])"), 50).unwrap();
        assert_eq!(r.docs[0].int("insertedCount"), Some(3));
        let r = run_mongo(&mut m, "shop", p("db.c.find({a: 1})"), 50).unwrap();
        assert_eq!(r.docs.len(), 2);
        let r = run_mongo(&mut m, "shop", p("db.c.find()"), 2).unwrap();
        assert_eq!((r.docs.len(), r.more), (2, true));
        assert_eq!(run_mongo(&mut m, "shop", p("db.c.countDocuments({a: 2})"), 50).unwrap().note, "1");
        let r = run_mongo(&mut m, "shop", p("show collections"), 50).unwrap();
        assert_eq!(r.docs[0].str("name"), Some("c"));
        let r = run_mongo(&mut m, "shop", p("use other"), 50).unwrap();
        assert_eq!(r.new_db.as_deref(), Some("other"));
        assert!(run_mongo(&mut m, "shop", p("db.runCommand({nope: 1})"), 50).is_err());
    }
}
