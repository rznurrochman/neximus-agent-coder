//! Saved passwords: AES-256-GCM with the key in ~/.config/neximus/secret.key, the same format as the Electron app
//! (legacy/server/secrets.js): "nx1:" + base64(iv 12 | tag 16 | ciphertext). The key stays apart from the data.
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use std::path::PathBuf;

const PREFIX: &str = "nx1:";

fn key_file() -> PathBuf {
    if let Ok(f) = std::env::var("NEXIMUS_KEY_FILE") {
        return PathBuf::from(f);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".config"));
    base.join("neximus/secret.key")
}

fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    b
}

fn load_key(create: bool) -> Result<Vec<u8>, String> {
    let file = key_file();
    let b64 = base64::engine::general_purpose::STANDARD;
    match crate::os::fs::read_to_string(&file) {
        Ok(text) => {
            let key = b64.decode(text.trim()).map_err(|_| format!("{} is not a Neximus key.", file.display()))?;
            if key.len() != 32 {
                return Err(format!("{} is not a Neximus key.", file.display()));
            }
            Ok(key)
        }
        Err(_) if create => {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            if let Some(dir) = file.parent() {
                let _ = crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
            }
            let key = random(32);
            let mut f = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).map_err(|e| e.to_string())?;
            use std::io::Write;
            writeln!(f, "{}", b64.encode(&key)).map_err(|e| e.to_string())?;
            Ok(key)
        }
        Err(e) => Err(format!("The key {} cannot be read: {e}", file.display())),
    }
}

/// Encrypts a password for saving.
pub fn protect(text: &str) -> Result<String, String> {
    let key = load_key(true)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let iv = random(12);
    let sealed = cipher.encrypt(&Nonce::try_from(&iv[..]).map_err(|_| "Bad nonce.".to_string())?, text.as_bytes()).map_err(|_| "Could not encrypt the password.".to_string())?;
    // aes-gcm appends the 16-byte tag; Node puts it before the ciphertext
    let (body, tag) = sealed.split_at(sealed.len() - 16);
    let mut raw = iv;
    raw.extend_from_slice(tag);
    raw.extend_from_slice(body);
    Ok(format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(raw)))
}

/// Decrypts a saved password.
pub fn unprotect(blob: &str) -> Result<String, String> {
    let Some(rest) = blob.strip_prefix(PREFIX) else {
        return Err("This password was encrypted by Windows on another PC.".into());
    };
    let raw = base64::engine::general_purpose::STANDARD.decode(rest).map_err(|_| "Damaged password.".to_string())?;
    if raw.len() < 28 {
        return Err("Damaged password.".into());
    }
    let key = load_key(false)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let mut sealed = raw[28..].to_vec();
    sealed.extend_from_slice(&raw[12..28]);
    let plain = cipher.decrypt(&Nonce::try_from(&raw[..12]).map_err(|_| "Bad nonce.".to_string())?, sealed.as_ref()).map_err(|_| "The password cannot be decrypted with this key.".to_string())?;
    String::from_utf8(plain).map_err(|_| "Damaged password.".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        // NEXIMUS_KEY_FILE is process-wide: hold the lock the other tests changing it (or NEXIMUS_DATA) hold
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-key-{}", std::process::id()));
        std::env::set_var("NEXIMUS_KEY_FILE", dir.join("secret.key"));
        let sealed = super::protect("pässword").unwrap();
        assert!(sealed.starts_with("nx1:"));
        assert_eq!(super::unprotect(&sealed).unwrap(), "pässword");
        let _ = crate::os::fs::remove_dir_all(dir);
    }
}
