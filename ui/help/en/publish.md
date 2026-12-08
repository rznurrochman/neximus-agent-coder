# Publish flows

Draw a flow that builds your app, uploads it to a server over SSH, checks it and rolls back when something fails.

## What a flow is

A **flow** is a small pipeline drawn on a canvas, like n8n. It is made of **nodes** joined by **wires**:

- A **trigger** starts the flow: a click on **▶ Run**, a schedule, or a change in a folder.
- **Actions** and **deploy** nodes do the work: build on this machine, upload a folder, run commands on the server,
  start containers.
- **Logic** nodes decide: a health check, or an *If*.

Every action has two outputs: a green **✓** (it worked) and a red **✗** (it failed). A failed node follows its ✗
wire, typically to a **Rollback**. When a failed node has no ✗ wire, the run stops there.

Servers are the ones you saved in the SSH menu (password, key file, `~/.ssh/config` alias or ssh-agent). If you have
none yet, read the [SSH tutorial](action:help.open:tutorial:ssh) first.

[Open Publish](action:nav.publish)

## The screen

- **Left:** the list of flows, a search box and **Import**.
- **Middle:** the canvas of the open flow. The buttons at the bottom right zoom out (**−**), zoom in (**+**) and fit
  the flow (**Fit**).
- **Right:** the settings panel (the inspector) of the selected node. With no node selected it shows tips.
- **Top bar of a flow:**

| Control | What it does |
|---|---|
| ☰ | shows or hides the list of flows |
| name box | the flow's name |
| **Inactive** / **Active** switch | lets Schedule and File change triggers start the flow on their own |
| **↶** / **↷** | undo / redo |
| **+ Node** | adds a node |
| **Runs** | shows the run history under the canvas |
| **Duplicate** | copies the flow (the copy is inactive) |
| **Export** | saves the flow as a file |
| **Delete** | deletes the flow and its run history (asks first) |
| **▶ Run** / **■ Stop** | runs the flow from its Manual trigger, or stops the run |
| slider icon | shows or hides the settings panel |

Changes save themselves; the bar shows when the flow was saved.

## Create your first flow

This example publishes a web app: build it here, upload the build to the server, restart it there, check that it
answers, and roll back if it does not.

```
Run by hand → Build → Upload → Restart → Health check
                                            ✗ → Rollback
```

### Before you start

- A server saved in the [SSH menu](action:nav.ssh), where you can log in.
- `tar` on the server (Upload folder sends one tar.gz stream). See [tar](action:help.open:dep:tar).
- `ssh` on this machine: [check ssh](action:help.open:dep:ssh).

### Steps

1. Open the **Publish** menu and click **+ New flow**.
2. Type a name, for example `Publish my app`, and confirm.

   *You should see:* the canvas with one node, **Run by hand** (a Manual trigger), and the **Add a node** window.
3. In **Add a node**, type `local` in **Search node types...** and pick **Local command**.

   *You should see:* a new node wired after **Run by hand**, and its settings on the right.
4. In the settings panel, set **Name** to `Build`.
5. Set **Folder** to your project folder (type it or click **Browse...**).
6. In **Command**, type your build commands, one per line:

   ```bash
   npm ci
   npm run build
   ```

   Leave **Shell** on **Default shell (Settings)** unless the build needs another shell.
7. With **Build** selected, press `Tab` (or click **+ Node**) and pick **Upload folder**.
8. Set **Folder on this machine** to the build output, for example `/home/me/projects/my-app/dist`.
9. Pick your **Server** and click **Test connection**.

   *You should see:* the server's system, the user you log in as, and which of `tar`, `git`, `docker` and `podman`
   it has.

   *If it fails:* a first connection asks you to trust the server's host key: check the fingerprint and accept. A
   changed key is shown as a warning: do not accept it unless you know why it changed. A login error means the
   server's settings in the SSH menu are wrong (user, password, key).
10. Set **Target folder on the server**, for example `/var/www/my-app` (or click **Browse...** to pick it on the
    server).
11. Leave **Strategy** on **Releases + symlink**. Each upload goes into `target/releases/<time>`, and
    `target/current` points at the live one. Point your web server or service at `/var/www/my-app/current`.
12. Add an **SSH command** node after **Upload** (`Tab`), name it `Restart`, pick the same **Server**, set
    **Folder on the server** to `{{release.path}}` and type the commands, for example:

    ```bash
    npm ci --omit=dev
    pm2 reload my-app
    ```
13. Add a **Health check** node after **Restart**. Set **URL** to an address of your app, for example
    `https://example.com/health`. Leave **Expected status** on `200-399`.
14. Drag from the red **✗** output of **Health check** to empty space and pick **Rollback**.

    *You should see:* a **Rollback** node wired to the ✗ output. Leave **How** on
    **Switch "current" back to the previous release**.
15. Click **▶ Run**.

    *You should see:* each node shows its state on the canvas while it runs. Click a node and open its **Output**
    tab to see what it prints, live. When the run ends, a message says the flow was published, or which node failed.

    *If it fails:* click the failed node and read its **Output**. Fix the setting and click **▶ Run** again. If the
    message is "This flow has no Manual trigger", add a **Manual** node (it is the only one **▶ Run** starts from).

## Add, wire and edit nodes

- **Add a node:** **+ Node**, `Tab` or `N`, a double-click on the canvas, or right-click the canvas > **Add a node
  here...**. With one node selected, the new node is wired after it.
- **Wire two nodes:** drag from a node's output onto another node. Dropping the wire on empty space opens
  **Add a node**, and the new node comes already wired.
- **Edit a node:** click it. The **Settings** tab has its **Name**, its fields and **Variables**. The **Output** tab
  shows what it printed in the run you are looking at.
- **Skip a node for a while:** tick **Disabled (skip it, go on along its first output)**, or right-click >
  **Disable**.
- **Right-click a node:** **Settings**, **Output**, **Add a node after it...**, **Duplicate (Ctrl+D)**,
  **Disable** / **Enable**, **Delete (Del)**.

## The nodes

| Group | Node | What it does |
|---|---|---|
| Triggers | **Manual** | starts the flow when you click **▶ Run** |
| Triggers | **Schedule** | starts the flow on a cron schedule while the flow is active |
| Triggers | **File change** | starts the flow when files in a folder on this machine change, while the flow is active |
| Deploy | **Upload folder** | copies a folder of this machine to the server as one tar.gz stream over SSH (needs `tar` there) |
| Deploy | **Git deploy** | clones or pulls a git repository on the server, or on this machine and then uploads it |
| Deploy | **Docker** | `docker compose up -d`, `docker build`, or `docker run` that replaces a container, on the server |
| Deploy | **Podman** | the same with `podman` (and `podman compose` or `podman-compose`) |
| Deploy | **Switch release** | points `target/current` at a release |
| Deploy | **Rollback** | goes back to the previous release, runs your own rollback commands, or both |
| Deploy | **Deploy site** | deploys a site of the Sites menu on its server |
| Actions | **Local command** | runs a command on this machine, e.g. tests or a build |
| Actions | **SSH command** | runs commands on the server: install, migrate, restart a service... |
| Logic | **Health check** | checks that a URL answers as expected, retrying for a while |
| Logic | **If** | takes its **true** or **false** wire, e.g. on an earlier node's output |

### Settings worth knowing

- **Local command:** **Folder**, **Command** (fails when it exits with a non-zero code), **Shell**, **Timeout
  (minutes)** (default 30).
- **Upload folder:** **Leave out** (one pattern per line, default `node_modules`, `.git`, `.env`), a tree of
  **Files and folders to upload** (untick what to leave out), and **Skip files whose time and size match the
  server** to send only new and changed files. Files you deleted here stay on the server.
- **Git deploy:** **Clone** **On the server** (the server needs git and access to the repository, e.g. a deploy key)
  or **On this machine, then upload to the server** (your own git login is used; the server needs only `tar`). The
  second way can run a **Command before upload** and upload **only this subfolder** (e.g. `dist`). See
  [git](action:help.open:dep:git).
- **Docker / Podman:** **Action** (compose, build or run), **Folder on the server**, **Compose file**, **Env file**,
  **Pull newer images first**, **Build images (--build)**; for run: **Image**, **Container name**, **Ports**,
  **Environment**, **Volumes**, **Restart policy**, **Extra arguments**. Podman's run has **Start again after a
  server reboot**. The server needs [Docker](action:help.open:dep:docker) or [Podman](action:help.open:dep:podman),
  and the SSH user must be allowed to use it.
- **SSH command:** **Folder on the server (optional)**, **Commands**, **Stop at the first failing command
  (set -e)** and **Login shell (loads ~/.profile, e.g. for nvm)**, both on by default.
- **Health check:** **Method** (GET, HEAD, POST), **Expected status** (`200`, `200-299` or `200,204`), **Body must
  contain (optional)**, **Attempts** (10), **Seconds between attempts** (3), **Request timeout (seconds)** (10).
- **If:** **Value** (usually a variable), **Condition** (equals, does not equal, contains, does not contain, matches
  regex, is empty, is not empty, is greater than, is less than) and **Compare with**.
- **Deploy site:** the **Site** name from the Sites menu and **Deploy from** (the site's own setting, a folder on
  this machine, or its git repository). See [Firewall, Proxy and Sites](action:help.open:tutorial:network).

## Triggers and the Active switch

1. Add a **Schedule** node. Type a **Cron expression** (`minute hour day month weekday`, in this machine's time zone),
   or pick one in **Presets...** (every 5 minutes, every 15 minutes, every hour, every day at 02:00, weekdays at
   02:00, Sundays at 03:00).

   *You should see:* the next three run times under the field. "Never runs." or a red message means the expression
   is wrong.
2. Or add a **File change** node: pick the **Folder on this machine**, optionally **Only these files** (e.g.
   `src/**`), and **Ignore**. Changes are collected until no file changed for **Wait for quiet (seconds)** (5).

   > Ignore the folders your build writes to (`dist`, `build`...), or every build starts the flow again.
3. Turn the switch in the top bar from **Inactive** to **Active**.

   *You should see:* a message that the schedule / file change triggers are on. If the flow has no such trigger,
   the message says so.

Triggers fire only while Neximus is open (in the window or in the tray). **▶ Run** always works, active or not. A
run never overlaps another run of the same flow: a trigger that fires meanwhile runs once more afterwards, and
**▶ Run** says the flow is already running.

## Releases

**Upload folder** and **Git deploy** have a **Strategy**:

- **Releases + symlink** (default): `target/releases/<time>` with `target/current` as a symlink to the live
  release. **Keep releases** (5) prunes older ones; the live one is always kept.
- **Directly into the target folder**: files go straight into the target folder.

Untick **Switch "current" to the new release right away** to prepare the new release first (for example an SSH
command in `{{release.path}}`) and switch later with a **Switch release** node.

## Variables

Any setting can use variables. Open **Variables** in a node's settings and click one to insert it into the last field
you typed in.

| Variable | Value |
|---|---|
| `{{release.path}}` | folder of the release this run created |
| `{{release.name}}` | its name (time stamp) |
| `{{release.base}}` | the target folder |
| `{{release.previous}}` | the release that was live before |
| `{{git.commit}}` / `{{git.message}}` | commit deployed by Git deploy, and its message |
| `{{trigger.type}}` | `manual`, `schedule` or `watch` |
| `{{trigger.files}}` | changed files (File change) |
| `{{flow.name}}` / `{{run.id}}` | this flow / this run |
| `{{date.date}}` | `YYYY-MM-DD` |
| `{{nodes["Build"].output}}` | output of the node named Build |

## Runs and output

1. Click **Runs** in the top bar.

   *You should see:* the last 30 runs with **State**, **Started**, **Trigger**, **Duration**, **Release** and
   **Error**.
2. Click a run to see it on the canvas again, then click a node for its **Output**.
3. **Hide** on the bar above the canvas removes the run results from the canvas. **Clear history** deletes the stored
   runs (asks first).

To stop a run, click **■ Stop**: the command that is running is killed.

## Import and export

- **Export** saves the flow as a `.neximus-flow.json` file. Passwords and tokens are left out; a message lists what
  was removed.
- **Import** (above the list of flows) reads such a file (**Choose file...**) or pasted JSON (one flow or a list).
  **Check** lists every problem before anything is saved. Imported flows start **inactive**; a name that is taken
  gets "(imported)".
- **Let an agent write it:** in the Import window pick an agent, then **Copy prompt** (paste it into the agent's
  CLI) or **Write guide file** (writes `NEXIMUS-PUBLISH.md` into its folder and copies a short prompt). The agent
  writes `neximus-flows.json`; **Load its file** puts it into the window. Then **Check** and **Import**.

## Keys on the canvas

| Keys | |
|---|---|
| `Ctrl+Z` | undo |
| `Ctrl+Y` / `Ctrl+Shift+Z` | redo |
| `Ctrl+A` | select every node |
| `Ctrl+D` | duplicate the selected nodes |
| `Tab` / `N` | add a node (after the selected one) |
| `0` | fit the flow in view |
| `Esc` | clear the selection |
| `Delete` | remove the selected nodes (or a selected wire) |
| mouse wheel | zoom |
| drag the background | pan |
| double-click the canvas | add a node there |
| right-click | the node menu, or **Add a node here...** / **Fit the view** on the canvas |

## When something goes wrong

- **"This flow has no Manual trigger."** Add a **Manual** node. **▶ Run** starts only from it.
- **"... is already running."** Wait for the run to end, or click **■ Stop**.
- **Upload folder fails on the server.** Check that `tar` is installed there (**Test connection** lists it).
- **Docker / Podman node fails with "permission denied".** The SSH user is not allowed to use the engine. See the
  [Containers tutorial](action:help.open:tutorial:containers).
- **A schedule did not run.** The flow must be **Active**, and Neximus must be running at that time.
- **Every build starts the flow again.** Add the build folder to **Ignore** in the File change trigger.
