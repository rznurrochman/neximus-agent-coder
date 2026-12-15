//! "Connect VPN" on this machine: the .ovpn imported into NetworkManager (`nmcli connection import type openvpn
//! file X`, no sudo; needs the networkmanager-openvpn plugin), then up / down. A password (the second factor) goes
//! through `passwd-file`, a file only the user can read, never on the command line. Without NetworkManager:
//! `sudo openvpn --config X` in a terminal of Neximus, where the user types the password.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::Path;

pub const PLUGIN_FILES: &[&str] = &[
    "/usr/lib/NetworkManager/VPN/nm-openvpn-service.name",
    "/usr/lib64/NetworkManager/VPN/nm-openvpn-service.name",
    "/etc/NetworkManager/VPN/nm-openvpn-service.name",
    "/usr/lib/x86_64-linux-gnu/NetworkManager/VPN/nm-openvpn-service.name",
];

pub fn has_openvpn_plugin() -> bool {
    PLUGIN_FILES.iter().any(|f| Path::new(f).nx_exists())
}

/// (distro family, command) for the plugin.
pub const PLUGIN_INSTALL: &[(&str, &str)] = &[
    ("Arch", "sudo pacman -S networkmanager-openvpn"),
    ("Debian / Ubuntu", "sudo apt install network-manager-openvpn"),
    ("Fedora", "sudo dnf install NetworkManager-openvpn"),
    ("openSUSE", "sudo zypper install NetworkManager-openvpn"),
];

pub fn import_args(file: &str) -> Vec<String> {
    ["connection", "import", "type", "openvpn", "file", file].iter().map(|s| s.to_string()).collect()
}

/// The connection name NetworkManager gives an imported file: its name without .ovpn.
pub fn connection_name(file: &str) -> String {
    Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn up_args(name: &str, passwd_file: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["connection", "up", "id", name].iter().map(|s| s.to_string()).collect();
    if let Some(f) = passwd_file {
        a.push("passwd-file".into());
        a.push(f.into());
    }
    a
}

pub fn down_args(name: &str) -> Vec<String> {
    ["connection", "down", "id", name].iter().map(|s| s.to_string()).collect()
}

/// Sets the username of an imported connection (the password stays out of argv).
pub fn user_args(name: &str, user: &str) -> Vec<String> {
    ["connection", "modify", "id", name, "+vpn.data", &format!("username={user}")].iter().map(|s| s.to_string()).collect()
}

/// The content of a passwd-file.
pub fn passwd_file(password: &str) -> String {
    format!("vpn.secrets.password:{password}\n")
}

/// Writes a passwd-file readable only by the user; delete it after `nmcli connection up`.
pub fn write_passwd_file(dir: &Path, password: &str) -> Result<std::path::PathBuf, String> {
    use crate::os::posix::fs::OpenOptionsExt;
    let p = dir.join(format!("nx-vpn-{}.pw", super::token(10)));
    let mut f = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p).map_err(|e| e.to_string())?;
    use std::io::Write;
    f.write_all(passwd_file(password).as_bytes()).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Whether a connection of NetworkManager is active: `nmcli -t -f NAME connection show --active`.
pub fn is_active(output: &str, name: &str) -> bool {
    output.lines().any(|l| l.trim() == name)
}

/// The terminal fallback: `sudo openvpn --config X`.
pub fn sudo_args(file: &str) -> Vec<String> {
    vec!["openvpn".into(), "--config".into(), file.into()]
}
