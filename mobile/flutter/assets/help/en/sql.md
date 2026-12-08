# SQL databases

Connect to MySQL / MariaDB, PostgreSQL and SQLite databases, browse their tables, run SQL and edit rows in a grid.

## What the SQL menu does

The **SQL** menu is a database tool in the style of DBeaver. On the left, under **Databases**, are your saved
connections in three tabs: **Navigator** (the tree of each database), **Scripts** (saved `.sql` files) and
**History** (what ran on a connection). On the right are tabs: SQL editors, tables, ER diagrams and tools.

[Open SQL](action:nav.sql)

### Supported databases

| Database | In this version |
|---|---|
| MySQL / MariaDB | yes (default port 3306) |
| PostgreSQL | yes (default port 5432) |
| SQLite | yes (a database file on this machine) |
| SQL Server | the connection can be saved, but connecting is not possible yet in the native app |

> SQL Server needs a driver that this build does not have yet. A saved SQL Server connection is kept; use the
> Electron app for it meanwhile.

## Add a connection

1. Open the **SQL** menu.
2. Click **+ Connection** (top of the left panel, or **+ New connection** in the top bar).
   *You should see:* the **Add connection** dialog.
3. Pick the **Database type**: MySQL / MariaDB, PostgreSQL, SQLite or SQL Server.
4. Optionally type a **Name** (e.g. `shop production`) and pick a colour with the colour button beside it.
5. For MySQL / MariaDB and PostgreSQL, fill in:
   - **Host** (`localhost` or `db.example.com`) and **Port** (empty means the default port).
   - **User** and **Password**.
   - **Database (optional)**: the one to open first.
   - **Encryption (TLS)**: **Off**, **On, without checking the certificate**, or **On, and the certificate must be valid**.
6. For SQLite, fill in **Database file on this machine** (type the path or click **Browse…**). A file that does
   not exist yet is created when you connect.
7. Leave **Save the password** ticked to keep it (encrypted for your user on this machine). Untick it to be asked
   for the password each time you connect.
8. Pick the **Kind of data**: **Development**, **Test** or **Production**. A production connection asks before
   every destructive statement.
9. Tick **Read-only: never change anything** if this connection must never write. Read-only connections cannot
   run writes, edit the grid, change structure or import.
10. Click **Test connection**.
    *You should see:* a green line such as `Connected: PostgreSQL 16.2` under the form.
    *If it fails:* the red line shows the database's own message. Check host, port, user and password. If the
    database only listens on a server, use an SSH tunnel (below).
11. Click **Add connection**.
    *You should see:* the connection in the **Navigator** tree, and a message `Added <name>`.

### Reach a database through an SSH tunnel

A database that only listens on its server (for example MySQL bound to `127.0.0.1`) can be reached through a saved
SSH server.

1. Save the server first in the SSH menu (see the [SSH tutorial](action:help.open:tutorial:ssh)).
2. In the connection dialog, open **Reach it through an SSH tunnel** and pick that server instead of
   **No tunnel: connect directly**.
3. Set **Host** as the server sees it: for a database on the server itself, type `127.0.0.1`.
4. Click **Test connection**.
   *You should see:* `Connected through <server>: ...`.
   *If it fails:* the first time, Neximus shows the SSH server's host key fingerprint and asks whether to trust it.
   Click yes to go on. If it warns that the key has **CHANGED**, do not trust it unless you know the server was
   reinstalled.

### Edit, duplicate or delete a connection

Right-click a connection in the tree: **Edit connection…**, **Duplicate** or **Delete…**. Deleting removes the
connection and its query history; the database itself is not touched. The database type cannot be changed when
you edit a connection.

## Connect and browse the tree

1. Double-click a connection in the **Navigator**.
   *You should see:* the connection opens and shows its databases (and schemas on PostgreSQL), then tables, views,
   procedures, functions, sequences and triggers. Under a table are its columns, indexes and foreign keys.
   *If it fails:* if the password is not saved, Neximus asks for it. If the saved password "could not be
   decrypted", edit the connection and type the password again.
2. Type in **Filter tables, views...** to show only matching names.
3. Double-click a table or view to open its data.
4. Select a node and press `F5` to refresh it (or right-click > **Refresh**).

### Right-click menu of the tree

| On | Actions |
|---|---|
| a connection | **Connect** / **Disconnect**, **New SQL script**, **ER diagram** (when there are no separate databases), **Sessions**, **Users and privileges**, **Backup / Restore**, **Create database…**, **Refresh**, **Edit connection…**, **Duplicate**, **Delete…** |
| a database | **New SQL script**, **ER diagram**, **New table…**, **Backup / Restore**, **Create schema…**, **Refresh**, **Drop database…** |
| a schema | **New SQL script**, **ER diagram**, **New table…**, **Refresh**, **Drop schema…** |
| a table or view | **Open data**, **Edit structure** (tables), **View DDL**, **New script: SELECT**, **Export…**, **Import CSV…** (tables), **Copy name**, **Refresh**, **Truncate…** (tables), **Drop table…** / **Drop view…** |
| a procedure, function, sequence or trigger | **View DDL**, **Copy name**, **Drop…** |
| a column | **Copy name** |

What a menu shows depends on the database and on the connection being connected. Actions that write are hidden on
a read-only connection. Every drop or truncate shows its statement and asks first.

With a table, view, procedure, function, sequence or trigger selected, `Delete` drops it (after the confirmation).

## Write and run SQL

1. Click **+ Script** (above the tabs), **New SQL script** on the welcome page, or right-click a connection or
   database > **New SQL script**.
   *You should see:* an editor tab with the connection and database pickers on its toolbar.
2. Check the connection and database in the two pickers at the left of the toolbar.
3. Type a statement. Names complete as you type; press `Ctrl+Space` to ask for completions (keywords, tables,
   columns) at any point.
4. Press `Ctrl+Enter` (or **▶ Run**) to run the statement at the cursor, or the selected text.
   *You should see:* the result as a grid under the editor. A statement with several results gets a tab for each.
   *If it fails:* the **Output** tab shows the error and the editor marks where the database says it is.
5. Press `Alt+X` (or **▶▶ Script**) to run the whole script statement by statement.
   *You should see:* one line per statement in **Output** (time, rows, errors). The run stops at the first error.
6. To stop a long statement, click **■ Cancel**.

### Editor keys

| Keys | |
|---|---|
| `Ctrl+Enter` | run the statement at the cursor, or the selection |
| `Alt+X` | run the whole script |
| `Ctrl+Shift+E` | show the plan of the statement at the cursor (**Explain**) |
| `Ctrl+Space` | complete names |
| `Ctrl+S` | save as a script |

### More on the editor toolbar

- **Explain** shows the plan of the statement as a tree. **Shift+click** on **Explain** runs it and measures it
  (ANALYZE); a statement that changes data is rolled back afterwards, and Neximus asks first.
- **Auto-commit**: switch it off and the tab's statements run in a transaction until you click **Commit** or
  **Rollback**.
- **Rows** limits how many rows are fetched at first. Under the grid, **Fetch more** loads the next rows and
  **All** loads the rest.
- `UPDATE` / `DELETE` without `WHERE`, dropping a database and every destructive statement on a production
  connection ask for a confirmation (**Run anyway**).
- **Save as…** (`Ctrl+S`) keeps the script as a `.sql` file in the Neximus data folder. It then shows up in the
  **Scripts** tab on the left (**Open**, **Rename…**, **Delete…**).
- The **History** tab lists the statements that ran on the connection picked there. **Clear** forgets them.

## The result grid

The grid only draws what is in view, so large results stay fast.

- Click a column header to sort, drag its edge to resize.
- Type in **Filter these rows** to filter what was fetched.
- Drag or Shift-click to select cells; arrows, `Page Up` / `Page Down`, `Home` / `End` and `Tab` move;
  `Ctrl+A` selects everything.
- `Ctrl+C` copies the selection; `Ctrl+Shift+C` copies it with the column names. Right-click > **Copy as JSON**
  copies it as JSON.
- `F4` (or right-click > **View value…**) shows a long text, JSON (**Format JSON**) or binary value in full.
- `Ctrl+E` (or right-click a cell or a row number > **View row…**) shows the row as a form.
- **Export** writes the result to a file (see below).

### Edit one row in a form

Right-click a row (a cell or its number) > **Edit row…**, or press `Ctrl+E`, on a table's **Data** tab or on a
result that can be edited (see below). You do not have to switch to **Edit** first.

1. *You should see:* every column of the row with its name, type and flags (**key**, **auto**, **generated**,
   **required**, the default). Each has a field that fits its type: a check box for booleans, a number field for
   numbers, a date or time field with **Today** / **Now**, a multi-line editor for long text and JSON, and a
   **NULL** box when the column may be NULL. The key and the generated columns are shown greyed out: they cannot be
   changed here.
2. Change the values and click **Save**.
   *You should see:* the `UPDATE` that will run, with the values written out (in red on a production connection).
   Click **Save** again to run it; the row loads again with what the database now holds.
   *If it fails:* a value that does not fit its type (a number, a date, JSON) is named under the form; the
   database's error is shown and nothing is saved. **Cancel** in the confirmation brings the form back with what
   you typed.
3. **Stage in the grid** keeps the change with the other staged edits instead (saved with **Save** in the footer);
   **Cancel** drops it.

On a read-only connection the form only shows the row.

### Select rows with check boxes

1. Click **Select** above the grid (a table's Data tab) or in the footer of a result.
   *You should see:* a check box in front of every row, one above the row numbers, and a bar *N selected* with
   **Delete**, **Download**, **Copy** and **Duplicate**.
2. Tick rows: click their boxes (`Shift`+click ticks every row from the last one), or select cells and press
   `Space`. The box above the row numbers ticks every row shown, or none. Ticks stay while you scroll, load more
   rows, sort or filter.
3. Pick an action:
   - **Delete** deletes the ticked rows by their key. The `DELETE` statements are shown first.
   - **Download** saves them as CSV, JSON, Excel (.xlsx), SQL INSERT or SQL UPDATE statements.
   - **Copy** copies them as tab-separated text (pastes as cells in a spreadsheet), JSON or SQL INSERT.
   - **Duplicate** inserts copies of them; the key and the generated columns are left to the database (auto
     increment, defaults). The `INSERT` statements are shown first.
   *If it fails:* **Delete** and **Duplicate** need a result that can be edited and no staged changes; the
   statements run in one transaction, so nothing changes when one fails.
4. Press `Escape` or click **Select** again to leave.

## Edit data in the grid

A table's **Data** tab can be edited, and so can a query result whose columns all come from one table with its
key. A table needs a primary key, or a unique index without NULLs, to be edited.

1. Open a table (double-click it in the tree) or run a `SELECT` on one table.
   *You should see:* the grid, read-only at first. The footer says *read-only (editable)*.
2. Click **Edit** in the footer (beside **Read only**).
   *You should see:* the buttons **+ Row**, **Duplicate**, **Delete**, **SQL**, **Save** and **Cancel**.
   *If it fails:* on a read-only connection, or on a result that is not one table with a key, there is no
   **Edit**.
3. Change a cell: double-click it, press `F2` or `Enter`, or just start typing. Press `Enter` to keep the value or
   `Escape` to leave it as it was.
4. Use the other keys and buttons as needed:
   - `Delete` sets the selected cells to `NULL`.
   - `Ctrl+Delete` (or **Delete**) deletes the selected rows.
   - **+ Row** adds a row, **Duplicate** adds a copy of the selected row.
   - `Ctrl+E` (or right-click > **Edit row…**) opens the row as a form (see *Edit one row in a form* above).
     Right-click > **Add row with form…** does the same for a new row (**Apply (stage)** stages it).
   *You should see:* changed cells, new rows and deleted rows are highlighted. Nothing is written yet.
5. Click **SQL** to see the statements that will run.
6. Click **Save**.
   *You should see:* the changes are saved in one transaction and the rows load again.
   *If it fails:* the error is shown and nothing is saved. Fix the value or click **Cancel** to drop all staged
   changes.

You can only go back to **Read only** once nothing is staged: save or cancel first.

### More in the Data tab

- **WHERE**: type a condition (e.g. `status = 'paid' AND total > 100`) and press `Enter` to filter on the server.
  **Clear filter** removes it.
- **Count** counts the rows that match the filter; **Load more** loads more rows; **Refresh** loads them again.
- **Open in SQL editor** opens the same query in an editor tab.

## Table structure

- Right-click a table > **Edit structure**, or a database or schema > **New table…**.
- The form has **Columns** (name, type, **Not null**, default, **PK**, auto increment, comment; **+ Column**),
  **Indexes** (**+ Index**, **Unique**) and **Foreign keys** (**+ Foreign key**, **On delete**, **On update**).
- **Show SQL** lists the statements; **Save** shows them again before they run. **Reset** drops your changes.
- SQLite can only add and rename columns in place. Other changes rebuild the table (new table, copy the rows, drop
  the old one) in one transaction.
- The **DDL** tab shows the statement that creates the object.

## Export and import

- **Export** (under a result grid, or right-click a table > **Export…**): pick **CSV**, **Excel (.xlsx)**,
  **JSON** or **SQL INSERT statements**, then a file. For CSV you can add a byte order mark so older Excel reads
  UTF-8 right.
- **Import CSV…** (right-click a table): pick a CSV file, check the preview and map each table column to a CSV
  column (**Gets the CSV column**). The whole file goes in as one transaction: if a row fails, nothing is imported.

## Backup and restore

1. Right-click a connection or a database > **Backup / Restore**.
   *You should see:* the **Backup and restore** tab, which says which tools it found.
2. Pick the **Action**: **Backup (dump) a database to a file** or **Restore a database from a file**.
3. Pick the **Database**.
4. For MySQL / MariaDB and PostgreSQL, pick where to **Run the tools on**: this machine, or the SSH server of the
   tunnel.
5. Pick the **Format** where offered (PostgreSQL: SQL script or custom archive; SQLite: a copy of the file or an SQL
   script). Optionally tick **Structure only (no rows)** or **Rows only (no structure)**.
6. Choose the **File** and click **Start backup** (or **Start restore**).
   *You should see:* a job with a live log under **Jobs**. It keeps running while you use other menus.
   *If it fails:* MySQL / MariaDB need `mysqldump` and `mysql` (or `mariadb-dump` and `mariadb`); PostgreSQL needs
   `pg_dump` and `psql` or `pg_restore` on the machine you picked. Install the client tools of your database there.
   SQLite needs no tool.

> A restore replaces or overwrites what is in the database. Make a backup first.

## Other tools

- **ER diagram** (right-click a database, schema or connection): tables with their columns and a line per foreign
  key. Drag tables, zoom with **+** / **−**, **Auto layout**, **Fit**, save as **SVG**.
- **Sessions** (right-click a connection): who is connected and what they run, with **Cancel query** and **Kill**.
- **Users and privileges**: users (MySQL) or roles (PostgreSQL); create, drop, change passwords, **Grant…**,
  **Revoke…** and role membership. Every change shows its statements first.

## Related

- [SSH tutorial](action:help.open:tutorial:ssh): save the server used for a tunnel.
- [Backup](action:help.open:tutorial:backup): back up the data Neximus keeps.
- [Troubleshooting](action:help.open:tutorial:troubleshooting)
