//! A minimal ZIP writer (deflate with flate2, CRC-32 with crc32fast; Unix modes so scripts stay executable), and a
//! passphrase for a whole file in the format of `openssl enc -aes-256-cbc -pbkdf2 -iter N -md sha256`
//! ("Salted__", 8-byte salt, PBKDF2-HMAC-SHA256 → key and IV), so it opens anywhere with one openssl command.
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::io::Write;

pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
    /// Unix mode (0o644, 0o755)
    pub mode: u32,
}

impl Entry {
    pub fn new(name: &str, data: impl Into<Vec<u8>>, mode: u32) -> Entry {
        Entry { name: name.to_string(), data: data.into(), mode }
    }
}

/// DOS date and time of a Unix time (local time is not needed: UTC is fine for a package).
fn dos_time(unix: i64) -> (u16, u16) {
    let days = unix.div_euclid(86400);
    let secs = unix.rem_euclid(86400);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let year = (y - 1980).clamp(0, 127) as u16;
    let date = (year << 9) | ((m as u16) << 5) | d as u16;
    let time = (((secs / 3600) as u16) << 11) | (((secs % 3600 / 60) as u16) << 5) | ((secs % 60 / 2) as u16);
    (time, date)
}

/// The archive.
pub fn write(entries: &[Entry], unix_time: i64) -> Vec<u8> {
    let (time, date) = dos_time(unix_time);
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for e in entries {
        let crc = crc32fast::hash(&e.data);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        let _ = enc.write_all(&e.data);
        let deflated = enc.finish().unwrap_or_default();
        let (method, body): (u16, &[u8]) = if deflated.len() < e.data.len() { (8, &deflated) } else { (0, &e.data) };
        let offset = out.len() as u32;
        let name = e.name.as_bytes();
        // local file header
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // flags: UTF-8 names
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&time.to_le_bytes());
        out.extend_from_slice(&date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(body);
        // central directory entry
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes()); // made by Unix, 2.0
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&time.to_le_bytes());
        central.extend_from_slice(&date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(body.len() as u32).to_le_bytes());
        central.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        central.extend_from_slice(&((0o100000 | (e.mode & 0o7777)) << 16).to_le_bytes()); // external: Unix mode
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// The names in an archive written by `write` (for tests and for the README list).
pub fn names(zip: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 30 <= zip.len() && zip[i..i + 4] == 0x04034b50u32.to_le_bytes() {
        let csize = u32::from_le_bytes(zip[i + 18..i + 22].try_into().unwrap_or([0; 4])) as usize;
        let nlen = u16::from_le_bytes([zip[i + 26], zip[i + 27]]) as usize;
        let xlen = u16::from_le_bytes([zip[i + 28], zip[i + 29]]) as usize;
        out.push(String::from_utf8_lossy(&zip[i + 30..i + 30 + nlen]).into_owned());
        i += 30 + nlen + xlen + csize;
    }
    out
}

pub const ITERATIONS: usize = 200_000;

/// The command that opens a protected file.
pub fn decrypt_command(enc_name: &str, out_name: &str) -> String {
    format!("openssl enc -d -aes-256-cbc -pbkdf2 -iter {ITERATIONS} -md sha256 -in {enc_name} -out {out_name}")
}

/// Encrypts `data` with a passphrase, as `openssl enc -aes-256-cbc -pbkdf2 -iter 200000 -md sha256 -salt`.
pub fn encrypt(data: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    let salt = super::random(8);
    let mut km = [0u8; 48];
    openssl::pkcs5::pbkdf2_hmac(passphrase.as_bytes(), &salt, ITERATIONS, openssl::hash::MessageDigest::sha256(), &mut km).map_err(|e| e.to_string())?;
    let body = openssl::symm::encrypt(openssl::symm::Cipher::aes_256_cbc(), &km[..32], Some(&km[32..]), data).map_err(|e| e.to_string())?;
    let mut out = b"Salted__".to_vec();
    out.extend_from_slice(&salt);
    out.extend(body);
    Ok(out)
}

pub fn decrypt(data: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    if data.len() < 16 || &data[..8] != b"Salted__" {
        return Err("Not an openssl enc file.".into());
    }
    let mut km = [0u8; 48];
    openssl::pkcs5::pbkdf2_hmac(passphrase.as_bytes(), &data[8..16], ITERATIONS, openssl::hash::MessageDigest::sha256(), &mut km).map_err(|e| e.to_string())?;
    openssl::symm::decrypt(openssl::symm::Cipher::aes_256_cbc(), &km[..32], Some(&km[32..]), &data[16..]).map_err(|_| "Wrong passphrase or damaged file.".to_string())
}
