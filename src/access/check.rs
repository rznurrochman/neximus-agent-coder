//! The connection check of a target PC, run from here after the user ran the setup script: the tunnel's status
//! (Cloudflare API) or the VPN client's (the server's status file over SSH), the DNS names, the port through the
//! chosen route, an SSH login, the VNC handshake, the RDP port. Each step is ✓ / ✗ with a hint.
use super::{cf, routes};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub label: String,
    pub ok: bool,
    pub detail: String,
    /// what to do when it failed
    pub hint: String,
}

impl Step {
    fn ok(label: &str, detail: impl Into<String>) -> Step {
        Step { label: label.into(), ok: true, detail: detail.into(), hint: String::new() }
    }
    fn bad(label: &str, detail: impl Into<String>, hint: &str) -> Step {
        Step { label: label.into(), ok: false, detail: detail.into(), hint: hint.into() }
    }
}

/// A service to try.
#[derive(Clone, Debug)]
pub struct Service {
    pub kind: cf::Kind,
    /// the Cloudflare hostname (route "cloudflared") or "" for a direct address
    pub hostname: String,
    pub port: u16,
}

/// What the check needs, gathered on the UI thread.
#[derive(Default)]
pub struct Plan {
    pub name: String,
    /// direct host (LAN name / IP, or the VPN address)
    pub host: String,
    /// the services reached through Cloudflare (by hostname) …
    pub via_cloudflare: bool,
    pub services: Vec<Service>,
    /// a Cloudflare API transport + account + tunnel id
    pub tunnel: Option<(Box<dyn cf::Transport>, String, String)>,
    /// (the VPS saved server, its password, the CN of the PC)
    pub vpn: Option<(serde_json::Value, String, String)>,
    /// an SSH login to try: (user, password, key file)
    pub ssh_login: Option<(String, String, String)>,
}

pub fn ssh_banner_ok(b: &[u8]) -> bool {
    b.starts_with(b"SSH-")
}

pub fn rfb_banner_ok(b: &[u8]) -> bool {
    b.len() >= 12 && b.starts_with(b"RFB ") && b[11] == b'\n'
}

/// An X.224 Connection Request with an RDP negotiation request (TLS | CredSSP).
pub fn rdp_request() -> Vec<u8> {
    vec![0x03, 0x00, 0x00, 0x13, 0x0e, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x03, 0x00, 0x00, 0x00]
}

/// A TPKT answer with an X.224 Connection Confirm.
pub fn rdp_response_ok(b: &[u8]) -> bool {
    b.len() >= 7 && b[0] == 0x03 && b[1] == 0x00 && (b[5] & 0xf0) == 0xd0
}

fn read_some(s: &mut TcpStream, n: usize) -> Vec<u8> {
    s.set_read_timeout(Some(Duration::from_secs(6))).ok();
    let mut buf = vec![0u8; n];
    let mut got = 0;
    while got < n {
        match s.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => got += k,
        }
    }
    buf.truncate(got);
    buf
}

/// Connects to host:port and checks the protocol greeting of `kind`.
pub fn probe(kind: cf::Kind, host: &str, port: u16) -> Result<String, String> {
    let addr = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.next().ok_or("no address")?;
    let mut s = crate::os::net::connect_timeout(&addr, Duration::from_secs(6)).map_err(|e| format!("{host}:{port}: {e}"))?;
    match kind {
        cf::Kind::Ssh => {
            let b = read_some(&mut s, 64);
            if ssh_banner_ok(&b) {
                Ok(String::from_utf8_lossy(&b).lines().next().unwrap_or("").to_string())
            } else {
                Err("the port answers, but not with SSH".into())
            }
        }
        cf::Kind::Vnc => {
            let b = read_some(&mut s, 12);
            if rfb_banner_ok(&b) {
                Ok(String::from_utf8_lossy(&b).trim().to_string())
            } else {
                Err("the port answers, but not with VNC (RFB)".into())
            }
        }
        cf::Kind::Rdp => {
            s.write_all(&rdp_request()).map_err(|e| e.to_string())?;
            let b = read_some(&mut s, 19);
            if rdp_response_ok(&b) {
                Ok("X.224 connection confirmed".into())
            } else {
                Err("the port answers, but not with RDP".into())
            }
        }
        _ => Ok("the port is open".into()),
    }
}

fn resolves(name: &str) -> Result<String, String> {
    let addrs: Vec<String> = (name, 443).to_socket_addrs().map_err(|e| e.to_string())?.map(|a| a.ip().to_string()).collect();
    if addrs.is_empty() { Err("no address".into()) } else { Ok(addrs.into_iter().take(2).collect::<Vec<_>>().join(", ")) }
}

/// Runs every step; `report` gets each one as it ends.
pub fn run(plan: Plan, report: &dyn Fn(Step)) {
    if let Some((t, account, id)) = &plan.tunnel {
        let api = cf::Api { t: t.as_ref() };
        match api.tunnel(account, id) {
            Ok(info) if info.connections > 0 => report(Step::ok("Tunnel connected", format!("{} · {} connection(s) · {}", info.status, info.connections, info.colos.join(", ")))),
            Ok(info) => report(Step::bad("Tunnel connected", format!("status: {}", if info.status.is_empty() { "inactive" } else { &info.status }), "The tunnel has no connection: on the target PC check that the cloudflared service runs (Linux: systemctl status cloudflared; Windows: Get-Service cloudflared; macOS: sudo launchctl list | grep cloudflared) and that the token in the script is the current one (Rotate token makes the old one invalid).")),
            Err(e) => report(Step::bad("Tunnel connected", e, "Check the API token in Cloudflare Tunnel › API token.")),
        }
    }
    if let Some((server, password, cn)) = &plan.vpn {
        let r = (|| -> Result<Vec<super::ovpn::Connected>, String> {
            let login = crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None };
            let conn = crate::remote::ssh::connect(server, &login).map_err(|e| e.to_string())?;
            let out = conn.exec(&format!("cat {} 2>/dev/null || sudo -n cat {}", super::ovpn::STATUS_FILE, super::ovpn::STATUS_FILE), Duration::from_secs(15))?;
            Ok(super::ovpn::parse_status(&out.stdout))
        })();
        match r {
            Ok(list) => match list.iter().find(|c| c.cn == *cn) {
                Some(c) => report(Step::ok("VPN client connected", format!("{} · {} since {}", c.virt, c.real, c.since))),
                None => report(Step::bad("VPN client connected", format!("{} other client(s) connected", list.len()), "The PC is not connected to the VPN: check the OpenVPN client service on it (Linux: systemctl status openvpn-client@neximus; Windows: the OpenVPN service; macOS: Tunnelblick) and that its .ovpn is the latest (re-issued clients get a new one).")),
            },
            Err(e) => report(Step::bad("VPN client connected", e, "Neximus reads the status file of the VPN server over SSH: check that the server is reachable in the SSH menu.")),
        }
    }
    if plan.via_cloudflare {
        for s in &plan.services {
            match resolves(&s.hostname) {
                Ok(a) => report(Step::ok(&format!("DNS {}", s.hostname), a)),
                Err(e) => report(Step::bad(&format!("DNS {}", s.hostname), e, "The CNAME record is missing or not yet visible: check it in the Cloudflare dashboard (DNS) or wait a minute.")),
            }
        }
    } else if !plan.host.is_empty() {
        match (plan.host.as_str(), 22).to_socket_addrs() {
            Ok(_) => report(Step::ok(&format!("Address {}", plan.host), "resolves")),
            Err(e) => report(Step::bad(&format!("Address {}", plan.host), e.to_string(), "Use the PC's IP address, or check its name on the LAN.")),
        }
    }
    for s in &plan.services {
        let label = format!("{} reachable", s.kind.label());
        let opened = if plan.via_cloudflare {
            routes::open(&routes::Route::Cloudflared { hostname: s.hostname.clone() }, s.kind, "", 0, None)
        } else {
            routes::open(&routes::Route::Direct, s.kind, &plan.host, s.port, None)
        };
        let opened = match opened {
            Ok(o) => o,
            Err(e) => {
                report(Step::bad(&label, e, "cloudflared could not reach the hostname: is the tunnel connected and the hostname in its ingress rules?"));
                continue;
            }
        };
        let hint = match s.kind {
            cf::Kind::Ssh => "Start the SSH server on the PC (Linux: systemctl enable --now sshd or ssh; Windows: Start-Service sshd; macOS: Remote Login in System Settings › General › Sharing).",
            cf::Kind::Vnc => "Start the VNC server on the PC (the script made a service: x11vnc / wayvnc / TigerVNC; Windows: TightVNC; macOS: Screen Sharing), and check it listens on the port of the rule.",
            cf::Kind::Rdp => "Turn on Remote Desktop on the PC (Windows Pro: Settings › System › Remote Desktop; KDE: KRDP; GNOME: Remote Desktop), and allow it in the firewall when going over the LAN.",
            _ => "Check that the program listens on that port on the PC.",
        };
        match probe(s.kind, &opened.host, opened.port) {
            Ok(d) => report(Step::ok(&label, format!("{d} ({})", opened.label))),
            Err(e) => report(Step::bad(&label, e, hint)),
        }
        if s.kind == cf::Kind::Ssh {
            if let Some((user, password, key)) = &plan.ssh_login {
                let server = serde_json::json!({ "id": "", "host": opened.host, "port": opened.port, "username": user, "identityFile": key, "protocol": "ssh" });
                let login = crate::remote::ssh::Login { password: password.clone(), trust: None, key_only: None };
                match crate::remote::ssh::connect(&server, &login) {
                    Ok(_) => report(Step::ok("SSH login", format!("logged in as {user}"))),
                    Err(crate::remote::ssh::ConnectError::HostKey(k)) => report(Step::ok("SSH login", format!("the server answers; its host key ({}) is confirmed at the first connection in the SSH menu", k.fingerprint))),
                    Err(e) => report(Step::bad("SSH login", e.to_string(), "Check the user name and the password or key (the SSH menu can also test it), and that the account may log in over SSH.")),
                }
            }
        }
    }
}
