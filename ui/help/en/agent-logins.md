# Log in to the agent CLIs

Install Claude Code, Codex CLI, Gemini CLI, OpenCode or agy from Settings, then log in to each one once.

## 1. Install the CLIs

1. Open **Settings** and scroll to **Agent CLIs**. [Open Settings](action:nav.settings)
2. Each CLI has a row with its command and its state: its version when it is installed (hover for its path),
   `not installed` when it is not.
3. Click **Install** (or **Update**) on a row.

| CLI | What the installer runs |
|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` |
| Codex CLI | `npm install -g @openai/codex@latest` |
| Gemini CLI | `npm install -g @google/gemini-cli@latest` |
| OpenCode | `curl -fsSL https://opencode.ai/install \| bash` |
| agy (Antigravity CLI) | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` |

*You should see:* a terminal under the list with the installer's output (it may ask you something there), the row
saying `installing...`, then the version once it is done.

*If it fails:*

- `npm was not found: install Node.js 20+ first`: Codex CLI and Gemini CLI need Node.js and npm.
  [Install Node.js](action:help.open:dep:node).
- `npm's global folder (...) is not writable: installing into ~/.local instead.` is not an error: the CLI goes to
  `~/.local/bin`, no sudo needed. Make sure `~/.local/bin` is on your `PATH` (see
  [Install the AppImage](action:help.open:tutorial:install-appimage)).
- `installer failed (exit N)`: click **Log** to read the output again. `curl` must be installed:
  [curl](action:help.open:dep:curl).
- The row still says `not installed` after a good install: click **Check again**. Neximus looks the CLI up as a login
  shell does, so open a new terminal and check that `command -v claude` (or `codex`, ...) finds it.

The dependency checker shows each CLI as well: [Claude Code](action:help.open:dep:claude),
[Codex CLI](action:help.open:dep:codex), [Gemini CLI](action:help.open:dep:gemini),
[OpenCode](action:help.open:dep:opencode), [agy](action:help.open:dep:agy).

## 2. Two ways to log in

- **In the Accounts menu (easiest).** Each CLI has a **Default** account: its normal login. **Log in** runs the CLI's
  own login in a terminal there. The links it prints become **Open login link** buttons (with **Copy**), and a code
  from the browser can be pasted in **Paste the code from the browser here** and sent with **Send**.
  [Open Accounts](action:nav.accounts)
- **In the agent's terminal.** Start an agent with that CLI and follow what the CLI asks on its first run.

Both log in the same way: the Default account is the CLI's normal login, used by every terminal on this machine.

### Log in from the Accounts menu

1. Open **Accounts**.
2. Find the section of the CLI (Claude Code, Codex CLI, Gemini CLI, agy (Antigravity CLI), OpenCode).
3. On its **Default** account, click **Log in**. For Codex CLI, pick the method first: **Browser (this machine)** or
   **Device code (any browser)**.
4. Follow the terminal. Click **Open login link** when a link appears, sign in in the browser, and paste the code back
   if the CLI asks for one.

*You should see:* `● Signed in` (with the account's e-mail or plan when the CLI keeps it) on the account.

*If it fails:* `○ Not signed in` means the login did not finish: click **Log in** again. `? Sign-in not known` means
the CLI keeps no readable sign of its login: start an agent with it to check.

## 3. Each CLI

### Claude Code

- Accounts menu: **Log in** runs `claude auth login`.
- In a terminal: on the first run, `claude` asks you to pick a theme and a login method (your Claude subscription,
  or an Anthropic Console account billed by API usage), then opens the browser. Later, type `/login` inside Claude
  Code to log in again or switch.
- An API key in the variable `ANTHROPIC_API_KEY` is used too.

Docs: https://docs.claude.com/en/docs/claude-code/setup

### Codex CLI

- Accounts menu: **Log in** runs `codex login` (**Browser (this machine)**) or `codex login --device-auth`
  (**Device code (any browser)**, for a machine without a browser).
- In a terminal: run `codex login`, or just `codex`, and choose **Sign in with ChatGPT** (your ChatGPT plan) or an
  OpenAI API key.
- With an API key: `printenv OPENAI_API_KEY | codex login --with-api-key`.
- **Log out** runs `codex logout`.

Docs: https://github.com/openai/codex

### Gemini CLI

- Accounts menu: **Log in** starts `gemini`. The terminal says: Choose "Login with Google", finish in the browser,
  then type `/quit`.
- In a terminal: on the first run `gemini` asks how to authenticate: **Login with Google**, a Gemini API key, or
  Vertex AI. Inside it, `/auth` changes the method.
- With an API key: set `GEMINI_API_KEY` (from Google AI Studio) in your environment, for example in `~/.profile`:

  ```bash
  export GEMINI_API_KEY="your-key"
  ```

- To log out: type `/logout`, then `/quit`.

Docs: https://github.com/google-gemini/gemini-cli

### OpenCode

- Accounts menu: **Log in** runs `opencode auth login`.
- In a terminal: `opencode auth login` asks for a provider (Anthropic, OpenAI, OpenRouter...) and its login or API key.
  Run it again to add another provider.
- **Log out** runs `opencode auth logout`.

Docs: https://opencode.ai/docs

### agy (Antigravity CLI)

- Accounts menu: **Log in** starts `agy`. The terminal says: Choose "Google OAuth", open the link, paste the code back
  here, then quit agy (`Ctrl+C`).
- In a terminal: run `agy` and follow the same steps.
- To log out: type `/logout`, then quit agy (`Ctrl+C`).
- agy keeps no readable usage log, so Neximus shows no token usage for it.

Docs: https://antigravity.google

## API keys for one project only

Variables in the **.env** tab of the **Tools** menu (its encrypted vault) are given to agents started in that
project's folder. See [Tools](action:help.open:tutorial:tools).

## Next

- [Your first agent](action:help.open:tutorial:first-agent)
- [Several accounts per CLI](action:help.open:tutorial:accounts)
