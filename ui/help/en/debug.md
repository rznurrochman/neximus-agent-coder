# Debug

Debug a program with breakpoints, see its variables and call stack, follow several logs in one view, and ask an agent to explain an error.

## What the Debug menu is

The **Debug** menu has two tabs:

| Tab | What it does |
|---|---|
| **Debugger** | Runs a program under a debugger (Debug Adapter Protocol): breakpoints, steps, threads, call stack, variables, watches and a console |
| **Logs** | Merges files, the journal, Docker containers, an agent's output and commands into one view ordered by time |

Both tabs have an **Ask agent** button: it types the error, the stack trace or the log lines into the CLI of an agent
you choose.

[Open Debug](action:nav.debug)

## The debuggers

Neximus talks to these debuggers. Each one is found on this machine when the session starts:

| Debugger | Languages | launch.json types | Install |
|---|---|---|---|
| GDB (gdb 14 or newer, `gdb -i dap`) | C, C++, Rust, Go | `cppdbg`, `gdb` | the `gdb` package |
| LLDB (`lldb-dap` or `lldb-vscode`) | C, C++, Rust, Swift | `lldb`, `cppdbg` with `"MIMode": "lldb"` | the `lldb` package |
| debugpy | Python | `debugpy`, `python` | `pip install debugpy` in the project's `.venv`, or the `python-debugpy` package |
| Delve (`dlv dap`) | Go | `go` | the `delve` package, or `go install github.com/go-delve/delve/cmd/dlv@latest` |
| js-debug | JavaScript, TypeScript (Node.js) | `node`, `pwa-node` | unpack `js-debug-dap-<version>.tar.gz` (github.com/microsoft/vscode-js-debug releases) into `~/.local/share/js-debug` |

When one is missing, a card above the panes says so, with the button of the [dependency checker](action:help.open:deps)
that installs it. **⚙ → Debuggers on this machine…** lists what was found.

For Python, the python of the project's virtualenv (`.venv`, `venv` or `env`) is used when there is one; set
`"python"` in the configuration to choose another.

## Start a session

1. Pick the **project** at the top: the folders of your agents are listed, the folder button opens any other one.
2. Pick a **configuration**. The list holds the configurations of the project's `.vscode/launch.json`, then
   suggestions made from the project (*Python: current file*, *Rust: target/debug/…*, *Go: package*…), marked
   *(suggested)*.
3. Click **▶ Start** (or press **F5** in the source pane).
   *You should see:* the status says *running*; the program's output comes in the **Console**.
4. When the program reaches a breakpoint, it pauses:
   - the line is highlighted in the source pane;
   - **Stack** shows the threads and the call stack: click a frame to see its line and its variables;
   - **Variables** shows the scopes (Arguments, Locals…); click **▸** to open a structure or an array;
   - **Watch** shows your expressions, evaluated in the selected frame.
5. Drive the program with the buttons: **Continue** (F5), **Pause** (F6), **Over** (F10), **Into** (F11), **Out**
   (Shift+F11), **Restart** and **Stop**. Stop ends a launched program; an attached program keeps running.

## Breakpoints

- Open a file: type its name in **Go to file…** above the source, click a frame of the stack, or a breakpoint.
- **Click a line number** to set a breakpoint, click it again to remove it. **F9** does the same on the selected line.
- **Right click** a line number for more: **Condition…** (stop only when `i == 2`), **Hit count…**, **Log message…**
  (a logpoint: prints instead of stopping), disable / enable.
- Marks in the gutter: ● breakpoint, ◉ with a condition, ◆ logpoint, ◌ not bound yet (the debugger could not place it),
  a grey ● disabled.
- The **Breakpoints** tab lists them all: the dot turns one on or off, the pencil edits it, ✕ removes it. When a session
  runs, the exception filters of the debugger (C++ *throw*, Python *uncaught*…) are listed on top: click to turn them
  on or off.

Breakpoints and watches are kept per project and come back the next time.

## Variables, watches and the console

- **Double click a value** in Variables to change it (when the debugger allows it). Right click copies the value.
- **Watch**: type an expression and press Enter. Double click to edit it, ✕ removes it.
- **Console**: the output of the program and of the debugger. Type an expression in the box under it and press Enter
  to evaluate it in the selected frame. With GDB the box also runs GDB commands (`info frame`, `bt`); an expression
  GDB does not know as a command is evaluated as an expression.

## launch.json

The configurations are read from `.vscode/launch.json`, comments and trailing commas included, so the file you use
in VS Code works here. These variables are filled in: `${workspaceFolder}`, `${workspaceFolderBasename}`, `${file}`
(the file open in the source pane), `${fileBasename}`, `${fileBasenameNoExtension}`, `${fileDirname}`,
`${fileExtname}`, `${relativeFile}`, `${lineNumber}`, `${env:NAME}`, `${userHome}`. `${command:pickProcess}` opens a
list of your processes. A `"linux"` block overrides the keys of the configuration. A `preLaunchTask` that is a shell or
process task of `.vscode/tasks.json` runs first (its output goes to the console; the session starts only if it
succeeds).

**⚙** next to the configuration:

- **New configuration…**: a form (kind, name, program, arguments, folder, environment, stop at entry) saved into
  `launch.json`. The rest of the file and its comments are kept.
- **Edit this configuration (JSON)…**: the configuration as JSON, for every key the debugger knows.
- **Save this suggestion to launch.json**, **Reload launch.json**.

## Attach

**Attach…** connects to something that already runs:

- a local process, with GDB, LLDB, debugpy or Delve: pick it in the list (filter by name or pid). Attaching to a process
  Neximus did not start can need `kernel.yama.ptrace_scope = 0`;
- a **gdbserver** (`host:port`), a **debugpy server** started with `python -m debugpy --listen 5678 app.py`, or a
  **Node.js inspector** (`node --inspect`).

## Logs

1. Open the **Logs** tab and click **+ Source**:
   - **File…**: followed like `tail -F` (also after it is rotated or truncated);
   - **Journal of this user…** / **Journal of the system…**: all units or one (`journalctl -f -o json`). The system
     journal needs your user in the `systemd-journal` or `adm` group;
   - **Docker container…**: `docker logs -f --timestamps` of a running container (nothing is changed);
   - **Agent output…**: what the CLI of an agent prints (its session recording), also after it restarts;
   - **Command…**: any command whose output you want to follow, e.g. `kubectl logs -f deploy/web`.
2. The lines of all sources are merged by their time (the time written in the line, the journal's or Docker's).
   Each source has its colour: the bar on the left of a line and its name. Click a source's name above the lines to
   hide or show it, ✕ to stop following it. The sources come back when you open the menu again.
3. Filter: the **Error / Warn / Info / Debug** boxes (the level is read from each line), the text box (with **Regex**
   for a regular expression).
4. **Follow** keeps the newest line in view; **Pause** freezes the view while lines are still collected; the trash
   clears the lines; the disk saves the lines shown to a file. The last 20 000 lines are kept.
5. Select lines: click one, Shift+click to extend. Ctrl+C or right click copies them.

## Ask an agent

1. Start an agent in Workspace (its CLI must run).
2. In **Debugger**, while the program is paused, click **Ask agent**: the reason of the stop, the exception, the call
   stack, the variables, the source around the line and the last output are put together. Without a paused program,
   the console is sent.
   In **Logs**, select the lines (or a stack trace) and click **Ask agent** (without a selection, the last 50 lines
   shown are sent).
3. Choose the agent (the agent of the project comes first), change the text if you want, and click **Send**.
   *You should see:* the text appears in the agent's CLI and is submitted (untick **Submit it** to press Enter yourself).

## When something goes wrong

- **GDB 14 or newer is needed**: older GDB has no DAP; install a newer gdb or use LLDB.
- **No source file named …** in the console with GDB: normal before the program is loaded; the breakpoint is bound
  when it is (◌ becomes ●).
- **Breakpoints are not hit**: build with debug information (`gcc -g`, `cargo build`, not `--release`).
- **ptrace: Operation not permitted** when attaching: see the `ptrace_scope` note above.
- A **Docker** or **journal** source says it cannot start: the command is missing or your user may not read it; the
  message is shown in the lines.
