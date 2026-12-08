# Agents keep running

The agents' CLIs run in a small background process, the terminal daemon, so they go on working when you close or quit Neximus.

## How it works

1. When Neximus starts, it connects to the terminal daemon, a second copy of itself started as
   `neximus --pty-daemon` (from an AppImage: `neximus.AppImage --pty-daemon`). If no daemon runs yet, Neximus starts it.
2. Every agent CLI you start, and every extra terminal tab of an agent, runs inside the daemon.
3. You close the window, or quit Neximus: the daemon keeps running, and so do the CLIs. An agent can finish a long
   task while Neximus is closed.
4. You open Neximus again: it reconnects, gets each terminal's recent output (the last 512 KB) and draws each
   terminal as it was. The agents' cards show their real state.
5. When no program runs in the daemon and no Neximus is connected for about two minutes, the daemon leaves by itself.

The daemon belongs to your user: it listens on a socket only you can open (`$XDG_RUNTIME_DIR/neximus-pty.sock`).

What does **not** run in the daemon: Konsole tabs, SSH sessions, the login terminals of the Accounts menu and the
installers of **Settings > Agent CLIs**. They end when Neximus quits.

## See what runs

```bash
pgrep -af pty-daemon
```

*You should see:* one line with `--pty-daemon` while the daemon runs, nothing otherwise.

## Stop the agents

The normal way, one agent at a time:

1. Click ■ on the agent's card, or **Stop** in its window (or `Ctrl+K` > `Stop <name>`).
2. Close the extra terminal tabs of the agents with **✕** (each one keeps a shell running in the daemon).

Once nothing runs there and Neximus is closed, the daemon leaves after about two minutes.

> **Settings > Quit Neximus** asks "Stop every agent, Konsole tab and SSH session, and quit?". With the daemon on
> (the default), the agents' CLIs and their terminal tabs keep running in it after that. Konsole tabs and SSH
> sessions do stop. Stop the agents first when you want them to end.

## Stop the daemon (last resort)

This ends **every** agent CLI and agent terminal tab at once, as if you closed their terminals. Work that was not
saved by the CLI is lost; the chats the CLIs saved themselves can be resumed later.

1. Quit Neximus.
2. Stop the daemon:

   ```bash
   pkill -f 'neximus.*--pty-daemon'
   ```

3. Check that it is gone:

   ```bash
   pgrep -af pty-daemon
   ```

   *You should see:* no output.

   *If it fails:* when a line is still there, `pkill -KILL -f 'neximus.*--pty-daemon'` stops it at once. A program
   that ignores the hang-up signal can outlive the daemon: look for it with `pgrep -af claude` (or the name of the
   CLI) and end it with `kill <pid>`.

## Turn it off

The setting is `keepAgentsRunning` (on by default). The native app has no switch for it in **Settings** yet. With it
off, the CLIs run inside Neximus itself and stop when Neximus quits.

1. Stop your agents and quit Neximus.
2. Stop the daemon (see above).
3. Back up the database first (**Settings > Backup & restore**, or copy `~/.local/share/neximus/neximus.db`).
4. Set the value with `sqlite3` (package `sqlite` on Arch and Fedora, `sqlite3` on Debian, Ubuntu and openSUSE):

   ```bash
   sqlite3 ~/.local/share/neximus/neximus.db "INSERT INTO settings (key, value) VALUES ('keepAgentsRunning', 'false') ON CONFLICT (key) DO UPDATE SET value = excluded.value;"
   ```

5. Start Neximus.

*You should see:* `pgrep -af pty-daemon` prints nothing, also while agents run.

To turn it on again, run the same command with `'true'` instead of `'false'`, or delete the line:

```bash
sqlite3 ~/.local/share/neximus/neximus.db "DELETE FROM settings WHERE key = 'keepAgentsRunning';"
```

## Closing, quitting and the tray

- **Close the window** (✕ of the window): with a tray icon, Neximus hides there and says
  `Neximus keeps running in the tray`. Everything keeps running. See [Tray icon](action:help.open:tutorial:tray).
- **Quit Neximus** (tray menu or **Settings**): the app ends; the agents in the daemon keep running.
- **Shut down or restart the computer**: the daemon and its programs end. After a **log out** it may keep running,
  depending on the system's settings: stop the agents first when you want them to end.

## If something goes wrong

- **An agent shows `exited` with `[neximus] ...` in red.** The daemon could not start the program; the text says why.
- **Agents stop when Neximus quits although the setting is on.** The daemon could not start. When you run the
  AppImage with `--appimage-extract-and-run`, the daemon is started from the AppImage file too, which needs FUSE:
  install FUSE 2 (see [Install the AppImage](action:help.open:tutorial:install-appimage)).
- **After an update** the old daemon keeps running the old version until it leaves. Stop the agents and let it leave
  (or stop it) to use the new one.
