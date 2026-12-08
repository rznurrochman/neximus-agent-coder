//! The live connections: one per saved connection, opened on Connect with its tunnel(s). Each has a main client
//! (browser and MongoDB console) and, for Redis, a console client of its own (SELECT, MULTI and CLIENT state stay
//! there). A client that lost its connection is opened again on the next use. The monitor opens its own clients.
use super::mongo::{Mongo, MongoCfg};
use super::net::Dialer;
use super::records::{Kind, NoConn};
use super::redis::{Redis, RedisCfg};
use super::{Error, Res};
use crate::views::sql::sqlcore::tunnel::SshServer;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct Live {
    pub kind: Kind,
    pub dialer: Arc<Dialer>,
    pub rcfg: Option<RedisCfg>,
    pub mcfg: Option<MongoCfg>,
    pub version: String,
    pub via: Option<String>,
    pub read_only: AtomicBool,
    redis: Mutex<Option<Redis>>,
    console: Mutex<Option<Redis>>,
    mongo: Mutex<Option<Mongo>>,
}

/// What connecting needs besides the record.
#[derive(Clone, Default)]
pub struct Opening {
    pub password: String,
    pub server: Option<SshServer>,
    pub trust: Vec<String>,
}

pub type Trusted = Vec<(String, String)>;

fn map() -> &'static Mutex<HashMap<String, Arc<Live>>> {
    static M: OnceLock<Mutex<HashMap<String, Arc<Live>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn connecting() -> &'static Mutex<Vec<String>> {
    static M: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn open(rec: &NoConn, o: &Opening) -> Res<(Live, Trusted)> {
    let dialer = Arc::new(Dialer::new(o.server.clone(), o.trust.clone()));
    let (rcfg, mcfg, version, redis, mongo) = match rec.kind {
        Kind::Redis => {
            let cfg = rec.redis_cfg(&o.password)?;
            let c = Redis::connect(&dialer, &cfg)?;
            let v = if c.version.is_empty() { "Redis".to_string() } else { format!("Redis {}", c.version) };
            (Some(cfg), None, v, Some(c), None)
        }
        Kind::Mongo => {
            let cfg = rec.mongo_cfg(&o.password)?;
            let c = Mongo::connect(&dialer, &cfg)?;
            let v = format!("MongoDB {}{} on {}:{}", c.version, if c.secondary { " (secondary)" } else { "" }, c.host.0, c.host.1);
            (None, Some(cfg), v, None, Some(c))
        }
    };
    let trusted = lock(&dialer.trusted).clone();
    let live = Live {
        kind: rec.kind,
        via: dialer.via(),
        dialer,
        rcfg,
        mcfg,
        version,
        read_only: AtomicBool::new(rec.read_only),
        redis: Mutex::new(redis),
        console: Mutex::new(None),
        mongo: Mutex::new(mongo),
    };
    Ok((live, trusted))
}

/// Connects (nothing to do when connected). Returns the server's version and host keys to remember.
pub fn connect(rec: &NoConn, o: &Opening) -> Res<(String, Trusted)> {
    if let Some(l) = lock(map()).get(&rec.id) {
        return Ok((l.version.clone(), Vec::new()));
    }
    {
        let mut c = lock(connecting());
        if c.contains(&rec.id) {
            return Err(Error::new(409, "Already connecting."));
        }
        c.push(rec.id.clone());
    }
    let r = open(rec, o);
    lock(connecting()).retain(|x| *x != rec.id);
    let (live, trusted) = r?;
    let v = live.version.clone();
    lock(map()).insert(rec.id.clone(), Arc::new(live));
    Ok((v, trusted))
}

/// Tries a connection that may not be saved: the version, the tunnel's server, host keys to remember.
pub fn test(rec: &NoConn, o: &Opening) -> Res<(String, Option<String>, Trusted)> {
    let (live, trusted) = open(rec, o)?;
    let out = (live.version.clone(), live.via.clone(), trusted);
    live.close();
    Ok(out)
}

pub fn is_connected(id: &str) -> bool {
    lock(map()).contains_key(id)
}

pub fn is_connecting(id: &str) -> bool {
    lock(connecting()).iter().any(|x| x == id)
}

pub fn live(id: &str) -> Res<Arc<Live>> {
    lock(map()).get(id).cloned().ok_or_else(|| Error::new(404, "Not connected."))
}

pub fn disconnect(id: &str) {
    let l = lock(map()).remove(id);
    if let Some(l) = l {
        l.close();
    }
}

pub fn set_read_only(id: &str, on: bool) {
    if let Some(l) = lock(map()).get(id) {
        l.read_only.store(on, Ordering::SeqCst);
    }
}

impl Live {
    fn close(&self) {
        if let Some(c) = lock(&self.redis).as_mut() {
            c.close();
        }
        if let Some(c) = lock(&self.console).as_mut() {
            c.close();
        }
        if let Some(c) = lock(&self.mongo).as_mut() {
            c.close();
        }
        self.dialer.close();
    }

    pub fn new_redis(&self) -> Res<Redis> {
        let cfg = self.rcfg.as_ref().ok_or_else(|| super::bad("Not a Redis connection."))?;
        Redis::connect(&self.dialer, cfg)
    }

    pub fn new_mongo(&self) -> Res<Mongo> {
        let cfg = self.mcfg.as_ref().ok_or_else(|| super::bad("Not a MongoDB connection."))?;
        Mongo::connect(&self.dialer, cfg)
    }

    /// Runs on the main Redis client, in database `db` (opened again when it was lost).
    pub fn redis<T>(&self, db: Option<u32>, f: impl FnOnce(&mut Redis) -> Res<T>) -> Res<T> {
        let mut g = lock(&self.redis);
        if g.as_ref().is_none_or(|c| c.dead()) {
            *g = Some(self.new_redis()?);
        }
        let c = g.as_mut().ok_or_else(|| super::io("no client"))?;
        if let Some(db) = db.filter(|d| *d != c.db) {
            c.select(db)?;
        }
        f(c)
    }

    /// Runs on the console's Redis client.
    pub fn console<T>(&self, f: impl FnOnce(&mut Redis) -> Res<T>) -> Res<T> {
        let mut g = lock(&self.console);
        if g.as_ref().is_none_or(|c| c.dead()) {
            *g = Some(self.new_redis()?);
        }
        f(g.as_mut().ok_or_else(|| super::io("no client"))?)
    }

    /// The console client's database, when it is open.
    pub fn console_db(&self) -> Option<u32> {
        lock(&self.console).as_ref().map(|c| c.db)
    }

    pub fn mongo<T>(&self, f: impl FnOnce(&mut Mongo) -> Res<T>) -> Res<T> {
        let mut g = lock(&self.mongo);
        if g.as_ref().is_none_or(|c| c.dead()) {
            *g = Some(self.new_mongo()?);
        }
        f(g.as_mut().ok_or_else(|| super::io("no client"))?)
    }

    /// The default database of a MongoDB connection.
    pub fn default_db(&self) -> String {
        lock(&self.mongo).as_ref().map(|m| m.default_db.clone()).unwrap_or_else(|| {
            let db = self.mcfg.as_ref().map(|c| c.uri.db.clone()).unwrap_or_default();
            if db.is_empty() { "test".into() } else { db }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::records::{normalize, ConnInput};
    use super::*;

    #[test]
    fn connect_use_disconnect() {
        let (port, _) = super::super::redis::fake::start(None, true);
        let (rec, _) = normalize(&ConnInput { kind: "redis".into(), host: "127.0.0.1".into(), port: port.to_string(), ..Default::default() }, None, &[]).unwrap();
        let (v, trusted) = connect(&rec, &Opening::default()).unwrap();
        assert_eq!(v, "Redis 7.2.0");
        assert!(trusted.is_empty());
        assert!(is_connected(&rec.id));
        let l = live(&rec.id).unwrap();
        l.redis(Some(1), |c| c.call(&["SET", "k", "v"]).map(|_| ())).unwrap();
        assert_eq!(l.redis(Some(1), |c| c.call(&["GET", "k"])).unwrap().text().as_deref(), Some("v"));
        assert!(l.redis(Some(0), |c| c.call(&["GET", "k"])).unwrap() == super::super::resp::Reply::Nil);
        l.console(|c| c.select(3)).unwrap();
        assert_eq!(l.console_db(), Some(3));
        disconnect(&rec.id);
        assert!(!is_connected(&rec.id));
        assert!(live(&rec.id).is_err());
        let (mport, _) = super::super::mongo::fake::start(None);
        let (m, _) = normalize(&ConnInput { kind: "mongo".into(), url: format!("mongodb://127.0.0.1:{mport}/app"), ..Default::default() }, None, &[]).unwrap();
        let (v, via, _) = test(&m, &Opening::default()).unwrap();
        assert_eq!((v.as_str(), via), (format!("MongoDB 7.0.0 on 127.0.0.1:{mport}").as_str(), None));
        assert!(!is_connected(&m.id));
    }
}
