# Tray icon and notifications

Neximus shows an icon beside the clock with the agents that work or wait for you, and a desktop notification when an agent needs you.

## The tray icon

The icon is the blue ◈ of the Neximus logo.

- **Hover it**: the tooltip says `Neximus Agent Coder`, or `Neximus: 2 working, 1 waiting for you` while agents are busy.
- **Click it**: the Neximus window comes back to the front.
- **Its menu** (right-click, or a click on panels that open the menu):

| Entry | What it does |
|---|---|
| **Show Neximus** | Shows the window. |
| **Your turn** | The agents that finished and wait for your answer. Click one to open its window. |
| **Working** | The agents that are working now. Click one to open its window. |
| **Quit Neximus (agents keep running)** | Ends the app. The agents in the terminal daemon go on. |

## Closing the window

1. Click the window's ✕ (or close it with your desktop's shortcut).

*You should see:* the window disappears and a message says `Neximus keeps running in the tray`. The agents, Konsole
tabs and SSH sessions keep running.

2. Click the tray icon (or start Neximus again from the menu, or run `neximus.AppImage --show`) to bring it back.

When the desktop shows no tray, closing the window quits Neximus instead. The agents in the terminal daemon still
keep running (see [Agents keep running](action:help.open:tutorial:keep-running)).

## Quitting

- **Quit Neximus (agents keep running)** in the tray menu, or
- **Settings > Quit Neximus** at the bottom of Settings, which asks first. [Open Settings](action:nav.settings)

Both end the app: Konsole tabs and SSH sessions stop; the agents' CLIs and their terminal tabs keep running in the
terminal daemon. To end the agents too, stop them before you quit.

## Notifications

Neximus raises a desktop notification when:

- an agent goes from working to waiting for you while the Neximus window is not focused:
  `<name> is waiting for you`, `It finished working and waits for your answer.`
- an agent's CLI ends by itself: `<name> stopped`, `Its CLI exited.`

Notifications go to your desktop's notification service (`org.freedesktop.Notifications`). KDE Plasma and GNOME
have one; on Hyprland and other compositors run a notification daemon such as mako, dunst or swaync.

## Your desktop

### KDE Plasma, XFCE, Cinnamon, LXQt

The icon appears in the system tray. In Plasma, if it is hidden, open the arrow of the system tray and set
**Neximus Agent Coder** to **Always shown** in its settings.

### GNOME

GNOME shows no tray icons by itself. Install the **AppIndicator and KStatusNotifierItem Support** extension
(Ubuntu has it already):

| Distribution | Command |
|---|---|
| Arch, CachyOS, Manjaro | `sudo pacman -S gnome-shell-extension-appindicator` |
| Debian, Ubuntu, Mint, Pop | `sudo apt install gnome-shell-extension-appindicator` |
| Fedora | `sudo dnf install gnome-shell-extension-appindicator` |
| openSUSE | `sudo zypper install gnome-shell-extension-appindicator` |

Log out and in, then turn it on in the **Extensions** app or with:

```bash
gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
```

Then quit and start Neximus again.

### Hyprland, Sway and other compositors

Use a bar with a tray, for example waybar with its `tray` module in `modules-right`. Start the bar before Neximus
(put `exec-once = waybar` before the Neximus line).

## If there is no icon

Neximus looks for a tray when it starts. When the tray (or the GNOME extension, or the bar) came later:

1. Quit Neximus (**Settings > Quit Neximus**).
2. Start it again.

*You should see:* the ◈ icon beside the clock.

*If it fails:* the desktop has no StatusNotifierItem tray. Neximus still works: closing the window then quits the app,
and the agents keep running in the terminal daemon.
