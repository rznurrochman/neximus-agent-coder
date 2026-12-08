// The SQL menu: saved database connections and their navigator tree on the left, and tabs on the right - SQL
// editors (sql-editor.js), tables (sql-table.js), ER diagrams (sql-er.js) and tools (sql-tools.js).
import { ask, confirmHostKey } from './files.js';
import { formatBytes, toast } from './ui.js';
import { KINDS, KIND_COLORS, PORTS, app, base, closeMenu, confirmAction, confirmStatements, contextMenu, copyText, esc, formatCount, formatMs, isFileKind, openDialog, qs, recall, remember, req, sshServers, when } from './sql-api.js';
import { EditorTab } from './sql-editor.js';
import { vaultLoginRow } from './vault-link.js';
import { ErTab } from './sql-er.js';
import { TableTab } from './sql-table.js';
import { TablesTab } from './sql-bulk.js';
import { BackupTab, SessionsTab, UsersTab, exportDialog, importDialog } from './sql-tools.js';
import { CompareTab, FakeTab, MigrationsTab, MonitorTab, TasksTab, TransferTab, fillParams, saveQueryDialog } from './sql-extra.js';

const $ = (id) => document.getElementById(id);
const TABS_KEY = 'neximus.sqlTabs';
const GROUPS = [
  ['tables', 'Tables', 'table'],
  ['views', 'Views', 'view'],
  ['procedures', 'Procedures', 'procedure'],
  ['functions', 'Functions', 'function'],
  ['sequences', 'Sequences', 'sequence'],
  ['triggers', 'Triggers', 'trigger'],
];
const ICONS = { database: 'D', schema: 'S', group: '', table: 'T', view: 'V', procedure: 'P', function: 'ƒ', sequence: '#', trigger: 'G', column: '', index: 'I', fk: '→' };

let visible = false;
let built = false;
let sideView = recall('neximus.sqlSide') || 'tree';
let filter = '';
let selectedKey = null;
let currentConn = recall('neximus.sqlConn');
const open = new Set(); // expanded tree nodes
const cache = new Map(); // data key -> { data, error, loading }
const metas = new Map(); // connection id -> meta
const connecting = new Map();
const completions = new Map();
let rowsByKey = new Map();
let tabs = [];
let activeId = null;
let scripts = null;
let history = null; // { connId, list }
let saved = null; // saved queries
let gotEvents = false; // the "sql" list came on /ws/events (else it is polled)
let pollTimer = null;

// What the pages know of a connected database. kind is the engine family (CockroachDB counts as PostgreSQL, TiDB
// as MySQL, libSQL as SQLite: the same SQL), engine the database itself.
const normMeta = (m) => ({ ...m, engine: m.kind, kind: m.family ?? m.kind });

const connection = (id) => app.state.connections.find((c) => c.id === id) ?? null;
const isConnected = (id) => connection(id)?.status.state === 'connected';

// ---------- the page ----------

function build() {
  if (built) return;
  built = true;
  $('view-sql').innerHTML = `
    <aside class="sidebar sql-side">
      <div class="sidebar-head">
        <h2>Databases <span class="muted" id="sql-count"></span><span class="spacer"></span><button class="btn tiny primary" id="sql-add" title="Add a database connection">+ Connection</button></h2>
        <div class="search"><input type="search" id="sql-search" placeholder="Filter tables, views...  ( / )" spellcheck="false" autocomplete="off" /></div>
        <div class="sql-sidetabs" id="sql-sidetabs">
          <button data-side="tree">Navigator</button><button data-side="scripts">Scripts</button><button data-side="saved">Saved</button><button data-side="history">History</button>
        </div>
      </div>
      <div class="sql-tree" id="sql-tree" tabindex="0"></div>
      <div class="sql-list" id="sql-scripts" hidden></div>
      <div class="sql-list" id="sql-saved" hidden></div>
      <div class="sql-list" id="sql-history" hidden></div>
    </aside>
    <section class="sql-main">
      <div class="sql-tabs" id="sql-tabs"></div>
      <div class="sql-panes" id="sql-panes">
        <div class="sql-welcome" id="sql-welcome"></div>
      </div>
    </section>`;
  $('sql-add').addEventListener('click', () => connectionDialog());
  $('sql-search').addEventListener('input', (e) => {
    filter = e.target.value.trim().toLowerCase();
    renderSide();
  });
  $('sql-search').addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.target.value = '';
      filter = '';
      renderSide();
      e.target.blur();
    }
  });
  $('sql-sidetabs').addEventListener('click', (e) => {
    const side = e.target.closest('[data-side]')?.dataset.side;
    if (!side) return;
    sideView = side;
    remember('neximus.sqlSide', side);
    if (side === 'scripts') loadScripts();
    if (side === 'history') loadHistory();
    if (side === 'saved') loadSaved();
    renderSide();
  });
  wireTree();
  wireTabs();
  wireLists();
  restoreTabs();
}

// ---------- requests with a cache, for the tree ----------

function ensure(key, loader) {
  let entry = cache.get(key);
  if (!entry) {
    entry = { data: null, error: null, loading: true };
    cache.set(key, entry);
    loader()
      .then((data) => {
        entry.data = data;
        entry.error = null;
      })
      .catch((err) => {
        entry.error = err.message;
      })
      .finally(() => {
        entry.loading = false;
        if (cache.get(key) === entry) renderTree();
      });
  }
  return entry;
}

function forget(prefix) {
  for (const key of [...cache.keys()]) if (key.startsWith(prefix)) cache.delete(key);
}

const dataKeys = {
  dbs: (id) => `dbs|${id}`,
  schemas: (id, db) => `sch|${id}|${db}`,
  objects: (id, db, schema) => `obj|${id}|${db ?? ''}|${schema ?? ''}`,
  table: (id, db, schema, name) => `tbl|${id}|${db ?? ''}|${schema ?? ''}|${name}`,
};

async function loadMeta(id) {
  if (metas.has(id) || !isConnected(id)) return;
  try {
    metas.set(id, normMeta(await req('GET', `${base(id)}/meta`)));
    renderAll();
  } catch {
    // the connection went away meanwhile
  }
}

// ---------- the tree ----------

const closedFolders = new Set(JSON.parse(recall('neximus.sqlClosedFolders') ?? '[]'));

function treeRows() {
  const out = [];
  const note = (depth, text, cls = 'muted') => out.push({ key: null, depth, type: 'note', label: text, cls });
  const state = (entry, depth) => {
    if (entry.error) note(depth, entry.error, 'form-error');
    else if (entry.loading && !entry.data) note(depth, 'Loading...');
  };

  const tableRows = (c, ctx, name, kind, depth, key) => {
    const entry = ensure(dataKeys.table(c.id, ctx.db, ctx.schema, name), () => req('GET', `${base(c.id)}/table?${qs({ ...ctx, name })}`));
    state(entry, depth);
    const info = entry.data;
    if (!info) return;
    for (const col of info.columns) out.push({ key: `${key}|col|${col.name}`, depth, type: 'column', label: col.name, sub: `${col.type}${col.nullable ? '' : ' not null'}`, pk: col.pk, conn: c, ctx: { ...ctx, name }, column: col.name });
    if (kind !== 'table') return;
    for (const i of info.indexes.filter((x) => !x.primary)) out.push({ key: `${key}|idx|${i.name}`, depth, type: 'index', label: i.name, sub: `${i.unique ? 'unique ' : ''}(${i.columns.join(', ')})`, conn: c });
    for (const f of info.foreignKeys) out.push({ key: `${key}|fk|${f.name}`, depth, type: 'fk', label: f.name, sub: `(${f.columns.join(', ')}) → ${f.refTable}`, conn: c });
  };

  const objectRows = (c, ctx, depth) => {
    const entry = ensure(dataKeys.objects(c.id, ctx.db, ctx.schema), () => req('GET', `${base(c.id)}/objects?${qs(ctx)}`));
    state(entry, depth);
    if (!entry.data) return;
    const prefix = `${c.id}|${ctx.db ?? ''}|${ctx.schema ?? ''}`;
    for (const [group, label, kind] of GROUPS) {
      const all = entry.data[group];
      if (!all || (!all.length && group !== 'tables' && group !== 'views')) continue;
      const items = filter ? all.filter((x) => x.name.toLowerCase().includes(filter)) : all;
      if (filter && !items.length) continue;
      const gkey = `g|${prefix}|${group}`;
      const isOpen = Boolean(filter) || open.has(gkey);
      out.push({ key: gkey, depth, type: 'group', label, sub: filter ? `${items.length} of ${all.length}` : String(all.length), expandable: true, open: isOpen, conn: c, ctx, group });
      if (!isOpen) continue;
      if (!items.length) note(depth + 1, group === 'tables' ? 'No tables yet. Right-click to create one.' : 'None.');
      for (const item of items) {
        const key = `o|${prefix}|${kind}|${item.id ?? item.name}`;
        const expandable = kind === 'table' || kind === 'view';
        const sub = kind === 'table' ? (item.rows != null ? `~${formatCount(item.rows)}` : '') : kind === 'trigger' ? `on ${item.table ?? ''}` : (item.info ?? '');
        const tip = [item.comment, kind === 'table' && item.rows != null ? `about ${formatCount(item.rows)} rows` : '', item.size != null ? formatBytes(item.size) : '', kind === 'table' ? item.info : ''].filter(Boolean).join(' · ');
        out.push({ key, depth: depth + 1, type: kind, label: item.label ?? item.name, sub, title: tip, expandable, open: open.has(key), conn: c, ctx: { ...ctx, name: item.name }, item });
        if (expandable && open.has(key)) tableRows(c, ctx, item.name, kind, depth + 2, key);
      }
    }
  };

  // connections in their folders ("a/b" nests), folders closed by a click
  const conns = [...app.state.connections].sort((a, b) => (a.folder ?? '').localeCompare(b.folder ?? '') || a.name.localeCompare(b.name));
  const shownFolders = new Set();
  for (const c of conns) {
    const folder = c.folder ?? '';
    let hidden = false;
    let path = '';
    for (const part of folder ? folder.split('/') : []) {
      path = path ? `${path}/${part}` : part;
      const fkey = `f|${path}`;
      if (!hidden && !shownFolders.has(path)) {
        shownFolders.add(path);
        out.push({ key: fkey, depth: path.split('/').length - 1, type: 'folder', label: part, sub: '', expandable: true, open: !closedFolders.has(path), folder: path });
      }
      if (closedFolders.has(path)) hidden = true;
    }
    if (hidden) continue;
    const d0 = folder ? folder.split('/').length : 0;
    const key = `c|${c.id}`;
    const connected = c.status.state === 'connected';
    out.push({ key, depth: d0, type: 'conn', label: c.name, conn: c, expandable: connected, open: connected && open.has(key) });
    if (!connected || !open.has(key)) continue;
    const meta = metas.get(c.id);
    if (!meta) {
      note(1, 'Loading...');
      loadMeta(c.id);
      continue;
    }
    if (!meta.hasDatabases) {
      objectRows(c, {}, 1);
      continue;
    }
    const dbs = ensure(dataKeys.dbs(c.id), () => req('GET', `${base(c.id)}/databases`));
    state(dbs, 1);
    for (const d of dbs.data ?? []) {
      const dkey = `d|${c.id}|${d.name}`;
      out.push({ key: dkey, depth: 1, type: 'database', label: d.name, sub: d.name === meta.defaultDb ? 'default' : d.system ? 'system' : '', dim: d.system, expandable: true, open: open.has(dkey), conn: c, ctx: { db: d.name } });
      if (!open.has(dkey)) continue;
      if (!meta.hasSchemas) {
        objectRows(c, { db: d.name }, 2);
        continue;
      }
      const schemas = ensure(dataKeys.schemas(c.id, d.name), () => req('GET', `${base(c.id)}/schemas?${qs({ db: d.name })}`));
      state(schemas, 2);
      for (const s of schemas.data ?? []) {
        const skey = `s|${c.id}|${d.name}|${s.name}`;
        out.push({ key: skey, depth: 2, type: 'schema', label: s.name, sub: s.name === meta.defaultSchema ? 'default' : s.system ? 'system' : '', dim: s.system, expandable: true, open: open.has(skey), conn: c, ctx: { db: d.name, schema: s.name } });
        if (open.has(skey)) objectRows(c, { db: d.name, schema: s.name }, 3);
      }
    }
  }
  // what is under a connection in a folder moves in with it
  let offset = 0;
  for (const r of out) {
    if (r.type === 'folder') offset = 0;
    else if (r.type === 'conn') offset = r.depth;
    else r.depth += offset;
  }
  return out;
}

const STATE_COLORS = { connected: '#4ade80', connecting: '#fb923c', off: '#9ca3af' };

function rowHtml(r) {
  if (r.type === 'note') return `<div class="sql-row note ${r.cls}" style="--d:${r.depth}">${esc(r.label)}</div>`;
  const twisty = r.expandable ? `<span class="sql-tw" data-tw>${r.open ? '▾' : '▸'}</span>` : '<span class="sql-tw"></span>';
  let icon;
  let extra = '';
  if (r.type === 'folder') return `<div class="sql-row folder" data-key="${esc(r.key)}" style="--d:${r.depth}">${twisty}<span class="sql-ico folder">▤</span><span class="sql-label">${esc(r.label)}</span></div>`;
  if (r.type === 'conn') {
    const c = r.conn;
    const st = c.status.state;
    icon = `<span class="type-dot" style="--c:${c.color}"></span>`;
    extra =
      `${c.env === 'prod' ? '<span class="pill sql-env prod">PROD</span>' : c.env === 'test' ? '<span class="pill sql-env test">TEST</span>' : ''}${c.readOnly ? '<span class="pill sql-env ro" title="Read-only">RO</span>' : ''}` +
      `<span class="sql-sub" style="color:${c.status.error && st === 'off' ? 'var(--bad)' : STATE_COLORS[st]}" title="${esc(c.status.error ?? '')}">${st === 'off' ? (c.status.error ? 'failed' : KINDS[c.kind]) : st}</span>` +
      `<button class="btn tiny sql-rowbtn" data-menu title="Actions">⋯</button>`;
  } else {
    icon = r.type === 'column' ? `<span class="sql-ico column ${r.pk ? 'pk' : ''}">${r.pk ? '◆' : '·'}</span>` : `<span class="sql-ico ${r.type}">${ICONS[r.type] ?? ''}</span>`;
    extra = r.sub ? `<span class="sql-sub" title="${esc(r.sub)}">${esc(r.sub)}</span>` : '';
  }
  return `<div class="sql-row ${r.type === 'conn' ? 'cn' : r.type} ${r.key === selectedKey ? 'selected' : ''} ${r.dim ? 'dim' : ''}" data-key="${esc(r.key)}" style="--d:${r.depth}" title="${esc(r.title ?? '')}">${twisty}${icon}<span class="sql-label">${esc(r.label)}</span>${extra}</div>`;
}

function renderTree() {
  if (!built || !visible) return;
  const tree = $('sql-tree');
  const rows = treeRows();
  rowsByKey = new Map(rows.filter((r) => r.key).map((r) => [r.key, r]));
  const top = tree.scrollTop;
  tree.innerHTML = app.state.connections.length
    ? rows.map(rowHtml).join('')
    : '<div class="empty">No database connections yet.<br />Click <b>+ Connection</b> to add a database.</div>';
  tree.scrollTop = top;
}

function toggle(key, force) {
  if (key.startsWith('f|')) {
    const path = key.slice(2);
    if (force ?? closedFolders.has(path)) closedFolders.delete(path);
    else closedFolders.add(path);
    remember('neximus.sqlClosedFolders', JSON.stringify([...closedFolders]));
    return renderTree();
  }
  const want = force ?? !open.has(key);
  if (want) open.add(key);
  else open.delete(key);
  // the first look into a database or schema shows its tables right away
  if (want && (key.startsWith('d|') || key.startsWith('s|') || key.startsWith('c|'))) {
    const parts = key.split('|');
    const id = parts[1];
    const meta = metas.get(id);
    const prefix = key.startsWith('c|') ? `${id}||` : key.startsWith('d|') ? `${id}|${parts[2]}|` : `${id}|${parts[2]}|${parts[3]}`;
    if (meta && ((key.startsWith('c|') && !meta.hasDatabases) || (key.startsWith('d|') && !meta.hasSchemas) || key.startsWith('s|'))) open.add(`g|${prefix}|tables`);
    // a server with one interesting database: open the default one with the connection
    if (key.startsWith('c|') && meta?.hasDatabases && meta.defaultDb && ![...open].some((k) => k.startsWith(`d|${id}|`))) {
      open.add(`d|${id}|${meta.defaultDb}`);
      if (meta.hasSchemas && meta.defaultSchema) {
        open.add(`s|${id}|${meta.defaultDb}|${meta.defaultSchema}`);
        open.add(`g|${id}|${meta.defaultDb}|${meta.defaultSchema}|tables`);
      } else if (!meta.hasSchemas) open.add(`g|${id}|${meta.defaultDb}||tables`);
    }
  }
  renderTree();
}

function select(key) {
  selectedKey = key;
  const row = rowsByKey.get(key);
  if (row?.conn && row.conn.id !== currentConn) {
    currentConn = row.conn.id;
    remember('neximus.sqlConn', currentConn);
    if (sideView === 'history') loadHistory();
  }
  for (const el of $('sql-tree').querySelectorAll('.sql-row.selected')) el.classList.remove('selected');
  $('sql-tree').querySelector(`[data-key="${CSS.escape(key)}"]`)?.classList.add('selected');
}

function activateRow(r) {
  if (r.type === 'conn') {
    if (r.conn.status.state === 'connected') toggle(r.key);
    else connect(r.conn.id);
  } else if (r.type === 'table' || r.type === 'view') openTable({ connId: r.conn.id, ctx: r.ctx, objectKind: r.type });
  else if (['procedure', 'function', 'sequence', 'trigger'].includes(r.type)) openObject(r);
  else if (r.type === 'column') copyText(r.column).then(() => toast(`Copied ${r.column}`, 'ok'));
  else if (r.expandable) toggle(r.key);
}

const openObject = (r) => openTable({ connId: r.conn.id, ctx: r.ctx, objectKind: r.type, extra: { id: r.item?.id, args: r.item?.args, table: r.item?.table } });

function wireTree() {
  const tree = $('sql-tree');
  tree.addEventListener('click', (e) => {
    const el = e.target.closest('.sql-row[data-key]');
    if (!el) return;
    const r = rowsByKey.get(el.dataset.key);
    if (!r) return;
    select(r.key);
    if (e.target.closest('[data-menu]')) {
      const rect = e.target.getBoundingClientRect();
      return rowMenu(r, rect.left, rect.bottom + 2);
    }
    if (e.target.closest('[data-tw]')) toggle(r.key);
    return undefined;
  });
  tree.addEventListener('dblclick', (e) => {
    const el = e.target.closest('.sql-row[data-key]');
    if (!el || e.target.closest('[data-menu], [data-tw]')) return;
    const r = rowsByKey.get(el.dataset.key);
    if (r) activateRow(r);
  });
  tree.addEventListener('contextmenu', (e) => {
    const el = e.target.closest('.sql-row[data-key]');
    if (!el) return;
    e.preventDefault();
    const r = rowsByKey.get(el.dataset.key);
    if (!r) return;
    select(r.key);
    rowMenu(r, e.clientX, e.clientY);
  });
  tree.addEventListener('keydown', (e) => {
    const keys = [...rowsByKey.keys()];
    const at = keys.indexOf(selectedKey);
    const r = rowsByKey.get(selectedKey);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const next = keys[Math.max(0, Math.min(keys.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1)))];
      if (next) {
        select(next);
        tree.querySelector(`[data-key="${CSS.escape(next)}"]`)?.scrollIntoView({ block: 'nearest' });
      }
    } else if (!r) return;
    else if (e.key === 'ArrowRight' && r.expandable && !r.open) toggle(r.key, true);
    else if (e.key === 'ArrowLeft' && r.expandable && r.open) toggle(r.key, false);
    else if (e.key === 'Enter') activateRow(r);
    else if (e.key === 'F5') {
      e.preventDefault();
      refreshNode(r);
    } else if (e.key === 'Delete' && ['table', 'view', 'procedure', 'function', 'sequence', 'trigger'].includes(r.type)) dropObject(r);
  });
}

function refreshNode(r) {
  if (!r.conn) return;
  const id = r.conn.id;
  if (r.type === 'conn') {
    forget(`dbs|${id}`);
    forget(`sch|${id}|`);
    forget(`obj|${id}|`);
    forget(`tbl|${id}|`);
  } else if (r.type === 'database') {
    forget(`sch|${id}|${r.ctx.db}`);
    forget(`obj|${id}|${r.ctx.db}|`);
    forget(`tbl|${id}|${r.ctx.db}|`);
  } else if (r.type === 'schema' || r.type === 'group') {
    forget(`obj|${id}|${r.ctx.db ?? ''}|${r.ctx.schema ?? ''}`);
    forget(`tbl|${id}|${r.ctx.db ?? ''}|${r.ctx.schema ?? ''}|`);
  } else if (r.ctx?.name) forget(dataKeys.table(id, r.ctx.db, r.ctx.schema, r.ctx.name));
  completions.clear();
  renderTree();
}

// What a row offers (right-click, or the ⋯ button of a connection).
function rowMenu(r, x, y) {
  if (r.type === 'folder') return contextMenu(x, y, [{ label: 'New connection here…', run: () => connectionDialog(null, r.folder) }]);
  const c = r.conn;
  const id = c.id;
  const connected = c.status.state === 'connected';
  const meta = metas.get(id);
  const ro = c.readOnly;
  let items = [];
  if (r.type === 'conn') {
    items = [
      connected ? { label: 'Disconnect', run: () => disconnect(id) } : { label: 'Connect', run: () => connect(id) },
      { label: 'New SQL script', run: () => openEditor({ connId: id }) },
      '-',
      connected && !meta?.hasDatabases && { label: 'ER diagram', run: () => openEr({ connId: id, ctx: {} }) },
      connected && meta?.sessions && { label: 'Sessions', run: () => openTool('sessions', id) },
      connected && meta?.users && { label: 'Users and privileges', run: () => openTool('users', id, meta.defaultDb) },
      connected && { label: 'Backup / Restore', run: () => openTool('backup', id) },
      connected && { label: 'Monitor', run: () => openTool('monitor', id) },
      { label: 'Transfer data…', run: () => openTool('transfer', id, meta?.hasDatabases ? meta.defaultDb : undefined) },
      { label: 'Compare…', run: () => openTool('compare', id, meta?.hasDatabases ? meta.defaultDb : undefined) },
      { label: 'Migrations', run: () => openTool('migrations', id, meta?.hasDatabases ? meta.defaultDb : undefined) },
      { label: 'Tasks', run: () => openTool('tasks') },
      connected && meta?.canCreateDatabase && !ro && { label: 'Create database…', run: () => createContainer(id, 'createDatabase') },
      connected && { label: 'Refresh', hint: 'F5', run: () => refreshNode(r) },
      connected && '-',
      { label: 'Edit connection…', run: () => connectionDialog(c) },
      { label: 'Duplicate', run: () => req('POST', `/api/sql/connections/${id}/duplicate`).then(refreshState).catch((err) => toast(err.message, 'error')) },
      { label: 'Delete…', danger: true, run: () => deleteConnection(c) },
    ];
  } else if (r.type === 'database') {
    items = [
      { label: 'New SQL script', run: () => openEditor({ connId: id, db: r.ctx.db }) },
      !meta?.hasSchemas && { label: 'ER diagram', run: () => openEr({ connId: id, ctx: r.ctx }) },
      !meta?.hasSchemas && !ro && { label: 'New table…', run: () => openTable({ connId: id, ctx: r.ctx, create: true }) },
      { label: 'Backup / Restore', run: () => openTool('backup', id, r.ctx.db) },
      { label: 'Transfer data…', run: () => openTool('transfer', id, r.ctx.db) },
      { label: 'Compare…', run: () => openTool('compare', id, r.ctx.db) },
      { label: 'Migrations', run: () => openTool('migrations', id, r.ctx.db) },
      meta?.users && meta.kind === 'mssql' && { label: 'Users and privileges', run: () => openTool('users', id, r.ctx.db) },
      meta?.canCreateSchema && !ro && { label: 'Create schema…', run: () => createContainer(id, 'createSchema', r.ctx.db) },
      { label: 'Refresh', hint: 'F5', run: () => refreshNode(r) },
      !ro && '-',
      !ro && { label: 'Drop database…', danger: true, run: () => dropObject({ ...r, type: 'database' }) },
    ];
  } else if (r.type === 'schema') {
    items = [
      { label: 'New SQL script', run: () => openEditor({ connId: id, db: r.ctx.db, text: meta.kind === 'postgres' ? `SET search_path TO "${r.ctx.schema}";\n\n` : '' }) },
      { label: 'ER diagram', run: () => openEr({ connId: id, ctx: r.ctx }) },
      !ro && { label: 'New table…', run: () => openTable({ connId: id, ctx: r.ctx, create: true }) },
      { label: 'Transfer data…', run: () => openTool('transfer', id, r.ctx.db, r.ctx.schema) },
      { label: 'Compare…', run: () => openTool('compare', id, r.ctx.db, r.ctx.schema) },
      { label: 'Refresh', hint: 'F5', run: () => refreshNode(r) },
      !ro && '-',
      !ro && { label: 'Drop schema…', danger: true, run: () => dropObject({ ...r, type: 'schema' }) },
    ];
  } else if (r.type === 'group') {
    items = [
      r.group === 'tables' && !ro && { label: 'New table…', run: () => openTable({ connId: id, ctx: r.ctx, create: true }) },
      r.group === 'tables' && !ro && { label: 'Select tables (truncate / drop)…', run: () => openTables(id, r.ctx) },
      { label: 'Refresh', hint: 'F5', run: () => refreshNode(r) },
    ];
  } else if (r.type === 'table' || r.type === 'view') {
    const qn = qualified(meta, r.ctx);
    items = [
      { label: 'Open data', run: () => openTable({ connId: id, ctx: r.ctx, objectKind: r.type, view: 'data' }) },
      r.type === 'table' && { label: 'Edit structure', run: () => openTable({ connId: id, ctx: r.ctx, objectKind: r.type, view: 'structure' }) },
      { label: 'View DDL', run: () => openTable({ connId: id, ctx: r.ctx, objectKind: r.type, view: 'ddl' }) },
      { label: 'New script: SELECT', run: () => openEditor({ connId: id, db: r.ctx.db, text: `SELECT *\nFROM ${qn}\n${meta.kind === 'mssql' ? '' : 'LIMIT 100'};\n`.replace('\n;', ';') }) },
      '-',
      { label: 'Export…', run: () => exportDialog({ connId: id, db: r.ctx.db, source: { table: r.ctx }, name: r.ctx.name }) },
      r.type === 'table' && !ro && { label: 'Import CSV…', run: () => importInto(r) },
      r.type === 'table' && !ro && { label: 'Generate fake data…', run: () => openFake(id, r.ctx) },
      { label: 'Copy name', run: () => copyText(qn) },
      { label: 'Refresh', hint: 'F5', run: () => refreshNode(r) },
      !ro && '-',
      r.type === 'table' && !ro && { label: 'Truncate…', danger: true, run: () => truncateTable(r) },
      !ro && { label: `Drop ${r.type}…`, danger: true, hint: 'Del', run: () => dropObject(r) },
    ];
  } else if (['procedure', 'function', 'sequence', 'trigger'].includes(r.type)) {
    items = [{ label: 'View DDL', run: () => openObject(r) }, { label: 'Copy name', run: () => copyText(r.item.name) }, !ro && '-', !ro && { label: `Drop ${r.type}…`, danger: true, run: () => dropObject(r) }];
  } else if (r.type === 'column') {
    items = [{ label: 'Copy name', run: () => copyText(r.column) }];
  }
  contextMenu(x, y, items);
}

function qualified(meta, ctx) {
  const q = meta.kind === 'mysql' ? (n) => `\`${n.replace(/`/g, '``')}\`` : meta.kind === 'mssql' ? (n) => `[${n.replace(/]/g, ']]')}]` : (n) => `"${n.replace(/"/g, '""')}"`;
  const plain = (n) => (/^[a-z_][a-z0-9_]*$/.test(n) || (meta.kind !== 'postgres' && /^[A-Za-z_][A-Za-z0-9_]*$/.test(n)) ? n : q(n));
  return [meta.hasSchemas ? ctx.schema : null, ctx.name].filter(Boolean).map(plain).join('.');
}

async function importInto(r) {
  try {
    const info = await req('GET', `${base(r.conn.id)}/table?${qs(r.ctx)}`);
    importDialog({ connId: r.conn.id, ...r.ctx, table: r.ctx.name, columns: info.columns.filter((c) => !c.generated), onDone: () => refreshNode(r) });
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function dropObject(r) {
  const ctx = { ...r.ctx, args: r.item?.args, table: r.item?.table, info: r.item?.info };
  const body = { action: 'drop', kind: r.type, ctx };
  try {
    const { statements } = await req('POST', `${base(r.conn.id)}/object`, body);
    const what = r.type === 'database' ? r.ctx.db : r.type === 'schema' ? r.ctx.schema : r.ctx.name;
    const prod = r.conn.env === 'prod';
    const yes = await confirmStatements({ title: `Drop ${r.type}`, intro: `<b>${esc(what)}</b>${r.type === 'table' || r.type === 'database' || r.type === 'schema' ? ' and everything in it' : ''} will be gone for good${prod ? ` from <b>${esc(r.conn.name)}</b>, a production connection` : ''}.`, statements, label: `Drop ${r.type}`, kind: 'danger' });
    if (!yes) return;
    await req('POST', `${base(r.conn.id)}/object`, { ...body, apply: true });
    toast(`Dropped ${what}`, 'ok');
    // tabs of what is gone are closed
    for (const tab of tabs.filter((t) => t.connId === r.conn.id && t.kind === 'table' && !t.create && (r.type === 'database' ? t.ctx.db === r.ctx.db : r.type === 'schema' ? t.ctx.db === r.ctx.db && t.ctx.schema === r.ctx.schema : t.matches(r.conn.id, r.ctx, r.type)))) removeTab(tab.id);
    structureChanged(r.conn.id);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function truncateTable(r) {
  const body = { action: 'truncate', kind: 'table', ctx: r.ctx };
  try {
    const { statements } = await req('POST', `${base(r.conn.id)}/object`, body);
    if (!(await confirmStatements({ title: 'Truncate table', intro: `Every row of <b>${esc(r.ctx.name)}</b> is deleted. The table itself stays.`, statements, label: 'Delete all rows', kind: 'danger' }))) return;
    await req('POST', `${base(r.conn.id)}/object`, { ...body, apply: true });
    toast(`${r.ctx.name} is empty now`, 'ok');
    structureChanged(r.conn.id);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function createContainer(id, action, db) {
  const what = action === 'createDatabase' ? 'database' : 'schema';
  const done = await openDialog({
    title: `Create ${what}`,
    html: `<label class="field"><span>Name</span><input name="name" required spellcheck="false" autocomplete="off" /></label>`,
    buttons: [{ label: 'Create', value: 'go', kind: 'primary' }],
    setup: (dialog) => dialog.querySelector('[name=name]').focus(),
    submit: async (button, dialog) => {
      const name = dialog.querySelector('[name=name]').value.trim();
      if (!name) throw new Error('Type a name.');
      await req('POST', `${base(id)}/object`, { action, ctx: action === 'createDatabase' ? { db: name } : { db, schema: name }, apply: true });
      return name;
    },
  });
  if (!done) return;
  toast(`Created ${what} ${done}`, 'ok');
  structureChanged(id);
}

// After anything that changes structure: forget what the tree and the autocomplete knew about that connection.
function structureChanged(id) {
  forget(`dbs|${id}`);
  forget(`sch|${id}|`);
  forget(`obj|${id}|`);
  forget(`tbl|${id}|`);
  for (const key of [...completions.keys()]) if (key.startsWith(`${id}|`)) completions.delete(key);
  renderTree();
}

// ---------- connecting ----------

async function askPassword(conn, note = '') {
  const answer = ask({
    title: `Password for ${conn.name}`,
    html: `${note ? `<p class="form-error">${esc(note)}</p>` : ''}<p class="muted">${esc(conn.user || 'user')}@${esc(conn.host)} · kept in memory by the Neximus server until you disconnect.</p>`,
    input: { label: 'Password' },
    buttons: [{ label: 'Connect', value: 'ok', kind: 'primary' }],
  });
  const field = $('files-dialog-input');
  field.type = 'password';
  const r = await answer;
  field.type = 'text';
  field.value = '';
  return r ? r.value : null;
}

function connect(id) {
  const conn = connection(id);
  if (!conn) return Promise.resolve(false);
  if (conn.status.state === 'connected') return Promise.resolve(true);
  if (connecting.has(id)) return connecting.get(id);
  const run = (async () => {
    let password;
    let trustHostKey;
    if (!isFileKind(conn.kind) && !conn.savePassword) {
      password = await askPassword(conn);
      if (password === null) return false;
    }
    for (;;) {
      try {
        const status = await req('POST', `${base(id)}/connect`, { password, trustHostKey });
        const live = connection(id);
        if (live) live.status = status;
        metas.set(id, normMeta(await req('GET', `${base(id)}/meta`)));
        refreshState();
        currentConn = id;
        remember('neximus.sqlConn', id);
        toggle(`c|${id}`, true);
        renderAll();
        toast(`Connected to ${conn.name}`, 'ok');
        return true;
      } catch (err) {
        if (err.data?.hostKey) {
          if (await confirmHostKey(null, err.data.hostKey)) {
            trustHostKey = err.data.hostKey.fingerprint;
            continue;
          }
          return false;
        }
        if (err.status === 401 && !isFileKind(conn.kind)) {
          password = await askPassword(conn, err.message);
          if (password === null) return false;
          continue;
        }
        toast(err.message, 'error');
        return false;
      }
    }
  })().finally(() => {
    connecting.delete(id);
    renderAll();
  });
  connecting.set(id, run);
  return run;
}

async function disconnect(id) {
  const busy = tabs.filter((t) => t.connId === id && t.dirty);
  if (busy.length && !(await confirmAction({ title: 'Disconnect', html: `<p>${busy.map((t) => `<b>${esc(t.title)}</b>`).join(', ')} ${busy.length === 1 ? 'has' : 'have'} unsaved changes. Open transactions are rolled back.</p>`, label: 'Disconnect' }))) return;
  try {
    await req('POST', `${base(id)}/disconnect`);
    refreshState();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function deleteConnection(c) {
  if (!(await confirmAction({ title: 'Delete connection', html: `<p>Delete the connection <b>${esc(c.name)}</b>? Its query history goes with it. The database itself is not touched.</p>`, label: 'Delete' }))) return;
  try {
    for (const tab of tabs.filter((t) => t.connId === c.id && t.kind !== 'sql')) removeTab(tab.id);
    await req('DELETE', `/api/sql/connections/${c.id}`);
    toast('Connection deleted', 'ok');
    refreshState();
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- the connection dialog ----------

async function connectionDialog(conn = null, folder = '') {
  const servers = await sshServers();
  const v = (key, fallback = '') => esc(conn?.[key] ?? fallback);
  const serverOptions = (pick, none) => `<option value="">${none}</option>${servers.map((s) => `<option value="${s.id}" ${pick === s.id ? 'selected' : ''}>${esc(s.name)} (${esc(s.username ? `${s.username}@` : '')}${esc(s.host)})</option>`).join('')}`;
  const folders = [...new Set(app.state.connections.map((c) => c.folder).filter(Boolean))];
  let vaultRow = null; // "From the Vault…" beside user and password (linked after the save)
  return openDialog({
    title: conn ? 'Edit connection' : 'Add connection',
    width: 'mid',
    html: `
      <div class="grid-2">
        <label class="field"><span>Database type</span>
          <select name="kind" ${conn ? 'disabled' : ''}>${Object.entries(KINDS).map(([k, label]) => `<option value="${k}" ${conn?.kind === k ? 'selected' : ''}>${label}</option>`).join('')}</select></label>
        <label class="field"><span>Name (optional)</span>
          <div class="input-row"><input name="name" maxlength="40" value="${v('name')}" placeholder="e.g. shop production" /><input type="color" name="color" class="color-mini" value="${v('color', '#38bdf8')}" title="Colour" /></div></label>
      </div>
      <div data-url hidden>
        <label class="field"><span>URL</span><input name="url" value="${conn?.kind === 'libsql' ? v('host') : ''}" placeholder="libsql://mydb-me.turso.io or http://127.0.0.1:8080" spellcheck="false" autocomplete="off" /></label>
        <label class="field"><span>Auth token (empty for a server without tokens)</span><input name="token" type="password" autocomplete="new-password" placeholder="${conn?.hasPassword ? '(saved - leave empty to keep it)' : ''}" /></label>
      </div>
      <div data-net>
        <div class="grid-host">
          <label class="field"><span>Host</span><input name="host" value="${conn?.kind === 'libsql' ? '' : v('host')}" placeholder="localhost or db.example.com" spellcheck="false" autocomplete="off" /></label>
          <label class="field"><span>Port</span><input name="port" value="${v('port')}" inputmode="numeric" autocomplete="off" /></label>
        </div>
        <div class="grid-2">
          <label class="field"><span>User</span><input name="user" value="${v('user')}" spellcheck="false" autocomplete="off" /></label>
          <label class="field"><span>Password</span><input name="password" type="password" autocomplete="new-password" placeholder="${conn?.hasPassword ? '(saved - leave empty to keep it)' : ''}" /></label>
        </div>
        <div class="grid-2">
          <label class="field"><span>Database (optional)</span><input name="database" value="${v('database')}" placeholder="the one to open first" spellcheck="false" autocomplete="off" /></label>
          <label class="field"><span>Encryption (TLS)</span>
            <select name="ssl">
              <option value="off" ${conn?.ssl === 'off' ? 'selected' : ''}>Off</option>
              <option value="require" ${conn?.ssl === 'require' ? 'selected' : ''}>On, without checking the certificate</option>
              <option value="verify" ${conn?.ssl === 'verify' ? 'selected' : ''}>On, and the certificate must be valid</option>
            </select></label>
        </div>
        <div class="grid-2" data-tls hidden>
          <label class="field"><span>CA certificate (file on the server)</span><input name="sslCa" value="${v('sslCa')}" spellcheck="false" placeholder="/etc/ssl/db-ca.pem" /></label>
          <label class="field"><span>Client certificate</span><input name="sslCert" value="${v('sslCert')}" spellcheck="false" /></label>
          <label class="field"><span>Client key</span><input name="sslKey" value="${v('sslKey')}" spellcheck="false" /></label>
        </div>
        <div class="grid-2" data-tunnel>
          <label class="field"><span>Reach it through an SSH tunnel</span><select name="sshServerId">${serverOptions(conn?.sshServerId, 'No tunnel: connect directly')}</select></label>
          <label class="field" data-jump><span>Through a jump server first</span><select name="sshJumpServerId">${serverOptions(conn?.sshJumpServerId, 'No jump server')}</select></label>
        </div>
        <p class="hint" data-tunnel-hint hidden>Host and port are then seen from that SSH server: a database on the server itself is <code>127.0.0.1</code>. The SSH servers are the ones saved in the SSH menu.</p>
      </div>
      <label class="check small" data-save><input type="checkbox" name="savePassword" ${conn?.savePassword === false ? '' : 'checked'} /> Save the password (encrypted on the server). Off: ask each time I connect.</label>
      <div data-file hidden>
        <label class="field"><span>Database file on the server</span><input name="file" value="${v('file')}" placeholder="/home/me/data/app.db" spellcheck="false" autocomplete="off" /></label>
        <label class="check small"><input type="checkbox" name="createIfMissing" ${conn?.createIfMissing === false ? '' : 'checked'} /> Create the file if it is missing</label>
        <p class="hint" data-duck hidden>DuckDB: <code>:memory:</code> opens a database that lives until you disconnect.</p>
      </div>
      <div class="grid-2">
        <label class="field"><span>Kind of data</span>
          <select name="env">
            <option value="dev" ${conn?.env === 'dev' ? 'selected' : ''}>Development</option>
            <option value="test" ${conn?.env === 'test' ? 'selected' : ''}>Test</option>
            <option value="prod" ${conn?.env === 'prod' ? 'selected' : ''}>Production (asks before destructive statements)</option>
          </select></label>
        <label class="field"><span>Folder (optional, a/b nests)</span><input name="folder" value="${esc(conn?.folder ?? folder)}" list="sql-folder-list" spellcheck="false" /></label>
        <datalist id="sql-folder-list">${folders.map((f) => `<option value="${esc(f)}"></option>`).join('')}</datalist>
      </div>
      <label class="check small"><input type="checkbox" name="readOnly" ${conn?.readOnly ? 'checked' : ''} /> Read-only: never change anything</label>
      <label class="check small"><input type="checkbox" name="autoReconnect" ${conn?.autoReconnect === false ? '' : 'checked'} /> Reconnect automatically when the connection is lost</label>
      <p class="sql-test" data-test></p>`,
    buttons: [{ label: conn ? 'Save' : 'Add connection', value: 'save', kind: 'primary' }, { label: 'Test connection', value: 'test' }],
    setup(dialog) {
      const f = (n) => dialog.querySelector(`[name=${n}]`);
      let colorTouched = Boolean(conn);
      f('color').addEventListener('input', () => (colorTouched = true));
      const sync = () => {
        const kind = f('kind').value;
        const file = isFileKind(kind);
        const url = kind === 'libsql';
        dialog.querySelector('[data-net]').hidden = file || url;
        dialog.querySelector('[data-url]').hidden = !url;
        dialog.querySelector('[data-file]').hidden = !file;
        dialog.querySelector('[data-duck]').hidden = kind !== 'duckdb';
        dialog.querySelector('[data-save]').hidden = file;
        dialog.querySelector('[data-tls]').hidden = f('ssl').value === 'off' || kind === 'clickhouse';
        dialog.querySelector('[data-jump]').hidden = !f('sshServerId').value;
        f('port').placeholder = String(PORTS[kind] ?? '');
        if (!colorTouched) f('color').value = KIND_COLORS[kind] ?? '#38bdf8';
        dialog.querySelector('[data-tunnel-hint]').hidden = !f('sshServerId').value;
      };
      dialog.addEventListener('change', sync);
      vaultRow = vaultLoginRow({ anchor: f('user').closest('.grid-2'), collection: 'databases', userInput: f('user'), passwordInputs: [f('password')] });
      vaultRow.load(conn);
      sync();
      (conn ? f('name') : f('kind')).focus();
    },
    async submit(button, dialog) {
      const f = (n) => dialog.querySelector(`[name=${n}]`);
      const kind = f('kind').value;
      const url = kind === 'libsql';
      const body = {
        kind,
        name: f('name').value,
        color: f('color').value,
        host: url ? f('url').value : f('host').value,
        port: url ? '' : f('port').value,
        user: f('user').value,
        password: (url ? f('token').value : f('password').value) || undefined,
        savePassword: f('savePassword').checked,
        database: f('database').value,
        ssl: f('ssl').value,
        sslCa: f('sslCa').value,
        sslCert: f('sslCert').value,
        sslKey: f('sslKey').value,
        sshServerId: f('sshServerId').value,
        sshJumpServerId: f('sshServerId').value ? f('sshJumpServerId').value : '',
        file: f('file').value,
        createIfMissing: f('createIfMissing').checked,
        env: f('env').value,
        folder: f('folder').value,
        readOnly: f('readOnly').checked,
        autoReconnect: f('autoReconnect').checked,
      };
      if (button === 'test') {
        const out = dialog.querySelector('[data-test]');
        out.className = 'sql-test';
        out.textContent = 'Connecting...';
        let trustHostKey;
        for (;;) {
          try {
            const res = await req('POST', '/api/sql/test', { ...body, id: conn?.id, trustHostKey });
            out.className = 'sql-test ok';
            out.textContent = `Connected${res.tunnel ? ` through ${res.tunnel}` : ''}: ${KINDS[body.kind].split(' /')[0]} ${res.version}`;
            return false;
          } catch (err) {
            if (err.data?.hostKey && (await confirmHostKey(null, err.data.hostKey))) {
              trustHostKey = err.data.hostKey.fingerprint;
              continue;
            }
            out.className = 'sql-test bad';
            out.textContent = err.data?.hostKey ? 'Not connected: the SSH server\'s host key was not trusted.' : err.message;
            return false;
          }
        }
      }
      const saved = conn ? await req('PUT', `/api/sql/connections/${conn.id}`, body) : await req('POST', '/api/sql/connections', body);
      if (!isFileKind(kind) && !url) await vaultRow?.commit(saved.id);
      toast(conn ? `Saved ${saved.name}` : `Added ${saved.name}`, 'ok');
      refreshState();
      return saved;
    },
  });
}

// ---------- tabs ----------

function renderTabs() {
  if (!built) return;
  const bar = $('sql-tabs');
  bar.innerHTML =
    tabs
      .map((t) => {
        const c = connection(t.connId);
        const mark = t.kind === 'sql' ? '' : t.kind === 'table' ? (t.create ? '+ ' : '') : '';
        return `<button class="sql-tab ${t.id === activeId ? 'active' : ''} ${t.kind}" data-id="${t.id}" title="${esc(t.title)}${c ? ` · ${esc(c.name)}` : ''}"><span class="type-dot" style="--c:${c?.color ?? '#64748b'}"></span><span class="sql-tab-title">${mark}${esc(t.title)}${t.dirty ? ' *' : ''}</span><span class="sql-tab-x" data-close title="Close (middle click)">×</span></button>`;
      })
      .join('') + '<button class="sql-tab new" data-new title="New SQL script">+</button>';
  $('sql-welcome').hidden = tabs.length > 0;
  if (!tabs.length) renderWelcome();
  bar.querySelector('.sql-tab.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
}

function renderWelcome() {
  const n = app.state.connections.length;
  $('sql-welcome').innerHTML = `
    <b>SQL</b>
    <p>${n ? 'Double-click a connection to connect, a table to open its data, or start a script.' : 'Add a connection to a MySQL / MariaDB, PostgreSQL, SQLite, SQL Server, DuckDB, ClickHouse, CockroachDB, TiDB or libSQL database.'}</p>
    <div class="sql-welcome-actions">
      ${n ? '<button class="btn primary" data-w="script">New SQL script</button>' : ''}
      <button class="btn ${n ? '' : 'primary'}" data-w="add">+ Connection</button>
      ${n ? '<button class="btn" data-w="tasks">Tasks</button>' : ''}
    </div>
    <p class="muted">Ctrl+Enter runs the statement at the cursor · Alt+X runs the whole script · Ctrl+Space completes names</p>`;
}

function addTab(tab, activate = true) {
  tabs.push(tab);
  tab.el.hidden = true;
  $('sql-panes').append(tab.el);
  if (activate) activateTab(tab.id);
  else renderTabs();
  persistTabs();
  return tab;
}

function activateTab(id) {
  const next = tabs.find((t) => t.id === id);
  if (!next) return;
  const prev = tabs.find((t) => t.id === activeId);
  if (prev && prev !== next) {
    prev.el.hidden = true;
    prev.hide();
  }
  activeId = id;
  next.el.hidden = false;
  if (next.connId && next.connId !== currentConn) {
    currentConn = next.connId;
    if (sideView === 'history') loadHistory();
  }
  renderTabs();
  if (visible) next.show();
  persistTabs();
}

function removeTab(id) {
  const at = tabs.findIndex((t) => t.id === id);
  if (at < 0) return;
  const [tab] = tabs.splice(at, 1);
  tab.hide();
  tab.el.remove();
  if (activeId === id) {
    activeId = null;
    const next = tabs[Math.min(at, tabs.length - 1)];
    if (next) activateTab(next.id);
  }
  renderTabs();
  persistTabs();
}

async function closeTab(id) {
  const tab = tabs.find((t) => t.id === id);
  if (!tab) return;
  if (await tab.close()) removeTab(id);
}

function wireTabs() {
  const bar = $('sql-tabs');
  bar.addEventListener('click', (e) => {
    if (e.target.closest('[data-new]')) return openEditor({ connId: currentConn && connection(currentConn) ? currentConn : app.state.connections[0]?.id });
    const tab = e.target.closest('.sql-tab[data-id]');
    if (!tab) return undefined;
    if (e.target.closest('[data-close]')) return closeTab(tab.dataset.id);
    return activateTab(tab.dataset.id);
  });
  bar.addEventListener('auxclick', (e) => {
    const tab = e.target.closest('.sql-tab[data-id]');
    if (tab && e.button === 1) closeTab(tab.dataset.id);
  });
  bar.addEventListener('contextmenu', (e) => {
    const tab = e.target.closest('.sql-tab[data-id]');
    if (!tab) return;
    e.preventDefault();
    const id = tab.dataset.id;
    contextMenu(e.clientX, e.clientY, [
      { label: 'Close', run: () => closeTab(id) },
      { label: 'Close the others', run: async () => { for (const t of tabs.filter((x) => x.id !== id)) await closeTab(t.id); } },
      { label: 'Close all', run: async () => { for (const t of [...tabs]) await closeTab(t.id); } },
    ]);
  });
  $('sql-panes').addEventListener('click', (e) => {
    const w = e.target.closest('[data-w]')?.dataset.w;
    if (w === 'add') connectionDialog();
    else if (w === 'tasks') openTool('tasks');
    else if (w === 'script') openEditor({ connId: currentConn && connection(currentConn) ? currentConn : app.state.connections[0]?.id });
  });
}

let persistTimer = null;
function persistTabs() {
  clearTimeout(persistTimer);
  persistTimer = setTimeout(() => {
    remember(TABS_KEY, JSON.stringify({ tabs: tabs.map((t) => t.state()).filter(Boolean), active: activeId }));
  }, 400);
}

// Editor tabs come back after a reload, with their text.
function restoreTabs() {
  let saved;
  try {
    saved = JSON.parse(recall(TABS_KEY) ?? 'null');
  } catch {
    saved = null;
  }
  for (const s of saved?.tabs ?? []) {
    if (s.kind !== 'sql') continue;
    const n = /^Script (\d+)$/.exec(s.title ?? '');
    if (n) EditorTab.count = Math.max(EditorTab.count, Number(n[1]));
    addTab(new EditorTab(s), false);
  }
  const active = tabs.find((t) => t.id === saved?.active) ?? tabs[0];
  if (active) activateTab(active.id);
  renderTabs();
}

function openEditor({ connId, db, text = '', title, script } = {}) {
  build();
  return addTab(new EditorTab({ connId: connId ?? currentConn ?? app.state.connections[0]?.id ?? null, db, text, title, script }));
}

function openTable({ connId, ctx, objectKind = 'table', view = null, create = false, extra = {} }) {
  const existing = !create && tabs.find((t) => t.kind === 'table' && t.matches(connId, ctx, objectKind));
  if (existing) {
    activateTab(existing.id);
    if (view) existing.showView(view);
    return existing;
  }
  return addTab(new TableTab({ connId, ctx, objectKind, view, create, extra }));
}

function openEr({ connId, ctx }) {
  const existing = tabs.find((t) => t.kind === 'er' && t.matches(connId, ctx));
  if (existing) return activateTab(existing.id);
  return addTab(new ErTab({ connId, ctx }));
}

function openTool(kind, connId, db, schema) {
  build();
  const existing = tabs.find((t) => t.kind === kind && (kind === 'tasks' || t.connId === connId) && (kind !== 'users' || (t.db ?? '') === (db ?? '')));
  if (existing) {
    if (kind === 'backup' && db) existing.db = db;
    return activateTab(existing.id);
  }
  if (kind === 'tasks') return addTab(new TasksTab());
  const Extra = { transfer: TransferTab, compare: CompareTab, migrations: MigrationsTab, monitor: MonitorTab }[kind];
  if (Extra) return addTab(new Extra({ connId, db, schema }));
  const Tab = { sessions: SessionsTab, users: UsersTab, backup: BackupTab }[kind];
  return addTab(new Tab({ id: `${kind}-${Date.now().toString(36)}`, connId, db }));
}

// The Tables tab of a database / schema: several tables truncated or dropped at once (web/js/sql-bulk.js).
function openTables(connId, ctx) {
  build();
  const existing = tabs.find((t) => t.kind === 'tables' && t.matches(connId, ctx));
  if (existing) return activateTab(existing.id);
  return addTab(new TablesTab({ connId, ctx }));
}

function openFake(connId, ctx) {
  const existing = tabs.find((t) => t.kind === 'fake' && t.matches(connId, ctx));
  if (existing) return activateTab(existing.id);
  return addTab(new FakeTab({ connId, ctx }));
}

// ---------- scripts and history lists ----------

async function loadScripts() {
  try {
    scripts = await req('GET', '/api/sql/scripts');
  } catch (err) {
    scripts = [];
    toast(err.message, 'error');
  }
  renderSide();
}

async function loadHistory() {
  const id = currentConn && connection(currentConn) ? currentConn : app.state.connections[0]?.id;
  if (!id) {
    history = null;
    return renderSide();
  }
  try {
    history = { connId: id, list: await req('GET', `${base(id)}/history`) };
  } catch (err) {
    history = { connId: id, list: [] };
  }
  return renderSide();
}

function renderSide() {
  if (!built) return;
  for (const b of $('sql-sidetabs').children) b.classList.toggle('active', b.dataset.side === sideView);
  $('sql-tree').hidden = sideView !== 'tree';
  $('sql-scripts').hidden = sideView !== 'scripts';
  $('sql-history').hidden = sideView !== 'history';
  $('sql-saved').hidden = sideView !== 'saved';
  $('sql-search').placeholder = sideView === 'tree' ? 'Filter tables, views...  ( / )' : sideView === 'scripts' ? 'Filter scripts...  ( / )' : sideView === 'saved' ? 'Filter saved queries...  ( / )' : 'Filter the history...  ( / )';
  if (sideView === 'tree') renderTree();
  else if (sideView === 'saved') {
    const list = (saved ?? []).filter((q) => !filter || `${q.name} ${q.folder} ${q.sql}`.toLowerCase().includes(filter));
    const groups = new Map();
    for (const q of list) {
      const g = q.folder || (q.connId ? connection(q.connId)?.name ?? 'Other' : 'Any connection');
      if (!groups.has(g)) groups.set(g, []);
      groups.get(g).push(q);
    }
    $('sql-saved').innerHTML =
      '<div class="sql-list-bar"><button class="btn tiny" data-act="sreload">Refresh</button><span class="muted">Save a query from the editor (★)</span></div>' +
      (saved === null
        ? '<p class="muted">Loading...</p>'
        : list.length
          ? [...groups].map(([g, qs2]) => `<div class="sql-saved-group">${esc(g)}</div>${qs2.map((q) => `<div class="sql-item" data-saved="${q.id}"><b class="ellipsis">${q.favorite ? '★ ' : ''}${esc(q.name)}</b><code class="ellipsis">${esc(q.sql.replace(/\s+/g, ' ').slice(0, 120))}</code></div>`).join('')}`).join('')
          : `<div class="empty">${saved.length ? 'Nothing matches.' : 'No saved queries yet.'}</div>`);
  } else if (sideView === 'scripts') {
    const list = (scripts ?? []).filter((s) => !filter || s.name.toLowerCase().includes(filter));
    $('sql-scripts').innerHTML =
      '<div class="sql-list-bar"><button class="btn tiny primary" data-act="new">+ New script</button><button class="btn tiny" data-act="reload">Refresh</button></div>' +
      (scripts === null
        ? '<p class="muted">Loading...</p>'
        : list.length
          ? list.map((s) => `<div class="sql-item" data-script="${esc(s.name)}"><b class="ellipsis">${esc(s.name)}</b><span class="muted">${formatBytes(s.size)} · ${when(s.mtime)}</span></div>`).join('')
          : `<div class="empty">${scripts.length ? 'No script matches.' : 'No saved scripts yet.<br />Write a script and click <b>Save as…</b> (Ctrl+S).'}</div>`);
  } else {
    const c = history && connection(history.connId);
    const list = (history?.list ?? []).filter((h) => !filter || h.sql.toLowerCase().includes(filter));
    $('sql-history').innerHTML =
      `<div class="sql-list-bar"><select data-hconn title="Connection">${app.state.connections.map((x) => `<option value="${x.id}" ${x.id === history?.connId ? 'selected' : ''}>${esc(x.name)}</option>`).join('')}</select><button class="btn tiny" data-act="hreload">Refresh</button><button class="btn tiny danger" data-act="hclear" ${history?.list.length ? '' : 'disabled'}>Clear</button></div>` +
      (!c
        ? '<div class="empty">No connection yet.</div>'
        : list.length
          ? list
              .map((h, i) => `<div class="sql-item hist ${h.ok ? '' : 'bad'}" data-hist="${i}" title="${esc(h.error ?? '')}"><code>${esc(h.sql.replace(/\s+/g, ' ').slice(0, 200))}</code><span class="muted">${when(h.at)} · ${formatMs(h.ms)}${h.db ? ` · ${esc(h.db)}` : ''}${h.ok ? (h.affected != null ? ` · ${h.affected} affected` : h.rows ? ` · ${h.rows} rows` : '') : ' · failed'}</span></div>`)
              .join('')
          : `<div class="empty">${history.list.length ? 'Nothing matches.' : 'Statements you run on this connection show up here.'}</div>`);
    $('sql-history').dataset.filtered = JSON.stringify(list.map((h) => history.list.indexOf(h)));
  }
}

async function loadSaved() {
  try {
    saved = await req('GET', '/api/sql/saved');
  } catch (err) {
    saved = [];
    toast(err.message, 'error');
  }
  renderSide();
}

async function openSaved(q) {
  const sql = await fillParams(q);
  if (sql === null) return;
  req('PUT', `/api/sql/saved/${q.id}`, { used: true }).catch(() => {});
  const active = tabs.find((t) => t.id === activeId);
  if (active?.kind === 'sql' && (!q.connId || active.connId === q.connId)) active.insert(sql);
  else openEditor({ connId: q.connId || currentConn || undefined, text: `${sql}\n`, title: q.name });
}

function wireLists() {
  $('sql-saved').addEventListener('click', (e) => {
    if (e.target.closest('[data-act=sreload]')) return loadSaved();
    const q = saved?.find((x) => x.id === e.target.closest('[data-saved]')?.dataset.saved);
    if (q) openSaved(q);
    return undefined;
  });
  $('sql-saved').addEventListener('contextmenu', (e) => {
    const q = saved?.find((x) => x.id === e.target.closest('[data-saved]')?.dataset.saved);
    if (!q) return;
    e.preventDefault();
    contextMenu(e.clientX, e.clientY, [
      { label: 'Open', run: () => openSaved(q) },
      { label: q.favorite ? 'Not a favourite' : 'Favourite', run: () => req('PUT', `/api/sql/saved/${q.id}`, { favorite: !q.favorite }).then(loadSaved) },
      { label: 'Edit…', run: () => saveQueryDialog({ connId: q.connId || currentConn, sql: q.sql, existing: q }).then((r) => r && loadSaved()) },
      { label: 'Delete…', danger: true, run: async () => (await confirmAction({ title: 'Delete saved query', html: `<p>Delete <b>${esc(q.name)}</b>?</p>`, label: 'Delete' })) && req('DELETE', `/api/sql/saved/${q.id}`).then(loadSaved) },
    ]);
  });
  $('sql-scripts').addEventListener('click', async (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (act === 'new') return openEditor({});
    if (act === 'reload') return loadScripts();
    const item = e.target.closest('[data-script]');
    if (item) openScript(item.dataset.script);
    return undefined;
  });
  $('sql-scripts').addEventListener('contextmenu', (e) => {
    const item = e.target.closest('[data-script]');
    if (!item) return;
    e.preventDefault();
    const name = item.dataset.script;
    contextMenu(e.clientX, e.clientY, [
      { label: 'Open', run: () => openScript(name) },
      { label: 'Rename…', run: () => renameScript(name) },
      { label: 'Delete…', danger: true, run: () => deleteScript(name) },
    ]);
  });
  $('sql-history').addEventListener('click', async (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (act === 'hreload') return loadHistory();
    if (act === 'hclear') {
      if (!(await confirmAction({ title: 'Clear history', html: `<p>Forget every statement that was run on <b>${esc(connection(history.connId)?.name ?? '')}</b>?</p>`, label: 'Clear' }))) return undefined;
      await req('DELETE', `${base(history.connId)}/history`).catch((err) => toast(err.message, 'error'));
      return loadHistory();
    }
    const item = e.target.closest('[data-hist]');
    if (!item) return undefined;
    const h = history.list[JSON.parse($('sql-history').dataset.filtered)[Number(item.dataset.hist)]];
    if (!h) return undefined;
    // into the open editor of that connection, else a new one
    const active = tabs.find((t) => t.id === activeId);
    if (active?.kind === 'sql' && active.connId === history.connId) active.insert(`${h.sql.replace(/;\s*$/, '')};`);
    else openEditor({ connId: history.connId, db: h.db || undefined, text: `${h.sql.replace(/;\s*$/, '')};\n` });
    return undefined;
  });
  $('sql-history').addEventListener('change', (e) => {
    if (!e.target.matches('[data-hconn]')) return;
    currentConn = e.target.value;
    loadHistory();
  });
}

async function openScript(name) {
  const existing = tabs.find((t) => t.kind === 'sql' && t.script === name);
  if (existing) return activateTab(existing.id);
  try {
    const s = await req('GET', `/api/sql/scripts/${encodeURIComponent(name)}`);
    return openEditor({ text: s.text, script: s.name, title: s.name });
  } catch (err) {
    toast(err.message, 'error');
    return loadScripts();
  }
}

async function renameScript(name) {
  const to = await openDialog({
    title: 'Rename script',
    html: `<label class="field"><span>Name</span><input name="name" value="${esc(name)}" required spellcheck="false" autocomplete="off" /></label>`,
    buttons: [{ label: 'Rename', value: 'go', kind: 'primary' }],
    setup: (dialog) => dialog.querySelector('[name=name]').select(),
    submit: async (button, dialog) => (await req('POST', `/api/sql/scripts/${encodeURIComponent(name)}/rename`, { to: dialog.querySelector('[name=name]').value.trim() })).name,
  });
  if (!to) return;
  tabs.find((t) => t.kind === 'sql' && t.script === name)?.renamed(to);
  renderTabs();
  persistTabs();
  loadScripts();
}

async function deleteScript(name) {
  if (!(await confirmAction({ title: 'Delete script', html: `<p>Delete the saved script <b>${esc(name)}</b>?</p>`, label: 'Delete' }))) return;
  await req('DELETE', `/api/sql/scripts/${encodeURIComponent(name)}`).catch((err) => toast(err.message, 'error'));
  const tab = tabs.find((t) => t.kind === 'sql' && t.script === name);
  if (tab) tab.script = null; // the open text becomes an unsaved script again
  loadScripts();
}

// ---------- what the other modules use ----------

Object.assign(app, {
  connection,
  openTables,
  meta: (id) => metas.get(id) ?? null,
  connect,
  databases: (id) => cache.get(dataKeys.dbs(id))?.data ?? null,
  loadDatabases: (id) =>
    new Promise((resolve, reject) => {
      const entry = ensure(dataKeys.dbs(id), () => req('GET', `${base(id)}/databases`));
      const wait = () => (entry.loading ? setTimeout(wait, 60) : entry.error ? reject(new Error(entry.error)) : resolve(entry.data));
      wait();
    }),
  completion(id, db) {
    const key = `${id}|${db ?? ''}`;
    if (!completions.has(key)) completions.set(key, req('GET', `${base(id)}/completion?${qs({ db })}`).catch((err) => (completions.delete(key), Promise.reject(err))));
    return completions.get(key);
  },
  // names of the tables the tree already knows in that database / schema (for the foreign key form)
  tableNames: (id, ctx) => (cache.get(dataKeys.objects(id, ctx.db, ctx.schema))?.data?.tables ?? []).map((t) => t.name),
  openEditor,
  openTable,
  structureChanged,
  scriptsChanged: () => sideView === 'scripts' && loadScripts(),
  savedChanged: () => sideView === 'saved' && loadSaved(),
  refreshState: () => refreshState(),
  tabChanged(tab, retitle = false) {
    persistTabs();
    if (retitle || tab.dirty !== tab.wasDirty) {
      tab.wasDirty = tab.dirty;
      renderTabs();
    }
  },
});

function renderAll() {
  if (!built) return;
  const live = app.state.connections.filter((c) => c.status.state === 'connected').length;
  $('sql-count').textContent = app.state.connections.length ? String(app.state.connections.length) : '';
  renderSide();
  renderTabs();
  $('sql-live-count').textContent = live ? String(live) : '';
}

// The live list ("sql": connections, jobs, work) comes on /ws/events; until it does (or when the server's events
// do not carry it), it is asked for while the menu is open, and right after anything that changes it.
async function refreshState() {
  try {
    applyState(await req('GET', '/api/sql/state'));
  } catch {
    // the next poll or event brings it
  }
}

function polling() {
  clearInterval(pollTimer);
  pollTimer = null;
  if (visible && !gotEvents) pollTimer = setInterval(refreshState, 2000);
}

function applyState(state) {
  app.state = { work: [], ...state };
  for (const c of state.connections) {
    if (c.status.state !== 'connected') {
      // what the tree knew belongs to the connection that is gone
      if (metas.delete(c.id)) structureChanged(c.id);
    } else if (!metas.has(c.id)) loadMeta(c.id);
  }
  const live = state.connections.filter((c) => c.status.state === 'connected').length;
  const badge = document.getElementById('sql-live-count');
  if (badge) badge.textContent = live ? String(live) : '';
  if (!built) return;
  renderAll();
  for (const tab of tabs) tab.onState?.();
}

export const sqlMenu = {
  init() {},

  show() {
    visible = true;
    build();
    refreshState();
    polling();
    renderAll();
    tabs.find((t) => t.id === activeId)?.show();
    if (sideView === 'scripts' && scripts === null) loadScripts();
    if (sideView === 'history' && history === null) loadHistory();
    if (sideView === 'saved' && saved === null) loadSaved();
  },

  hide() {
    visible = false;
    polling();
    closeMenu();
    tabs.find((t) => t.id === activeId)?.hide();
  },

  setServers(list) {
    app.servers = list;
  },

  setState(state) {
    gotEvents = true;
    polling();
    applyState(state);
  },

  focusSearch() {
    const input = $('sql-search');
    input?.focus();
    input?.select();
  },
};
