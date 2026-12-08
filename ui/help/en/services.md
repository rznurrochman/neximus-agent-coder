# Services, Cron Jobs and Monitor

Manage systemd services and timers, cron jobs and a live, btop-like view of this machine or a Linux server over SSH.

## Where they work

These three menus work on **This machine** (the computer Neximus runs on, no SSH) or on any saved **SSH** server that
runs Linux. They share one connection per server: connect once in Services and Cron Jobs uses it too.

- Add your server first in the SSH menu: [SSH tutorial](action:help.open:tutorial:ssh).
- Services needs systemd on the server. Cron Jobs needs the `crontab` command. Writing files needs `base64` (coreutils).
- Nothing is installed on the server: Neximus runs short shell commands over SSH.

## Connect to a machine

1. Open **Services** (or **Cron Jobs**) in the rail.
2. In the bar at the top, pick **This machine** or a saved server in the list.
   *You should see:* *not connected* and a panel that says where it connects.
3. Click **Connect**.
   *You should see:* the first time, *Trust this server?* with the server's fingerprint. Check it and confirm.
   Then the dot turns green and the bar shows the user and host.
   *If it fails:*
   - *No SSH servers yet*: add the server with **+ Add server** in the SSH menu. **Open the SSH menu** takes you there.
   - *Host key changed*: the server's key is not the one Neximus saw before. Only continue if you know why (for example the server was reinstalled).
   - *Login failed ... wrong password or key not accepted*: fix the login of the server in the SSH menu.
4. Click **Disconnect** when you are done. The sudo password typed for this server is forgotten then.

## sudo: changes that need root

Reading needs no root. Changes (start, stop, edit a unit, root's crontab, another user's jobs) run through `sudo` when
your user is not root.

- **On a server:** Neximus uses the server's saved SSH password for sudo. If there is none, or sudo does not accept it,
  a dialog asks for the sudo password. It is kept in memory until you disconnect, and never saved.
- **On This machine:** Neximus asks for your own sudo password once. It is kept in memory only, until you quit Neximus
  or click **Forget it** in **Settings > sudo**.
- The **sudo** button in the bar types the password in advance.

*If it fails:* *sudo did not accept the password of ...* means the password was wrong. Type it again.

## Services (systemd)

[Open Services](action:nav.services)

### Find a service

1. Connect (see above).
   *You should see:* a table with **Service**, **State**, **Sub**, **At boot** and **Description**.
2. Use the filter buttons: **All**, **Running**, **Failed**, **At boot**, **Yours** (unit files in `/etc/systemd/system`).
3. Type in *Search name or description...* to narrow the list.
4. The list next to the search switches between **System services**, **User services (--user)**, **System timers** and
   **User timers (--user)**.

*If it fails:* *No user services. The user systemd manager may not be running for this SSH session* means the SSH user
has no systemd user manager. It needs a login session or `loginctl enable-linger <user>` on the server.

### Start, stop and look at the logs

1. Click a service in the table.
2. Use the buttons under the table: **Start**, **Stop**, **Restart**, **Enable** / **Disable** (start at boot) and **Unmask**.
   *You should see:* the new state in the table.
   *If it fails:* *... failed. Open "Status & logs" to see why.*
3. Click **Status & logs** (or double-click the row) to see `systemctl status` and the last lines of its journal.

Stopping or disabling core services (for example `ssh`) asks first, so you do not lock yourself out.

### Add your own service

1. Click **+ New service**.
   *You should see:* the dialog *New service*, with **Form** and **Unit file**.
2. Fill in the form:
   - **Name**, **Description**.
   - **Command (ExecStart, with the full path of the program)**, for example `/usr/bin/node /srv/app/server.js`.
   - **Working directory (optional)**, **Run as user (empty: root)**.
   - **Environment (one KEY=value per line)**.
   - **Type** (simple, exec, forking, oneshot, notify), **Restart** (no, on-failure, always, on-abnormal), **Restart after (seconds)**.
   - **Start after (After=)** and **Started by (WantedBy=)**.
3. Tick **Start at boot (systemctl enable)** and **Start it now** if you want.
4. Click **Save**.
   *You should see:* the service in the table (filter **Yours**). The unit is saved in `/etc/systemd/system`
   (a user service in `~/.config/systemd/user`).
   *If it fails:* *Saved, but it did not start* means the file is saved but the program failed. Open **Status & logs**.

Click **Unit file** to write the unit as text instead.

### Edit or delete

- **Edit** opens the unit in the form when the form covers all of it, otherwise as text. Editing a unit that came
  with a package saves a full copy in `/etc/systemd/system`, which takes over from it.
- **Delete** asks *Sure?* first. It stops and disables your own service, then removes its unit file. For a copy of a
  package's unit, it removes the copy and the package's own unit is used again.

## Cron Jobs

[Open Cron Jobs](action:nav.cron)

### See the jobs

1. Connect (the same bar as Services).
2. Pick whose jobs to show in the list: *Crontab of yourname (you)*, of root, of another user, or
   **System (/etc/crontab, /etc/cron.d)**.
   *You should see:* one card per job with its schedule in words, its next run and its user. A line notes that times
   are the server's clock.
3. Type in *Search name, command, schedule...* to narrow the list.

*If it fails:* *This server has no crontab command* means cron is not installed. Install it on the server, for example
`sudo apt install cron` (Debian/Ubuntu) or `sudo dnf install cronie` (Fedora/RHEL).

### Add a job

1. Click **+ New job**.
2. Optional: type a **Name**. It is saved as a comment line above the job.
3. Set the schedule: click a preset (**Every minute**, **Every 5 min**, **Hourly**, **Daily 02:00**, **Weekdays 08:00**,
   **Monthly**, **At boot**, ...), or type the five fields **Minute**, **Hour**, **Day**, **Month**, **Weekday**
   (or `@reboot`, `@daily`, ...).
   *You should see:* the schedule in words and the next runs under the fields.
4. For a system job, pick the user in **Run as user**.
5. Type the **Command**. Use full paths: cron runs with a short `PATH` and without your shell profile. Write a literal `%` as `\%`.
6. Click **Save**.
   *You should see:* *Job added*. New system jobs go into `/etc/cron.d/neximus`.

### Other actions

- **Edit** changes a job. **Disable** comments it out (it stays in the file); **Enable** turns it back on.
- **Delete** asks once more, then removes the job and its name line. Other lines stay as they were.
- **Run now** runs the command once as the job's user, from its home folder, and shows its output and exit code.
  It stops after 5 minutes. cron's own environment is not copied, so the result can differ from a scheduled run.
- **Cron log** shows what cron logged lately (the journal, `/var/log/cron` or syslog).

If the file changed on the server in the meantime, a change is refused: click **↻** and try again.

## Monitor

[Open Monitor](action:nav.monitor)

The **Monitor** menu shows this machine and every saved SSH server. A short read-only script reads `/proc`, `/sys`, `df`
and `ps`; nothing is installed on the server.

### The overview

1. Open **Monitor**.
   *You should see:* one card per machine with CPU, memory, the fullest disk, GPU, network, load, temperature and a CPU line.
2. Click a machine's name to open its detail.
   *If it fails:* *The host key of this server is not trusted yet.* Click **Check the host key and connect**.

### The detail

- **Live** shows the last few minutes, read every 1.5 s. **1h**, **6h**, **24h** and **7d** show the history (only for
  machines with monitoring on).
- Sections: **CPU** (every core), **Memory** (memory and swap), **Network**, **Disks**, **GPU** (NVIDIA, with
  `nvidia-smi`), **Docker containers** (when Docker is there) and **Processes**.
- **Processes:** filter by name, command, user or pid; **Tree** shows them as a tree. Double-click a process to send it
  a signal (**Terminate (TERM)**, **Kill (KILL)**, **Hang up (HUP)**, **Pause (STOP)** / **Continue (CONT)**) or
  **Renice** it (-20 = highest priority, 19 = lowest). Another user's process needs sudo.
- **← All** goes back to the overview.

### Monitoring and alerts

1. On a machine's card, switch **Monitoring** on.
   *You should see:* the machine is read every 10 s, also while the menu is closed. History is kept in `monitor.db`
   (every sample for an hour, then 1-minute averages).
2. Click **Alerts...**.
   *You should see:* the dialog *Monitor alerts*, with four rules to begin with: CPU and memory above 90 % for 5 minutes,
   a disk above 90 %, and unreachable for 2 minutes.
3. Click **+ Add rule** to add one: CPU, Memory, Swap, Disk (fullest mount), Load (1 min), CPU temperature, GPU or
   Unreachable, a limit and minutes, for every monitored machine or one.
4. Set **Keep history for (days, 1 to 90)** and tick **Desktop notifications** if you want one when an alert fires or clears.
5. Click **Save**.
   *You should see:* *Alert rules saved*. Fired alerts are listed under **Recent alerts**; **Clear** empties that list.

## Related

- [SSH](action:help.open:tutorial:ssh): add a server.
- [Firewall, Proxy and Sites](action:help.open:tutorial:network): the other server menus.
- [Troubleshooting](action:help.open:tutorial:troubleshooting): sudo prompts.
