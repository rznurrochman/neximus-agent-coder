# Quality

For one project: outdated dependencies and their advisories, a secret scanner with a pre-commit hook, the GitHub Actions runs, and the linters and tests in one place.

## What the Quality menu is

The **Quality** menu works on one project folder at a time. Pick it in the **Project** list at the top: the folder of
any agent, or **Choose a folder…** for another one (Neximus remembers the last one). The menu has four tabs:

| Tab | What it does |
|---|---|
| **Dependencies** | What is outdated (current, wanted, latest, major / minor / patch) and the security advisories, with update buttons |
| **Secrets** | Looks for keys, tokens and passwords in the files and the git history; installs a pre-commit hook |
| **CI** | The GitHub Actions runs of the repository: jobs, steps, logs, rerun, cancel, run a workflow by hand |
| **Lint & test** | Runs the linters, type checkers and tests of the project; the problems per file, the raw output |

Updates, `act` and `gh auth login` run in the **terminal** at the bottom of the menu, so you see every line they print.
The **>_** button next to the project shows it again; **Hide** folds it away.

[Open Quality](action:nav.quality)

## Dependencies

1. Pick the project at the top and open the **Dependencies** tab.
2. Press **Check**.
   *You should see:* "Checking Cargo…" (or npm, Python...), then one row per package that is outdated or has an
   advisory: the ecosystem, the package, **Current** (installed), **Wanted** (the newest version your manifest
   allows), **Latest**, the kind of update and the advisories (for example `2 high`).
3. Click a row: below the table you see its update command and each advisory with its severity, its id, what fixes
   it and a button to open it on the web.
4. Update:
   - **Update** on a row takes the version the manifest allows (`cargo update -p`, `npm install pkg@wanted`,
     `composer update pkg`, `go get pkg@version`, `pip install --upgrade`).
   - **To latest** takes a major version: it changes the manifest (`cargo add pkg@x`, `npm install pkg@latest`...)
     and asks first, because it may break the build.
   - **Update all compatible** runs every update the manifests allow (`cargo update`, `npm update`, `composer update`,
     `go get -u ./...`).
   - **Audit fix** (npm / pnpm) applies the fixes of the advisories.
   *You should see:* the command running in the terminal; when it ends the check runs again.

What Neximus asks, per ecosystem:

| Project file | Outdated | Advisories |
|---|---|---|
| `Cargo.toml` | `cargo outdated` when installed, else `Cargo.lock` compared with the crates.io index | `cargo audit` (severity from its CVSS score) |
| `package.json` | `npm` / `pnpm` / `yarn outdated` | `npm` / `pnpm` / `yarn audit` |
| `pyproject.toml`, `requirements*.txt` | `pip list --outdated` in the project's `.venv` / `venv` (without one: only the packages the project declares) | `pip-audit` |
| `composer.json` | `composer outdated` | `composer audit` |
| `go.mod` | `go list -m -u all` | `govulncheck` |

The list shows **Outdated and vulnerable** packages; the dropdown narrows it to **Vulnerable only**, **Major
updates**, **Compatible updates** or **Direct dependencies**.

> A tool that is missing (cargo-audit, pip-audit, govulncheck…) shows a card with its install command and a **How to
> install** button that opens it in Help's dependency checker. The other ecosystems are still checked.

## Secrets

1. Open the **Secrets** tab and press **Scan**.
   *You should see:* "Scanning the files… 200 read", then the findings grouped per file: the line, what it looks like
   (AWS key, GitHub token, private key, password assignment…) and the value **masked** (`AKIA**********MB`): the
   whole value is never shown.
2. Tick **Whole git history** to scan every commit of every branch too: a secret removed later is still in the
   history (the commit is shown on the row).
3. Tick **Also gitleaks / trufflehog** to run them too when they are installed (trufflehog marks a key that still
   works as **verified**).
4. On each finding:
   - **Open** opens the file at that line in the agent window (as the Code menu does).
   - **Ignore** adds it to `.neximus-secrets-ignore` at the root of the project (after asking): the scanner and the
     hook skip it from then on. Commit that file so your team shares it.
   - The copy button copies the place, the rule and the masked value.

What the built-in scanner looks for: AWS access keys and secret keys, GitHub and GitLab tokens, Slack tokens and
webhooks, Stripe keys, Google API keys and OAuth secrets, OpenAI and Anthropic API keys, npm and Hugging Face tokens,
SendGrid keys, private keys (`-----BEGIN … PRIVATE KEY-----`), JSON Web Tokens, passwords in connection URLs and
`password = "…"` / `api_key: …` assignments whose value looks random (an entropy check; `changeme`, `${VAR}`,
`process.env.X` and the like are left out). Files hidden by `.gitignore`, binary files and files over 2 MB are skipped.

**Not a secret?** Besides **Ignore**, you can write `neximus:allow` in a comment on the line, or add a path glob
(`tests/fixtures/**`) to `.neximus-secrets-ignore`. **Allowlist** opens that file.

## The pre-commit hook

The hook scans what you are about to commit and stops the commit when it finds a secret.

1. In the **Secrets** tab, press **Install** in the *Pre-commit hook* card.
   *You should see:* "installed: a commit with a secret is stopped".
2. Commit as usual. When the staged changes hold a secret, git prints:

   ```
   neximus: 1 possible secret in the staged changes:
     config.py:12  AWS access key ID  AKIA**************MB  fp:3f2a…
   The commit was stopped. …
   ```

   Remove the secret (use an environment variable or a secret store), or, if it is not one, add its `fp:` line to
   `.neximus-secrets-ignore`. `git commit --no-verify` skips the hook once.

- The hook runs `neximus --scan-secrets --staged <repo>`. It finds Neximus where it was when you installed the hook,
  then in `$APPIMAGE`, `~/.local/bin/neximus` and your PATH. If none is there it prints a note and lets the commit
  through.
- A hook that was already there (husky, pre-commit, your own script) is **not overwritten**: Neximus asks, keeps it as
  `pre-commit.neximus-chained` and runs it after the scan. **Remove** puts it back.
- `core.hooksPath` is followed.

You can also scan from a terminal: `neximus --scan-secrets <folder>` (the files), `--history` (every commit) or
`--staged`. It exits with 1 when it finds something.

## CI (GitHub Actions)

The CI tab reads the repository's GitHub Actions through the **GitHub CLI** (`gh`).

1. Open the **CI** tab.
   - gh not installed: a card says so, with **How to install**.
   - gh not logged in: press **gh auth login**; the login runs in the terminal below.
2. *You should see:* the recent runs (state, number, title, workflow, branch, event, duration). The dropdown shows one
   workflow; the branch box filters by branch (Enter).
3. Click a run: its jobs and steps on the right, and its log below them, **the failed steps first**. **Full log**
   adds the log of every step.
4. Act on the run: **Rerun**, **Rerun failed jobs**, **Cancel** (asks first), **↗** opens it on GitHub.
5. **Run workflow…** starts a workflow that has a `workflow_dispatch` trigger: pick the branch and fill its inputs
   (text, choices, check boxes, as the workflow file declares them).

While a run is queued or in progress, the list and the run follow it every few seconds.

**Run locally (act)…** runs a workflow on this machine with [act](https://github.com/nektos/act) in the terminal:
pick the workflow file, the event and optionally one job. act needs Docker; the first run downloads a runner image.

## Lint & test

1. Open the **Lint & test** tab.
   *You should see:* a check box per tool that applies to the project, for example `cargo clippy`, `cargo test` for a
   Rust project. A tool that is not installed is greyed out, with how to install it.
2. Untick what you do not want and press **Run**. The tools run one after the other (**Stop** ends the one running).
3. *You should see:* a chip per tool (passed / failed, its summary and time) and, in **Problems**, the problems grouped
   per file with their counts: the line, the message, the rule and the tool. Click one to open the file at that line.
4. **Output** shows the raw output of each tool (the **Output** button of a chip jumps there).

| Project | Tools |
|---|---|
| Rust | `cargo clippy --message-format=json`, `cargo test` |
| JavaScript / TypeScript | `eslint -f json`, `tsc --noEmit`, the `test` script of package.json |
| Python | `ruff check`, `mypy` (when configured), `pytest` (when there are tests); the venv's tools first |
| Go | `go vet`, `golangci-lint`, `go test -json` |
| PHP | `phpstan`, `phpunit` (from `vendor/bin`) |

The last run of each folder is kept on this computer: it is there when you come back.

## Troubleshooting

| Problem | What to do |
|---|---|
| "No package manager found" | The folder has no `Cargo.toml`, `package.json`, `pyproject.toml`, `requirements.txt`, `composer.json` or `go.mod` at its top: pick the project's root folder. |
| npm: "current" is empty | Run `npm install` first: npm compares with `node_modules`. |
| Python packages missing | Without a `.venv`, only the packages the project declares are compared, as installed for `python3`. |
| CI: "No runs" | The folder is not a GitHub repository, or it has no workflows yet. |
| The hook says Neximus was not found | Install the AppImage as `~/.local/bin/neximus` (Help > Install the AppImage) or set `NEXIMUS_BIN`. |
| A finding is not a secret | **Ignore** it, or write `neximus:allow` on the line. |
