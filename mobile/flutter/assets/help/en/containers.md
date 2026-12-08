# Containers: Docker and Podman

Manage containers, images and volumes, with terminals, logs and a file editor, on this machine or on a server over SSH.

## Two menus, one tool

The **Docker** and **Podman** menus look and work the same. Both talk to the engine's API (Podman has a
Docker-compatible one). Each menu has five tabs:

| Tab | What it does |
|---|---|
| **Containers** | Every container with its state, image, ports and compose project. Start, stop, restart, pause, inspect, delete, **+ Run container** |
| **Images** | Tags, size, age, which containers use them. **Pull**, **Run**, **Delete**, **Remove dangling** |
| **Volumes** | Storage, users, size. **+ Create volume**, **Files**, **Backup**, **Restore**, **Clone**, **Details**, **Delete**, **Remove unused**, and disk usage cards |
| **Terminal** | Shells inside running containers, and log streams, as tabs |
| **Files** | The file system of a container or a volume, with an editor |

At the top, the host picker chooses **where the engine runs**: **This machine**, or one of your saved SSH servers.

[Open Docker](action:nav.docker) · [Open Podman](action:nav.podman)

## Set up Docker on this machine

You only need this to use Docker on this computer. For a server, see *Docker or Podman on a server* below.

### 1. Install Docker

[Check Docker](action:help.open:dep:docker) shows the exact command for your distribution. Usually:

```bash
# Arch, CachyOS, Manjaro
sudo pacman -S docker

# Debian, Ubuntu, Mint, Pop!_OS (the distribution's package)
sudo apt install docker.io

# Fedora (the distribution's package)
sudo dnf install moby-engine

# openSUSE
sudo zypper install docker
```

You can also use Docker's own packages (`docker-ce`) from https://docs.docker.com/engine/install/. Use one or the
other, not both.

### 2. Start the service

```bash
sudo systemctl enable --now docker
```

*You should see:* `systemctl status docker` says *active (running)*.
[Check the Docker service](action:help.open:dep:docker-service).

### 3. Let your user use Docker

```bash
sudo groupadd -f docker
sudo usermod -aG docker $USER
```

Then **log out and log in again** (or restart) so the new group applies. To use it at once in one terminal only,
run `newgrp docker`. Neximus must be started from a session that has the group, so restart Neximus after you log in
again. [Check the docker group](action:help.open:dep:docker-group).

> Being in the `docker` group is the same as having root on this machine. If you do not want that, skip this step:
> Neximus then reaches the socket through sudo and asks for your password (see below).

### 4. Connect

1. Open the **Docker** menu.
2. Keep **This machine** in the host picker and click **Connect**.
   *You should see:* *Connected to Docker on This machine* and your containers.

*If it fails:*
- *Docker is not running on this machine. Start it (sudo systemctl start docker) and connect again.*: do step 2.
- *permission denied* on `/var/run/docker.sock`: your user is not in the `docker` group yet, or you did not log in
  again after step 3. Check with `id -nG`: the list must contain `docker`. Until then, Neximus offers to reach the
  socket through sudo: type your sudo password when it asks. This needs `socat`, `python3` or `nc` on this machine.
- A rootless Docker is found by itself (its socket in `$XDG_RUNTIME_DIR/docker.sock`).

## Set up Podman on this machine

### 1. Install Podman

[Check Podman](action:help.open:dep:podman). Usually:

```bash
# Arch, CachyOS, Manjaro
sudo pacman -S podman

# Debian, Ubuntu, Mint, Pop!_OS
sudo apt install podman

# Fedora (often already installed)
sudo dnf install podman

# openSUSE
sudo zypper install podman
```

### 2. Enable the API socket

Neximus talks to Podman's API socket, not to the `podman` command. For your own (rootless) containers:

```bash
systemctl --user enable --now podman.socket
```

*You should see:* the socket at `$XDG_RUNTIME_DIR/podman/podman.sock` (usually `/run/user/1000/podman/podman.sock`).

For rootful Podman (containers run by root):

```bash
sudo systemctl enable --now podman.socket
```

Neximus tries your rootless socket first, then the rootful one (`/run/podman/podman.sock`) through sudo.

### 3. Connect

1. Open the **Podman** menu.
2. Keep **This machine** and click **Connect**.
   *You should see:* *Connected to Podman on This machine*.

*If it fails:* *Podman's API socket is not enabled on this machine.*: do step 2 and connect again.

## Docker or Podman on a server

1. Save the server in the **SSH** menu ([SSH tutorial](action:help.open:tutorial:ssh)). A key or ssh-agent works best.
2. On the server, install Docker or Podman as above.
3. On the server, let the SSH user use it:
   - Docker: `sudo usermod -aG docker <user>`, then log in again;
   - Podman rootless: `systemctl --user enable --now podman.socket` and `sudo loginctl enable-linger <user>` (so the
     socket keeps running when you are not logged in); rootful: `sudo systemctl enable --now podman.socket`.
4. In Neximus, open **Docker** (or **Podman**), pick the server in the host picker and click **Connect**.
5. The first time, check the host key and click to trust it.
   *You should see:* *Connected to Docker on ...* and the server's containers.

Nothing has to be installed on the server for Neximus itself. Docker: the server's `/var/run/docker.sock` is
forwarded over SSH, or `docker system dial-stdio` runs there. Podman: its socket is forwarded, or reached with
`socat`, `python3` or `nc` on the server.

*If it fails:* *... Add the SSH user to the "docker" group (`sudo usermod -aG docker <user>`) and log in again.*: do
step 3 on the server.

Advanced: `DOCKER_HOST` (e.g. `unix://...` or `ssh://user@host`) and `CONTAINER_HOST`, set before starting Neximus,
change what **This machine** means, as with the `docker` and `podman` commands.

## Containers

- The chips **All**, **Running**, **Stopped** and the search box (name, image, port, stack) filter the list.
  Containers of one compose project are grouped together.
- Buttons on a container: **Start** / **Stop** / **Restart** / **Pause** / **Unpause**, **Terminal** (running only),
  **Logs**, **Files**, **Inspect** (mounts, stats and the JSON) and **Delete** (click again on **Sure?**).
- A published port is a button: on this machine it opens `http://localhost:<port>` in your browser.
- The list follows the engine's events, so changes made elsewhere (`docker compose up` in a terminal) show up by
  themselves.

### Run a container

1. Click **+ Run container**.
2. Type the **Image**, e.g. `nginx:alpine`. A missing image is pulled first.
3. Optional: **Name**, **Ports (host:container, separated by commas)** such as `8080:80`, **Environment** (one
   `KEY=value` per line), **Volumes** (one per line, `host path or volume name : container path[:ro]`, or **Add
   volume** to pick one), a **Command**, a **Restart policy** (`no`, `unless-stopped`, `always`, `on-failure`).
4. Options: **Keep a terminal open (-it), for images like ubuntu** and **Remove when it stops (--rm)**.
5. Click **Run**.
   *You should see:* the new container, running.

## Images

1. Type an image in **Pull an image, e.g. nginx:alpine** and click **Pull**.
   *You should see:* the progress, then *Pulled ...*. **✕** cancels a pull.
2. **Run** on an image opens *Run container* with it.
3. **Delete** removes an image (click again on **Sure?**). An image still in use asks before a force delete.
4. **Remove dangling** removes untagged images no container uses.

## Volumes

- **+ Create volume** makes a volume: **Local (the engine's own storage)**, **Folder on the host (bind)**, **NFS
  share** or **CIFS / SMB share** (server, path, username, password, domain, mount options).
- **Files** opens the volume in the Files tab. **Backup** saves everything in it as `.tar.gz`. **Restore** unpacks
  a `.tar` or `.tar.gz` into it (**Merge** or **Replace**). **Clone** copies it to a new volume. **Details** shows its
  options and JSON.
- **Remove unused** deletes every volume no container uses. Their data is gone for good.
- The cards above the list show the disk used by images, containers, volumes and the build cache.

Volume files, backup, restore and clone use a small helper container (`busybox`, pulled once) that is hidden from
the lists and removed after 10 idle minutes.

## Terminal and logs

1. On a running container click **Terminal**, or open the **Terminal** tab, pick the container, and click **Open
   terminal**. **Command** defaults to `bash`, else `sh`; **User** is optional (e.g. `root` or `1000:1000`).
   *You should see:* a shell inside the container.
2. **Logs** follows the container's output (the last 500 lines first); errors (stderr) are red.
3. Each session is a tab. Sessions keep running when you switch menus. Closing a tab ends its session.
4. Copy with the selection or `Ctrl+Shift+C`, paste with `Ctrl+Shift+V`.

## Files in a container

1. Click **Files** on a container (or a volume), or open the **Files** tab and pick it.
2. Browse: double-click a folder, `Backspace` goes up, type a path and press `Enter`, `F5` refreshes.
3. **+ File**, **+ Folder**, **Upload** (or drop files on the list), **Download** (a folder comes as `.tar`),
   **Rename** (`F2`), **Chmod**, **Delete** (`Del`), **Select all** (`Ctrl+A`).
4. **Edit** (or `Enter`) opens a text file (UTF-8, up to 5 MB). Save with `Ctrl+S`.

A stopped container, or one without a shell, can still be read and written, but not renamed, chmodded or deleted in.

## See also

- [SSH and SSH Keys](action:help.open:tutorial:ssh)
- [Publish: deploy with Docker](action:help.open:tutorial:publish)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
