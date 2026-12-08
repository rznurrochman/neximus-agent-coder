//! Connections to the servers: TCP, optionally TLS (native-tls: the CA file, a client certificate and its key,
//! or no checks at all), optionally through an SSH tunnel of a saved server (the SQL menu's tunnels, one local port
//! per host:port asked for, opened on first use). TLS checks the real host name even through a tunnel.
use super::{io, Error, Res};
use crate::views::sql::sqlcore::tunnel::{self, SshServer, Tunnel};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TlsOpts {
    pub on: bool,
    /// accept any certificate and host name
    pub insecure: bool,
    /// PEM files ("" for none): the authority to trust, a client certificate and its key (may be the same file)
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
}

pub enum Stream {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
    pub fn set_timeout(&self, t: Option<Duration>) {
        let _ = self.tcp().set_read_timeout(t);
        let _ = self.tcp().set_write_timeout(t);
    }
    pub fn shutdown(&self) {
        let _ = self.tcp().shutdown(std::net::Shutdown::Both);
    }
}

impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(b),
            Stream::Tls(s) => s.read(b),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(b),
            Stream::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn read_file(path: &str, what: &str) -> Res<Vec<u8>> {
    let p = expand_home(path);
    crate::os::fs::read(&p).map_err(|e| super::bad(format!("Cannot read the {what} {p}: {e}")))
}

/// ~/x as the home folder's x.
pub fn expand_home(p: &str) -> String {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", crate::store::home().display()),
        _ => p.to_string(),
    }
}

/// The private key of a PEM file as PKCS#8 (what native-tls takes), whatever form the file has.
fn pkcs8_key(pem: &[u8]) -> Res<Vec<u8>> {
    let key = openssl::pkey::PKey::private_key_from_pem(pem).map_err(|e| super::bad(format!("The client key cannot be read: {e}")))?;
    key.private_key_to_pem_pkcs8().map_err(|e| super::bad(format!("The client key cannot be read: {e}")))
}

pub fn tls_connector(o: &TlsOpts) -> Res<native_tls::TlsConnector> {
    let mut b = native_tls::TlsConnector::builder();
    if o.insecure {
        b.danger_accept_invalid_certs(true);
        b.danger_accept_invalid_hostnames(true);
    }
    if !o.ca_file.trim().is_empty() {
        let pem = read_file(o.ca_file.trim(), "CA certificate")?;
        let mut any = false;
        for block in pem_blocks(&pem, "CERTIFICATE") {
            let c = native_tls::Certificate::from_pem(&block).map_err(|e| super::bad(format!("The CA certificate cannot be read: {e}")))?;
            b.add_root_certificate(c);
            any = true;
        }
        if !any {
            return Err(super::bad(format!("{} holds no PEM certificate.", o.ca_file.trim())));
        }
    }
    let cert_file = o.cert_file.trim();
    if !cert_file.is_empty() {
        let cert = read_file(cert_file, "client certificate")?;
        let key_file = if o.key_file.trim().is_empty() { cert_file } else { o.key_file.trim() };
        let key = pkcs8_key(&read_file(key_file, "client key")?)?;
        let chain: Vec<u8> = pem_blocks(&cert, "CERTIFICATE").concat();
        let id = native_tls::Identity::from_pkcs8(&chain, &key).map_err(|e| super::bad(format!("The client certificate cannot be used: {e}")))?;
        b.identity(id);
    }
    b.build().map_err(|e| super::bad(format!("TLS: {e}")))
}

/// The PEM blocks of one kind in a file (each with its BEGIN / END lines).
pub fn pem_blocks(pem: &[u8], kind: &str) -> Vec<Vec<u8>> {
    let text = String::from_utf8_lossy(pem);
    let begin = format!("-----BEGIN {kind}-----");
    let end = format!("-----END {kind}-----");
    let mut out = Vec::new();
    let mut rest: &str = &text;
    while let Some(a) = rest.find(&begin) {
        let Some(b) = rest[a..].find(&end) else { break };
        out.push(format!("{}\n", &rest[a..a + b + end.len()]).into_bytes());
        rest = &rest[a + b + end.len()..];
    }
    out
}

/// Opens connections, through a tunnel when the connection has one.
pub struct Dialer {
    server: Option<SshServer>,
    trust: Vec<String>,
    tunnels: Mutex<Vec<(String, u16, Tunnel)>>,
    /// host keys the user trusted on the way: (SSH server id, fingerprint)
    pub trusted: Mutex<Vec<(String, String)>>,
    pub timeout: Duration,
}

impl Dialer {
    pub fn new(server: Option<SshServer>, trust: Vec<String>) -> Dialer {
        Dialer { server, trust, tunnels: Mutex::new(Vec::new()), trusted: Mutex::new(Vec::new()), timeout: Duration::from_secs(10) }
    }

    #[cfg(test)]
    pub fn direct() -> Dialer {
        Dialer::new(None, Vec::new())
    }

    /// "through <server>" when tunnelled.
    pub fn via(&self) -> Option<String> {
        self.server.as_ref().map(|s| s.label())
    }

    /// A TCP connection to host:port (as the SSH server sees it, with a tunnel).
    pub fn tcp(&self, host: &str, port: u16) -> Res<TcpStream> {
        let Some(server) = &self.server else { return connect_tcp(host, port, self.timeout) };
        let local = {
            let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            tunnels.retain(|(_, _, t)| !t.is_closed());
            match tunnels.iter().find(|(h, p, _)| h == host && *p == port) {
                Some((_, _, t)) => t.port,
                None => {
                    let (t, trusted) = tunnel::open_hops(server, host, port, &self.trust, None)?;
                    self.trusted.lock().unwrap_or_else(|e| e.into_inner()).extend(trusted);
                    let p = t.port;
                    tunnels.push((host.to_string(), port, t));
                    p
                }
            }
        };
        connect_tcp("127.0.0.1", local, self.timeout).map_err(|e| io(format!("{} [SSH tunnel through {}]", e.message, server.label())))
    }

    /// A connection with TLS when asked for (the certificate is checked against `host`).
    pub fn connect(&self, host: &str, port: u16, tls: &TlsOpts) -> Res<Stream> {
        let tcp = self.tcp(host, port)?;
        let _ = tcp.set_nodelay(true);
        if !tls.on {
            return Ok(Stream::Plain(tcp));
        }
        let c = tls_connector(tls)?;
        let _ = tcp.set_read_timeout(Some(self.timeout));
        let domain = host.trim_start_matches('[').trim_end_matches(']');
        match c.connect(domain, tcp) {
            Ok(s) => Ok(Stream::Tls(Box::new(s))),
            Err(native_tls::HandshakeError::Failure(e)) => Err(io(format!("TLS with {host}:{port} failed: {e}"))),
            Err(native_tls::HandshakeError::WouldBlock(_)) => Err(io(format!("TLS with {host}:{port} did not finish in time"))),
        }
    }

    pub fn close(&self) {
        let mut t = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
        for (_, _, tun) in t.iter() {
            tun.close();
        }
        t.clear();
    }
}

impl Drop for Dialer {
    fn drop(&mut self) {
        self.close();
    }
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Res<TcpStream> {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<_> = (h, port).to_socket_addrs().map_err(|e| io(format!("Cannot resolve {host}: {e}")))?.collect();
    if addrs.is_empty() {
        return Err(io(format!("Cannot resolve {host}")));
    }
    let mut last: Option<std::io::Error> = None;
    for a in addrs {
        match crate::os::net::connect_timeout(&a, timeout) {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    let e = last.map(|e| e.to_string()).unwrap_or_default();
    Err(io(format!("Cannot connect to {host}:{port}: {e}")))
}

/// What an I/O error on an open connection says.
pub fn io_err(e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => io("The server did not answer in time."),
        std::io::ErrorKind::UnexpectedEof => io("The server closed the connection."),
        _ => io(format!("Connection lost: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pem_splitting() {
        let pem = b"junk\n-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n-----BEGIN PRIVATE KEY-----\nKKK\n-----END PRIVATE KEY-----\n-----BEGIN CERTIFICATE-----\nBBB\n-----END CERTIFICATE-----\n";
        let c = pem_blocks(pem, "CERTIFICATE");
        assert_eq!(c.len(), 2);
        assert!(String::from_utf8_lossy(&c[1]).contains("BBB"));
        assert_eq!(pem_blocks(pem, "PRIVATE KEY").len(), 1);
    }

    #[test]
    fn missing_files_are_explained() {
        let e = tls_connector(&TlsOpts { on: true, ca_file: "/nonexistent/ca.pem".into(), ..Default::default() }).err().unwrap();
        assert!(e.message.contains("CA certificate"), "{}", e.message);
    }

    #[test]
    fn refused_connection() {
        // a port nobody listens on (bound then closed)
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let e = Dialer::direct().tcp("127.0.0.1", port).err().unwrap();
        assert!(e.message.contains("Cannot connect"), "{}", e.message);
    }
}
