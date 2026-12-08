//! A minimal tar (ustar + PAX) writer and streaming reader for the Docker archive API (legacy/server/tar.js).
use std::io::{self, Read};

pub const BLOCK: usize = 512;

pub fn padding(size: u64) -> Vec<u8> {
    vec![0u8; (BLOCK - (size as usize % BLOCK)) % BLOCK]
}

pub fn end() -> Vec<u8> {
    vec![0u8; 2 * BLOCK]
}

fn octal(h: &mut [u8], value: u64, start: usize, len: usize) {
    let text = format!("{:0width$o}\0", value, width = len - 1);
    let bytes = text.as_bytes();
    let n = bytes.len().min(len);
    h[start..start + n].copy_from_slice(&bytes[bytes.len() - n..]);
}

pub struct Header {
    pub name: String,
    pub size: u64,
    pub mode: u32,
    pub uid: u64,
    pub gid: u64,
    pub mtime: u64,
    pub kind: u8,
}

fn block(h: &Header) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK];
    let name = h.name.as_bytes();
    let n = name.len().min(100);
    b[..n].copy_from_slice(&name[..n]);
    let id = |v: u64| if v <= 0o7777777 { v } else { 0 };
    octal(&mut b, (h.mode & 0o7777) as u64, 100, 8);
    octal(&mut b, id(h.uid), 108, 8);
    octal(&mut b, id(h.gid), 116, 8);
    octal(&mut b, h.size, 124, 12);
    octal(&mut b, h.mtime, 136, 12);
    for x in &mut b[148..156] {
        *x = b' ';
    }
    b[156] = h.kind;
    b[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u64 = b.iter().map(|x| *x as u64).sum();
    let text = format!("{sum:06o}\0 ");
    b[148..156].copy_from_slice(text.as_bytes());
    b
}

fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let bytes = body.len();
    let mut length = bytes + bytes.to_string().len();
    if length.to_string().len() > bytes.to_string().len() {
        length += 1;
    }
    format!("{length}{body}")
}

/// The header of one entry; long names and huge sizes go into a PAX header in front of it.
pub fn header(h: &Header) -> Vec<u8> {
    let long = h.name.len() > 100;
    let big = h.size > 0o77777777777;
    let mut out = Vec::new();
    if long || big {
        let mut pax = String::new();
        if long {
            pax.push_str(&pax_record("path", &h.name));
        }
        if big {
            pax.push_str(&pax_record("size", &h.size.to_string()));
        }
        out.extend(block(&Header { name: "PaxHeader".into(), size: pax.len() as u64, mode: 0o644, uid: 0, gid: 0, mtime: h.mtime, kind: b'x' }));
        out.extend_from_slice(pax.as_bytes());
        out.extend(padding(pax.len() as u64));
    }
    let mut short = h.name.clone();
    if long {
        let mut cut = 100;
        while !short.is_char_boundary(cut) {
            cut -= 1;
        }
        short.truncate(cut);
    }
    out.extend(block(&Header { name: short, size: if big { 0 } else { h.size }, mode: h.mode, uid: h.uid, gid: h.gid, mtime: h.mtime, kind: h.kind }));
    out
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub kind: u8,
    pub size: u64,
    pub mode: u32,
    pub uid: u64,
    pub gid: u64,
    /// milliseconds
    pub mtime: i64,
}

fn read_octal(b: &[u8]) -> u64 {
    if !b.is_empty() && b[0] & 0x80 != 0 {
        let mut v = (b[0] & 0x7f) as u64;
        for x in &b[1..] {
            v = v * 256 + *x as u64;
        }
        return v;
    }
    let end = b.iter().position(|x| *x == 0).unwrap_or(b.len());
    let text = String::from_utf8_lossy(&b[..end]);
    u64::from_str_radix(text.trim(), 8).unwrap_or(0)
}

fn read_string(b: &[u8]) -> String {
    let end = b.iter().position(|x| *x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        let n = r.read(&mut buf[got..])?;
        if n == 0 {
            return if got == 0 { Ok(false) } else { Err(io::Error::new(io::ErrorKind::UnexpectedEof, "cut archive")) };
        }
        got += n;
    }
    Ok(true)
}

/// What to do with an entry's data.
pub enum Take {
    Skip,
    /// collect the data (up to the size of the entry)
    Data,
    Stop,
}

/// Reads entries from a tar stream. `on_entry` sees each header, and with `Take::Data` the entry's data comes to
/// `on_data` afterwards (in pieces). Returns how many bytes were read.
pub fn read(r: &mut impl Read, mut on_entry: impl FnMut(&Entry) -> Take, mut on_data: impl FnMut(&Entry, &[u8]) -> bool, limit: u64) -> io::Result<(u64, bool)> {
    let mut head = [0u8; BLOCK];
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut long_name: Option<String> = None;
    let mut total: u64 = 0;
    loop {
        if total > limit {
            return Ok((total, true));
        }
        if !read_full(r, &mut head)? {
            return Ok((total, false));
        }
        total += BLOCK as u64;
        if head.iter().all(|b| *b == 0) {
            return Ok((total, false));
        }
        let kind = if head[156] == 0 { b'0' } else { head[156] };
        let mut size = read_octal(&head[124..136]);
        if matches!(kind, b'x' | b'g' | b'L' | b'K') {
            let mut data = vec![0u8; size as usize];
            read_full(r, &mut data)?;
            let mut pad = vec![0u8; padding(size).len()];
            read_full(r, &mut pad)?;
            total += size + pad.len() as u64;
            if kind == b'x' {
                let text = String::from_utf8_lossy(&data).into_owned();
                let mut rest = text.as_str();
                while let Some(sp) = rest.find(' ') {
                    let Ok(len) = rest[..sp].parse::<usize>() else { break };
                    if len > rest.len() || len <= sp {
                        break;
                    }
                    let record = &rest[sp + 1..len].trim_end_matches('\n');
                    if let Some((k, v)) = record.split_once('=') {
                        match k {
                            "path" => pax_path = Some(v.to_string()),
                            "size" => pax_size = v.parse().ok(),
                            _ => {}
                        }
                    }
                    rest = &rest[len..];
                }
            } else if kind == b'L' {
                long_name = Some(read_string(&data));
            }
            continue;
        }
        let prefix = if &head[257..262] == b"ustar" { read_string(&head[345..500]) } else { String::new() };
        let short = read_string(&head[0..100]);
        if let Some(s) = pax_size.take() {
            size = s;
        }
        let name = pax_path.take().or(long_name.take()).unwrap_or_else(|| if prefix.is_empty() { short } else { format!("{prefix}/{short}") });
        let entry = Entry {
            name,
            kind,
            size,
            mode: read_octal(&head[100..108]) as u32,
            uid: read_octal(&head[108..116]),
            gid: read_octal(&head[116..124]),
            mtime: read_octal(&head[136..148]) as i64 * 1000,
        };
        let take = on_entry(&entry);
        if matches!(take, Take::Stop) {
            return Ok((total, false));
        }
        let mut left = size;
        let mut buf = vec![0u8; 64 * 1024];
        while left > 0 {
            let n = (left as usize).min(buf.len());
            if !read_full(r, &mut buf[..n])? {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "cut archive"));
            }
            left -= n as u64;
            total += n as u64;
            if matches!(take, Take::Data) && !on_data(&entry, &buf[..n]) {
                return Ok((total, false));
            }
            if total > limit {
                return Ok((total, true));
            }
        }
        let pad = padding(size).len();
        if pad > 0 {
            let mut p = vec![0u8; pad];
            read_full(r, &mut p)?;
            total += pad as u64;
        }
    }
}
