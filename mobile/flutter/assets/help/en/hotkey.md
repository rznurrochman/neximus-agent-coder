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

## From Settings

**Settings > Global hotkey > Set up** binds the key for you on niri, Hyprland, Sway and GNOME. It asks first, takes
the first free key of Super+N, Super+Shift+N, Super+Alt+N (and Super+Ctrl+N), and backs up the config file it changes
beside itself (`.bak-neximus-<time>`):

| Desktop | What changes |
|---|---|
| niri | `~/.config/niri/neximus.kdl` and one `include "neximus.kdl"` line in `config.kdl` (niri 25.11 and newer; older: one line in its `binds`), checked with `niri validate` first |
| Hyprland | one `bind = ...` line at the end of `~/.config/hypr/hyprland.conf`, then `hyprctl reload` |
| Sway | one `bindsym ...` line at the end of `~/.config/sway/config`, then `swaymsg reload` |
| GNOME | a custom shortcut (Settings > Keyboard > Custom Shortcuts) |

On KDE Plasma and other desktops, bind the command shown in the card yourself (the steps are below). Once a key is
bound, the card shows it.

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

## niri

`scripts/install.sh` offers this for you when it runs inside niri (it asks first, picks the first free key of
`Mod+N`, `Mod+Shift+N`, `Mod+Alt+N`, `Mod+Ctrl+N`, backs up `config.kdl` and checks the result with `niri validate`).
By hand:

1. Make the file `~/.config/niri/neximus.kdl`:

   ```kdl
   binds {
       Mod+N hotkey-overlay-title="Neximus: command palette" { spawn "/home/<you>/.local/bin/neximus" "--palette"; }
   }
   ```

2. Add at the end of `~/.config/niri/config.kdl`:

   ```kdl
   include "neximus.kdl"
   ```

   (niri 25.11 or newer. On an older niri, put the `Mod+N ...` line inside the `binds { }` of `config.kdl`
   instead: niri takes only one `binds` per file.)
3. Save. niri reloads its config by itself; `niri validate` shows a mistake.
4. Press `Mod+N`.

*You should see:* the Neximus window with the command palette open, focused, its workspace brought into view.

*If it fails:* `Mod+N` may already be bound in another file of your config (niri then uses one of the two without a
word): search with `grep -rn "Mod+N" ~/.config/niri` and pick other keys. `spawn` needs the full path, not `~`.

On niri Neximus opens maximized (the whole screen; `Mod+F`-style keys of your config make it a normal column again;
**Settings > Window layout > Open maximized on niri** turns it off) and has no title bar of its own, like other apps there: use niri's keys to move and resize it. To open it floating,
add a window rule:

```kdl
window-rule {
    match app-id="^neximus$"
    open-floating true
}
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
