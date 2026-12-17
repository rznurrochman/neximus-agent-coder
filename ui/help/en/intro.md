# Welcome to Neximus

Neximus Agent Coder is a desktop app for AI coding agents, terminals, servers, containers and databases on Linux.

## What Neximus is

Neximus runs AI coding CLIs (Claude Code, Codex CLI, Gemini CLI, OpenCode, agy, a plain shell or your own command)
on your own machine. Each **agent** is a project folder plus the CLI that works in it. You see at a glance which
agent is working, which one waits for your answer and which one has stopped, and you open any agent's live terminal,
files, editor, todos, notes and Git in one window.

Around the agents, Neximus also manages SSH servers, files, Docker and Podman, Git repositories, databases, systemd
services, cron jobs, firewalls, reverse proxies and websites.

It is one native app (Rust), packaged as a single AppImage of a few megabytes. It needs a Vulkan driver to draw its
window.

## The rail

The rail is the column of icons on the left. It is 64 px wide; rest the pointer on it and it slides out with the
names of the menus. Its menus are grouped:

### Agents

- **Workspace**: your agents as cards and as a live network, their windows, the counters (running, working, your
  turn) and the token usage. [Open Workspace](action:nav.agents)
- **Konsole**: terminals without an agent: shells, agent CLIs, REPLs and your own commands, in tabs and split panes.
  [Open Konsole](action:nav.konsole)
- **Accounts**: several logins per agent CLI, and the automatic switch at the usage limit.
  [Open Accounts](action:nav.accounts)
- **Notes**: every note (global ones and those of each agent) with a Markdown editor and preview.
  [Open Notes](action:nav.notes)

### Remote

- **SSH**: saved servers and their terminal sessions in tabs. [Open SSH](action:nav.ssh)
- **SSH Keys**: your `~/.ssh`: key pairs, `authorized_keys`, `known_hosts` and `config`. [Open SSH Keys](action:nav.keys)
- **Files**: a two-panel file manager, this machine on the left and a server (SFTP, FTP, FTPS) on the right.
  [Open Files](action:nav.files)

### Containers

- **Docker** and **Podman**: containers, images, volumes, terminals, logs and files, on this machine or on a saved
  server. [Open Docker](action:nav.docker) · [Open Podman](action:nav.podman)
- **VMs**: virtual machines. [Open VMs](action:nav.vms)
- **Kubernetes**: being rebuilt in the native app.

### Dev

- **Git**: repositories like GitKraken: commit graph, branches, changes, diffs, history and blame.
  [Open Git](action:nav.git)
- **Publish**: flows (build, deploy, release) drawn as a node graph, with their runs and history.
  [Open Publish](action:nav.publish)
- **SQL**: database connections, a navigator, SQL editors, tables and ER diagrams. [Open SQL](action:nav.sql)
- **Tools**: ports and processes, project tasks (test, build), an HTTP client and the `.env` manager.
  [Open Tools](action:nav.tools)
- **API**: requests and collections like Postman, environments, tests, a mock server, a webhook catcher and load
  tests. [Open API](action:nav.api)
- **Code**: project search and replace, diff and merge, snippets, and language servers in the editor.
  [Open Code](action:nav.code)
- **DevToys**: converters, encoders, generators, testers, network tools and time tracking.
  [Open DevToys](action:nav.devtoys)
- **Redis & Mongo**, **Debug** and **Quality**: being rebuilt in the native app.

### System

- **Services**: systemd services and timers of this machine or a server. [Open Services](action:nav.services)
- **Cron Jobs**: crontabs and `/etc/cron.d`, with a schedule builder. [Open Cron Jobs](action:nav.cron)
- **Firewall**: ufw, firewalld or iptables, with a safety net. [Open Firewall](action:nav.firewall)
- **Proxy**: reverse proxy hosts on nginx or Nginx Proxy Manager. [Open Proxy](action:nav.proxy)
- **Sites**: static and PHP websites with releases and rollback. [Open Sites](action:nav.sites)
- **Monitor**: CPU, memory, disks, GPU, network and processes of this machine and your servers, with alerts.
  [Open Monitor](action:nav.monitor)

### At the bottom

- **Help**: these tutorials and the dependency checker.
- **Theme**: switches Light, Dark and System.
- **Settings**: shell, terminal, Agent CLIs, sudo, backup and Quit. [Open Settings](action:nav.settings)
- The bars at the very bottom show this machine's CPU and memory.

### Arranging the rail

- Click the **NEXIMUS** logo to go back to the Workspace.
- Right-click a menu: **Move up**, **Move down** or **Hide this menu**.
- Right-click the logo: **Pin the menu open**, **Show** a hidden menu, or **Reset order and hidden menus**.
- Small badges beside a menu show counts, for example agents that work or wait for you.

## The top bar

- The title of the menu you are in, and, while an agent's window is open, `Workspace › agent name`.
- **Search…  Ctrl+K** opens the command palette. See [Command palette](action:help.open:tutorial:palette).
- The main button of the menu, for example **+ Add agent** in the Workspace or **+ Add server** in SSH.

## Where to start

1. Install Neximus and add it to your application menu:
   [Install the AppImage](action:help.open:tutorial:install-appimage).
2. Coming from the Electron version? Read [Move from the Electron app](action:help.open:tutorial:migrate-electron)
   first: both use the same data.
3. Check what this machine has: a [Vulkan driver](action:help.open:dep:vulkan-driver), [Git](action:help.open:dep:git),
   [Node.js and npm](action:help.open:dep:node) (for Codex CLI and Gemini CLI) and a
   [desktop terminal](action:help.open:dep:terminal).
4. Install an agent CLI, for example [Claude Code](action:help.open:dep:claude), [Codex CLI](action:help.open:dep:codex),
   [Gemini CLI](action:help.open:dep:gemini), [OpenCode](action:help.open:dep:opencode) or [agy](action:help.open:dep:agy).
5. Log in to it: [Log in to the agent CLIs](action:help.open:tutorial:agent-logins).
6. Add your first agent: [Your first agent](action:help.open:tutorial:first-agent).
7. Learn the agent window: [The agent window](action:help.open:tutorial:agent-window).

### More about agents

- [Several accounts per CLI](action:help.open:tutorial:accounts)
- [Agents keep running when Neximus closes](action:help.open:tutorial:keep-running)
- [Tray icon and notifications](action:help.open:tutorial:tray)
- [Command palette](action:help.open:tutorial:palette)
- [A global hotkey](action:help.open:tutorial:hotkey)
- [The virtual pet](action:help.open:tutorial:pet)

### When something does not work

- [Troubleshooting](action:help.open:tutorial:troubleshooting)
- [Questions and answers](action:help.open:tutorial:faq)
- [Keyboard shortcuts](action:help.open:tutorial:shortcuts)
