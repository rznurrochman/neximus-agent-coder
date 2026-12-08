//! The MongoDB client (servers 3.6 and later): OP_MSG over TCP / TLS, the hello handshake, SCRAM-SHA-256 /
//! SCRAM-SHA-1 / PLAIN / X.509 authentication, mongodb+srv:// through DNS, the primary of a replica set found
//! from the hosts given, and the commands the menu needs (databases, collections, documents, indexes, server
//! status). One connection per client; the manager keeps one per saved connection.
use super::bson::{self, Bson, Doc};
use super::net::{io_err, Dialer, Stream, TlsOpts};
use super::scram::{self, Mech, Scram};
use super::uri::MongoUri;
use super::{bad, Error, Res};
use std::io::{Read, Write};
use std::time::Duration;

const OP_MSG: i32 = 2013;
const MAX_MESSAGE: usize = 48 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct MongoCfg {
    /// the connection string with its password
    pub uri: MongoUri,
    /// TLS files of the saved connection (override the string's tlsCAFile / tlsCertificateKeyFile when set)
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub insecure: bool,
}

pub struct Mongo {
    stream: Stream,
    req: i32,
    pub host: (String, u16),
    pub hello: Doc,
    pub version: String,
    /// the database of the connection string ("test" when none)
    pub default_db: String,
    /// connected straight to a secondary: reads say primaryPreferred
    pub secondary: bool,
    dead: bool,
}

/// What the server answered with ok: 0.
fn server_error(d: &Doc) -> Error {
    let msg = d.str("errmsg").unwrap_or("The command failed").to_string();
    let code = d.int("code").unwrap_or(0);
    let name = d.str("codeName").unwrap_or("");
    let status = match code {
        18 => 401,
        13 => 403,
        26 => 404,
        11000 | 48 => 409,
        _ => 400,
    };
    let mut e = Error::new(status, if name.is_empty() { msg } else { format!("{msg} ({name})") });
    e.detail = Some(code.to_string());
    e
}

pub fn code_of(e: &Error) -> i64 {
    e.detail.as_deref().and_then(|d| d.parse().ok()).unwrap_or(0)
}

/// The TLS settings of a connection string and the saved files.
pub fn tls_opts(cfg: &MongoCfg) -> TlsOpts {
    let u = &cfg.uri;
    let pick = |a: &str, b: Option<&str>| if !a.trim().is_empty() { a.trim().to_string() } else { b.unwrap_or("").to_string() };
    TlsOpts {
        on: u.tls(),
        insecure: cfg.insecure || u.flag("tlsInsecure") == Some(true) || u.flag("tlsAllowInvalidCertificates") == Some(true) || u.flag("tlsAllowInvalidHostnames") == Some(true) || u.flag("sslAllowInvalidCertificates") == Some(true),
        ca_file: pick(&cfg.ca_file, u.opt("tlsCAFile").or(u.opt("sslCAFile"))),
        cert_file: pick(&cfg.cert_file, u.opt("tlsCertificateKeyFile").or(u.opt("sslPEMKeyFile"))),
        key_file: cfg.key_file.trim().to_string(),
    }
}

/// The hosts to try (mongodb+srv:// looked up in DNS) and the string with the TXT record's options added.
pub fn resolve(uri: &MongoUri) -> Res<MongoUri> {
    if !uri.srv {
        return Ok(uri.clone());
    }
    let (hosts, txt) = super::dns::mongo_srv(&uri.hosts[0].0).map_err(super::io)?;
    let mut u = uri.clone();
    u.hosts = hosts;
    for kv in txt.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = kv.split_once('=') {
            if !["authSource", "replicaSet", "loadBalanced"].iter().any(|a| a.eq_ignore_ascii_case(k)) {
                return Err(bad(format!("The TXT record of {} sets {k}, which it may not.", uri.hosts[0].0)));
            }
            if u.opt(k).is_none() {
                u.options.push((k.to_string(), super::uri::pct_decode(v)));
            }
        }
    }
    Ok(u)
}

impl Mongo {
    /// Connects to the primary (or the one host given) and logs in.
    pub fn connect(d: &Dialer, cfg: &MongoCfg) -> Res<Mongo> {
        let uri = resolve(&cfg.uri)?;
        let tls = tls_opts(cfg);
        let direct = uri.flag("directConnection") == Some(true) || (uri.hosts.len() == 1 && uri.opt("replicaSet").is_none() && !uri.srv);
        let mut errors: Vec<String> = Vec::new();
        let mut secondary: Option<Mongo> = None;
        let mut tried: Vec<(String, u16)> = Vec::new();
        let mut queue: Vec<(String, u16)> = uri.hosts.clone();
        while let Some(h) = (!queue.is_empty()).then(|| queue.remove(0)) {
            if tried.contains(&h) {
                continue;
            }
            tried.push(h.clone());
            let mut m = match Mongo::open(d, &h, &tls, &uri) {
                Ok(m) => m,
                Err(e) if e.host_key.is_some() => return Err(e),
                Err(e) => {
                    errors.push(format!("{}:{}: {}", h.0, h.1, e.message));
                    continue;
                }
            };
            let primary = m.hello.bool("isWritablePrimary").or(m.hello.bool("ismaster")).unwrap_or(false) || m.hello.str("msg") == Some("isdbgrid");
            if primary || direct {
                m.secondary = !primary;
                m.login(&uri)?;
                return Ok(m);
            }
            if let Some(p) = m.hello.str("primary").and_then(|p| super::uri::host_port(p, 27017).ok()) {
                queue.insert(0, p);
            }
            if secondary.is_none() {
                secondary = Some(m);
            }
        }
        if let Some(mut m) = secondary {
            // no primary right now: read from a secondary
            m.secondary = true;
            m.login(&uri)?;
            return Ok(m);
        }
        Err(super::io(if errors.is_empty() { "No host to connect to.".to_string() } else { errors.join("\n") }))
    }

    /// One host: TCP / TLS and hello.
    fn open(d: &Dialer, h: &(String, u16), tls: &TlsOpts, uri: &MongoUri) -> Res<Mongo> {
        let stream = d.connect(&h.0, h.1, tls)?;
        let timeout = uri.opt("socketTimeoutMS").and_then(|t| t.parse::<u64>().ok()).filter(|t| *t > 0).unwrap_or(60_000);
        stream.set_timeout(Some(Duration::from_millis(timeout)));
        let mut m = Mongo { stream, req: 0, host: h.clone(), hello: Doc::new(), version: String::new(), default_db: if uri.db.is_empty() { "test".into() } else { uri.db.clone() }, secondary: false, dead: false };
        let app = uri.opt("appName").unwrap_or("Neximus");
        let client = Doc::new()
            .with("application", Doc::new().with("name", app))
            .with("driver", Doc::new().with("name", "neximus").with("version", env!("CARGO_PKG_VERSION")))
            .with("os", Doc::new().with("type", std::env::consts::OS).with("architecture", std::env::consts::ARCH));
        let mut hello = Doc::new().with("hello", 1).with("helloOk", true).with("client", client.clone());
        if let (Some(user), None) = (&uri.user, uri.opt("authMechanism")) {
            hello.insert("saslSupportedMechs", format!("{}.{user}", auth_source(uri)));
        }
        let r = match m.raw("admin", hello.clone()) {
            Err(e) if code_of(&e) == 59 || e.message.contains("no such") => {
                // before 4.4.2: isMaster
                let mut old = hello;
                old.0[0] = ("isMaster".into(), Bson::Int32(1));
                old.remove("helloOk");
                m.raw("admin", old)?
            }
            r => r?,
        };
        m.version = String::new();
        m.hello = r;
        Ok(m)
    }

    fn login(&mut self, uri: &MongoUri) -> Res<()> {
        let mech = uri.opt("authMechanism").unwrap_or("").to_ascii_uppercase();
        if mech == "MONGODB-X509" {
            let mut cmd = Doc::new().with("authenticate", 1).with("mechanism", "MONGODB-X509");
            if let Some(u) = &uri.user {
                cmd.insert("user", u.clone());
            }
            self.raw("$external", cmd).map_err(auth_error)?;
        } else if let Some(user) = uri.user.clone() {
            let password = uri.password.clone().unwrap_or_default();
            let source = auth_source(uri);
            match mech.as_str() {
                "PLAIN" => {
                    let payload = format!("\0{user}\0{password}").into_bytes();
                    self.raw("$external", Doc::new().with("saslStart", 1).with("mechanism", "PLAIN").with("payload", Bson::Binary(0, payload)).with("autoAuthorize", 1)).map_err(auth_error)?;
                }
                "" | "SCRAM-SHA-1" | "SCRAM-SHA-256" | "DEFAULT" => {
                    let m = match mech.as_str() {
                        "SCRAM-SHA-1" => Mech::Sha1,
                        "SCRAM-SHA-256" => Mech::Sha256,
                        _ => {
                            let offered = self.hello.array("saslSupportedMechs").map(|a| a.iter().any(|x| x.as_str() == Some("SCRAM-SHA-256")));
                            if offered == Some(false) { Mech::Sha1 } else { Mech::Sha256 }
                        }
                    };
                    self.scram(m, &source, &user, &password)?;
                }
                other => return Err(bad(format!("The authentication mechanism {other} is not supported (SCRAM-SHA-256, SCRAM-SHA-1, PLAIN and MONGODB-X509 are)."))),
            }
        }
        if let Ok(info) = self.command("admin", Doc::new().with("buildInfo", 1)) {
            self.version = info.str("version").unwrap_or("").to_string();
        }
        Ok(())
    }

    fn scram(&mut self, mech: Mech, source: &str, user: &str, password: &str) -> Res<()> {
        let prepared = scram::prepare_password(mech, user, password).map_err(bad)?;
        let mut s = Scram::new(mech, user, &prepared, &scram::nonce());
        let start = Doc::new()
            .with("saslStart", 1)
            .with("mechanism", mech.name())
            .with("payload", Bson::Binary(0, s.client_first().into_bytes()))
            .with("autoAuthorize", 1)
            .with("options", Doc::new().with("skipEmptyExchange", true));
        let r = self.raw(source, start).map_err(auth_error)?;
        let conv = r.get("conversationId").cloned().unwrap_or(Bson::Int32(1));
        let first = payload(&r);
        let fin = s.client_final(&first).map_err(|e| Error::new(401, e))?;
        let r = self.raw(source, Doc::new().with("saslContinue", 1).with("conversationId", conv.clone()).with("payload", Bson::Binary(0, fin.into_bytes()))).map_err(auth_error)?;
        s.verify(&payload(&r)).map_err(|e| Error::new(401, e))?;
        let mut done = r.bool("done").unwrap_or(false);
        let mut rounds = 0;
        while !done && rounds < 3 {
            let r = self.raw(source, Doc::new().with("saslContinue", 1).with("conversationId", conv.clone()).with("payload", Bson::Binary(0, Vec::new()))).map_err(auth_error)?;
            done = r.bool("done").unwrap_or(false);
            rounds += 1;
        }
        Ok(())
    }

    pub fn dead(&self) -> bool {
        self.dead
    }

    pub fn close(&mut self) {
        self.stream.shutdown();
        self.dead = true;
    }

    fn send(&mut self, db: &str, mut cmd: Doc) -> Res<i32> {
        if self.dead {
            return Err(super::io("The connection was lost."));
        }
        cmd.insert("$db", db);
        if self.secondary && self.hello.str("msg") != Some("isdbgrid") && cmd.get("$readPreference").is_none() {
            cmd.insert("$readPreference", Doc::new().with("mode", "primaryPreferred"));
        }
        let body = bson::encode(&cmd);
        self.req = self.req.wrapping_add(1);
        let id = self.req;
        let mut msg = Vec::with_capacity(body.len() + 21);
        msg.extend(((body.len() + 21) as i32).to_le_bytes());
        msg.extend(id.to_le_bytes());
        msg.extend(0i32.to_le_bytes());
        msg.extend(OP_MSG.to_le_bytes());
        msg.extend(0u32.to_le_bytes());
        msg.push(0);
        msg.extend(body);
        let r = self.stream.write_all(&msg).and_then(|_| self.stream.flush());
        r.map_err(|e| {
            self.dead = true;
            io_err(e)
        })?;
        Ok(id)
    }

    fn recv(&mut self) -> Res<Doc> {
        let r = read_message(&mut self.stream);
        r.map_err(|e| {
            self.dead = true;
            e
        })
    }

    /// Runs a command; the reply even when it says ok: 0.
    pub fn run(&mut self, db: &str, cmd: Doc) -> Res<Doc> {
        self.send(db, cmd)?;
        self.recv()
    }

    fn raw(&mut self, db: &str, cmd: Doc) -> Res<Doc> {
        let r = self.run(db, cmd)?;
        if r.num("ok") != Some(1.0) {
            return Err(server_error(&r));
        }
        Ok(r)
    }

    /// Runs a command; an error when it fails (also for write errors).
    pub fn command(&mut self, db: &str, cmd: Doc) -> Res<Doc> {
        let r = self.raw(db, cmd)?;
        if let Some(errs) = r.array("writeErrors").filter(|e| !e.is_empty()) {
            let first = errs[0].as_doc().cloned().unwrap_or_default();
            let mut e = server_error(&first);
            if errs.len() > 1 {
                e.message = format!("{} (and {} more write errors)", e.message, errs.len() - 1);
            }
            return Err(e);
        }
        if let Some(w) = r.doc("writeConcernError") {
            return Err(server_error(w));
        }
        Ok(r)
    }

    /// The documents of a cursor reply, following getMore up to `max` documents (the cursor is closed after).
    pub fn cursor(&mut self, db: &str, reply: Doc, max: usize) -> Res<(Vec<Doc>, bool)> {
        let c = reply.doc("cursor").cloned().unwrap_or_default();
        let ns = c.str("ns").unwrap_or("").to_string();
        let coll = ns.split_once('.').map(|x| x.1.to_string()).unwrap_or_default();
        let mut id = c.get("id").cloned().unwrap_or(Bson::Int64(0));
        let mut out: Vec<Doc> = batch(&c, "firstBatch");
        while out.len() < max && id.as_i64().unwrap_or(0) != 0 {
            let r = self.command(db, Doc::new().with("getMore", id.clone()).with("collection", coll.clone()).with("batchSize", ((max - out.len()).min(1000)) as i32))?;
            let c = r.doc("cursor").cloned().unwrap_or_default();
            out.extend(batch(&c, "nextBatch"));
            id = c.get("id").cloned().unwrap_or(Bson::Int64(0));
        }
        let more = id.as_i64().unwrap_or(0) != 0;
        if more {
            let _ = self.command(db, Doc::new().with("killCursors", coll).with("cursors", vec![id]));
        }
        out.truncate(max);
        Ok((out, more))
    }

    /// Runs a command that opens a cursor and gives each document to `f`, a batch at a time (for exports).
    pub fn for_each(&mut self, db: &str, cmd: Doc, f: &mut dyn FnMut(Doc) -> Res<()>) -> Res<usize> {
        let r = self.command(db, cmd)?;
        let c = r.doc("cursor").cloned().unwrap_or_default();
        let coll = c.str("ns").unwrap_or("").split_once('.').map(|x| x.1.to_string()).unwrap_or_default();
        let mut id = c.get("id").cloned().unwrap_or(Bson::Int64(0));
        let mut n = 0;
        for d in batch(&c, "firstBatch") {
            f(d)?;
            n += 1;
        }
        while id.as_i64().unwrap_or(0) != 0 {
            let r = self.command(db, Doc::new().with("getMore", id.clone()).with("collection", coll.clone()).with("batchSize", 1000))?;
            let c = r.doc("cursor").cloned().unwrap_or_default();
            for d in batch(&c, "nextBatch") {
                if let Err(e) = f(d) {
                    let _ = self.command(db, Doc::new().with("killCursors", coll.clone()).with("cursors", vec![c.get("id").cloned().unwrap_or(Bson::Int64(0))]));
                    return Err(e);
                }
                n += 1;
            }
            id = c.get("id").cloned().unwrap_or(Bson::Int64(0));
        }
        Ok(n)
    }

    // ---------- what the menu asks ----------

    /// (name, size on disk) of the databases the user may see.
    pub fn databases(&mut self) -> Res<Vec<(String, i64)>> {
        let r = match self.command("admin", Doc::new().with("listDatabases", 1).with("nameOnly", false)) {
            Err(e) if e.status == 403 => match self.command("admin", Doc::new().with("listDatabases", 1).with("nameOnly", true).with("authorizedDatabases", true)) {
                Ok(r) => r,
                // a user of one database only
                Err(_) => return Ok(vec![(self.default_db.clone(), 0)]),
            },
            r => r?,
        };
        Ok(r.array("databases").map(|a| a.iter().filter_map(|d| d.as_doc()).map(|d| (d.str("name").unwrap_or("").to_string(), d.int("sizeOnDisk").unwrap_or(0))).collect()).unwrap_or_default())
    }

    /// The collections and views of a database (name, type, options), by name.
    pub fn collections(&mut self, db: &str) -> Res<Vec<Doc>> {
        let r = self.command(db, Doc::new().with("listCollections", 1).with("nameOnly", false).with("authorizedCollections", true))?;
        let (mut list, _) = self.cursor(db, r, 100_000)?;
        list.sort_by(|a, b| a.str("name").unwrap_or("").cmp(b.str("name").unwrap_or("")));
        Ok(list)
    }

    /// The number of documents (from the collection's metadata: fast, an estimate on sharded clusters).
    pub fn estimated_count(&mut self, db: &str, coll: &str) -> Res<i64> {
        Ok(self.command(db, Doc::new().with("count", coll))?.int("n").unwrap_or(0))
    }

    /// The documents that match a filter (exact).
    pub fn count(&mut self, db: &str, coll: &str, filter: &Doc) -> Res<i64> {
        if filter.is_empty() {
            return self.estimated_count(db, coll);
        }
        let pipeline = vec![Bson::Document(Doc::new().with("$match", filter.clone())), Bson::Document(Doc::new().with("$group", Doc::new().with("_id", 1).with("n", Doc::new().with("$sum", 1))))];
        let r = self.command(db, Doc::new().with("aggregate", coll).with("pipeline", pipeline).with("cursor", Doc::new()))?;
        let (docs, _) = self.cursor(db, r, 1)?;
        Ok(docs.first().and_then(|d| d.int("n")).unwrap_or(0))
    }

    pub fn find(&mut self, db: &str, coll: &str, q: &Query) -> Res<Vec<Doc>> {
        let mut cmd = Doc::new().with("find", coll).with("filter", q.filter.clone());
        if !q.projection.is_empty() {
            cmd.insert("projection", q.projection.clone());
        }
        if !q.sort.is_empty() {
            cmd.insert("sort", q.sort.clone());
        }
        if q.skip > 0 {
            cmd.insert("skip", q.skip);
        }
        if q.limit > 0 {
            cmd.insert("limit", q.limit);
            cmd.insert("batchSize", q.limit.min(1000));
        }
        let r = self.command(db, cmd)?;
        let max = if q.limit > 0 { q.limit as usize } else { usize::MAX };
        Ok(self.cursor(db, r, max)?.0)
    }

    pub fn insert(&mut self, db: &str, coll: &str, docs: Vec<Doc>) -> Res<i64> {
        let n = docs.len();
        if n == 0 {
            return Ok(0);
        }
        let r = self.command(db, Doc::new().with("insert", coll).with("documents", docs.into_iter().map(Bson::Document).collect::<Vec<_>>()).with("ordered", true))?;
        Ok(r.int("n").unwrap_or(n as i64))
    }

    /// Updates: (matched, modified, upserted).
    pub fn update(&mut self, db: &str, coll: &str, filter: Doc, update: Bson, multi: bool, upsert: bool) -> Res<(i64, i64, i64)> {
        let one = Doc::new().with("q", filter).with("u", update).with("multi", multi).with("upsert", upsert);
        let r = self.command(db, Doc::new().with("update", coll).with("updates", vec![Bson::Document(one)]).with("ordered", true))?;
        let upserted = r.array("upserted").map(|a| a.len() as i64).unwrap_or(0);
        Ok((r.int("n").unwrap_or(0) - upserted, r.int("nModified").unwrap_or(0), upserted))
    }

    /// Replaces the document with this _id. Returns whether one matched.
    pub fn replace(&mut self, db: &str, coll: &str, id: Bson, doc: Doc) -> Res<bool> {
        if doc.0.iter().any(|(k, _)| k.starts_with('$')) {
            return Err(bad("A replacement document cannot have $ operators at its top."));
        }
        Ok(self.update(db, coll, Doc::new().with("_id", id), Bson::Document(doc), false, false)?.0 > 0)
    }

    pub fn delete(&mut self, db: &str, coll: &str, filter: Doc, many: bool) -> Res<i64> {
        let one = Doc::new().with("q", filter).with("limit", if many { 0 } else { 1 });
        Ok(self.command(db, Doc::new().with("delete", coll).with("deletes", vec![Bson::Document(one)]))?.int("n").unwrap_or(0))
    }

    pub fn aggregate(&mut self, db: &str, coll: Option<&str>, pipeline: Vec<Bson>, max: usize) -> Res<(Vec<Doc>, bool)> {
        let target = match coll {
            Some(c) => Bson::String(c.to_string()),
            None => Bson::Int32(1),
        };
        let r = self.command(db, Doc::new().with("aggregate", target).with("pipeline", pipeline).with("cursor", Doc::new().with("batchSize", max.min(1000) as i32)))?;
        self.cursor(db, r, max)
    }

    pub fn indexes(&mut self, db: &str, coll: &str) -> Res<Vec<Doc>> {
        let r = self.command(db, Doc::new().with("listIndexes", coll))?;
        Ok(self.cursor(db, r, 10_000)?.0)
    }

    /// Creates an index; returns its name.
    pub fn create_index(&mut self, db: &str, coll: &str, keys: Doc, options: Doc) -> Res<String> {
        if keys.is_empty() {
            return Err(bad("An index needs at least one field."));
        }
        let name = options.str("name").map(String::from).unwrap_or_else(|| index_name(&keys));
        let mut spec = Doc::new().with("key", keys).with("name", name.clone());
        for (k, v) in options.0 {
            if k != "name" {
                spec.insert(k, v);
            }
        }
        self.command(db, Doc::new().with("createIndexes", coll).with("indexes", vec![Bson::Document(spec)]))?;
        Ok(name)
    }

    pub fn drop_index(&mut self, db: &str, coll: &str, name: &str) -> Res<()> {
        self.command(db, Doc::new().with("dropIndexes", coll).with("index", name)).map(|_| ())
    }

    pub fn create_collection(&mut self, db: &str, name: &str, options: Doc) -> Res<()> {
        let mut cmd = Doc::new().with("create", name);
        for (k, v) in options.0 {
            cmd.insert(k, v);
        }
        self.command(db, cmd).map(|_| ())
    }

    pub fn drop_collection(&mut self, db: &str, name: &str) -> Res<()> {
        self.command(db, Doc::new().with("drop", name)).map(|_| ())
    }

    pub fn drop_database(&mut self, db: &str) -> Res<()> {
        self.command(db, Doc::new().with("dropDatabase", 1)).map(|_| ())
    }

    pub fn server_status(&mut self) -> Res<Doc> {
        self.command("admin", Doc::new().with("serverStatus", 1).with("repl", 0).with("metrics", 0).with("locks", 0))
    }

    /// The operations running now (from currentOp, or the $currentOp stage when the command is not allowed).
    pub fn current_ops(&mut self) -> Res<Vec<Doc>> {
        match self.command("admin", Doc::new().with("currentOp", 1).with("active", true)) {
            Ok(r) => Ok(r.array("inprog").map(|a| a.iter().filter_map(|d| d.as_doc().cloned()).collect()).unwrap_or_default()),
            Err(e) => {
                let stage = Bson::Document(Doc::new().with("$currentOp", Doc::new().with("allUsers", false).with("idleConnections", false)));
                self.aggregate("admin", None, vec![stage], 500).map(|r| r.0).map_err(|_| e)
            }
        }
    }

    pub fn kill_op(&mut self, op: Bson) -> Res<()> {
        self.command("admin", Doc::new().with("killOp", 1).with("op", op)).map(|_| ())
    }
}

fn batch(c: &Doc, name: &str) -> Vec<Doc> {
    c.array(name).map(|a| a.iter().filter_map(|d| d.as_doc().cloned()).collect()).unwrap_or_default()
}

fn payload(r: &Doc) -> String {
    match r.get("payload") {
        Some(Bson::Binary(_, b)) => String::from_utf8_lossy(b).into_owned(),
        Some(Bson::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn auth_error(e: Error) -> Error {
    if e.status == 401 || e.status == 400 {
        return Error::new(401, format!("Authentication failed: {}", e.message));
    }
    e
}

/// Where the user is defined: authSource, else the database of the string, else admin.
pub fn auth_source(u: &MongoUri) -> String {
    let mech = u.opt("authMechanism").unwrap_or("").to_ascii_uppercase();
    if mech == "PLAIN" || mech == "MONGODB-X509" || mech == "GSSAPI" || mech == "MONGODB-AWS" {
        return "$external".into();
    }
    u.opt("authSource").filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| if u.db.is_empty() { "admin".into() } else { u.db.clone() })
}

/// a_1_b_-1
pub fn index_name(keys: &Doc) -> String {
    keys.0
        .iter()
        .map(|(k, v)| {
            let v = match v {
                Bson::String(s) => s.clone(),
                Bson::Double(f) if f.fract() == 0.0 => format!("{}", *f as i64),
                other => super::ejson::brief(other, 20),
            };
            format!("{k}_{v}")
        })
        .collect::<Vec<_>>()
        .join("_")
}

/// Reads one OP_MSG reply: its body document.
pub fn read_message(s: &mut impl Read) -> Res<Doc> {
    let mut h = [0u8; 16];
    s.read_exact(&mut h).map_err(io_err)?;
    let len = i32::from_le_bytes([h[0], h[1], h[2], h[3]]);
    let op = i32::from_le_bytes([h[12], h[13], h[14], h[15]]);
    if len < 21 || len as usize > MAX_MESSAGE {
        return Err(super::io(format!("Bad message length {len} from the server")));
    }
    let mut body = vec![0u8; len as usize - 16];
    s.read_exact(&mut body).map_err(io_err)?;
    if op != OP_MSG {
        return Err(super::io(format!("The server answered with opcode {op}: is this a MongoDB server of version 3.6 or later?")));
    }
    let flags = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let end = if flags & 1 != 0 { body.len().saturating_sub(4) } else { body.len() };
    let mut i = 4;
    let mut doc = None;
    while i < end {
        let kind = body[i];
        i += 1;
        let n = bson::doc_len(&body[i..end]).ok_or_else(|| super::io("Bad section in the server's message"))?;
        if kind == 0 {
            // (the length is the server's word: one that points past the message is refused, not sliced)
            doc = Some(bson::decode(body.get(i..i + n).ok_or_else(|| super::io("Bad section in the server's message"))?).map_err(super::io)?);
        }
        i += n;
    }
    doc.ok_or_else(|| super::io("The server's message has no body"))
}

/// Writes one OP_MSG (the fake server of the tests answers with it).
#[cfg(test)]
pub fn write_message(s: &mut impl Write, response_to: i32, doc: &Doc) -> std::io::Result<()> {
    let body = bson::encode(doc);
    let mut msg = Vec::new();
    msg.extend(((body.len() + 21) as i32).to_le_bytes());
    msg.extend(1i32.to_le_bytes());
    msg.extend(response_to.to_le_bytes());
    msg.extend(OP_MSG.to_le_bytes());
    msg.extend(0u32.to_le_bytes());
    msg.push(0);
    msg.extend(body);
    s.write_all(&msg)
}

/// A query of the document browser.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub filter: Doc,
    pub projection: Doc,
    pub sort: Doc,
    pub skip: i64,
    pub limit: i64,
}

#[cfg(test)]
pub mod fake;

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(port: u16, auth: &str) -> MongoUri {
        super::super::uri::parse_mongo(&format!("mongodb://{auth}127.0.0.1:{port}/shop")).unwrap()
    }

    #[test]
    fn handshake_auth_and_crud() {
        let (port, _) = fake::start(Some(("ann", "secret")));
        let mut m = Mongo::connect(&Dialer::direct(), &MongoCfg { uri: uri(port, "ann:secret@"), ..Default::default() }).unwrap();
        assert_eq!(m.version, "7.0.0");
        assert_eq!(m.default_db, "shop");
        let dbs = m.databases().unwrap();
        assert!(dbs.iter().any(|d| d.0 == "admin"));
        m.create_collection("shop", "users", Doc::new()).unwrap();
        let n = m.insert("shop", "users", (0..30).map(|i| Doc::new().with("_id", i).with("name", format!("u{i}")).with("even", i % 2 == 0)).collect()).unwrap();
        assert_eq!(n, 30);
        let colls = m.collections("shop").unwrap();
        assert_eq!(colls[0].str("name"), Some("users"));
        assert_eq!(m.estimated_count("shop", "users").unwrap(), 30);
        assert_eq!(m.count("shop", "users", &Doc::new().with("even", true)).unwrap(), 15);
        // a page, and more than one batch through getMore
        let page = m.find("shop", "users", &Query { skip: 10, limit: 5, ..Default::default() }).unwrap();
        assert_eq!(page.len(), 5);
        assert_eq!(page[0].int("_id"), Some(10));
        let all = m.find("shop", "users", &Query::default()).unwrap();
        assert_eq!(all.len(), 30);
        assert!(m.replace("shop", "users", Bson::Int32(3), Doc::new().with("_id", 3).with("name", "three")).unwrap());
        let one = m.find("shop", "users", &Query { filter: Doc::new().with("_id", 3), ..Default::default() }).unwrap();
        assert_eq!(one[0].str("name"), Some("three"));
        assert_eq!(m.delete("shop", "users", Doc::new().with("_id", 3), false).unwrap(), 1);
        assert_eq!(m.delete("shop", "users", Doc::new().with("even", true), true).unwrap(), 15);
        let name = m.create_index("shop", "users", Doc::new().with("name", 1), Doc::new().with("unique", true)).unwrap();
        assert_eq!(name, "name_1");
        assert_eq!(m.indexes("shop", "users").unwrap().len(), 2);
        m.drop_index("shop", "users", "name_1").unwrap();
        assert_eq!(m.indexes("shop", "users").unwrap().len(), 1);
        // duplicate _id: a write error
        let e = m.insert("shop", "users", vec![Doc::new().with("_id", 1)]).err().unwrap();
        assert_eq!(e.status, 409, "{}", e.message);
        let st = m.server_status().unwrap();
        assert!(st.doc("connections").is_some());
        assert_eq!(m.current_ops().unwrap().len(), 1);
        m.drop_collection("shop", "users").unwrap();
        assert!(m.collections("shop").unwrap().is_empty());
        let e = m.command("shop", Doc::new().with("nonsense", 1)).err().unwrap();
        assert!(e.message.contains("no such command"), "{}", e.message);
    }

    #[test]
    fn wrong_password_and_mechanisms() {
        let (port, _) = fake::start(Some(("ann", "secret")));
        let e = Mongo::connect(&Dialer::direct(), &MongoCfg { uri: uri(port, "ann:nope@"), ..Default::default() }).err().unwrap();
        assert_eq!(e.status, 401, "{}", e.message);
        let mut u = uri(port, "ann:secret@");
        u.set_opt("authMechanism", "SCRAM-SHA-1");
        assert!(Mongo::connect(&Dialer::direct(), &MongoCfg { uri: u, ..Default::default() }).is_ok());
        let mut u = uri(port, "ann:secret@");
        u.set_opt("authMechanism", "GSSAPI");
        assert!(Mongo::connect(&Dialer::direct(), &MongoCfg { uri: u, ..Default::default() }).is_err());
    }

    #[test]
    fn finds_the_primary() {
        let (secondary, sdata) = fake::start(None);
        let (primary, _) = fake::start(None);
        sdata.lock().unwrap().primary = Some(format!("127.0.0.1:{primary}"));
        let u = super::super::uri::parse_mongo(&format!("mongodb://127.0.0.1:{secondary}/?replicaSet=rs0")).unwrap();
        let m = Mongo::connect(&Dialer::direct(), &MongoCfg { uri: u, ..Default::default() }).unwrap();
        assert_eq!(m.host.1, primary);
        assert!(!m.secondary);
        // one host without replicaSet: straight to it, reads from a secondary allowed
        let u = super::super::uri::parse_mongo(&format!("mongodb://127.0.0.1:{secondary}")).unwrap();
        let m = Mongo::connect(&Dialer::direct(), &MongoCfg { uri: u, ..Default::default() }).unwrap();
        assert!(m.secondary);
    }

    #[test]
    fn names_and_tls() {
        assert_eq!(index_name(&Doc::new().with("a", 1).with("b", -1).with("t", "text")), "a_1_b_-1_t_text");
        let u = super::super::uri::parse_mongo("mongodb://u@h/app?tls=true&tlsAllowInvalidCertificates=true&tlsCAFile=/x/ca.pem").unwrap();
        let t = tls_opts(&MongoCfg { uri: u.clone(), ..Default::default() });
        assert!(t.on && t.insecure);
        assert_eq!(t.ca_file, "/x/ca.pem");
        assert_eq!(auth_source(&u), "app");
        let t = tls_opts(&MongoCfg { uri: u, ca_file: "/mine.pem".into(), ..Default::default() });
        assert_eq!(t.ca_file, "/mine.pem");
    }
}
