# Install the AppImage

Put the Neximus AppImage in `~/.local/bin`, add it to your application menu, and set it up on Hyprland, KDE Plasma or GNOME.

## What you need

- The file `neximus-<version>-x86_64.AppImage` (download it, or build it, see below).
- A Vulkan driver (Mesa for AMD and Intel, the NVIDIA driver for NVIDIA). Check it in the dependency checker:
  [Vulkan loader](action:help.open:dep:vulkan) and [Vulkan driver](action:help.open:dep:vulkan-driver).
- FUSE 2, so the AppImage can mount itself (or use `--appimage-extract-and-run`, see below).

## Build it yourself (optional)

Skip this when you downloaded the AppImage. In the source folder of Neximus:

```bash
pip install --user cmake ninja        # or on Arch: sudo pacman -S cmake ninja
bash scripts/build-raven.sh           # once: builds the Raven GUI library
bash scripts/build-appimage.sh        # writes dist/neximus-<version>-x86_64.AppImage
```

*You should see:* the last line says `AppImage: .../dist/neximus-<version>-x86_64.AppImage` with its size.

*If it fails:* the script needs Rust (`cargo`), CMake 3.16+, a C compiler, and either `appimagetool` or the
AppImage tools of electron-builder. The error line names what is missing.

## 1. Put the AppImage in place

1. Create the folder for your own programs:

   ```bash
   mkdir -p ~/.local/bin
   ```

2. Copy the AppImage there under a fixed name (change the source path to where your file is):

   ```bash
   cp ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage
   ```

3. Make it executable:

   ```bash
   chmod +x ~/.local/bin/neximus.AppImage
   ```

4. Check that `~/.local/bin` is on your `PATH`:

   ```bash
   echo "$PATH" | tr ':' '\n' | grep -x "$HOME/.local/bin"
   ```

   *You should see:* `/home/<you>/.local/bin`. Most distributions add it at login once the folder exists, so log
   out and in again if the line is empty.

   *If it fails:* add it yourself. For Bash and Zsh, add this line to `~/.profile` (or `~/.zprofile`):

   ```bash
   export PATH="$HOME/.local/bin:$PATH"
   ```

   For fish: `fish_add_path ~/.local/bin`.

> A fixed name (`neximus.AppImage`) means a new version only replaces the file: the menu entry, the autostart
> and the hotkey keep working.

## 2. Start it once from a terminal

```bash
~/.local/bin/neximus.AppImage
```

*You should see:* the Neximus window with the Workspace.

*If it fails:*

- `dlopen(): error loading libfuse.so.2` or `AppImages require FUSE to run`: install FUSE 2:

  | Distribution | Command |
  |---|---|
  | Arch, CachyOS, Manjaro | `sudo pacman -S fuse2` |
  | Debian, Ubuntu up to 23.10, Mint, Pop | `sudo apt install libfuse2` |
  | Ubuntu 24.04 and newer | `sudo apt install libfuse2t64` |
  | Fedora | `sudo dnf install fuse-libs` |
  | openSUSE | `sudo zypper install libfuse2` |

  Or run it without FUSE (it unpacks itself into a temporary folder at every start, a little slower):

  ```bash
  ~/.local/bin/neximus.AppImage --appimage-extract-and-run
  ```

- `neximus: Raven could not start (is a Vulkan driver installed?)`: install the Vulkan loader and the driver of
  your graphics card: [Vulkan loader](action:help.open:dep:vulkan), [Vulkan driver](action:help.open:dep:vulkan-driver).
  `vulkaninfo --summary` (package `vulkan-tools`) lists the GPUs Vulkan sees.
- `neximus: cannot open the data in ...`: the data folder `~/.local/share/neximus` is not writable. Check its owner
  with `ls -ld ~/.local/share/neximus`.

## 3. Add it to the application menu

1. Copy the icon. Either take it out of the AppImage:

   ```bash
   cd /tmp
   ~/.local/bin/neximus.AppImage --appimage-extract neximus.png
   mkdir -p ~/.local/share/icons/hicolor/512x512/apps
   cp squashfs-root/neximus.png ~/.local/share/icons/hicolor/512x512/apps/neximus.png
   rm -rf squashfs-root
   ```

   or, in the source folder, copy `packaging/neximus.png` to the same place.

2. Write the menu entry. This is `packaging/neximus.desktop` with the full path of the AppImage (a menu entry does
   not understand `~`) and of the icon:

   ```bash
   mkdir -p ~/.local/share/applications
   cat > ~/.local/share/applications/neximus.desktop <<EOF
   [Desktop Entry]
   Type=Application
   Name=Neximus Agent Coder
   Comment=Dashboard for AI coding agents, servers and databases
   Exec=$HOME/.local/bin/neximus.AppImage %U
   Icon=$HOME/.local/share/icons/hicolor/512x512/apps/neximus.png
   Terminal=false
   Categories=Development;
   StartupWMClass=neximus
   EOF
   ```

   If you need `--appimage-extract-and-run`, put it at the end of the `Exec=` line, before `%U`.

3. Let the desktop read it again:

   ```bash
   update-desktop-database ~/.local/share/applications
   ```

   *You should see:* no output. **Neximus Agent Coder** appears in the application menu under Development (on
   some desktops after a few seconds or a new login).

   *If it fails:* `update-desktop-database` comes with `desktop-file-utils`; without it, the menu usually still
   picks the entry up after a new login. `desktop-file-validate ~/.local/share/applications/neximus.desktop` points
   at mistakes in the file.

## 4. Your desktop

Neximus opens a native Wayland window in a Wayland session and an X11 window elsewhere. On a Wayland desktop that
draws no title bars (GNOME) it needs `libdecor` for a native Wayland window; without it, it uses XWayland by itself.

To choose yourself, start it with the variable `RAVEN_WINDOW_SYSTEM`:

```bash
RAVEN_WINDOW_SYSTEM=x11 ~/.local/bin/neximus.AppImage       # always X11 (XWayland in a Wayland session)
RAVEN_WINDOW_SYSTEM=wayland ~/.local/bin/neximus.AppImage   # always Wayland, also without libdecor
```

In a menu entry: `Exec=env RAVEN_WINDOW_SYSTEM=x11 /home/<you>/.local/bin/neximus.AppImage %U`.

### Hyprland

Neximus runs as a native Wayland client. Its app id (window class) is `neximus`.

1. Start it with the session: add to `~/.config/hypr/hyprland.conf`:

   ```ini
   exec-once = ~/.local/bin/neximus.AppImage
   ```

   It opens its window at login. Put the line after the one that starts your bar, so the tray icon finds the bar.
2. A global hotkey for the command palette:

   ```ini
   bind = SUPER, N, exec, ~/.local/bin/neximus.AppImage --palette
   ```

   See [A global hotkey](action:help.open:tutorial:hotkey).
3. The tray icon needs a bar with a tray, for example the `tray` module of waybar. Notifications need a
   notification daemon (mako, dunst, swaync...).
4. Window rules are optional. Match the class `neximus`; a popped-out agent CLI has the title `<agent> — Neximus`.
   The rule syntax depends on your Hyprland version, so follow its wiki.

### KDE Plasma

1. The entry appears in the application launcher by itself. To change it, right-click the launcher and choose
   **Edit Applications…** (the KDE Menu Editor).
2. Start with the session: **System Settings > Autostart > Add… > Add Application…**, then pick
   **Neximus Agent Coder**.
3. The tray icon and the notifications work out of the box (the system tray of Plasma).

### GNOME

1. The app grid picks up the `.desktop` file by itself: search for **Neximus**.
2. Start with the session: copy the entry to the autostart folder (this works on most desktops):

   ```bash
   mkdir -p ~/.config/autostart
   cp ~/.local/share/applications/neximus.desktop ~/.config/autostart/
   ```

3. GNOME shows no tray icons by itself. Install and turn on the **AppIndicator and KStatusNotifierItem Support**
   extension (Ubuntu has it already):

   | Distribution | Command |
   |---|---|
   | Arch, CachyOS, Manjaro | `sudo pacman -S gnome-shell-extension-appindicator` |
   | Debian, Ubuntu, Mint, Pop | `sudo apt install gnome-shell-extension-appindicator` |
   | Fedora | `sudo dnf install gnome-shell-extension-appindicator` |
   | openSUSE | `sudo zypper install gnome-shell-extension-appindicator` |

   Then log out and in, and turn it on in the **Extensions** app or with:

   ```bash
   gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
   ```

4. For a native Wayland window on GNOME, install `libdecor` (Arch `libdecor`, Debian/Ubuntu `libdecor-0-0`,
   Fedora `libdecor`, openSUSE `libdecor-0-0`). Without it Neximus runs through XWayland, which works too.

## Update to a new version

1. Quit Neximus (**Settings > Quit Neximus**, or **Quit Neximus** in the tray menu).
2. Copy the new AppImage next to the old one, make it executable, then move it over the old one. Moving (instead of
   copying over it) leaves the old file intact for programs that still run from it, such as the terminal daemon:

   ```bash
   cp ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage.new
   chmod +x ~/.local/bin/neximus.AppImage.new
   mv -f ~/.local/bin/neximus.AppImage.new ~/.local/bin/neximus.AppImage
   ```

3. Start Neximus. Your data stays in `~/.local/share/neximus`.

> Agents that kept running in the terminal daemon go on running in the old daemon until they stop and the daemon
> leaves. See [Agents keep running](action:help.open:tutorial:keep-running).

## Remove it

```bash
rm ~/.local/bin/neximus.AppImage ~/.local/share/applications/neximus.desktop
rm -f ~/.config/autostart/neximus.desktop ~/.local/share/icons/hicolor/512x512/apps/neximus.png
```

Your data stays in `~/.local/share/neximus` and `~/.config/neximus/secret.key` until you delete them yourself.
