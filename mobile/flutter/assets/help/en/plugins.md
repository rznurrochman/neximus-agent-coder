# Plugins

Add your own actions to the command palette and run your own commands when an agent starts, works, waits for you or stops, with a small plugin.json file.

## What a plugin is

A plugin is a folder in the `plugins` folder of the Neximus data, with a file `plugin.json` in it:

```text
~/.local/share/neximus/plugins/
└── my-tools/
    ├── plugin.json
    └── on-exit.sh        (optional: scripts the plugin runs)
```

A plugin can:

- add **actions**: commands you run from the command palette (`Ctrl+K`), for the whole app or for one agent;
- react to **events** of the agents: a command that runs when an agent starts, works, waits for you, exits or is stopped.

A command is any shell line: `sh`, `python3 script.py`, `node tool.js`, `notify-send ...`. Neximus runs it with `sh -c`.

> A plugin runs commands as your user, with your rights. Only add plugins whose commands you understand.

## Make your first plugin from the example

1. Press `Ctrl+K` to open the command palette.
2. Type `plugins` and pick **Plugins…**.
   *You should see:* the dialog *Plugins* with the path of the plugins folder and the list of actions (empty at first:
   *No plugins yet*).
3. Click **Add an example**.
   *You should see:* *Example plugin added: see the command palette*.
4. Press `Ctrl+K` again and type `Example`.
   *You should see:* **Example: Disk usage of the agent folder (my-agent)** and **Example: Git log (last 20) (my-agent)**
   for each of your agents.
5. Pick **Example: Disk usage of the agent folder** for one agent.
   *You should see:* a message like *Disk usage of the agent folder: 12M*.
6. Click **Open the folder** in the *Plugins* dialog to see `example/plugin.json` and change it.

The example writes this file:

```json
{
  "name": "Example",
  "actions": [
    { "label": "Disk usage of the agent folder", "command": "du -sh . | cut -f1", "scope": "agent" },
    { "label": "Git log (last 20)", "command": "git log --oneline -20", "scope": "agent", "terminal": true }
  ],
  "events": {
    "agent.waiting": "command -v notify-send >/dev/null && notify-send \"$NEXIMUS_AGENT_NAME\" \"waits for you (example plugin)\" || true"
  }
}
```

## The plugin.json format

| Field | Type | What it does |
|---|---|---|
| `name` | text | The name shown before each action (`Example: ...`). Optional: without it, the folder name is used |
| `actions` | list | The actions of the plugin (see below). Optional |
| `events` | object | Event name → command (see below). Optional |

Each item of `actions`:

| Field | Type | What it does |
|---|---|---|
| `label` | text, required | The name in the command palette |
| `command` | text, required | The shell line to run |
| `scope` | `"agent"` or `"global"` | `"agent"`: the action is listed once per agent and runs in that agent's folder. Anything else (or no `scope`): one global action that runs in the plugin's folder |
| `terminal` | `true` / `false` | `true`: the command runs in a terminal window you can watch and type into. `false` (default): it runs in the background and its last line of output is shown as a message |

An action without `label` or `command` is ignored. A `plugin.json` that is not valid JSON is ignored too: the plugin
simply does not show up. Check it with:

```bash
python3 -m json.tool ~/.local/share/neximus/plugins/my-tools/plugin.json
```

### How an action runs

- **In the background** (`"terminal"` not set): `sh -c "<command>"`. When it succeeds, the last line it printed
  appears as *Label: line* (or *Label: done* when it printed nothing). When it fails, *Label failed:* and the last line
  of its error output.
- **In a terminal** (`"terminal": true`): your login shell (`$SHELL -l -c`) runs it in a window called after the
  action. At the end it prints *[neximus] done, exit 0* (or another exit code). **Close** ends it.
- **Folder:** an agent action runs in the agent's folder; a global action in the plugin's folder.

## Events

Put commands under `events`. Each key is an event name, each value the command to run:

| Event | When |
|---|---|
| `agent.started` | an agent's CLI starts (it was stopped or had exited) |
| `agent.working` | the agent starts printing output (it works) |
| `agent.waiting` | the agent finished working and waits for your answer (*your turn*) |
| `agent.exited` | the agent's CLI exited by itself |
| `agent.stopped` | the agent was switched off |

Event commands run in the background, in the plugin's folder, with `sh -c`. Their output is not shown anywhere: write
to a file or use `notify-send` when you want to see something. A plugin can have one command per event.

## The environment variables

Every command (actions and events) gets:

| Variable | Value |
|---|---|
| `NEXIMUS_DATA_DIR` | The data folder of Neximus, e.g. `/home/you/.local/share/neximus` |

Agent actions and event commands also get:

| Variable | Value |
|---|---|
| `NEXIMUS_AGENT_ID` | The agent's id |
| `NEXIMUS_AGENT_NAME` | The agent's name |
| `NEXIMUS_AGENT_FOLDER` | The agent's folder |
| `NEXIMUS_AGENT_TYPE` | The agent's type, e.g. `claude`, `codex`, `gemini` |

## A complete example

This plugin adds a global action, an agent action in a terminal, and a log of every agent that exits.

1. Make the folder:

```bash
mkdir -p ~/.local/share/neximus/plugins/my-tools
```

2. Write `~/.local/share/neximus/plugins/my-tools/plugin.json`:

```json
{
  "name": "My tools",
  "actions": [
    { "label": "Free disk space", "command": "df -h --output=avail / | tail -1", "scope": "global" },
    { "label": "Run the tests", "command": "npm test", "scope": "agent", "terminal": true }
  ],
  "events": {
    "agent.exited": "./on-exit.sh",
    "agent.waiting": "notify-send \"$NEXIMUS_AGENT_NAME\" \"is waiting for you\""
  }
}
```

3. Write `~/.local/share/neximus/plugins/my-tools/on-exit.sh`:

```bash
#!/bin/sh
echo "$(date -Is) $NEXIMUS_AGENT_NAME exited in $NEXIMUS_AGENT_FOLDER" >> "$NEXIMUS_DATA_DIR/plugins/my-tools/exits.log"
```

4. Make it executable:

```bash
chmod +x ~/.local/share/neximus/plugins/my-tools/on-exit.sh
```

5. Press `Ctrl+K` and type `My tools`.
   *You should see:* **My tools: Free disk space** and, for each agent, **My tools: Run the tests (agent name)**.
   *If it fails:* nothing shows up: check the JSON (see above) and that the file is called exactly `plugin.json`.

`notify-send` comes with `libnotify` (Arch: `libnotify`, Debian/Ubuntu: `libnotify-bin`, Fedora: `libnotify`,
openSUSE: `libnotify-tools`).

## Reloading

There is nothing to reload. Neximus reads the `plugin.json` files again every time it needs them: each time the
command palette opens and each time an event happens. Save the file, then open the palette again.

To remove a plugin, delete its folder.

## Related

- [Command palette](action:help.open:tutorial:palette)
- [Where data lives](action:help.open:tutorial:troubleshooting)
