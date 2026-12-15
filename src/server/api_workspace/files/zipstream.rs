//! A ZIP written as it goes, for a download that starts at once (a folder of the agent, the changed files of its
//! repository): each entry's sizes and CRC follow its data (a data descriptor), so nothing is read twice and nothing
//! is held in memory. Deflate (flate2) for what compresses, stored for what is compressed already (images, archives,
//! APKs...). ZIP64 where the classic fields are too small (a file of 4 GB and more, an archive past 4 GB, more than
//! 65535 entries), so any size works. Unix modes are kept, so scripts stay executable once unzipped.
use crate::os::posix::libc;
use std::io::{self, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

const LOCAL: u32 = 0x0403_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;
/// data descriptor + UTF-8 names
const FLAGS: u16 = 0x0808;
/// made by Unix (3), spec 4.5
const MADE_BY: u16 = (3 << 8) | 45;
/// An entry whose size may reach the 32-bit limit is written as ZIP64 from the start (its local header says so).
const BIG: u64 = 0xF000_0000;

/// Extensions of files that are compressed already: stored as they are (deflate would only cost time).
const PACKED: &[&str] = &[
    "zip", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "lz4", "br", "jar", "apk", "aab", "ipa", "war", "whl", "deb", "rpm", "dmg", "iso", "png", "jpg", "jpeg", "gif",
    "webp", "avif", "heic", "mp3", "mp4", "m4a", "m4v", "mov", "mkv", "webm", "ogg", "opus", "flac", "aac", "woff", "woff2", "pdf", "docx", "xlsx", "pptx", "odt", "ods",
];

/// Whether a file of this name is worth compressing.
pub fn compressible(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    !PACKED.contains(&ext.as_str())
}

struct Entry {
    name: Vec<u8>,
    method: u16,
    time: u16,
    date: u16,
    crc: u32,
    csize: u64,
    usize: u64,
    offset: u64,
    /// Unix mode (with the file type bits)
    mode: u32,
    dir: bool,
}

/// Counts what goes through, for the compressed size and the offsets.
struct Counting<'a, W: Write> {
    inner: &'a mut W,
    n: u64,
}

impl<W: Write> Write for Counting<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub struct ZipOut<W: Write> {
    out: W,
    offset: u64,
    entries: Vec<Entry>,
}

/// The server's offset from UTC at that moment, in seconds (ZIP's times are local times, as unzip shows them).
fn utc_offset(secs: i64) -> i64 {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i64
}

/// MS-DOS time and date (local time) of a moment; 1980-01-01 for anything earlier.
fn dos_time(t: SystemTime) -> (u16, u16) {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    dos_fields(secs + utc_offset(secs))
}

/// The MS-DOS time and date fields of a time given as seconds since 1970 (already in the wanted zone).
fn dos_fields(secs: i64) -> (u16, u16) {
    let secs = secs.max(315_532_800);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = (yoe + era * 400 + if m <= 2 { 1 } else { 0 }).clamp(1980, 2107);
    let time = ((rem / 3600) << 11) | (((rem % 3600) / 60) << 5) | ((rem % 60) / 2);
    let date = ((y - 1980) << 9) | (m << 5) | d;
    (time as u16, date as u16)
}

impl<W: Write> ZipOut<W> {
    pub fn new(out: W) -> ZipOut<W> {
        ZipOut { out, offset: 0, entries: Vec::new() }
    }

    fn emit(&mut self, b: &[u8]) -> io::Result<()> {
        self.out.write_all(b)?;
        self.offset += b.len() as u64;
        Ok(())
    }

    fn local_header(&mut self, name: &[u8], method: u16, time: u16, date: u16, zip64: bool, descriptor: bool) -> io::Result<()> {
        let mut h = Vec::with_capacity(30 + name.len() + 20);
        h.extend_from_slice(&LOCAL.to_le_bytes());
        h.extend_from_slice(&(if zip64 { 45u16 } else { 20u16 }).to_le_bytes());
        h.extend_from_slice(&(if descriptor { FLAGS } else { 0x0800 }).to_le_bytes());
        h.extend_from_slice(&method.to_le_bytes());
        h.extend_from_slice(&time.to_le_bytes());
        h.extend_from_slice(&date.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // crc: in the descriptor
        let size = if zip64 { u32::MAX } else { 0 };
        h.extend_from_slice(&size.to_le_bytes());
        h.extend_from_slice(&size.to_le_bytes());
        h.extend_from_slice(&(name.len() as u16).to_le_bytes());
        h.extend_from_slice(&(if zip64 { 20u16 } else { 0u16 }).to_le_bytes());
        h.extend_from_slice(name);
        if zip64 {
            h.extend_from_slice(&1u16.to_le_bytes());
            h.extend_from_slice(&16u16.to_le_bytes());
            h.extend_from_slice(&0u64.to_le_bytes());
            h.extend_from_slice(&0u64.to_le_bytes());
        }
        self.emit(&h)
    }

    /// A folder (its name ends with '/'), so an empty one is kept too.
    pub fn add_dir(&mut self, name: &str, mode: u32, mtime: SystemTime) -> io::Result<()> {
        let mut name = name.trim_end_matches('/').as_bytes().to_vec();
        name.push(b'/');
        let (time, date) = dos_time(mtime);
        let offset = self.offset;
        self.local_header(&name, 0, time, date, false, false)?;
        self.entries.push(Entry { name, method: 0, time, date, crc: 0, csize: 0, usize: 0, offset, mode: 0o040000 | (mode & 0o7777), dir: true });
        Ok(())
    }

    /// A file from `src`; `size` (its size as listed) only decides whether it is written as ZIP64. Returns the bytes
    /// read. A file that grows past 4 GB while it is read, without having been announced so, fails the archive.
    pub fn add_file(&mut self, name: &str, mode: u32, mtime: SystemTime, size: u64, compress: bool, src: &mut impl Read) -> io::Result<u64> {
        let name = name.as_bytes().to_vec();
        let zip64 = size >= BIG;
        let method: u16 = if compress { 8 } else { 0 };
        let (time, date) = dos_time(mtime);
        let offset = self.offset;
        self.local_header(&name, method, time, date, zip64, true)?;
        let mut crc = crc32fast::Hasher::new();
        let mut usize = 0u64;
        let mut buf = vec![0u8; 256 * 1024];
        let csize = {
            let counting = Counting { inner: &mut self.out, n: 0 };
            if compress {
                let mut enc = flate2::write::DeflateEncoder::new(counting, flate2::Compression::new(5));
                loop {
                    let n = src.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    crc.update(&buf[..n]);
                    usize += n as u64;
                    enc.write_all(&buf[..n])?;
                }
                enc.finish()?.n
            } else {
                let mut w = counting;
                loop {
                    let n = src.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    crc.update(&buf[..n]);
                    usize += n as u64;
                    w.write_all(&buf[..n])?;
                }
                w.n
            }
        };
        self.offset += csize;
        if !zip64 && (usize >= u32::MAX as u64 || csize >= u32::MAX as u64) {
            return Err(io::Error::other(format!("{} grew past 4 GB while it was being zipped.", String::from_utf8_lossy(&name))));
        }
        let crc = crc.finalize();
        let mut d = Vec::with_capacity(24);
        d.extend_from_slice(&DESCRIPTOR.to_le_bytes());
        d.extend_from_slice(&crc.to_le_bytes());
        if zip64 {
            d.extend_from_slice(&csize.to_le_bytes());
            d.extend_from_slice(&usize.to_le_bytes());
        } else {
            d.extend_from_slice(&(csize as u32).to_le_bytes());
            d.extend_from_slice(&(usize as u32).to_le_bytes());
        }
        self.emit(&d)?;
        self.entries.push(Entry { name, method, time, date, crc, csize, usize, offset, mode: 0o100000 | (mode & 0o7777), dir: false });
        Ok(usize)
    }

    /// A small file made here (a note in the archive).
    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        self.add_file(name, 0o644, SystemTime::now(), data.len() as u64, true, &mut &data[..]).map(|_| ())
    }

    /// The central directory and the end records; returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        let start = self.offset;
        let entries = std::mem::take(&mut self.entries);
        for e in &entries {
            let big_u = e.usize >= u32::MAX as u64;
            let big_c = e.csize >= u32::MAX as u64;
            let big_o = e.offset >= u32::MAX as u64;
            let mut extra = Vec::new();
            if big_u || big_c || big_o {
                let mut data = Vec::new();
                if big_u {
                    data.extend_from_slice(&e.usize.to_le_bytes());
                }
                if big_c {
                    data.extend_from_slice(&e.csize.to_le_bytes());
                }
                if big_o {
                    data.extend_from_slice(&e.offset.to_le_bytes());
                }
                extra.extend_from_slice(&1u16.to_le_bytes());
                extra.extend_from_slice(&(data.len() as u16).to_le_bytes());
                extra.extend_from_slice(&data);
            }
            let need: u16 = if extra.is_empty() { 20 } else { 45 };
            let mut c = Vec::with_capacity(46 + e.name.len() + extra.len());
            c.extend_from_slice(&CENTRAL.to_le_bytes());
            c.extend_from_slice(&MADE_BY.to_le_bytes());
            c.extend_from_slice(&need.to_le_bytes());
            c.extend_from_slice(&(if e.dir { 0x0800u16 } else { FLAGS }).to_le_bytes());
            c.extend_from_slice(&e.method.to_le_bytes());
            c.extend_from_slice(&e.time.to_le_bytes());
            c.extend_from_slice(&e.date.to_le_bytes());
            c.extend_from_slice(&e.crc.to_le_bytes());
            c.extend_from_slice(&(if big_c { u32::MAX } else { e.csize as u32 }).to_le_bytes());
            c.extend_from_slice(&(if big_u { u32::MAX } else { e.usize as u32 }).to_le_bytes());
            c.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            c.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes()); // comment
            c.extend_from_slice(&0u16.to_le_bytes()); // disk
            c.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
            let external = (e.mode << 16) | if e.dir { 0x10 } else { 0 };
            c.extend_from_slice(&external.to_le_bytes());
            c.extend_from_slice(&(if big_o { u32::MAX } else { e.offset as u32 }).to_le_bytes());
            c.extend_from_slice(&e.name);
            c.extend_from_slice(&extra);
            self.emit(&c)?;
        }
        let size = self.offset - start;
        let count = entries.len() as u64;
        if count >= 0xFFFF || start >= u32::MAX as u64 || size >= u32::MAX as u64 {
            let at = self.offset;
            let mut z = Vec::with_capacity(76);
            z.extend_from_slice(&END64.to_le_bytes());
            z.extend_from_slice(&44u64.to_le_bytes());
            z.extend_from_slice(&MADE_BY.to_le_bytes());
            z.extend_from_slice(&45u16.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes());
            z.extend_from_slice(&count.to_le_bytes());
            z.extend_from_slice(&count.to_le_bytes());
            z.extend_from_slice(&size.to_le_bytes());
            z.extend_from_slice(&start.to_le_bytes());
            z.extend_from_slice(&LOCATOR64.to_le_bytes());
            z.extend_from_slice(&0u32.to_le_bytes());
            z.extend_from_slice(&at.to_le_bytes());
            z.extend_from_slice(&1u32.to_le_bytes());
            self.emit(&z)?;
        }
        let mut end = Vec::with_capacity(22);
        end.extend_from_slice(&END.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        let n16 = count.min(0xFFFF) as u16;
        end.extend_from_slice(&n16.to_le_bytes());
        end.extend_from_slice(&n16.to_le_bytes());
        end.extend_from_slice(&(size.min(u32::MAX as u64) as u32).to_le_bytes());
        end.extend_from_slice(&(start.min(u32::MAX as u64) as u32).to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.emit(&end)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dos_time_of_a_known_moment() {
        // 2026-12-02 13:45:30
        let (time, date) = dos_fields(1_796_219_130);
        assert_eq!(date >> 9, 2026 - 1980);
        assert_eq!((date >> 5) & 0xF, 12);
        assert_eq!(date & 0x1F, 2);
        assert_eq!(time >> 11, 13);
        assert_eq!((time >> 5) & 0x3F, 45);
        assert_eq!((time & 0x1F) * 2, 30);
    }

    /// Reads the archive back as an unzip tool does (the central directory), inflating each entry.
    #[test]
    fn written_archive_reads_back() {
        let mut z = ZipOut::new(Vec::new());
        let text = "hello zip\n".repeat(1000);
        z.add_dir("proj", 0o755, SystemTime::now()).unwrap();
        z.add_file("proj/a.txt", 0o644, SystemTime::now(), text.len() as u64, true, &mut text.as_bytes()).unwrap();
        z.add_file("proj/run.sh", 0o755, SystemTime::now(), 9, false, &mut &b"#!/bin/sh"[..]).unwrap();
        z.add_bytes("proj/ñame.txt", b"").unwrap();
        let data = z.finish().unwrap();
        let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
        let end = data.len() - 22;
        assert_eq!(u32_at(end) as u32, END);
        assert_eq!(u16_at(end + 10), 4);
        let mut at = u32_at(end + 16);
        let mut seen = Vec::new();
        for _ in 0..4 {
            assert_eq!(u32_at(at) as u32, CENTRAL);
            let method = u16_at(at + 10);
            let crc = u32_at(at + 16) as u32;
            let csize = u32_at(at + 20);
            let usize = u32_at(at + 24);
            let nlen = u16_at(at + 28);
            let xlen = u16_at(at + 30);
            let mode = (u32_at(at + 38) >> 16) as u32;
            let off = u32_at(at + 42);
            let name = String::from_utf8(data[at + 46..at + 46 + nlen].to_vec()).unwrap();
            let lnlen = u16_at(off + 26);
            let lxlen = u16_at(off + 28);
            let body = &data[off + 30 + lnlen + lxlen..off + 30 + lnlen + lxlen + csize];
            let plain = if method == 8 {
                let mut out = Vec::new();
                flate2::read::DeflateDecoder::new(body).read_to_end(&mut out).unwrap();
                out
            } else {
                body.to_vec()
            };
            assert_eq!(plain.len(), usize);
            assert_eq!(crc32fast::hash(&plain), crc);
            seen.push((name, mode, plain));
            at += 46 + nlen + xlen;
        }
        assert_eq!(seen[0].0, "proj/");
        assert_eq!(seen[0].1 & 0o170000, 0o040000);
        assert_eq!(seen[1].2, text.as_bytes());
        assert_eq!(seen[2].1, 0o100755);
        assert_eq!(seen[3].0, "proj/ñame.txt");
    }

    #[test]
    fn zip64_end_records_for_many_entries() {
        let mut z = ZipOut::new(Vec::new());
        for i in 0..0x10000 {
            z.add_bytes(&format!("{i}"), b"").unwrap();
        }
        let data = z.finish().unwrap();
        let end = data.len() - 22;
        assert_eq!(u16::from_le_bytes([data[end + 10], data[end + 11]]), 0xFFFF);
        let loc = end - 20;
        assert_eq!(u32::from_le_bytes(data[loc..loc + 4].try_into().unwrap()), LOCATOR64);
        let at = u64::from_le_bytes(data[loc + 8..loc + 16].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(data[at..at + 4].try_into().unwrap()), END64);
        assert_eq!(u64::from_le_bytes(data[at + 32..at + 40].try_into().unwrap()), 0x10000);
    }
}
