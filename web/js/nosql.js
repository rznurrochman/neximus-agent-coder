// The Redis & MongoDB menu (the native app's src/views/nosql.rs, src/nosql/ui/, ui/nosql.xml): saved connections
// with their databases (Redis db0, db1...; MongoDB databases and their collections) on the left, the connection in
// use on the right in four tabs: Browser, Console, Monitor, Import / Export. The clients run on the server
// (/api/nosql/*), the same Rust code as the desktop app's.
import { vaultLoginRow } from './vault-link.js';
import { createBulk } from './bulk.js';
import { confirmAction, contextMenu, copyText, downloadUrl, el, enc, esc, followJob, get, openDialog, plural, post, promptText, put, recall, remember, req, shown, toast } from './devkit.js';

const TABS = ['Browser', 'Console', 'Monitor', 'Import / Export'];
const TYPES = ['', 'string', 'hash', 'list', 'set', 'zset', 'stream', 'ReJSON-RL'];

let root = null;
let conns = [];
let servers = [];
let current = recall('neximus.nosqlConn');
let tab = recall('neximus.nosqlTab') || 'Browser';
let filter = '';
const dbsOf = new Map(); // conn id -> { kind, count, dbs, default }
const collsOf = new Map(); // "id|db" -> [{ name, kind, count }]
const open = new Set(JSON.parse(recall('neximus.nosqlOpen') || '[]'));
const sel = new Map(); // conn id -> { db (redis index | mongo name), coll }
const busy = new Set();

const $ = (s) => root.querySelector(s);
const conn = (id = current) => conns.find((c) => c.id === id) ?? null;
const saveOpen = () => remember('neximus.nosqlOpen', JSON.stringify([...open]));
const selOf = (id = current) => {
  if (!sel.has(id)) {
    const c = conn(id);
    sel.set(id, c?.kind === 'redis' ? { db: Number(c.database) || 0, coll: null } : { db: c?.database || '', coll: null });
  }
  return sel.get(id);
};

export function renderNosql(container) {
  if (root !== container) {
    root = container;
    build();
  }
  refresh();
}

function build() {
  root.classList.add('ns-page');
  root.innerHTML = `
    <aside class="nx-side ns-side" id="ns-side">
      <div class="sidebar-head">
        <h2 class="nx-row">Connections <span class="muted" id="ns-count"></span><span class="spacer"></span><button class="btn tiny primary" id="ns-add" type="button" title="Add a Redis or MongoDB connection">+ Connection</button></h2>
        <div class="search"><input type="search" id="ns-q" placeholder="Filter connections, databases, collections..." spellcheck="false" autocomplete="off" /></div>
      </div>
      <div class="ns-tree" id="ns-tree"></div>
      <div class="nx-row ns-connbar" id="ns-connbar">
        <button class="btn tiny primary" data-a="connect" type="button">Connect</button><button class="btn tiny" data-a="disconnect" type="button">Disconnect</button>
        <button class="btn tiny" data-a="edit" type="button" title="Edit the connection">Edit</button><button class="btn tiny" data-a="reload" type="button" title="Reload the databases">↻</button><button class="btn tiny danger" data-a="delete" type="button" title="Delete the connection">✕</button>
      </div>
      <p class="muted ns-hint">Right-click a row for more. Double-click a connection to connect.</p>
    </aside>
    <section class="nx-main ns-main">
      <div class="ns-head"><button class="btn tiny ns-sidebtn" id="ns-sidebtn" type="button" title="Show the connections">☰</button><span class="nx-dot" id="ns-dot"></span><b id="ns-title"></b><span class="pill" id="ns-kind"></span><span class="pill" id="ns-env" hidden></span><span class="muted" id="ns-status"></span></div>
      <div class="nx-tabs" id="ns-tabs">${TABS.map((t) => `<button type="button" data-t="${t}">${t}</button>`).join('')}</div>
      <div class="ns-body" id="ns-body"></div>
      <div class="nx-empty ns-cover" id="ns-cover"></div>
    </section>`;
  $('#ns-add').addEventListener('click', () => connDialog());
  $('#ns-sidebtn').addEventListener('click', () => root.toggleAttribute('data-side-open'));
  $('#ns-q').addEventListener('input', (e) => {
    filter = e.target.value.trim().toLowerCase();
    renderTree();
  });
  $('#ns-tabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-t]')?.dataset.t;
    if (t) showTab(t);
  });
  $('#ns-connbar').addEventListener('click', (e) => {
    const a = e.target.closest('[data-a]')?.dataset.a;
    if (a && current) connAction(a, current);
  });
  const tree = $('#ns-tree');
  tree.addEventListener('click', (e) => {
    const row = e.target.closest('[data-n]');
    if (!row) return;
    const n = JSON.parse(row.dataset.n);
    if (e.target.closest('.ns-tw') || n.t === 'conn') toggleNode(n, !!e.target.closest('.ns-tw'));
    pick(n);
  });
  tree.addEventListener('dblclick', (e) => {
    const row = e.target.closest('[data-n]');
    if (!row) return;
    const n = JSON.parse(row.dataset.n);
    if (n.t === 'conn' && !conn(n.id)?.connected) connect(n.id);
  });
  tree.addEventListener('contextmenu', (e) => {
    const row = e.target.closest('[data-n]');
    if (!row) return;
    e.preventDefault();
    rowMenu(JSON.parse(row.dataset.n), e.clientX, e.clientY);
  });
}

async function refresh() {
  try {
    const s = await get('/api/nosql/state');
    conns = s.conns;
    servers = s.servers;
  } catch (err) {
    toast(err.message, 'error');
    return;
  }
  if (current && !conn(current)) current = null;
  if (!current && conns.length) current = conns[0].id;
  $('#ns-count').textContent = conns.length ? String(conns.length) : '';
  for (const c of conns) if (c.connected && !dbsOf.has(c.id)) loadDbs(c.id);
  renderTree();
  renderMain();
}

// ---------- the tree ----------

const matches = (t) => !filter || t.toLowerCase().includes(filter);

function renderTree() {
  const rows = [];
  const node = (n, depth, label, extra = '', twisty = null, cls = '') =>
    rows.push(`<div class="ns-row ${cls}${isSel(n) ? ' sel' : ''}" style="--d:${depth}" data-n='${esc(JSON.stringify(n))}'><span class="ns-tw">${twisty == null ? '' : twisty ? '▾' : '▸'}</span>${label}${extra}</div>`);
  for (const c of conns) {
    const d = dbsOf.get(c.id);
    const kids = [];
    if (c.connected && d) {
      if (d.kind === 'redis') for (const [db, keys] of d.dbs.length ? d.dbs : [[0, 0]]) kids.push({ t: 'rdb', id: c.id, db, keys });
      else for (const [db, size] of d.dbs) kids.push({ t: 'mdb', id: c.id, db, size });
    }
    const childMatch = kids.some((k) => matches(`${k.db}`) || (collsOf.get(`${c.id}|${k.db}`) ?? []).some((x) => matches(x.name)));
    if (!matches(`${c.name} ${c.address}`) && !childMatch) continue;
    const isOpen = c.connected && !open.has(`closed|${c.id}`);
    const state = c.connecting || busy.has(c.id) ? '<small class="muted">connecting...</small>' : c.connected ? '<small class="good" title="Connected">●</small>' : '';
    const tags = `${c.env === 'prod' ? '<span class="pill ns-envtag prod">PROD</span>' : c.env === 'test' ? '<span class="pill ns-envtag test">TEST</span>' : ''}${c.readOnly ? '<span class="pill ns-envtag ro">RO</span>' : ''}`;
    node({ t: 'conn', id: c.id }, 0, `<span class="nx-dot" style="--c:${esc(c.color)}"></span><span class="nx-tag" style="--c:${c.kind === 'redis' ? 'light-dark(#b91c1c, #f87171)' : 'light-dark(#047857, #34d399)'}">${c.kind === 'redis' ? 'R' : 'M'}</span><span class="ns-label">${esc(c.name)}</span>`, `${tags}${state}`, c.connected ? isOpen : null, 'ns-conn');
    if (!isOpen) continue;
    if (!d) {
      rows.push('<div class="ns-row note" style="--d:1">Loading...</div>');
      continue;
    }
    for (const k of kids) {
      if (k.t === 'rdb') {
        if (!matches(`db${k.db}`) && filter && !matches(c.name)) continue;
        node({ t: 'rdb', id: c.id, db: k.db }, 1, `<span class="nx-tag" style="--c:light-dark(#946a00, #fbbf24)">D</span><span class="ns-label">db${k.db}</span>`, `<small class="muted">${k.keys ? plural(k.keys, 'key') : ''}</small>`);
      } else {
        const key = `${c.id}|${k.db}`;
        const colls = collsOf.get(key);
        const dbOpen = open.has(`d|${key}`) || (!!filter && (colls ?? []).some((x) => matches(x.name)));
        node({ t: 'mdb', id: c.id, db: k.db }, 1, `<span class="nx-tag" style="--c:light-dark(#946a00, #fbbf24)">D</span><span class="ns-label">${esc(k.db)}</span>`, `<small class="muted">${k.size ? fmtBytes(k.size) : ''}</small>`, dbOpen);
        if (dbOpen) {
          if (!colls) rows.push('<div class="ns-row note" style="--d:2">Loading...</div>');
          else if (!colls.length) rows.push('<div class="ns-row note" style="--d:2">No collection.</div>');
          else for (const x of colls) if (matches(x.name) || !filter || matches(k.db)) node({ t: 'coll', id: c.id, db: k.db, coll: x.name }, 2, `<span class="nx-tag" style="--c:${x.kind === 'view' ? 'light-dark(#6d28d9, #a78bfa)' : 'light-dark(#0369a1, #38bdf8)'}">${x.kind === 'view' ? 'V' : 'C'}</span><span class="ns-label">${esc(x.name)}</span>`, `<small class="muted">${x.count != null ? x.count.toLocaleString('en-US') : ''}</small>`);
        }
      }
    }
  }
  $('#ns-tree').innerHTML = rows.join('') || `<p class="muted ns-empty">${conns.length ? 'Nothing matches.' : 'No connections yet. Click + Connection to add a Redis server (host and port, or a redis:// URL) or a MongoDB server (mongodb:// or mongodb+srv:// connection string).'}</p>`;
  const c = conn();
  const bar = $('#ns-connbar');
  bar.hidden = !c;
  if (c) {
    bar.querySelector('[data-a=connect]').hidden = c.connected;
    bar.querySelector('[data-a=disconnect]').hidden = !c.connected;
  }
}

function isSel(n) {
  if (n.id !== current) return false;
  const s = selOf(n.id);
  if (n.t === 'conn') return !conn(n.id)?.connected;
  if (n.t === 'rdb') return s.db === n.db;
  if (n.t === 'mdb') return s.db === n.db && !s.coll;
  if (n.t === 'coll') return s.db === n.db && s.coll === n.coll;
  return false;
}

function toggleNode(n, viaTwisty) {
  if (n.t === 'conn') {
    if (!conn(n.id)?.connected || !viaTwisty) return;
    const k = `closed|${n.id}`;
    if (open.has(k)) open.delete(k);
    else open.add(k);
  }
  if (n.t === 'mdb') {
    const k = `d|${n.id}|${n.db}`;
    if (open.has(k)) open.delete(k);
    else {
      open.add(k);
      if (!collsOf.has(`${n.id}|${n.db}`)) loadColls(n.id, n.db);
    }
  }
  saveOpen();
  renderTree();
}

function pick(n) {
  const changed = current !== n.id;
  current = n.id;
  remember('neximus.nosqlConn', current);
  const s = selOf(n.id);
  if (n.t === 'rdb') s.db = n.db;
  if (n.t === 'mdb') {
    s.db = n.db;
    s.coll = null;
    if (!open.has(`d|${n.id}|${n.db}`)) {
      open.add(`d|${n.id}|${n.db}`);
      saveOpen();
      if (!collsOf.has(`${n.id}|${n.db}`)) loadColls(n.id, n.db);
    }
  }
  if (n.t === 'coll') {
    s.db = n.db;
    s.coll = n.coll;
  }
  if (n.t !== 'conn') root.removeAttribute('data-side-open');
  renderTree();
  if (changed || n.t !== 'conn') renderMain(true);
}

const fmtBytes = (n) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : n < 1073741824 ? `${(n / 1048576).toFixed(1)} MB` : `${(n / 1073741824).toFixed(2)} GB`);

async function loadDbs(id) {
  try {
    dbsOf.set(id, await get(`/api/nosql/c/${enc(id)}/dbs`));
    const c = conn(id);
    if (c?.kind === 'mongo') {
      const s = selOf(id);
      if (!s.db) s.db = dbsOf.get(id).default;
      open.add(`d|${id}|${s.db}`);
      if (!collsOf.has(`${id}|${s.db}`)) loadColls(id, s.db);
    }
  } catch (err) {
    toast(err.message, 'error');
    dbsOf.set(id, { kind: conn(id)?.kind, dbs: [] });
  }
  renderTree();
  if (id === current) renderMain();
}

async function loadColls(id, db) {
  try {
    collsOf.set(`${id}|${db}`, await get(`/api/nosql/c/${enc(id)}/colls?db=${enc(db)}`));
  } catch (err) {
    toast(err.message, 'error');
    collsOf.set(`${id}|${db}`, []);
  }
  renderTree();
  if (id === current && tab !== 'Browser') renderMain();
}

function rowMenu(n, x, y) {
  const c = conn(n.id);
  if (!c) return;
  pick(n);
  const items = [];
  if (n.t === 'conn') {
    items.push(c.connected ? { label: 'Disconnect', run: () => connAction('disconnect', c.id) } : { label: 'Connect', run: () => connect(c.id) });
    items.push({ label: 'Edit...', run: () => connAction('edit', c.id) }, { label: 'Duplicate', run: () => connAction('dup', c.id) });
    if (c.connected) items.push({ label: 'Reload the databases', run: () => connAction('reload', c.id) });
    if (c.connected && c.kind === 'mongo') items.push({ label: 'New database...', run: () => newCollection(c.id, null) });
    items.push('-', { label: 'Delete...', danger: true, run: () => connAction('delete', c.id) });
  }
  if (n.t === 'mdb') {
    items.push({ label: 'New collection...', run: () => newCollection(c.id, n.db) }, { label: 'Reload the collections', run: () => loadColls(c.id, n.db) }, '-', { label: `Drop database ${n.db}...`, danger: true, run: () => dropDb(c.id, n.db) });
  }
  if (n.t === 'coll') {
    items.push({ label: 'Open in the console', run: () => {
      showTab('Console');
      const inp = root.querySelector('[data-console-in]');
      if (inp) inp.value = `db.${n.coll}.find({})`;
    } }, '-', { label: `Drop collection ${n.coll}...`, danger: true, run: () => dropColl(c.id, n.db, n.coll) });
  }
  if (n.t === 'rdb') items.push({ label: 'Export the keys...', run: () => showTab('Import / Export') });
  contextMenu(x, y, items);
}

// May this change data? Read-only connections refuse (the server checks again); production asks first.
async function mayWrite(what) {
  const c = conn();
  if (!c) return false;
  if (c.readOnly) {
    toast('This connection is read-only (Edit the connection to change that).', 'error');
    return false;
  }
  if (c.env === 'prod') return confirmAction({ title: 'Production', html: `<p>${esc(c.name)} is marked as production.</p><p>${esc(what)}</p><p>Go ahead?</p>`, label: 'Go ahead' });
  return true;
}

async function newCollection(id, db) {
  const r = await openDialog({
    title: db ? `New collection in ${db}` : 'New database',
    html: `${db ? '' : '<p class="muted">A MongoDB database exists once it has a collection.</p><label class="field"><span>Database</span><input name="db" spellcheck="false" /></label>'}<label class="field"><span>Collection</span><input name="name" spellcheck="false" /></label>`,
    buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }],
    submit: async (_v, d) => {
      const dbName = db ?? d.querySelector('[name=db]').value.trim();
      await post(`/api/nosql/c/${enc(id)}/coll/create`, { db: dbName, name: d.querySelector('[name=name]').value });
      return dbName;
    },
  });
  if (!r) return;
  if (!db) loadDbs(id);
  loadColls(id, r);
}

async function dropColl(id, db, coll) {
  if (!(await confirmAction({ title: 'Drop collection', html: `<p>Drop <b>${esc(db)}.${esc(coll)}</b> and all its documents and indexes? This cannot be undone.</p>`, label: 'Drop' })) || !(await mayWrite('Drop a collection?'))) return;
  try {
    await post(`/api/nosql/c/${enc(id)}/coll/drop`, { db, name: coll });
    const s = selOf(id);
    if (s.coll === coll) s.coll = null;
    loadColls(id, db);
    renderMain(true);
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function dropDb(id, db) {
  if (!(await confirmAction({ title: 'Drop database', html: `<p>Drop the database <b>${esc(db)}</b> with all its collections? This cannot be undone.</p>`, label: 'Drop' })) || !(await mayWrite('Drop a database?'))) return;
  try {
    await post(`/api/nosql/c/${enc(id)}/db/drop`, { db });
    collsOf.delete(`${id}|${db}`);
    loadDbs(id);
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- connecting ----------

async function connect(id, extra = {}) {
  const c = conn(id);
  if (!c || busy.has(id)) return;
  busy.add(id);
  renderTree();
  renderMain();
  let r;
  try {
    r = await post(`/api/nosql/c/${enc(id)}/connect`, extra);
  } catch (err) {
    busy.delete(id);
    toast(err.message, 'error');
    c.lastError = err.message;
    renderTree();
    renderMain();
    return;
  }
  busy.delete(id);
  if (r.hostKey) {
    const hk = r.hostKey;
    const ok = await confirmAction({
      title: hk.changed ? 'Host key changed' : 'Unknown host',
      html: hk.changed ? `<p><b>WARNING:</b> the host key of ${esc(hk.host)}:${hk.port} has CHANGED. This can mean someone is intercepting the connection, or the server was reinstalled.</p><p><code>${esc(hk.keyType)} ${esc(hk.fingerprint)}</code></p><p>Trust the new key?</p>` : `<p>The authenticity of ${esc(hk.host)}:${hk.port} can't be established yet.</p><p>${esc(hk.keyType)} key fingerprint:<br /><code>${esc(hk.fingerprint)}</code></p><p>Trust this host and connect?</p>`,
      label: 'Trust and connect',
      kind: hk.changed ? 'danger' : 'primary',
    });
    if (ok) return connect(id, { ...extra, trust: [...(extra.trust ?? []), hk.fingerprint] });
  } else if (r.needPassword) {
    const pw = await openDialog({
      title: `Password for ${c.name}`,
      html: `${r.error ? `<p class="bad">${esc(r.error)}</p>` : ''}<p class="muted">${c.userLabel ? `${esc(c.userLabel)}@` : ''}${esc(c.address)} · kept in memory until you disconnect.</p><input type="password" name="pw" autocomplete="off" />`,
      buttons: [{ label: 'Connect', value: 'ok', kind: 'primary' }],
      setup: (d) => d.querySelector('input').focus(),
      submit: (_v, d) => d.querySelector('input').value,
    });
    if (pw != null) return connect(id, { ...extra, password: pw });
  } else if (r.ok) {
    toast(`Connected to ${c.name}`);
    c.lastError = null;
    open.delete(`closed|${id}`);
    saveOpen();
    current = id;
    await refresh();
    loadDbs(id);
    root.removeAttribute('data-side-open');
  }
  renderTree();
  renderMain();
}

async function connAction(a, id) {
  const c = conn(id);
  if (!c) return;
  if (a === 'connect') return connect(id);
  if (a === 'disconnect') {
    stopMonitor();
    await post(`/api/nosql/c/${enc(id)}/disconnect`);
    dbsOf.delete(id);
    for (const k of [...collsOf.keys()]) if (k.startsWith(`${id}|`)) collsOf.delete(k);
    return refresh();
  }
  if (a === 'edit') return connDialog(c);
  if (a === 'reload') {
    for (const k of [...collsOf.keys()]) if (k.startsWith(`${id}|`)) collsOf.delete(k);
    return loadDbs(id);
  }
  if (a === 'dup') {
    await post(`/api/nosql/conns/${enc(id)}/dup`);
    return refresh();
  }
  if (a === 'delete') {
    if (!(await confirmAction({ title: 'Delete connection', html: `<p>Delete the connection <b>${esc(c.name)}</b>? Its server and data are not touched.</p>`, label: 'Delete' }))) return;
    await req('DELETE', `/api/nosql/conns/${enc(id)}`);
    if (current === id) current = null;
    return refresh();
  }
}

async function connDialog(existing) {
  const e = existing ?? { kind: 'redis', savePassword: true, env: 'dev' };
  const urlMode = !!e.url;
  const opt = (v, l, cur) => `<option value="${esc(v)}"${v === cur ? ' selected' : ''}>${esc(l)}</option>`;
  let vaultRow = null; // "From the Vault…" beside user and password (linked after the save)
  const serverOpts = (none, cur, prefix = '') => `${opt('', none, cur)}${servers.map((s) => opt(s.id, `${prefix}${s.name} (${s.username ? `${s.username}@` : ''}${s.host})`, cur)).join('')}`;
  const saved = await openDialog({
    title: existing ? `Edit ${existing.name}` : 'New connection',
    width: 'mid',
    html: `
      <div class="dt-row"><label class="field"><span>Server</span><select name="kind"${existing ? ' disabled' : ''}>${opt('redis', 'Redis', e.kind)}${opt('mongo', 'MongoDB', e.kind)}</select></label>
        <label class="field ac-grow"><span>Name (optional)</span><input name="name" value="${esc(e.name ?? '')}" maxlength="60" placeholder="e.g. cache production" /></label>
        <label class="field"><span>Colour</span><input type="color" name="color" value="${esc(e.color || (e.kind === 'mongo' ? '#13aa52' : '#dc382d'))}" /></label></div>
      <label class="field"><span>Connect with</span><select name="mode">${opt('host', 'Host and port', urlMode ? 'url' : 'host')}${opt('url', 'Connection string (URL)', urlMode ? 'url' : 'host')}</select></label>
      <div data-urlbox><label class="field"><span>Connection string</span><input name="url" value="${esc(e.url ?? '')}" spellcheck="false" /></label><p class="muted" data-urlhint></p></div>
      <div data-fields>
        <div class="dt-row"><label class="field ac-grow"><span>Host</span><input name="host" value="${esc(urlMode ? '' : (e.host ?? ''))}" placeholder="localhost or cache.example.com" spellcheck="false" /></label><label class="field"><span>Port</span><input name="port" value="${esc(urlMode ? '' : (e.port ?? ''))}" style="width:90px" /></label></div>
        <div class="dt-row"><label class="field ac-grow"><span data-userlabel>User (optional)</span><input name="user" value="${esc(urlMode ? '' : (e.user ?? ''))}" spellcheck="false" /></label><label class="field ac-grow"><span data-dblabel>Database index</span><input name="database" value="${esc(urlMode ? '' : (e.database ?? ''))}" spellcheck="false" /></label></div>
      </div>
      <label class="field"><span>Password</span><input type="password" name="password" autocomplete="new-password" placeholder="${e.hasPassword ? '(saved - leave empty to keep it)' : ''}" /></label>
      <label class="check"><input type="checkbox" name="savePassword"${e.savePassword !== false ? ' checked' : ''} /> Save the password <span class="muted">(encrypted, for the server's user; off: asked for each time)</span></label>
      <label class="check"><input type="checkbox" name="tls"${e.tls ? ' checked' : ''} /> Encrypt the connection (TLS)</label>
      <div data-tlsbox>
        <label class="check"><input type="checkbox" name="tlsInsecure"${e.tlsInsecure ? ' checked' : ''} /> Do not check the certificate <span class="muted">(only for self-signed test servers)</span></label>
        <div class="dt-row"><label class="field ac-grow"><span>CA certificate (PEM file on the server)</span><input name="tlsCa" value="${esc(e.tlsCa ?? '')}" placeholder="system CAs" spellcheck="false" /></label><label class="field ac-grow"><span>Client certificate</span><input name="tlsCert" value="${esc(e.tlsCert ?? '')}" placeholder="none" spellcheck="false" /></label><label class="field ac-grow"><span>Client key</span><input name="tlsKey" value="${esc(e.tlsKey ?? '')}" placeholder="none" spellcheck="false" /></label></div>
      </div>
      <label class="field"><span>Reach it through an SSH tunnel</span><select name="sshServerId">${serverOpts('No tunnel: connect directly', e.sshServerId ?? '')}</select></label>
      <label class="field" data-jumpbox><span>Jump server</span><select name="sshJumpServerId">${serverOpts('No jump server: reach it directly', e.sshJumpServerId ?? '', 'Through ')}</select></label>
      <p class="muted" data-tunnelhint>Hosts are then seen from that SSH server: a server on the SSH machine itself is 127.0.0.1. The SSH servers are the ones saved in the SSH menu.</p>
      <div class="dt-row"><label class="field"><span>Kind of data</span><select name="env">${opt('dev', 'Development', e.env)}${opt('test', 'Test', e.env)}${opt('prod', 'Production (asks before every change)', e.env)}</select></label><label class="check"><input type="checkbox" name="readOnly"${e.readOnly ? ' checked' : ''} /> Read-only: never change anything</label></div>
      <p data-test class="ns-test"></p>`,
    buttons: [
      { label: existing ? 'Save' : 'Add', value: 'ok', kind: 'primary' },
      { label: 'Test', value: 'test' },
    ],
    setup: (d) => {
      const f = (n) => d.querySelector(`[name=${n}]`);
      const sync = () => {
        const mongo = f('kind').value === 'mongo';
        const url = f('mode').value === 'url';
        d.querySelector('[data-urlbox]').hidden = !url;
        d.querySelector('[data-fields]').hidden = url;
        f('url').placeholder = mongo ? 'mongodb+srv://user@cluster0.example.net/app' : 'redis://user@host:6379/0 or rediss://host:6380';
        d.querySelector('[data-urlhint]').textContent = mongo
          ? 'mongodb:// or mongodb+srv://. Options read from the string: authSource, authMechanism, tls, tlsCAFile, tlsCertificateKeyFile, tlsAllowInvalidCertificates, replicaSet, directConnection. A password in the string is moved to the password field (saved encrypted).'
          : 'redis:// or rediss:// (TLS on). A password in the URL is moved to the password field (saved encrypted).';
        f('port').placeholder = mongo ? '27017' : '6379';
        d.querySelector('[data-userlabel]').textContent = mongo ? 'User (optional)' : 'User (Redis 6 ACL, optional)';
        d.querySelector('[data-dblabel]').textContent = mongo ? 'Database (optional)' : 'Database index';
        f('database').placeholder = mongo ? 'test' : '0';
        d.querySelector('[data-tlsbox]').hidden = !(f('tls').checked || url);
        const tunnel = !!f('sshServerId').value;
        d.querySelector('[data-tunnelhint]').hidden = !tunnel;
        d.querySelector('[data-jumpbox]').hidden = !(tunnel && servers.length > 1);
      };
      d.addEventListener('change', (ev) => {
        if (ev.target.name === 'kind' && !existing) f('color').value = f('kind').value === 'mongo' ? '#13aa52' : '#dc382d';
        sync();
      });
      vaultRow = vaultLoginRow({ anchor: f('password').closest('label'), collection: 'nosqlConnections', userInput: f('user'), passwordInputs: [f('password')] });
      vaultRow.load(existing);
      sync();
    },
    submit: async (v, d) => {
      const f = (n) => d.querySelector(`[name=${n}]`);
      const url = f('mode').value === 'url';
      const body = {
        id: existing?.id ?? '',
        kind: existing?.kind ?? f('kind').value,
        name: f('name').value,
        color: f('color').value,
        url: url ? f('url').value : '',
        host: url ? '' : f('host').value,
        port: url ? '' : f('port').value,
        user: url ? '' : f('user').value,
        database: url ? '' : f('database').value,
        password: f('password').value,
        savePassword: f('savePassword').checked,
        tls: f('tls').checked,
        tlsInsecure: f('tlsInsecure').checked,
        tlsCa: f('tlsCa').value,
        tlsCert: f('tlsCert').value,
        tlsKey: f('tlsKey').value,
        sshServerId: f('sshServerId').value,
        sshJumpServerId: f('sshJumpServerId').value,
        env: f('env').value,
        readOnly: f('readOnly').checked,
      };
      if (v === 'test') {
        const out = d.querySelector('[data-test]');
        out.className = 'ns-test muted';
        out.textContent = 'Testing...';
        const tryIt = async (trust) => {
          const r = await post('/api/nosql/conns/test', { ...body, trust });
          if (r.hostKey) {
            const ok = await confirmAction({ title: 'Unknown host', html: `<p>${esc(r.hostKey.host)}:${r.hostKey.port}</p><p>${esc(r.hostKey.keyType)} <code>${esc(r.hostKey.fingerprint)}</code></p><p>Trust it?</p>`, label: 'Trust', kind: 'primary' });
            return ok ? tryIt([...trust, r.hostKey.fingerprint]) : { ok: false, error: 'The host key was not trusted.' };
          }
          return r;
        };
        try {
          const r = await tryIt([]);
          out.className = `ns-test ${r.ok ? 'good' : 'bad'}`;
          out.textContent = r.ok ? `✓ ${r.version}${r.via ? ` (through ${r.via})` : ''}` : `✗ ${r.error || 'A password is needed.'}`;
        } catch (err) {
          out.className = 'ns-test bad';
          out.textContent = `✗ ${err.message}`;
        }
        return false;
      }
      const done = existing ? await put(`/api/nosql/conns/${enc(existing.id)}`, body) : await post('/api/nosql/conns', body);
      await vaultRow?.commit(done.id);
      return done;
    },
  });
  if (saved) {
    current = saved.id;
    await refresh();
    if (!existing) connect(saved.id);
  }
}

// ---------- the main area ----------

let builtFor = null; // what the tabs show: "id|connected|kind"

function renderMain(selectionChanged = false) {
  const c = conn();
  const cover = $('#ns-cover');
  const body = $('#ns-body');
  const tabsEl = $('#ns-tabs');
  $('#ns-title').textContent = c ? c.name : 'Redis & MongoDB';
  $('#ns-dot').style.setProperty('--c', c?.color ?? 'var(--muted)');
  const kind = $('#ns-kind');
  kind.textContent = c ? (c.kind === 'redis' ? 'Redis' : 'MongoDB') : '';
  kind.hidden = !c;
  kind.style.setProperty('--c', c?.kind === 'redis' ? 'light-dark(#b91c1c, #f87171)' : 'light-dark(#047857, #34d399)');
  const env = $('#ns-env');
  env.hidden = !c || c.env === 'dev';
  if (c) {
    env.textContent = c.env === 'prod' ? 'Production' : 'Test';
    env.style.setProperty('--c', c.env === 'prod' ? 'var(--bad)' : 'var(--warn)');
  }
  $('#ns-status').textContent = !c ? '' : busy.has(c.id) || c.connecting ? 'Connecting...' : c.connected ? `${c.version ?? ''}${c.via ? ` · through ${c.via}` : ''}${c.readOnly ? ' · read-only' : ''}` : c.lastError ? c.lastError : 'Not connected';
  const live = !!c?.connected;
  cover.hidden = live;
  body.hidden = !live;
  tabsEl.hidden = !live;
  for (const b of tabsEl.querySelectorAll('[data-t]')) b.classList.toggle('active', b.dataset.t === tab);
  if (!live) {
    stopMonitor();
    builtFor = null;
    cover.innerHTML = c
      ? `<b>${esc(c.name)}</b><p>${esc(c.kind === 'redis' ? 'Redis' : 'MongoDB')} · ${esc(c.address)}${c.sshServerId ? ' · through an SSH tunnel' : ''}</p>${c.lastError ? `<p class="bad">${esc(c.lastError)}</p>` : ''}<p><button class="btn primary" type="button" data-cover="connect"${busy.has(c.id) ? ' disabled' : ''}>${busy.has(c.id) ? 'Connecting...' : 'Connect'}</button> <button class="btn" type="button" data-cover="add">+ Connection</button></p><p class="muted">Browse keys and documents, run commands and queries, watch the server, import and export. Connections can go through an SSH tunnel of a saved server, with TLS.</p>`
      : '<b>Redis &amp; MongoDB</b><p>Add a connection to a Redis or MongoDB server.</p><p><button class="btn primary" type="button" data-cover="add">+ Connection</button></p>';
    cover.onclick = (e) => {
      const a = e.target.closest('[data-cover]')?.dataset.cover;
      if (a === 'connect') connect(c.id);
      if (a === 'add') connDialog();
    };
    return;
  }
  const key = `${c.id}|${c.kind}`;
  if (builtFor !== key) {
    builtFor = key;
    body.innerHTML = '';
    selectionChanged = true;
  }
  if (tab !== 'Monitor') stopMonitor();
  let pane = body.querySelector(`[data-pane="${tab}"]`);
  for (const p of body.children) p.hidden = p.dataset.pane !== tab;
  if (!pane) {
    pane = el(`<div class="ns-pane" data-pane="${tab}"></div>`);
    body.append(pane);
    ({ Browser: c.kind === 'redis' ? buildRedis : buildMongo, Console: buildConsole, Monitor: buildMonitor, 'Import / Export': buildTransfer })[tab](pane, c);
    selectionChanged = true;
  }
  if (selectionChanged || tab === 'Monitor') pane.refresh?.();
}

function showTab(t) {
  tab = TABS.includes(t) ? t : 'Browser';
  remember('neximus.nosqlTab', tab);
  renderMain();
}

// ---------- Redis browser ----------

function buildRedis(pane) {
  pane.innerHTML = `
    <div class="nx-bar"><span class="muted" data-dbl></span><input data-pattern class="ac-grow" placeholder="Pattern: user:* (glob)" spellcheck="false" /><select data-type>${TYPES.map((t) => `<option value="${t}">${t || 'All types'}</option>`).join('')}</select><button class="btn small" type="button" data-scan>Scan</button><button class="btn small primary" type="button" data-addkey>+ Key</button></div>
    <div class="ns-split">
      <div class="ns-keys"><div class="bulk-bar ns-bulk" data-kbulk></div><div class="ns-keylist" data-keys></div><div class="nx-row ns-keyfoot"><span class="muted" data-info></span><span class="spacer"></span><button class="btn tiny" type="button" data-more hidden>Scan more</button></div></div>
      <div class="ns-value" data-value><p class="nx-empty">Select a key.</p></div>
    </div>`;
  const q = (s) => pane.querySelector(s);
  let keys = [];
  let cursor = '0';
  let picked = null; // the key shown (its base64)
  const db = () => selOf().db;
  // the loaded keys with a check box each (web/js/bulk.js): Delete, one key per id (POST …/bulk key.delete)
  const kBulk = createBulk({
    one: 'key',
    many: 'keys',
    redraw: () => drawKeys(),
    done: (sum) => {
      const gone = new Set(sum.outcomes.filter((o) => o.ok).map((o) => o.id));
      keys = keys.filter((k) => !gone.has(k.key.b));
      q('[data-info]').textContent = plural(keys.length, 'key');
      if (gone.has(picked)) {
        picked = null;
        showKey();
      }
    },
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'The keys and their values are deleted (UNLINK). This cannot be undone.',
        detail: (id) => {
          const k = keys.find((x) => x.key.b === id);
          return k ? `${k.type}${k.ttl >= 0 ? ` · TTL ${k.ttlText}` : ''}` : null;
        },
        notes: () => [`From db${db()} of ${conn()?.name ?? 'this connection'}.`],
        prepare: async () => {
          if (!(await mayWrite('Delete keys?'))) throw new Error('Nothing was deleted.');
        },
        chunk: 10,
        runMany: (ids) => post(`/api/nosql/c/${enc(current)}/bulk`, { action: 'key.delete', db: db(), ids }).then((r) => r.results),
      },
    ],
  });
  const scan = async (fresh) => {
    if (fresh) {
      keys = [];
      cursor = '0';
    }
    q('[data-info]').textContent = 'Scanning...';
    q('[data-more]').hidden = true;
    try {
      const r = await get(`/api/nosql/c/${enc(current)}/keys?db=${db()}&cursor=${enc(cursor)}&pattern=${enc(q('[data-pattern]').value)}&type=${enc(q('[data-type]').value)}`);
      const seen = new Set(keys.map((k) => k.key.b));
      for (const k of r.keys) if (!seen.has(k.key.b)) keys.push(k);
      keys.sort((a, b) => (a.key.t < b.key.t ? -1 : a.key.t > b.key.t ? 1 : 0));
      cursor = r.cursor;
      q('[data-info]').textContent = `${plural(keys.length, 'key')}${cursor !== '0' ? ' so far' : ''}`;
      q('[data-more]').hidden = cursor === '0';
    } catch (err) {
      q('[data-info]').textContent = err.message;
    }
    drawKeys();
  };
  const drawKeys = () => {
    kBulk.update(keys.map((k) => ({ id: k.key.b, label: k.key.t })), keys.map((k) => k.key.b));
    q('[data-kbulk]').innerHTML = kBulk.barHtml();
    q('[data-keys]').innerHTML = keys.length
      ? keys
          .map((k) => `<div class="ns-key${k.key.b === picked ? ' sel' : ''} ${kBulk.rowClass(k.key.b)}" data-b="${esc(k.key.b)}" data-bulk-row="${esc(k.key.b)}">${kBulk.checkHtml(k.key.b)}<span class="ns-ktype t-${esc(k.type.replace(/[^a-z]/gi, ''))}">${esc(k.type === 'ReJSON-RL' ? 'json' : k.type)}</span><span class="ns-kname" title="${esc(k.key.t)}">${esc(k.key.t)}</span><small class="muted">${k.ttl >= 0 ? esc(k.ttlText) : ''}</small></div>`)
          .join('')
      : '<p class="muted ns-empty">No key matches.</p>';
  };
  q('[data-scan]').addEventListener('click', () => scan(true));
  q('[data-pattern]').addEventListener('keydown', (e) => e.key === 'Enter' && scan(true));
  q('[data-type]').addEventListener('change', () => scan(true));
  q('[data-more]').addEventListener('click', () => scan(false));
  q('[data-keys]').addEventListener('click', (e) => {
    const row = e.target.closest('[data-b]');
    // a check box, or a click while keys are ticked (or Ctrl+click): the bulk component toggles the row
    if (!row || e.target.closest('.bulk-check') || kBulk.selected().length || e.ctrlKey || e.metaKey) return;
    picked = row.dataset.b;
    drawKeys();
    showKey();
  });
  kBulk.attach(q('[data-keys]'), q('[data-kbulk]'));
  q('[data-addkey]').addEventListener('click', async () => {
    if (!(await mayWrite('Add a key?'))) return;
    const r = await openDialog({
      title: `New key in db${db()}`,
      html: `<label class="field"><span>Key</span><input name="key" spellcheck="false" /></label><label class="field"><span>Type</span><select name="type">${['string', 'hash', 'list', 'set', 'zset', 'stream', 'ReJSON-RL'].map((t) => `<option value="${t}">${t === 'ReJSON-RL' ? 'JSON (RedisJSON)' : t}</option>`).join('')}</select></label><label class="field"><span data-al>Value</span><textarea name="a" rows="4" class="ac-textarea"></textarea></label><label class="field" data-bbox hidden><span data-bl>Value</span><input name="b2" /></label><label class="field"><span>TTL in seconds (empty: no expiry)</span><input name="ttl" type="number" min="1" /></label>`,
      buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }],
      setup: (d) => {
        const sync = () => {
          const t = d.querySelector('[name=type]').value;
          const two = { hash: ['Field', 'Value'], zset: ['Member', 'Score'], stream: ['Field', 'Value'] }[t];
          d.querySelector('[data-al]').textContent = two ? two[0] : t === 'list' ? 'First item' : t === 'set' ? 'First member' : t === 'ReJSON-RL' ? 'JSON document' : 'Value';
          d.querySelector('[data-bbox]').hidden = !two;
          if (two) d.querySelector('[data-bl]').textContent = two[1];
        };
        d.querySelector('[name=type]').addEventListener('change', sync);
        sync();
      },
      submit: async (_v, d) => {
        const f = (n) => d.querySelector(`[name=${n}]`).value;
        await post(`/api/nosql/c/${enc(current)}/key/create`, { db: db(), key: f('key'), type: f('type'), a: f('a'), b2: f('b2'), ttl: f('ttl') ? Number(f('ttl')) : null });
        return f('key');
      },
    });
    if (r) {
      q('[data-pattern]').value = r.replace(/[*?[\]\\]/g, '\\$&');
      scan(true);
    }
  });

  // the value of the key picked
  const showKey = async () => {
    const box = q('[data-value]');
    if (!picked) {
      box.innerHTML = '<p class="nx-empty">Select a key.</p>';
      return;
    }
    let k;
    try {
      k = await get(`/api/nosql/c/${enc(current)}/key?db=${db()}&b=${enc(picked)}`);
    } catch (err) {
      box.innerHTML = `<p class="bad ns-pad">${esc(err.message)}</p>`;
      return;
    }
    box.innerHTML = `
      <div class="nx-row ns-vhead"><span class="ns-ktype t-${esc(k.type.replace(/[^a-z]/gi, ''))}">${esc(k.type)}</span><b class="ns-vname">${esc(k.key.t)}</b><span class="spacer"></span>
        <span class="muted">TTL ${esc(k.ttl >= 0 ? k.ttlText : 'none')}${k.memory != null ? ` · ${fmtBytes(k.memory)}` : ''}${k.value.total != null && k.value.kind !== 'string' ? ` · ${plural(k.value.total, 'item')}` : ''}</span>
        <button class="btn tiny" data-k="ttl" type="button">TTL</button><button class="btn tiny" data-k="rename" type="button">Rename</button><button class="btn tiny" data-k="copy" type="button">Copy name</button><button class="btn tiny" data-k="reload" type="button" title="Read it again">↻</button><button class="btn tiny danger" data-k="delete" type="button">Delete</button></div>
      <div class="ns-vbody" data-vbody></div>`;
    const v = k.value;
    const vb = box.querySelector('[data-vbody]');
    let items = v.items ?? [];
    let at = { cursor: v.cursor, offset: (v.start ?? 0) + items.length, last: v.last, total: v.total, more: v.more };
    const change = async (body, what = 'Change the value?') => {
      if (!(await mayWrite(what))) return false;
      try {
        await post(`/api/nosql/c/${enc(current)}/key/change`, { db: db(), b: picked, change: body });
        showKey();
        return true;
      } catch (err) {
        toast(err.message, 'error');
        return false;
      }
    };
    const itemDialog = (title, fields) =>
      openDialog({
        title,
        html: fields.map(([n, l, val, big]) => `<label class="field"><span>${esc(l)}</span>${big ? `<textarea name="${n}" rows="6" class="ac-textarea">${esc(val ?? '')}</textarea>` : `<input name="${n}" value="${esc(val ?? '')}" spellcheck="false" />`}</label>`).join(''),
        buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
        submit: (_v, d) => Object.fromEntries(fields.map(([n]) => [n, d.querySelector(`[name=${n}]`).value])),
      });
    const table = (head, rows) => `<table class="nx-table ns-items"><thead><tr>${head.map((h) => `<th>${h}</th>`).join('')}<th></th></tr></thead><tbody>${rows.join('')}</tbody></table>`;
    const actions = '<td class="ns-iact"><button class="btn tiny" data-i="edit" type="button">Edit</button><button class="btn tiny danger" data-i="del" type="button">✕</button></td>';
    const cell = (x) => `<td><code class="${x.bin ? 'bin' : ''}">${esc(x.t.length > 500 ? `${x.t.slice(0, 500)}...` : x.t)}</code></td>`;
    const draw = () => {
      const moreBtn = at.more ? `<div class="nx-row"><button class="btn tiny" type="button" data-loadmore>Load more</button><span class="muted">${items.length} of ${at.total}</span></div>` : '';
      if (v.kind === 'string' || v.kind === 'json') {
        const text = v.kind === 'string' ? v.value.t : v.text;
        vb.innerHTML = `${v.cut ? `<p class="warn">Only the first ${fmtBytes(v.value.t.length)} of ${fmtBytes(v.total)} are shown: it cannot be edited here.</p>` : ''}${v.value?.bin ? '<p class="warn">Binary data: shown as text (invalid bytes as �); saving writes the text.</p>' : ''}<div class="nx-row">${v.pretty ? '<label class="check dt-check"><input type="checkbox" data-pretty /> Pretty JSON</label>' : ''}<span class="spacer"></span>${v.kind === 'string' && !v.cut ? '<button class="btn small primary" type="button" data-savestr>Save</button>' : ''}</div><textarea class="ns-text" data-str spellcheck="false"${v.cut || v.kind === 'json' ? ' readonly' : ''}></textarea>`;
        const ta = vb.querySelector('[data-str]');
        ta.value = text;
        vb.querySelector('[data-pretty]')?.addEventListener('change', (e) => (ta.value = e.target.checked ? v.pretty : text));
        vb.querySelector('[data-savestr]')?.addEventListener('click', async () => {
          if (!(await mayWrite('Save the string?'))) return;
          try {
            await post(`/api/nosql/c/${enc(current)}/key/string`, { db: db(), b: picked, value: ta.value });
            toast('Saved');
          } catch (err) {
            toast(err.message, 'error');
          }
        });
        return;
      }
      if (v.kind === 'other') {
        vb.innerHTML = `<p class="muted ns-pad">A ${esc(v.type)} key: the browser cannot show this type (use the console).</p>`;
        return;
      }
      const add = { hash: '+ Field', list: '', set: '+ Member', zset: '+ Member', stream: '+ Entry' }[v.kind];
      const bar = `<div class="nx-row">${v.kind === 'list' ? '<button class="btn tiny" type="button" data-add="head">+ At the head</button><button class="btn tiny" type="button" data-add="tail">+ At the tail</button>' : `<button class="btn tiny" type="button" data-add>${add}</button>`}</div>`;
      let rows;
      if (v.kind === 'hash') rows = items.map((p, i) => `<tr data-r="${i}">${cell(p[0])}${cell(p[1])}${actions}</tr>`);
      if (v.kind === 'list') rows = items.map((x, i) => `<tr data-r="${i}"><td class="muted">${(v.start ?? 0) + i}</td>${cell(x)}${actions}</tr>`);
      if (v.kind === 'set') rows = items.map((x, i) => `<tr data-r="${i}">${cell(x)}${actions}</tr>`);
      if (v.kind === 'zset') rows = items.map((p, i) => `<tr data-r="${i}">${cell(p[0])}<td>${esc(p[2])}</td>${actions}</tr>`);
      if (v.kind === 'stream') rows = items.map((p, i) => `<tr data-r="${i}"><td><code>${esc(p[0])}</code></td><td>${p[1].map((f) => `<code>${esc(f[0].t)}</code>=<code>${esc(f[1].t.slice(0, 200))}</code>`).join(' ')}</td><td class="ns-iact"><button class="btn tiny danger" data-i="del" type="button">✕</button></td></tr>`);
      const head = { hash: ['Field', 'Value'], list: ['#', 'Value'], set: ['Member'], zset: ['Member', 'Score'], stream: ['ID', 'Fields'] }[v.kind];
      vb.innerHTML = `${bar}${table(head, rows)}${moreBtn}`;
    };
    draw();
    vb.addEventListener('click', async (e) => {
      if (e.target.closest('[data-loadmore]')) {
        try {
          const r = await get(`/api/nosql/c/${enc(current)}/key/more?db=${db()}&b=${enc(picked)}&kind=${v.kind}&cursor=${enc(at.cursor ?? '')}&offset=${at.offset}&last=${enc(at.last ?? '')}&total=${at.total}`);
          items = items.concat(r.items);
          at = { cursor: r.cursor, offset: at.offset + r.items.length, last: r.last, total: r.total, more: r.more };
          draw();
        } catch (err) {
          toast(err.message, 'error');
        }
        return;
      }
      const addBtn = e.target.closest('[data-add]');
      if (addBtn) {
        if (v.kind === 'hash') {
          const r = await itemDialog('New field', [['field', 'Field'], ['value', 'Value', '', true]]);
          if (r) change({ op: 'hset', field: r.field, value: r.value });
        } else if (v.kind === 'list') {
          const r = await itemDialog(`Push ${addBtn.dataset.add === 'head' ? 'at the head' : 'at the tail'}`, [['value', 'Value', '', true]]);
          if (r) change({ op: 'lpush', head: addBtn.dataset.add === 'head', value: r.value });
        } else if (v.kind === 'set') {
          const r = await itemDialog('New member', [['member', 'Member', '', true]]);
          if (r) change({ op: 'sadd', member: r.member });
        } else if (v.kind === 'zset') {
          const r = await itemDialog('New member', [['member', 'Member'], ['score', 'Score', '0']]);
          if (r) change({ op: 'zadd', member: r.member, score: r.score });
        } else if (v.kind === 'stream') {
          const r = await itemDialog('New entry', [['id', 'ID (empty: * , made by the server)'], ['fields', 'Fields: one "name value" per line', '', true]]);
          if (r)
            change({
              op: 'xadd',
              id: r.id,
              fields: r.fields
                .split('\n')
                .map((l) => l.trim())
                .filter(Boolean)
                .map((l) => {
                  const i = l.search(/\s/);
                  return i < 0 ? { k: l, v: '' } : { k: l.slice(0, i), v: l.slice(i + 1).trim() };
                }),
            });
        }
        return;
      }
      const btn = e.target.closest('[data-i]');
      if (!btn) return;
      const i = Number(btn.closest('[data-r]').dataset.r);
      const it = items[i];
      if (btn.dataset.i === 'del') {
        if (!(await confirmAction({ title: 'Delete', html: '<p>Delete this item?</p>', label: 'Delete' }))) return;
        if (v.kind === 'hash') change({ op: 'hdel', field: it[0].b });
        if (v.kind === 'list') change({ op: 'ldel', index: (v.start ?? 0) + i });
        if (v.kind === 'set') change({ op: 'sdel', member: it.b });
        if (v.kind === 'zset') change({ op: 'zdel', member: it[0].b });
        if (v.kind === 'stream') change({ op: 'xdel', id: it[0] });
        return;
      }
      if (v.kind === 'hash') {
        const r = await itemDialog('Edit field', [['field', 'Field', it[0].t], ['value', 'Value', it[1].t, true]]);
        if (r) change({ op: 'hset', old: it[0].b, field: r.field, value: r.value });
      }
      if (v.kind === 'list') {
        const r = await itemDialog(`Edit item ${(v.start ?? 0) + i}`, [['value', 'Value', it.t, true]]);
        if (r) change({ op: 'lset', index: (v.start ?? 0) + i, value: r.value });
      }
      if (v.kind === 'set') {
        const r = await itemDialog('Edit member', [['member', 'Member', it.t, true]]);
        if (r) change({ op: 'sadd', old: it.b, member: r.member });
      }
      if (v.kind === 'zset') {
        const r = await itemDialog('Edit member', [['member', 'Member', it[0].t], ['score', 'Score', it[2]]]);
        if (r) change({ op: 'zadd', old: it[0].b, member: r.member, score: r.score });
      }
    });
    box.querySelector('.ns-vhead').addEventListener('click', async (e) => {
      const a = e.target.closest('[data-k]')?.dataset.k;
      if (!a) return;
      if (a === 'reload') return showKey();
      if (a === 'copy') return copyText(k.key.t).then(() => toast('Copied'));
      if (a === 'ttl') {
        const t = await promptText({ title: 'Time to live', label: 'Seconds (empty: no expiry)', value: k.ttl > 0 ? String(Math.round(k.ttl / 1000)) : '' });
        if (t === null || !(await mayWrite('Change the TTL?'))) return;
        try {
          await post(`/api/nosql/c/${enc(current)}/key/ttl`, { db: db(), b: picked, secs: t.trim() ? Number(t) : null });
          showKey();
          scan(true);
        } catch (err) {
          toast(err.message, 'error');
        }
      }
      if (a === 'rename') {
        const to = await promptText({ title: 'Rename key', label: 'New name', value: k.key.t });
        if (!to || to === k.key.t || !(await mayWrite('Rename the key?'))) return;
        try {
          const r = await post(`/api/nosql/c/${enc(current)}/key/rename`, { db: db(), b: picked, to });
          picked = r.key.b;
          scan(true);
          showKey();
        } catch (err) {
          toast(err.message, 'error');
        }
      }
      // the same dialog as the ticked keys (one result, the key leaves the list)
      if (a === 'delete') kBulk.open('delete', [picked]);
    });
  };
  pane.refresh = () => {
    q('[data-dbl]').textContent = `db${db()}`;
    picked = null;
    showKey();
    scan(true);
  };
}

// ---------- MongoDB browser ----------

function buildMongo(pane) {
  pane.innerHTML = `
    <div class="nx-bar ns-mbar"><b data-where></b>
      <input data-filter class="ac-grow" placeholder="Filter { status: &quot;active&quot; }" spellcheck="false" />
      <input data-sort placeholder="Sort { _id: -1 }" spellcheck="false" style="width:130px" />
      <input data-proj placeholder="Projection { name: 1 }" spellcheck="false" style="width:150px" />
      <label class="dt-field"><span>Skip</span><input type="number" min="0" value="0" data-skip style="--w:70px" /></label>
      <label class="dt-field"><span>Limit</span><input type="number" min="1" max="1000" value="50" data-limit style="--w:70px" /></label>
      <button class="btn small primary" type="button" data-find>Find</button>
    </div>
    <div class="nx-tabs ns-msub"><button type="button" class="active" data-sub="docs">Documents</button><button type="button" data-sub="idx">Indexes</button><span class="spacer"></span><span class="muted" data-info></span></div>
    <div class="ns-msplit" data-docs>
      <div class="ns-mlist"><div class="nx-row ns-mtools"><select data-view><option value="table">Table</option><option value="json">JSON</option></select><button class="btn tiny" type="button" data-prev>‹ Prev</button><button class="btn tiny" type="button" data-next>Next ›</button><span class="spacer"></span><button class="btn tiny primary" type="button" data-insert>+ Insert</button></div><div class="bulk-bar ns-bulk" data-dbulk></div><div class="ns-mrows" data-rows></div></div>
      <div class="ns-mdoc"><div class="nx-row"><b>Document</b><span class="spacer"></span><button class="btn tiny" type="button" data-copydoc>Copy</button><button class="btn tiny primary" type="button" data-savedoc>Save</button><button class="btn tiny danger" type="button" data-deldoc>Delete</button></div><textarea class="ns-text" data-doc spellcheck="false" placeholder="Select a document."></textarea></div>
    </div>
    <div class="ns-idx" data-idx hidden></div>`;
  const q = (s) => pane.querySelector(s);
  let res = { docs: [], columns: [] };
  let picked = -1;
  const where = () => selOf();
  // a document's bulk id: its _id (Extended JSON text), or "#i" for one without (refused)
  const did = (i) => res.docs[i]?.id || `#${i}`;
  const dBulk = createBulk({
    one: 'document',
    many: 'documents',
    redraw: () => drawRows(),
    done: () => find(),
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'Each document is deleted by its _id. This cannot be undone.',
        applies: (id) => (id.startsWith('#') ? 'it has no _id' : true),
        notes: () => [`From ${where().db}.${where().coll}.`],
        prepare: async () => {
          if (!(await mayWrite('Delete documents?'))) throw new Error('Nothing was deleted.');
        },
        chunk: 10,
        runMany: (ids) => post(`/api/nosql/c/${enc(current)}/bulk`, { action: 'doc.delete', db: where().db, coll: where().coll, ids }).then((r) => r.results),
      },
    ],
  });
  const find = async () => {
    const s = where();
    q('[data-where]').textContent = s.coll ? `${s.db}.${s.coll}` : s.db || '';
    if (!s.coll) {
      q('[data-rows]').innerHTML = '<p class="nx-empty">Pick a collection on the left.</p>';
      q('[data-info]').textContent = '';
      return;
    }
    q('[data-info]').textContent = 'Finding...';
    try {
      res = await post(`/api/nosql/c/${enc(current)}/find`, { db: s.db, coll: s.coll, filter: q('[data-filter]').value, sort: q('[data-sort]').value, projection: q('[data-proj]').value, skip: Number(q('[data-skip]').value) || 0, limit: Number(q('[data-limit]').value) || 50 });
      const skip = Number(q('[data-skip]').value) || 0;
      q('[data-info]').textContent = res.docs.length ? `${skip + 1}–${skip + res.docs.length}${res.count != null ? ` of ${res.count.toLocaleString('en-US')}` : ''}` : res.count ? `none here (of ${res.count})` : 'no documents';
    } catch (err) {
      res = { docs: [], columns: [] };
      q('[data-info]').textContent = err.message;
    }
    picked = -1;
    drawRows();
    q('[data-doc]').value = '';
  };
  const drawRows = () => {
    const view = q('[data-view]').value;
    const box = q('[data-rows]');
    const all = res.docs.map((d, i) => ({ id: did(i), label: d.id ? `_id: ${d.cells?._id ?? d.id}` : `document ${i + 1} (no _id)` }));
    dBulk.update(all, all.map((x) => x.id));
    q('[data-dbulk]').innerHTML = dBulk.barHtml();
    if (!res.docs.length) {
      box.innerHTML = '<p class="muted ns-empty">No documents.</p>';
      return;
    }
    box.innerHTML =
      view === 'json'
        ? res.docs.map((d, i) => `<div class="ns-mjson${i === picked ? ' sel' : ''} ${dBulk.rowClass(did(i))}" data-d="${i}" data-bulk-row="${esc(did(i))}">${dBulk.checkHtml(did(i))}<pre>${esc(d.shell)}</pre></div>`).join('')
        : `<table class="nx-table"><thead><tr><th class="bulk-cell"></th>${res.columns.map((c) => `<th>${esc(c)}</th>`).join('')}</tr></thead><tbody>${res.docs
            .map((d, i) => `<tr data-d="${i}" data-bulk-row="${esc(did(i))}" class="${i === picked ? 'sel' : ''} ${dBulk.rowClass(did(i))}"><td class="bulk-cell">${dBulk.checkHtml(did(i))}</td>${res.columns.map((c) => `<td><code>${esc(d.cells[c] ?? '')}</code></td>`).join('')}</tr>`)
            .join('')}</tbody></table>`;
  };
  q('[data-find]').addEventListener('click', () => {
    q('[data-skip]').value = 0;
    find();
  });
  for (const s of ['[data-filter]', '[data-sort]', '[data-proj]']) q(s).addEventListener('keydown', (e) => e.key === 'Enter' && find());
  q('[data-view]').addEventListener('change', drawRows);
  q('[data-prev]').addEventListener('click', () => {
    q('[data-skip]').value = Math.max(0, (Number(q('[data-skip]').value) || 0) - (Number(q('[data-limit]').value) || 50));
    find();
  });
  q('[data-next]').addEventListener('click', () => {
    q('[data-skip]').value = (Number(q('[data-skip]').value) || 0) + (Number(q('[data-limit]').value) || 50);
    find();
  });
  q('[data-rows]').addEventListener('click', (e) => {
    const row = e.target.closest('[data-d]');
    // a check box, or a click while documents are ticked (or Ctrl+click): the bulk component toggles the row
    if (!row || e.target.closest('.bulk-check') || dBulk.selected().length || e.ctrlKey || e.metaKey) return;
    const i = Number(row.dataset.d);
    picked = i;
    q('[data-doc]').value = res.docs[i].text;
    drawRows();
  });
  dBulk.attach(q('[data-rows]'), q('[data-dbulk]'));
  // the document shown: the same dialog as the ticked ones
  q('[data-deldoc]').addEventListener('click', () => picked >= 0 && dBulk.open('delete', [did(picked)]));
  q('[data-copydoc]').addEventListener('click', () => copyText(q('[data-doc]').value).then(() => toast('Copied')));
  q('[data-savedoc]').addEventListener('click', async () => {
    const d = res.docs[picked];
    if (!d?.id) return toast('Select a document (with an _id) first.', 'warn');
    if (!(await mayWrite('Replace the document?'))) return;
    const s = where();
    try {
      await post(`/api/nosql/c/${enc(current)}/docs/replace`, { db: s.db, coll: s.coll, id: d.id, text: q('[data-doc]').value });
      toast('Saved');
      find();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  q('[data-insert]').addEventListener('click', async () => {
    const s = where();
    if (!s.coll) return toast('Pick a collection first.', 'warn');
    if (!(await mayWrite('Insert documents?'))) return;
    const r = await openDialog({
      title: `Insert into ${s.db}.${s.coll}`,
      width: 'mid',
      html: '<p class="muted">One document, or an array of documents (extended JSON: ObjectId("..."), ISODate("..."), NumberLong(...)).</p><textarea name="t" rows="12" class="ac-textarea" spellcheck="false">{\n  \n}</textarea>',
      buttons: [{ label: 'Insert', value: 'ok', kind: 'primary' }],
      submit: (_v, d) => {
        const t = d.querySelector('textarea').value;
        return post(`/api/nosql/c/${enc(current)}/docs/insert`, { db: s.db, coll: s.coll, text: t, many: t.trim().startsWith('[') });
      },
    });
    if (r) {
      toast(`${plural(r.inserted, 'document')} inserted`);
      find();
    }
  });
  // indexes
  const idx = async () => {
    const s = where();
    const box = q('[data-idx]');
    if (!s.coll) {
      box.innerHTML = '<p class="nx-empty">Pick a collection on the left.</p>';
      return;
    }
    let list = [];
    try {
      list = await get(`/api/nosql/c/${enc(current)}/indexes?db=${enc(s.db)}&coll=${enc(s.coll)}`);
    } catch (err) {
      box.innerHTML = `<p class="bad ns-pad">${esc(err.message)}</p>`;
      return;
    }
    box.innerHTML = `<div class="nx-row"><button class="btn tiny primary" type="button" data-newidx>+ Index</button></div><table class="nx-table"><thead><tr><th>Name</th><th>Keys</th><th>Options</th><th></th></tr></thead><tbody>${list
      .map((x) => `<tr><td>${esc(x.name)}</td><td><code>${esc(x.keys)}</code></td><td class="muted">${esc(x.flags)}</td><td>${x.name === '_id_' ? '' : `<button class="btn tiny danger" type="button" data-dropidx="${esc(x.name)}">Drop</button>`}</td></tr>`)
      .join('')}</tbody></table>`;
  };
  q('[data-idx]').addEventListener('click', async (e) => {
    const s = where();
    const drop = e.target.closest('[data-dropidx]')?.dataset.dropidx;
    if (drop) {
      if (!(await confirmAction({ title: 'Drop index', html: `<p>Drop the index ${esc(drop)}?</p>`, label: 'Drop' })) || !(await mayWrite('Drop an index?'))) return;
      try {
        await post(`/api/nosql/c/${enc(current)}/indexes/drop`, { db: s.db, coll: s.coll, name: drop });
        idx();
      } catch (err) {
        toast(err.message, 'error');
      }
    }
    if (e.target.closest('[data-newidx]')) {
      if (!(await mayWrite('Create an index?'))) return;
      const r = await openDialog({
        title: `New index on ${s.coll}`,
        html: '<label class="field"><span>Keys</span><input name="keys" value="{ field: 1 }" spellcheck="false" /></label><label class="field"><span>Options</span><input name="options" value="{ }" placeholder="{ unique: true, name: &quot;by_email&quot;, expireAfterSeconds: 3600 }" spellcheck="false" /></label>',
        buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }],
        submit: (_v, d) => post(`/api/nosql/c/${enc(current)}/indexes/create`, { db: s.db, coll: s.coll, keys: d.querySelector('[name=keys]').value, options: d.querySelector('[name=options]').value }),
      });
      if (r) {
        toast(`Index ${r.name} created`);
        idx();
      }
    }
  });
  q('.ns-msub').addEventListener('click', (e) => {
    const sub = e.target.closest('[data-sub]')?.dataset.sub;
    if (!sub) return;
    for (const b of q('.ns-msub').querySelectorAll('[data-sub]')) b.classList.toggle('active', b.dataset.sub === sub);
    q('[data-docs]').hidden = sub !== 'docs';
    q('[data-idx]').hidden = sub !== 'idx';
    if (sub === 'idx') idx();
  });
  pane.refresh = () => {
    q('[data-skip]').value = 0;
    find();
    if (!q('[data-idx]').hidden) idx();
  };
}

// ---------- console ----------

function buildConsole(pane, c) {
  const histKey = `neximus.nosqlHistory.${c.kind}`;
  pane.innerHTML = `
    <div class="nx-bar"><span class="muted" data-where></span><span class="spacer"></span><select data-view><option value="text">Text</option><option value="table">Table</option></select><button class="btn tiny" type="button" data-copy>Copy</button><button class="btn tiny" type="button" data-clear>Clear</button></div>
    <div class="ns-console">
      <textarea data-console-in class="ns-text ns-cin" spellcheck="false" placeholder="${c.kind === 'redis' ? 'GET user:1     (one command per line; Ctrl+Enter runs; ↑ ↓ history)' : 'db.users.find({ age: { $gt: 30 } }).sort({ age: -1 }).limit(20)     (Ctrl+Enter runs)'}"></textarea>
      <div class="nx-row"><button class="btn small primary" type="button" data-run>Run</button><span class="muted" data-status></span></div>
      <div class="ns-cout" data-out><p class="muted">Results show up here.</p></div>
    </div>`;
  const q = (s) => pane.querySelector(s);
  let last = null;
  let hist = JSON.parse(recall(histKey) || '[]');
  let hi = hist.length;
  const where = () => {
    const s = selOf();
    q('[data-where]').textContent = c.kind === 'redis' ? `console of ${c.name}${last?.db != null ? ` · db${last.db}` : ''}` : `database: ${s.db || '(default)'}`;
  };
  const draw = () => {
    const out = q('[data-out]');
    if (!last) {
      out.innerHTML = '<p class="muted">Results show up here.</p>';
      return;
    }
    if (last.error) {
      out.innerHTML = `<pre class="nx-pre bad">(error) ${esc(last.error)}</pre>`;
      return;
    }
    const view = q('[data-view]').value;
    if (last.kind === 'redis') {
      out.innerHTML = last.results.map((r) => `<div class="ns-cres"><code class="muted">&gt; ${esc(r.cmd)}</code><pre class="nx-pre${r.error ? ' bad' : ''}">${esc(r.text)}</pre></div>`).join('');
      return;
    }
    const note = `${last.note ? `<p class="muted">${esc(last.note)}</p>` : ''}${last.more ? `<p class="warn">Only the first ${last.docs.length} documents are shown: add .limit() or a filter.</p>` : ''}`;
    if (!last.docs.length) {
      out.innerHTML = `${note || '<p class="muted">// no documents</p>'}`;
      return;
    }
    out.innerHTML =
      view === 'table'
        ? `<table class="nx-table"><thead><tr>${last.columns.map((x) => `<th>${esc(x)}</th>`).join('')}</tr></thead><tbody>${last.docs.map((d) => `<tr>${last.columns.map((x) => `<td><code>${esc(d.cells[x] ?? '')}</code></td>`).join('')}</tr>`).join('')}</tbody></table>${note}`
        : `<pre class="nx-pre">${esc(last.docs.map((d) => d.shell).join('\n'))}</pre>${note}`;
  };
  const run = async () => {
    const text = q('[data-console-in]').value.trim();
    if (!text) return;
    const writes = c.kind === 'redis' ? /^\s*(set|del|unlink|flushdb|flushall|hset|hdel|lpush|rpush|lpop|rpop|sadd|srem|zadd|zrem|expire|persist|rename|incr|decr|append|mset|xadd|xdel|json\.set|json\.del)\b/im.test(text) : /\.(insert|update|replace|delete|remove|drop|createIndex|dropIndex|rename|bulkWrite|findOneAnd)\w*\s*\(/i.test(text) || /dropDatabase/.test(text);
    if (writes && conn()?.env === 'prod' && !(await mayWrite('This changes data.'))) return;
    hist = hist.filter((h) => h !== text);
    hist.push(text);
    hist = hist.slice(-100);
    hi = hist.length;
    remember(histKey, JSON.stringify(hist));
    q('[data-status]').textContent = 'Running...';
    q('[data-run]').disabled = true;
    try {
      last = await post(`/api/nosql/c/${enc(current)}/console`, { input: text, db: selOf().db });
      q('[data-status]').textContent = `${last.ms} ms`;
      if (last.newDb) {
        selOf().db = last.newDb;
        selOf().coll = null;
        renderTree();
      }
    } catch (err) {
      last = { error: err.message };
      q('[data-status]').textContent = '';
    }
    q('[data-run]').disabled = false;
    where();
    draw();
  };
  q('[data-run]').addEventListener('click', run);
  q('[data-console-in]').addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      run();
    }
    const ta = e.target;
    if ((e.key === 'ArrowUp' || e.key === 'ArrowDown') && !ta.value.includes('\n') && hist.length) {
      e.preventDefault();
      hi = Math.max(0, Math.min(hist.length, hi + (e.key === 'ArrowUp' ? -1 : 1)));
      ta.value = hist[hi] ?? '';
    }
  });
  q('[data-view]').addEventListener('change', draw);
  q('[data-clear]').addEventListener('click', () => {
    last = null;
    draw();
  });
  q('[data-copy]').addEventListener('click', () => copyText(q('[data-out]').innerText).then(() => toast('Copied')));
  pane.refresh = where;
}

// ---------- monitor ----------

let monTimer = 0;
let monPrev = null;
const monSeries = {};

function stopMonitor() {
  clearTimeout(monTimer);
  monTimer = 0;
}

function buildMonitor(pane, c) {
  pane.innerHTML = `
    <div class="nx-bar"><span class="muted">A reading every 2 s while this tab shows.</span><span class="spacer"></span>${c.kind === 'redis' ? '<button class="btn tiny" type="button" data-slowreset>Reset slow log</button>' : ''}</div>
    <div class="ns-mon" data-mon><p class="muted">Reading...</p></div>`;
  pane.querySelector('[data-slowreset]')?.addEventListener('click', async () => {
    if (!(await confirmAction({ title: 'Reset slow log', html: "<p>Empty the server's slow log (SLOWLOG RESET)? Everyone using this server loses it.</p>", label: 'Reset' })) || !(await mayWrite('Reset the slow log?'))) return;
    try {
      await post(`/api/nosql/c/${enc(current)}/monitor/slowreset`);
      toast('Slow log emptied');
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  pane.querySelector('[data-mon]').addEventListener('click', async (e) => {
    const k = e.target.closest('[data-kill]');
    if (!k) return;
    if (!(await confirmAction({ title: c.kind === 'redis' ? 'Kill client' : 'Kill operation', html: `<p>${c.kind === 'redis' ? `Close the connection of client ${esc(k.dataset.kill)}? Its program sees the connection drop.` : `Stop operation ${esc(k.dataset.label)}?`}</p>`, label: 'Kill' })) || !(await mayWrite('Kill it?'))) return;
    try {
      await post(`/api/nosql/c/${enc(current)}/monitor/kill`, c.kind === 'redis' ? { client: k.dataset.kill } : { opid: k.dataset.kill });
      toast('Done');
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  pane.refresh = () => {
    monPrev = null;
    for (const k of Object.keys(monSeries)) delete monSeries[k];
    tickMonitor(pane);
  };
}

function push(k, v) {
  (monSeries[k] ??= []).push(v);
  if (monSeries[k].length > 60) monSeries[k].shift();
}

function spark(k) {
  const s = monSeries[k] ?? [];
  if (s.length < 2) return '';
  const max = Math.max(...s, 1e-9);
  const pts = s.map((v, i) => `${((i * 100) / 59).toFixed(1)},${(28 - (v / max) * 26).toFixed(1)}`).join(' ');
  return `<svg class="ns-spark" viewBox="0 0 100 30" preserveAspectRatio="none" aria-hidden="true"><polyline points="${pts}" /></svg>`;
}

const uptime = (s) => (s >= 86400 ? `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h` : s >= 3600 ? `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min` : `${Math.floor(s / 60)} min`);
const kbps = (k) => (k >= 1024 ? `${(k / 1024).toFixed(1)} MB/s` : `${k.toFixed(1)} KB/s`);

async function tickMonitor(pane) {
  stopMonitor();
  if (!shown(pane) || tab !== 'Monitor') return;
  const box = pane.querySelector('[data-mon]');
  let m;
  try {
    m = await get(`/api/nosql/c/${enc(current)}/monitor`);
  } catch (err) {
    box.innerHTML = `<p class="bad ns-pad">${esc(err.message)}</p>`;
    monTimer = setTimeout(() => tickMonitor(pane), 4000);
    return;
  }
  const card = (k, label, value, sub = '', withSpark = false) => `<div class="dt-total ns-card"><span class="muted">${esc(label)}</span><b>${esc(value)}</b>${sub ? `<small class="muted">${esc(sub)}</small>` : ''}${withSpark ? spark(k) : ''}</div>`;
  const tbl = (head, rows, empty) => (rows.length ? `<table class="nx-table"><thead><tr>${head.map((h) => `<th>${esc(h)}</th>`).join('')}</tr></thead><tbody>${rows.join('')}</tbody></table>` : `<p class="muted">${esc(empty)}</p>`);
  if (m.kind === 'redis') {
    const s = m.stats;
    push('ops', s.ops);
    push('mem', s.usedMemory);
    push('clients', s.clients);
    const keys = s.keyspace.reduce((a, k) => a + k[1], 0);
    box.innerHTML = `<div class="dt-cards">${[
      card('', 'Server', `Redis ${s.version}`, `${s.role || '?'} · ${s.mode || 'standalone'}`),
      card('', 'Uptime', uptime(s.uptime)),
      card('ops', 'Ops/s', s.ops.toFixed(0), `${s.commands.toLocaleString('en-US')} commands since start`, true),
      card('mem', 'Memory', fmtBytes(Math.max(0, s.usedMemory)), `${s.maxMemory > 0 ? `of ${fmtBytes(s.maxMemory)} · ` : ''}peak ${fmtBytes(Math.max(0, s.peakMemory))} · frag ${s.frag.toFixed(2)}`, true),
      card('clients', 'Clients', String(s.clients), `${s.blocked} blocked`, true),
      card('', 'Hit rate', s.hitRate != null ? `${(s.hitRate * 100).toFixed(1)} %` : '—', `${s.hits.toLocaleString('en-US')} hits · ${s.misses.toLocaleString('en-US')} misses`),
      card('', 'Network', `▼ ${kbps(s.netIn)}`, `▲ ${kbps(s.netOut)}`),
      card('', 'Keys', keys.toLocaleString('en-US'), `${s.expired} expired · ${s.evicted} evicted`),
    ].join('')}</div>
      <h4>Keyspace</h4>${tbl(['database', 'keys', 'with TTL'], s.keyspace.map((k) => `<tr><td>db${k[0]}</td><td>${k[1]}</td><td>${k[2]}</td></tr>`), 'No keys in any database.')}
      <h4>Slow log</h4>${tbl(['id', 'when', 'took', 'command', 'client'], m.slow.map((e) => `<tr><td>${e.id}</td><td>${new Date(e.at * 1000).toLocaleString()}</td><td>${e.micros >= 1000 ? `${(e.micros / 1000).toFixed(1)} ms` : `${e.micros} µs`}</td><td><code>${esc(e.command.slice(0, 300))}</code></td><td>${esc(e.client)}${e.name ? ` (${esc(e.name)})` : ''}</td></tr>`), 'Nothing slow logged.')}
      <h4>Clients</h4>${tbl(['id', 'address', 'name', 'age', 'idle', 'db', 'last command', ''], m.clients.map((x) => `<tr><td>${esc(x.id)}</td><td>${esc(x.addr)}</td><td>${esc(x.name)}</td><td>${esc(x.age)} s</td><td>${esc(x.idle)} s</td><td>${esc(x.db)}</td><td><code>${esc(x.cmd)}</code></td><td><button class="btn tiny danger" type="button" data-kill="${esc(x.id)}">Kill</button></td></tr>`), m.clientsAllowed ? 'No clients.' : 'CLIENT LIST is not allowed for this user.')}`;
  } else {
    const s = m.status;
    const now = { t: Date.now(), ...s.opcounters, in: s.bytesIn, out: s.bytesOut };
    let rates = null;
    if (monPrev) {
      const dt = Math.max(0.001, (now.t - monPrev.t) / 1000);
      rates = Object.fromEntries(['insert', 'query', 'update', 'delete', 'getmore', 'command', 'in', 'out'].map((k) => [k, Math.max(0, (now[k] - monPrev[k]) / dt)]));
    }
    monPrev = now;
    const total = rates ? ['insert', 'query', 'update', 'delete', 'getmore', 'command'].reduce((a, k) => a + rates[k], 0) : null;
    if (total != null) push('ops', total);
    push('conns', s.connections);
    push('mem', s.resident);
    box.innerHTML = `<div class="dt-cards">${[
      card('', 'Server', `MongoDB ${s.version ?? ''}`, s.host ?? ''),
      card('', 'Uptime', uptime(s.uptime), s.process ?? ''),
      card('ops', 'Ops/s', total == null ? '…' : total.toFixed(0), total == null ? 'needs two readings' : ['insert', 'query', 'update', 'delete', 'getmore', 'command'].map((k) => `${k} ${rates[k].toFixed(0)}`).join(' · '), true),
      card('conns', 'Connections', String(s.connections), `${s.available} available`, true),
      card('mem', 'Memory', `${s.resident} MB`, `virtual ${s.virtual} MB`, true),
      card('', 'Network', rates ? `▼ ${kbps(rates.in / 1024)}` : '…', rates ? `▲ ${kbps(rates.out / 1024)}` : ''),
    ].join('')}</div>
      <h4>Running operations</h4>${tbl(['opid', 'op', 'namespace', 'seconds', 'client', 'command', ''], m.ops.map((o) => `<tr><td>${esc(o.opidText)}</td><td>${esc(o.op)}</td><td>${esc(o.ns)}</td><td>${o.secs ?? ''}</td><td>${esc(o.client)}</td><td><code>${esc((o.command ?? '').slice(0, 300))}</code></td><td>${o.opid ? `<button class="btn tiny danger" type="button" data-kill="${esc(o.opid)}" data-label="${esc(o.opidText)}">Kill</button>` : ''}</td></tr>`), m.opsError ? `currentOp is not available: ${m.opsError}` : 'Nothing runs right now.')}`;
  }
  monTimer = setTimeout(() => tickMonitor(pane), 2000);
}

// ---------- import / export ----------

function buildTransfer(pane, c) {
  const redis = c.kind === 'redis';
  pane.innerHTML = `
    <div class="ns-transfer">
      <div class="nx-card"><h4>Export</h4>
        ${redis ? `<p class="muted">The keys of the database picked on the left (db<span data-db></span>) that match a pattern, as JSON (their type, value and TTL).</p><label class="field"><span>Pattern</span><input data-pattern value="*" spellcheck="false" /></label>` : `<p class="muted">The documents of a collection (picked on the left: <b data-coll></b>) that match a filter.</p><label class="field"><span>Filter</span><input data-filter placeholder="{ }" spellcheck="false" /></label><label class="field"><span>Format</span><select data-format><option value="relaxed|0">JSON array, relaxed extended JSON</option><option value="canonical|0">JSON array, canonical extended JSON</option><option value="relaxed|1">One document per line, relaxed</option><option value="canonical|1">One document per line, canonical</option></select></label>`}
        <button class="btn small primary" type="button" data-export>Export (download)</button>
      </div>
      <div class="nx-card"><h4>Import</h4>
        ${redis ? '<p class="muted">A JSON file exported here (or by the desktop app): into the database picked on the left.</p><label class="check"><input type="checkbox" data-replace /> Replace keys that exist (else they are skipped)</label>' : '<p class="muted">A JSON array or one document per line (extended JSON), into the collection picked on the left (or type another name).</p><label class="field"><span>Collection</span><input data-into spellcheck="false" /></label><label class="field"><span>Documents whose _id exists</span><select data-mode><option value="insert">Fail (insert only)</option><option value="upsert">Replace them (upsert by _id)</option></select></label><label class="check"><input type="checkbox" data-drop /> Drop the collection first</label>'}
        <div class="nx-row"><button class="btn small" type="button" data-pick>Choose a file...</button><input type="file" data-file hidden accept=".json,.jsonl,.txt" /><span class="muted" data-fname></span></div>
        <button class="btn small primary" type="button" data-import disabled>Import</button><button class="btn small danger" type="button" data-stop hidden>Stop</button>
        <p data-progress class="muted"></p>
      </div>
    </div>`;
  const q = (s) => pane.querySelector(s);
  let text = '';
  let job = null;
  q('[data-export]').addEventListener('click', () => {
    const s = selOf();
    if (redis) return downloadUrl(`/api/nosql/c/${enc(current)}/export?db=${s.db}&pattern=${enc(q('[data-pattern]').value)}`);
    if (!s.coll) return toast('Pick a collection on the left first.', 'warn');
    const [mode, lines] = q('[data-format]').value.split('|');
    downloadUrl(`/api/nosql/c/${enc(current)}/export?db=${enc(s.db)}&coll=${enc(s.coll)}&filter=${enc(q('[data-filter]').value)}&mode=${mode}&lines=${lines}`);
  });
  q('[data-pick]').addEventListener('click', () => q('[data-file]').click());
  q('[data-file]').addEventListener('change', async (e) => {
    const f = e.target.files[0];
    e.target.value = '';
    if (!f) return;
    if (f.size > 190 << 20) return toast('The file is over 190 MB.', 'error');
    text = await f.text();
    q('[data-fname]').textContent = `${f.name} (${fmtBytes(f.size)})`;
    q('[data-import]').disabled = false;
  });
  q('[data-import]').addEventListener('click', async () => {
    if (job || !text) return;
    const s = selOf();
    const into = redis ? `db${s.db}` : `${s.db}.${q('[data-into]').value || s.coll || ''}`;
    if (!(await confirmAction({ title: 'Import', html: `<p>Import ${esc(q('[data-fname]').textContent)} into ${esc(into)} of ${esc(c.name)}?</p>`, label: 'Import', kind: 'primary' })) || !(await mayWrite('Import data?'))) return;
    const body = redis ? { db: s.db, text, replace: q('[data-replace]').checked } : { db: s.db, coll: q('[data-into]').value || s.coll || '', text, upsert: q('[data-mode]').value === 'upsert', drop: q('[data-drop]').checked };
    const p = q('[data-progress]');
    try {
      const r = await post(`/api/nosql/c/${enc(current)}/import`, body);
      q('[data-stop]').hidden = false;
      q('[data-import]').disabled = true;
      job = followJob(r.job, { onProgress: (x) => (p.textContent = `${x.done} of ${x.total}...`) });
      const end = await job.done;
      p.className = end.error ? 'bad' : 'good';
      p.textContent = end.error ? end.error : redis ? `Imported ${end.result.written} of ${end.result.total} (${end.result.skipped} skipped)${end.stopped ? ', stopped' : ''}` : `Imported ${end.result.written} of ${end.result.total}${end.stopped ? ', stopped' : ''}`;
      if (!redis) loadColls(current, s.db);
    } catch (err) {
      p.className = 'bad';
      p.textContent = err.message;
    }
    job = null;
    q('[data-stop]').hidden = true;
    q('[data-import]').disabled = false;
  });
  q('[data-stop]').addEventListener('click', () => job?.stop());
  pane.refresh = () => {
    const s = selOf();
    if (redis) q('[data-db]').textContent = s.db;
    else {
      q('[data-coll]').textContent = s.coll ? `${s.db}.${s.coll}` : 'none';
      if (!q('[data-into]').value) q('[data-into]').placeholder = s.coll ?? 'collection';
    }
  };
}

