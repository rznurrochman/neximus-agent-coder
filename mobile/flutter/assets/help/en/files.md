# Files: SFTP, FTP and local files

A two-panel file manager: this machine on the left, a saved server on the right, with uploads, downloads and a text editor.

## What you need

- A saved server in the **SSH** menu ([SSH tutorial](action:help.open:tutorial:ssh)). Its **Protocol** decides how
  Files reaches it:
  - **SSH (terminal + SFTP files)**: files over SFTP, with the same login as the terminal (password, key file,
    `~/.ssh/config` alias, ssh-agent, ProxyJump / ProxyCommand of an alias);
  - **FTP**, **FTPS (explicit TLS)** or **FTPS (implicit TLS, port 990)**: files only, no terminal.
- Nothing has to be installed on the server for SFTP: the SSH server's SFTP subsystem is enough (it is on by default
  in OpenSSH).

[Open Files](action:nav.files)

## The screen

| Part | What it is |
|---|---|
| The server picker (top) | Your saved servers, with **Connect** / **Disconnect** |
| **This machine** (left panel) | Your local files. **root: off** switches to working as root |
| **Server** (right panel) | The files of the connected server |
| Each panel's bar | Up one folder, home / start folder, the path box, refresh, **+ Folder** |
| Each panel's buttons | **Upload ▶** (left) or **◀ Download** (right), **Edit**, **Rename**, **Chmod**, **Delete** |
| **Transfers** (bottom) | Each transfer with its progress, the total **▲** upload and **▼** download speed, and **Clear finished** |

On a narrow window the two panels are shown one over the other.

## Connect to a server

1. Open the **Files** menu.
   *You should see:* your local home folder on the left. The right panel asks you to connect.
2. Pick a server in the picker at the top.
3. Click **Connect**. (The **Files** button on a server card in the SSH menu does the same.)
4. The first time, Neximus shows the server's host key fingerprint (*Trust this server?*). Check it and click
   **Trust and connect**. Keys already in `~/.ssh/known_hosts` are trusted without asking.
   *You should see:* *Connected to ...* and the server's files in the right panel, in its **Start folder for
   Files** or your login folder.

*If it fails:*
- *No saved servers. Add one in the SSH menu (SSH, FTP or FTPS).*: add a server first.
- *Host key changed*: the server was reinstalled, or someone is in between. Only click **Trust the new key** when you
  know why it changed.
- A login error: click **Test** on the server card in the SSH menu to see what is wrong (password, key, host, port).
- For FTPS with a self-signed certificate, tick **Accept a self-signed TLS certificate** in the server's settings.

A Files session closes by itself after 20 minutes without use (never during a transfer).

## Move around

- Double-click a folder to open it.
- Type a path in the path box and press `Enter`.
- `Backspace` or the up arrow button goes up one folder.
- The **~** button goes to your home folder (left) or the server's start folder (right).
- `F5` or the refresh button reloads the panel.
- Click to select, `Ctrl`+click and `Shift`+click to select several, `Ctrl+A` selects all.
- Right-click an item for a menu: **Open** / **Edit**, **Upload** / **Download**, **Rename...**, **Chmod...**,
  **Delete**, **Copy path**, **New folder...**, **Select all**, **Refresh**. On the local panel also **Open with
  default app**, **Show in file manager** and **Open terminal here**.

## Upload and download

1. On the left, open the local folder that holds your files.
2. On the right, open the server folder they go to.
3. Select the files or folders on the left.
4. Click **Upload ▶**.
   *You should see:* *Sending N items to ...* and a line per file in **Transfers**.
5. To download, select items on the right and click **◀ Download**. They go to the open local folder.

Other ways to transfer:
- double-click a file: it goes to the other side (a local file is uploaded, a server file is downloaded);
- drag items to the other panel, or onto a folder in it;
- drop files from your desktop's file manager onto the server panel.

Whole folders are copied with everything in them.

If a name already exists on the other side, the dialog **Already there** asks: **Overwrite** or **Skip those**.

### The Transfers list

- Each transfer shows its direction, progress, size, speed and time left. **✕** cancels it.
- Up to 2 transfers run at once per server; the others wait in the queue.
- The strip above the list draws each transfer as a little truck carrying a box in the server's colour: uploads
  drive towards the server, downloads come back. A **✓** means done, a red **!** means it failed.
- **Clear finished** removes the finished lines.

*If it fails:* *Connect to a server first.* or *Open a folder on the server first.*: connect and open a folder on
both sides. A transfer that stops with **!** shows its error on its line (no space left, permission denied...).

## Rename, new folder, permissions, delete

1. Select one item and click **Rename** (or press `F2`). Type the new name and click **Rename**.
2. Click **+ Folder** to make a folder in the open folder. Type its name and click **Create**.
3. Select items and click **Chmod**. Type the **Mode** as 3 or 4 octal digits, e.g. `755` or `644`, and click
   **Apply**.
4. Select items and click **Delete** (or press `Delete`).
   - On this machine the items go to the desktop's **Trash** (*Move to Trash*).
   - On the server, deleting is permanent: the dialog asks first (*This cannot be undone.*).

*If it fails:* *Mode must be 3 or 4 octal digits, e.g. 755.*: correct the mode. *Permission denied* on the server: the
SSH user may not change that file; log in as a user who may, or use root (see below for local files).

## Edit a text file

1. Select one text file, on either side.
2. Click **Edit** (or press `F4`, or right-click > **Edit**).
   *You should see:* an editor window with line numbers and highlighting for the file type.
3. Change the text.
4. Press `Ctrl+S` or click **Save (Ctrl+S)**.
   *You should see:* *Saved ...*. The file itself is written, so it keeps its owner and permissions.
5. Press `Esc` or click **Close** to close the editor. With unsaved changes it asks *Close ... without saving?*.

The editor opens UTF-8 text files up to 5 MB.

*If it fails:* *... is too big to edit here (limit 5 MB).*, *... looks like a binary file.* or *... is not UTF-8
text...*: the dialog **Cannot edit here** offers **Download** for a server file; open it with another program.

## Work as root on this machine

Some local files (in `/etc`, `/var`, other users' homes) need root.

1. Click **root: off** above the local panel.
2. Type your sudo password when asked. Neximus keeps it in memory only.
   *You should see:* the button turns on, and its tooltip says *Working as root on this machine (through sudo)*.
3. Browse, edit, rename, chmod and delete as usual.
4. Click the button again to go back to your own user.

As root, nothing goes to the Trash: deleting is for good. Transfers as root also need the sudo password.

*If it fails:* *sudo* must be installed and your user must be allowed to use it:
[Install sudo](action:help.open:dep:sudo). The sudo settings are in **Settings**.

## Keys

| Keys | Action |
|---|---|
| `Backspace` | Up one folder |
| Double-click | Open a folder, or transfer a file to the other side |
| `F2` | Rename |
| `F4` | Edit |
| `F5` | Refresh |
| `Delete` | Delete |
| `Ctrl+A` | Select all |
| `Ctrl+S` | Save (in the editor) |
| `Esc` | Close the editor |

## See also

- [SSH and SSH Keys](action:help.open:tutorial:ssh)
- [Containers: files inside a container](action:help.open:tutorial:containers)
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
