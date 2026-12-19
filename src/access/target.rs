//! The per-PC wizard: from the target OS (Linux, Windows, macOS, Docker), the access path (Cloudflare Tunnel, an
//! OpenVPN client, the LAN, or Cloudflare + OpenVPN) and the services (SSH, a remote desktop, web ports, the whole
//! LAN), ONE complete setup script and a numbered tutorial (what you should see after each step, what to do when it
//! fails), packed with the configs into a ready-to-send .zip (README.md + a self-contained README.html).
//!
//! Templates use @NAME@ placeholders (no format! braces in shell and PowerShell code).
use super::cf::{self, Rule};
use super::{ps_q, sq};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    Mac,
    Docker,
}

impl Os {
    pub const ALL: [Os; 4] = [Os::Linux, Os::Windows, Os::Mac, Os::Docker];
    pub fn key(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
            Os::Mac => "macos",
            Os::Docker => "docker",
        }
    }
    pub fn from_key(k: &str) -> Os {
        match k {
            "windows" => Os::Windows,
            "macos" => Os::Mac,
            "docker" => Os::Docker,
            _ => Os::Linux,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Os::Linux => "Linux",
            Os::Windows => "Windows",
            Os::Mac => "macOS",
            Os::Docker => "Docker (any host)",
        }
    }
    pub fn script_name(self) -> &'static str {
        match self {
            Os::Linux => "setup-linux.sh",
            Os::Windows => "setup-windows.ps1",
            Os::Mac => "setup-macos.sh",
            Os::Docker => "docker-compose.yml",
        }
    }
}

/// The remote desktop of the PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    None,
    Vnc,
    Rdp,
}

impl Desktop {
    pub fn key(self) -> &'static str {
        match self {
            Desktop::None => "none",
            Desktop::Vnc => "vnc",
            Desktop::Rdp => "rdp",
        }
    }
    pub fn from_key(k: &str) -> Desktop {
        match k {
            "vnc" => Desktop::Vnc,
            "rdp" => Desktop::Rdp,
            _ => Desktop::None,
        }
    }
    pub fn port(self) -> u16 {
        match self {
            Desktop::Vnc => 5900,
            Desktop::Rdp => 3389,
            Desktop::None => 0,
        }
    }
    pub fn kind(self) -> Option<cf::Kind> {
        match self {
            Desktop::Vnc => Some(cf::Kind::Vnc),
            Desktop::Rdp => Some(cf::Kind::Rdp),
            Desktop::None => None,
        }
    }
}

/// Everything the generator needs. The secret fields are filled only for the generation, never saved as such.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub name: String,
    pub slug: String,
    pub os: Option<Os>,
    pub cloudflare: bool,
    pub openvpn: bool,
    /// reachable on the LAN (firewall rules for the LAN)
    pub lan: bool,
    pub ssh: bool,
    pub desktop: Option<Desktop>,
    pub web: Vec<u16>,
    /// the whole LAN of the PC (WARP routes / OpenVPN iroute)
    pub lan_subnet: String,
    /// the desktop user of the PC
    pub user: String,
    // --- secrets ---
    pub vnc_password: String,
    /// the tunnel token (API mode); "" in manual mode
    pub cf_token: String,
    pub cf_rules: Vec<Rule>,
    pub cf_tunnel_name: String,
    /// the .ovpn of the PC (holds its key)
    pub ovpn: String,
    pub ovpn_user: String,
    pub ovpn_password: String,
    pub vpn_subnet: String,
    pub vpn_ip: String,
}

impl Spec {
    pub fn os(&self) -> Os {
        self.os.unwrap_or(Os::Linux)
    }
    pub fn desktop(&self) -> Desktop {
        self.desktop.unwrap_or(Desktop::None)
    }
    pub fn cf_manual(&self) -> bool {
        self.cloudflare && self.cf_token.is_empty()
    }
    /// Only reached through a tunnel (no LAN, no VPN): services listen on localhost only.
    pub fn tunnel_only(&self) -> bool {
        self.cloudflare && !self.lan && !self.openvpn
    }
    /// Networks the firewall opens the ports to.
    pub fn firewall_sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.lan {
            out.push(if self.lan_subnet.is_empty() { "any".to_string() } else { self.lan_subnet.clone() });
        }
        if self.openvpn && !self.vpn_subnet.is_empty() {
            out.push(self.vpn_subnet.clone());
        }
        out
    }
    /// VNC everywhere (but Docker), and RDP on a Linux desktop (GNOME Remote Desktop has its own login).
    pub fn needs_desktop_password(&self) -> bool {
        match (self.os(), self.desktop()) {
            (Os::Docker, _) | (_, Desktop::None) => false,
            (Os::Windows, Desktop::Rdp) => false,
            _ => true,
        }
    }
    pub fn ports(&self) -> Vec<u16> {
        let mut p = Vec::new();
        if self.ssh {
            p.push(22);
        }
        if self.desktop().port() > 0 {
            p.push(self.desktop().port());
        }
        p.extend(&self.web);
        p
    }
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the PC a name.".into());
        }
        if !self.cloudflare && !self.openvpn && !self.lan {
            return Err("Pick how the PC is reached: Cloudflare Tunnel, OpenVPN or the LAN.".into());
        }
        if !self.ssh && self.desktop() == Desktop::None && self.web.is_empty() && self.lan_subnet.is_empty() {
            return Err("Pick at least one service (SSH, a remote desktop, a web port or the whole LAN).".into());
        }
        if self.needs_desktop_password() && self.vnc_password.is_empty() {
            return Err("Type a remote desktop password (VNC uses only its first 8 characters: make it different from your login).".into());
        }
        if self.os() == Os::Mac && self.desktop() == Desktop::Rdp {
            return Err("macOS has no RDP server: pick VNC (Screen Sharing).".into());
        }
        if !self.lan_subnet.is_empty() && super::parse_cidr(&self.lan_subnet).is_none() {
            return Err("The LAN must look like 192.168.1.0/24.".into());
        }
        Ok(())
    }
}

/// One step of the tutorial.
#[derive(Clone, Debug, PartialEq)]
pub struct TStep {
    pub title: String,
    pub what: String,
    pub see: String,
    pub fail: String,
}

fn t(title: &str, what: &str, see: &str, fail: &str) -> TStep {
    TStep { title: title.into(), what: what.into(), see: see.into(), fail: fail.into() }
}

pub struct Package {
    pub script_name: String,
    pub script: String,
    /// other files: (name, content, mode)
    pub files: Vec<(String, String, u32)>,
    pub steps: Vec<TStep>,
    pub tutorial: String,
    pub readme_html: String,
    /// the package holds secrets (a token, a key, a password)
    pub secrets: Vec<String>,
}

fn fill(template: &str, vars: &[(&str, String)]) -> String {
    let mut s = template.to_string();
    for (k, v) in vars {
        s = s.replace(&format!("@{k}@"), v);
    }
    s
}

// ---------- Linux ----------

const LINUX_HEAD: &str = r#"#!/usr/bin/env bash
# Neximus Remote Access: setup of "@NAME@" (Linux).
# Run it as the user who logs in to the desktop (not with sudo): bash @SCRIPT@
# It asks for your password (sudo) to install packages. A log is written to ~/neximus-setup.log.
set -uo pipefail
exec > >(tee -a "$HOME/neximus-setup.log") 2>&1
FAILED=0
step() { echo; echo "== $1 =="; }
ok() { echo "  OK: $1"; }
fail() { echo "  FAILED: $1"; [ -n "${2:-}" ] && echo "  -> $2"; FAILED=1; }
if [ "$(id -u)" = 0 ]; then
  SUDO=""
  RUN_AS="${SUDO_USER:-}"
  TARGET_USER="${SUDO_USER:-root}"
else
  SUDO="sudo"
  RUN_AS=""
  TARGET_USER="$USER"
fi
TARGET_HOME=$(getent passwd "$TARGET_USER" | cut -d: -f6)
TARGET_UID=$(id -u "$TARGET_USER")
# runs a command as the desktop user (with its systemd --user and session bus)
as_user() {
  if [ -n "$RUN_AS" ]; then
    sudo -u "$RUN_AS" env HOME="$TARGET_HOME" XDG_RUNTIME_DIR="/run/user/$TARGET_UID" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TARGET_UID/bus" "$@"
  else
    "$@"
  fi
}
if command -v apt-get >/dev/null 2>&1; then PM=apt
elif command -v dnf >/dev/null 2>&1; then PM=dnf
elif command -v pacman >/dev/null 2>&1; then PM=pacman
elif command -v zypper >/dev/null 2>&1; then PM=zypper
else echo "No apt, dnf, pacman or zypper: install the packages by hand (see the README)."; exit 1; fi
echo "Package manager: $PM"
UPDATED=0
# pkg <apt> <dnf> <pacman> <zypper>: installs the packages of this distro ("-" = none there)
pkg() {
  local names
  case "$PM" in apt) names=$1 ;; dnf) names=$2 ;; pacman) names=$3 ;; zypper) names=$4 ;; esac
  [ "$names" = "-" ] && return 1
  case "$PM" in
    apt) [ "$UPDATED" = 1 ] || { $SUDO apt-get update -q; UPDATED=1; }; $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -q $names ;;
    dnf) $SUDO dnf install -y $names ;;
    pacman) $SUDO pacman -S --noconfirm --needed $names ;;
    zypper) $SUDO zypper -n install $names ;;
  esac
}
# opens a TCP port to the LAN / the VPN when a firewall is active (nothing to do otherwise)
open_port() {
  local port=$1 src=$2
  if systemctl is-active --quiet firewalld 2>/dev/null; then
    if [ "$src" = any ]; then $SUDO firewall-cmd -q --permanent --add-port="$port/tcp"
    else $SUDO firewall-cmd -q --permanent --add-rich-rule="rule family=ipv4 source address=$src port port=$port protocol=tcp accept"; fi
    $SUDO firewall-cmd -q --reload && ok "firewalld: port $port open to $src"
  elif command -v ufw >/dev/null 2>&1 && $SUDO ufw status 2>/dev/null | grep -q 'Status: active'; then
    if [ "$src" = any ]; then $SUDO ufw allow "$port/tcp" >/dev/null
    else $SUDO ufw allow from "$src" to any port "$port" proto tcp >/dev/null; fi
    ok "ufw: port $port open to $src"
  fi
}
"#;

const LINUX_SSH: &str = r#"
step "@N@. SSH server"
if pkg openssh-server openssh-server openssh openssh; then
  if systemctl list-unit-files 2>/dev/null | grep -q '^ssh\.service'; then SSHD=ssh; else SSHD=sshd; fi
  $SUDO systemctl enable --now "$SSHD" && ok "the SSH server runs ($SSHD)" || fail "the SSH service did not start" "journalctl -u $SSHD -n 30"
else
  fail "openssh could not be installed" "install the openssh server package by hand"
fi
"#;

const LINUX_DESKTOP: &str = r#"
step "@N@. Remote desktop (@WANT@)"
WANT=@WANT@
LOCAL_ONLY=@LOCALONLY@
VNC_PASSWORD=@VNCPW@
SESSION_TYPE=""
DESKTOP=""
for sid in $(loginctl list-sessions --no-legend 2>/dev/null | awk '{print $1}'); do
  u=$(loginctl show-session "$sid" -p Name --value 2>/dev/null)
  ty=$(loginctl show-session "$sid" -p Type --value 2>/dev/null)
  re=$(loginctl show-session "$sid" -p Remote --value 2>/dev/null)
  if [ "$u" = "$TARGET_USER" ] && [ "$re" = no ] && { [ "$ty" = x11 ] || [ "$ty" = wayland ]; }; then
    SESSION_TYPE=$ty
    DESKTOP=$(loginctl show-session "$sid" -p Desktop --value 2>/dev/null)
    break
  fi
done
[ -n "$SESSION_TYPE" ] || SESSION_TYPE=${XDG_SESSION_TYPE:-}
[ -n "$DESKTOP" ] || DESKTOP=${XDG_CURRENT_DESKTOP:-}
DESKTOP=$(printf '%s' "$DESKTOP" | tr '[:upper:]' '[:lower:]')
echo "  session: ${SESSION_TYPE:-none}, desktop: ${DESKTOP:-none}"
mkdir -p "$TARGET_HOME/.config/systemd/user" "$TARGET_HOME/.vnc"
user_unit() { # user_unit <name> <ExecStart> [After]
  cat > "$TARGET_HOME/.config/systemd/user/$1.service" <<EOF
[Unit]
Description=$1 (Neximus Remote Access)
After=${3:-graphical-session.target}
PartOf=${3:-graphical-session.target}

[Service]
ExecStart=$2
Restart=on-failure
RestartSec=3

[Install]
WantedBy=${3:-graphical-session.target}
EOF
  [ -n "$RUN_AS" ] && chown "$RUN_AS" "$TARGET_HOME/.config/systemd/user/$1.service"
  as_user systemctl --user daemon-reload
  as_user systemctl --user enable --now "$1.service" && ok "$1 runs (systemctl --user status $1)" || fail "$1 did not start" "journalctl --user -u $1 -n 30"
}
vnc_passwd_file() { # the classic VNC password file (~/.vnc/passwd)
  if command -v x11vnc >/dev/null 2>&1; then x11vnc -storepasswd "$VNC_PASSWORD" "$TARGET_HOME/.vnc/passwd" >/dev/null 2>&1
  elif command -v vncpasswd >/dev/null 2>&1; then printf '%s\n%s\nn\n' "$VNC_PASSWORD" "$VNC_PASSWORD" | vncpasswd "$TARGET_HOME/.vnc/passwd" >/dev/null 2>&1; fi
  chmod 600 "$TARGET_HOME/.vnc/passwd" 2>/dev/null
  [ -n "$RUN_AS" ] && chown -R "$RUN_AS" "$TARGET_HOME/.vnc"
}
setup_gnome() {
  pkg gnome-remote-desktop gnome-remote-desktop gnome-remote-desktop gnome-remote-desktop || true
  if [ "$WANT" = rdp ]; then
    local dir="$TARGET_HOME/.local/share/gnome-remote-desktop"
    mkdir -p "$dir"
    [ -f "$dir/rdp-tls.crt" ] || openssl req -new -newkey rsa:3072 -days 1825 -nodes -x509 -subj "/CN=$(hostname)" -keyout "$dir/rdp-tls.key" -out "$dir/rdp-tls.crt" >/dev/null 2>&1
    as_user grdctl rdp set-tls-key "$dir/rdp-tls.key"
    as_user grdctl rdp set-tls-cert "$dir/rdp-tls.crt"
    as_user grdctl rdp set-credentials "$TARGET_USER" "$VNC_PASSWORD"
    as_user grdctl rdp disable-view-only
    as_user grdctl rdp enable
  else
    as_user grdctl vnc set-auth-method password
    as_user grdctl vnc set-password "$VNC_PASSWORD"
    as_user grdctl vnc disable-view-only
    as_user grdctl vnc enable
  fi
  as_user systemctl --user enable --now gnome-remote-desktop.service && ok "GNOME Remote Desktop ($WANT) is on" || fail "GNOME Remote Desktop did not start" "Settings > System > Remote Desktop: turn on Desktop Sharing and Remote Control"
}
setup_krdp() {
  if [ "$WANT" = rdp ]; then
    pkg krdp krdp krdp krdp || { fail "KRDP is not packaged here" "install krdp (Plasma 6.1+)"; return; }
    as_user systemctl --user enable --now app-org.kde.krdpserver.service 2>/dev/null || as_user systemctl --user enable --now plasma-krdp_server.service 2>/dev/null
    ok "KRDP is installed: finish in System Settings > Remote Desktop (add a user and a password, tick Enable)"
  else
    pkg krfb krfb krfb krfb || true
    ok "krfb is installed: open Desktop Sharing (krfb), tick Allow unattended access and set the password; Plasma asks once to share the screen"
  fi
}
setup_wayvnc() {
  pkg wayvnc wayvnc wayvnc wayvnc || { fail "wayvnc could not be installed"; return; }
  mkdir -p "$TARGET_HOME/.config/wayvnc"
  # wayvnc has no classic VNC password: it listens on localhost only and is reached through SSH or the tunnel
  printf 'address=127.0.0.1\nport=5900\n' > "$TARGET_HOME/.config/wayvnc/config"
  [ -n "$RUN_AS" ] && chown -R "$RUN_AS" "$TARGET_HOME/.config/wayvnc"
  user_unit neximus-wayvnc "$(command -v wayvnc)"
  echo "  If your compositor does not start graphical-session.target, add to its config:"
  echo "    Hyprland: exec-once = wayvnc      Sway: exec wayvnc      niri: spawn-at-startup \"wayvnc\""
}
setup_x11vnc() {
  if pkg x11vnc x11vnc x11vnc x11vnc && command -v x11vnc >/dev/null 2>&1; then
    vnc_passwd_file
    local lo=""; [ "$LOCAL_ONLY" = 1 ] && lo="-localhost"
    user_unit neximus-x11vnc "$(command -v x11vnc) -display :0 -auth guess -forever -shared -noxdamage -rfbport 5900 -rfbauth $TARGET_HOME/.vnc/passwd $lo"
  else
    pkg tigervnc-scraping-server tigervnc-server tigervnc tigervnc || { fail "neither x11vnc nor TigerVNC could be installed"; return; }
    vnc_passwd_file
    local lo=""; [ "$LOCAL_ONLY" = 1 ] && lo="-localhost"
    user_unit neximus-x0vnc "$(command -v x0vncserver) -display :0 -rfbport 5900 -PasswordFile $TARGET_HOME/.vnc/passwd $lo"
  fi
}
setup_xrdp() {
  pkg xrdp xrdp xrdp xrdp || { fail "xrdp could not be installed" "RDP on this desktop needs xrdp; or pick VNC"; return; }
  $SUDO systemctl enable --now xrdp && ok "xrdp runs (a new desktop session per login)" || fail "xrdp did not start" "journalctl -u xrdp -n 30"
}
setup_headless() {
  echo "  No desktop session: a virtual desktop (TigerVNC Xvnc + XFCE) that runs without a login."
  pkg "tigervnc-standalone-server tigervnc-tools xfce4 xfce4-terminal dbus-x11" "tigervnc-server xfce4-session xfwm4 xfce4-panel xfdesktop xfce4-terminal dbus-x11" "tigervnc xfce4" "tigervnc xorg-x11-Xvnc xfce4-session xfwm4 xfce4-panel xfdesktop xfce4-terminal" || { fail "TigerVNC / XFCE could not be installed"; return; }
  vnc_passwd_file
  local lo=""; [ "$LOCAL_ONLY" = 1 ] && lo="-localhost"
  mkdir -p "$TARGET_HOME/.local/bin"
  cat > "$TARGET_HOME/.local/bin/neximus-vnc-desktop" <<EOF
#!/bin/sh
Xvnc :1 -geometry 1920x1080 -depth 24 -rfbport 5900 -SecurityTypes VncAuth -PasswordFile $TARGET_HOME/.vnc/passwd $lo &
XPID=\$!
sleep 2
DISPLAY=:1 dbus-run-session startxfce4
kill \$XPID
EOF
  chmod 755 "$TARGET_HOME/.local/bin/neximus-vnc-desktop"
  [ -n "$RUN_AS" ] && chown -R "$RUN_AS" "$TARGET_HOME/.local/bin"
  $SUDO loginctl enable-linger "$TARGET_USER"
  user_unit neximus-vnc-desktop "$TARGET_HOME/.local/bin/neximus-vnc-desktop" default.target
}
case "$SESSION_TYPE:$DESKTOP" in
  *:*gnome*) setup_gnome ;;
  wayland:*kde*|wayland:*plasma*) setup_krdp ;;
  wayland:*hyprland*|wayland:*sway*|wayland:*river*|wayland:*wlroots*|wayland:*labwc*|wayland:*wayfire*|wayland:*niri*)
    if [ "$WANT" = rdp ]; then fail "RDP is not available on this Wayland compositor" "pick VNC in Neximus (wayvnc)"; else setup_wayvnc; fi ;;
  x11:*) if [ "$WANT" = rdp ]; then setup_xrdp; else setup_x11vnc; fi ;;
  wayland:*) fail "unknown Wayland desktop ($DESKTOP)" "log in to an X11 session, or use GNOME / Plasma 6 for RDP"; setup_headless ;;
  *) if [ "$WANT" = rdp ]; then setup_xrdp; else setup_headless; fi ;;
esac
"#;

const LINUX_CLOUDFLARED: &str = r#"
step "@N@. Cloudflare Tunnel (cloudflared)"
if ! command -v cloudflared >/dev/null 2>&1; then
  if [ "$PM" = pacman ]; then pkg - - cloudflared - ; fi
fi
if ! command -v cloudflared >/dev/null 2>&1; then
  case "$(uname -m)" in x86_64) CFA=amd64 ;; aarch64|arm64) CFA=arm64 ;; armv7l|armv6l) CFA=arm ;; i686|i386) CFA=386 ;; *) CFA=amd64 ;; esac
  $SUDO curl -fsSL -o /usr/local/bin/cloudflared "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-$CFA" && $SUDO chmod 755 /usr/local/bin/cloudflared
fi
if command -v cloudflared >/dev/null 2>&1; then
  ok "$(cloudflared --version 2>&1 | head -n1)"
"#;

const LINUX_CF_TOKEN: &str = r#"  if systemctl list-unit-files 2>/dev/null | grep -q '^cloudflared\.service'; then
    $SUDO cloudflared service uninstall >/dev/null 2>&1 || true
  fi
  $SUDO cloudflared service install @TOKEN@ && $SUDO systemctl enable --now cloudflared && ok "the tunnel service runs (systemctl status cloudflared)" || fail "cloudflared service install failed" "journalctl -u cloudflared -n 30"
else
  fail "cloudflared could not be installed" "download it from https://github.com/cloudflare/cloudflared/releases"
fi
"#;

const LINUX_CF_MANUAL: &str = r#"  ok "running the tunnel script (it opens a browser to log in to Cloudflare)"
  bash "$(dirname "$0")/cloudflare-tunnel.sh" || fail "the tunnel script failed" "run it again: bash cloudflare-tunnel.sh"
else
  fail "cloudflared could not be installed" "download it from https://github.com/cloudflare/cloudflared/releases"
fi
"#;

const LINUX_VPN: &str = r#"
step "@N@. OpenVPN client"
if pkg openvpn openvpn openvpn openvpn; then
  $SUDO mkdir -p /etc/openvpn/client
  $SUDO install -m 600 "$(dirname "$0")/@OVPN@" /etc/openvpn/client/neximus.conf
@AUTH@  $SUDO systemctl enable --now openvpn-client@neximus && ok "the VPN client runs (systemctl status openvpn-client@neximus)" || fail "the VPN client did not start" "journalctl -u openvpn-client@neximus -n 40"
  sleep 5
  ip -4 addr show dev tun0 2>/dev/null | grep -q inet && ok "tun0: $(ip -4 addr show dev tun0 | awk '/inet /{print $2}')" || echo "  (no tun0 address yet: it can take a few seconds)"
else
  fail "openvpn could not be installed"
fi
"#;

const LINUX_VPN_AUTH: &str = r#"  printf '%s\n%s\n' @USER@ @PASS@ | $SUDO tee /etc/openvpn/client/neximus.auth >/dev/null
  $SUDO chmod 600 /etc/openvpn/client/neximus.auth
  $SUDO sed -i 's#^auth-user-pass.*#auth-user-pass /etc/openvpn/client/neximus.auth#' /etc/openvpn/client/neximus.conf
"#;

const LINUX_LAN_GATEWAY: &str = r#"
step "@N@. Route the LAN @LAN@ for the VPN"
echo 'net.ipv4.ip_forward = 1' | $SUDO tee /etc/sysctl.d/99-neximus-lan.conf >/dev/null
$SUDO sysctl -q -w net.ipv4.ip_forward=1
LANIF=$(ip -4 route show @LAN@ | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i+1); exit }}')
[ -n "$LANIF" ] || LANIF=$(ip -4 route show default | awk '{for (i = 1; i < NF; i++) if ($i == "dev") { print $(i+1); exit }}')
cat <<EOF | $SUDO tee /etc/systemd/system/neximus-lan-nat.service >/dev/null
[Unit]
Description=NAT from the VPN to the LAN (Neximus)
After=network-online.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/sh -c 'iptables -t nat -C POSTROUTING -s @VPN@ -o $LANIF -j MASQUERADE 2>/dev/null || iptables -t nat -A POSTROUTING -s @VPN@ -o $LANIF -j MASQUERADE; iptables -C FORWARD -i tun+ -j ACCEPT 2>/dev/null || iptables -I FORWARD -i tun+ -j ACCEPT; iptables -C FORWARD -o tun+ -m state --state RELATED,ESTABLISHED -j ACCEPT 2>/dev/null || iptables -I FORWARD -o tun+ -m state --state RELATED,ESTABLISHED -j ACCEPT'

[Install]
WantedBy=multi-user.target
EOF
command -v iptables >/dev/null 2>&1 || pkg iptables iptables iptables-nft iptables
$SUDO systemctl daemon-reload
$SUDO systemctl enable --now neximus-lan-nat.service && ok "VPN clients reach @LAN@ through this PC ($LANIF)" || fail "the LAN NAT did not start" "journalctl -u neximus-lan-nat -n 20"
"#;

const LINUX_TAIL: &str = r#"
step "Done"
if [ "$FAILED" = 0 ]; then
  echo "Everything is set up. Go back to Neximus and press Check connection."
else
  echo "Some steps failed (see above and ~/neximus-setup.log). Fix them and run the script again: it is safe to run twice."
fi
"#;

pub fn linux_script(spec: &Spec) -> String {
    let mut s = fill(LINUX_HEAD, &[("NAME", spec.name.clone()), ("SCRIPT", Os::Linux.script_name().into())]);
    let mut n = 0;
    let mut next = || {
        n += 1;
        n.to_string()
    };
    if spec.ssh {
        s.push_str(&fill(LINUX_SSH, &[("N", next())]));
    }
    if spec.desktop() != Desktop::None {
        s.push_str(&fill(
            LINUX_DESKTOP,
            &[("N", next()), ("WANT", spec.desktop().key().into()), ("LOCALONLY", if spec.tunnel_only() { "1".into() } else { "0".into() }), ("VNCPW", sq(&spec.vnc_password))],
        ));
    }
    let sources = spec.firewall_sources();
    if !sources.is_empty() && !spec.ports().is_empty() {
        s.push_str(&format!("\nstep \"{}. Firewall (LAN / VPN)\"\n", next()));
        for src in &sources {
            for p in spec.ports() {
                s.push_str(&format!("open_port {p} {}\n", sq(src)));
            }
        }
        s.push_str("ok \"ports checked\"\n");
    }
    if spec.cloudflare {
        s.push_str(&fill(LINUX_CLOUDFLARED, &[("N", next())]));
        if spec.cf_manual() {
            s.push_str(LINUX_CF_MANUAL);
        } else {
            s.push_str(&fill(LINUX_CF_TOKEN, &[("TOKEN", sq(&spec.cf_token))]));
        }
    }
    if spec.openvpn {
        let auth = if spec.ovpn_user.is_empty() { String::new() } else { fill(LINUX_VPN_AUTH, &[("USER", sq(&spec.ovpn_user)), ("PASS", sq(&spec.ovpn_password))]) };
        s.push_str(&fill(LINUX_VPN, &[("N", next()), ("OVPN", ovpn_name(spec)), ("AUTH", auth)]));
        if !spec.lan_subnet.is_empty() && !spec.vpn_subnet.is_empty() {
            s.push_str(&fill(LINUX_LAN_GATEWAY, &[("N", next()), ("LAN", sq(&spec.lan_subnet)), ("VPN", spec.vpn_subnet.clone())]));
        }
    }
    s.push_str(LINUX_TAIL);
    s
}

pub fn ovpn_name(spec: &Spec) -> String {
    format!("{}.ovpn", spec.slug)
}

// ---------- Windows ----------

const WIN_HEAD: &str = r#"# Neximus Remote Access: setup of "@NAME@" (Windows 10 / 11).
# Run in PowerShell as Administrator:
#   powershell -ExecutionPolicy Bypass -File .\setup-windows.ps1
$ErrorActionPreference = 'Continue'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Failed = $false
function Step($t) { Write-Host ''; Write-Host "== $t ==" -ForegroundColor Cyan }
function Ok($t) { Write-Host "  OK: $t" -ForegroundColor Green }
function Fail($t, $hint) { Write-Host "  FAILED: $t" -ForegroundColor Red; if ($hint) { Write-Host "  -> $hint" }; $script:Failed = $true }
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Write-Host 'Run this script in PowerShell opened with "Run as administrator".' -ForegroundColor Red
  exit 1
}
Start-Transcript -Path "$env:USERPROFILE\neximus-setup.log" -Append | Out-Null
$Edition = (Get-CimInstance Win32_OperatingSystem).Caption
Write-Host "Windows: $Edition"
$IsHome = $Edition -match 'Home'
function Have-Winget { [bool](Get-Command winget -ErrorAction SilentlyContinue) }
function Open-Port($port, $name, $remote) {
  $rule = "Neximus $name $port"
  Remove-NetFirewallRule -DisplayName $rule -ErrorAction SilentlyContinue
  if ($remote -eq 'any') { New-NetFirewallRule -DisplayName $rule -Direction Inbound -Protocol TCP -LocalPort $port -Action Allow | Out-Null }
  else { New-NetFirewallRule -DisplayName $rule -Direction Inbound -Protocol TCP -LocalPort $port -RemoteAddress $remote -Action Allow | Out-Null }
  Ok "firewall: port $port open to $remote"
}
"#;

const WIN_SSH: &str = r#"
Step '@N@. OpenSSH Server'
try {
  $cap = Get-WindowsCapability -Online -Name 'OpenSSH.Server*' | Select-Object -First 1
  if ($cap.State -ne 'Installed') { Add-WindowsCapability -Online -Name $cap.Name | Out-Null }
  Set-Service -Name sshd -StartupType Automatic
  Start-Service sshd
  Ok 'the SSH server runs (Get-Service sshd)'
} catch { Fail "OpenSSH Server: $_" 'Settings > System > Optional features > Add a feature > OpenSSH Server' }
"#;

const WIN_RDP: &str = r#"
Step '@N@. Remote Desktop (RDP)'
if ($IsHome) {
  Fail 'Windows Home has no Remote Desktop server' 'In Neximus, set this PC to VNC (Home edition) and generate the script again'
} else {
  try {
    Set-ItemProperty -Path 'HKLM:\System\CurrentControlSet\Control\Terminal Server' -Name 'fDenyTSConnections' -Value 0
    Set-ItemProperty -Path 'HKLM:\System\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp' -Name 'UserAuthentication' -Value 1
    Enable-NetFirewallRule -Group '@FirewallAPI.dll,-28752'
    Ok 'Remote Desktop is on, with Network Level Authentication'
    Write-Host "  Log in with your Windows account: $env:USERNAME (a Microsoft account: its e-mail and password)"
  } catch { Fail "Remote Desktop: $_" 'Settings > System > Remote Desktop > On' }
}
"#;

const WIN_VNC: &str = r#"
Step '@N@. VNC server (TightVNC, as a service)'
if ($IsHome) { Write-Host '  Windows Home has no Remote Desktop server: TightVNC is used instead.' }
if (Have-Winget) {
  $vncpw = @VNCPW@
  $loop = '@LOOPONLY@'
  $props = "/quiet /norestart ADDLOCAL=Server SET_USEVNCAUTHENTICATION=1 VALUE_OF_USEVNCAUTHENTICATION=1 SET_PASSWORD=1 VALUE_OF_PASSWORD=$vncpw SET_USECONTROLAUTHENTICATION=1 VALUE_OF_USECONTROLAUTHENTICATION=1 SET_CONTROLPASSWORD=1 VALUE_OF_CONTROLPASSWORD=$vncpw SET_ALLOWLOOPBACK=1 VALUE_OF_ALLOWLOOPBACK=1 SET_LOOPBACKONLY=1 VALUE_OF_LOOPBACKONLY=$loop"
  winget install -e --id GlavSoft.TightVNC --silent --accept-package-agreements --accept-source-agreements --override $props
  $svc = Get-Service -Name tvnserver -ErrorAction SilentlyContinue
  if ($svc) { Set-Service tvnserver -StartupType Automatic; Start-Service tvnserver; Ok 'TightVNC runs as a service (port 5900)' }
  else { Fail 'TightVNC is not installed' 'Install TightVNC (or UltraVNC) by hand, as a service, with a password' }
} else { Fail 'winget is missing' 'Install "App Installer" from the Microsoft Store, then run this script again' }
"#;

const WIN_CF: &str = r#"
Step '@N@. Cloudflare Tunnel (cloudflared service)'
if (Have-Winget) { winget install -e --id Cloudflare.cloudflared --silent --accept-package-agreements --accept-source-agreements | Out-Null }
$cf = (Get-Command cloudflared -ErrorAction SilentlyContinue).Source
if (-not $cf) { foreach ($p in @("${env:ProgramFiles(x86)}\cloudflared\cloudflared.exe", "$env:ProgramFiles\cloudflared\cloudflared.exe")) { if (Test-Path $p) { $cf = $p } } }
if ($cf) {
  & $cf --version
  if (Get-Service -Name cloudflared -ErrorAction SilentlyContinue) { & $cf service uninstall | Out-Null }
  & $cf service install @TOKEN@
  Start-Sleep -Seconds 3
  if ((Get-Service -Name cloudflared -ErrorAction SilentlyContinue).Status -eq 'Running') { Ok 'the tunnel service runs (Get-Service cloudflared)' }
  else { Fail 'the cloudflared service is not running' 'Event Viewer > Windows Logs > Application, source cloudflared' }
} else { Fail 'cloudflared could not be installed' 'Download it from https://github.com/cloudflare/cloudflared/releases' }
"#;

const WIN_VPN: &str = r#"
Step '@N@. OpenVPN client (as a service)'
if (Have-Winget) { winget install -e --id OpenVPNTechnologies.OpenVPN --silent --accept-package-agreements --accept-source-agreements | Out-Null }
$ovdir = "$env:ProgramFiles\OpenVPN\config-auto"
if (Test-Path "$env:ProgramFiles\OpenVPN") {
  New-Item -ItemType Directory -Force -Path $ovdir | Out-Null
  $conf = Get-Content -Raw (Join-Path $Here '@OVPN@')
@AUTH@  Set-Content -Path "$ovdir\neximus.ovpn" -Value $conf -Encoding ascii
  Set-Service -Name OpenVPNService -StartupType Automatic
  Restart-Service -Name OpenVPNService
  Start-Sleep -Seconds 6
  Ok 'the VPN service runs (Get-Service OpenVPNService); log: C:\Program Files\OpenVPN\log\neximus.log'
} else { Fail 'OpenVPN is not installed' 'Install the OpenVPN community client from https://openvpn.net/community-downloads/' }
"#;

const WIN_VPN_AUTH: &str = r#"  Set-Content -Path "$ovdir\neximus.auth" -Value (@USER@ + "`n" + @PASS@) -Encoding ascii
  $conf = $conf -replace '(?m)^auth-user-pass.*$', 'auth-user-pass neximus.auth'
"#;

const WIN_TAIL: &str = r#"
Step 'Done'
if (-not $Failed) { Write-Host 'Everything is set up. Go back to Neximus and press Check connection.' -ForegroundColor Green }
else { Write-Host 'Some steps failed (see above and neximus-setup.log in your user folder). Fix them and run the script again.' -ForegroundColor Yellow }
Stop-Transcript | Out-Null
"#;

pub fn windows_script(spec: &Spec) -> String {
    let mut s = fill(WIN_HEAD, &[("NAME", spec.name.replace('"', "'"))]);
    let mut n = 0;
    let mut next = || {
        n += 1;
        n.to_string()
    };
    if spec.ssh {
        s.push_str(&fill(WIN_SSH, &[("N", next())]));
    }
    match spec.desktop() {
        Desktop::Rdp => s.push_str(&fill(WIN_RDP, &[("N", next())])),
        Desktop::Vnc => s.push_str(&fill(WIN_VNC, &[("N", next()), ("VNCPW", ps_q(&spec.vnc_password)), ("LOOPONLY", if spec.tunnel_only() { "1".into() } else { "0".into() })])),
        Desktop::None => {}
    }
    let sources = spec.firewall_sources();
    if !sources.is_empty() {
        let ports: Vec<u16> = spec.ports().into_iter().filter(|p| *p != 3389 && *p != 22).collect();
        if !ports.is_empty() {
            s.push_str(&format!("\nStep '{}. Firewall (LAN / VPN)'\n", next()));
            for src in &sources {
                for p in &ports {
                    s.push_str(&format!("Open-Port {p} 'TCP' {}\n", ps_q(src)));
                }
            }
        }
    }
    if spec.cloudflare {
        s.push_str(&fill(WIN_CF, &[("N", next()), ("TOKEN", ps_q(&spec.cf_token))]));
    }
    if spec.openvpn {
        let auth = if spec.ovpn_user.is_empty() { String::new() } else { fill(WIN_VPN_AUTH, &[("USER", ps_q(&spec.ovpn_user)), ("PASS", ps_q(&spec.ovpn_password))]) };
        s.push_str(&fill(WIN_VPN, &[("N", next()), ("OVPN", ovpn_name(spec)), ("AUTH", auth)]));
    }
    s.push_str(WIN_TAIL);
    s
}

// ---------- macOS ----------

const MAC_HEAD: &str = r#"#!/bin/zsh
# Neximus Remote Access: setup of "@NAME@" (macOS). Run in Terminal: zsh setup-macos.sh
# It asks for your password (sudo). Some switches only you can click: the script tells you where.
setopt NO_NOMATCH
FAILED=0
HERE=${0:A:h}
step() { echo; echo "== $1 =="; }
ok() { echo "  OK: $1"; }
fail() { echo "  FAILED: $1"; [ -n "${2:-}" ] && echo "  -> $2"; FAILED=1; }
need_brew() {
  if ! command -v brew >/dev/null 2>&1; then
    [ -x /opt/homebrew/bin/brew ] && eval "$(/opt/homebrew/bin/brew shellenv)"
    [ -x /usr/local/bin/brew ] && eval "$(/usr/local/bin/brew shellenv)"
  fi
  command -v brew >/dev/null 2>&1 || { fail "Homebrew is missing" "Install it from https://brew.sh, then run this script again"; return 1; }
}
"#;

const MAC_SSH: &str = r#"
step "@N@. Remote Login (SSH)"
if sudo systemsetup -setremotelogin on 2>/dev/null; then ok "Remote Login is on"
else
  sudo launchctl enable system/com.openssh.sshd 2>/dev/null; sudo launchctl bootstrap system /System/Library/LaunchDaemons/ssh.plist 2>/dev/null
  echo "  If it is still off: System Settings > General > Sharing > Remote Login: On"
  echo "  (Terminal needs Full Disk Access for systemsetup: System Settings > Privacy & Security > Full Disk Access)"
fi
"#;

const MAC_VNC: &str = r#"
step "@N@. Screen Sharing (VNC)"
KICK=/System/Library/CoreServices/RemoteManagement/ARDAgent.app/Contents/Resources/kickstart
sudo "$KICK" -activate -configure -access -on -privs -all -restart -agent -allowAccessFor -allUsers >/dev/null 2>&1
sudo "$KICK" -configure -clientopts -setvnclegacy -vnclegacy yes -setvncpw -vncpw @VNCPW@ >/dev/null 2>&1
sudo launchctl enable system/com.apple.screensharing 2>/dev/null
sudo launchctl bootstrap system /System/Library/LaunchDaemons/com.apple.screensharing.plist 2>/dev/null
ok "Screen Sharing asked to start"
echo "  Now click these yourself (a script cannot):"
echo "   1. System Settings > General > Sharing > Remote Management (or Screen Sharing): On"
echo "      Options/(i): tick 'VNC viewers may control screen with password' and type the same VNC password"
echo "   2. System Settings > Privacy & Security > Screen Recording: allow 'Screen Sharing Agent' / 'Remote Management'"
echo "   3. System Settings > Privacy & Security > Accessibility: allow the same, so the mouse and keyboard work"
"#;

const MAC_CF: &str = r#"
step "@N@. Cloudflare Tunnel (cloudflared, launchd service)"
if need_brew; then
  brew list cloudflared >/dev/null 2>&1 || brew install cloudflared
  sudo cloudflared service uninstall >/dev/null 2>&1
  if sudo cloudflared service install @TOKEN@; then ok "the tunnel service runs (sudo launchctl list | grep cloudflared)"
  else fail "cloudflared service install failed" "see /Library/Logs/com.cloudflare.cloudflared.err.log"; fi
fi
"#;

const MAC_CF_MANUAL: &str = r#"
step "@N@. Cloudflare Tunnel (made by hand)"
if need_brew; then
  brew list cloudflared >/dev/null 2>&1 || brew install cloudflared
  bash "$HERE/cloudflare-tunnel.sh" || fail "the tunnel script failed" "run it again: bash cloudflare-tunnel.sh"
fi
"#;

const MAC_VPN: &str = r#"
step "@N@. OpenVPN client (launchd service)"
if need_brew; then
  brew list openvpn >/dev/null 2>&1 || brew install openvpn
  OVDIR="$(brew --prefix)/etc/openvpn"
  sudo mkdir -p "$OVDIR"
  sudo install -m 600 "$HERE/@OVPN@" "$OVDIR/neximus.conf"
@AUTH@  sudo tee /Library/LaunchDaemons/com.neximus.openvpn.plist >/dev/null <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.neximus.openvpn</string>
  <key>ProgramArguments</key><array><string>$(brew --prefix)/opt/openvpn/sbin/openvpn</string><string>--config</string><string>$OVDIR/neximus.conf</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardErrorPath</key><string>/var/log/neximus-openvpn.log</string>
  <key>StandardOutPath</key><string>/var/log/neximus-openvpn.log</string>
</dict></plist>
EOF
  sudo launchctl bootout system/com.neximus.openvpn 2>/dev/null
  sudo launchctl bootstrap system /Library/LaunchDaemons/com.neximus.openvpn.plist && ok "the VPN client runs (log: /var/log/neximus-openvpn.log)" || fail "the VPN service did not load"
  echo "  (Alternative: Tunnelblick: double-click @OVPN@ and choose 'Connect when computer starts'.)"
fi
"#;

const MAC_VPN_AUTH: &str = r#"  printf '%s\n%s\n' @USER@ @PASS@ | sudo tee "$OVDIR/neximus.auth" >/dev/null
  sudo chmod 600 "$OVDIR/neximus.auth"
  sudo sed -i '' "s#^auth-user-pass.*#auth-user-pass $OVDIR/neximus.auth#" "$OVDIR/neximus.conf"
"#;

pub fn mac_script(spec: &Spec) -> String {
    let mut s = fill(MAC_HEAD, &[("NAME", spec.name.clone())]);
    let mut n = 0;
    let mut next = || {
        n += 1;
        n.to_string()
    };
    if spec.ssh {
        s.push_str(&fill(MAC_SSH, &[("N", next())]));
    }
    if spec.desktop() == Desktop::Vnc {
        s.push_str(&fill(MAC_VNC, &[("N", next()), ("VNCPW", sq(&spec.vnc_password))]));
    }
    if spec.cloudflare {
        if spec.cf_manual() {
            s.push_str(&fill(MAC_CF_MANUAL, &[("N", next())]));
        } else {
            s.push_str(&fill(MAC_CF, &[("N", next()), ("TOKEN", sq(&spec.cf_token))]));
        }
    }
    if spec.openvpn {
        let auth = if spec.ovpn_user.is_empty() { String::new() } else { fill(MAC_VPN_AUTH, &[("USER", sq(&spec.ovpn_user)), ("PASS", sq(&spec.ovpn_password))]) };
        s.push_str(&fill(MAC_VPN, &[("N", next()), ("OVPN", ovpn_name(spec)), ("AUTH", auth)]));
    }
    s.push_str("\nstep \"Done\"\nif [ \"$FAILED\" = 0 ]; then echo \"Set up. Finish the clicks above, then press Check connection in Neximus.\"; else echo \"Some steps failed: fix them and run the script again.\"; fi\n");
    s
}

// ---------- Docker ----------

pub fn docker_compose(spec: &Spec) -> String {
    let mut s = format!("# Neximus Remote Access: \"{}\" with Docker. Start: docker compose up -d   Logs: docker compose logs -f\n# network_mode: host lets the containers reach the services of the host (SSH, VNC, web) and its LAN.\nservices:\n", spec.name.replace('"', "'"));
    if spec.cloudflare {
        s.push_str("  cloudflared:\n    image: cloudflare/cloudflared:latest\n    restart: unless-stopped\n    network_mode: host\n");
        if spec.cf_manual() {
            s.push_str("    command: tunnel --no-autoupdate --config /etc/cloudflared/config.yml run\n    volumes:\n      - ./cloudflared:/etc/cloudflared:ro\n");
        } else {
            s.push_str("    command: tunnel --no-autoupdate run\n    env_file: .env\n");
        }
    }
    if spec.openvpn {
        s.push_str(&format!(
            "  openvpn-client:\n    image: alpine:3.20\n    restart: unless-stopped\n    network_mode: host\n    cap_add:\n      - NET_ADMIN\n    devices:\n      - /dev/net/tun\n    volumes:\n      - ./{}:/vpn/client.ovpn:ro\n{}    command: sh -c \"apk add --no-cache openvpn && exec openvpn --config /vpn/client.ovpn{}\"\n",
            ovpn_name(spec),
            if spec.ovpn_user.is_empty() { "" } else { "      - ./vpn.auth:/vpn/vpn.auth:ro\n" },
            if spec.ovpn_user.is_empty() { "" } else { " --auth-user-pass /vpn/vpn.auth" }
        ));
    }
    s
}

// ---------- the tutorial ----------

fn steps(spec: &Spec) -> Vec<TStep> {
    let os = spec.os();
    let mut v = Vec::new();
    let script = os.script_name();
    match os {
        Os::Linux => {
            v.push(t("Copy the package to the PC", "Copy the .zip to the PC (USB stick, the one-time link or the QR code) and unzip it into a folder.", "The folder holds setup-linux.sh, README.md, README.html and the config files.", "If the zip is protected, open it first with the openssl command at the top of this README."));
            v.push(t("Open a terminal in that folder", "Log in to the PC's desktop as its usual user, open a terminal and go to the folder (cd ~/Downloads/<folder>).", "`ls` lists setup-linux.sh.", "Right-click the folder › Open in Terminal, or type the path by hand."));
            v.push(t("Run the script", &format!("Run `bash {script}` (not with sudo: it asks for your password itself)."), "Each part prints `== n. … ==` and then OK lines.", "A FAILED line says what to do. The log is in ~/neximus-setup.log; the script is safe to run again."));
        }
        Os::Windows => {
            v.push(t("Copy the package to the PC", "Copy the .zip to the PC and unzip it (right-click › Extract All).", "The folder holds setup-windows.ps1, README.html and the config files.", "If the zip is protected, decrypt it first (see the top of this README)."));
            v.push(t("Open PowerShell as Administrator", "Start menu › type PowerShell › right-click › Run as administrator. Go to the folder: cd \"$env:USERPROFILE\\Downloads\\<folder>\".", "The window title starts with Administrator.", "Without admin rights the script stops at once and says so."));
            v.push(t("Run the script", "Run `powershell -ExecutionPolicy Bypass -File .\\setup-windows.ps1`.", "Cyan `== n. … ==` titles, then green OK lines. winget may download for a few minutes.", "A red FAILED line says what to do. If winget is missing, install App Installer from the Microsoft Store. The log is neximus-setup.log in your user folder."));
        }
        Os::Mac => {
            v.push(t("Copy the package to the Mac", "Copy the .zip to the Mac and double-click it to unzip.", "The folder holds setup-macos.sh, README.html and the config files.", "If the zip is protected, decrypt it first (see the top of this README)."));
            v.push(t("Run the script", "Open Terminal (Applications › Utilities), type `cd ` and drag the folder onto the window, press Enter, then run `zsh setup-macos.sh`.", "`== n. … ==` titles and OK lines; it asks for your password.", "Homebrew is needed for cloudflared / OpenVPN: install it from https://brew.sh first."));
        }
        Os::Docker => {
            v.push(t("Copy the package to the host", "Copy the .zip to the machine that runs Docker and unzip it.", "The folder holds docker-compose.yml and its config files.", "If the zip is protected, decrypt it first (see the top of this README)."));
            v.push(t("Start the containers", "In the folder run `docker compose up -d`.", "`docker compose ps` shows the containers Up.", "`docker compose logs -f` shows why one stops (a wrong token, a missing /dev/net/tun)."));
        }
    }
    if spec.ssh && os != Os::Docker {
        v.push(t("SSH", match os {
            Os::Windows => "The script adds the OpenSSH Server capability and starts the sshd service.",
            Os::Mac => "The script turns on Remote Login.",
            _ => "The script installs the OpenSSH server and starts it.",
        }, "OK: the SSH server runs.", match os {
            Os::Windows => "Settings › System › Optional features › Add a feature › OpenSSH Server, then Start-Service sshd.",
            Os::Mac => "System Settings › General › Sharing › Remote Login: On. Terminal may need Full Disk Access for systemsetup.",
            _ => "Install openssh-server by hand and run: sudo systemctl enable --now sshd (or ssh on Debian / Ubuntu).",
        }));
    }
    match (os, spec.desktop()) {
        (Os::Linux, Desktop::Vnc | Desktop::Rdp) => v.push(t("Remote desktop", "The script looks at your desktop: GNOME uses GNOME Remote Desktop, KDE Plasma 6 (Wayland) KRDP, Hyprland / Sway / niri wayvnc, an X11 desktop x11vnc (or TigerVNC x0vncserver), and a PC without a desktop session gets a virtual XFCE desktop (TigerVNC Xvnc) that runs without a login.", "OK: … runs, with a `systemctl --user status …` hint.", "KDE: finish in System Settings › Remote Desktop (add a user). GNOME: Settings › System › Remote Desktop. wayvnc listens only on 127.0.0.1: reach it through SSH or the tunnel.")),
        (Os::Windows, Desktop::Rdp) => v.push(t("Remote Desktop", "The script turns on Remote Desktop with Network Level Authentication and its firewall rules.", "OK: Remote Desktop is on. You log in with your Windows account.", "Windows Home has no Remote Desktop server: set the PC to VNC in Neximus and generate again.")),
        (Os::Windows, Desktop::Vnc) => v.push(t("VNC (TightVNC)", "The script installs TightVNC as a service with your VNC password (winget).", "OK: TightVNC runs as a service (port 5900).", "Install TightVNC or UltraVNC by hand as a service, with a password. VNC passwords are at most 8 characters.")),
        (Os::Mac, Desktop::Vnc) => v.push(t("Screen Sharing", "The script asks macOS to start Screen Sharing with the VNC password. Then click: System Settings › General › Sharing › Remote Management (or Screen Sharing): On, tick \"VNC viewers may control screen with password\"; Privacy & Security › Screen Recording and Accessibility: allow Screen Sharing / Remote Management.", "Screen Sharing shows On in System Settings.", "Since macOS 12.1 the script cannot switch everything on by itself: the clicks above are required.")),
        _ => {}
    }
    if spec.cloudflare {
        if spec.cf_manual() {
            v.push(t("Cloudflare Tunnel (by hand)", "cloudflare-tunnel.sh logs in to Cloudflare (a browser opens: pick your domain), creates the tunnel, routes the hostnames and installs the service.", "`cloudflared tunnel info` shows a connection.", "Run `bash cloudflare-tunnel.sh` again; it is safe to repeat. The credentials file ~/.cloudflared/<id>.json is the tunnel's secret."));
        } else {
            v.push(t("Cloudflare Tunnel", "The script installs cloudflared and runs it as a service with the tunnel token.", "OK: the tunnel service runs. In Neximus the tunnel turns healthy within a minute.", "If the service stops: the token may be old (Rotate token in Neximus makes the old one invalid): generate the package again."));
        }
    }
    if spec.openvpn {
        v.push(t("OpenVPN client", "The script installs OpenVPN and runs the .ovpn of this PC as a service.", &format!("OK: the VPN client runs; the PC gets {}.", if spec.vpn_ip.is_empty() { "a VPN address".to_string() } else { spec.vpn_ip.clone() }), "Check the log (Linux: journalctl -u openvpn-client@neximus; Windows: C:\\Program Files\\OpenVPN\\log; macOS: /var/log/neximus-openvpn.log). TLS errors: the .ovpn is old (re-issued or revoked)."));
    }
    v.push(t("Check from Neximus", "Back in Neximus: Remote Access › PCs › this PC › Check connection.", "A ✓ for each step: tunnel / VPN, DNS, port, SSH login, VNC / RDP.", "Each ✗ comes with a hint. Fix it on the PC and check again."));
    v
}

pub fn tutorial_md(spec: &Spec, steps: &[TStep], secrets: &[String], protected_note: &str) -> String {
    let mut s = format!("# Remote access for \"{}\"\n\nMade by Neximus Remote Access for {} · reached through {}.\n\n", spec.name, spec.os().label(), path_label(spec));
    if !protected_note.is_empty() {
        s.push_str(&format!("{protected_note}\n\n"));
    }
    if !secrets.is_empty() {
        s.push_str(&format!("> **Keep this package private.** It holds: {}. Anyone who has it can reach this PC. Delete it once the setup is done.\n\n", secrets.join(", ")));
    }
    s.push_str("## Steps\n\n");
    for (i, st) in steps.iter().enumerate() {
        s.push_str(&format!("### {}. {}\n\n{}\n\n**You should see:** {}\n\n**If it fails:** {}\n\n", i + 1, st.title, st.what, st.see, st.fail));
    }
    if spec.cloudflare && !spec.cf_rules.is_empty() {
        s.push_str("## Hostnames\n\n");
        for r in &spec.cf_rules {
            s.push_str(&format!("- `{}` → `{}`\n", r.hostname, r.service));
        }
        s.push('\n');
    }
    if spec.cloudflare && !spec.lan_subnet.is_empty() {
        s.push_str(&format!("## The whole LAN ({})\n\n{}\n\n", spec.lan_subnet, cf::WARP_NOTE));
    }
    if spec.cf_manual() {
        s.push_str(&format!("## The credentials file\n\n{}\n\n", cf::CREDENTIALS_NOTE));
    }
    s
}

pub fn path_label(spec: &Spec) -> String {
    let mut p = Vec::new();
    if spec.cloudflare {
        p.push("Cloudflare Tunnel");
    }
    if spec.openvpn {
        p.push("OpenVPN");
    }
    if spec.lan {
        p.push("the LAN");
    }
    p.join(" + ")
}

/// A self-contained HTML page of the tutorial (inline style; the Markdown subset the tutorial uses).
pub fn md_to_html(title: &str, md: &str) -> String {
    let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let inline = |t: &str| -> String {
        let mut out = String::new();
        let mut code = false;
        let mut bold = false;
        let chars: Vec<char> = t.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '`' {
                out.push_str(if code { "</code>" } else { "<code>" });
                code = !code;
            } else if !code && c == '*' && chars.get(i + 1) == Some(&'*') {
                out.push_str(if bold { "</strong>" } else { "<strong>" });
                bold = !bold;
                i += 1;
            } else {
                out.push_str(&esc(&c.to_string()));
            }
            i += 1;
        }
        if code {
            out.push_str("</code>");
        }
        if bold {
            out.push_str("</strong>");
        }
        out
    };
    let mut body = String::new();
    let mut in_list = false;
    let mut in_code = false;
    for line in md.lines() {
        if line.starts_with("```") {
            body.push_str(if in_code { "</pre>\n" } else { "<pre>" });
            in_code = !in_code;
            continue;
        }
        if in_code {
            body.push_str(&esc(line));
            body.push('\n');
            continue;
        }
        let is_item = line.starts_with("- ");
        if in_list && !is_item {
            body.push_str("</ul>\n");
            in_list = false;
        }
        if let Some(h) = line.strip_prefix("### ") {
            body.push_str(&format!("<h3>{}</h3>\n", inline(h)));
        } else if let Some(h) = line.strip_prefix("## ") {
            body.push_str(&format!("<h2>{}</h2>\n", inline(h)));
        } else if let Some(h) = line.strip_prefix("# ") {
            body.push_str(&format!("<h1>{}</h1>\n", inline(h)));
        } else if let Some(q) = line.strip_prefix("> ") {
            body.push_str(&format!("<blockquote>{}</blockquote>\n", inline(q)));
        } else if let Some(item) = line.strip_prefix("- ") {
            if !in_list {
                body.push_str("<ul>\n");
                in_list = true;
            }
            body.push_str(&format!("<li>{}</li>\n", inline(item)));
        } else if !line.trim().is_empty() {
            body.push_str(&format!("<p>{}</p>\n", inline(line)));
        }
    }
    if in_list {
        body.push_str("</ul>\n");
    }
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>\n<style>\n:root {{ color-scheme: light dark; --bg: light-dark(#f6f8fc, #01030a); --fg: light-dark(#0f172a, #e6edfa); --muted: light-dark(#475569, #a3b2cc); --card: light-dark(#ffffff, #0a1426); --line: light-dark(#d5deec, #1c2f52); --accent: light-dark(#1d4ed8, #6ea2ff); }}\nbody {{ margin: 0; padding: 24px 16px; background: var(--bg); color: var(--fg); font: 15px/1.55 system-ui, sans-serif; }}\nmain {{ max-width: 760px; margin: 0 auto; }}\nh1 {{ color: var(--accent); font-size: 1.6em; }} h2 {{ border-bottom: 1px solid var(--line); padding-bottom: 4px; margin-top: 1.6em; }}\nh3 {{ background: var(--card); border: 1px solid var(--line); border-radius: 10px; padding: 8px 12px; }}\ncode, pre {{ font-family: ui-monospace, monospace; background: var(--card); border: 1px solid var(--line); border-radius: 6px; padding: 1px 5px; overflow-wrap: anywhere; }}\npre {{ padding: 10px; overflow-x: auto; }}\nblockquote {{ margin: 0; padding: 10px 14px; border-left: 4px solid #e11d48; background: var(--card); border-radius: 6px; }}\np {{ color: var(--fg); }} strong {{ color: var(--accent); }}\n</style></head>\n<body><main>\n{}</main></body></html>\n",
        esc(title),
        body
    )
}

/// The whole package of a PC.
pub fn build(spec: &Spec, protected_note: &str) -> Result<Package, String> {
    spec.check()?;
    let os = spec.os();
    let mut files: Vec<(String, String, u32)> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let script = match os {
        Os::Linux => linux_script(spec),
        Os::Windows => windows_script(spec),
        Os::Mac => mac_script(spec),
        Os::Docker => docker_compose(spec),
    };
    if spec.cloudflare {
        if spec.cf_manual() {
            let name = if spec.cf_tunnel_name.is_empty() { spec.slug.clone() } else { spec.cf_tunnel_name.clone() };
            let networks: Vec<String> = if spec.lan_subnet.is_empty() { Vec::new() } else { vec![spec.lan_subnet.clone()] };
            files.push(("cloudflare-tunnel.sh".into(), cf::manual_script(&name, &spec.cf_rules, &networks), 0o755));
            files.push(("config.yml".into(), cf::config_yml("<TUNNEL-ID>", "/etc/cloudflared/<TUNNEL-ID>.json", &spec.cf_rules, !networks.is_empty()), 0o644));
            if os == Os::Docker {
                files.push(("cloudflared/config.yml".into(), cf::config_yml("<TUNNEL-ID>", "/etc/cloudflared/<TUNNEL-ID>.json", &spec.cf_rules, !networks.is_empty()), 0o644));
            }
        } else {
            secrets.push("the Cloudflare tunnel token".into());
            if os == Os::Docker {
                files.push((".env".into(), format!("TUNNEL_TOKEN={}\n", spec.cf_token), 0o600));
            }
        }
    }
    if spec.openvpn {
        files.push((ovpn_name(spec), spec.ovpn.clone(), 0o600));
        secrets.push("the VPN key of this PC".into());
        if !spec.ovpn_user.is_empty() {
            secrets.push("the VPN password".into());
            if os == Os::Docker {
                files.push(("vpn.auth".into(), format!("{}\n{}\n", spec.ovpn_user, spec.ovpn_password), 0o600));
            }
        }
    }
    if spec.desktop() == Desktop::Vnc && !spec.vnc_password.is_empty() && os != Os::Docker {
        secrets.push("the VNC password".into());
    }
    let steps = steps(spec);
    let tutorial = tutorial_md(spec, &steps, &secrets, protected_note);
    let readme_html = md_to_html(&format!("Remote access for {}", spec.name), &tutorial);
    Ok(Package { script_name: os.script_name().into(), script, files, steps, tutorial, readme_html, secrets })
}

/// The .zip of a package.
pub fn zip(pkg: &Package, unix_time: i64) -> Vec<u8> {
    let mut entries = vec![super::zip::Entry::new(&pkg.script_name, pkg.script.as_bytes(), if pkg.script_name.ends_with(".sh") { 0o755 } else { 0o644 })];
    for (name, content, mode) in &pkg.files {
        entries.push(super::zip::Entry::new(name, content.as_bytes(), *mode));
    }
    entries.push(super::zip::Entry::new("README.md", pkg.tutorial.as_bytes(), 0o644));
    entries.push(super::zip::Entry::new("README.html", pkg.readme_html.as_bytes(), 0o644));
    super::zip::write(&entries, unix_time)
}

// ---------- the saved PC ----------

/// The JSON of a PC in "access_pcs" (no secret in it: the VNC password is encrypted).
pub fn pc_json(id: &str, spec: &Spec, extra: Value) -> Value {
    let mut v = json!({
        "id": id,
        "name": spec.name,
        "slug": spec.slug,
        "os": spec.os().key(),
        "cloudflare": spec.cloudflare,
        "openvpn": spec.openvpn,
        "lan": spec.lan,
        "ssh": spec.ssh,
        "desktop": spec.desktop().key(),
        "web": spec.web,
        "lanSubnet": spec.lan_subnet,
        "user": spec.user,
        "rules": spec.cf_rules.iter().map(Rule::to_json).collect::<Vec<_>>(),
        "vpnIp": spec.vpn_ip,
    });
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        for (k, x) in e {
            o.insert(k.clone(), x.clone());
        }
    }
    v
}

/// The spec of a saved PC (secrets left empty).
pub fn spec_of(v: &Value) -> Spec {
    let s = |k: &str| super::s(v, k).to_string();
    Spec {
        name: s("name"),
        slug: s("slug"),
        os: Some(Os::from_key(&s("os"))),
        cloudflare: super::b(v, "cloudflare"),
        openvpn: super::b(v, "openvpn"),
        lan: super::b(v, "lan"),
        ssh: super::b(v, "ssh"),
        desktop: Some(Desktop::from_key(&s("desktop"))),
        web: v["web"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|p| p as u16)).collect()).unwrap_or_default(),
        lan_subnet: s("lanSubnet"),
        user: s("user"),
        cf_rules: v["rules"].as_array().map(|a| a.iter().map(Rule::from_json).collect()).unwrap_or_default(),
        vpn_ip: s("vpnIp"),
        ..Default::default()
    }
}
