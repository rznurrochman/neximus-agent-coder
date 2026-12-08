# Move from the Electron app

The native Neximus reads the same data as the Electron version, so your agents, servers, notes and settings come along once the old app is fully stopped.

## What is shared

Both apps use the same files:

| What | Where |
|---|---|
| The database: agents, todos, notes, servers, connections, flows, accounts, settings | `~/.local/share/neximus/neximus.db` |
| The key that encrypts saved passwords | `~/.config/neximus/secret.key` |

This is true for the Electron **AppImage**. If you ran the Electron app **from its source folder** (`npm start`,
`npm run desktop` or the systemd service made by `install.sh`), its data is in `data/neximus.db` inside that
folder instead: move it with a backup (step 4).

> **Never run both apps at the same time.** Each keeps its own state in memory and writes it back: changes made in
> one would be lost or overwritten by the other.

## 1. Back up first

1. In the Electron app, open **Settings > Backup & restore...**.
2. Type a passphrase (8 characters or more) so the backup also holds the saved passwords and locked notes.
3. Save the `.nxbackup` file somewhere safe.

*You should see:* a file named like `neximus-backup-2026-11-15-2331.nxbackup`.

The native app reads the same `.nxbackup` format, in **Settings > Backup & restore**. See
[Backup and restore](action:help.open:tutorial:backup).

## 2. Stop the Electron app completely

Closing its window is not enough: it keeps running in the tray, and a service keeps its server running.

1. **The desktop app (AppImage or `npm run desktop`):** choose **Quit** in its tray icon menu, or press `Ctrl+Q` in
   its window. This stops its server and its agents.
2. **The server in the browser (`npm start`):** use **Settings > Shut down server**, or in its folder:

   ```bash
   npm stop
   ```

3. **The systemd service** (from `bash install.sh`, see "Linux: run as a systemd service" in the old README). Stop it
   and keep it from starting again:

   ```bash
   systemctl --user disable --now neximus        # the user service (the default)
   sudo systemctl disable --now neximus          # or: the system service (install.sh --system)
   ```

   Or remove the service with the old app's script (your data stays): `bash uninstall.sh` in its folder.
   After a crash systemd starts the service again, so do not skip `disable`.

4. Check that nothing listens on its port (4777 unless you changed it):

   ```bash
   ss -ltn | grep 4777
   ```

   *You should see:* no output.

   *If it fails:* a line with `:4777` means a server still runs. Repeat the steps above, or see which program it is
   with `ss -ltnp | grep 4777`.

## 3. Install the native app

Follow [Install the AppImage](action:help.open:tutorial:install-appimage).

The Electron installer (`desktop/install.sh`) used the same places: `~/.local/bin/neximus.AppImage` and
`~/.local/share/applications/neximus.desktop`. The native AppImage replaces both. To keep the old one for a while,
rename it first:

```bash
mv ~/.local/bin/neximus.AppImage ~/.local/bin/neximus-electron.AppImage
```

## 4. Only if your data was in a source folder: restore the backup

1. Start the native Neximus.
2. Open **Settings > Backup & restore**. [Open Settings](action:nav.settings)
3. Click **Choose a backup file…** and pick the `.nxbackup` file from step 1.
4. Type its passphrase under **Passphrase of the backup**.
5. Choose **Merge** (adds what is in the backup) or **Replace everything**.
6. Click **Restore**.

*You should see:* your agents in the Workspace.

## 5. Check the saved passwords

The saved passwords (SSH servers, SQL connections, accounts, locked notes, Konsole tabs, flows) open with the key in
`~/.config/neximus/secret.key`. With Neximus closed, run:

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

*You should see:* `secrets: 12 opened, 0 not` (your numbers). It prints counts only, never a password.

*If it fails:* a number after `opened, ` that is not 0 means some passwords were made with another key (another
machine or user, or a deleted `secret.key`). Restore a backup made with a passphrase, or type those passwords again.

## What carries over

- Agents with their folder, CLI, command, arguments, shell, Run as, resume and start options, and their look.
- Todos and notes (with attachments and history), SSH servers, SQL connections and scripts,
  Publish flows, Konsole tabs and profiles, Git repositories, accounts, Monitor machines and alert rules, and settings.
- The CLIs' own chats are not in Neximus but in the CLIs' folders (`~/.claude`, `~/.codex`, ...): with
  **Resume the previous chat** on, an agent goes on with its last chat.

## What does not carry over

- Running programs: the Electron app stops its agents when it quits. Start them again in the native app.
- The old app's terminal output ("Last output"). The native app records every session from now on (see
  [The agent window](action:help.open:tutorial:agent-window)).
- The light / dark choice: the Electron app kept it in the browser; the native app has its own (the **Theme** button
  at the bottom of the rail).

## Going back

Quit the native app (and stop its agents, see [Agents keep running](action:help.open:tutorial:keep-running)), then
start the Electron app again. It reads the same database, so what you changed in the native app is there too.
