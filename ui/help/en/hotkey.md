# A global hotkey

Bind a key in your desktop to `neximus.AppImage --palette` and open the command palette from anywhere, even when Neximus is hidden.

## How it works

Only one Neximus runs per user. When you start it a second time, the new start hands its request to the running
Neximus and exits at once:

| Command | What the running Neximus does |
|---|---|
| `neximus.AppImage` or `neximus.AppImage --show` | Shows its window and brings it to the front. |
| `neximus.AppImage --palette` | Shows its window and opens the command palette. |
| `neximus.AppImage --open AGENT_ID` | Shows its window, goes to the Workspace and opens that agent's window. |

When Neximus is not running yet, the command starts it; `--palette` then also opens the palette.
`--open` only works with a running Neximus: otherwise Neximus just starts.

Wayland gives applications no global shortcuts of their own, so the key is bound in your desktop, which runs the
command.

> Use the full path in the desktop's settings: `/home/<you>/.local/bin/neximus.AppImage`. Some of them do not
> understand `~`.

## Hyprland

1. Open `~/.config/hypr/hyprland.conf`.
2. Add:

   ```ini
   bind = SUPER, N, exec, ~/.local/bin/neximus.AppImage --palette
   ```

3. Save. Hyprland reloads the file by itself (or run `hyprctl reload`).
4. Press `Super+N`.

*You should see:* the Neximus window with the command palette open.

*If it fails:* check in `hyprctl binds` that the key is not bound twice, and that the path is right: run the
command in a terminal.

More bindings, for example one agent on `Super+Shift+N` (put the agent's ID in place of `AGENT_ID`, see below):

```ini
bind = SUPER SHIFT, N, exec, ~/.local/bin/neximus.AppImage --open AGENT_ID
```

## KDE Plasma 6

1. Open **System Settings > Keyboard > Shortcuts**.
2. Click **Add New** and choose **Command or Script…**.
3. Command: `/home/<you>/.local/bin/neximus.AppImage --palette`. Name: `Neximus palette`.
4. Click the shortcut button, press the keys you want (for example `Meta+N`), and click **Apply**.
5. Press the keys.

*You should see:* the Neximus window with the command palette open.

*If it fails:* Plasma says when the keys are already used by another shortcut: pick other keys.

## GNOME

1. Open **Settings > Keyboard**.
2. Click **View and Customize Shortcuts**, then **Custom Shortcuts**, then **+** (or **Add Shortcut**).
3. Name: `Neximus palette`. Command: `/home/<you>/.local/bin/neximus.AppImage --palette`.
4. Click **Set Shortcut…**, press the keys (for example `Super+N`), then click **Add**.
5. Press the keys.

*You should see:* the Neximus window with the command palette open.

*If it fails:* GNOME may only show a notice `Neximus Agent Coder is ready` instead of raising the window (it
protects you from windows that take the focus). Click the notice, or use `Super` to switch to it.

## Find an agent's ID (for --open)

The ID is in the variable `NEXIMUS_AGENT_ID` of the agent's own terminals:

1. Open the agent's window.
2. Click **+** above the terminal (a new terminal tab).
3. Run:

   ```bash
   echo "$NEXIMUS_AGENT_ID"
   ```

*You should see:* an ID such as `3f2c8a1e-7b4d-4c1a-9e2f-5a6b7c8d9e0f`.

Or list every agent with its ID from the database (read only):

```bash
sqlite3 -readonly ~/.local/share/neximus/neximus.db "SELECT id, json_extract(data, '$.name') FROM items WHERE collection = 'agents';"
```

## Other desktops

Any desktop or tool that runs a command on a key works the same way: sxhkd, Sway (`bindsym $mod+n exec ...`),
XFCE (**Keyboard > Application Shortcuts**), Cinnamon (**Keyboard > Shortcuts > Custom Shortcuts**).

See also: [Command palette](action:help.open:tutorial:palette).
