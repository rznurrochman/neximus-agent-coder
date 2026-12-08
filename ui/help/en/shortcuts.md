# Keyboard shortcuts

Every keyboard shortcut of Neximus on one page, menu by menu.

## Everywhere

| Keys | What it does |
|---|---|
| `Ctrl+K` | Command palette: menus, agents, actions, tutorials ([more](action:help.open:tutorial:palette)) |
| `Ctrl+S` | Save the file open in the agent window's editor |
| `Enter` / `Esc` | OK / Cancel in a dialog (a text prompt confirms with `Enter`) |
| hold `Ctrl` | After a moment, a card lists the shortcuts of the menu you are in and these ones; release `Ctrl` to close it (Settings › General › Keyboard switches it off) |
| drag a menu in the rail | Moves it up or down within its group; right-click a menu to open, move or hide it |
| right-click a row | Its actions (services, cron jobs, firewall rules, proxy hosts, sites, machines, processes…) |

From outside the app (a desktop hotkey, see [Global hotkey](action:help.open:tutorial:hotkey)):

| Command | What it does |
|---|---|
| `neximus --palette` | Brings Neximus to the front with the command palette open |
| `neximus --show` | Brings the window to the front |
| `neximus --open AGENT_ID` | Opens the window of an agent |

## Command palette

| Keys | What it does |
|---|---|
| type | Filters the list (letters in order are enough) |
| `↑` / `↓` | Choose |
| `Enter` | Run the chosen line |
| `Esc` | Close |

## Every terminal (agents, Konsole, installers, tasks)

| Keys | What it does |
|---|---|
| `Ctrl+Shift+C` | Copy the selection (selecting with the mouse also copies) |
| `Ctrl+Shift+V` or `Shift+Insert` | Paste |
| `Shift+PageUp` / `Shift+PageDown` | Scroll back / forward one screen |
| mouse wheel | Scroll |
| `Ctrl+C` | Goes to the program (interrupt), as in any terminal |
| `Ctrl+Shift+F` | Search the scrollback: type, `Enter` older match, `Shift+Enter` newer, `Esc` closes |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0`, `Ctrl`+wheel | Text size of this terminal bigger / smaller / back |
| `Ctrl`+click | Open the link or file path under the pointer (`src/main.rs:42` opens the file at line 42) |

## Every text editor (files, Code, SQL, API, Notes, YAML, logs…)

| Keys | What it does |
|---|---|
| `Ctrl+G` | Go to line (type `42`, or `42:7` for a column) |
| `Ctrl+Shift+L` | Line numbers of this editor on / off (until Neximus restarts) |
| click a line number | Select the line; drag for several lines, `Shift`+click up to that line |
| `Ctrl+Z` / `Ctrl+Y` or `Ctrl+Shift+Z` | Undo / redo |
| `Ctrl+A` | Select all |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Ctrl+/` | Comment / uncomment the lines (code) |
| `Tab` / `Shift+Tab` | Indent / unindent the selected lines |
| `Ctrl+Space` | Completions |
| `Ctrl+←` / `Ctrl+→` | Move word by word (`Shift` selects) |
| `Ctrl+Backspace` / `Ctrl+Delete` | Erase a word |
| `Home` / `End`, `Ctrl+Home` / `Ctrl+End` | Start / end of the line, of the text |
| `Ctrl+↑` / `Ctrl+↓` | Scroll without moving the caret |
| `Ctrl`+wheel, `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / back |
| `Ctrl+S` | Save (the editor of a file) |

Settings › General › **Text editor** chooses the line numbers of every editor (On, Relative to the caret line, Off)
and the "Ln 12, Col 5" shown in the corner of the focused editor.

## Konsole

| Keys | What it does |
|---|---|
| `Ctrl+Shift+T` or `Alt+Shift+T` | New tab |
| `Ctrl+Shift+W` or `Alt+Shift+W` | Close tab |
| `Ctrl+Shift+→` or `Ctrl+Tab` | Next tab |
| `Ctrl+Shift+←` or `Ctrl+Shift+Tab` | Previous tab |
| `Alt+1` … `Alt+9` | Go to tab 1 to 9 |
| `Ctrl+Shift+D` | Split into two panes / unsplit |
| `Ctrl+Shift+O` | The other pane |
| `Ctrl+Shift+R` | Restart the program of the tab |

## Workspace map

| Keys | What it does |
|---|---|
| mouse wheel, or `Ctrl` + touchpad scroll | Zoom around the pointer |
| two fingers on a touchpad | Move the map |
| `+` / `-` | Zoom in / out |
| `0` | Back to the start view |
| arrow keys | Move the map |

## Files (and the file manager of Docker / Podman)

| Keys | What it does |
|---|---|
| `Backspace` | Up one folder |
| `Delete` | Delete the selected files |
| `F2` | Rename |
| `F4` | Edit the file (Files menu) |
| `F5` | Refresh |
| `Ctrl+A` | Select everything |
| `Ctrl+Click` / `Shift+Click` | Add to the selection / select a range |
| `Ctrl+S` | Save, in the file editor |
| `Esc` | Close the file editor |

## SQL

The editor:

| Keys | What it does |
|---|---|
| `Ctrl+Enter` | Run the statement at the cursor (or the selected text) |
| `Alt+X` | Run the whole script |
| `Ctrl+Shift+E` | Explain the statement at the cursor (Shift+click on **Explain**: run it and measure) |
| `Ctrl+Space` | Complete table and column names |
| `Ctrl+S` | Save as a script |

The tree of connections: `F5` refreshes the selected node, `Delete` drops the selected table, view, procedure, function, sequence or trigger (after a confirmation).

The result grid:

| Keys | What it does |
|---|---|
| arrow keys | Move between cells (`Ctrl` + arrow: to the edge) |
| `Home` / `End` | First / last column (`Ctrl`: first / last row) |
| `PageUp` / `PageDown` | One page up / down |
| `Tab` / `Shift+Tab` | Next / previous cell |
| `Enter`, `F2`, or just type | Edit the cell |
| `Esc` | Cancel the edit |
| `F4` | Open the value in a larger viewer |
| `Delete` | Set the cell to NULL (editable tables) |
| `Ctrl+Delete` | Delete the selected rows |
| `Ctrl+C` | Copy the cells |
| `Ctrl+Shift+C` | Copy with the column names |
| `Ctrl+E` | Open the row as a form |
| `Ctrl+A` | Select everything |

## Git

| Keys | What it does |
|---|---|
| `Ctrl+Enter` | Commit (in the summary or the message) |
| `Esc` | Close the diff or the dialog on top |

## Publish (the flow editor)

| Keys | What it does |
|---|---|
| `Ctrl+Z` | Undo |
| `Ctrl+Y` or `Ctrl+Shift+Z` | Redo |
| `Ctrl+A` | Select every node |
| `Ctrl+D` | Duplicate the selection |
| `Delete` | Remove the selection |
| `Tab` or `N` | Add a node (after the selected one) |
| `0` | Fit the whole flow in view |
| `Esc` | Clear the selection |
| mouse wheel / drag the background | Zoom / move |

## System menus (Services, Cron Jobs, Firewall, Proxy, Sites)

| Keys | What it does |
|---|---|
| `F5` | Read the list again from the machine |
| `Ctrl+F` | Search |
| `Ctrl+N` | New (service, job, rule, host, site) |
| `Ctrl+L` | The cron log (Cron Jobs) |

## Monitor, Settings, Help

| Keys | What it does |
|---|---|
| `Esc` | Monitor: back to all machines |
| `Ctrl+F` | Monitor: filter the processes · Help: search |
| `Alt+1` / `Alt+2` | Monitor: the Machines tab / the Guard tab |
| `Ctrl+S` | Settings: save the terminal settings |
| `F5` | Help: check the dependencies again |
