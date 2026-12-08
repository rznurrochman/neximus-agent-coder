//! The Caddy engine of the Proxy menu: Caddy's own config (the Caddyfile) read and changed in place, with
//! Caddy's automatic HTTPS. What Neximus writes:
//!
//!   <Caddyfile dir>/neximus/<kind>-<id>.caddy[.off]   one host each (a site block); ".off" = disabled
//!   <Caddyfile dir>/neximus/access-<id>.caddy        access lists (a snippet "(neximus-access-<id>)")
//!   <Caddyfile dir>/neximus/certs/<name>/            uploaded certificates
//!   <Caddyfile dir>/neximus/cloudflare.env           CF_API_TOKEN, when caddy runs without systemd
//!   /etc/systemd/system/caddy.service.d/neximus-cloudflare.conf   CF_API_TOKEN for the caddy service
//!   the Caddyfile: one line "import neximus/*.caddy", added once
//!
//! Each managed file carries a "# neximus-meta:" line with the item as JSON, like nginx.rs. The site blocks Neximus
//! did not write (the Caddyfile and the files it imports) show as "external" items: the simple ones (one
//! reverse_proxy, a redir, respond 404 / abort, root + file_server, basic_auth, tls) in the form, the others as
//! text. Saving one replaces exactly that block, after checking the file is still what was read. Every change is
//! one transaction on the server: the touched files are backed up, written, `caddy validate` checks the whole
//! config, Caddy reloads; on any failure the backup comes back and Caddy's message is shown. In a container the
//! files are written on the server through its mounts and caddy runs inside it (`docker exec`).
use super::host::Opts;
use super::json::J;
use super::nginx::{self as ng, Cert};
use super::proxy::{self, Job};
use super::target::{Place, Target};
use super::{b64, err, fail, last_lines, shq, Fail, R};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub const MARK: &str = "# neximus-managed: Neximus writes this file; edit it in the Proxy menu, not here";
const META: &str = "# neximus-meta: ";
/// The folder of Neximus's files, next to the Caddyfile.
pub const DIR: &str = "neximus";
pub const IMPORT_LINE: &str = "import neximus/*.caddy";
const IMPORT_NOTE: &str = "# Neximus: the hosts of its Proxy menu (one file each)";
pub const DISABLED_BEGIN: &str = "# neximus-disabled-begin";
pub const DISABLED_END: &str = "# neximus-disabled-end";
pub const HOST_KINDS: &[&str] = &["proxy", "redirect", "dead", "static"];
pub const TLS_MODES: &[&str] = &["auto", "internal", "email", "dns", "custom", "files", "off"];
pub const DEFAULT_CONF: &str = "/etc/caddy/Caddyfile";
pub const DROPIN: &str = "/etc/systemd/system/caddy.service.d/neximus-cloudflare.conf";
pub const CF_ENV: &str = "CF_API_TOKEN";
pub const CF_MODULE: &str = "dns.providers.cloudflare";
const PATH: &str = "export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH\"";
/// Where Caddy keeps its certificates when nothing else says: the Debian/RPM service (HOME=/var/lib/caddy), root,
/// and the official Docker image (XDG_DATA_HOME=/data).
const STORAGE: &[&str] = &["/var/lib/caddy/.local/share/caddy", "/root/.local/share/caddy", "/data/caddy"];

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).unwrap()
}

// ---------- the Caddyfile: tokens ----------

/// One token of a Caddyfile, with where it is (byte offsets) and its unquoted text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tok {
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// logical line: a backslash at the end of a line continues it; the tokens of one logical line are a directive
    pub lline: usize,
    /// the logical line the token ends on (quoted text and heredocs can span lines)
    pub end_lline: usize,
    pub quoted: bool,
}

pub struct Lexed {
    pub toks: Vec<Tok>,
    /// (start, end) of every comment
    pub comments: Vec<(usize, usize)>,
}

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\r'
}

/// Caddy's lexer: words split at whitespace, "quoted" and `backtick` words, `#` comments at a word's start,
/// heredocs (<<END ... END), and a backslash at a line's end joining two lines.
pub fn lex(src: &str) -> R<Lexed> {
    let b = src.as_bytes();
    let n = b.len();
    let (mut i, mut line, mut ll) = (0usize, 1usize, 1usize);
    let mut toks = Vec::new();
    let mut comments = Vec::new();
    loop {
        while i < n {
            let c = b[i];
            if c == b'\n' {
                line += 1;
                ll += 1;
                i += 1;
            } else if c == b'\\' && b.get(i + 1) == Some(&b'\n') {
                line += 1;
                i += 2;
            } else if c == b'\\' && b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') {
                line += 1;
                i += 3;
            } else if is_blank(c) {
                i += 1;
            } else {
                break;
            }
        }
        if i >= n {
            break;
        }
        if b[i] == b'#' {
            let s = i;
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            comments.push((s, i));
            continue;
        }
        if b[i..].starts_with(b"<<") {
            if let Some((tok, next, lines)) = heredoc(src, i, line, ll)? {
                line += lines;
                ll += lines;
                i = next;
                toks.push(tok);
                continue;
            }
        }
        let (start, tline, tll) = (i, line, ll);
        let mut buf: Vec<u8> = Vec::new();
        let (mut quoted, mut in_q, mut in_bt) = (false, false, false);
        while i < n {
            let c = b[i];
            if in_q {
                if c == b'\\' && b.get(i + 1) == Some(&b'"') {
                    buf.push(b'"');
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    in_q = false;
                    i += 1;
                    continue;
                }
                if c == b'\n' {
                    line += 1;
                    ll += 1;
                }
                buf.push(c);
                i += 1;
                continue;
            }
            if in_bt {
                if c == b'`' {
                    in_bt = false;
                    i += 1;
                    continue;
                }
                if c == b'\n' {
                    line += 1;
                    ll += 1;
                }
                buf.push(c);
                i += 1;
                continue;
            }
            if is_blank(c) || c == b'\n' {
                break;
            }
            if c == b'\\' && (b.get(i + 1) == Some(&b'\n') || (b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n'))) {
                break;
            }
            if c == b'"' {
                in_q = true;
                quoted = true;
                i += 1;
                continue;
            }
            if c == b'`' {
                in_bt = true;
                quoted = true;
                i += 1;
                continue;
            }
            if c == b'\\' && b.get(i + 1) == Some(&b'"') {
                buf.push(b'"');
                i += 2;
                continue;
            }
            buf.push(c);
            i += 1;
        }
        if in_q || in_bt {
            return fail(format!("Line {tline}: a quote is not closed."));
        }
        toks.push(Tok { text: String::from_utf8_lossy(&buf).into_owned(), start, end: i, line: tline, lline: tll, end_lline: ll, quoted });
    }
    Ok(Lexed { toks, comments })
}

/// `<<MARKER` up to a line starting with MARKER; the closing line's indentation is taken off every line.
fn heredoc(src: &str, i: usize, line: usize, ll: usize) -> R<Option<(Tok, usize, usize)>> {
    let b = src.as_bytes();
    let mut j = i + 2;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') {
        j += 1;
    }
    if j == i + 2 {
        return Ok(None);
    }
    let marker = &src[i + 2..j];
    let mut k = j;
    if b.get(k) == Some(&b'\r') {
        k += 1;
    }
    if b.get(k) != Some(&b'\n') {
        return Ok(None);
    }
    let mut pos = k + 1;
    let mut lines: Vec<&str> = Vec::new();
    loop {
        let end = src[pos..].find('\n').map(|e| pos + e).unwrap_or(src.len());
        let l = src[pos..end].trim_end_matches('\r');
        let body = l.trim_start();
        if body.starts_with(marker) && body[marker.len()..].chars().next().is_none_or(|c| c.is_whitespace()) {
            let indent = &l[..l.len() - body.len()];
            let text = lines.iter().map(|x| x.strip_prefix(indent).unwrap_or(x)).collect::<Vec<_>>().join("\n");
            let tok_end = pos + indent.len() + marker.len();
            let nl = lines.len() + 1;
            return Ok(Some((Tok { text, start: i, end: tok_end, line, lline: ll, end_lline: ll + nl, quoted: true }, tok_end, nl)));
        }
        lines.push(l);
        if end >= src.len() {
            return fail(format!("Line {line}: the heredoc <<{marker} is not closed."));
        }
        pos = end + 1;
    }
}

// ---------- the Caddyfile: directives and blocks ----------

/// A directive (the words of one logical line) and its block, with the byte range it covers.
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub args: Vec<Tok>,
    pub kids: Option<Vec<Node>>,
    pub start: usize,
    pub end: usize,
}

impl Node {
    pub fn name(&self) -> &str {
        self.args.first().map(|t| t.text.as_str()).unwrap_or("")
    }

    pub fn words(&self) -> Vec<&str> {
        self.args.iter().map(|t| t.text.as_str()).collect()
    }

    pub fn line(&self) -> usize {
        self.args.first().map(|t| t.line).unwrap_or(0)
    }
}

fn is_open(t: &Tok) -> bool {
    !t.quoted && t.text == "{"
}

fn is_close(t: &Tok) -> bool {
    !t.quoted && t.text == "}"
}

fn parse_nodes(toks: &[Tok], pos: &mut usize, depth: usize) -> R<Vec<Node>> {
    let mut out = Vec::new();
    while *pos < toks.len() {
        if is_close(&toks[*pos]) {
            if depth == 0 {
                return fail(format!("Line {}: a }} closes a block that was not opened.", toks[*pos].line));
            }
            return Ok(out);
        }
        let first = *pos;
        let mut args = Vec::new();
        loop {
            let t = toks[*pos].clone();
            let el = t.end_lline;
            args.push(t);
            *pos += 1;
            if *pos >= toks.len() || toks[*pos].lline != el || is_close(&toks[*pos]) {
                break;
            }
        }
        let mut node = Node { start: toks[first].start, end: args.last().map(|t| t.end).unwrap_or(0), ..Default::default() };
        if args.last().is_some_and(is_open) {
            args.pop();
            let kids = parse_nodes(toks, pos, depth + 1)?;
            if *pos >= toks.len() {
                return fail(format!("Line {}: the block opened here is not closed (a }} is missing).", toks[first].line));
            }
            node.end = toks[*pos].end;
            *pos += 1;
            node.kids = Some(kids);
        }
        if let Some(t) = args.iter().find(|t| is_open(t)) {
            return fail(format!("Line {}: a {{ must end its line.", t.line));
        }
        node.args = args;
        out.push(node);
    }
    if depth > 0 {
        return fail("A block is not closed (a } is missing).");
    }
    Ok(out)
}

/// What a top-level part of a Caddyfile is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Global,
    Snippet,
    Import,
    Site,
    Other,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    /// a site's addresses, a snippet's name, an import's arguments
    pub keys: Vec<String>,
    pub node: Node,
    /// the byte range in the file: from the start of the first line to the closing brace
    pub start: usize,
    pub end: usize,
    pub line: usize,
    /// a file that is one site without braces (its addresses on the first line)
    pub braceless: bool,
    /// a site switched off by Neximus (commented out between the disabled markers)
    pub disabled: bool,
    /// it has comments inside (the form would lose them)
    pub comments: bool,
    /// the text as in the file (for a disabled site: without the comment signs)
    pub raw: String,
}

pub struct Doc {
    pub text: String,
    pub entries: Vec<Entry>,
}

impl Doc {
    pub fn sites(&self) -> Vec<&Entry> {
        self.entries.iter().filter(|e| e.kind == Kind::Site).collect()
    }

    pub fn snippets(&self) -> Vec<String> {
        self.entries.iter().filter(|e| e.kind == Kind::Snippet).filter_map(|e| e.keys.first().cloned()).collect()
    }
}

pub fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

fn line_of(text: &str, pos: usize) -> usize {
    text[..pos].matches('\n').count() + 1
}

/// A site's addresses: words split at commas.
fn split_keys(args: &[Tok]) -> Vec<String> {
    args.iter().flat_map(|t| t.text.split(',').map(|s| s.trim().to_string()).collect::<Vec<_>>()).filter(|s| !s.is_empty()).collect()
}

/// Parses a Caddyfile into its top-level parts, keeping where each one is.
pub fn parse(text: &str) -> R<Doc> {
    let lx = lex(text)?;
    let mut pos = 0;
    let nodes = parse_nodes(&lx.toks, &mut pos, 0)?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut i = 0;
    while i < nodes.len() {
        let nd = nodes[i].clone();
        let name = nd.name().to_string();
        let mut braceless = false;
        let mut node = nd.clone();
        let kind = if nd.args.is_empty() {
            if entries.is_empty() {
                Kind::Global
            } else {
                Kind::Other
            }
        } else if nd.kids.is_some() && name.starts_with('(') && name.ends_with(')') && nd.args.len() == 1 {
            Kind::Snippet
        } else if name == "import" && nd.kids.is_none() {
            Kind::Import
        } else if nd.kids.is_some() {
            Kind::Site
        } else if !entries.iter().any(|e| e.kind == Kind::Site) {
            // Caddy reads a file whose first site has no braces as that one site
            braceless = true;
            node.kids = Some(nodes[i + 1..].to_vec());
            node.end = nodes.last().map(|n| n.end).unwrap_or(nd.end);
            i = nodes.len() - 1;
            Kind::Site
        } else {
            Kind::Other
        };
        let keys = match kind {
            Kind::Site => split_keys(&nd.args),
            Kind::Snippet => vec![name.trim_start_matches('(').trim_end_matches(')').to_string()],
            Kind::Import => nd.words()[1..].iter().map(|s| s.to_string()).collect(),
            _ => vec![],
        };
        let start = line_start(text, node.start);
        let end = node.end;
        let comments = lx.comments.iter().any(|(s, _)| *s > node.start && *s < end);
        entries.push(Entry { kind, keys, start, end, line: line_of(text, node.start), braceless, disabled: false, comments, raw: text[start..end].to_string(), node });
        i += 1;
    }
    entries.extend(disabled_sites(text));
    entries.sort_by_key(|e| e.start);
    Ok(Doc { text: text.to_string(), entries })
}

/// The sites Neximus switched off: lines commented out between DISABLED_BEGIN and DISABLED_END.
fn disabled_sites(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut pos = 0;
    let mut begin: Option<usize> = None;
    let mut inner: Vec<&str> = Vec::new();
    for l in text.split_inclusive('\n') {
        let t = l.trim_end_matches(['\n', '\r']);
        let s = t.trim_start();
        if s.starts_with(DISABLED_BEGIN) {
            begin = Some(pos);
            inner.clear();
        } else if s.starts_with(DISABLED_END) {
            if let Some(b) = begin.take() {
                let raw = uncomment(&inner);
                let end = pos + t.len();
                if let Ok(doc) = parse(&raw) {
                    if let Some(site) = doc.entries.into_iter().find(|e| e.kind == Kind::Site) {
                        out.push(Entry { start: b, end, line: line_of(text, b), disabled: true, raw: raw.clone(), ..site });
                    }
                }
            }
        } else if begin.is_some() {
            inner.push(t);
        }
        pos += l.len();
    }
    out
}

fn uncomment(lines: &[&str]) -> String {
    lines.iter().map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l)).collect::<Vec<_>>().join("\n")
}

/// A site block commented out, so Caddy skips it and Neximus can switch it on again.
pub fn comment_out(raw: &str) -> String {
    let body: Vec<String> = raw.split('\n').map(|l| if l.is_empty() { "#".to_string() } else { format!("# {l}") }).collect();
    format!("{DISABLED_BEGIN} (switched off in the Proxy menu of Neximus)\n{}\n{DISABLED_END}", body.join("\n"))
}

// ---------- printing ----------

/// A directive to print: its words and its block.
#[derive(Debug, Clone, PartialEq)]
pub struct D {
    pub words: Vec<String>,
    pub kids: Option<Vec<D>>,
}

impl D {
    pub fn new(words: &[&str]) -> D {
        D { words: words.iter().map(|w| w.to_string()).collect(), kids: None }
    }

    pub fn block(words: &[&str], kids: Vec<D>) -> D {
        D { words: words.iter().map(|w| w.to_string()).collect(), kids: Some(kids) }
    }

    pub fn of(n: &Node) -> D {
        D { words: n.args.iter().map(|t| t.text.clone()).collect(), kids: n.kids.as_ref().map(|k| k.iter().map(D::of).collect()) }
    }
}

/// A word as Caddy reads it back: quoted when it has spaces, quotes or a leading #, or is empty or a brace.
pub fn word(w: &str) -> String {
    let plain = !w.is_empty() && w != "{" && w != "}" && !w.starts_with('#') && !w.starts_with("<<") && !w.contains(|c: char| c.is_whitespace() || c == '"' || c == '`');
    if plain {
        return w.to_string();
    }
    if w.contains('\n') && !w.contains('`') {
        return format!("`{w}`");
    }
    format!("\"{}\"", w.replace('"', "\\\""))
}

/// Directives as Caddy formats them: one per line, blocks indented with tabs.
pub fn print(ds: &[D], depth: usize) -> String {
    let mut out = String::new();
    let tabs = "\t".repeat(depth);
    for d in ds {
        let line = d.words.iter().map(|w| word(w)).collect::<Vec<_>>().join(" ");
        match &d.kids {
            Some(k) => {
                out.push_str(&format!("{tabs}{}{{\n", if line.is_empty() { String::new() } else { format!("{line} ") }));
                out.push_str(&print(k, depth + 1));
                out.push_str(&format!("{tabs}}}\n"));
            }
            None => out.push_str(&format!("{tabs}{line}\n")),
        }
    }
    out
}

fn tab_indent(text: &str) -> String {
    text.split('\n').map(|l| if l.trim().is_empty() { String::new() } else { format!("\t{l}") }).collect::<Vec<_>>().join("\n")
}

/// Takes the indentation of the first line off every line.
fn dedent(text: &str) -> String {
    let first = text.split('\n').next().unwrap_or("");
    let ind = &first[..first.len() - first.trim_start().len()];
    text.split('\n').map(|l| l.strip_prefix(ind).unwrap_or(l)).collect::<Vec<_>>().join("\n")
}

// ---------- values ----------

/// A folder for `root`: absolute, plain characters only.
pub fn root_path(v: &J) -> R<String> {
    let p = ng::s(v);
    if !re(r"^/[A-Za-z0-9._/@+~-]*$").is_match(&p) || p.contains("..") || p.len() > 300 {
        return fail(format!("\"{p}\" is not a valid folder (an absolute path like /var/www/site, without spaces or quotes)."));
    }
    Ok(p)
}

/// The index files of a static site: names separated by spaces.
pub fn index_files(v: &J) -> R<String> {
    let t = ng::s(v);
    let names: Vec<&str> = t.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).collect();
    if names.iter().any(|n| !re(r"^[A-Za-z0-9._-]{1,100}$").is_match(n)) || names.len() > 10 {
        return fail("The index files are names like index.html, separated by spaces.");
    }
    Ok(names.join(" "))
}

/// A certificate or key file given by path (an external `tls cert key`).
fn file_path(v: &J, what: &str) -> R<String> {
    let p = ng::s(v);
    if !re(r"^/[A-Za-z0-9._/@+~-]+$").is_match(&p) || p.contains("..") || p.len() > 300 {
        return fail(format!("The {what} must be an absolute file path without spaces or quotes."));
    }
    Ok(p)
}

/// Custom Caddy lines: braces balanced (ng::snippet), shown with Caddy's name.
fn caddy_snippet(v: &J) -> R<String> {
    ng::snippet(v).map_err(|e| err(e.to_string().replace("custom nginx configuration", "custom Caddy configuration")))
}

fn version_at_least(version: &str, major: u32, minor: u32) -> bool {
    let Some(m) = re(r"(\d+)\.(\d+)").captures(version) else { return false };
    let (a, b) = (m[1].parse::<u32>().unwrap_or(0), m[2].parse::<u32>().unwrap_or(0));
    a > major || (a == major && b >= minor)
}

/// Caddy 2.8 renamed basicauth to basic_auth (the old name still works, with a warning).
pub fn basic_auth_name(version: &str) -> &'static str {
    if version_at_least(version, 2, 8) {
        "basic_auth"
    } else {
        "basicauth"
    }
}

/// An id from the place and text of an external block: it changes when the block changes, so a save of a block
/// that changed on the server since it was read finds nothing.
fn ext_id(prefix: char, file: &str, index: usize, raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{file}\n{index}\n{raw}").as_bytes());
    let hex: String = h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{prefix}{hex}")
}

fn is_matcher(w: &str) -> bool {
    w.starts_with('@') || w.starts_with('/') || w == "*"
}

/// `reverse_proxy` upstreams: [scheme://]host[:port] -> (scheme, host, port).
pub fn parse_upstream(u: &str) -> Option<(String, String, i64)> {
    let (scheme, rest) = if let Some(r) = u.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = u.strip_prefix("http://") {
        ("http", r)
    } else if u.contains("://") {
        return None;
    } else {
        ("http", u)
    };
    if rest.is_empty() || rest.contains('/') || rest.contains('{') {
        return None;
    }
    let (host, port) = if let Some(r) = rest.strip_prefix('[') {
        let (h, after) = r.split_once(']')?;
        (format!("[{h}]"), after.strip_prefix(':').map(String::from))
    } else {
        match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.to_string())),
            None => (rest.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<i64>().ok().filter(|p| (1..=65535).contains(p))?,
        None => {
            if scheme == "https" {
                443
            } else {
                80
            }
        }
    };
    let host = ng::forward_host(&J::s(&host)).ok()?;
    Some((scheme.to_string(), host, port))
}

fn upstream(scheme: &str, host: &str, port: &J) -> String {
    if scheme == "https" {
        format!("https://{host}:{}", port.text())
    } else {
        format!("{host}:{}", port.text())
    }
}

// ---------- items ----------

/// A host (proxy, redirect, dead, static) or an access list, checked, with Caddy's fields: `tls` (auto, internal,
/// email, dns = Cloudflare DNS challenge, custom = an uploaded certificate, files = cert/key paths, off = plain
/// HTTP), `tlsEmail`, `tlsCert`/`tlsKey`, `hostHeader` and `insecureSkipVerify` (proxy), `root`/`index` (static).
pub fn normalize(kind: &str, input: &J, existing_id: Option<String>) -> R<J> {
    if kind == "access" {
        return ng::normalize_access(input, existing_id);
    }
    if !HOST_KINDS.contains(&kind) {
        return fail(format!("Unknown kind \"{kind}\"."));
    }
    let mut cleaned = input.clone();
    cleaned.remove("snippet");
    if let J::Arr(locs) = input.get("locations") {
        cleaned.set("locations", J::Arr(locs.iter().map(|l| { let mut l = l.clone(); l.remove("snippet"); l }).collect()));
    }
    let base = if kind == "static" { "dead" } else { kind };
    let mut item = ng::normalize_host(base, &cleaned, existing_id)?;
    item.set("kind", J::s(kind));
    item.set("snippet", J::Str(caddy_snippet(input.get("snippet"))?));
    if kind == "proxy" {
        let mut locs = Vec::new();
        for (i, l) in item.get("locations").arr().iter().enumerate() {
            let mut l = l.clone();
            l.set("snippet", J::Str(caddy_snippet(input.get("locations").arr().get(i).map(|x| x.get("snippet")).unwrap_or(&J::Null))?));
            locs.push(l);
        }
        item.set("locations", J::Arr(locs));
        let https = item.get("scheme").as_str() == "https";
        item.set("websockets", J::Bool(true));
        item.set("blockExploits", J::Bool(false));
        item.set("hostHeader", J::Bool(ng::flag(input.get("hostHeader"), false)));
        item.set("insecureSkipVerify", J::Bool(https && ng::flag(input.get("insecureSkipVerify"), false)));
    }
    if kind == "redirect" {
        item.set("blockExploits", J::Bool(false));
    }
    if kind == "static" {
        item.set("root", J::Str(root_path(input.get("root"))?));
        item.set("index", J::Str(index_files(input.get("index"))?));
    }
    // TLS: Caddy's own unless something else is picked; an uploaded certificate means "custom"
    let cert = item.get("certificate").text();
    let mut tls = ng::s(input.get("tls"));
    if tls.is_empty() {
        tls = if cert.starts_with("custom:") { "custom".into() } else { "auto".into() };
    }
    if !TLS_MODES.contains(&tls.as_str()) {
        return fail(format!("Unknown HTTPS setting \"{tls}\"."));
    }
    let on = tls != "off";
    item.set("tls", J::Str(tls.clone()));
    item.set("tlsEmail", J::Str(if tls == "email" { ng::email(input.get("tlsEmail"), true)? } else { String::new() }));
    item.set("tlsCert", J::Str(if tls == "files" { file_path(input.get("tlsCert"), "certificate file")? } else { String::new() }));
    item.set("tlsKey", J::Str(if tls == "files" { file_path(input.get("tlsKey"), "key file")? } else { String::new() }));
    if tls == "custom" && !cert.starts_with("custom:") {
        return fail("Pick the uploaded certificate to use.");
    }
    item.set("certificate", J::Str(if tls == "custom" { cert } else { String::new() }));
    // Caddy redirects to HTTPS and speaks HTTP/2 by itself
    item.set("forceSsl", J::Bool(on));
    item.set("http2", J::Bool(on));
    let hsts = on && ng::flag(input.get("hsts"), false);
    item.set("hsts", J::Bool(hsts));
    item.set("hstsSubdomains", J::Bool(hsts && ng::flag(input.get("hstsSubdomains"), false)));
    let wildcard = item.get("domains").strs().iter().any(|d| d.starts_with("*."));
    if wildcard && ["auto", "email"].contains(&tls.as_str()) {
        return fail("A wildcard domain (*.example.com) needs the Cloudflare DNS challenge, Caddy's internal certificate or an uploaded one.");
    }
    if let J::Obj(_) = input.get("tunnel") {
        item.set("tunnel", input.get("tunnel").clone());
    }
    Ok(item)
}

/// What a host's Caddy text needs besides the item.
pub struct Ctx<'a> {
    /// the Caddyfile's folder as caddy sees it (for uploaded certificates)
    pub dir: &'a str,
    pub access: &'a dyn Fn(&str) -> Option<J>,
    /// an external block's own basic_auth directive, kept as it is when the block is saved in the form
    pub keep_auth: Option<String>,
}

pub fn cert_files(dir: &str, cert_id: &str) -> Option<(String, String)> {
    let name = ng::cert_name(cert_id.strip_prefix("custom:")?).ok()?;
    Some((format!("{dir}/{DIR}/certs/{name}/fullchain.pem"), format!("{dir}/{DIR}/certs/{name}/privkey.pem")))
}

/// The site block of a host.
pub fn site_text(item: &J, ctx: &Ctx) -> R<String> {
    let first = item.get("domains").arr().first().map(|d| d.text()).unwrap_or_default();
    let tls = item.get("tls").as_str();
    let off = tls == "off";
    let addrs: Vec<String> = item.get("domains").strs().iter().map(|d| if off { format!("http://{d}") } else { d.clone() }).collect();
    let mut lines: Vec<String> = Vec::new();
    let mut strip_auth = false;
    let al = item.get("accessList").text();
    if !al.is_empty() {
        if al.starts_with('y') {
            match &ctx.keep_auth {
                Some(t) => lines.push(t.clone()),
                None => return fail(format!("The access list of {first} is missing.")),
            }
        } else {
            let Some(list) = (ctx.access)(&al) else { return fail(format!("The access list of {first} is missing.")) };
            lines.push(format!("import neximus-access-{}", list.get("id").text()));
            strip_auth = !list.get("users").arr().is_empty() && !list.get("passAuth").is_true();
        }
    }
    match tls {
        "internal" => lines.push("tls internal".into()),
        "email" => lines.push(format!("tls {}", word(item.get("tlsEmail").as_str()))),
        "dns" => lines.push(print(&[D::block(&["tls"], vec![D::new(&["dns", "cloudflare", "{env.CF_API_TOKEN}"])])], 0).trim_end().to_string()),
        "custom" => {
            let Some((c, k)) = cert_files(ctx.dir, item.get("certificate").as_str()) else { return fail(format!("The certificate of {first} is missing. Pick another one.")) };
            lines.push(format!("tls {c} {k}"));
        }
        "files" => lines.push(format!("tls {} {}", item.get("tlsCert").text(), item.get("tlsKey").text())),
        _ => {}
    }
    if !off && item.get("hsts").is_true() {
        lines.push(format!("header Strict-Transport-Security {}", word(&format!("max-age=63072000{}", if item.get("hstsSubdomains").is_true() { "; includeSubDomains" } else { "" }))));
    }
    match item.get("kind").as_str() {
        "proxy" => {
            for l in item.get("locations").arr() {
                let path = l.get("path").text();
                let m = format!("{path}*");
                let up = upstream(l.get("scheme").as_str(), l.get("forwardHost").as_str(), l.get("forwardPort"));
                let sn = l.get("snippet").as_str();
                if sn.is_empty() {
                    lines.push(format!("reverse_proxy {m} {up}"));
                } else {
                    lines.push(format!("route {m} {{\n{}\n\treverse_proxy {up}\n}}", tab_indent(sn)));
                }
            }
            let up = upstream(item.get("scheme").as_str(), item.get("forwardHost").as_str(), item.get("forwardPort"));
            let mut kids = Vec::new();
            if item.get("hostHeader").is_true() {
                kids.push(D::new(&["header_up", "Host", "{upstream_hostport}"]));
            }
            if strip_auth {
                kids.push(D::new(&["header_up", "-Authorization"]));
            }
            if item.get("insecureSkipVerify").is_true() {
                kids.push(D::block(&["transport", "http"], vec![D::new(&["tls_insecure_skip_verify"])]));
            }
            let d = if kids.is_empty() { D::new(&["reverse_proxy", &up]) } else { D::block(&["reverse_proxy", &up], kids) };
            lines.push(print(&[d], 0).trim_end().to_string());
        }
        "redirect" => {
            let to = item.get("redirectTo").text();
            let has_scheme = re(r"(?i)^https?://").is_match(&to);
            let rs = item.get("redirectScheme").as_str();
            let scheme = if rs == "auto" || rs.is_empty() { "{scheme}" } else { rs };
            let target = if has_scheme { to.clone() } else { format!("{scheme}://{to}") };
            let target = target.strip_suffix('/').unwrap_or(&target).to_string();
            lines.push(format!("redir {}{} {}", target, if item.get("preservePath").is_true() { "{uri}" } else { "" }, item.get("code").text()));
        }
        "static" => {
            lines.push(format!("root * {}", item.get("root").text()));
            let idx = item.get("index").text();
            if idx.is_empty() {
                lines.push("file_server".into());
            } else {
                lines.push(format!("file_server {{\n\tindex {idx}\n}}"));
            }
        }
        _ => lines.push("respond 404".into()),
    }
    let sn = item.get("snippet").text();
    if !sn.is_empty() {
        lines.push(sn);
    }
    Ok(format!("{} {{\n{}\n}}\n", addrs.join(", "), tab_indent(&lines.join("\n"))))
}

/// The snippet of an access list: IP rules first (route keeps their order), then the users.
pub fn access_text(list: &J, hashes: &HashMap<String, String>, basic_auth: &str) -> R<String> {
    let id = list.get("id").text();
    let clients = list.get("clients").arr();
    let addr = |dir: &str| -> Vec<String> { clients.iter().filter(|c| c.get("directive").as_str() == dir).map(|c| c.get("address").text()).filter(|a| a != "all").collect() };
    let (allow, deny) = (addr("allow"), addr("deny"));
    let allow_all = clients.iter().any(|c| c.get("directive").as_str() == "allow" && c.get("address").as_str() == "all");
    let deny_all = clients.iter().any(|c| c.get("directive").as_str() == "deny" && c.get("address").as_str() == "all");
    let users = list.get("users").arr();
    let mut user_lines = Vec::new();
    for u in users {
        let name = u.get("username").text();
        let Some(h) = hashes.get(&name) else { return fail(format!("Type a password for {name}.")) };
        user_lines.push(D::new(&[&name, h]));
    }
    let mut route: Vec<D> = Vec::new();
    if !deny.is_empty() {
        let mut w = vec!["remote_ip".to_string()];
        w.extend(deny.iter().cloned());
        route.push(D { words: vec![format!("@nx_deny_{id}")], kids: Some(vec![D { words: w, kids: None }]) });
        route.push(D::new(&["respond", &format!("@nx_deny_{id}"), "403"]));
    }
    let only_listed = !allow.is_empty() && !allow_all;
    let any = list.get("satisfyAny").is_true();
    let auth_matcher = if only_listed {
        let mut w = vec!["not".to_string(), "remote_ip".to_string()];
        w.extend(allow.iter().cloned());
        route.push(D { words: vec![format!("@nx_other_{id}")], kids: Some(vec![D { words: w, kids: None }]) });
        if any && !user_lines.is_empty() {
            // a listed address gets in without a password; the others log in
            Some(format!("@nx_other_{id}"))
        } else {
            route.push(D::new(&["respond", &format!("@nx_other_{id}"), "403"]));
            None
        }
    } else {
        if deny_all && allow.is_empty() && user_lines.is_empty() {
            route.push(D::new(&["respond", "403"]));
        }
        None
    };
    if !user_lines.is_empty() {
        let mut w = vec![basic_auth.to_string()];
        w.extend(auth_matcher);
        route.push(D { words: w, kids: Some(user_lines) });
    }
    let body = print(&[D { words: vec!["route".into()], kids: Some(route) }], 1);
    Ok(format!("{MARK}\n{}\n(neximus-access-{id}) {{\n{body}}}\n", ng::meta_line(list)))
}

/// The user lines of a basic_auth block: user -> hash.
fn auth_users(n: &Node) -> Vec<(String, String)> {
    n.kids.as_ref().map(|k| k.iter().filter(|u| u.args.len() >= 2).map(|u| (u.args[0].text.clone(), u.args[1].text.clone())).collect()).unwrap_or_default()
}

/// The user hashes of an access list file Neximus wrote (kept when a password is left empty).
pub fn access_hashes(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(doc) = parse(text) else { return out };
    fn walk(ns: &[Node], out: &mut HashMap<String, String>) {
        for n in ns {
            if n.name() == "basicauth" || n.name() == "basic_auth" {
                out.extend(auth_users(n));
            } else if let Some(k) = &n.kids {
                walk(k, out);
            }
        }
    }
    for e in &doc.entries {
        if let Some(k) = &e.node.kids {
            walk(k, &mut out);
        }
    }
    out
}

/// The form fields of an external site block, when the form says all of it; None means "edit it as text".
pub fn classify(e: &Entry, auth_id: Option<&str>) -> Option<J> {
    if e.braceless || e.comments {
        return None;
    }
    let kids = e.node.kids.as_ref()?;
    let mut domains = Vec::new();
    let mut schemes = Vec::new();
    for k in &e.keys {
        let (scheme, rest) = if let Some(r) = k.strip_prefix("http://") {
            ("http", r)
        } else if let Some(r) = k.strip_prefix("https://") {
            ("https", r)
        } else {
            ("", k.as_str())
        };
        if rest.contains([':', '/', '{']) {
            return None;
        }
        domains.push(ng::domain(rest).ok()?);
        schemes.push(scheme);
    }
    if domains.is_empty() {
        return None;
    }
    let off = schemes.iter().all(|s| *s == "http");
    if !off && schemes.contains(&"http") {
        return None;
    }
    let mut f = J::obj().with("domains", domains.into());
    let mut tls = if off { "off" } else { "auto" }.to_string();
    let (mut proxy, mut redir, mut dead, mut root, mut files) = (false, false, false, false, false);
    let mut access = String::new();
    for d in kids {
        let w = d.words();
        match w[0] {
            "reverse_proxy" => {
                if proxy || w.len() != 2 || is_matcher(w[1]) {
                    return None;
                }
                let (scheme, host, port) = parse_upstream(w[1])?;
                let (mut host_header, mut insecure) = (false, false);
                for k in d.kids.as_deref().unwrap_or(&[]) {
                    match k.words().as_slice() {
                        ["header_up", "Host", "{upstream_hostport}"] if k.kids.is_none() => host_header = true,
                        // written for an access list of Neximus whose users' login stays out of the app
                        ["header_up", "-Authorization"] if k.kids.is_none() && !access.is_empty() && !access.starts_with('y') => {}
                        ["transport", "http"] if scheme == "https" && k.kids.as_ref().is_some_and(|t| t.len() == 1 && t[0].words() == ["tls_insecure_skip_verify"] && t[0].kids.is_none()) => insecure = true,
                        _ => return None,
                    }
                }
                proxy = true;
                f.set("scheme", J::Str(scheme));
                f.set("forwardHost", J::Str(host));
                f.set("forwardPort", J::n(port as f64));
                f.set("hostHeader", J::Bool(host_header));
                f.set("insecureSkipVerify", J::Bool(insecure));
                f.set("locations", J::Arr(vec![]));
                f.set("websockets", J::Bool(true));
                f.set("blockExploits", J::Bool(false));
            }
            "redir" => {
                if redir || d.kids.is_some() || !(2..=3).contains(&w.len()) || is_matcher(w[1]) {
                    return None;
                }
                let code = match w.get(2).copied() {
                    None | Some("temporary") | Some("302") => 302,
                    Some("permanent") | Some("301") => 301,
                    Some("307") => 307,
                    Some("308") => 308,
                    _ => return None,
                };
                let (target, preserve) = match w[1].strip_suffix("{uri}") {
                    Some(t) => (t, true),
                    None => (w[1], false),
                };
                let (scheme, to) = if let Some(r) = target.strip_prefix("{scheme}://") {
                    ("auto", r)
                } else if let Some(r) = target.strip_prefix("https://") {
                    ("https", r)
                } else if let Some(r) = target.strip_prefix("http://") {
                    ("http", r)
                } else {
                    return None;
                };
                let to = ng::redirect_target(&J::s(to)).ok()?;
                if to.ends_with('/') {
                    return None;
                }
                redir = true;
                f.set("redirectTo", J::Str(to));
                f.set("redirectScheme", J::s(scheme));
                f.set("code", J::n(code as f64));
                f.set("preservePath", J::Bool(preserve));
                f.set("blockExploits", J::Bool(false));
            }
            "respond" if w == ["respond", "404"] && d.kids.is_none() => dead = true,
            "abort" if w.len() == 1 && d.kids.is_none() => dead = true,
            "root" => {
                let p = match w.as_slice() {
                    ["root", "*", p] => *p,
                    // one argument is the folder (a path matcher needs two)
                    ["root", p] => *p,
                    _ => return None,
                };
                if root || d.kids.is_some() {
                    return None;
                }
                f.set("root", J::Str(root_path(&J::s(p)).ok()?));
                root = true;
            }
            "file_server" => {
                if files || w.len() != 1 {
                    return None;
                }
                let mut idx = String::new();
                for k in d.kids.as_deref().unwrap_or(&[]) {
                    let kw = k.words();
                    if kw[0] != "index" || kw.len() < 2 || k.kids.is_some() || !idx.is_empty() {
                        return None;
                    }
                    idx = index_files(&J::s(kw[1..].join(" "))).ok()?;
                }
                if d.kids.as_ref().is_some_and(|k| k.is_empty()) {
                    return None;
                }
                f.set("index", J::Str(idx));
                files = true;
            }
            "basicauth" | "basic_auth" => {
                if w.len() != 1 || !access.is_empty() {
                    return None;
                }
                access = auth_id?.to_string();
            }
            "import" => {
                let id = w.get(1).and_then(|n| n.strip_prefix("neximus-access-"))?;
                if w.len() != 2 || !access.is_empty() {
                    return None;
                }
                access = id.to_string();
            }
            "tls" => {
                if tls != "auto" {
                    return None;
                }
                match (w.as_slice(), &d.kids) {
                    (["tls", "internal"], None) => tls = "internal".into(),
                    (["tls", e], None) if e.contains('@') => {
                        f.set("tlsEmail", J::Str(ng::email(&J::s(*e), true).ok()?));
                        tls = "email".into();
                    }
                    (["tls", c, k], None) => {
                        let (c, k) = (file_path(&J::s(*c), "").ok()?, file_path(&J::s(*k), "").ok()?);
                        let custom = re(r"/neximus/certs/([A-Za-z0-9._-]+)/fullchain\.pem$").captures(&c).filter(|m| k == c.replace("/fullchain.pem", "/privkey.pem") && ng::cert_name(&m[1]).is_ok()).map(|m| m[1].to_string());
                        match custom {
                            Some(name) => {
                                f.set("certificate", J::Str(format!("custom:{name}")));
                                tls = "custom".into();
                            }
                            None => {
                                f.set("tlsCert", J::Str(c));
                                f.set("tlsKey", J::Str(k));
                                tls = "files".into();
                            }
                        }
                    }
                    (["tls"], Some(k)) if k.len() == 1 && k[0].words() == ["dns", "cloudflare", "{env.CF_API_TOKEN}"] && k[0].kids.is_none() => tls = "dns".into(),
                    _ => return None,
                }
            }
            "header" if d.kids.is_none() && w.len() == 3 && w[1] == "Strict-Transport-Security" && !f.get("hsts").is_true() => match w[2] {
                "max-age=63072000" => f.set("hsts", J::Bool(true)),
                "max-age=63072000; includeSubDomains" => {
                    f.set("hsts", J::Bool(true));
                    f.set("hstsSubdomains", J::Bool(true));
                }
                _ => return None,
            },
            _ => return None,
        }
    }
    let kind = match (proxy, redir, dead, root, files) {
        (true, false, false, false, false) => "proxy",
        (false, true, false, false, false) => "redirect",
        (false, false, true, false, false) => "dead",
        (false, false, false, true, true) => "static",
        _ => return None,
    };
    if off && f.get("hsts").is_true() {
        return None;
    }
    if !access.is_empty() && kind != "proxy" {
        return None;
    }
    let on = tls != "off";
    let hsts = f.get("hsts").is_true();
    for (k, v) in [
        ("kind", J::s(kind)),
        ("tls", J::Str(tls.clone())),
        ("accessList", J::Str(access)),
        ("forceSsl", J::Bool(on)),
        ("http2", J::Bool(on)),
        ("hsts", J::Bool(hsts)),
        ("hstsSubdomains", J::Bool(f.get("hstsSubdomains").is_true())),
        ("snippet", J::s("")),
    ] {
        f.set(k, v);
    }
    for k in ["certificate", "tlsEmail", "tlsCert", "tlsKey"] {
        if !f.has(k) {
            f.set(k, J::s(""));
        }
    }
    Some(f)
}

/// A kind for a block shown as text (what it mostly does).
fn guess_kind(raw: &str) -> &'static str {
    if raw.contains("reverse_proxy") || raw.contains("php_fastcgi") {
        "proxy"
    } else if raw.contains("file_server") {
        "static"
    } else if raw.contains("redir") {
        "redirect"
    } else if raw.contains("respond") || raw.contains("abort") {
        "dead"
    } else {
        "proxy"
    }
}

/// The external items of one file: its site blocks, and the basic_auth blocks in them as access lists.
pub fn external_items(file: &str, doc: &Doc) -> (Vec<J>, Vec<J>) {
    let mut hosts = Vec::new();
    let mut lists = Vec::new();
    for (index, e) in doc.sites().into_iter().enumerate() {
        let id = ext_id('x', file, index, &e.raw);
        let mut auth_id = None;
        if !e.disabled && !e.braceless {
            if let Some(n) = e.node.kids.as_deref().unwrap_or(&[]).iter().find(|n| (n.name() == "basicauth" || n.name() == "basic_auth") && n.args.len() == 1 && n.kids.is_some()) {
                let start = line_start(&doc.text, n.start);
                let raw = doc.text[start..n.end].to_string();
                let aid = ext_id('y', file, index, &raw);
                let users: Vec<J> = auth_users(n).into_iter().map(|(u, _)| J::obj().with("username", J::Str(u)).with("password", J::s(""))).collect();
                let comments = lex(&raw).map(|l| !l.comments.is_empty()).unwrap_or(true);
                lists.push(
                    J::obj()
                        .with("id", J::Str(aid.clone()))
                        .with("kind", J::s("access"))
                        .with("name", J::Str(format!("{} users", e.keys.first().cloned().unwrap_or_default())))
                        .with("satisfyAny", J::Bool(false))
                        .with("passAuth", J::Bool(true))
                        .with("users", J::Arr(users))
                        .with("clients", J::Arr(vec![]))
                        .with("enabled", J::Bool(true))
                        .with("engine", J::s("caddy"))
                        .with("origin", J::s("external"))
                        .with("file", J::s(file))
                        .with("line", J::n(line_of(&doc.text, n.start) as f64))
                        .with("blockIndex", J::n(index as f64))
                        .with("host", J::Str(id.clone()))
                        .with("editable", J::s(if comments { "raw" } else { "form" }))
                        .with("raw", J::Str(raw)),
                );
                auth_id = Some(aid);
            }
        }
        let form = if e.disabled { None } else { classify(e, auth_id.as_deref()) };
        let mut item = J::obj().with("id", J::Str(id)).with("kind", J::s(form.as_ref().map(|f| f.get("kind").text()).unwrap_or_else(|| guess_kind(&e.raw).to_string())));
        let domains: Vec<String> = e.keys.iter().filter_map(|k| {
            let k = k.trim_start_matches("https://").trim_start_matches("http://");
            ng::domain(k.split(':').next().unwrap_or(k)).ok()
        }).collect();
        item.set("domains", domains.into());
        item.set("addresses", e.keys.clone().into());
        item.set("enabled", J::Bool(!e.disabled));
        if let Some(f) = &form {
            for (k, v) in f.entries() {
                if k != "kind" && k != "domains" {
                    item.set(k, v.clone());
                }
            }
        }
        item.set("engine", J::s("caddy"));
        item.set("origin", J::s("external"));
        item.set("file", J::s(file));
        item.set("line", J::n(e.line as f64));
        item.set("blockIndex", J::n(index as f64));
        item.set("editable", J::s(if form.is_some() { "form" } else { "raw" }));
        item.set("raw", J::Str(e.raw.clone()));
        hosts.push(item);
    }
    (hosts, lists)
}

/// Is `import <pattern>` (in a file of `dir`) the line that reads Neximus's folder of `conf_dir`?
fn is_our_import(pattern: &str, dir: &str, conf_dir: &str) -> bool {
    let full = if pattern.starts_with('/') { pattern.to_string() } else { format!("{dir}/{pattern}") };
    let full = full.replace("/./", "/");
    full == format!("{conf_dir}/{DIR}/*.caddy") || full == format!("{conf_dir}/{DIR}/*")
}

/// The Caddyfile with the import line added at its end (None: it is there already).
pub fn with_import(text: &str, conf_dir: &str) -> R<Option<String>> {
    let doc = parse(text)?;
    if doc.entries.iter().any(|e| e.kind == Kind::Import && e.keys.len() == 1 && is_our_import(&e.keys[0], conf_dir, conf_dir)) {
        return Ok(None);
    }
    if doc.entries.iter().any(|e| e.braceless) {
        return fail("The Caddyfile is one site without braces, so a line added at its end would belong to that site. Put its directives inside \"<address> { ... }\" first.");
    }
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&format!("{IMPORT_NOTE}\n{IMPORT_LINE}\n"));
    Ok(Some(out))
}

/// The text with [start, end) replaced (the block keeps its place and the lines around it).
pub fn replace_span(text: &str, start: usize, end: usize, with: &str) -> String {
    format!("{}{}{}", &text[..start], with.trim_end_matches('\n'), &text[end..])
}

/// The text without [start, end), its line and one blank line around it.
pub fn cut_span(text: &str, start: usize, end: usize) -> String {
    let mut e = end;
    while e < text.len() && matches!(text.as_bytes()[e], b' ' | b'\t' | b'\r') {
        e += 1;
    }
    if text[e..].starts_with('\n') {
        e += 1;
    }
    let before = &text[..start];
    let mut after = &text[e..];
    if (before.is_empty() || before.ends_with("\n\n")) && after.starts_with('\n') {
        after = &after[1..];
    }
    format!("{before}{after}")
}

/// The storage root of the global options (`storage file_system <root>` or `{ root <root> }`).
pub fn storage_root(doc: &Doc) -> Option<String> {
    let g = doc.entries.iter().find(|e| e.kind == Kind::Global)?;
    for n in g.node.kids.as_deref().unwrap_or(&[]) {
        let w = n.words();
        if w.first() == Some(&"storage") && w.get(1) == Some(&"file_system") {
            if let Some(r) = w.get(2) {
                return Some(r.to_string());
            }
            for k in n.kids.as_deref().unwrap_or(&[]) {
                if k.words().first() == Some(&"root") {
                    return k.words().get(1).map(|s| s.to_string());
                }
            }
        }
    }
    None
}

// ---------- certificates ----------

/// Names and expiry of a PEM certificate (the first one of a chain).
pub fn pem_info(pem: &[u8]) -> (Vec<String>, Option<i64>) {
    match openssl::x509::X509::from_pem(pem) {
        Ok(x) => {
            let expires = super::parse_openssl_date(&x.not_after().to_string());
            let names = x.subject_alt_names().map(|s| s.iter().filter_map(|g| g.dnsname().map(String::from)).collect()).unwrap_or_default();
            (names, expires)
        }
        Err(_) => (vec![], None),
    }
}

fn provider_of(issuer: &str) -> String {
    if issuer.contains("letsencrypt") {
        "letsencrypt".into()
    } else if issuer.contains("zerossl") {
        "zerossl".into()
    } else if issuer == "local" {
        "internal".into()
    } else {
        issuer.to_string()
    }
}

/// The certificates in a listing of "@@CRT@@\n<path>\n<base64 PEM>" (Caddy's storage) and "@@CUSTOM@@\n<name>\n
/// <base64 PEM>" (uploads): Caddy's are read-only, uploads are Neximus's.
pub fn parse_cert_listing(text: &str) -> Vec<Cert> {
    let mut out: Vec<Cert> = Vec::new();
    for sec in super::sections(text) {
        let mut lines = sec.lines();
        let (Some(head), Some(data)) = (lines.next(), lines.next()) else { continue };
        let Some(pem) = super::unb64(data).or_else(|| Some(String::new())) else { continue };
        let (domains, expires) = pem_info(pem.as_bytes());
        if let Some(name) = head.strip_prefix("custom:") {
            out.push(Cert { id: format!("custom:{name}"), provider: "custom".into(), name: name.into(), domains, expires, managed: true, dns: false });
            continue;
        }
        // <storage>/certificates/<issuer>/<name>/<name>.crt
        let parts: Vec<&str> = head.rsplit('/').collect();
        if parts.len() < 4 || parts[3] != "certificates" {
            continue;
        }
        let (issuer, name) = (parts[2], parts[1]);
        let id = format!("caddy:{issuer}/{name}");
        if out.iter().any(|c| c.id == id) {
            continue;
        }
        let shown = name.strip_prefix("wildcard_.").map(|r| format!("*.{r}")).unwrap_or_else(|| name.to_string());
        out.push(Cert { id, provider: provider_of(issuer), name: shown, domains, expires, managed: false, dns: false });
    }
    out
}

// ---------- running things on the server ----------

fn safe_bin(t: &Target) -> String {
    if !t.bin.is_empty() && re(r"^[A-Za-z0-9._/-]+$").is_match(&t.bin) {
        t.bin.clone()
    } else {
        "caddy".into()
    }
}

/// `cmd` where caddy runs; in a container with stdin passed on (-i) and CF_API_TOKEN taken from this shell (-e).
pub fn wrap_in(t: &Target, cmd: &str, env: bool, stdin: bool) -> String {
    match &t.place {
        Place::Host => cmd.to_string(),
        Place::Container { runtime, name, .. } => format!("{} exec{}{} {} sh -c {}", shq(runtime), if stdin { " -i" } else { "" }, if env { format!(" -e {CF_ENV}") } else { String::new() }, shq(name), shq(cmd)),
    }
}

fn root_sh(server: &str, script: &str, opts: Opts) -> R<super::Out> {
    let mut o = opts;
    o.root = true;
    if o.timeout.is_none() {
        o.timeout = Some(std::time::Duration::from_secs(90));
    }
    super::host::sh(server, &format!("{PATH}\n{script}"), o)
}

fn conf_of(t: &Target) -> String {
    if t.conf.is_empty() {
        DEFAULT_CONF.into()
    } else {
        t.conf.clone()
    }
}

fn safe_path(p: &str) -> R<String> {
    if !re(r"^/[A-Za-z0-9._/@+~-]+$").is_match(p) || p.contains("/../") || p.ends_with("/..") || p.contains("//") {
        return fail(format!("Refusing to touch {p}."));
    }
    Ok(p.to_string())
}

/// What Neximus read of a Caddy config.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// the Caddyfile as caddy sees it, its folder, and the same on the server
    pub conf: String,
    pub dir: String,
    pub conf_host: String,
    pub dir_host: String,
    /// (engine path, server path, text) of the Caddyfile (first, when it exists) and the files it imports
    pub files: Vec<(String, String, String)>,
    pub main_exists: bool,
    /// Neximus's items (with `file`)
    pub ours: Vec<J>,
    /// the uploaded certificates' names
    pub certs: Vec<String>,
    pub systemd: bool,
    /// a caddy.service exists
    pub unit: bool,
    pub errors: Vec<String>,
}

impl State {
    fn main_text(&self) -> String {
        if self.main_exists {
            self.files[0].2.clone()
        } else {
            String::new()
        }
    }

    fn ours_dir(&self) -> String {
        format!("{}/{DIR}", self.dir_host)
    }
}

fn file_sections(text: &str) -> Vec<(String, String)> {
    super::sections(text)
        .into_iter()
        .skip(1)
        .filter_map(|s| {
            let mut l = s.lines();
            let path = l.next()?.to_string();
            let data = l.next().unwrap_or("");
            Some((path, super::unb64(data).unwrap_or_default()))
        })
        .collect()
}

/// Reads the Caddyfile, the files it imports (three levels), Neximus's items and the service facts.
pub fn load(server: &str, t: &Target) -> R<State> {
    let conf = safe_path(&conf_of(t))?;
    let dir = ng::dirname(&conf);
    let conf_host = t.host_path(&conf).ok_or_else(|| err(format!("The Caddyfile {conf} is inside the container and not in a folder mounted from the server, so Neximus cannot change it.")))?;
    let conf_host = safe_path(&conf_host)?;
    let dir_host = ng::dirname(&conf_host);
    let ours = format!("{dir_host}/{DIR}");
    let script = format!(
        "nx_f={c}\nif [ -f \"$nx_f\" ]; then echo @@FILE@@; echo \"$nx_f\"; base64 < \"$nx_f\" | tr -d '\\n'; echo; fi\necho @@META@@\ngrep -H '^# neximus-meta: ' {o}/*.caddy {o}/*.caddy.off 2>/dev/null\necho @@CERTS@@\nfor d in {o}/certs/*/; do [ -f \"$d/fullchain.pem\" ] && basename \"$d\"; done\necho @@SYS@@\ncommand -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd=1\nfor u in /etc/systemd/system/caddy.service /lib/systemd/system/caddy.service /usr/lib/systemd/system/caddy.service; do [ -f \"$u\" ] && echo unit=1; done\ntrue",
        c = shq(&conf_host),
        o = shq(&ours)
    );
    let res = root_sh(server, &script, Opts::default())?;
    let secs = super::sections(&res.stdout);
    let mut st = State { conf: conf.clone(), dir: dir.clone(), conf_host: conf_host.clone(), dir_host: dir_host.clone(), ..Default::default() };
    // sections: [before, FILE?, META, CERTS, SYS]
    let mut it = secs.into_iter().skip(1);
    let mut next = it.next().unwrap_or_default();
    if next.starts_with(&format!("{conf_host}\n")) {
        let mut l = next.lines();
        l.next();
        st.files.push((conf.clone(), conf_host.clone(), super::unb64(l.next().unwrap_or("")).unwrap_or_default()));
        st.main_exists = true;
        next = it.next().unwrap_or_default();
    }
    for (file, mut item) in ng::parse_meta_lines(&next) {
        let engine = t.engine_path(&file).unwrap_or(file.clone());
        item.set("engine", J::s("caddy"));
        item.set("origin", J::s("neximus"));
        item.set("file", J::Str(engine));
        st.ours.push(item);
    }
    st.certs = it.next().unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| ng::cert_name(l).is_ok()).collect();
    let sys = super::kv(&it.next().unwrap_or_default());
    st.systemd = sys.get("systemd").is_some_and(|v| v.contains('1'));
    st.unit = sys.contains_key("unit");
    // the files the Caddyfile imports (snippet imports name a snippet, not a file)
    let mut done: Vec<String> = st.files.iter().map(|f| f.1.clone()).collect();
    let mut todo: Vec<(String, String)> = Vec::new(); // (engine file, its text)
    if st.main_exists {
        todo.push((conf.clone(), st.files[0].2.clone()));
    }
    let mut snippets: Vec<String> = Vec::new();
    for _round in 0..3 {
        let mut patterns: Vec<(String, String)> = Vec::new(); // (engine dir of the pattern, server pattern)
        for (file, text) in todo.drain(..) {
            let doc = match parse(&text) {
                Ok(d) => d,
                Err(e) => {
                    st.errors.push(format!("{file}: {e}"));
                    continue;
                }
            };
            snippets.extend(doc.snippets());
            let fdir = ng::dirname(&file);
            for e in doc.entries.iter().filter(|e| e.kind == Kind::Import && !e.keys.is_empty()) {
                let p = &e.keys[0];
                if snippets.contains(p) || is_our_import(p, &fdir, &dir) || !re(r"^[A-Za-z0-9._/*?@+~-]+$").is_match(p) {
                    continue;
                }
                let full = if p.starts_with('/') { p.clone() } else { format!("{fdir}/{p}") };
                if let Some(h) = t.host_path(&full) {
                    if !h.starts_with(&format!("{ours}/")) && re(r"^/[A-Za-z0-9._/*?@+~-]+$").is_match(&h) {
                        patterns.push((ng::dirname(&full), h));
                    }
                } else {
                    st.errors.push(format!("{file} imports {p}, which is not in a folder mounted from the server."));
                }
            }
        }
        if patterns.is_empty() {
            break;
        }
        let script: String = patterns.iter().map(|(_, h)| format!("for nx_f in {h}; do [ -f \"$nx_f\" ] || continue; echo @@FILE@@; echo \"$nx_f\"; base64 < \"$nx_f\" | tr -d '\\n'; echo; done\n")).collect::<String>() + "true";
        let res = root_sh(server, &script, Opts::default())?;
        for (host_file, text) in file_sections(&res.stdout) {
            if done.contains(&host_file) || host_file.starts_with(&format!("{ours}/")) {
                continue;
            }
            done.push(host_file.clone());
            let engine = t.engine_path(&host_file).unwrap_or(host_file.clone());
            todo.push((engine.clone(), text.clone()));
            st.files.push((engine, host_file, text));
        }
    }
    Ok(st)
}

/// All hosts and access lists (Neximus's and external).
fn all_items(st: &State) -> (Vec<J>, Vec<J>, Vec<String>) {
    let mut hosts: Vec<J> = st.ours.iter().filter(|i| HOST_KINDS.contains(&i.get("kind").as_str())).cloned().collect();
    let mut lists: Vec<J> = st.ours.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect();
    let mut errors = st.errors.clone();
    for (engine, _, text) in &st.files {
        match parse(text) {
            Ok(doc) => {
                let (h, l) = external_items(engine, &doc);
                hosts.extend(h);
                lists.extend(l);
            }
            Err(e) => {
                if !errors.iter().any(|x| x.starts_with(&format!("{engine}:"))) {
                    errors.push(format!("{engine}: {e}"));
                }
            }
        }
    }
    (hosts, lists, errors)
}

/// The items of the Proxy page for a Caddy target.
#[derive(Debug, Clone, Default)]
pub struct CaddyItems {
    pub hosts: Vec<J>,
    pub access_lists: Vec<J>,
    pub certificates: Vec<Cert>,
    /// files that could not be read as a Caddyfile (their blocks are missing from the list)
    pub errors: Vec<String>,
}

pub fn items(server: &str, t: &Target) -> R<CaddyItems> {
    let st = load(server, t)?;
    let (hosts, access_lists, errors) = all_items(&st);
    let certificates = certificates(server, t).unwrap_or_default();
    Ok(CaddyItems { hosts, access_lists, certificates, errors })
}

/// The caddy version, its modules and whether it runs (where it runs).
fn engine_facts(server: &str, t: &Target) -> R<HashMap<String, String>> {
    let bin = safe_bin(t);
    let cmd = format!("echo \"version=$({bin} version 2>/dev/null | head -n1)\"; {bin} list-modules 2>/dev/null | grep -E '^(dns\\.providers\\.|http\\.authentication\\.)' | sed 's/^/module=/'; (pidof caddy || pgrep -x caddy) >/dev/null 2>&1 && echo running=1; echo \"arch=$(uname -m)\"; true");
    let res = root_sh(server, &wrap_in(t, &cmd, false, false), Opts::default().secs(60))?;
    Ok(super::kv(&res.stdout))
}

fn version_of(server: &str, t: &Target) -> String {
    if !t.version.is_empty() {
        return t.version.clone();
    }
    engine_facts(server, t).ok().and_then(|k| k.get("version").cloned()).unwrap_or_default()
}

/// Caddy on the server: version, running, the Caddyfile and its import line, modules (with the Cloudflare DNS
/// one), the storage folders, systemd and where the Cloudflare token goes.
pub fn overview(server: &str, t: &Target) -> R<J> {
    let facts = engine_facts(server, t)?;
    let g = |k: &str| facts.get(k).cloned().unwrap_or_default();
    let st = load(server, t)?;
    let doc = parse(&st.main_text());
    let import_line = st.main_exists && with_import(&st.main_text(), &st.dir).ok().flatten().is_none() && doc.as_ref().map(|d| !d.entries.iter().any(|e| e.braceless)).unwrap_or(false);
    let modules: Vec<String> = g("module").lines().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let version = g("version");
    let storage: Vec<String> = certificate_dirs(server, t).unwrap_or_default();
    let env = if t.in_container() { "container" } else if st.systemd && st.unit { "systemd" } else { "file" };
    let mut errors = st.errors.clone();
    if let Err(e) = &doc {
        if st.main_exists {
            errors.push(format!("{}: {e}", st.conf));
        }
    }
    Ok(J::obj()
        .with("engine", J::s("caddy"))
        .with("target", J::Str(t.id()))
        .with("installed", J::Bool(!version.is_empty()))
        .with("version", J::Str(version.clone()))
        .with("running", J::Bool(g("running") == "1"))
        .with("conf", J::Str(st.conf.clone()))
        .with("confHost", J::Str(st.conf_host.clone()))
        .with("confExists", J::Bool(st.main_exists))
        .with("importLine", J::Bool(import_line))
        .with("ourDir", J::Str(format!("{}/{DIR}", st.dir)))
        .with("modules", modules.clone().into())
        .with("cloudflare", J::Bool(modules.iter().any(|m| m == CF_MODULE)))
        .with("basicAuth", J::s(basic_auth_name(&version)))
        .with("storage", storage.into())
        .with("systemd", J::Bool(st.systemd))
        .with("service", J::Bool(st.unit))
        .with("cloudflareEnv", J::s(env))
        .with("arch", J::Str(g("arch")))
        .with("cloudflareDownload", J::Str(cloudflare_download_url(&g("arch")).unwrap_or_default()))
        .with("errors", errors.into()))
}

// ---------- transactions ----------

#[derive(Clone, Default)]
struct W {
    /// server path
    path: String,
    text: String,
    /// read from the secret of this name instead of `text`
    secret: Option<String>,
    mode: &'static str,
    /// readable by the caddy service's group (a key it must read)
    caddy_group: bool,
}

impl W {
    fn text(path: impl Into<String>, text: impl Into<String>) -> W {
        W { path: path.into(), text: text.into(), mode: "644", ..Default::default() }
    }
}

#[derive(Clone, Default)]
struct Tx {
    writes: Vec<W>,
    removes: Vec<String>,
    /// files that must still be as read: (server path, text; None = did not exist)
    expect: Vec<(String, Option<String>)>,
    secrets: Vec<(String, String)>,
    /// `caddy validate` gets CF_API_TOKEN from the secret "cf"
    env_token: bool,
    /// restart (not reload) caddy's service when this file changed (the systemd drop-in with the token)
    restart_if: Option<String>,
    note: String,
}

fn allowed(st: &State, p: &str) -> bool {
    p == st.conf_host || p.starts_with(&format!("{}/", st.ours_dir())) || p == st.ours_dir() || st.files.iter().any(|f| f.1 == p) || p == DROPIN
}

fn apply(server: &str, t: &Target, st: &State, tx: Tx) -> R<String> {
    let mut touched: Vec<String> = Vec::new();
    for p in tx.writes.iter().map(|w| &w.path).chain(tx.removes.iter()).chain(tx.expect.iter().map(|e| &e.0)) {
        let p = safe_path(p)?;
        if !allowed(st, &p) {
            return fail(format!("Refusing to touch {p}."));
        }
        if !touched.contains(&p) {
            touched.push(p);
        }
    }
    let bin = safe_bin(t);
    let conf = shq(&st.conf);
    let mut l: Vec<String> = vec![
        "set -u".into(),
        "nx_B=$(mktemp -d /tmp/neximus-caddy.XXXXXX) || { echo NXFAIL; echo \"Could not make a backup folder in /tmp.\"; exit 2; }".into(),
        "trap 'rm -rf \"$nx_B\"' EXIT".into(),
        "nx_same() { cmp -s \"$1\" \"$2\" 2>/dev/null && return 0; command -v cmp >/dev/null 2>&1 && return 1; [ -f \"$1\" ] && [ -f \"$2\" ] && [ \"$(base64 < \"$1\")\" = \"$(base64 < \"$2\")\" ]; }".into(),
    ];
    if !tx.secrets.is_empty() {
        l.extend([
            "while IFS= read -r nx_l; do [ \"$nx_l\" = NXSTDIN ] && break; done".to_string(),
            "( umask 077; cat > \"$nx_B/in\" )".into(),
            "nx_secret() { sed -n \"s/^$1 //p\" \"$nx_B/in\" | base64 -d; }".into(),
        ]);
    }
    // the real files behind symlinks
    for (i, p) in touched.iter().enumerate() {
        l.push(format!("nx_p{i}=$(readlink -f {q} 2>/dev/null); [ -n \"$nx_p{i}\" ] || nx_p{i}={q}", q = shq(p)));
    }
    let var = |p: &str| format!("\"$nx_p{}\"", touched.iter().position(|x| x == p).unwrap_or(0));
    for (i, (p, text)) in tx.expect.iter().enumerate() {
        let changed = shq(&format!("{} changed on the server since Neximus read it. Refresh and try again.", t.engine_path(p).unwrap_or(p.clone())));
        match text {
            Some(text) => l.push(format!("printf %s {} | base64 -d > \"$nx_B/e{i}\"; if ! nx_same \"$nx_B/e{i}\" {}; then echo NXFAIL; echo {changed}; exit 5; fi", shq(&b64(text)), var(p))),
            None => l.push(format!("if [ -e {} ]; then echo NXFAIL; echo {changed}; exit 5; fi", var(p))),
        }
    }
    let no_backup = "{ echo NXFAIL; echo \"Could not back up the current configuration to /tmp (is it full?). Nothing was changed.\"; exit 2; }";
    for (i, _) in touched.iter().enumerate() {
        l.push(format!("if [ -e \"$nx_p{i}\" ]; then cp -a \"$nx_p{i}\" \"$nx_B/f{i}\" || {no_backup}; fi"));
    }
    l.push("nx_restore() {".into());
    for (i, _) in touched.iter().enumerate() {
        l.push(format!("  rm -rf \"$nx_p{i}\"; if [ -e \"$nx_B/f{i}\" ]; then cp -a \"$nx_B/f{i}\" \"$nx_p{i}\"; fi"));
    }
    l.push("  true".into());
    l.push("}".into());
    l.push("nx_changed=0".into());
    for w in &tx.writes {
        let p = var(&w.path);
        let tmp = format!("\"$nx_B/new\"");
        l.push(format!("mkdir -p \"$(dirname {p})\" || {{ nx_restore; echo NXFAIL; echo {}; exit 2; }}", shq(&format!("Could not make the folder of {}.", w.path))));
        l.push(format!("rm -f {tmp}; if [ -e {p} ]; then cp -a {p} {tmp}; fi"));
        match &w.secret {
            Some(key) => {
                if !re(r"^[a-z0-9]+$").is_match(key) || !tx.secrets.iter().any(|(k, _)| k == key) {
                    return fail("Missing secret.");
                }
                l.push(format!("( umask 077; nx_secret {key} > {tmp} ) && chmod 600 {tmp}"));
            }
            None => l.push(format!("printf %s {} | base64 -d > {tmp} && {{ [ -e {p} ] || chmod {} {tmp}; }}", shq(&b64(&w.text)), w.mode)),
        }
        if w.caddy_group && !t.in_container() {
            l.push(format!("if getent group caddy >/dev/null 2>&1; then chgrp caddy {tmp} && chmod 640 {tmp}; fi"));
        }
        if tx.restart_if.as_deref() == Some(w.path.as_str()) {
            l.push(format!("nx_same {tmp} {p} || nx_changed=1"));
        }
        l.push(format!("mv -f {tmp} {p} || {{ nx_restore; echo NXFAIL; echo {}; exit 2; }}", shq(&format!("Could not write {}.", w.path))));
    }
    for p in &tx.removes {
        l.push(format!("rm -rf {}", var(p)));
    }
    if tx.env_token {
        l.push(format!("{CF_ENV}=$(nx_secret cf); export {CF_ENV}"));
    }
    let validate = wrap_in(t, &format!("{bin} validate --adapter caddyfile --config {conf}"), tx.env_token, false);
    let reload = wrap_in(t, &format!("{bin} reload --adapter caddyfile --config {conf}"), false, false);
    let running = wrap_in(t, "(pidof caddy || pgrep -x caddy) >/dev/null 2>&1", false, false);
    let systemd_ok = if t.in_container() { "false".to_string() } else { "command -v systemctl >/dev/null 2>&1 && systemctl is-active --quiet caddy 2>/dev/null".to_string() };
    l.extend([
        format!("if ! nx_out=$({validate} 2>&1); then nx_restore; echo NXFAIL; printf '%s\\n' \"$nx_out\"; exit 3; fi"),
        format!("if [ \"$nx_changed\" = 1 ] && {systemd_ok}; then"),
        "  if systemctl daemon-reload && nx_out=$(systemctl restart caddy 2>&1); then echo NXOK restarted; exit 0; fi".into(),
        "  nx_restore; systemctl daemon-reload; systemctl restart caddy >/dev/null 2>&1; echo NXFAIL; echo \"Caddy did not restart: $nx_out\"; exit 4".into(),
        "fi".into(),
        format!("if {running}; then"),
        format!("  if nx_out=$({reload} 2>&1); then echo NXOK reloaded"),
        format!("  elif {systemd_ok} && systemctl reload caddy >/dev/null 2>&1; then echo NXOK reloaded"),
        format!("  else nx_restore; {reload} >/dev/null 2>&1; echo NXFAIL; echo \"Caddy did not reload:\"; printf '%s\\n' \"$nx_out\"; exit 4; fi"),
        "else echo NXOK stopped; fi".into(),
    ]);
    let secret_text = if tx.secrets.is_empty() { None } else { Some(tx.secrets.iter().map(|(k, v)| format!("{k} {}\n", b64(v))).collect::<String>()) };
    let mut opts = Opts::default().secs(120);
    opts.secret = secret_text;
    let res = root_sh(server, &l.join("\n"), opts)?;
    let note = if tx.note.is_empty() { String::new() } else { format!(" {}", tx.note) };
    if res.stdout.contains("NXOK") {
        return Ok(if res.stdout.contains("NXOK stopped") {
            format!("Saved and validated. Caddy is not running: start it to serve this.{note}")
        } else if res.stdout.contains("NXOK restarted") {
            format!("Saved, validated and Caddy restarted.{note}")
        } else {
            format!("Saved, validated and reloaded.{note}")
        });
    }
    let why = res.stdout.split("NXFAIL").last().unwrap_or("").trim().to_string();
    let why = if why.is_empty() {
        let e = last_lines(&res.stderr, 12);
        if e.is_empty() { format!("exit code {}", res.code) } else { e }
    } else {
        why
    };
    Err(Fail::Output(format!("Caddy refused the change, so nothing was changed:\n{}", last_lines(&caddy_message(&why), 14)), why))
}

/// Caddy logs JSON lines; the page shows their messages and the error.
pub fn caddy_message(out: &str) -> String {
    out.lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.starts_with('{') {
                let j = J::parse(t)?;
                let level = j.get("level").text();
                if level == "info" || level == "debug" {
                    return None;
                }
                let msg = j.get("msg").text();
                let e = j.get("error").text();
                return Some(if e.is_empty() { msg } else { format!("{msg}: {e}") });
            }
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------- saving ----------

fn file_of(st: &State, item: &J) -> R<String> {
    let kind = item.get("kind").text();
    if kind != "access" && !HOST_KINDS.contains(&kind.as_str()) {
        return fail(format!("Unknown kind \"{kind}\"."));
    }
    Ok(format!("{}/{kind}-{}.caddy", st.ours_dir(), ng::item_id(&item.get("id").text())?))
}

fn host_path_of(t: &Target, engine: &str) -> String {
    t.host_path(engine).unwrap_or_else(|| engine.to_string())
}

/// The Cloudflare token the Proxy menu keeps (the same one nginx's DNS challenge uses).
fn cloudflare_token(server: &str) -> R<String> {
    let enc = proxy::settings(server).get("cloudflareTokenEnc").text();
    if enc.is_empty() {
        return fail("Save a Cloudflare API token first (Setup tab): it needs the Zone > DNS > Edit permission.");
    }
    crate::secrets::unprotect(&enc).map_err(|_| err("The saved Cloudflare token could not be decrypted here. Save it again in the Setup tab."))
}

fn has_module(server: &str, t: &Target, module: &str) -> R<bool> {
    let res = root_sh(server, &wrap_in(t, &format!("{} list-modules 2>/dev/null", safe_bin(t)), false, false), Opts::default().secs(60))?;
    Ok(res.stdout.lines().any(|l| l.trim() == module))
}

/// Puts the Cloudflare token where caddy reads it: the service's environment (systemd drop-in), else an env file
/// next to the Caddyfile with a note how to start caddy with it.
fn add_token(server: &str, t: &Target, st: &State, tx: &mut Tx) -> R<()> {
    let token = cloudflare_token(server)?;
    if !has_module(server, t, CF_MODULE)? {
        return fail("This caddy has no Cloudflare DNS module (dns.providers.cloudflare). Install \"Caddy with the Cloudflare DNS module\" in the Setup tab first.");
    }
    // (a bulk run adds several hosts to one transaction: the token goes in once)
    if !tx.secrets.iter().any(|(k, _)| k == "cf") {
        tx.secrets.push(("cf".into(), token.clone()));
    }
    tx.env_token = true;
    if tx.secrets.iter().any(|(k, _)| k == "dropin" || k == "envfile") {
        return Ok(());
    }
    if !t.in_container() && st.systemd && st.unit {
        tx.secrets.push(("dropin".into(), format!("# added by Neximus: the Cloudflare token of the DNS challenge\n[Service]\nEnvironment={CF_ENV}={token}\n")));
        tx.writes.push(W { path: DROPIN.into(), secret: Some("dropin".into()), mode: "600", ..Default::default() });
        tx.restart_if = Some(DROPIN.into());
    } else {
        let file = format!("{}/cloudflare.env", st.ours_dir());
        tx.secrets.push(("envfile".into(), format!("{CF_ENV}={token}\n")));
        tx.writes.push(W { path: file.clone(), secret: Some("envfile".into()), mode: "600", ..Default::default() });
        let shown = t.engine_path(&file).unwrap_or(file.clone());
        tx.note = if t.in_container() {
            format!("Caddy needs {CF_ENV} in the container's environment for the DNS challenge: add --env-file {file} (or -e {CF_ENV}=...) to the container and recreate it.")
        } else {
            format!("Caddy needs {CF_ENV} in its environment for the DNS challenge: start it with the variables of {shown} (for example: set -a; . {shown}; caddy run --config {} --adapter caddyfile).", st.conf)
        };
    }
    Ok(())
}

/// Adds the import line to the Caddyfile (once) in the transaction.
fn ensure_import(st: &State, tx: &mut Tx) -> R<()> {
    let main = st.main_text();
    if let Some(next) = with_import(&main, &st.dir)? {
        tx.expect.push((st.conf_host.clone(), if st.main_exists { Some(main) } else { None }));
        tx.writes.push(W::text(st.conf_host.clone(), next));
    }
    Ok(())
}

/// Hashes passwords with `caddy hash-password` where caddy runs (bcrypt), reading them from stdin.
fn hash_passwords(server: &str, t: &Target, users: &[(String, String)]) -> R<HashMap<String, String>> {
    if users.is_empty() {
        return Ok(HashMap::new());
    }
    let inner = format!("while IFS=' ' read -r nx_u nx_p; do [ -n \"$nx_u\" ] || continue; nx_h=$(printf '%s\\n' \"$(printf %s \"$nx_p\" | base64 -d)\" | {} hash-password 2>&1) || {{ echo \"NXFAIL $nx_h\"; exit 3; }}; echo \"NXHASH $nx_u $nx_h\"; done", safe_bin(t));
    let script = format!("while IFS= read -r nx_l; do [ \"$nx_l\" = NXSTDIN ] && break; done\n{}", wrap_in(t, &inner, false, true));
    let secret: String = users.iter().map(|(u, p)| format!("{u} {}\n", b64(p))).collect();
    let res = root_sh(server, &script, Opts::default().secs(120).secret(secret))?;
    let mut out = HashMap::new();
    for line in res.stdout.lines() {
        if let Some(rest) = line.strip_prefix("NXHASH ") {
            if let Some((u, h)) = rest.split_once(' ') {
                out.insert(u.to_string(), h.trim().to_string());
            }
        }
    }
    if out.len() != users.len() {
        return fail(format!("caddy hash-password failed: {}", last_lines(&format!("{}{}", res.stdout, res.stderr), 4)));
    }
    Ok(out)
}

fn hashes_for(server: &str, t: &Target, list: &J, old: &HashMap<String, String>) -> R<HashMap<String, String>> {
    let mut wanted = Vec::new();
    let mut out = HashMap::new();
    for u in list.get("users").arr() {
        let (name, pw) = (u.get("username").text(), u.get("password").text());
        if !pw.is_empty() {
            wanted.push((name, pw));
        } else if let Some(h) = old.get(&name) {
            out.insert(name, h.clone());
        } else {
            return fail(format!("Type a password for {name}."));
        }
    }
    out.extend(hash_passwords(server, t, &wanted)?);
    Ok(out)
}

/// Adds (existing None) or saves an item: Neximus's own (a file in its folder) or an external block (replaced
/// in its file). The answer tells what happened.
pub fn save(server: &str, t: &Target, kind: &str, existing_id: Option<&str>, input: &J) -> R<String> {
    let st = load(server, t)?;
    match existing_id {
        Some(id) if id.starts_with('x') => save_external(server, t, &st, kind, id, input),
        Some(id) if id.starts_with('y') => save_external_access(server, t, &st, id, input),
        _ => save_ours(server, t, &st, kind, existing_id, input),
    }
}

fn find_ext(st: &State, id: &str) -> R<(usize, Doc, usize)> {
    for (fi, (engine, _, text)) in st.files.iter().enumerate() {
        let Ok(doc) = parse(text) else { continue };
        let found = doc.sites().iter().enumerate().position(|(index, e)| ext_id('x', engine, index, &e.raw) == id || (id.starts_with('y') && auth_node(e).is_some_and(|n| ext_id('y', engine, index, &doc.text[line_start(&doc.text, n.start)..n.end]) == id)));
        if let Some(index) = found {
            return Ok((fi, doc, index));
        }
    }
    fail("This block changed on the server since it was read, or it is gone. Refresh.")
}

fn auth_node(e: &Entry) -> Option<&Node> {
    if e.disabled || e.braceless {
        return None;
    }
    e.node.kids.as_deref()?.iter().find(|n| (n.name() == "basicauth" || n.name() == "basic_auth") && n.args.len() == 1 && n.kids.is_some())
}

/// Fails when a domain is served by another host (Neximus's or an enabled external block).
fn check_domains(st: &State, item: &J, id: &str) -> R<()> {
    let (hosts, _, _) = all_items(st);
    let live: Vec<J> = hosts.into_iter().filter(|h| h.get("enabled") != &J::Bool(false) && h.get("id").text() != id).collect();
    ng::check_domains(&live, &item.get("domains").strs(), "", id)
}

fn save_ours(server: &str, t: &Target, st: &State, kind: &str, existing: Option<&str>, input: &J) -> R<String> {
    let mut tx = Tx::default();
    ours_into(server, t, st, kind, existing, input, &mut tx)?;
    ensure_import(st, &mut tx)?;
    apply(server, t, st, tx)
}

/// What saving one of Neximus's items adds to a transaction (its file, the old file of a changed kind, the token).
fn ours_into(server: &str, t: &Target, st: &State, kind: &str, existing: Option<&str>, input: &J, tx: &mut Tx) -> R<()> {
    let existing_id = existing.map(ng::item_id).transpose()?;
    let item = normalize(kind, input, existing_id.clone())?;
    let id = item.get("id").text();
    let old = st.ours.iter().find(|i| i.get("id").text() == id);
    if existing_id.is_some() && old.is_none() {
        return fail("This item is gone. Refresh.");
    }
    let file = file_of(st, &item)?;
    // a kind changed: the old file goes
    if let Some(o) = old {
        let of = host_path_of(t, o.get("file").as_str());
        let base = of.trim_end_matches(".off").to_string();
        if base != file {
            tx.removes.push(base.clone());
            tx.removes.push(format!("{base}.off"));
        }
    }
    let text = if kind == "access" {
        let version = version_of(server, t);
        let old_text = if existing_id.is_some() { read_host_file(server, &file)? } else { String::new() };
        let hashes = hashes_for(server, t, &item, &access_hashes(&old_text))?;
        access_text(&item, &hashes, basic_auth_name(&version))?
    } else {
        check_domains(st, &item, &id)?;
        let cert = item.get("certificate").text();
        if let Some(name) = cert.strip_prefix("custom:") {
            if !st.certs.iter().any(|c| c == name) {
                return fail("That certificate is not on the server (any more). Pick another one.");
            }
        }
        if item.get("tls").as_str() == "dns" && item.get("enabled") != &J::Bool(false) {
            add_token(server, t, st, tx)?;
        } else {
            include_token_if_used(server, st, tx);
        }
        let lists: Vec<J> = st.ours.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect();
        let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
        let ctx = Ctx { dir: &st.dir, access: &access, keep_auth: None };
        if item.get("accessList").text().starts_with('y') {
            return fail("Pick one of Neximus's access lists (the users of an existing block belong to that block).");
        }
        format!("{MARK}\n{}\n{}", ng::meta_line(&item), site_text(&item, &ctx)?)
    };
    let off = item.get("enabled") == &J::Bool(false) && kind != "access";
    let (target, other) = if off { (format!("{file}.off"), file.clone()) } else { (file.clone(), format!("{file}.off")) };
    tx.writes.push(W::text(target, text));
    tx.removes.push(other);
    Ok(())
}

/// Lets `caddy validate` read the token when some enabled host uses the DNS challenge (it would fail without).
fn include_token_if_used(server: &str, st: &State, tx: &mut Tx) {
    if tx.env_token {
        return;
    }
    let used = st.ours.iter().any(|i| i.get("tls").as_str() == "dns" && i.get("enabled") != &J::Bool(false)) || st.files.iter().any(|f| f.2.contains("dns cloudflare"));
    if used {
        if let Ok(token) = cloudflare_token(server) {
            tx.secrets.push(("cf".into(), token));
            tx.env_token = true;
        }
    }
}

fn read_host_file(server: &str, path: &str) -> R<String> {
    safe_path(path)?;
    let res = root_sh(server, &format!("[ -f {p} ] && base64 < {p} | tr -d '\\n'; true", p = shq(path)), Opts::default())?;
    Ok(super::unb64(&res.stdout).unwrap_or_default())
}

fn save_external(server: &str, t: &Target, st: &State, kind: &str, id: &str, input: &J) -> R<String> {
    let (fi, doc, index) = find_ext(st, id)?;
    let (_, host, text) = &st.files[fi];
    let sites = doc.sites();
    let e = sites[index];
    if e.disabled {
        return fail("Switch this host on before editing it.");
    }
    let raw_in = input.get("raw").text().replace("\r\n", "\n");
    let as_text = input.get("editable").as_str() == "raw" || (!raw_in.trim().is_empty() && raw_in.trim_end() != e.raw.trim_end());
    let mut tx = Tx::default();
    let block = if as_text {
        let raw = raw_in.trim_end().to_string();
        let check = parse(&raw).map_err(|x| err(format!("The text is not a valid site block: {x}")))?;
        if check.entries.len() != 1 || check.entries[0].kind != Kind::Site || check.entries[0].braceless {
            return fail("The text must be exactly one site block: addresses, then { ... }.");
        }
        raw
    } else {
        let mut item = normalize(kind, input, Some(id.to_string()))?;
        check_domains(st, &item, id)?;
        let keep = auth_node(e).map(|n| dedent(&doc.text[line_start(&doc.text, n.start)..n.end]));
        if item.get("accessList").text().starts_with('y') && keep.is_none() {
            item.set("accessList", J::s(""));
        }
        if item.get("tls").as_str() == "dns" {
            add_token(server, t, st, &mut tx)?;
        }
        let lists: Vec<J> = st.ours.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect();
        let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
        let uses_ours = !item.get("accessList").text().is_empty() && !item.get("accessList").text().starts_with('y');
        let ctx = Ctx { dir: &st.dir, access: &access, keep_auth: keep };
        let text = site_text(&item, &ctx)?;
        if uses_ours {
            // the snippet lives in Neximus's folder, which the Caddyfile must import first
            ensure_import(st, &mut tx)?;
        }
        text.trim_end().to_string()
    };
    include_token_if_used(server, st, &mut tx);
    let next = replace_span(text, e.start, e.end, &block);
    if fi == 0 && tx.expect.iter().any(|x| &x.0 == host) {
        // the import line and the block are in the same file: one write with both
        let with = with_import(&next, &st.dir)?.unwrap_or(next.clone());
        tx.writes.retain(|w| &w.path != host);
        tx.writes.push(W::text(host.clone(), with));
    } else {
        tx.expect.push((host.clone(), Some(text.clone())));
        tx.writes.push(W::text(host.clone(), next));
    }
    apply(server, t, st, tx)
}

fn save_external_access(server: &str, t: &Target, st: &State, id: &str, input: &J) -> R<String> {
    let (fi, doc, index) = find_ext(st, id)?;
    let (_, host, text) = &st.files[fi];
    let sites = doc.sites();
    let Some(n) = auth_node(sites[index]) else { return fail("This block changed on the server since it was read, or it is gone. Refresh.") };
    let list = ng::normalize_access(&input.merge(&J::obj().with("name", J::s("users"))), Some("ext0".into()))?;
    if !list.get("clients").arr().is_empty() {
        return fail("IP rules do not fit in this block's basic_auth. Use an access list of Neximus for them.");
    }
    if list.get("users").arr().is_empty() {
        return fail("Add a user (or remove the basic_auth from the host's text).");
    }
    let old: HashMap<String, String> = auth_users(n).into_iter().collect();
    let hashes = hashes_for(server, t, &list, &old)?;
    let start = line_start(&doc.text, n.start);
    let indent = &doc.text[start..n.start];
    let users: Vec<D> = list.get("users").arr().iter().map(|u| {
        let name = u.get("username").text();
        D::new(&[&name, &hashes[&name]])
    }).collect();
    let printed = print(&[D { words: vec![n.name().to_string()], kids: Some(users) }], 0);
    let block: String = printed.trim_end().split('\n').map(|l| format!("{indent}{l}")).collect::<Vec<_>>().join("\n");
    let next = replace_span(text, start, n.end, &block);
    let mut tx = Tx::default();
    tx.expect.push((host.clone(), Some(text.clone())));
    tx.writes.push(W::text(host.clone(), next));
    include_token_if_used(server, st, &mut tx);
    apply(server, t, st, tx)
}

pub fn remove(server: &str, t: &Target, kind: &str, id: &str) -> R<String> {
    let st = load(server, t)?;
    if id.starts_with('y') {
        return fail("These users belong to their host's block: edit the host's text to remove them.");
    }
    if id.starts_with('x') {
        let (fi, doc, index) = find_ext(&st, id)?;
        let (_, host, text) = &st.files[fi];
        let e = doc.sites()[index];
        if e.braceless {
            return fail("This site is the whole Caddyfile (without braces); Neximus does not delete it.");
        }
        let mut tx = Tx::default();
        tx.expect.push((host.clone(), Some(text.clone())));
        tx.writes.push(W::text(host.clone(), cut_span(text, e.start, e.end)));
        include_token_if_used(server, &st, &mut tx);
        return apply(server, t, &st, tx);
    }
    let wanted = ng::item_id(id)?;
    let Some(item) = st.ours.iter().find(|i| i.get("id").text() == wanted && (kind.is_empty() || i.get("kind").as_str() == kind)).cloned() else { return fail("This item is gone. Refresh.") };
    if item.get("kind").as_str() == "access" {
        let users: Vec<String> = st.ours.iter().filter(|i| i.get("accessList").text() == wanted).map(|u| u.get("domains").arr().first().map(|d| d.text()).unwrap_or_else(|| u.get("id").text())).collect();
        let ext_users: Vec<String> = st.files.iter().filter(|f| f.2.contains(&format!("neximus-access-{wanted}"))).map(|f| f.0.clone()).collect();
        if !users.is_empty() || !ext_users.is_empty() {
            return fail(format!("{} is used by {}. Pick another access list there first.", item.get("name").text(), users.into_iter().chain(ext_users).collect::<Vec<_>>().join(", ")));
        }
    }
    let file = file_of(&st, &item)?;
    let mut tx = Tx::default();
    tx.removes.push(file.clone());
    tx.removes.push(format!("{file}.off"));
    include_token_if_used(server, &st, &mut tx);
    apply(server, t, &st, tx)
}

pub fn set_enabled(server: &str, t: &Target, kind: &str, id: &str, enabled: bool) -> R<String> {
    if id.starts_with('x') {
        let st = load(server, t)?;
        let (fi, doc, index) = find_ext(&st, id)?;
        let (_, host, text) = &st.files[fi];
        let e = doc.sites()[index];
        if e.braceless {
            return fail("This site is the whole Caddyfile (without braces); it cannot be switched off alone.");
        }
        if e.disabled == !enabled {
            return Ok(if enabled { "It is on already.".into() } else { "It is off already.".into() });
        }
        let block = if enabled { e.raw.clone() } else { comment_out(&e.raw) };
        let mut tx = Tx::default();
        tx.expect.push((host.clone(), Some(text.clone())));
        tx.writes.push(W::text(host.clone(), replace_span(text, e.start, e.end, &block)));
        include_token_if_used(server, &st, &mut tx);
        return apply(server, t, &st, tx);
    }
    if !HOST_KINDS.contains(&kind) {
        return fail("Only hosts can be switched off.");
    }
    let st = load(server, t)?;
    let wanted = ng::item_id(id)?;
    let Some(mut item) = st.ours.iter().find(|i| i.get("id").text() == wanted).cloned() else { return fail("This item is gone. Refresh.") };
    for k in ["file", "engine", "origin"] {
        item.remove(k);
    }
    item.set("enabled", J::Bool(enabled));
    let k = item.get("kind").text();
    save_ours(server, t, &st, &k, Some(&wanted), &item)
}

/// Bulk switch on / off / delete of hosts (`op`: "on", "off", "delete"), Neximus's and existing site blocks, in ONE
/// transaction: every file is changed in it, caddy validates the result once and reloads once, or everything is
/// put back. One result per item in the order given (an item that cannot change fails alone, before the
/// transaction); when caddy refuses, every staged item fails with its message. Deleted hosts routed through the
/// Cloudflare Tunnel are unrouted after the reload, as `remove` does.
pub fn bulk(server: &str, t: &Target, op: &str, items: &[(String, String)]) -> R<Vec<Result<String, String>>> {
    let st = load(server, t)?;
    let mut tx = Tx::default();
    let mut out: Vec<Result<String, String>> = vec![Err("not run".into()); items.len()];
    let mut staged: Vec<usize> = Vec::new();
    let mut unroute: Vec<String> = Vec::new();
    let mut ours_changed = false;
    // the existing site blocks to change, per file: (file index, start, end, new text or None to cut, item)
    let mut spans: Vec<(usize, usize, usize, Option<String>, usize)> = Vec::new();
    let done = |op: &str| match op {
        "on" => "Switched on.",
        "off" => "Switched off.",
        _ => "Deleted.",
    };
    for (i, (kind, id)) in items.iter().enumerate() {
        let r: R<bool> = (|| {
            if id.starts_with('y') {
                return fail("These users belong to their host's block: edit the host's text.");
            }
            if id.starts_with('x') {
                let (fi, doc, index) = find_ext(&st, id)?;
                let e = doc.sites()[index];
                if e.braceless {
                    return fail("This site is the whole Caddyfile (without braces); Neximus does not change it alone.");
                }
                let next = match op {
                    "delete" => None,
                    _ if e.disabled == (op == "off") => return Ok(false),
                    "on" => Some(e.raw.clone()),
                    _ => Some(comment_out(&e.raw)),
                };
                spans.push((fi, e.start, e.end, next, i));
                return Ok(true);
            }
            if !HOST_KINDS.contains(&kind.as_str()) {
                return fail("Only hosts are changed in bulk.");
            }
            let wanted = ng::item_id(id)?;
            let Some(mut item) = st.ours.iter().find(|x| x.get("id").text() == wanted && x.get("kind").as_str() == kind).cloned() else { return fail("This item is gone. Refresh.") };
            if op == "delete" {
                let file = file_of(&st, &item)?;
                tx.removes.push(file.clone());
                tx.removes.push(format!("{file}.off"));
                if item.get("tunnel").get("on").is_true() {
                    unroute.push(item.get("tunnel").get("hostname").text());
                }
                return Ok(true);
            }
            if (item.get("enabled") != &J::Bool(false)) == (op == "on") {
                return Ok(false);
            }
            for k in ["file", "engine", "origin"] {
                item.remove(k);
            }
            item.set("enabled", J::Bool(op == "on"));
            // into a copy first: an item that fails leaves nothing behind in the transaction
            let mut part = tx.clone();
            ours_into(server, t, &st, kind, Some(&wanted), &item, &mut part)?;
            tx = part;
            ours_changed = true;
            Ok(true)
        })();
        match r {
            Ok(true) => staged.push(i),
            Ok(false) => out[i] = Ok(if op == "on" { "It is on already.".into() } else { "It is off already.".into() }),
            Err(e) => out[i] = Err(e.to_string()),
        }
    }
    // the existing blocks: each file once, its blocks from the end up (the earlier offsets stay right)
    spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut files: Vec<usize> = spans.iter().map(|s| s.0).collect();
    files.dedup();
    for fi in files {
        let (_, host, text) = &st.files[fi];
        let mut next = text.clone();
        for (_, start, end, with, _) in spans.iter().filter(|s| s.0 == fi) {
            next = match with {
                Some(w) => replace_span(&next, *start, *end, w),
                None => cut_span(&next, *start, *end),
            };
        }
        tx.expect.push((host.clone(), Some(text.clone())));
        tx.writes.push(W::text(host.clone(), next));
    }
    if staged.is_empty() {
        return Ok(out);
    }
    if ours_changed {
        ensure_import(&st, &mut tx)?;
    }
    include_token_if_used(server, &st, &mut tx);
    match apply(server, t, &st, tx) {
        Ok(msg) => {
            for i in &staged {
                out[*i] = Ok(format!("{} ({})", done(op), msg.trim_end_matches('.').to_lowercase()));
            }
            for h in unroute.iter().filter(|h| !h.is_empty()) {
                let _ = super::tunnel::unroute_host(server, h);
            }
        }
        Err(e) => {
            for i in &staged {
                out[*i] = Err(e.to_string());
            }
        }
    }
    Ok(out)
}

/// A dry run of a site block's text with `caddy validate`, without changing anything: the block with the
/// Caddyfile's global options and snippets (so it can import them).
pub fn check_raw(server: &str, t: &Target, raw: &str) -> R<(bool, String)> {
    check_raw_for(server, t, None, raw)
}

/// Like check_raw; for a block of the Caddyfile itself (`id` of an external item) the whole Caddyfile with that
/// block replaced is checked.
pub fn check_raw_for(server: &str, t: &Target, id: Option<&str>, raw: &str) -> R<(bool, String)> {
    let st = load(server, t)?;
    let raw = raw.replace("\r\n", "\n");
    let mut text = String::new();
    if let Some(id) = id.filter(|i| i.starts_with('x')) {
        if let Ok((0, doc, index)) = find_ext(&st, id) {
            let e = doc.sites()[index];
            text = replace_span(&doc.text, e.start, e.end, raw.trim_end());
        }
    }
    if text.is_empty() {
        if let Ok(doc) = parse(&st.main_text()) {
            for e in doc.entries.iter().filter(|e| e.kind == Kind::Global || e.kind == Kind::Snippet) {
                text.push_str(&e.raw);
                text.push_str("\n\n");
            }
        }
        text.push_str(raw.trim_end());
        text.push('\n');
    }
    let name = format!(".neximus-check-{}", super::random_hex(4));
    let host = format!("{}/{name}", st.dir_host);
    let engine = format!("{}/{name}", st.dir);
    let validate = wrap_in(t, &format!("{} validate --adapter caddyfile --config {}", safe_bin(t), shq(&engine)), false, false);
    let script = format!("printf %s {} | base64 -d > {h} || exit 2\nnx_out=$({validate} 2>&1); nx_c=$?\nrm -f {h}\nprintf '%s\\n' \"$nx_out\"\necho \"NXCODE $nx_c\"", shq(&b64(&text)), h = shq(&host));
    let res = root_sh(server, &script, Opts::default().secs(60))?;
    let code = res.stdout.lines().rev().find_map(|l| l.strip_prefix("NXCODE ")).and_then(|c| c.trim().parse::<i32>().ok()).unwrap_or(-1);
    let out = res.stdout.rsplit_once("NXCODE").map(|(a, _)| a).unwrap_or(&res.stdout).replace(&engine, "(checked text)");
    Ok((code == 0, last_lines(&caddy_message(&out), 14)))
}

// ---------- certificates ----------

/// The script that lists Caddy's certificates in the given storage folders and of every running caddy.
fn storage_script(dirs: &[String]) -> String {
    let list: Vec<String> = dirs.iter().filter(|d| safe_path(d).is_ok()).cloned().collect();
    format!(
        r#"nx_dirs={}
for p in $(pidof caddy 2>/dev/null || pgrep -x caddy 2>/dev/null); do
  nx_h=$(tr '\0' '\n' < /proc/$p/environ 2>/dev/null | sed -n 's/^HOME=//p' | head -n1)
  nx_x=$(tr '\0' '\n' < /proc/$p/environ 2>/dev/null | sed -n 's/^XDG_DATA_HOME=//p' | head -n1)
  [ -n "$nx_x" ] && nx_dirs="$nx_dirs $nx_x/caddy"
  [ -n "$nx_h" ] && nx_dirs="$nx_dirs $nx_h/.local/share/caddy"
done
for d in $nx_dirs; do
  [ -d "$d/certificates" ] || continue
  echo "@@DIR@@"; echo "$d"
  for f in "$d"/certificates/*/*/*.crt; do [ -f "$f" ] || continue; echo "@@CRT@@"; echo "$f"; base64 < "$f" | tr -d '\n'; echo; done
done
true"#,
        shq(&list.join(" "))
    )
}

fn storage_dirs(st: &State) -> Vec<String> {
    let mut dirs: Vec<String> = STORAGE.iter().map(|s| s.to_string()).collect();
    if let Some(root) = parse(&st.main_text()).ok().as_ref().and_then(storage_root) {
        dirs.insert(0, root);
    }
    dirs
}

/// "@@DIR@@" sections: the storage folders found.
fn dirs_in(text: &str) -> Vec<String> {
    super::sections(text).into_iter().filter_map(|s| {
        let first = s.lines().next()?.to_string();
        (s.lines().count() == 1 && first.starts_with('/')).then_some(first)
    }).collect()
}

fn certificate_listing(server: &str, t: &Target) -> R<(String, State)> {
    let st = load(server, t)?;
    let dirs = storage_dirs(&st);
    let mut text = String::new();
    // uploads, on the server
    let ours = shq(&format!("{}/certs", st.ours_dir()));
    let custom = format!("for d in {ours}/*/; do [ -f \"$d/fullchain.pem\" ] || continue; echo \"@@CUSTOM@@\"; echo \"custom:$(basename \"$d\")\"; base64 < \"$d/fullchain.pem\" | tr -d '\\n'; echo; done; true");
    let mut host_script = custom;
    match &t.place {
        Place::Host => host_script.push_str(&format!("\n{}", storage_script(&dirs))),
        Place::Container { .. } => {
            // the container's storage through its mounts (/data of the official image), then from inside it
            let mapped: Vec<String> = dirs.iter().filter_map(|d| t.host_path(d)).collect();
            if !mapped.is_empty() {
                host_script.push_str(&format!("\nfor d in {}; do [ -d \"$d/certificates\" ] || continue; echo \"@@DIR@@\"; echo \"$d\"; for f in \"$d\"/certificates/*/*/*.crt; do [ -f \"$f\" ] || continue; echo \"@@CRT@@\"; echo \"$f\"; base64 < \"$f\" | tr -d '\\n'; echo; done; done; true", mapped.iter().filter(|d| safe_path(d).is_ok()).map(|d| shq(d)).collect::<Vec<_>>().join(" ")));
            }
        }
    }
    text.push_str(&root_sh(server, &host_script, Opts::default().secs(60))?.stdout);
    if t.in_container() {
        if let Ok(res) = root_sh(server, &wrap_in(t, &storage_script(&dirs), false, false), Opts::default().secs(60)) {
            text.push('\n');
            text.push_str(&res.stdout);
        }
    }
    Ok((text.replace("@@CUSTOM@@", "@@CRT@@"), st))
}

/// Caddy's certificates (read-only, from its storage) and the uploaded ones.
pub fn certificates(server: &str, t: &Target) -> R<Vec<Cert>> {
    let (text, _) = certificate_listing(server, t)?;
    Ok(parse_cert_listing(&text))
}

fn certificate_dirs(server: &str, t: &Target) -> R<Vec<String>> {
    let (text, _) = certificate_listing(server, t)?;
    let mut out: Vec<String> = Vec::new();
    for d in dirs_in(&text) {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    Ok(out)
}

/// An uploaded certificate and key, next to the Caddyfile (the key readable by the caddy service only).
pub fn upload_certificate(server: &str, t: &Target, name: &str, cert: &str, key: &str) -> R<String> {
    let n = ng::cert_name(name)?;
    let (cert, key, _domains, expires) = ng::check_custom_cert(cert, key)?;
    let st = load(server, t)?;
    if st.certs.contains(&n) {
        return fail(format!("A certificate named {n} exists. Pick another name."));
    }
    let dir = format!("{}/certs/{n}", st.ours_dir());
    let mut tx = Tx::default();
    tx.writes.push(W::text(format!("{dir}/fullchain.pem"), cert));
    tx.writes.push(W { path: format!("{dir}/privkey.pem"), secret: Some("key".into()), mode: "600", caddy_group: true, ..Default::default() });
    tx.secrets.push(("key".into(), key));
    include_token_if_used(server, &st, &mut tx);
    apply(server, t, &st, tx)?;
    let until = expires.map(|e| {
        let (y, mo, d, ..) = super::utc_parts(e);
        format!(", valid until {y:04}-{mo:02}-{d:02}")
    });
    Ok(format!("Uploaded {n}{}.", until.unwrap_or_default()))
}

/// Only uploaded certificates; Caddy's own are Caddy's to renew and remove.
pub fn delete_certificate(server: &str, t: &Target, cert_id: &str) -> R<String> {
    let Some(name) = cert_id.strip_prefix("custom:") else { return fail("Caddy manages its own certificates (it renews and removes them); Neximus only deletes uploaded ones.") };
    let n = ng::cert_name(name)?;
    let st = load(server, t)?;
    let users: Vec<String> = st.ours.iter().filter(|i| i.get("certificate").text() == cert_id).map(|u| u.get("domains").arr().first().map(|d| d.text()).unwrap_or_default()).collect();
    let path = format!("/{DIR}/certs/{n}/");
    let ext: Vec<String> = st.files.iter().filter(|f| f.2.contains(&path)).map(|f| f.0.clone()).collect();
    if !users.is_empty() || !ext.is_empty() {
        return fail(format!("This certificate is used by {}. Pick another one there first.", users.into_iter().chain(ext).collect::<Vec<_>>().join(", ")));
    }
    let mut tx = Tx::default();
    tx.removes.push(format!("{}/certs/{n}", st.ours_dir()));
    include_token_if_used(server, &st, &mut tx);
    apply(server, t, &st, tx)?;
    Ok(format!("{n} was deleted."))
}

// ---------- install ----------

/// (uname -m patterns, Caddy's download arch)
const ARCHES: &[(&str, &str)] = &[("x86_64|amd64", "amd64"), ("aarch64|arm64", "arm64"), ("armv7l|armv7", "arm&arm=7"), ("armv6l", "arm&arm=6")];

/// Caddy's official build with the Cloudflare DNS module, for `uname -m`.
pub fn cloudflare_download_url(uname_m: &str) -> Option<String> {
    let arch = ARCHES.iter().find(|(pats, _)| pats.split('|').any(|p| p == uname_m.trim()))?.1;
    Some(format!("https://caddyserver.com/api/download?os=linux&arch={arch}&p=github.com%2Fcaddy-dns%2Fcloudflare"))
}

fn arch_case(var: &str, release: bool) -> String {
    let mut s = format!("case \"$(uname -m)\" in\n");
    for (pats, arch) in ARCHES {
        let a = if release { arch.replace("arm&arm=", "armv") } else { arch.to_string() };
        s.push_str(&format!("  {pats}) {var}={} ;;\n", shq(&a)));
    }
    s.push_str(&format!("  *) echo \"This processor ($(uname -m)) has no Caddy build.\"; exit 1 ;;\nesac\n"));
    s
}

const INSTALL_HELPERS: &str = r#"nx_conf=/etc/caddy/Caddyfile
nx_get() { if command -v curl >/dev/null 2>&1; then curl -fL --retry 3 -o "$2" "$1"; else wget -O "$2" "$1"; fi; }
nx_systemd() { command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; }
nx_running() { pidof caddy >/dev/null 2>&1 || pgrep -x caddy >/dev/null 2>&1; }
nx_start() {
  mkdir -p /etc/caddy/neximus
  [ -f "$nx_conf" ] || printf '%s\n' '# The Caddyfile. Neximus keeps its hosts in neximus/ (the import line below).' '' 'import neximus/*.caddy' > "$nx_conf"
  if nx_systemd && { [ -f /lib/systemd/system/caddy.service ] || [ -f /usr/lib/systemd/system/caddy.service ] || [ -f /etc/systemd/system/caddy.service ]; }; then
    systemctl enable --now caddy 2>&1
  elif ! nx_running; then
    echo "No systemd service: starting caddy in the background (caddy start)."
    mkdir -p /var/lib/caddy
    HOME=/var/lib/caddy caddy start --config "$nx_conf" --adapter caddyfile 2>&1
  fi
  caddy version
}
"#;

/// Caddy from its official repository (apt: Cloudsmith; dnf/yum: COPR; pacman/apk: the distro), else the static
/// binary of the latest GitHub release with a systemd unit when there is systemd. Started either way.
pub fn install_script() -> String {
    format!(
        r#"{INSTALL_HELPERS}
if command -v caddy >/dev/null 2>&1; then echo "Caddy is already installed: $(caddy version)"; nx_start; exit 0; fi
if command -v apt-get >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update && apt-get install -y debian-keyring debian-archive-keyring apt-transport-https curl gnupg ca-certificates || exit 1
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor --yes -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg || exit 1
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' > /etc/apt/sources.list.d/caddy-stable.list || exit 1
  chmod o+r /usr/share/keyrings/caddy-stable-archive-keyring.gpg /etc/apt/sources.list.d/caddy-stable.list
  apt-get update && apt-get install -y caddy || exit 1
elif command -v dnf >/dev/null 2>&1; then
  dnf install -y 'dnf-command(copr)' && dnf copr enable -y @caddy/caddy && dnf install -y caddy || exit 1
elif command -v yum >/dev/null 2>&1; then
  yum install -y yum-plugin-copr && yum copr enable -y @caddy/caddy && yum install -y caddy || exit 1
elif command -v pacman >/dev/null 2>&1; then
  pacman -Sy --noconfirm caddy || exit 1
elif command -v apk >/dev/null 2>&1; then
  apk add caddy || exit 1
else
  {arch}  nx_v=$(nx_get https://api.github.com/repos/caddyserver/caddy/releases/latest /dev/stdout 2>/dev/null | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p' | head -n1)
  [ -n "$nx_v" ] || {{ echo "Could not find the latest Caddy release on GitHub."; exit 1; }}
  nx_t=$(mktemp -d) || exit 1
  nx_get "https://github.com/caddyserver/caddy/releases/download/v$nx_v/caddy_${{nx_v}}_linux_$nx_a.tar.gz" "$nx_t/caddy.tgz" || exit 1
  tar -xzf "$nx_t/caddy.tgz" -C "$nx_t" caddy && install -m 755 "$nx_t/caddy" /usr/bin/caddy || exit 1
  rm -rf "$nx_t"
  if nx_systemd; then
    getent group caddy >/dev/null 2>&1 || groupadd --system caddy
    id caddy >/dev/null 2>&1 || useradd --system --gid caddy --create-home --home-dir /var/lib/caddy --shell /usr/sbin/nologin --comment "Caddy web server" caddy
    printf '%s\n' '[Unit]' 'Description=Caddy' 'After=network.target network-online.target' 'Requires=network-online.target' '' '[Service]' 'Type=notify' 'User=caddy' 'Group=caddy' 'ExecStart=/usr/bin/caddy run --environ --config /etc/caddy/Caddyfile' 'ExecReload=/usr/bin/caddy reload --config /etc/caddy/Caddyfile --force' 'TimeoutStopSec=5s' 'LimitNOFILE=1048576' 'PrivateTmp=true' 'ProtectSystem=full' 'AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE' '' '[Install]' 'WantedBy=multi-user.target' > /etc/systemd/system/caddy.service
    systemctl daemon-reload
  fi
fi
nx_start
"#,
        arch = arch_case("nx_a", true)
    )
}

/// Replaces caddy with Caddy's official build that has the Cloudflare DNS module: the packaged binary is diverted
/// (dpkg-divert + update-alternatives, as Caddy's docs do) or kept as caddy.orig, then caddy restarts.
pub fn cloudflare_script() -> String {
    format!(
        r#"{INSTALL_HELPERS}
{arch}nx_url="https://caddyserver.com/api/download?os=linux&arch=$nx_a&p=github.com%2Fcaddy-dns%2Fcloudflare"
nx_t=$(mktemp -d) || exit 1
trap 'rm -rf "$nx_t"' EXIT
echo "Downloading $nx_url"
nx_get "$nx_url" "$nx_t/caddy" || {{ echo "The download failed."; exit 1; }}
chmod 755 "$nx_t/caddy"
"$nx_t/caddy" list-modules 2>/dev/null | grep -qx '{CF_MODULE}' || {{ echo "The downloaded caddy has no Cloudflare DNS module."; exit 1; }}
nx_bin=$(command -v caddy || echo /usr/bin/caddy)
if [ -e /usr/bin/caddy.custom ] && [ -e /usr/bin/caddy.default ]; then
  install -m 755 "$nx_t/caddy" /usr/bin/caddy.custom || exit 1
elif [ "$nx_bin" = /usr/bin/caddy ] && command -v dpkg-divert >/dev/null 2>&1 && dpkg -S /usr/bin/caddy >/dev/null 2>&1; then
  dpkg-divert --divert /usr/bin/caddy.default --rename /usr/bin/caddy || exit 1
  install -m 755 "$nx_t/caddy" /usr/bin/caddy.custom || exit 1
  update-alternatives --install /usr/bin/caddy caddy /usr/bin/caddy.default 10
  update-alternatives --install /usr/bin/caddy caddy /usr/bin/caddy.custom 50
else
  nx_real=$(readlink -f "$nx_bin")
  [ -e "$nx_real.orig" ] || cp -a "$nx_real" "$nx_real.orig" 2>/dev/null || true
  install -m 755 "$nx_t/caddy" "$nx_real" || exit 1
fi
if nx_systemd && systemctl is-active --quiet caddy 2>/dev/null; then
  systemctl restart caddy 2>&1
elif nx_running; then
  caddy stop 2>&1; sleep 1
  mkdir -p /var/lib/caddy
  HOME=/var/lib/caddy caddy start --config "$nx_conf" --adapter caddyfile 2>&1
fi
caddy version
caddy list-modules | grep '{CF_MODULE}'
"#,
        arch = arch_case("nx_a", false)
    )
}

/// Installs Caddy ("caddy") or swaps in the build with the Cloudflare DNS module ("caddy-cloudflare"): a job.
pub fn install(server: &str, what: &str) -> R<Job> {
    let (title, command, script) = match what {
        "caddy" => ("Install Caddy", "Caddy from its official repository (apt: dl.cloudsmith.io, dnf: COPR @caddy/caddy), else the static binary of its latest GitHub release; then it is started", install_script()),
        "caddy-cloudflare" => ("Install Caddy with the Cloudflare DNS module", "Download caddy with github.com/caddy-dns/cloudflare from caddyserver.com/api/download, replace /usr/bin/caddy (the old one is kept: dpkg-divert or caddy.orig), restart caddy", cloudflare_script()),
        _ => return fail(format!("Unknown install \"{what}\".")),
    };
    let host = server.to_string();
    Ok(proxy::start_job(server, title, command, move |_| {
        let res = root_sh(&host, &format!("{script} 2>&1"), Opts::default().secs(1200))?;
        let output = format!("{}{}", res.stdout, res.stderr);
        if res.code != 0 {
            return Err(Fail::Output(format!("The install failed (exit code {}).", res.code), output));
        }
        Ok((output, String::new()))
    }))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod live_tests;
