//! A small raster canvas for the PNG export of the ER diagram: filled and outlined boxes, thick lines, triangles
//! and text in a 5×7 bitmap font (ASCII; anything else is drawn as "?"), scaled by whole pixels, written as a
//! PNG (RGB, zlib through flate2, CRC32 of sqlcore::transfer). Raven has no way to render a widget to an image.
use crate::views::sql::sqlcore::transfer::crc32;
use std::io::Write;

pub type Rgb = [u8; 3];

/// Columns of the glyphs of ' ' to '~', the lowest bit at the top.
const FONT: [[u8; 5]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00], [0x00, 0x00, 0x5F, 0x00, 0x00], [0x00, 0x07, 0x00, 0x07, 0x00], [0x14, 0x7F, 0x14, 0x7F, 0x14],
    [0x24, 0x2A, 0x7F, 0x2A, 0x12], [0x23, 0x13, 0x08, 0x64, 0x62], [0x36, 0x49, 0x55, 0x22, 0x50], [0x00, 0x05, 0x03, 0x00, 0x00],
    [0x00, 0x1C, 0x22, 0x41, 0x00], [0x00, 0x41, 0x22, 0x1C, 0x00], [0x08, 0x2A, 0x1C, 0x2A, 0x08], [0x08, 0x08, 0x3E, 0x08, 0x08],
    [0x00, 0x50, 0x30, 0x00, 0x00], [0x08, 0x08, 0x08, 0x08, 0x08], [0x00, 0x60, 0x60, 0x00, 0x00], [0x20, 0x10, 0x08, 0x04, 0x02],
    [0x3E, 0x51, 0x49, 0x45, 0x3E], [0x00, 0x42, 0x7F, 0x40, 0x00], [0x42, 0x61, 0x51, 0x49, 0x46], [0x21, 0x41, 0x45, 0x4B, 0x31],
    [0x18, 0x14, 0x12, 0x7F, 0x10], [0x27, 0x45, 0x45, 0x45, 0x39], [0x3C, 0x4A, 0x49, 0x49, 0x30], [0x01, 0x71, 0x09, 0x05, 0x03],
    [0x36, 0x49, 0x49, 0x49, 0x36], [0x06, 0x49, 0x49, 0x29, 0x1E], [0x00, 0x36, 0x36, 0x00, 0x00], [0x00, 0x56, 0x36, 0x00, 0x00],
    [0x08, 0x14, 0x22, 0x41, 0x00], [0x14, 0x14, 0x14, 0x14, 0x14], [0x00, 0x41, 0x22, 0x14, 0x08], [0x02, 0x01, 0x51, 0x09, 0x06],
    [0x32, 0x49, 0x79, 0x41, 0x3E], [0x7E, 0x11, 0x11, 0x11, 0x7E], [0x7F, 0x49, 0x49, 0x49, 0x36], [0x3E, 0x41, 0x41, 0x41, 0x22],
    [0x7F, 0x41, 0x41, 0x22, 0x1C], [0x7F, 0x49, 0x49, 0x49, 0x41], [0x7F, 0x09, 0x09, 0x09, 0x01], [0x3E, 0x41, 0x49, 0x49, 0x7A],
    [0x7F, 0x08, 0x08, 0x08, 0x7F], [0x00, 0x41, 0x7F, 0x41, 0x00], [0x20, 0x40, 0x41, 0x3F, 0x01], [0x7F, 0x08, 0x14, 0x22, 0x41],
    [0x7F, 0x40, 0x40, 0x40, 0x40], [0x7F, 0x02, 0x0C, 0x02, 0x7F], [0x7F, 0x04, 0x08, 0x10, 0x7F], [0x3E, 0x41, 0x41, 0x41, 0x3E],
    [0x7F, 0x09, 0x09, 0x09, 0x06], [0x3E, 0x41, 0x51, 0x21, 0x5E], [0x7F, 0x09, 0x19, 0x29, 0x46], [0x46, 0x49, 0x49, 0x49, 0x31],
    [0x01, 0x01, 0x7F, 0x01, 0x01], [0x3F, 0x40, 0x40, 0x40, 0x3F], [0x1F, 0x20, 0x40, 0x20, 0x1F], [0x3F, 0x40, 0x38, 0x40, 0x3F],
    [0x63, 0x14, 0x08, 0x14, 0x63], [0x07, 0x08, 0x70, 0x08, 0x07], [0x61, 0x51, 0x49, 0x45, 0x43], [0x00, 0x7F, 0x41, 0x41, 0x00],
    [0x02, 0x04, 0x08, 0x10, 0x20], [0x00, 0x41, 0x41, 0x7F, 0x00], [0x04, 0x02, 0x01, 0x02, 0x04], [0x40, 0x40, 0x40, 0x40, 0x40],
    [0x00, 0x01, 0x02, 0x04, 0x00], [0x20, 0x54, 0x54, 0x54, 0x78], [0x7F, 0x48, 0x44, 0x44, 0x38], [0x38, 0x44, 0x44, 0x44, 0x20],
    [0x38, 0x44, 0x44, 0x48, 0x7F], [0x38, 0x54, 0x54, 0x54, 0x18], [0x08, 0x7E, 0x09, 0x01, 0x02], [0x0C, 0x52, 0x52, 0x52, 0x3E],
    [0x7F, 0x08, 0x04, 0x04, 0x78], [0x00, 0x44, 0x7D, 0x40, 0x00], [0x20, 0x40, 0x44, 0x3D, 0x00], [0x7F, 0x10, 0x28, 0x44, 0x00],
    [0x00, 0x41, 0x7F, 0x40, 0x00], [0x7C, 0x04, 0x18, 0x04, 0x78], [0x7C, 0x08, 0x04, 0x04, 0x78], [0x38, 0x44, 0x44, 0x44, 0x38],
    [0x7C, 0x14, 0x14, 0x14, 0x08], [0x08, 0x14, 0x14, 0x18, 0x7C], [0x7C, 0x08, 0x04, 0x04, 0x08], [0x48, 0x54, 0x54, 0x54, 0x20],
    [0x04, 0x3F, 0x44, 0x40, 0x20], [0x3C, 0x40, 0x40, 0x20, 0x7C], [0x1C, 0x20, 0x40, 0x20, 0x1C], [0x3C, 0x40, 0x30, 0x40, 0x3C],
    [0x44, 0x28, 0x10, 0x28, 0x44], [0x0C, 0x50, 0x50, 0x50, 0x3C], [0x44, 0x64, 0x54, 0x4C, 0x44], [0x00, 0x08, 0x36, 0x41, 0x00],
    [0x00, 0x00, 0x7F, 0x00, 0x00], [0x00, 0x41, 0x36, 0x08, 0x00], [0x08, 0x04, 0x08, 0x10, 0x08],
];

/// Width of a character cell in font pixels (5 and a space).
pub const ADVANCE: usize = 6;

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize, bg: Rgb) -> Canvas {
        let mut px = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            px.extend_from_slice(&bg);
        }
        Canvas { w, h, px }
    }

    fn put(&mut self, x: i64, y: i64, c: Rgb) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = (y as usize * self.w + x as usize) * 3;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }

    #[cfg(test)]
    pub fn pixel(&self, x: usize, y: usize) -> Rgb {
        let i = (y * self.w + x) * 3;
        [self.px[i], self.px[i + 1], self.px[i + 2]]
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgb) {
        let (x0, y0) = (x.round().max(0.0) as i64, y.round().max(0.0) as i64);
        let (x1, y1) = ((x + w).round().min(self.w as f32) as i64, (y + h).round().min(self.h as f32) as i64);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.put(xx, yy, c);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, c: Rgb) {
        self.fill_rect(x, y, w, t, c);
        self.fill_rect(x, y + h - t, w, t, c);
        self.fill_rect(x, y, t, h, c);
        self.fill_rect(x + w - t, y, t, h, c);
    }

    /// A line `t` pixels thick.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, c: Rgb) {
        let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        let steps = (len * 2.0).ceil().max(1.0) as usize;
        let r = (t / 2.0).max(0.5);
        for i in 0..=steps {
            let k = i as f32 / steps as f32;
            let (x, y) = (x0 + (x1 - x0) * k, y0 + (y1 - y0) * k);
            self.fill_rect(x - r, y - r, r * 2.0, r * 2.0, c);
        }
    }

    /// A cubic Bézier curve.
    pub fn curve(&mut self, p: [(f32, f32); 4], t: f32, c: Rgb) {
        let at = |k: f32| {
            let m = 1.0 - k;
            let (a, b, cc, d) = (m * m * m, 3.0 * m * m * k, 3.0 * m * k * k, k * k * k);
            (a * p[0].0 + b * p[1].0 + cc * p[2].0 + d * p[3].0, a * p[0].1 + b * p[1].1 + cc * p[2].1 + d * p[3].1)
        };
        let n = 48;
        let mut prev = at(0.0);
        for i in 1..=n {
            let q = at(i as f32 / n as f32);
            self.line(prev.0, prev.1, q.0, q.1, t, c);
            prev = q;
        }
    }

    pub fn triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), col: Rgb) {
        let (x0, x1) = (a.0.min(b.0).min(c.0).floor() as i64, a.0.max(b.0).max(c.0).ceil() as i64);
        let (y0, y1) = (a.1.min(b.1).min(c.1).floor() as i64, a.1.max(b.1).max(c.1).ceil() as i64);
        let edge = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let (e0, e1, e2) = (edge(a, b, fx, fy), edge(b, c, fx, fy), edge(c, a, fx, fy));
                if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                    self.put(x, y, col);
                }
            }
        }
    }

    /// A diamond (the key marks), filled or as an outline.
    pub fn diamond(&mut self, cx: f32, cy: f32, r: f32, fill: bool, c: Rgb) {
        if fill {
            self.triangle((cx - r, cy), (cx, cy - r), (cx + r, cy), c);
            self.triangle((cx - r, cy), (cx, cy + r), (cx + r, cy), c);
        } else {
            let t = (r / 3.0).max(1.0);
            self.line(cx - r, cy, cx, cy - r, t, c);
            self.line(cx, cy - r, cx + r, cy, t, c);
            self.line(cx + r, cy, cx, cy + r, t, c);
            self.line(cx, cy + r, cx - r, cy, t, c);
        }
    }

    /// Text with its top left corner at (x, y), each font pixel `scale` pixels wide; returns the width drawn.
    pub fn text(&mut self, x: f32, y: f32, s: &str, scale: usize, c: Rgb) -> f32 {
        let mut cx = x.round() as i64;
        let y = y.round() as i64;
        let k = scale.max(1) as i64;
        for ch in s.chars() {
            let code = ch as u32;
            let glyph = if (32..127).contains(&code) { FONT[(code - 32) as usize] } else { FONT[('?' as u32 - 32) as usize] };
            for (col, bits) in glyph.iter().enumerate() {
                for row in 0..7 {
                    if bits >> row & 1 == 1 {
                        for dy in 0..k {
                            for dx in 0..k {
                                self.put(cx + col as i64 * k + dx, y + row as i64 * k + dy, c);
                            }
                        }
                    }
                }
            }
            cx += ADVANCE as i64 * k;
        }
        (cx as f32) - x
    }

    /// The canvas as a PNG file.
    pub fn png(&self) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let crc = crc32(crc32(0, kind), data);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(self.w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(self.h as u32).to_be_bytes());
        // 8 bits a sample, RGB, deflate, no filter method, no interlace
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        for row in self.px.chunks(self.w * 3) {
            // filter "none" on every line
            let _ = z.write_all(&[0]);
            let _ = z.write_all(row);
        }
        let data = z.finish().unwrap_or_default();
        chunk(&mut out, b"IDAT", &data);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_er_png_writes_a_valid_file() {
        let mut c = Canvas::new(40, 20, [255, 255, 255]);
        c.fill_rect(2.0, 2.0, 10.0, 5.0, [255, 0, 0]);
        assert_eq!(c.pixel(5, 4), [255, 0, 0]);
        assert_eq!(c.pixel(20, 15), [255, 255, 255]);
        let w = c.text(14.0, 10.0, "Ab", 1, [0, 0, 0]);
        assert_eq!(w, 12.0);
        c.line(0.0, 19.0, 39.0, 19.0, 1.0, [0, 0, 255]);
        c.diamond(30.0, 5.0, 3.0, true, [0, 255, 0]);
        assert_eq!(c.pixel(30, 5), [0, 255, 0]);
        let png = c.png();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 40);
        // the IHDR checksum as zlib computes it
        let crc = u32::from_be_bytes(png[29..33].try_into().unwrap());
        assert_eq!(crc, crc32(0, &png[12..29]));
        // the pixels come back out of the IDAT stream
        let len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut raw = Vec::new();
        use std::io::Read;
        flate2::read::ZlibDecoder::new(&png[41..41 + len]).read_to_end(&mut raw).unwrap();
        assert_eq!(raw.len(), 20 * (1 + 40 * 3));
        let at = 4 * (1 + 40 * 3) + 1 + 5 * 3;
        assert_eq!(&raw[at..at + 3], &[255, 0, 0]);
        assert!(png.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }
}
