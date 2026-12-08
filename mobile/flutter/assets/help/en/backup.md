# Backup and restore

Save everything Neximus keeps into one .nxbackup file, restore it, and move your setup to a new machine with your saved passwords.

## What a backup holds

**Settings > Backup & restore** writes one `.nxbackup` file. It is the same format as the Electron app's, so a backup
made in one app restores in the other, both ways.

A backup holds:

- agents, servers (SSH / SFTP / FTP), Publish flows, SQL connections, todos, Konsole tabs and favorites, CLI accounts;
- the settings;
- notes, with their attachments and their history (always);
- with **Include the history**: the run history of flows, and the SQL menu's saved scripts and query history;
- with a passphrase: your saved passwords and the text of locked notes.

A backup does **not** hold:

- the agent recordings (`recordings/`), the Monitor history (`monitor.db`) and your plugins (`plugins/`);
- the Tools menu's encrypted vault, saved HTTP requests and task runs;
- the sudo password (it is never saved anywhere);
- your project folders and SSH key files: only their paths are saved.

The file is gzipped JSON (`"format": "neximus-backup"`, `"version": 2`).

## Passwords and the passphrase

Neximus encrypts saved passwords with the key `~/.config/neximus/secret.key`, which only exists on this machine. A
backup therefore cannot just copy them:

- **With a passphrase** (8 characters or more), Neximus decrypts the passwords and encrypts them again with a key made
  from the passphrase (scrypt, then AES-256-GCM). The backup then restores on any machine, if you know the passphrase.
- **Without a passphrase**, the passwords and the text of locked notes are left out. Everything else is in the backup.

The passphrase is not stored anywhere. Without it, the passwords in a backup cannot be recovered. Write it down in your
password manager.

## Make a backup

1. Open **Settings** in the rail and scroll to **Backup & restore**.
   [Open Settings](action:nav.settings)
   *You should see:* *Saved now:* with the number of agents, servers, flows, ... and saved passwords.
2. Type a passphrase in **Passphrase (to include saved passwords and locked notes)**, and again in **Repeat passphrase**.
   Leave both empty for a backup without passwords.
3. Keep **Include the history** ticked, or untick it for a smaller file.
4. Click **Save backup…**.
5. Pick a folder and keep the suggested name (for example `neximus-backup-2026-11-16-0930.nxbackup`), then save.
   *You should see:* *Backup saved as ... Keep the passphrase: it cannot be recovered.*
   *If it fails:*
   - *The two passphrases are not the same.*: type them again.
   - *Use a passphrase of at least 8 characters, or leave it empty*: the passphrase is too short.
   - *gzip could not start (package gzip)*: install gzip ([Install gzip](action:help.open:dep:gzip)).

Keep the file somewhere safe (another disk, a cloud folder). Anyone with the file and the passphrase gets your passwords.

## Restore a backup

1. In **Settings > Backup & restore**, under **Restore**, click **Choose a backup file…** and pick the `.nxbackup` file.
   *You should see:* what the file holds (how many of each), when and where it was made, and whether it has passwords.
   Nothing has changed yet.
2. If it has passwords, type its passphrase in **Passphrase of the backup**. Leave it empty to restore without passwords.
3. Choose how:
   - **Merge**: adds what is in the backup. Items with the same id are replaced by the backup's; everything else stays.
   - **Replace everything**: agents, servers, flows, SQL connections and settings become exactly what the backup holds.
     Agents that are not in it are stopped and removed. Neximus asks you to confirm.
4. Click **Restore**.
   *You should see:* *Restored: now ...*, with how many passwords were restored.
   *If it fails:* *Wrong passphrase for this backup.* means the passphrase is not the one used to make it. Nothing was
   changed. Try again, or leave it empty to restore without passwords.

Before restoring, Neximus keeps a copy of the database as it was, next to it:
`~/.local/share/neximus/neximus.db.before-restore-<time>`. If a restore was a mistake:

1. Quit Neximus: **Settings > Quit Neximus**, or **Quit Neximus (agents keep running)** in the tray icon menu.
2. Move the current database and its two side files away, then put the copy in its place:

```bash
cd ~/.local/share/neximus
mkdir -p undo && mv neximus.db neximus.db-wal neximus.db-shm undo/ 2>/dev/null
cp neximus.db.before-restore-<time> neximus.db
```

3. Start Neximus again.

A backup from another system keeps working where it can: shells that do not exist here fall back to the default, and
folders or key files that are not there have to be set again.

## Move to a new machine

There are two ways. Pick one.

### A. With a backup (recommended)

1. On the old machine, make a backup **with a passphrase** (see above).
2. Copy the `.nxbackup` file to the new machine.
3. On the new machine, install Neximus ([Install the AppImage](action:help.open:tutorial:install-appimage)) and start it once.
4. Restore the backup with **Replace everything** and the passphrase.
5. Check the folders of your agents: if your projects live in another place on the new machine, edit each agent.
6. Copy your SSH key files (for example `~/.ssh/id_ed25519`) yourself: a backup only holds their paths.

### B. By copying the data folder

1. Quit Neximus on both machines (**Settings > Quit Neximus**).
2. Copy the whole folder `~/.local/share/neximus` to the same place on the new machine.
3. Also copy `~/.config/neximus/secret.key`, and keep it readable by you only:

```bash
ssh newmachine 'mkdir -p ~/.config/neximus'
scp ~/.config/neximus/secret.key newmachine:~/.config/neximus/secret.key
ssh newmachine 'chmod 600 ~/.config/neximus/secret.key'
```

4. Start Neximus on the new machine.
5. Check that the passwords open (use the path of your AppImage):

```bash
~/.local/bin/neximus.AppImage --check-secrets
```

   *You should see:* `secrets: 12 opened, 0 not`.
   *If it fails:* a number other than 0 before *not* means those passwords were encrypted with another
   `secret.key`. Copy the right key, or type the passwords again, or use way A.

Without the old `secret.key`, the copied data works but every saved password is unreadable. That is on purpose: a copy
of the data folder alone gives no passwords away.

## Related

- [Moving from the Electron app](action:help.open:tutorial:migrate-electron)
- [Troubleshooting: where data lives](action:help.open:tutorial:troubleshooting)
