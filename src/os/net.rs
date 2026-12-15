//! Connections, for the shared code: in the Android app a socket of the machine (a Unix socket of the server, or a
//! host:port as the server reaches it) is reached through `bridge`; on the desktop these are std's calls.
use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use crate::os::posix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// UnixStream::connect to a socket of the machine.
pub fn unix_connect<P: AsRef<Path>>(path: P) -> io::Result<UnixStream> {
    UnixStream::connect(super::bridge::unix(path.as_ref()))
}

/// TcpStream::connect_timeout to an address as the machine reaches it.
pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    if super::link::get().is_none() {
        return TcpStream::connect_timeout(addr, timeout);
    }
    let (h, p) = super::bridge::tcp(&addr.ip().to_string(), addr.port());
    let local: SocketAddr = format!("{h}:{p}").parse().map_err(|_| io::Error::other("bridge"))?;
    TcpStream::connect_timeout(&local, timeout)
}

/// TcpStream::connect to host:port as the machine reaches it (the name is resolved by the machine).
pub fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    if super::link::get().is_none() {
        return TcpStream::connect((host, port));
    }
    let (h, p) = super::bridge::tcp(host, port);
    TcpStream::connect((h.as_str(), p))
}

/// The host:port a driver (Postgres, MySQL, SQL Server...) should connect to for `host:port` of the machine.
pub fn endpoint(host: &str, port: u16) -> (String, u16) {
    super::bridge::tcp(host, port)
}

/// Resolves on the desktop; in the Android app the machine resolves (a name of its network), so the address is kept
/// as a name for `connect`.
pub fn first_addr(host: &str, port: u16) -> io::Result<SocketAddr> {
    (host, port).to_socket_addrs()?.next().ok_or_else(|| io::Error::other(format!("{host}: no address")))
}
