# Your first agent

Add a project folder as an agent, start its CLI, and open its window.

## Before you start

- An agent CLI is installed and you are logged in to it. Install it in **Settings > Agent CLIs**
  ([Open Settings](action:nav.settings)) and log in: [Log in to the agent CLIs](action:help.open:tutorial:agent-logins).
- You have a project folder, for example `/home/you/projects/my-app`.

## 1. Open the dialog

1. Go to the **Workspace**. [Open Workspace](action:nav.agents)
2. Click **+ Add agent** at the top right (or press `Ctrl+K`, type `add` and press `Enter`).

*You should see:* the dialog **Add an agent**.

## 2. Fill it in

| Field | What to put |
|---|---|
| **Name** | A short name, for example `My app`. Empty: the folder's name. |
| **Folder** | The project folder, as a full path. **Browse…** picks it; when **Name** is empty it takes the folder's name. |
| **CLI** | Which program works in the folder (see the table below). |
| **Command** | Leave empty to use the CLI's own command (`claude`, `codex`...). Fill it to run another file, for example `~/bin/claude-beta`. |
| **Arguments** | Extra arguments added at the end, for example `--model sonnet`. |
| **Shell** | The shell that hosts the CLI. **Default (Settings)** uses the one of **Settings > Shell**. A shell that is not installed shows `(not found)`. |
| **Run as** | Empty: you. `root` or another user name: the shell starts through `sudo -H -u <user>`. |

The CLI choices:

| CLI | Starts |
|---|---|
| Claude Code | `claude` |
| agy | `agy` |
| Gemini CLI | `gemini` |
| Codex CLI | `codex` |
| OpenCode | `opencode` |
| No CLI (choose when starting) | nothing yet: the folder's files, editor, Git, todos and notes work; **Start** asks which CLI to run |
| Terminal (shell only) | a plain shell in the folder |
| Custom command | the program in **Command** |

Then the two options:

- **Resume the previous chat when it starts** (on by default). Neximus adds the CLI's resume flag:

  | CLI | Flag |
  |---|---|
  | Claude Code | `--continue`, only when the folder already has a Claude chat |
  | agy | `--continue` |
  | Gemini CLI | `--resume latest` |
  | Codex CLI | `resume --last` |
  | OpenCode | `--continue`, only when OpenCode already has a session for the folder |

- **Start with Neximus**: the agent starts each time Neximus starts.

Click **Add agent**.

*You should see:* a message `<name> joined the office`, a new card in the **Agents** list on the right and a new node
in the network in the middle.

*If it fails:* the dialog says what is wrong in red:

- `Folder is required.`: type or pick a folder.
- `Folder must be an absolute path, e.g. /home/me/projects/my-app`: start the path with `/`.
- `Folder does not exist: ...`: check the spelling, or create the folder first.
- If **Browse…** opens no dialog, type the path instead.

## 3. The agent card

Each card shows:

- a coloured dot and a label with the state:

  | Label | Meaning |
  |---|---|
  | `stopped` (grey) | not started |
  | `running` (blue) | the CLI runs and is idle |
  | `working` (green) | the CLI is printing: it is working |
  | `your turn` (amber) | it finished and waits for your answer |
  | `stopping` (amber) | it is being stopped |
  | `exited` (red) | the CLI ended by itself |

- the start / stop button (▶ / ■) at the top right,
- the CLI type and the folder (`~/...`), and the last task of the **Tools** menu (✓ or ✗) when there is one,
- a bar with today's tokens of the agent, when the CLI keeps a usage log,
- the buttons: **Open** (files, editor and terminal), Todos, Open in VS Code, Open the folder, New terminal tab, Git,
  and **⋯** (More: start or stop, details, desktop terminal, CLI in its own window, parallel agent, review changes,
  **Edit agent**, **Delete agent**).

The search box above the list filters by name, folder, type and state. The counters in the top bar show how many
agents run, work and wait for you. The **Usage** panel above the list shows each CLI's tokens.

In the network in the middle: drag to pan, use the wheel to zoom, double-click an agent to open it and right-click it
for the same menu as **⋯**.

## 4. Start it

1. Click ▶ on the card (or **Start** in the agent's window).

*You should see:* `Started <name>`, then the state `running`, and soon `working` or `your turn`.

For an agent with **No CLI (choose when starting)**, a menu asks which CLI to start it with.

*If it fails:* a box **Could not start** says why:

- `Folder does not exist: ...`: the folder was moved or deleted. Fix it in **Edit agent**.
- `<Shell> was not found on this machine. Choose another shell in Settings or on the agent.`: install that shell or
  pick another one.
- The CLI itself prints `command not found`: the CLI is not installed, or your login shell does not find it. Install
  it in **Settings > Agent CLIs** and click **Check again**.

The CLI runs in a login shell (`bash -l -i`), so the `PATH` of `~/.profile` and `~/.bashrc` applies (nvm, npm globals,
`~/.local/bin`). When the CLI ends, the shell stays open in the terminal.

## 5. Open its window

1. Click **Open** on the card, or double-click the agent in the network.

*You should see:* the agent window over the network, with its name and state at the top, and the tabs
**Workspace**, **Todo**, **Notes**, **Git** and **Info**. The **Workspace** tab has the folder's files on the left, the
editor in the middle and the CLI's terminal under it.

2. Click into the terminal and talk to the CLI as you would in any terminal.
3. Close the window with ✕ at the top right. The agent keeps running.

Everything in that window: [The agent window](action:help.open:tutorial:agent-window).

## 6. Stop it

Click ■ on the card, **Stop** in the agent window, or **Stop** in the **⋯** menu. Neximus ends the CLI and the
programs it started.

## Change or delete an agent

- **⋯ > Edit agent** (or **Info > Edit**) opens the same dialog. Changes apply the next time the agent starts.
- **⋯ > Delete agent** asks first. The folder and its files stay; the agent's todos are removed and its notes become
  global notes.

## Next

- [Log in to the agent CLIs](action:help.open:tutorial:agent-logins)
- [Several accounts per CLI](action:help.open:tutorial:accounts)
- [Agents keep running when Neximus closes](action:help.open:tutorial:keep-running)
