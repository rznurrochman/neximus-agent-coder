//! The Redis client: HELLO 3 with AUTH (RESP3), or AUTH and RESP2 on servers before 6; SELECT; commands and
//! pipelines; and what the menu builds on it: SCAN pages, key types / TTL / memory, the values of every type read
//! in pages and changed field by field, INFO / SLOWLOG / CLIENT LIST parsed for the monitor.
use super::net::{io_err, Dialer, Stream, TlsOpts};
use super::resp::{self, Reply};
use super::{bad, Error, Res};
use std::io::{BufReader, Write};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct RedisCfg {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub db: u32,
    pub tls: TlsOpts,
}

pub struct Redis {
    r: BufReader<Stream>,
    /// 2 or 3
    pub proto: u8,
    pub version: String,
    pub db: u32,
    dead: bool,
}

/// An error reply as an error (400: what the server refused).
fn refused(e: &str) -> Error {
    if e.starts_with("WRONGPASS") || e.starts_with("NOAUTH") || e.contains("invalid password") || e.contains("invalid username-password") {
        return Error::new(401, e.to_string());
    }
    Error::new(400, e.to_string())
}

impl Redis {
    pub fn connect(d: &Dialer, cfg: &RedisCfg) -> Res<Redis> {
        let stream = d.connect(&cfg.host, cfg.port, &cfg.tls)?;
        Redis::over(stream, cfg)
    }

    /// Logs in over an open stream.
    pub fn over(stream: Stream, cfg: &RedisCfg) -> Res<Redis> {
        stream.set_timeout(Some(Duration::from_secs(30)));
        let mut c = Redis { r: BufReader::new(stream), proto: 2, version: String::new(), db: 0, dead: false };
        let mut hello: Vec<Vec<u8>> = vec![b"HELLO".to_vec(), b"3".to_vec()];
        if !cfg.password.is_empty() {
            hello.push(b"AUTH".to_vec());
            hello.push(if cfg.user.is_empty() { b"default".to_vec() } else { cfg.user.as_bytes().to_vec() });
            hello.push(cfg.password.as_bytes().to_vec());
        }
        hello.push(b"SETNAME".to_vec());
        hello.push(b"neximus".to_vec());
        match c.cmd(&hello)? {
            Reply::Error(e) if e.starts_with("ERR unknown command") || e.starts_with("NOPROTO") || e.contains("unknown command") || e.starts_with("ERR Syntax") => {
                // before Redis 6 (or RESP3 turned off): RESP2
                if !cfg.password.is_empty() {
                    let r = if cfg.user.is_empty() || cfg.user == "default" { c.cmd(&["AUTH", &cfg.password])? } else { c.cmd(&["AUTH", &cfg.user, &cfg.password])? };
                    if let Reply::Error(e) = r {
                        return Err(Error::new(401, e));
                    }
                }
                if let Ok(info) = c.call(&["INFO", "server"]) {
                    c.version = info_value(&info.text().unwrap_or_default(), "redis_version").unwrap_or_default();
                }
            }
            Reply::Error(e) if e.starts_with("NOAUTH") => return Err(Error::new(401, "This server needs a password.")),
            Reply::Error(e) => return Err(refused(&e)),
            r => {
                c.proto = 3;
                c.version = r.get("version").and_then(|v| v.text()).unwrap_or_default();
            }
        }
        if cfg.db != 0 {
            c.select(cfg.db)?;
        }
        Ok(c)
    }

    pub fn dead(&self) -> bool {
        self.dead
    }

    pub fn select(&mut self, db: u32) -> Res<()> {
        self.call(&["SELECT".to_string(), db.to_string()])?;
        self.db = db;
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> Res<()> {
        let r = self.r.get_mut().write_all(bytes).and_then(|_| self.r.get_mut().flush());
        r.map_err(|e| {
            self.dead = true;
            io_err(e)
        })
    }

    fn recv(&mut self) -> Res<Reply> {
        loop {
            match resp::read(&mut self.r) {
                // out-of-band messages (client tracking) are not the reply
                Ok(Reply::Push(p)) if p.first().and_then(|x| x.text()).is_some_and(|t| t == "invalidate") => continue,
                Ok(r) => return Ok(r),
                Err(e) => {
                    self.dead = true;
                    return Err(io_err(e));
                }
            }
        }
    }

    /// Sends a command and returns its reply (an error reply too).
    pub fn cmd<A: AsRef<[u8]>>(&mut self, args: &[A]) -> Res<Reply> {
        if self.dead {
            return Err(super::io("The connection was lost."));
        }
        self.send(&resp::encode(args))?;
        self.recv()
    }

    /// A command whose error reply is an error.
    pub fn call<A: AsRef<[u8]>>(&mut self, args: &[A]) -> Res<Reply> {
        match self.cmd(args)? {
            Reply::Error(e) => Err(refused(&e)),
            r => Ok(r),
        }
    }

    /// Several commands in one round trip; the replies in order (error replies included).
    pub fn pipeline(&mut self, cmds: &[Vec<Vec<u8>>]) -> Res<Vec<Reply>> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        let mut buf = Vec::new();
        for c in cmds {
            buf.extend(resp::encode(c));
        }
        self.send(&buf)?;
        (0..cmds.len()).map(|_| self.recv()).collect()
    }

    pub fn close(&mut self) {
        self.r.get_ref().shutdown();
        self.dead = true;
    }

    // ---------- keys ----------

    /// One SCAN step: the next cursor ("0" at the end) and the keys.
    pub fn scan(&mut self, cursor: &str, pattern: &str, count: u32, type_: &str) -> Res<(String, Vec<Vec<u8>>)> {
        let mut args: Vec<Vec<u8>> = vec![b"SCAN".to_vec(), cursor.as_bytes().to_vec()];
        if !pattern.is_empty() && pattern != "*" {
            args.push(b"MATCH".to_vec());
            args.push(pattern.as_bytes().to_vec());
        }
        args.push(b"COUNT".to_vec());
        args.push(count.to_string().into_bytes());
        if !type_.is_empty() {
            args.push(b"TYPE".to_vec());
            args.push(type_.as_bytes().to_vec());
        }
        let r = self.call(&args)?;
        scan_reply(&r)
    }

    /// Type, TTL in ms (-1 none, -2 gone) and memory (None when MEMORY USAGE is not allowed) of keys.
    pub fn key_infos(&mut self, keys: &[Vec<u8>], memory: bool) -> Res<Vec<KeyInfo>> {
        let mut cmds = Vec::new();
        for k in keys {
            cmds.push(vec![b"TYPE".to_vec(), k.clone()]);
            cmds.push(vec![b"PTTL".to_vec(), k.clone()]);
            if memory {
                cmds.push(vec![b"MEMORY".to_vec(), b"USAGE".to_vec(), k.clone(), b"SAMPLES".to_vec(), b"0".to_vec()]);
            }
        }
        let per = if memory { 3 } else { 2 };
        let replies = self.pipeline(&cmds)?;
        Ok(keys
            .iter()
            .zip(replies.chunks(per))
            .map(|(k, r)| KeyInfo {
                key: k.clone(),
                type_: r[0].text().unwrap_or_default(),
                ttl_ms: r[1].int().unwrap_or(-1),
                memory: if memory { r[2].int() } else { None },
            })
            .collect())
    }

    /// The number of items of a key of a type (characters of a string).
    pub fn length(&mut self, key: &[u8], type_: &str) -> Res<Option<i64>> {
        let c: &[u8] = match type_ {
            "string" => b"STRLEN",
            "hash" => b"HLEN",
            "list" => b"LLEN",
            "set" => b"SCARD",
            "zset" => b"ZCARD",
            "stream" => b"XLEN",
            _ => return Ok(None),
        };
        Ok(self.cmd(&[c, key])?.int())
    }

    /// Databases: (index, keys) of those with keys (INFO keyspace), and how many there are (CONFIG GET databases,
    /// 16 when the server does not tell).
    pub fn databases(&mut self) -> Res<(u32, Vec<(u32, i64)>)> {
        let n = match self.cmd(&["CONFIG", "GET", "databases"])? {
            Reply::Error(_) => 16,
            r => r.pairs().first().and_then(|(_, v)| v.int()).unwrap_or(16) as u32,
        };
        let info = self.call(&["INFO", "keyspace"])?.text().unwrap_or_default();
        Ok((n.max(1), parse_keyspace(&info).into_iter().map(|(db, keys, _)| (db, keys)).collect()))
    }
}

pub fn scan_reply(r: &Reply) -> Res<(String, Vec<Vec<u8>>)> {
    let items = r.items();
    if items.len() != 2 {
        return Err(bad("Unexpected SCAN reply"));
    }
    let cursor = items[0].text().unwrap_or_else(|| "0".into());
    let keys = items[1].items().iter().filter_map(|k| k.bytes().map(|b| b.to_vec())).collect();
    Ok((cursor, keys))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyInfo {
    pub key: Vec<u8>,
    pub type_: String,
    pub ttl_ms: i64,
    pub memory: Option<i64>,
}

// ---------- INFO and friends ----------

/// "# Section" / "key:value" lines.
#[cfg(test)]
pub fn parse_info(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if let Some(name) = l.strip_prefix('#') {
            out.push((name.trim().to_string(), Vec::new()));
        } else if let Some((k, v)) = l.split_once(':') {
            if out.is_empty() {
                out.push((String::new(), Vec::new()));
            }
            if let Some(last) = out.last_mut() {
                last.1.push((k.to_string(), v.to_string()));
            }
        }
    }
    out
}

pub fn info_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.trim().strip_prefix(key).and_then(|r| r.strip_prefix(':')).map(|v| v.to_string()))
}

/// db0:keys=12,expires=1,avg_ttl=0 → (0, 12, 1)
pub fn parse_keyspace(text: &str) -> Vec<(u32, i64, i64)> {
    text.lines()
        .filter_map(|l| {
            let (db, rest) = l.trim().split_once(':')?;
            let n: u32 = db.strip_prefix("db")?.parse().ok()?;
            let field = |name: &str| rest.split(',').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).and_then(|(_, v)| v.parse::<i64>().ok())).unwrap_or(0);
            Some((n, field("keys"), field("expires")))
        })
        .collect()
}

/// CLIENT LIST: one map of key=value per line.
pub fn parse_client_list(text: &str) -> Vec<Vec<(String, String)>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split(' ').filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string()))).collect())
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlowEntry {
    pub id: i64,
    pub at: i64,
    pub micros: i64,
    pub command: String,
    pub client: String,
    pub name: String,
}

pub fn parse_slowlog(r: &Reply) -> Vec<SlowEntry> {
    r.items()
        .iter()
        .map(|e| {
            let f = e.items();
            let text = |i: usize| f.get(i).and_then(|v| v.text()).unwrap_or_default();
            let int = |i: usize| f.get(i).and_then(|v| v.int()).unwrap_or(0);
            let args: Vec<String> = f.get(3).map(|a| a.items().iter().map(|x| resp::quote_arg(x.bytes().unwrap_or(b"")).to_string()).collect()).unwrap_or_default();
            SlowEntry { id: int(0), at: int(1), micros: int(2), command: args.join(" "), client: text(4), name: text(5) }
        })
        .collect()
}

/// The numbers the monitor draws, read from INFO.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub version: String,
    pub mode: String,
    pub uptime: i64,
    pub clients: i64,
    pub blocked: i64,
    pub used_memory: i64,
    pub peak_memory: i64,
    pub max_memory: i64,
    pub rss: i64,
    pub frag: f64,
    pub ops: f64,
    pub hits: i64,
    pub misses: i64,
    pub commands: i64,
    pub net_in: f64,
    pub net_out: f64,
    pub evicted: i64,
    pub expired: i64,
    pub role: String,
    pub keyspace: Vec<(u32, i64, i64)>,
}

impl Stats {
    pub fn hit_rate(&self) -> Option<f64> {
        let total = self.hits + self.misses;
        (total > 0).then(|| self.hits as f64 / total as f64)
    }
}

pub fn stats(info: &str) -> Stats {
    let g = |k: &str| info_value(info, k).unwrap_or_default();
    let i = |k: &str| g(k).trim().parse::<i64>().unwrap_or(0);
    let f = |k: &str| g(k).trim().parse::<f64>().unwrap_or(0.0);
    let ks = info.split("# Keyspace").nth(1).unwrap_or("");
    Stats {
        version: g("redis_version"),
        mode: g("redis_mode"),
        uptime: i("uptime_in_seconds"),
        clients: i("connected_clients"),
        blocked: i("blocked_clients"),
        used_memory: i("used_memory"),
        peak_memory: i("used_memory_peak"),
        max_memory: i("maxmemory"),
        rss: i("used_memory_rss"),
        frag: f("mem_fragmentation_ratio"),
        ops: f("instantaneous_ops_per_sec"),
        hits: i("keyspace_hits"),
        misses: i("keyspace_misses"),
        commands: i("total_commands_processed"),
        net_in: f("instantaneous_input_kbps"),
        net_out: f("instantaneous_output_kbps"),
        evicted: i("evicted_keys"),
        expired: i("expired_keys"),
        role: g("role"),
        keyspace: parse_keyspace(ks),
    }
}

/// "a:b:c" → ["a", "b"] namespaces of a key (empty parts kept).
pub fn namespaces(key: &str, sep: &str) -> Vec<String> {
    if sep.is_empty() {
        return Vec::new();
    }
    let parts: Vec<&str> = key.split(sep).collect();
    if parts.len() < 2 {
        return Vec::new();
    }
    parts[..parts.len() - 1].iter().map(|s| s.to_string()).collect()
}

/// Commands the console refuses: they take the connection over.
pub fn blocked_in_console(cmd: &str) -> Option<&'static str> {
    match cmd.to_ascii_uppercase().as_str() {
        "SUBSCRIBE" | "PSUBSCRIBE" | "SSUBSCRIBE" | "MONITOR" | "SYNC" | "PSYNC" => Some("This command takes the connection over; run it in redis-cli (Konsole menu)."),
        "QUIT" | "RESET" => Some("Use Disconnect instead."),
        "HELLO" => Some("The console already speaks RESP3 when the server can."),
        _ => None,
    }
}

/// Commands that change data (refused on a read-only connection).
pub fn writes(cmd: &str) -> bool {
    const W: &[&str] = &[
        "SET", "SETNX", "SETEX", "PSETEX", "MSET", "MSETNX", "APPEND", "INCR", "INCRBY", "INCRBYFLOAT", "DECR", "DECRBY", "GETSET", "GETDEL", "GETEX", "SETRANGE", "DEL", "UNLINK", "EXPIRE", "PEXPIRE",
        "EXPIREAT", "PEXPIREAT", "PERSIST", "RENAME", "RENAMENX", "MOVE", "COPY", "RESTORE", "HSET", "HSETNX", "HMSET", "HDEL", "HINCRBY", "HINCRBYFLOAT", "LPUSH", "RPUSH", "LPUSHX", "RPUSHX", "LPOP", "RPOP",
        "LSET", "LREM", "LTRIM", "LINSERT", "LMOVE", "RPOPLPUSH", "BLPOP", "BRPOP", "BLMOVE", "SADD", "SREM", "SPOP", "SMOVE", "SINTERSTORE", "SUNIONSTORE", "SDIFFSTORE", "ZADD", "ZREM", "ZINCRBY", "ZPOPMIN",
        "ZPOPMAX", "ZREMRANGEBYSCORE", "ZREMRANGEBYRANK", "ZREMRANGEBYLEX", "ZUNIONSTORE", "ZINTERSTORE", "ZRANGESTORE", "XADD", "XDEL", "XTRIM", "XGROUP", "XACK", "XCLAIM", "XAUTOCLAIM", "FLUSHDB", "FLUSHALL",
        "SWAPDB", "PFADD", "PFMERGE", "GEOADD", "SETBIT", "BITOP", "BITFIELD", "EVAL", "EVALSHA", "FCALL", "FUNCTION", "SCRIPT", "CONFIG", "SHUTDOWN", "DEBUG", "JSON.SET", "JSON.DEL", "JSON.MERGE",
    ];
    W.contains(&cmd.to_ascii_uppercase().as_str())
}

/// Turns TTL milliseconds into "no expiry", "12 s", "3 h 2 min", ...
pub fn ttl_text(ms: i64) -> String {
    match ms {
        -1 => "no expiry".into(),
        -2 => "gone".into(),
        ms if ms < 0 => "?".into(),
        ms => {
            let s = ms / 1000;
            if s < 60 {
                format!("{s} s")
            } else if s < 3600 {
                format!("{} min {} s", s / 60, s % 60)
            } else if s < 86400 {
                format!("{} h {} min", s / 3600, s % 3600 / 60)
            } else {
                format!("{} d {} h", s / 86400, s % 86400 / 3600)
            }
        }
    }
}

#[cfg(test)]
pub mod fake {
    //! A small RESP server on a thread for the tests: keys in memory, enough commands for the client, the browser
    //! and export / import.
    use super::super::resp::{self, Reply};
    use std::collections::{BTreeMap, HashMap};
    use std::io::{BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    pub enum Val {
        Str(Vec<u8>),
        Hash(BTreeMap<Vec<u8>, Vec<u8>>),
        List(Vec<Vec<u8>>),
        Set(std::collections::BTreeSet<Vec<u8>>),
        ZSet(Vec<(Vec<u8>, f64)>),
        Stream(Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>),
    }

    #[derive(Default)]
    pub struct Data {
        pub dbs: HashMap<u32, BTreeMap<Vec<u8>, (Val, i64)>>,
        pub password: Option<String>,
        pub resp3: bool,
        pub seq: u64,
    }

    pub type Shared = Arc<Mutex<Data>>;

    fn bulk(b: &[u8]) -> Reply {
        Reply::Bulk(b.to_vec())
    }
    fn ok() -> Reply {
        Reply::Simple("OK".into())
    }

    fn glob(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => glob(&p[1..], s) || (!s.is_empty() && glob(p, &s[1..])),
            (Some(b'?'), Some(_)) => glob(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => glob(&p[1..], &s[1..]),
            _ => false,
        }
    }

    /// Starts the server: its port and its data.
    pub fn start(password: Option<&str>, resp3: bool) -> (u16, Shared) {
        start_at("127.0.0.1:0", password, resp3)
    }

    pub fn start_at(addr: &str, password: Option<&str>, resp3: bool) -> (u16, Shared) {
        let l = TcpListener::bind(addr).unwrap();
        let port = l.local_addr().unwrap().port();
        let data: Shared = Arc::new(Mutex::new(Data { password: password.map(String::from), resp3, ..Default::default() }));
        let d2 = data.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let d = d2.clone();
                std::thread::spawn(move || serve(s, d));
            }
        });
        (port, data)
    }

    fn serve(s: std::net::TcpStream, data: Shared) {
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        let mut db = 0u32;
        let mut authed = data.lock().unwrap().password.is_none();
        let mut proto3 = false;
        loop {
            let Ok(req) = resp::read(&mut r) else { return };
            let args: Vec<Vec<u8>> = req.items().iter().map(|a| a.bytes().unwrap_or(b"").to_vec()).collect();
            if args.is_empty() {
                return;
            }
            let reply = handle(&args, &data, &mut db, &mut authed, &mut proto3);
            if w.write_all(&write(&reply, proto3)).is_err() {
                return;
            }
        }
    }

    fn write(r: &Reply, p3: bool) -> Vec<u8> {
        match r {
            Reply::Simple(s) => format!("+{s}\r\n").into_bytes(),
            Reply::Error(e) => format!("-{e}\r\n").into_bytes(),
            Reply::Int(i) => format!(":{i}\r\n").into_bytes(),
            Reply::Bulk(b) => {
                let mut o = format!("${}\r\n", b.len()).into_bytes();
                o.extend(b);
                o.extend(b"\r\n");
                o
            }
            Reply::Nil => if p3 { b"_\r\n".to_vec() } else { b"$-1\r\n".to_vec() },
            Reply::Array(a) => {
                let mut o = format!("*{}\r\n", a.len()).into_bytes();
                for x in a {
                    o.extend(write(x, p3));
                }
                o
            }
            Reply::Map(m) if p3 => {
                let mut o = format!("%{}\r\n", m.len()).into_bytes();
                for (k, v) in m {
                    o.extend(write(k, p3));
                    o.extend(write(v, p3));
                }
                o
            }
            Reply::Map(m) => write(&Reply::Array(m.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect()), p3),
            Reply::Double(f) => if p3 { format!(",{f}\r\n").into_bytes() } else { write(&bulk(f.to_string().as_bytes()), p3) },
            other => write(&bulk(other.text().unwrap_or_default().as_bytes()), p3),
        }
    }

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn handle(a: &[Vec<u8>], data: &Shared, db: &mut u32, authed: &mut bool, p3: &mut bool) -> Reply {
        let cmd = String::from_utf8_lossy(&a[0]).to_ascii_uppercase();
        let s = |i: usize| String::from_utf8_lossy(a.get(i).map(|v| v.as_slice()).unwrap_or(b"")).into_owned();
        let mut d = data.lock().unwrap();
        if cmd == "HELLO" {
            if !d.resp3 {
                return Reply::Error("ERR unknown command 'HELLO'".into());
            }
            if a.len() >= 5 && s(2).eq_ignore_ascii_case("AUTH") {
                if d.password.as_deref() != Some(&s(4)) {
                    return Reply::Error("WRONGPASS invalid username-password pair or user is disabled.".into());
                }
                *authed = true;
            }
            if !*authed {
                return Reply::Error("NOAUTH HELLO must be called with the client already authenticated".into());
            }
            *p3 = s(1) == "3";
            return Reply::Map(vec![(bulk(b"server"), bulk(b"redis")), (bulk(b"version"), bulk(b"7.2.0")), (bulk(b"proto"), Reply::Int(3))]);
        }
        if cmd == "AUTH" {
            let pass = s(a.len() - 1);
            if d.password.as_deref() == Some(&pass) {
                *authed = true;
                return ok();
            }
            return Reply::Error("WRONGPASS invalid password".into());
        }
        if !*authed {
            return Reply::Error("NOAUTH Authentication required.".into());
        }
        let t = now();
        let space = d.dbs.entry(*db).or_default();
        space.retain(|_, (_, exp)| *exp < 0 || *exp > t);
        let key = a.get(1).cloned().unwrap_or_default();
        match cmd.as_str() {
            "PING" => Reply::Simple("PONG".into()),
            "SELECT" => {
                *db = s(1).parse().unwrap_or(0);
                ok()
            }
            "CONFIG" => Reply::Array(vec![bulk(b"databases"), bulk(b"16")]),
            "INFO" => {
                let mut text = String::from("# Server\r\nredis_version:7.2.0\r\nredis_mode:standalone\r\nuptime_in_seconds:100\r\n# Clients\r\nconnected_clients:2\r\n# Memory\r\nused_memory:1048576\r\nmaxmemory:0\r\n# Stats\r\ninstantaneous_ops_per_sec:12\r\nkeyspace_hits:30\r\nkeyspace_misses:10\r\n# Keyspace\r\n");
                let mut dbs: Vec<_> = d.dbs.iter().filter(|(_, m)| !m.is_empty()).map(|(n, m)| (*n, m.len())).collect();
                dbs.sort();
                for (n, c) in dbs {
                    text.push_str(&format!("db{n}:keys={c},expires=0,avg_ttl=0\r\n"));
                }
                bulk(text.as_bytes())
            }
            "SCAN" => {
                let cursor: usize = s(1).parse().unwrap_or(0);
                let mut pattern = b"*".to_vec();
                let mut count = 10usize;
                let mut ty = String::new();
                let mut i = 2;
                while i + 1 < a.len() {
                    match s(i).to_ascii_uppercase().as_str() {
                        "MATCH" => pattern = a[i + 1].clone(),
                        "COUNT" => count = s(i + 1).parse().unwrap_or(10),
                        "TYPE" => ty = s(i + 1),
                        _ => {}
                    }
                    i += 2;
                }
                let keys: Vec<(Vec<u8>, &str)> = space.iter().map(|(k, (v, _))| (k.clone(), type_of(v))).collect();
                let end = (cursor + count).min(keys.len());
                let page: Vec<Reply> = keys[cursor.min(end)..end].iter().filter(|(k, t)| glob(&pattern, k) && (ty.is_empty() || ty == *t)).map(|(k, _)| bulk(k)).collect();
                let next = if end >= keys.len() { 0 } else { end };
                Reply::Array(vec![bulk(next.to_string().as_bytes()), Reply::Array(page)])
            }
            "TYPE" => Reply::Simple(space.get(&key).map(|(v, _)| type_of(v)).unwrap_or("none").into()),
            "PTTL" => Reply::Int(match space.get(&key) {
                None => -2,
                Some((_, e)) if *e < 0 => -1,
                Some((_, e)) => e - t,
            }),
            "MEMORY" => Reply::Int(space.get(&a[2]).map(|_| 64).unwrap_or(0)),
            "EXISTS" => Reply::Int(a[1..].iter().filter(|k| space.contains_key(*k)).count() as i64),
            "DEL" | "UNLINK" => Reply::Int(a[1..].iter().filter(|k| space.remove(*k).is_some()).count() as i64),
            "PEXPIRE" => match space.get_mut(&key) {
                Some(e) => {
                    e.1 = t + s(2).parse::<i64>().unwrap_or(0);
                    Reply::Int(1)
                }
                None => Reply::Int(0),
            },
            "EXPIRE" => match space.get_mut(&key) {
                Some(e) => {
                    e.1 = t + s(2).parse::<i64>().unwrap_or(0) * 1000;
                    Reply::Int(1)
                }
                None => Reply::Int(0),
            },
            "RENAMENX" => {
                if space.contains_key(&a[2]) {
                    return Reply::Int(0);
                }
                match space.remove(&key) {
                    Some(v) => {
                        space.insert(a[2].clone(), v);
                        Reply::Int(1)
                    }
                    None => Reply::Error("ERR no such key".into()),
                }
            }
            "PERSIST" => match space.get_mut(&key) {
                Some(e) => {
                    e.1 = -1;
                    Reply::Int(1)
                }
                None => Reply::Int(0),
            },
            "RENAME" => match space.remove(&key) {
                Some(v) => {
                    space.insert(a[2].clone(), v);
                    ok()
                }
                None => Reply::Error("ERR no such key".into()),
            },
            "SET" => {
                let keep = a.iter().any(|x| x.eq_ignore_ascii_case(b"KEEPTTL"));
                let exp = if keep { space.get(&key).map(|e| e.1).unwrap_or(-1) } else { -1 };
                space.insert(key, (Val::Str(a[2].clone()), exp));
                ok()
            }
            "GET" => match space.get(&key) {
                Some((Val::Str(v), _)) => bulk(v),
                Some(_) => Reply::Error("WRONGTYPE Operation against a key holding the wrong kind of value".into()),
                None => Reply::Nil,
            },
            "STRLEN" => Reply::Int(match space.get(&key) {
                Some((Val::Str(v), _)) => v.len() as i64,
                _ => 0,
            }),
            "GETRANGE" => match space.get(&key) {
                Some((Val::Str(v), _)) => {
                    let e = (s(3).parse::<usize>().unwrap_or(0) + 1).min(v.len());
                    bulk(&v[s(2).parse::<usize>().unwrap_or(0).min(e)..e])
                }
                _ => bulk(b""),
            },
            "HSET" => {
                let e = space.entry(key).or_insert((Val::Hash(BTreeMap::new()), -1));
                let Val::Hash(h) = &mut e.0 else { return Reply::Error("WRONGTYPE".into()) };
                let mut n = 0;
                for p in a[2..].chunks(2) {
                    if h.insert(p[0].clone(), p[1].clone()).is_none() {
                        n += 1;
                    }
                }
                Reply::Int(n)
            }
            "HDEL" => match space.get_mut(&key) {
                Some((Val::Hash(h), _)) => Reply::Int(a[2..].iter().filter(|f| h.remove(*f).is_some()).count() as i64),
                _ => Reply::Int(0),
            },
            "HLEN" => Reply::Int(match space.get(&key) {
                Some((Val::Hash(h), _)) => h.len() as i64,
                _ => 0,
            }),
            "HSCAN" | "SSCAN" | "HGETALL" | "SMEMBERS" => {
                let items: Vec<Reply> = match space.get(&key) {
                    Some((Val::Hash(h), _)) => h.iter().flat_map(|(f, v)| [bulk(f), bulk(v)]).collect(),
                    Some((Val::Set(m), _)) => m.iter().map(|x| bulk(x)).collect(),
                    _ => Vec::new(),
                };
                if cmd.ends_with("SCAN") {
                    Reply::Array(vec![bulk(b"0"), Reply::Array(items)])
                } else {
                    Reply::Array(items)
                }
            }
            "RPUSH" | "LPUSH" => {
                let e = space.entry(key).or_insert((Val::List(Vec::new()), -1));
                let Val::List(l) = &mut e.0 else { return Reply::Error("WRONGTYPE".into()) };
                for v in &a[2..] {
                    if cmd == "RPUSH" { l.push(v.clone()) } else { l.insert(0, v.clone()) }
                }
                Reply::Int(l.len() as i64)
            }
            "LLEN" => Reply::Int(match space.get(&key) {
                Some((Val::List(l), _)) => l.len() as i64,
                _ => 0,
            }),
            "LRANGE" => match space.get(&key) {
                Some((Val::List(l), _)) => {
                    let n = l.len() as i64;
                    let fix = |x: i64| if x < 0 { (n + x).max(0) } else { x.min(n - 1) };
                    let (st, en) = (fix(s(2).parse().unwrap_or(0)), fix(s(3).parse().unwrap_or(-1)));
                    Reply::Array(if n == 0 || st > en { vec![] } else { l[st as usize..=en as usize].iter().map(|x| bulk(x)).collect() })
                }
                _ => Reply::Array(vec![]),
            },
            "LSET" => match space.get_mut(&key) {
                Some((Val::List(l), _)) => match l.get_mut(s(2).parse::<usize>().unwrap_or(usize::MAX)) {
                    Some(slot) => {
                        *slot = a[3].clone();
                        ok()
                    }
                    None => Reply::Error("ERR index out of range".into()),
                },
                _ => Reply::Error("ERR no such key".into()),
            },
            "LREM" => match space.get_mut(&key) {
                Some((Val::List(l), _)) => {
                    let before = l.len();
                    if let Some(i) = l.iter().position(|x| *x == a[3]) {
                        l.remove(i);
                    }
                    Reply::Int((before - l.len()) as i64)
                }
                _ => Reply::Int(0),
            },
            "SADD" => {
                let e = space.entry(key).or_insert((Val::Set(Default::default()), -1));
                let Val::Set(m) = &mut e.0 else { return Reply::Error("WRONGTYPE".into()) };
                Reply::Int(a[2..].iter().filter(|x| m.insert((*x).clone())).count() as i64)
            }
            "SREM" => match space.get_mut(&key) {
                Some((Val::Set(m), _)) => Reply::Int(a[2..].iter().filter(|x| m.remove(*x)).count() as i64),
                _ => Reply::Int(0),
            },
            "SCARD" => Reply::Int(match space.get(&key) {
                Some((Val::Set(m), _)) => m.len() as i64,
                _ => 0,
            }),
            "ZADD" => {
                let e = space.entry(key).or_insert((Val::ZSet(Vec::new()), -1));
                let Val::ZSet(z) = &mut e.0 else { return Reply::Error("WRONGTYPE".into()) };
                let mut n = 0;
                for p in a[2..].chunks(2) {
                    let score: f64 = String::from_utf8_lossy(&p[0]).parse().unwrap_or(0.0);
                    match z.iter_mut().find(|(m, _)| *m == p[1]) {
                        Some(x) => x.1 = score,
                        None => {
                            z.push((p[1].clone(), score));
                            n += 1;
                        }
                    }
                }
                z.sort_by(|x, y| x.1.partial_cmp(&y.1).unwrap().then(x.0.cmp(&y.0)));
                Reply::Int(n)
            }
            "ZREM" => match space.get_mut(&key) {
                Some((Val::ZSet(z), _)) => {
                    let before = z.len();
                    z.retain(|(m, _)| !a[2..].contains(m));
                    Reply::Int((before - z.len()) as i64)
                }
                _ => Reply::Int(0),
            },
            "ZCARD" => Reply::Int(match space.get(&key) {
                Some((Val::ZSet(z), _)) => z.len() as i64,
                _ => 0,
            }),
            "ZRANGE" => match space.get(&key) {
                Some((Val::ZSet(z), _)) => {
                    let n = z.len() as i64;
                    let fix = |x: i64| if x < 0 { (n + x).max(0) } else { x.min(n - 1) };
                    let (st, en) = (fix(s(2).parse().unwrap_or(0)), fix(s(3).parse().unwrap_or(-1)));
                    let with = a.iter().any(|x| x.eq_ignore_ascii_case(b"WITHSCORES"));
                    let slice = if n == 0 || st > en { &[][..] } else { &z[st as usize..=en as usize] };
                    if with && *p3 {
                        Reply::Array(slice.iter().map(|(m, sc)| Reply::Array(vec![bulk(m), Reply::Double(*sc)])).collect())
                    } else {
                        Reply::Array(slice.iter().flat_map(|(m, sc)| if with { vec![bulk(m), bulk(sc.to_string().as_bytes())] } else { vec![bulk(m)] }).collect())
                    }
                }
                _ => Reply::Array(vec![]),
            },
            "XADD" => {
                let seq = {
                    let n = d_seq(&mut d);
                    n
                };
                let space = d.dbs.entry(*db).or_default();
                let e = space.entry(key).or_insert((Val::Stream(Vec::new()), -1));
                let Val::Stream(st) = &mut e.0 else { return Reply::Error("WRONGTYPE".into()) };
                let id = if s(2) == "*" { format!("{}-0", 1000 + seq) } else { s(2) };
                st.push((id.clone(), a[3..].chunks(2).map(|p| (p[0].clone(), p[1].clone())).collect()));
                bulk(id.as_bytes())
            }
            "XLEN" => Reply::Int(match space.get(&key) {
                Some((Val::Stream(st), _)) => st.len() as i64,
                _ => 0,
            }),
            "XRANGE" => match space.get(&key) {
                Some((Val::Stream(st), _)) => {
                    let count = if s(4).eq_ignore_ascii_case("COUNT") { s(5).parse().unwrap_or(usize::MAX) } else { usize::MAX };
                    let start = s(2);
                    let excl = start.strip_prefix('(').map(String::from);
                    Reply::Array(
                        st.iter()
                            .filter(|(id, _)| match &excl {
                                Some(x) => id > x,
                                None => start == "-" || *id >= start,
                            })
                            .take(count)
                            .map(|(id, f)| Reply::Array(vec![bulk(id.as_bytes()), Reply::Array(f.iter().flat_map(|(k, v)| [bulk(k), bulk(v)]).collect())]))
                            .collect(),
                    )
                }
                _ => Reply::Array(vec![]),
            },
            "XDEL" => match space.get_mut(&key) {
                Some((Val::Stream(st), _)) => {
                    let before = st.len();
                    st.retain(|(id, _)| !a[2..].iter().any(|x| x == id.as_bytes()));
                    Reply::Int((before - st.len()) as i64)
                }
                _ => Reply::Int(0),
            },
            "SLOWLOG" => Reply::Array(vec![Reply::Array(vec![Reply::Int(1), Reply::Int(1_700_000_000), Reply::Int(15000), Reply::Array(vec![bulk(b"KEYS"), bulk(b"*")]), bulk(b"127.0.0.1:5000"), bulk(b"")])]),
            "CLIENT" => bulk(b"id=3 addr=127.0.0.1:5000 name=neximus age=5 idle=0 db=0 cmd=client|list\nid=4 addr=127.0.0.1:5001 name= age=50 idle=40 db=1 cmd=get\n"),
            "ECHO" => bulk(&key),
            _ => Reply::Error(format!("ERR unknown command '{}'", s(0))),
        }
    }

    fn d_seq(d: &mut Data) -> u64 {
        d.seq += 1;
        d.seq
    }

    fn type_of(v: &Val) -> &'static str {
        match v {
            Val::Str(_) => "string",
            Val::Hash(_) => "hash",
            Val::List(_) => "list",
            Val::Set(_) => "set",
            Val::ZSet(_) => "zset",
            Val::Stream(_) => "stream",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(port: u16, password: &str) -> RedisCfg {
        RedisCfg { host: "127.0.0.1".into(), port, password: password.into(), ..Default::default() }
    }

    #[test]
    fn hello_auth_select_and_commands() {
        let (port, _) = fake::start(Some("pw"), true);
        let mut c = Redis::connect(&Dialer::direct(), &RedisCfg { db: 2, ..cfg(port, "pw") }).unwrap();
        assert_eq!((c.proto, c.version.as_str(), c.db), (3, "7.2.0", 2));
        c.call(&["SET", "a:b:1", "x"]).unwrap();
        assert_eq!(c.call(&["GET", "a:b:1"]).unwrap(), Reply::Bulk(b"x".to_vec()));
        assert!(c.call(&["NOPE"]).is_err());
        let replies = c.pipeline(&[vec![b"PING".to_vec()], vec![b"ECHO".to_vec(), b"hi".to_vec()]]).unwrap();
        assert_eq!(replies[1], Reply::Bulk(b"hi".to_vec()));
        // wrong password: 401
        let e = Redis::connect(&Dialer::direct(), &cfg(port, "bad")).err().unwrap();
        assert_eq!(e.status, 401);
        let e = Redis::connect(&Dialer::direct(), &cfg(port, "")).err().unwrap();
        assert_eq!(e.status, 401);
    }

    #[test]
    fn resp2_fallback() {
        let (port, _) = fake::start(Some("pw"), false);
        let mut c = Redis::connect(&Dialer::direct(), &cfg(port, "pw")).unwrap();
        assert_eq!(c.proto, 2);
        assert_eq!(c.version, "7.2.0");
        c.call(&["HSET", "h", "f", "v", "g", "w"]).unwrap();
        let r = c.call(&["HGETALL", "h"]).unwrap();
        assert_eq!(r.pairs().len(), 2);
    }

    #[test]
    fn scanning_and_infos() {
        let (port, _) = fake::start(None, true);
        let mut c = Redis::connect(&Dialer::direct(), &cfg(port, "")).unwrap();
        for i in 0..25 {
            c.call(&["SET".to_string(), format!("user:{i}"), "v".into()]).unwrap();
        }
        c.call(&["RPUSH", "queue", "a"]).unwrap();
        c.call(&["PEXPIRE", "queue", "60000"]).unwrap();
        let mut cursor = "0".to_string();
        let mut all = Vec::new();
        loop {
            let (next, keys) = c.scan(&cursor, "user:*", 10, "").unwrap();
            all.extend(keys);
            if next == "0" {
                break;
            }
            cursor = next;
        }
        assert_eq!(all.len(), 25);
        let infos = c.key_infos(&[b"queue".to_vec(), b"user:1".to_vec()], true).unwrap();
        assert_eq!(infos[0].type_, "list");
        assert!(infos[0].ttl_ms > 0 && infos[0].ttl_ms <= 60000);
        assert_eq!(infos[1].ttl_ms, -1);
        assert_eq!(infos[1].memory, Some(64));
        assert_eq!(c.length(b"queue", "list").unwrap(), Some(1));
        let (n, dbs) = c.databases().unwrap();
        assert_eq!(n, 16);
        assert_eq!(dbs, vec![(0, 26)]);
        let info = c.call(&["INFO"]).unwrap().text().unwrap();
        let s = stats(&info);
        assert_eq!((s.clients, s.ops, s.hit_rate()), (2, 12.0, Some(0.75)));
        assert_eq!(s.keyspace, vec![(0, 26, 0)]);
        let slow = parse_slowlog(&c.call(&["SLOWLOG", "GET", "10"]).unwrap());
        assert_eq!(slow[0].command, "KEYS *");
        let clients = parse_client_list(&c.call(&["CLIENT", "LIST"]).unwrap().text().unwrap());
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[1].iter().find(|(k, _)| k == "cmd").map(|x| x.1.as_str()), Some("get"));
    }

    #[test]
    fn helpers() {
        assert_eq!(namespaces("a:b:c", ":"), vec!["a", "b"]);
        assert!(namespaces("abc", ":").is_empty());
        assert_eq!(ttl_text(-1), "no expiry");
        assert_eq!(ttl_text(90_000), "1 min 30 s");
        assert!(writes("set") && !writes("GET"));
        assert!(blocked_in_console("subscribe").is_some());
        let info = parse_info("# Server\r\nredis_version:7.0\r\n\r\n# Clients\r\nconnected_clients:1\r\n");
        assert_eq!(info.len(), 2);
        assert_eq!(info[1].1[0], ("connected_clients".to_string(), "1".to_string()));
    }
}
