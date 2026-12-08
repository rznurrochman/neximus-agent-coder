//! A small HTTP/1.1 client for the S3 destination (one connection per request, `Connection: close`), plain or over
//! TLS with native-tls. Adapted from the hand-written client of src/containers/http.rs; the SQL engines have their
//! own in src/sql/http.rs.
use super::{Res, SqlError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// An endpoint: scheme, host and port (from "https://s3.eu-west-1.amazonaws.com" or "http://127.0.0.1:9000").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub tls: bool,
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub fn parse(url: &str) -> Res<Endpoint> {
        let url = url.trim().trim_end_matches('/');
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            (true, url)
        };
        let hostport = rest.split('/').next().unwrap_or("");
        if hostport.is_empty() {
            return Err(SqlError::bad("The endpoint needs a host, e.g. https://s3.eu-central-1.amazonaws.com or http://127.0.0.1:9000"));
        }
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (h.to_string(), p.parse::<u16>().map_err(|_| SqlError::bad(format!("Bad port in {url}")))?),
            _ => (hostport.to_string(), if tls { 443 } else { 80 }),
        };
        Ok(Endpoint { tls, host, port })
    }
    /// The Host header: the port only when it is not the default one.
    pub fn host_header(&self, host: &str) -> String {
        if (self.tls && self.port == 443) || (!self.tls && self.port == 80) {
            host.to_string()
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// The body of a request.
pub enum Body<'a> {
    Empty,
    Bytes(&'a [u8]),
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    reader: Box<dyn Read + Send>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// The whole body (small answers: XML of S3).
    pub fn text(mut self) -> Res<String> {
        let mut s = Vec::new();
        self.reader.read_to_end(&mut s).map_err(|e| SqlError::new(502, format!("Reading the answer failed: {e}")))?;
        Ok(String::from_utf8_lossy(&s).into_owned())
    }
    /// The body as a stream (downloads).
    pub fn into_reader(self) -> Box<dyn Read + Send> {
        self.reader
    }
}

/// Sends one request. `host` is the Host header's name (virtual-hosted buckets differ from the endpoint's host).
pub fn request(ep: &Endpoint, host: &str, method: &str, path_query: &str, headers: &[(String, String)], body: Body) -> Res<Response> {
    let addr = (host, ep.port).to_socket_addrs().map_err(|e| SqlError::new(502, format!("Cannot resolve {host}: {e}")))?.next().ok_or_else(|| SqlError::new(502, format!("Cannot resolve {host}")))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(20)).map_err(|e| SqlError::new(502, format!("Cannot connect to {host}:{}: {e}", ep.port)))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(120)));
    let mut stream: Box<dyn Stream> = if ep.tls {
        let conn = native_tls::TlsConnector::new().map_err(|e| SqlError::new(500, format!("TLS: {e}")))?;
        Box::new(conn.connect(host, tcp).map_err(|e| SqlError::new(502, format!("TLS with {host} failed: {e}")))?)
    } else {
        Box::new(tcp)
    };
    let bytes: &[u8] = match body {
        Body::Empty => &[],
        Body::Bytes(b) => b,
    };
    let mut head = format!("{method} {path_query} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: neximus\r\n", ep.host_header(host));
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            continue;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-length")) && (method != "GET" && method != "HEAD" || !bytes.is_empty()) {
        head.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    }
    head.push_str("\r\n");
    let io = |e: io::Error| SqlError::new(502, format!("Sending to {host} failed: {e}"));
    stream.write_all(head.as_bytes()).map_err(io)?;
    stream.write_all(bytes).map_err(io)?;
    stream.flush().map_err(io)?;
    read_response(stream, method == "HEAD")
}

fn read_response(stream: Box<dyn Stream>, head_only: bool) -> Res<Response> {
    let mut r = BufReader::with_capacity(64 * 1024, stream);
    let io = |e: io::Error| SqlError::new(502, format!("Reading the answer failed: {e}"));
    let mut line = String::new();
    r.read_line(&mut line).map_err(io)?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| SqlError::new(502, format!("Not an HTTP answer: {}", line.trim())))?;
    let mut headers = Vec::new();
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(io)? == 0 {
            break;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    let reader: Box<dyn Read + Send> = if head_only || status == 204 || status == 304 {
        Box::new(io::empty())
    } else if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        Box::new(Chunked { inner: r, left: 0, done: false })
    } else if let Some(n) = get("content-length").and_then(|v| v.parse::<u64>().ok()) {
        Box::new(r.take(n))
    } else {
        Box::new(r)
    };
    Ok(Response { status, headers, reader })
}

/// A chunked body.
struct Chunked<R: BufRead> {
    inner: R,
    left: u64,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.left == 0 {
            let mut line = String::new();
            self.inner.read_line(&mut line)?;
            if line.trim().is_empty() {
                line.clear();
                self.inner.read_line(&mut line)?;
            }
            let size = u64::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let max = (buf.len() as u64).min(self.left) as usize;
        let n = self.inner.read(&mut buf[..max])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the answer was cut off"));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_backup_endpoint_parse() {
        assert_eq!(Endpoint::parse("https://s3.amazonaws.com").unwrap(), Endpoint { tls: true, host: "s3.amazonaws.com".into(), port: 443 });
        assert_eq!(Endpoint::parse("http://127.0.0.1:9000/").unwrap(), Endpoint { tls: false, host: "127.0.0.1".into(), port: 9000 });
        assert_eq!(Endpoint::parse("minio.lan:9000").unwrap().port, 9000);
        assert_eq!(Endpoint::parse("http://127.0.0.1:9000").unwrap().host_header("127.0.0.1"), "127.0.0.1:9000");
    }

    #[test]
    fn sql_backup_chunked_body() {
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut c = Chunked { inner: BufReader::new(&raw[..]), left: 0, done: false };
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        assert_eq!(s, "hello world");
    }
}
