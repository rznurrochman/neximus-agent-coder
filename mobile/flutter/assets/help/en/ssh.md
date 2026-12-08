# SSH and SSH Keys

Save your servers, open terminal sessions on them, and create and install SSH keys so you log in without a password.

## What you need

- The OpenSSH client (`ssh`, `ssh-keygen`) on this machine:
  [Install OpenSSH](action:help.open:dep:ssh). Without it the SSH menu says *No SSH client was found*: you can still
  save servers, but not connect.
- A server you can reach, with an account on it (a password, or a key you are allowed to use).

The saved servers are shared by many menus: **Files** (SFTP / FTP), **Docker**, **Podman**, **Publish**, **SQL**
(SSH tunnel), **Services**, **Cron Jobs**, **Firewall**, **Proxy**, **Sites** and **Monitor**. Save a server once and
use it everywhere.

[Open SSH](action:nav.ssh) · [Open SSH Keys](action:nav.keys)

## The SSH menu

| Part | What it is |
|---|---|
| **SSH servers** (left) | A card per saved server: its colour, name, status, `user@host:port`, and the buttons **Connect**, **Files**, **Test**, **Edit**, **Duplicate**, **Delete** |
| The search box | Finds a server by name, host or user |
| **↻** | Reads the saved servers again |
| The tabs (right) | One tab per open session |
| The session header | Status, **Connect** / **Disconnect** / **Reconnect**, the ssh command line, and buttons to copy, paste, open the server in **Files**, pop the session out into its own window, and maximize |

On a narrow window the server list and the session are shown one over the other.

## Add a server

1. Click **+ Add server** at the top of the window.
   *You should see:* the dialog **Add server**.
2. Leave **Protocol** at **SSH (terminal + SFTP files)**. (FTP and FTPS are for file transfer only, see
   [Files](action:help.open:tutorial:files).)
3. Optional: if you already have a `Host` entry in `~/.ssh/config`, pick it in **Fill in from ~/.ssh/config**. The
   fields fill themselves.
4. Type the **Host**: a name such as `example.com`, an address such as `10.0.0.5`, or a `~/.ssh/config` alias.
5. Type the **Port** if it is not `22`.
6. Type the **Username**, for example `root` or your user on the server.
7. Choose how you log in (see the next section): a **Password (optional)**, a **Private key file**, or nothing (then
   ssh uses `~/.ssh/id_*` and ssh-agent).
8. Optional: a **Name** (it defaults to `user@host`) and a colour.
9. Optional: **Extra ssh options** and a **Remote command** (see *Advanced* below).
10. Optional: **Start folder for Files**, the folder the Files menu opens on this server (e.g. `/var/www`).
11. Click **Save**, or **Save & connect** to open a session at once.
    *You should see:* the server's card in the list.

*If it fails:* to check the settings without opening a terminal, click **Test** on the card. *It works: ... accepted
the login as ...* means the host, user and password or key are right. Any other message says what went wrong
(wrong password, host not found, port closed).

## Password or key

### With a password

- Type it in **Password (optional)**. **Show** displays what you typed.
- The password is encrypted so that only your account on this machine can read it (a key in `~/.config/neximus`).
- Neximus types it at ssh's login prompt only. It does not answer other prompts such as `sudo`.
- Leave the field empty to type the password yourself in the terminal each time.
- To edit a server without changing its password, leave the field empty (*Saved (empty = keep)*). Tick **Remove the
  saved password** to delete it.
- **Copy password** on the card copies the saved password to the clipboard.

### With a key (safer)

1. Make a key in **SSH Keys** and install it on the server (see *SSH Keys* below). The install can set the key on
   the server for you.
2. Or pick the key yourself in **Private key file**: choose one of your keys in the list, type a path such as
   `~/.ssh/id_ed25519`, or click **Browse...**.
3. Leave **Private key file** empty to let ssh try `~/.ssh/id_ed25519`, `id_ecdsa`, `id_rsa` and the keys loaded in
   ssh-agent.

## Connect and use the terminal

1. Click **Connect** on a server card (or **Save & connect** in the dialog).
   *You should see:* a tab with the server's name and a terminal running `ssh`.
2. The first time, ssh asks whether to trust the server's host key. Type `yes` in the terminal and press `Enter`.
3. Log in. With a saved password or a key this happens by itself; otherwise type your password.
   *You should see:* the server's shell prompt.
4. Work as in any terminal. Selecting text copies it; `Ctrl+Shift+C` / `Ctrl+Shift+V` copy and paste;
   `Shift+PageUp` / `Shift+PageDown` scroll back.
5. Open more servers: each one gets its own tab. Click a tab to switch.
6. Sessions keep running when you switch to another menu. Click **Open** on a card to go back to its session.
7. Click **Disconnect** to end a session. **Reconnect** opens it again.

The session header has more buttons:
- the folder button opens the server in the **Files** menu;
- the pop-out button opens the session in its own window (another monitor, for example);
- the expand button maximizes the terminal.

*If it fails:*
- *Permission denied*: wrong user, wrong password, or the key is not installed on the server. Use **Test**, then
  **SSH Keys > Install on server**.
- *Connection refused* or a timeout: the host or port is wrong, the server is off, or a firewall blocks port 22.
- *WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED*: the server was reinstalled, or someone is in between. If you
  know why it changed, remove the old key in **SSH Keys > known_hosts** (**Forget host...**) and connect again.

## Help panel: commands, runbooks, health

The **?** button above the terminal (or **Help** in the tab bar, **F1**, **Ctrl+Shift+H**) opens a panel beside the
terminal (under it on a narrow window) with what you need to maintain a server.

- **Commands**: about 130 ready commands and scripts in 9 groups (system health, logs, services, network, security,
  packages, Docker, backup, scripts). Search them, or pick a group, *Favourites*, *Recently sent* or *My snippets*.
  - **Send** types the command into the terminal **without Enter**: read it, then press Enter yourself.
  - A value in `{{name}}` (service, path, port...) is asked first, in a small form. Tick *Remember these values* or
    use the sliders button at the top (**Variables**) to keep values per server; they are filled in next time.
  - **danger** commands (delete, restart, prune...) ask once more. When the server lacks a program the command
    needs (docker, ufw...) or the login cannot become root, the card says so before you send it.
  - **ⓘ** explains every part and flag; the clock button schedules it in **Cron Jobs**; the network button runs it
    on **several servers**; **⋮** copies it to your snippets so you can change it.
- **The distro is detected** when you connect (Debian/Ubuntu → apt, ufw; RHEL/Rocky/Alma → dnf, firewalld); until
  then both variants are shown.
- **Runbooks**: step-by-step checks for common problems (disk full, website down, high CPU, out of memory, a
  service that does not start, SSL expiring, brute force, slow disk, after a reboot). Tick the steps as you go; the
  ticks are kept per server.
- **Health**: one click reads CPU, memory, swap, disks, inodes, failed services, pending updates and reboot in the
  background, shown as green / amber / red cards. *To Notes* saves the report.
- **Several servers**: tick servers, write one command, **Run**: it runs in parallel over each server's own
  connection and the outputs show side by side (copy them or save them to Notes).
- **AI**: describe what you need; an agent CLI installed here (claude, codex or gemini) writes the command for this
  server. Nothing runs by itself.
- **My snippets**: **+** adds your own, the arrows import and export them as JSON for your team; they also sync to
  your other machines with Settings › Sync.
- The notes button at the top saves the last lines of the terminal to **Notes** (with what you did), for an
  incident or maintenance log.

## Advanced: jump host, tunnels, remote command

- **Extra ssh options** is added to the `ssh` command line, for example:
  - `-J bastion` to go through a jump host,
  - `-L 8080:localhost:80` to forward a port,
  - `-o ServerAliveInterval=30` to keep a quiet connection open.
- **Remote command** runs instead of the login shell, for example `tmux new -A -s main` to always land in the same
  tmux session.
- The other menus (Files, Docker, Podman, Publish, SQL tunnels...) do not use **Extra ssh options**. For a jump host
  there, make a `Host` alias in **SSH Keys > config** with **ProxyJump**, and type that alias as the server's
  **Host**. A `ProxyCommand` in `~/.ssh/config` (e.g. `cloudflared access ssh --hostname %h`) works the same way.

Example of a config alias with a jump host:

```bash
Host web
    HostName 10.0.0.12
    User deploy
    ProxyJump bastion
```

## Edit, duplicate and delete servers

- **Edit** opens the same dialog (**Edit server**).
- **Duplicate** makes a copy named *... copy*, handy for a second user on the same host.
- **Delete** asks *Sure?*: click it again to remove the server.

## SSH Keys

The **SSH Keys** menu shows your `~/.ssh` folder in four tabs:

| Tab | What it is |
|---|---|
| **My keys** | Your key pairs: type, fingerprint, passphrase or not, which saved servers and config hosts use them |
| **authorized_keys** | Who may log in to *this* machine with a key |
| **known_hosts** | The servers this machine trusts (their host keys) |
| **config** | `Host` aliases of `~/.ssh/config`, as a form or as text (**Edit as text**) |

### Create a key

1. Open **SSH Keys** and stay on **My keys**.
2. Click **+ New key**.
   *You should see:* the dialog **New SSH key**.
3. Keep **Type** at **ED25519 (recommended)**. Choose RSA or ECDSA only if an old server needs it (then pick the
   **Size**).
4. Check the **File name** (in `~/.ssh`) and the **Comment** (shown on servers, e.g. who and which machine).
5. Optional but recommended: type a **Passphrase** twice. It protects the key if the file is ever copied.
6. Click **Create key**.
   *You should see:* the new key in **My keys**, with its fingerprint.

*If it fails:* *ssh-keygen was not found* means the OpenSSH client is missing:
[Install OpenSSH](action:help.open:dep:ssh). *The two passphrases are not the same.*: type them again.

### Copy the public key to a server

1. On the key's card click **Install on server**.
   *You should see:* the dialog **Install ... on a server**.
2. Pick the **Server** (one of your saved SSH servers).
3. Keep **Also use this key for the server** ticked, so SSH, Files and the other menus log in with it from now on.
4. Click **Install**.
5. If the server needs a password, the dialog says *The server needs a password for this login.* Type it in
   **Password for this login (used once, not saved)** and click **Install** again.
   *You should see:* *... is installed on ...* (or *... already had ...*). A key is never added twice.
6. Click **Test login** on the key's card and pick the server. This logs in with only this key: no saved password,
   no ssh-agent, no other key.
   *You should see:* *It works. ... accepted ...*. *Not accepted ...* means the key is not on the server yet: the
   dialog then offers **Install on ...**.

*If it fails:* *Not installed: the server's host key was not trusted.*: accept the host key when asked. *That
password did not work.*: check the password, or log in with **Connect** once to be sure it is right.

To give the key to someone (or paste it into a hosting panel), click **Copy public key**: it copies the `.pub` line.

### Import a key

1. Click **Import key...** at the top of **SSH Keys**.
2. Pick the key file (a private key or a `.pub`).
3. Give it a **Name in ~/.ssh** and click **Import**.
   *You should see:* the key in **My keys**.

### More actions on a key

The **⋯** button on a key card has **Edit comment**, **Change passphrase** / **Add a passphrase**, **Make .pub**
(when the public half is missing), **Show private key...** (after a warning; only to move it to another machine you
own) and **Delete (to the trash)**.

Warnings on a card:
- *Others can read it ... ssh refuses such keys*: click **Fix (600)**.
- *No .pub file*: click **Make .pub**.

### authorized_keys, known_hosts and config

- **authorized_keys:** **+ Add key** lets a public key log in to this machine (paste the line, or pick one of your
  keys). The switch on each line turns it off without deleting it (the line is commented out). **Remove** deletes
  it.
- **known_hosts:** type a host in the search box to find its entries (hashed ones too). **Forget host...** removes
  every entry of a host, like `ssh-keygen -R`: do it after a server was reinstalled.
- **config:** **+ Add host** makes a `Host` alias with **HostName**, **Port**, **User**, **ProxyJump (optional)**,
  **IdentityFile** and other options. Then `ssh web` (and the **Host** field of a saved server) can use the short
  name. **Edit as text** edits the whole file; **Save config** writes it.

## See also

- [Files: SFTP and FTP](action:help.open:tutorial:files)
- [Prepare a VPS](action:help.open:tutorial:vps-setup)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
