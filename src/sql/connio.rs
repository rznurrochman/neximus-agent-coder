//! Export / import of saved connections: a versioned JSON file with the connection documents (the "databases"
//! collection, same JSON as the Electron app). Passwords are optional; when included they are sealed with
//! AES-256-GCM under a key derived from a passphrase the user types (PBKDF2-HMAC-SHA256, random salt), so the file
//! can travel to another machine. On import the passwords are encrypted again for this machine by the caller
//! (crate::secrets::protect). Pure logic, no UI and no store: views/sql.rs reads and writes.
use super::records::{self, ConnRec};
use super::{Res, SqlError};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Value as J};
use sha2::Sha256;

pub const FORMAT: &str = "neximus-sql-connections";
pub const VERSION: u64 = 1;
/// PBKDF2 rounds of new files (files from elsewhere may say more; fewer than MIN_ITERATIONS are refused)
pub const ITERATIONS: u32 = 210_000;
const MIN_ITERATIONS: u32 = 100_000;
const MAX_ITERATIONS: u32 = 5_000_000;
/// sealed with the key so a wrong passphrase is told before anything is imported
const CHECK: &str = "neximus-sql-connections-check";

/// Fields of a connection document that never leave the machine (the password sealed for this user).
const LOCAL_ONLY: [&str; 1] = ["passwordEnc"];

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Random bytes from the system.
pub fn random(n: usize) -> Res<Vec<u8>> {
    use std::io::Read;
    let mut b = vec![0u8; n];
    crate::os::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| SqlError::new(500, format!("No random numbers: {e}")))?;
    Ok(b)
}

/// PBKDF2-HMAC-SHA256 (RFC 8018) giving `len` bytes.
pub fn pbkdf2(passphrase: &[u8], salt: &[u8], iterations: u32, len: usize) -> Vec<u8> {
    let keyed = <Hmac<Sha256> as KeyInit>::new_from_slice(passphrase).expect("HMAC takes keys of any length");
    let mut out = Vec::with_capacity(len);
    let mut block = 1u32;
    while out.len() < len {
        let mut mac = keyed.clone();
        mac.update(salt);
        mac.update(&block.to_be_bytes());
        let mut u: Vec<u8> = mac.finalize().into_bytes().to_vec();
        let mut t = u.clone();
        for _ in 1..iterations {
            let mut mac = keyed.clone();
            mac.update(&u);
            u = mac.finalize().into_bytes().to_vec();
            for (a, b) in t.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&t);
        block += 1;
    }
    out.truncate(len);
    out
}

/// The key of a file.
struct Key(Aes256Gcm);

impl Key {
    fn derive(passphrase: &str, salt: &[u8], iterations: u32) -> Res<Key> {
        let k = pbkdf2(passphrase.as_bytes(), salt, iterations, 32);
        Aes256Gcm::new_from_slice(&k).map(Key).map_err(|e| SqlError::new(500, e.to_string()))
    }
    /// base64(nonce 12 | ciphertext and tag)
    fn seal(&self, text: &str) -> Res<String> {
        let iv = random(12)?;
        let nonce = Nonce::try_from(&iv[..]).map_err(|_| SqlError::new(500, "Could not encrypt."))?;
        let sealed = self.0.encrypt(&nonce, text.as_bytes()).map_err(|_| SqlError::new(500, "Could not encrypt."))?;
        let mut all = iv;
        all.extend_from_slice(&sealed);
        Ok(b64().encode(all))
    }
    fn open(&self, blob: &str) -> Option<String> {
        let raw = b64().decode(blob.trim()).ok()?;
        if raw.len() < 12 + 16 {
            return None;
        }
        let nonce = Nonce::try_from(&raw[..12]).ok()?;
        let plain = self.0.decrypt(&nonce, &raw[12..]).ok()?;
        String::from_utf8(plain).ok()
    }
}

/// A connection to export: its document and, when passwords go along, its password in clear.
#[derive(Debug, Clone, Default)]
pub struct ExportItem {
    pub doc: J,
    pub password: Option<String>,
}

/// Writes the export file. passphrase: Some to include the passwords (sealed), None for none.
pub fn export(items: &[ExportItem], passphrase: Option<&str>) -> Res<String> {
    export_with(items, passphrase, ITERATIONS)
}

fn export_with(items: &[ExportItem], passphrase: Option<&str>, iterations: u32) -> Res<String> {
    let mut out = json!({ "format": FORMAT, "version": VERSION, "exportedAt": records::now_iso(), "app": "Neximus Agent Coder", "passwords": "none" });
    let key = match passphrase {
        Some(p) => {
            if p.chars().count() < 8 {
                return Err(SqlError::bad("The passphrase needs at least 8 characters."));
            }
            let salt = random(16)?;
            let key = Key::derive(p, &salt, iterations)?;
            out["passwords"] = json!("encrypted");
            out["kdf"] = json!({ "name": "PBKDF2-HMAC-SHA256", "iterations": iterations, "salt": b64().encode(&salt) });
            out["cipher"] = json!("AES-256-GCM");
            out["check"] = json!(key.seal(CHECK)?);
            Some(key)
        }
        None => None,
    };
    let mut list = Vec::new();
    for it in items {
        let mut doc = it.doc.clone();
        if let Some(o) = doc.as_object_mut() {
            for k in LOCAL_ONLY {
                o.remove(k);
            }
        }
        if let (Some(key), Some(pw)) = (&key, it.password.as_ref().filter(|p| !p.is_empty())) {
            doc["password"] = json!(key.seal(pw)?);
        }
        list.push(doc);
    }
    out["connections"] = J::Array(list);
    serde_json::to_string_pretty(&out).map_err(|e| SqlError::new(500, e.to_string()))
}

/// A connection of an import file.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// the document without the sealed password
    pub doc: J,
    pub sealed: Option<String>,
}

impl Entry {
    pub fn rec(&self) -> ConnRec {
        ConnRec::from_json(&self.doc)
    }
}

/// A file read by `parse`.
#[derive(Debug, Clone, Default)]
pub struct Bundle {
    pub version: u64,
    pub exported_at: String,
    pub encrypted: bool,
    salt: Vec<u8>,
    iterations: u32,
    check: String,
    pub entries: Vec<Entry>,
}

impl Bundle {
    /// Some connections carry a password (the passphrase is needed for them).
    pub fn has_passwords(&self) -> bool {
        self.encrypted && self.entries.iter().any(|e| e.sealed.is_some())
    }
}

/// Reads an export file (or a bare list of connection documents, as the Electron app's collection dump).
pub fn parse(text: &str) -> Res<Bundle> {
    let v: J = serde_json::from_str(text).map_err(|e| SqlError::bad(format!("This is not a connections file (not JSON: {e}).")))?;
    let (list, mut b) = if let Some(arr) = v.as_array() {
        (arr.clone(), Bundle::default())
    } else {
        if v["format"].as_str() != Some(FORMAT) {
            return Err(SqlError::bad("This is not a connections file exported by Neximus."));
        }
        let version = v["version"].as_u64().unwrap_or(0);
        if version == 0 || version > VERSION {
            return Err(SqlError::bad(format!("This file has version {version} of the format; this Neximus reads version {VERSION}. Update Neximus.")));
        }
        let mut b = Bundle { version, exported_at: v["exportedAt"].as_str().unwrap_or("").to_string(), ..Default::default() };
        if v["passwords"].as_str() == Some("encrypted") {
            let kdf = &v["kdf"];
            if kdf["name"].as_str() != Some("PBKDF2-HMAC-SHA256") || v["cipher"].as_str() != Some("AES-256-GCM") {
                return Err(SqlError::bad("The passwords of this file are encrypted in a way this Neximus does not know."));
            }
            let iterations = kdf["iterations"].as_u64().unwrap_or(0);
            if iterations < MIN_ITERATIONS as u64 || iterations > MAX_ITERATIONS as u64 {
                return Err(SqlError::bad("The key settings of this file are not accepted."));
            }
            b.encrypted = true;
            b.iterations = iterations as u32;
            b.salt = b64().decode(kdf["salt"].as_str().unwrap_or("")).map_err(|_| SqlError::bad("The file is damaged (salt)."))?;
            b.check = v["check"].as_str().unwrap_or("").to_string();
        }
        (v["connections"].as_array().cloned().ok_or_else(|| SqlError::bad("The file has no connections."))?, b)
    };
    for mut doc in list {
        if !doc.is_object() || doc["kind"].as_str().is_none() {
            continue;
        }
        let sealed = doc.as_object_mut().and_then(|o| o.remove("password")).and_then(|p| p.as_str().map(String::from));
        if let Some(o) = doc.as_object_mut() {
            for k in LOCAL_ONLY {
                o.remove(k);
            }
        }
        b.entries.push(Entry { doc, sealed: sealed.filter(|_| b.encrypted) });
    }
    if b.entries.is_empty() {
        return Err(SqlError::bad("The file has no connections."));
    }
    Ok(b)
}

/// The passwords of the file's connections (in order; None where there is none). A wrong passphrase is an error.
pub fn open_passwords(b: &Bundle, passphrase: &str) -> Res<Vec<Option<String>>> {
    if !b.encrypted {
        return Ok(vec![None; b.entries.len()]);
    }
    let key = Key::derive(passphrase, &b.salt, b.iterations)?;
    if key.open(&b.check).as_deref() != Some(CHECK) {
        return Err(SqlError::new(401, "Wrong passphrase."));
    }
    b.entries.iter().map(|e| e.sealed.as_ref().map(|s| key.open(s).ok_or_else(|| SqlError::bad("The file is damaged (a password cannot be decrypted).")).map(Some)).unwrap_or(Ok(None))).collect()
}

/// What to do with a connection that is already here (same id or same name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnConflict {
    #[default]
    Skip,
    Replace,
    KeepBoth,
}

/// What importing one connection does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    New,
    /// replaces the connection with this id
    Replace(String),
    Skip,
    /// a copy with a new id and this name
    Copy(String),
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub index: usize,
    pub name: String,
    pub kind: String,
    pub folder: String,
    /// the name of the connection here it collides with
    pub conflict: Option<String>,
    pub action: Action,
    pub has_password: bool,
}

/// Plans the import: which connection is new, replaced, skipped or copied.
pub fn plan(existing: &[ConnRec], b: &Bundle, policy: OnConflict) -> Vec<Planned> {
    let mut names: Vec<String> = existing.iter().map(|c| c.name.to_lowercase()).collect();
    let mut out = Vec::new();
    for (index, e) in b.entries.iter().enumerate() {
        let r = e.rec();
        let hit = existing.iter().find(|c| !r.id.is_empty() && c.id == r.id).or_else(|| existing.iter().find(|c| c.name.eq_ignore_ascii_case(&r.name)));
        let action = match (hit, policy) {
            (None, _) => Action::New,
            (Some(_), OnConflict::Skip) => Action::Skip,
            (Some(h), OnConflict::Replace) => Action::Replace(h.id.clone()),
            (Some(_), OnConflict::KeepBoth) => {
                let base: String = r.name.chars().take(34).collect();
                let mut n = 2;
                let mut name = format!("{base} ({n})");
                while names.contains(&name.to_lowercase()) {
                    n += 1;
                    name = format!("{base} ({n})");
                }
                Action::Copy(name)
            }
        };
        names.push(match &action {
            Action::Copy(n) => n.to_lowercase(),
            _ => r.name.to_lowercase(),
        });
        out.push(Planned { index, name: r.name.clone(), kind: r.kind.map(|k| k.label().to_string()).unwrap_or(r.kind_text.clone()), folder: r.folder.clone(), conflict: hit.map(|h| h.name.clone()), action, has_password: e.sealed.is_some() });
    }
    out
}

/// The document to save for a planned connection (None: skipped). password_enc: the password encrypted for this
/// machine. servers: ids of the SSH servers saved here (a tunnel through one that is not here is removed).
/// Returns the id, the document and a note for the user ("" when nothing had to change).
pub fn imported_doc(e: &Entry, p: &Planned, password_enc: Option<String>, servers: &[String]) -> Option<(String, J, String)> {
    let mut doc = e.doc.clone();
    let id = match &p.action {
        Action::Skip => return None,
        Action::New => doc["id"].as_str().filter(|i| !i.is_empty()).map(String::from).unwrap_or_else(records::uuid),
        Action::Replace(id) => id.clone(),
        Action::Copy(name) => {
            doc["name"] = json!(name);
            records::uuid()
        }
    };
    doc["id"] = json!(id);
    if doc["createdAt"].as_str().unwrap_or("").is_empty() {
        doc["createdAt"] = json!(records::now_iso());
    }
    let mut notes = Vec::new();
    for (k, what) in [("sshServerId", "SSH tunnel"), ("sshJumpServerId", "jump server")] {
        let sid = doc[k].as_str().unwrap_or("").to_string();
        if !sid.is_empty() && !servers.contains(&sid) {
            doc[k] = json!("");
            notes.push(format!("its {what} is not saved on this machine and was removed"));
        }
    }
    match password_enc {
        Some(enc) => {
            doc["passwordEnc"] = json!(enc);
            doc["savePassword"] = json!(true);
        }
        None => doc["passwordEnc"] = json!(""),
    }
    Some((id, doc, notes.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<ExportItem> {
        vec![
            ExportItem { doc: json!({"id": "a", "kind": "postgres", "name": "shop", "host": "db", "passwordEnc": "local-secret", "folder": "work/eu"}), password: Some("s3cret!".into()) },
            ExportItem { doc: json!({"id": "b", "kind": "sqlite", "name": "notes", "file": "/tmp/n.db"}), password: None },
        ]
    }

    #[test]
    fn sql_connio_pbkdf2_vector() {
        // RFC 7914 section 11: PBKDF2-HMAC-SHA256, "passwd" / "salt", 1 round
        let k = pbkdf2(b"passwd", b"salt", 1, 64);
        assert_eq!(super::super::hex(&k[..16]), "55ac046e56e3089fec1691c22544b605");
    }

    #[test]
    fn sql_connio_roundtrip() {
        let text = export_with(&items(), Some("correct horse"), MIN_ITERATIONS).unwrap();
        assert!(!text.contains("s3cret") && !text.contains("local-secret"));
        let b = parse(&text).unwrap();
        assert!(b.encrypted && b.has_passwords());
        assert_eq!(b.entries.len(), 2);
        assert_eq!(b.entries[0].rec().folder, "work/eu");
        let pw = open_passwords(&b, "correct horse").unwrap();
        assert_eq!(pw, vec![Some("s3cret!".to_string()), None]);
        // a wrong passphrase is told, nothing is opened
        assert_eq!(open_passwords(&b, "wrong passphrase").unwrap_err().status, 401);
        // too short a passphrase is refused
        assert!(export(&items(), Some("short")).is_err());
    }

    #[test]
    fn sql_connio_no_passwords() {
        let text = export(&items(), None).unwrap();
        assert!(!text.contains("local-secret"));
        let b = parse(&text).unwrap();
        assert!(!b.encrypted && !b.has_passwords());
        assert_eq!(open_passwords(&b, "").unwrap(), vec![None, None]);
        assert!(parse("{\"format\": \"other\"}").is_err());
        assert!(parse(&text.replace("\"version\": 1", "\"version\": 9")).is_err());
        // a bare list of documents (the Electron collection) is read too
        assert_eq!(parse("[{\"id\":\"x\",\"kind\":\"mysql\",\"name\":\"m\"}]").unwrap().entries.len(), 1);
    }

    #[test]
    fn sql_connio_conflicts() {
        let b = parse(&export(&items(), None).unwrap()).unwrap();
        let here = vec![ConnRec { id: "a".into(), name: "other".into(), ..Default::default() }, ConnRec { id: "z".into(), name: "Notes".into(), ..Default::default() }];
        let skip = plan(&here, &b, OnConflict::Skip);
        assert_eq!((skip[0].action.clone(), skip[1].action.clone()), (Action::Skip, Action::Skip));
        let rep = plan(&here, &b, OnConflict::Replace);
        assert_eq!((rep[0].action.clone(), rep[1].action.clone()), (Action::Replace("a".into()), Action::Replace("z".into())));
        let both = plan(&here, &b, OnConflict::KeepBoth);
        assert_eq!(both[1].action, Action::Copy("notes (2)".into()));
        let (id, doc, _) = imported_doc(&b.entries[1], &both[1], None, &[]).unwrap();
        assert_ne!(id, "b");
        assert_eq!(doc["name"], json!("notes (2)"));
        let fresh = plan(&[], &b, OnConflict::Skip);
        assert_eq!(fresh[0].action, Action::New);
        let mut e = b.entries[0].clone();
        e.doc["sshServerId"] = json!("gone");
        let (_, doc, note) = imported_doc(&e, &fresh[0], Some("enc".into()), &[]).unwrap();
        assert_eq!((doc["sshServerId"].as_str(), doc["passwordEnc"].as_str()), (Some(""), Some("enc")));
        assert!(note.contains("SSH tunnel"));
    }
}
