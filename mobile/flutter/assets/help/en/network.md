# Firewall, Proxy and Sites

Manage the firewall (ufw, firewalld or iptables), nginx reverse proxy hosts with certificates, and static or PHP websites, on this machine or a Linux server over SSH.

## Where they work

The **Firewall**, **Proxy** and **Sites** menus work on **This machine** or on a saved **SSH** server running Linux.
The three menus share the server picked in their bar and one connection per server.

- Add the server first in the SSH menu: [SSH tutorial](action:help.open:tutorial:ssh).
- Most of what these menus do needs root. When the SSH user is not root, Neximus runs it with `sudo`: with the server's
  saved password, or a password you type (kept in memory until you disconnect, never saved). On This machine Neximus
  asks for your own sudo password.

### Connect

1. Open **Firewall**, **Proxy** or **Sites** in the rail.
2. Pick **This machine** or a server in the list of the bar.
3. Click **Connect**.
   *You should see:* the first time, *Trust this server?* with its fingerprint. Click **Trust and connect** when it matches.
   *If it fails:*
   - *No SSH servers yet*: click **Open the SSH menu** and add one with **+ Add server**.
   - *Host key changed*: only click **Trust the new key** if you know why the key changed.
   - *The saved password could not be decrypted here*: the password was saved by another user or on another machine.
     Save it again in the SSH menu, or restore a backup with its passphrase.
4. When Neximus asks for the sudo password, type it.
   *If it fails:* *Cancelled: this needs root.* means you closed the dialog. Click **sudo** in the bar and type it.

## Firewall

[Open Firewall](action:nav.firewall)

The menu shows a tab for each firewall tool the server has: **ufw**, **firewalld** and **iptables** (IPv4 `iptables`
and IPv6 `ip6tables`). A server that only has `nft` (nftables) is not managed here: the menu says so.

### The safety net: Undo if I get locked out

**Undo if I get locked out** is on by default. Before each change, Neximus saves the current rules on the server and
starts a timer there. After the change it opens a *new* SSH login. If that works, the timer is cancelled. If it fails,
the old rules come back, at the latest after 45 seconds. Leave it on, unless you know what you are doing.

### ufw

1. Open the **ufw** tab.
   *You should see:* the rules in their order, and the state and default policies of ufw.
2. Click **+ Add rule**.
3. Fill in the form: **Action** (allow, deny, reject, limit), **Direction**, **Port(s)** (`22`, `80,443` or
   `6000:6007`), **Protocol**, or an app profile (for example `OpenSSH`), **From**, **To**, **Interface**, **Comment**
   and **Position** (empty: at the end).
   *You should see:* the ufw command in the last box. You can also type the rule there yourself.
4. Click **Save**.
   *You should see:* the new rule in the list.
   *If it fails:* *Not changed* with ufw's message. Nothing was changed.

`limit` allows a connection but blocks an address that opens 6 or more in 30 seconds: good for SSH.

Turning ufw on while no rule allows SSH asks **Allow SSH first?** Click **Allow 22/tcp, then enable** (or your SSH
port). **Enable anyway** would lock you out of a remote server.

### firewalld

1. Open the **firewalld** tab and pick a zone.
   *You should see:* its services, ports, sources and other items, and a note with the zone's target and interfaces.
2. Click **+ Add rule** to add an item to the zone. Each change is applied now and saved (permanent).
3. Use the controls: **Make default** (the default zone), **Masquerade (NAT)**, **Reload** (back to the saved settings),
   **Stop firewalld** / **Start firewalld**.

### iptables

1. Open the **iptables** tab. Pick **IPv4 (iptables)** or **IPv6 (ip6tables)** and the table (filter, nat, ...).
   *You should see:* each chain with its policy and rules.
2. **+ Add rule** has a form for the chain, position, protocol, source, destination, ports, interfaces, connection
   state, target and comment.
3. **Save** writes the live rules to the saved file (for example `/etc/iptables/rules.v4`). A `*` on **Save** means the
   live rules have unsaved changes. **Reload** loads the saved file again.

Setting a built-in chain's policy to DROP asks first: make sure a rule accepts SSH before that. When nothing on the
server loads the saved file at boot, the note says so: install `iptables-persistent` (Debian/Ubuntu) or
`iptables-services` (RHEL family) for that.

## Proxy (like Nginx Proxy Manager)

[Open Proxy](action:nav.proxy)

Send domains to apps that run on the server (for example `app.example.com` to `127.0.0.1:3000`), with HTTPS
certificates from Let's Encrypt.

### Set up the server (once)

1. Connect, then open the **Setup** tab.
   *You should see:* *How this server is managed* with two choices.
2. Pick one:
   - **Native nginx**: Neximus writes its own nginx files (and only those), tests them with `nginx -t` and reloads.
     Certificates with certbot.
   - **Nginx Proxy Manager**: the `jc21/nginx-proxy-manager` container (Docker), driven through its API. Its admin port
     stays on the server; Neximus reaches it over SSH.
3. For native nginx, follow the lines of the Setup tab: **Install nginx** if it is missing, then **Set up** (Neximus
   adds one include line and its own folder `/etc/nginx/neximus`), then **Install certbot** for Let's Encrypt.
   Each install button shows the exact command first. Click **Run** to run it as root on the server.
   *You should see:* a green mark on each line.
4. For Nginx Proxy Manager: **Install Docker** if needed, then **Deploy** the container and **Log in** (the first time,
   leave the e-mail and password empty and set a **New e-mail** and a **New password** of 8 or more characters).
5. Under **Certificates**, type your **Let's Encrypt e-mail** (for expiry notices). For wildcard certificates, also
   paste a **Cloudflare API token** (stored encrypted).

The other tabs stay greyed out (*Finish the Setup tab first*) until the server is set up.

### Add a proxy host

1. Make sure the domain's DNS points to the server.
2. Open the **Proxy hosts** tab and click **+ Proxy host**.
3. On **Details**, type the **Domain names** (`example.com, www.example.com`), the **Scheme**, **Forward host / IP**
   (`127.0.0.1`) and **Forward port** (`3000`). Keep **Block common exploits** on.
4. Optional: an **Access list**, **Custom locations** (for example `/api/` to another port), and on **SSL** a
   **Certificate**, **Force HTTPS**, HSTS. **Request a new certificate for these domains** makes one.
5. Click **Save**.
   *You should see:* the host in the list, with an **ON** switch. Click its domain to open it in the browser.
   *If it fails:* *Not changed* with nginx's message: `nginx -t` failed, and nothing was changed.

### The other tabs

| Tab | What it holds |
|---|---|
| **Redirections** | A domain that redirects (301 / 302 / 307 / 308) to another address, with or without the path |
| **404 hosts** | Domains that answer *404 Not Found* |
| **Streams** | Raw TCP / UDP forwarding (databases, game servers). The port must be open in the firewall. Native nginx needs **Switch streams on** once |
| **Access lists** | Basic-auth users and IP allow / deny rules, used by hosts and sites |
| **Certificates** | **Let's Encrypt (HTTP)** (port 80 must be reachable), **Let's Encrypt (Cloudflare DNS)** (wildcards), or **Upload my own**. Expiry dates, renewal state |
| **Log** | nginx's error and access logs, each host's log, `nginx -t`, the certbot log |

Each tab has its own add button (**+ Redirection**, **+ 404 host**, **+ Stream**, **+ Access list**, **+ Certificate**).
Each item can be switched on and off, and deleted (click the bin, then *Sure?*). One domain can be used only once,
across all kinds and the Sites menu.

## Sites (static and PHP websites)

[Open Sites](action:nav.sites)

A site is a folder in `/var/www/<name>` served by the same native nginx as the Proxy menu. Sites share its
certificates and access lists.

### Before your first site

1. In the **Proxy** menu, set up native nginx (see above).
2. In **Sites**, open the **Setup** tab.
   *You should see:* nginx, *Neximus in nginx*, Brotli, PHP-FPM per version, composer and MariaDB / MySQL.
3. Install what your site needs (for PHP: **Install PHP 8.x**; for Laravel: **Install composer**; for a database:
   **Install MariaDB**). Each button shows the command first.

### Create and deploy a site

1. Click **+ Site**.
2. Type a **Name** (it makes the folder `/var/www/<name>` and the system user `nx-<name>`) and pick a **Type**:
   **Static site**, **Single-page app (React, Vue, ...)**, **Plain PHP**, **Laravel** or **WordPress**.
3. Type the **Domain names**.
4. Pick the source:
   - **Folder on this PC**: a folder (for example an agent's project). Optional **Build folder** such as `dist`.
   - **Git (cloned on the server)**: **Repository** and **Branch**. A private repository needs the site's deploy key.
   - **Upload a ZIP each time**: a `.zip`, `.tar.gz`, `.tgz` or `.tar` at each deploy.
5. Optional: **Build commands** (run on the server as the site user), **Commands after deploy**, **Shared paths**,
   and the **PHP**, **Performance**, **Access** and **Advanced** tabs.
6. Click **Create**.
7. Click **Deploy** on the site's row, then **Deploy** in the dialog.
   *You should see:* the output live. A new release is made next to the live one and goes live in one step, only when
   everything worked. The deploy keeps running when you close the dialog.
   *If it fails:* the new release is deleted and the live one keeps serving. Read the output.

### After that

- **Releases**: make an older release live again (instant). Shared files and the database are not rolled back.
- **⋯**: **Maintenance on (503 page)**, **Open the folder in Files**, **Create a database...**, **Deploy key...** (git
  sites: add it to GitHub under *Settings > Deploy keys*, read-only).
- The switch turns the site off (nginx stops serving it; files stay).
- The bin deletes the site. Tick the boxes to also delete `/var/www/<name>`, the user and the database.

## Related

- [Services, Cron Jobs and Monitor](action:help.open:tutorial:services)
- [VPS setup](action:help.open:tutorial:vps-setup)
- [SSH Keys](action:nav.keys)
