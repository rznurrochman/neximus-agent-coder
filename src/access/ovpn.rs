//! OpenVPN: a server profile (a VPS of the "servers" collection, its PKI and options), the files it writes on the
//! server, the deploy over SSH as steps (shown first as a dry run), the same as one exportable install script,
//! client .ovpn files with inline certificates, the CRL, and the status file of the server.
use super::pki;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CONF_DIR: &str = "/etc/openvpn/server";
pub const STATUS_FILE: &str = "/run/openvpn-server/status.log";
pub const UNIT: &str = "openvpn-server@server";
pub const CIPHERS: &str = "AES-256-GCM:CHACHA20-POLY1305";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Client {
    pub cn: String,
    /// "pc" (a target PC) or "device" (one of the user's own machines)
    pub kind: String,
    pub pc_id: String,
    pub serial: String,
    pub cert: String,
    /// the private key, encrypted with crate::secrets
    pub key_enc: String,
    /// a fixed VPN address ("" = from the pool)
    pub fixed_ip: String,
    /// LAN networks behind this client (iroute)
    pub lan: Vec<String>,
    pub revoked: bool,
    pub revoked_at: i64,
    pub created_at: String,
    pub not_after: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct User {
    pub name: String,
    pub salt: String,
    pub hash: String,
}

/// A VPN server (the "access_vpn" collection).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// the saved SSH server it is deployed to
    pub server_id: String,
    /// the address clients connect to (the VPS's public name or IP)
    pub host: String,
    /// "udp" or "tcp"
    pub proto: String,
    pub port: u16,
    /// the VPN network, e.g. 10.8.0.0/24
    pub subnet: String,
    /// "split" (only the VPN and the chosen LANs) or "full" (all traffic, DNS pushed)
    pub mode: String,
    /// LAN routes pushed to clients in split mode (besides the LANs behind clients)
    pub routes: Vec<String>,
    pub dns: Vec<String>,
    pub client_to_client: bool,
    /// username / password as a second factor
    pub userpass: bool,
    pub key_kind: String,
    pub days: u32,
    pub ca_cert: String,
    pub ca_key_enc: String,
    pub server_cert: String,
    pub server_key_enc: String,
    pub server_cn: String,
    pub tls_crypt_enc: String,
    pub crl: String,
    pub crl_number: u64,
    pub clients: Vec<Client>,
    pub users: Vec<User>,
    pub deployed_at: String,
    pub created_at: String,
}

impl Default for Profile {
    fn default() -> Profile {
        Profile {
            id: String::new(),
            name: String::new(),
            server_id: String::new(),
            host: String::new(),
            proto: "udp".into(),
            port: 1194,
            subnet: "10.8.0.0/24".into(),
            mode: "split".into(),
            routes: Vec::new(),
            dns: vec!["1.1.1.1".into(), "9.9.9.9".into()],
            client_to_client: true,
            userpass: false,
            key_kind: "ec".into(),
            days: 825,
            ca_cert: String::new(),
            ca_key_enc: String::new(),
            server_cert: String::new(),
            server_key_enc: String::new(),
            server_cn: "server".into(),
            tls_crypt_enc: String::new(),
            crl: String::new(),
            crl_number: 1,
            clients: Vec::new(),
            users: Vec::new(),
            deployed_at: String::new(),
            created_at: String::new(),
        }
    }
}

impl Profile {
    pub fn from_json(v: &Value) -> Profile {
        serde_json::from_value(v.clone()).unwrap_or_default()
    }
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    pub fn tcp(&self) -> bool {
        self.proto == "tcp"
    }
    pub fn full(&self) -> bool {
        self.mode == "full"
    }
    pub fn active_clients(&self) -> impl Iterator<Item = &Client> {
        self.clients.iter().filter(|c| !c.revoked)
    }
    /// The VPN address of the server (the first of the subnet).
    pub fn server_ip(&self) -> String {
        nth_ip(&self.subnet, 1).unwrap_or_default()
    }
    /// The next free fixed address (from .10 up).
    pub fn next_ip(&self) -> Option<String> {
        let used: Vec<&str> = self.clients.iter().filter(|c| !c.revoked).map(|c| c.fixed_ip.as_str()).collect();
        let (_, prefix) = super::parse_cidr(&self.subnet)?;
        let size = 1u32 << (32 - prefix as u32);
        (10..size.saturating_sub(1)).filter_map(|i| nth_ip(&self.subnet, i)).find(|ip| !used.contains(&ip.as_str()))
    }
    /// LAN networks behind clients (each with the client CN).
    pub fn client_lans(&self) -> Vec<(String, String)> {
        self.active_clients().flat_map(|c| c.lan.iter().map(move |l| (c.cn.clone(), l.clone()))).collect()
    }
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Give the VPN a name.".into());
        }
        if self.host.trim().is_empty() {
            return Err("The address clients connect to is empty (the VPS's public name or IP).".into());
        }
        if !matches!(self.proto.as_str(), "udp" | "tcp") {
            return Err("The protocol is UDP or TCP.".into());
        }
        if self.port == 0 {
            return Err("The port is 1-65535.".into());
        }
        let (_, prefix) = super::parse_cidr(&self.subnet).ok_or("The VPN network must look like 10.8.0.0/24.")?;
        if !(16..=29).contains(&prefix) {
            return Err("The VPN network must be a /16 to a /29.".into());
        }
        Ok(())
    }
}

/// The n-th address of a network.
pub fn nth_ip(cidr: &str, n: u32) -> Option<String> {
    let net = super::network_of(cidr)?;
    let base: std::net::Ipv4Addr = net.parse().ok()?;
    Some(std::net::Ipv4Addr::from(u32::from(base).wrapping_add(n)).to_string())
}

fn route_line(cidr: &str) -> Option<String> {
    let (_, p) = super::parse_cidr(cidr)?;
    Some(format!("{} {}", super::network_of(cidr)?, super::netmask(p)))
}

// ---------- server files ----------

pub fn server_conf(p: &Profile) -> String {
    let (_, prefix) = super::parse_cidr(&p.subnet).unwrap_or(([10, 8, 0, 0], 24));
    let mut c = String::new();
    c.push_str("# OpenVPN server made by Neximus Remote Access\n");
    c.push_str(&format!("port {}\nproto {}\ndev tun\ntopology subnet\n", p.port, if p.tcp() { "tcp" } else { "udp" }));
    c.push_str(&format!("server {} {}\n", super::network_of(&p.subnet).unwrap_or_default(), super::netmask(prefix)));
    c.push_str(&format!("ca {CONF_DIR}/ca.crt\ncert {CONF_DIR}/server.crt\nkey {CONF_DIR}/server.key\ndh none\n"));
    if p.key_kind == "ec" {
        c.push_str("ecdh-curve prime256v1\n");
    }
    c.push_str(&format!("tls-crypt {CONF_DIR}/tc.key\ncrl-verify {CONF_DIR}/crl.pem\n"));
    c.push_str(&format!("data-ciphers {CIPHERS}\ntls-version-min 1.2\nauth SHA256\nremote-cert-tls client\n"));
    c.push_str(&format!("client-config-dir {CONF_DIR}/ccd\n"));
    c.push_str("keepalive 10 120\npersist-key\npersist-tun\n");
    c.push_str(&format!("status {STATUS_FILE} 10\nstatus-version 2\n"));
    if p.client_to_client {
        c.push_str("client-to-client\n");
    }
    if p.full() {
        c.push_str("push \"redirect-gateway def1 bypass-dhcp\"\n");
        for d in &p.dns {
            c.push_str(&format!("push \"dhcp-option DNS {d}\"\n"));
        }
        c.push_str("push \"block-outside-dns\"\n");
    } else {
        for r in &p.routes {
            if let Some(l) = route_line(r) {
                c.push_str(&format!("push \"route {l}\"\n"));
            }
        }
    }
    // LANs behind clients: the kernel route on the server, iroute in the client's ccd file, pushed to the others
    let mut seen: Vec<String> = Vec::new();
    for (_, lan) in p.client_lans() {
        if seen.contains(&lan) {
            continue;
        }
        seen.push(lan.clone());
        if let Some(l) = route_line(&lan) {
            c.push_str(&format!("route {l}\n"));
            if !p.full() {
                c.push_str(&format!("push \"route {l}\"\n"));
            }
        }
    }
    if p.userpass {
        c.push_str(&format!("script-security 2\nauth-user-pass-verify {CONF_DIR}/checkpass.sh via-file\n"));
    }
    if !p.tcp() {
        c.push_str("explicit-exit-notify 1\n");
    }
    c.push_str("verb 3\n");
    c
}

/// The client-config-dir file of a client ("" when it needs none).
pub fn ccd(p: &Profile, c: &Client) -> String {
    let (_, prefix) = super::parse_cidr(&p.subnet).unwrap_or(([10, 8, 0, 0], 24));
    let mut out = String::new();
    if !c.fixed_ip.is_empty() {
        out.push_str(&format!("ifconfig-push {} {}\n", c.fixed_ip, super::netmask(prefix)));
    }
    for lan in &c.lan {
        if let Some(l) = route_line(lan) {
            out.push_str(&format!("iroute {l}\n"));
            // the PC does not need a route to its own LAN through the VPN
            out.push_str(&format!("push-remove \"route {}\"\n", super::network_of(lan).unwrap_or_default()));
        }
    }
    out
}

pub const CHECKPASS: &str = r#"#!/bin/sh
# OpenVPN auth-user-pass-verify (via-file), made by Neximus: $1 holds the username (line 1) and the password (line 2).
# users.txt lines: name:salt:sha256(salt:password)
users=${NEXIMUS_OVPN_USERS:-/etc/openvpn/server/users.txt}
user=$(sed -n 1p "$1")
pass=$(sed -n 2p "$1")
case "$user" in ''|*[!A-Za-z0-9._-]*) exit 1 ;; esac
line=$(awk -F: -v u="$user" '$1 == u { print; exit }' "$users")
[ -n "$line" ] || exit 1
salt=$(printf '%s' "$line" | cut -d: -f2)
want=$(printf '%s' "$line" | cut -d: -f3)
got=$(printf '%s:%s' "$salt" "$pass" | sha256sum | cut -d' ' -f1)
[ "$got" = "$want" ] && exit 0
exit 1
"#;

/// A users.txt entry: a random salt and sha256(salt:password).
pub fn user_entry(name: &str, password: &str) -> Result<User, String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("A username is letters, digits, . _ or -.".into());
    }
    if password.contains('\n') || password.is_empty() {
        return Err("Type a password (one line).".into());
    }
    let salt = super::hex(&super::random(12));
    Ok(User { name: name.to_string(), hash: hash_password(&salt, password), salt })
}

pub fn hash_password(salt: &str, password: &str) -> String {
    super::hex(&openssl::sha::sha256(format!("{salt}:{password}").as_bytes()))
}

pub fn users_file(p: &Profile) -> String {
    p.users.iter().map(|u| format!("{}:{}:{}\n", u.name, u.salt, u.hash)).collect()
}

/// The decrypted secrets the server needs (never the CA key).
pub struct ServerSecrets {
    pub server_key: String,
    pub tls_crypt: String,
}

/// A file to write on the server: (path, content, mode).
pub type File = (String, String, u32);

pub fn server_files(p: &Profile, sec: &ServerSecrets) -> Vec<File> {
    let mut out: Vec<File> = vec![
        (format!("{CONF_DIR}/ca.crt"), p.ca_cert.clone(), 0o644),
        (format!("{CONF_DIR}/server.crt"), p.server_cert.clone(), 0o644),
        (format!("{CONF_DIR}/server.key"), sec.server_key.clone(), 0o600),
        (format!("{CONF_DIR}/tc.key"), sec.tls_crypt.clone(), 0o600),
        (format!("{CONF_DIR}/crl.pem"), p.crl.clone(), 0o644),
        (format!("{CONF_DIR}/server.conf"), server_conf(p), 0o644),
    ];
    for c in p.active_clients() {
        let text = ccd(p, c);
        if !text.is_empty() {
            out.push((format!("{CONF_DIR}/ccd/{}", c.cn), text, 0o644));
        }
    }
    if p.userpass {
        out.push((format!("{CONF_DIR}/checkpass.sh"), CHECKPASS.to_string(), 0o755));
        out.push((format!("{CONF_DIR}/users.txt"), users_file(p), 0o600));
    }
    out
}

/// One step of the deploy: a root shell script (sh) run on the server.
#[derive(Clone, Debug)]
pub struct Step {
    pub title: String,
    pub script: String,
}

pub const INSTALL: &str = r#"if command -v openvpn >/dev/null 2>&1; then echo "OpenVPN is installed: $(openvpn --version | head -n1)"; exit 0; fi
if command -v apt-get >/dev/null 2>&1; then export DEBIAN_FRONTEND=noninteractive; apt-get update -q && apt-get install -y -q openvpn
elif command -v dnf >/dev/null 2>&1; then dnf install -y openvpn || { dnf install -y epel-release && dnf install -y openvpn; }
elif command -v yum >/dev/null 2>&1; then yum install -y epel-release; yum install -y openvpn
elif command -v pacman >/dev/null 2>&1; then pacman -Sy --noconfirm --needed openvpn
elif command -v zypper >/dev/null 2>&1; then zypper -n install openvpn
elif command -v apk >/dev/null 2>&1; then apk add openvpn
else echo "No known package manager: install openvpn by hand."; exit 1; fi
openvpn --version | head -n1"#;

pub fn forwarding_script() -> String {
    "echo 'net.ipv4.ip_forward = 1' > /etc/sysctl.d/99-neximus-openvpn.conf\nsysctl -w net.ipv4.ip_forward=1".into()
}

/// The NAT rules (a oneshot systemd unit, so they come back after a reboot) and the open port, with what the server
/// uses: firewalld, ufw, nftables or iptables.
pub fn firewall_script(p: &Profile) -> String {
    let proto = if p.tcp() { "tcp" } else { "udp" };
    let port = p.port;
    let net = super::norm_cidr(&p.subnet).unwrap_or_else(|| "10.8.0.0/24".into());
    let mut lans: Vec<String> = p.client_lans().into_iter().map(|(_, l)| l).collect();
    lans.dedup();
    format!(
        r#"IFACE=$(ip -4 route show default | awk '{{for (i = 1; i < NF; i++) if ($i == "dev") {{ print $(i+1); exit }}}}')
[ -n "$IFACE" ] || {{ echo "No default route: cannot find the public interface."; exit 1; }}
echo "Public interface: $IFACE"
cat > {CONF_DIR}/nat.sh <<EOF
#!/bin/sh
# NAT of the VPN network {net} (made by Neximus)
if command -v nft >/dev/null 2>&1; then
  nft delete table ip neximus_ovpn 2>/dev/null
  nft add table ip neximus_ovpn
  nft 'add chain ip neximus_ovpn post {{ type nat hook postrouting priority 100 ; }}'
  nft add rule ip neximus_ovpn post ip saddr {net} oifname "$IFACE" masquerade
  nft 'add chain ip neximus_ovpn fwd {{ type filter hook forward priority -10 ; }}'
  nft add rule ip neximus_ovpn fwd iifname "tun*" accept
  nft add rule ip neximus_ovpn fwd oifname "tun*" ct state related,established accept
  nft 'add chain ip neximus_ovpn in {{ type filter hook input priority -10 ; }}'
  nft add rule ip neximus_ovpn in {proto} dport {port} accept
else
  iptables -t nat -C POSTROUTING -s {net} -o "$IFACE" -j MASQUERADE 2>/dev/null || iptables -t nat -A POSTROUTING -s {net} -o "$IFACE" -j MASQUERADE
  iptables -C FORWARD -i tun+ -j ACCEPT 2>/dev/null || iptables -I FORWARD -i tun+ -j ACCEPT
  iptables -C FORWARD -o tun+ -m state --state RELATED,ESTABLISHED -j ACCEPT 2>/dev/null || iptables -I FORWARD -o tun+ -m state --state RELATED,ESTABLISHED -j ACCEPT
  iptables -C INPUT -p {proto} --dport {port} -j ACCEPT 2>/dev/null || iptables -I INPUT -p {proto} --dport {port} -j ACCEPT
fi
EOF
chmod 755 {CONF_DIR}/nat.sh
cat > /etc/systemd/system/neximus-openvpn-nat.service <<EOF
[Unit]
Description=NAT for the OpenVPN server (Neximus)
After=network-online.target
Wants=network-online.target
Before={UNIT}.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart={CONF_DIR}/nat.sh

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
if systemctl is-active --quiet firewalld; then
  echo "firewalld: opening {port}/{proto} and masquerading"
  firewall-cmd --permanent --add-port={port}/{proto}
  firewall-cmd --permanent --add-masquerade
  firewall-cmd --permanent --zone=trusted --add-interface=tun0
  firewall-cmd --reload
elif command -v ufw >/dev/null 2>&1 && ufw status | grep -q 'Status: active'; then
  echo "ufw: opening {port}/{proto} and allowing forwarding"
  ufw allow {port}/{proto}
  sed -i 's/^DEFAULT_FORWARD_POLICY=.*/DEFAULT_FORWARD_POLICY="ACCEPT"/' /etc/default/ufw
  ufw reload
  systemctl enable --now neximus-openvpn-nat.service
else
  systemctl enable --now neximus-openvpn-nat.service
fi
systemctl restart neximus-openvpn-nat.service 2>/dev/null || true
echo "NAT ready for {net}{lan_note}""#,
        lan_note = if lans.is_empty() { String::new() } else { format!(" (LANs behind clients: {})", lans.join(", ")) }
    )
}

pub fn service_script() -> String {
    format!("mkdir -p /run/openvpn-server\nsystemctl enable {UNIT}\nsystemctl restart {UNIT}\nsleep 2\nsystemctl is-active {UNIT} && echo 'The VPN server runs.' || {{ journalctl -u {UNIT} -n 30 --no-pager; exit 1; }}")
}

/// Writes the files (here-documents) into place: the same in a step and in the exported script.
pub fn write_files_script(files: &[File]) -> String {
    let mut s = format!("mkdir -p {CONF_DIR}/ccd\nchmod 755 {CONF_DIR}\n");
    for (path, content, mode) in files {
        let mark = "NEXIMUS_EOF";
        s.push_str(&format!("cat > {} <<'{mark}'\n{}{}{mark}\nchmod {:o} {}\n", super::sq(path), content, if content.ends_with('\n') { "" } else { "\n" }, mode, super::sq(path)));
    }
    s
}

/// The deploy, step by step.
pub fn steps(p: &Profile, files: &[File]) -> Vec<Step> {
    vec![
        Step { title: "Check the server".into(), script: "uname -sr\n. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\"\ncommand -v systemctl >/dev/null || { echo 'This server has no systemd.'; exit 1; }\nip -4 route show default | head -n1".into() },
        Step { title: "Install OpenVPN".into(), script: INSTALL.into() },
        Step { title: "Write the configuration".into(), script: write_files_script(files) },
        Step { title: "Turn on IP forwarding".into(), script: forwarding_script() },
        Step { title: format!("NAT and the firewall ({}/{})", p.port, p.proto), script: firewall_script(p) },
        Step { title: "Start the VPN service".into(), script: service_script() },
    ]
}

/// Everything in one script to run as root on the server (the export).
pub fn install_script(p: &Profile, files: &[File]) -> String {
    let mut s = format!(
        "#!/bin/sh\n# OpenVPN server \"{}\" made by Neximus Remote Access. Run as root on the server: sudo sh {}\n# It holds the server key and the tls-crypt key: keep it private, delete it after use.\nset -e\n[ \"$(id -u)\" = 0 ] || {{ echo 'Run it as root (sudo sh ...).'; exit 1; }}\n\n",
        p.name,
        "openvpn-server-install.sh"
    );
    for (i, st) in steps(p, files).iter().enumerate() {
        s.push_str(&format!("echo '== {}. {} =='\n(\n{}\n)\n\n", i + 1, st.title.replace('\'', ""), st.script));
    }
    s.push_str(&format!("echo 'Done. Status: systemctl status {UNIT}'\n"));
    s
}

// ---------- clients ----------

pub struct ClientSecrets {
    pub key: String,
    pub tls_crypt: String,
}

/// A .ovpn with everything inline.
pub fn client_ovpn(p: &Profile, c: &Client, sec: &ClientSecrets) -> String {
    let mut o = String::new();
    o.push_str(&format!("# {} on the VPN \"{}\" (made by Neximus Remote Access). It holds a private key: keep it private.\n", c.cn, p.name));
    o.push_str(&format!("client\ndev tun\nproto {}\nremote {} {}\n", if p.tcp() { "tcp" } else { "udp" }, p.host, p.port));
    o.push_str("resolv-retry infinite\nnobind\npersist-key\npersist-tun\nremote-cert-tls server\n");
    o.push_str(&format!("verify-x509-name {} name\n", p.server_cn));
    o.push_str(&format!("data-ciphers {CIPHERS}\ntls-version-min 1.2\nauth SHA256\n"));
    if p.userpass {
        o.push_str("auth-user-pass\nauth-nocache\n");
    }
    o.push_str("verb 3\n");
    o.push_str(&format!("<ca>\n{}</ca>\n", ensure_nl(&p.ca_cert)));
    o.push_str(&format!("<cert>\n{}</cert>\n", ensure_nl(&c.cert)));
    o.push_str(&format!("<key>\n{}</key>\n", ensure_nl(&sec.key)));
    o.push_str(&format!("<tls-crypt>\n{}</tls-crypt>\n", ensure_nl(&sec.tls_crypt)));
    o
}

fn ensure_nl(t: &str) -> String {
    if t.ends_with('\n') { t.to_string() } else { format!("{t}\n") }
}

/// A client CN: letters, digits, dot, dash, underscore.
pub fn valid_cn(cn: &str) -> bool {
    !cn.is_empty() && cn.len() <= 64 && cn.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && cn != "server"
}

/// Revoked serials with their time, for the CRL.
pub fn revoked_list(p: &Profile) -> Vec<(String, i64)> {
    p.clients.iter().filter(|c| c.revoked && !c.serial.is_empty()).map(|c| (c.serial.clone(), c.revoked_at.max(1))).collect()
}

/// A new CRL of the revoked clients (valid 3650 days: OpenVPN refuses every client once it is out of date).
pub fn make_crl(p: &mut Profile, ca_key: &str) -> Result<(), String> {
    p.crl_number += 1;
    p.crl = pki::crl(&p.ca_cert, ca_key, &revoked_list(p), p.crl_number, 3650)?;
    Ok(())
}

/// The commands that push a new CRL and the ccd files (the server reads crl.pem at each connection; no restart).
pub fn push_crl_script(p: &Profile) -> String {
    let mut files: Vec<File> = vec![(format!("{CONF_DIR}/crl.pem"), p.crl.clone(), 0o644)];
    for c in p.active_clients() {
        let t = ccd(p, c);
        if !t.is_empty() {
            files.push((format!("{CONF_DIR}/ccd/{}", c.cn), t, 0o644));
        }
    }
    let mut s = write_files_script(&files);
    for c in p.clients.iter().filter(|c| c.revoked) {
        s.push_str(&format!("rm -f {}\n", super::sq(&format!("{CONF_DIR}/ccd/{}", c.cn))));
    }
    s
}

// ---------- status ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Connected {
    pub cn: String,
    pub real: String,
    pub virt: String,
    pub rx: u64,
    pub tx: u64,
    pub since: String,
}

/// The connected clients of a status file (status-version 1, 2 or 3).
pub fn parse_status(text: &str) -> Vec<Connected> {
    let mut out = Vec::new();
    let mut header: Vec<String> = Vec::new();
    let v1 = text.contains("OpenVPN CLIENT LIST");
    let mut in_v1_list = false;
    for line in text.lines() {
        let sep = if line.contains('\t') && !line.contains(',') { '\t' } else { ',' };
        let f: Vec<&str> = line.split(sep).collect();
        if v1 {
            if line.starts_with("Common Name,Real Address") {
                in_v1_list = true;
                continue;
            }
            if line.starts_with("ROUTING TABLE") || line.starts_with("GLOBAL STATS") {
                in_v1_list = false;
            }
            if line.starts_with("Virtual Address,") {
                continue;
            }
            if in_v1_list && f.len() >= 5 {
                out.push(Connected { cn: f[0].into(), real: f[1].into(), virt: String::new(), rx: f[2].parse().unwrap_or(0), tx: f[3].parse().unwrap_or(0), since: f[4].into() });
            } else if !in_v1_list && f.len() >= 3 && f[0].parse::<std::net::Ipv4Addr>().is_ok() {
                if let Some(c) = out.iter_mut().find(|c| c.cn == f[1] && c.real == f[2]) {
                    c.virt = f[0].into();
                }
            }
            continue;
        }
        if f.first() == Some(&"HEADER") && f.get(1) == Some(&"CLIENT_LIST") {
            header = f[2..].iter().map(|s| s.to_string()).collect();
            continue;
        }
        if f.first() == Some(&"CLIENT_LIST") {
            let col = |name: &str| header.iter().position(|h| h == name).and_then(|i| f.get(i + 1)).map(|s| s.to_string()).unwrap_or_default();
            let fixed = |i: usize| f.get(i).map(|s| s.to_string()).unwrap_or_default();
            let has = !header.is_empty();
            out.push(Connected {
                cn: if has { col("Common Name") } else { fixed(1) },
                real: if has { col("Real Address") } else { fixed(2) },
                virt: if has { col("Virtual Address") } else { fixed(3) },
                rx: (if has { col("Bytes Received") } else { fixed(5) }).parse().unwrap_or(0),
                tx: (if has { col("Bytes Sent") } else { fixed(6) }).parse().unwrap_or(0),
                since: if has { col("Connected Since") } else { fixed(7) },
            });
        }
    }
    out
}

/// "1.2 MB"
pub fn bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", units[i]) }
}

/// How the deploy runs a root script over SSH: as root, with `sudo -S` (the saved password on stdin), or `sudo -n`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Elevate {
    Root,
    SudoPassword,
    SudoNoPassword,
}

/// The command line that runs `script_path` as root.
pub fn root_command(how: Elevate, script_path: &str) -> String {
    match how {
        Elevate::Root => format!("sh {}", super::sq(script_path)),
        Elevate::SudoPassword => format!("sudo -S -p '' sh {}", super::sq(script_path)),
        Elevate::SudoNoPassword => format!("sudo -n sh {}", super::sq(script_path)),
    }
}
