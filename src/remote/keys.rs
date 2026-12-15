//! What is in this user's ~/.ssh (NEXIMUS_SSH_DIR for tests), as legacy/server/keys.js:
//!   key pairs        list, generate (ed25519 / RSA / ECDSA), public / private key, comment, passphrase, .pub, permissions
//!   authorized_keys  who may log in to this machine: add, switch off (commented out) and on, remove
//!   known_hosts      servers this machine trusts: list (hashed names too), forget one entry or every entry of a host
//!   config           Host blocks as a form, or the whole file as text
//! Every change re-reads the file and refuses when it changed since it was shown ("reload"), writes a new file and
//! renames it over the old one, and keeps the file's permissions (600 for what holds keys).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::hash;
use super::server::{self, ssh_dir};
use serde_json::Value;
use crate::os::posix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

const KEY_TYPES: &[&str] = &["ssh-ed25519", "ssh-rsa", "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp384", "ecdsa-sha2-nistp521", "ssh-dss", "sk-ssh-ed25519@openssh.com", "sk-ecdsa-sha2-nistp256@openssh.com"];
const NOT_KEYS: &[&str] = &["config", "known_hosts", "known_hosts.old", "authorized_keys", "authorized_keys2", "environment", "rc"];
/// an authorized_keys line switched off from the Keys menu
pub const OFF: &str = "#neximus-off ";

pub fn version_of(text: &str) -> String {
    hash::sha1(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------- public key lines ----------

#[derive(Clone, Debug, Default)]
pub struct PubKey {
    pub options: String,
    pub key_type: String,
    pub data: String,
    pub comment: String,
    pub fingerprint: String,
    pub bits: Option<u32>,
}

impl PubKey {
    pub fn line(&self) -> String {
        format!("{} {}{}", self.key_type, self.data, if self.comment.is_empty() { String::new() } else { format!(" {}", self.comment) })
    }
}

fn find_key_type(text: &str) -> Option<usize> {
    let mut quote = false;
    let bytes = text.as_bytes();
    for (i, ch) in text.char_indices() {
        if ch == '"' {
            quote = !quote;
        }
        if quote || (i > 0 && !(bytes[i - 1] as char).is_whitespace()) {
            continue;
        }
        for t in KEY_TYPES {
            let rest = &text[i..];
            if rest.starts_with(&format!("{t} ")) || rest.starts_with(&format!("{t}\t")) {
                return Some(i);
            }
        }
    }
    None
}

fn read_string(buf: &[u8], offset: usize) -> Option<(&[u8], usize)> {
    let len = u32::from_be_bytes(buf.get(offset..offset + 4)?.try_into().ok()?) as usize;
    let v = buf.get(offset + 4..offset + 4 + len)?;
    Some((v, offset + 4 + len))
}

/// "type base64 [comment]" with optional options in front (authorized_keys). None when it is no key.
pub fn parse_key_line(line: &str) -> Option<PubKey> {
    let text = line.trim();
    if text.is_empty() {
        return None;
    }
    let at = find_key_type(text)?;
    let options = text[..at].trim().to_string();
    let rest = &text[at..];
    let mut parts = rest.splitn(3, char::is_whitespace);
    let t = parts.next()?;
    let data = parts.next()?.trim();
    let comment = parts.next().unwrap_or("").trim().to_string();
    if !KEY_TYPES.contains(&t) || !data.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=') {
        return None;
    }
    let blob = hash::unb64(data)?;
    // the blob starts with its own type: a pasted key that was cut off or mixed up is refused
    if blob.len() < 20 || read_string(&blob, 0)?.0 != t.as_bytes() {
        return None;
    }
    Some(PubKey { options, key_type: t.into(), data: data.into(), comment, fingerprint: hash::fingerprint(&blob), bits: key_bits(t, &blob) })
}

/// Size of the key: the modulus for RSA, the curve for ECDSA, fixed for ed25519.
fn key_bits(t: &str, blob: &[u8]) -> Option<u32> {
    if t == "ssh-ed25519" || t.starts_with("sk-ssh-ed25519") {
        return Some(256);
    }
    if t.starts_with("ecdsa-") || t.starts_with("sk-ecdsa-") {
        return t.split("nistp").nth(1).and_then(|n| n.trim_end_matches("@openssh.com").parse().ok());
    }
    if t == "ssh-rsa" || t == "ssh-dss" {
        let (_, next) = read_string(blob, 0)?;
        let (_, next) = read_string(blob, next)?;
        let (n, _) = read_string(blob, next)?;
        let n: Vec<u8> = n.iter().copied().skip_while(|b| *b == 0).collect();
        let first = *n.first()?;
        return Some((n.len() as u32 - 1) * 8 + (8 - first.leading_zeros()));
    }
    None
}

pub fn label(t: &str) -> &'static str {
    match t {
        "ssh-ed25519" => "ED25519",
        "ssh-rsa" => "RSA",
        "ssh-dss" => "DSA",
        t if t.starts_with("ecdsa") => "ECDSA",
        t if t.starts_with("sk-") => "Security key",
        _ => "Unknown",
    }
}

// ---------- files ----------

pub fn valid_key_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 100
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c))
        && !NOT_KEYS.contains(&name);
    if ok { Ok(()) } else { Err("A key name may only use letters, digits, \".\", \"_\", \"-\", \"@\" and \"+\".".into()) }
}

fn read_text(file: &Path) -> Result<String, String> {
    match crate::os::fs::read_to_string(file) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Cannot read {}: {e}", file.display())),
    }
}

/// Writes `text` to a new file next to `file` and renames it over it: a crash never leaves half a file.
fn write_atomic(file: &Path, text: &str, mode: u32) -> Result<(), String> {
    use crate::os::posix::fs::DirBuilderExt;
    if let Some(dir) = file.parent() {
        let _ = crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    }
    let keep = crate::os::fs::metadata(file).map(|m| m.permissions().mode() & 0o777).unwrap_or(mode);
    let tmp = PathBuf::from(format!("{}.neximus-{}-{}", file.display(), std::process::id(), super::fs::now_ms()));
    crate::os::fs::write(&tmp, text).map_err(|e| format!("Cannot write {}: {e}", file.display()))?;
    let _ = crate::os::fs::set_permissions(&tmp, crate::os::fs::Permissions::from_mode(keep));
    crate::os::fs::rename(&tmp, file).map_err(|e| {
        let _ = crate::os::fs::remove_file(&tmp);
        format!("Cannot write {}: {e}", file.display())
    })
}

/// The text of a file, refusing when it is not the version that was shown.
fn read_version(file: &Path, version: Option<&str>) -> Result<String, String> {
    let text = read_text(file)?;
    if let Some(v) = version {
        if v != version_of(&text) {
            return Err(format!("{} was changed outside Neximus since it was loaded. Reload and try again.", file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
        }
    }
    Ok(text)
}

fn lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let t = text.replace("\r\n", "\n");
    let t = t.strip_suffix('\n').unwrap_or(&t);
    t.split('\n').map(String::from).collect()
}

fn joined(list: &[String]) -> String {
    if list.is_empty() { String::new() } else { format!("{}\n", list.join("\n")) }
}

// ---------- key pairs ----------

#[derive(Clone, Debug, Default)]
pub struct KeyInfo {
    pub name: String,
    pub path: String,
    pub has_private: bool,
    pub has_public: bool,
    /// None: not known (no private key, or not readable)
    pub encrypted: Option<bool>,
    pub label: &'static str,
    pub bits: Option<u32>,
    pub comment: String,
    pub fingerprint: Option<String>,
    pub public_key: Option<String>,
    pub loose_permissions: bool,
    pub mode: Option<String>,
    pub modified: i64,
    /// saved servers that log in with it
    pub used_by: Vec<String>,
    /// ~/.ssh/config Hosts that name it
    pub in_config: Vec<String>,
}

fn is_private_head(head: &str) -> bool {
    let h = head.trim_start();
    ["-----BEGIN OPENSSH PRIVATE KEY-----", "-----BEGIN RSA PRIVATE KEY-----", "-----BEGIN DSA PRIVATE KEY-----", "-----BEGIN EC PRIVATE KEY-----", "-----BEGIN ENCRYPTED PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----"]
        .iter()
        .any(|p| h.starts_with(p))
}

/// Whether a private key has a passphrase, and the public blob of an OpenSSH key (it is stored in the clear).
fn private_info(text: &str) -> (Option<bool>, Option<Vec<u8>>) {
    let t = text.trim_start();
    if t.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let body: String = t.lines().filter(|l| !l.starts_with("-----")).collect::<Vec<_>>().join("");
        let Some(raw) = hash::unb64(&body) else { return (None, None) };
        let magic = b"openssh-key-v1\0";
        if !raw.starts_with(magic) {
            return (None, None);
        }
        let Some((cipher, next)) = read_string(&raw, magic.len()) else { return (None, None) };
        let encrypted = cipher != b"none";
        let pub_blob = (|| {
            let (_, next) = read_string(&raw, next)?; // kdf name
            let (_, next) = read_string(&raw, next)?; // kdf options
            let next = next + 4; // number of keys
            Some(read_string(&raw, next)?.0.to_vec())
        })();
        return (Some(encrypted), pub_blob);
    }
    if t.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----") || t.contains("Proc-Type: 4,ENCRYPTED") {
        return (Some(true), None);
    }
    (Some(false), None)
}

fn keygen() -> Result<String, String> {
    crate::agents::which("ssh-keygen").ok_or_else(|| "ssh-keygen was not found: install the OpenSSH client.".to_string())
}

/// The public half of an unencrypted private key ("type base64 comment"), from ssh-keygen.
fn public_of_private(file: &Path) -> Option<PubKey> {
    let exe = keygen().ok()?;
    let out = crate::os::process::Command::new(exe).args(["-y", "-P", "", "-f"]).arg(file).stdin(crate::os::process::Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_key_line(String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or(""))
}

/// Every key pair in the folder: a private key file (recognised by its header) and/or a .pub next to it.
pub fn list(servers: &[Value]) -> Result<Vec<KeyInfo>, String> {
    let dir = ssh_dir();
    let config = server::config_hosts();
    let rd = match crate::os::fs::read_dir(&dir) {
        Ok(r) => r.flatten().collect::<Vec<_>>(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("Cannot read {}: {e}", dir.display())),
    };
    struct Pair {
        pub_key: Option<PubKey>,
        pub_mtime: i64,
        private: Option<PathBuf>,
        mode: u32,
        mtime: i64,
    }
    let mut pairs: std::collections::BTreeMap<String, Pair> = Default::default();
    for e in rd {
        let name = e.file_name().to_string_lossy().into_owned();
        if NOT_KEYS.contains(&name.as_str()) || name.starts_with('.') || name.contains(".neximus-") || name.ends_with(".neximus.bak") {
            continue;
        }
        let full = e.path();
        let Ok(m) = crate::os::fs::metadata(&full) else { continue };
        if !m.nx_is_file() || m.len() > 64 * 1024 {
            continue;
        }
        let blank = || Pair { pub_key: None, pub_mtime: 0, private: None, mode: 0, mtime: 0 };
        if let Some(base) = name.strip_suffix(".pub") {
            let Some(pk) = parse_key_line(&read_text(&full).unwrap_or_default()) else { continue };
            let p = pairs.entry(base.to_string()).or_insert_with(blank);
            p.pub_key = Some(pk);
            p.pub_mtime = m.mtime() * 1000;
        } else {
            let head = read_text(&full).unwrap_or_default();
            if !is_private_head(&head) {
                continue;
            }
            let p = pairs.entry(name.clone()).or_insert_with(blank);
            p.private = Some(full.clone());
            p.mode = m.permissions().mode() & 0o777;
            p.mtime = m.mtime() * 1000;
        }
    }
    let mut out = Vec::new();
    for (name, p) in pairs {
        let mut encrypted = None;
        let mut pk = p.pub_key.clone();
        if let Some(file) = &p.private {
            let (enc, blob) = private_info(&read_text(file).unwrap_or_default());
            encrypted = enc;
            if pk.is_none() {
                pk = if enc == Some(false) {
                    public_of_private(file)
                } else {
                    blob.and_then(|b| {
                        let t = super::ssh::blob_type(&b);
                        parse_key_line(&format!("{t} {}", hash::b64(&b)))
                    })
                };
            }
        }
        let full = p.private.clone().unwrap_or_else(|| dir.join(&name));
        let fulls = full.to_string_lossy().into_owned();
        let used_by = servers.iter().filter(|s| !server::s(s, "identityFile").is_empty() && same_file(server::s(s, "identityFile"), &fulls)).map(server::name).collect();
        let in_config = config.iter().filter(|h| !h.identity_file.is_empty() && same_file(&expand_ssh(&h.identity_file), &fulls)).map(|h| h.alias.clone()).collect();
        out.push(KeyInfo {
            name: name.clone(),
            path: fulls,
            has_private: p.private.is_some(),
            has_public: p.pub_key.is_some(),
            encrypted,
            label: pk.as_ref().map(|k| label(&k.key_type)).unwrap_or("Unknown"),
            bits: pk.as_ref().and_then(|k| k.bits),
            comment: pk.as_ref().map(|k| k.comment.clone()).unwrap_or_default(),
            fingerprint: pk.as_ref().map(|k| k.fingerprint.clone()),
            public_key: pk.as_ref().map(PubKey::line),
            // a private key others can read is refused by ssh
            loose_permissions: p.private.is_some() && p.mode & 0o077 != 0,
            mode: p.private.as_ref().map(|_| format!("{:03o}", p.mode)),
            modified: if p.mtime > 0 { p.mtime } else { p.pub_mtime },
            used_by,
            in_config,
        });
    }
    Ok(out)
}

fn same_file(a: &str, b: &str) -> bool {
    let a = server::expand_home(a);
    let b = Path::new(b);
    a == b || (a.canonicalize().ok().is_some() && a.canonicalize().ok() == b.canonicalize().ok())
}

/// A path from ssh_config: ~/.ssh/... is this folder.
fn expand_ssh(p: &str) -> String {
    match p.strip_prefix("~/.ssh/") {
        Some(rest) => ssh_dir().join(rest).to_string_lossy().into_owned(),
        None => server::expand_home(p).to_string_lossy().into_owned(),
    }
}

struct PairFiles {
    private: PathBuf,
    public: PathBuf,
    has_private: bool,
    has_public: bool,
}

fn pair(name: &str) -> Result<PairFiles, String> {
    valid_key_name(name)?;
    let private = ssh_dir().join(name);
    let has_private = private.nx_is_file() && is_private_head(&read_text(&private).unwrap_or_default());
    let public = ssh_dir().join(format!("{name}.pub"));
    let has_public = public.nx_is_file();
    if !has_private && !has_public {
        return Err(format!("No key called {name} in {}.", ssh_dir().display()));
    }
    Ok(PairFiles { private, public, has_private, has_public })
}

fn me() -> String {
    let host = crate::os::fs::read_to_string("/etc/hostname").map(|h| h.trim().to_string()).unwrap_or_default();
    let host = if host.is_empty() { std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()) } else { host };
    format!("{}@{host}", std::env::var("USER").unwrap_or_else(|_| "me".into()))
}

pub fn default_comment() -> String {
    me()
}

/// ssh-keygen in a pseudo-terminal: the passphrase is typed at its prompts, never given as an argument.
pub fn generate(name: &str, kind: &str, bits: Option<u32>, comment: &str, passphrase: &str) -> Result<(), String> {
    valid_key_name(name)?;
    if name.ends_with(".pub") {
        return Err("Leave \".pub\" off the name: it is added to the public key.".into());
    }
    let bits = match kind {
        "ed25519" => None,
        "rsa" => {
            let b = bits.unwrap_or(4096);
            if ![2048, 3072, 4096].contains(&b) {
                return Err("RSA keys are 2048, 3072 or 4096 bits.".into());
            }
            Some(b)
        }
        "ecdsa" => {
            let b = bits.unwrap_or(521);
            if ![256, 384, 521].contains(&b) {
                return Err("ECDSA keys are 256, 384 or 521 bits.".into());
            }
            Some(b)
        }
        other => return Err(format!("Unknown key type: {other}")),
    };
    if !passphrase.is_empty() && passphrase.chars().count() < 5 {
        return Err("A passphrase needs at least 5 characters (or leave it empty).".into());
    }
    let comment: String = comment.replace(['\r', '\n'], " ").trim().chars().take(200).collect();
    let comment = if comment.is_empty() { me() } else { comment };
    let dir = ssh_dir();
    let private = dir.join(name);
    if private.nx_exists() || dir.join(format!("{name}.pub")).nx_exists() {
        return Err(format!("{name} already exists in {}. Pick another name.", dir.display()));
    }
    use crate::os::posix::fs::DirBuilderExt;
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| e.to_string())?;
    let exe = keygen()?;
    let p = private.to_string_lossy().into_owned();
    let bits_s = bits.map(|b| b.to_string()).unwrap_or_default();
    let mut args: Vec<&str> = vec!["-t", kind, "-f", &p, "-C", &comment];
    if bits.is_some() {
        args.push("-b");
        args.push(&bits_s);
    }
    if !passphrase.is_empty() {
        args.push("-Z");
        args.push("aes256-ctr");
    }
    let rules = [(r"(?i)enter passphrase.*:\s*$", passphrase.to_string()), (r"(?i)same passphrase.*:\s*$", passphrase.to_string())];
    let (code, out) = super::pty::run(&exe, &args, &rules, Duration::from_secs(60))?;
    if code != 0 || !private.nx_is_file() {
        return Err(format!("ssh-keygen: {}", out.trim().lines().last().unwrap_or("failed")));
    }
    let _ = crate::os::fs::set_permissions(&private, crate::os::fs::Permissions::from_mode(0o600));
    Ok(())
}

pub fn public_key(name: &str) -> Result<String, String> {
    let p = pair(name)?;
    if p.has_public {
        if let Some(k) = parse_key_line(&read_text(&p.public)?) {
            return Ok(k.line());
        }
    }
    if let Some(k) = list(&[])?.into_iter().find(|k| k.name == name).and_then(|k| k.public_key) {
        return Ok(k);
    }
    Err(format!("{name} has no public key: its private key has a passphrase. Use \"Make .pub\" with the passphrase."))
}

pub fn private_key(name: &str) -> Result<String, String> {
    let p = pair(name)?;
    if !p.has_private {
        return Err(format!("{name} has only a public key here."));
    }
    read_text(&p.private)
}

pub fn set_comment(name: &str, comment: &str) -> Result<(), String> {
    let p = pair(name)?;
    if !p.has_public {
        return Err(format!("{name} has no .pub file: make it first."));
    }
    let k = parse_key_line(&read_text(&p.public)?).ok_or_else(|| format!("{name}.pub is not a public key."))?;
    let clean: String = comment.replace(['\r', '\n'], " ").trim().chars().take(200).collect();
    write_atomic(&p.public, &format!("{} {}{}\n", k.key_type, k.data, if clean.is_empty() { String::new() } else { format!(" {clean}") }), 0o644)
}

/// The .pub of a private key, written again (it was deleted, or never came along).
pub fn make_public(name: &str, passphrase: &str) -> Result<(), String> {
    let p = pair(name)?;
    if !p.has_private {
        return Err(format!("{name} has no private key here."));
    }
    let exe = keygen()?;
    let file = p.private.to_string_lossy().into_owned();
    let rules = [(r"(?i)passphrase.*:\s*$", passphrase.to_string())];
    let (code, out) = super::pty::run(&exe, &["-y", "-f", &file], &rules, Duration::from_secs(20))?;
    let key = out.lines().filter_map(parse_key_line).last();
    match key {
        Some(k) if code == 0 => {
            write_atomic(&p.public, &format!("{}\n", k.line()), 0o644)
        }
        _ => Err(if out.to_lowercase().contains("incorrect passphrase") || out.to_lowercase().contains("passphrase") { format!("Wrong or missing passphrase for {name}.") } else { format!("ssh-keygen: {}", out.trim().lines().last().unwrap_or("failed")) }),
    }
}

pub fn fix_permissions(name: &str) -> Result<(), String> {
    let p = pair(name)?;
    let _ = crate::os::fs::set_permissions(ssh_dir(), crate::os::fs::Permissions::from_mode(0o700));
    if p.has_private {
        crate::os::fs::set_permissions(&p.private, crate::os::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    if p.has_public {
        crate::os::fs::set_permissions(&p.public, crate::os::fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// ssh-keygen -p, answered through a pseudo-terminal.
pub fn change_passphrase(name: &str, old: &str, new: &str) -> Result<(), String> {
    let p = pair(name)?;
    if !p.has_private {
        return Err(format!("{name} has no private key here."));
    }
    if !new.is_empty() && new.chars().count() < 5 {
        return Err("A passphrase needs at least 5 characters (or leave it empty to remove it).".into());
    }
    let exe = keygen()?;
    let file = p.private.to_string_lossy().into_owned();
    let rules = [(r"(?i)old passphrase:\s*$", old.to_string()), (r"(?i)new passphrase.*:\s*$", new.to_string()), (r"(?i)same passphrase.*:\s*$", new.to_string())];
    let (code, out) = super::pty::run(&exe, &["-p", "-f", &file], &rules, Duration::from_secs(20))?;
    if code == 0 {
        return Ok(());
    }
    let last = out.trim().lines().last().unwrap_or("failed").to_string();
    if last.to_lowercase().contains("incorrect") || last.to_lowercase().contains("bad passphrase") || last.to_lowercase().contains("failed to load key") {
        return Err(format!("Wrong or missing current passphrase for {name}."));
    }
    Err(format!("ssh-keygen: {last}"))
}

/// Both files go to the desktop's Trash, so a mistake can be undone there.
pub fn remove(name: &str) -> Result<(), String> {
    let p = pair(name)?;
    let mut paths = Vec::new();
    if p.has_private {
        paths.push(p.private.to_string_lossy().into_owned());
    }
    if p.has_public {
        paths.push(p.public.to_string_lossy().into_owned());
    }
    super::local::trash(&paths)
}

/// Gives a key pair another name (the private key and its .pub). The saved servers that log in with it are the
/// caller's business (`same_file` finds them).
pub fn rename(old: &str, new: &str) -> Result<(), String> {
    valid_key_name(new)?;
    if new.ends_with(".pub") {
        return Err("A key name cannot end with .pub.".into());
    }
    let p = pair(old)?;
    let dir = ssh_dir();
    let (private, public) = (dir.join(new), dir.join(format!("{new}.pub")));
    if private.nx_exists() || public.nx_exists() {
        return Err(format!("{new} already exists in {}. Pick another name.", dir.display()));
    }
    if p.has_private {
        crate::os::fs::rename(&p.private, &private).map_err(|e| format!("Cannot rename {old}: {e}"))?;
    }
    if p.has_public {
        if let Err(e) = crate::os::fs::rename(&p.public, &public) {
            if p.has_private {
                let _ = crate::os::fs::rename(&private, &p.private);
            }
            return Err(format!("Cannot rename {old}.pub: {e}"));
        }
    }
    Ok(())
}

/// Whether a saved server's Private key file is this key.
pub fn is_key_file(identity: &str, name: &str) -> bool {
    !identity.is_empty() && same_file(&expand_ssh(identity), &ssh_dir().join(name).to_string_lossy())
}

/// The files of a key pair as they are (contents and permissions), to put them back after a delete (Undo).
pub type Saved = Vec<(PathBuf, Vec<u8>, u32)>;

pub fn snapshot(name: &str) -> Result<Saved, String> {
    let p = pair(name)?;
    let mut out = Vec::new();
    for (f, has) in [(p.private, p.has_private), (p.public, p.has_public)] {
        if has {
            let data = crate::os::fs::read(&f).map_err(|e| format!("Cannot read {}: {e}", f.display()))?;
            let mode = crate::os::fs::metadata(&f).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o600);
            out.push((f, data, mode));
        }
    }
    Ok(out)
}

/// Writes back what `snapshot` kept; refuses when a file of that name is there again.
pub fn restore(saved: &Saved) -> Result<(), String> {
    if let Some((f, _, _)) = saved.iter().find(|(f, _, _)| f.nx_exists()) {
        return Err(format!("{} exists again: not overwritten.", f.display()));
    }
    for (f, data, mode) in saved {
        use crate::os::posix::fs::OpenOptionsExt;
        let mut file = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(*mode).open(f).map_err(|e| format!("Cannot write {}: {e}", f.display()))?;
        std::io::Write::write_all(&mut file, data).map_err(|e| e.to_string())?;
        let _ = crate::os::fs::set_permissions(f, crate::os::fs::Permissions::from_mode(*mode));
    }
    Ok(())
}

/// The text of authorized_keys, known_hosts or config before a change, and its version after it: Undo writes the
/// text back when nobody changed the file in between.
pub fn file_text(file: &Path) -> Result<String, String> {
    read_text(file)
}

pub fn file_version(file: &Path) -> String {
    version_of(&read_text(file).unwrap_or_default())
}

pub fn put_back(file: &Path, text: &str, version: &str) -> Result<(), String> {
    read_version(file, Some(version))?;
    write_atomic(file, text, 0o600)
}

/// Copies a private key file (and its .pub when it is next to it) into the folder under `name`, with 600.
pub fn import(from: &Path, name: &str) -> Result<(), String> {
    valid_key_name(name)?;
    let text = crate::os::fs::read_to_string(from).map_err(|e| format!("Cannot read {}: {e}", from.display()))?;
    let dir = ssh_dir();
    let private = dir.join(name);
    let public = dir.join(format!("{name}.pub"));
    if private.nx_exists() || public.nx_exists() {
        return Err(format!("{name} already exists in {}. Pick another name.", dir.display()));
    }
    use crate::os::posix::fs::DirBuilderExt;
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| e.to_string())?;
    if is_private_head(&text) {
        write_atomic(&private, &text, 0o600)?;
        let _ = crate::os::fs::set_permissions(&private, crate::os::fs::Permissions::from_mode(0o600));
        let pub_from = PathBuf::from(format!("{}.pub", from.display()));
        if let Some(k) = crate::os::fs::read_to_string(&pub_from).ok().and_then(|t| parse_key_line(&t)) {
            write_atomic(&public, &format!("{}\n", k.line()), 0o644)?;
        }
        return Ok(());
    }
    if let Some(k) = parse_key_line(&text) {
        return write_atomic(&public, &format!("{}\n", k.line()), 0o644);
    }
    Err(format!("{} is not an SSH key (private key or .pub).", from.display()))
}

// ---------- authorized_keys ----------

#[derive(Clone, Debug, Default)]
pub struct AuthEntry {
    pub index: usize,
    pub enabled: bool,
    pub invalid: bool,
    pub raw: String,
    pub key: PubKey,
}

pub struct AuthFile {
    pub file: String,
    pub version: String,
    pub entries: Vec<AuthEntry>,
}

pub fn authorized_file() -> PathBuf {
    ssh_dir().join("authorized_keys")
}

pub fn authorized() -> Result<AuthFile, String> {
    let file = authorized_file();
    let text = read_text(&file)?;
    let mut entries = Vec::new();
    for (index, raw) in lines(&text).into_iter().enumerate() {
        let off = raw.starts_with(OFF);
        let body = if off { &raw[OFF.len()..] } else { raw.as_str() };
        if !off && (raw.trim().is_empty() || raw.trim().starts_with('#')) {
            continue;
        }
        match parse_key_line(body) {
            Some(key) => entries.push(AuthEntry { index, enabled: !off, invalid: false, raw: raw.clone(), key }),
            None if !off => entries.push(AuthEntry { index, invalid: true, raw: raw.clone(), ..Default::default() }),
            None => {}
        }
    }
    Ok(AuthFile { file: file.to_string_lossy().into_owned(), version: version_of(&text), entries })
}

pub fn add_authorized(line: &str, version: Option<&str>) -> Result<(), String> {
    let key = parse_key_line(line).ok_or("That is not a public key line (it should look like \"ssh-ed25519 AAAA... comment\").")?;
    let file = authorized_file();
    let text = read_version(&file, version)?;
    let mut list = lines(&text);
    if list.iter().any(|l| parse_key_line(l.strip_prefix(OFF).unwrap_or(l)).is_some_and(|k| k.fingerprint == key.fingerprint)) {
        return Err(format!("This key is already in authorized_keys ({}).", key.fingerprint));
    }
    list.push(line.replace(['\r', '\n'], " ").trim().to_string());
    write_atomic(&file, &joined(&list), 0o600)
}

fn edit_authorized(index: usize, version: Option<&str>, change: impl FnOnce(&mut Vec<String>, usize)) -> Result<(), String> {
    let file = authorized_file();
    let text = read_version(&file, version)?;
    let mut list = lines(&text);
    if index >= list.len() {
        return Err("That line is no longer there. Reload.".into());
    }
    change(&mut list, index);
    write_atomic(&file, &joined(&list), 0o600)
}

pub fn set_authorized_enabled(index: usize, enabled: bool, version: Option<&str>) -> Result<(), String> {
    edit_authorized(index, version, |list, i| {
        let off = list[i].starts_with(OFF);
        if enabled && off {
            list[i] = list[i][OFF.len()..].to_string();
        }
        if !enabled && !off {
            list[i] = format!("{OFF}{}", list[i]);
        }
    })
}

pub fn remove_authorized(index: usize, version: Option<&str>) -> Result<(), String> {
    edit_authorized(index, version, |list, i| {
        list.remove(i);
    })
}

// ---------- known_hosts ----------

#[derive(Clone, Debug, Default)]
pub struct KnownEntry {
    pub index: usize,
    pub marker: String,
    pub hashed: bool,
    pub hosts: Vec<String>,
    pub key_type: String,
    pub label: &'static str,
    pub fingerprint: String,
    pub comment: String,
    /// it is an entry of the host searched for
    pub matched: bool,
}

pub struct KnownFile {
    pub file: String,
    pub version: String,
    pub entries: Vec<KnownEntry>,
}

pub fn known_file() -> PathBuf {
    ssh_dir().join("known_hosts")
}

/// Plain names compare case-insensitively ("host" or "[host]:port", or a part of a name); hashed ones with their salt.
pub fn matches_host(field: &str, query: &str) -> bool {
    let q = query.to_lowercase();
    let mut names = vec![q.clone()];
    if !q.starts_with('[') && !q.contains(':') {
        names.push(format!("[{q}]:22"));
    }
    if field.starts_with("|1|") {
        return names.iter().any(|n| super::ssh::field_names(field, n));
    }
    let hosts: Vec<String> = field.to_lowercase().split(',').map(String::from).collect();
    names.iter().any(|n| hosts.contains(n)) || hosts.iter().any(|h| h.contains(&q))
}

pub fn known_hosts(query: &str) -> Result<KnownFile, String> {
    let file = known_file();
    let text = read_text(&file)?;
    let q = query.trim();
    let mut entries = Vec::new();
    for (index, raw) in lines(&text).into_iter().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts: Vec<&str> = line.split_whitespace().collect();
        let marker = if parts[0].starts_with('@') { parts.remove(0).to_string() } else { String::new() };
        if parts.len() < 3 {
            continue;
        }
        let (hosts_field, t, data) = (parts[0], parts[1], parts[2]);
        let hashed = hosts_field.starts_with("|1|");
        entries.push(KnownEntry {
            index,
            marker,
            hashed,
            hosts: if hashed { Vec::new() } else { hosts_field.split(',').map(String::from).collect() },
            key_type: t.to_string(),
            label: label(t),
            fingerprint: hash::unb64(data).map(|b| hash::fingerprint(&b)).unwrap_or_default(),
            comment: parts[3..].join(" "),
            matched: !q.is_empty() && matches_host(hosts_field, q),
        });
    }
    Ok(KnownFile { file: file.to_string_lossy().into_owned(), version: version_of(&text), entries })
}

pub fn remove_known(index: usize, version: Option<&str>) -> Result<(), String> {
    let file = known_file();
    let text = read_version(&file, version)?;
    let mut list = lines(&text);
    if index >= list.len() {
        return Err("That line is no longer there. Reload.".into());
    }
    list.remove(index);
    write_atomic(&file, &joined(&list), 0o644)
}

/// Every entry for a host, hashed or not, like `ssh-keygen -R host`. The old file is kept as known_hosts.old.
pub fn forget_host(host: &str, version: Option<&str>) -> Result<usize, String> {
    let q = host.trim();
    if q.is_empty() {
        return Err("Which host?".into());
    }
    let file = known_file();
    let text = read_version(&file, version)?;
    let list = lines(&text);
    let keep: Vec<String> = list
        .iter()
        .filter(|raw| {
            let t = raw.trim();
            if t.is_empty() || t.starts_with('#') {
                return true;
            }
            let mut parts: Vec<&str> = t.split_whitespace().collect();
            if parts[0].starts_with('@') {
                parts.remove(0);
            }
            parts.first().is_none_or(|f| !matches_host(f, q))
        })
        .cloned()
        .collect();
    let removed = list.len() - keep.len();
    if removed == 0 {
        return Err(format!("No entry for {q} in known_hosts."));
    }
    crate::os::fs::write(ssh_dir().join("known_hosts.old"), &text).map_err(|e| e.to_string())?;
    let _ = crate::os::fs::set_permissions(ssh_dir().join("known_hosts.old"), crate::os::fs::Permissions::from_mode(0o600));
    write_atomic(&file, &joined(&keep), 0o644)?;
    Ok(removed)
}

// ---------- ssh_config ----------

pub const FORM_KEYS: &[(&str, &str)] = &[("hostname", "HostName"), ("user", "User"), ("port", "Port"), ("identityfile", "IdentityFile"), ("proxyjump", "ProxyJump")];

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub index: usize,
    /// "global", "host" or "match"
    pub kind: String,
    pub patterns: Vec<String>,
    pub start: usize,
    pub end: isize,
    /// HostName, User, Port, IdentityFile, ProxyJump
    pub fields: Vec<(String, String)>,
    /// every other line, comments included
    pub other: Vec<String>,
    pub lines: Vec<String>,
}

impl Block {
    pub fn field(&self, key: &str) -> String {
        self.fields.iter().find(|f| f.0 == key).map(|f| f.1.clone()).unwrap_or_default()
    }
}

pub struct ConfigFile {
    pub file: String,
    pub version: String,
    pub text: String,
    pub blocks: Vec<Block>,
}

pub fn config_file() -> PathBuf {
    ssh_dir().join("config")
}

pub fn config() -> Result<ConfigFile, String> {
    let file = config_file();
    let text = read_text(&file)?;
    Ok(ConfigFile { file: file.to_string_lossy().into_owned(), version: version_of(&text), blocks: parse_config(&text), text })
}

/// Blocks of the file: what comes before the first Host/Match ("global"), then each Host or Match with its lines.
pub fn parse_config(text: &str) -> Vec<Block> {
    let list = lines(text);
    let mut blocks: Vec<Block> = Vec::new();
    let mut cur = Block { kind: "global".into(), start: 0, end: -1, ..Default::default() };
    let close = |mut b: Block, end: isize, blocks: &mut Vec<Block>| {
        b.end = end;
        while b.end >= b.start as isize && list.get(b.end as usize).is_none_or(|l| l.trim().is_empty()) {
            b.end -= 1;
        }
        if b.kind != "global" || b.end >= b.start as isize {
            blocks.push(b);
        }
    };
    for (i, raw) in list.iter().enumerate() {
        let opt = server::split_option(raw);
        let key = opt.as_ref().map(|o| o.0.to_lowercase()).unwrap_or_default();
        if key == "host" || key == "match" {
            let value = opt.map(|o| o.1).unwrap_or_default();
            let prev = std::mem::take(&mut cur);
            close(prev, i as isize - 1, &mut blocks);
            cur = Block { kind: key.clone(), patterns: if key == "host" { value.split_whitespace().map(String::from).collect() } else { vec![value] }, start: i, end: i as isize, ..Default::default() };
            continue;
        }
        if raw.trim().is_empty() {
            cur.other.push(String::new());
            continue;
        }
        let field = FORM_KEYS.iter().find(|f| f.0 == key).map(|f| f.1);
        match (field, opt) {
            (Some(f), Some((_, v))) if !raw.trim().starts_with('#') && !cur.fields.iter().any(|x| x.0 == f) => cur.fields.push((f.to_string(), v.trim_matches('"').to_string())),
            _ => cur.other.push(raw.trim().to_string()),
        }
    }
    close(cur, list.len() as isize - 1, &mut blocks);
    for (i, b) in blocks.iter_mut().enumerate() {
        b.index = i;
        while b.other.last().is_some_and(|l| l.is_empty()) {
            b.other.pop();
        }
        b.lines = if b.end >= b.start as isize { list[b.start..=(b.end as usize)].to_vec() } else { Vec::new() };
    }
    blocks
}

/// A Host block from the form.
pub fn format_host(patterns: &str, fields: &[(String, String)], other: &str) -> Result<Vec<String>, String> {
    let pats: Vec<&str> = patterns.split_whitespace().collect();
    if pats.is_empty() {
        return Err("A Host block needs at least one name, e.g. myserver.".into());
    }
    if !pats.iter().all(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || "_.*?!%[]:@-".contains(c))) {
        return Err("Host names may use letters, digits and . _ - * ? ! only.".into());
    }
    let mut out = vec![format!("Host {}", pats.join(" "))];
    for (_, key) in FORM_KEYS {
        let value = fields.iter().find(|f| f.0 == *key).map(|f| f.1.trim().to_string()).unwrap_or_default();
        if value.is_empty() {
            continue;
        }
        if value.contains(['\r', '\n']) {
            return Err(format!("{key} must be one line."));
        }
        if *key == "Port" && !value.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p)) {
            return Err("Port must be a number from 1 to 65535.".into());
        }
        out.push(format!("    {key} {}", if value.contains(char::is_whitespace) { format!("\"{value}\"") } else { value }));
    }
    for line in other.replace("\r\n", "\n").split('\n') {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let first = t.split(|c: char| c.is_whitespace() || c == '=').next().unwrap_or("").to_lowercase();
        if first == "host" || first == "match" {
            return Err("Other options cannot start another Host or Match block.".into());
        }
        out.push(format!("    {t}"));
    }
    Ok(out)
}

/// `index` None adds a block, otherwise it replaces block `index`.
pub fn save_host(index: Option<usize>, patterns: &str, fields: &[(String, String)], other: &str, version: Option<&str>) -> Result<(), String> {
    let file = config_file();
    let text = read_version(&file, version)?;
    let mut list = lines(&text);
    let blocks = parse_config(&text);
    let out = format_host(patterns, fields, other)?;
    match index {
        None => {
            let aliases: Vec<&str> = out[0][5..].split_whitespace().collect();
            if blocks.iter().any(|b| b.kind == "host" && b.patterns.iter().any(|p| aliases.contains(&p.as_str()))) {
                return Err(format!("Host {} already has a block.", aliases.join(" ")));
            }
            if list.last().is_some_and(|l| !l.trim().is_empty()) {
                list.push(String::new());
            }
            list.extend(out);
        }
        Some(i) => {
            let b = blocks.iter().find(|x| x.index == i && x.kind == "host").ok_or("That Host block is no longer there. Reload.")?;
            list.splice(b.start..=(b.end.max(b.start as isize) as usize), out);
        }
    }
    write_config(&joined(&list), &text)
}

pub fn remove_host(index: usize, version: Option<&str>) -> Result<(), String> {
    let file = config_file();
    let text = read_version(&file, version)?;
    let mut list = lines(&text);
    let b = parse_config(&text).into_iter().find(|x| x.index == index && x.kind == "host").ok_or("That Host block is no longer there. Reload.")?;
    list.drain(b.start..=(b.end.max(b.start as isize) as usize));
    write_config(&joined(&list), &text)
}

pub fn save_config_text(new_text: &str, version: Option<&str>) -> Result<(), String> {
    let text = read_version(&config_file(), version)?;
    if new_text.len() > 512 * 1024 {
        return Err("That config is too large.".into());
    }
    write_config(&new_text.replace("\r\n", "\n"), &text)
}

/// The previous version stays next to it, as config.neximus.bak.
fn write_config(next: &str, previous: &str) -> Result<(), String> {
    let file = config_file();
    if !previous.is_empty() {
        let bak = ssh_dir().join("config.neximus.bak");
        crate::os::fs::write(&bak, previous).map_err(|e| e.to_string())?;
        let _ = crate::os::fs::set_permissions(&bak, crate::os::fs::Permissions::from_mode(0o600));
    }
    let body = if next.is_empty() || next.ends_with('\n') { next.to_string() } else { format!("{next}\n") };
    write_atomic(&file, &body, 0o600)
}

// ---------- a key on a saved server ----------

fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A command (POSIX `sh -c`, whatever the login shell is, e.g. fish): adds the key to ~/.ssh/authorized_keys unless it is already there, with the permissions sshd wants.
pub fn install_script(public_line: &str) -> Result<String, String> {
    let k = parse_key_line(public_line).ok_or("Not a public key.")?;
    let comment: String = k.comment.chars().filter(|c| (' '..='~').contains(c)).collect();
    let line = format!("{} {}{}", k.key_type, k.data, if comment.is_empty() { String::new() } else { format!(" {comment}") });
    let script = [
        "umask 077".to_string(),
        "mkdir -p ~/.ssh".into(),
        "touch ~/.ssh/authorized_keys".into(),
        "chmod 700 ~/.ssh".into(),
        "chmod 600 ~/.ssh/authorized_keys".into(),
        format!("if grep -qF {} ~/.ssh/authorized_keys; then echo NEXIMUS-ALREADY; else", sq(&k.data)),
        "  if [ -s ~/.ssh/authorized_keys ] && [ -n \"$(tail -c1 ~/.ssh/authorized_keys)\" ]; then echo >> ~/.ssh/authorized_keys; fi".into(),
        format!("  printf '%s\\n' {} >> ~/.ssh/authorized_keys && echo NEXIMUS-ADDED", sq(&line)),
        "fi".into(),
    ]
    .join("\n");
    Ok(format!("sh -c {}", sq(&script)))
}

#[cfg(test)]
mod tests {
    use super::*;
    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@pc";

    /// Runs a command as sshd does for a user whose login shell is fish (`fish -c`), in a throwaway HOME; None
    /// without fish.
    fn in_fish(tag: &str, command: &str) -> Option<(std::process::Output, std::path::PathBuf)> {
        let fish = crate::agents::which("fish")?;
        let home = std::env::temp_dir().join(format!("nx-fish-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let o = std::process::Command::new(fish)
            .args(["--no-config", "-c", command])
            .current_dir(&home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .output()
            .unwrap();
        Some((o, home))
    }

    #[test]
    fn key_install_runs_in_fish() {
        let script = install_script(ED).unwrap();
        let Some((o, home)) = in_fish("keys", &script) else { return };
        let first = String::from_utf8_lossy(&o.stdout).into_owned();
        let again = std::process::Command::new(crate::agents::which("fish").unwrap())
            .args(["--no-config", "-c", &script])
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .output()
            .unwrap();
        let keys = std::fs::read_to_string(home.join(".ssh/authorized_keys")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&home);
        assert!(first.contains("NEXIMUS-ADDED"), "{first}\n{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&again.stdout).contains("NEXIMUS-ALREADY"));
        assert_eq!(keys, format!("{ED}\n"));
    }

    #[test]
    fn key_lines() {
        let k = parse_key_line(ED).unwrap();
        assert_eq!(k.key_type, "ssh-ed25519");
        assert_eq!(k.comment, "me@pc");
        assert_eq!(k.bits, Some(256));
        assert!(k.fingerprint.starts_with("SHA256:"));
        let o = parse_key_line(&format!("from=\"10.0.0.*\",no-pty {ED}")).unwrap();
        assert_eq!(o.options, "from=\"10.0.0.*\",no-pty");
        assert!(parse_key_line("ssh-ed25519 AAAA").is_none());
    }
    #[test]
    fn files_in_a_temp_folder() {
        if crate::agents::which("ssh-keygen").is_none() {
            return;
        }
        let _env = crate::views::ssh::remote::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-keys-{}", std::process::id()));
        std::env::set_var("NEXIMUS_SSH_DIR", &dir);
        generate("id_ed25519", "ed25519", None, "me@test", "secret123").unwrap();
        generate("id_rsa", "rsa", Some(2048), "", "").unwrap();
        assert!(generate("id_rsa", "rsa", Some(2048), "", "").is_err());
        let keys0 = list(&[]).unwrap();
        let ed = keys0.iter().find(|k| k.name == "id_ed25519").unwrap();
        assert_eq!(ed.encrypted, Some(true));
        assert_eq!(ed.comment, "me@test");
        assert!(!ed.loose_permissions);
        let rsa = keys0.iter().find(|k| k.name == "id_rsa").unwrap();
        assert_eq!(rsa.encrypted, Some(false));
        assert_eq!(rsa.bits, Some(2048));
        // passphrase: wrong old one, then right
        assert!(change_passphrase("id_ed25519", "nope", "other456").is_err());
        change_passphrase("id_ed25519", "secret123", "").unwrap();
        assert_eq!(list(&[]).unwrap().iter().find(|k| k.name == "id_ed25519").unwrap().encrypted, Some(false));
        // .pub again
        crate::os::fs::remove_file(dir.join("id_rsa.pub")).unwrap();
        assert!(list(&[]).unwrap().iter().find(|k| k.name == "id_rsa").unwrap().public_key.is_some());
        make_public("id_rsa", "").unwrap();
        assert!(dir.join("id_rsa.pub").nx_exists());
        set_comment("id_rsa", "new comment").unwrap();
        assert!(public_key("id_rsa").unwrap().ends_with(" new comment"));
        // authorized_keys
        let line = public_key("id_ed25519").unwrap();
        add_authorized(&line, None).unwrap();
        assert!(add_authorized(&line, None).is_err());
        let a = authorized().unwrap();
        assert_eq!(a.entries.len(), 1);
        set_authorized_enabled(a.entries[0].index, false, Some(&a.version)).unwrap();
        assert!(crate::os::fs::read_to_string(dir.join("authorized_keys")).unwrap().starts_with(OFF));
        assert!(set_authorized_enabled(0, true, Some("stale")).is_err());
        let a = authorized().unwrap();
        assert!(!a.entries[0].enabled);
        remove_authorized(0, Some(&a.version)).unwrap();
        // known_hosts, hashed and plain
        let salt = [7u8; 20];
        let hashed = format!("|1|{}|{}", crate::views::ssh::remote::hash::b64(&salt), crate::views::ssh::remote::hash::b64(&crate::views::ssh::remote::hash::hmac_sha1(&salt, b"example.com")));
        let key = line.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        crate::os::fs::write(dir.join("known_hosts"), format!("{hashed} {key}\nother.org {key}\n[example.com]:2222 {key}\n")).unwrap();
        let k = known_hosts("example.com").unwrap();
        assert_eq!(k.entries.iter().filter(|e| e.matched).count(), 2);
        assert_eq!(forget_host("example.com", Some(&k.version)).unwrap(), 2);
        assert_eq!(known_hosts("").unwrap().entries.len(), 1);
        // config
        save_host(None, "web", &[("HostName".into(), "1.2.3.4".into()), ("User".into(), "me".into())], "ServerAliveInterval 30", None).unwrap();
        let c = config().unwrap();
        assert_eq!(c.blocks.len(), 1);
        save_host(Some(0), "web web2", &[("Port".into(), "2222".into())], "", Some(&c.version)).unwrap();
        let c = config().unwrap();
        assert_eq!(c.text, "Host web web2\n    Port 2222\n");
        remove_host(0, Some(&c.version)).unwrap();
        assert_eq!(config().unwrap().text, "");
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_blocks() {
        let text = "# top\nServerAliveInterval 30\n\nHost web web2\n    HostName 1.2.3.4\n    User me\n    # note\n\nMatch all\n    Port 22\n";
        let b = parse_config(text);
        assert_eq!(b.len(), 3);
        assert_eq!(b[1].kind, "host");
        assert_eq!(b[1].patterns, vec!["web", "web2"]);
        assert_eq!(b[1].field("HostName"), "1.2.3.4");
        assert_eq!(b[1].other, vec!["# note"]);
        let out = format_host("web", &[("Port".into(), "2222".into())], "ForwardAgent yes").unwrap();
        assert_eq!(out, vec!["Host web", "    Port 2222", "    ForwardAgent yes"]);
    }
}
