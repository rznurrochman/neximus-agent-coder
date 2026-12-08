//! Encoders and decoders: Base64 (and files as data URIs), URL, HTML entities, JWT, GZip, Unicode escapes, hex dump.
use base64::Engine;
use std::io::{Read, Write};

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

pub fn base64_encode(data: &[u8], url_safe: bool) -> String {
    if url_safe {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
    } else {
        b64().encode(data)
    }
}

/// Decodes standard or URL-safe Base64, with or without padding; spaces and new lines are ignored.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut s: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(i) = s.find(";base64,") {
        s = s[i + 8..].to_string();
    }
    let s = s.replace('-', "+").replace('_', "/");
    let s = s.trim_end_matches('=');
    let pad = (4 - s.len() % 4) % 4;
    if pad == 3 {
        return Err("Not Base64: the length is wrong".into());
    }
    let s = format!("{s}{}", "=".repeat(pad));
    b64().decode(s.as_bytes()).map_err(|e| format!("Not Base64: {e}"))
}

/// Bytes as text: UTF-8 when it is, else a note and the hex dump.
pub fn bytes_text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => format!("(binary data, {} bytes, not UTF-8)\n\n{}", b.len(), hex_dump(b, 16)),
    }
}

pub fn mime_of(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "html" | "htm" => "text/html",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "xml" => "application/xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub fn data_uri(path: &str, data: &[u8]) -> String {
    format!("data:{};base64,{}", mime_of(path), b64().encode(data))
}

// ---------- URL ----------

pub fn url_encode(text: &str, form: bool) -> String {
    super::convert::pct_encode(text, form)
}

pub fn url_decode(text: &str, form: bool) -> String {
    super::convert::pct_decode(text, form)
}

// ---------- HTML entities ----------

const ENTITIES: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{a0}'), ("copy", '©'), ("reg", '®'),
    ("trade", '™'), ("hellip", '…'), ("mdash", '—'), ("ndash", '–'), ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'),
    ("rdquo", '”'), ("laquo", '«'), ("raquo", '»'), ("euro", '€'), ("pound", '£'), ("yen", '¥'), ("cent", '¢'), ("sect", '§'),
    ("deg", '°'), ("plusmn", '±'), ("times", '×'), ("divide", '÷'), ("micro", 'µ'), ("para", '¶'), ("middot", '·'),
    ("bull", '•'), ("larr", '←'), ("rarr", '→'), ("uarr", '↑'), ("darr", '↓'), ("harr", '↔'), ("hearts", '♥'), ("check", '✓'),
    ("frac12", '½'), ("frac14", '¼'), ("frac34", '¾'), ("sup2", '²'), ("sup3", '³'), ("iexcl", '¡'), ("iquest", '¿'),
    ("szlig", 'ß'), ("auml", 'ä'), ("ouml", 'ö'), ("uuml", 'ü'), ("Auml", 'Ä'), ("Ouml", 'Ö'), ("Uuml", 'Ü'), ("eacute", 'é'),
    ("egrave", 'è'), ("agrave", 'à'), ("ccedil", 'ç'), ("ntilde", 'ñ'), ("alpha", 'α'), ("beta", 'β'), ("pi", 'π'), ("infin", '∞'),
    ("ne", '≠'), ("le", '≤'), ("ge", '≥'), ("shy", '\u{ad}'), ("zwj", '\u{200d}'), ("ensp", '\u{2002}'), ("emsp", '\u{2003}'),
];

/// `all`: every character outside ASCII as a numeric entity too.
pub fn html_encode(text: &str, all: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if all && !c.is_ascii() => match ENTITIES.iter().find(|(_, x)| *x == c) {
                Some((n, _)) => out.push_str(&format!("&{n};")),
                None => out.push_str(&format!("&#{};", c as u32)),
            },
            c => out.push(c),
        }
    }
    out
}

pub fn html_decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(|c: char| c == ';' || c == '&' || c.is_whitespace()).map(|j| j + 1);
        let decoded = end.filter(|&j| rest.as_bytes()[j] == b';' && j < 40).and_then(|j| {
            let name = &rest[1..j];
            let c = if let Some(num) = name.strip_prefix('#') {
                let n = if let Some(h) = num.strip_prefix(['x', 'X']) { u32::from_str_radix(h, 16).ok() } else { num.parse().ok() };
                n.and_then(char::from_u32)
            } else {
                ENTITIES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
            };
            c.map(|c| (c, j + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------- JWT ----------

pub struct Jwt {
    pub header: String,
    pub payload: String,
    pub alg: String,
    /// (claim, seconds, readable date)
    pub dates: Vec<(String, i64, String)>,
    pub signature_hex: String,
    pub signed_part: String,
    pub signature: Vec<u8>,
}

fn pretty(json: &[u8]) -> String {
    let s = String::from_utf8_lossy(json).to_string();
    super::convert::json_format(&s, 2).unwrap_or(s)
}

pub fn jwt_decode(token: &str) -> Result<Jwt, String> {
    let token: String = token.trim().trim_start_matches("Bearer ").trim().chars().filter(|c| !c.is_whitespace()).collect();
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(format!("A JWT has 3 parts separated by dots; this has {}.", parts.len()));
    }
    let header = base64_decode(parts[0]).map_err(|e| format!("Header: {e}"))?;
    let payload = base64_decode(parts[1]).map_err(|e| format!("Payload: {e}"))?;
    let signature = if parts[2].is_empty() { Vec::new() } else { base64_decode(parts[2]).map_err(|e| format!("Signature: {e}"))? };
    let hv: serde_json::Value = serde_json::from_slice(&header).map_err(|_| "The header is not JSON".to_string())?;
    let pv: serde_json::Value = serde_json::from_slice(&payload).map_err(|_| "The payload is not JSON".to_string())?;
    let alg = hv.get("alg").and_then(|a| a.as_str()).unwrap_or("?").to_string();
    let now = super::timefmt::now_ms();
    let mut dates = Vec::new();
    for claim in ["iat", "nbf", "exp", "auth_time"] {
        if let Some(n) = pv.get(claim).and_then(|v| v.as_f64()) {
            let ms = (n * 1000.0) as i64;
            let mut s = format!("{} ({}, {})", super::timefmt::local_str(ms), super::timefmt::iso_utc(ms), super::timefmt::relative(ms, now));
            if claim == "exp" && ms < now {
                s.push_str("  EXPIRED");
            }
            if claim == "nbf" && ms > now {
                s.push_str("  NOT YET VALID");
            }
            dates.push((claim.to_string(), n as i64, s));
        }
    }
    Ok(Jwt {
        header: pretty(&header),
        payload: pretty(&payload),
        alg,
        dates,
        signature_hex: signature.iter().map(|b| format!("{b:02x}")).collect(),
        signed_part: format!("{}.{}", parts[0], parts[1]),
        signature,
    })
}

/// Checks an HS256 / HS384 / HS512 signature with a secret (`b64_secret`: the secret is Base64).
pub fn jwt_verify(jwt: &Jwt, secret: &str, b64_secret: bool) -> Result<bool, String> {
    let algo = match jwt.alg.as_str() {
        "HS256" => "SHA-256",
        "HS384" => "SHA-384",
        "HS512" => "SHA-512",
        other => return Err(format!("{other}: only HS256, HS384 and HS512 can be checked with a secret here.")),
    };
    let key = if b64_secret { base64_decode(secret)? } else { secret.as_bytes().to_vec() };
    let mac = super::gen::hmac(algo, &key, jwt.signed_part.as_bytes())?;
    Ok(mac.len() == jwt.signature.len() && openssl::memcmp::eq(&mac, &jwt.signature))
}

/// A new HS256 token for a payload (the tests).
#[cfg(test)]
pub fn jwt_sign_hs256(payload_json: &str, secret: &[u8]) -> Result<String, String> {
    let header = base64_encode(br#"{"alg":"HS256","typ":"JWT"}"#, true);
    let payload = base64_encode(payload_json.as_bytes(), true);
    let part = format!("{header}.{payload}");
    let mac = super::gen::hmac("SHA-256", secret, part.as_bytes())?;
    Ok(format!("{part}.{}", base64_encode(&mac, true)))
}

pub fn jwt_report(token: &str, secret: &str, b64_secret: bool) -> Result<String, String> {
    if token.trim().is_empty() {
        return Ok(String::new());
    }
    let j = jwt_decode(token)?;
    let mut out = format!("HEADER (algorithm {})\n{}\n\nPAYLOAD\n{}\n", j.alg, j.header, j.payload);
    if !j.dates.is_empty() {
        out.push_str("\nDATES\n");
        for (k, n, s) in &j.dates {
            out.push_str(&format!("  {k:<9} {n}  →  {s}\n"));
        }
    }
    out.push_str(&format!("\nSIGNATURE ({} bytes)\n  {}\n", j.signature.len(), if j.signature_hex.is_empty() { "(none)" } else { &j.signature_hex }));
    if !secret.is_empty() {
        match jwt_verify(&j, secret, b64_secret) {
            Ok(true) => out.push_str("\n✓ Signature valid for this secret\n"),
            Ok(false) => out.push_str("\n✗ Signature does NOT match this secret\n"),
            Err(e) => out.push_str(&format!("\n{e}\n")),
        }
    } else if j.alg.starts_with("HS") {
        out.push_str("\nType the secret to check the signature.\n");
    }
    Ok(out)
}

// ---------- GZip ----------

pub fn gzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(data).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if data.starts_with(&[0x1f, 0x8b]) {
        flate2::read::MultiGzDecoder::new(data).read_to_end(&mut out).map_err(|e| format!("Not GZip data: {e}"))?;
    } else if data.first().is_some_and(|b| b & 0x0f == 8) && data.len() > 1 && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0 {
        flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).map_err(|e| format!("Not zlib data: {e}"))?;
    } else {
        flate2::read::DeflateDecoder::new(data).read_to_end(&mut out).map_err(|e| format!("Not GZip / deflate data: {e}"))?;
    }
    Ok(out)
}

pub fn gzip_text(text: &str) -> Result<String, String> {
    let z = gzip(text.as_bytes())?;
    Ok(format!("{}\n\n({} bytes → {} bytes gzipped, {} Base64 characters)", b64().encode(&z), text.len(), z.len(), b64().encode(&z).len()))
}

pub fn gunzip_text(b64text: &str) -> Result<String, String> {
    let raw = base64_decode(b64text)?;
    Ok(bytes_text(&gunzip(&raw)?))
}

// ---------- Unicode escapes ----------

/// `all`: escape ASCII too (A). Characters past U+FFFF become surrogate pairs (as JSON and JavaScript write them).
pub fn unicode_escape(text: &str, all: bool, braces: bool) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let n = c as u32;
        if !all && (c.is_ascii() && !c.is_ascii_control() || c == '\n') {
            out.push(c);
        } else if braces {
            out.push_str(&format!("\\u{{{n:x}}}"));
        } else if n > 0xffff {
            let v = n - 0x10000;
            out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xd800 + (v >> 10), 0xdc00 + (v & 0x3ff)));
        } else {
            out.push_str(&format!("\\u{n:04x}"));
        }
    }
    out
}

/// Reads \uXXXX (with surrogate pairs), \u{X..}, \UXXXXXXXX, \xNN, and \n \t \r \\ \" \'.
pub fn unicode_unescape(text: &str) -> Result<String, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let hex = |s: &[char]| -> Option<u32> { u32::from_str_radix(&s.iter().collect::<String>(), 16).ok() };
    while i < chars.len() {
        if chars[i] != '\\' || i + 1 >= chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let k = chars[i + 1];
        match k {
            'u' if chars.get(i + 2) == Some(&'{') => {
                let end = chars[i + 3..].iter().position(|&c| c == '}').ok_or("\\u{ is not closed")? + i + 3;
                let n = hex(&chars[i + 3..end]).ok_or("Bad \\u{...}")?;
                out.push(char::from_u32(n).ok_or(format!("U+{n:X} is not a character"))?);
                i = end + 1;
            }
            'u' if i + 6 <= chars.len() => {
                let n = hex(&chars[i + 2..i + 6]).ok_or(format!("Bad escape at {i}"))?;
                i += 6;
                if (0xd800..0xdc00).contains(&n) && chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') && i + 6 <= chars.len() {
                    if let Some(lo) = hex(&chars[i + 2..i + 6]).filter(|lo| (0xdc00..0xe000).contains(lo)) {
                        let c = 0x10000 + ((n - 0xd800) << 10) + (lo - 0xdc00);
                        out.push(char::from_u32(c).unwrap_or('\u{fffd}'));
                        i += 6;
                        continue;
                    }
                }
                out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
            }
            'U' if i + 10 <= chars.len() => {
                let n = hex(&chars[i + 2..i + 10]).ok_or(format!("Bad escape at {i}"))?;
                out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                i += 10;
            }
            'x' if i + 4 <= chars.len() => {
                let n = hex(&chars[i + 2..i + 4]).ok_or(format!("Bad escape at {i}"))?;
                out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                i += 4;
            }
            'n' => {
                out.push('\n');
                i += 2;
            }
            't' => {
                out.push('\t');
                i += 2;
            }
            'r' => {
                out.push('\r');
                i += 2;
            }
            '0' => {
                out.push('\0');
                i += 2;
            }
            '\\' | '"' | '\'' | '/' => {
                out.push(k);
                i += 2;
            }
            _ => {
                out.push('\\');
                i += 1;
            }
        }
    }
    Ok(out)
}

/// The code points of a text, one per line.
pub fn code_points(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut utf8 = [0u8; 4];
            let bytes: Vec<String> = c.encode_utf8(&mut utf8).bytes().map(|b| format!("{b:02X}")).collect();
            let shown = if c.is_control() { format!("{:?}", c) } else { c.to_string() };
            format!("{shown}\tU+{:04X}\tUTF-8 {}\t&#{};", c as u32, bytes.join(" "), c as u32)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------- hex dump ----------

/// As `xxd`: offset, the bytes in hex, the printable characters.
pub fn hex_dump(data: &[u8], width: usize) -> String {
    let width = width.clamp(4, 64);
    let mut out = String::new();
    for (i, chunk) in data.chunks(width).enumerate() {
        out.push_str(&format!("{:08x}  ", i * width));
        for j in 0..width {
            match chunk.get(j) {
                Some(b) => out.push_str(&format!("{b:02x} ")),
                None => out.push_str("   "),
            }
            if j % 8 == 7 && j + 1 < width {
                out.push(' ');
            }
        }
        out.push(' ');
        for b in chunk {
            out.push(if (0x20..0x7f).contains(b) { *b as char } else { '.' });
        }
        out.push('\n');
    }
    out
}

/// Bytes from a hex text (a dump too: offsets and the character column are skipped).
pub fn hex_parse(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut line = line.trim();
        // a dump line: "00000000  48 65 ...  He.."
        if let Some((off, rest)) = line.split_once("  ") {
            if off.len() >= 6 && off.chars().all(|c| c.is_ascii_hexdigit()) {
                line = rest;
                // the character column holds as many characters as there are bytes before it
                let chars: Vec<(usize, char)> = line.char_indices().collect();
                for n in (1..=64usize.min(chars.len().saturating_sub(1))).rev() {
                    let cut = chars[chars.len() - n].0;
                    let toks: Vec<&str> = line[..cut].split_whitespace().collect();
                    if toks.len() == n && toks.iter().all(|t| t.len() == 2 && t.chars().all(|c| c.is_ascii_hexdigit())) && line[..cut].ends_with("  ") {
                        line = &line[..cut];
                        break;
                    }
                }
            }
        }
        let clean: String = line.replace("0x", "").chars().filter(|c| c.is_ascii_hexdigit()).collect();
        if !clean.len().is_multiple_of(2) {
            return Err("An odd number of hex digits".into());
        }
        for i in (0..clean.len()).step_by(2) {
            out.push(u8::from_str_radix(&clean[i..i + 2], 16).map_err(|e| e.to_string())?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_data_uri() {
        assert_eq!(base64_encode(b"hello?>", false), "aGVsbG8/Pg==");
        assert_eq!(base64_encode(b"hello?>", true), "aGVsbG8_Pg");
        assert_eq!(base64_decode("aGVsbG8_Pg").unwrap(), b"hello?>");
        assert_eq!(base64_decode("aGVs\nbG8/Pg==").unwrap(), b"hello?>");
        assert!(base64_decode("a").is_err());
        assert_eq!(data_uri("x.png", &[1, 2, 3]), "data:image/png;base64,AQID");
        assert_eq!(base64_decode("data:image/png;base64,AQID").unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn html_and_url() {
        assert_eq!(html_encode("<a href=\"x\">Tom & Jerry's</a>", false), "&lt;a href=&quot;x&quot;&gt;Tom &amp; Jerry&#39;s&lt;/a&gt;");
        assert_eq!(html_encode("café ✓ 😀", true), "caf&eacute; &check; &#128512;");
        assert_eq!(html_decode("&lt;b&gt; &amp;amp; &#x41;&#66; &copy; &bogus; & x"), "<b> &amp; AB © &bogus; & x");
        assert_eq!(url_encode("a b&c/é", false), "a%20b%26c%2F%C3%A9");
        assert_eq!(url_decode("a+b%26c", true), "a b&c");
    }

    #[test]
    fn jwt_decode_and_verify() {
        let token = jwt_sign_hs256(r#"{"sub":"42","iat":1516239022,"exp":1516242622}"#, b"secret").unwrap();
        let j = jwt_decode(&token).unwrap();
        assert_eq!(j.alg, "HS256");
        assert!(j.payload.contains("\"sub\": \"42\""));
        assert_eq!(j.dates.len(), 2);
        assert!(j.dates[1].2.contains("2018-01-18T02:30:22.000Z") && j.dates[1].2.contains("EXPIRED"));
        assert!(jwt_verify(&j, "secret", false).unwrap());
        assert!(!jwt_verify(&j, "wrong", false).unwrap());
        // the well-known example of jwt.io (secret "your-256-bit-secret")
        let io = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert!(jwt_verify(&jwt_decode(io).unwrap(), "your-256-bit-secret", false).unwrap());
        assert!(jwt_report(io, "", false).unwrap().contains("John Doe"));
        assert!(jwt_decode("a.b").is_err());
    }

    #[test]
    fn gzip_round_trip() {
        let text = "hello hello hello hello ✓";
        let z = gzip(text.as_bytes()).unwrap();
        assert_eq!(&z[..2], &[0x1f, 0x8b]);
        assert_eq!(gunzip(&z).unwrap(), text.as_bytes());
        let b = base64_encode(&z, false);
        assert_eq!(gunzip_text(&b).unwrap(), text);
        assert!(gzip_text(text).unwrap().starts_with("H4sI"));
    }

    #[test]
    fn unicode_and_hex() {
        assert_eq!(unicode_escape("é😀a", false, false), "\\u00e9\\ud83d\\ude00a");
        assert_eq!(unicode_escape("é", false, true), "\\u{e9}");
        assert_eq!(unicode_unescape("\\u00e9\\ud83d\\ude00\\x41\\u{1F600}\\n").unwrap(), "é😀A😀\n");
        let d = hex_dump(b"Hello, world!\x00\x01", 8);
        assert_eq!(d, "00000000  48 65 6c 6c 6f 2c 20 77  Hello, w\n00000008  6f 72 6c 64 21 00 01     orld!..\n");
        assert_eq!(hex_parse(&d).unwrap(), b"Hello, world!\x00\x01");
        assert_eq!(hex_parse("de ad BE EF 0x01").unwrap(), vec![0xde, 0xad, 0xbe, 0xef, 1]);
    }
}
