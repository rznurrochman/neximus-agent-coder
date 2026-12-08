//! The secret scanner: rules for the common keys and tokens (AWS, GitHub, GitLab, Slack, Stripe, Google, OpenAI,
//! Anthropic, npm, Hugging Face, SendGrid, private keys, JWTs, database URLs with a password, and generic
//! `password = "…"` assignments that pass an entropy check), run over the working tree (what .gitignore hides is
//! left out), the staged changes (the pre-commit hook) or the whole git history (`git log -p`). gitleaks and
//! trufflehog are run too when installed and asked for.
//!
//! What is not a secret is kept in `.neximus-secrets-ignore` at the root of the project (shared with the team and
//! read by the hook): `fp:<fingerprint>` for one finding (rule + value, so it survives moves), or a path glob
//! (`tests/fixtures/**`). A line holding `neximus:allow` (or `gitleaks:allow`) is skipped too.
#[allow(unused_imports)]
use crate::os::NxPath;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const IGNORE_FILE: &str = ".neximus-secrets-ignore";
const MAX_FILE: u64 = 2 * 1024 * 1024;

struct RuleDef {
    id: &'static str,
    title: &'static str,
    pattern: &'static str,
    /// the capture group that holds the secret (0: the whole match)
    group: usize,
    /// a minimum Shannon entropy (bits per character) of the secret, 0 for none
    entropy: f64,
    /// a value that may be a placeholder (generic assignments, URLs): the placeholder filter applies
    loose: bool,
}

const DEFS: &[RuleDef] = &[
    RuleDef { id: "private-key", title: "Private key", pattern: r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP |ENCRYPTED )?PRIVATE KEY(?: BLOCK)?-----", group: 0, entropy: 0.0, loose: false },
    RuleDef { id: "aws-access-key-id", title: "AWS access key ID", pattern: r"\b((?:AKIA|ASIA|ABIA|ACCA)[0-9A-Z]{16})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "aws-secret-access-key", title: "AWS secret access key", pattern: r#"(?i)aws.{0,20}?(?:secret|private)?.{0,10}?(?:access)?.{0,5}?key["']?\s*(?:=|:|=>|:=)\s*["']?([A-Za-z0-9/+=]{40})(?:[^A-Za-z0-9/+=]|$)"#, group: 1, entropy: 4.0, loose: false },
    RuleDef { id: "github-token", title: "GitHub token", pattern: r"\b((?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,255})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "github-fine-grained-pat", title: "GitHub fine-grained token", pattern: r"\b(github_pat_[A-Za-z0-9_]{82})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "gitlab-token", title: "GitLab token", pattern: r"\b((?:glpat|gldt|glrt|glptt|glsoat)-[A-Za-z0-9_\-]{20,})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "slack-token", title: "Slack token", pattern: r"\b(xox[baprse]-[A-Za-z0-9-]{10,})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "slack-webhook", title: "Slack webhook", pattern: r"(https://hooks\.slack\.com/(?:services|workflows)/[A-Za-z0-9+/]{30,})", group: 1, entropy: 0.0, loose: false },
    RuleDef { id: "stripe-key", title: "Stripe secret key", pattern: r"\b((?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "google-api-key", title: "Google API key", pattern: r"\b(AIza[0-9A-Za-z_\-]{35})(?:[^0-9A-Za-z_\-]|$)", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "google-oauth-secret", title: "Google OAuth client secret", pattern: r"\b(GOCSPX-[A-Za-z0-9_\-]{28})", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "anthropic-api-key", title: "Anthropic API key", pattern: r"\b(sk-ant-(?:api|admin)\d{2}-[A-Za-z0-9_\-]{80,})", group: 1, entropy: 3.5, loose: false },
    RuleDef { id: "openai-api-key", title: "OpenAI API key", pattern: r"\b(sk-(?:(?:proj|svcacct|admin)-[A-Za-z0-9_\-]{40,}|[A-Za-z0-9]{20}T3BlbkFJ[A-Za-z0-9]{20}))", group: 1, entropy: 3.5, loose: false },
    RuleDef { id: "npm-token", title: "npm access token", pattern: r"\b(npm_[A-Za-z0-9]{36})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "huggingface-token", title: "Hugging Face token", pattern: r"\b(hf_[A-Za-z]{34})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "sendgrid-key", title: "SendGrid API key", pattern: r"\b(SG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43})\b", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "jwt", title: "JSON Web Token", pattern: r"\b(eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,})", group: 1, entropy: 3.0, loose: false },
    RuleDef { id: "database-url", title: "Password in a connection URL", pattern: r"(?i)\b(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|rediss|amqps?|mssql|sqlserver)://[^:@/\s]+:([^@/\s]{4,})@", group: 1, entropy: 2.5, loose: true },
    RuleDef {
        id: "generic-secret",
        title: "Password or secret assignment",
        pattern: r#"(?i)(?:^|[^a-z0-9])[a-z0-9_.\-]*(?:password|passwd|pwd|passphrase|secret|api[_.\-]?key|apikey|access[_.\-]?token|auth[_.\-]?token|client[_.\-]?secret|private[_.\-]?key)[a-z0-9_.\-]*["']?\s*(?:=|:|:=|=>)\s*(?:["'`]([^"'`\s]{8,200})["'`]|([^\s"'`,;#&(){}<>\[\]]{8,200}))"#,
        group: 1,
        entropy: 3.0,
        loose: true,
    },
];

struct Rule {
    def: &'static RuleDef,
    re: Regex,
}

fn rules() -> &'static [Rule] {
    static R: OnceLock<Vec<Rule>> = OnceLock::new();
    R.get_or_init(|| DEFS.iter().map(|def| Rule { def, re: Regex::new(def.pattern).expect("secret rule") }).collect())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Finding {
    pub rule: String,
    pub title: String,
    /// relative to the project
    pub file: String,
    pub line: usize,
    /// the value, masked: never shown whole
    pub masked: String,
    /// rule + value hashed: what `.neximus-secrets-ignore` names
    pub fp: String,
    /// the commit, for a finding in the history
    pub commit: String,
    /// "neximus", "gitleaks", "trufflehog"
    pub source: String,
    /// trufflehog checked it against the provider and it works
    pub verified: bool,
}

/// Shannon entropy in bits per character.
pub fn entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = std::collections::HashMap::new();
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    let n = s.chars().count() as f64;
    counts.values().map(|&c| {
        let p = c as f64 / n;
        -p * p.log2()
    }).sum()
}

/// The first 4 characters and the last 2 of a value, the rest as stars (short values: the first character only).
pub fn mask(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    if n <= 8 {
        return chars.first().map(|c| format!("{c}{}", "*".repeat(n.saturating_sub(1)))).unwrap_or_default();
    }
    let stars = (n - 6).min(16);
    format!("{}{}{}", chars[..4].iter().collect::<String>(), "*".repeat(stars), chars[n - 2..].iter().collect::<String>())
}

pub fn fingerprint(rule: &str, secret: &str) -> String {
    let mut h = Sha256::new();
    h.update(rule.as_bytes());
    h.update([0u8]);
    h.update(secret.as_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A value that only stands for a secret: a variable, a template, a placeholder, a function call.
fn placeholder(v: &str) -> bool {
    let l = v.to_lowercase();
    const WORDS: &[&str] = &[
        "example", "changeme", "change_me", "change-me", "placeholder", "your_", "your-", "yourpass", "<", "${", "{{", "%s", "%(", "process.env", "os.environ", "getenv", "env(", "dummy", "redacted", "xxxx", "****", "....", "secret_here", "password123", "not-a-secret", "notasecret", "fake", "sample", "lorem",
    ];
    if WORDS.iter().any(|w| l.contains(w)) || v.starts_with('$') || v.starts_with('@') || v.starts_with('%') {
        return true;
    }
    // one character repeated
    let first = v.chars().next().unwrap_or(' ');
    if v.chars().all(|c| c == first) {
        return true;
    }
    // an identifier or a path in code: self.secret, config.api_key, settings::TOKEN
    static IDENT: OnceLock<Regex> = OnceLock::new();
    let ident = IDENT.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(?:(?:\.|::|->)[A-Za-z_][A-Za-z0-9_]*)+$").unwrap());
    if ident.is_match(v) {
        return true;
    }
    // a constant name (UPPER_CASE) or a lower_snake word only: a reference, not a value
    if v.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()) && v.contains('_') {
        return true;
    }
    if v.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '-') {
        return true;
    }
    false
}

/// A private key header that starts a key: alone on its line (a .pem, a string spanning lines) or followed by the
/// key's base64 in the same string ("-----BEGIN …-----\nMIIE…"). A header that code compares with
/// (`starts_with("-----BEGIN RSA PRIVATE KEY-----")`) is not a key.
fn key_block(before: &str, after: &str) -> bool {
    let b = before.trim_end();
    let b_ok = b.is_empty() || (b.ends_with(['"', '\'', '`', '=']) && !b.trim_end_matches(['"', '\'', '`', '#', 'r']).trim_end().ends_with(['(', ',']));
    let a = after.trim_start_matches('\r');
    if a.trim().is_empty() {
        return b_ok;
    }
    let body = a.strip_prefix("\\n").or_else(|| a.strip_prefix('\n')).unwrap_or("");
    // "Proc-Type: 4,ENCRYPTED" headers come first in some PEM keys
    body.starts_with("Proc-Type") || body.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/').count() >= 20
}

/// An unquoted value that is code rather than a secret: a call (`encode(`), a path (`a.b.c`, `x::y`, `~/.config`),
/// a regex, an identifier (`secret_b64`, `newPassword`), an expression. A random value without quotes (.env, YAML)
/// nearly always holds a digit; one without is taken for a word.
fn code_like(v: &str, next: Option<char>) -> bool {
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH.get_or_init(|| Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*(?:(?:\.|::|->|\?\.)[A-Za-z0-9_$]+)+$").unwrap());
    matches!(next, Some('(') | Some('.') | Some('[') | Some('?'))
        || v.starts_with([':', '/', '~', '\\', '.', '!'])
        || v.contains(['\\', '|', '?', '!'])
        || !v.chars().any(|c| c.is_ascii_digit())
        || path.is_match(v)
        || (v.contains('_') && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The secrets of one line: (rule index, secret).
fn scan_line(line: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    if line.contains("neximus:allow") || line.contains("gitleaks:allow") || line.len() > 20_000 {
        return out;
    }
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (i, r) in rules().iter().enumerate() {
        for caps in r.re.captures_iter(line) {
            let m = caps.get(r.def.group).or_else(|| caps.get(2)).or_else(|| caps.get(0));
            let Some(m) = m else { continue };
            let secret = m.as_str();
            // a match inside one already found (a JWT in a generic assignment) is reported once
            if taken.iter().any(|&(a, b)| m.start() < b && a < m.end()) {
                continue;
            }
            if r.def.entropy > 0.0 && entropy(secret) < r.def.entropy {
                continue;
            }
            if r.def.loose && placeholder(secret) {
                continue;
            }
            if r.def.id == "private-key" && !key_block(&line[..m.start()], &line[m.end()..]) {
                continue;
            }
            // the well-known examples of the documentations (AWS's AKIA…EXAMPLE, jwt.io's token)
            if secret.contains("EXAMPLE") || secret.ends_with("SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c") {
                continue;
            }
            if r.def.id == "generic-secret" {
                // a path, a template ({password}), a constant or a name (AES-256-GCM), quoted or not
                if secret.starts_with(['~', '/', '\\', ':', '{']) || secret.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-' || c == '_') {
                    continue;
                }
                if caps.get(1).is_none() && code_like(secret, line[m.end()..].chars().next()) {
                    continue;
                }
            }
            if r.def.id == "generic-secret" {
                // two kinds of characters at least (letters and digits or symbols)
                let classes = [secret.chars().any(|c| c.is_ascii_lowercase()), secret.chars().any(|c| c.is_ascii_uppercase()), secret.chars().any(|c| c.is_ascii_digit()), secret.chars().any(|c| !c.is_ascii_alphanumeric())];
                if classes.iter().filter(|x| **x).count() < 2 {
                    continue;
                }
            }
            taken.push((m.start(), m.end()));
            out.push((i, secret.to_string()));
        }
    }
    out
}

fn finding(rule: usize, secret: &str, file: &str, line: usize, commit: &str) -> Finding {
    let def = rules()[rule].def;
    let masked = if def.id == "private-key" { secret.to_string() } else { mask(secret) };
    // a private key's header is the same in every file: its place is part of what is ignored
    let fp_value = if def.id == "private-key" { format!("{file}\0{secret}") } else { secret.to_string() };
    Finding { rule: def.id.into(), title: def.title.into(), file: file.into(), line, masked, fp: fingerprint(def.id, &fp_value), commit: commit.into(), source: "neximus".into(), verified: false }
}

/// The findings of a text (a file's content).
pub fn scan_text(text: &str, file: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        for (rule, secret) in scan_line(line) {
            out.push(finding(rule, &secret, file, n + 1, ""));
        }
    }
    out
}

// ---------- the allowlist ----------

#[derive(Clone, Debug, Default)]
pub struct Allow {
    fps: HashSet<String>,
    globs: Vec<Regex>,
}

/// A path glob as a regex: `**` any folders, `*` within a name, `?` one character; without a `/` it matches the
/// file's name anywhere.
pub fn glob_re(glob: &str) -> Option<Regex> {
    let g = glob.trim().trim_start_matches("./").trim_start_matches('/');
    if g.is_empty() {
        return None;
    }
    let mut re = String::new();
    let mut chars = g.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    re.push_str("(?:.*/)?");
                } else {
                    re.push_str(".*");
                }
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    let full = if g.contains('/') {
        format!("^{re}{}$", if g.ends_with('/') { ".*" } else { "(?:/.*)?" })
    } else {
        format!("(?:^|/){re}(?:/.*)?$")
    };
    Regex::new(&full).ok()
}

impl Allow {
    pub fn parse(text: &str) -> Allow {
        let mut a = Allow::default();
        for l in text.lines() {
            let l = l.split(" #").next().unwrap_or("").trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            if let Some(fp) = l.strip_prefix("fp:") {
                a.fps.insert(fp.trim().to_lowercase());
            } else if let Some(re) = glob_re(l.strip_prefix("path:").unwrap_or(l)) {
                a.globs.push(re);
            }
        }
        a
    }
    pub fn load(root: &Path) -> Allow {
        Allow::parse(&crate::os::fs::read_to_string(root.join(IGNORE_FILE)).unwrap_or_default())
    }
    pub fn path_ignored(&self, rel: &str) -> bool {
        self.globs.iter().any(|g| g.is_match(rel))
    }
    pub fn ignores(&self, f: &Finding) -> bool {
        self.fps.contains(&f.fp) || self.path_ignored(&f.file)
    }
    pub fn len(&self) -> usize {
        self.fps.len() + self.globs.len()
    }
}

/// Adds a finding to `.neximus-secrets-ignore` (made when missing).
pub fn add_to_allowlist(root: &Path, f: &Finding) -> std::io::Result<()> {
    use std::io::Write;
    let path = root.join(IGNORE_FILE);
    let new = !path.nx_exists();
    let mut file = crate::os::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    if new {
        writeln!(file, "# Not secrets, for the secret scanner of Neximus Agent Coder (Quality > Secrets) and its pre-commit hook.\n# fp:<fingerprint> ignores one finding; a path glob (tests/fixtures/**) ignores files.")?;
    } else if !crate::os::fs::read_to_string(&path).unwrap_or_default().ends_with('\n') {
        writeln!(file)?;
    }
    writeln!(file, "fp:{}  # {} in {}:{}", f.fp, f.rule, f.file, f.line)
}

// ---------- the working tree ----------

fn binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&b| b == 0)
}

/// Scans the files of the project that .gitignore keeps (hidden files included, .git left out). `progress` gets the
/// number of files read so far now and then.
pub fn scan_tree(root: &Path, cancel: &AtomicBool, progress: &dyn Fn(usize)) -> Vec<Finding> {
    if crate::os::remote() {
        progress(0);
        return crate::os::calls::call("quality.scan", serde_json::json!({ "root": root })).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    let allow = Allow::load(root);
    let mut out = Vec::new();
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .ignore(true)
        .parents(true)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    let mut files = 0usize;
    for entry in walk.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.nx_is_file()) {
            continue;
        }
        let p = entry.path();
        let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned();
        if rel == IGNORE_FILE || allow.path_ignored(&rel) {
            continue;
        }
        if entry.metadata().map(|m| m.len() > MAX_FILE).unwrap_or(true) {
            continue;
        }
        let Ok(bytes) = crate::os::fs::read(p) else { continue };
        if binary(&bytes) {
            continue;
        }
        files += 1;
        if files % 200 == 0 {
            progress(files);
        }
        let text = String::from_utf8_lossy(&bytes);
        out.extend(scan_text(&text, &rel).into_iter().filter(|f| !allow.ignores(f)));
    }
    progress(files);
    out
}

// ---------- diffs: staged changes and history ----------

/// An added line of a unified diff: (commit, file, line in the new file, text).
#[derive(Clone, Debug, PartialEq)]
pub struct Added {
    pub commit: String,
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// Reads a diff (from `git diff -U0` or `git log -p -U0 --format=%x01%h`) line by line and gives its added lines.
/// The counts of the hunk headers tell content from headers (an added line "++ x" is not a file header).
pub struct DiffReader {
    commit: String,
    file: String,
    line: usize,
    old_left: usize,
    new_left: usize,
}

impl DiffReader {
    pub fn new() -> DiffReader {
        DiffReader { commit: String::new(), file: String::new(), line: 0, old_left: 0, new_left: 0 }
    }
    pub fn feed(&mut self, l: &str) -> Option<Added> {
        if self.old_left > 0 || self.new_left > 0 {
            match l.as_bytes().first() {
                Some(b'+') if self.new_left > 0 => {
                    self.new_left -= 1;
                    let a = Added { commit: self.commit.clone(), file: self.file.clone(), line: self.line, text: l[1..].to_string() };
                    self.line += 1;
                    return (!self.file.is_empty()).then_some(a);
                }
                Some(b'-') if self.old_left > 0 => {
                    self.old_left -= 1;
                    return None;
                }
                Some(b' ') => {
                    self.old_left = self.old_left.saturating_sub(1);
                    self.new_left = self.new_left.saturating_sub(1);
                    self.line += 1;
                    return None;
                }
                Some(b'\\') => return None,
                _ => {
                    self.old_left = 0;
                    self.new_left = 0;
                }
            }
        }
        if let Some(c) = l.strip_prefix('\u{1}') {
            self.commit = c.trim().to_string();
            self.file.clear();
        } else if l.starts_with("diff --git ") {
            self.file.clear();
        } else if let Some(f) = l.strip_prefix("+++ ") {
            self.file = if f.trim() == "/dev/null" { String::new() } else { f.strip_prefix("b/").unwrap_or(f).trim_end().to_string() };
        } else if let Some(h) = l.strip_prefix("@@ ") {
            // @@ -a,b +c,d @@ (a count left out is 1)
            let count = |p: &str| -> (usize, usize) {
                let mut it = p[1..].split(',');
                let start = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                let n = it.next().map(|n| n.parse().unwrap_or(0)).unwrap_or(1);
                (start, n)
            };
            let mut parts = h.split_whitespace();
            let old = parts.next().filter(|p| p.starts_with('-')).map(count).unwrap_or((0, 0));
            let new = parts.next().filter(|p| p.starts_with('+')).map(count).unwrap_or((0, 0));
            self.line = new.0;
            self.old_left = old.1;
            self.new_left = new.1;
        }
        None
    }
}

impl Default for DiffReader {
    fn default() -> Self {
        DiffReader::new()
    }
}

/// The findings of the added lines of a diff.
pub fn scan_diff(diff: &str, allow: &Allow) -> Vec<Finding> {
    let mut r = DiffReader::new();
    let mut out = Vec::new();
    for l in diff.lines() {
        if let Some(a) = r.feed(l) {
            if a.file == IGNORE_FILE || allow.path_ignored(&a.file) {
                continue;
            }
            for (rule, secret) in scan_line(&a.text) {
                let f = finding(rule, &secret, &a.file, a.line, &a.commit);
                if !allow.ignores(&f) {
                    out.push(f);
                }
            }
        }
    }
    out
}

fn git(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.envs(crate::agents::git_trust_env());
    c.current_dir(root).env("GIT_PAGER", "cat").env("LC_ALL", "C").stdin(Stdio::null());
    c
}

/// The staged changes of a repository (what `git commit` would record).
pub fn scan_staged(root: &Path) -> Result<Vec<Finding>, String> {
    let o = git(root).args(["diff", "--cached", "-U0", "--no-color", "--no-ext-diff", "--diff-filter=ACMR"]).output().map_err(|e| format!("git: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(scan_diff(&String::from_utf8_lossy(&o.stdout), &Allow::load(root)))
}

/// Every commit of every branch, newest first (streamed: a long history does not sit in memory). A secret found
/// in several commits is reported once, at the commit that added it first. `progress` gets the commits read.
pub fn scan_history(root: &Path, cancel: &AtomicBool, progress: &dyn Fn(usize)) -> Result<Vec<Finding>, String> {
    let allow = Allow::load(root);
    let mut child = git(root)
        .args(["log", "-p", "--all", "-U0", "--no-color", "--no-ext-diff", "--no-renames", "--format=%x01%h"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut r = DiffReader::new();
    let mut out: Vec<Finding> = Vec::new();
    let mut commits = 0usize;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        if line.starts_with('\u{1}') {
            commits += 1;
            if commits % 50 == 0 {
                progress(commits);
            }
        }
        if let Some(a) = r.feed(line) {
            if a.text.len() > 20_000 || a.file == IGNORE_FILE || allow.path_ignored(&a.file) {
                continue;
            }
            for (rule, secret) in scan_line(&a.text) {
                let f = finding(rule, &secret, &a.file, a.line, &a.commit);
                if allow.ignores(&f) {
                    continue;
                }
                // newest first: a later (older) commit replaces the place
                match out.iter_mut().find(|x| x.fp == f.fp && x.file == f.file) {
                    Some(x) => *x = f,
                    None => out.push(f),
                }
            }
        }
    }
    let _ = child.wait();
    progress(commits);
    Ok(out)
}

// ---------- gitleaks and trufflehog ----------

/// The JSON report of gitleaks: [{RuleID, Description, File, StartLine, Secret, Commit}].
pub fn parse_gitleaks(json: &str, root: &str) -> Vec<Finding> {
    let Ok(serde_json::Value::Array(a)) = serde_json::from_str::<serde_json::Value>(json.trim()) else { return Vec::new() };
    a.iter()
        .map(|x| {
            let s = |k: &str| x[k].as_str().unwrap_or("").to_string();
            let rule = s("RuleID");
            let secret = s("Secret");
            let commit: String = s("Commit").chars().take(7).collect();
            Finding {
                title: if s("Description").is_empty() { rule.clone() } else { s("Description") },
                file: super::rel_to(root, &s("File")),
                line: x["StartLine"].as_u64().unwrap_or(0) as usize,
                masked: mask(&secret),
                fp: fingerprint(&rule, &secret),
                rule,
                commit,
                source: "gitleaks".into(),
                verified: false,
            }
        })
        .collect()
}

/// The JSON lines of trufflehog (filesystem or git source).
pub fn parse_trufflehog(text: &str, root: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for l in text.lines() {
        let Ok(x) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        let Some(det) = x["DetectorName"].as_str() else { continue };
        let data = &x["SourceMetadata"]["Data"];
        let meta = if data["Git"].is_object() { &data["Git"] } else { &data["Filesystem"] };
        let raw = x["Raw"].as_str().unwrap_or("").to_string();
        out.push(Finding {
            rule: det.to_lowercase(),
            title: format!("{det} (trufflehog)"),
            file: super::rel_to(root, meta["file"].as_str().unwrap_or("")),
            line: meta["line"].as_u64().unwrap_or(0) as usize,
            masked: mask(&raw),
            fp: fingerprint(&det.to_lowercase(), &raw),
            commit: meta["commit"].as_str().unwrap_or("").chars().take(7).collect(),
            source: "trufflehog".into(),
            verified: x["Verified"].as_bool().unwrap_or(false),
        });
    }
    out
}

/// Runs gitleaks (dir / git mode; v8.19+ commands, else the older `detect`). None when it is not installed.
pub fn run_gitleaks(root: &Path, history: bool) -> Option<Result<Vec<Finding>, String>> {
    super::which("gitleaks")?;
    let r = root.to_string_lossy().into_owned();
    let report = std::env::temp_dir().join(format!("nx-gitleaks-{}-{}.json", std::process::id(), super::now_nanos()));
    let rep = report.to_string_lossy().into_owned();
    let common = ["--report-format", "json", "--report-path", rep.as_str(), "--no-banner", "--exit-code", "0"];
    let mut args: Vec<&str> = if history { vec!["git", r.as_str()] } else { vec!["dir", r.as_str()] };
    args.extend(common);
    let t = std::time::Duration::from_secs(900);
    let mut o = super::run(&r, "gitleaks", &args, &[], t, None);
    if o.as_ref().map(|o| !o.ok()).unwrap_or(true) {
        let mut old: Vec<&str> = vec!["detect", "--source", r.as_str()];
        if !history {
            old.push("--no-git");
        }
        old.extend(common);
        o = super::run(&r, "gitleaks", &old, &[], t, None);
    }
    let res = match o {
        Ok(o) if o.ok() => Ok(parse_gitleaks(&crate::os::fs::read_to_string(&report).unwrap_or_default(), &r)),
        Ok(o) => Err(format!("gitleaks: {}", o.stderr.lines().last().unwrap_or("failed"))),
        Err(e) => Err(e),
    };
    let _ = crate::os::fs::remove_file(&report);
    Some(res)
}

/// Runs trufflehog (filesystem or git source). None when it is not installed.
pub fn run_trufflehog(root: &Path, history: bool) -> Option<Result<Vec<Finding>, String>> {
    super::which("trufflehog")?;
    let r = root.to_string_lossy().into_owned();
    let url = format!("file://{r}");
    let args: Vec<&str> = if history { vec!["git", url.as_str(), "--json", "--no-update"] } else { vec!["filesystem", r.as_str(), "--json", "--no-update"] };
    Some(match super::run(&r, "trufflehog", &args, &[], std::time::Duration::from_secs(900), None) {
        Ok(o) => Ok(parse_trufflehog(&o.stdout, &r)),
        Err(e) => Err(e),
    })
}

/// Adds the findings of another tool that the scanner has not reported at the same place.
pub fn merge_findings(into: &mut Vec<Finding>, other: Vec<Finding>, allow: &Allow) {
    for f in other {
        if allow.ignores(&f) {
            continue;
        }
        if into.iter().any(|x| x.file == f.file && x.line == f.line && (x.fp == f.fp || x.masked.get(..4) == f.masked.get(..4))) {
            continue;
        }
        into.push(f);
    }
}

// ---------- the command line: `neximus --scan-secrets [--staged | --history] [folder]` ----------

/// Prints the findings and exits 1 when there are some (the pre-commit hook rejects the commit), 0 when none,
/// 2 on an error.
pub fn cli(args: &[String]) -> i32 {
    let staged = args.iter().any(|a| a == "--staged");
    let history = args.iter().any(|a| a == "--history");
    let dir = args.iter().find(|a| !a.starts_with("--")).cloned().unwrap_or_else(|| ".".into());
    let root = crate::os::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone().into());
    let cancel = AtomicBool::new(false);
    let res = if staged {
        scan_staged(&root)
    } else if history {
        scan_history(&root, &cancel, &|_| {})
    } else {
        Ok(scan_tree(&root, &cancel, &|_| {}))
    };
    match res {
        Err(e) => {
            eprintln!("neximus: secret scan failed: {e}");
            2
        }
        Ok(v) if v.is_empty() => {
            if !staged {
                println!("neximus: no secrets found");
            }
            0
        }
        Ok(v) => {
            let what = if staged { " in the staged changes" } else if history { " in the history" } else { "" };
            eprintln!("\nneximus: {} possible secret{}{what}:", v.len(), if v.len() == 1 { "" } else { "s" });
            for f in &v {
                let at = if f.commit.is_empty() { String::new() } else { format!("  ({})", f.commit) };
                eprintln!("  {}:{}  {}  {}  fp:{}{at}", f.file, f.line, f.title, f.masked, f.fp);
            }
            if staged {
                eprintln!("\nThe commit was stopped. Remove the secret (use an environment variable or a secret store), or if it is not a secret:");
                eprintln!("  add its fp:… line to {IGNORE_FILE}, put `neximus:allow` in a comment on that line, or commit with --no-verify.");
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // the keys are made at run time, so that this file holds no key a scanner would report
    fn k(parts: &[&str]) -> String {
        parts.concat()
    }

    fn rules_of(line: &str) -> Vec<String> {
        scan_text(line, "f").into_iter().map(|f| f.rule).collect()
    }

    #[test]
    fn true_positives() {
        let cases = [
            (k(&["-----BEGIN RSA ", "PRIVATE KEY-----"]), "private-key"),
            (k(&["-----BEGIN OPENSSH ", "PRIVATE KEY-----"]), "private-key"),
            (k(&["    let pem = \"-----BEGIN EC ", "PRIVATE KEY-----"]), "private-key"),
            (k(&["key = \"-----BEGIN ", "PRIVATE KEY-----\\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\""]), "private-key"),
            (format!("id = {}", k(&["AKIA", "Z7QXW3RT5YUP9KMB"])), "aws-access-key-id"),
            (format!("aws_secret_access_key = {}", k(&["wJalrXUtnFEMI/K7MDENG/", "bPxRfiCYzX9q2mV4kL"])), "aws-secret-access-key"),
            (format!("token: {}", k(&["ghp_", "aB3dE5fG7hI9jK1lM3nO5pQ7rS9tU1vW3xY5"])), "github-token"),
            (k(&["github_pat_", "11ABCDEFG0123456789abc_", "aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789aBcDeFgHiJkLmNoPqRsTuvW"]), "github-fine-grained-pat"),
            (format!("GITLAB={}", k(&["glpat-", "x9Yz8Wv7Ut6Sr5Qp4On3"])), "gitlab-token"),
            (k(&["xoxb-", "1234567890-0987654321-AbCdEfGhIjKlMnOpQrStUvWx"]), "slack-token"),
            (k(&["https://hooks.slack.com/services/", "T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX"]), "slack-webhook"),
            (format!("stripe = '{}'", k(&["sk_live_", "51HxYzAbCdEfGhIjKlMn0pQr"])), "stripe-key"),
            (format!("key={}", k(&["AIza", "SyD-9tSrke72PouQMnMX-a7eZSW0jkFMBWY"])), "google-api-key"),
            (k(&["GOCSPX-", "AbCdEfGhIjKlMnOpQrStUvWx12_-"]), "google-oauth-secret"),
            (format!("OPENAI_API_KEY={}", k(&["sk-proj-", "Ab3De5Gh7Jk9Mn1Pq3St5Vw7Yz9Bc1Ef3Hi5Kl7No9Qr1Tu3Wx5"])), "openai-api-key"),
            (format!("x = {}", k(&["sk-ant-api03-", "aB3dE5fG7hI9jK1lM3nO5pQ7rS9tU1vW3xY5zA7bC9dE1fG3hI5jK7lM9nO1pQ3rS5tU7vW9xY1zA3bC5dE7fG9-", "AA"])), "anthropic-api-key"),
            (k(&["//registry.npmjs.org/:_authToken=", "npm_", "aB3dE5fG7hI9jK1lM3nO5pQ7rS9tU1vW3xY5"]), "npm-token"),
            (k(&["Authorization: Bearer ", "eyJhbGciOiJIUzI1NiJ9", ".", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", ".", "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"]), "jwt"),
            (k(&["DATABASE_URL=postgres://app:", "Zx9#kQ2vLm", "@db.internal:5432/app"]), "database-url"),
            (k(&["password = \"", "Tr0ub4dor&3xK!", "\""]), "generic-secret"),
            (k(&["DB_PASSWORD=", "q8Vz2LmP0xK7"]), "generic-secret"),
            (k(&["\"client_secret\": \"", "9f8e7d6c5b4a3f2e1d0c", "\""]), "generic-secret"),
        ];
        for (line, rule) in cases {
            let got = rules_of(&line);
            assert!(got.contains(&rule.to_string()), "{rule} not found in {line:?}: {got:?}");
        }
        // one finding for a JWT in an assignment, by the JWT rule
        let jwt = k(&["token = \"", "eyJhbGciOiJIUzI1NiJ9", ".", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", ".", "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", "\""]);
        let got = rules_of(&jwt);
        assert_eq!(got.len(), 1, "{got:?}");
    }

    #[test]
    fn false_positives() {
        let lines = [
            "password = os.environ['DB_PASSWORD']",
            "password = get_password()",
            "let password: String = String::new();",
            "password = self.password",
            "api_key = config.api_key",
            "PASSWORD=${DB_PASSWORD}",
            "password = \"changeme123\"",
            "secret: \"<your-secret-here>\"",
            "password = \"xxxxxxxxxxxx\"",
            "password = \"aaaaaaaaaaaa\"",
            "token = \"{{ secrets.TOKEN }}\"",
            "const SECRET_KEY = process.env.SECRET_KEY;",
            "password_field = \"password_confirmation\"",
            "postgres://user:password@localhost/db",
            "postgres://user:${PASS}@localhost/db",
            "the password is required, see docs",
            "secret = SECRET_FROM_ENV",
            &k(&["id = ", "AKIA", "XXXXXXXXXXXXXXXX"]),
            &k(&["password = \"", "Tr0ub4dor&3xK!", "\"  # neximus:allow"]),
            "integrity sha512-Abc123+/xyz== (package-lock)",
            "\"version\": \"1.2.3\"",
            "headers: { 'X-Neximus-Passphrase': encodePassphrase(q('[data-restore-pass]').value) },",
            "backup.create({ passphrase: req.body?.passphrase, history: req.body?.history !== false });",
            "{ serverId, passphrase: f.passphrase?.value || undefined, trustHostKey }",
            "if (step === 0 && /old passphrase:\\s*$/i.test(tail)) {",
            "const SECRET_NAME = /pass|secret|token|api[_-]?key|private[_-]?key|credential|auth/i;",
            "githubSlug('https://x-access-token:abc@github.com/me/app.git')",
            "the key for saved passwords: `~/.config/neximus/secret.key`",
            "json!({ \"tunnel_secret\": secret_b64 })",
            "password = DEFAULT_LOGIN.1.into();",
            "let pw = crate::secrets::unprotect(&value)?;",
            "password: newPassword,",
            "//! Passwords: AES-256-GCM, the key in ~/.config",
            "format!(\"{password}\")",
            &k(&["if text.starts_with(\"-----BEGIN RSA ", "PRIVATE KEY-----\") {"]),
            &k(&["const HEADERS: [&str; 2] = [\"-----BEGIN ", "PRIVATE KEY-----\", \"x\"];"]),
            &k(&["id = ", "AKIA", "IOSFODNN7EXAMPLE"]),
        ];
        for l in lines {
            let got = rules_of(l);
            assert!(got.is_empty(), "{l:?} gave {got:?}");
        }
    }

    #[test]
    fn masking_and_fingerprints() {
        assert_eq!(mask("AKIAZ7QXW3RT5YUP9KMB"), "AKIA**************MB"); // neximus:allow (a test value)
        assert_eq!(mask("abcdefgh"), "a*******");
        assert_eq!(mask(""), "");
        let long = "x".repeat(100);
        assert_eq!(mask(&long).len(), 4 + 16 + 2);
        let f = scan_text(&format!("k={}", k(&["AKIA", "Z7QXW3RT5YUP9KMB"])), "a.py");
        assert_eq!(f[0].masked, "AKIA**************MB");
        assert!(!f[0].masked.contains("Z7QXW3"));
        assert_eq!(f[0].fp.len(), 16);
        // the same value elsewhere has the same fingerprint
        let g = scan_text(&format!("\n\nx={}", k(&["AKIA", "Z7QXW3RT5YUP9KMB"])), "b.py");
        assert_eq!(f[0].fp, g[0].fp);
        assert_eq!(g[0].line, 3);
        assert!(entropy("aaaa") < 0.01);
        assert!(entropy("abcd") > 1.99 && entropy("abcd") < 2.01);
    }

    #[test]
    fn allowlist_and_globs() {
        assert!(glob_re("tests/fixtures/**").unwrap().is_match("tests/fixtures/a/b.json"));
        assert!(!glob_re("tests/fixtures/**").unwrap().is_match("src/tests/fixtures/a"));
        assert!(glob_re("*.pem").unwrap().is_match("certs/dev.pem"));
        assert!(glob_re("**/*.snap").unwrap().is_match("a/b/c.snap"));
        assert!(glob_re("**/*.snap").unwrap().is_match("c.snap"));
        assert!(glob_re("docs").unwrap().is_match("docs/x.md"));
        let line = format!("k={}", k(&["AKIA", "Z7QXW3RT5YUP9KMB"]));
        let f = &scan_text(&line, "src/a.py")[0];
        let a = Allow::parse(&format!("# comment\nfp:{}  # aws in src/a.py:1\ntests/**\n", f.fp));
        assert!(a.ignores(f));
        assert_eq!(a.len(), 2);
        let mut other = f.clone();
        other.fp = "0000".into();
        assert!(!a.ignores(&other));
        other.file = "tests/x.py".into();
        assert!(a.ignores(&other));

        let d = std::env::temp_dir().join(format!("nxq-allow-{}", std::process::id()));
        crate::os::fs::create_dir_all(&d).unwrap();
        add_to_allowlist(&d, f).unwrap();
        add_to_allowlist(&d, &other).unwrap();
        let text = crate::os::fs::read_to_string(d.join(IGNORE_FILE)).unwrap();
        assert!(text.starts_with("# Not secrets"));
        assert_eq!(text.matches("fp:").count(), 3);
        assert!(Allow::load(&d).ignores(f));
        crate::os::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn tree_respects_gitignore() {
        let d = std::env::temp_dir().join(format!("nxq-tree-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&d);
        crate::os::fs::create_dir_all(d.join("src")).unwrap();
        crate::os::fs::create_dir_all(d.join("build")).unwrap();
        crate::os::fs::create_dir_all(d.join(".git")).unwrap();
        let key = k(&["AKIA", "Z7QXW3RT5YUP9KMB"]);
        crate::os::fs::write(d.join(".gitignore"), "build/\n.env\n").unwrap();
        crate::os::fs::write(d.join("src/config.py"), format!("import os\nKEY = '{key}'\n")).unwrap();
        crate::os::fs::write(d.join("build/out.js"), format!("k='{key}'")).unwrap();
        crate::os::fs::write(d.join(".env"), format!("K={key}")).unwrap();
        crate::os::fs::write(d.join(".git/config"), format!("k={key}")).unwrap();
        crate::os::fs::write(d.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        crate::os::fs::write(d.join(".hidden.yml"), format!("key: {key}\n")).unwrap();
        let v = scan_tree(&d, &AtomicBool::new(false), &|_| {});
        let mut files: Vec<String> = v.iter().map(|f| format!("{}:{}", f.file, f.line)).collect();
        files.sort();
        assert_eq!(files, [".hidden.yml:1", "src/config.py:2"]);
        crate::os::fs::write(d.join(IGNORE_FILE), ".hidden.yml\n").unwrap();
        assert_eq!(scan_tree(&d, &AtomicBool::new(false), &|_| {}).len(), 1);
        crate::os::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn diffs() {
        let key = k(&["AKIA", "Z7QXW3RT5YUP9KMB"]);
        let diff = format!(
            "\u{1}abc1234\ndiff --git a/x.py b/x.py\nindex 1..2 100644\n--- a/x.py\n+++ b/x.py\n@@ -10,0 +11,2 @@ def f():\n+ok = 1\n+k = '{key}'\ndiff --git a/gone.py b/gone.py\n--- a/gone.py\n+++ /dev/null\n@@ -1 +0,0 @@\n-k = '{key}'\n"
        );
        let v = scan_diff(&diff, &Allow::default());
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].commit.as_str()), ("x.py", 12, "abc1234"));
    }

    #[test]
    fn git_staged_and_history() {
        if super::super::which("git").is_none() {
            return;
        }
        let d = std::env::temp_dir().join(format!("nxq-git-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&d);
        crate::os::fs::create_dir_all(&d).unwrap();
        let g = |args: &[&str]| {
            let o = Command::new("git").args(args).current_dir(&d).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        g(&["init", "-q", "-b", "main"]);
        let key = k(&["ghp_", "aB3dE5fG7hI9jK1lM3nO5pQ7rS9tU1vW3xY5"]);
        crate::os::fs::write(d.join("a.txt"), format!("one\ntoken={key}\n")).unwrap();
        g(&["add", "a.txt"]);
        let staged = scan_staged(&d).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!((staged[0].file.as_str(), staged[0].line), ("a.txt", 2));
        g(&["commit", "-q", "--no-verify", "-m", "one"]);
        crate::os::fs::write(d.join("a.txt"), "one\n").unwrap();
        g(&["commit", "-q", "--no-verify", "-am", "two"]);
        assert!(scan_staged(&d).unwrap().is_empty());
        assert!(scan_tree(&d, &AtomicBool::new(false), &|_| {}).is_empty());
        let h = scan_history(&d, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].commit.len(), 7);
        // the cli: exit 1 with findings, 0 without
        assert_eq!(cli(&["--history".into(), d.to_string_lossy().into_owned()]), 1);
        assert_eq!(cli(&["--staged".into(), d.to_string_lossy().into_owned()]), 0);
        crate::os::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn other_tools_reports() {
        let gl = r#"[{"Description":"AWS Access Key","StartLine":3,"EndLine":3,"Match":"key=AKIA...","Secret":"AKIAZ7QXW3RT5YUP9KMB","File":"/p/src/a.py","Commit":"","RuleID":"aws-access-token","Fingerprint":"src/a.py:aws-access-token:3"}]"#; // neximus:allow (a test value)
        let v = parse_gitleaks(gl, "/p");
        assert_eq!((v[0].file.as_str(), v[0].line, v[0].source.as_str()), ("src/a.py", 3, "gitleaks"));
        assert!(!v[0].masked.contains("Z7QXW3"));
        let th = r#"{"SourceMetadata":{"Data":{"Filesystem":{"file":"/p/.env","line":2}}},"DetectorName":"Github","Verified":true,"Raw":"ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
not json"#;
        let t = parse_trufflehog(th, "/p");
        assert_eq!(t.len(), 1);
        assert!(t[0].verified);
        assert_eq!(t[0].file, ".env");
        let mut mine = scan_text(&format!("\n\nk={}", k(&["AKIA", "Z7QXW3RT5YUP9KMB"])), "src/a.py");
        merge_findings(&mut mine, v, &Allow::default());
        assert_eq!(mine.len(), 1, "the same place is reported once");
        merge_findings(&mut mine, t, &Allow::default());
        assert_eq!(mine.len(), 2);
    }
}
