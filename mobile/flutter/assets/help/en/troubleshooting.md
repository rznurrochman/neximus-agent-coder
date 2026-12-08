# Troubleshooting

What to do when Neximus does not start, shows a blank window, cannot find an agent CLI, asks for sudo, or loses passwords, plus where its data and logs are and how to report a bug.

## Neximus does not start, or the window is black or blank

Neximus draws its window with Vulkan. It needs the Vulkan loader and a Vulkan driver for your graphics card.
When they are missing, running it from a terminal prints:

```text
neximus: Raven could not start (is a Vulkan driver installed?)
```

### 1. Check Vulkan

1. Install `vulkaninfo` (package `vulkan-tools` on Arch, Debian/Ubuntu, Fedora and openSUSE).
2. Run:

```bash
vulkaninfo --summary
```

   *You should see:* a *Devices* section with your graphics card (for example *AMD Radeon ...*, *Intel ...*, *NVIDIA ...*).
   *If it fails:* an error such as *Cannot create Vulkan instance* or *ERROR_INCOMPATIBLE_DRIVER*, or only *llvmpipe*,
   means no driver for your card is installed. Go to step 2.

The dependency checker shows the exact command for your system: [Vulkan loader](action:help.open:dep:vulkan) and
[Vulkan driver](action:help.open:dep:vulkan-driver).

### 2. Install the driver

**Arch, CachyOS, Manjaro** (pick your card):

```bash
sudo pacman -S vulkan-icd-loader vulkan-radeon     # AMD
sudo pacman -S vulkan-icd-loader vulkan-intel      # Intel
sudo pacman -S vulkan-icd-loader nvidia-utils      # NVIDIA (proprietary driver)
```

**Debian, Ubuntu, Mint, Pop!_OS** (AMD and Intel):

```bash
sudo apt install libvulkan1 mesa-vulkan-drivers
```

**Fedora** (AMD and Intel):

```bash
sudo dnf install vulkan-loader mesa-vulkan-drivers
```

**openSUSE** (AMD and Intel):

```bash
sudo zypper install libvulkan1 libvulkan_radeon libvulkan_intel
```

**NVIDIA** on Debian, Ubuntu, Fedora or openSUSE: install the NVIDIA driver of your distribution (on Ubuntu, for
example, with *Software & Updates > Additional Drivers*). It brings its own Vulkan driver.

**In a virtual machine** without a graphics card: Mesa's software Vulkan driver works (slower). Arch: `vulkan-swrast`;
Debian, Ubuntu and Fedora: it is part of `mesa-vulkan-drivers`.

3. Log out and in again (or reboot after a new NVIDIA driver), then start Neximus.

## Wayland or X11

Neximus opens a native Wayland window in a Wayland session, and an X11 window elsewhere. On a desktop that draws no
title bars for Wayland apps (GNOME) and without `libdecor`, it uses X11 (XWayland) instead, so the window still gets
a title bar.

To choose yourself, start it with `RAVEN_WINDOW_SYSTEM`:

```bash
RAVEN_WINDOW_SYSTEM=x11 ~/.local/bin/neximus.AppImage       # X11 / XWayland
RAVEN_WINDOW_SYSTEM=wayland ~/.local/bin/neximus.AppImage   # Wayland, even without title bars
```

Try `x11` when the window is blank, flickers, has no title bar, or keyboard input misbehaves under Wayland.
Wayland needs `libwayland-client` and `libxkbcommon`, which every Wayland desktop already has.

To keep the choice, put the variable in the `Exec=` line of your `.desktop` file:
`Exec=env RAVEN_WINDOW_SYSTEM=x11 /home/you/.local/bin/neximus.AppImage`

## Text or terminal font problems

- **Empty boxes instead of symbols** in a terminal (for example in Claude Code): the built-in terminal font lacks
  them, and no system symbol font was found. Neximus looks for *Noto Sans Symbols 2*, *Noto Sans Symbols* and
  *DejaVu Sans*. Check:

```bash
fc-match "Noto Sans Symbols 2"
fc-match "DejaVu Sans"
```

  When the answer names another font, install one of them:

```bash
sudo pacman -S noto-fonts ttf-dejavu             # Arch, CachyOS, Manjaro
sudo apt install fonts-noto-core fonts-dejavu-core   # Debian, Ubuntu, Mint, Pop!_OS
sudo dnf install google-noto-sans-symbols-2-fonts dejavu-sans-fonts   # Fedora
sudo zypper install dejavu-fonts                 # openSUSE
```

  Then start Neximus again.
- **The font I picked is not used** in the terminals: the native terminals always use the built-in JetBrains Mono
  for now. See [Themes](action:help.open:tutorial:themes).
- **Icons are broken in the desktop terminal** (the one the Terminal button opens): install a Nerd Font there
  ([Themes](action:help.open:tutorial:themes)). `fc-match` and `fc-cache` come with
  [fontconfig](action:help.open:dep:fontconfig).

## Docker: permission denied on /var/run/docker.sock

Your user may not open the Docker socket. Neximus then reaches it through sudo and asks for your password, which works
but asks again after each start. To fix it for good, add your user to the `docker` group:

```bash
sudo usermod -aG docker $USER
```

Then log out and in again (or reboot). Check with `docker ps` in a new terminal.
[Docker group](action:help.open:dep:docker-group) · [Docker service](action:help.open:dep:docker-service)

*If it fails:* *Cannot connect to the Docker daemon* means the service is not running:
`sudo systemctl enable --now docker`.

On an SSH server, the SSH user must be in the server's `docker` group in the same way.

## sudo prompts

Menus that need root on this machine (Services, Cron Jobs, Firewall, Files as root, Docker) ask for your sudo password
when they need it.

- Neximus checks it once and keeps it **in memory only**. It is never written to disk. Quitting Neximus forgets it.
- **Settings > sudo** shows whether it is known. **Type it now** gives it in advance; **Forget it** drops it.
  [Open Settings](action:nav.settings)
- On an SSH server, Neximus uses the server's saved password for sudo, or asks; the password typed there is kept until
  you disconnect.
- The **sudo** card is hidden when you run Neximus as root or when `sudo` is not installed
  ([Install sudo](action:help.open:dep:sudo)).

*If it fails:* *sudo did not accept the password of ...*: the password was wrong, or your user may not use sudo (it is
not in the `wheel` or `sudo` group).

## An agent does not start, or its CLI is "not found"

Neximus finds the agent CLIs the way a **login shell** does: it runs `bash -l` and asks it where `claude`, `codex`,
`gemini`, ... are. An agent's terminal is a login shell too. So the CLI must be in the `PATH` that your login files set.

1. Check what a login shell finds:

```bash
bash -lc 'command -v claude codex gemini opencode agy node'
```

   *You should see:* a full path for each CLI you installed.
2. If one is missing, add its folder to the `PATH` in `~/.profile` (or `~/.bash_profile` if you have one). For example:

```bash
# ~/.profile
export PATH="$HOME/.local/bin:$PATH"
export NVM_DIR="$HOME/.nvm"
[ -s "$NVM_DIR/nvm.sh" ] && . "$NVM_DIR/nvm.sh"
```

   Lines in `~/.bashrc` alone are often skipped: many `~/.bashrc` files stop at once when the shell is not interactive.
   Lines in fish's `config.fish` are not read by bash.
3. Open **Settings > Agent CLIs** and click **Check again**.
   *You should see:* the path and version of each CLI.
4. Start the agent again.

Other messages:

- *Bash was not found on this machine. Choose another shell in Settings or on the agent.*: the shell picked in
  **Settings > Shell** (or on the agent) is not installed. Pick another one.
- The CLI starts and asks you to log in: log in once in its terminal ([Agent logins](action:help.open:tutorial:agent-logins)).

## Saved passwords do not open: neximus --check-secrets

Saved passwords are encrypted with the key `~/.config/neximus/secret.key`. To check how many open with this key, run
the AppImage with `--check-secrets` (it works while Neximus runs):

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

It prints only counts, never a password:

```text
secrets: 12 opened, 0 not
```

- *opened*: passwords this key can decrypt.
- *not*: passwords encrypted with **another** `secret.key`: the data was copied from another machine or another user
  without its key, or the key file was replaced. The menus then say *The saved password could not be decrypted here*.

To fix *not*: put the original `secret.key` back (from the old machine or a copy), or type those passwords again in
the server and connection dialogs, or restore a backup made with a passphrase
([Backup and restore](action:help.open:tutorial:backup)).

## The terminal daemon (agents that keep running)

Agents keep running when you close the Neximus window, and even when you quit Neximus. Their CLIs run in a small
background process, `neximus --pty-daemon`, which Neximus starts by itself. When you open Neximus again, it shows each
terminal as it was ([Keep agents running](action:help.open:tutorial:keep-running)).

See whether it runs:

```bash
pgrep -af -- --pty-daemon
```

**Stop it the clean way:** switch off every agent in the Workspace, then quit Neximus. The daemon ends by itself about
two minutes after nothing runs in it and no Neximus window is connected.

**Stop it at once** (this also ends every agent CLI that still runs in it, without saving their work):

```bash
pkill -f -- --pty-daemon
```

**Turn the feature off:** the setting `keepAgentsRunning` (default on) has no switch in the window yet. With it off,
agents run inside Neximus and stop when it quits. Quit Neximus first, then:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "INSERT OR REPLACE INTO settings (key, value) VALUES ('keepAgentsRunning', 'false');"
```

Use `'true'` to turn it on again. `sqlite3` is in the package `sqlite` (Arch, Fedora) or `sqlite3` (Debian, Ubuntu,
openSUSE).

## Reset the menu rail and the window layout

**The rail** (the menu bar on the left): right-click the Neximus logo at its top.

- **Reset order and hidden menus** brings back every hidden menu, in the original order.
- **Show ...** brings back one hidden menu.
- **Pin the menu open** / **Unpin the menu** keeps the rail open with its labels, or lets it slide.

Right-click a menu for **Move up**, **Move down** and **Hide this menu**. These choices are the setting `nativeRail`.

**The window layout** (the window's size and which agent terminals are popped out into their own windows) is saved
every few seconds as the setting `nativeLayout`, and restored at the next start. To change it, resize the window and
close the pop-out windows; the new layout is saved by itself.

To reset it completely (for example when the window opens too large, or keeps opening pop-out windows you do not want):

1. Quit Neximus (**Settings > Quit Neximus**). The layout is saved while Neximus runs, so it must be closed.
2. Run:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "DELETE FROM settings WHERE key = 'nativeLayout';"
```

3. Start Neximus. It opens with the default size and no pop-out windows.

The same with `'nativeRail'` resets the rail, pin included.

## Where data lives

| What | Where |
|---|---|
| Everything saved (agents, servers, flows, notes, settings, ...) | `~/.local/share/neximus/neximus.db` |
| Monitor history | `~/.local/share/neximus/monitor.db` |
| Agent recordings (asciicast v2) | `~/.local/share/neximus/recordings/` |
| Plugins | `~/.local/share/neximus/plugins/` |
| Note attachments, SQL scripts | `~/.local/share/neximus/notes/`, `~/.local/share/neximus/sql/` |
| Copies made before a restore | `~/.local/share/neximus/neximus.db.before-restore-<time>` |
| The key of saved passwords | `~/.config/neximus/secret.key` |

- `XDG_DATA_HOME` and `XDG_CONFIG_HOME` move these folders, as usual.
- `NEXIMUS_DATA` names a file (`/some/folder/state.json`); its folder becomes the data folder. Each data folder is
  its own Neximus: `NEXIMUS_DATA=/tmp/nx/state.json ~/.local/bin/neximus.AppImage` starts a separate, empty one.
- `NEXIMUS_KEY_FILE` names another key file.

The Electron app uses the same files. Do not run both at the same time.

## Logs

Neximus writes no log file. It prints problems to its standard error (lines starting with `neximus:` or `raven:`).
To see them, start it from a terminal:

1. Quit Neximus first (**Settings > Quit Neximus**). Only one Neximus runs per user: while one runs, a second start
   only brings the first one to the front and prints nothing.
2. Start it from a terminal and keep a copy of what it prints:

```bash
~/.local/bin/neximus.AppImage 2>&1 | tee ~/neximus.log
```

3. Do what goes wrong, then close Neximus. The file `~/neximus.log` holds the messages.

## Report a bug

Neximus Agent Coder is made by **rznurrochman** on GitHub: https://github.com/rznurrochman (also **Settings > About >
GitHub profile**). Look for the project's repository there and open an issue.

Include:

- the version (**Settings > About**, for example *Neximus Agent Coder v0.3.0*);
- your distribution and desktop, and whether the session is Wayland or X11: `echo $XDG_SESSION_TYPE`;
- your graphics card and the output of `vulkaninfo --summary` for window problems;
- what you did, what you expected, and what happened, step by step;
- the log (see above), and for password problems the output of `--check-secrets`.

Before you send a log, read it and remove anything private: server names, user names, paths, tokens.
Never send `secret.key`, `neximus.db` or a backup file.
