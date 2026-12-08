//! A small DNS client (RFC 1035): queries encoded by hand, sent over UDP (TCP when the answer is truncated), and
//! answers decoded with their compressed names. A, AAAA, MX, TXT, CNAME, NS, SOA, PTR, SRV, CAA; others as hex.
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

pub const TYPES: &[(&str, u16)] = &[("A", 1), ("AAAA", 28), ("MX", 15), ("TXT", 16), ("CNAME", 5), ("NS", 2), ("SOA", 6), ("PTR", 12), ("SRV", 33), ("CAA", 257), ("ANY", 255)];

pub fn type_code(name: &str) -> Option<u16> {
    TYPES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, c)| *c)
}

pub fn type_name(code: u16) -> String {
    TYPES.iter().find(|(_, c)| *c == code).map(|(n, _)| n.to_string()).unwrap_or_else(|| format!("TYPE{code}"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum RData {
    A(std::net::Ipv4Addr),
    Aaaa(std::net::Ipv6Addr),
    Name(String),
    Mx(u16, String),
    Txt(Vec<String>),
    Soa { mname: String, rname: String, serial: u32, refresh: u32, retry: u32, expire: u32, minimum: u32 },
    Srv { priority: u16, weight: u16, port: u16, target: String },
    Caa { flags: u8, tag: String, value: String },
    Other(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: String,
    pub rtype: u16,
    pub class: u16,
    pub ttl: u32,
    pub data: RData,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub id: u16,
    pub flags: u16,
    pub questions: Vec<(String, u16, u16)>,
    pub answers: Vec<Record>,
    pub authority: Vec<Record>,
    pub additional: Vec<Record>,
}

impl Message {
    pub fn rcode(&self) -> u16 {
        self.flags & 0x000f
    }
    pub fn truncated(&self) -> bool {
        self.flags & 0x0200 != 0
    }
}

pub fn rcode_name(rc: u16) -> &'static str {
    match rc {
        0 => "NOERROR",
        1 => "FORMERR",
        2 => "SERVFAIL",
        3 => "NXDOMAIN",
        4 => "NOTIMP",
        5 => "REFUSED",
        _ => "error",
    }
}

/// The name of a PTR query for an address: 4.3.2.1.in-addr.arpa / nibbles.ip6.arpa.
pub fn reverse_name(ip: &IpAddr) -> String {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v) => {
            let mut s = String::new();
            for b in v.octets().iter().rev() {
                s.push_str(&format!("{:x}.{:x}.", b & 0xf, b >> 4));
            }
            s + "ip6.arpa"
        }
    }
}

/// A query: header (id, RD), one question, class IN.
pub fn encode_query(id: u16, name: &str, qtype: u16, recursion: bool) -> Result<Vec<u8>, String> {
    let mut m = Vec::with_capacity(32 + name.len());
    m.extend_from_slice(&id.to_be_bytes());
    m.extend_from_slice(&(if recursion { 0x0100u16 } else { 0 }).to_be_bytes());
    m.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    let name = name.trim().trim_end_matches('.');
    if !name.is_empty() {
        for label in name.split('.') {
            if label.is_empty() || label.len() > 63 {
                return Err(format!("Bad name: {name}"));
            }
            m.push(label.len() as u8);
            m.extend_from_slice(label.as_bytes());
        }
    }
    m.push(0);
    if m.len() > 12 + 255 + 1 {
        return Err("The name is too long".into());
    }
    m.extend_from_slice(&qtype.to_be_bytes());
    m.extend_from_slice(&1u16.to_be_bytes());
    Ok(m)
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.pos).ok_or("Truncated message")?;
        self.pos += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes([self.u8()?, self.u8()?]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes([self.u8()?, self.u8()?, self.u8()?, self.u8()?]))
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.b.get(self.pos..self.pos + n).ok_or("Truncated message")?;
        self.pos += n;
        Ok(s)
    }
    /// A name with compression pointers (at most 64 jumps, so a loop ends).
    fn name(&mut self) -> Result<String, String> {
        let mut labels: Vec<String> = Vec::new();
        let mut pos = self.pos;
        let mut jumped = false;
        let mut jumps = 0;
        loop {
            let len = *self.b.get(pos).ok_or("Truncated name")? as usize;
            if len & 0xc0 == 0xc0 {
                let lo = *self.b.get(pos + 1).ok_or("Truncated pointer")? as usize;
                if !jumped {
                    self.pos = pos + 2;
                }
                jumped = true;
                jumps += 1;
                if jumps > 64 {
                    return Err("A loop of name pointers".into());
                }
                pos = ((len & 0x3f) << 8) | lo;
                continue;
            }
            if len == 0 {
                if !jumped {
                    self.pos = pos + 1;
                }
                break;
            }
            let label = self.b.get(pos + 1..pos + 1 + len).ok_or("Truncated label")?;
            labels.push(String::from_utf8_lossy(label).into_owned());
            pos += 1 + len;
        }
        Ok(if labels.is_empty() { ".".into() } else { labels.join(".") + "." })
    }
}

fn record(r: &mut Reader) -> Result<Record, String> {
    let name = r.name()?;
    let rtype = r.u16()?;
    let class = r.u16()?;
    let ttl = r.u32()?;
    let len = r.u16()? as usize;
    let start = r.pos;
    let end = start + len;
    if end > r.b.len() {
        return Err("Truncated record".into());
    }
    let data = match rtype {
        1 if len == 4 => {
            let b = r.bytes(4)?;
            RData::A(std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]))
        }
        28 if len == 16 => {
            let b: [u8; 16] = r.bytes(16)?.try_into().unwrap();
            RData::Aaaa(std::net::Ipv6Addr::from(b))
        }
        2 | 5 | 12 => RData::Name(r.name()?),
        15 => {
            let p = r.u16()?;
            RData::Mx(p, r.name()?)
        }
        16 => {
            let mut parts = Vec::new();
            while r.pos < end {
                let n = r.u8()? as usize;
                parts.push(String::from_utf8_lossy(r.bytes(n)?).into_owned());
            }
            RData::Txt(parts)
        }
        6 => RData::Soa { mname: r.name()?, rname: r.name()?, serial: r.u32()?, refresh: r.u32()?, retry: r.u32()?, expire: r.u32()?, minimum: r.u32()? },
        33 => RData::Srv { priority: r.u16()?, weight: r.u16()?, port: r.u16()?, target: r.name()? },
        257 => {
            let flags = r.u8()?;
            let tl = r.u8()? as usize;
            let tag = String::from_utf8_lossy(r.bytes(tl)?).into_owned();
            let value = String::from_utf8_lossy(r.bytes(end.saturating_sub(r.pos))?).into_owned();
            RData::Caa { flags, tag, value }
        }
        _ => RData::Other(r.bytes(len)?.to_vec()),
    };
    r.pos = end;
    Ok(Record { name, rtype, class, ttl, data })
}

pub fn decode(b: &[u8]) -> Result<Message, String> {
    if b.len() < 12 {
        return Err("A DNS message has at least 12 bytes".into());
    }
    let mut r = Reader { b, pos: 0 };
    let id = r.u16()?;
    let flags = r.u16()?;
    let (qd, an, ns, ar) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
    let mut m = Message { id, flags, ..Default::default() };
    for _ in 0..qd {
        let n = r.name()?;
        m.questions.push((n, r.u16()?, r.u16()?));
    }
    for _ in 0..an {
        m.answers.push(record(&mut r)?);
    }
    for _ in 0..ns {
        m.authority.push(record(&mut r)?);
    }
    for _ in 0..ar {
        match record(&mut r) {
            Ok(x) => m.additional.push(x),
            Err(_) => break,
        }
    }
    Ok(m)
}

pub fn rdata_text(d: &RData) -> String {
    match d {
        RData::A(a) => a.to_string(),
        RData::Aaaa(a) => a.to_string(),
        RData::Name(n) => n.clone(),
        RData::Mx(p, n) => format!("{p} {n}"),
        RData::Txt(parts) => parts.iter().map(|p| format!("\"{}\"", p.replace('"', "\\\""))).collect::<Vec<_>>().join(" "),
        RData::Soa { mname, rname, serial, refresh, retry, expire, minimum } => format!("{mname} {rname} {serial} {refresh} {retry} {expire} {minimum}"),
        RData::Srv { priority, weight, port, target } => format!("{priority} {weight} {port} {target}"),
        RData::Caa { flags, tag, value } => format!("{flags} {tag} \"{value}\""),
        RData::Other(b) => format!("\\# {} {}", b.len(), b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
    }
}

/// The resolvers of /etc/resolv.conf.
pub fn system_servers() -> Vec<String> {
    crate::os::fs::read_to_string("/etc/resolv.conf")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver").map(|s| s.trim().to_string()))
        .filter(|s| s.parse::<IpAddr>().is_ok())
        .collect()
}

fn server_addr(server: &str) -> Result<SocketAddr, String> {
    let s = server.trim();
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, 53));
    }
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Ok(sa);
    }
    use std::net::ToSocketAddrs;
    let with_port = if s.contains(':') { s.to_string() } else { format!("{s}:53") };
    with_port.to_socket_addrs().map_err(|e| format!("{s}: {e}"))?.next().ok_or(format!("{s}: no address"))
}

/// Sends a query and waits for its answer: UDP, then TCP when the answer says it was truncated.
pub fn query(server: &str, name: &str, qtype: u16, timeout: Duration) -> Result<(Message, Duration, bool), String> {
    let addr = server_addr(server)?;
    let id = (super::gen::random_u64() & 0xffff) as u16;
    let q = encode_query(id, name, qtype, true)?;
    let start = Instant::now();
    let bind = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let sock = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    sock.connect(addr).map_err(|e| format!("{addr}: {e}"))?;
    let mut tries = 0;
    let msg = loop {
        sock.send(&q).map_err(|e| format!("{addr}: {e}"))?;
        let mut buf = [0u8; 4096];
        match sock.recv(&mut buf) {
            Ok(n) => {
                let m = decode(&buf[..n])?;
                if m.id != id {
                    continue;
                }
                break m;
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                tries += 1;
                if tries >= 2 {
                    return Err(format!("No answer from {addr} in {} s", timeout.as_secs_f32() * 2.0));
                }
            }
            Err(e) => return Err(format!("{addr}: {e}")),
        }
    };
    if !msg.truncated() {
        return Ok((msg, start.elapsed(), false));
    }
    // TCP: a 2-byte length before each message
    let mut tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("{addr} (TCP): {e}"))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    let mut framed = (q.len() as u16).to_be_bytes().to_vec();
    framed.extend_from_slice(&q);
    tcp.write_all(&framed).map_err(|e| e.to_string())?;
    let mut len = [0u8; 2];
    tcp.read_exact(&mut len).map_err(|e| e.to_string())?;
    let mut body = vec![0u8; u16::from_be_bytes(len) as usize];
    tcp.read_exact(&mut body).map_err(|e| e.to_string())?;
    Ok((decode(&body)?, start.elapsed(), true))
}

fn section(out: &mut String, title: &str, recs: &[Record]) {
    if recs.is_empty() {
        return;
    }
    out.push_str(&format!("\n;; {title}\n"));
    for r in recs {
        out.push_str(&format!("{:<32} {:>6}  IN  {:<6} {}\n", r.name, r.ttl, type_name(r.rtype), rdata_text(&r.data)));
    }
}

/// The lookup tool: like `dig`. An IP address asks for its PTR name.
pub fn lookup_report(server: &str, name: &str, qtype: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name, e.g. example.com".into());
    }
    let (qname, qt) = match name.parse::<IpAddr>() {
        Ok(ip) => (reverse_name(&ip), 12),
        Err(_) => (name.to_string(), type_code(qtype).unwrap_or(1)),
    };
    let server = if server.trim().is_empty() || server.trim() == "System" { system_servers().into_iter().next().unwrap_or_else(|| "1.1.1.1".into()) } else { server.trim().to_string() };
    let (m, took, tcp) = query(&server, &qname, qt, Duration::from_secs(3))?;
    let mut out = format!(
        ";; {} {} @{} — {} in {} ms{}\n;; flags:{}{}{}{}  answers {}, authority {}, additional {}\n",
        qname,
        type_name(qt),
        server,
        rcode_name(m.rcode()),
        took.as_millis(),
        if tcp { " (TCP)" } else { "" },
        if m.flags & 0x8000 != 0 { " qr" } else { "" },
        if m.flags & 0x0400 != 0 { " aa" } else { "" },
        if m.flags & 0x0100 != 0 { " rd" } else { "" },
        if m.flags & 0x0080 != 0 { " ra" } else { "" },
        m.answers.len(),
        m.authority.len(),
        m.additional.len()
    );
    section(&mut out, "ANSWER", &m.answers);
    section(&mut out, "AUTHORITY", &m.authority);
    section(&mut out, "ADDITIONAL", &m.additional.iter().filter(|r| r.rtype != 41).cloned().collect::<Vec<_>>());
    if m.answers.is_empty() {
        out.push_str(&format!("\nNo {} record.\n", type_name(qt)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_query() {
        let q = encode_query(0xabcd, "example.com", 1, true).unwrap();
        assert_eq!(
            q,
            vec![0xab, 0xcd, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0, 7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0, 0, 1, 0, 1]
        );
        assert!(encode_query(1, "a..b", 1, true).is_err());
        assert_eq!(encode_query(1, ".", 2, true).unwrap().len(), 17);
    }

    #[test]
    fn decodes_an_answer_with_pointers() {
        // a response to "example.com A": one A answer and one MX answer whose names point back to the question
        let mut b = vec![0xab, 0xcd, 0x81, 0x80, 0, 1, 0, 3, 0, 0, 0, 0];
        b.extend_from_slice(&[7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0, 0, 1, 0, 1]);
        // answer 1: A 93.184.216.34, ttl 3600
        b.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4, 93, 184, 216, 34]);
        // answer 2: MX 10 mail.example.com (mail + pointer)
        b.extend_from_slice(&[0xc0, 12, 0, 15, 0, 1, 0, 0, 0, 60, 0, 9, 0, 10, 4, b'm', b'a', b'i', b'l', 0xc0, 12]);
        // answer 3: TXT "v=spf1 -all" "x"
        b.extend_from_slice(&[0xc0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 14, 11]);
        b.extend_from_slice(b"v=spf1 -all");
        b.extend_from_slice(&[1, b'x']);
        let m = decode(&b).unwrap();
        assert_eq!(m.id, 0xabcd);
        assert_eq!(m.rcode(), 0);
        assert_eq!(m.questions, vec![("example.com.".to_string(), 1, 1)]);
        assert_eq!(m.answers[0].data, RData::A("93.184.216.34".parse().unwrap()));
        assert_eq!(m.answers[0].ttl, 3600);
        assert_eq!(m.answers[1].data, RData::Mx(10, "mail.example.com.".into()));
        assert_eq!(rdata_text(&m.answers[2].data), "\"v=spf1 -all\" \"x\"");
    }

    #[test]
    fn decodes_soa_and_rejects_loops() {
        let mut b = vec![0, 1, 0x81, 0x83, 0, 0, 0, 0, 0, 1, 0, 0];
        // authority: "." SOA a.root. nstld.verisign-grs.com-like short names
        b.extend_from_slice(&[0, 0, 6, 0, 1, 0, 0, 0, 10]);
        let rdata: Vec<u8> = [vec![1, b'a', 0], vec![1, b'b', 0], 2024u32.to_be_bytes().to_vec(), 1u32.to_be_bytes().to_vec(), 2u32.to_be_bytes().to_vec(), 3u32.to_be_bytes().to_vec(), 4u32.to_be_bytes().to_vec()].concat();
        b.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        b.extend_from_slice(&rdata);
        let m = decode(&b).unwrap();
        assert_eq!(rcode_name(m.rcode()), "NXDOMAIN");
        assert_eq!(m.authority[0].data, RData::Soa { mname: "a.".into(), rname: "b.".into(), serial: 2024, refresh: 1, retry: 2, expire: 3, minimum: 4 });
        // a pointer to itself
        let mut bad = vec![0, 1, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0];
        bad.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1]);
        assert!(decode(&bad).is_err());
        assert!(decode(&[0, 1]).is_err());
    }

    #[test]
    fn reverse_names() {
        assert_eq!(reverse_name(&"8.8.4.4".parse().unwrap()), "4.4.8.8.in-addr.arpa");
        assert!(reverse_name(&"2001:db8::1".parse().unwrap()).starts_with("1.0.0.0.0.0.0.0"));
        assert!(reverse_name(&"2001:db8::1".parse().unwrap()).ends_with("8.b.d.0.1.0.0.2.ip6.arpa"));
    }

    /// One real lookup against a public resolver; skipped quietly when the machine is offline.
    #[test]
    fn live_lookup() {
        match query("1.1.1.1", "one.one.one.one", 1, Duration::from_secs(2)) {
            Ok((m, _, _)) => assert!(m.answers.iter().any(|r| matches!(r.data, RData::A(_)))),
            Err(e) => eprintln!("offline? {e}"),
        }
    }
}
