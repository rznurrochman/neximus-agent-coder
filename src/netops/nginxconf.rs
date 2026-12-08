//! nginx config text that Neximus did not write (sites-enabled, conf.d, nginx.conf): a tokenizer that keeps byte
//! offsets, so a server block can be shown and replaced exactly as it is in its file (comments, quotes and
//! indentation stay), the files of an `nginx -T` dump, which context each file is included in, and the server blocks
//! of a file as Proxy items. A block maps onto the normal form only when the form can say everything it does;
//! otherwise it is edited as text. Form edits change only the directives the form shows, in place.
use super::json::J;
use super::{fail, R};

/// One directive: `name args;` or `name args { children }`. Offsets are byte positions in the parsed text.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    /// the arguments without their quotes
    pub args: Vec<String>,
    /// where the name starts
    pub start: usize,
    /// just after the closing `;` or `}`
    pub end: usize,
    /// 1-based line of the name
    pub line: usize,
    pub children: Option<Vec<Node>>,
}

impl Node {
    pub fn block(&self) -> &[Node] {
        self.children.as_deref().unwrap_or(&[])
    }

    pub fn find<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.block().iter().filter(move |n| n.name == name)
    }

    pub fn arg(&self, i: usize) -> &str {
        self.args.get(i).map(String::as_str).unwrap_or("")
    }
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
    line: usize,
}

#[derive(Debug, PartialEq)]
enum Tok {
    Word(String, usize, usize),
    Semi(usize),
    Open(usize),
    Close(usize),
    End,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Lexer<'a> {
        Lexer { b: text.as_bytes(), i: 0, line: 1 }
    }

    fn bump(&mut self) -> u8 {
        let c = self.b[self.i];
        if c == b'\n' {
            self.line += 1;
        }
        self.i += 1;
        c
    }

    fn skip_space(&mut self) {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'#' {
                while self.i < self.b.len() && self.b[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if c.is_ascii_whitespace() {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn next(&mut self) -> Result<(Tok, usize), String> {
        self.skip_space();
        let line = self.line;
        if self.i >= self.b.len() {
            return Ok((Tok::End, line));
        }
        let start = self.i;
        match self.b[self.i] {
            b';' => {
                self.i += 1;
                return Ok((Tok::Semi(start), line));
            }
            b'{' => {
                self.i += 1;
                return Ok((Tok::Open(start), line));
            }
            b'}' => {
                self.i += 1;
                return Ok((Tok::Close(start), line));
            }
            q @ (b'"' | b'\'') => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    if self.i >= self.b.len() {
                        return Err(format!("a quote opened on line {line} is not closed"));
                    }
                    let c = self.bump();
                    if c == b'\\' && self.i < self.b.len() {
                        let n = self.bump();
                        if n != q && n != b'\\' {
                            v.push(b'\\');
                        }
                        v.push(n);
                    } else if c == q {
                        break;
                    } else {
                        v.push(c);
                    }
                }
                return Ok((Tok::Word(String::from_utf8_lossy(&v).into_owned(), start, self.i), line));
            }
            _ => {}
        }
        let mut v = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace() || c == b';' || c == b'}' {
                break;
            }
            if c == b'{' {
                // "${name}" is a variable inside a word, not a block
                if v.last() == Some(&b'$') {
                    while self.i < self.b.len() && self.b[self.i] != b'}' {
                        v.push(self.bump());
                    }
                    if self.i < self.b.len() {
                        v.push(self.bump());
                    }
                    continue;
                }
                break;
            }
            if c == b'\\' && self.i + 1 < self.b.len() {
                v.push(self.bump());
            }
            v.push(self.bump());
        }
        Ok((Tok::Word(String::from_utf8_lossy(&v).into_owned(), start, self.i), line))
    }

    /// The body of a `*_by_lua_block { ... }` (already past its `{`): Lua, whose strings, long brackets and
    /// comments may hold braces. Returns the offset of the closing `}`.
    fn lua_body(&mut self) -> Result<usize, String> {
        let open_line = self.line;
        let mut depth = 0usize;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            match c {
                b'-' if self.b.get(self.i + 1) == Some(&b'-') => {
                    self.i += 2;
                    if let Some(level) = self.long_open() {
                        self.long_close(level)?;
                    } else {
                        while self.i < self.b.len() && self.b[self.i] != b'\n' {
                            self.i += 1;
                        }
                    }
                }
                b'[' => {
                    if let Some(level) = self.long_open() {
                        self.long_close(level)?;
                    } else {
                        self.i += 1;
                    }
                }
                b'"' | b'\'' => {
                    self.i += 1;
                    loop {
                        if self.i >= self.b.len() {
                            return Err(format!("a Lua string in the block of line {open_line} is not closed"));
                        }
                        let d = self.bump();
                        if d == b'\\' && self.i < self.b.len() {
                            self.bump();
                        } else if d == c || d == b'\n' {
                            break;
                        }
                    }
                }
                b'{' => {
                    depth += 1;
                    self.i += 1;
                }
                b'}' => {
                    if depth == 0 {
                        let at = self.i;
                        self.i += 1;
                        return Ok(at);
                    }
                    depth -= 1;
                    self.i += 1;
                }
                _ => {
                    self.bump();
                }
            }
        }
        Err(format!("the Lua block of line {open_line} is not closed"))
    }

    /// At `[`, `[[` or `[==[`: the level of a long bracket (and moves past it), else None (stays).
    fn long_open(&mut self) -> Option<usize> {
        if self.b.get(self.i) != Some(&b'[') {
            return None;
        }
        let mut j = self.i + 1;
        while self.b.get(j) == Some(&b'=') {
            j += 1;
        }
        if self.b.get(j) == Some(&b'[') {
            let level = j - self.i - 1;
            self.i = j + 1;
            return Some(level);
        }
        None
    }

    fn long_close(&mut self, level: usize) -> Result<(), String> {
        let close: Vec<u8> = std::iter::once(b']').chain(std::iter::repeat_n(b'=', level)).chain(std::iter::once(b']')).collect();
        while self.i < self.b.len() {
            if self.b[self.i..].starts_with(&close) {
                for _ in 0..close.len() {
                    self.bump();
                }
                return Ok(());
            }
            self.bump();
        }
        Err("a Lua long string or comment is not closed".into())
    }
}

/// Parses config text into directives (comments are skipped; the offsets keep them in the text).
pub fn parse(text: &str) -> Result<Vec<Node>, String> {
    let mut lx = Lexer::new(text);
    let (nodes, closed) = parse_block(&mut lx, 0)?;
    if closed.is_some() {
        return Err(format!("unexpected \"}}\" on line {}", lx.line));
    }
    Ok(nodes)
}

fn parse_block(lx: &mut Lexer, depth: usize) -> Result<(Vec<Node>, Option<usize>), String> {
    if depth > 50 {
        return Err("blocks are nested too deep".into());
    }
    let mut out = Vec::new();
    loop {
        let (tok, line) = lx.next()?;
        let (name, start) = match tok {
            Tok::End => {
                if depth > 0 {
                    return Err("a block is not closed (\"}\" missing at the end)".into());
                }
                return Ok((out, None));
            }
            Tok::Close(at) => return Ok((out, Some(at))),
            Tok::Semi(_) => return Err(format!("unexpected \";\" on line {line}")),
            Tok::Open(_) => return Err(format!("unexpected \"{{\" on line {line}")),
            Tok::Word(w, s, _) => (w, s),
        };
        let mut args = Vec::new();
        loop {
            let (t, l) = lx.next()?;
            match t {
                Tok::Word(w, _, _) => args.push(w),
                Tok::Semi(at) => {
                    out.push(Node { name, args, start, end: at + 1, line, children: None });
                    break;
                }
                Tok::Open(_) => {
                    if name.ends_with("_by_lua_block") {
                        let close = lx.lua_body()?;
                        out.push(Node { name, args, start, end: close + 1, line, children: Some(vec![]) });
                    } else {
                        let (children, closed) = parse_block(lx, depth + 1)?;
                        let Some(close) = closed else { return Err(format!("the block \"{name}\" of line {line} is not closed")) };
                        out.push(Node { name, args, start, end: close + 1, line, children: Some(children) });
                    }
                    break;
                }
                Tok::Close(_) => return Err(format!("\"{name}\" on line {line} ends without \";\" (line {l})")),
                Tok::End => return Err(format!("\"{name}\" on line {line} ends without \";\"")),
            }
        }
    }
}

// ---------- nginx -T ----------

/// The files of an `nginx -T` dump, in order: (path, text).
pub fn split_dump(dump: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in dump.split_inclusive('\n') {
        let l = line.trim_end_matches(['\n', '\r']);
        if let Some(path) = l.strip_prefix("# configuration file ").and_then(|p| p.strip_suffix(':')) {
            if path.starts_with('/') && !path.contains(char::is_whitespace) {
                out.push((path.to_string(), String::new()));
                continue;
            }
        }
        if let Some(cur) = out.last_mut() {
            cur.1.push_str(line);
        }
    }
    // nginx adds a line break after a file that has none, and an empty line between files
    for f in &mut out {
        if f.1.ends_with("\n\n") {
            f.1.pop();
        }
    }
    out
}

/// glob(3) without flags: `*` and `?` do not match "/", `[...]` sets.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn m(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len()).take_while(|i| *i == 0 || s[*i - 1] != '/').any(|i| m(&p[1..], &s[i..])),
            Some('?') => !s.is_empty() && s[0] != '/' && m(&p[1..], &s[1..]),
            Some('[') => {
                let Some(close) = p.iter().skip(1).position(|c| *c == ']').map(|x| x + 1) else { return !s.is_empty() && s[0] == '[' && m(&p[1..], &s[1..]) };
                if s.is_empty() {
                    return false;
                }
                let set = &p[1..close];
                let (neg, set) = if set.first() == Some(&'!') || set.first() == Some(&'^') { (true, &set[1..]) } else { (false, set) };
                let mut hit = false;
                let mut i = 0;
                while i < set.len() {
                    if i + 2 < set.len() && set[i + 1] == '-' {
                        hit |= set[i] <= s[0] && s[0] <= set[i + 2];
                        i += 3;
                    } else {
                        hit |= set[i] == s[0];
                        i += 1;
                    }
                }
                hit != neg && m(&p[close + 1..], &s[1..])
            }
            Some(c) => !s.is_empty() && s[0] == *c && m(&p[1..], &s[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = path.chars().collect();
    m(&p, &s)
}

/// The block a file is included in ("main" for nginx.conf, "http" for conf.d files, "stream", "server" ...), from
/// the include directives of the dump, starting at `main_conf`. Files no include names stay out.
pub fn contexts(files: &[(String, String)], main_conf: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let prefix = super::nginx::dirname(main_conf);
    let main = files.iter().find(|(p, _)| p == main_conf).or(files.first());
    let Some((main_path, _)) = main else { return out };
    let mut queue = vec![(main_path.clone(), "main".to_string())];
    while let Some((path, ctx)) = queue.pop() {
        if out.contains_key(&path) {
            continue;
        }
        out.insert(path.clone(), ctx.clone());
        let Some((_, text)) = files.iter().find(|(p, _)| *p == path) else { continue };
        let Ok(nodes) = parse(text) else { continue };
        let mut incs = Vec::new();
        collect_includes(&nodes, &ctx, &mut incs);
        for (pattern, c) in incs {
            let full = if pattern.starts_with('/') { pattern } else { format!("{prefix}/{pattern}") };
            for (p, _) in files {
                if !out.contains_key(p) && glob_match(&full, p) {
                    queue.push((p.clone(), c.clone()));
                }
            }
        }
    }
    out
}

fn collect_includes(nodes: &[Node], ctx: &str, out: &mut Vec<(String, String)>) {
    for n in nodes {
        if n.name == "include" && n.children.is_none() {
            out.push((n.arg(0).to_string(), ctx.to_string()));
        } else if n.children.is_some() && !n.name.ends_with("_by_lua_block") {
            collect_includes(n.block(), &n.name, out);
        }
    }
}

// ---------- the server blocks of a file ----------

pub const OFF_BEGIN: &str = "# neximus-off: begin (switched off in the Proxy menu of Neximus; switch it on there)";
pub const OFF_END: &str = "# neximus-off: end";

/// A server block of a file, or one Neximus switched off (commented out between markers).
#[derive(Debug, Clone)]
pub struct Unit {
    /// its position among the units of the file
    pub index: usize,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub enabled: bool,
    /// the block's text: for a switched-off one without its markers and comment signs
    pub text: String,
    pub node: Node,
}

/// The http server blocks of a file included in `ctx` ("http", or "main" for nginx.conf where they sit in http).
pub fn units(text: &str, ctx: &str) -> Result<Vec<Unit>, String> {
    let nodes = parse(text)?;
    let mut found: Vec<Unit> = Vec::new();
    let mut add = |n: &Node| found.push(Unit { index: 0, start: n.start, end: n.end, line: n.line, enabled: true, text: text[n.start..n.end].to_string(), node: n.clone() });
    match ctx {
        "http" => nodes.iter().filter(|n| n.name == "server" && n.children.is_some()).for_each(&mut add),
        "main" => nodes.iter().filter(|n| n.name == "http").flat_map(|h| h.block().iter()).filter(|n| n.name == "server" && n.children.is_some()).for_each(&mut add),
        _ => {}
    }
    for (start, end, line, inner) in off_regions(text) {
        if let Ok(nodes) = parse(&inner) {
            if let Some(n) = nodes.into_iter().find(|n| n.name == "server" && n.children.is_some()) {
                found.push(Unit { index: 0, start, end, line, enabled: false, text: inner, node: n });
            }
        }
    }
    found.sort_by_key(|u| u.start);
    for (i, u) in found.iter_mut().enumerate() {
        u.index = i;
    }
    Ok(found)
}

/// The regions between OFF markers: (start, end (after the end marker's line), line, uncommented text).
fn off_regions(text: &str) -> Vec<(usize, usize, usize, String)> {
    let mut out = Vec::new();
    let mut pos = 0;
    let mut cur: Option<(usize, usize, String)> = None;
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let t = line.trim();
        if t == OFF_BEGIN {
            cur = Some((pos, n + 1, String::new()));
        } else if t == OFF_END {
            if let Some((s, l, inner)) = cur.take() {
                out.push((s, pos + line.len(), l + 1, inner));
            }
        } else if let Some((_, _, inner)) = cur.as_mut() {
            let lead = line.len() - line.trim_start().len();
            let rest = &line[lead..];
            let un = rest.strip_prefix("# ").or_else(|| rest.strip_prefix('#')).unwrap_or(rest);
            inner.push_str(&line[..lead]);
            inner.push_str(un);
        }
        pos += line.len();
    }
    out
}

/// The whole lines a unit spans (from the start of its first line to after its last line break), or an error when
/// something else shares those lines.
pub fn line_span(text: &str, start: usize, end: usize) -> R<(usize, usize)> {
    let ls = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if !text[ls..start].trim().is_empty() {
        return fail("Something else stands on the first line of this block. Edit it as text instead.");
    }
    let le = text[end..].find('\n').map(|i| end + i + 1).unwrap_or(text.len());
    let rest = text[end..le].trim();
    if !rest.is_empty() && !rest.starts_with('#') {
        return fail("Something else stands on the last line of this block. Edit it as text instead.");
    }
    Ok((ls, le))
}

/// The file with a block commented out between markers (it stays readable and can be switched on again).
pub fn switch_off(text: &str, u: &Unit) -> R<String> {
    if !u.enabled {
        return Ok(text.to_string());
    }
    let (ls, le) = line_span(text, u.start, u.end)?;
    let indent: String = text[ls..u.start].to_string();
    let mut out = String::from(&text[..ls]);
    out.push_str(&format!("{indent}{OFF_BEGIN}\n"));
    for line in text[ls..le].split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        let lead = body.len() - body.trim_start().len();
        out.push_str(&body[..lead.min(indent.len())]);
        out.push_str(if body[lead.min(indent.len())..].is_empty() { "#" } else { "# " });
        out.push_str(&body[lead.min(indent.len())..]);
        out.push('\n');
    }
    out.push_str(&format!("{indent}{OFF_END}\n"));
    out.push_str(&text[le..]);
    Ok(out)
}

/// The file with a switched-off block active again.
pub fn switch_on(text: &str, u: &Unit) -> String {
    if u.enabled {
        return text.to_string();
    }
    let mut inner = u.text.clone();
    if !inner.ends_with('\n') {
        inner.push('\n');
    }
    format!("{}{}{}", &text[..u.start], inner, &text[u.end..])
}

/// The file without a block (its whole lines).
pub fn cut(text: &str, u: &Unit) -> R<String> {
    let (ls, le) = if u.enabled { line_span(text, u.start, u.end)? } else { (u.start, u.end) };
    let mut out = format!("{}{}", &text[..ls], &text[le..]);
    // no double blank line where the block was
    let at = ls;
    if out[..at].ends_with("\n\n") && out[at..].starts_with('\n') {
        out.remove(at);
    }
    Ok(out)
}

/// The file with an active block replaced by `block` (exactly its span).
pub fn replace(text: &str, u: &Unit, block: &str) -> R<String> {
    if !u.enabled {
        return fail("This block is switched off. Switch it on first.");
    }
    Ok(format!("{}{}{}", &text[..u.start], block.trim_end_matches('\n').trim_start(), &text[u.end..]))
}

/// Text that must be one server block (with comments around it allowed): what a raw edit may contain.
pub fn check_one_server(text: &str) -> R<Node> {
    let nodes = parse(text).map_err(|e| super::err(format!("The text is not valid nginx config: {e}.")))?;
    if nodes.len() != 1 || nodes[0].name != "server" || nodes[0].children.is_none() {
        return fail("The text must be exactly one server { ... } block.");
    }
    if text.contains(OFF_BEGIN) || text.contains(OFF_END) {
        return fail("The text contains Neximus's switch-off markers.");
    }
    Ok(nodes.into_iter().next().unwrap())
}

// ---------- server blocks as items ----------

/// Directives that do not change what a host does as far as the form goes (they stay as they are on a form edit).
const NEUTRAL: &[&str] = &[
    "listen", "server_name", "ssl_certificate", "ssl_certificate_key", "ssl_protocols", "ssl_ciphers", "ssl_prefer_server_ciphers", "ssl_session_cache", "ssl_session_timeout", "ssl_session_tickets", "ssl_dhparam",
    "ssl_stapling", "ssl_stapling_verify", "ssl_trusted_certificate", "ssl_ecdh_curve", "http2", "http3", "access_log", "error_log", "include", "client_max_body_size", "charset", "add_header", "server_tokens", "keepalive_timeout",
    "gzip", "gzip_types", "gzip_vary", "gzip_proxied", "gzip_comp_level", "gzip_min_length", "resolver", "resolver_timeout",
];

/// What may stand next to proxy_pass in `location /`.
const PROXY_NEUTRAL: &[&str] = &[
    "proxy_set_header", "proxy_http_version", "proxy_redirect", "proxy_read_timeout", "proxy_connect_timeout", "proxy_send_timeout", "proxy_buffering", "proxy_request_buffering", "proxy_cache_bypass", "proxy_buffer_size",
    "proxy_buffers", "proxy_busy_buffers_size", "proxy_ssl_server_name", "proxy_ssl_verify", "include", "add_header", "client_max_body_size",
];

fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// The id of an external block: stable for a file and position (x + 12 hex).
pub fn external_id(file: &str, index: usize) -> String {
    format!("x{:012x}", fnv(&format!("{file}#{index}")) & 0xffff_ffff_ffff)
}

fn proxy_url(url: &str) -> Option<(String, String, u16, bool)> {
    let m = regex::Regex::new(r"^(https?)://([A-Za-z0-9.-]+|\[[0-9A-Fa-f:.]+\])(?::(\d{1,5}))?(/?)$").unwrap().captures(url)?;
    let scheme = m[1].to_string();
    let port = match m.get(3) {
        Some(p) => p.as_str().parse::<u16>().ok().filter(|p| *p > 0)?,
        None => {
            if scheme == "https" {
                443
            } else {
                80
            }
        }
    };
    Some((scheme, m[2].to_lowercase(), port, !m[4].is_empty()))
}

/// `return 30x <url>`: (code, target, scheme, preservePath).
fn redirect_of(n: &Node) -> Option<(u16, String, String, bool)> {
    let code: u16 = n.arg(0).parse().ok()?;
    if ![301, 302, 307, 308].contains(&code) || n.args.len() != 2 {
        return None;
    }
    let url = n.arg(1);
    let (scheme, rest) = if let Some(r) = url.strip_prefix("$scheme://") {
        ("auto", r)
    } else if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else {
        return None;
    };
    let (rest, preserve) = match rest.strip_suffix("$request_uri") {
        Some(r) => (r, true),
        None => (rest, false),
    };
    if rest.is_empty() || rest.contains('$') || rest.contains(char::is_whitespace) {
        return None;
    }
    let target = if scheme == "auto" { rest.to_string() } else { format!("{scheme}://{rest}") };
    Some((code, target, scheme.to_string(), preserve))
}

fn is_dead(n: &Node) -> bool {
    n.name == "return" && n.args.len() == 1 && n.arg(0) == "404"
}

/// The certificate id of a certificate path ("le:<name>", "custom:<name>" under Neximus's folder), else "".
fn cert_id(path: &str, root: &str) -> String {
    if let Some(n) = path.strip_prefix("/etc/letsencrypt/live/").and_then(|r| r.strip_suffix("/fullchain.pem")) {
        return format!("le:{n}");
    }
    if let Some(n) = path.strip_prefix(&format!("{root}/certs/")).and_then(|r| r.strip_suffix("/fullchain.pem")) {
        return format!("custom:{n}");
    }
    String::new()
}

/// A server block as a Proxy item (`origin: "external"`). `root` is Neximus's folder as the engine sees it.
pub fn item_of(file: &str, u: &Unit, root: &str) -> J {
    let n = &u.node;
    let names: Vec<String> = n.find("server_name").flat_map(|d| d.args.iter().cloned()).collect();
    let domains: Vec<String> = names.iter().filter(|d| *d != "_" && !d.starts_with('~') && !d.is_empty()).map(|d| d.to_lowercase()).collect();
    let listens: Vec<String> = n.find("listen").map(|l| l.args.join(" ")).collect();
    let ssl = listens.iter().any(|l| l.split_whitespace().any(|w| w == "ssl" || w == "quic"));
    let cert_path = n.find("ssl_certificate").next().map(|c| c.arg(0).to_string()).unwrap_or_default();
    let mut item = J::obj()
        .with("id", J::Str(external_id(file, u.index)))
        .with("origin", J::s("external"))
        .with("file", J::s(file))
        .with("line", J::n(u.line as f64))
        .with("blockIndex", J::n(u.index as f64))
        .with("raw", J::Str(u.text.clone()))
        .with("domains", J::Arr(domains.iter().map(J::s).collect()))
        .with("names", J::Arr(names.iter().map(J::s).collect()))
        .with("listen", J::Arr(listens.iter().map(J::s).collect()))
        .with("enabled", J::Bool(u.enabled))
        .with("certificate", J::Str(cert_id(&cert_path, root)))
        .with("sslCertificate", J::s(&cert_path))
        .with("ssl", J::Bool(ssl))
        .with("forceSsl", J::Bool(false))
        .with("http2", J::Bool(listens.iter().any(|l| l.contains("http2")) || n.find("http2").any(|h| h.arg(0) == "on")))
        .with("hsts", J::Bool(n.find("add_header").any(|h| h.arg(0).eq_ignore_ascii_case("Strict-Transport-Security"))))
        .with("hstsSubdomains", J::Bool(false))
        .with("snippet", J::s(""));
    let (kind, form) = classify(n);
    item.set("kind", J::s(kind.kind));
    item.set("editable", J::s(if form && !domains.is_empty() { "form" } else { "raw" }));
    match kind.kind {
        "proxy" => {
            if let Some((scheme, host, port, slash)) = &kind.proxy {
                item.set("scheme", J::s(scheme));
                item.set("forwardHost", J::s(host));
                item.set("forwardPort", J::n(*port as f64));
                item.set("forwardSlash", J::Bool(*slash));
            }
            item.set("websockets", J::Bool(kind.websockets));
            item.set("blockExploits", J::Bool(false));
            item.set("accessList", J::s(""));
            item.set("locations", J::Arr(vec![]));
        }
        "redirect" => {
            if let Some((code, target, scheme, preserve)) = &kind.redirect {
                item.set("redirectTo", J::s(target.trim_start_matches("https://").trim_start_matches("http://")));
                item.set("redirectScheme", J::s(scheme));
                item.set("code", J::n(*code as f64));
                item.set("preservePath", J::Bool(*preserve));
            }
            item.set("blockExploits", J::Bool(false));
        }
        "static" => {
            item.set("root", J::s(&kind.root));
            item.set("index", J::s(&kind.index));
        }
        _ => {}
    }
    item
}

#[derive(Default)]
struct Kind {
    kind: &'static str,
    proxy: Option<(String, String, u16, bool)>,
    websockets: bool,
    redirect: Option<(u16, String, String, bool)>,
    root: String,
    index: String,
}

/// The kind of a server block and whether the form can edit it without losing anything.
fn classify(n: &Node) -> (Kind, bool) {
    let all: Vec<&Node> = n.block().iter().collect();
    let locs: Vec<&&Node> = all.iter().filter(|d| d.name == "location").collect();
    let guess = |k: &'static str| Kind { kind: k, ..Default::default() };
    let has = |name: &str| contains(n, name);
    let rough = if has("proxy_pass") {
        "proxy"
    } else if n.find("return").any(|r| redirect_of(r).is_some() || r.arg(0).starts_with("30")) {
        "redirect"
    } else if has("root") || has("try_files") {
        "static"
    } else {
        "dead"
    };
    let other = all.iter().any(|d| d.name != "location" && !NEUTRAL.contains(&d.name.as_str()) && !["return", "root", "index", "try_files"].contains(&d.name.as_str()));
    if other || locs.len() > 1 || locs.iter().any(|l| l.args != ["/"]) {
        return (guess(rough), false);
    }
    let server_returns: Vec<&&Node> = all.iter().filter(|d| d.name == "return").collect();
    let loc = locs.first();
    let loc_items: Vec<&Node> = loc.map(|l| l.block().iter().collect()).unwrap_or_default();
    // proxy: `location / { proxy_pass scheme://host:port; ... }`
    let passes: Vec<&&Node> = loc_items.iter().filter(|d| d.name == "proxy_pass").collect();
    if passes.len() == 1 {
        let only_neutral = loc_items.iter().all(|d| d.name == "proxy_pass" || PROXY_NEUTRAL.contains(&d.name.as_str()));
        let url = proxy_url(passes[0].arg(0));
        let ok = only_neutral && url.is_some() && passes[0].args.len() == 1 && server_returns.is_empty() && !has_any(&all, &["root", "try_files", "index"]);
        let ws = loc_items.iter().any(|d| d.name == "proxy_set_header" && d.arg(0).eq_ignore_ascii_case("Upgrade"));
        return (Kind { kind: "proxy", proxy: url, websockets: ws, ..Default::default() }, ok);
    }
    if has("proxy_pass") {
        return (guess("proxy"), false);
    }
    // redirect or 404: one return, at the server level or alone in `location /`
    let loc_returns: Vec<&&Node> = loc_items.iter().filter(|d| d.name == "return").collect();
    let ret = if server_returns.len() == 1 && loc.is_none() {
        Some(*server_returns[0])
    } else if server_returns.is_empty() && loc_returns.len() == 1 && loc_items.len() == 1 {
        Some(*loc_returns[0])
    } else {
        None
    };
    if let Some(r) = ret {
        let clean = !has_any(&all, &["root", "try_files", "index"]);
        if let Some(rd) = redirect_of(r) {
            return (Kind { kind: "redirect", redirect: Some(rd), ..Default::default() }, clean);
        }
        if is_dead(r) {
            return (guess("dead"), clean);
        }
        return (guess(rough), false);
    }
    if !server_returns.is_empty() || !loc_returns.is_empty() {
        return (guess(rough), false);
    }
    // static: root (+ index, try_files) at the server level, `location /` holding at most try_files
    let roots: Vec<&&Node> = all.iter().filter(|d| d.name == "root").collect();
    if roots.len() == 1 && roots[0].args.len() == 1 {
        let index = all.iter().filter(|d| d.name == "index").collect::<Vec<_>>();
        let loc_ok = loc_items.iter().all(|d| d.name == "try_files");
        let ok = loc_ok && index.len() <= 1 && all.iter().filter(|d| d.name == "try_files").count() <= 1 && !roots[0].arg(0).contains('$');
        return (Kind { kind: "static", root: roots[0].arg(0).to_string(), index: index.first().map(|i| i.args.join(" ")).unwrap_or_default(), ..Default::default() }, ok);
    }
    (guess(rough), false)
}

fn has_any(all: &[&Node], names: &[&str]) -> bool {
    all.iter().any(|d| names.contains(&d.name.as_str()))
}

fn contains(n: &Node, name: &str) -> bool {
    n.block().iter().any(|d| d.name == name || contains(d, name))
}

fn quote_arg(v: &str) -> String {
    if v.is_empty() || v.contains(|c: char| c.is_whitespace() || "\"'{};#".contains(c)) {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

/// A form edit of an external block that the form can edit: only server_name and the kind's own directive
/// (proxy_pass, return, root/index) change, in place; everything else stays as it is. `input` is already checked
/// (domains, forward host and port, redirect target, root).
pub fn form_edit(block: &str, input: &J) -> R<String> {
    let nodes = parse(block).map_err(super::err)?;
    let Some(n) = nodes.iter().find(|n| n.name == "server") else { return fail("Not a server block.") };
    let (kind, form) = classify(n);
    if !form {
        return fail("This block can only be edited as text.");
    }
    let want = input.get("kind").as_str();
    if !want.is_empty() && want != kind.kind {
        return fail("The kind of a block Neximus did not write cannot change in the form. Edit it as text instead.");
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let domains = input.get("domains").strs();
    let names: Vec<&Node> = n.find("server_name").collect();
    if names.len() != 1 {
        return fail("This block has no single server_name. Edit it as text instead.");
    }
    // names the form does not show (_ and regular expressions) stay
    let mut keep: Vec<String> = names[0].args.iter().filter(|a| *a == "_" || a.starts_with('~')).map(|a| quote_arg(a)).collect();
    keep.extend(domains.iter().map(|d| quote_arg(d)));
    edits.push((names[0].start, names[0].end, format!("server_name {};", keep.join(" "))));
    let loc = n.find("location").next();
    match kind.kind {
        "proxy" => {
            let p = loc.and_then(|l| l.find("proxy_pass").next()).ok_or_else(|| super::err("proxy_pass is missing."))?;
            let slash = kind.proxy.as_ref().is_some_and(|x| x.3);
            let scheme = if input.get("scheme").as_str() == "https" { "https" } else { "http" };
            edits.push((p.start, p.end, format!("proxy_pass {scheme}://{}:{}{};", input.get("forwardHost").text(), input.get("forwardPort").text(), if slash { "/" } else { "" })));
        }
        "redirect" => {
            let r = n.find("return").next().or_else(|| loc.and_then(|l| l.find("return").next())).ok_or_else(|| super::err("return is missing."))?;
            let to = input.get("redirectTo").text();
            let has_scheme = to.starts_with("http://") || to.starts_with("https://");
            let rs = input.get("redirectScheme").as_str();
            let scheme = if rs == "http" || rs == "https" { rs } else { "$scheme" };
            let target = if has_scheme { to.clone() } else { format!("{scheme}://{to}") };
            let target = target.strip_suffix('/').unwrap_or(&target).to_string();
            let preserve = input.get("preservePath").is_true();
            edits.push((r.start, r.end, format!("return {} {};", input.get("code").text(), quote_arg(&format!("{target}{}", if preserve { "$request_uri" } else { "" })))));
        }
        "static" => {
            let r = n.find("root").next().ok_or_else(|| super::err("root is missing."))?;
            edits.push((r.start, r.end, format!("root {};", quote_arg(&input.get("root").text()))));
            let index = input.get("index").text();
            match n.find("index").next() {
                Some(i) if index.trim().is_empty() => {
                    // the whole line when the directive stands alone on it
                    let (s, e) = line_span(block, i.start, i.end).unwrap_or((i.start, i.end));
                    edits.push((s, e, String::new()))
                }
                Some(i) => edits.push((i.start, i.end, format!("index {};", index.split_whitespace().map(quote_arg).collect::<Vec<_>>().join(" ")))),
                None if !index.trim().is_empty() => edits.push((r.end, r.end, format!("\n{}index {};", indent_at(block, r.start), index.split_whitespace().map(quote_arg).collect::<Vec<_>>().join(" ")))),
                None => {}
            }
        }
        _ => {}
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = block.to_string();
    for (s, e, t) in edits {
        out.replace_range(s..e, &t);
    }
    check_one_server(&out)?;
    Ok(out)
}

fn indent_at(text: &str, at: usize) -> String {
    let ls = text[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
    text[ls..at].chars().take_while(|c| c.is_whitespace()).collect()
}

/// Lua code for a `*_by_lua_block`: it must not be able to close the block it sits in.
pub fn check_lua(code: &str) -> R<String> {
    let text = code.replace("\r\n", "\n").trim().to_string();
    if text.is_empty() {
        return Ok(text);
    }
    if text.chars().count() > 20_000 {
        return fail("A Lua block is too long (20000 characters at most).");
    }
    if text.contains('\0') {
        return fail("A Lua block contains a NUL character.");
    }
    let wrapped = format!("x_by_lua_block {{\n{text}\n}}");
    let nodes = parse(&wrapped).map_err(|e| super::err(format!("The Lua code is not balanced: {e}.")))?;
    if nodes.len() != 1 || nodes[0].end != wrapped.len() {
        return fail("The Lua code closes its block early (a \"}\" outside a string).");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "# my sites\nserver {\n    listen 80;\n    server_name a.example.com www.a.example.com; # main\n    location / {\n        proxy_pass http://127.0.0.1:3000;\n        proxy_set_header Host $host;\n        proxy_set_header Upgrade $http_upgrade;\n    }\n}\n\nserver {\n    listen 80;\n    server_name old.example.com;\n    return 301 https://new.example.com$request_uri;\n}\n\nserver {\n    listen 80;\n    server_name files.example.com;\n    root /var/www/files;\n    index index.html;\n    location / {\n        try_files $uri $uri/ =404;\n    }\n}\n\nserver {\n    listen 80 default_server;\n    server_name _;\n    return 404;\n}\n\nserver {\n    server_name \"q.example.com\";\n    set $up \"http://x;y\";\n    location /api { proxy_pass $up; }\n    location / { if ($host = q.example.com) { return 301 https://$host$request_uri; } }\n}\n";

    #[test]
    fn tokenizer_keeps_offsets_comments_and_quotes() {
        let nodes = parse(SITE).unwrap();
        assert_eq!(nodes.len(), 5);
        assert_eq!(nodes[0].line, 2);
        assert_eq!(&SITE[nodes[0].start..nodes[0].start + 6], "server");
        assert!(SITE[nodes[0].start..nodes[0].end].ends_with('}'));
        assert!(SITE[nodes[0].start..nodes[0].end].contains("# main"));
        let q = &nodes[4];
        assert_eq!(q.find("server_name").next().unwrap().args, vec!["q.example.com"]);
        assert_eq!(q.find("set").next().unwrap().args, vec!["$up", "http://x;y"]);
        let loc = q.find("location").nth(1).unwrap();
        let iff = loc.find("if").next().unwrap();
        assert_eq!(iff.args, vec!["($host", "=", "q.example.com)"]);
        assert_eq!(iff.block()[0].args, vec!["301", "https://$host$request_uri"]);
        // round trip: every byte outside the nodes is space or comment
        let mut rebuilt = String::new();
        let mut at = 0;
        for n in &nodes {
            rebuilt.push_str(&SITE[at..n.start]);
            rebuilt.push_str(&SITE[n.start..n.end]);
            at = n.end;
        }
        rebuilt.push_str(&SITE[at..]);
        assert_eq!(rebuilt, SITE);
        assert!(parse("server { listen 80; ").is_err());
        assert!(parse("server { listen 80 }").is_err());
        assert!(parse("a \"b;").is_err());
        assert!(parse("}").is_err());
        assert_eq!(parse("map $a ${b}c { default 1; }").unwrap()[0].args, vec!["$a", "${b}c"]);
    }

    #[test]
    fn lua_blocks_keep_braces_in_strings_and_comments() {
        let t = "server {\n  access_by_lua_block {\n    local t = { a = \"}\" } -- }\n    --[[ } ]] local s = [==[ } ]==]\n    if x then ngx.say('{') end\n  }\n  listen 80;\n}\n";
        let n = parse(t).unwrap();
        assert_eq!(n[0].block().len(), 2);
        assert_eq!(n[0].block()[0].name, "access_by_lua_block");
        assert_eq!(n[0].block()[1].name, "listen");
        assert!(check_lua("ngx.say('}')").is_ok());
        assert!(check_lua("end } server { listen 1").is_err());
        assert!(check_lua("local t = {").is_err());
    }

    #[test]
    fn dump_files_and_contexts() {
        let dump = "# configuration file /etc/nginx/nginx.conf:\nuser www-data;\nhttp {\n    include /etc/nginx/conf.d/*.conf;\n    include sites-enabled/*;\n}\nstream {\n    include /etc/nginx/streams/*.conf;\n}\n\n# configuration file /etc/nginx/conf.d/a.conf:\nserver { listen 80; server_name a.test; return 404; }\n\n# configuration file /etc/nginx/sites-enabled/default:\nserver { listen 81; server_name b.test; include snippets/x.conf; }\n\n# configuration file /etc/nginx/snippets/x.conf:\nadd_header X 1;\n\n# configuration file /etc/nginx/streams/s.conf:\nserver { listen 5432; proxy_pass 10.0.0.1:5432; }\n";
        let files = split_dump(dump);
        assert_eq!(files.len(), 5);
        assert_eq!(files[1].0, "/etc/nginx/conf.d/a.conf");
        assert_eq!(files[1].1, "server { listen 80; server_name a.test; return 404; }\n");
        let c = contexts(&files, "/etc/nginx/nginx.conf");
        assert_eq!(c["/etc/nginx/nginx.conf"], "main");
        assert_eq!(c["/etc/nginx/conf.d/a.conf"], "http");
        assert_eq!(c["/etc/nginx/sites-enabled/default"], "http");
        assert_eq!(c["/etc/nginx/snippets/x.conf"], "server");
        assert_eq!(c["/etc/nginx/streams/s.conf"], "stream");
        assert!(glob_match("/etc/nginx/conf.d/*.conf", "/etc/nginx/conf.d/a.conf"));
        assert!(!glob_match("/etc/nginx/conf.d/*.conf", "/etc/nginx/conf.d/x/a.conf"));
        assert!(glob_match("/etc/nginx/sites-enabled/*", "/etc/nginx/sites-enabled/default"));
        assert!(glob_match("/a/[ab]?.conf", "/a/b1.conf"));
        // server blocks inside http of nginx.conf itself
        let u = units("http {\n  server { listen 80; server_name m.test; return 404; }\n}\n", "main").unwrap();
        assert_eq!(u.len(), 1);
        assert!(units(&files[4].1, "stream").unwrap().is_empty());
    }

    #[test]
    fn classification() {
        let u = units(SITE, "http").unwrap();
        let items: Vec<J> = u.iter().map(|u| item_of("/etc/nginx/sites-enabled/x", u, "/etc/nginx/neximus")).collect();
        let k = |i: usize| (items[i].get("kind").text(), items[i].get("editable").text());
        assert_eq!(k(0), ("proxy".into(), "form".into()));
        assert_eq!(items[0].get("forwardHost").text(), "127.0.0.1");
        assert_eq!(items[0].get("forwardPort").text(), "3000");
        assert!(items[0].get("websockets").is_true());
        assert_eq!(items[0].get("domains").strs(), vec!["a.example.com", "www.a.example.com"]);
        assert_eq!(items[0].get("line").text(), "2");
        assert_eq!(k(1), ("redirect".into(), "form".into()));
        assert_eq!(items[1].get("redirectTo").text(), "new.example.com");
        assert_eq!(items[1].get("redirectScheme").text(), "https");
        assert!(items[1].get("preservePath").is_true());
        assert_eq!(k(2), ("static".into(), "form".into()));
        assert_eq!(items[2].get("root").text(), "/var/www/files");
        // a default server without names: raw (the form needs a domain)
        assert_eq!(k(3), ("dead".into(), "raw".into()));
        assert_eq!(k(4), ("proxy".into(), "raw".into()));
        assert_eq!(items[4].get("raw").text(), u[4].text);
        assert!(items[0].get("id").text().starts_with('x'));
        assert_ne!(items[0].get("id").text(), items[1].get("id").text());
        // certbot's https redirect with $host: raw
        let c = units("server { listen 80; server_name a.test; return 301 https://$host$request_uri; }", "http").unwrap();
        assert_eq!(item_of("/f", &c[0], "/r").get("editable").text(), "raw");
        let s = units("server { listen 443 ssl; server_name a.test; ssl_certificate /etc/letsencrypt/live/a.test/fullchain.pem; ssl_certificate_key k; location / { proxy_pass https://up:8443/; } }", "http").unwrap();
        let i = item_of("/f", &s[0], "/r");
        assert_eq!(i.get("certificate").text(), "le:a.test");
        assert!(i.get("ssl").is_true());
        assert_eq!(i.get("editable").text(), "form");
        assert!(i.get("forwardSlash").is_true());
        let lua = units("server { server_name l.test; access_by_lua_block { ngx.exit(403) } location / { proxy_pass http://a:1; } }", "http").unwrap();
        assert_eq!(item_of("/f", &lua[0], "/r").get("editable").text(), "raw");
    }

    #[test]
    fn block_replacement_and_switching() {
        let u = units(SITE, "http").unwrap();
        // form edit: only server_name and proxy_pass change
        let input = J::parse(r#"{"kind":"proxy","domains":["b.example.com"],"scheme":"https","forwardHost":"10.0.0.9","forwardPort":8443}"#).unwrap();
        let block = form_edit(&u[0].text, &input).unwrap();
        assert!(block.contains("server_name b.example.com;"));
        assert!(block.contains("proxy_pass https://10.0.0.9:8443;"));
        assert!(block.contains("proxy_set_header Upgrade $http_upgrade;"));
        let next = replace(SITE, &u[0], &block).unwrap();
        assert!(next.starts_with("# my sites\nserver {"));
        assert_eq!(next.len() as isize - SITE.len() as isize, block.len() as isize - u[0].text.len() as isize);
        let after = units(&next, "http").unwrap();
        assert_eq!(after.len(), 5);
        assert_eq!(after[1].text, u[1].text);
        // redirect and static
        let r = form_edit(&u[1].text, &J::parse(r#"{"kind":"redirect","domains":["old.example.com"],"redirectTo":"x.example.com/p","redirectScheme":"auto","code":302,"preservePath":false}"#).unwrap()).unwrap();
        assert!(r.contains("return 302 $scheme://x.example.com/p;"));
        let s = form_edit(&u[2].text, &J::parse(r#"{"kind":"static","domains":["files.example.com"],"root":"/srv/www","index":""}"#).unwrap()).unwrap();
        assert!(s.contains("root /srv/www;") && !s.contains("index"));
        assert!(form_edit(&u[4].text, &input).is_err());
        assert!(form_edit(&u[1].text, &input).is_err());
        // switch off, list, switch on again: the file comes back as it was
        let off = switch_off(SITE, &u[1]).unwrap();
        assert!(off.contains(&format!("{OFF_BEGIN}\n# server {{\n#     listen 80;")));
        let u2 = units(&off, "http").unwrap();
        assert_eq!(u2.len(), 5);
        assert!(!u2[1].enabled);
        assert_eq!(u2[1].index, 1);
        assert_eq!(u2[1].node.find("server_name").next().unwrap().args, vec!["old.example.com"]);
        assert_eq!(switch_on(&off, &u2[1]), SITE);
        // cut keeps the rest
        let cut1 = cut(SITE, &u[1]).unwrap();
        assert_eq!(units(&cut1, "http").unwrap().len(), 4);
        assert!(!cut1.contains("old.example.com"));
        assert!(!cut1.contains("\n\n\n"));
        // raw text must be one server block
        assert!(check_one_server("server { listen 80; }\n# x").is_ok());
        assert!(check_one_server("server { listen 80; } server { }").is_err());
        assert!(check_one_server("server { listen 80; ").is_err());
        assert!(check_one_server("location / { }").is_err());
        // indented blocks (inside http of nginx.conf)
        let main = "http {\n    server {\n        listen 80;\n        server_name m.test;\n        return 404;\n    }\n}\n";
        let mu = units(main, "main").unwrap();
        let moff = switch_off(main, &mu[0]).unwrap();
        assert!(moff.contains(&format!("    {OFF_BEGIN}\n    # server {{\n    #     listen 80;")));
        assert!(parse(&moff).is_ok());
        let mu2 = units(&moff, "main").unwrap();
        assert_eq!(switch_on(&moff, &mu2[0]), main);
        assert!(line_span("a; server { }", 3, 13).is_err());
    }
}
