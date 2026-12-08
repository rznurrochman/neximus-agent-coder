# Konsole

Open any shell, agent CLI or terminal tool of this machine in a tab, without making it an agent.

## What Konsole is

The **Konsole** menu is a set of terminal tabs inside Neximus. Each tab runs one program in one folder: a shell
(Bash, Zsh, fish, sh, PowerShell 7), an agent CLI (Claude Code, Codex, Gemini, OpenCode, agy, and Aider, Qwen Code,
Copilot CLI, Cursor Agent, Crush, Amp, Goose, Kiro CLI when they are installed), a REPL or a terminal tool
(`btop`, `lazygit`, `nvim`, `psql`, ...), or a command line of your own.

- Tabs keep running when you switch to another menu.
- Their programs end when Neximus quits. The tabs themselves stay saved: after a restart a tab shows
  *Not running* and a **Restart** button.
- Konsole tabs are not agents: they have no robot, no history search and no todos. For that, add the folder as an
  agent ([First agent](action:help.open:tutorial:first-agent)).

[Open Konsole](action:nav.konsole)

## The screen

| Part | What it is |
|---|---|
| **CLIs on this machine** (left) | The programs Neximus found, in groups: **Favorites**, **Shells**, **Agent CLIs**, **Tools** (Languages, Databases, System, Files, Editors, Dev tools) and **Other** (**Custom command...**) |
| The search box | Filters the list: type `py`, `git`, `sql`... |
| The tab strip (top) | One tab per program. The dot's colour shows its group: **●** the program runs, **○** it does not |
| **+ New** | Opens the *New Konsole tab* dialog |
| The split button | Shows two tabs side by side |
| **?** | Lists the keyboard shortcuts |
| The pane header | The tab's name, status and command, its terminal theme, **Restart**, **Stop** / **Start**, maximize and **⋯** (more) |

On a narrow window (under 900 pixels wide) the list on the left is hidden. Click **CLIs** at the left of the tab
strip to show it, and the **×** at its top to hide it again.

## Open a tab in one click

1. Open the **Konsole** menu in the rail.
   *You should see:* the list **CLIs on this machine** with a count, and on the right *No tab open*.
2. Wait a moment while Neximus looks for installed programs (*Looking for CLIs on this machine...*).
   *You should see:* the groups fill in. The default shell is marked **default**.
3. Click a program, for example **Bash**.
   *You should see:* a new tab that runs it in your home folder (`~`).

*If it fails:* if a program you installed is missing, click the **↻** button at the top of the list (*Look for
installed CLIs again*). Neximus searches the way a login shell does, so a program must be on the `PATH` of your
`~/.profile` (or `~/.bash_profile`, `~/.zprofile`). Programs installed with nvm or into `~/.local/bin` are found when
your login shell sets them up.

## Open a tab with a folder, arguments and a name

1. Click **+ New** (or press `Ctrl+Shift+T`), or click **⋯** beside a program in the list.
   *You should see:* the dialog **New Konsole tab**.
2. Pick the program in **CLI**. The line under it shows where it is installed.
3. Choose **Other: Custom command...** to run any command line instead, and type it in **Command**, e.g.
   `npm run dev` or `tail -f /var/log/syslog`. It runs in your default shell, so pipes and `&&` work.
4. Type **Arguments (optional)** if the program needs them.
5. Set the **Folder**: type a path, pick one in the list under it (your home folder and the folders of your
   agents), or click **Browse...**.
6. Optional: a **Tab name** and a **Theme** (*Default (Settings)*, *Auto (follow app)* or a colour scheme).
7. Tick **Keep a shell open after the CLI exits** if you want a prompt when the program ends.
8. Tick **Also save as a favorite** to keep these settings as a profile.
9. Click **Open**.
   *You should see:* the new tab, running the program in that folder.

*If it fails:* *Folder does not exist* means the path is wrong: correct it or use **Browse...**. *Type the command
to run.* means **Command** is empty for a custom command.

## Favorites

A favorite keeps a program with its arguments, folder, name and theme, so it opens in one click.

1. Save one in any of these ways:
   - tick **Also save as a favorite** in the *New Konsole tab* dialog;
   - on a tab, click **⋯** (or right-click the tab) and choose **Save as favorite**;
   - click **+** beside **Favorites** in the list.
   *You should see:* the toast *Saved "..." to Favorites.* and the profile at the top of the list.
2. Click the favorite to open it in a new tab.
3. Click the pencil to edit it.
4. Click the delete button to remove it, then click it again within a few seconds to confirm.

## Work with tabs

- **Switch:** click a tab, or use `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Ctrl+Shift+→` / `Ctrl+Shift+←`, or `Alt+1` ...
  `Alt+9`.
- **Rename:** double-click the tab, or **⋯ > Rename**.
- **Reorder:** drag a tab along the strip, or **⋯ > Move left** / **Move right**.
- **Close:** click the **×** on the tab, middle-click it, or press `Ctrl+Shift+W`. When the program still runs, the
  first click turns the **×** into **?** and shows *"..." is still running: close again to end it.* Click once
  more within a few seconds to close it and end the program. **⋯ > Close tab** closes at once.
- **Restart:** **Restart** in the pane header, or `Ctrl+Shift+R`.
- **Stop / Start:** the **Stop** button ends the program but keeps the tab; **Start** runs it again.
- **Edit:** **⋯ > Edit (folder, arguments, theme)...** opens *Tab settings*. **Save** keeps the changes for the next
  start; **Save & restart** applies them at once.
- **Duplicate:** **⋯ > Duplicate** opens the same program and folder in a new tab.
- **Copy output:** **⋯ > Copy output** copies the text the tab printed.
  *You should see:* *Copied N lines.*
- **Theme:** the list in the pane header changes the colours of this tab only.
- **Maximize:** the expand button in the pane header hides the list and the other pane; click it again to restore.

When a program ends, a bar under the terminal says *The program ended.* (or the exit code) with **Restart** and
**Close tab**.

## Split into two panes

1. Click the split button beside **+ New**, or press `Ctrl+Shift+D`.
   *You should see:* two panes. The second one says *Empty pane* until you give it a tab.
2. Click into a pane to make it the active one. A tab you click, and a new tab, open in the active pane.
3. Click a tab in the strip to show it in the active pane, or use **⋯ > Show in the right pane** / **Show in the
   left pane**.
4. Press `Ctrl+Shift+O` to jump to the other pane.
5. Drag the line between the panes to resize them.
6. Click the split button again (or `Ctrl+Shift+D`) to go back to one pane.

On a narrow window the two panes are shown one over the other.

## Copy and paste

- Selecting text with the mouse copies it.
- `Ctrl+Shift+C` copies the selection, `Ctrl+Shift+V` pastes.
- `Shift+PageUp` / `Shift+PageDown` scroll back through the output.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `Ctrl+Shift+T` / `Alt+Shift+T` | New tab |
| `Ctrl+Shift+W` / `Alt+Shift+W` | Close tab |
| `Ctrl+Shift+→` / `Ctrl+Tab` | Next tab |
| `Ctrl+Shift+←` / `Ctrl+Shift+Tab` | Previous tab |
| `Alt+1` ... `Alt+9` | Go to tab 1-9 |
| `Ctrl+Shift+D` | Split / unsplit |
| `Ctrl+Shift+O` | Other pane |
| `Ctrl+Shift+R` | Restart the program |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Copy / paste in the terminal |

The **?** button in the Konsole toolbar shows the same list. All shortcuts of the app are in
[Keyboard shortcuts](action:help.open:tutorial:shortcuts).

## Tips

- The terminal font and the default terminal theme are in **Settings**
  ([Themes](action:help.open:tutorial:themes)).
- Tabs and favorites are part of a backup ([Backup](action:help.open:tutorial:backup)).
- To open a terminal on a server, use the [SSH menu](action:help.open:tutorial:ssh) instead.
