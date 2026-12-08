# Several accounts per CLI

The Accounts menu keeps more than one login for each agent CLI and moves an agent to the next account when it hits its usage limit.

## How it works

- Every CLI (Claude Code, Codex CLI, Gemini CLI, agy, OpenCode) has a **Default** account: its normal login and
  folder (`~/.claude`, `~/.codex`, ...).
- Each other account gets a profile folder in `~/.local/share/neximus/accounts/<cli>/`. In that folder everything
  except the login is a link to the CLI's normal folder, so chats, memory, settings, skills and plugins are shared:
  only the login differs. `--continue` goes on with the same chat whichever account runs it.
- The CLI is pointed at the profile with a variable: `CLAUDE_CONFIG_DIR` (Claude Code), `CODEX_HOME` (Codex CLI),
  `GEMINI_CLI_HOME` (Gemini CLI), `XDG_DATA_HOME` (OpenCode) or its own `HOME` (agy).
- The **rotation** is the order of the accounts of a CLI. When an agent's CLI says the usage limit is reached, Neximus
  marks that account limited and starts the agent again with the next account of the rotation that is signed in and
  not limited. The chat resumes.

[Open Accounts](action:nav.accounts)

## 1. Add an account

1. Open **Accounts**.
2. Click **+ Add account** at the top right and pick the CLI, or click **+ Add account** in that CLI's section.

*You should see:* `Added Account 2: log in to it next` and a new account card.

3. Click **Rename** to give it a clear name, for example `Work` or `Personal`.

## 2. Log in to it

1. On the account, click **Log in**. For Codex CLI, choose **Browser (this machine)** or
   **Device code (any browser)** in the list beside it first.
2. A terminal opens at the top of the menu with the CLI's own login. When it prints a link, click
   **Open login link** (or **Copy** it into a browser of another machine).
3. Sign in **with the other account** in the browser. If you are already signed in there with your usual account,
   use a private window or sign out first.
4. If the CLI asks for a code, paste it into **Paste the code from the browser here** and click **Send**.
5. When the login is done, click **Close** (or **Stop** to end the terminal).

*You should see:* `● Signed in` on the account, with the e-mail or plan when the CLI keeps it.

*If it fails:* `○ Not signed in`: click **Log in** again. **Log in again** on a signed-in account replaces its login.
The **↻** button at the top right reads every login again.

Per-CLI details: [Log in to the agent CLIs](action:help.open:tutorial:agent-logins).

## 3. The account card

| Part | What it does |
|---|---|
| Place in the rotation (1, 2, ...) | The order in which accounts are tried. **↑** and **↓** move it. |
| `default` | The CLI's normal login. It cannot be deleted. |
| `in use` | An agent runs with it now. |
| `Limited until ...` | It hit its usage limit. **Clear** makes it usable again now. |
| Usage | Tokens used with this account in the last 5 hours, today and 7 days; for Claude Code also its plan limits (5-hour, weekly) as bars, `as of` the last time Claude Code updated them. |
| **Agents:** | The agents that run (green) or will start (grey) with this account. |
| **In rotation** | Off: an agent never switches to this account by itself. |
| **Copy command** | Copies the command line that runs the CLI with this account in any terminal. |
| **Log out** | Runs the CLI's own logout for this account. |
| **Delete** | Click twice (**Sure? Delete**). Removes the account and its profile folder. Not possible while an agent runs with it. |

## 4. At the usage limit

1. An agent works with an account and the CLI prints its limit message, for example `You've hit your limit · resets 3pm`
   (Claude Code), `You've hit your usage limit ... try again in ...` (Codex CLI) or a quota error (Gemini CLI, agy,
   OpenCode).
2. Neximus waits until the CLI has gone quiet, then marks the account `Limited until` the time in that message (an
   hour when there is none).
3. It stops the agent and starts it again with the next account in the rotation that is **In rotation**, signed in
   and not limited. The terminal says `[neximus] switching to the account ...`.
4. Once the CLI is ready, Neximus types the text of **After an automatic switch, type this into the CLI** (default
   `continue`) and presses Enter, so the agent goes on with its task.

*You should see:* a message such as `My app: Work hit its usage limit (until ...); going on with Personal.`

*If it fails:* `... and no other account of Claude Code is free.`: every other account is limited, signed out or out of
the rotation. The agent stays as it is; add or log in to another account, or wait for the reset.

To change the text typed after a switch, edit the box at the top of the menu and click **Save**. Empty: nothing is
typed.

## Which account an agent uses

- A new agent uses the CLI's **Default** account.
- After an automatic switch the agent keeps the new account for its next starts.
- An agent with **Run as** set (another user or root) uses that user's own login, and a **Custom command** agent uses
  no account.
- Agents brought over from the Electron app keep the account they had there.

> The native **Edit agent** dialog has no account field yet. To start an agent with another account by hand, use
> **Copy command** on the account and run it in a terminal tab of the agent.

## Notes

- Accounts work for agents of the Workspace. A Konsole tab or your own terminal uses the CLI's Default login unless
  you run the command from **Copy command**.
- Usage is read from the logs the CLIs keep on this machine (`~/.claude/projects`, `~/.codex/sessions`,
  `~/.gemini/tmp`, OpenCode's database). Nothing is sent anywhere. agy keeps no readable log, so it shows none.
