//! The server's sockets as local ones (the Android app): a Unix socket or a TCP port of this device whose every
//! connection is carried to a socket of the server (`/ws/os/tunnel`). The desktop code connects to the local one as
//! it does on the desktop: the terminal daemon, docker.sock, a database, an SSH server the server reaches.
//!
//! Without a link (the desktop, the server) the address is the server's own and nothing is bridged.
use crate::os::posix::libc;
use super::link::{self, Socket};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Write};
use crate::os::posix::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn bridges() -> &'static Mutex<HashMap<String, String>> {
    static B: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    B.get_or_init(Default::default)
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The path to connect to for the server's Unix socket `path`.
pub fn unix(path: &Path) -> PathBuf {
    if link::get().is_none() {
        return path.to_path_buf();
    }
    let key = format!("unix:{}", path.display());
    if let Some(local) = bridges().lock().get(&key) {
        return PathBuf::from(local);
    }
    // (on this device: the app's own folder; XDG_RUNTIME_DIR is the server's in the Android app)
    let dir = std::env::var_os("NEXIMUS_LOCAL_ROOT").map(|r| PathBuf::from(r).join("run")).unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&dir);
    let mut h = super::Fnv::default();
    h.write(key.as_bytes());
    let local = dir.join(format!("bridge-{:x}.sock", h.finish()));
    let _ = std::fs::remove_file(&local);
    let Ok(listener) = crate::os::posix::net::UnixListener::bind(&local) else { return path.to_path_buf() };
    let remote = format!("/ws/os/tunnel?unix={}", enc(&path.to_string_lossy()));
    std::thread::Builder::new()
        .name("nx-bridge".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                let remote = remote.clone();
                std::thread::spawn(move || {
                    if let Some(ws) = link::get().and_then(|l| l.open(&remote).ok()) {
                        pump(conn, ws);
                    }
                });
            }
        })
        .ok();
    bridges().lock().insert(key, local.to_string_lossy().into_owned());
    local
}

/// The address to connect to for `host:port` as the server reaches it.
pub fn tcp(host: &str, port: u16) -> (String, u16) {
    if link::get().is_none() {
        return (host.to_string(), port);
    }
    let key = format!("tcp:{host}:{port}");
    if let Some(local) = bridges().lock().get(&key) {
        return ("127.0.0.1".into(), local.parse().unwrap_or(port));
    }
    let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", 0)) else { return (host.to_string(), port) };
    let local = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let remote = format!("/ws/os/tunnel?tcp={}", enc(&target));
    std::thread::Builder::new()
        .name("nx-bridge".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                let _ = conn.set_nodelay(true);
                let remote = remote.clone();
                std::thread::spawn(move || {
                    if let Some(ws) = link::get().and_then(|l| l.open(&remote).ok()) {
                        pump(conn, ws);
                    }
                });
            }
        })
        .ok();
    bridges().lock().insert(key, local.to_string());
    ("127.0.0.1".into(), local)
}

/// Carries bytes between a local connection and a tunnel until either side ends. One thread, asleep in poll(2)
/// between data.
pub fn pump<S: Read + Write + AsRawFd>(mut local: S, mut ws: Socket) {
    let ws_fd = ws.get_ref().raw_fd();
    let local_fd = local.as_raw_fd();
    #[cfg(unix)]
    unsafe {
        libc::fcntl(local_fd, libc::F_SETFL, libc::fcntl(local_fd, libc::F_GETFL) | libc::O_NONBLOCK);
    }
    // (Windows: the local side is a socket)
    #[cfg(windows)]
    unsafe {
        let mut on = 1u32;
        windows_sys::Win32::Networking::WinSock::ioctlsocket(local_fd as usize, windows_sys::Win32::Networking::WinSock::FIONBIO, &mut on);
    }
    let _ = ws.get_ref().set_nonblocking(true);
    let mut buf = vec![0u8; 64 * 1024];
    let mut want_write = false;
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let mut fds = [
            libc::pollfd { fd: local_fd, events: if pending.is_empty() { libc::POLLIN } else { libc::POLLOUT }, revents: 0 },
            libc::pollfd { fd: ws_fd, events: libc::POLLIN | if want_write { libc::POLLOUT } else { 0 }, revents: 0 },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            break;
        }
        // the local side → the tunnel
        if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 && pending.is_empty() {
            match local.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => match ws.send(tungstenite::Message::Binary(buf[..n].to_vec().into())) {
                    Ok(()) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => want_write = true,
                    Err(_) => break,
                },
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
        if want_write && fds[1].revents & libc::POLLOUT != 0 {
            match ws.flush() {
                Ok(()) => want_write = false,
                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
        // what the local side could not take yet
        if !pending.is_empty() && fds[0].revents & libc::POLLOUT != 0 {
            match local.write(&pending) {
                Ok(n) => {
                    pending.drain(..n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
            continue;
        }
        // the tunnel → the local side
        if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 && pending.is_empty() {
            let mut closed = false;
            loop {
                match ws.read() {
                    Ok(tungstenite::Message::Binary(b)) => {
                        let mut off = 0;
                        while off < b.len() {
                            match local.write(&b[off..]) {
                                Ok(n) => off += n,
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                    pending.extend_from_slice(&b[off..]);
                                    break;
                                }
                                Err(_) => {
                                    closed = true;
                                    break;
                                }
                            }
                        }
                        if !pending.is_empty() || closed {
                            break;
                        }
                    }
                    Ok(tungstenite::Message::Close(_)) => {
                        closed = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        closed = true;
                        break;
                    }
                }
            }
            if closed {
                break;
            }
        }
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}
