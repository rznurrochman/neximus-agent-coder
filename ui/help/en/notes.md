# Notes

Write Markdown notes, global or for one agent, and send them to an agent's CLI, turn checklists into todos or keep a note as a file such as CLAUDE.md.

## What the Notes menu is

The **Notes** menu holds every note Neximus keeps: **global notes** (not tied to an agent) and the notes of each
agent. The **Notes** tab of an agent's window shows the same panel with only that agent's notes.

- Notes are Markdown. The editor saves by itself a moment after you stop typing.
- A note can be pinned, tagged, searched, locked (encrypted), given attachments and older versions.
- A note can be typed into a running agent's CLI as a prompt.
- Removing an agent keeps its notes: they become global notes.

[Open Notes](action:nav.notes)

## The screen

| Part | What it is |
|---|---|
| *Search notes…* (top left) | Searches titles, tags and text |
| **+ New** | Makes a new note |
| The owner list | **All notes**, **Global notes** or one agent (each with its count) |
| The tag buttons | `#tag` buttons: click one to show only the notes with that tag |
| The list | The notes, pinned ones first. Each card shows its owner, checklist progress (☑ 2/5), attachments, a lock and the file it is written to |
| The title box | The note's title (*Untitled* until you type one) and its state: *Saved · 2 min ago*, *Unsaved…*, *Not saved* |
| The toolbar | **Edit**, **Split**, **Preview**, pin, lock, tags, the agent to send to, **Send ▸**, **Paste**, **☑ Todos**, attach, **History**, **File**, **Delete** |

## Write your first note

1. Open the **Notes** menu in the rail.
   *You should see:* the list on the left and, when nothing is open, *Notes* with a **+ New note** button.
2. Pick who the note belongs to in the owner list: **Global notes** for a note of your own, or an agent.
3. Click **+ New**.
   *You should see:* a note called *Untitled*, with its title selected.
4. Type a title, then click in the text area below it.
5. Write in Markdown, for example:

```markdown
## Plan for the login page
- [ ] add the form
- [ ] check the password rules
- [x] make the route
```

   *You should see:* *Saved · just now* next to the title a moment after you stop typing.
   *If it fails:* *Not saved* (in red) means the note could not be written. Try again; if a banner says the note
   changed elsewhere, choose **Load the saved note** or **Keep mine**.

## Edit, Split and Preview

- **Edit** shows only the text.
- **Split** shows the text and the formatted preview side by side (on a narrow window, one above the other).
- **Preview** shows only the formatted note.

In the preview, click a checkbox of a `- [ ]` line to tick it. The text changes with it.

## Pin, tag and search

- The pin button keeps a note at the top of the list. Click it again to unpin.
- Type tags in the box *#tags, comma separated (Enter)*, for example `work, ideas`, and press `Enter`. A note has at most 20 tags.
- Click a tag button above the list to show only those notes. Click it again to show all.
- The search box finds notes by title, tag or text.

## Send a note to an agent

You can type a note, or only the selected part of it, into the CLI of a running agent.

1. Start the agent (switch it on in the Workspace).
2. Open the note.
3. For a global note, pick the agent in the list next to **Send ▸**. A note of an agent goes to that agent.
4. Optional: select only the lines you want to send.
5. Click **Send ▸**.
   *You should see:* a message such as *Sent the note to my-agent*, and the text in the agent's CLI, submitted with Enter.
   *If it fails:* when **Send ▸** is greyed out, the agent is not running. Its tooltip says *Switch the agent ON to send to it*.

**Paste** does the same without pressing Enter, so you can add your own words in the CLI before you send.

## Turn a checklist into todos

1. Write open checklist lines, such as `- [ ] add the form`.
2. Click **☑ Todos**.
   *You should see:* *2 todos added for my-agent*. Each open line becomes a todo of the agent, only once.
   *If it fails:* *my-agent already has these todos* means every line is already a todo.

## Attachments

1. Click the paperclip button in the toolbar, or drop files onto the note.
2. Pick one or more files (up to 50 MB each, up to 100 per note).
   *You should see:* the files under the note. Images show a small picture.
3. Click an attachment to open it. The dialog offers **Insert link**, **Open with default app**, **Save a copy…**,
   **Delete** and **Close**.

**Insert link** writes a link into the text: `![name](att:<id>)` for an image (shown in the preview), `[name](att:<id>)`
for other files. Attachments are not encrypted, also in a locked note.

## History (earlier versions)

Neximus keeps a version of a note when you start editing after a pause (10 minutes), before a restore or before a file
is read, and when you click **Save a version now**. The newest 50 are kept.

1. Click **History** (it shows the number of versions, e.g. **History 4**).
2. Pick a version in the list to see it.
3. Click **Restore this version**.
   *You should see:* *Restored. What the note held before is kept in its history.*

## Keep a note as a file in the agent folder

Only a note of an agent can do this. The note is written to a file in the agent's folder on every change, so the agent
can read it. Use `CLAUDE.md`, `AGENTS.md` or `GEMINI.md` to hand it to the agent as instructions.

1. Open a note of the agent (or the **Notes** tab of its window).
2. Click **File** in the toolbar.
   *You should see:* the dialog *Keep as a file*, with quick buttons **NOTES.md**, **CLAUDE.md**, **AGENTS.md**,
   **GEMINI.md** and **docs/notes.md**.
3. Pick a name or type a path inside the agent folder.
4. Click **Write the file**.
   *You should see:* *Written to CLAUDE.md*, and the **File** button shows the file name.
   *If it fails:* when the file already holds other text, a banner asks what to do. **Use the file** loads the file
   into the note. **Overwrite the file** writes the note over it.

To stop, open the same dialog and click **Stop writing the file**. The file stays in the folder.

## Lock a note

A locked note keeps its text encrypted with the same key as your saved passwords. It is left out of the list preview
and the search.

1. Open the note.
2. Click the lock button.
   *You should see:* *Locked: the text is kept encrypted. Attachments are not encrypted.*
3. Later, open the note and click **Show the note** to read it.
4. To unlock it for good, show it, then click the lock button again.

A locked note is never written to a file. A backup holds the text of locked notes only when it has a passphrase
([Backup and restore](action:help.open:tutorial:backup)).

## Delete a note

1. Click **Delete**.
2. Click **Sure? Delete** to confirm.
   *You should see:* *Note deleted*.

## Related

- [Backup and restore](action:help.open:tutorial:backup): notes, attachments and history travel in every backup.
- [The agent window](action:help.open:tutorial:agent-window): the **Notes** tab of an agent.
