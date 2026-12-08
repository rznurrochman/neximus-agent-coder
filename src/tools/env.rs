//! .env files: read into lines that keep comments, blank lines, order and the exact text of every entry that is not
//! changed, so saving after an edit only rewrites the lines that were edited.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// a comment, a blank line, or a line that is not KEY=VALUE: written back as it was
    Other(String),
    Entry(Entry),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub value: String,
    /// `export KEY=...`
    pub export: bool,
    /// ` # comment` after an unquoted or quoted value, kept when the value changes
    pub comment: String,
    /// the text of the file (one or more lines for a multi-line quoted value); None once edited
    pub raw: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnvFile {
    pub lines: Vec<Line>,
    pub crlf: bool,
    pub trailing_newline: bool,
}

fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') && !k.starts_with(|c: char| c.is_ascii_digit())
}

pub fn is_valid_key(k: &str) -> bool {
    valid_key(k)
}

fn unescape_double(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The end of a quoted value that starts at `body[0]` (the quote), or None when it is not closed.
fn closing(body: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in body.char_indices().skip(1) {
        if quote == '"' && c == '\\' && !escaped {
            escaped = true;
            continue;
        }
        if c == quote && !escaped {
            return Some(i);
        }
        escaped = false;
    }
    None
}

pub fn parse(text: &str) -> EnvFile {
    let crlf = text.contains("\r\n");
    let norm = text.replace("\r\n", "\n");
    let trailing_newline = norm.ends_with('\n');
    let raw_lines: Vec<&str> = norm.split('\n').collect();
    let n = if trailing_newline { raw_lines.len() - 1 } else { raw_lines.len() };
    let mut lines = Vec::new();
    let mut i = 0;
    while i < n {
        let line = raw_lines[i];
        i += 1;
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') {
            lines.push(Line::Other(line.to_string()));
            continue;
        }
        let (export, rest) = match t.strip_prefix("export ") {
            Some(r) => (true, r.trim_start()),
            None => (false, t),
        };
        let Some(eq) = rest.find('=') else {
            lines.push(Line::Other(line.to_string()));
            continue;
        };
        let key = rest[..eq].trim();
        if !valid_key(key) {
            lines.push(Line::Other(line.to_string()));
            continue;
        }
        let body = rest[eq + 1..].trim_start();
        let mut raw = line.to_string();
        let (value, comment) = if let Some(q) = body.chars().next().filter(|c| *c == '"' || *c == '\'' || *c == '`') {
            // a quoted value, maybe over several lines
            let mut whole = body.to_string();
            let mut end = closing(&whole, q);
            while end.is_none() && i < n {
                whole.push('\n');
                whole.push_str(raw_lines[i]);
                raw.push('\n');
                raw.push_str(raw_lines[i]);
                i += 1;
                end = closing(&whole, q);
            }
            match end {
                Some(e) => {
                    let inner = &whole[1..e];
                    let after = whole[e + 1..].trim();
                    let comment = if after.starts_with('#') { after.to_string() } else { String::new() };
                    (if q == '"' { unescape_double(inner) } else { inner.to_string() }, comment)
                }
                None => (whole[1..].to_string(), String::new()),
            }
        } else {
            // unquoted: a # after a space starts a comment
            let cut = body.find(" #").or_else(|| body.find("\t#"));
            match cut {
                Some(c) => (body[..c].trim_end().to_string(), body[c..].trim().to_string()),
                None => (body.trim_end().to_string(), String::new()),
            }
        };
        lines.push(Line::Entry(Entry { key: key.to_string(), value, export, comment, raw: Some(raw) }));
    }
    EnvFile { lines, crlf, trailing_newline }
}

/// A value as it is written: bare when it can be, else double-quoted with escapes.
pub fn quote(value: &str) -> String {
    let plain = !value.is_empty() && value.chars().all(|c| !c.is_whitespace() && !"#\"'`\\$".contains(c));
    if plain || value.is_empty() {
        return value.to_string();
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Entry {
    pub fn text(&self) -> String {
        if let Some(r) = &self.raw {
            return r.clone();
        }
        let mut s = format!("{}{}={}", if self.export { "export " } else { "" }, self.key, quote(&self.value));
        if !self.comment.is_empty() {
            s.push(' ');
            s.push_str(&self.comment);
        }
        s
    }
}

impl EnvFile {
    pub fn entries(&self) -> Vec<&Entry> {
        self.lines.iter().filter_map(|l| if let Line::Entry(e) = l { Some(e) } else { None }).collect()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries().into_iter().rev().find(|e| e.key == key).map(|e| e.value.as_str())
    }

    /// Changes the value of a key (its last line when it is there more than once), or adds it at the end.
    pub fn set(&mut self, key: &str, value: &str) {
        let found = self.lines.iter_mut().rev().find_map(|l| match l {
            Line::Entry(e) if e.key == key => Some(e),
            _ => None,
        });
        match found {
            Some(e) => {
                if e.value != value {
                    e.value = value.to_string();
                    e.raw = None;
                }
            }
            None => self.lines.push(Line::Entry(Entry { key: key.to_string(), value: value.to_string(), export: false, comment: String::new(), raw: None })),
        }
    }

    /// Renames a key in place (its value and comment stay).
    pub fn rename(&mut self, from: &str, to: &str) {
        for l in self.lines.iter_mut() {
            if let Line::Entry(e) = l {
                if e.key == from {
                    e.key = to.to_string();
                    e.raw = None;
                }
            }
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.lines.retain(|l| !matches!(l, Line::Entry(e) if e.key == key));
    }

    pub fn to_text(&self) -> String {
        let body: Vec<String> = self.lines.iter().map(|l| match l {
            Line::Other(s) => s.clone(),
            Line::Entry(e) => e.text(),
        }).collect();
        let mut out = body.join("\n");
        if self.trailing_newline && !self.lines.is_empty() {
            out.push('\n');
        }
        if self.crlf {
            out = out.replace('\n', "\r\n");
        }
        out
    }
}

/// The .env files of a project: .env, .env.local, then the other .env.* (examples last).
pub fn files(folder: &str) -> Vec<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(folder)
        .map(|d| d.flatten().filter(|e| e.path().nx_is_file()).filter_map(|e| e.file_name().to_str().map(String::from)).filter(|n| n == ".env" || n.starts_with(".env.")).collect())
        .unwrap_or_default();
    let rank = |n: &str| match n {
        ".env" => 0,
        ".env.local" => 1,
        n if is_template(n) => 3,
        _ => 2,
    };
    v.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    v
}

/// .env.example, .env.sample, .env.template, .env.dist: meant to be committed.
pub fn is_template(name: &str) -> bool {
    [".example", ".sample", ".template", ".dist", ".defaults"].iter().any(|s| name.ends_with(s))
}

/// The variables of a project for {{NAME}}: .env, then .env.local over it.
pub fn variables(folder: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for name in [".env", ".env.local"] {
        let Ok(text) = crate::os::fs::read_to_string(Path::new(folder).join(name)) else { continue };
        for e in parse(&text).entries() {
            match out.iter_mut().find(|(k, _)| *k == e.key) {
                Some(slot) => slot.1 = e.value.clone(),
                None => out.push((e.key.clone(), e.value.clone())),
            }
        }
    }
    out
}

/// Whether git ignores `name` in `folder`: `git check-ignore` in a repository, else the patterns of .gitignore.
pub fn ignored(folder: &str, name: &str) -> bool {
    let dir = Path::new(folder);
    let in_repo = crate::os::process::Command::new("git").envs(crate::agents::git_trust_env()).args(["-C", folder, "rev-parse", "--is-inside-work-tree"]).output().map(|o| o.status.success()).unwrap_or(false);
    if in_repo {
        if let Ok(s) = crate::os::process::Command::new("git").envs(crate::agents::git_trust_env()).args(["-C", folder, "check-ignore", "-q", "--", name]).status() {
            return s.success();
        }
    }
    let text = crate::os::fs::read_to_string(dir.join(".gitignore")).unwrap_or_default();
    gitignore_matches(&text, name)
}

/// A small .gitignore matcher for a file at the root: exact names, `*` globs, negations; enough for .env names.
pub fn gitignore_matches(text: &str, name: &str) -> bool {
    let mut ignored = false;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (neg, pat) = match l.strip_prefix('!') {
            Some(p) => (true, p),
            None => (false, l),
        };
        let pat = pat.trim_start_matches("**/").trim_start_matches('/');
        if pat.ends_with('/') {
            continue;
        }
        if glob(pat, name) {
            ignored = !neg;
        }
    }
    ignored
}

fn glob(pat: &str, s: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = s.chars().collect();
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| go(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(&p, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# database\nDB_HOST=localhost\nDB_PASS=\"p@ss word\" # keep me\n\nexport TOKEN='abc#def'\nMULTI=\"line1\nline2\"\nBARE=x # note\nnot a pair\n";

    #[test]
    fn parses_values_and_comments() {
        let f = parse(SAMPLE);
        assert_eq!(f.get("DB_HOST"), Some("localhost"));
        assert_eq!(f.get("DB_PASS"), Some("p@ss word"));
        assert_eq!(f.get("TOKEN"), Some("abc#def"));
        assert_eq!(f.get("MULTI"), Some("line1\nline2"));
        assert_eq!(f.get("BARE"), Some("x"));
        assert_eq!(f.entries().len(), 5);
        assert!(f.entries()[2].export);
    }

    #[test]
    fn round_trip_keeps_everything() {
        assert_eq!(parse(SAMPLE).to_text(), SAMPLE);
        let crlf = SAMPLE.replace('\n', "\r\n");
        assert_eq!(parse(&crlf).to_text(), crlf);
        assert_eq!(parse("A=1").to_text(), "A=1");
    }

    #[test]
    fn edits_only_touch_their_line() {
        let mut f = parse(SAMPLE);
        f.set("DB_PASS", "new \"secret\"");
        f.set("BARE", "y");
        f.set("ADDED", "1 2");
        f.remove("DB_HOST");
        let out = f.to_text();
        assert_eq!(
            out,
            "# database\nDB_PASS=\"new \\\"secret\\\"\" # keep me\n\nexport TOKEN='abc#def'\nMULTI=\"line1\nline2\"\nBARE=y # note\nnot a pair\nADDED=\"1 2\"\n"
        );
        let again = parse(&out);
        assert_eq!(again.get("DB_PASS"), Some("new \"secret\""));
        assert_eq!(again.get("ADDED"), Some("1 2"));
        f.rename("BARE", "BARE2");
        assert_eq!(parse(&f.to_text()).get("BARE2"), Some("y"));
    }

    #[test]
    fn gitignore() {
        assert!(gitignore_matches("node_modules/\n.env\n", ".env"));
        assert!(gitignore_matches(".env*\n!.env.example\n", ".env.local"));
        assert!(!gitignore_matches(".env*\n!.env.example\n", ".env.example"));
        assert!(gitignore_matches("*.local\n", ".env.local"));
        assert!(!gitignore_matches("dist\n", ".env"));
        assert!(gitignore_matches("/.env\n", ".env"));
    }
}
