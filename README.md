# Neximus Agent Coder

A native Linux desktop app for AI coding agents (Claude Code, Codex, Gemini CLI, agy, OpenCode, a shell or your own
command), servers, containers and databases, with an Android companion app and a web server version. Rust, with the
[Raven](https://github.com/oscar-soirey/Raven) GUI library (vendored in `vendor/raven`), packaged as one AppImage.

## Download

The [releases](https://github.com/rznurrochman/neximus-agent-coder/releases) carry:

- `neximus-<version>-x86_64.AppImage`: the desktop app. Make it executable and run it, or install it for your user
  with `scripts/install.sh path/to/neximus-<version>-x86_64.AppImage` (no sudo).
- `neximus-android-<version>.apk`: the Android app (pair it with the desktop from Settings › Phone, or with a server).
- `neximus-server-<version>-x86_64.tar.gz`: the web server version (systemd service):
  `tar -xzf neximus-server-<version>-x86_64.tar.gz && sudo bash neximus-server-<version>/install.sh`.
- `SHA256SUMS`: the checksums of the three files.

Updates: Settings › Version › *Check for updates* (desktop: downloads, checks the SHA-256, backs up the data, installs
and reopens after you confirm), Settings › *Check for updates* on the phone, and the update command for a server.

## Build and install

Step-by-step install, update, backup restore and uninstall with the scripts: [docs/install.md](docs/install.md) (Bahasa Indonesia: [docs/install.id.md](docs/install.id.md)).

```bash
pip install --user cmake ninja        # or: sudo pacman -S cmake ninja
bash scripts/build-raven.sh           # once: the Raven library (target/raven/libraven.a)
cargo run                             # development
bash scripts/build-appimage.sh        # dist/neximus-<version>-x86_64.AppImage
bash scripts/install.sh               # install or update it for this user (no sudo)
```

Development builds carry line numbers only (`cargo build --profile dev-full` for full debug information) and link
with lld (`.cargo/config.toml`). The Raven library is built into `target/raven`.

`scripts/install.sh [file.AppImage]` installs the newest `dist/` AppImage (or the given one) as
`~/.local/bin/neximus.AppImage`, replacing the previous version:

1. It quits a running Neximus cleanly (`neximus --quit`), so the agents keep running in the terminal daemon.
2. It backs up `~/.local/share/neximus` to `~/DATA/Backups/neximus-data-<old>-to-<new>-<time>.tar.zst`.
3. It checks on that snapshot that the new version opens the data and the secrets. If it cannot, nothing is replaced.
4. It removes the old `*.AppImage.bak` copies.
5. It installs the menu entry (with a "Command palette" action), the icon and the `neximus` command.
6. It opens Neximus again.

Options: `--no-launch`, `--no-backup`, `--restart-daemon` (also stops the terminal daemon and every agent),
`--dry-run`. `neximus --version` prints the version.

Needs a Vulkan driver at run time (Mesa, NVIDIA...). It opens native Wayland windows (X11 elsewhere).

## What is new in the native app

- **Agents keep running when the app closes.** Their CLIs run in a small background process (`neximus --pty-daemon`);
  opening Neximus again shows each terminal as it was. Settings key `keepAgentsRunning` (default on).
- **Tray icon and notifications.** Closing the window keeps Neximus in the tray; the icon lists the agents that work
  or wait for you. An agent that finishes working and waits for your answer raises a desktop notification.
- **Command palette** (`Ctrl+K`): every menu, every agent (open, start, stop, todos, VS Code, terminal, history,
  review), plugin actions.
- **Global hotkey.** One Neximus runs per user; `neximus --palette` (or `--show`, `--open AGENT_ID`) talks to the
  running one. Bind it in your desktop, e.g. Hyprland: `bind = SUPER, N, exec, ~/.local/bin/neximus.AppImage --palette`;
  niri: `Mod+N { spawn "/home/<you>/.local/bin/neximus" "--palette"; }` (the installer offers to add it).
- **Virtual pet.** An ape between two braces floats over the desktop (niri, Hyprland, Sway, KDE Plasma; inside the
  window elsewhere) and shows how the agents do: it works, cheers when one finished its turn, and a click opens that
  agent. Drag it anywhere; **Settings > Virtual pet** has its corner, size and monitor. The Android app has it too.
- **History and recordings.** Every agent session is recorded (asciicast v2 in `<data>/recordings`, playable with
  asciinema too). *Search agent history* finds any line an agent printed; *Replay* plays a session from the start or
  from the line found (1×, 2×, 8×).
- **Review changes** before committing: each hunk of `git diff` with Accept (stage), Reject (undo in the file) or Skip,
  then commit what was accepted.
- **Parallel agents in git worktrees**: right-click an agent → *Parallel agent*: a new branch and worktree with the
  same CLI, so several agents work on one repository; *Merge back and remove* when done.
- **Windows of their own**: an agent's CLI can be popped out (another monitor); the layout (window size, pop-outs) is
  restored at the next start.
- **Plugins**: folders in `<data>/plugins/<name>/` with a `plugin.json` adding actions (palette, agent menus) and
  commands run on agent events (`agent.started`, `agent.working`, `agent.waiting`, `agent.exited`, `agent.stopped`).
  *Plugins… → Add an example* writes one to start from.
- **Tools** menu: ports and processes, tasks (test / build), HTTP client, `.env` manager.

## Keyboard

| Keys | |
|---|---|
| `Ctrl+K` | command palette |
| `Ctrl+S` | save the file in the editor |
| `Ctrl+G` | go to line in the focused text editor |
| `Ctrl+Shift+L` | line numbers of the focused editor on / off (Settings › Text editor: on, relative, off for all) |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | copy / paste in a terminal (selecting text also copies it) |
| `Shift+PageUp` / `Shift+PageDown` | scroll a terminal |

## Layout of the code

```
src/main.rs            start, menus, theme, dev hooks
src/term/              terminal: session.rs (PTY, screen, activity), view.rs (painting, keys, mouse),
                       palette.rs (colour schemes), daemon.rs + remote.rs (sessions that outlive the app)
src/agents.rs          agent types, shells, command line, start / stop
src/views/             one module per menu (workspace.rs, network.rs, ...), dialogs, palette, history, review
src/store.rs           the SQLite data
src/secrets.rs         saved passwords (nx1: AES-256-GCM, same key file)
src/sudo.rs            root on this machine (password kept in memory only)
src/tray.rs            tray icon and notifications
src/history.rs         recordings and search
src/plugins.rs         plugins
ui/                    the interface (Raven XML), themes, fonts (JetBrains Mono Nerd Font Mono, OFL)
mobile/flutter/        the Android app (Flutter), a client of the server API (docs/flutter-app.md)
web/                   the web version's page
```

## Checks

```bash
cargo test
NEXIMUS_DATA=/tmp/nx/state.json NEXIMUS_VIEW=ssh cargo run -- --test   # headless: no "raven:" lines
cargo run -- --check-secrets                                           # how many saved passwords open
```

Development hooks: `NEXIMUS_DATA` (another data folder), `NEXIMUS_VIEW` (a menu), `NEXIMUS_OPEN` (an agent's
window), `NEXIMUS_TYPE` (typed into its CLI), `NEXIMUS_FILE` (opened in its editor), `NEXIMUS_POP` (CLI popped out),
`NEXIMUS_DEV=1` (reload the XML files when they change).

## Licence

MIT (see `LICENSE`). The vendored Raven library keeps its Apache 2.0 licence.
