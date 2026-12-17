# The agent window

One window per agent with its files, editor, terminals, todos, notes, Git, details, recordings, change review and parallel agents.

## Open and close it

- Click **Open** on the agent's card, double-click the agent in the network, or press `Ctrl+K` and type
  `open <name>`.
- The bar at the top shows the agent's state (`Claude Code · working`) and these buttons:

| Button | What it does |
|---|---|
| **Start** / **Stop** | Starts or stops the agent's CLI. |
| Copy | Copies the text selected in the terminal (`Ctrl+Shift+C`). |
| Paste | Types the clipboard into the CLI (`Ctrl+Shift+V`). |
| Save to note | Saves the selected text, or everything the CLI shows, into a note of the agent (tag `cli`). |
| Pop out | The CLI in a window of its own (see below). |
| Maximize / restore | The window fills the Workspace, or goes back. |
| Close | Closes the window. The agent keeps running. |

Hover a button to see its name. The top bar shows `Workspace › <agent>` while the window is open.

## The Workspace tab

### Files

The agent's folder is a tree on the left, under the folder's name.

1. Click a folder to open it. Heavy folders (`node_modules`, `.git`, `target`, `dist`, `.venv`...) are listed but only
   opened when you open them. Hidden files are grey.
2. Double-click a file to open it in the editor.
3. Type part of a file name in **Go to file…** and press `Enter`: the best match opens (letters in order are enough,
   for example `srvmain` finds `src/views/main.rs`).
4. The buttons above the tree make a **new file** or a **new folder** in the selected folder, and **refresh** the tree.

Right-click an entry:

| Entry | What it does |
|---|---|
| **Open** | Opens the file in the editor. |
| **Mention in CLI** | Types the file's path into the running CLI's prompt, without Enter: `@path` for Claude Code and OpenCode, the plain path for the others. |
| **Open with default app** | Opens the file in the desktop's program for it (`xdg-open`). |
| **Build Windows .exe** (a `.py`) | Builds a Windows program of the script in a new terminal tab: `build-exe` (PyInstaller in Wine) writes `dist-windows/NAME.exe` beside it. `build-exe` comes from **Help > Dependencies > Build tools > Windows .exe from Python**; without it the entry offers that. |
| **Run with Wine** (an `.exe` or `.msi`) | Runs it in Wine in a new terminal tab (an `.msi` through `msiexec /i`). Wine comes from **Help > Dependencies > Build tools > Wine (Windows programs)**. |
| **Show in file manager** | Shows it in your file manager. |
| **Open terminal here** | A new terminal tab of the agent in that folder. |
| **Open desktop terminal here** | Your desktop's terminal program in that folder. |
| **New file…**, **New folder…** | Creates one in the selected folder. |
| **Rename…** | Renames it. |
| **Delete** | Moves it to the Trash (through `gio trash`). |
| **Copy path**, **Copy relative path** | Copies the full or the relative path. |
| **Open in the Files menu** | Opens the folder in the **Files** menu. |

### Editor

- Each file opens in a tab of its own, with line numbers and colours for common languages (Rust, C, C++, C#, Java,
  JavaScript, TypeScript, Python, Zig, GLSL, JSON, CSS, XML, HTML, Markdown).
- `Ctrl+S` or **Save** saves the file and keeps its line endings. `● unsaved` shows changes not saved yet.
- Closing a tab with changes asks first.
- A file larger than 5 MB is not opened (use VS Code). A file that is not text opens in the desktop's default program.

### Terminals

- The first tab above the terminal, `◆ <CLI>`, is the agent's CLI.
- **+** opens a new terminal in the agent folder, or in the folder selected in the tree. It runs the agent's shell
  with the same prompt and `NEXIMUS_AGENT_*` variables. Its tab is named `Terminal 2`, or after the sub-folder.
- **✕** on a terminal tab closes it and ends its shell. A tab whose shell ended shows `(ended)`.
- The command of the tab shown is at the right of the tab strip.
- In a terminal: `Ctrl+Shift+C` copies, `Ctrl+Shift+V` pastes, selecting text also copies it, `Shift+PageUp` and
  `Shift+PageDown` scroll. `Ctrl+C` stays the interrupt of the program.
- Before the agent is started the terminal says `The CLI is not running.` with a **Start** button.

Drag the dividers to give the tree, the editor or the terminal more room.

## The Todo tab

1. Type a todo in **Add a todo for this agent and press Enter**.
2. **Send** types it (with its notes) into the running CLI as a prompt and marks it as being done.
3. The check button marks it done or not done; **✕** deletes it.

The tab's title shows the number of open todos (`Todo 3`). The **Todos** button on the card opens this tab.

*If it fails:* `Start the agent first: the todo is typed into its CLI.`: start the agent, then click **Send** again.

## The Notes tab

The agent's own notes, with the same editor as the **Notes** menu (Markdown with a live preview, pins, tags, locks).
See [Notes](action:help.open:tutorial:notes).

## The Git tab

The agent folder's repository: branch, changes, diffs, commits, pull and push, like the **Git** menu. The **Git**
button on the card opens this tab. See [Git](action:help.open:tutorial:git).

## The Info tab

- Buttons: **Start** / **Stop**, **VS Code** (opens the folder in VS Code), **Folder** (in the file manager),
  **Terminal** (a new terminal tab), **History**, **Recordings** and **Edit**.
- Details: type, status, folder, the command line it starts with, shell, Run as, whether it starts with Neximus and
  resumes its chat, its process id, its todos and notes.

**VS Code** needs VS Code installed: [VS Code](action:help.open:dep:vscode).

## History and recordings

Every session of an agent is recorded (asciicast v2, in `~/.local/share/neximus/recordings/`; `asciinema play` can
play the files too).

### Search what an agent printed

1. Click **Info > History** (or press `Ctrl+K` and type `history`).
2. Type a word in **Text the agents printed or you typed, then Enter** and press `Enter`.
3. Pick a line in the results and click **Replay from here**.

**Search agent history** in the palette searches every agent at once.

### Replay a session

1. Click **Info > Recordings** (or **Recorded sessions** in the palette).
2. Pick a session and click **Replay**.
3. In the player: **Pause** / **Play**, the speeds **1×**, **2×** and **8×**, and **End** to jump to the end.

*If it fails:* `No recordings yet: sessions of agents are recorded from now on.`: start the agent once.

## Review changes

Look at what the agent changed before you commit it.

1. **⋯** on the card > **Review changes…** (or `Ctrl+K` > `Review changes of <name>`).
2. Each change (hunk of `git diff`) is shown one at a time: `Hunk 1 of 7`.
3. Choose for each one:
   - **Accept (stage)**: stages it for the commit.
   - **Reject (undo in the file)**: removes the change from the file. It asks first and cannot be undone.
   - **Skip**: leaves it as it is.
4. At the end: `Done: 5 of 7 hunks accepted (staged). Commit them below.` Type a **Commit message** and click
   **Commit accepted**.

*If it fails:* `Nothing to review: no unstaged changes.`: there are no changes, or they are already staged. Use the
**Git** tab for staged changes.

## Parallel agents in git worktrees

Several agents can work on one repository without stepping on each other: each one gets its own branch and folder.

1. **⋯** on the card > **Parallel agent (git worktree)…**.
2. Type the branch name (default `agent/task-1`) and confirm.

*You should see:* `New agent on branch agent/task-1 in ...`, and a new agent named `<name> · agent/task-1` with the
same CLI and settings. Its folder is `<repository>-worktrees/<branch>` next to the repository. It does not start
with Neximus.

*If it fails:* `<name> is not in a git repository.`: the agent folder must be inside a Git repository. A branch that
already exists makes `git worktree add` fail: choose another name.

When the work is done:

1. Commit everything in the parallel agent (review it first if you like).
2. On the parallel agent: **⋯ > Merge back and remove (worktree agent)** and confirm.

*You should see:* `Merged agent/task-1`. The branch is merged (`--no-ff`) into the branch of the original agent, the
worktree, the branch and the parallel agent are removed.

*If it fails:*

- `The worktree has uncommitted changes: review and commit them first.`
- `The merge stopped: ...`: there is a conflict. Resolve it in the original agent's folder (its **Git** tab), then
  try again.

## The CLI in a window of its own

1. Click the pop-out button at the top of the agent window, or **⋯ > CLI in its own window**.

*You should see:* a window titled `<agent> — Neximus` with the CLI, and buttons for copy, paste and
**Back to Neximus**. The agent window says `The CLI is in a window of its own.` with **Bring it back**.

2. Move it to another monitor, put it beside your editor, resize it.
3. **Back to Neximus** (or **Bring it back**) puts the CLI back into the agent window.

Neximus remembers its main window's size and which CLIs were popped out, and opens them the same way at the next start.
