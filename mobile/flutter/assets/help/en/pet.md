# The virtual pet

An ape in glasses, between two braces, that shows how your agents do and tells you when one finished.

## What it shows

| The pet | Meaning |
|---|---|
| Looks around, blinks, takes a little walk | Nothing is going on |
| Looks down and the braces move | An agent works |
| Cheers, with a bubble `NAME: your turn` | An agent finished its turn (after at least 5 seconds of work) |
| Raised brows and a `?` | An agent waits for you |
| Crossed eyes, with a bubble `NAME exited` | An agent's CLI ended |
| Sleeps (`z z z`) | Quiet for 3 minutes |

It says nothing about the agent you are looking at.

## What you can do with it

- **Drag** it anywhere. Each monitor keeps its own place.
- **Click** it: opens the agent of the bubble, else one that waits for you, else one that works. With nothing to
  open, it is simply happy.
- **Right-click** it: opens Settings.

Clicks beside the pet go to the window under it, and it never takes the keyboard.

## Settings > Virtual pet

- **Show the pet** turns it off and on.
- **Float over the desktop**: off, it stays inside the Neximus window.
- **Corner** puts it in one of the four corners; **Size** and the **monitor** are beside it.
- **Walks around** and **Message bubbles** turn these off.

## Where it floats

| Desktop | Place |
|---|---|
| niri, Hyprland, Sway, KDE Plasma (Wayland) | Over the desktop and the windows, also when the Neximus window is closed to the tray. Fullscreen windows cover it. |
| GNOME, X11 | Inside the Neximus window: these let no app place such a window. |

## In the Android app

The same pet floats over every menu of the app (not over other apps) and follows the agents of the paired Neximus.
Drag it anywhere; a tap opens the agent. It steps aside while the keyboard is open. Its switches are in
**Settings > This phone > Virtual pet**.

*If it does not show:* check **Show the pet**, then pick a corner: that brings it back into view.

See also: [Tray icon and notifications](action:help.open:tutorial:tray).
