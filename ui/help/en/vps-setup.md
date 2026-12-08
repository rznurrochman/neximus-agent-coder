# VPS setup

**Setup VPS** prepares a freshly installed server from templates: basic hardening, a web stack, a Docker host or a
dev / agent box. It can run them live over SSH, step by step, or export them as a bash script, a cloud-init file or an
Ansible playbook. It lives in the **SSH** menu: the pinned **Setup VPS** tab, or the **Setup VPS** button on a server card.

> **Try it on a throwaway VPS first.** The commands are checked, but they have not been run on every distro and
> version. Make your first run on a server you can reinstall, before you use it on one you care about.

## Supported systems

- **Ubuntu / Debian** (apt, ufw)
- **AlmaLinux / Rocky / RHEL / CentOS Stream** (dnf, firewalld, SELinux, EPEL when a package needs it)
- **Arch / CachyOS** (pacman)

The distro is read from `/etc/os-release` over SSH. Other systems (Fedora, Alpine, very old releases) get a clear message.
For an export you can pick the family by hand.

## 1. Choose the server

1. Open **SSH** and click the **Setup VPS** tab (or **Setup VPS** on a server's card).
2. Under **1. Server**, pick a **saved server**, or type a new one: **Host (IP or name)**, **Port**, **User** (usually
   `root` on a new VPS), and a **Password** or a **Private key**.
3. Click **Detect distro**. The first time, confirm the server's host key.
   *You should see* the distro and its version next to the button.
   *If it fails:* check the IP, the port and the password. Try `ssh root@IP` in Konsole to see the server's own error message.

## 2. Choose the templates

Under **2. Templates**, tick one or more and fill in the form of each:

| Template | What it does |
|---|---|
| **Basic hardening** | updates, a new sudo user with your SSH key, SSH with keys only (no root login, no passwords), an optional new SSH port, firewall, fail2ban, automatic security updates, swap, timezone, hostname |
| **Web stack** | Nginx + Certbot or Caddy, one line per site (domain, runtime PHP-FPM / Node with PM2 / Python, port), Let's Encrypt, MySQL/MariaDB, PostgreSQL, Redis |
| **Docker host** | Docker Engine + compose from the official repository, your user in the `docker` group, optional Portainer / Traefik, a compose file to deploy |
| **Dev / agent box** | git, build tools, Node.js LTS, the agent CLIs (Claude Code, Codex, Gemini, OpenCode), tmux |

Templates can be combined: steps they share run once, and the SSH lock-down of hardening always comes last.
Generated passwords (databases, the new user) are encrypted and never shown in logs.

## 3. Check the commands first

Click **Preview the commands** (**Dry run**). You see every command as it will run, with passwords shown as `••••••••`,
the ports that will be opened, warnings, and the steps that do not apply to this distro.

## 4. Run it live

1. Click **Run live over SSH**.
2. Each step runs in the terminal below the step list. A step shows ✓ done, ↷ skipped (already done), ✗ failed, or running.
3. If a step fails, read its output, then choose **Retry**, **Skip step**, or **Roll back** that step. **Pause**, **Stop** and
   **Reconnect** are there too. When `sudo` asks for a password, **Copy sudo password** puts it on the clipboard.
4. Closing Neximus does not lose the run: **Runs → Resume** continues from the step where it stopped.

### Safety before the lock-down

Before root login and passwords are switched off, or the SSH port changes, Neximus opens a **new** connection with the
new user, the key and the new port, and checks that this user can use sudo. The lock-down only runs when that test
passes. `sshd_config` is backed up, checked with `sshd -t`, and restored if the check fails. So you cannot lock yourself out.

## 5. After the run

- The server is saved (or updated) in the **SSH** menu with the new user, port and key. It then also shows in Files,
  SSH Keys, Docker, Sites / Proxy, and Monitor.
- **Setup report**: which steps succeeded, failed or were skipped, the credentials (click **Reveal** or **Copy**),
  the rollback commands, the open ports and the new login command. Save it with **Export Markdown...**.

## Export instead of running

**Export...** writes the plan as:

- **bash**: one idempotent script (`set -euo pipefail`, detects the distro). Secrets come from `NX_*` variables or are
  generated into `/root/neximus-credentials`.
- **cloud-init**: paste it as "user data" when you create the VPS at your provider.
- **Ansible**: a playbook plus `inventory.ini`. Secrets are asked when it starts.

Passwords are written in plain text only when you tick that option in the export dialog.

## Your own templates

In **Templates**, **duplicate** a built-in template and edit it:

- its name, description and variables;
- its steps: **Add step**, reorder, and for each step the command, the "already done" check and the rollback per distro
  family, plus a condition and the ports it opens.

Templates are saved in Neximus, and can be shared with **Export** / **Import JSON...** or **Import from clipboard**.

## Troubleshooting

- **"distro not detected"**: the server is not Debian/Ubuntu, RHEL-like or Arch, or `/etc/os-release` is missing.
  Use an export, with the family picked by hand.
- **A package step fails**: run `apt update` / `dnf makecache` in the step's terminal, then **Retry**.
- **Let's Encrypt fails**: the domain must already point to the server's IP (an A record), and ports 80/443 must be open.
- **Locked out anyway** (for example because of a provider firewall): use your provider's web console, then restore
  `/etc/ssh/sshd_config` from the backup that the report names.

Related: [SSH tutorial](action:help.open:tutorial:ssh) · [Firewall, Proxy and Sites](action:help.open:tutorial:network) ·
[Containers](action:help.open:tutorial:containers) · [Open SSH](action:nav.ssh)
