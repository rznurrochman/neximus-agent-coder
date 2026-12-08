# Tools

For one project: the ports that listen on this machine, the project's tasks (test, build) in a terminal, an HTTP client and the .env files with an encrypted vault.

## What the Tools menu is

The **Tools** menu works on one project folder at a time. Pick it in the **Project** list at the top: the folder of
any agent, or **Choose a folder…** for another one. The menu has four tabs:

| Tab | What it does |
|---|---|
| **Ports** | The ports that listen on this machine, the program behind each one, open / copy its URL, stop it |
| **Tasks** | The scripts the project defines (npm, cargo, make...), run in a terminal, with the recent runs |
| **HTTP** | Send HTTP requests, save them per project, fill in `{{NAME}}` from `.env` and the vault |
| **.env** | Read and edit the `.env` files of the project; keep secrets in an encrypted vault |

The folder button next to the list opens the project in the file manager. The **↻** button reads everything again.

[Open Tools](action:nav.tools)

## Ports

1. Pick the project at the top.
2. Open the **Ports** tab.
   *You should see:* one card per listening port: `:3000`, the protocol (`tcp`), the address, the program, its pid and
   user, its command line and its folder. Ports of this project carry **● this project**.
3. Narrow the list:
   - *Filter: port, program, folder…* filters by text.
   - **Only this project** shows only ports whose program runs in the project folder.
   - **UDP** adds UDP sockets.

The buttons of a card:

- **Open** opens `http://localhost:<port>` in the browser (TCP only). **URL** copies it.
- **Process** shows the full command line and the process tree. **Copy command line** copies it.
- **Stop** sends SIGTERM to the program. If it is still running a moment later, Neximus asks whether to send SIGKILL.

*If it fails:* a card that says *process hidden* belongs to another user. Linux does not show you who holds that port,
so it cannot be stopped from here. Neximus itself cannot be stopped from this tab.

## Tasks

Neximus finds the tasks a project defines in `package.json`, `Cargo.toml`, `Makefile`, `justfile`, `composer.json`,
`deno.json`, `pyproject.toml` / pytest, `go.mod`, Gradle, Maven and `compose.yaml`.

1. Open the **Tasks** tab.
   *You should see:* a card per source (for example *package.json*) with a button per task.
2. Click a task, for example **test**.
   *You should see:* the task running in the terminal below, in your login shell, in the project folder. The first line
   shows the command and the folder.
3. Watch the result. **Stop** ends the task (and what it started), **Run again** repeats it, and the copy button
   copies the output.
4. **Recent runs** lists earlier runs with a mark for passed or failed. **Show** shows the output again (the last 12
   are kept in memory), the **↻** button runs it again, and **Clear** forgets the runs of this project.

To run anything else, click **Run a command…** and type a command line.

*If it fails:* *No tasks found here* means none of the files above is in the folder. Use **Run a command…** instead.
A task that cannot find a program (`npm: command not found`) needs that program in the `PATH` of your login shell
(see [Troubleshooting](action:help.open:tutorial:troubleshooting)).

The values of the project's vault (below) are given to every task as environment variables.

## HTTP

1. Open the **HTTP** tab.
2. Pick the method (**GET**, **POST**, **PUT**, **PATCH**, **DELETE**, **HEAD**, **OPTIONS**).
3. Type the URL, for example `http://localhost:3000/api/users`.
4. Optional: write a **Body** (JSON, form or text) and **Headers**, one per line:

```text
Content-Type: application/json
Authorization: Bearer {{TOKEN}}
```

5. Click **Send**.
   *You should see:* the status (green for 2xx, red for 4xx / 5xx), the time and size, the **Response** (JSON is
   formatted) and its **Headers**.
   *If it fails:* *Error* with a message means no answer came: check that the server runs (the **Ports** tab) and the URL.

Options:

- **Follow redirects** (on by default) follows 3xx answers.
- **Accept any certificate** sends to HTTPS servers with a self-signed certificate.
- `{{NAME}}` in the URL, headers or body is replaced with the value of `NAME` from `.env`, `.env.local` or the vault.
  The line next to the options says how many values were found.

Save a request: type a name in *Name to save it under* and click **Save**. Saved requests are kept per project and
listed in the list at the top left. **New** starts an empty request, the bin button deletes the saved one, and
**Copy as curl** copies a `curl` command with the `.env` values filled in. **Copy body** copies the response.

## .env and the encrypted vault

### The .env files

1. Open the **.env** tab.
   *You should see:* the `.env` file of the project (pick another `.env.*` file in the list) with one row per key.
   Values are hidden.
2. Use the buttons of a row: the eye shows or hides the value, copy copies it, the pencil edits it, the lock copies it
   into the vault, the bin deletes the key.
3. **Add key** adds a key to the file shown (comments and order stay). A key is letters, digits, `_` `.` or `-`, not
   starting with a digit.
4. **Show all** shows every value. **New file…** creates `.env`, `.env.local` or another `.env.*` file. The last button
   opens the file in the default app.

*If it fails:* a red line *.env is not in .gitignore: its values could be committed and pushed* means git would commit
the file. Click **Add to .gitignore**.

### The encrypted vault

The vault keeps secrets for a folder inside Neximus, encrypted with the key in `~/.config/neximus/secret.key`. They are
never written into the project.

1. Under **Encrypted vault**, click **Add secret**.
2. Type the key (for example `OPENAI_API_KEY`) and the value.
3. Click **Save**.
   *You should see:* the key with a lock in the vault list.

Where the vault values are used:

- every task of the **Tasks** tab gets them as environment variables;
- the **HTTP** tab fills `{{NAME}}` with them;
- an agent whose folder is this project gets them in its environment when it starts.

> The vault, the saved HTTP requests and the task runs are not part of a `.nxbackup` file
> ([Backup and restore](action:help.open:tutorial:backup)). Keep a copy of your secrets somewhere safe. On another
> machine the vault can only be opened with the same `secret.key`.
