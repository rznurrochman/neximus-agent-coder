# Redis & MongoDB

Connect to Redis and MongoDB servers, browse keys and documents, run commands and queries, watch the server and
import or export data.

## What the menu does

The **Redis & MongoDB** menu is a client for both servers, built into Neximus (no `redis-cli` or `mongosh`
needed). On the left, under **Connections**, are your saved connections; a connected one shows its databases
(Redis: `db0`, `db1`, ...; MongoDB: the databases and, below each, its collections with their document counts).
On the right, the connection you picked has four tabs: **Browser**, **Console**, **Monitor** and
**Import / Export**.

[Open Redis & MongoDB](action:nav.nosql)

## Add a connection

1. Open the **Redis & MongoDB** menu.
2. Click **+ Connection** (top of the left panel, or **+ New connection** in the top bar).
   *You should see:* the **Add connection** dialog.
3. Pick the **Server**: Redis or MongoDB.
4. Under **Connect with**, pick:
   - **Host and port**: the host, the port (Redis 6379, MongoDB 27017), an optional user, and the Redis database
     index or the MongoDB default database; or
   - **Connection string (URL)**: paste `redis://user@host:6379/0`, `rediss://host:6380` (TLS),
     `mongodb://user@host1,host2/app?replicaSet=rs0` or `mongodb+srv://user@cluster0.example.net/app`.
5. Type the **Password**. With **Save the password** on, it is kept encrypted for your user on this machine;
   off, it is asked for each time you connect. A password written inside a connection string is moved to the
   password field, so the saved string never holds it.
6. **Encrypt the connection (TLS)**: turn it on for servers that need TLS (managed clouds usually do). A CA
   certificate, a client certificate and its key (PEM files) are optional; **Do not check the server's
   certificate** is for self-signed test servers only.
7. **Reach it through an SSH tunnel**: pick one of the SSH servers saved in the SSH menu (and optionally a jump
   server). The host is then seen from that SSH server: a server on the SSH machine itself is `127.0.0.1`.
8. **Kind of data**: Production asks before every change; **Read-only** refuses every change.
9. Click **Test connection**. *You should see:* "Connected: Redis 7.2.4" (or "MongoDB 7.0.5"), or the reason it
   failed.
10. Click **Add connection**.

> MongoDB options are read from the connection string: `authSource`, `authMechanism` (SCRAM-SHA-256,
> SCRAM-SHA-1, PLAIN, MONGODB-X509), `tls`, `tlsCAFile`, `tlsCertificateKeyFile`, `tlsAllowInvalidCertificates`,
> `replicaSet`, `directConnection`, `appName`. With several hosts (or `mongodb+srv://`), Neximus finds the primary;
> without one it reads from a secondary. MongoDB 3.6 or later is needed.

## Connect

Double-click a connection (or pick it and click **Connect**). An unknown SSH host key is shown for you to trust
first. *You should see:* the dot turn solid (●), the version in the header, and the databases below the
connection. **Disconnect** closes it (and its tunnel). Right-click a connection for Edit, Duplicate, Copy address
and Delete.

## Browser: Redis

- Pick a database in the list (empty databases are hidden; right-click › **Open database…** opens any index).
- Type a **pattern** (`*`, `user:*`, `session:??:*`) and pick a **type** if you like, then **Scan**. Keys are
  found with `SCAN`, page by page: the server is never blocked. **Load more** scans further.
- Keys are grouped in folders at `:`. Each key shows its type, TTL and memory. Right-click a folder to scan only
  it or delete the keys loaded in it.
- Click a key to see its value:
  - **string**: as text, or **JSON (pretty)** when it is JSON; edit and **Save** (the TTL stays);
  - **hash**, **list**, **set**, **sorted set**, **stream**: a table, 200 items at a time (**Load more**); add,
    edit and remove items (stream entries are added and removed).
- **Rename…**, **TTL…** (empty removes it) and **Delete…** act on the key; **+ Key** creates one of any type.

## Browser: MongoDB

- Pick a database: its collections show as cards with their counts; **+ Collection…** creates one (with options
  such as `{ capped: true, size: 1048576 }`), the bin drops one (you type its name to confirm).
- Pick a collection: its documents, 50 at a time.
  - **Filter**, **Projection** and **Sort** take the shell's syntax: `{ status: 'A', qty: { $gt: 10 } }`,
    `{ name: 1 }`, `{ _id: -1 }`. Extended JSON works too: `{ "_id": { "$oid": "..." } }`, and so do
    `ObjectId("...")`, `ISODate("...")`, `NumberLong(1)`, `/regex/i`.
  - **‹ ›** turn pages; the total of the filter shows beside them.
  - **Table** shows the top-level fields as columns; **JSON** shows the list with the selected document beside it.
  - **+ Insert…** adds one document or several (an array, or one per line). **Edit…** replaces the selected
    document by its `_id`. **Delete…** deletes the selected documents.
- The **Indexes** tab lists the indexes (keys, unique, sparse, TTL, partial filter), creates one with
  **+ Create index…** and drops one.

## Console

- **Redis**: type a command line and press Enter: `GET user:1`, `HSET h f "a value"`, `SCAN 0 MATCH user:*`.
  Quote arguments with spaces; `\n` and `\xHH` work in double quotes. Several lines run one after the other. The
  console has a connection of its own: `SELECT` and `MULTI` / `EXEC` stay there. `SUBSCRIBE` and `MONITOR` are
  not run here (use redis-cli in the Konsole menu).
- **MongoDB**: type a statement and press Ctrl+Enter: `db.users.find({ age: { $gt: 30 } }).sort({ name: 1 }).limit(20)`,
  `db.orders.aggregate([...])`, `countDocuments`, `distinct`, `insertOne`, `insertMany`, `updateOne`,
  `updateMany`, `replaceOne`, `deleteOne`, `deleteMany`, `createIndex`, `getIndexes`, `drop`,
  `db.runCommand({ ... })`, `db.adminCommand({ ... })`, `show dbs`, `show collections`, `use shop`.
  At most 200 documents come back: add `.limit()` or a filter for more focus.
- Replies show as a **Tree**, a **Table** or **Text** (as redis-cli / mongosh print them).
- **History** keeps what you ran on each connection (on this machine only); pick a line to type it again.

## Monitor

While the tab is in front it refreshes every 2 seconds (5, 10, 30 or paused), on a connection of its own.

- **Redis**: version and role, uptime, operations per second, memory (used, peak, max, fragmentation), clients,
  hit rate, network, keys; the keyspace per database, the **slow log** (with Reset…) and the **clients**
  (with Kill client…).
- **MongoDB**: version, uptime, operations per second (by kind), connections, resident memory, network, and the
  **running operations** (with Kill operation…).

The small lines under some numbers show the last few minutes.

## Import / Export

- **Redis**: **Export to file…** writes the keys that match a pattern to a JSON file (name, type, TTL and value of
  each; binary text as `{"$base64": "..."}`). **Import from file…** reads such a file back, skipping or (with the
  box ticked) replacing keys that exist.
- **MongoDB**: **Export to file…** writes a collection, or what a filter picks, as a JSON array or one document per
  line, in relaxed or canonical extended JSON (the formats of mongoexport / mongoimport). **Import from file…**
  inserts the documents into a collection (a new name creates it); documents whose `_id` exists fail, or are
  replaced with **Replace them (upsert by _id)**; **Drop the collection first** empties it before.

Long jobs show their progress and can be stopped.

## Good to know

- Production connections ask before each change; read-only ones refuse them.
- Saved connections are in the **connections** group of Sync; passwords stay encrypted. The console history is
  not synced.
- A lost connection is opened again on its next use.

## Troubleshooting

| What you see | What to do |
|---|---|
| `Cannot connect to host:port` | Check the host and port, and that the server listens there (a tunnel needs the address as the SSH server sees it). |
| `This server needs a password` / `WRONGPASS` | Edit the connection and type the password (and the ACL user for Redis 6+). |
| `Authentication failed` (MongoDB) | Check the user, the password and `authSource` (users are usually in `admin`). |
| `TLS ... failed` | Turn TLS on for cloud servers; give the CA file for a private CA; for a self-signed test server tick "Do not check". |
| `Cannot look up the SRV records` | `mongodb+srv://` needs DNS: check the name, or use a `mongodb://` string with the hosts. |
| `opcode 1` / version error | MongoDB before 3.6 is not supported. |
