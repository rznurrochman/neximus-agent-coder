//! The login of the web version: one admin password (stored as a salted scrypt hash, never in clear) and browser
//! sessions (a random token in an HttpOnly cookie; only its hash is kept, in a file, so a restart keeps everyone
//! logged in). Failed logins are limited per address.
use crate::store::data_dir;
use crate::views::settings::local::crypto;
use base64::Engine;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const COOKIE: &str = "nx_session";
/// how long a session lasts without being used
const SESSION_DAYS: i64 = 30;
/// failed logins allowed per address in WINDOW
const MAX_FAILS: usize = 5;
const WINDOW: Duration = Duration::from_secs(15 * 60);

fn auth_file() -> PathBuf {
    data_dir().join("web-auth.json")
}

fn sessions_file() -> PathBuf {
    data_dir().join("web-sessions.json")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Writes a file only its owner can read, in one step (a crash leaves the old one or the new one).
pub(crate) fn write_private(path: &PathBuf, text: &str) -> Result<(), String> {
    use std::io::Write;
    use crate::os::posix::fs::OpenOptionsExt;
    // (on a new server the data folder is not there yet: the password is set before the first start)
    if let Some(dir) = path.parent() {
        crate::os::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let _ = crate::os::fs::remove_file(&tmp);
    let mut f = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    crate::os::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Whether an admin password was set (`neximus --set-password`).
pub fn has_password() -> bool {
    crate::os::fs::read_to_string(auth_file()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| v["hash"].is_string())
}

/// Sets the admin password; every session ends (a new password logs everyone out).
pub fn set_password(password: &str) -> Result<(), String> {
    if password.chars().count() < 8 {
        return Err("Use a password of at least 8 characters.".into());
    }
    let salt = crypto::random(16);
    let hash = crypto::backup_key(password, &salt);
    write_private(&auth_file(), &json!({ "salt": b64(&salt), "hash": b64(&hash), "at": now_ms() }).to_string())?;
    sessions().lock().clear();
    save_sessions(&sessions().lock());
    Ok(())
}

fn check_password(password: &str) -> bool {
    let Some(v) = crate::os::fs::read_to_string(auth_file()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return false };
    let dec = |k: &str| v[k].as_str().and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
    let (Some(salt), Some(want)) = (dec("salt"), dec("hash")) else { return false };
    let got = crypto::backup_key(password, &salt);
    // (compared in constant time)
    got.len() == want.len() && got.iter().zip(&want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

// ---------- sessions ----------

/// sha256 of a token (hex) -> when it was last used (ms)
fn sessions() -> &'static Mutex<HashMap<String, i64>> {
    static S: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    S.get_or_init(|| {
        let saved: HashMap<String, i64> = crate::os::fs::read_to_string(sessions_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let cutoff = now_ms() - SESSION_DAYS * 86_400_000;
        Mutex::new(saved.into_iter().filter(|(_, at)| *at > cutoff).collect())
    })
}

fn save_sessions(map: &HashMap<String, i64>) {
    let _ = write_private(&sessions_file(), &serde_json::to_string(map).unwrap_or_default());
}

fn token_key(token: &str) -> String {
    crypto::hex(&crypto::sha256(token.as_bytes()))
}

fn new_session() -> String {
    let token = crypto::hex(&crypto::random(32));
    let mut map = sessions().lock();
    map.insert(token_key(&token), now_ms());
    save_sessions(&map);
    token
}

/// Whether a session token is valid; using it keeps it alive (the file is written at most once an hour per session).
pub fn valid(token: &str) -> bool {
    if token.len() != 64 {
        return false;
    }
    let key = token_key(token);
    let mut map = sessions().lock();
    let now = now_ms();
    match map.get(&key).copied() {
        Some(at) if now - at < SESSION_DAYS * 86_400_000 => {
            if now - at > 3_600_000 {
                map.insert(key, now);
                save_sessions(&map);
            }
            true
        }
        Some(_) => {
            map.remove(&key);
            save_sessions(&map);
            false
        }
        None => false,
    }
}

pub fn logout(token: &str) {
    let mut map = sessions().lock();
    if map.remove(&token_key(token)).is_some() {
        save_sessions(&map);
    }
}

// ---------- logging in ----------

fn fails() -> &'static Mutex<HashMap<String, Vec<Instant>>> {
    static F: OnceLock<Mutex<HashMap<String, Vec<Instant>>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Err(message) while `addr` has used up its tries (wrong passwords, or unknown pairing codes of the phone app).
pub fn rate_check(addr: &str) -> Result<(), String> {
    let mut f = fails().lock();
    let list = f.entry(addr.to_string()).or_default();
    list.retain(|t| t.elapsed() < WINDOW);
    if list.len() >= MAX_FAILS {
        let wait = WINDOW.saturating_sub(list[0].elapsed()).as_secs() / 60 + 1;
        return Err(format!("Too many wrong tries. Try again in {wait} minute{}.", if wait == 1 { "" } else { "s" }));
    }
    Ok(())
}

/// Counts a failed try of `addr`; it costs time too, which slows guessing further.
pub fn record_fail(addr: &str) {
    fails().lock().entry(addr.to_string()).or_default().push(Instant::now());
    std::thread::sleep(Duration::from_millis(400));
}

/// Checks the admin password from `addr` with the limits of the login (also for a phone that logs in).
pub fn check_login(addr: &str, password: &str) -> Result<(), String> {
    rate_check(addr)?;
    if !has_password() {
        return Err("No password is set yet. On the server run: neximus --set-password".into());
    }
    if check_password(password) {
        fails().lock().remove(addr);
        Ok(())
    } else {
        record_fail(addr);
        Err("Wrong password.".into())
    }
}

/// Logs in from `addr`: Ok(session token), or Err(message) (wrong password, or too many tries).
pub fn login(addr: &str, password: &str) -> Result<String, String> {
    check_login(addr, password).map(|()| new_session())
}

/// The value of a cookie in a Cookie header.
pub fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').map(str::trim).find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
}

/// The Set-Cookie header of a session (Secure when the page came over HTTPS, as through a Cloudflare Tunnel).
pub fn session_cookie(token: &str, https: bool) -> String {
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}", SESSION_DAYS * 86_400, if https { "; Secure" } else { "" })
}

pub fn clear_cookie() -> String {
    format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
}

#[cfg(test)]
pub(super) fn tests_session() -> String {
    new_session()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies() {
        assert_eq!(cookie_value("a=1; nx_session=abc; b=2", COOKIE), Some("abc"));
        assert_eq!(cookie_value("nx_sessionx=1", COOKIE), None);
        assert!(session_cookie("t", true).contains("; Secure") && !session_cookie("t", false).contains("Secure"));
    }

    #[test]
    fn password_sessions_and_limits() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-web-auth-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        assert!(set_password("short").is_err());
        set_password("correct horse").unwrap();
        assert!(has_password());
        use crate::os::posix::fs::PermissionsExt;
        assert_eq!(crate::os::fs::metadata(auth_file()).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!crate::os::fs::read_to_string(auth_file()).unwrap().contains("correct horse"));
        let token = login("1.2.3.4", "correct horse").unwrap();
        assert!(valid(&token));
        assert!(!valid(&"0".repeat(64)) && !valid("short"));
        logout(&token);
        assert!(!valid(&token));
        // five wrong tries from one address lock it for a while; another address is not affected
        for _ in 0..MAX_FAILS {
            assert_eq!(login("9.9.9.9", "nope").unwrap_err(), "Wrong password.");
        }
        assert!(login("9.9.9.9", "correct horse").unwrap_err().contains("Too many"));
        assert!(login("5.5.5.5", "correct horse").is_ok());
        // a new password ends every session
        let t2 = login("5.5.5.5", "correct horse").unwrap();
        set_password("another password").unwrap();
        assert!(!valid(&t2));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
