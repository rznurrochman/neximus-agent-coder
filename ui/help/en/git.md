# Git

See your repositories as a commit graph, stage and commit changes, work with branches, tags, stashes and remotes, and open GitHub pull requests.

## What you need

- `git` on this machine: [Install git](action:help.open:dep:git). Without it the Git menu shows *git was not found on this machine*.
- Your name and e-mail in git (once per machine):

```bash
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
```

- For pull and push: a way to log in that does not ask for a password. Neximus runs the system's own `git`, and it cannot type a password. Use one of these:
  - an SSH key in ssh-agent (or a key without a passphrase), see the [SSH tutorial](action:help.open:tutorial:ssh);
  - a git credential helper;
  - for github.com over HTTPS: **Connect GitHub** (below).

Your git config, credential helper and SSH keys apply as in a terminal.

## The Git menu at a glance

[Open Git](action:nav.git)

- **Left:** the list of **Repositories**. It has two groups: **Agents** (the folder of every agent) and **Repositories** (folders you added or cloned). The box *Filter repositories…* filters the list. At the bottom, **Connect GitHub**.
- **Right:** every repository you open is a tab. Each tab has a toolbar, the branch panel, the commit graph and the details panel.

The **Git** tab of an agent's window shows the same view for the agent's folder.

## Add a repository

1. Click **+ Add repository** in the top bar (or **+ Repository** above the list).
   *You should see:* the dialog *Add a repository*.
2. To open a folder that is already on this machine, keep **Open a folder on this machine** selected.
3. Type the full path in **Folder**, or click **Browse…** and pick it.
4. Click **Add**.
   *You should see:* the folder in the **Repositories** group, opened as a tab.
   *If it fails:* *Folder does not exist* means the path is wrong. Use **Browse…** to pick it.

A folder that is not a git repository yet shows *Not a git repository*. Click **Initialize a repository here** to run `git init` in it.

### Clone from a URL

1. Click **+ Add repository**.
2. Select **Clone from a URL**.
3. Paste the **Repository URL** (for example `https://github.com/me/app.git` or `git@github.com:me/app.git`).
4. In **Clone into this folder**, type or **Browse…** to the parent folder (it must exist).
5. Optional: type a **New folder name**.
6. Click **Clone**.
   *You should see:* *Cloning …*, then *Cloned into …*, and the new repository in the list.
   *If it fails:* for a private repository, connect GitHub first (HTTPS) or use the SSH URL with a key in ssh-agent.

### The list's right-click menu

Right-click a repository for **Open**, **Open the folder**, **Open a terminal here** and **Copy path**. Repositories you added also have **Remove from this list**: the folder and its repository stay as they are.

## The repository view

### Toolbar

| Button | What it does |
|---|---|
| Branches panel button (left) | shows or hides the branches, tags and stashes |
| **Pull** | pulls the current branch |
| ▾ next to Pull | **Fetch all remotes**, and how Pull works: **Pull (fast-forward only)**, **Pull (merge)** or **Pull (rebase)** (the ticked one is used) |
| **Push** | pushes the current branch |
| ▾ next to Push | **Push**, **Force push (with lease)…**, **Push all tags**, and with GitHub connected **Push and open a pull request…** |
| **Fetch** | fetches all remotes |
| **Branch** | a new branch at HEAD |
| **Stash** | stashes the changes |
| **Pop** | applies and deletes the latest stash |
| *Find commits* | searches the commits; `Enter` jumps to the next match |
| Refresh | reads the repository again |

Next to the name, the view shows the current branch and how many commits it is ahead or behind its upstream.

### Commit graph

The centre shows the commits with their branches in coloured lanes, with labels for **HEAD**, local branches, remote branches (cloud icon) and tags. The columns are **Graph**, **Commit message**, **Author** and **Date**. When the working tree has changes, the top row is **// WIP** with the number of changed files.

- Click a commit to see its details on the right: the files it changed, its parents (click one to jump to it) and the SHA (click to copy).
- Large histories load in pages: click **Load … more commits** at the bottom.
- Use the arrow keys, `Page Up` / `Page Down`, `Home` and `End` to scroll.

### Right-click a commit

- **Check out this commit (detached)**
- **Create branch here…**, **Create tag here…**
- **Cherry-pick onto** the current branch
- **Revert this commit**
- **Reset** the current branch **to here: soft**, **mixed** or **hard**
- **Interactive rebase from here…**
- **Copy SHA**, **Copy message**

## Stage and commit changes

1. Click the **// WIP** row at the top of the graph.
   *You should see:* on the right, the lists **Unstaged files** and **Staged files** (and **Conflicted files** during a conflict), and the commit box.
2. Stage what you want to commit:
   - **Stage** on a file, or **Stage all** for every file;
   - or open a file's diff and stage single hunks or lines (see *Diffs* below).
   **Unstage** / **Unstage all** move files back. **Discard** throws away the changes of one file; **Discard all** throws away every change and deletes new files. Both ask first.
3. Type a **Summary (required)**. Optional: a **Description**.
4. Click the commit button, or press `Ctrl+Enter` in the summary or description.
   *You should see:* the button says **Commit changes to N files**. With nothing staged it says **Stage all & commit** and stages everything first. The new commit appears at the top of the graph.
   *If it fails:* *Write a summary for the commit* means the summary is empty. *Git does not know your name and e-mail yet* means you need the `git config` commands from the top of this page.

To change the last commit instead, tick **Amend previous commit** before you commit.

## Diffs, history and blame

Click a file (in the changes lists or in a commit's file list) to open its diff over the graph. Right-click it for **Show the diff**, **File history**, **Blame**, **Stage** / **Unstage** / **Discard changes** and **Copy path**.

In the diff:

- **Unified** or **Split** (side by side), and **Full file** for the whole file instead of just the changes.
- For working-tree changes: **Stage hunk** / **Discard hunk** / **Unstage hunk** on each hunk, and **Stage file** / **Discard file** / **Unstage file** at the top.
- Single lines: click the `+` / `-` lines you want (`Shift`+click for a range), then **Stage lines**, **Unstage lines** or **Discard lines** in the bar above. **Clear** clears the selection.
- **History** lists the commits that changed the file. **Blame** shows who changed each line.
- `Esc` (or the × button) closes the diff.

## Branches, remotes, tags and stashes

The left panel lists **Local**, **Remote**, **Pull requests**, **Tags** and **Stashes**. The box *Filter branches, tags…* filters it. The buttons above it add a **Branch**, a **Remote**, a **Tag** or a **PR**.

### Create a branch

1. Click **Branch** in the toolbar (or right-click a commit: **Create branch here…**).
2. Type the **Name**, for example `feature/my-change`.
3. Keep **Check it out** ticked to switch to it.
4. Click **Create branch**.
   *You should see:* *Branch … created*, and the branch in **Local**.

### Switch, merge and rebase

- **Double-click** a local branch to check it out. Double-click a remote branch to check out a local branch that follows it.
- **Drag** a branch (from the list or its label in the graph) onto another branch, then choose **Merge … into …** or **Rebase … onto …**.
- Right-click a local branch for: **Check out**, **Merge … into** the current branch, **Rebase** the current branch **onto** it, **Push** (or publish it on a remote), **Force push…**, **Pull**, **Set upstream…**, **Open a pull request…** (with GitHub), **New branch from here…**, **Rename…**, **Delete** and **Copy branch name**.
- Right-click a remote branch for check out, merge, rebase, **Delete … on the remote** and **Copy name**.
- Right-click a remote's name for **Fetch** it or **Remove remote** (only the link here is removed).

Deleting a branch, a remote branch, a tag or a stash, a force push, a hard reset and discarding all ask first.

### Interactive rebase

1. Right-click the oldest commit you want to change and pick **Interactive rebase from here…**.
2. For each commit pick **pick**, **reword**, **squash**, **fixup** or **drop**. Reorder with the ↑ / ↓ buttons.
3. Click **Start rebase**.
   *You should see:* *Rebase done*.
   *If it fails:* if it stops for conflicts, resolve them (below), then **Continue**.

### Tags

- **Tag** (left panel) or **Create tag here…** on a commit. Type a **Name** like `v1.0.0`. A **Message** makes an annotated tag; empty makes a lightweight one.
- Right-click a tag to check it out, **Push** it, **Delete** it here or **Delete … on** the remote. **Push all tags** is in the Push menu.

### Stashes

1. Click **Stash** in the toolbar.
2. Optional: a **Message**. Choose **Include new (untracked) files**.
3. Click **Stash**.
   *You should see:* *Changes stashed*, and the stash under **Stashes**.

Click a stash to see it; **Apply**, **Pop** (apply and delete) and **Delete** are on its details and its right-click menu. **Pop** in the toolbar pops the latest one.

### Remotes

Click **+ Remote** in the left panel, type a **Name** (for example `origin`) and the **URL**, then **Add remote**.

## Conflicts

When a merge, rebase, cherry-pick or revert stops for conflicts, a bar shows *… in progress* with **Continue**, **Skip** and **Abort**.

1. Click the **// WIP** row. Conflicted files are under **Conflicted files**.
2. Click **Resolve** on a file.
   *You should see:* **A · ours** and **B · theirs** side by side, and the **Output** below.
3. For each conflict, tick the side you want (or both), or click **All ours** / **All theirs**. You can also edit the output by hand.
4. Click **Save & mark resolved**.
5. When no conflicts are left, click **Continue** in the bar.
   *If it fails:* **Abort** puts everything back as it was before the operation started.

A file's right-click menu also has **Take ours (current branch)** and **Take theirs (incoming)**.

## GitHub

With a GitHub token, the Git menu lists and opens pull requests of repositories whose remote is on github.com, and `git` push, pull and fetch over HTTPS to github.com use the token.

1. Click **Connect GitHub** (bottom of the repository list or of the branch panel).
2. Click **Open github.com/settings/personal-access-tokens/new** and make a token:
   - fine-grained: for your repositories, **Contents** read & write, **Pull requests** read & write, **Commit statuses** and **Checks** read;
   - or classic: the `repo` scope.
3. Paste it in **Token** and click **Connect**.
   *You should see:* *GitHub connected as …*.
   *If it fails:* check that the token was copied completely and has not expired.

The token is kept encrypted on this machine. To disconnect, click the GitHub button again and confirm.

### Pull requests

- The **Pull requests** section lists the open pull requests. Click one to see its description, **Checks** and **Reviews**, and **Check out** its branch. The ↻ button reloads the list.
- **+ PR** (or **Open a pull request…** on a branch) opens *New pull request*: choose the branch to merge and the target, type a **Title** and a **Description**, then **Create pull request**. A branch that is not on GitHub yet is pushed first.

## Review an agent's changes

Before committing what an agent wrote, you can go through it hunk by hunk:

1. Right-click the agent and choose **Review changes…** (or use the command palette, `Ctrl+K`, *Review changes of …*).
2. For each change choose **Accept (stage)**, **Reject (undo in the file)** or **Skip**.
3. Click **Commit accepted** to commit what you accepted.

See [The agent window](action:help.open:tutorial:agent-window) for more.

## Related

- [SSH keys for pushing over SSH](action:help.open:tutorial:ssh)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
