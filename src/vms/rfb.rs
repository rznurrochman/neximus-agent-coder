//! A VNC client (RFB 3.8, 3.7 and 3.3), used for the screens of VMs and for remote PCs (TigerVNC, x11vnc, wayvnc,
//! TightVNC / UltraVNC, macOS Screen Sharing).
//!
//! - Security: None, VNC authentication (DES), Apple Remote Desktop (type 30: Diffie-Hellman, MD5, AES-128-ECB;
//!   a user name and password of the Mac). Not done: VeNCrypt / TLS (19), RA2 (5, 6, 129), Tight (16), MS-Logon.
//! - Pixel formats: 24-bit true colour (32 bits per pixel), 16-bit (RGB565) and 8-bit (BGR233), set with
//!   SetPixelFormat; the framebuffer is always RGBA in memory.
//! - Encodings: Raw, CopyRect, ZRLE, Tight (fill, JPEG through Raven's image decoder, basic with the copy, palette
//!   and gradient filters, four zlib streams); pseudo-encodings DesktopSize, ExtendedDesktopSize, LastRect, Cursor
//!   (the remote cursor, drawn by the viewer), QEMU extended key events (scancodes), compression and JPEG quality
//!   levels. The list is configurable (`VncConfig`).
//! - Pointer, keys (keysyms, or QEMU's scancodes when the server takes them), the clipboard (ServerCutText /
//!   ClientCutText, Latin-1), bell, a round-trip time (latency) measured every 2 s.
//!
//! A reader thread applies the updates to the framebuffer and asks for the next one; any thread sends keys and the
//! pointer. The widget that shows it is in display.rs.
#![allow(dead_code)] // a library for the VM menu and the Remote Access menu: not all of it is used by both
pub use super::host::Stream;
use parking_lot::Mutex;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_TIGHT: i32 = 7;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_CURSOR: i32 = -239;
pub const ENC_DESKTOP_SIZE: i32 = -223;
pub const ENC_LAST_RECT: i32 = -224;
pub const ENC_QEMU_EXT_KEY: i32 = -258;
pub const ENC_EXT_DESKTOP_SIZE: i32 = -308;
/// compression level 0..9: -256 + level
pub const ENC_COMPRESS_0: i32 = -256;
/// JPEG quality 0..9: -32 + level (Tight sends JPEG only when one is given)
pub const ENC_QUALITY_0: i32 = -32;

/// The picture encodings asked for by default, best first.
pub const DEFAULT_ENCODINGS: &[i32] = &[ENC_TIGHT, ENC_ZRLE, ENC_COPYRECT, ENC_RAW];

/// The pixels of the remote screen, RGBA (alpha 255).
#[derive(Default)]
pub struct Fb {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub name: String,
}

impl Fb {
    pub fn resize(&mut self, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        self.pixels = vec![0; (w as usize) * (h as usize) * 4];
        for p in self.pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
    }

    fn contains(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        x + w <= self.width && y + h <= self.height
    }

    /// Writes 3-byte pixels (R, G, B) of a w×h rectangle.
    pub fn put_rgb(&mut self, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        if !self.contains(x, y, w, h) || data.len() < (w * h * 3) as usize {
            return;
        }
        let stride = self.width as usize * 4;
        for row in 0..h as usize {
            let off = (y as usize + row) * stride + x as usize * 4;
            let src = &data[row * w as usize * 3..(row + 1) * w as usize * 3];
            let dst = &mut self.pixels[off..off + w as usize * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
    }

    pub fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, rgb: [u8; 3]) {
        if !self.contains(x, y, w, h) {
            return;
        }
        let stride = self.width as usize * 4;
        for row in 0..h as usize {
            let off = (y as usize + row) * stride + x as usize * 4;
            for d in self.pixels[off..off + w as usize * 4].chunks_exact_mut(4) {
                d.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    }

    pub fn copy_rect(&mut self, sx: u32, sy: u32, x: u32, y: u32, w: u32, h: u32) {
        if !self.contains(x, y, w, h) || !self.contains(sx, sy, w, h) {
            return;
        }
        let stride = self.width as usize * 4;
        let rows: Vec<usize> = if sy < y { (0..h as usize).rev().collect() } else { (0..h as usize).collect() };
        for row in rows {
            let src = (sy as usize + row) * stride + sx as usize * 4;
            let dst = (y as usize + row) * stride + x as usize * 4;
            self.pixels.copy_within(src..src + w as usize * 4, dst);
        }
    }
}

/// The remote cursor (Cursor pseudo-encoding): RGBA, transparent where its mask is off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cursor {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Vec<u8>,
}

/// How pixels travel (SetPixelFormat / ServerInit).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelFormat {
    pub bpp: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_color: bool,
    pub rmax: u16,
    pub gmax: u16,
    pub bmax: u16,
    pub rshift: u8,
    pub gshift: u8,
    pub bshift: u8,
}

impl Default for PixelFormat {
    fn default() -> Self {
        PixelFormat::for_depth(24)
    }
}

impl PixelFormat {
    /// 24 (or 32): true colour in 32 bits, R G B in memory; 16: RGB565; 8: BGR233.
    pub fn for_depth(depth: u8) -> PixelFormat {
        let base = PixelFormat { bpp: 32, depth: 24, big_endian: false, true_color: true, rmax: 255, gmax: 255, bmax: 255, rshift: 0, gshift: 8, bshift: 16 };
        match depth {
            8 => PixelFormat { bpp: 8, depth: 8, rmax: 7, gmax: 7, bmax: 3, rshift: 0, gshift: 3, bshift: 6, ..base },
            15 | 16 => PixelFormat { bpp: 16, depth: 16, rmax: 31, gmax: 63, bmax: 31, rshift: 11, gshift: 5, bshift: 0, ..base },
            _ => base,
        }
    }

    /// The SetPixelFormat message.
    pub fn message(&self) -> Vec<u8> {
        let mut m = vec![0, 0, 0, 0, self.bpp, self.depth, self.big_endian as u8, self.true_color as u8];
        for v in [self.rmax, self.gmax, self.bmax] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&[self.rshift, self.gshift, self.bshift, 0, 0, 0]);
        m
    }

    pub fn parse(b: &[u8]) -> PixelFormat {
        let u = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        PixelFormat { bpp: b[0], depth: b[1], big_endian: b[2] != 0, true_color: b[3] != 0, rmax: u(4), gmax: u(6), bmax: u(8), rshift: b[10], gshift: b[11], bshift: b[12] }
    }

    /// Bytes of a pixel.
    pub fn bytes(&self) -> usize {
        (self.bpp as usize / 8).max(1)
    }

    /// Bytes of a compressed pixel of ZRLE (CPIXEL) and Tight (TPIXEL): 3 for 24-bit colour in 32 bits.
    pub fn cpixel(&self) -> usize {
        if self.bpp == 32 && self.depth <= 24 && self.true_color && self.rmax == 255 && self.gmax == 255 && self.bmax == 255 {
            3
        } else {
            self.bytes()
        }
    }

    fn value(&self, p: &[u8]) -> u32 {
        if self.big_endian && p.len() == self.bytes() {
            p.iter().fold(0u32, |v, b| (v << 8) | *b as u32)
        } else {
            p.iter().rev().fold(0u32, |v, b| (v << 8) | *b as u32)
        }
    }

    fn components(&self, v: u32) -> [u32; 3] {
        [(v >> self.rshift) & self.rmax as u32, (v >> self.gshift) & self.gmax as u32, (v >> self.bshift) & self.bmax as u32]
    }

    fn maxes(&self) -> [u32; 3] {
        [self.rmax.max(1) as u32, self.gmax.max(1) as u32, self.bmax.max(1) as u32]
    }

    /// One pixel (`bytes()` or `cpixel()` long) as R, G, B.
    pub fn rgb(&self, p: &[u8]) -> [u8; 3] {
        let c = self.components(self.value(p));
        let m = self.maxes();
        [(c[0] * 255 / m[0]) as u8, (c[1] * 255 / m[1]) as u8, (c[2] * 255 / m[2]) as u8]
    }

    /// `n` pixels of `size` bytes each → R, G, B triples.
    pub fn to_rgb(&self, data: &[u8], size: usize) -> Vec<u8> {
        if size == 3 || (size == 4 && *self == PixelFormat::for_depth(24)) {
            // the usual case: R G B (x) in memory already
            let mut out = Vec::with_capacity(data.len() / size * 3);
            for p in data.chunks_exact(size) {
                out.extend_from_slice(&p[..3]);
            }
            return out;
        }
        let mut out = Vec::with_capacity(data.len() / size * 3);
        for p in data.chunks_exact(size) {
            out.extend_from_slice(&self.rgb(p));
        }
        out
    }
}

pub fn set_pixel_format() -> Vec<u8> {
    PixelFormat::for_depth(24).message()
}

// ---------- client messages ----------

pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut m = vec![2, 0];
    m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

pub fn update_request(incremental: bool, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
    let mut m = vec![3, incremental as u8];
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m
}

pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut m = vec![4, down as u8, 0, 0];
    m.extend_from_slice(&keysym.to_be_bytes());
    m
}

/// QEMU extended key event: the keysym and the XT scancode (0xE0-prefixed codes as 0x80 | code).
pub fn qemu_key_event(down: bool, keysym: u32, keycode: u32) -> Vec<u8> {
    let mut m = vec![255, 0];
    m.extend_from_slice(&(down as u16).to_be_bytes());
    m.extend_from_slice(&keysym.to_be_bytes());
    m.extend_from_slice(&keycode.to_be_bytes());
    m
}

/// Buttons: bit 0 left, 1 middle, 2 right, 3 wheel up, 4 wheel down.
pub fn pointer_event(mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut m = vec![5, mask];
    m.extend_from_slice(&x.to_be_bytes());
    m.extend_from_slice(&y.to_be_bytes());
    m
}

/// ClientCutText: Latin-1 text (other characters become '?').
pub fn client_cut_text(text: &str) -> Vec<u8> {
    let bytes: Vec<u8> = text.replace("\r\n", "\n").chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect();
    let mut m = vec![6, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

// ---------- the handshake ----------

fn read_exact(r: &mut impl Read, n: usize) -> io::Result<Vec<u8>> {
    let mut b = vec![0u8; n];
    r.read_exact(&mut b)?;
    Ok(b)
}
fn u8_(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn u16_(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
fn u32_(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn i32_(r: &mut impl Read) -> io::Result<i32> {
    Ok(u32_(r)? as i32)
}

fn reason(r: &mut impl Read) -> String {
    let Ok(n) = u32_(r) else { return "the server closed the connection".into() };
    read_exact(r, n.min(4096) as usize).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Who logs in: a password (VNC authentication), a user name and password (macOS: Apple Remote Desktop).
#[derive(Clone, Debug, Default)]
pub struct Credentials {
    pub username: Option<String>,
    pub password: Option<String>,
}

pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub name: String,
    pub minor: u8,
    pub format: PixelFormat,
    /// the security type used (1 None, 2 VNC, 30 ARD)
    pub security: u8,
}

/// The name of a security type, for messages.
pub fn security_name(t: u8) -> String {
    match t {
        1 => "None".into(),
        2 => "VNC password".into(),
        5 | 6 => "RA2 (RealVNC)".into(),
        16 => "Tight".into(),
        18 => "TLS".into(),
        19 => "VeNCrypt (TLS)".into(),
        30 => "Apple Remote Desktop".into(),
        113 => "MS-Logon II (UltraVNC)".into(),
        129 => "RA2-256 (RealVNC)".into(),
        n => format!("type {n}"),
    }
}

/// Which security type to use among the offered ones.
pub fn choose_security(types: &[u8], creds: &Credentials) -> Result<u8, String> {
    let pw = creds.password.as_deref().is_some_and(|p| !p.is_empty());
    let user = creds.username.as_deref().is_some_and(|u| !u.is_empty());
    if types.contains(&1) {
        Ok(1)
    } else if types.contains(&30) && user && pw {
        Ok(30)
    } else if types.contains(&2) {
        if !pw {
            return Err("The VNC server asks for a password.".into());
        }
        Ok(2)
    } else if types.contains(&30) {
        Err("This is a Mac (Apple Remote Desktop): give the user name and password of the Mac.".into())
    } else {
        Err(format!("No supported VNC security type: the server offers {}.", types.iter().map(|t| security_name(*t)).collect::<Vec<_>>().join(", ")))
    }
}

/// Protocol version, security and init.
pub fn handshake<S: Read + Write>(s: &mut S, creds: &Credentials, shared: bool) -> Result<ServerInit, String> {
    let e = |e: io::Error| format!("VNC: {e}");
    let v = read_exact(s, 12).map_err(e)?;
    let text = String::from_utf8_lossy(&v).to_string();
    if !text.starts_with("RFB ") {
        return Err(format!("not a VNC server ({})", text.trim()));
    }
    let major: u32 = text[4..7].parse().unwrap_or(0);
    let minor: u32 = text[8..11].parse().unwrap_or(0);
    // 3.889 (Apple) and anything above 3.8 speak 3.8
    let minor: u8 = if major > 3 || minor >= 8 { 8 } else if minor >= 7 { 7 } else { 3 };
    s.write_all(format!("RFB 003.00{minor}\n").as_bytes()).map_err(e)?;
    let chosen = if minor >= 7 {
        let n = u8_(s).map_err(e)?;
        if n == 0 {
            return Err(format!("VNC refused: {}", reason(s)));
        }
        let types = read_exact(s, n as usize).map_err(e)?;
        let pick = choose_security(&types, creds)?;
        s.write_all(&[pick]).map_err(e)?;
        pick
    } else {
        let t = u32_(s).map_err(e)?;
        if t == 0 {
            return Err(format!("VNC refused: {}", reason(s)));
        }
        if t > 255 {
            return Err(format!("Unsupported VNC security type {t}"));
        }
        choose_security(&[t as u8], creds)?
    };
    let password = creds.password.clone().unwrap_or_default();
    match chosen {
        2 => {
            let challenge = read_exact(s, 16).map_err(e)?;
            s.write_all(&vnc_auth_response(&password, &challenge)).map_err(e)?;
        }
        30 => {
            let g = u16_(s).map_err(e)?;
            let len = u16_(s).map_err(e)? as usize;
            if !(16..=1024).contains(&len) {
                return Err(format!("VNC: bad Apple key length {len}"));
            }
            let prime = read_exact(s, len).map_err(e)?;
            let server_pub = read_exact(s, len).map_err(e)?;
            let mut private = vec![0u8; len];
            random(&mut private);
            let mut filler = [0u8; 128];
            random(&mut filler);
            let answer = ard_response(g, &prime, &server_pub, &private, creds.username.as_deref().unwrap_or(""), &password, &filler);
            s.write_all(&answer).map_err(e)?;
        }
        _ => {}
    }
    if chosen != 1 || minor >= 8 {
        let result = u32_(s).map_err(e)?;
        if result != 0 {
            let why = if minor >= 8 { reason(s) } else { String::new() };
            return Err(match chosen {
                2 => format!("Wrong VNC password. {why}"),
                30 => format!("Wrong user name or password of the Mac. {why}"),
                _ => format!("VNC refused: {why}"),
            });
        }
    }
    s.write_all(&[shared as u8]).map_err(e)?;
    let width = u16_(s).map_err(e)?;
    let height = u16_(s).map_err(e)?;
    let pf = read_exact(s, 16).map_err(e)?;
    let n = u32_(s).map_err(e)?;
    let name = String::from_utf8_lossy(&read_exact(s, n.min(4096) as usize).map_err(e)?).into_owned();
    Ok(ServerInit { width, height, name, minor, format: PixelFormat::parse(&pf), security: chosen })
}

/// Random bytes (/dev/urandom).
fn random(buf: &mut [u8]) {
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(buf);
    }
}

/// Apple Remote Desktop authentication (security type 30): the answer to the server's Diffie-Hellman parameters
/// (generator, prime, its public key): 128 bytes of credentials (user name and password, 64 bytes each, NUL ended,
/// the rest from `filler`) encrypted with AES-128-ECB under MD5(shared secret), then our public key.
pub fn ard_response(generator: u16, prime: &[u8], server_pub: &[u8], private: &[u8], user: &str, password: &str, filler: &[u8; 128]) -> Vec<u8> {
    use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
    use md5::Digest;
    use num_bigint::BigUint;
    let len = prime.len();
    let p = BigUint::from_bytes_be(prime);
    let x = BigUint::from_bytes_be(private);
    let ours = BigUint::from(generator).modpow(&x, &p);
    let shared = BigUint::from_bytes_be(server_pub).modpow(&x, &p);
    let pad = |v: &BigUint| {
        let b = v.to_bytes_be();
        let mut out = vec![0u8; len.saturating_sub(b.len())];
        out.extend_from_slice(&b[b.len().saturating_sub(len)..]);
        out
    };
    let key: [u8; 16] = md5::Md5::digest(pad(&shared)).into();
    let mut creds = *filler;
    for (i, part) in [user, password].iter().enumerate() {
        let b = part.as_bytes();
        let n = b.len().min(63);
        creds[i * 64..i * 64 + n].copy_from_slice(&b[..n]);
        creds[i * 64 + n] = 0;
    }
    let cipher = aes::Aes128::new(&Array::from(key));
    let mut out = Vec::with_capacity(128 + len);
    for chunk in creds.chunks_exact(16) {
        let mut block = Array::from(<[u8; 16]>::try_from(chunk).unwrap());
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
    }
    out.extend_from_slice(&pad(&ours));
    out
}

/// What the reader learnt from a server message.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// a framebuffer update was applied
    Update,
    Resized(u32, u32),
    Bell,
    Clipboard(String),
    Cursor(Cursor),
    Other,
}

/// The state of the decoders of a connection (zlib streams live as long as the connection).
pub struct Decoder {
    zlib: flate2::Decompress,
    tight: [flate2::Decompress; 4],
    pub ext_keys: bool,
    pub pf: PixelFormat,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder::new(PixelFormat::for_depth(24))
    }
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Inflates `data` with a zlib stream that goes on over messages. `expect`: the size of the result when known.
fn inflate(z: &mut flate2::Decompress, data: &[u8], expect: Option<usize>) -> io::Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(expect.unwrap_or(data.len() * 4 + 1024));
    let mut input = data;
    loop {
        if out.capacity() - out.len() < 65536 && expect.is_none_or(|n| out.len() < n) {
            out.reserve(expect.map(|n| n.saturating_sub(out.len()).max(1)).unwrap_or(out.capacity().max(65536)));
        }
        let before_in = z.total_in();
        let before_out = z.total_out();
        z.decompress_vec(input, &mut out, flate2::FlushDecompress::Sync).map_err(|e| bad(format!("VNC zlib: {e}")))?;
        let used = (z.total_in() - before_in) as usize;
        input = &input[used..];
        let produced = z.total_out() - before_out;
        if expect.is_some_and(|n| out.len() >= n) {
            break;
        }
        if input.is_empty() && out.capacity() > out.len() {
            break;
        }
        if used == 0 && produced == 0 {
            break;
        }
    }
    Ok(out)
}

/// Tight's compact length: 1 to 3 bytes, 7 bits each, low bits first.
fn compact_len(r: &mut impl Read) -> io::Result<usize> {
    let b0 = u8_(r)? as usize;
    let mut len = b0 & 0x7f;
    if b0 & 0x80 != 0 {
        let b1 = u8_(r)? as usize;
        len |= (b1 & 0x7f) << 7;
        if b1 & 0x80 != 0 {
            len |= (u8_(r)? as usize) << 14;
        }
    }
    Ok(len)
}

/// A JPEG of Tight, decoded with Raven's image decoder: R, G, B triples.
fn decode_jpeg(data: &[u8], w: u32, h: u32) -> io::Result<Vec<u8>> {
    let (mut iw, mut ih) = (0, 0);
    let px = unsafe { raven::Rimage_decode(data.as_ptr() as *const std::ffi::c_void, data.len(), &mut iw, &mut ih) };
    if px.is_null() {
        return Err(bad("VNC: a JPEG rectangle could not be decoded"));
    }
    let n = (iw.max(0) as usize) * (ih.max(0) as usize);
    let rgba = unsafe { std::slice::from_raw_parts(px, n * 4) };
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    if iw as u32 == w && ih as u32 == h {
        for p in rgba.chunks_exact(4) {
            out.extend_from_slice(&p[..3]);
        }
    }
    unsafe { raven::Rpixels_free(px) };
    if out.is_empty() {
        return Err(bad("VNC: a JPEG rectangle has the wrong size"));
    }
    Ok(out)
}

impl Decoder {
    pub fn new(pf: PixelFormat) -> Decoder {
        let z = || flate2::Decompress::new(true);
        Decoder { zlib: z(), tight: [z(), z(), z(), z()], ext_keys: false, pf }
    }

    /// Reads one server message and applies it to `fb`.
    pub fn read_message(&mut self, r: &mut impl Read, fb: &Mutex<Fb>) -> io::Result<Vec<Event>> {
        let kind = u8_(r)?;
        let mut events = Vec::new();
        match kind {
            0 => {
                u8_(r)?;
                let n = u16_(r)?;
                for _ in 0..n {
                    let x = u16_(r)? as u32;
                    let y = u16_(r)? as u32;
                    let w = u16_(r)? as u32;
                    let h = u16_(r)? as u32;
                    let enc = i32_(r)?;
                    match enc {
                        ENC_RAW => {
                            let size = self.pf.bytes();
                            let data = read_exact(r, (w * h) as usize * size)?;
                            let rgb = self.pf.to_rgb(&data, size);
                            fb.lock().put_rgb(x, y, w, h, &rgb);
                        }
                        ENC_COPYRECT => {
                            let sx = u16_(r)? as u32;
                            let sy = u16_(r)? as u32;
                            fb.lock().copy_rect(sx, sy, x, y, w, h);
                        }
                        ENC_ZRLE => {
                            let len = u32_(r)? as usize;
                            let data = read_exact(r, len)?;
                            let raw = inflate(&mut self.zlib, &data, None)?;
                            let mut f = fb.lock();
                            zrle_tiles(&raw, &mut f, &self.pf, x, y, w, h).map_err(bad)?;
                        }
                        ENC_TIGHT => self.tight_rect(r, fb, x, y, w, h)?,
                        ENC_CURSOR => {
                            let size = self.pf.bytes();
                            let pixels = read_exact(r, (w * h) as usize * size)?;
                            let row = (w as usize).div_ceil(8);
                            let mask = read_exact(r, row * h as usize)?;
                            let rgb = self.pf.to_rgb(&pixels, size);
                            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                            for j in 0..h as usize {
                                for i in 0..w as usize {
                                    let k = j * w as usize + i;
                                    let on = mask[j * row + i / 8] & (0x80 >> (i % 8)) != 0;
                                    rgba.extend_from_slice(&[rgb[k * 3], rgb[k * 3 + 1], rgb[k * 3 + 2], if on { 255 } else { 0 }]);
                                }
                            }
                            events.push(Event::Cursor(Cursor { width: w, height: h, hot_x: x, hot_y: y, rgba }));
                        }
                        ENC_DESKTOP_SIZE => {
                            fb.lock().resize(w, h);
                            events.push(Event::Resized(w, h));
                        }
                        ENC_EXT_DESKTOP_SIZE => {
                            let screens = u8_(r)?;
                            read_exact(r, 3 + 16 * screens as usize)?;
                            // y is the status: 0 = done
                            if y == 0 && w > 0 && h > 0 {
                                let same = {
                                    let f = fb.lock();
                                    f.width == w && f.height == h
                                };
                                if !same {
                                    fb.lock().resize(w, h);
                                    events.push(Event::Resized(w, h));
                                }
                            }
                        }
                        ENC_QEMU_EXT_KEY => self.ext_keys = true,
                        ENC_LAST_RECT => break,
                        other => return Err(bad(format!("VNC: unexpected encoding {other}"))),
                    }
                }
                events.push(Event::Update);
            }
            1 => {
                u8_(r)?;
                u16_(r)?;
                let n = u16_(r)?;
                read_exact(r, n as usize * 6)?;
                events.push(Event::Other);
            }
            2 => events.push(Event::Bell),
            3 => {
                read_exact(r, 3)?;
                let len = i32_(r)?;
                let data = read_exact(r, len.unsigned_abs().min(16 << 20) as usize)?;
                if len >= 0 {
                    events.push(Event::Clipboard(data.iter().map(|b| *b as char).collect()));
                }
            }
            // QEMU's audio and other server messages are not asked for
            other => return Err(bad(format!("VNC: unknown message {other}"))),
        }
        Ok(events)
    }

    /// Data of a Tight rectangle: raw below 12 bytes, else a compact length and zlib data of stream `stream`.
    fn tight_data(&mut self, r: &mut impl Read, stream: usize, len: usize) -> io::Result<Vec<u8>> {
        if len < 12 {
            return read_exact(r, len);
        }
        let clen = compact_len(r)?;
        let z = read_exact(r, clen)?;
        let mut out = inflate(&mut self.tight[stream], &z, Some(len))?;
        if out.len() < len {
            return Err(bad("VNC: Tight data ends early"));
        }
        out.truncate(len);
        Ok(out)
    }

    fn tight_rect(&mut self, r: &mut impl Read, fb: &Mutex<Fb>, x: u32, y: u32, w: u32, h: u32) -> io::Result<()> {
        let ctl = u8_(r)?;
        for i in 0..4 {
            if ctl & (1 << i) != 0 {
                self.tight[i] = flate2::Decompress::new(true);
            }
        }
        let kind = ctl >> 4;
        let tp = self.pf.cpixel();
        let n = (w * h) as usize;
        if kind == 8 {
            let c = read_exact(r, tp)?;
            fb.lock().fill(x, y, w, h, self.pf.rgb(&c));
            return Ok(());
        }
        if kind == 9 {
            let len = compact_len(r)?;
            let data = read_exact(r, len)?;
            let rgb = decode_jpeg(&data, w, h)?;
            fb.lock().put_rgb(x, y, w, h, &rgb);
            return Ok(());
        }
        if kind & 8 != 0 {
            return Err(bad(format!("VNC: bad Tight compression {kind}")));
        }
        let stream = (kind & 3) as usize;
        let filter = if kind & 4 != 0 { u8_(r)? } else { 0 };
        let rgb = match filter {
            0 => {
                let data = self.tight_data(r, stream, n * tp)?;
                self.pf.to_rgb(&data, tp)
            }
            1 => {
                let count = u8_(r)? as usize + 1;
                let pal_raw = read_exact(r, count * tp)?;
                let pal: Vec<[u8; 3]> = pal_raw.chunks_exact(tp).map(|p| self.pf.rgb(p)).collect();
                let row = (w as usize).div_ceil(8);
                let len = if count == 2 { row * h as usize } else { n };
                let data = self.tight_data(r, stream, len)?;
                let mut out = Vec::with_capacity(n * 3);
                for j in 0..h as usize {
                    for i in 0..w as usize {
                        let idx = if count == 2 { ((data[j * row + i / 8] >> (7 - i % 8)) & 1) as usize } else { data[j * w as usize + i] as usize };
                        out.extend_from_slice(pal.get(idx).unwrap_or(&[0, 0, 0]));
                    }
                }
                out
            }
            2 => {
                let data = self.tight_data(r, stream, n * tp)?;
                gradient(&self.pf, &data, tp, w as usize, h as usize)
            }
            f => return Err(bad(format!("VNC: unknown Tight filter {f}"))),
        };
        fb.lock().put_rgb(x, y, w, h, &rgb);
        Ok(())
    }
}

/// Tight's gradient filter: each component is the difference to left + up - up-left, clamped to its range.
fn gradient(pf: &PixelFormat, data: &[u8], tp: usize, w: usize, h: usize) -> Vec<u8> {
    let maxes = if tp == 3 { [255u32; 3] } else { [pf.rmax as u32, pf.gmax as u32, pf.bmax as u32] };
    let comps = |p: &[u8]| -> [u32; 3] { if tp == 3 { [p[0] as u32, p[1] as u32, p[2] as u32] } else { pf.components(pf.value(p)) } };
    let mut prev = vec![[0u32; 3]; w];
    let mut out = Vec::with_capacity(w * h * 3);
    for j in 0..h {
        let mut cur = vec![[0u32; 3]; w];
        for i in 0..w {
            let d = comps(&data[(j * w + i) * tp..(j * w + i + 1) * tp]);
            let left = if i > 0 { cur[i - 1] } else { [0; 3] };
            let up = prev[i];
            let ul = if i > 0 { prev[i - 1] } else { [0; 3] };
            for c in 0..3 {
                let pred = (left[c] as i64 + up[c] as i64 - ul[c] as i64).clamp(0, maxes[c] as i64) as u32;
                cur[i][c] = (d[c] + pred) & maxes[c];
            }
            let m = [maxes[0].max(1), maxes[1].max(1), maxes[2].max(1)];
            out.extend_from_slice(&[(cur[i][0] * 255 / m[0]) as u8, (cur[i][1] * 255 / m[1]) as u8, (cur[i][2] * 255 / m[2]) as u8]);
        }
        prev = cur;
    }
    out
}

/// Decodes the ZRLE tiles (64×64) of a rectangle, from inflated data.
pub fn zrle_tiles(data: &[u8], fb: &mut Fb, pf: &PixelFormat, x: u32, y: u32, w: u32, h: u32) -> Result<(), String> {
    let cp = pf.cpixel();
    let mut p = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = data.get(p..p + n).ok_or("VNC: ZRLE data ends early")?;
        p += n;
        Ok(s)
    };
    let color = |c: &[u8]| -> [u8; 3] { if cp == 3 { [c[0], c[1], c[2]] } else { pf.rgb(c) } };
    let mut tile = vec![0u8; 64 * 64 * 3];
    let mut ty = 0;
    while ty < h {
        let th = (h - ty).min(64);
        let mut tx = 0;
        while tx < w {
            let tw = (w - tx).min(64);
            let n = (tw * th) as usize;
            let sub = take(1)?[0];
            match sub {
                0 => {
                    let px = take(n * cp)?;
                    for (i, c) in px.chunks_exact(cp).enumerate() {
                        tile[i * 3..i * 3 + 3].copy_from_slice(&color(c));
                    }
                }
                1 => {
                    let c = color(take(cp)?);
                    for i in 0..n {
                        tile[i * 3..i * 3 + 3].copy_from_slice(&c);
                    }
                }
                2..=16 => {
                    let palette: Vec<[u8; 3]> = take(sub as usize * cp)?.chunks_exact(cp).map(color).collect();
                    let bits = if sub == 2 { 1 } else if sub <= 4 { 2 } else { 4 };
                    let per_row = (tw as usize * bits).div_ceil(8);
                    let packed = take(per_row * th as usize)?;
                    for row in 0..th as usize {
                        for col in 0..tw as usize {
                            let bit = col * bits;
                            let byte = packed[row * per_row + bit / 8];
                            let idx = ((byte >> (8 - bits - bit % 8)) & ((1 << bits) - 1)) as usize;
                            let c = palette.get(idx).ok_or("VNC: bad palette index")?;
                            let i = row * tw as usize + col;
                            tile[i * 3..i * 3 + 3].copy_from_slice(c);
                        }
                    }
                }
                128 | 130..=255 => {
                    let palette: Vec<[u8; 3]> = if sub == 128 { Vec::new() } else { take((sub - 128) as usize * cp)?.chunks_exact(cp).map(color).collect() };
                    let mut i = 0usize;
                    while i < n {
                        let c: [u8; 3] = if sub == 128 {
                            color(take(cp)?)
                        } else {
                            let b = take(1)?[0];
                            let c = *palette.get((b & 0x7f) as usize).ok_or("VNC: bad palette index")?;
                            if b & 0x80 == 0 {
                                tile[i * 3..i * 3 + 3].copy_from_slice(&c);
                                i += 1;
                                continue;
                            }
                            c
                        };
                        let mut run = 1usize;
                        loop {
                            let b = take(1)?[0] as usize;
                            run += b;
                            if b != 255 {
                                break;
                            }
                        }
                        for _ in 0..run.min(n - i) {
                            tile[i * 3..i * 3 + 3].copy_from_slice(&c);
                            i += 1;
                        }
                    }
                }
                other => return Err(format!("VNC: bad ZRLE tile type {other}")),
            }
            fb.put_rgb(x + tx, y + ty, tw, th, &tile[..n * 3]);
            tx += 64;
        }
        ty += 64;
    }
    Ok(())
}

// ---------- VNC authentication ----------

/// The DES response of VNC authentication: the challenge encrypted with the password (8 bytes, each bit-reversed).
pub fn vnc_auth_response(password: &str, challenge: &[u8]) -> Vec<u8> {
    let mut key = [0u8; 8];
    for (i, b) in password.bytes().take(8).enumerate() {
        key[i] = b.reverse_bits();
    }
    let k = des_subkeys(u64::from_be_bytes(key));
    let mut out = Vec::with_capacity(16);
    for block in challenge.chunks(8) {
        let mut b = [0u8; 8];
        b[..block.len()].copy_from_slice(block);
        out.extend_from_slice(&des_encrypt(u64::from_be_bytes(b), &k).to_be_bytes());
    }
    out
}

// ---------- DES (for VNC authentication only) ----------

const IP: [u8; 64] = [58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61, 53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7];
const FP: [u8; 64] = [40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27, 34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25];
const E: [u8; 48] = [32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18, 19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1];
const P: [u8; 32] = [16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25];
const PC1: [u8; 56] = [57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4];
const PC2: [u8; 48] = [14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32];
const SHIFTS: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const SBOX: [[u8; 64]; 8] = [
    [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
];

/// Bit `table[i]` (1 = most significant of `width` bits) of `v`, for each entry.
fn permute(v: u64, width: u32, table: &[u8]) -> u64 {
    let mut out = 0u64;
    for &t in table {
        out = (out << 1) | ((v >> (width - t as u32)) & 1);
    }
    out
}

fn des_subkeys(key: u64) -> [u64; 16] {
    let k = permute(key, 64, &PC1);
    let (mut c, mut d) = ((k >> 28) & 0x0fff_ffff, k & 0x0fff_ffff);
    let mut out = [0u64; 16];
    for (i, s) in SHIFTS.iter().enumerate() {
        for _ in 0..*s {
            c = ((c << 1) | (c >> 27)) & 0x0fff_ffff;
            d = ((d << 1) | (d >> 27)) & 0x0fff_ffff;
        }
        out[i] = permute((c << 28) | d, 56, &PC2);
    }
    out
}

fn des_encrypt(block: u64, keys: &[u64; 16]) -> u64 {
    let b = permute(block, 64, &IP);
    let (mut l, mut r) = (b >> 32, b & 0xffff_ffff);
    for k in keys {
        let x = permute(r, 32, &E) ^ k;
        let mut s = 0u64;
        for (i, sbox) in SBOX.iter().enumerate() {
            let six = (x >> (42 - 6 * i)) & 0x3f;
            let row = ((six & 0x20) >> 4) | (six & 1);
            let col = (six >> 1) & 0xf;
            s = (s << 4) | sbox[(row * 16 + col) as usize] as u64;
        }
        let f = permute(s, 32, &P);
        let nl = r;
        r = l ^ f;
        l = nl;
    }
    permute((r << 32) | l, 64, &FP)
}


// ---------- a connection ----------

#[derive(Clone, Debug, PartialEq)]
pub enum ConnState {
    Connecting,
    Connected,
    Closed(String),
}

/// How to connect: credentials, colours, encodings.
#[derive(Clone, Debug)]
pub struct VncConfig {
    pub credentials: Credentials,
    /// 24 (true colour), 16 or 8
    pub depth: u8,
    /// picture encodings, best first (empty: DEFAULT_ENCODINGS)
    pub encodings: Vec<i32>,
    /// zlib level for Tight / ZRLE, 0..9 (None: the server's choice)
    pub compress: Option<u8>,
    /// JPEG quality for Tight, 0..9 (None: no JPEG, lossless). Only used at depth 24.
    pub quality: Option<u8>,
    /// leave the other viewers connected (shared session)
    pub shared: bool,
    /// the server sends its cursor shape and the viewer draws it
    pub cursor: bool,
    /// QEMU's extended key events (scancodes) when the server offers them
    pub scancodes: bool,
    /// at most this many updates a second
    pub max_fps: u32,
}

impl Default for VncConfig {
    fn default() -> Self {
        VncConfig { credentials: Credentials::default(), depth: 24, encodings: Vec::new(), compress: None, quality: None, shared: true, cursor: true, scancodes: true, max_fps: 60 }
    }
}

impl VncConfig {
    /// The SetEncodings list: the picture encodings, then the pseudo-encodings.
    pub fn encoding_list(&self) -> Vec<i32> {
        let mut v: Vec<i32> = if self.encodings.is_empty() { DEFAULT_ENCODINGS.to_vec() } else { self.encodings.clone() };
        if !v.contains(&ENC_RAW) {
            v.push(ENC_RAW);
        }
        v.extend([ENC_DESKTOP_SIZE, ENC_EXT_DESKTOP_SIZE, ENC_LAST_RECT]);
        if self.cursor {
            v.push(ENC_CURSOR);
        }
        if self.scancodes {
            v.push(ENC_QEMU_EXT_KEY);
        }
        if let Some(c) = self.compress {
            v.push(ENC_COMPRESS_0 + c.min(9) as i32);
        }
        if let (Some(q), 24 | 32) = (self.quality, self.depth) {
            v.push(ENC_QUALITY_0 + q.min(9) as i32);
        }
        v
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Vnc {
    /// unique in this run (the viewers find their connection with it)
    pub id: u64,
    pub config: VncConfig,
    pub fb: Mutex<Fb>,
    writer: Mutex<Option<Stream>>,
    pub state: Mutex<ConnState>,
    pub ext_keys: AtomicBool,
    /// bumped after each applied update
    pub generation: AtomicU64,
    /// the guest's / remote clipboard, until taken
    pub clipboard: Mutex<Option<String>>,
    pub cursor: Mutex<Option<Cursor>>,
    pub cursor_gen: AtomicU64,
    pub bells: AtomicU64,
    /// the security type used once connected
    pub security: AtomicU32,
    closing: AtomicBool,
    /// bytes received (the VM stats subtract them from the QEMU process's I/O)
    pub received: AtomicU64,
    /// the last round trip of an update request, ms (u32::MAX: not measured yet)
    latency: AtomicU32,
    ping_at: Mutex<Option<Instant>>,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

impl Vnc {
    /// Connects over `stream` (handshake in a thread); `notify` runs (on the reader thread) after each change.
    pub fn start(stream: Stream, config: VncConfig, notify: Notify) -> Arc<Vnc> {
        let v = Arc::new(Vnc {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            config,
            fb: Mutex::new(Fb::default()),
            writer: Mutex::new(None),
            state: Mutex::new(ConnState::Connecting),
            ext_keys: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            clipboard: Mutex::new(None),
            cursor: Mutex::new(None),
            cursor_gen: AtomicU64::new(0),
            bells: AtomicU64::new(0),
            security: AtomicU32::new(0),
            closing: AtomicBool::new(false),
            received: AtomicU64::new(0),
            latency: AtomicU32::new(u32::MAX),
            ping_at: Mutex::new(None),
        });
        let me = v.clone();
        std::thread::Builder::new()
            .name("vnc".into())
            .spawn(move || {
                let why = me.run(stream, &notify).err().unwrap_or_else(|| "closed".into());
                let why = if me.closing.load(Ordering::Relaxed) { "Disconnected".to_string() } else { why };
                *me.state.lock() = ConnState::Closed(why);
                *me.writer.lock() = None;
                notify();
            })
            .ok();
        // the latency, every 2 s
        let weak = Arc::downgrade(&v);
        std::thread::Builder::new()
            .name("vnc-ping".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                let Some(v) = weak.upgrade() else { break };
                if v.closed() {
                    break;
                }
                if v.connected() {
                    v.ping();
                }
            })
            .ok();
        v
    }

    fn run(&self, stream: Stream, notify: &Notify) -> Result<(), String> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let mut reader = Counting { inner: stream.try_clone().map_err(|e| e.to_string())?, count: &self.received };
        let mut w = stream;
        let init = handshake(&mut CombinedRw { r: &mut reader, w: &mut w }, &self.config.credentials, self.config.shared)?;
        self.security.store(init.security as u32, Ordering::Relaxed);
        let _ = reader.inner.set_read_timeout(None);
        {
            let mut fb = self.fb.lock();
            fb.resize(init.width as u32, init.height as u32);
            fb.name = init.name.clone();
        }
        let pf = PixelFormat::for_depth(self.config.depth);
        let mut hello = pf.message();
        hello.extend(set_encodings(&self.config.encoding_list()));
        hello.extend(update_request(false, 0, 0, init.width, init.height));
        w.write_all(&hello).map_err(|e| e.to_string())?;
        *self.writer.lock() = Some(w);
        *self.state.lock() = ConnState::Connected;
        notify();
        let mut dec = Decoder::new(pf);
        let mut last_request = Instant::now();
        let frame = Duration::from_millis(1000 / self.config.max_fps.clamp(1, 240) as u64);
        loop {
            let events = dec.read_message(&mut reader, &self.fb).map_err(|e| if e.kind() == io::ErrorKind::UnexpectedEof { "The display was closed".to_string() } else { e.to_string() })?;
            if dec.ext_keys {
                self.ext_keys.store(true, Ordering::Relaxed);
            }
            let mut update = false;
            for e in events {
                match e {
                    Event::Update => update = true,
                    Event::Clipboard(t) => *self.clipboard.lock() = Some(t),
                    Event::Cursor(c) => {
                        *self.cursor.lock() = Some(c);
                        self.cursor_gen.fetch_add(1, Ordering::Relaxed);
                    }
                    Event::Bell => {
                        self.bells.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
            if update {
                if let Some(t) = self.ping_at.lock().take() {
                    self.latency.store(t.elapsed().as_millis().min(u32::MAX as u128 - 1) as u32, Ordering::Relaxed);
                }
                self.generation.fetch_add(1, Ordering::Relaxed);
                notify();
                let since = last_request.elapsed();
                if since < frame {
                    std::thread::sleep(frame - since);
                }
                last_request = Instant::now();
                let (fw, fh) = {
                    let f = self.fb.lock();
                    (f.width as u16, f.height as u16)
                };
                self.send(&update_request(true, 0, 0, fw, fh));
            } else {
                notify();
            }
        }
    }

    pub fn send(&self, msg: &[u8]) {
        let mut g = self.writer.lock();
        if let Some(w) = g.as_mut() {
            if w.write_all(msg).is_err() {
                *g = None;
            }
        }
    }

    pub fn connected(&self) -> bool {
        *self.state.lock() == ConnState::Connected
    }

    pub fn closed(&self) -> bool {
        matches!(*self.state.lock(), ConnState::Closed(_))
    }

    /// (width, height, desktop name)
    pub fn size(&self) -> (u32, u32, String) {
        let f = self.fb.lock();
        (f.width, f.height, f.name.clone())
    }

    /// A key: its keysym, and its XT scancode (0 = none) used when the server takes QEMU's extended key events.
    pub fn key(&self, down: bool, keysym: u32, scancode: u32) {
        if self.config.scancodes && self.ext_keys.load(Ordering::Relaxed) && scancode != 0 {
            self.send(&qemu_key_event(down, keysym, scancode));
        } else if keysym != 0 {
            self.send(&key_event(down, keysym));
        }
    }

    pub fn pointer(&self, mask: u8, x: u16, y: u16) {
        self.send(&pointer_event(mask, x, y));
    }

    /// Gives text to the remote clipboard.
    pub fn cut_text(&self, text: &str) {
        self.send(&client_cut_text(text));
    }

    /// The remote clipboard, once each time it changes.
    pub fn take_clipboard(&self) -> Option<String> {
        self.clipboard.lock().take()
    }

    pub fn ctrl_alt_del(&self) {
        for (sym, code) in super::keys::CTRL_ALT_DEL {
            self.key(true, sym, code);
        }
        for (sym, code) in super::keys::CTRL_ALT_DEL.iter().rev() {
            self.key(false, *sym, *code);
        }
    }

    /// Types text with key presses (for guests without a clipboard agent).
    pub fn type_text(&self, text: &str) {
        let (shift_sym, shift_code) = (0xffe1, 0x2a);
        for (sym, code, shift) in super::keys::type_text(text) {
            if shift {
                self.key(true, shift_sym, shift_code);
            }
            self.key(true, sym, code);
            self.key(false, sym, code);
            if shift {
                self.key(false, shift_sym, shift_code);
            }
        }
    }

    /// The whole screen again (after a texture was lost).
    pub fn refresh(&self) {
        let (w, h, _) = self.size();
        self.send(&update_request(false, 0, 0, w as u16, h as u16));
    }

    /// Asks for one pixel at once: the time until the answer is the latency.
    pub fn ping(&self) {
        let mut g = self.ping_at.lock();
        if g.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        *g = Some(Instant::now());
        drop(g);
        self.send(&update_request(false, 0, 0, 1, 1));
    }

    /// The last measured round trip, ms.
    pub fn latency_ms(&self) -> Option<u32> {
        let v = self.latency.load(Ordering::Relaxed);
        (v != u32::MAX).then_some(v)
    }

    pub fn close(&self) {
        self.closing.store(true, Ordering::Relaxed);
        if let Some(w) = self.writer.lock().take() {
            w.shutdown();
        }
    }
}

struct Counting<'a> {
    inner: Stream,
    count: &'a AtomicU64,
}

impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

struct CombinedRw<'a, R: Read, W: Write> {
    r: &'a mut R,
    w: &'a mut W,
}
impl<R: Read, W: Write> Read for CombinedRw<'_, R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.r.read(buf)
    }
}
impl<R: Read, W: Write> Write for CombinedRw<'_, R, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor as IoCursor;

    /// A server's side of the conversation and what the client wrote.
    struct Fake {
        input: IoCursor<Vec<u8>>,
        output: Vec<u8>,
    }
    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }
    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn server_init(w: u16, h: u16, name: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        v.extend_from_slice(&(name.len() as u32).to_be_bytes());
        v.extend_from_slice(name.as_bytes());
        v
    }

    fn fake(input: Vec<u8>) -> Fake {
        Fake { input: IoCursor::new(input), output: Vec::new() }
    }

    fn pw(p: &str) -> Credentials {
        Credentials { username: None, password: Some(p.into()) }
    }

    #[test]
    fn handshake_38_none() {
        let mut input = b"RFB 003.008\n".to_vec();
        input.extend_from_slice(&[2, 2, 1]); // types: VNC auth, None
        input.extend_from_slice(&0u32.to_be_bytes()); // SecurityResult OK
        input.extend(server_init(720, 400, "QEMU (web)"));
        let mut f = fake(input);
        let init = handshake(&mut f, &Credentials::default(), true).unwrap();
        assert_eq!((init.width, init.height, init.name.as_str(), init.minor, init.security), (720, 400, "QEMU (web)", 8, 1));
        assert_eq!(init.format.shift_check(), (16, 8, 0));
        assert_eq!(f.output, b"RFB 003.008\n\x01\x01");
    }

    impl PixelFormat {
        fn shift_check(&self) -> (u8, u8, u8) {
            (self.rshift, self.gshift, self.bshift)
        }
    }

    #[test]
    fn handshake_vnc_auth_and_refusals() {
        // VNC authentication: 16 bytes of challenge, the DES answer
        let mut input = b"RFB 003.008\n".to_vec();
        input.extend_from_slice(&[1, 2]);
        input.extend_from_slice(&[7u8; 16]);
        input.extend_from_slice(&0u32.to_be_bytes());
        input.extend(server_init(640, 480, "x"));
        let mut f = fake(input);
        let init = handshake(&mut f, &pw("secret"), false).unwrap();
        assert_eq!(init.security, 2);
        assert_eq!(&f.output[12..13], &[2]);
        assert_eq!(&f.output[13..29], &vnc_auth_response("secret", &[7u8; 16])[..]);
        assert_eq!(f.output[29], 0); // not shared
        // 3.3
        let mut input = b"RFB 003.003\n".to_vec();
        input.extend_from_slice(&1u32.to_be_bytes());
        input.extend(server_init(640, 480, "x"));
        let mut f = fake(input);
        assert_eq!(handshake(&mut f, &Credentials::default(), true).unwrap().minor, 3);
        assert_eq!(f.output, b"RFB 003.003\n\x01");
        // refused, password missing, wrong password, not VNC
        let mut input = b"RFB 003.008\n".to_vec();
        input.push(0);
        input.extend_from_slice(&4u32.to_be_bytes());
        input.extend_from_slice(b"busy");
        assert_eq!(handshake(&mut fake(input), &Credentials::default(), true).err().unwrap(), "VNC refused: busy");
        let mut input = b"RFB 003.008\n".to_vec();
        input.extend_from_slice(&[1, 2]);
        assert!(handshake(&mut fake(input), &Credentials::default(), true).err().unwrap().contains("asks for a password"));
        let mut input = b"RFB 003.008\n".to_vec();
        input.extend_from_slice(&[1, 2]);
        input.extend_from_slice(&[0u8; 16]);
        input.extend_from_slice(&1u32.to_be_bytes());
        input.extend_from_slice(&6u32.to_be_bytes());
        input.extend_from_slice(b"denied");
        assert!(handshake(&mut fake(input), &pw("x"), true).err().unwrap().starts_with("Wrong VNC password"));
        assert!(handshake(&mut fake(b"SSH-2.0-OpenSSH".to_vec()), &Credentials::default(), true).is_err());
        // what is offered decides
        assert_eq!(choose_security(&[19, 2], &pw("a")).unwrap(), 2);
        assert!(choose_security(&[19], &pw("a")).unwrap_err().contains("VeNCrypt"));
        assert!(choose_security(&[30], &pw("a")).unwrap_err().contains("Mac"));
        assert_eq!(choose_security(&[30, 2], &Credentials { username: Some("me".into()), password: Some("a".into()) }).unwrap(), 30);
    }

    #[test]
    fn apple_remote_desktop() {
        use aes::cipher::{Array, BlockCipherDecrypt, KeyInit};
        use md5::Digest;
        use num_bigint::BigUint;
        // a small group, both sides computed here: the server can decrypt what the client sent
        let prime: Vec<u8> = BigUint::parse_bytes(b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF", 16).unwrap().to_bytes_be();
        let len = prime.len();
        let server_priv = BigUint::from(123456789u64);
        let p = BigUint::from_bytes_be(&prime);
        let server_pub = BigUint::from(2u32).modpow(&server_priv, &p).to_bytes_be();
        let client_priv = vec![0x42u8; len];
        let out = ard_response(2, &prime, &server_pub, &client_priv, "alice", "pa55", &[0x11; 128]);
        assert_eq!(out.len(), 128 + len);
        let client_pub = BigUint::from_bytes_be(&out[128..]);
        let mut shared = client_pub.modpow(&server_priv, &p).to_bytes_be();
        while shared.len() < len {
            shared.insert(0, 0);
        }
        let key: [u8; 16] = md5::Md5::digest(&shared).into();
        let c = aes::Aes128::new(&Array::from(key));
        let mut plain = Vec::new();
        for chunk in out[..128].chunks_exact(16) {
            let mut b = Array::from(<[u8; 16]>::try_from(chunk).unwrap());
            c.decrypt_block(&mut b);
            plain.extend_from_slice(&b);
        }
        assert_eq!(&plain[..6], b"alice\0");
        assert_eq!(&plain[64..69], b"pa55\0");
        assert_eq!(plain[70], 0x11);
    }

    #[test]
    fn des_known_answer() {
        // FIPS 81 / the classic test vector: key 133457799BBCDFF1, plaintext 0123456789ABCDEF
        let k = des_subkeys(0x133457799BBCDFF1);
        assert_eq!(des_encrypt(0x0123456789ABCDEF, &k), 0x85E813540F0AB405);
        assert_eq!(vnc_auth_response("", &[0u8; 16]).len(), 16);
    }

    #[test]
    fn messages() {
        assert_eq!(key_event(true, 0xff0d), vec![4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(qemu_key_event(false, 0x61, 0x1e), vec![255, 0, 0, 0, 0, 0, 0, 0x61, 0, 0, 0, 0x1e]);
        assert_eq!(pointer_event(1, 300, 2), vec![5, 1, 1, 44, 0, 2]);
        assert_eq!(update_request(true, 0, 0, 800, 600), vec![3, 1, 0, 0, 0, 0, 3, 32, 2, 88]);
        assert_eq!(&set_encodings(&[0, -223])[..], &[2, 0, 0, 2, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0x21]);
        assert_eq!(client_cut_text("hé€"), vec![6, 0, 0, 0, 0, 0, 0, 3, b'h', 0xe9, b'?']);
        assert_eq!(set_pixel_format().len(), 20);
        let c = VncConfig { compress: Some(3), quality: Some(7), encodings: vec![ENC_ZRLE], ..Default::default() };
        assert_eq!(c.encoding_list(), vec![ENC_ZRLE, ENC_RAW, ENC_DESKTOP_SIZE, ENC_EXT_DESKTOP_SIZE, ENC_LAST_RECT, ENC_CURSOR, ENC_QEMU_EXT_KEY, -253, -25]);
        let c = VncConfig { depth: 16, quality: Some(7), cursor: false, scancodes: false, ..Default::default() };
        assert_eq!(c.encoding_list(), vec![ENC_TIGHT, ENC_ZRLE, ENC_COPYRECT, ENC_RAW, ENC_DESKTOP_SIZE, ENC_EXT_DESKTOP_SIZE, ENC_LAST_RECT]);
    }

    #[test]
    fn pixel_formats() {
        let p16 = PixelFormat::for_depth(16);
        assert_eq!(p16.message(), vec![0, 0, 0, 0, 16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 0, 0, 0]);
        // pure red in RGB565 little endian: 0xF800
        assert_eq!(p16.rgb(&[0x00, 0xf8]), [255, 0, 0]);
        assert_eq!(p16.rgb(&[0xe0, 0x07]), [0, 255, 0]);
        let p8 = PixelFormat::for_depth(8);
        assert_eq!(p8.rgb(&[0b1100_0000]), [0, 0, 255]);
        assert_eq!(p8.rgb(&[0b0000_0111]), [255, 0, 0]);
        let p24 = PixelFormat::for_depth(24);
        assert_eq!(p24.cpixel(), 3);
        assert_eq!(p16.cpixel(), 2);
        assert_eq!(p24.to_rgb(&[1, 2, 3, 0, 4, 5, 6, 0], 4), vec![1, 2, 3, 4, 5, 6]);
    }

    fn rect(x: u16, y: u16, w: u16, h: u16, enc: i32) -> Vec<u8> {
        let mut v = Vec::new();
        for n in [x, y, w, h] {
            v.extend_from_slice(&n.to_be_bytes());
        }
        v.extend_from_slice(&enc.to_be_bytes());
        v
    }

    #[test]
    fn raw_copyrect_resize_cut_cursor() {
        let fb = Mutex::new(Fb::default());
        fb.lock().resize(4, 2);
        let mut msg = vec![0, 0, 0, 4];
        msg.extend(rect(0, 0, 2, 1, ENC_RAW));
        msg.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        msg.extend(rect(2, 1, 2, 1, ENC_COPYRECT));
        msg.extend_from_slice(&[0, 0, 0, 0]);
        msg.extend(rect(0, 0, 0, 0, ENC_QEMU_EXT_KEY));
        // a 2x1 cursor, hot spot (1, 0): one pixel shown
        msg.extend(rect(1, 0, 2, 1, ENC_CURSOR));
        msg.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0, 0b1000_0000]);
        let mut d = Decoder::default();
        let ev = d.read_message(&mut IoCursor::new(msg), &fb).unwrap();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], Event::Cursor(Cursor { width: 2, height: 1, hot_x: 1, hot_y: 0, rgba: vec![255, 0, 0, 255, 0, 255, 0, 0] }));
        assert!(d.ext_keys);
        {
            let f = fb.lock();
            assert_eq!(&f.pixels[0..8], &[10, 20, 30, 255, 40, 50, 60, 255]);
            let off = (4 + 2) * 4;
            assert_eq!(&f.pixels[off..off + 8], &[10, 20, 30, 255, 40, 50, 60, 255]);
        }
        let mut msg = vec![0, 0, 0, 1];
        msg.extend(rect(0, 0, 1024, 768, ENC_DESKTOP_SIZE));
        let ev = d.read_message(&mut IoCursor::new(msg), &fb).unwrap();
        assert_eq!(ev[0], Event::Resized(1024, 768));
        assert_eq!(fb.lock().pixels.len(), 1024 * 768 * 4);
        let mut msg = vec![0, 0, 0, 1];
        msg.extend(rect(0, 0, 800, 600, ENC_EXT_DESKTOP_SIZE));
        msg.extend_from_slice(&[1, 0, 0, 0]);
        msg.extend_from_slice(&[0; 16]);
        d.read_message(&mut IoCursor::new(msg), &fb).unwrap();
        assert_eq!(fb.lock().width, 800);
        let mut msg = vec![3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'];
        msg.extend_from_slice(&[2]);
        let mut c = IoCursor::new(msg);
        assert_eq!(d.read_message(&mut c, &fb).unwrap(), vec![Event::Clipboard("hi".into())]);
        assert_eq!(d.read_message(&mut c, &fb).unwrap(), vec![Event::Bell]);
        // 16-bit raw
        let mut d16 = Decoder::new(PixelFormat::for_depth(16));
        let fb = Mutex::new(Fb::default());
        fb.lock().resize(2, 1);
        let mut msg = vec![0, 0, 0, 1];
        msg.extend(rect(0, 0, 2, 1, ENC_RAW));
        msg.extend_from_slice(&[0x00, 0xf8, 0x1f, 0x00]);
        d16.read_message(&mut IoCursor::new(msg), &fb).unwrap();
        assert_eq!(&fb.lock().pixels[..8], &[255, 0, 0, 255, 0, 0, 255, 255]);
    }

    fn zlib(raw: &[u8]) -> Vec<u8> {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        enc.flush().unwrap();
        enc.get_ref().clone()
    }

    #[test]
    fn zrle() {
        // a 66x2 rectangle: two tiles across (64x2 and 2x2)
        let mut raw = Vec::new();
        raw.push(1); // tile 1: solid
        raw.extend_from_slice(&[1, 2, 3]);
        raw.push(2); // tile 2: 2-colour palette, 1 bit per pixel, rows padded to a byte
        raw.extend_from_slice(&[9, 9, 9, 7, 7, 7]);
        raw.extend_from_slice(&[0b0100_0000, 0b1000_0000]);
        let z = zlib(&raw);
        let mut msg = vec![0, 0, 0, 1];
        msg.extend(rect(0, 0, 66, 2, ENC_ZRLE));
        msg.extend_from_slice(&(z.len() as u32).to_be_bytes());
        msg.extend_from_slice(&z);
        let fb = Mutex::new(Fb::default());
        fb.lock().resize(66, 2);
        Decoder::default().read_message(&mut IoCursor::new(msg), &fb).unwrap();
        let f = fb.lock();
        let px = |x: usize, y: usize| f.pixels[(y * 66 + x) * 4..(y * 66 + x) * 4 + 3].to_vec();
        assert_eq!(px(0, 0), vec![1, 2, 3]);
        assert_eq!(px(63, 1), vec![1, 2, 3]);
        assert_eq!(px(64, 0), vec![9, 9, 9]);
        assert_eq!(px(65, 0), vec![7, 7, 7]);
        assert_eq!(px(64, 1), vec![7, 7, 7]);
        assert_eq!(px(65, 1), vec![9, 9, 9]);
    }

    #[test]
    fn zrle_rle() {
        let pf = PixelFormat::for_depth(24);
        let mut fb = Fb::default();
        fb.resize(5, 1);
        // plain RLE: colour A run 3 (byte 2), colour B run 2 (byte 1)
        let data = [128, 1, 1, 1, 2, 5, 5, 5, 1];
        zrle_tiles(&data, &mut fb, &pf, 0, 0, 5, 1).unwrap();
        assert_eq!(&fb.pixels[8..12], &[1, 1, 1, 255]);
        assert_eq!(&fb.pixels[12..16], &[5, 5, 5, 255]);
        // palette RLE: two colours; index 0 single, index 1 with run 4
        let mut fb = Fb::default();
        fb.resize(5, 1);
        let data = [130, 1, 1, 1, 2, 2, 2, 0x00, 0x81, 3];
        zrle_tiles(&data, &mut fb, &pf, 0, 0, 5, 1).unwrap();
        assert_eq!(&fb.pixels[0..4], &[1, 1, 1, 255]);
        assert_eq!(&fb.pixels[16..20], &[2, 2, 2, 255]);
        assert!(zrle_tiles(&[0], &mut fb, &pf, 0, 0, 5, 1).is_err());
    }

    #[test]
    fn tight() {
        let fb = Mutex::new(Fb::default());
        fb.lock().resize(8, 2);
        let mut d = Decoder::default();
        let mut msg = vec![0, 0, 0, 4];
        // fill
        msg.extend(rect(0, 0, 8, 2, ENC_TIGHT));
        msg.extend_from_slice(&[0x80, 9, 8, 7]);
        // basic, copy filter, 2 pixels (6 bytes < 12: not compressed)
        msg.extend(rect(0, 0, 2, 1, ENC_TIGHT));
        msg.extend_from_slice(&[0x00, 1, 2, 3, 4, 5, 6]);
        // palette of 2, 8x1: one byte of bits, uncompressed
        msg.extend(rect(0, 1, 8, 1, ENC_TIGHT));
        msg.extend_from_slice(&[0x40 | 0x10, 1, 1, 10, 10, 10, 20, 20, 20, 0b1010_0000]);
        // copy filter, 4 pixels = 12 bytes: zlib on stream 2, with a compact length
        let raw: Vec<u8> = (0..12).collect();
        let z = zlib(&raw);
        msg.extend(rect(4, 0, 4, 1, ENC_TIGHT));
        msg.push(0x20);
        msg.push(z.len() as u8);
        msg.extend_from_slice(&z);
        d.read_message(&mut IoCursor::new(msg), &fb).unwrap();
        let f = fb.lock();
        let px = |x: usize, y: usize| f.pixels[(y * 8 + x) * 4..(y * 8 + x) * 4 + 3].to_vec();
        assert_eq!(px(0, 0), vec![1, 2, 3]);
        assert_eq!(px(1, 0), vec![4, 5, 6]);
        assert_eq!(px(2, 0), vec![9, 8, 7]);
        assert_eq!(px(4, 0), vec![0, 1, 2]);
        assert_eq!(px(7, 0), vec![9, 10, 11]);
        assert_eq!(px(0, 1), vec![20, 20, 20]);
        assert_eq!(px(1, 1), vec![10, 10, 10]);
        assert_eq!(px(2, 1), vec![20, 20, 20]);
        assert_eq!(px(7, 1), vec![10, 10, 10]);
        drop(f);
        // gradient: a 2x2 of differences
        let g = gradient(&PixelFormat::for_depth(24), &[10, 10, 10, 5, 5, 5, 3, 3, 3, 1, 1, 1], 3, 2, 2);
        // (0,0)=10; (1,0)=10+5=15; (0,1)=10+3=13; (1,1)=pred 13+15-10=18 → 19
        assert_eq!(g, vec![10, 10, 10, 15, 15, 15, 13, 13, 13, 19, 19, 19]);
        let mut c = IoCursor::new(vec![0x90, 0x4e]);
        assert_eq!(compact_len(&mut c).unwrap(), 0x10 | (0x4e << 7));
    }

    /// Against a real QEMU: NX_VNC_SOCK=/path/vnc.sock [NX_VNC_ENC=7] [NX_VNC_DEPTH=16] cargo test --bin neximus live_vnc -- --ignored
    #[test]
    #[ignore]
    fn live_vnc() {
        let path = std::env::var("NX_VNC_SOCK").expect("NX_VNC_SOCK");
        let s = Stream::unix(&path).unwrap();
        let enc: Vec<i32> = std::env::var("NX_VNC_ENC").ok().map(|e| e.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default();
        let depth: u8 = std::env::var("NX_VNC_DEPTH").ok().and_then(|d| d.parse().ok()).unwrap_or(24);
        let quality = std::env::var("NX_VNC_QUALITY").ok().and_then(|d| d.parse().ok());
        let v = Vnc::start(s, VncConfig { encodings: enc, depth, quality, ..Default::default() }, Arc::new(|| {}));
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until && !v.fb.lock().pixels.chunks_exact(4).any(|p| p[0] > 0 || p[1] > 0 || p[2] > 0) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(v.connected(), "{:?}", v.state.lock());
        let f = v.fb.lock();
        eprintln!("{}x{} {:?} ext_keys={}", f.width, f.height, f.name, v.ext_keys.load(Ordering::Relaxed));
        assert!(f.width > 0 && f.height > 0);
        assert!(f.pixels.chunks_exact(4).any(|p| p[0] > 0 || p[1] > 0 || p[2] > 0), "the screen is all black");
        if let Ok(out) = std::env::var("NX_VNC_DUMP") {
            crate::os::fs::write(out, &f.pixels).unwrap();
        }
        drop(f);
        v.ping();
        std::thread::sleep(Duration::from_millis(400));
        eprintln!("latency {:?} ms", v.latency_ms());
        v.key(true, 0xff0d, 0x1c);
        v.key(false, 0xff0d, 0x1c);
        v.pointer(1, 10, 10);
        v.pointer(0, 10, 10);
        std::thread::sleep(Duration::from_millis(300));
        assert!(v.connected());
        v.close();
    }
}
