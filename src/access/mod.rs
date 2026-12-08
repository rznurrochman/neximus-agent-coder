//! The logic of the Remote Access menu (src/views/access.rs draws it): reaching a PC that has no public IP and
//! connecting to it.
//!
//! - `cf`: Cloudflare Tunnel: the API (tunnels, ingress, DNS, Access apps, WARP routes) and the files of a tunnel made
//!   by hand (config.yml + `cloudflared tunnel login/create/route/run`)
//! - `https`: a tiny HTTPS client (native-tls) for the Cloudflare API
//! - `pki`: the OpenVPN PKI made with the openssl crate: CA, server and client certificates, tls-crypt key, CRL
//! - `ovpn`: OpenVPN server and client configs, the deploy over SSH (steps and an install script), the status file
//! - `target`: the per-PC wizard: one setup script (Linux / Windows / macOS / Docker) and a numbered tutorial
//! - `zip`, `png`, `qr`: a ZIP writer (+ an `openssl enc` compatible passphrase), a PNG writer, QR codes
//! - `share`: a one-time download link (a tiny HTTP server, on the LAN or through a Cloudflare quick tunnel)
//! - `routes`: how a connection gets to its target: direct, an SSH tunnel, `cloudflared access`, an OpenVPN IP
//! - `rdp`, `nm`: FreeRDP and NetworkManager command lines (passwords never in argv)
//! - `check`: the connection check of a PC (tunnel, VPN, DNS, port, SSH, VNC, RDP)
//! - `vnc`: the only file that uses the VNC client of the Virtual machines menu (src/vms)
//!
//! Everything that touches the network, a process or a disk blocks: call it on a thread.
#![allow(dead_code)]
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod cf;
pub mod check;
pub mod https;
pub mod nm;
pub mod ovpn;
pub mod pki;
pub mod png;
pub mod qr;
pub mod rdp;
pub mod routes;
pub mod share;
pub mod target;
pub mod vnc;
pub mod zip;
#[cfg(test)]
mod tests;

use serde_json::Value;

/// Store collections of the menu.
pub const PCS: &str = "access_pcs";
pub const TUNNELS: &str = "access_tunnels";
pub const CONNS: &str = "access_conns";
pub const VPNS: &str = "access_vpn";
/// The setting that keeps the Cloudflare API token (encrypted with crate::secrets) and the account / zone picked.
pub const CF_TOKEN: &str = "accessCfToken";
pub const CF_ACCOUNT: &str = "accessCfAccount";
pub const CF_ZONE: &str = "accessCfZone";

pub fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn b(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn n(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(x)) => x.as_i64().unwrap_or(0),
        Some(Value::String(t)) => t.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Random bytes from the kernel.
pub fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if openssl::rand::rand_bytes(&mut b).is_err() {
        if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
            use std::io::Read;
            let _ = f.read_exact(&mut b);
        }
    }
    b
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}

/// A random token of letters and digits (URL safe).
pub fn token(len: usize) -> String {
    const A: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    random(len).iter().map(|x| A[*x as usize % A.len()] as char).collect()
}

pub fn uuid() -> String {
    crate::agents::uuid()
}

pub fn iso_now() -> String {
    crate::agents::chrono_now()
}

/// A DNS label made of a name: lower case letters, digits and dashes ("Office PC #2" → "office-pc-2").
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    let out: String = out.chars().take(40).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "pc".into() } else { out }
}

/// A host name or a DNS name: letters, digits, dots and dashes.
pub fn valid_hostname(h: &str) -> bool {
    !h.is_empty() && h.len() <= 253 && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// An IPv4 network "a.b.c.d/n" → (address, prefix).
pub fn parse_cidr(text: &str) -> Option<([u8; 4], u8)> {
    let (ip, prefix) = text.trim().split_once('/')?;
    let ip: std::net::Ipv4Addr = ip.trim().parse().ok()?;
    let prefix: u8 = prefix.trim().parse().ok()?;
    (prefix <= 32).then_some((ip.octets(), prefix))
}

/// "255.255.255.0" of a prefix length.
pub fn netmask(prefix: u8) -> String {
    let m: u32 = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) };
    std::net::Ipv4Addr::from(m).to_string()
}

/// The network address of a CIDR (host bits cleared): "192.168.1.7/24" → "192.168.1.0".
pub fn network_of(cidr: &str) -> Option<String> {
    let (ip, p) = parse_cidr(cidr)?;
    let m: u32 = if p == 0 { 0 } else { u32::MAX << (32 - p as u32) };
    Some(std::net::Ipv4Addr::from(u32::from_be_bytes(ip) & m).to_string())
}

/// A CIDR normalised to its network: "192.168.1.7/24" → "192.168.1.0/24".
pub fn norm_cidr(cidr: &str) -> Option<String> {
    let (_, p) = parse_cidr(cidr)?;
    Some(format!("{}/{p}", network_of(cidr)?))
}

/// The list of networks typed in a field ("192.168.1.0/24, 10.0.0.0/16").
pub fn cidr_list(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|p| !p.is_empty()) {
        match norm_cidr(part) {
            Some(c) => {
                if !out.contains(&c) {
                    out.push(c)
                }
            }
            None => return Err(format!("\"{part}\" is not a network such as 192.168.1.0/24.")),
        }
    }
    Ok(out)
}

/// The list of ports typed in a field ("3000, 8080").
pub fn port_list(text: &str) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|p| !p.is_empty()) {
        match part.parse::<u16>() {
            Ok(p) if p > 0 => {
                if !out.contains(&p) {
                    out.push(p)
                }
            }
            _ => return Err(format!("\"{part}\" is not a port (1-65535).")),
        }
    }
    Ok(out)
}

/// A program on PATH.
pub fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let candidates: Vec<std::path::PathBuf> = std::env::split_paths(&path).map(|d| d.join(program)).collect();
    crate::os::first_file(&candidates, true).map(|p| p.to_string_lossy().into_owned())
}

/// The first line a program prints for `args` (its version), or None when it is missing.
pub fn version_of(program: &str, args: &[&str]) -> Option<String> {
    let exe = which(program)?;
    let out = crate::os::process::Command::new(exe).args(args).stdin(crate::os::process::Stdio::null()).output().ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Some(text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string())
}

/// A free TCP port on 127.0.0.1.
pub fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").ok().and_then(|l| l.local_addr().ok()).map(|a| a.port())
}

/// The IPv4 address of this machine on its LAN (the source address of the default route; no packet is sent).
pub fn lan_ip() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then(|| ip.to_string())
}

/// Shell quoting for a POSIX shell (single quotes).
pub fn sq(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Quoting for a PowerShell single-quoted string.
pub fn ps_q(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// A file name made of a name (keeps letters, digits, dot, dash, underscore).
pub fn file_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "file".into() } else { s }
}

/// The capabilities of this machine for the menu (detection runs programs: off the UI thread).
#[derive(Clone, Debug, Default)]
pub struct Tools {
    pub cloudflared: Option<String>,
    pub openvpn: Option<String>,
    pub nmcli: bool,
    pub nm_openvpn: bool,
    pub freerdp: Option<rdp::FreeRdp>,
    pub openssl: bool,
}

pub fn detect_tools() -> Tools {
    Tools {
        cloudflared: version_of("cloudflared", &["--version"]),
        openvpn: version_of("openvpn", &["--version"]),
        nmcli: which("nmcli").is_some(),
        nm_openvpn: nm::has_openvpn_plugin(),
        freerdp: rdp::detect(),
        openssl: which("openssl").is_some(),
    }
}
