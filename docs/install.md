# Installing Neximus Agent Coder with the scripts

(Bahasa Indonesia: [install.id.md](install.id.md))

This guide covers two install scripts:

- **Desktop (AppImage):** `scripts/install.sh`. Installs for your own account, no sudo.
- **Server (web version, systemd):** `install.sh` inside the server package. Installs on one server; needs sudo.

The Android app is installed from its APK (see the last section).

The files are on the [Releases](https://github.com/rznurrochman/neximus-agent-coder/releases) page:

| File | For |
|---|---|
| `neximus-<version>-x86_64.AppImage` | Linux desktop |
| `neximus-server-<version>-x86_64.tar.gz` | Linux server (web version) |
| `neximus-android-<version>.apk` | Android phone |
| `SHA256SUMS` | Checksums of the three files |

Check the downloads before installing. Run this in the folder you downloaded them to:

```bash
sha256sum -c SHA256SUMS --ignore-missing
```

---

## 1. Desktop: `scripts/install.sh`

### Requirements

- Linux x86_64 with a Wayland or X11 desktop session.
- A Vulkan driver (Mesa, NVIDIA, …).
- `bash`, `tar`, `coreutils`.
- Optional:
  - `sqlite3`: safer database snapshots while something is being written.
  - `zstd`: smaller backups. Without it, backups use gzip.
- No sudo needed.

### Usage

From the project folder (a `git clone` or the downloaded sources):

```bash
# the newest AppImage in dist/ (made by scripts/build-appimage.sh)
bash scripts/install.sh

# or an AppImage downloaded from Releases
bash scripts/install.sh ~/Downloads/neximus-0.5.6-x86_64.AppImage
```

The same script **updates**: run it again with a newer AppImage.

A copy of this script is also inside the AppImage (`usr/share/neximus/install.sh`). The app's **Settings › Version › Check for updates › Update now** uses that copy, with exactly the steps below.

### Options

| Option | What it does |
|---|---|
| `--no-launch` | Do not open Neximus when done |
| `--no-backup` | Skip the data backup (not recommended) |
| `--restart-daemon` | Also stop the terminal daemon: **every running agent stops**. Use only when the release notes ask for it |
| `--dry-run` | Only print what would be done, change nothing |
| `-h`, `--help` | Help |

Environment variables:

- `NEXIMUS_BACKUPS`: the backup folder. The default is `~/DATA/Backups`, or `~/.local/share/neximus-backups` when that cannot be made.
- `XDG_DATA_HOME`: the data location. The default is `~/.local/share`.

### What it does, in order

1. **Checks the AppImage.** It must be a Neximus 0.3+ AppImage. Its version is read from its `.desktop` file without starting it, and the old → new version is shown.
2. **Quits the running Neximus cleanly** (`neximus --quit`).
   - The terminal daemon **keeps running**, so your agents do not stop and their terminals come back as they were.
   - Left running as well: the Guard helper and scheduled SQL jobs.
   - If Neximus does not quit within about 20 seconds, the script stops and changes nothing.
3. **Backs up the data** in `~/.local/share/neximus`.
   - First a snapshot is taken in `~/.cache/neximus-install.*`. The SQLite databases are copied with `.backup`, so a write in progress cannot tear them.
   - The snapshot is packed into `~/DATA/Backups/neximus-data-<old>-to-<new>-<time>.tar.zst`.
4. **Checks that the new version reads your data**, on a *copy* of the snapshot, never on the real data.
   - The agents, settings and saved passwords must open.
   - If they do not, **nothing is replaced** and your data is unchanged.
5. **Replaces** `~/.local/bin/neximus.AppImage`. The new file is written next to it and then renamed over it, so a copy that is still running is not damaged. Old `*.AppImage.bak` / `*.AppImage.old` copies are removed.
6. **Installs**:
   - the menu entry (with a *Command palette* action);
   - the icon;
   - the `neximus` command (`~/.local/bin/neximus`).
7. **Opens Neximus again** when there is a desktop session, unless `--no-launch` was given.

### Where things go

| What | Where |
|---|---|
| Program | `~/.local/bin/neximus.AppImage` (+ link `~/.local/bin/neximus`) |
| Menu entry, icon | `~/.local/share/applications/neximus.desktop`, `~/.local/share/icons/hicolor/512x512/apps/neximus.png` |
| Data (agents, notes, connections, settings) | `~/.local/share/neximus` |
| Key of the saved passwords | `~/.config/neximus/secret.key` |
| Backup of each install | `~/DATA/Backups/neximus-data-*.tar.zst` |

If `~/.local/bin` is not in your `PATH`, add it so the `neximus` command works. fish: `fish_add_path ~/.local/bin`. bash/zsh: add `export PATH="$HOME/.local/bin:$PATH"` to your rc file.

A global hotkey for the command palette is bound in your desktop, since Wayland gives apps none. For example, in Hyprland:

```
bind = SUPER, N, exec, neximus --palette
```

In niri, `scripts/install.sh` offers to add the bind itself (it asks first, backs up `config.kdl` and runs
`niri validate`). By hand: a file `~/.config/niri/neximus.kdl` with
`binds { Mod+N { spawn "/home/<you>/.local/bin/neximus" "--palette"; } }` and `include "neximus.kdl"` at the end of
`config.kdl` (niri 25.11+). Help > A global hotkey has the details.

### Restoring a backup

```bash
neximus --quit
mv ~/.local/share/neximus ~/.local/share/neximus.broken
tar --zstd -xf ~/DATA/Backups/neximus-data-<...>.tar.zst -C ~/.local/share
```

Then install the AppImage version that matches the backup (the old version is in the backup's file name).

### Uninstalling

```bash
neximus --quit
rm -f ~/.local/bin/neximus.AppImage ~/.local/bin/neximus \
      ~/.local/share/applications/neximus.desktop \
      ~/.local/share/icons/hicolor/512x512/apps/neximus.png
# data (optional, permanent):  rm -rf ~/.local/share/neximus ~/.config/neximus
```

A terminal daemon that is still running stops with `pkill -f 'neximus.* --pty-daemon'`. This also stops every agent.

### Troubleshooting

| Message | Meaning / fix |
|---|---|
| `is not a Neximus 0.3+ AppImage` | Not a Neximus AppImage, or a broken download: check it with `sha256sum -c SHA256SUMS` |
| `Neximus (PID …) did not quit` | Quit Neximus yourself (tray › Quit), then run the script again |
| `The new version could not open the data` | The new version was not installed and your data is unchanged. Report the lines above it |
| `Some secrets did not open with the new version` | Those saved passwords are kept as they are. Check `~/.config/neximus/secret.key` |
| `… is not in PATH` | Add `~/.local/bin` to `PATH` (see above) |
| No window / Vulkan error | Install a Vulkan driver (e.g. `vulkan-radeon`, `vulkan-intel`, `nvidia-utils`) |

---

## 2. Server (web version): `install.sh` in the server package

For a Linux server with systemd. Neximus runs as the `neximus.service` service and listens on `127.0.0.1` only. Reach it from outside through a Cloudflare Tunnel or your own reverse proxy.

```bash
tar -xzf neximus-server-0.5.6-x86_64.tar.gz
sudo bash neximus-server-0.5.6/install.sh
```

### Options

| Option | What it does |
|---|---|
| `--user NAME` | The account Neximus and its agents run as. Default `neximus`, made when missing |
| `--port N` | The port on `127.0.0.1`. Default `4777` |
| `--projects SPEC` | The projects folders, e.g. `"work=/srv/work;home=/srv/home"`, or one folder. Default `/srv/neximus/projects`. Change them later in Settings › Projects folders |
| `--tunnel-token TOKEN` | Connect a Cloudflare Tunnel made in the Cloudflare dashboard (Zero Trust › Networks › Tunnels) |
| `--password-file FILE` | Read the admin password from FILE. Without it, the password is asked for when none is set yet |
| `--no-deps` | Do not install the packages it needs (libX11, git, ssh, tar, zstd, rsync, curl) |
| `--uninstall` | Stop and remove the service and the program. The data and the projects folders stay |
| `-h`, `--help` | Help |

### What it does

1. Installs the packages it needs (unless `--no-deps`).
2. Creates the `--user` account when it is missing.
3. Installs the program to `/opt/neximus` and `/usr/local/bin/neximus`.
4. Writes the systemd service `neximus.service` (`NEXIMUS_BIND=127.0.0.1`, `NEXIMUS_PORT`, `NEXIMUS_PROJECTS`).
5. Asks for or sets the admin password when none is set yet.
6. Sets the projects folders.
7. Starts (or restarts) the service, and the Cloudflare Tunnel when `--tunnel-token` is given.
8. Checks that Neximus answers on `http://127.0.0.1:<port>/login`.

**Update:** unpack a newer package and run its `install.sh` the same way. The program is replaced, the service restarted, the data kept, and agents keep running.

In the phone app, **Settings › Server › Check server update** shows the update command to copy.

### After installing

| What | Command / place |
|---|---|
| Logs | `journalctl -u neximus -f` |
| Change the admin password | `sudo -u neximus neximus --set-password` |
| Data | `~neximus/.local/share/neximus` |
| Service status | `systemctl status neximus` |
| Remove | `sudo bash neximus-server-<version>/install.sh --uninstall` |

---

## 3. Android

Install `neximus-android-<version>.apk`. Android may ask you to allow "Install unknown apps" for your browser or file manager. New versions are signed with the same key, so they update the installed app in place and keep its data.

Then pair the phone with the desktop (Settings › Phone › Pair phone, scan the QR) or with a server.

Later updates: **Settings › Check for updates** in the phone app. The APK is downloaded from GitHub and its SHA-256 is checked before it goes to Android's installer.
