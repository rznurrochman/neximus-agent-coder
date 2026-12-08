//! The pure parts of Notes (legacy/server/notes.ts and public/js/markdown.js): tags, titles, checklists, excerpts,
//! search, file names and paths, media types, the version rule, and the Markdown the preview shows.
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const TITLE_MAX: usize = 200;
pub const BODY_MAX: usize = 1_000_000;
pub const TAGS_MAX: usize = 20;
pub const TAG_MAX: usize = 40;
pub const ATTACHMENT_MAX: u64 = 50 * 1024 * 1024;
pub const ATTACHMENTS_MAX: usize = 100;
/// A new editing session after this long: the text before it is kept as a version.
pub const VERSION_GAP_MS: i64 = 10 * 60 * 1000;
pub const VERSIONS_KEEP: usize = 50;

static CHECK_OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]|\d+[.)])\s+\[ \]\s+(.+?)\s*$").unwrap());
static CHECK_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]|\d+[.)])\s+\[([ xX])\]\s+\S").unwrap());
static TASK_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*(?:[-*+]|\d{1,9}[.)])\s+)\[([ xX])\](\s+(.*))?$").unwrap());
static TASK_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*(?:[-*+]|\d{1,9}[.)])\s+)\[[ xX]\]").unwrap());
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(```+|~~~+)").unwrap());
static ATT_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[([^\]]*)\]\(\s*att:([\w-]+)\s*\)").unwrap());
static ATT_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\(\s*att:([\w-]+)\s*\)").unwrap());
static SAFE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,100}$").unwrap());
static SYNC_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(md|markdown|mdx|txt)$").unwrap());

fn chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Tags from a list or from "a, b c" text: without "#", spaces made dashes, each once (case-insensitive).
pub fn clean_tags(input: &Value) -> Result<Vec<String>, String> {
    let raw: Vec<String> = match input {
        Value::Array(a) => a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() })).collect(),
        Value::Null => Vec::new(),
        Value::String(s) => s.split(|c: char| c == ',' || c.is_whitespace()).map(String::from).collect(),
        other => vec![other.to_string()],
    };
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for value in raw {
        let t = value.trim().trim_start_matches('#');
        let tag = chars(&t.split_whitespace().collect::<Vec<_>>().join("-"), TAG_MAX);
        if tag.is_empty() || !seen.insert(tag.to_lowercase()) {
            continue;
        }
        out.push(tag);
        if out.len() > TAGS_MAX {
            return Err(format!("A note can have at most {TAGS_MAX} tags."));
        }
    }
    Ok(out)
}

/// The title as typed; without one, the first line of the text without its heading marks; else "Untitled".
pub fn clean_title(value: &str, body: &str) -> Result<String, String> {
    let mut title = collapse(value);
    if title.is_empty() {
        let first = body.split('\n').find(|l| !l.trim().is_empty()).unwrap_or("");
        let first = first.trim_start().trim_start_matches('#');
        title = chars(&collapse(first), 80);
    }
    if title.chars().count() > TITLE_MAX {
        return Err(format!("The title is too long (at most {TITLE_MAX} characters)."));
    }
    Ok(if title.is_empty() { "Untitled".into() } else { title })
}

pub fn clean_body(value: &str) -> Result<String, String> {
    let body = value.replace("\r\n", "\n").replace('\r', "\n");
    if body.chars().count() > BODY_MAX {
        return Err("The note is too long (at most 1,000,000 characters).".into());
    }
    Ok(body)
}

/// The "- [ ] something" lines that are not ticked yet.
pub fn open_checklist(body: &str) -> Vec<String> {
    body.split('\n').filter_map(|l| CHECK_OPEN.captures(l).map(|c| c[1].to_string())).collect()
}

/// (open, done) checklist items.
pub fn checklist_counts(body: &str) -> (usize, usize) {
    let (mut open, mut done) = (0, 0);
    for line in body.split('\n') {
        if let Some(c) = CHECK_ANY.captures(line) {
            if &c[1] == " " {
                open += 1;
            } else {
                done += 1;
            }
        }
    }
    (open, done)
}

/// The text of a note without its Markdown, for the list (160 characters).
pub fn excerpt(body: &str) -> String {
    static RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        vec![
            (Regex::new(r"(?s)```.*?```").unwrap(), " "),
            (Regex::new(r"(?m)^\s*\|?\s*:?-{2,}.*$").unwrap(), " "),
            (Regex::new(r"\|").unwrap(), " "),
            (Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap(), " "),
            (Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap(), "$1"),
            (Regex::new(r"(?m)^\s*(#+|[-*+]\s+\[[ xX]\]|[-*+>]|\d+[.)])\s*").unwrap(), ""),
            (Regex::new(r"[*_`~]").unwrap(), ""),
        ]
    });
    let mut s = body.to_string();
    for (re, rep) in RES.iter() {
        s = re.replace_all(&s, *rep).into_owned();
    }
    chars(&collapse(&s), 160)
}

/// The line `line` of `source` with its task box ticked or unticked.
pub fn toggle_task(source: &str, line: usize, done: bool) -> String {
    let mut lines: Vec<String> = source.split('\n').map(String::from).collect();
    if line >= lines.len() {
        return source.to_string();
    }
    lines[line] = TASK_MARK.replace(&lines[line], format!("${{1}}[{}]", if done { 'x' } else { ' ' }).as_str()).into_owned();
    lines.join("\n")
}

/// Whether line `line` is a task item, and whether it is ticked.
pub fn task_state(source: &str, line: usize) -> Option<bool> {
    let l = source.split('\n').nth(line)?;
    TASK_LINE.captures(l).map(|c| &c[2] != " ")
}

/// The Markdown the preview label shows: task boxes become links that tick them in the text (Raven draws its own
/// boxes but does not click them), attachment images point at their files, attachment links open them here.
pub fn preview_source(body: &str, att_file: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = Vec::new();
    let mut fence: Option<String> = None;
    for (i, line) in body.split('\n').enumerate() {
        if let Some(f) = &fence {
            if line.trim_start().starts_with(f.as_str()) && line.trim().chars().all(|c| c == f.chars().next().unwrap_or('`')) {
                fence = None;
            }
            out.push(line.to_string());
            continue;
        }
        if let Some(c) = FENCE.captures(line) {
            fence = Some(c[1].to_string());
            out.push(line.to_string());
            continue;
        }
        let mut l = line.to_string();
        if let Some(c) = TASK_LINE.captures(line) {
            let done = &c[2] != " ";
            let rest = c.get(4).map(|m| m.as_str()).unwrap_or("");
            let rest = if done && !rest.is_empty() { format!("~~{rest}~~") } else { rest.to_string() };
            l = format!("{}[{}](nt-task:{i}) {}", &c[1], if done { "\u{f046}" } else { "\u{f096}" }, rest);
        }
        l = ATT_IMAGE
            .replace_all(&l, |c: &regex::Captures| match att_file(&c[2]) {
                Some(p) => format!("![{}]({})", &c[1], p),
                None => format!("[{}](nt-att:{})", &c[1], &c[2]),
            })
            .into_owned();
        l = ATT_LINK.replace_all(&l, "[$1](nt-att:$2)").into_owned();
        out.push(l);
    }
    out.join("\n")
}

pub fn ext(name: &str) -> String {
    let base = name.to_lowercase();
    match base.rfind('.') {
        Some(i) => base[i + 1..].to_string(),
        None => base,
    }
}

const TEXT_EXT: &str = "txt md markdown mdx log json jsonc yml yaml toml ini conf cfg env csv tsv xml html htm css scss less js mjs cjs ts tsx jsx py rb go rs java kt c h cpp hpp cs php sh bash zsh fish ps1 bat cmd sql graphql proto dockerfile makefile gitignore editorconfig properties lua pl r swift vue svelte diff patch";

pub fn media_type(name: &str) -> &'static str {
    let e = ext(name);
    let t = match e.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "",
    };
    if !t.is_empty() {
        return t;
    }
    if TEXT_EXT.split(' ').any(|x| x == e) {
        return "text/plain";
    }
    "application/octet-stream"
}

/// How an attachment is shown: image, video, audio, pdf, text or other.
pub fn view_kind(media: &str) -> &'static str {
    if media.starts_with("image/") {
        "image"
    } else if media.starts_with("video/") {
        "video"
    } else if media.starts_with("audio/") {
        "audio"
    } else if media == "application/pdf" {
        "pdf"
    } else if media == "text/plain" {
        "text"
    } else {
        "other"
    }
}

/// The last part of a file name, without control characters (200 at most), or "file".
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let clean = chars(clean.trim(), 200);
    if clean.is_empty() || clean == "." || clean == ".." {
        "file".into()
    } else {
        clean
    }
}

pub fn safe_id(id: &str) -> bool {
    SAFE_ID.is_match(id)
}

/// The file a note is written to: a Markdown or text file inside the agent's folder.
pub fn sync_target(folder: &str, file: &str) -> Result<PathBuf, String> {
    let rel = file.trim().replace('\\', "/");
    if rel.is_empty() {
        return Err("Name the file, e.g. NOTES.md.".into());
    }
    let drive = rel.len() > 1 && rel.as_bytes()[1] == b':' && rel.as_bytes()[0].is_ascii_alphabetic();
    if rel.starts_with('/') || drive || rel.split('/').any(|p| p.is_empty() || p == "." || p == "..") || rel.contains('\0') {
        return Err("Use a path inside the agent folder, e.g. NOTES.md or docs/notes.md.".into());
    }
    if !SYNC_EXT.is_match(&rel) {
        return Err("Use a Markdown or text file (.md, .markdown, .mdx or .txt).".into());
    }
    Ok(Path::new(folder).join(rel))
}

/// What is written to the file: the note with a final line break.
pub fn file_text(body: &str) -> String {
    if body.is_empty() || body.ends_with('\n') {
        body.to_string()
    } else {
        format!("{body}\n")
    }
}

/// Whether a version of the text before a change is kept (once per editing session).
pub fn should_keep_version(text: &str, title: &str, last_at: Option<i64>, now: i64, always: bool) -> bool {
    if always {
        return true;
    }
    if text.trim().is_empty() && title == "Untitled" {
        return false;
    }
    !matches!(last_at, Some(at) if now - at < VERSION_GAP_MS)
}

/// Search: every word in the title, tags or text (a locked note: title and tags). Some(snippet) when it matches.
pub fn search_match(title: &str, tags: &[String], body: &str, words: &[String]) -> Option<String> {
    let hay = format!("{}\n{}\n{}", title, tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" "), body).to_lowercase();
    if !words.iter().all(|w| hay.contains(w.as_str())) {
        return None;
    }
    let lower: Vec<char> = body.to_lowercase().chars().collect();
    let text: Vec<char> = body.chars().collect();
    let first: Vec<char> = words[0].chars().collect();
    let at = (0..lower.len()).find(|&i| lower[i..].starts_with(&first));
    let Some(at) = at else { return Some(String::new()) };
    if lower.len() != text.len() {
        return Some(String::new());
    }
    let start = at.saturating_sub(40);
    let end = (at + 120).min(text.len());
    let mid: String = text[start..end].iter().collect();
    Some(format!("{}{}{}", if at > 40 { "…" } else { "" }, collapse(&mid), if at + 120 < text.len() { "…" } else { "" }))
}

pub fn search_words(query: &str) -> Vec<String> {
    query.to_lowercase().split_whitespace().take(10).map(String::from).collect()
}

/// Milliseconds since 1970 of an ISO 8601 time as JavaScript writes it ("2026-10-28T02:15:04.593Z").
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |a: usize, n: usize| s.get(a..a + n)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (num(0, 4)?, num(5, 2)?, num(8, 2)?, num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let ms = if b.get(19) == Some(&b'.') { s.get(20..23).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0) } else { 0 };
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + hh * 3600 + mm * 60 + ss) * 1000) + ms)
}

/// "just now", "5m ago", "3h ago", "2d ago", else the date.
pub fn ago(now_ms: i64, iso: &str) -> String {
    let Some(at) = parse_iso(iso) else { return String::new() };
    let s = ((now_ms - at) / 1000).max(0) as f64;
    if s < 60.0 {
        "just now".into()
    } else if s < 3600.0 {
        format!("{}m ago", (s / 60.0).round())
    } else if s < 86400.0 {
        format!("{}h ago", (s / 3600.0).round())
    } else if s < 86400.0 * 30.0 {
        format!("{}d ago", (s / 86400.0).round())
    } else {
        iso.get(..10).unwrap_or("").to_string()
    }
}

pub fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else {
        format!("{:.1} GB", n as f64 / 1024.0 / 1024.0 / 1024.0)
    }
}

/// The text a paste into a terminal is wrapped in (legacy pasteBytes): bracketed, so line breaks don't submit.
pub fn paste_bytes(text: &str) -> String {
    let clean = text.replace("\x1b[200~", "").replace("\x1b[201~", "").replace("\r\n", "\n").replace('\r', "\n");
    format!("\x1b[200~{clean}\x1b[201~")
}

// ---------- SHA-256 (the hash of a synced file, as legacy keeps it) ----------

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tags() {
        assert_eq!(clean_tags(&json!("#a, b  c,A")).unwrap(), vec!["a", "b", "c"]);
        assert_eq!(clean_tags(&json!(["two words", "#x", ""])).unwrap(), vec!["two-words", "x"]);
        let many: Vec<String> = (0..21).map(|i| format!("t{i}")).collect();
        assert!(clean_tags(&json!(many)).is_err());
        assert_eq!(clean_tags(&json!("x".repeat(50))).unwrap()[0].len(), 40);
    }

    #[test]
    fn titles() {
        assert_eq!(clean_title("  a   b ", "").unwrap(), "a b");
        assert_eq!(clean_title("", "\n\n## Plan  for  today\nmore").unwrap(), "Plan for today");
        assert_eq!(clean_title("", "").unwrap(), "Untitled");
        assert!(clean_title(&"x".repeat(201), "").is_err());
    }

    #[test]
    fn checklists() {
        let body = "- [ ] one\n* [x] two\n1. [ ] three  \n- [ ]\n  + [X] four\ntext - [ ] no";
        assert_eq!(open_checklist(body), vec!["one", "three"]);
        assert_eq!(checklist_counts(body), (2, 2));
    }

    #[test]
    fn tasks_toggle() {
        let src = "a\n- [ ] buy\n  2. [x] sell";
        assert_eq!(toggle_task(src, 1, true), "a\n- [x] buy\n  2. [x] sell");
        assert_eq!(toggle_task(src, 2, false), "a\n- [ ] buy\n  2. [ ] sell");
        assert_eq!(toggle_task(src, 0, true), src);
        assert_eq!(toggle_task(src, 9, true), src);
        assert_eq!(task_state(src, 1), Some(false));
        assert_eq!(task_state(src, 2), Some(true));
        assert_eq!(task_state(src, 0), None);
    }

    #[test]
    fn preview() {
        let f = |id: &str| (id == "img").then(|| "/data/notes/n/img".to_string());
        let out = preview_source("- [ ] a\n```\n- [ ] code\n```\n- [x] b\n![p](att:img)\n[doc](att:d1)", &f);
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines[0], "- [\u{f096}](nt-task:0) a");
        assert_eq!(lines[2], "- [ ] code");
        assert_eq!(lines[4], "- [\u{f046}](nt-task:4) ~~b~~");
        assert_eq!(lines[5], "![p](/data/notes/n/img)");
        assert_eq!(lines[6], "[doc](nt-att:d1)");
    }

    #[test]
    fn excerpts() {
        assert_eq!(excerpt("# Title\n- [ ] do **it**\n```\ncode\n```\nsee [x](http://a)"), "Title do it see x");
    }

    #[test]
    fn versions_rule() {
        assert!(!should_keep_version("  ", "Untitled", None, 0, false));
        assert!(should_keep_version("text", "Untitled", None, 0, false));
        assert!(!should_keep_version("text", "T", Some(1000), 1000 + VERSION_GAP_MS - 1, false));
        assert!(should_keep_version("text", "T", Some(1000), 1000 + VERSION_GAP_MS, false));
        assert!(should_keep_version("", "Untitled", Some(5), 6, true));
    }

    #[test]
    fn search() {
        let tags = vec!["work".to_string()];
        assert!(search_match("Plan", &tags, "hello world", &search_words("#work hello")).is_some());
        assert!(search_match("Plan", &tags, "hello", &search_words("missing")).is_none());
        let long = format!("{}needle{}", "a".repeat(60), "b".repeat(200));
        let s = search_match("t", &[], &long, &search_words("needle")).unwrap();
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"));
    }

    #[test]
    fn paths_and_names() {
        assert!(sync_target("/a", "NOTES.md").unwrap().ends_with("NOTES.md"));
        assert!(sync_target("/a", "docs/n.txt").is_ok());
        assert!(sync_target("/a", "../x.md").is_err());
        assert!(sync_target("/a", "/etc/x.md").is_err());
        assert!(sync_target("/a", "x.sh").is_err());
        assert!(sync_target("/a", "").is_err());
        assert_eq!(safe_name("C:\\x\\a.png"), "a.png");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(media_type("A.PNG"), "image/png");
        assert_eq!(media_type("x.rs"), "text/plain");
        assert_eq!(media_type("x.bin"), "application/octet-stream");
        assert_eq!(view_kind("application/pdf"), "pdf");
        assert!(safe_id("abc-1_2") && !safe_id("../x"));
        assert_eq!(file_text("a"), "a\n");
        assert_eq!(file_text(""), "");
    }

    #[test]
    fn time() {
        assert_eq!(parse_iso("1970-01-01T00:00:01.500Z"), Some(1500));
        for t in ["2026-10-28T02:15:04.593Z", "2000-02-29T23:59:59.000Z", "1999-12-31T00:00:00.001Z"] {
            assert_eq!(crate::agents::iso(parse_iso(t).unwrap()), t);
        }
    }

    #[test]
    fn sha() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_hex(&[b'a'; 1000]).len(), 64);
    }
}
