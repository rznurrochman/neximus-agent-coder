//! A fake MongoDB server for the tests: OP_MSG, hello, SCRAM (both mechanisms, checked for real), and enough
//! commands over documents kept in memory (equality filters only).
use super::super::bson::{Bson, Doc};
use super::super::scram::{self, Mech};
use super::{read_message, write_message};
use base64::Engine;
use std::collections::BTreeMap;
use std::io::Read;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Data {
    pub dbs: BTreeMap<String, BTreeMap<String, (Vec<Doc>, Vec<Doc>)>>,
    pub user: Option<(String, String)>,
    /// set: this server is a secondary of that primary
    pub primary: Option<String>,
    pub cursors: BTreeMap<i64, Vec<Doc>>,
    pub next_cursor: i64,
}

pub type Shared = Arc<Mutex<Data>>;

pub fn start(user: Option<(&str, &str)>) -> (u16, Shared) {
    start_at("127.0.0.1:0", user)
}

pub fn start_at(addr: &str, user: Option<(&str, &str)>) -> (u16, Shared) {
    let l = TcpListener::bind(addr).unwrap();
    let port = l.local_addr().unwrap().port();
    let data: Shared = Arc::new(Mutex::new(Data { user: user.map(|(u, p)| (u.to_string(), p.to_string())), next_cursor: 100, ..Default::default() }));
    let d2 = data.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let d = d2.clone();
            std::thread::spawn(move || serve(s, d));
        }
    });
    (port, data)
}

struct Conv {
    mech: Mech,
    first_bare: String,
    server_first: String,
    salted: Vec<u8>,
}

fn serve(mut s: std::net::TcpStream, data: Shared) {
    let mut conv: Option<Conv> = None;
    let mut authed = data.lock().unwrap().user.is_none();
    loop {
        // the request id is needed for responseTo: peek at the header
        let mut h = [0u8; 16];
        if s.read_exact(&mut h).is_err() {
            return;
        }
        let id = i32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        let len = i32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let mut rest = vec![0u8; len - 16];
        if s.read_exact(&mut rest).is_err() {
            return;
        }
        let mut whole = h.to_vec();
        whole.extend(rest);
        let Ok(cmd) = read_message(&mut std::io::Cursor::new(whole)) else { return };
        let reply = handle(&cmd, &data, &mut conv, &mut authed);
        if write_message(&mut s, id, &reply).is_err() {
            return;
        }
    }
}

fn err(code: i32, msg: &str) -> Doc {
    Doc::new().with("ok", 0.0).with("errmsg", msg).with("code", code)
}

fn ok() -> Doc {
    Doc::new().with("ok", 1.0)
}

fn matches(d: &Doc, f: &Doc) -> bool {
    f.0.iter().all(|(k, v)| d.get(k) == Some(v) || (d.get(k).and_then(|x| x.as_f64()).is_some() && d.get(k).and_then(|x| x.as_f64()) == v.as_f64()))
}

fn cursor(data: &mut Data, ns: &str, docs: Vec<Doc>, batch: usize) -> Doc {
    let first: Vec<Bson> = docs.iter().take(batch).cloned().map(Bson::Document).collect();
    let rest: Vec<Doc> = docs.into_iter().skip(batch).collect();
    let id = if rest.is_empty() {
        0
    } else {
        data.next_cursor += 1;
        data.cursors.insert(data.next_cursor, rest);
        data.next_cursor
    };
    ok().with("cursor", Doc::new().with("firstBatch", first).with("id", Bson::Int64(id)).with("ns", ns))
}

fn handle(cmd: &Doc, data: &Shared, conv: &mut Option<Conv>, authed: &mut bool) -> Doc {
    let name = cmd.0.first().map(|x| x.0.clone()).unwrap_or_default();
    let db = cmd.str("$db").unwrap_or("test").to_string();
    let arg = cmd.0.first().map(|x| x.1.clone()).unwrap_or(Bson::Null);
    let coll = arg.as_str().unwrap_or("").to_string();
    let mut d = data.lock().unwrap();
    match name.as_str() {
        "hello" | "isMaster" => {
            let mut r = ok().with("maxWireVersion", 21).with("maxBsonObjectSize", 16_777_216);
            match &d.primary {
                Some(p) => r = r.with("isWritablePrimary", false).with("secondary", true).with("primary", p.clone()).with("setName", "rs0"),
                None => r = r.with("isWritablePrimary", true),
            }
            if cmd.get("saslSupportedMechs").is_some() {
                r.insert("saslSupportedMechs", vec![Bson::from("SCRAM-SHA-1"), Bson::from("SCRAM-SHA-256")]);
            }
            return r;
        }
        "saslStart" => {
            let Some((user, pass)) = d.user.clone() else { return err(18, "no users") };
            let mech = if cmd.str("mechanism") == Some("SCRAM-SHA-1") { Mech::Sha1 } else { Mech::Sha256 };
            let Some(Bson::Binary(_, p)) = cmd.get("payload") else { return err(18, "no payload") };
            let first = String::from_utf8_lossy(p).into_owned();
            let bare = first.trim_start_matches("n,,").to_string();
            let given = bare.split(',').find_map(|x| x.strip_prefix("n=")).unwrap_or("");
            let cnonce = bare.split(',').find_map(|x| x.strip_prefix("r=")).unwrap_or("").to_string();
            let salt = b"fake-salt-1234";
            let prepared = scram::prepare_password(mech, &user, &pass).unwrap();
            let mut salted = vec![0u8; if mech == Mech::Sha1 { 20 } else { 32 }];
            openssl::pkcs5::pbkdf2_hmac(prepared.as_bytes(), salt, 4096, mech.md(), &mut salted).unwrap();
            let server_first = format!("r={cnonce}SERVERNONCE,s={},i=4096", base64::engine::general_purpose::STANDARD.encode(salt));
            if given != user {
                // a wrong user fails at the proof, as a real server does
                salted = vec![0; salted.len()];
            }
            *conv = Some(Conv { mech, first_bare: bare, server_first: server_first.clone(), salted });
            return ok().with("conversationId", 1).with("done", false).with("payload", Bson::Binary(0, server_first.into_bytes()));
        }
        "saslContinue" => {
            let Some(c) = conv.as_ref() else { return err(18, "no conversation") };
            let Some(Bson::Binary(_, p)) = cmd.get("payload") else { return err(18, "no payload") };
            let fin = String::from_utf8_lossy(p).into_owned();
            let without = fin.rsplit_once(",p=").map(|x| x.0).unwrap_or("");
            let proof = base64::engine::general_purpose::STANDARD.decode(fin.rsplit_once(",p=").map(|x| x.1).unwrap_or("")).unwrap_or_default();
            let auth = format!("{},{},{without}", c.first_bare, c.server_first);
            let client_key = scram::hmac(c.mech, &c.salted, b"Client Key").unwrap();
            let stored = c.mech.hash(&client_key);
            let sig = scram::hmac(c.mech, &stored, auth.as_bytes()).unwrap();
            let got: Vec<u8> = proof.iter().zip(sig.iter()).map(|(a, b)| a ^ b).collect();
            if c.mech.hash(&got) != stored {
                return err(18, "Authentication failed.");
            }
            let server_key = scram::hmac(c.mech, &c.salted, b"Server Key").unwrap();
            let v = format!("v={}", base64::engine::general_purpose::STANDARD.encode(scram::hmac(c.mech, &server_key, auth.as_bytes()).unwrap()));
            *authed = true;
            return ok().with("conversationId", 1).with("done", true).with("payload", Bson::Binary(0, v.into_bytes()));
        }
        _ => {}
    }
    if !*authed {
        return err(13, "command requires authentication");
    }
    match name.as_str() {
        "buildInfo" => ok().with("version", "7.0.0"),
        "ping" | "endSessions" => ok(),
        "listDatabases" => {
            let mut list: Vec<Bson> = vec![Bson::Document(Doc::new().with("name", "admin").with("sizeOnDisk", Bson::Int64(4096)))];
            for name in d.dbs.keys() {
                list.push(Bson::Document(Doc::new().with("name", name.clone()).with("sizeOnDisk", Bson::Int64(8192))));
            }
            ok().with("databases", list)
        }
        "listCollections" => {
            let docs: Vec<Doc> = d.dbs.get(&db).map(|m| m.keys().map(|n| Doc::new().with("name", n.clone()).with("type", "collection").with("options", Doc::new())).collect()).unwrap_or_default();
            cursor(&mut d, &format!("{db}.$cmd.listCollections"), docs, 1000)
        }
        "create" => {
            d.dbs.entry(db).or_default().entry(coll).or_insert_with(|| (Vec::new(), vec![Doc::new().with("v", 2).with("key", Doc::new().with("_id", 1)).with("name", "_id_")]));
            ok()
        }
        "drop" => {
            d.dbs.entry(db).or_default().remove(&coll);
            ok()
        }
        "dropDatabase" => {
            d.dbs.remove(&db);
            ok()
        }
        "insert" => {
            let docs = cmd.array("documents").cloned().unwrap_or_default();
            let c = d.dbs.entry(db).or_default().entry(coll).or_insert_with(|| (Vec::new(), vec![Doc::new().with("key", Doc::new().with("_id", 1)).with("name", "_id_")]));
            let mut n = 0;
            for x in docs {
                let mut x = x.as_doc().cloned().unwrap_or_default();
                if x.get("_id").is_none() {
                    x.0.insert(0, ("_id".into(), Bson::ObjectId(super::super::bson::oid_new())));
                }
                if c.0.iter().any(|e| e.get("_id") == x.get("_id")) {
                    return ok().with("n", n).with("writeErrors", vec![Bson::Document(Doc::new().with("index", n).with("code", 11000).with("errmsg", "E11000 duplicate key error"))]);
                }
                c.0.push(x);
                n += 1;
            }
            ok().with("n", n)
        }
        "update" => {
            let u = cmd.array("updates").and_then(|a| a.first()).and_then(|x| x.as_doc()).cloned().unwrap_or_default();
            let q = u.doc("q").cloned().unwrap_or_default();
            let c = d.dbs.entry(db).or_default().entry(coll).or_default();
            let mut n = 0;
            for e in c.0.iter_mut() {
                if matches(e, &q) {
                    if let Some(Bson::Document(r)) = u.get("u") {
                        let id = e.get("_id").cloned();
                        *e = r.clone();
                        if let (Some(id), None) = (id, e.get("_id")) {
                            e.0.insert(0, ("_id".into(), id));
                        }
                    }
                    n += 1;
                    if !u.bool("multi").unwrap_or(false) {
                        break;
                    }
                }
            }
            ok().with("n", n).with("nModified", n)
        }
        "delete" => {
            let x = cmd.array("deletes").and_then(|a| a.first()).and_then(|x| x.as_doc()).cloned().unwrap_or_default();
            let q = x.doc("q").cloned().unwrap_or_default();
            let one = x.int("limit") == Some(1);
            let c = d.dbs.entry(db).or_default().entry(coll).or_default();
            let before = c.0.len();
            let mut done = false;
            c.0.retain(|e| {
                if done || !matches(e, &q) {
                    return true;
                }
                if one {
                    done = true;
                }
                false
            });
            ok().with("n", (before - c.0.len()) as i32)
        }
        "count" => {
            let q = cmd.doc("query").cloned().unwrap_or_default();
            let n = d.dbs.get(&db).and_then(|m| m.get(&coll)).map(|c| c.0.iter().filter(|e| matches(e, &q)).count()).unwrap_or(0);
            ok().with("n", n as i32)
        }
        "find" => {
            let q = cmd.doc("filter").cloned().unwrap_or_default();
            let skip = cmd.int("skip").unwrap_or(0) as usize;
            let limit = cmd.int("limit").unwrap_or(0) as usize;
            let mut docs: Vec<Doc> = d.dbs.get(&db).and_then(|m| m.get(&coll)).map(|c| c.0.iter().filter(|e| matches(e, &q)).skip(skip).cloned().collect()).unwrap_or_default();
            if limit > 0 {
                docs.truncate(limit);
            }
            let batch = cmd.int("batchSize").unwrap_or(101) as usize;
            cursor(&mut d, &format!("{db}.{coll}"), docs, batch)
        }
        "aggregate" => {
            let p = cmd.array("pipeline").cloned().unwrap_or_default();
            let q = p.first().and_then(|s| s.as_doc()).and_then(|s| s.doc("$match")).cloned().unwrap_or_default();
            let docs: Vec<Doc> = d.dbs.get(&db).and_then(|m| m.get(&coll)).map(|c| c.0.iter().filter(|e| matches(e, &q)).cloned().collect()).unwrap_or_default();
            let grouped = p.iter().any(|s| s.as_doc().is_some_and(|s| s.get("$group").is_some()));
            let out = if grouped { if docs.is_empty() { vec![] } else { vec![Doc::new().with("_id", 1).with("n", docs.len() as i32)] } } else { docs };
            cursor(&mut d, &format!("{db}.{coll}"), out, 101)
        }
        "getMore" => {
            let id = cmd.int("getMore").unwrap_or(0);
            let n = cmd.int("batchSize").unwrap_or(101) as usize;
            let mut rest = d.cursors.remove(&id).unwrap_or_default();
            let next: Vec<Bson> = rest.drain(..n.min(rest.len())).map(Bson::Document).collect();
            let new_id = if rest.is_empty() { 0 } else {
                d.cursors.insert(id, rest);
                id
            };
            ok().with("cursor", Doc::new().with("nextBatch", next).with("id", Bson::Int64(new_id)).with("ns", format!("{db}.{}", cmd.str("collection").unwrap_or(""))))
        }
        "killCursors" => {
            for c in cmd.array("cursors").cloned().unwrap_or_default() {
                d.cursors.remove(&c.as_i64().unwrap_or(0));
            }
            ok()
        }
        "listIndexes" => {
            let docs = d.dbs.get(&db).and_then(|m| m.get(&coll)).map(|c| c.1.clone()).unwrap_or_default();
            cursor(&mut d, &format!("{db}.{coll}"), docs, 101)
        }
        "createIndexes" => {
            let specs = cmd.array("indexes").cloned().unwrap_or_default();
            let c = d.dbs.entry(db).or_default().entry(coll).or_default();
            for s in specs {
                if let Some(s) = s.as_doc() {
                    c.1.push(s.clone());
                }
            }
            ok()
        }
        "dropIndexes" => {
            let n = cmd.str("index").unwrap_or("").to_string();
            let c = d.dbs.entry(db).or_default().entry(coll).or_default();
            c.1.retain(|i| i.str("name") != Some(&n));
            ok()
        }
        "serverStatus" => ok()
            .with("host", "fake")
            .with("version", "7.0.0")
            .with("uptime", 100.0)
            .with("connections", Doc::new().with("current", 3).with("available", 100))
            .with("opcounters", Doc::new().with("insert", Bson::Int64(10)).with("query", Bson::Int64(20)).with("update", Bson::Int64(1)).with("delete", Bson::Int64(0)).with("getmore", Bson::Int64(0)).with("command", Bson::Int64(50)))
            .with("mem", Doc::new().with("resident", 120).with("virtual", 900)),
        "currentOp" => ok().with("inprog", vec![Bson::Document(Doc::new().with("opid", 7).with("op", "query").with("ns", "shop.users").with("secs_running", Bson::Int64(2)).with("active", true))]),
        "killOp" => ok(),
        _ => err(59, &format!("no such command: '{name}'")),
    }
}
