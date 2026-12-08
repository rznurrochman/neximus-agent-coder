//! RESP, the Redis protocol (RESP2 and RESP3): replies read from a buffered stream, commands written as arrays of
//! bulk strings, the command line split as redis-cli splits it ("quoted args", 'single', \xHH escapes), and the
//! replies rendered as redis-cli prints them.
use std::io::{self, BufRead};

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Vec<u8>),
    Nil,
    Array(Vec<Reply>),
    Map(Vec<(Reply, Reply)>),
    Set(Vec<Reply>),
    Double(f64),
    Bool(bool),
    BigNum(String),
    /// (format, text): txt or mkd
    Verbatim(String, Vec<u8>),
    Push(Vec<Reply>),
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("RESP: {m}"))
}

fn line(r: &mut impl BufRead) -> io::Result<String> {
    let mut buf = Vec::new();
    let n = r.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed"));
    }
    if buf.ends_with(b"\r\n") {
        buf.truncate(buf.len() - 2);
    } else if buf.ends_with(b"\n") {
        buf.truncate(buf.len() - 1);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn blob(r: &mut impl BufRead, n: i64) -> io::Result<Vec<u8>> {
    if !(0..=512 * 1024 * 1024).contains(&n) {
        return Err(bad("bad length"));
    }
    let mut b = vec![0u8; n as usize + 2];
    r.read_exact(&mut b)?;
    b.truncate(n as usize);
    Ok(b)
}

fn count(s: &str) -> io::Result<i64> {
    s.trim().parse::<i64>().map_err(|_| bad("bad number"))
}

/// Reads one reply (attributes are read and dropped).
pub fn read(r: &mut impl BufRead) -> io::Result<Reply> {
    loop {
        let l = line(r)?;
        let (t, rest) = l.split_at(l.char_indices().nth(1).map(|(i, _)| i).unwrap_or(l.len()));
        let v = match t {
            "+" => Reply::Simple(rest.to_string()),
            "-" => Reply::Error(rest.to_string()),
            ":" => Reply::Int(count(rest)?),
            "$" => {
                let n = count(rest)?;
                if n < 0 { Reply::Nil } else { Reply::Bulk(blob(r, n)?) }
            }
            "!" => Reply::Error(String::from_utf8_lossy(&blob(r, count(rest)?)?).into_owned()),
            "=" => {
                let b = blob(r, count(rest)?)?;
                let (fmt, text) = if b.len() >= 4 && b[3] == b':' { (String::from_utf8_lossy(&b[..3]).into_owned(), b[4..].to_vec()) } else { ("txt".into(), b) };
                Reply::Verbatim(fmt, text)
            }
            "*" | "~" | ">" => {
                let n = count(rest)?;
                if n < 0 {
                    Reply::Nil
                } else {
                    let mut items = Vec::with_capacity(n.min(4096) as usize);
                    for _ in 0..n {
                        items.push(read(r)?);
                    }
                    match t {
                        "*" => Reply::Array(items),
                        "~" => Reply::Set(items),
                        _ => Reply::Push(items),
                    }
                }
            }
            "%" | "|" => {
                let n = count(rest)?;
                let mut pairs = Vec::with_capacity(n.clamp(0, 4096) as usize);
                for _ in 0..n.max(0) {
                    let k = read(r)?;
                    let v = read(r)?;
                    pairs.push((k, v));
                }
                if t == "|" {
                    continue; // an attribute: the reply follows
                }
                Reply::Map(pairs)
            }
            "_" => Reply::Nil,
            "#" => Reply::Bool(rest == "t"),
            "," => Reply::Double(match rest {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                s => s.parse().map_err(|_| bad("bad double"))?,
            }),
            "(" => Reply::BigNum(rest.to_string()),
            _ => return Err(bad(&format!("unexpected reply {l:?}"))),
        };
        return Ok(v);
    }
}

/// A command as RESP (an array of bulk strings).
pub fn encode<A: AsRef<[u8]>>(args: &[A]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        let a = a.as_ref();
        out.extend(format!("${}\r\n", a.len()).as_bytes());
        out.extend(a);
        out.extend(b"\r\n");
    }
    out
}

impl Reply {
    pub fn is_error(&self) -> bool {
        matches!(self, Reply::Error(_))
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Reply::Bulk(b) | Reply::Verbatim(_, b) => Some(b),
            Reply::Simple(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
    /// The reply as text (strings, numbers); None for nil and aggregates.
    pub fn text(&self) -> Option<String> {
        match self {
            Reply::Simple(s) | Reply::BigNum(s) | Reply::Error(s) => Some(s.clone()),
            Reply::Bulk(b) | Reply::Verbatim(_, b) => Some(String::from_utf8_lossy(b).into_owned()),
            Reply::Int(i) => Some(i.to_string()),
            Reply::Double(f) => Some(f.to_string()),
            Reply::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Reply::Int(i) => Some(*i),
            Reply::Double(f) => Some(*f as i64),
            Reply::Bool(b) => Some(*b as i64),
            other => other.text().and_then(|t| t.trim().parse().ok()),
        }
    }
    pub fn float(&self) -> Option<f64> {
        match self {
            Reply::Double(f) => Some(*f),
            Reply::Int(i) => Some(*i as f64),
            other => other.text().and_then(|t| t.trim().parse().ok()),
        }
    }
    /// The items of an array, set or push (a map gives its keys and values in turn); empty for anything else.
    pub fn items(&self) -> Vec<Reply> {
        match self {
            Reply::Array(a) | Reply::Set(a) | Reply::Push(a) => a.clone(),
            Reply::Map(m) => m.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect(),
            _ => Vec::new(),
        }
    }
    /// Field / value pairs: a RESP3 map, or a RESP2 flat array.
    pub fn pairs(&self) -> Vec<(Reply, Reply)> {
        match self {
            Reply::Map(m) => m.clone(),
            Reply::Array(a) | Reply::Set(a) => a.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect(),
            _ => Vec::new(),
        }
    }
    /// The value for a key of a map or a flat array of pairs (HELLO, XINFO, ...).
    pub fn get(&self, key: &str) -> Option<Reply> {
        self.pairs().into_iter().find(|(k, _)| k.text().as_deref() == Some(key)).map(|(_, v)| v)
    }
}

/// Bytes as redis-cli shows them in quotes: printable ASCII as is, the rest escaped.
pub fn show_bytes(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        if !s.chars().any(|c| c.is_control()) {
            return s.to_string();
        }
    }
    let mut o = String::new();
    for &c in b {
        match c {
            b'\\' => o.push_str("\\\\"),
            b'"' => o.push_str("\\\""),
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            0x20..=0x7e => o.push(c as char),
            _ => o.push_str(&format!("\\x{c:02x}")),
        }
    }
    o
}

/// The reply as redis-cli prints it.
pub fn render(r: &Reply) -> String {
    let mut out = String::new();
    render_into(&mut out, r, 0);
    out
}

fn render_into(out: &mut String, r: &Reply, indent: usize) {
    match r {
        Reply::Simple(s) => out.push_str(s),
        Reply::Error(e) => {
            out.push_str("(error) ");
            out.push_str(e);
        }
        Reply::Int(i) => out.push_str(&format!("(integer) {i}")),
        Reply::Bulk(b) => out.push_str(&format!("\"{}\"", show_bytes(b).replace('"', "\\\""))),
        Reply::Verbatim(_, b) => out.push_str(&String::from_utf8_lossy(b)),
        Reply::Nil => out.push_str("(nil)"),
        Reply::Double(f) => out.push_str(&format!("(double) {f}")),
        Reply::Bool(b) => out.push_str(&format!("({})", if *b { "true" } else { "false" })),
        Reply::BigNum(s) => out.push_str(&format!("(big number) {s}")),
        Reply::Array(a) | Reply::Set(a) | Reply::Push(a) => {
            if a.is_empty() {
                out.push_str(if matches!(r, Reply::Set(_)) { "(empty set)" } else { "(empty array)" });
                return;
            }
            let w = a.len().to_string().len();
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&" ".repeat(indent));
                }
                let label = format!("{:>w$}) ", i + 1);
                out.push_str(&label);
                render_into(out, x, indent + label.len());
            }
        }
        Reply::Map(m) => {
            if m.is_empty() {
                out.push_str("(empty hash)");
                return;
            }
            let w = m.len().to_string().len();
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&" ".repeat(indent));
                }
                let label = format!("{:>w$}# ", i + 1);
                out.push_str(&label);
                render_into(out, k, indent + label.len());
                out.push_str(" => ");
                render_into(out, v, indent + label.len() + 4);
            }
        }
    }
}

/// Splits a command line as redis-cli does: spaces separate, "double quotes" take \n \r \t \b \a \\ \" and \xHH,
/// 'single quotes' take \' only; a closing quote must end the argument.
pub fn split_args(line: &str) -> Result<Vec<Vec<u8>>, String> {
    let b = line.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            return Ok(out);
        }
        let mut cur = Vec::new();
        let mut inq = false;
        let mut insq = false;
        loop {
            if inq {
                if i >= b.len() {
                    return Err("Unbalanced quotes".into());
                }
                if b[i] == b'\\' && i + 3 < b.len() && b[i + 1] == b'x' && b[i + 2].is_ascii_hexdigit() && b[i + 3].is_ascii_hexdigit() {
                    cur.push(u8::from_str_radix(&line[i + 2..i + 4], 16).unwrap_or(0));
                    i += 4;
                    continue;
                }
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                    cur.push(match b[i] {
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        b'b' => 8,
                        b'a' => 7,
                        c => c,
                    });
                } else if b[i] == b'"' {
                    if i + 1 < b.len() && !b[i + 1].is_ascii_whitespace() {
                        return Err("A closing quote must be followed by a space".into());
                    }
                    i += 1;
                    break;
                } else {
                    cur.push(b[i]);
                }
                i += 1;
            } else if insq {
                if i >= b.len() {
                    return Err("Unbalanced quotes".into());
                }
                if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'\'' {
                    cur.push(b'\'');
                    i += 2;
                    continue;
                }
                if b[i] == b'\'' {
                    if i + 1 < b.len() && !b[i + 1].is_ascii_whitespace() {
                        return Err("A closing quote must be followed by a space".into());
                    }
                    i += 1;
                    break;
                }
                cur.push(b[i]);
                i += 1;
            } else {
                if i >= b.len() || b[i].is_ascii_whitespace() {
                    break;
                }
                match b[i] {
                    b'"' if cur.is_empty() => inq = true,
                    b'\'' if cur.is_empty() => insq = true,
                    c => cur.push(c),
                }
                i += 1;
            }
        }
        out.push(cur);
    }
}

/// An argument for a command line: quoted when it needs to be.
pub fn quote_arg(b: &[u8]) -> String {
    let plain = !b.is_empty() && b.iter().all(|c| c.is_ascii_graphic() && *c != b'"' && *c != b'\'' && *c != b'\\');
    if plain {
        return String::from_utf8_lossy(b).into_owned();
    }
    let mut o = String::from("\"");
    for &c in b {
        match c {
            b'"' => o.push_str("\\\""),
            b'\\' => o.push_str("\\\\"),
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            0x20..=0x7e => o.push(c as char),
            _ if std::str::from_utf8(&[c]).is_err() || c < 0x20 || c == 0x7f => o.push_str(&format!("\\x{c:02x}")),
            _ => o.push(c as char),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parse(s: &[u8]) -> Reply {
        read(&mut Cursor::new(s.to_vec())).unwrap()
    }

    #[test]
    fn resp2_and_resp3() {
        assert_eq!(parse(b"+OK\r\n"), Reply::Simple("OK".into()));
        assert_eq!(parse(b"-ERR bad\r\n"), Reply::Error("ERR bad".into()));
        assert_eq!(parse(b":42\r\n"), Reply::Int(42));
        assert_eq!(parse(b"$5\r\nhe\r\nl\r\n"), Reply::Bulk(b"he\r\nl".to_vec()));
        assert_eq!(parse(b"$-1\r\n"), Reply::Nil);
        assert_eq!(parse(b"*-1\r\n"), Reply::Nil);
        assert_eq!(parse(b"*2\r\n$1\r\na\r\n:1\r\n"), Reply::Array(vec![Reply::Bulk(b"a".to_vec()), Reply::Int(1)]));
        assert_eq!(parse(b"%1\r\n+k\r\n,1.5\r\n"), Reply::Map(vec![(Reply::Simple("k".into()), Reply::Double(1.5))]));
        assert_eq!(parse(b"~1\r\n#t\r\n"), Reply::Set(vec![Reply::Bool(true)]));
        assert_eq!(parse(b"_\r\n"), Reply::Nil);
        assert_eq!(parse(b"(123456789012345678901234567890\r\n"), Reply::BigNum("123456789012345678901234567890".into()));
        assert_eq!(parse(b"=7\r\ntxt:abc\r\n"), Reply::Verbatim("txt".into(), b"abc".to_vec()));
        assert_eq!(parse(b"!5\r\nERR x\r\n"), Reply::Error("ERR x".into()));
        assert_eq!(parse(b"|1\r\n+a\r\n+b\r\n:7\r\n"), Reply::Int(7));
        assert_eq!(parse(b">2\r\n+message\r\n+x\r\n"), Reply::Push(vec![Reply::Simple("message".into()), Reply::Simple("x".into())]));
        assert!(read(&mut Cursor::new(b"?\r\n".to_vec())).is_err());
        assert!(read(&mut Cursor::new(b"$5\r\nab".to_vec())).is_err());
    }

    #[test]
    fn pairs_from_both_protocols() {
        let r2 = Reply::Array(vec![Reply::Bulk(b"f".to_vec()), Reply::Bulk(b"v".to_vec())]);
        let r3 = Reply::Map(vec![(Reply::Bulk(b"f".to_vec()), Reply::Bulk(b"v".to_vec()))]);
        assert_eq!(r2.pairs(), r3.pairs());
        assert_eq!(r3.get("f").and_then(|v| v.text()), Some("v".into()));
    }

    #[test]
    fn encoding() {
        assert_eq!(encode(&["SET", "k", "v v"]), b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$3\r\nv v\r\n".to_vec());
    }

    #[test]
    fn command_lines() {
        let a = split_args(r#"SET "a key" 'it\'s' "\x41\n" plain"#).unwrap();
        assert_eq!(a, vec![b"SET".to_vec(), b"a key".to_vec(), b"it's".to_vec(), b"A\n".to_vec(), b"plain".to_vec()]);
        assert_eq!(split_args("  ").unwrap(), Vec::<Vec<u8>>::new());
        assert!(split_args(r#"GET "open"#).is_err());
        assert!(split_args(r#"GET "a"b"#).is_err());
        assert_eq!(split_args(r#"GET a"b"#).unwrap(), vec![b"GET".to_vec(), b"a\"b".to_vec()]);
        assert_eq!(split_args(r#"SET k """#).unwrap()[2], b"".to_vec());
        for arg in [&b"simple"[..], b"with space", b"q\"uote", b"\x00\xff", b""] {
            let line = format!("X {}", quote_arg(arg));
            assert_eq!(split_args(&line).unwrap()[1], arg.to_vec(), "{line}");
        }
    }

    #[test]
    fn rendering() {
        let r = Reply::Array(vec![Reply::Bulk(b"a".to_vec()), Reply::Int(2), Reply::Array(vec![Reply::Nil, Reply::Simple("OK".into())])]);
        assert_eq!(render(&r), "1) \"a\"\n2) (integer) 2\n3) 1) (nil)\n   2) OK");
        assert_eq!(render(&Reply::Array(vec![])), "(empty array)");
        assert_eq!(render(&Reply::Error("ERR x".into())), "(error) ERR x");
        assert_eq!(show_bytes(b"\x00a"), "\\x00a");
    }
}
