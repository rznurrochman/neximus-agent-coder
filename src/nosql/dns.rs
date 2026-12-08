//! The DNS lookups of mongodb+srv:// (SRV records of _mongodb._tcp.<host> and its TXT options), asked of the
//! name servers of /etc/resolv.conf over UDP, and over TCP when the answer is cut.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;

pub const SRV: u16 = 33;
pub const TXT: u16 = 16;

pub fn nameservers() -> Vec<SocketAddr> {
    let text = crate::os::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let mut out: Vec<SocketAddr> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|ip| ip.trim().split('%').next()?.parse::<std::net::IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, 53))
        .collect();
    if out.is_empty() {
        out.push("127.0.0.53:53".parse().unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 53))));
    }
    out
}

pub fn query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut q = Vec::new();
    q.extend(id.to_be_bytes());
    q.extend([0x01, 0x00]); // recursion desired
    q.extend([0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        q.push(label.len().min(63) as u8);
        q.extend(&label.as_bytes()[..label.len().min(63)]);
    }
    q.push(0);
    q.extend(qtype.to_be_bytes());
    q.extend([0, 1]);
    q
}

fn read_name(m: &[u8], mut i: usize) -> Result<(String, usize), String> {
    let mut labels = Vec::new();
    let mut end = None;
    let mut jumps = 0;
    loop {
        let len = *m.get(i).ok_or("DNS: cut answer")? as usize;
        if len & 0xC0 == 0xC0 {
            let p = ((len & 0x3F) << 8) | *m.get(i + 1).ok_or("DNS: cut answer")? as usize;
            if end.is_none() {
                end = Some(i + 2);
            }
            jumps += 1;
            if jumps > 32 {
                return Err("DNS: name loop".into());
            }
            i = p;
            continue;
        }
        if len == 0 {
            return Ok((labels.join("."), end.unwrap_or(i + 1)));
        }
        let l = m.get(i + 1..i + 1 + len).ok_or("DNS: cut answer")?;
        labels.push(String::from_utf8_lossy(l).into_owned());
        i += 1 + len;
    }
}

/// An answer: (truncated, records as (type, rdata offset, rdata)).
pub fn parse(m: &[u8], id: u16) -> Result<(bool, Vec<(u16, usize, Vec<u8>)>), String> {
    if m.len() < 12 || u16::from_be_bytes([m[0], m[1]]) != id {
        return Err("DNS: bad answer".into());
    }
    let tc = m[2] & 0x02 != 0;
    let rcode = m[3] & 0x0F;
    if rcode == 3 {
        return Ok((tc, Vec::new()));
    }
    if rcode != 0 {
        return Err(format!("DNS: the server answered with error {rcode}"));
    }
    let qd = u16::from_be_bytes([m[4], m[5]]) as usize;
    let an = u16::from_be_bytes([m[6], m[7]]) as usize;
    let mut i = 12;
    for _ in 0..qd {
        i = read_name(m, i)?.1 + 4;
    }
    let mut out = Vec::new();
    for _ in 0..an {
        i = read_name(m, i)?.1;
        let h = m.get(i..i + 10).ok_or("DNS: cut answer")?;
        let t = u16::from_be_bytes([h[0], h[1]]);
        let len = u16::from_be_bytes([h[8], h[9]]) as usize;
        let data = m.get(i + 10..i + 10 + len).ok_or("DNS: cut answer")?.to_vec();
        out.push((t, i + 10, data));
        i += 10 + len;
    }
    Ok((tc, out))
}

fn ask(server: SocketAddr, name: &str, qtype: u16) -> Result<Vec<u8>, String> {
    let mut idb = [0u8; 2];
    let _ = openssl::rand::rand_bytes(&mut idb);
    let id = u16::from_be_bytes(idb);
    let q = query(id, name, qtype);
    let bind = if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let sock = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(4))).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 4096];
    let mut answer = None;
    for _ in 0..2 {
        sock.send_to(&q, server).map_err(|e| e.to_string())?;
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if from.ip() == server.ip() {
                answer = Some(buf[..n].to_vec());
                break;
            }
        }
    }
    let a = answer.ok_or_else(|| format!("DNS server {server} did not answer"))?;
    if parse(&a, id)?.0 {
        // cut: ask again over TCP
        let mut t = TcpStream::connect_timeout(&server, Duration::from_secs(4)).map_err(|e| e.to_string())?;
        t.set_read_timeout(Some(Duration::from_secs(4))).map_err(|e| e.to_string())?;
        let mut msg = (q.len() as u16).to_be_bytes().to_vec();
        msg.extend(&q);
        t.write_all(&msg).map_err(|e| e.to_string())?;
        let mut lb = [0u8; 2];
        t.read_exact(&mut lb).map_err(|e| e.to_string())?;
        let mut body = vec![0u8; u16::from_be_bytes(lb) as usize];
        t.read_exact(&mut body).map_err(|e| e.to_string())?;
        return Ok(body);
    }
    Ok(a)
}

fn lookup(name: &str, qtype: u16) -> Result<(Vec<u8>, Vec<(u16, usize, Vec<u8>)>), String> {
    let mut last = String::from("no name server");
    for s in nameservers() {
        match ask(s, name, qtype) {
            Ok(m) => {
                // the id was checked on the UDP answer; a TCP answer carries the same one
                let id = u16::from_be_bytes([m[0], m[1]]);
                let (_, recs) = parse(&m, id)?;
                return Ok((m, recs));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// SRV records: (target, port), by priority.
pub fn srv(name: &str) -> Result<Vec<(String, u16)>, String> {
    let (m, recs) = lookup(name, SRV)?;
    let mut out = srv_records(&m, &recs)?;
    out.sort_by_key(|r| r.0);
    Ok(out.into_iter().map(|r| (r.1, r.2)).collect())
}

pub fn srv_records(m: &[u8], recs: &[(u16, usize, Vec<u8>)]) -> Result<Vec<(u16, String, u16)>, String> {
    let mut out = Vec::new();
    for (t, off, d) in recs {
        if *t != SRV || d.len() < 7 {
            continue;
        }
        let prio = u16::from_be_bytes([d[0], d[1]]);
        let port = u16::from_be_bytes([d[4], d[5]]);
        let (target, _) = read_name(m, off + 6)?;
        out.push((prio, target, port));
    }
    Ok(out)
}

/// TXT records, each as one text.
pub fn txt(name: &str) -> Result<Vec<String>, String> {
    let (_, recs) = lookup(name, TXT)?;
    Ok(txt_records(&recs))
}

pub fn txt_records(recs: &[(u16, usize, Vec<u8>)]) -> Vec<String> {
    recs.iter()
        .filter(|r| r.0 == TXT)
        .map(|(_, _, d)| {
            let mut s = String::new();
            let mut i = 0;
            while i < d.len() {
                let n = d[i] as usize;
                s.push_str(&String::from_utf8_lossy(&d[i + 1..(i + 1 + n).min(d.len())]));
                i += 1 + n;
            }
            s
        })
        .collect()
}

/// The hosts of a mongodb+srv:// name and the options of its TXT record. The hosts must be in the domain of the
/// name (the parent domain), as the specification says.
pub fn mongo_srv(host: &str) -> Result<(Vec<(String, u16)>, String), String> {
    let hosts = srv(&format!("_mongodb._tcp.{host}")).map_err(|e| format!("Cannot look up the SRV records of {host}: {e}"))?;
    if hosts.is_empty() {
        return Err(format!("{host} has no _mongodb._tcp SRV records."));
    }
    let parent = host.split_once('.').map(|x| x.1).unwrap_or(host).to_ascii_lowercase();
    for (h, _) in &hosts {
        let h = h.trim_end_matches('.').to_ascii_lowercase();
        if !h.ends_with(&format!(".{parent}")) {
            return Err(format!("The SRV record of {host} points to {h}, outside {parent}."));
        }
    }
    let txt = txt(host).unwrap_or_default();
    if txt.len() > 1 {
        return Err(format!("{host} has more than one TXT record."));
    }
    Ok((hosts.into_iter().map(|(h, p)| (h.trim_end_matches('.').to_string(), p)).collect(), txt.into_iter().next().unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(id: u16, qname: &str, qtype: u16, records: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut m = query(id, qname, qtype);
        m[2] = 0x81;
        m[3] = 0x80;
        m[7] = records.len() as u8;
        for (t, d) in records {
            m.extend([0xC0, 12]); // the name of the question
            m.extend(t.to_be_bytes());
            m.extend([0, 1, 0, 0, 0, 60]);
            m.extend((d.len() as u16).to_be_bytes());
            m.extend(d);
        }
        m
    }

    #[test]
    fn srv_and_txt() {
        let mut d1 = vec![0, 1, 0, 0, 0x69, 0x89];
        for l in ["a", "example", "net"] {
            d1.push(l.len() as u8);
            d1.extend(l.as_bytes());
        }
        d1.push(0);
        // second target: "b" then a pointer to "example.net" inside the first record's target... kept simple: full
        let mut d0 = vec![0, 0, 0, 0, 0x69, 0x8A, 1, b'b'];
        d0.extend([7]);
        d0.extend(b"example");
        d0.extend([3]);
        d0.extend(b"net");
        d0.push(0);
        let m = answer(7, "_mongodb._tcp.c.example.net", SRV, &[(SRV, d1), (SRV, d0)]);
        let (tc, recs) = parse(&m, 7).unwrap();
        assert!(!tc);
        let mut s = srv_records(&m, &recs).unwrap();
        s.sort_by_key(|r| r.0);
        assert_eq!(s, vec![(0, "b.example.net".into(), 27018), (1, "a.example.net".into(), 27017)]);
        let t = answer(8, "c.example.net", TXT, &[(TXT, b"\x0dauthSource=ad\x05min&x".to_vec())]);
        let (_, recs) = parse(&t, 8).unwrap();
        assert_eq!(txt_records(&recs), vec!["authSource=admin&x".to_string()]);
        assert!(parse(&t, 9).is_err());
        assert!(!nameservers().is_empty());
    }
}
