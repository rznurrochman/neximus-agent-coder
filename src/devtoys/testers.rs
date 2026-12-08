//! Testers: regular expressions, number bases, text case, the string inspector and a quick text diff.

// ---------- regex ----------

pub struct Match {
    /// byte offsets in the text
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// (group name or number, value) for the groups 1..
    pub groups: Vec<(String, Option<String>)>,
}

/// Flags as letters: i (case), m (multi-line), s (dot matches new lines), x (verbose), U (lazy), g (all matches).
pub fn build_regex(pattern: &str, flags: &str) -> Result<regex::Regex, String> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .ignore_whitespace(flags.contains('x'))
        .swap_greed(flags.contains('U'))
        .size_limit(50 << 20)
        .build()
        .map_err(|e| e.to_string())
}

pub fn regex_matches(re: &regex::Regex, text: &str, all: bool, limit: usize) -> Vec<Match> {
    let names: Vec<Option<&str>> = re.capture_names().collect();
    let mut out = Vec::new();
    for caps in re.captures_iter(text) {
        let m = caps.get(0).unwrap();
        let groups = (1..caps.len())
            .map(|i| {
                let label = names.get(i).copied().flatten().map(|n| format!("{i} ({n})")).unwrap_or_else(|| i.to_string());
                (label, caps.get(i).map(|g| g.as_str().to_string()))
            })
            .collect();
        out.push(Match { start: m.start(), end: m.end(), text: m.as_str().to_string(), groups });
        if !all || out.len() >= limit {
            break;
        }
    }
    out
}

/// (line, column) of a byte offset, both from 0, the column in bytes.
pub fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count();
    let col = before.len() - before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    (line, col)
}

/// The replacement preview: $1, ${name}, $0 as the regex crate reads them.
pub fn regex_replace(re: &regex::Regex, text: &str, with: &str, all: bool) -> String {
    if all { re.replace_all(text, with).into_owned() } else { re.replace(text, with).into_owned() }
}

// ---------- number bases ----------

pub fn digit_val(c: char) -> Option<u32> {
    c.to_digit(36)
}

/// Reads a number in `base` (2..36); 0 reads the prefix (0x, 0o, 0b, else decimal). Spaces and _ are skipped.
pub fn parse_int(text: &str, base: u32) -> Result<(i128, u32), String> {
    let t: String = text.trim().chars().filter(|c| *c != '_' && *c != ' ' && *c != ',').collect();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r.to_string()),
        None => (false, t.trim_start_matches('+').to_string()),
    };
    let lower = t.to_lowercase();
    let (base, digits) = if base == 0 {
        if let Some(r) = lower.strip_prefix("0x") {
            (16, r.to_string())
        } else if let Some(r) = lower.strip_prefix("0o") {
            (8, r.to_string())
        } else if let Some(r) = lower.strip_prefix("0b") {
            (2, r.to_string())
        } else {
            (10, lower)
        }
    } else {
        let r = match base {
            16 => lower.strip_prefix("0x").unwrap_or(&lower).to_string(),
            8 => lower.strip_prefix("0o").unwrap_or(&lower).to_string(),
            2 => lower.strip_prefix("0b").unwrap_or(&lower).to_string(),
            _ => lower,
        };
        (base, r)
    };
    if !(2..=36).contains(&base) {
        return Err("The base goes from 2 to 36.".into());
    }
    if digits.is_empty() {
        return Err("No digits".into());
    }
    let mut n: i128 = 0;
    for c in digits.chars() {
        let d = digit_val(c).filter(|d| *d < base).ok_or(format!("'{c}' is not a digit in base {base}"))?;
        n = n.checked_mul(base as i128).and_then(|n| n.checked_add(d as i128)).ok_or("Too large (more than 127 bits)")?;
    }
    Ok((if neg { -n } else { n }, base))
}

pub fn to_base(n: i128, base: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    let neg = n < 0;
    let mut u = n.unsigned_abs();
    let mut s = Vec::new();
    while u > 0 {
        s.push(std::char::from_digit((u % base as u128) as u32, base).unwrap());
        u /= base as u128;
    }
    if neg {
        s.push('-');
    }
    s.iter().rev().collect()
}

fn group(s: &str, every: usize, sep: char) -> String {
    let (sign, digits) = match s.strip_prefix('-') {
        Some(d) => ("-", d),
        None => ("", s),
    };
    let chars: Vec<char> = digits.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (chars.len() - i).is_multiple_of(every) {
            out.push(sep);
        }
        out.push(*c);
    }
    format!("{sign}{out}")
}

pub fn base_report(text: &str, from: u32, custom: u32) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let (n, b) = parse_int(text, from)?;
    let mut out = format!("Read in base {b}\n\n");
    out.push_str(&format!("Decimal        {}\n", group(&to_base(n, 10), 3, ',')));
    out.push_str(&format!("Hexadecimal    {}\n", group(&to_base(n, 16).to_uppercase(), 4, ' ')));
    out.push_str(&format!("Octal          {}\n", to_base(n, 8)));
    out.push_str(&format!("Binary         {}\n", group(&to_base(n, 2), 4, ' ')));
    if (2..=36).contains(&custom) && ![2, 8, 10, 16].contains(&custom) {
        out.push_str(&format!("Base {custom:<10}{}\n", to_base(n, custom)));
    }
    if n < 0 && n >= i64::MIN as i128 {
        out.push_str(&format!("\nTwo's complement (64 bits)  {:016X}\n", n as i64));
    }
    let bits = 128 - n.unsigned_abs().leading_zeros();
    out.push_str(&format!("\nBits needed    {bits}\n"));
    if (0..=0x10ffff).contains(&n) {
        if let Some(c) = char::from_u32(n as u32).filter(|c| !c.is_control()) {
            out.push_str(&format!("Character      {c} (U+{:04X})\n", n));
        }
    }
    Ok(out)
}

// ---------- text case ----------

/// The words of an identifier or a sentence: "parseHTTPResponse_v2" -> [parse, HTTP, Response, v2].
pub fn case_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some(&p) = cur.chars().last().as_ref() {
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (p.is_lowercase() && c.is_uppercase()) || (p.is_uppercase() && c.is_uppercase() && next_lower);
            if boundary {
                words.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn cap(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
        None => String::new(),
    }
}

pub const CASES: &[&str] = &[
    "camelCase", "PascalCase", "snake_case", "SCREAMING_SNAKE_CASE", "kebab-case", "COBOL-CASE", "Train-Case", "dot.case", "path/case",
    "Title Case", "Sentence case", "lower case", "UPPER CASE", "aLtErNaTiNg", "InVERSE",
];

pub fn to_case(text: &str, case: &str) -> String {
    // line by line, so a list of names converts as a list
    text.lines().map(|line| case_line(line, case)).collect::<Vec<_>>().join("\n")
}

fn case_line(line: &str, case: &str) -> String {
    let w = case_words(line);
    let lower: Vec<String> = w.iter().map(|x| x.to_lowercase()).collect();
    match case {
        "camelCase" => lower.iter().enumerate().map(|(i, x)| if i == 0 { x.clone() } else { cap(x) }).collect(),
        "PascalCase" => lower.iter().map(|x| cap(x)).collect(),
        "snake_case" => lower.join("_"),
        "SCREAMING_SNAKE_CASE" => lower.join("_").to_uppercase(),
        "kebab-case" => lower.join("-"),
        "COBOL-CASE" => lower.join("-").to_uppercase(),
        "Train-Case" => lower.iter().map(|x| cap(x)).collect::<Vec<_>>().join("-"),
        "dot.case" => lower.join("."),
        "path/case" => lower.join("/"),
        "Title Case" => {
            let small = ["a", "an", "the", "and", "or", "but", "of", "in", "on", "at", "to", "for", "by", "with"];
            lower.iter().enumerate().map(|(i, x)| if i > 0 && small.contains(&x.as_str()) { x.clone() } else { cap(x) }).collect::<Vec<_>>().join(" ")
        }
        "Sentence case" => {
            let s = lower.join(" ");
            cap_first(&s)
        }
        "lower case" => line.to_lowercase(),
        "UPPER CASE" => line.to_uppercase(),
        "aLtErNaTiNg" => {
            let mut up = false;
            line.chars()
                .map(|c| {
                    if c.is_alphabetic() {
                        up = !up;
                        if up { c.to_lowercase().collect::<String>() } else { c.to_uppercase().collect() }
                    } else {
                        c.to_string()
                    }
                })
                .collect()
        }
        "InVERSE" => line.chars().map(|c| if c.is_uppercase() { c.to_lowercase().collect::<String>() } else { c.to_uppercase().collect() }).collect(),
        _ => line.to_string(),
    }
}

fn cap_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Every case at once, one per line, for the case tool.
pub fn all_cases(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    CASES.iter().map(|c| format!("{c:<22} {}", to_case(text, c))).collect::<Vec<_>>().join("\n")
}

// ---------- string inspector ----------

pub fn inspect(text: &str) -> String {
    let chars = text.chars().count();
    let bytes = text.len();
    let utf16: usize = text.chars().map(|c| c.len_utf16()).sum();
    let lines = if text.is_empty() { 0 } else { text.split('\n').count() };
    let words = text.split_whitespace().count();
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let digits = text.chars().filter(|c| c.is_numeric()).count();
    let spaces = text.chars().filter(|c| c.is_whitespace()).count();
    let non_ascii = text.chars().filter(|c| !c.is_ascii()).count();
    let sentences = text.split(['.', '!', '?']).filter(|s| s.trim().chars().any(|c| c.is_alphanumeric())).count();
    let paragraphs = text.split("\n\n").filter(|p| !p.trim().is_empty()).count();
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    let mut freq: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        *freq.entry(w.to_lowercase()).or_default() += 1;
    }
    let unique = freq.len();
    let mut top: Vec<(String, usize)> = freq.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let crlf = text.matches("\r\n").count();
    let tabs = text.matches('\t').count();
    let trailing = text.lines().filter(|l| l.ends_with(' ') || l.ends_with('\t')).count();
    let bom = text.starts_with('\u{feff}');
    let invisible: usize = text.chars().filter(|c| matches!(*c, '\u{200b}'..='\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{a0}' | '\u{ad}')).count();
    let reading = (words as f64 / 230.0 * 60.0).round() as i64;
    let mut out = format!(
        "Characters          {chars}\nBytes (UTF-8)       {bytes}\nUTF-16 units        {utf16}\nLines               {lines}\nWords               {words}\nUnique words        {unique}\nSentences           {sentences}\nParagraphs          {paragraphs}\nLetters             {letters}\nDigits              {digits}\nWhitespace          {spaces}\nNon-ASCII           {non_ascii}\nLongest line        {longest}\nReading time        {}\n",
        super::timefmt::duration(reading)
    );
    out.push_str(&format!("\nLine endings        {}\nTabs                {tabs}\nTrailing spaces     {trailing} lines\nBOM                 {}\nInvisible chars     {invisible}\n", if crlf > 0 { format!("CRLF ({crlf})") } else if lines > 1 { "LF".to_string() } else { "-".into() }, if bom { "yes" } else { "no" }));
    if !top.is_empty() {
        out.push_str("\nMost used words\n");
        for (w, n) in top.iter().take(10) {
            out.push_str(&format!("  {n:>5}  {w}\n"));
        }
    }
    out
}

// ---------- diff ----------

pub struct DiffOut {
    pub unified: String,
    pub added: usize,
    pub removed: usize,
}

pub fn diff(a: &str, b: &str, ignore_ws: bool, ignore_case: bool) -> DiffOut {
    let norm = |s: &str| -> String {
        s.lines()
            .map(|l| {
                let l = if ignore_ws { l.split_whitespace().collect::<Vec<_>>().join(" ") } else { l.to_string() };
                (if ignore_case { l.to_lowercase() } else { l }) + "\n"
            })
            .collect::<String>()
    };
    let (na, nb) = (norm(a), norm(b));
    let d = similar::TextDiff::from_lines(&na, &nb);
    let (mut added, mut removed) = (0, 0);
    for op in d.ops() {
        for change in d.iter_changes(op) {
            match change.tag() {
                similar::ChangeTag::Delete => removed += 1,
                similar::ChangeTag::Insert => added += 1,
                similar::ChangeTag::Equal => {}
            }
        }
    }
    let unified = d.unified_diff().context_radius(3).header("before", "after").to_string();
    DiffOut { unified, added, removed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regex_groups_and_replace() {
        let re = build_regex(r"(?P<user>\w+)@(\w+)\.com", "i").unwrap();
        let text = "Mail ANA@x.com\nor bo@y.COM";
        let m = regex_matches(&re, text, true, 100);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].text, "ANA@x.com");
        assert_eq!(m[0].groups[0], ("1 (user)".to_string(), Some("ANA".to_string())));
        assert_eq!(line_col(text, m[1].start), (1, 3));
        assert_eq!(regex_replace(&re, text, "<$user at $2>", true), "Mail <ANA at x>\nor <bo at y>");
        assert_eq!(regex_matches(&re, text, false, 100).len(), 1);
        assert!(build_regex("(", "").is_err());
        let ml = build_regex("^o", "m").unwrap();
        assert_eq!(regex_matches(&ml, text, true, 10).len(), 1);
    }

    #[test]
    fn bases() {
        assert_eq!(parse_int("0xFF", 0).unwrap(), (255, 16));
        assert_eq!(parse_int("1010_1010", 2).unwrap().0, 170);
        assert_eq!(parse_int("-777", 8).unwrap().0, -511);
        assert_eq!(parse_int("zz", 36).unwrap().0, 1295);
        assert!(parse_int("19", 8).is_err());
        assert_eq!(to_base(255, 2), "11111111");
        assert_eq!(to_base(-255, 16), "-ff");
        let r = base_report("65535", 10, 36).unwrap();
        assert!(r.contains("Decimal        65,535") && r.contains("FFFF") && r.contains("1111 1111 1111 1111") && r.contains("Base 36        1ekf"), "{r}");
        assert!(base_report("-1", 10, 10).unwrap().contains("FFFFFFFFFFFFFFFF"));
    }

    #[test]
    fn cases() {
        assert_eq!(case_words("parseHTTPResponse_v2 now"), vec!["parse", "HTTP", "Response", "v2", "now"]);
        assert_eq!(to_case("hello big world", "camelCase"), "helloBigWorld");
        assert_eq!(to_case("helloBigWorld", "snake_case"), "hello_big_world");
        assert_eq!(to_case("hello_big_world", "SCREAMING_SNAKE_CASE"), "HELLO_BIG_WORLD");
        assert_eq!(to_case("HelloBigWorld", "kebab-case"), "hello-big-world");
        assert_eq!(to_case("the lord of the rings", "Title Case"), "The Lord of the Rings");
        assert_eq!(to_case("a-b\nc_d", "PascalCase"), "AB\nCD");
        assert!(all_cases("x y").contains("dot.case"));
    }

    #[test]
    fn inspector_and_diff() {
        let r = inspect("héllo world\nhello again.");
        assert!(r.contains("Characters          24") && r.contains("Bytes (UTF-8)       25") && r.contains("Lines               2") && r.contains("Words               4"), "{r}");
        let d = diff("a\nb\nc\n", "a\nB\nc\nd\n", false, false);
        assert_eq!((d.added, d.removed), (2, 1));
        assert!(d.unified.contains("-b\n+B\n"));
        let d = diff("a\nb\n", "a\nB\n", false, true);
        assert_eq!((d.added, d.removed), (0, 0));
    }
}
