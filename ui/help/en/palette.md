# Command palette

Press Ctrl+K, type a few letters, and press Enter to go to any menu, open, start or stop any agent, or run an action.

## Open it

- Press `Ctrl+K` anywhere in Neximus, or
- click **Search…  Ctrl+K** in the top bar, or
- run `neximus.AppImage --palette` (bind it to a key: [A global hotkey](action:help.open:tutorial:hotkey)).

*You should see:* a box with **Type a command, a menu or an agent…** and the list of everything it can do.

## Use it

1. Type a few letters. The list keeps what matches: first the entries that contain what you typed (the earlier in
   the name, the higher), then those that have your letters in the same order (`stmy` finds `Start My app`).
2. Move with `↑` and `↓`.
3. Press `Enter` (or double-click an entry) to run it.
4. `Esc` closes the palette.

The line at the bottom says the same: `Enter runs · Esc closes · ↑↓ choose`. The list shows up to 60 entries: type
more to narrow it.

## What it lists

### Menus and the app

| Entry | What it does |
|---|---|
| `Go to <menu>` | Every menu, for example `Go to SSH`, `Go to Settings`. |
| `Add an agent` | Opens **Add an agent**. |
| `Theme: Light / Dark / System` | Switches the theme. |
| `Search agent history` | Searches what every agent printed. |
| `Recorded sessions` | The recordings of every agent, to replay one. |
| `Plugins…` | The plugins dialog. See [Plugins](action:help.open:tutorial:plugins). |
| `<plugin>: <action>` | The actions plugins add. |

### For each agent

| Entry | What it does |
|---|---|
| `Open <name>` | Opens its window. |
| `Start <name>` / `Stop <name>` | Starts or stops its CLI. |
| `Todos of <name>` | Opens its **Todo** tab. |
| `Open <name> in VS Code` | Opens its folder in VS Code. |
| `Terminal in <name>` | A new terminal tab in its folder. |
| `History of <name>` | Searches what it printed. |
| `Review changes of <name>` | Reviews its uncommitted changes hunk by hunk. |
| `Parallel agent of <name> (git worktree)` | A new agent on a new branch in a git worktree. |
| `<plugin>: <action> (<name>)` | Plugin actions for that agent. |

## Examples

- `ssh` + `Enter`: the SSH menu.
- `stop my` + `Enter`: stops **My app**.
- `review` + `↓` + `Enter`: reviews the changes of the second agent in the list.

Some menus in the list are still being rebuilt in the native app (Kubernetes, Redis & MongoDB, Debug, Quality):
going there shows a placeholder.

More about agents: [The agent window](action:help.open:tutorial:agent-window).
