//! How a VNC / RDP / SSH connection reaches its target:
//! - "direct": the host and port as they are (LAN, or an OpenVPN address: "vpn" is the same with the VPN IP)
//! - "ssh": an SSH tunnel through a saved server (a local port, a direct-tcpip channel per connection)
//! - "cloudflared": `cloudflared access tcp|rdp --hostname H --url localhost:<free port>`, started and stopped here
//!
//! `open` returns where to connect (127.0.0.1:<port> for the tunnels) and a guard that closes the tunnel when
//! dropped.
use super::{cf, s};
use serde_json::Value;
use std::net::TcpStream;
use crate::os::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Direct,
    Vpn,
    Ssh { server_id: String },
    Cloudflared { hostname: String },
}

impl Route {
    pub fn from_json(v: &Value) -> Route {
        match s(v, "type") {
            "ssh" => Route::Ssh { server_id: s(v, "serverId").to_string() },
            "cloudflared" => Route::Cloudflared { hostname: s(v, "hostname").to_string() },
            "vpn" => Route::Vpn,
            _ => Route::Direct,
        }
    }
    pub fn to_json(&self) -> Value {
        match self {
            Route::Direct => serde_json::json!({ "type": "direct" }),
            Route::Vpn => serde_json::json!({ "type": "vpn" }),
            Route::Ssh { server_id } => serde_json::json!({ "type": "ssh", "serverId": server_id }),
            Route::Cloudflared { hostname } => serde_json::json!({ "type": "cloudflared", "hostname": hostname }),
        }
    }
    pub fn label(&self) -> String {
        match self {
            Route::Direct => "direct / LAN".into(),
            Route::Vpn => "OpenVPN".into(),
            Route::Ssh { .. } => "SSH tunnel".into(),
            Route::Cloudflared { hostname } => format!("Cloudflare ({hostname})"),
        }
    }
}

pub enum Guard {
    None,
    Ssh(crate::views::sql::sqlcore::tunnel::Tunnel),
    Process(Child),
}

impl Drop for Guard {
    fn drop(&mut self) {
        match self {
            Guard::Ssh(t) => t.close(),
            Guard::Process(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
            Guard::None => {}
        }
    }
}

pub struct Opened {
    pub host: String,
    pub port: u16,
    pub guard: Guard,
    pub label: String,
}

/// Waits until something listens on 127.0.0.1:`port` (cloudflared takes a moment).
pub fn wait_listen(port: u16, timeout: Duration, child: &mut Child) -> Result<(), String> {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok() {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                use std::io::Read;
                let _ = e.read_to_string(&mut err);
            }
            let last: Vec<&str> = err.lines().rev().take(3).collect();
            return Err(format!("cloudflared stopped ({status}): {}", last.into_iter().rev().collect::<Vec<_>>().join(" ")));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err("cloudflared did not open its local port in time.".into())
}

/// Starts `cloudflared access` for a hostname on a free local port.
pub fn cloudflared(kind: cf::Kind, hostname: &str) -> Result<(u16, Child), String> {
    let exe = super::which("cloudflared").ok_or("cloudflared is not installed on this machine (Help › Dependencies).")?;
    let port = super::free_port().ok_or("No free local port.")?;
    let mut child = Command::new(exe).args(cf::access_args(kind, hostname, port)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("cloudflared: {e}"))?;
    wait_listen(port, Duration::from_secs(15), &mut child)?;
    Ok((port, child))
}

/// Opens the route to `host:port` (blocks: call it on a thread). `server` is the saved SSH server for an SSH tunnel
/// (with its password decrypted).
pub fn open(route: &Route, kind: cf::Kind, host: &str, port: u16, server: Option<(Value, String)>) -> Result<Opened, String> {
    match route {
        Route::Direct | Route::Vpn => Ok(Opened { host: host.to_string(), port, guard: Guard::None, label: route.label() }),
        Route::Cloudflared { hostname } => {
            let (p, child) = cloudflared(kind, hostname)?;
            Ok(Opened { host: "127.0.0.1".into(), port: p, guard: Guard::Process(child), label: route.label() })
        }
        Route::Ssh { .. } => {
            let (v, password) = server.ok_or("The SSH server of this connection no longer exists.")?;
            let srv = crate::views::sql::sqlcore::tunnel::SshServer::from_json(&v, password);
            let target = if host.is_empty() { "127.0.0.1" } else { host };
            match crate::views::sql::sqlcore::tunnel::open(&srv, target, port, None) {
                Ok((t, _)) => {
                    let p = t.port;
                    Ok(Opened { host: "127.0.0.1".into(), port: p, guard: Guard::Ssh(t), label: format!("SSH tunnel through {}", s(&v, "name")) })
                }
                Err(e) if e.host_key.is_some() => Err(format!("{}: the host key of this server is not trusted yet. Open it once in the SSH menu (or Test it there) to trust it.", s(&v, "name"))),
                Err(e) => Err(e.message),
            }
        }
    }
}
