//! Import and export. Redis: the keys matching a pattern to JSON (type, TTL and value of each, binary text as
//! {"$base64": ...}) and back. MongoDB: a collection to a JSON array or to one document per line, in relaxed or
//! canonical extended JSON, and documents from such a file into a collection.
use super::bson::{Bson, Doc};
use super::ejson::{self, Mode};
use super::mongo::Mongo;
use super::redis::Redis;
use super::resp::Reply;
use super::rvalue;
use super::{bad, Res};
use base64::Engine;
use serde_json::{json, Map, Value as J};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

fn text(b: &[u8]) -> J {
    match std::str::from_utf8(b) {
        Ok(s) => J::String(s.to_string()),
        Err(_) => json!({ "$base64": base64::engine::general_purpose::STANDARD.encode(b) }),
    }
}

fn from_text(v: &J) -> Res<Vec<u8>> {
    match v {
        J::String(s) => Ok(s.as_bytes().to_vec()),
        J::Object(o) if o.contains_key("$base64") => base64::engine::general_purpose::STANDARD.decode(o["$base64"].as_str().unwrap_or("")).map_err(|_| bad("Bad $base64 value")),
        J::Number(n) => Ok(n.to_string().into_bytes()),
        J::Bool(b) => Ok(b.to_string().into_bytes()),
        _ => Err(bad("Expected a text value")),
    }
}

fn bytes(r: &Reply) -> Vec<u8> {
    r.bytes().map(|x| x.to_vec()).unwrap_or_else(|| r.text().unwrap_or_default().into_bytes())
}

/// One key as JSON (None when it vanished meanwhile).
pub fn redis_entry(c: &mut Redis, key: &[u8]) -> Res<Option<J>> {
    let info = c.key_infos(&[key.to_vec()], false)?;
    let Some(info) = info.into_iter().next() else { return Ok(None) };
    if info.type_ == "none" {
        return Ok(None);
    }
    let k = key.to_vec();
    let value = match info.type_.as_str() {
        "string" => text(&bytes(&c.call(&[&b"GET"[..], key])?)),
        "hash" => {
            let pairs: Vec<(Vec<u8>, Vec<u8>)> = c.call(&[&b"HGETALL"[..], key])?.pairs().iter().map(|(f, v)| (bytes(f), bytes(v))).collect();
            if pairs.iter().all(|(f, _)| std::str::from_utf8(f).is_ok()) {
                let mut m = Map::new();
                for (f, v) in pairs {
                    m.insert(String::from_utf8_lossy(&f).into_owned(), text(&v));
                }
                J::Object(m)
            } else {
                J::Array(pairs.iter().map(|(f, v)| json!([text(f), text(v)])).collect())
            }
        }
        "list" => J::Array(c.call(&[b"LRANGE".to_vec(), k, b"0".to_vec(), b"-1".to_vec()])?.items().iter().map(|x| text(&bytes(x))).collect()),
        "set" => J::Array(c.call(&[&b"SMEMBERS"[..], key])?.items().iter().map(|x| text(&bytes(x))).collect()),
        "zset" => J::Array(rvalue::zset_pairs(&c.call(&[b"ZRANGE".to_vec(), k, b"0".to_vec(), b"-1".to_vec(), b"WITHSCORES".to_vec()])?).iter().map(|(m, s)| json!([text(m), if s.is_finite() { json!(s) } else { json!(rvalue::score_text(*s)) }])).collect()),
        "stream" => J::Array(
            rvalue::stream_entries(&c.call(&[b"XRANGE".to_vec(), k, b"-".to_vec(), b"+".to_vec()])?)
                .iter()
                .map(|(id, f)| json!({ "id": id, "fields": f.iter().map(|(a, b)| json!([text(a), text(b)])).collect::<Vec<_>>() }))
                .collect(),
        ),
        "ReJSON-RL" => J::String(c.call(&[&b"JSON.GET"[..], key])?.text().unwrap_or_default()),
        other => return Err(bad(format!("Keys of type {other} cannot be exported."))),
    };
    Ok(Some(json!({ "key": text(key), "type": info.type_, "ttl": info.ttl_ms, "value": value })))
}

/// Exports the keys matching `pattern` to `out`: a JSON array, one key per line. Returns how many.
pub fn export_redis(c: &mut Redis, pattern: &str, out: &mut dyn Write, abort: &AtomicBool, progress: &dyn Fn(usize)) -> Res<usize> {
    let mut cursor = "0".to_string();
    let mut n = 0;
    let w = |out: &mut dyn Write, s: &str| out.write_all(s.as_bytes()).map_err(|e| super::Error::new(500, format!("Cannot write the file: {e}")));
    w(out, "[")?;
    loop {
        if abort.load(Ordering::SeqCst) {
            return Err(bad("Stopped."));
        }
        let (next, keys) = c.scan(&cursor, pattern, 500, "")?;
        for k in keys {
            if let Some(e) = redis_entry(c, &k)? {
                w(out, if n == 0 { "\n" } else { ",\n" })?;
                w(out, &e.to_string())?;
                n += 1;
                if n % 200 == 0 {
                    progress(n);
                }
            }
        }
        if next == "0" {
            break;
        }
        cursor = next;
    }
    w(out, "\n]\n")?;
    Ok(n)
}

/// The entries of an export: a JSON array, {"keys": [...]}, or one object per line.
pub fn redis_entries(text: &str) -> Res<Vec<J>> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(v) = serde_json::from_str::<J>(t) {
        return match v {
            J::Array(a) => Ok(a),
            J::Object(mut o) if o.get("keys").is_some_and(|k| k.is_array()) => Ok(o.remove("keys").and_then(|k| k.as_array().cloned()).unwrap_or_default()),
            J::Object(o) => Ok(vec![J::Object(o)]),
            _ => Err(bad("The file holds no keys.")),
        };
    }
    t.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str::<J>(l.trim().trim_end_matches(',')).map_err(|e| bad(format!("Line {}: {e}", i + 1)))).collect()
}

/// Writes one entry. `replace`: an existing key is replaced, else skipped. True when written.
pub fn import_redis_entry(c: &mut Redis, e: &J, replace: bool) -> Res<bool> {
    let key = from_text(&e["key"]).map_err(|_| bad("An entry has no key."))?;
    let type_ = e["type"].as_str().ok_or_else(|| bad("An entry has no type."))?;
    if c.call(&[&b"EXISTS"[..], &key])?.int().unwrap_or(0) > 0 {
        if !replace {
            return Ok(false);
        }
        c.call(&[&b"DEL"[..], &key])?;
    }
    let v = &e["value"];
    let cmd = |name: &str| vec![name.as_bytes().to_vec(), key.clone()];
    let push_chunks = |c: &mut Redis, name: &str, items: Vec<Vec<u8>>| -> Res<()> {
        for chunk in items.chunks(500) {
            let mut a = cmd(name);
            a.extend(chunk.iter().cloned());
            c.call(&a)?;
        }
        Ok(())
    };
    match type_ {
        "string" => {
            c.call(&[b"SET".to_vec(), key.clone(), from_text(v)?])?;
        }
        "hash" => {
            let mut flat = Vec::new();
            match v {
                J::Object(o) => {
                    for (f, x) in o {
                        flat.push(f.as_bytes().to_vec());
                        flat.push(from_text(x)?);
                    }
                }
                J::Array(a) => {
                    for p in a {
                        flat.push(from_text(&p[0])?);
                        flat.push(from_text(&p[1])?);
                    }
                }
                _ => return Err(bad("A hash is an object of fields.")),
            }
            for chunk in flat.chunks(1000) {
                let mut a = cmd("HSET");
                a.extend(chunk.iter().cloned());
                c.call(&a)?;
            }
        }
        "list" | "set" => {
            let items = v.as_array().ok_or_else(|| bad("A list or a set is an array."))?.iter().map(from_text).collect::<Res<Vec<_>>>()?;
            push_chunks(c, if type_ == "list" { "RPUSH" } else { "SADD" }, items)?;
        }
        "zset" => {
            let mut flat = Vec::new();
            for p in v.as_array().ok_or_else(|| bad("A sorted set is an array of [member, score]."))? {
                let score = match &p[1] {
                    J::Number(n) => rvalue::score_text(n.as_f64().unwrap_or(0.0)),
                    J::String(s) => s.clone(),
                    _ => return Err(bad("A score must be a number.")),
                };
                flat.push(score.into_bytes());
                flat.push(from_text(&p[0])?);
            }
            for chunk in flat.chunks(1000) {
                let mut a = cmd("ZADD");
                a.extend(chunk.iter().cloned());
                c.call(&a)?;
            }
        }
        "stream" => {
            for entry in v.as_array().ok_or_else(|| bad("A stream is an array of entries."))? {
                let mut a = cmd("XADD");
                a.push(entry["id"].as_str().unwrap_or("*").as_bytes().to_vec());
                for p in entry["fields"].as_array().cloned().unwrap_or_default() {
                    a.push(from_text(&p[0])?);
                    a.push(from_text(&p[1])?);
                }
                if a.len() > 3 {
                    c.call(&a)?;
                }
            }
        }
        "ReJSON-RL" => {
            c.call(&[b"JSON.SET".to_vec(), key.clone(), b"$".to_vec(), from_text(v)?])?;
        }
        other => return Err(bad(format!("Keys of type {other} cannot be imported."))),
    }
    let ttl = e["ttl"].as_i64().unwrap_or(-1);
    if ttl > 0 {
        c.call(&[b"PEXPIRE".to_vec(), key, ttl.to_string().into_bytes()])?;
    }
    Ok(true)
}

/// Imports entries: (written, skipped).
pub fn import_redis(c: &mut Redis, entries: &[J], replace: bool, abort: &AtomicBool, progress: &dyn Fn(usize)) -> Res<(usize, usize)> {
    let (mut done, mut skipped) = (0, 0);
    for (i, e) in entries.iter().enumerate() {
        if abort.load(Ordering::SeqCst) {
            return Err(bad(format!("Stopped after {done} keys.")));
        }
        if import_redis_entry(c, e, replace).map_err(|x| bad(format!("Entry {}: {}", i + 1, x.message)))? {
            done += 1;
        } else {
            skipped += 1;
        }
        if (i + 1) % 200 == 0 {
            progress(i + 1);
        }
    }
    Ok((done, skipped))
}

// ---------- MongoDB ----------

/// Exports the documents of a collection that match `filter`. lines: one document per line (else a JSON array).
pub fn export_mongo(m: &mut Mongo, db: &str, coll: &str, filter: Doc, mode: Mode, lines: bool, out: &mut dyn Write, abort: &AtomicBool, progress: &dyn Fn(usize)) -> Res<usize> {
    let cmd = Doc::new().with("find", coll).with("filter", filter).with("batchSize", 1000);
    let mut n = 0usize;
    let werr = |e: std::io::Error| super::Error::new(500, format!("Cannot write the file: {e}"));
    if !lines {
        out.write_all(b"[").map_err(werr)?;
    }
    m.for_each(db, cmd, &mut |d| {
        if abort.load(Ordering::SeqCst) {
            return Err(bad("Stopped."));
        }
        let t = ejson::write_doc(&d, mode, None);
        let sep: &[u8] = if lines { b"" } else if n == 0 { b"\n" } else { b",\n" };
        out.write_all(sep).and_then(|_| out.write_all(t.as_bytes())).and_then(|_| if lines { out.write_all(b"\n") } else { Ok(()) }).map_err(werr)?;
        n += 1;
        if n % 1000 == 0 {
            progress(n);
        }
        Ok(())
    })?;
    if !lines {
        out.write_all(if n == 0 { b"]\n" } else { b"\n]\n" }).map_err(werr)?;
    }
    Ok(n)
}

/// How documents are written into a collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// inserted (a document whose _id exists fails)
    Insert,
    /// replaced by _id, inserted when new
    Upsert,
}

/// Imports documents in batches: how many were written.
pub fn import_mongo(m: &mut Mongo, db: &str, coll: &str, docs: Vec<Doc>, mode: ImportMode, abort: &AtomicBool, progress: &dyn Fn(usize)) -> Res<usize> {
    let mut n = 0;
    match mode {
        ImportMode::Insert => {
            for chunk in docs.chunks(1000) {
                if abort.load(Ordering::SeqCst) {
                    return Err(bad(format!("Stopped after {n} documents.")));
                }
                m.insert(db, coll, chunk.to_vec()).map_err(|e| bad(format!("After {n} documents: {}", e.message)))?;
                n += chunk.len();
                progress(n);
            }
        }
        ImportMode::Upsert => {
            for d in docs {
                if abort.load(Ordering::SeqCst) {
                    return Err(bad(format!("Stopped after {n} documents.")));
                }
                match d.get("_id").cloned() {
                    Some(id) => {
                        m.update(db, coll, Doc::new().with("_id", id), Bson::Document(d), false, true)?;
                    }
                    None => {
                        m.insert(db, coll, vec![d])?;
                    }
                }
                n += 1;
                if n % 500 == 0 {
                    progress(n);
                }
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::super::net::Dialer;
    use super::super::redis::{fake, RedisCfg};
    use super::*;

    #[test]
    fn redis_round_trip() {
        let (port, _) = fake::start(None, true);
        let cfg = RedisCfg { host: "127.0.0.1".into(), port, ..Default::default() };
        let mut c = Redis::connect(&Dialer::direct(), &cfg).unwrap();
        c.call(&[&b"SET"[..], b"app:bin", b"\x00\xffraw"]).unwrap();
        c.call(&["SET", "app:s", "text"]).unwrap();
        c.call(&["PEXPIRE", "app:s", "500000"]).unwrap();
        c.call(&["HSET", "app:h", "f", "v", "g", "w"]).unwrap();
        c.call(&["RPUSH", "app:l", "1", "2", "3"]).unwrap();
        c.call(&["SADD", "app:set", "x", "y"]).unwrap();
        c.call(&["ZADD", "app:z", "1.5", "m", "3", "n"]).unwrap();
        c.call(&["XADD", "app:x", "*", "f", "v"]).unwrap();
        c.call(&["SET", "other", "no"]).unwrap();
        let mut out = Vec::new();
        let n = export_redis(&mut c, "app:*", &mut out, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(n, 7);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"$base64\""));
        let entries = redis_entries(&text).unwrap();
        assert_eq!(entries.len(), 7);
        // into an empty server
        let (port2, data2) = fake::start(None, true);
        let mut c2 = Redis::connect(&Dialer::direct(), &RedisCfg { port: port2, ..cfg.clone() }).unwrap();
        c2.call(&["SET", "app:s", "old"]).unwrap();
        let (done, skipped) = import_redis(&mut c2, &entries, false, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!((done, skipped), (6, 1));
        assert_eq!(c2.call(&["GET", "app:s"]).unwrap().text().as_deref(), Some("old"));
        let (done, _) = import_redis(&mut c2, &entries, true, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(done, 7);
        assert_eq!(c2.call(&["GET", "app:bin"]).unwrap(), Reply::Bulk(b"\x00\xffraw".to_vec()));
        assert!(c2.call(&["PTTL", "app:s"]).unwrap().int().unwrap() > 400_000);
        assert_eq!(c2.call(&["LRANGE", "app:l", "0", "-1"]).unwrap().items().len(), 3);
        assert_eq!(rvalue::zset_pairs(&c2.call(&["ZRANGE", "app:z", "0", "-1", "WITHSCORES"]).unwrap()), vec![(b"m".to_vec(), 1.5), (b"n".to_vec(), 3.0)]);
        assert_eq!(data2.lock().unwrap().dbs[&0].len(), 7);
        // exported again, the same
        let mut again = Vec::new();
        export_redis(&mut c2, "app:*", &mut again, &AtomicBool::new(false), &|_| {}).unwrap();
        let strip = |v: Vec<J>| v.into_iter().map(|mut e| {
            e["ttl"] = json!(e["ttl"].as_i64().unwrap_or(-1) > 0);
            e
        }).collect::<Vec<_>>();
        let mut a = strip(redis_entries(&String::from_utf8(again).unwrap()).unwrap());
        let mut b = strip(entries);
        a.sort_by_key(|e| e["key"].to_string());
        b.sort_by_key(|e| e["key"].to_string());
        assert_eq!(a, b);
        // lines and the wrapped form read too
        assert_eq!(redis_entries("{\"key\":\"a\",\"type\":\"string\",\"value\":\"1\"}\n{\"key\":\"b\",\"type\":\"string\",\"value\":\"2\"}").unwrap().len(), 2);
        assert_eq!(redis_entries("{\"keys\": [{\"key\":\"a\"}]}").unwrap().len(), 1);
        assert!(import_redis_entry(&mut c2, &json!({"key": "q", "type": "weird", "value": 1}), true).is_err());
    }

    #[test]
    fn mongo_round_trip() {
        let (port, _) = super::super::mongo::fake::start(None);
        let u = super::super::uri::parse_mongo(&format!("mongodb://127.0.0.1:{port}/shop")).unwrap();
        let mut m = Mongo::connect(&Dialer::direct(), &super::super::mongo::MongoCfg { uri: u, ..Default::default() }).unwrap();
        let docs: Vec<Doc> = (0..2500).map(|i| Doc::new().with("_id", i).with("at", Bson::DateTime(i as i64 * 1000)).with("big", Bson::Int64(1 << 40)).with("tag", if i % 2 == 0 { "a" } else { "b" })).collect();
        assert_eq!(import_mongo(&mut m, "shop", "src", docs.clone(), ImportMode::Insert, &AtomicBool::new(false), &|_| {}).unwrap(), 2500);
        for (mode, lines) in [(Mode::Relaxed, false), (Mode::Canonical, true), (Mode::Relaxed, true)] {
            let mut out = Vec::new();
            let n = export_mongo(&mut m, "shop", "src", Doc::new(), mode, lines, &mut out, &AtomicBool::new(false), &|_| {}).unwrap();
            assert_eq!(n, 2500);
            let text = String::from_utf8(out).unwrap();
            let back = ejson::parse_many(&text).unwrap();
            assert_eq!(back, docs, "{mode:?} {lines}");
            let target = format!("dst{lines}{mode:?}");
            import_mongo(&mut m, "shop", &target, back, ImportMode::Insert, &AtomicBool::new(false), &|_| {}).unwrap();
            assert_eq!(m.estimated_count("shop", &target).unwrap(), 2500);
        }
        let mut out = Vec::new();
        assert_eq!(export_mongo(&mut m, "shop", "src", Doc::new().with("tag", "a"), Mode::Relaxed, false, &mut out, &AtomicBool::new(false), &|_| {}).unwrap(), 1250);
        // upsert replaces by _id
        let changed = vec![Doc::new().with("_id", 1).with("tag", "z")];
        import_mongo(&mut m, "shop", "src", changed, ImportMode::Upsert, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(m.count("shop", "src", &Doc::new().with("tag", "z")).unwrap(), 1);
        assert!(import_mongo(&mut m, "shop", "src", vec![Doc::new().with("_id", 2)], ImportMode::Insert, &AtomicBool::new(false), &|_| {}).is_err());
        let mut empty = Vec::new();
        export_mongo(&mut m, "shop", "nothing", Doc::new(), Mode::Relaxed, false, &mut empty, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(String::from_utf8(empty).unwrap(), "[]\n");
    }
}
