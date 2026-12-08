//! The byte streams of a backup: compression (gzip with flate2, zstd through the `zstd` program as a pipe),
//! encryption (crypt.rs), the file with its SHA-256, a small tar writer and reader, and the reader that undoes
//! all of it by looking at the first bytes.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::crypt;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use crate::os::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// A layer of the output: written into, then finished (which finishes the layers below it).
pub trait Out: Write + Send {
    fn finish(&mut self) -> io::Result<()>;
}

/// What a finished file was: its size and its SHA-256 (hex).
#[derive(Debug, Clone, Default)]
pub struct Written {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// The file at the bottom of the chain: counts and hashes what it writes.
pub struct FileOut {
    w: Option<BufWriter<crate::os::fs::File>>,
    hash: Sha256,
    size: u64,
    path: PathBuf,
    result: Arc<Mutex<Option<Written>>>,
}

impl FileOut {
    pub fn create(path: &Path) -> io::Result<(FileOut, Arc<Mutex<Option<Written>>>)> {
        let f = crate::os::fs::File::create(path)?;
        let result = Arc::new(Mutex::new(None));
        Ok((FileOut { w: Some(BufWriter::with_capacity(256 * 1024, f)), hash: Sha256::new(), size: 0, path: path.to_path_buf(), result: result.clone() }, result))
    }
}

impl Write for FileOut {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let w = self.w.as_mut().ok_or_else(|| io::Error::other("the file is closed"))?;
        let n = w.write(data)?;
        self.hash.update(&data[..n]);
        self.size += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.as_mut().map(|w| w.flush()).unwrap_or(Ok(()))
    }
}

impl Out for FileOut {
    fn finish(&mut self) -> io::Result<()> {
        if let Some(w) = self.w.take() {
            let f = w.into_inner().map_err(|e| e.into_error())?;
            f.sync_all()?;
            let sha = hex(&std::mem::take(&mut self.hash).finalize());
            *self.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Written { path: self.path.clone(), size: self.size, sha256: sha });
        }
        Ok(())
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

struct Gz(Option<GzEncoder<Box<dyn Out>>>);

impl Write for Gz {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.as_mut().ok_or_else(|| io::Error::other("finished"))?.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().map(|w| w.flush()).unwrap_or(Ok(()))
    }
}

impl Out for Gz {
    fn finish(&mut self) -> io::Result<()> {
        match self.0.take() {
            Some(g) => g.finish()?.finish(),
            None => Ok(()),
        }
    }
}

struct Enc(Option<crypt::Encryptor<Box<dyn Out>>>);

impl Write for Enc {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.as_mut().ok_or_else(|| io::Error::other("finished"))?.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().map(|w| w.flush()).unwrap_or(Ok(()))
    }
}

impl Out for Enc {
    fn finish(&mut self) -> io::Result<()> {
        match self.0.take() {
            Some(e) => e.finish()?.finish(),
            None => Ok(()),
        }
    }
}

pub const ZSTD: &str = "/usr/bin/zstd";

/// The zstd program, when installed (PATH first, then /usr/bin).
pub fn zstd_program() -> Option<String> {
    super::find_local("zstd").or_else(|| Path::new(ZSTD).nx_is_file().then(|| ZSTD.to_string()))
}

/// zstd compresses through a pipe: what is written goes to its stdin, a thread copies its stdout below.
struct Zstd {
    child: Child,
    stdin: Option<ChildStdin>,
    pump: Option<JoinHandle<io::Result<Box<dyn Out>>>>,
}

impl Zstd {
    fn new(mut inner: Box<dyn Out>) -> io::Result<Zstd> {
        let exe = zstd_program().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "zstd is not installed"))?;
        let mut child = Command::new(exe).args(["-q", "-c", "-3", "-T0"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut stdout = child.stdout.take().ok_or_else(|| io::Error::other("no pipe"))?;
        let stdin = child.stdin.take();
        let pump = std::thread::spawn(move || -> io::Result<Box<dyn Out>> {
            io::copy(&mut stdout, &mut inner)?;
            Ok(inner)
        });
        Ok(Zstd { child, stdin, pump: Some(pump) })
    }
}

impl Write for Zstd {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.stdin.as_mut().ok_or_else(|| io::Error::other("finished"))?.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stdin.as_mut().map(|w| w.flush()).unwrap_or(Ok(()))
    }
}

impl Out for Zstd {
    fn finish(&mut self) -> io::Result<()> {
        drop(self.stdin.take());
        let Some(p) = self.pump.take() else { return Ok(()) };
        let inner = p.join().map_err(|_| io::Error::other("the zstd pipe failed"))?;
        let status = self.child.wait()?;
        if !status.success() {
            return Err(io::Error::other(format!("zstd ended with exit code {}", status.code().unwrap_or(-1))));
        }
        inner?.finish()
    }
}

impl Drop for Zstd {
    fn drop(&mut self) {
        if self.pump.is_some() {
            drop(self.stdin.take());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// none | gzip | zstd
pub fn ext_of(compression: &str) -> &'static str {
    match compression {
        "gzip" => ".gz",
        "zstd" => ".zst",
        _ => "",
    }
}

/// The chain for a new file: compression, then encryption (when there is a passphrase), then the file.
/// Returns the top of the chain and where the file's size and hash appear once it is finished.
pub fn create(path: &Path, compression: &str, passphrase: &str) -> io::Result<(Box<dyn Out>, Arc<Mutex<Option<Written>>>)> {
    let (file, result) = FileOut::create(path)?;
    let mut out: Box<dyn Out> = Box::new(file);
    if !passphrase.is_empty() {
        out = Box::new(Enc(Some(crypt::Encryptor::new(out, passphrase)?)));
    }
    out = match compression {
        "gzip" => Box::new(Gz(Some(GzEncoder::new(out, flate2::Compression::new(6))))),
        "zstd" => Box::new(Zstd::new(out)?),
        _ => out,
    };
    Ok((out, result))
}

/// Takes what `create` hands back once it was finished.
pub fn written(r: &Arc<Mutex<Option<Written>>>) -> Written {
    r.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

// ---------- reading ----------

pub type In = Box<dyn Read + Send>;

/// Counts the bytes read from below (progress by bytes of the file).
pub struct Counting<R: Read> {
    pub inner: R,
    pub count: Arc<std::sync::atomic::AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(n)
    }
}

/// What the layers of a file are, from its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Layers {
    pub encrypted: bool,
    /// none | gzip | zstd (under the encryption)
    pub compression: &'static str,
}

fn sniff(mut r: In) -> io::Result<(Vec<u8>, In)> {
    let mut head = vec![0u8; 16];
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..])? {
            0 => break,
            n => got += n,
        }
    }
    head.truncate(got);
    let again: In = Box::new(io::Cursor::new(head.clone()).chain(r));
    Ok((head, again))
}

fn compression_of(head: &[u8]) -> &'static str {
    if head.starts_with(&[0x1f, 0x8b]) {
        "gzip"
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        "zstd"
    } else {
        "none"
    }
}

/// Undoes the encryption and the compression of a stream (whatever its layers are).
pub fn open_stream(r: In, passphrase: &str) -> io::Result<(In, Layers)> {
    let (head, r) = sniff(r)?;
    let mut layers = Layers { encrypted: crypt::is_encrypted(&head), compression: "none" };
    let r: In = if layers.encrypted { Box::new(crypt::Decryptor::new(r, passphrase)?) } else { r };
    let (head, r) = sniff(r)?;
    layers.compression = compression_of(&head);
    let r: In = match layers.compression {
        "gzip" => Box::new(MultiGzDecoder::new(r)),
        "zstd" => Box::new(ZstdIn::new(r)?),
        _ => r,
    };
    Ok((r, layers))
}

/// The layers of a file, without a passphrase.
pub fn layers_of(path: &Path) -> io::Result<Layers> {
    let mut head = vec![0u8; 16];
    let n = crate::os::fs::File::open(path)?.read(&mut head)?;
    head.truncate(n);
    if crypt::is_encrypted(&head) {
        return Ok(Layers { encrypted: true, compression: "none" });
    }
    Ok(Layers { encrypted: false, compression: compression_of(&head) })
}

/// Opens a file for reading through its layers; `count` grows with the bytes read from the file.
pub fn open_file(path: &Path, passphrase: &str, count: Arc<std::sync::atomic::AtomicU64>) -> io::Result<(In, Layers)> {
    let f = crate::os::fs::File::open(path)?;
    open_stream(Box::new(Counting { inner: BufReader::with_capacity(256 * 1024, f), count }), passphrase)
}

/// zstd decompresses through a pipe: a thread feeds its stdin, we read its stdout.
struct ZstdIn {
    child: Child,
    stdout: crate::os::process::ChildStdout,
    feeder: Option<JoinHandle<()>>,
    failed: Arc<Mutex<Option<io::Error>>>,
}

impl ZstdIn {
    fn new(mut upstream: In) -> io::Result<ZstdIn> {
        let exe = zstd_program().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The backup is compressed with zstd, which is not installed."))?;
        let mut child = Command::new(exe).args(["-d", "-q", "-c"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(|| io::Error::other("no pipe"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("no pipe"))?;
        let failed = Arc::new(Mutex::new(None));
        let f2 = failed.clone();
        let feeder = std::thread::spawn(move || {
            if let Err(e) = io::copy(&mut upstream, &mut stdin) {
                if e.kind() != io::ErrorKind::BrokenPipe {
                    *f2.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                }
            }
        });
        Ok(ZstdIn { child, stdout, feeder: Some(feeder), failed })
    }
}

impl Read for ZstdIn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stdout.read(buf)?;
        if n == 0 && !buf.is_empty() {
            if let Some(f) = self.feeder.take() {
                let _ = f.join();
            }
            if let Some(e) = self.failed.lock().unwrap_or_else(|e| e.into_inner()).take() {
                return Err(e);
            }
            let status = self.child.wait()?;
            if !status.success() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "zstd could not decompress the backup (damaged or cut off)."));
            }
        }
        Ok(n)
    }
}

impl Drop for ZstdIn {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------- checksums ----------

/// SHA-256 of a file (hex).
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = BufReader::with_capacity(256 * 1024, crate::os::fs::File::open(path)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub fn checksum_path(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sha256", file.display()))
}

/// Writes `<file>.sha256` in the format of sha256sum ("<hex>  <name>").
pub fn write_checksum(file: &Path, sha: &str) -> io::Result<PathBuf> {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let p = checksum_path(file);
    crate::os::fs::write(&p, format!("{sha}  {name}\n"))?;
    Ok(p)
}

/// The hash a sha256sum line gives for `name` (or the first line's when there is one line).
pub fn parse_checksum(text: &str, name: &str) -> Option<String> {
    let lines: Vec<(&str, &str)> = text.lines().filter_map(|l| {
        let l = l.trim();
        let (h, rest) = l.split_once(char::is_whitespace)?;
        Some((h, rest.trim_start().trim_start_matches('*')))
    }).filter(|(h, _)| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).collect();
    lines.iter().find(|(_, n)| *n == name).or(if lines.len() == 1 { lines.first() } else { None }).map(|(h, _)| h.to_ascii_lowercase())
}

/// Checks a file against `<file>.sha256`: None when there is no checksum file, else whether it matches.
pub fn verify(file: &Path) -> io::Result<Option<bool>> {
    let p = checksum_path(file);
    let Ok(text) = crate::os::fs::read_to_string(&p) else { return Ok(None) };
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(want) = parse_checksum(&text, &name) else { return Ok(Some(false)) };
    Ok(Some(sha256_file(file)? == want))
}

/// Checks a folder backup against its SHA256SUMS: None when there is none.
pub fn verify_folder(dir: &Path) -> io::Result<Option<(bool, Vec<String>)>> {
    let Ok(text) = crate::os::fs::read_to_string(dir.join(SUMS)) else { return Ok(None) };
    let mut bad = Vec::new();
    let mut seen = 0;
    for l in text.lines() {
        let Some((h, name)) = l.trim().split_once(char::is_whitespace) else { continue };
        let name = name.trim_start().trim_start_matches('*');
        if name.contains('/') || name.contains("..") {
            bad.push(name.to_string());
            continue;
        }
        seen += 1;
        match sha256_file(&dir.join(name)) {
            Ok(got) if got.eq_ignore_ascii_case(h) => {}
            _ => bad.push(name.to_string()),
        }
    }
    Ok(Some((bad.is_empty() && seen > 0, bad)))
}

pub const SUMS: &str = "SHA256SUMS";

// ---------- tar (ustar), copied in spirit from src/containers/tar.rs ----------

pub const BLOCK: usize = 512;

fn octal(h: &mut [u8], value: u64, start: usize, len: usize) {
    let text = format!("{:0width$o}\0", value, width = len - 1);
    let bytes = text.as_bytes();
    let n = bytes.len().min(len);
    h[start..start + n].copy_from_slice(&bytes[bytes.len() - n..]);
}

/// The 512-byte header of a regular file (names up to 100 bytes).
pub fn tar_header(name: &str, size: u64, mtime: u64) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK];
    let n = name.as_bytes();
    let k = n.len().min(100);
    b[..k].copy_from_slice(&n[..k]);
    octal(&mut b, 0o644, 100, 8);
    octal(&mut b, 0, 108, 8);
    octal(&mut b, 0, 116, 8);
    if size < 1 << 33 {
        octal(&mut b, size, 124, 12);
    } else {
        // 8 GiB or more does not fit eleven octal digits (the top digit was lost, and a part of exactly 8 GiB read
        // back as empty): the size as a binary number, the way GNU tar writes it
        b[124] = 0x80;
        b[128..136].copy_from_slice(&size.to_be_bytes());
    }
    octal(&mut b, mtime, 136, 12);
    b[156] = b'0';
    b[257..263].copy_from_slice(b"ustar\0");
    b[263..265].copy_from_slice(b"00");
    for x in &mut b[148..156] {
        *x = b' ';
    }
    let sum: u32 = b.iter().map(|x| *x as u32).sum();
    let text = format!("{sum:06o}\0 ");
    b[148..156].copy_from_slice(text.as_bytes());
    b
}

/// Appends a file to a tar stream.
pub fn tar_append(out: &mut dyn Write, name: &str, file: &Path) -> io::Result<u64> {
    let meta = crate::os::fs::metadata(file)?;
    let size = meta.len();
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    out.write_all(&tar_header(name, size, mtime))?;
    let mut f = crate::os::fs::File::open(file)?;
    let copied = io::copy(&mut f, out)?;
    if copied != size {
        return Err(io::Error::other("the file changed while it was archived"));
    }
    out.write_all(&vec![0u8; (BLOCK - (size as usize % BLOCK)) % BLOCK])?;
    Ok(size)
}

pub fn tar_end(out: &mut dyn Write) -> io::Result<()> {
    out.write_all(&[0u8; 2 * BLOCK])
}

fn read_octal(b: &[u8]) -> u64 {
    // a size of 8 GiB or more: a binary number (the first bit set), see tar_header
    if b.first().is_some_and(|c| c & 0x80 != 0) && b.len() >= 8 {
        let mut n = [0u8; 8];
        n.copy_from_slice(&b[b.len() - 8..]);
        return u64::from_be_bytes(n);
    }
    let s: String = b.iter().take_while(|c| **c != 0 && **c != b' ').map(|c| *c as char).collect();
    u64::from_str_radix(s.trim(), 8).unwrap_or(0)
}

fn fill(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..])? {
            0 => return if got == 0 { Ok(false) } else { Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the archive is cut off")) },
            n => got += n,
        }
    }
    Ok(true)
}

/// Calls `f` with the name and the content of every regular file of a tar stream, in order.
pub fn tar_each(r: &mut dyn Read, f: &mut dyn FnMut(&str, &mut dyn Read) -> super::Res<()>) -> super::Res<()> {
    let io = |e: io::Error| super::SqlError::bad(format!("Cannot read the archive: {e}"));
    let mut h = vec![0u8; BLOCK];
    loop {
        if !fill(r, &mut h).map_err(io)? || h.iter().all(|b| *b == 0) {
            return Ok(());
        }
        let name: String = String::from_utf8_lossy(&h[..100]).trim_end_matches('\0').to_string();
        let prefix: String = String::from_utf8_lossy(&h[345..500]).trim_end_matches('\0').to_string();
        let name = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let size = read_octal(&h[124..136]);
        let kind = h[156];
        let mut body = r.take(size);
        if kind == b'0' || kind == 0 {
            f(&name, &mut body)?;
        }
        // whatever f left unread, and the padding
        io::copy(&mut body, &mut io::sink()).map_err(io)?;
        let pad = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
        io::copy(&mut r.take(pad), &mut io::sink()).map_err(io)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_backup_tar_size_of_8_gib_and_more() {
        for size in [0u64, 511, (1 << 33) - 1, 1 << 33, (1 << 33) + 5, 1 << 40] {
            let h = tar_header("t.sql", size, 0);
            assert_eq!(read_octal(&h[124..136]), size, "{size}");
        }
    }

    /// A folder of its own per test: tests run in parallel and clean up after themselves.
    fn dir_for(test: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-sql-stream-{}-{test}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&d);
        d
    }

    fn round(compression: &str, pass: &str) {
        let d = dir_for("layers");
        let p = d.join(format!("t-{compression}-{}.sql", pass.len()));
        let text: String = (0..20000).map(|i| format!("INSERT INTO t VALUES ({i}, 'row {i}');\n")).collect();
        let (mut out, res) = create(&p, compression, pass).unwrap();
        out.write_all(text.as_bytes()).unwrap();
        out.finish().unwrap();
        let w = written(&res);
        assert_eq!(w.size, crate::os::fs::metadata(&p).unwrap().len());
        assert_eq!(w.sha256, sha256_file(&p).unwrap());
        write_checksum(&p, &w.sha256).unwrap();
        assert_eq!(verify(&p).unwrap(), Some(true));
        let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (mut r, layers) = open_file(&p, pass, count.clone()).unwrap();
        assert_eq!(layers.encrypted, !pass.is_empty());
        assert_eq!(layers.compression, compression);
        let mut back = String::new();
        r.read_to_string(&mut back).unwrap();
        assert_eq!(back, text);
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), w.size);
        let _ = crate::os::fs::remove_file(&p);
        let _ = crate::os::fs::remove_file(checksum_path(&p));
    }

    #[test]
    fn sql_backup_stream_layers_round_trip() {
        round("none", "");
        round("gzip", "");
        round("gzip", "secret");
        if zstd_program().is_some() {
            round("zstd", "");
            round("zstd", "secret");
        }
        let _ = crate::os::fs::remove_dir_all(dir_for("layers"));
    }

    #[test]
    fn sql_backup_checksum_lines() {
        let h = "a".repeat(64);
        assert_eq!(parse_checksum(&format!("{h}  shop.sql.gz\n"), "shop.sql.gz"), Some(h.clone()));
        assert_eq!(parse_checksum(&format!("{h} *other\n"), "shop.sql.gz"), Some(h.clone()));
        assert_eq!(parse_checksum("nonsense", "x"), None);
    }

    #[test]
    fn sql_backup_tar_round_trip() {
        let d = dir_for("tar");
        let a = d.join("a.sql");
        crate::os::fs::write(&a, "CREATE TABLE a (x int);\n").unwrap();
        let b = d.join("b.sql");
        crate::os::fs::write(&b, vec![b'x'; 1000]).unwrap();
        let mut tar = Vec::new();
        tar_append(&mut tar, "000-schema.sql", &a).unwrap();
        tar_append(&mut tar, "001-b.sql", &b).unwrap();
        tar_end(&mut tar).unwrap();
        assert_eq!(tar.len() % BLOCK, 0);
        let mut seen = Vec::new();
        tar_each(&mut &tar[..], &mut |name, r| {
            let mut s = Vec::new();
            r.read_to_end(&mut s).unwrap();
            seen.push((name.to_string(), s.len()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, vec![("000-schema.sql".to_string(), 24), ("001-b.sql".to_string(), 1000)]);
        let _ = crate::os::fs::remove_file(a);
        let _ = crate::os::fs::remove_file(b);
        let _ = crate::os::fs::remove_dir(d);
    }
}
