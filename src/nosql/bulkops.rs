//! The bulk deletes of the Redis & MongoDB menu without the UI (desktop: src/nosql/ui/rbrowser.rs, mbrowser.rs;
//! web: POST /api/nosql/c/{id}/bulk): one key or one document per id, through the calls the single deletes use
//! (rvalue::delete, Mongo::delete), so a run reports each id as done or failed with the reason.
//!
//! A key's id is its bytes in base64 (the page's `key.b`); a document's id is its `_id` as Extended JSON text.
use super::bson::{Bson, Doc};
use super::mongo::Mongo;
use super::redis::Redis;
use super::{bad, ejson, rvalue, Res};
use base64::Engine;

/// The id of a key (base64 of its bytes).
pub fn key_id(key: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(key)
}

/// The bytes of a key id.
pub fn parse_key_id(id: &str) -> Res<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(id).map_err(|_| bad("This key id is not base64."))
}

/// Deletes one key (UNLINK, DEL on old servers). A key that is not there any more fails.
pub fn delete_key(c: &mut Redis, key: &[u8]) -> Res<String> {
    match rvalue::delete(c, &[key.to_vec()])? {
        0 => Err(bad("The key is not there any more (deleted or expired meanwhile).")),
        _ => Ok(String::new()),
    }
}

/// The id of a document (its `_id` as Extended JSON, canonical so it reads back as the same type).
pub fn doc_id(id: &Bson) -> String {
    ejson::write(id, ejson::Mode::Canonical, None)
}

/// Deletes one document by its `_id` (an id from `doc_id`, or the Extended JSON the page sends).
pub fn delete_doc(m: &mut Mongo, db: &str, coll: &str, id: &str) -> Res<String> {
    let id = ejson::parse(id).map_err(|e| bad(format!("_id: {e}")))?;
    match m.delete(db, coll, Doc::new().with("_id", id), false)? {
        0 => Err(bad("The document is not there any more (deleted meanwhile?).")),
        _ => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::net::Dialer;
    use super::super::redis::{fake as rfake, RedisCfg};
    use super::super::{mongo, uri};
    use super::*;

    #[test]
    fn nosql_bulk_keys_one_by_one() {
        let (port, _) = rfake::start(None, true);
        let mut c = Redis::connect(&Dialer::direct(), &RedisCfg { host: "127.0.0.1".into(), port, ..Default::default() }).unwrap();
        for k in ["a:1", "a:2", "b\u{0}x"] {
            c.call(&["SET", k, "v"]).unwrap();
        }
        let id = key_id("b\u{0}x".as_bytes());
        assert_eq!(parse_key_id(&id).unwrap(), b"b\0x".to_vec());
        assert!(parse_key_id("not base64!").is_err());
        delete_key(&mut c, b"a:1").unwrap();
        delete_key(&mut c, &parse_key_id(&id).unwrap()).unwrap();
        // gone already: a failure with the reason, the others are untouched
        let e = delete_key(&mut c, b"a:1").unwrap_err();
        assert!(e.message.contains("not there"), "{}", e.message);
        assert_eq!(c.call(&["EXISTS", "a:2"]).unwrap().int(), Some(1));
    }

    #[test]
    fn nosql_bulk_documents_by_id() {
        let (port, _) = mongo::fake::start(None);
        let cfg = mongo::MongoCfg { uri: uri::parse_mongo(&format!("mongodb://127.0.0.1:{port}/shop")).unwrap(), ..Default::default() };
        let mut m = Mongo::connect(&Dialer::direct(), &cfg).unwrap();
        m.create_collection("shop", "d", Doc::new()).unwrap();
        m.insert("shop", "d", vec![Doc::new().with("_id", 1), Doc::new().with("_id", "s"), Doc::new().with("_id", 2i64)]).unwrap();
        // the type of the id survives the trip (an Int32 1 is not the text "1")
        assert!(delete_doc(&mut m, "shop", "d", "\"1\"").is_err());
        delete_doc(&mut m, "shop", "d", &doc_id(&Bson::Int32(1))).unwrap();
        delete_doc(&mut m, "shop", "d", &doc_id(&Bson::String("s".into()))).unwrap();
        delete_doc(&mut m, "shop", "d", &doc_id(&Bson::Int64(2))).unwrap();
        assert_eq!(m.estimated_count("shop", "d").unwrap(), 0);
        let e = delete_doc(&mut m, "shop", "d", &doc_id(&Bson::Int32(1))).unwrap_err();
        assert!(e.message.contains("not there"), "{}", e.message);
        assert!(delete_doc(&mut m, "shop", "d", "{bad").is_err());
    }
}
