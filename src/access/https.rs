//! A tiny HTTPS/1.1 client for JSON APIs (the Cloudflare API): one request per connection (Connection: close),
//! TLS with native-tls, chunked or sized bodies, a timeout on every read and write. No redirects.
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Result<serde_json::Value, String> {
        serde_json::from_slice(&self.body).map_err(|_| format!("HTTP {}: the answer is not JSON: {}", self.status, self.text().chars().take(200).collect::<String>()))
    }
}

/// The request as it goes on the wire (without the body).
pub fn head(method: &str, host: &str, path: &str, headers: &[(&str, String)], body_len: Option<usize>) -> String {
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: neximus\r\nAccept: application/json\r\nConnection: close\r\n");
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(n) = body_len {
        out.push_str(&format!("Content-Length: {n}\r\n"));
    }
    out.push_str("\r\n");
    out
}

/// Sends a request to https://`host``path`.
pub fn request(method: &str, host: &str, path: &str, headers: &[(&str, String)], body: Option<&[u8]>, timeout: Duration) -> Result<Response, String> {
    let addr = (host, 443).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.next().ok_or_else(|| format!("{host}: no address"))?;
    let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("{host}: {e}"))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();
    let connector = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let mut tls = connector.connect(host, tcp).map_err(|e| format!("TLS with {host}: {e}"))?;
    let needs_len = body.is_some() || matches!(method, "POST" | "PUT" | "PATCH");
    let wire = head(method, host, path, headers, needs_len.then(|| body.map(|b| b.len()).unwrap_or(0)));
    tls.write_all(wire.as_bytes()).map_err(|e| e.to_string())?;
    if let Some(b) = body {
        tls.write_all(b).map_err(|e| e.to_string())?;
    }
    tls.flush().ok();
    let mut raw = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 32 << 20 {
                    return Err("The answer is too large.".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof || e.kind() == std::io::ErrorKind::ConnectionAborted => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => return Err(format!("{host} did not answer in time.")),
            Err(e) => {
                if raw.is_empty() {
                    return Err(e.to_string());
                }
                break;
            }
        }
    }
    parse(&raw)
}

/// Parses a whole HTTP/1.1 response.
pub fn parse(raw: &[u8]) -> Result<Response, String> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("The answer has no header.")?;
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| format!("Bad status line: {status_line}"))?;
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    let rest = &raw[end + 4..];
    let chunked = headers.iter().any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(rest)? } else if let Some(n) = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse::<usize>().ok()) { rest[..n.min(rest.len())].to_vec() } else { rest.to_vec() };
    Ok(Response { status, headers, body })
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = data.windows(2).position(|w| w == b"\r\n").ok_or("Bad chunked body.")?;
        let size_text = String::from_utf8_lossy(&data[..eol]).to_string();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| "Bad chunk size.")?;
        data = &data[eol + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            out.extend_from_slice(data);
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}
