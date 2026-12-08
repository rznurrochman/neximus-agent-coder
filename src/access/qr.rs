//! QR codes (qrcodegen): the modules of a code, and the code as a PNG (black on white, a 4-module quiet zone).
use qrcodegen::{QrCode, QrCodeEcc};

pub struct Qr {
    pub size: usize,
    /// row by row, true = dark
    pub modules: Vec<bool>,
}

impl Qr {
    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }
}

pub fn encode(text: &str) -> Result<Qr, String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).map_err(|_| "The text is too long for a QR code.".to_string())?;
    let size = code.size() as usize;
    let mut modules = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            modules.push(code.get_module(x as i32, y as i32));
        }
    }
    Ok(Qr { size, modules })
}

/// The code as a grey PNG, `scale` pixels a module.
pub fn png(text: &str, scale: usize) -> Result<Vec<u8>, String> {
    let q = encode(text)?;
    let border = 4;
    let side = (q.size + border * 2) * scale;
    let mut px = vec![255u8; side * side];
    for y in 0..q.size {
        for x in 0..q.size {
            if q.dark(x, y) {
                for dy in 0..scale {
                    let row = (y + border) * scale + dy;
                    let start = row * side + (x + border) * scale;
                    px[start..start + scale].fill(0);
                }
            }
        }
    }
    super::png::encode(side as u32, side as u32, 1, &px)
}

/// The code as an SVG that follows the page's theme: dark modules in `currentColor`, no background, `border`
/// modules of quiet zone around it (one path, one module a unit of the viewBox).
pub fn svg(text: &str, border: usize) -> Result<String, String> {
    let q = encode(text)?;
    let side = q.size + border * 2;
    let mut path = String::with_capacity(q.size * q.size * 4);
    for y in 0..q.size {
        let mut x = 0;
        while x < q.size {
            if !q.dark(x, y) {
                x += 1;
                continue;
            }
            // a run of dark modules of a row is one rectangle
            let start = x;
            while x < q.size && q.dark(x, y) {
                x += 1;
            }
            path.push_str(&format!("M{} {}h{}v1h-{}z", start + border, y + border, x - start, x - start));
        }
    }
    Ok(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><path fill="currentColor" d="{path}"/></svg>"#
    ))
}
