//! Network tools (blocking: run them from a thread): TCP port check, TLS certificate, whois, public IP, HTTP headers,
//! and the system ping / traceroute streamed line by line.
use crate::os::posix::libc;
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// "22,80,443,8000-8010" -> ports (at most 65536, sorted, unique).
pub fn parse_ports(spec: &str) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    for part in spec.split([',', ' ', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let lo: u16 = a.parse().map_err(|_| format!("'{part}' is not a port"))?;
        let hi: u16 = b.parse().map_err(|_| format!("'{part}' is not a port"))?;
        if lo == 0 || lo > hi {
            return Err(format!("'{part}' is not a range of ports (1-65535)"));
        }
        out.extend(lo..=hi);
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err("Give ports: 22,80,443 or 8000-8100".into());
    }
    Ok(out)
}

pub fn service_name(port: u16) -> &'static str {
    match port {
        21 => "ftp",
        22 => "ssh",
        23 => "telnet",
        25 => "smtp",
        53 => "dns",
        80 => "http",
        110 => "pop3",
        143 => "imap",
        443 => "https",
        445 => "smb",
        465 => "smtps",
        587 => "submission",
        993 => "imaps",
        995 => "pop3s",
        1433 => "mssql",
        1521 => "oracle",
        2375 | 2376 => "docker",
        3000 => "dev server",
        3306 => "mysql",
        3389 => "rdp",
        5173 => "vite",
        5432 => "postgres",
        5672 => "amqp",
        5900 => "vnc",
        6379 => "redis",
        6443 => "kubernetes",
        8080 | 8000 | 8888 => "http-alt",
        8443 => "https-alt",
        9000 => "php-fpm / minio",
        9090 => "prometheus",
        9200 => "elasticsearch",
        11434 => "ollama",
        27017 => "mongodb",
        _ => "",
    }
}

pub fn resolve(host: &str) -> Result<SocketAddr, String> {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.is_empty() {
        return Err("Type a host".into());
    }
    let all: Vec<SocketAddr> = (h, 0).to_socket_addrs().map_err(|e| format!("{h}: {e}"))?.collect();
    // IPv4 first: "localhost" services listen on 127.0.0.1 more often than on ::1
    all.iter().find(|a| a.is_ipv4()).or(all.first()).copied().ok_or(format!("{h}: no address"))
}

/// Checks the ports of a host with `threads` workers; `emit` gets one line per open port (and closed ones when
/// `show_closed`), then a summary. Stops early when `cancel` is set.
pub fn port_scan(host: &str, spec: &str, timeout_ms: u64, threads: usize, show_closed: bool, emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<(), String> {
    let ports = parse_ports(spec)?;
    let addr = resolve(host)?;
    emit(format!("{} ({}) — {} port{}, timeout {timeout_ms} ms\n", host.trim(), addr.ip(), ports.len(), if ports.len() == 1 { "" } else { "s" }));
    let start = Instant::now();
    let next = AtomicUsize::new(0);
    let open = Mutex::new(Vec::new());
    let timeout = Duration::from_millis(timeout_ms.clamp(50, 30_000));
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, 256).min(ports.len()) {
            s.spawn(|| loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&port) = ports.get(i) else { return };
                let t = Instant::now();
                let sa = SocketAddr::new(addr.ip(), port);
                match TcpStream::connect_timeout(&sa, timeout) {
                    Ok(_) => {
                        open.lock().unwrap().push(port);
                        emit(format!("  {port:>5}/tcp  open      {:>5} ms  {}\n", t.elapsed().as_millis(), service_name(port)));
                    }
                    Err(e) if show_closed => {
                        let why = if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) { "filtered" } else { "closed" };
                        emit(format!("  {port:>5}/tcp  {why:<9} {:>5} ms  {}\n", t.elapsed().as_millis(), service_name(port)));
                    }
                    Err(_) => {}
                }
            });
        }
    });
    let mut open = open.into_inner().unwrap();
    open.sort_unstable();
    let stopped = if cancel.load(Ordering::Relaxed) { " (stopped)" } else { "" };
    emit(format!(
        "\n{} open of {} in {:.1} s{stopped}{}\n",
        open.len(),
        ports.len(),
        start.elapsed().as_secs_f32(),
        if open.is_empty() { String::new() } else { format!(": {}", open.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")) }
    ));
    Ok(())
}

// ---------- TLS certificate ----------

/// "host", "host:port" or "https://host/path" -> (host, port).
pub fn host_port(text: &str, default_port: u16) -> Result<(String, u16), String> {
    let t = text.trim();
    let t = t.split("://").nth(1).unwrap_or(t);
    let t = t.split(['/', '?', '#']).next().unwrap_or("");
    if t.is_empty() {
        return Err("Type a host, e.g. example.com or example.com:8443".into());
    }
    if let Some(rest) = t.strip_prefix('[') {
        let (h, p) = rest.split_once(']').ok_or("Bad IPv6 address")?;
        let port = p.strip_prefix(':').map(|p| p.parse().map_err(|_| "Bad port")).transpose()?.unwrap_or(default_port);
        return Ok((h.to_string(), port));
    }
    match t.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Ok((h.to_string(), p.parse().map_err(|_| format!("Bad port {p}"))?)),
        _ => Ok((t.to_string(), default_port)),
    }
}

fn name_text(n: &openssl::x509::X509NameRef) -> String {
    n.entries()
        .map(|e| {
            let key = e.object().nid().short_name().unwrap_or("?").to_string();
            let val = e.data().to_string().unwrap_or_default();
            format!("{key}={val}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn asn1_ms(t: &openssl::asn1::Asn1TimeRef) -> Option<i64> {
    let epoch = openssl::asn1::Asn1Time::from_unix(0).ok()?;
    let d = epoch.diff(t).ok()?;
    Some((d.days as i64 * 86400 + d.secs as i64) * 1000)
}

/// Connects (accepting any certificate, so a bad one can be shown), reads the peer certificate, and says whether the
/// system would trust it for this name.
pub fn tls_check(target: &str) -> Result<String, String> {
    let (host, port) = host_port(target, 443)?;
    let addrs: Vec<SocketAddr> = (host.as_str(), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    let timeout = Duration::from_secs(6);
    // the first address that answers
    let mut addr = *addrs.first().ok_or("No address")?;
    let mut last_err = String::new();
    for a in &addrs {
        match TcpStream::connect_timeout(a, timeout) {
            Ok(_) => {
                addr = *a;
                last_err.clear();
                break;
            }
            Err(e) => last_err = format!("{a}: {e}"),
        }
    }
    if !last_err.is_empty() {
        return Err(last_err);
    }
    let connect = |strict: bool| -> Result<native_tls::TlsStream<TcpStream>, String> {
        let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("{addr}: {e}"))?;
        tcp.set_read_timeout(Some(timeout)).ok();
        tcp.set_write_timeout(Some(timeout)).ok();
        let mut b = native_tls::TlsConnector::builder();
        if !strict {
            b.danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true);
        }
        let c = b.build().map_err(|e| e.to_string())?;
        c.connect(&host, tcp).map_err(|e| match e {
            native_tls::HandshakeError::Failure(e) => e.to_string(),
            native_tls::HandshakeError::WouldBlock(_) => "The handshake timed out".into(),
        })
    };
    let start = Instant::now();
    let strict = connect(true);
    let why = strict.as_ref().err().cloned();
    let stream = match strict {
        Ok(s) => s,
        Err(_) => connect(false)?,
    };
    let took = start.elapsed();
    let cert = stream.peer_certificate().map_err(|e| e.to_string())?.ok_or("The server sent no certificate")?;
    let der = cert.to_der().map_err(|e| e.to_string())?;
    let x = openssl::x509::X509::from_der(&der).map_err(|e| e.to_string())?;
    let now = super::timefmt::now_ms();
    let nb = asn1_ms(x.not_before()).unwrap_or(0);
    let na = asn1_ms(x.not_after()).unwrap_or(0);
    let days_left = (na - now).div_euclid(86_400_000);
    let sans: Vec<String> = x
        .subject_alt_names()
        .map(|s| s.iter().filter_map(|g| g.dnsname().map(String::from).or_else(|| g.ipaddress().map(|ip| format!("IP {}", ip.iter().map(|b| b.to_string()).collect::<Vec<_>>().join("."))))).collect())
        .unwrap_or_default();
    let fp = |md| x.digest(md).map(|d| d.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")).unwrap_or_default();
    let serial = x.serial_number().to_bn().ok().and_then(|b| b.to_hex_str().ok()).map(|s| s.to_string()).unwrap_or_default();
    let key = x.public_key().ok().map(|k| format!("{} {} bits", match k.id() { openssl::pkey::Id::RSA => "RSA", openssl::pkey::Id::EC => "EC", openssl::pkey::Id::ED25519 => "Ed25519", _ => "key" }, k.bits())).unwrap_or_default();
    let mut text = format!("{host}:{port} ({})  handshake {} ms\n\n", addr.ip(), took.as_millis());
    text.push_str(&match &why {
        None => "✓ Trusted by this system for this name\n".to_string(),
        Some(e) => format!("✗ NOT trusted: {e}\n"),
    });
    let state = if na < now {
        "EXPIRED".to_string()
    } else if nb > now {
        "not valid yet".to_string()
    } else if days_left < 14 {
        format!("expires soon ({days_left} days left)")
    } else {
        format!("{days_left} days left")
    };
    text.push_str(&format!("\nSubject     {}\nIssuer      {}\n", name_text(x.subject_name()), name_text(x.issuer_name())));
    text.push_str(&format!("Valid from  {}  ({})\nValid until {}  ({})\nStatus      {state}\n", super::timefmt::local_str(nb), super::timefmt::iso_utc(nb), super::timefmt::local_str(na), super::timefmt::iso_utc(na)));
    text.push_str(&format!("Names (SAN) {}\n", if sans.is_empty() { "(none)".into() } else { sans.join(", ") }));
    let covers = sans.iter().any(|s| s.eq_ignore_ascii_case(&host) || s.strip_prefix("*.").is_some_and(|d| host.split_once('.').is_some_and(|(_, rest)| rest.eq_ignore_ascii_case(d))));
    text.push_str(&format!("Covers host {}\n", if covers { "yes" } else { "no" }));
    text.push_str(&format!("Key         {key}\nSignature   {}\nSerial      {serial}\nVersion     {}\n", x.signature_algorithm().object().nid().long_name().unwrap_or("?"), x.version() + 1));
    text.push_str(&format!("SHA-256     {}\nSHA-1       {}\n", fp(openssl::hash::MessageDigest::sha256()), fp(openssl::hash::MessageDigest::sha1())));
    if let Ok(pem) = x.to_pem() {
        text.push_str(&format!("\n{}", String::from_utf8_lossy(&pem)));
    }
    Ok(text)
}

// ---------- whois ----------

fn whois_ask(server: &str, query: &str) -> Result<String, String> {
    let addr = (server, 43).to_socket_addrs().map_err(|e| format!("{server}: {e}"))?.next().ok_or("No address")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(8)).map_err(|e| format!("{server}: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    // ARIN wants "n + addr" to list the network, whois.verisign-grs.com wants "domain name"
    let q = match server {
        "whois.arin.net" => format!("n + {query}"),
        "whois.verisign-grs.com" => format!("domain {query}"),
        _ => query.to_string(),
    };
    s.write_all(format!("{q}\r\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let _ = s.take(2 << 20).read_to_end(&mut buf);
    if buf.is_empty() {
        return Err(format!("{server} sent nothing"));
    }
    Ok(String::from_utf8_lossy(&buf).replace("\r\n", "\n"))
}

/// The server a whois answer sends to next ("refer:", "whois:", "Registrar WHOIS Server:", "ReferralServer:").
pub fn referral(answer: &str) -> Option<String> {
    for line in answer.lines() {
        let l = line.trim();
        let low = l.to_ascii_lowercase();
        for key in ["refer:", "whois:", "registrar whois server:", "referralserver:"] {
            if let Some(v) = low.strip_prefix(key) {
                let v = l[l.len() - v.len()..].trim();
                let v = v.trim_start_matches("whois://").trim_start_matches("rwhois://").split(':').next().unwrap_or("").trim().trim_end_matches('/');
                if !v.is_empty() && v.contains('.') {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

pub fn whois(query: &str, emit: &dyn Fn(String)) -> Result<(), String> {
    let q = query.trim().trim_start_matches("http://").trim_start_matches("https://").split('/').next().unwrap_or("").to_lowercase();
    if q.is_empty() {
        return Err("Type a domain or an IP address".into());
    }
    let mut server = "whois.iana.org".to_string();
    let mut seen = Vec::new();
    for _ in 0..4 {
        emit(format!("──── {server} ────\n"));
        let ans = whois_ask(&server, &q)?;
        emit(ans.trim_end().to_string() + "\n\n");
        seen.push(server.clone());
        match referral(&ans) {
            Some(next) if !seen.iter().any(|s| s.eq_ignore_ascii_case(&next)) => server = next,
            _ => break,
        }
    }
    Ok(())
}

// ---------- public IP, HTTP headers ----------

/// One HTTPS GET to api.ipify.org (only when asked).
pub fn public_ip() -> Result<String, String> {
    let req = crate::views::tools::tools_core::http::Request { method: "GET".into(), url: "https://api.ipify.org".into(), follow: true, ..Default::default() };
    let r = crate::views::tools::tools_core::http::send(&req)?;
    if r.status != 200 {
        return Err(format!("api.ipify.org answered {}", r.status));
    }
    let ip = String::from_utf8_lossy(&r.body).trim().to_string();
    if ip.parse::<std::net::IpAddr>().is_err() {
        return Err(format!("Unexpected answer: {ip}"));
    }
    Ok(ip)
}

const SECURITY: &[(&str, &str)] = &[
    ("strict-transport-security", "HSTS: browsers keep to HTTPS"),
    ("content-security-policy", "CSP: where scripts and styles may come from"),
    ("x-content-type-options", "nosniff: no MIME guessing"),
    ("x-frame-options", "clickjacking (or CSP frame-ancestors)"),
    ("referrer-policy", "what the Referer header gives away"),
    ("permissions-policy", "camera, microphone, location..."),
];

pub fn http_headers(url: &str, method: &str, follow: bool) -> Result<String, String> {
    let mut u = url.trim().to_string();
    if u.is_empty() {
        return Err("Type a URL".into());
    }
    if !u.contains("://") {
        u = format!("https://{u}");
    }
    let req = crate::views::tools::tools_core::http::Request {
        method: if method.is_empty() { "HEAD".into() } else { method.into() },
        url: u.clone(),
        follow,
        headers: vec![("User-Agent".into(), "Neximus-DevToys".into()), ("Accept".into(), "*/*".into())],
        ..Default::default()
    };
    let r = crate::views::tools::tools_core::http::send(&req)?;
    let mut out = format!("{} {} — {} ms\n", r.status, r.reason, r.elapsed_ms);
    for red in &r.redirects {
        out.push_str(&format!("  redirect {red}\n"));
    }
    if !r.redirects.is_empty() {
        out.push_str(&format!("  final    {}\n", r.url));
    }
    out.push('\n');
    let width = r.headers.iter().map(|(k, _)| k.len()).max().unwrap_or(0).min(40);
    for (k, v) in &r.headers {
        out.push_str(&format!("{k:<width$}  {v}\n"));
    }
    out.push_str("\nSecurity headers\n");
    for (h, what) in SECURITY {
        let has = r.header(h).is_some() || (*h == "x-frame-options" && r.header("content-security-policy").is_some_and(|c| c.contains("frame-ancestors")));
        out.push_str(&format!("  {} {h:<26} {what}\n", if has { "✓" } else { "✗" }));
    }
    if let Some(s) = r.header("server") {
        out.push_str(&format!("\nServer says: {s}\n"));
    }
    Ok(out)
}

// ---------- ping / traceroute ----------

/// Runs a program and gives its output line by line (stdout and stderr) until it ends or `cancel` is set.
pub fn stream_command(program: &str, args: &[String], emit: &(dyn Fn(String) + Sync), cancel: &AtomicBool) -> Result<i32, String> {
    let mut child = crate::os::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(crate::os::process::Stdio::null())
        .stdout(crate::os::process::Stdio::piped())
        .stderr(crate::os::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                emit(line + "\n");
            }
        });
        s.spawn(|| {
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                emit(line + "\n");
            }
        });
        let child = &mut child;
        s.spawn(move || loop {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            if cancel.load(Ordering::Relaxed) {
                // SIGINT, so ping prints its summary
                unsafe { crate::os::kill(child.id() as i32, libc::SIGINT) };
                std::thread::sleep(Duration::from_millis(600));
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        });
    });
    Ok(child.wait().ok().and_then(|s| s.code()).unwrap_or(-1))
}

pub fn ping_args(host: &str, count: u32, interval: f32, v6: bool) -> Result<Vec<String>, String> {
    let h = host.trim();
    if h.is_empty() || h.starts_with('-') || h.contains(char::is_whitespace) {
        return Err("Type a host".into());
    }
    let mut a = Vec::new();
    if v6 {
        a.push("-6".to_string());
    }
    if count > 0 {
        a.push("-c".into());
        a.push(count.to_string());
    }
    if interval >= 0.2 && (interval - 1.0).abs() > f32::EPSILON {
        a.push("-i".into());
        a.push(format!("{interval}"));
    }
    a.push(h.to_string());
    Ok(a)
}

/// traceroute when it is installed, else tracepath: (program, arguments).
pub fn trace_command(host: &str, numeric: bool, max_hops: u32) -> Result<(String, Vec<String>), String> {
    let h = host.trim();
    if h.is_empty() || h.starts_with('-') || h.contains(char::is_whitespace) {
        return Err("Type a host".into());
    }
    let hops = max_hops.clamp(1, 64).to_string();
    if let Some(p) = crate::agents::which("traceroute") {
        let mut a = vec!["-m".to_string(), hops];
        if numeric {
            a.push("-n".into());
        }
        a.push(h.into());
        return Ok((p, a));
    }
    if let Some(p) = crate::agents::which("tracepath") {
        let mut a = vec!["-m".to_string(), hops];
        if numeric {
            a.push("-n".into());
        }
        a.push(h.into());
        return Ok((p, a));
    }
    Err("Neither traceroute nor tracepath is installed (package traceroute or iputils).".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_hosts() {
        assert_eq!(parse_ports("443, 22,80-82,22").unwrap(), vec![22, 80, 81, 82, 443]);
        assert!(parse_ports("0").is_err());
        assert!(parse_ports("90-80").is_err());
        assert!(parse_ports("http").is_err());
        assert_eq!(host_port("https://example.com/x", 443).unwrap(), ("example.com".into(), 443));
        assert_eq!(host_port("example.com:8443", 443).unwrap(), ("example.com".into(), 8443));
        assert_eq!(host_port("[::1]:993", 443).unwrap(), ("::1".into(), 993));
        assert_eq!(host_port("::1", 443).unwrap(), ("::1".into(), 443));
        assert_eq!(ping_args("1.1.1.1", 4, 1.0, false).unwrap(), vec!["-c", "4", "1.1.1.1"]);
        assert!(ping_args("-f x", 4, 1.0, false).is_err());
    }

    #[test]
    fn whois_referrals() {
        assert_eq!(referral("domain: COM\nrefer:        whois.verisign-grs.com\n"), Some("whois.verisign-grs.com".into()));
        assert_eq!(referral("   Registrar WHOIS Server: whois.example-registrar.com\n"), Some("whois.example-registrar.com".into()));
        assert_eq!(referral("ReferralServer:  rwhois://rwhois.example.net:4321/\n"), Some("rwhois.example.net".into()));
        assert_eq!(referral("nothing here"), None);
    }

    /// The headers tool against a small server of this test on localhost.
    #[test]
    fn headers_of_a_local_server() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut c, _)) = l.accept() {
                    let mut buf = [0u8; 2048];
                    let n = c.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let resp = if req.starts_with("HEAD /old") {
                        "HTTP/1.1 301 Moved Permanently\r\nLocation: /new\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else {
                        "HTTP/1.1 200 OK\r\nServer: test\r\nX-Content-Type-Options: nosniff\r\nContent-Length: 0\r\n\r\n".to_string()
                    };
                    let _ = c.write_all(resp.as_bytes());
                }
            }
        });
        let out = http_headers(&format!("http://127.0.0.1:{port}/old"), "HEAD", true).unwrap();
        assert!(out.starts_with("200 OK"), "{out}");
        assert!(out.contains("redirect 301"), "{out}");
        assert!(out.contains("✓ x-content-type-options") && out.contains("✗ strict-transport-security"), "{out}");
        assert!(out.contains("Server says: test"));
    }

    /// The system ping against localhost (ignored: ping may not be allowed where the tests run).
    #[test]
    #[ignore]
    fn ping_localhost() {
        let lines = Mutex::new(String::new());
        let cancel = AtomicBool::new(false);
        let args = ping_args("127.0.0.1", 2, 0.2, false).unwrap();
        let code = stream_command(&crate::agents::which("ping").unwrap(), &args, &|s| lines.lock().unwrap().push_str(&s), &cancel).unwrap();
        let out = lines.into_inner().unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("2 packets transmitted"), "{out}");
    }

    /// The certificate tool against `openssl s_server` on localhost with a fresh self-signed certificate (ignored:
    /// needs the openssl program).
    #[test]
    #[ignore]
    fn tls_of_a_local_server() {
        let dir = std::env::temp_dir().join(format!("nx-devtoys-tls-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let (key, cert) = (dir.join("k.pem"), dir.join("c.pem"));
        let ok = crate::os::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"])
            .arg("-keyout").arg(&key).arg("-out").arg(&cert)
            .output()
            .unwrap();
        assert!(ok.status.success());
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut server = crate::os::process::Command::new("openssl")
            .args(["s_server", "-quiet", "-accept", &format!("127.0.0.1:{port}")])
            .arg("-key").arg(&key).arg("-cert").arg(&cert)
            .stdin(crate::os::process::Stdio::piped())
            .stdout(crate::os::process::Stdio::null())
            .stderr(crate::os::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let out = tls_check(&format!("localhost:{port}"));
        let _ = server.kill();
        let _ = crate::os::fs::remove_dir_all(&dir);
        let out = out.unwrap();
        assert!(out.contains("NOT trusted"), "{out}");
        assert!(out.contains("Subject     CN=localhost") && out.contains("Names (SAN) localhost, IP 127.0.0.1"), "{out}");
        assert!(out.contains("29 days left") || out.contains("30 days left"), "{out}");
        assert!(out.contains("Covers host yes"));
    }

    /// A port check against a listener of this test on localhost.
    #[test]
    fn scans_localhost() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let lines = Mutex::new(String::new());
        let cancel = AtomicBool::new(false);
        port_scan("127.0.0.1", &format!("{port},{}", if port > 1 { port - 1 } else { 2 }), 500, 4, true, &|s| lines.lock().unwrap().push_str(&s), &cancel).unwrap();
        let out = lines.into_inner().unwrap();
        assert!(out.contains(&format!("{port}/tcp  open")), "{out}");
        assert!(out.contains("1 open of 2"), "{out}");
    }
}
