//! The saved connections of the menu (the "nosqlConnections" collection: the Sync puts it in the connections
//! group) and the console history (the "localNosqlHistory" collection: it stays on this machine). A password
//! typed in a connection string is taken out of it and kept encrypted (crate::secrets) beside it.
use super::mongo::MongoCfg;
use super::net::TlsOpts;
use super::redis::RedisCfg;
use super::uri;
use super::{bad, Res};
use serde_json::{json, Value as J};

pub const COLLECTION: &str = "nosqlConnections";
pub const HISTORY: &str = "localNosqlHistory";
pub const ENVS: [&str; 3] = ["dev", "test", "prod"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Redis,
    Mongo,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Redis => "redis",
            Kind::Mongo => "mongo",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "redis" => Some(Kind::Redis),
            "mongo" | "mongodb" => Some(Kind::Mongo),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Redis => "Redis",
            Kind::Mongo => "MongoDB",
        }
    }
    pub fn default_port(self) -> u16 {
        match self {
            Kind::Redis => 6379,
            Kind::Mongo => 27017,
        }
    }
    pub fn default_color(self) -> &'static str {
        match self {
            Kind::Redis => "#dc382d",
            Kind::Mongo => "#13aa52",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NoConn {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub color: String,
    pub env: String,
    pub read_only: bool,
    pub created_at: String,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    /// Redis: the database index; MongoDB: the default database
    pub database: String,
    /// a connection string (redis://, rediss://, mongodb://, mongodb+srv://) without its password; when set it is
    /// used instead of host / port / user / database
    pub url: String,
    pub tls: bool,
    pub tls_insecure: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub ssh_server_id: String,
    pub ssh_jump_server_id: String,
    pub save_password: bool,
    pub password_enc: String,
    pub raw: J,
}

impl NoConn {
    pub fn from_json(v: &J) -> NoConn {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        NoConn {
            id: s("id"),
            kind: Kind::parse(&s("kind")).unwrap_or_default(),
            name: s("name"),
            color: s("color"),
            env: s("env"),
            read_only: b("readOnly", false),
            created_at: s("createdAt"),
            host: s("host"),
            port: v["port"].as_u64().map(|p| p as u16).or_else(|| v["port"].as_str().and_then(|p| p.parse().ok())),
            user: s("user"),
            database: match &v["database"] {
                J::Number(n) => n.to_string(),
                other => other.as_str().unwrap_or("").to_string(),
            },
            url: s("url"),
            tls: b("tls", false),
            tls_insecure: b("tlsInsecure", false),
            ca_file: s("tlsCa"),
            cert_file: s("tlsCert"),
            key_file: s("tlsKey"),
            ssh_server_id: s("sshServerId"),
            ssh_jump_server_id: s("sshJumpServerId"),
            save_password: b("savePassword", true),
            password_enc: s("passwordEnc"),
            raw: v.clone(),
        }
    }

    pub fn to_json(&self) -> J {
        let mut out = if self.raw.is_object() { self.raw.clone() } else { json!({}) };
        let f = json!({
            "id": self.id, "kind": self.kind.as_str(), "name": self.name, "color": self.color, "env": self.env, "readOnly": self.read_only,
            "createdAt": self.created_at, "host": self.host, "port": self.port, "user": self.user, "database": self.database, "url": self.url,
            "tls": self.tls, "tlsInsecure": self.tls_insecure, "tlsCa": self.ca_file, "tlsCert": self.cert_file, "tlsKey": self.key_file,
            "sshServerId": self.ssh_server_id, "sshJumpServerId": self.ssh_jump_server_id, "savePassword": self.save_password, "passwordEnc": self.password_enc,
        });
        if let (Some(o), Some(f)) = (out.as_object_mut(), f.as_object()) {
            for (k, v) in f {
                o.insert(k.clone(), v.clone());
            }
        }
        out
    }

    pub fn has_password(&self) -> bool {
        !self.password_enc.is_empty()
    }

    pub fn is_prod(&self) -> bool {
        self.env == "prod"
    }

    /// host:port, or the hosts of the connection string, for the list.
    pub fn address(&self) -> String {
        if !self.url.is_empty() {
            let u = self.url.split("://").nth(1).unwrap_or(&self.url);
            let u = u.rsplit('@').next().unwrap_or(u);
            return u.split(['/', '?']).next().unwrap_or(u).to_string();
        }
        format!("{}:{}", self.host, self.port.unwrap_or(self.kind.default_port()))
    }

    /// The user to show in a password prompt.
    pub fn user_label(&self) -> String {
        if !self.url.is_empty() {
            if let Ok(u) = uri::parse_mongo(&self.url) {
                return u.user.unwrap_or_default();
            }
            if let Ok(u) = uri::parse_redis(&self.url) {
                return u.user;
            }
        }
        self.user.clone()
    }

    /// The server needs a password from the user (none saved, but a user is set or a string names one).
    pub fn wants_password(&self) -> bool {
        !self.save_password && (self.kind == Kind::Redis || !self.user_label().is_empty())
    }

    pub fn redis_cfg(&self, password: &str) -> Res<RedisCfg> {
        let tls = |on: bool| TlsOpts { on, insecure: self.tls_insecure, ca_file: self.ca_file.clone(), cert_file: self.cert_file.clone(), key_file: self.key_file.clone() };
        if !self.url.is_empty() {
            let u = uri::parse_redis(&self.url).map_err(bad)?;
            return Ok(RedisCfg { host: u.host, port: u.port, user: u.user, password: u.password.unwrap_or_else(|| password.to_string()), db: u.db, tls: tls(u.tls || self.tls) });
        }
        let db = if self.database.trim().is_empty() { 0 } else { self.database.trim().parse::<u32>().map_err(|_| bad("The database index must be a number."))? };
        Ok(RedisCfg { host: self.host.clone(), port: self.port.unwrap_or(6379), user: self.user.clone(), password: password.to_string(), db, tls: tls(self.tls) })
    }

    pub fn mongo_cfg(&self, password: &str) -> Res<MongoCfg> {
        let mut u = if !self.url.is_empty() {
            uri::parse_mongo(&self.url).map_err(bad)?
        } else {
            let mut u = uri::MongoUri { hosts: vec![(self.host.clone(), self.port.unwrap_or(27017))], db: self.database.trim().to_string(), ..Default::default() };
            if !self.user.is_empty() {
                u.user = Some(self.user.clone());
            }
            u
        };
        if self.tls && u.opt("tls").is_none() && u.opt("ssl").is_none() {
            u.set_opt("tls", "true");
        }
        if u.user.is_some() && u.password.is_none() {
            u.password = Some(password.to_string());
        }
        Ok(MongoCfg { uri: u, ca_file: self.ca_file.clone(), cert_file: self.cert_file.clone(), key_file: self.key_file.clone(), insecure: self.tls_insecure })
    }
}

/// What the connection dialog sends.
#[derive(Debug, Clone, Default)]
pub struct ConnInput {
    pub kind: String,
    pub name: String,
    pub color: String,
    pub host: String,
    pub port: String,
    pub user: String,
    pub password: String,
    pub save_password: bool,
    pub database: String,
    pub url: String,
    pub tls: bool,
    pub tls_insecure: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub ssh_server_id: String,
    pub ssh_jump_server_id: String,
    pub env: String,
    pub read_only: bool,
}

/// Checks the input and makes the record (the password is set apart: see set_password). Returns the record and
/// the password to save (typed, or taken out of the connection string).
pub fn normalize(input: &ConnInput, existing: Option<&NoConn>, servers: &[J]) -> Res<(NoConn, String)> {
    let kind = Kind::parse(&input.kind).ok_or_else(|| bad("Choose Redis or MongoDB."))?;
    let mut rec = existing.cloned().unwrap_or_default();
    if rec.id.is_empty() {
        rec.id = uuid();
        rec.created_at = crate::views::sql::sqlcore::records::now_iso();
    }
    rec.kind = kind;
    let mut password = input.password.clone();
    let url = input.url.trim();
    rec.url.clear();
    if !url.is_empty() {
        match kind {
            Kind::Redis => {
                let mut u = uri::parse_redis(url).map_err(bad)?;
                if let Some(p) = u.password.take() {
                    if password.is_empty() {
                        password = p;
                    }
                }
                let auth = if u.user.is_empty() { String::new() } else { format!("{}@", uri::pct_encode(&u.user)) };
                let host = if u.host.contains(':') { format!("[{}]", u.host) } else { u.host.clone() };
                rec.url = format!("{}://{auth}{host}:{}/{}", if u.tls { "rediss" } else { "redis" }, u.port, u.db);
                rec.host = u.host;
                rec.port = Some(u.port);
                rec.user = u.user;
                rec.database = u.db.to_string();
            }
            Kind::Mongo => {
                let mut u = uri::parse_mongo(url).map_err(bad)?;
                if let Some(p) = u.password.take() {
                    if password.is_empty() {
                        password = p;
                    }
                }
                rec.url = u.to_string(false);
                rec.host = u.hosts.first().map(|h| h.0.clone()).unwrap_or_default();
                rec.port = u.hosts.first().map(|h| h.1);
                rec.user = u.user.unwrap_or_default();
                rec.database = u.db;
            }
        }
    } else {
        let host = input.host.trim();
        rec.host = if host.is_empty() { "localhost".into() } else { host.to_string() };
        if rec.host.contains(['/', ' ', '@']) {
            return Err(bad("The host is a name or an address (or paste a connection string in the URL field)."));
        }
        rec.port = match input.port.trim() {
            "" => None,
            p => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| bad("The port is a number from 1 to 65535."))?),
        };
        rec.user = input.user.trim().to_string();
        rec.database = input.database.trim().to_string();
        if kind == Kind::Redis && !rec.database.is_empty() && rec.database.parse::<u32>().is_err() {
            return Err(bad("The Redis database is a number (0, 1, 2, ...)."));
        }
        if kind == Kind::Mongo && rec.database.contains(['/', '\\', '.', ' ', '"', '$']) {
            return Err(bad("The database name cannot hold / \\ . \" $ or spaces."));
        }
    }
    let name = input.name.trim();
    rec.name = if name.is_empty() { rec.address().split(',').next().unwrap_or("").to_string() } else { name.chars().take(60).collect() };
    rec.color = if input.color.trim().is_empty() { kind.default_color().to_string() } else { input.color.trim().to_string() };
    rec.env = if ENVS.contains(&input.env.as_str()) { input.env.clone() } else { "dev".into() };
    rec.read_only = input.read_only;
    rec.tls = input.tls;
    rec.tls_insecure = input.tls_insecure;
    rec.ca_file = input.ca_file.trim().to_string();
    rec.cert_file = input.cert_file.trim().to_string();
    rec.key_file = input.key_file.trim().to_string();
    let known = |id: &str| servers.iter().any(|s| s["id"].as_str() == Some(id));
    rec.ssh_server_id = input.ssh_server_id.trim().to_string();
    if !rec.ssh_server_id.is_empty() && !known(&rec.ssh_server_id) {
        return Err(bad("The SSH server of the tunnel no longer exists."));
    }
    rec.ssh_jump_server_id = if rec.ssh_server_id.is_empty() { String::new() } else { input.ssh_jump_server_id.trim().to_string() };
    if rec.ssh_jump_server_id == rec.ssh_server_id {
        rec.ssh_jump_server_id.clear();
    }
    if !rec.ssh_jump_server_id.is_empty() && !known(&rec.ssh_jump_server_id) {
        return Err(bad("The jump server no longer exists."));
    }
    rec.save_password = input.save_password;
    if password.len() > 1000 {
        return Err(bad("The password is too long."));
    }
    Ok((rec, password))
}

/// A new password replaces the saved one (encrypted); none keeps it; not saving clears it.
pub fn set_password(rec: &mut NoConn, password: &str) -> Res<()> {
    if !rec.save_password {
        rec.password_enc.clear();
        return Ok(());
    }
    if password.is_empty() {
        return Ok(());
    }
    rec.password_enc = crate::secrets::protect(password).map_err(|e| super::Error::new(500, e))?;
    Ok(())
}

pub fn uuid() -> String {
    crate::views::sql::sqlcore::records::uuid()
}

pub fn now_ms() -> i64 {
    crate::views::sql::sqlcore::records::now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(kind: &str) -> ConnInput {
        ConnInput { kind: kind.into(), save_password: true, ..Default::default() }
    }

    #[test]
    fn urls_lose_their_password() {
        let (r, pw) = normalize(&ConnInput { url: "mongodb+srv://ann:s%40cret@cluster0.abc.mongodb.net/shop?retryWrites=true".into(), ..input("mongo") }, None, &[]).unwrap();
        assert_eq!(pw, "s@cret");
        assert_eq!(r.url, "mongodb+srv://ann@cluster0.abc.mongodb.net/shop?retryWrites=true");
        assert_eq!((r.name.as_str(), r.user.as_str(), r.database.as_str()), ("cluster0.abc.mongodb.net", "ann", "shop"));
        let cfg = r.mongo_cfg(&pw).unwrap();
        assert_eq!(cfg.uri.password.as_deref(), Some("s@cret"));
        assert!(cfg.uri.tls());
        let (r, pw) = normalize(&ConnInput { url: "rediss://:pw@cache:6380/2".into(), ..input("redis") }, None, &[]).unwrap();
        assert_eq!((r.url.as_str(), pw.as_str()), ("rediss://cache:6380/2", "pw"));
        let c = r.redis_cfg(&pw).unwrap();
        assert_eq!((c.port, c.db, c.tls.on, c.password.as_str()), (6380, 2, true, "pw"));
        // the record survives the JSON
        let back = NoConn::from_json(&r.to_json());
        assert_eq!(back.url, r.url);
        assert_eq!(back.kind, Kind::Redis);
    }

    #[test]
    fn fields_are_checked() {
        let (r, _) = normalize(&ConnInput { host: " ".into(), database: "3".into(), ..input("redis") }, None, &[]).unwrap();
        assert_eq!((r.host.as_str(), r.name.as_str(), r.redis_cfg("").unwrap().db), ("localhost", "localhost:6379", 3));
        assert!(normalize(&ConnInput { database: "x".into(), ..input("redis") }, None, &[]).is_err());
        assert!(normalize(&ConnInput { port: "99999".into(), ..input("redis") }, None, &[]).is_err());
        assert!(normalize(&ConnInput { ssh_server_id: "gone".into(), ..input("redis") }, None, &[]).is_err());
        assert!(normalize(&input("cassandra"), None, &[]).is_err());
        let servers = vec![json!({"id": "s1"})];
        let (r, _) = normalize(&ConnInput { ssh_server_id: "s1".into(), ssh_jump_server_id: "s1".into(), ..input("mongo") }, None, &servers).unwrap();
        assert_eq!((r.ssh_server_id.as_str(), r.ssh_jump_server_id.as_str()), ("s1", ""));
        let (m, _) = normalize(&ConnInput { host: "db".into(), user: "u".into(), database: "app".into(), tls: true, ..input("mongo") }, None, &[]).unwrap();
        let cfg = m.mongo_cfg("pw").unwrap();
        assert_eq!(cfg.uri.to_string(true), "mongodb://u:pw@db/app?tls=true");
    }
}
