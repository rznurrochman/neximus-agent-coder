# FAQ

Short answers to common questions: internet, passwords, X11, the Electron app, updates, uninstalling and privacy.

## Does Neximus need the internet?

Neximus itself does not. It runs on your machine, and its menus work on this machine and on your servers over SSH.
What needs the internet is what you use through it: the agent CLIs talk to their AI services, installers download
packages, Let's Encrypt certificates and git pulls reach their servers.

## Does Neximus send my data anywhere?

Neximus has no telemetry and no update check. It only connects where you ask it to: your SSH servers, databases,
Docker hosts, the URLs of the HTTP tab, and the installers you start. The **Usage** numbers of the agents are read
from the logs the CLIs keep on this machine. The agent CLIs themselves send your prompts to their own services, as
they do outside Neximus.

## Where are my passwords stored?

In `~/.local/share/neximus/neximus.db`, encrypted (AES-256-GCM) with a key that is kept apart from the data, in
`~/.config/neximus/secret.key`. A copy of the data folder alone gives no passwords away. The sudo password is never
stored: it is kept in memory only. See [Backup and restore](action:help.open:tutorial:backup) to move passwords to
another machine.

## Does it run on X11?

Yes. It opens a native Wayland window in a Wayland session and an X11 window elsewhere. You can force one with
`RAVEN_WINDOW_SYSTEM=x11` or `RAVEN_WINDOW_SYSTEM=wayland` ([Troubleshooting](action:help.open:tutorial:troubleshooting)).

## What does it need on my machine?

A Vulkan driver (Mesa or NVIDIA) to draw the window. Everything else depends on the menus you use: `git`, `ssh`,
Docker, the agent CLIs, ... The dependency checker in the Help menu shows what is installed and the command for what
is missing. See [Install the AppImage](action:help.open:tutorial:install-appimage).

## Does it run on Windows or macOS?

The native app is for Linux. The Electron version (in the project's `legacy/` folder) also runs on Windows.

## Can I run the Electron app and the native app at the same time?

No. Both read and write the same data (`neximus.db`, `secret.key`), but each keeps its own state in memory. Quit one
before you start the other. Switching back and forth is fine: agents, notes, servers and settings carry over
([Moving from the Electron app](action:help.open:tutorial:migrate-electron)).

## Can I start two Neximus windows?

One Neximus runs per user. Starting it again (from the menu, a terminal or a hotkey) brings the running one to the
front. `--palette` opens its command palette and `--open AGENT_ID` opens an agent's window
([Global hotkey](action:help.open:tutorial:hotkey)).

## Does closing the window stop my agents?

No. Closing the window keeps Neximus in the tray. Even after quitting, agents keep running in a small background
process and are shown again at the next start ([Keep agents running](action:help.open:tutorial:keep-running)).
Switch an agent off to stop it.

## How do I update the AppImage?

There is no built-in updater. To update:

1. Get the new AppImage file.
2. Quit Neximus (**Settings > Quit Neximus**).
3. Replace the old file with the new one, for example:

```bash
mv ~/Downloads/neximus-*-x86_64.AppImage ~/.local/bin/neximus.AppImage
chmod +x ~/.local/bin/neximus.AppImage
```

4. Start Neximus. **Settings > About** shows the new version.

Your data is not in the AppImage, so it stays as it is. Agents that run in the background are started from the old
file: for the cleanest update, switch them off before step 2.

## How do I uninstall it?

1. Switch off your agents, then quit Neximus (**Settings > Quit Neximus**).
2. Delete the AppImage file, and the `.desktop` file or hotkey you made for it.
3. To delete your data as well (agents, servers, notes, saved passwords: this cannot be undone, and the Electron app
   uses the same data):

```bash
rm -r ~/.local/share/neximus ~/.config/neximus
```

Make a backup first if you may want it back ([Backup and restore](action:help.open:tutorial:backup)).

## Do I need a Nerd Font?

Not for Neximus: its terminals have a built-in font with powerline glyphs and icons. Install one only for your desktop
terminal ([Themes](action:help.open:tutorial:themes)).

## Some menus say they are being rebuilt. Why?

The native app is being built menu by menu. **Debug**, **Quality**, **Kubernetes** and **Redis & MongoDB** are not
finished yet: each one shows *This menu is being rebuilt in the native app.* They will
work in a later version.

## Where are my files and logs?

See *Where data lives* and *Logs* in [Troubleshooting](action:help.open:tutorial:troubleshooting).
