//! The Linux server side of the Firewall, Proxy and Sites menus, ported from legacy/server/linux.js (the host: this
//! machine or a saved SSH server), firewall.js, proxy*.js, nginx-engine.js and sites*.js. Nothing here touches a
//! widget: the menus (src/views/firewall.rs, proxy.rs, sites.rs) call it from worker threads and show the results.
//! `bar` is the UI they share: the server picker, the connection and the sudo password.
// Parts of the host model (sh_ok, info, the probe's fields) are there for the other Linux menus that will share it.
#![allow(dead_code)]
pub mod bar;
pub mod caddy;
pub mod detect;
pub mod firewall;
pub mod host;
pub mod json;
pub mod nginx;
pub mod nginxconf;
pub mod npm;
pub mod proxy;
pub mod sites;
pub mod ssh;
pub mod target;
pub mod tunnel;

#[cfg(test)]
mod legacy_tests;
#[cfg(test)]
mod live_tests;

use base64::Engine;
use std::fmt;

/// Why something did not work.
#[derive(Debug, Clone)]
pub enum Fail {
    Msg(String),
    /// root is needed and sudo wants the password (or did not take it): ask, then try again
    Sudo(String),
    /// an SSH host key that has to be confirmed first
    HostKey(ssh::HostKey),
    /// a failure with the output of what ran (installs, certbot, deploys)
    Output(String, String),
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Msg(m) | Fail::Sudo(m) | Fail::Output(m, _) => f.write_str(m),
            Fail::HostKey(k) => f.write_str(if k.changed { "The server host key has CHANGED." } else { "Unknown host key." }),
        }
    }
}

impl Fail {
    pub fn output(&self) -> &str {
        match self {
            Fail::Output(_, o) => o,
            _ => "",
        }
    }

    pub fn with_output(self, output: String) -> Fail {
        match self {
            Fail::Msg(m) | Fail::Output(m, _) => Fail::Output(m, output),
            other => other,
        }
    }
}

pub type R<T> = Result<T, Fail>;

pub fn fail<T>(msg: impl Into<String>) -> R<T> {
    Err(Fail::Msg(msg.into()))
}

pub fn err(msg: impl Into<String>) -> Fail {
    Fail::Msg(msg.into())
}

/// What a command printed.
#[derive(Debug, Clone, Default)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

// ---------- shell text ----------

/// A shell word in single quotes (legacy publish-nodes.js `shq`).
pub fn shq(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

pub fn b64_bytes(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn unb64(text: &str) -> Option<String> {
    base64::engine::general_purpose::STANDARD.decode(text.trim()).ok().and_then(|b| String::from_utf8(b).ok())
}

/// The last `n` lines of a text, trimmed.
pub fn last_lines(text: &str, n: usize) -> String {
    let t = text.trim();
    let lines: Vec<&str> = t.split('\n').collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// `key=value` lines; a key given twice keeps both values, one per line (nginx-engine.js `kv`).
pub fn kv(text: &str) -> std::collections::HashMap<String, String> {
    let mut out: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in text.split('\n') {
        let l = line.trim();
        let Some((k, v)) = l.split_once('=') else { continue };
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        match out.get_mut(k) {
            Some(old) => {
                old.push('\n');
                old.push_str(v);
            }
            None => {
                out.insert(k.to_string(), v.to_string());
            }
        }
    }
    out
}

/// Splits `text` at lines that are exactly `@@NAME@@` (the sections of one script's output).
pub fn sections(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for line in text.split_inclusive('\n') {
        let l = line.trim_end_matches('\n');
        if l.len() > 4 && l.starts_with("@@") && l.ends_with("@@") && l[2..l.len() - 2].chars().all(|c| c.is_ascii_uppercase()) {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push_str(line);
        }
    }
    out
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    b
}

pub fn random_hex(n: usize) -> String {
    random_bytes(n).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---------- dates ----------

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day, hour, minute, second) in UTC of a time in ms.
pub fn utc_parts(ms: i64) -> (i64, i64, i64, i64, i64, i64) {
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    let t = secs.rem_euclid(86400);
    (y, m, d, t / 3600, t / 60 % 60, t % 60)
}

/// "2025-03-01 12:00:00" (UTC) as ms.
pub fn parse_utc(date: &str, time: &str) -> Option<i64> {
    let d: Vec<i64> = date.split('-').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let t: Vec<i64> = time.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    if d.len() != 3 || t.len() < 2 {
        return None;
    }
    Some((days_from_civil(d[0], d[1], d[2]) * 86400 + t[0] * 3600 + t[1] * 60 + t.get(2).copied().unwrap_or(0)) * 1000)
}

/// openssl's "Jan  1 12:00:00 2025 GMT" as ms.
pub fn parse_openssl_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == parts[0])? as i64 + 1;
    let day: i64 = parts[1].parse().ok()?;
    let year: i64 = parts[3].parse().ok()?;
    parse_utc(&format!("{year}-{month}-{day}"), parts[2])
}

/// A time in ms as the local "YYYY-MM-DD HH:MM" (the offset of this machine, from libc).
pub fn local_time(ms: i64) -> String {
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

// ---------- what Neximus keeps per server: the meta table of the data file ----------

fn meta_db() -> Option<crate::os::db::Db> {
    let db = crate::os::db::Db::open(crate::store::machine_data_dir().join("neximus.db")).ok()?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(3));
    let _ = db.execute_batch("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;");
    Some(db)
}

/// `db.getMeta(key)` of legacy/server/db.ts, parsed (an object; `{}` when missing).
pub fn get_meta(key: &str) -> json::J {
    let text: Option<String> = meta_db().and_then(|db| db.query_row("SELECT value FROM meta WHERE key = ?1", &[&key], |r| r.get(0)).ok());
    text.and_then(|t| json::J::parse(&t)).filter(|v| matches!(v, json::J::Obj(_))).unwrap_or_else(json::J::obj)
}

pub fn set_meta(key: &str, value: &json::J) {
    if let Some(db) = meta_db() {
        let _ = db.execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", &[&key, &value.stringify()]);
    }
}

// ---------- MD5 (for the $apr1$ hashes of the access lists) ----------

pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(shq("it's"), "'it'\\''s'");
        let h: String = md5(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(h, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sections("a\n@@X@@\nb\n@@YZ@@\n").len(), 3);
        assert_eq!(parse_utc("2025-03-01", "12:00:00"), Some(1740830400000));
        assert_eq!(parse_openssl_date("Mar  1 12:00:00 2025 GMT"), Some(1740830400000));
        assert_eq!(utc_parts(1740830400000), (2025, 3, 1, 12, 0, 0));
    }
}
