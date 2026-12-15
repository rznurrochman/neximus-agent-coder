//! The desktop app's server for paired phones (Settings > Phone, src/views/phone.rs): the same web server as
//! `neximus --serve`, started and stopped inside the desktop app, on the app's own data, so the Android app works
//! with this PC as it does with a server.
//!
//! It serves paired phones only: a request counts as logged in with a device token (`Authorization: Bearer nxd_…`)
//! and nothing else. No password login, no browser sessions; a phone pairs with the one-time code of the QR shown in
//! Settings > Phone. It listens on all addresses (the phone on the same Wi-Fi) or on 127.0.0.1 only (a Cloudflare
//! Tunnel hostname pointing to http://localhost:PORT), and the desktop says when a phone pairs, connects or opens a
//! terminal.
#[cfg(unix)]
use crate::os::posix::libc;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The default port of the desktop's server (`neximus --serve` uses 4777: both can run on one PC).
pub const DEFAULT_PORT: u16 = 4779;
/// A phone that was quiet this long "connects" again (and the desktop says so).
const QUIET: Duration = Duration::from_secs(10 * 60);
/// A terminal opened by the same phone again within this time is not told again.
const TERM_EVERY: Duration = Duration::from_secs(60);

struct Running {
    addr: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn running_slot() -> &'static Mutex<Option<Running>> {
    static R: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// When each device was last heard (connected) and last opened a terminal, in this run.
#[derive(Default)]
struct Seen {
    at: HashMap<String, Instant>,
    term: HashMap<String, Instant>,
}

fn seen() -> &'static Mutex<Seen> {
    static S: OnceLock<Mutex<Seen>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The address the server listens on, while it runs.
pub fn running() -> Option<SocketAddr> {
    running_slot().lock().as_ref().map(|r| r.addr)
}

/// Starts the server: on 0.0.0.0:`port` when `lan` (phones on the same network), else on 127.0.0.1:`port` (a tunnel
/// only). A server already running is stopped first. Err when the port cannot be used.
pub fn start(port: u16, lan: bool) -> Result<SocketAddr, String> {
    stop();
    let bind = if lan { "0.0.0.0" } else { "127.0.0.1" };
    let addr: SocketAddr = format!("{bind}:{port}").parse().map_err(|e| format!("{bind}:{port}: {e}"))?;
    let listener = std::net::TcpListener::bind(addr).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            format!("Port {port} is in use (by another program, or by `neximus --serve`): choose another port.")
        } else {
            format!("Cannot listen on {addr}: {e}")
        }
    })?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let thread = super::spawn(listener, addr, true, Some(rx))?;
    *running_slot().lock() = Some(Running { addr, stop: Some(tx), thread: Some(thread) });
    Ok(addr)
}

/// Stops the server (its connections close: the phones show "cannot reach the server" until it runs again).
pub fn stop() {
    let r = running_slot().lock().take();
    if let Some(mut r) = r {
        if let Some(tx) = r.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = r.thread.take() {
            let _ = t.join();
        }
    }
}

/// Tells the desktop (a system notification and a toast), from any thread.
fn tell(title: String, body: String) {
    crate::rt::post(move || {
        crate::tray::notify(&title, &body);
        crate::views::toast(&format!("{title}: {body}"));
        crate::views::phone::devices_changed();
    });
}

/// A phone paired with the desktop's server (devices.rs, after its device was made).
pub fn on_paired(name: &str, ip: &str, again: bool) {
    if again {
        tell("Phone paired again".into(), format!("{name} ({ip}) uses the new address of this PC."));
    } else {
        tell("Phone paired".into(), format!("{name} ({ip}) can now use Neximus on this PC."));
    }
}

/// Whether a path opens a terminal (a shell, an agent's terminal, SSH, a console…).
fn is_terminal(path: &str) -> bool {
    path.starts_with("/ws/")
        && (path.contains("term") || path.ends_with("/shell") || path.starts_with("/ws/ssh") || path.ends_with("/console") || path.starts_with("/ws/konsole") || path.starts_with("/ws/k8s/exec"))
}

/// Every request of a paired phone to the desktop's server (the guard): tells when it connects after a quiet time and when it opens a
/// terminal.
pub fn on_request(device: &str, ip: &str, path: &str) {
    let now = Instant::now();
    let (connected, terminal) = {
        let mut s = seen().lock();
        let connected = s.at.get(device).is_none_or(|t| now.duration_since(*t) >= QUIET);
        s.at.insert(device.to_string(), now);
        let terminal = is_terminal(path) && s.term.get(device).is_none_or(|t| now.duration_since(*t) >= TERM_EVERY);
        if terminal {
            s.term.insert(device.to_string(), now);
        }
        (connected, terminal)
    };
    if !connected && !terminal {
        return;
    }
    let name = super::devices::name_of(device).unwrap_or_else(|| "A phone".into());
    if connected {
        tell("Phone connected".into(), format!("{name} ({ip})"));
    }
    if terminal {
        tell("Phone opened a terminal".into(), format!("{name} ({ip})"));
    }
}

/// The addresses of this PC on its networks (IPv4, not loopback), for the QR: the default route's first.
pub fn lan_addresses() -> Vec<String> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut out: Vec<String> = crate::views::access::core::lan_ip().into_iter().collect();
    // (Windows has no getifaddrs: the default route's address only, for now)
    #[cfg(unix)]
    unsafe {
        let mut ifs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifs) == 0 {
            let mut p = ifs;
            while !p.is_null() {
                let a = (*p).ifa_addr;
                let up = (*p).ifa_flags & libc::IFF_UP as u32 != 0;
                if up && !a.is_null() && (*a).sa_family as i32 == libc::AF_INET {
                    let sin = &*(a as *const libc::sockaddr_in);
                    let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let name = std::ffi::CStr::from_ptr((*p).ifa_name).to_string_lossy().to_string();
                    // (the bridges of Docker, libvirt and Podman are not where a phone is)
                    let virt = ["docker", "br-", "virbr", "veth", "podman", "cni", "lxc", "vmnet"].iter().any(|v| name.starts_with(v));
                    if !ip.is_loopback() && !ip.is_link_local() && !virt && !out.contains(&ip.to_string()) {
                        out.push(ip.to_string());
                    }
                }
                p = (*p).ifa_next;
            }
            libc::freeifaddrs(ifs);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_paths() {
        for p in ["/ws/term", "/ws/dev/term", "/ws/shell", "/ws/ssh", "/ws/vms/console", "/ws/avd/shell", "/ws/konsole", "/ws/tools/term"] {
            assert!(is_terminal(p), "{p}");
        }
        for p in ["/ws/events", "/ws/notify", "/api/terminal-settings", "/ws/avd/logcat", "/ws/deps"] {
            assert!(!is_terminal(p), "{p}");
        }
    }

    #[test]
    fn starts_and_stops_on_a_port() {
        // (one desktop server per process: the tests that start it take turns)
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let port = crate::views::access::core::free_port().unwrap();
        let addr = start(port, false).unwrap();
        assert_eq!(running(), Some(addr));
        assert!(std::net::TcpStream::connect(addr).is_ok());
        stop();
        assert_eq!(running(), None);
        // the port is free again
        assert!(std::net::TcpListener::bind(addr).is_ok());
    }

    /// One raw HTTP/1.1 request (blocking): the status and the body.
    fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", body.len());
        for (k, v) in headers {
            req += &format!("{k}: {v}\r\n");
        }
        req += "\r\n";
        req += body;
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        let status = out.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, out.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
    }

    #[test]
    fn a_phone_pairs_with_a_code_and_uses_its_token() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-desktop-pair-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let port = crate::views::access::core::free_port().unwrap();
        let addr = start(port, false).unwrap();
        let origin = format!("http://127.0.0.1:{port}");
        let (code, uri, _) = crate::server::devices::new_pair_code(&origin).unwrap();
        assert!(uri.starts_with("neximus://pair?u=http%3A%2F%2F127.0.0.1%3A") && uri.ends_with(&code));
        // no token: nothing but the pairing
        assert_eq!(send(addr, "GET", "/api/devices", &[], "").0, 401);
        let (st, body) = send(addr, "POST", "/api/devices/pair", &[("Origin", "http://tauri.localhost")], &format!(r#"{{"code":"{code}","name":"Pixel 9"}}"#));
        assert_eq!(st, 200, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let token = v["token"].as_str().unwrap().to_string();
        // the code works once
        assert_eq!(send(addr, "POST", "/api/devices/pair", &[], &format!(r#"{{"code":"{code}","name":"Other"}}"#)).0, 401);
        // the token is a login: the devices list, with this phone as the current one
        let bearer = format!("Bearer {token}");
        let (st, body) = send(addr, "GET", "/api/devices", &[("Authorization", bearer.as_str())], "");
        assert_eq!(st, 200);
        let list: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(list.as_array().unwrap().iter().any(|d| d["name"] == "Pixel 9" && d["current"] == true));
        // the same phone scans a new QR (another address): its device stays, with a new token
        let id = v["device"]["id"].as_str().unwrap().to_string();
        let (code2, _, _) = crate::server::devices::new_pair_code(&origin).unwrap();
        let replaces = crate::server::devices::token_hash(&token);
        let (st, body) = send(addr, "POST", "/api/devices/pair", &[], &format!(r#"{{"code":"{code2}","name":"Pixel 9","replaces":"{replaces}"}}"#));
        assert_eq!(st, 200, "{body}");
        let v2: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((v2["device"]["id"].as_str(), v2["renewed"].as_bool()), (Some(id.as_str()), Some(true)));
        assert_eq!(send(addr, "GET", "/api/devices", &[("Authorization", bearer.as_str())], "").0, 401);
        let bearer = format!("Bearer {}", v2["token"].as_str().unwrap());
        let (st, body) = send(addr, "GET", "/api/devices", &[("Authorization", bearer.as_str())], "");
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&body).unwrap().as_array().unwrap().len(), 1);
        // revoked from the desktop: refused at once
        assert!(crate::server::devices::revoke_device(&id));
        assert_eq!(send(addr, "GET", "/api/devices", &[("Authorization", bearer.as_str())], "").0, 401);
        stop();
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
