//! Backups encrypted with a passphrase: AES-256-GCM with a key from PBKDF2-HMAC-SHA256 (written here on top of
//! hmac + sha2, no KDF crate), in chunks so that files of any size stream in both directions.
//!
//! File layout (all numbers big-endian):
//!   magic "NXBKENC" | version 1 (u8) | iterations (u32) | salt (16 bytes) | base nonce (12 bytes)
//!   then chunks: flag (u8: 0 = more follow, 1 = the last) | length of the sealed chunk (u32, ciphertext + 16-byte tag)
//!                | sealed chunk (at most 64 KiB of plain text)
//! The nonce of chunk n is the base nonce with n XORed into its last 8 bytes; the additional data of a chunk is the
//! header, its flag and n, so chunks cannot be reordered, cut off at a chunk border (the last flag is missing), or
//! moved between files without the tag failing.
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::Aes256Gcm;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::io::{self, Read, Write};

pub const MAGIC: &[u8; 7] = b"NXBKENC";
const VERSION: u8 = 1;
const HEADER: usize = 7 + 1 + 4 + 16 + 12;
pub const CHUNK: usize = 64 * 1024;
/// OWASP's 2023 advice for PBKDF2-HMAC-SHA256
pub const ITERATIONS: u32 = 600_000;
const TAG: usize = 16;

/// PBKDF2 (RFC 8018) with HMAC-SHA256 as its pseudo-random function.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    // the keyed HMAC state is computed once and cloned for every round
    let prf = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(password).expect("HMAC takes keys of any size");
    for (i, block) in out.chunks_mut(32).enumerate() {
        let mut m = prf.clone();
        m.update(salt);
        m.update(&(i as u32 + 1).to_be_bytes());
        let mut u: [u8; 32] = m.finalize().into_bytes().into();
        let mut t = u;
        for _ in 1..iterations.max(1) {
            let mut m = prf.clone();
            m.update(&u);
            u = m.finalize().into_bytes().into();
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        block.copy_from_slice(&t[..block.len()]);
    }
}

pub fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b
}

fn bad(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.to_string())
}

fn nonce(base: &[u8; 12], counter: u64) -> [u8; 12] {
    let mut n = *base;
    for (i, b) in counter.to_be_bytes().iter().enumerate() {
        n[4 + i] ^= b;
    }
    n
}

fn aad(header: &[u8], last: bool, counter: u64) -> Vec<u8> {
    let mut a = header.to_vec();
    a.push(last as u8);
    a.extend_from_slice(&counter.to_be_bytes());
    a
}

fn cipher(passphrase: &str, salt: &[u8], iterations: u32) -> Aes256Gcm {
    let mut key = [0u8; 32];
    pbkdf2_sha256(passphrase.as_bytes(), salt, iterations, &mut key);
    Aes256Gcm::new_from_slice(&key).expect("32-byte key")
}

fn seal(c: &Aes256Gcm, header: &[u8], base: &[u8; 12], counter: u64, last: bool, plain: &[u8]) -> io::Result<Vec<u8>> {
    let n = nonce(base, counter);
    let a = aad(header, last, counter);
    #[allow(deprecated)]
    let nonce = aes_gcm::Nonce::from_slice(&n);
    c.encrypt(nonce, Payload { msg: plain, aad: &a }).map_err(|_| bad("encryption failed"))
}

/// Encrypts what is written into `inner`. `finish` writes the last chunk; without it the file is incomplete (and
/// is refused when read).
pub struct Encryptor<W: Write> {
    inner: Option<W>,
    cipher: Aes256Gcm,
    header: Vec<u8>,
    base: [u8; 12],
    counter: u64,
    buf: Vec<u8>,
}

impl<W: Write> Encryptor<W> {
    pub fn new(inner: W, passphrase: &str) -> io::Result<Encryptor<W>> {
        Encryptor::with_iterations(inner, passphrase, ITERATIONS)
    }

    pub fn with_iterations(mut inner: W, passphrase: &str, iterations: u32) -> io::Result<Encryptor<W>> {
        if passphrase.is_empty() {
            return Err(bad("The passphrase is empty."));
        }
        let salt = random(16);
        let base: [u8; 12] = random(12).try_into().unwrap_or([0u8; 12]);
        let mut header = Vec::with_capacity(HEADER);
        header.extend_from_slice(MAGIC);
        header.push(VERSION);
        header.extend_from_slice(&iterations.to_be_bytes());
        header.extend_from_slice(&salt);
        header.extend_from_slice(&base);
        inner.write_all(&header)?;
        Ok(Encryptor { inner: Some(inner), cipher: cipher(passphrase, &salt, iterations), header, base, counter: 0, buf: Vec::with_capacity(CHUNK) })
    }

    fn emit(&mut self, last: bool) -> io::Result<()> {
        let sealed = seal(&self.cipher, &self.header, &self.base, self.counter, last, &self.buf)?;
        let w = self.inner.as_mut().ok_or_else(|| bad("already finished"))?;
        w.write_all(&[last as u8])?;
        w.write_all(&(sealed.len() as u32).to_be_bytes())?;
        w.write_all(&sealed)?;
        self.counter += 1;
        self.buf.clear();
        Ok(())
    }

    /// Writes the last chunk and hands back the inner writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.emit(true)?;
        let mut w = self.inner.take().ok_or_else(|| bad("already finished"))?;
        w.flush()?;
        Ok(w)
    }
}

impl<W: Write> Write for Encryptor<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // a full buffer waits until more comes: only `finish` knows which chunk is the last
        if self.buf.len() == CHUNK && !data.is_empty() {
            self.emit(false)?;
        }
        let n = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.as_mut().map(|w| w.flush()).unwrap_or(Ok(()))
    }
}

/// Decrypts a file written by `Encryptor`. A wrong passphrase, a damaged or a cut-off file are read errors.
pub struct Decryptor<R: Read> {
    inner: R,
    cipher: Aes256Gcm,
    header: Vec<u8>,
    base: [u8; 12],
    counter: u64,
    plain: Vec<u8>,
    at: usize,
    done: bool,
}

/// The file starts with the magic of an encrypted backup.
pub fn is_encrypted(head: &[u8]) -> bool {
    head.len() >= MAGIC.len() && &head[..MAGIC.len()] == MAGIC
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

impl<R: Read> Decryptor<R> {
    pub fn new(mut inner: R, passphrase: &str) -> io::Result<Decryptor<R>> {
        let mut header = vec![0u8; HEADER];
        if read_full(&mut inner, &mut header)? < HEADER || !is_encrypted(&header) {
            return Err(bad("This is not an encrypted Neximus backup."));
        }
        if header[7] != VERSION {
            return Err(bad(&format!("The backup was encrypted by a newer Neximus (format {}).", header[7])));
        }
        let iterations = u32::from_be_bytes(header[8..12].try_into().unwrap_or([0; 4]));
        if !(1000..=50_000_000).contains(&iterations) {
            return Err(bad("The header of the encrypted backup is damaged."));
        }
        if passphrase.is_empty() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The backup is encrypted: type its passphrase."));
        }
        let salt = header[12..28].to_vec();
        let base: [u8; 12] = header[28..40].try_into().unwrap_or([0u8; 12]);
        Ok(Decryptor { inner, cipher: cipher(passphrase, &salt, iterations), header, base, counter: 0, plain: Vec::new(), at: 0, done: false })
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        let mut head = [0u8; 5];
        let got = read_full(&mut self.inner, &mut head)?;
        if got == 0 {
            return Err(bad("The encrypted backup is cut off (its last part is missing)."));
        }
        if got < 5 || head[0] > 1 {
            return Err(bad("The encrypted backup is damaged or cut off."));
        }
        let last = head[0] == 1;
        let len = u32::from_be_bytes(head[1..5].try_into().unwrap_or([0; 4])) as usize;
        if !(TAG..=CHUNK + TAG).contains(&len) {
            return Err(bad("The encrypted backup is damaged."));
        }
        let mut sealed = vec![0u8; len];
        if read_full(&mut self.inner, &mut sealed)? < len {
            return Err(bad("The encrypted backup is cut off."));
        }
        let n = nonce(&self.base, self.counter);
        let a = aad(&self.header, last, self.counter);
        #[allow(deprecated)]
        let nonce = aes_gcm::Nonce::from_slice(&n);
        self.plain = self.cipher.decrypt(nonce, Payload { msg: &sealed, aad: &a }).map_err(|_| {
            if self.counter == 0 {
                io::Error::new(io::ErrorKind::PermissionDenied, "Wrong passphrase (or the backup is damaged).")
            } else {
                bad("The encrypted backup is damaged.")
            }
        })?;
        self.at = 0;
        self.counter += 1;
        if last {
            self.done = true;
            let mut extra = [0u8; 1];
            if read_full(&mut self.inner, &mut extra)? > 0 {
                return Err(bad("The encrypted backup has data after its end."));
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for Decryptor<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.plain.len() {
            if self.done {
                return Ok(0);
            }
            self.next_chunk()?;
        }
        let n = out.len().min(self.plain.len() - self.at);
        out[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hexs(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sql_backup_pbkdf2_rfc7914_vectors() {
        // RFC 7914 section 11
        let mut out = [0u8; 64];
        pbkdf2_sha256(b"passwd", b"salt", 1, &mut out);
        assert_eq!(hexs(&out), "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783");
        pbkdf2_sha256(b"Password", b"NaCl", 80000, &mut out);
        assert_eq!(hexs(&out), "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56a1d425a1225833549adb841b51c9b3176a272bdebba1d078478f62b397f33c8d");
        let mut short = [0u8; 32];
        pbkdf2_sha256(b"password", b"salt", 4096, &mut short);
        assert_eq!(hexs(&short), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
    }

    fn encrypt(data: &[u8], pass: &str) -> Vec<u8> {
        let mut e = Encryptor::with_iterations(Vec::new(), pass, 1000).unwrap();
        // odd write sizes cross the chunk borders
        for piece in data.chunks(7777) {
            e.write_all(piece).unwrap();
        }
        e.finish().unwrap()
    }

    fn decrypt(data: &[u8], pass: &str) -> io::Result<Vec<u8>> {
        let mut d = Decryptor::new(data, pass)?;
        let mut out = Vec::new();
        d.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn sql_backup_encryption_round_trip() {
        for size in [0usize, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17] {
            let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            let sealed = encrypt(&data, "correct horse");
            assert!(is_encrypted(&sealed));
            assert_eq!(decrypt(&sealed, "correct horse").unwrap(), data, "size {size}");
        }
    }

    #[test]
    fn sql_backup_encryption_wrong_passphrase_and_damage() {
        let data = vec![7u8; 2 * CHUNK + 5];
        let sealed = encrypt(&data, "right");
        let e = decrypt(&sealed, "wrong").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        // cut off at a chunk border: the last chunk is missing
        let first_chunk_end = HEADER + 5 + CHUNK + TAG;
        assert!(decrypt(&sealed[..first_chunk_end], "right").is_err());
        // cut off anywhere else
        assert!(decrypt(&sealed[..sealed.len() - 3], "right").is_err());
        // a flipped bit
        let mut bent = sealed.clone();
        bent[HEADER + 100] ^= 1;
        assert!(decrypt(&bent, "right").is_err());
        // trailing data
        let mut long = sealed.clone();
        long.push(0);
        assert!(decrypt(&long, "right").is_err());
        // two chunks swapped
        let a = &sealed[HEADER..first_chunk_end];
        let b = &sealed[first_chunk_end..first_chunk_end + a.len()];
        let mut swapped = sealed[..HEADER].to_vec();
        swapped.extend_from_slice(b);
        swapped.extend_from_slice(a);
        swapped.extend_from_slice(&sealed[first_chunk_end + a.len()..]);
        assert!(decrypt(&swapped, "right").is_err());
    }
}
