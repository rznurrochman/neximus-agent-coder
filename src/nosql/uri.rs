//! Connection strings: redis:// and rediss:// (user, password, host, port, database index), mongodb:// and
//! mongodb+srv:// (several hosts, the authentication database, options). Passwords are taken out of a string
//! before it is saved (they are kept encrypted beside it) and put back to connect.

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn pct_encode(s: &str) -> String {
    let mut o = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            o.push(c as char);
        } else {
            o.push_str(&format!("%{c:02X}"));
        }
    }
    o
}

/// host[:port] (also [v6]:port) with a default port.
pub fn host_port(s: &str, default: u16) -> Result<(String, u16), String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("A host is missing.".into());
    }
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']').ok_or("A [ of an IPv6 address is not closed.")?;
        let host = rest[..end].to_string();
        let after = &rest[end + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| format!("Bad port {p}"))?,
            None if after.is_empty() => default,
            None => return Err(format!("Bad host {s}")),
        };
        return Ok((host, port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Ok((h.to_string(), p.parse::<u16>().map_err(|_| format!("Bad port {p}"))?)),
        _ => Ok((s.to_string(), default)),
    }
}

// ---------- Redis ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RedisUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub db: u32,
}

pub fn parse_redis(url: &str) -> Result<RedisUrl, String> {
    let url = url.trim();
    let (tls, rest) = if let Some(r) = url.strip_prefix("rediss://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("redis://") {
        (false, r)
    } else {
        return Err("A Redis URL starts with redis:// or rediss://".into());
    };
    let (rest, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let (auth, hostpart) = match rest.rfind('@') {
        Some(i) => (Some(&rest[..i]), &rest[i + 1..]),
        None => (None, rest),
    };
    let (hostport, path) = match hostpart.find('/') {
        Some(i) => (&hostpart[..i], &hostpart[i + 1..]),
        None => (hostpart, ""),
    };
    let (host, port) = host_port(if hostport.is_empty() { "localhost" } else { hostport }, 6379)?;
    let mut u = RedisUrl { tls, host, port, ..Default::default() };
    if let Some(a) = auth {
        match a.split_once(':') {
            Some((user, pass)) => {
                u.user = pct_decode(user);
                u.password = Some(pct_decode(pass));
            }
            // redis://secret@host is a password (as redis-cli -u reads it)
            None if !a.is_empty() => u.password = Some(pct_decode(a)),
            None => {}
        }
    }
    let path = path.trim_matches('/');
    if !path.is_empty() {
        u.db = path.parse().map_err(|_| format!("The database index must be a number, not {path}"))?;
    }
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        if let Some(("db", v)) = kv.split_once('=') {
            u.db = v.parse().map_err(|_| format!("The database index must be a number, not {v}"))?;
        }
    }
    Ok(u)
}

// ---------- MongoDB ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MongoUri {
    pub srv: bool,
    pub hosts: Vec<(String, u16)>,
    pub user: Option<String>,
    pub password: Option<String>,
    /// the database of the path (default database, and where users are unless authSource says)
    pub db: String,
    /// options as written (keys kept, compared without case)
    pub options: Vec<(String, String)>,
}

impl MongoUri {
    pub fn opt(&self, name: &str) -> Option<&str> {
        self.options.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.opt(name).map(|v| v.eq_ignore_ascii_case("true") || v == "1")
    }
    pub fn set_opt(&mut self, name: &str, value: &str) {
        self.options.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.options.push((name.to_string(), value.to_string()));
    }
    /// TLS is on: tls=true / ssl=true, or mongodb+srv:// without tls=false.
    pub fn tls(&self) -> bool {
        self.flag("tls").or_else(|| self.flag("ssl")).unwrap_or(self.srv)
    }
    /// The string again; `with_password` false leaves the password out.
    pub fn to_string(&self, with_password: bool) -> String {
        let mut s = String::from(if self.srv { "mongodb+srv://" } else { "mongodb://" });
        if let Some(u) = &self.user {
            s.push_str(&pct_encode(u));
            if let (true, Some(p)) = (with_password, &self.password) {
                s.push(':');
                s.push_str(&pct_encode(p));
            }
            s.push('@');
        }
        let hosts: Vec<String> = self
            .hosts
            .iter()
            .map(|(h, p)| {
                let h = if h.contains(':') { format!("[{h}]") } else { h.clone() };
                if self.srv || *p == 27017 { h } else { format!("{h}:{p}") }
            })
            .collect();
        s.push_str(&hosts.join(","));
        if !self.db.is_empty() || !self.options.is_empty() {
            s.push('/');
            s.push_str(&pct_encode(&self.db));
        }
        if !self.options.is_empty() {
            s.push('?');
            let o: Vec<String> = self.options.iter().map(|(k, v)| format!("{k}={}", pct_encode(v))).collect();
            s.push_str(&o.join("&"));
        }
        s
    }
}

pub fn parse_mongo(uri: &str) -> Result<MongoUri, String> {
    let uri = uri.trim();
    let (srv, rest) = if let Some(r) = uri.strip_prefix("mongodb+srv://") {
        (true, r)
    } else if let Some(r) = uri.strip_prefix("mongodb://") {
        (false, r)
    } else {
        return Err("A MongoDB connection string starts with mongodb:// or mongodb+srv://".into());
    };
    let (main, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let (auth, after) = match main.rfind('@') {
        Some(i) => (Some(&main[..i]), &main[i + 1..]),
        None => (None, main),
    };
    let (hostlist, db) = match after.find('/') {
        Some(i) => (&after[..i], pct_decode(&after[i + 1..])),
        None => (after, String::new()),
    };
    if hostlist.is_empty() {
        return Err("The connection string has no host.".into());
    }
    let mut hosts = Vec::new();
    for h in hostlist.split(',') {
        hosts.push(host_port(&pct_decode(h), 27017)?);
    }
    if srv {
        if hosts.len() != 1 {
            return Err("mongodb+srv:// takes one host name.".into());
        }
        if hostlist.contains(':') && !hostlist.starts_with('[') {
            return Err("mongodb+srv:// takes no port.".into());
        }
        if hosts[0].0.split('.').count() < 3 {
            return Err("mongodb+srv:// needs a host name with at least three parts (cluster0.example.net).".into());
        }
    }
    let mut u = MongoUri { srv, hosts, db, ..Default::default() };
    if let Some(a) = auth {
        match a.split_once(':') {
            Some((user, pass)) => {
                u.user = Some(pct_decode(user));
                u.password = Some(pct_decode(pass));
            }
            None => u.user = Some(pct_decode(a)),
        }
    }
    for kv in query.split(['&', ';']).filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').ok_or_else(|| format!("Option {kv} has no value"))?;
        u.options.push((k.to_string(), pct_decode(v)));
    }
    Ok(u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redis_urls() {
        let u = parse_redis("rediss://bob:p%40ss@cache.example.com:6380/3").unwrap();
        assert_eq!(u, RedisUrl { tls: true, host: "cache.example.com".into(), port: 6380, user: "bob".into(), password: Some("p@ss".into()), db: 3 });
        let u = parse_redis("redis://:secret@[::1]").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.user.as_str(), u.password.as_deref()), ("::1", 6379, "", Some("secret")));
        let u = parse_redis("redis://localhost?db=2").unwrap();
        assert_eq!(u.db, 2);
        assert_eq!(parse_redis("redis://pw@h").unwrap().password.as_deref(), Some("pw"));
        assert!(parse_redis("http://x").is_err());
        assert!(parse_redis("redis://h/abc").is_err());
    }

    #[test]
    fn mongo_uris() {
        let u = parse_mongo("mongodb://ann:p%3Aw@a.example:27018,b.example/shop?replicaSet=rs0&authSource=admin&tls=true").unwrap();
        assert_eq!(u.hosts, vec![("a.example".into(), 27018), ("b.example".into(), 27017)]);
        assert_eq!((u.user.as_deref(), u.password.as_deref(), u.db.as_str()), (Some("ann"), Some("p:w"), "shop"));
        assert_eq!(u.opt("replicaset"), Some("rs0"));
        assert!(u.tls());
        assert_eq!(u.to_string(false), "mongodb://ann@a.example:27018,b.example/shop?replicaSet=rs0&authSource=admin&tls=true");
        assert_eq!(parse_mongo(&u.to_string(true)).unwrap(), u);
        let s = parse_mongo("mongodb+srv://cluster0.abcde.mongodb.net/?retryWrites=true").unwrap();
        assert!(s.srv && s.tls());
        assert_eq!(s.hosts[0].0, "cluster0.abcde.mongodb.net");
        let mut s2 = s.clone();
        s2.set_opt("tls", "false");
        assert!(!s2.tls());
        assert!(parse_mongo("mongodb+srv://a.b.c:27017").is_err());
        assert!(parse_mongo("mongodb+srv://localhost").is_err());
        assert!(parse_mongo("mongodb://").is_err());
        assert!(parse_mongo("postgres://x").is_err());
        assert_eq!(parse_mongo("mongodb://localhost").unwrap().hosts, vec![("localhost".into(), 27017)]);
    }

    #[test]
    fn percent() {
        assert_eq!(pct_decode("a%20b%zz%"), "a b%zz%");
        assert_eq!(pct_decode(&pct_encode("p@ss:/wörd")), "p@ss:/wörd");
    }
}
