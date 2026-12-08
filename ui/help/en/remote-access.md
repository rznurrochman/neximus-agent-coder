# Remote Access

Reach a PC that has no public IP address (behind a home router, a mobile network or a company firewall) and connect
to it from Neximus: through a Cloudflare Tunnel, through your own OpenVPN server on a VPS, or on the LAN. Neximus
writes one setup script and a numbered tutorial for the target PC, then opens SSH, VNC, RDP and web pages on it.

## What you need

| For | Program | Check |
|---|---|---|
| Cloudflare Tunnel (on this machine: `cloudflared access`, quick tunnels) | `cloudflared` | [cloudflared](action:help.open:dep:cloudflared) |
| Connect VPN from this machine, OpenVPN config checks | `openvpn` | [OpenVPN](action:help.open:dep:openvpn) |
| Connect VPN without sudo (NetworkManager) | networkmanager-openvpn | [NetworkManager OpenVPN](action:help.open:dep:networkmanager-openvpn) |
| RDP (Windows, GNOME, KDE, xrdp) | FreeRDP (`xfreerdp3`, `sdl-freerdp3`, `wlfreerdp`, `xfreerdp`) | [FreeRDP](action:help.open:dep:freerdp) |
| Optional, on a Linux *target* PC (the script installs them) | x11vnc, wayvnc, TigerVNC | [x11vnc](action:help.open:dep:x11vnc), [wayvnc](action:help.open:dep:wayvnc), [TigerVNC](action:help.open:dep:tigervnc) |

Also, depending on the path you choose:

- **Cloudflare Tunnel:** a Cloudflare account with a domain (a zone) on it. The free plan is enough. With an **API
  token** Neximus creates everything itself; without one it writes a script that you run by hand.
- **OpenVPN:** a VPS with a public IP address, saved in the [SSH menu](action:help.open:tutorial:ssh), that you can log
  in to as root or as a user with `sudo`.
- **LAN only:** the PC and this machine on the same network.

The VNC viewer is built into Neximus. RDP opens FreeRDP in its own window.

[Open Remote Access](action:nav.access)

## The menu

At the top, a summary row: the number of **PCs**, the tunnels (healthy / total), the VPN servers and their connected
clients, the saved connections, and a chip per tool: **cloudflared**, **openvpn**, **FreeRDP**, **NM-OpenVPN** with
✓ or ✗. Click a ✗ chip to open **Help › Dependencies** with the install command for your distro.

| Tab | What it is |
|---|---|
| **PCs** | The target PCs: the wizard (**+ New PC**), the package of each PC, **Check connection**, and the buttons that open SSH, VNC / RDP and web pages |
| **Cloudflare Tunnel** | The API token, the account and zone, the tunnels with their live status, and the manual (no token) config |
| **OpenVPN** | Your VPN servers: the PKI, the deploy to the VPS, the clients (target PCs and your own devices), revoking, the status |
| **VNC / RDP** | The saved connections and the VNC sessions in tabs |

The **+ New tunnel** button of the top bar opens **+ New tunnel** in the **Cloudflare Tunnel** tab.

On a narrow window (a phone-size window), the tabs, the forms and the session toolbar wrap onto several lines; the
list and the screen of **VNC / RDP** are shown one over the other.

## Which path to choose

| Path | Good for | You need |
|---|---|---|
| **Cloudflare Tunnel** | No server of your own, nothing to open on the router; SSH, RDP, VNC and web pages each get a hostname | A domain on Cloudflare |
| **OpenVPN client** | One private network for all your PCs (fixed VPN addresses), a whole LAN behind a PC | A VPS |
| **LAN** | PCs at home or at the office, from the same network | Nothing else |
| **Cloudflare + OpenVPN** | Two independent ways in: if one fails the other still works | Both |

You can tick several paths for one PC.

## Cloudflare Tunnel with an API token (recommended)

### 1. Make the API token

1. In the Cloudflare dashboard open **My Profile › API Tokens › Create Token › Create Custom Token**.
2. Add these permissions (the same list is shown in Neximus, in the **API token** card):

   | Where | Permission | What for |
   |---|---|---|
   | Account | Cloudflare Tunnel: Edit | create, configure, rotate and delete tunnels |
   | Zone | DNS: Edit | the CNAME records of the hostnames (pick the zones, or All zones) |
   | Account | Access: Apps and Policies: Edit | optional: a login in front of a hostname (emails, an email domain, one-time PIN) |
   | Account | Access: Organizations, Identity Providers, and Groups: Edit | optional: turns on the one-time PIN login method once |
   | Account | Zero Trust: Read | WARP private network routes (a whole LAN through the tunnel) |

3. Under **Account Resources** pick your account, under **Zone Resources** your zone(s), then **Continue to summary ›
   Create Token**, and copy the token.
4. In Neximus open **Remote Access › Cloudflare Tunnel** and click **Set token…**. Paste the token and click **OK**.
   *You should see:* the card says the token is saved and valid, and the **Account** and **Zone** lists fill in.
5. Pick the **Account** and the **Zone** (your domain).

*If it fails:* *Authentication error (10000)* means the token is wrong or expired: make a new one. A zone missing
from the list means the token has no **DNS: Edit** right on it. The token is encrypted on this machine (the same key
as the saved passwords); **Remove** forgets it.

### 2. Hostname names and the free certificate

Each service of a PC gets its own hostname. **Hostname style** chooses how they are named:

- **Nested**: `ssh.office.example.com`, `rdp.office.example.com`, `web3000.office.example.com`. Tidy, but a second
  level under your domain: Cloudflare's free Universal SSL certificate does **not** cover it. You need an Advanced
  Certificate or Total TLS, otherwise browsers and `cloudflared access` fail with a certificate error.
- **Flat**: `office-ssh.example.com`, `office-rdp.example.com`. Covered by the free certificate. Choose this on the
  free plan.

### 3. Create a tunnel for a PC

The usual way is the PC wizard (see *Set up a target PC* below): it creates the tunnel for you. To make one by
itself:

1. Click **+ New tunnel** (top bar or Cloudflare tab).
   *You should see:* the dialog **New tunnel**.
2. Type the tunnel **Name** (for example the PC's name).
3. Add the hostnames and their services. A service is what the hostname reaches **on the target PC**:
   - SSH: `ssh://localhost:22`
   - RDP: `rdp://localhost:3389`
   - VNC: `tcp://localhost:5900`
   - a web app: `http://localhost:3000`
   Neximus adds the catch-all `http_status:404` at the end itself.
4. Optional, **LAN routes**: networks behind the PC (for example `192.168.1.0/24`) to reach through WARP (see *A
   whole LAN through the tunnel*).
5. Optional, **Access login**: emails, an email domain, and/or **One-time PIN**. Cloudflare then asks for a login
   before anyone reaches the hostname.
6. Click **OK**.
   *You should see:* the steps one by one (the tunnel, the ingress rules, DNS for each hostname, Access, WARP routes,
   the token), then the tunnel's card with the status *inactive* until the PC runs it.

*If it fails:* a DNS step fails when a record with that name already exists: delete the old record in the
Cloudflare dashboard, then **Edit ingress** and save to make it again. Steps after the tunnel that fail are shown as
warnings: the tunnel itself is kept.

What Neximus makes: a remotely-managed tunnel (its configuration lives at Cloudflare), its ingress rules, a CNAME
`<hostname> → <tunnel-id>.cfargotunnel.com` per hostname, an Access application and policy per hostname when asked,
and a WARP route per LAN. The PC only needs the tunnel **token**: `cloudflared service install <token>`.

### 4. Manage tunnels

Each tunnel card shows the live status from the API: **healthy**, **degraded**, **down** or **inactive**, the number
of connections, the Cloudflare data centres (colos) it is connected to, when it was created and the cloudflared
version that runs on the PC. Click **Refresh** to read it again.

- **Edit ingress**: change the hostnames and services. Neximus writes the new rules, makes DNS records for new
  hostnames and removes those of hostnames you deleted. The PC picks it up by itself within seconds.
- **Rotate token**: a new secret for the tunnel. The old token stops working at once: generate the PC's package
  again (or run the new install command) so the PC uses the new one.
- **Copy install command**: copies `cloudflared service install <token>` (for a PC set up by hand).
- **Delete**: removes the WARP routes, the Access apps and the DNS records Neximus made for the tunnel, then the
  tunnel. Asks first.

## Cloudflare Tunnel without an API token (manual)

Use this when you do not want to give Neximus a token. You log in to Cloudflare from the target PC instead.

1. In **Cloudflare Tunnel**, click **Manual config…** (or, in the PC wizard, pick **Manual (no API token)** as the
   domain).
2. Type the tunnel name and the hostnames with their services, and the LAN routes if any.
   *You should see:* a `config.yml`, a script `cloudflare-tunnel.sh` and the notes on the credentials file.
3. On the target PC (Linux or macOS), with cloudflared installed, run `bash cloudflare-tunnel.sh`. It:
   1. runs `cloudflared tunnel login`: a browser opens; pick the zone of the hostnames;
   2. runs `cloudflared tunnel create <name>` (once) and finds the tunnel id;
   3. runs `cloudflared tunnel route dns` for each hostname (and `cloudflared tunnel route ip add` for LANs);
   4. writes `~/.cloudflared/config.yml`;
   5. installs the service (`/etc/cloudflared/config.yml` and `systemctl enable --now cloudflared` on Linux,
      `cloudflared service install` on macOS).
   *You should see:* *Done. Check with: cloudflared tunnel info …*.

*If it fails:* run the script again; each step is safe to repeat.

**The credentials file.** `cloudflared tunnel create` writes `~/.cloudflared/<TUNNEL-ID>.json`: it is the secret of
the tunnel (anyone with it can run the tunnel). Keep it on the target PC only, readable by its owner (`chmod 600`).
`cloudflared tunnel login` writes `~/.cloudflared/cert.pem`, the right to create tunnels and DNS records in that zone:
delete it once the tunnel exists if nobody else should create tunnels from that PC.

A manual tunnel does not show its live status in Neximus (that needs the API). **Check connection** still tests
DNS and the ports.

## A whole LAN through the tunnel (WARP)

With **Whole LAN** (a PC wizard service) or **LAN routes** (a tunnel), the tunnel also carries a private network
such as `192.168.1.0/24`: every device of that LAN (a printer, a NAS, another PC) is reachable, not only the PC.

1. Neximus turns on WARP routing for the tunnel and adds a route for the network (Zero Trust › Networks › Routes).
2. On the **viewer** machine (this one, a laptop, a phone) install the Cloudflare WARP client (`warp-cli` on Linux,
   or the Cloudflare One app) and enrol it in your Zero Trust organisation (`warp-cli registration new <team>`).
3. In **Zero Trust › Settings › WARP Client › Device settings › Split Tunnels**, remove the LAN range (such as
   `192.168.0.0/16`) from the **Exclude** list, or switch to **Include** mode with only that range. By default WARP
   leaves private ranges out of the tunnel.
4. Connect WARP, then reach the LAN addresses directly (`ssh 192.168.1.20`, a VNC connection with route **Direct /
   LAN**).

*If it fails:* if nothing on the LAN answers, the range is still excluded in Split Tunnels, or WARP is not enrolled
in the same organisation as the tunnel.

## OpenVPN on your own VPS

Neximus builds the whole PKI itself with OpenSSL (no easy-rsa): a CA, a server certificate, a certificate per client
(EC P-256 or RSA-3072, the validity you choose) and a tls-crypt key (a 2048-bit OpenVPN static key). The CA key is
encrypted on this machine and **never leaves it**: the server gets only its own certificate and key.

### 1. Create the VPN server

1. Save the VPS in the [SSH menu](action:nav.ssh) first and check that **Test** works.
2. In **Remote Access › OpenVPN** click **+ New VPN server**.
   *You should see:* the dialog **New VPN server**.
3. Fill in:
   - **Name**: for example *Home VPN*;
   - **SSH server**: the VPS from the SSH menu;
   - **Public address**: the name or IP address clients connect to (the VPS's host is filled in);
   - **Protocol**: **UDP 1194** (fastest) or **TCP 443** (passes most firewalls and hotel networks); the **port**
     can be changed;
   - **VPN network**: `10.8.0.0/24` by default (the server is `.1`, fixed client addresses start at `.10`);
   - **Split tunnel** (only the VPN network and the LANs you list go through the VPN) or **Full tunnel** (all
     traffic: `redirect-gateway` and the **DNS servers** are pushed to clients);
   - **Pushed LAN routes**: in split mode, other networks the clients should reach through the VPN;
   - **Client-to-client**: clients can reach each other (needed to reach target PCs from your laptop);
   - **Username/password as a second factor**: clients also need a username and password (see *Users*);
   - **Key type**: **EC P-256** (small, fast) or **RSA-3072**;
   - **Validity (days)** of the certificates.
4. Click **OK**.
   *You should see:* the server's card. The PKI is made (it takes a few seconds with RSA).

The configuration always uses `tls-crypt`, `data-ciphers AES-256-GCM:CHACHA20-POLY1305`, `tls-version-min 1.2`,
`remote-cert-tls`, a CRL (`crl-verify`) and a status file (`/run/openvpn-server/status.log`).

### 2. Deploy it to the VPS

1. On the server's card click **Deploy…**.
   *You should see:* the dry run: every step with the exact commands, and every file with its path and mode. Nothing
   has run yet.
2. Read it, then click **Run**. The steps run one by one over SSH, with a log:
   1. **Check the server** (systemd, the default route);
   2. **Install OpenVPN** (apt, dnf, yum, pacman, zypper or apk, found by itself);
   3. **Write the configuration** to `/etc/openvpn/server/` (ca.crt, server.crt, server.key, tc.key, crl.pem,
      server.conf, ccd/…, and checkpass.sh + users.txt with the second factor);
   4. **Turn on IP forwarding**;
   5. **NAT and the firewall**: with firewalld (port + masquerade), ufw (port + forwarding) or else nftables /
      iptables, in a small `neximus-openvpn-nat` service so the rules come back after a reboot;
   6. **Start the VPN service** (`openvpn-server@server`).
   *You should see:* each step turns ✓ and the last one says *The VPN server runs.*
3. Commands run as root: directly when the SSH user is root, with `sudo` (the server's saved password is given to
   sudo) or with `sudo -n` when sudo needs no password.

*If it fails:* the step stops with its output. *sudo: a password is required*: save the server's password in the SSH
menu, or allow sudo without a password. A service that does not start prints the last lines of
`journalctl -u openvpn-server@server`. Fix it and click **Run** again: the steps are safe to repeat. If your VPS
provider has its own firewall (security groups, a cloud firewall), open the VPN port (for example UDP 1194) there
too.

**Export install script** writes the same steps as one `openvpn-server-install.sh` to run as root by hand
(`sudo sh openvpn-server-install.sh`). It holds the server key and the tls-crypt key: keep it private and delete it
after use.

**Push clients** writes only the CRL, the fixed addresses (client-config-dir) and the users file on the server, without a
restart: use it after adding, revoking or re-issuing a client. A new *LAN behind a client* needs a full **Deploy…**
(the server gets a route for it).

### 3. Clients

A client is a target PC (**This PC**) or one of your own devices (**My device**: your laptop, your phone).

1. On the server's card click **+ Client**.
2. Type a **Name** (letters, digits, `.`, `-`, `_`; it becomes the certificate's name), pick **This PC** or **My
   device**.
3. Optional: a **Fixed IP** in the VPN network (the next free one is proposed).
4. Optional: **LAN behind this client**, for example `192.168.1.0/24`. The server then routes that whole network to
   this client (`iroute` + `route`), and pushes the route to the other clients. The setup script of a Linux PC turns
   on forwarding and NAT from the VPN to its LAN.
5. Click **OK**, then **Deploy…** again (or **Push clients**) so the server learns the fixed IP and the
   LAN.
   *You should see:* the client's row with its address and its expiry date.

For the target PCs you rarely do this by hand: the PC wizard makes the client for you.

Client rows:

- **Save .ovpn…**: one file with everything inline (CA, certificate, key, tls-crypt key). It holds a private key:
  keep it private.
- **Re-issue**: a new certificate and key under the same name (for example after a lost laptop or near the expiry).
  The old one is revoked.
- **Revoke**: the client can no longer connect. Neximus writes a new CRL, signed by the CA, and pushes it to the
  server (no restart needed: OpenVPN reads the CRL at each connection).
- **Connect VPN** / **Disconnect** (own devices, on this machine): see *Connect from Neximus*.

### 4. Users (the second factor)

With **Username/password as a second factor**, click **Users** on the server's card to add, change or remove a
user. The server keeps only a salted SHA-256 of each password (`users.txt`, readable by root only), checked by a
small `auth-user-pass-verify` script. Deploy again after a change. The PC wizard puts the user and password into the
PC's package, so the VPN service connects without a question.

### 5. Status

Click **Status** on the server's card. Neximus reads `/run/openvpn-server/status.log` over SSH.
*You should see:* each connected client: name, virtual (VPN) address, real address, bytes in and out, and since when.

## Set up a target PC (the wizard)

1. Open **Remote Access › PCs** and click **+ New PC**.
   *You should see:* the wizard with three parts.
2. **1. The PC**
   - **Name**: for example *Office PC*. It also makes the hostnames (`office-pc`).
   - **Target OS**: **Linux**, **Windows**, **macOS** or **Docker (any host)**.
   - Windows: the hint reminds you that only Windows **Pro / Enterprise / Education** has an RDP server. Windows
     **Home** must use **VNC** (TightVNC).
   - **Desktop user**: the account that logs in to the PC's desktop (used for SSH logins and the check).
   - **LAN address**: the PC's IP address or name on its LAN (for the LAN path and the check).
3. **2. How it is reached**: tick **Cloudflare Tunnel**, **OpenVPN client** and/or **LAN**.
   - Cloudflare: pick the **Domain (zone)** (filled from the API token), or **Manual (no API token)**; the **Hostname
     style** **Nested** or **Flat** (see above); optional **Access login** (emails, an email domain, **One-time
     PIN**).
   - OpenVPN: pick a VPN server of the **OpenVPN** tab. The fixed VPN IP the PC will get is shown.
4. **3. Services**
   - **SSH**;
   - **Remote desktop**: **None**, **VNC** or **RDP** (macOS: VNC only);
   - **Remote desktop password**: the VNC password (VNC uses only its first 8 characters: make it different from
     your login), or the RDP password of GNOME Remote Desktop. Not needed for Windows RDP (you log in with the
     Windows account);
   - **Web ports**: for example `3000, 8080` (each gets a hostname through Cloudflare);
   - **Whole LAN**: for example `192.168.1.0/24` (WARP routes through Cloudflare, `iroute` through OpenVPN).
5. Click **Generate**.
   *You should see:* with an API token, the tunnel being made step by step; with OpenVPN, the client certificate;
   then the result page.

*If it fails:* the message names what is missing (*Give the PC a name.*, *Pick how the PC is reached…*, *Type a remote
desktop password…*, *macOS has no RDP server: pick VNC*).

### What the script does on each OS

**Linux** (`setup-linux.sh`, run as the desktop user, not with sudo; it asks for the password itself; it finds apt,
dnf, pacman or zypper; log in `~/neximus-setup.log`):

- SSH: installs and starts the OpenSSH server (`ssh` or `sshd`).
- The remote desktop, after looking at your session (`loginctl`, X11 or Wayland, and the desktop):
  - **GNOME**: GNOME Remote Desktop (`grdctl`): RDP with a self-made TLS certificate and your user / password, or
    VNC with the password;
  - **KDE Plasma 6 (Wayland)**: **KRDP** for RDP (finish in System Settings › Remote Desktop: add a user and a
    password), or krfb for VNC;
  - **Hyprland, Sway, river, labwc, Wayfire (wlroots)**: **wayvnc**. It has no classic VNC password, and the viewer
    of Neximus does not speak VeNCrypt / TLS, so wayvnc listens on `127.0.0.1` only: reach it through the SSH tunnel
    or the Cloudflare Tunnel, never directly on the LAN. If your compositor does not start
    `graphical-session.target`, add `exec-once = wayvnc` (Hyprland) or `exec wayvnc` (Sway) to its config;
  - **another X11 desktop** (XFCE, MATE, Cinnamon, KDE on X11…): **x11vnc**, or TigerVNC **x0vncserver** when x11vnc
    is not packaged; RDP there uses **xrdp** (a new desktop session per login);
  - **no desktop session** (a headless PC): a virtual desktop, TigerVNC **Xvnc** + **XFCE**, that runs without a
    login (a user service and `loginctl enable-linger`).
  The VNC servers are user services (`systemctl --user status neximus-x11vnc`, …). When the PC is reached only
  through the tunnel, they listen on localhost only.
- Firewall: only when the PC is reached on the LAN or the VPN, the ports are opened to the LAN network and the VPN
  network (firewalld or ufw, when active).
- Cloudflare: installs cloudflared (pacman, or the official binary from GitHub) and runs
  `cloudflared service install <token>` (or `cloudflare-tunnel.sh` in manual mode).
- OpenVPN: installs openvpn, puts the `.ovpn` in `/etc/openvpn/client/neximus.conf` (with the user / password file
  when needed) and starts `openvpn-client@neximus`. With **Whole LAN**, IP forwarding and NAT from the VPN to the
  LAN (`neximus-lan-nat` service).

**Windows** (`setup-windows.ps1`, in PowerShell **Run as administrator**:
`powershell -ExecutionPolicy Bypass -File .\setup-windows.ps1`; it stops at once without admin rights; log
`neximus-setup.log` in your user folder):

- SSH: the **OpenSSH Server** capability (`Add-WindowsCapability`), the `sshd` service set to automatic.
- RDP (Pro and up): Remote Desktop on (registry), Network Level Authentication, the Remote Desktop firewall rules.
  On **Windows Home** the script says that Home has no RDP server: set the PC to VNC and generate again.
- VNC: **TightVNC** as a service, installed with winget, with your password (only on localhost when the PC is
  reached through the tunnel only).
- Cloudflare: cloudflared with winget, then `cloudflared service install <token>` (the `cloudflared` service).
- OpenVPN: the OpenVPN community client with winget, the `.ovpn` in `C:\Program Files\OpenVPN\config-auto\`, and
  the **OpenVPNService** set to automatic.
- winget is part of *App Installer* (Microsoft Store); without it the script says so.

**macOS** (`setup-macos.sh`, in Terminal: `zsh setup-macos.sh`; it asks for your password):

- SSH: **Remote Login** on (`systemsetup -setremotelogin on`; Terminal may need Full Disk Access).
- VNC: **Screen Sharing** through the ARD `kickstart` tool, with the VNC password. Since macOS 12.1 a script cannot
  switch everything on, so click these yourself:
  1. **System Settings › General › Sharing › Remote Management** (or **Screen Sharing**): On; in its options tick
     *VNC viewers may control screen with password* and type the same password;
  2. **System Settings › Privacy & Security › Screen Recording**: allow *Screen Sharing Agent* / *Remote Management*;
  3. **System Settings › Privacy & Security › Accessibility**: allow the same, so the mouse and the keyboard work.
- Cloudflare: cloudflared with **Homebrew** and a launchd service (`sudo cloudflared service install <token>`).
- OpenVPN: the openvpn Homebrew formula and a launchd service (`com.neximus.openvpn`); or open the `.ovpn` with
  **Tunnelblick** and choose *Connect when computer starts*.
- Homebrew is needed for cloudflared and OpenVPN: install it from <https://brew.sh> first.

**Docker** (`docker-compose.yml`, `docker compose up -d`): a **cloudflared** container (the token in `.env`) and/or
an **OpenVPN client** container (Alpine + openvpn, `NET_ADMIN`, `/dev/net/tun`). Both use `network_mode: host`, so
they reach the services of the host (SSH, VNC, web) and its LAN. For a whole LAN through OpenVPN, the host itself must
forward and NAT from the VPN to the LAN (`net.ipv4.ip_forward=1` and a masquerade rule from `tun0`).

## The package

The result page shows the tutorial (numbered steps, each with *You should see* and *If it fails*) and the script.

> **Keep the package private.** It may hold the Cloudflare tunnel token, the VPN key of the PC, the VPN password and
> the VNC password. Anyone who has it can reach the PC. The page lists what is inside; delete the package once the PC
> is set up.

1. **Save script…** saves only the script.
2. **Save package (.zip)…** saves a `.zip` with the script, the configs (`.ovpn`, `config.yml`, `.env`,
   `cloudflare-tunnel.sh` as needed), `README.md` and `README.html` (the same tutorial as a self-contained web page:
   it opens in any browser, offline, in light and dark). No PDF is made.
3. Optional, **Protect with a passphrase**: type a passphrase. The package is saved as `.zip.enc`, encrypted with
   AES-256-CBC and a key from PBKDF2-HMAC-SHA256 (200 000 rounds), in the format of `openssl enc`, so it opens
   anywhere with one command:

   ```bash
   openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -md sha256 -in office-pc.zip.enc -out office-pc.zip
   ```

   (It is not AES-GCM because `openssl enc` cannot open GCM files.) On Windows, the `openssl` of Git for Windows
   works. Send the passphrase another way than the file (say it on the phone).

### Send it to the PC

- **One-time link**: Neximus serves the package once, at a random address, then stops.
  1. Pick **On the LAN** (the PC is on the same network: `http://<this machine's LAN IP>:<port>/…`) or **Public
     (Cloudflare quick tunnel)** (anywhere: a temporary `https://….trycloudflare.com` address, through cloudflared on
     this machine).
  2. Pick the expiry: **10 min**, **1 hour** or **24 hours**.
  *You should see:* the link, ready to copy, and its QR code. After one download (or the expiry) the link answers
  *410 Gone* and the server stops; the page says when it was downloaded. Link previews of chat apps do not use it up.
- **QR code**: the QR code of the link, to scan with the PC's or a phone's camera. **Save QR as PNG…** saves it as
  an image.
- Or copy the `.zip` by USB stick.

*If it fails:* on the LAN, a firewall on this machine may block the port. A public link needs cloudflared on this
machine.

## Check the connection

After the script ran on the PC, open the PC's card (or the result page) and click **Check connection**. Each step
shows ✓ or ✗, with a hint when it fails:

1. **Tunnel connected** (from the Cloudflare API): the tunnel has at least one connection.
2. **VPN client connected** (the VPN server's status file, read over SSH): the PC's certificate name is connected,
   with its VPN address.
3. **DNS** of each hostname (Cloudflare), or the LAN address.
4. **SSH / VNC / RDP reachable**: through `cloudflared access` for Cloudflare, or directly. Neximus checks the
   protocol, not only the port: the SSH banner, the VNC (RFB) greeting, the RDP connection confirm.
5. **SSH login** with the desktop user.

When the check succeeds, the PC is added by itself:

- to the **servers** of the [SSH menu](action:nav.ssh), for a PC reached through Cloudflare with the option
  `ProxyCommand cloudflared access ssh --hostname %h`;
- to the list of **VNC / RDP**, with the right route.

Common hints: *the cloudflared service does not run* (Linux `systemctl status cloudflared`, Windows
`Get-Service cloudflared`, macOS `sudo launchctl list | grep cloudflared`), *the token is old* (after **Rotate
token**: generate the package again), *the VPN client is not connected* (check its service and that its `.ovpn` is
the latest), *the port answers but not with VNC*.

## Connect from Neximus

On a PC's card:

- **Open SSH** opens the PC's session in the SSH menu (through `cloudflared access ssh` for Cloudflare).
- **Open VNC/RDP** opens the VNC screen in a tab of **VNC / RDP**, or FreeRDP for RDP.
- **Open web** opens the PC's web hostname in your browser.

### Connect VPN (this machine on the VPN)

For a client of kind **My device** that is this machine:

1. Click **Connect VPN** on the client's row.
2. With NetworkManager and its OpenVPN plugin, Neximus imports the `.ovpn`
   (`nmcli connection import type openvpn file …`, no sudo) and brings it up. The VPN password, if any, goes through a
   temporary file only you can read (`passwd-file`), never on a command line.
   *You should see:* the row says connected, and NetworkManager's applet shows the VPN.
3. **Disconnect** brings it down (`nmcli connection down`).

*If it fails:* without the plugin ([NetworkManager OpenVPN](action:help.open:dep:networkmanager-openvpn)), Neximus
opens a terminal running `sudo openvpn --config …`: type your password there, and close the terminal (or press
`Ctrl+C`) to disconnect.

## VNC / RDP connections

### Add a connection

1. In **VNC / RDP** click **+ New connection**.
2. Pick the kind: **VNC** or **RDP**, type the **host** and **port** (5900 / 3389), the **password** (encrypted on
   this machine), and for RDP the **user** and **domain**.
3. Pick the **Route**:
   - **Direct / LAN**: the host as it is;
   - **OpenVPN address**: the PC's VPN IP (this machine must be on the VPN);
   - **SSH tunnel** through a saved server: a local port forwarded through that server (the host is then seen from
     the server; `127.0.0.1` is the server itself). Trust the server's host key once in the SSH menu first;
   - **Cloudflare (cloudflared access)**: the hostname of the tunnel. Neximus starts `cloudflared access tcp` (VNC) or
     `cloudflared access rdp` (RDP) on a free local port, and stops it when you disconnect.
4. VNC: the **quality** (**LAN** best picture, **Broadband**, **Slow link** most compression and 16-bit colour) and
   **View only**. RDP: **Dynamic resolution**, **Clipboard**, **Share a folder as drive**, **Graphics** (auto,
   AVC444, RFX, off).
5. Click **OK**. The list shows the connection with a **VNC** or **RDP** badge and its route.

### VNC sessions

Click a VNC connection to open it in a tab (several sessions can be open). The toolbar:

| Button | What it does |
|---|---|
| **Fit / 1:1** | Scaled to the tab, or one pixel per pixel |
| **Full screen** | A maximized window with only the screen (close it to come back) |
| **Pop out** | The session in its own window (another monitor) |
| **Ctrl+Alt+Del** | Sends Ctrl+Alt+Del |
| **Send clipboard** | Gives your clipboard to the remote; the remote clipboard comes back by itself |
| **View only** | Keyboard and mouse are not sent |
| quality list | LAN / Broadband / Slow link, applied at once |
| **Screenshot…** | Saves the remote screen as PNG |
| **Record** | Records the screen to a video (needs ffmpeg) |
| **Files** | An SFTP panel beside the screen, for a PC reachable by SSH: browse, **Download**, **Upload…** |
| latency | The round trip of a screen update, in ms |
| **Disconnect** | Ends the session |

The viewer supports no password, the VNC password and macOS logins (Apple ARD), and the encodings Tight (JPEG),
ZRLE, CopyRect and Raw. It does not support VeNCrypt / TLS. A server with several monitors is shown as one desktop:
a monitor picker is not available yet.

### RDP

Click an RDP connection: Neximus starts FreeRDP (`xfreerdp3`, `sdl-freerdp3`, `wlfreerdp` or `xfreerdp`, the first
found) in its own window with `/v:`, `/u:`, `/d:`, `/dynamic-resolution`, `/clipboard`, `/drive:share,…` and the
graphics option. The password is written to FreeRDP on its standard input (`/from-stdin`), never on the command
line. The first connection trusts the PC's certificate and remembers it.

When FreeRDP is missing, the page shows the install command:

| Distro | Command |
|---|---|
| Arch / Manjaro / CachyOS | `sudo pacman -S freerdp` |
| Debian 13 / Ubuntu 24.04+ | `sudo apt install freerdp3-x11` |
| Older Debian / Ubuntu | `sudo apt install freerdp2-x11` |
| Fedora | `sudo dnf install freerdp` |
| openSUSE | `sudo zypper install freerdp` |

## Troubleshooting

- **The tunnel stays inactive**: the cloudflared service does not run on the PC, or it uses an old token. Look at
  its log (Linux `journalctl -u cloudflared -n 30`) and generate the package again after a **Rotate token**.
- **A hostname gives a certificate error**: it is a **Nested** name on the free plan. Use **Flat** names, or buy an
  Advanced Certificate / turn on Total TLS.
- **DNS fails in the check**: the CNAME is missing (an older record had the same name) or not yet visible: wait a
  minute, or fix it in the Cloudflare dashboard and **Edit ingress** › save.
- **The VPN deploy stops at sudo**: save the VPS's password in the SSH menu, or allow `sudo` without a password for
  that user.
- **VPN clients connect but reach nothing**: the VPS provider's own firewall blocks forwarding, or **Client-to-client**
  is off. For a LAN behind a PC, check that the PC's script ran its *Route the LAN* step.
- **TLS errors on a VPN client**: its `.ovpn` is old (the client was re-issued or revoked). Save the new `.ovpn` and
  copy it to the PC again.
- **VNC: black screen or immediately closed**: the VNC server has no session to show (log in to the desktop once,
  or use the headless virtual desktop), or the password is wrong (only 8 characters count).
- **wayvnc cannot be reached on the LAN**: by design; it listens on localhost only. Use the SSH tunnel route or the
  Cloudflare route.
- **macOS shows a black or frozen screen**: Screen Recording and Accessibility are not allowed yet (see the macOS
  steps).
- **Windows RDP refused**: Windows Home has no RDP server (use VNC), or the account has no password (RDP needs one).
- **RDP opens nothing**: FreeRDP is missing (install it, the page shows the command), or the gateway (cloudflared)
  could not reach the hostname.

## See also

- [SSH and SSH Keys](action:help.open:tutorial:ssh)
- [Prepare a VPS](action:help.open:tutorial:vps-setup)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
