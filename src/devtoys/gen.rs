//! Generators: UUID v4 / v7, ULID, NanoID, passwords, hashes and HMAC (OpenSSL), Lorem ipsum, random numbers and fake
//! people for tests. Randomness comes from the kernel (getrandom).

#[cfg(unix)]
use crate::os::posix::libc;
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    let mut filled = 0;
    while filled < n {
        #[cfg(unix)]
        let r = unsafe { libc::getrandom(b[filled..].as_mut_ptr() as *mut libc::c_void, n - filled, 0) };
        // (Windows: OpenSSL's generator, which takes the system's)
        #[cfg(windows)]
        let r = -1;
        if r <= 0 {
            // never expected on Linux; OpenSSL's generator as a fallback
            let _ = openssl::rand::rand_bytes(&mut b[filled..]);
            break;
        }
        filled += r as usize;
    }
    b
}

pub fn random_u64() -> u64 {
    u64::from_le_bytes(random_bytes(8).try_into().unwrap())
}

/// A uniform number in 0..n (no modulo bias).
pub fn below(n: u64) -> u64 {
    if n <= 1 {
        return 0;
    }
    let zone = u64::MAX - (u64::MAX % n);
    loop {
        let r = random_u64();
        if r < zone {
            return r % n;
        }
    }
}

fn pick<'a>(items: &[&'a str]) -> &'a str {
    items[below(items.len() as u64) as usize]
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn uuid_str(b: &[u8; 16]) -> String {
    let h = hex(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn uuid_v4() -> String {
    let mut b: [u8; 16] = random_bytes(16).try_into().unwrap();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    uuid_str(&b)
}

/// RFC 9562 version 7: 48 bits of Unix milliseconds, then random bits.
pub fn uuid_v7_at(ms: u64, rand: &[u8]) -> String {
    let mut b = [0u8; 16];
    b[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    b[6..].copy_from_slice(&rand[..10]);
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    uuid_str(&b)
}

pub fn uuid_v7() -> String {
    uuid_v7_at(super::timefmt::now_ms() as u64, &random_bytes(10))
}

/// What an id tells: its kind, version and, for UUID v7 and ULID, its time.
pub fn inspect_id(id: &str) -> Result<String, String> {
    let t = id.trim();
    let h: String = t.chars().filter(|c| *c != '-').collect();
    if h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        let version = &h[12..13];
        let variant = match u8::from_str_radix(&h[16..17], 16).unwrap_or(0) {
            0..=7 => "NCS (old)",
            8..=11 => "RFC 9562",
            12 | 13 => "Microsoft",
            _ => "reserved",
        };
        let mut out = format!("UUID version {version}, variant {variant}
");
        if let Some(ms) = id_time(t) {
            out.push_str(&format!("Time  {} ({})
", super::timefmt::local_str(ms), super::timefmt::iso_utc(ms)));
        }
        if version == "1" {
            out.push_str("(version 1: a time and the MAC address of the machine that made it)\n");
        }
        return Ok(out);
    }
    if t.len() == 26 {
        let ms = id_time(t).ok_or("Not a ULID (Crockford Base32)")?;
        return Ok(format!("ULID\nTime  {} ({})\n", super::timefmt::local_str(ms), super::timefmt::iso_utc(ms)));
    }
    Err("Not a UUID or a ULID".into())
}

/// The time inside a UUID v7 or a ULID.
pub fn id_time(id: &str) -> Option<i64> {
    let t = id.trim();
    let h: String = t.chars().filter(|c| *c != '-').collect();
    if h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit()) && h.as_bytes()[12] == b'7' {
        return i64::from_str_radix(&h[..12], 16).ok();
    }
    if t.len() == 26 && t.is_ascii() {
        let mut ms: i64 = 0;
        for c in t[..10].chars() {
            let v = CROCKFORD.find(c.to_ascii_uppercase())? as i64;
            ms = ms * 32 + v;
        }
        return Some(ms);
    }
    None
}

const CROCKFORD: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub fn ulid_at(ms: u64, rand: &[u8]) -> String {
    // 128 bits: 48 of time, 80 random, written as 26 characters of 5 bits
    let mut n: u128 = (ms as u128 & 0xffff_ffff_ffff) << 80;
    for (i, b) in rand[..10].iter().enumerate() {
        n |= (*b as u128) << (72 - 8 * i);
    }
    let alphabet = CROCKFORD.as_bytes();
    (0..26).map(|i| alphabet[((n >> (125 - 5 * i)) & 31) as usize] as char).collect()
}

pub fn ulid() -> String {
    ulid_at(super::timefmt::now_ms() as u64, &random_bytes(10))
}

pub const NANO_ALPHABET: &str = "_-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

pub fn nanoid(size: usize, alphabet: &str) -> String {
    let chars: Vec<char> = if alphabet.is_empty() { NANO_ALPHABET.chars().collect() } else { alphabet.chars().collect() };
    (0..size.clamp(1, 512)).map(|_| chars[below(chars.len() as u64) as usize]).collect()
}

/// `count` ids of a kind: "UUID v4", "UUID v7", "ULID", "NanoID".
pub fn ids(kind: &str, count: usize, upper: bool, hyphens: bool, nano_size: usize, nano_alphabet: &str) -> String {
    let mut out = Vec::new();
    for _ in 0..count.clamp(1, 10_000) {
        let mut s = match kind {
            "UUID v7" => uuid_v7(),
            "ULID" => ulid(),
            "NanoID" => nanoid(nano_size, nano_alphabet),
            _ => uuid_v4(),
        };
        if kind.starts_with("UUID") {
            if !hyphens {
                s = s.replace('-', "");
            }
            if upper {
                s = s.to_uppercase();
            }
        }
        out.push(s);
    }
    out.join("\n")
}

// ---------- passwords ----------

pub const SYMBOLS: &str = "!@#$%^&*()-_=+[]{};:,.<>?/~";
const AMBIGUOUS: &str = "Il1O0o|`'\"";

pub fn password(len: usize, lower: bool, upper: bool, digits: bool, symbols: bool, no_ambiguous: bool) -> Result<String, String> {
    let mut sets: Vec<Vec<char>> = Vec::new();
    let keep = |s: &str| -> Vec<char> { s.chars().filter(|c| !no_ambiguous || !AMBIGUOUS.contains(*c)).collect() };
    if lower {
        sets.push(keep("abcdefghijklmnopqrstuvwxyz"));
    }
    if upper {
        sets.push(keep("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    }
    if digits {
        sets.push(keep("0123456789"));
    }
    if symbols {
        sets.push(keep(SYMBOLS));
    }
    if sets.is_empty() {
        return Err("Choose at least one set of characters.".into());
    }
    let len = len.clamp(sets.len(), 1024);
    let all: Vec<char> = sets.iter().flatten().copied().collect();
    // one of each chosen set, the rest from all of them, then shuffled
    let mut out: Vec<char> = sets.iter().map(|s| s[below(s.len() as u64) as usize]).collect();
    while out.len() < len {
        out.push(all[below(all.len() as u64) as usize]);
    }
    for i in (1..out.len()).rev() {
        out.swap(i, below(i as u64 + 1) as usize);
    }
    Ok(out.into_iter().collect())
}

// ---------- hashes ----------

pub const HASHES: &[&str] = &["MD5", "SHA-1", "SHA-256", "SHA-384", "SHA-512"];

fn md(name: &str) -> Result<openssl::hash::MessageDigest, String> {
    Ok(match name {
        "MD5" => openssl::hash::MessageDigest::md5(),
        "SHA-1" => openssl::hash::MessageDigest::sha1(),
        "SHA-256" => openssl::hash::MessageDigest::sha256(),
        "SHA-384" => openssl::hash::MessageDigest::sha384(),
        "SHA-512" => openssl::hash::MessageDigest::sha512(),
        other => return Err(format!("Unknown hash {other}")),
    })
}

pub fn hash(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    openssl::hash::hash(md(name)?, data).map(|d| d.to_vec()).map_err(|e| e.to_string())
}

pub fn hmac(name: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let pkey = openssl::pkey::PKey::hmac(key).map_err(|e| e.to_string())?;
    let mut signer = openssl::sign::Signer::new(md(name)?, &pkey).map_err(|e| e.to_string())?;
    signer.update(data).map_err(|e| e.to_string())?;
    signer.sign_to_vec().map_err(|e| e.to_string())
}

/// Every hash of a file, read once in blocks (call it from a thread).
pub fn hash_file(path: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    use std::io::Read;
    let mut f = crate::os::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut hashers: Vec<(String, openssl::hash::Hasher)> =
        HASHES.iter().map(|n| Ok((n.to_string(), openssl::hash::Hasher::new(md(n)?).map_err(|e| e.to_string())?))).collect::<Result<_, String>>()?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        for (_, h) in hashers.iter_mut() {
            h.update(&buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    hashers.into_iter().map(|(n, mut h)| Ok((n, h.finish().map_err(|e| e.to_string())?.to_vec()))).collect()
}

/// The hash tool: every hash of the text (hex or Base64), or the HMAC of each with a key.
pub fn hash_report(text: &str, key: &str, upper: bool, base64: bool) -> Result<String, String> {
    let mut out = String::new();
    for name in HASHES {
        let d = if key.is_empty() { hash(name, text.as_bytes())? } else { hmac(name, key.as_bytes(), text.as_bytes())? };
        let mut s = if base64 { super::encode::base64_encode(&d, false) } else { hex(&d) };
        if upper && !base64 {
            s = s.to_uppercase();
        }
        let label = if key.is_empty() { name.to_string() } else { format!("HMAC-{name}") };
        out.push_str(&format!("{label:<13} {s}\n"));
    }
    Ok(out)
}

pub fn hex_of(b: &[u8]) -> String {
    hex(b)
}

// ---------- Lorem ipsum ----------

const LOREM: &[&str] = &[
    "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed", "do", "eiusmod", "tempor", "incididunt", "ut",
    "labore", "et", "dolore", "magna", "aliqua", "enim", "ad", "minim", "veniam", "quis", "nostrud", "exercitation", "ullamco",
    "laboris", "nisi", "aliquip", "ex", "ea", "commodo", "consequat", "duis", "aute", "irure", "in", "reprehenderit", "voluptate",
    "velit", "esse", "cillum", "fugiat", "nulla", "pariatur", "excepteur", "sint", "occaecat", "cupidatat", "non", "proident", "sunt",
    "culpa", "qui", "officia", "deserunt", "mollit", "anim", "id", "est", "laborum", "pellentesque", "habitant", "morbi", "tristique",
    "senectus", "netus", "malesuada", "fames", "ac", "turpis", "egestas", "vestibulum", "mauris", "vitae", "ultricies", "leo",
    "integer", "feugiat", "scelerisque", "varius", "tellus", "faucibus", "interdum", "posuere", "porta", "cras", "nibh", "lacus",
];

fn sentence(first: bool) -> String {
    let n = 6 + below(10) as usize;
    let mut words: Vec<String> = Vec::with_capacity(n);
    if first {
        words.extend(["lorem", "ipsum", "dolor", "sit", "amet"].iter().map(|s| s.to_string()));
    }
    while words.len() < n {
        words.push(pick(LOREM).to_string());
    }
    if n > 9 {
        let at = 3 + below((n - 5) as u64) as usize;
        words[at].push(',');
    }
    let mut s = words.join(" ");
    s[..1].make_ascii_uppercase();
    s.push('.');
    s
}

/// `unit`: "Paragraphs", "Sentences" or "Words". `classic`: starts with "Lorem ipsum dolor sit amet".
pub fn lorem(unit: &str, count: usize, classic: bool) -> String {
    let count = count.clamp(1, 1000);
    match unit {
        "Words" => {
            let mut w: Vec<&str> = Vec::new();
            if classic {
                w.extend(["lorem", "ipsum", "dolor", "sit", "amet"].iter().take(count));
            }
            while w.len() < count {
                w.push(pick(LOREM));
            }
            let mut s = w.join(" ");
            if let Some(f) = s.get_mut(..1) {
                f.make_ascii_uppercase();
            }
            s
        }
        "Sentences" => (0..count).map(|i| sentence(classic && i == 0)).collect::<Vec<_>>().join(" "),
        _ => (0..count)
            .map(|p| (0..4 + below(4)).map(|i| sentence(classic && p == 0 && i == 0)).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

// ---------- random numbers ----------

pub fn random_numbers(min: f64, max: f64, count: usize, decimals: usize, unique: bool, sorted: bool) -> Result<String, String> {
    if !(min.is_finite() && max.is_finite()) || min > max {
        return Err("The minimum must not be above the maximum.".into());
    }
    let count = count.clamp(1, 100_000);
    let decimals = decimals.min(10);
    let mut out: Vec<f64> = Vec::new();
    if decimals == 0 {
        let (lo, hi) = (min.ceil() as i64, max.floor() as i64);
        if lo > hi {
            return Err("No whole number between these bounds.".into());
        }
        let span = (hi - lo) as u64 + 1;
        if unique && (count as u64) > span {
            return Err(format!("Only {span} different numbers exist between these bounds."));
        }
        let mut seen = std::collections::HashSet::new();
        while out.len() < count {
            let v = lo + below(span) as i64;
            if unique && !seen.insert(v) {
                continue;
            }
            out.push(v as f64);
        }
    } else {
        let scale = 10f64.powi(decimals as i32);
        let mut seen = std::collections::HashSet::new();
        let mut tries = 0;
        while out.len() < count {
            tries += 1;
            if tries > count * 100 {
                return Err("Not enough different numbers between these bounds.".into());
            }
            let f = random_u64() as f64 / u64::MAX as f64;
            let v = ((min + f * (max - min)) * scale).round() / scale;
            if unique && !seen.insert(v.to_bits()) {
                continue;
            }
            out.push(v);
        }
    }
    if sorted {
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
    }
    Ok(out.iter().map(|v| format!("{v:.decimals$}")).collect::<Vec<_>>().join("\n"))
}

// ---------- fake people ----------

const FIRST: &[&str] = &[
    "Ana", "Budi", "Citra", "Dewi", "Eko", "Fajar", "Gita", "Hana", "Indra", "Joko", "Kartika", "Lina", "Made", "Nadia", "Oscar", "Putri",
    "Rizky", "Sari", "Teguh", "Wulan", "Yusuf", "Emma", "Liam", "Olivia", "Noah", "Sophia", "Lucas", "Mia", "Leo", "Chloe", "Hugo", "Lea",
    "Mateo", "Sofia", "Elena", "Jonas", "Aiko", "Kenji", "Priya", "Arjun", "Fatima", "Omar", "Zoe", "Ethan", "Ava", "Marco", "Giulia",
];
const LAST: &[&str] = &[
    "Santoso", "Wijaya", "Pratama", "Saputra", "Hidayat", "Kusuma", "Nugroho", "Lestari", "Siregar", "Halim", "Smith", "Johnson", "Brown",
    "Garcia", "Martin", "Bernard", "Dubois", "Rossi", "Bianchi", "Müller", "Schmidt", "Novak", "Silva", "Costa", "Tanaka", "Sato", "Kim",
    "Lee", "Nguyen", "Patel", "Khan", "Andersen", "Larsen", "Kowalski", "Ivanova", "Moreau", "Fischer",
];
const STREETS: &[&str] = &[
    "Jl. Merdeka", "Jl. Sudirman", "Jl. Diponegoro", "Jl. Gatot Subroto", "Main Street", "Oak Avenue", "Maple Road", "Station Road",
    "Rue de la Paix", "Via Roma", "Hauptstraße", "Calle Mayor", "Elm Street", "Park Lane", "High Street", "Lake View Drive",
];
const CITIES: &[(&str, &str, &str)] = &[
    ("Jakarta", "Indonesia", "+62"), ("Bandung", "Indonesia", "+62"), ("Surabaya", "Indonesia", "+62"), ("Denpasar", "Indonesia", "+62"),
    ("Yogyakarta", "Indonesia", "+62"), ("Singapore", "Singapore", "+65"), ("Kuala Lumpur", "Malaysia", "+60"), ("Paris", "France", "+33"),
    ("Lyon", "France", "+33"), ("Berlin", "Germany", "+49"), ("Munich", "Germany", "+49"), ("Rome", "Italy", "+39"), ("Madrid", "Spain", "+34"),
    ("London", "United Kingdom", "+44"), ("New York", "United States", "+1"), ("Austin", "United States", "+1"), ("Toronto", "Canada", "+1"),
    ("Sydney", "Australia", "+61"), ("Tokyo", "Japan", "+81"), ("Amsterdam", "Netherlands", "+31"),
];
const COMPANIES: &[&str] = &["Acme", "Globex", "Initech", "Umbrella", "Stark", "Wayne", "Hooli", "Vandelay", "Soylent", "Tyrell", "Cyberdyne", "Nusantara"];
const SUFFIX: &[&str] = &["Ltd", "Inc", "GmbH", "PT", "LLC", "SA", "Co"];
const JOBS: &[&str] = &["Engineer", "Designer", "Product Manager", "Accountant", "Teacher", "Nurse", "Analyst", "Sales Lead", "Developer", "Architect", "Consultant", "Writer"];
const DOMAINS: &[&str] = &["example.com", "example.org", "example.net", "test.dev", "mail.test"];

fn ascii_lower(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ü' => 'u',
            'ö' => 'o',
            'ä' => 'a',
            'ß' => 's',
            c => c,
        })
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// One fake person (only example.* mail domains, 555-like numbers): a JSON object.
pub fn fake_person() -> serde_json::Value {
    let first = pick(FIRST);
    let last = pick(LAST);
    let (city, country, dial) = CITIES[below(CITIES.len() as u64) as usize];
    let year = 1950 + below(55) as i64;
    let month = 1 + below(12) as i64;
    let day = 1 + below(super::timefmt::days_in_month(year, month) as u64) as i64;
    let digits: String = (0..8).map(|_| char::from(b'0' + below(10) as u8)).collect();
    let company = format!("{} {}", pick(COMPANIES), pick(SUFFIX));
    serde_json::json!({
        "id": uuid_v4(),
        "firstName": first,
        "lastName": last,
        "email": format!("{}.{}{}@{}", ascii_lower(first), ascii_lower(last), below(100), pick(DOMAINS)),
        "phone": format!("{dial} 555 {} {}", &digits[..4], &digits[4..]),
        "birthDate": format!("{year:04}-{month:02}-{day:02}"),
        "company": company,
        "job": pick(JOBS),
        "address": {
            "street": format!("{} {}", pick(STREETS), 1 + below(250)),
            "city": city,
            "zip": format!("{:05}", below(100_000)),
            "country": country,
        },
        "username": format!("{}{}", ascii_lower(first), below(1000)),
        "password": password(14, true, true, true, false, true).unwrap_or_default(),
    })
}

/// `count` people as "JSON" or "CSV".
pub fn fake_people(count: usize, format: &str) -> String {
    let people: Vec<serde_json::Value> = (0..count.clamp(1, 5000)).map(|_| fake_person()).collect();
    if format == "CSV" {
        let cols = ["id", "firstName", "lastName", "email", "phone", "birthDate", "company", "job", "street", "city", "zip", "country", "username"];
        let mut out = cols.join(",") + "\n";
        for p in &people {
            let row: Vec<String> = cols
                .iter()
                .map(|c| {
                    let v = p.get(*c).or_else(|| p["address"].get(*c)).and_then(|v| v.as_str()).unwrap_or("");
                    if v.contains(',') { format!("\"{v}\"") } else { v.to_string() }
                })
                .collect();
            out.push_str(&row.join(","));
            out.push('\n');
        }
        out
    } else {
        serde_json::to_string_pretty(&people).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_their_shape() {
        let v4 = uuid_v4();
        assert_eq!(v4.len(), 36);
        assert_eq!(&v4[14..15], "4");
        assert!("89ab".contains(&v4[19..20]));
        let v7 = uuid_v7_at(0x0190_0000_0000, &[0xff; 10]);
        assert_eq!(v7, "01900000-0000-7fff-bfff-ffffffffffff");
        assert_eq!(id_time(&v7), Some(0x0190_0000_0000));
        let u = ulid_at(1_469_918_176_385, &[0; 10]);
        assert_eq!(u, "01ARYZ6S410000000000000000");
        assert_eq!(id_time(&u), Some(1_469_918_176_385));
        assert!(inspect_id(&v7).unwrap().starts_with("UUID version 7, variant RFC 9562"));
        assert!(inspect_id(&u).unwrap().contains("2016-07-30T22:36:16.385Z"));
        assert!(inspect_id("nope").is_err());
        assert_eq!(ulid().len(), 26);
        let n = nanoid(21, "");
        assert_eq!(n.chars().count(), 21);
        assert!(n.chars().all(|c| NANO_ALPHABET.contains(c)));
        assert_eq!(ids("UUID v4", 3, true, false, 21, "").lines().count(), 3);
    }

    #[test]
    fn passwords_use_every_set() {
        for _ in 0..50 {
            let p = password(12, true, true, true, true, true).unwrap();
            assert_eq!(p.len(), 12);
            assert!(p.chars().any(|c| c.is_ascii_lowercase()) && p.chars().any(|c| c.is_ascii_uppercase()));
            assert!(p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| SYMBOLS.contains(c)));
            assert!(!p.chars().any(|c| AMBIGUOUS.contains(c)));
        }
        assert!(password(8, false, false, false, false, false).is_err());
    }

    #[test]
    fn hashes_and_hmac() {
        assert_eq!(hex(&hash("MD5", b"abc").unwrap()), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(&hash("SHA-1", b"abc").unwrap()), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&hash("SHA-256", b"abc").unwrap()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(hex(&hash("SHA-512", b"abc").unwrap()).starts_with("ddaf35a193617aba"));
        // RFC 4231 test case 2
        assert_eq!(hex(&hmac("SHA-256", b"Jefe", b"what do ya want for nothing?").unwrap()), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let r = hash_report("abc", "", false, false).unwrap();
        assert!(r.contains("SHA-256       ba7816bf"));
        let dir = std::env::temp_dir().join(format!("nx-devtoys-hash-{}", std::process::id()));
        crate::os::fs::write(&dir, b"abc").unwrap();
        let f = hash_file(dir.to_str().unwrap()).unwrap();
        let _ = crate::os::fs::remove_file(&dir);
        assert_eq!(hex(&f[0].1), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn text_and_numbers() {
        assert!(lorem("Words", 5, true).starts_with("Lorem ipsum dolor sit amet"));
        assert_eq!(lorem("Words", 7, false).split(' ').count(), 7);
        assert_eq!(lorem("Paragraphs", 3, true).split("\n\n").count(), 3);
        let n = random_numbers(1.0, 10.0, 10, 0, true, true).unwrap();
        assert_eq!(n, "1\n2\n3\n4\n5\n6\n7\n8\n9\n10");
        assert!(random_numbers(1.0, 3.0, 5, 0, true, false).is_err());
        let d = random_numbers(0.0, 1.0, 20, 2, false, false).unwrap();
        assert!(d.lines().all(|l| l.len() == 4 && l.parse::<f64>().unwrap() <= 1.0));
        let p = fake_person();
        assert!(p["email"].as_str().unwrap().contains('@'));
        assert_eq!(fake_people(3, "CSV").lines().count(), 4);
    }
}
