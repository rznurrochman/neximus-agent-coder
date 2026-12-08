//! The value of a Redis key, read in pages (strings up to a size, hashes and sets by HSCAN / SSCAN, lists and
//! sorted sets by index, streams by id), and the changes the browser makes item by item.
use super::redis::Redis;
use super::resp::Reply;
use super::{bad, Res};

/// Items per page of a hash, list, set, sorted set or stream.
pub const PAGE: i64 = 200;
/// Strings longer than this are shown cut (and cannot be edited).
pub const MAX_STRING: i64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum RValue {
    /// the bytes (all of them, or the first MAX_STRING) and the whole length
    Str { bytes: Vec<u8>, total: i64 },
    Hash { items: Vec<(Vec<u8>, Vec<u8>)>, cursor: String, total: i64 },
    List { items: Vec<Vec<u8>>, start: i64, total: i64 },
    Set { items: Vec<Vec<u8>>, cursor: String, total: i64 },
    ZSet { items: Vec<(Vec<u8>, f64)>, start: i64, total: i64 },
    /// entries (id, fields), the whole length, the last id read (for the next page)
    Stream { items: Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>, total: i64, last: Option<String> },
    /// a RedisJSON document as text
    Json(String),
    /// a type the browser cannot show (module types)
    Other(String),
}

impl RValue {
    /// More can be loaded after what is here.
    pub fn has_more(&self) -> bool {
        match self {
            RValue::Hash { cursor, .. } | RValue::Set { cursor, .. } => cursor != "0",
            RValue::List { items, start, total } => start + (items.len() as i64) < *total,
            RValue::ZSet { items, start, total } => start + (items.len() as i64) < *total,
            RValue::Stream { items, total, .. } => (items.len() as i64) < *total,
            _ => false,
        }
    }
    pub fn count(&self) -> usize {
        match self {
            RValue::Hash { items, .. } => items.len(),
            RValue::List { items, .. } | RValue::Set { items, .. } => items.len(),
            RValue::ZSet { items, .. } => items.len(),
            RValue::Stream { items, .. } => items.len(),
            _ => 1,
        }
    }
}

fn b(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn bytes(r: &Reply) -> Vec<u8> {
    r.bytes().map(|x| x.to_vec()).unwrap_or_else(|| r.text().unwrap_or_default().into_bytes())
}

/// Reads the first page of a key's value.
pub fn read(c: &mut Redis, key: &[u8], type_: &str) -> Res<RValue> {
    Ok(match type_ {
        "string" => {
            let total = c.call(&[&b"STRLEN"[..], key])?.int().unwrap_or(0);
            let r = if total > MAX_STRING { c.call(&[b("GETRANGE"), key.to_vec(), b("0"), (MAX_STRING - 1).to_string().into_bytes()])? } else { c.call(&[&b"GET"[..], key])? };
            RValue::Str { bytes: bytes(&r), total }
        }
        "hash" | "set" => {
            let total = c.call(&[if type_ == "hash" { &b"HLEN"[..] } else { &b"SCARD"[..] }, key])?.int().unwrap_or(0);
            let empty = if type_ == "hash" { RValue::Hash { items: vec![], cursor: "0".into(), total } } else { RValue::Set { items: vec![], cursor: "0".into(), total } };
            more(c, key, &empty, true)?
        }
        "list" => {
            let total = c.call(&[&b"LLEN"[..], key])?.int().unwrap_or(0);
            more(c, key, &RValue::List { items: vec![], start: 0, total }, true)?
        }
        "zset" => {
            let total = c.call(&[&b"ZCARD"[..], key])?.int().unwrap_or(0);
            more(c, key, &RValue::ZSet { items: vec![], start: 0, total }, true)?
        }
        "stream" => {
            let total = c.call(&[&b"XLEN"[..], key])?.int().unwrap_or(0);
            more(c, key, &RValue::Stream { items: vec![], total, last: None }, true)?
        }
        "ReJSON-RL" => RValue::Json(c.call(&[&b"JSON.GET"[..], key])?.text().unwrap_or_default()),
        other => RValue::Other(other.to_string()),
    })
}

/// The value with the next page added (`first`: the first page of an empty value).
pub fn more(c: &mut Redis, key: &[u8], v: &RValue, first: bool) -> Res<RValue> {
    Ok(match v {
        RValue::Hash { .. } | RValue::Set { .. } => scan_more(c, key, v, first)?,
        RValue::List { items, start, total } => {
            let from = start + items.len() as i64;
            let r = c.call(&[b("LRANGE"), key.to_vec(), b(&from.to_string()), b(&(from + PAGE - 1).to_string())])?;
            let mut all = items.clone();
            all.extend(r.items().iter().map(bytes));
            RValue::List { items: all, start: *start, total: *total }
        }
        RValue::ZSet { items, start, total } => {
            let from = start + items.len() as i64;
            let r = c.call(&[b("ZRANGE"), key.to_vec(), b(&from.to_string()), b(&(from + PAGE - 1).to_string()), b("WITHSCORES")])?;
            let mut all = items.clone();
            all.extend(zset_pairs(&r));
            RValue::ZSet { items: all, start: *start, total: *total }
        }
        RValue::Stream { items, total, last } => {
            let start = match last {
                Some(id) => format!("({id}"),
                None => "-".into(),
            };
            let r = c.call(&[b("XRANGE"), key.to_vec(), b(&start), b("+"), b("COUNT"), b(&PAGE.to_string())])?;
            let mut all = items.clone();
            all.extend(stream_entries(&r));
            let last = all.last().map(|e| e.0.clone()).or(last.clone());
            RValue::Stream { items: all, total: *total, last }
        }
        other => other.clone(),
    })
}

fn scan_more(c: &mut Redis, key: &[u8], v: &RValue, first: bool) -> Res<RValue> {
    let (hash, cursor, total) = match v {
        RValue::Hash { cursor, total, .. } => (true, cursor.clone(), *total),
        RValue::Set { cursor, total, .. } => (false, cursor.clone(), *total),
        _ => return Ok(v.clone()),
    };
    let mut cur = if first { "0".to_string() } else { cursor };
    let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut members: Vec<Vec<u8>> = Vec::new();
    loop {
        let r = c.call(&[if hash { b("HSCAN") } else { b("SSCAN") }, key.to_vec(), b(&cur), b("COUNT"), b(&PAGE.to_string())])?;
        let it = r.items();
        if it.len() != 2 {
            return Err(bad("Unexpected scan reply"));
        }
        cur = it[0].text().unwrap_or_else(|| "0".into());
        if hash {
            pairs.extend(it[1].pairs().iter().map(|(f, v)| (bytes(f), bytes(v))));
        } else {
            members.extend(it[1].items().iter().map(bytes));
        }
        if cur == "0" || pairs.len() as i64 >= PAGE || members.len() as i64 >= PAGE {
            break;
        }
    }
    Ok(match v {
        RValue::Hash { items, .. } => {
            let mut all = if first { Vec::new() } else { items.clone() };
            for p in pairs {
                // a SCAN may give an item twice
                if !all.iter().any(|(f, _)| *f == p.0) {
                    all.push(p);
                }
            }
            RValue::Hash { items: all, cursor: cur, total }
        }
        RValue::Set { items, .. } => {
            let mut all = if first { Vec::new() } else { items.clone() };
            for m in members {
                if !all.contains(&m) {
                    all.push(m);
                }
            }
            RValue::Set { items: all, cursor: cur, total }
        }
        _ => v.clone(),
    })
}

/// ZRANGE ... WITHSCORES in RESP2 (flat) or RESP3 (pairs).
pub fn zset_pairs(r: &Reply) -> Vec<(Vec<u8>, f64)> {
    let items = r.items();
    if items.first().is_some_and(|x| matches!(x, Reply::Array(_))) {
        return items.iter().filter_map(|p| {
            let p = p.items();
            Some((bytes(p.first()?), p.get(1)?.float()?))
        }).collect();
    }
    items.chunks(2).filter(|c| c.len() == 2).map(|c| (bytes(&c[0]), c[1].float().unwrap_or(0.0))).collect()
}

pub fn stream_entries(r: &Reply) -> Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)> {
    r.items()
        .iter()
        .filter_map(|e| {
            let e = e.items();
            let id = e.first()?.text()?;
            let fields = e.get(1).map(|f| f.pairs().iter().map(|(k, v)| (bytes(k), bytes(v))).collect()).unwrap_or_default();
            Some((id, fields))
        })
        .collect()
}

// ---------- changes ----------

/// Sets a string keeping its TTL (SET KEEPTTL, or PTTL + SET + PEXPIRE before Redis 6).
pub fn set_string(c: &mut Redis, key: &[u8], value: &[u8]) -> Res<()> {
    match c.cmd(&[&b"SET"[..], key, value, b"KEEPTTL"])? {
        Reply::Error(e) if e.contains("syntax") => {
            let ttl = c.call(&[&b"PTTL"[..], key])?.int().unwrap_or(-1);
            c.call(&[&b"SET"[..], key, value])?;
            if ttl > 0 {
                c.call(&[b("PEXPIRE"), key.to_vec(), b(&ttl.to_string())])?;
            }
            Ok(())
        }
        Reply::Error(e) => Err(bad(e)),
        _ => Ok(()),
    }
}

/// One change to an item of a collection.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// hash: (old field when renamed, field, value)
    HashSet(Option<Vec<u8>>, Vec<u8>, Vec<u8>),
    HashDel(Vec<u8>),
    ListSet(i64, Vec<u8>),
    /// (at the head, value)
    ListPush(bool, Vec<u8>),
    ListDel(i64),
    /// (old member when replaced, member)
    SetAdd(Option<Vec<u8>>, Vec<u8>),
    SetDel(Vec<u8>),
    /// (old member when renamed, member, score)
    ZAdd(Option<Vec<u8>>, Vec<u8>, f64),
    ZDel(Vec<u8>),
    /// (id or "*", fields)
    XAdd(String, Vec<(Vec<u8>, Vec<u8>)>),
    XDel(String),
}

pub fn apply(c: &mut Redis, key: &[u8], ch: &Change) -> Res<()> {
    let k = key.to_vec();
    match ch {
        Change::HashSet(old, f, v) => {
            c.call(&[b("HSET"), k.clone(), f.clone(), v.clone()])?;
            if let Some(o) = old.as_ref().filter(|o| *o != f) {
                c.call(&[b("HDEL"), k, o.clone()])?;
            }
        }
        Change::HashDel(f) => {
            c.call(&[b("HDEL"), k, f.clone()])?;
        }
        Change::ListSet(i, v) => {
            c.call(&[b("LSET"), k, b(&i.to_string()), v.clone()])?;
        }
        Change::ListPush(head, v) => {
            c.call(&[b(if *head { "LPUSH" } else { "RPUSH" }), k, v.clone()])?;
        }
        Change::ListDel(i) => {
            // a marker no one else writes, then removed by value
            let marker = format!("__neximus_deleted_{}__", super::records::uuid());
            c.call(&[b("LSET"), k.clone(), b(&i.to_string()), b(&marker)])?;
            c.call(&[b("LREM"), k, b("1"), b(&marker)])?;
        }
        Change::SetAdd(old, m) => {
            c.call(&[b("SADD"), k.clone(), m.clone()])?;
            if let Some(o) = old.as_ref().filter(|o| *o != m) {
                c.call(&[b("SREM"), k, o.clone()])?;
            }
        }
        Change::SetDel(m) => {
            c.call(&[b("SREM"), k, m.clone()])?;
        }
        Change::ZAdd(old, m, score) => {
            c.call(&[b("ZADD"), k.clone(), b(&score_text(*score)), m.clone()])?;
            if let Some(o) = old.as_ref().filter(|o| *o != m) {
                c.call(&[b("ZREM"), k, o.clone()])?;
            }
        }
        Change::ZDel(m) => {
            c.call(&[b("ZREM"), k, m.clone()])?;
        }
        Change::XAdd(id, fields) => {
            if fields.is_empty() {
                return Err(bad("A stream entry needs at least one field."));
            }
            let mut args = vec![b("XADD"), k, b(if id.trim().is_empty() { "*" } else { id.trim() })];
            for (f, v) in fields {
                args.push(f.clone());
                args.push(v.clone());
            }
            c.call(&args)?;
        }
        Change::XDel(id) => {
            c.call(&[b("XDEL"), k, b(id)])?;
        }
    }
    Ok(())
}

pub fn score_text(f: f64) -> String {
    if f.is_infinite() {
        if f > 0.0 { "+inf".into() } else { "-inf".into() }
    } else {
        format!("{f}")
    }
}

/// Creates a key of a type with its first item. `a`, `b`: string value / hash field + value / list item /
/// set member / zset member + score / stream field + value.
pub fn create(c: &mut Redis, key: &[u8], type_: &str, a: &[u8], b2: &[u8], ttl_s: Option<i64>) -> Res<()> {
    if c.call(&[&b"EXISTS"[..], key])?.int().unwrap_or(0) > 0 {
        return Err(super::Error::new(409, "A key with this name already exists."));
    }
    let k = key.to_vec();
    match type_ {
        "string" => {
            c.call(&[b("SET"), k.clone(), a.to_vec()])?;
        }
        "hash" => {
            c.call(&[b("HSET"), k.clone(), a.to_vec(), b2.to_vec()])?;
        }
        "list" => {
            c.call(&[b("RPUSH"), k.clone(), a.to_vec()])?;
        }
        "set" => {
            c.call(&[b("SADD"), k.clone(), a.to_vec()])?;
        }
        "zset" => {
            let score: f64 = String::from_utf8_lossy(b2).trim().parse().map_err(|_| bad("The score must be a number."))?;
            c.call(&[b("ZADD"), k.clone(), b(&score_text(score)), a.to_vec()])?;
        }
        "stream" => {
            c.call(&[b("XADD"), k.clone(), b("*"), a.to_vec(), b2.to_vec()])?;
        }
        "ReJSON-RL" => {
            c.call(&[b("JSON.SET"), k.clone(), b("$"), a.to_vec()])?;
        }
        other => return Err(bad(format!("Cannot create a key of type {other}."))),
    }
    if let Some(t) = ttl_s.filter(|t| *t > 0) {
        c.call(&[b("EXPIRE"), k, b(&t.to_string())])?;
    }
    Ok(())
}

/// Renames a key; refuses to overwrite one unless `replace`.
pub fn rename(c: &mut Redis, from: &[u8], to: &[u8], replace: bool) -> Res<()> {
    if from == to {
        return Ok(());
    }
    if replace {
        c.call(&[&b"RENAME"[..], from, to])?;
        return Ok(());
    }
    if c.call(&[&b"RENAMENX"[..], from, to])?.int() == Some(0) {
        return Err(super::Error::new(409, "A key with the new name already exists."));
    }
    Ok(())
}

/// Sets the TTL in seconds, or removes it (None).
pub fn set_ttl(c: &mut Redis, key: &[u8], secs: Option<i64>) -> Res<()> {
    match secs {
        None => c.call(&[&b"PERSIST"[..], key])?,
        Some(s) if s > 0 => c.call(&[b("PEXPIRE"), key.to_vec(), b(&(s * 1000).to_string())])?,
        Some(_) => return Err(bad("The TTL must be at least one second.")),
    };
    Ok(())
}

/// Deletes keys (UNLINK, DEL on servers before 4). Returns how many were deleted.
pub fn delete(c: &mut Redis, keys: &[Vec<u8>]) -> Res<i64> {
    let mut n = 0;
    for chunk in keys.chunks(500) {
        let mut args = vec![b("UNLINK")];
        args.extend(chunk.iter().cloned());
        n += match c.cmd(&args)? {
            Reply::Error(e) if e.contains("unknown command") => {
                args[0] = b("DEL");
                c.call(&args)?.int().unwrap_or(0)
            }
            Reply::Error(e) => return Err(bad(e)),
            r => r.int().unwrap_or(0),
        };
    }
    Ok(n)
}

/// JSON text pretty printed when it is JSON, else None.
pub fn pretty_json(b: &[u8]) -> Option<String> {
    let t = std::str::from_utf8(b).ok()?.trim();
    if !(t.starts_with('{') || t.starts_with('[')) {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(t).ok()?;
    serde_json::to_string_pretty(&v).ok()
}

#[cfg(test)]
mod tests {
    use super::super::net::Dialer;
    use super::super::redis::{fake, RedisCfg};
    use super::*;

    fn client() -> Redis {
        let (port, _) = fake::start(None, true);
        Redis::connect(&Dialer::direct(), &RedisCfg { host: "127.0.0.1".into(), port, ..Default::default() }).unwrap()
    }

    #[test]
    fn every_type_reads_and_changes() {
        let mut c = client();
        create(&mut c, b"s", "string", b"{\"a\":1}", b"", Some(100)).unwrap();
        assert!(create(&mut c, b"s", "string", b"x", b"", None).is_err());
        assert_eq!(read(&mut c, b"s", "string").unwrap(), RValue::Str { bytes: b"{\"a\":1}".to_vec(), total: 7 });
        set_string(&mut c, b"s", b"new").unwrap();
        assert!(c.call(&["PTTL", "s"]).unwrap().int().unwrap() > 0, "the TTL stays");

        create(&mut c, b"h", "hash", b"f", b"v", None).unwrap();
        apply(&mut c, b"h", &Change::HashSet(Some(b"f".to_vec()), b"g".to_vec(), b"w".to_vec())).unwrap();
        assert_eq!(read(&mut c, b"h", "hash").unwrap(), RValue::Hash { items: vec![(b"g".to_vec(), b"w".to_vec())], cursor: "0".into(), total: 1 });

        create(&mut c, b"l", "list", b"a", b"", None).unwrap();
        for v in ["b", "c"] {
            apply(&mut c, b"l", &Change::ListPush(false, v.as_bytes().to_vec())).unwrap();
        }
        apply(&mut c, b"l", &Change::ListSet(0, b"A".to_vec())).unwrap();
        apply(&mut c, b"l", &Change::ListDel(1)).unwrap();
        assert_eq!(read(&mut c, b"l", "list").unwrap(), RValue::List { items: vec![b"A".to_vec(), b"c".to_vec()], start: 0, total: 2 });

        create(&mut c, b"st", "set", b"x", b"", None).unwrap();
        apply(&mut c, b"st", &Change::SetAdd(Some(b"x".to_vec()), b"y".to_vec())).unwrap();
        assert!(matches!(read(&mut c, b"st", "set").unwrap(), RValue::Set { items, .. } if items == vec![b"y".to_vec()]));

        create(&mut c, b"z", "zset", b"m", b"2.5", None).unwrap();
        apply(&mut c, b"z", &Change::ZAdd(None, b"n".to_vec(), 1.0)).unwrap();
        assert_eq!(read(&mut c, b"z", "zset").unwrap(), RValue::ZSet { items: vec![(b"n".to_vec(), 1.0), (b"m".to_vec(), 2.5)], start: 0, total: 2 });
        assert!(create(&mut c, b"z2", "zset", b"m", b"abc", None).is_err());

        create(&mut c, b"x", "stream", b"f", b"v", None).unwrap();
        apply(&mut c, b"x", &Change::XAdd("*".into(), vec![(b"g".to_vec(), b"w".to_vec())])).unwrap();
        let RValue::Stream { items, total, .. } = read(&mut c, b"x", "stream").unwrap() else { panic!() };
        assert_eq!((items.len(), total), (2, 2));
        apply(&mut c, b"x", &Change::XDel(items[0].0.clone())).unwrap();
        assert_eq!(c.call(&["XLEN", "x"]).unwrap().int(), Some(1));

        set_ttl(&mut c, b"h", Some(30)).unwrap();
        set_ttl(&mut c, b"h", None).unwrap();
        assert_eq!(c.call(&["PTTL", "h"]).unwrap().int(), Some(-1));
        assert_eq!(delete(&mut c, &[b"h".to_vec(), b"nope".to_vec()]).unwrap(), 1);
    }

    #[test]
    fn pages() {
        let mut c = client();
        for i in 0..450 {
            c.call(&["RPUSH".to_string(), "big".into(), format!("{i}")]).unwrap();
        }
        let v = read(&mut c, b"big", "list").unwrap();
        assert_eq!(v.count(), 200);
        assert!(v.has_more());
        let v = more(&mut c, b"big", &v, false).unwrap();
        let v = more(&mut c, b"big", &v, false).unwrap();
        assert_eq!(v.count(), 450);
        assert!(!v.has_more());
        for i in 0..250 {
            c.call(&["XADD".to_string(), "s".into(), "*".into(), "n".into(), format!("{i}")]).unwrap();
        }
        let v = read(&mut c, b"s", "stream").unwrap();
        assert!(v.has_more());
        let v = more(&mut c, b"s", &v, false).unwrap();
        assert_eq!(v.count(), 250);
    }

    #[test]
    fn json_and_scores() {
        assert!(pretty_json(b"{\"a\":[1,2]}").unwrap().contains("\n"));
        assert!(pretty_json(b"plain").is_none());
        assert_eq!(score_text(f64::INFINITY), "+inf");
        assert_eq!(score_text(1.5), "1.5");
        let r3 = Reply::Array(vec![Reply::Array(vec![Reply::Bulk(b"a".to_vec()), Reply::Double(2.0)])]);
        assert_eq!(zset_pairs(&r3), vec![(b"a".to_vec(), 2.0)]);
    }
}
