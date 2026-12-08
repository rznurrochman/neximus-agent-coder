//! Colours: parsing (HEX, rgb(), hsl(), hwb-less CSS names, oklch()), conversions (HEX / RGB / HSL / HSV / OKLab /
//! OKLCH) and the WCAG contrast ratio.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    /// 0..1, sRGB
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

const NAMES: &[(&str, &str)] = &[
    ("black", "000000"), ("white", "ffffff"), ("red", "ff0000"), ("green", "008000"), ("lime", "00ff00"), ("blue", "0000ff"),
    ("yellow", "ffff00"), ("cyan", "00ffff"), ("aqua", "00ffff"), ("magenta", "ff00ff"), ("fuchsia", "ff00ff"), ("gray", "808080"),
    ("grey", "808080"), ("silver", "c0c0c0"), ("maroon", "800000"), ("olive", "808000"), ("navy", "000080"), ("purple", "800080"),
    ("teal", "008080"), ("orange", "ffa500"), ("pink", "ffc0cb"), ("brown", "a52a2a"), ("gold", "ffd700"), ("indigo", "4b0082"),
    ("violet", "ee82ee"), ("coral", "ff7f50"), ("salmon", "fa8072"), ("tomato", "ff6347"), ("crimson", "dc143c"), ("khaki", "f0e68c"),
    ("rebeccapurple", "663399"), ("transparent", "00000000"),
];

fn num(s: &str, scale_pct: f64) -> Result<f64, String> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<f64>().map(|v| v / 100.0 * scale_pct).map_err(|_| format!("Bad number {s}"));
    }
    s.parse::<f64>().map_err(|_| format!("Bad number {s}"))
}

fn hue(s: &str) -> Result<f64, String> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("deg") {
        return num(v, 1.0);
    }
    if let Some(v) = s.strip_suffix("turn") {
        return num(v, 1.0).map(|t| t * 360.0);
    }
    if let Some(v) = s.strip_suffix("rad") {
        return num(v, 1.0).map(|r| r.to_degrees());
    }
    num(s, 1.0)
}

fn args(inner: &str) -> (Vec<String>, Option<String>) {
    let (main, alpha) = match inner.split_once('/') {
        Some((m, a)) => (m, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let parts: Vec<String> = main.split([',', ' ']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    if alpha.is_none() && parts.len() == 4 {
        let mut p = parts;
        let a = p.pop();
        return (p, a);
    }
    (parts, alpha)
}

pub fn parse(text: &str) -> Result<Rgba, String> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() {
        return Err("Type a colour: #3b82f6, rgb(59 130 246), hsl(217 91% 60%), oklch(62% 0.19 260)".into());
    }
    if let Some((_, hex)) = NAMES.iter().find(|(n, _)| *n == t) {
        return parse(&format!("#{hex}"));
    }
    let hexpart = t.strip_prefix('#').unwrap_or(&t);
    if hexpart.chars().all(|c| c.is_ascii_hexdigit()) && [3, 4, 6, 8].contains(&hexpart.len()) {
        let full: String = if hexpart.len() <= 4 { hexpart.chars().flat_map(|c| [c, c]).collect() } else { hexpart.to_string() };
        let v = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).unwrap() as f64 / 255.0;
        return Ok(Rgba { r: v(0), g: v(2), b: v(4), a: if full.len() == 8 { v(6) } else { 1.0 } });
    }
    let (fname, inner) = t.split_once('(').ok_or(format!("Not a colour: {text}"))?;
    let inner = inner.trim_end_matches(')');
    let (p, alpha) = args(inner);
    if p.len() != 3 {
        return Err(format!("{fname}() needs 3 values"));
    }
    let a = alpha.map(|a| num(&a, 1.0)).transpose()?.unwrap_or(1.0).clamp(0.0, 1.0);
    let c = match fname.trim() {
        "rgb" | "rgba" => Rgba { r: num(&p[0], 255.0)? / 255.0, g: num(&p[1], 255.0)? / 255.0, b: num(&p[2], 255.0)? / 255.0, a },
        "hsl" | "hsla" => {
            let (r, g, b) = hsl_to_rgb(hue(&p[0])?, num(&p[1], 100.0)? / 100.0, num(&p[2], 100.0)? / 100.0);
            Rgba { r, g, b, a }
        }
        "hsv" | "hsb" => {
            let (r, g, b) = hsv_to_rgb(hue(&p[0])?, num(&p[1], 100.0)? / 100.0, num(&p[2], 100.0)? / 100.0);
            Rgba { r, g, b, a }
        }
        "oklch" => {
            let l = num(&p[0], 1.0)?;
            let c = num(&p[1], 0.4)?;
            let (r, g, b) = oklch_to_rgb(l, c, hue(&p[2])?);
            Rgba { r, g, b, a }
        }
        "oklab" => {
            let (r, g, b) = oklab_to_rgb(num(&p[0], 1.0)?, num(&p[1], 0.4)?, num(&p[2], 0.4)?);
            Rgba { r, g, b, a }
        }
        other => return Err(format!("Unknown colour function {other}()")),
    };
    Ok(Rgba { r: c.r.clamp(0.0, 1.0), g: c.g.clamp(0.0, 1.0), b: c.b.clamp(0.0, 1.0), a: c.a })
}

pub fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0) / 360.0;
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

pub fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (r + m, g + m, b + m)
}

pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let (h, _, _) = rgb_to_hsl(r, g, b);
    (h, if max == 0.0 { 0.0 } else { (max - min) / max }, max)
}

fn to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(c: f64) -> f64 {
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

pub fn rgb_to_oklab(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (r, g, b) = (to_linear(r), to_linear(g), to_linear(b));
    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    (
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    )
}

pub fn oklab_to_rgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    (
        from_linear(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
        from_linear(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
        from_linear(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s),
    )
}

pub fn oklch_to_rgb(l: f64, c: f64, h: f64) -> (f64, f64, f64) {
    let hr = h.to_radians();
    oklab_to_rgb(l, c * hr.cos(), c * hr.sin())
}

pub fn rgb_to_oklch(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (l, a, bb) = rgb_to_oklab(r, g, b);
    let c = (a * a + bb * bb).sqrt();
    let h = if c < 1e-4 { 0.0 } else { bb.atan2(a).to_degrees().rem_euclid(360.0) };
    (l, c, h)
}

/// WCAG relative luminance.
pub fn luminance(c: &Rgba) -> f64 {
    0.2126 * to_linear(c.r) + 0.7152 * to_linear(c.g) + 0.0722 * to_linear(c.b)
}

pub fn contrast(a: &Rgba, b: &Rgba) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn hex(c: &Rgba) -> String {
    let base = format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b));
    if c.a < 1.0 { format!("{base}{:02x}", byte(c.a)) } else { base }
}

fn trim(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

fn alpha_suffix(a: f64) -> String {
    if a < 1.0 { format!(" / {}", trim(a, 3)) } else { String::new() }
}

pub fn formats(c: &Rgba) -> Vec<(&'static str, String)> {
    let (h, s, l) = rgb_to_hsl(c.r, c.g, c.b);
    let (hh, sv, v) = rgb_to_hsv(c.r, c.g, c.b);
    let (ol, oa, ob) = rgb_to_oklab(c.r, c.g, c.b);
    let (lc, cc, hc) = rgb_to_oklch(c.r, c.g, c.b);
    let a = alpha_suffix(c.a);
    vec![
        ("HEX", hex(c)),
        ("RGB", format!("rgb({} {} {}{a})", byte(c.r), byte(c.g), byte(c.b))),
        ("RGB (legacy)", if c.a < 1.0 { format!("rgba({}, {}, {}, {})", byte(c.r), byte(c.g), byte(c.b), trim(c.a, 3)) } else { format!("rgb({}, {}, {})", byte(c.r), byte(c.g), byte(c.b)) }),
        ("HSL", format!("hsl({} {}% {}%{a})", trim(h, 1), trim(s * 100.0, 1), trim(l * 100.0, 1))),
        ("HSV", format!("hsv({} {}% {}%)", trim(hh, 1), trim(sv * 100.0, 1), trim(v * 100.0, 1))),
        ("OKLCH", format!("oklch({}% {} {}{a})", trim(lc * 100.0, 2), trim(cc, 4), trim(hc, 2))),
        ("OKLab", format!("oklab({}% {} {}{a})", trim(ol * 100.0, 2), trim(oa, 4), trim(ob, 4))),
        ("Float", format!("{} {} {} {}", trim(c.r, 4), trim(c.g, 4), trim(c.b, 4), trim(c.a, 4))),
    ]
}

/// "AA ✓ AAA ✗" lines of WCAG 2.1 for a ratio.
pub fn wcag(ratio: f64) -> Vec<(&'static str, f64, bool)> {
    vec![("AA normal text", 4.5, ratio >= 4.5), ("AA large text", 3.0, ratio >= 3.0), ("AAA normal text", 7.0, ratio >= 7.0), ("AAA large text", 4.5, ratio >= 4.5), ("UI components", 3.0, ratio >= 3.0)]
}

pub fn report(fg: &str, bg: &str) -> Result<String, String> {
    let c = parse(fg)?;
    let mut out = String::new();
    for (k, v) in formats(&c) {
        out.push_str(&format!("{k:<13} {v}\n"));
    }
    out.push_str(&format!("{:<13} {}\n", "Luminance", trim(luminance(&c), 4)));
    if !bg.trim().is_empty() {
        let b = parse(bg)?;
        let r = contrast(&c, &b);
        out.push_str(&format!("\nContrast with {}: {}:1\n", hex(&b), trim(r, 2)));
        for (name, need, ok) in wcag(r) {
            out.push_str(&format!("  {} {name:<16} (needs {need}:1)\n", if ok { "✓" } else { "✗" }));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, e: f64) -> bool {
        (a - b).abs() < e
    }

    #[test]
    fn parse_forms() {
        assert_eq!(hex(&parse("#3B82F6").unwrap()), "#3b82f6");
        assert_eq!(hex(&parse("f0a").unwrap()), "#ff00aa");
        assert_eq!(hex(&parse("rgb(59, 130, 246)").unwrap()), "#3b82f6");
        assert_eq!(hex(&parse("rgb(59 130 246 / 50%)").unwrap()), "#3b82f680");
        assert_eq!(hex(&parse("hsl(0 100% 50%)").unwrap()), "#ff0000");
        assert_eq!(hex(&parse("hsla(120, 100%, 25%, 1)").unwrap()), "#008000");
        assert_eq!(hex(&parse("rebeccapurple").unwrap()), "#663399");
        assert!(parse("nope(1 2 3)").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn conversions() {
        let (h, s, l) = rgb_to_hsl(59.0 / 255.0, 130.0 / 255.0, 246.0 / 255.0);
        assert!(close(h, 217.2, 0.1) && close(s, 0.912, 0.001) && close(l, 0.598, 0.001));
        // OKLCH of pure red: 62.8% 0.2577 29.23
        let (l, c, h) = rgb_to_oklch(1.0, 0.0, 0.0);
        assert!(close(l, 0.628, 0.001) && close(c, 0.2577, 0.001) && close(h, 29.23, 0.05), "{l} {c} {h}");
        let back = parse("oklch(62.8% 0.2577 29.23)").unwrap();
        assert_eq!(hex(&back), "#ff0000");
        let (r, g, b) = hsv_to_rgb(240.0, 1.0, 1.0);
        assert_eq!((r, g, b), (0.0, 0.0, 1.0));
        let w = parse("white").unwrap();
        assert!(formats(&w).iter().any(|(k, v)| *k == "OKLCH" && v == "oklch(100% 0 0)"));
    }

    #[test]
    fn contrast_ratio() {
        let (b, w) = (parse("#000").unwrap(), parse("#fff").unwrap());
        assert!(close(contrast(&b, &w), 21.0, 1e-9));
        assert!(close(contrast(&parse("#777").unwrap(), &w), 4.48, 0.01));
        let r = report("#767676", "#ffffff").unwrap();
        assert!(r.contains("✓ AA normal text") && r.contains("✗ AAA normal text"), "{r}");
    }
}
