// The Vault menu (the desktop app's Vault, src/vault): logins, secure notes, SSH keys, payment cards and bank
// accounts, encrypted for this machine (no master password). The list on the left (grouped by folder, with tags,
// search and a filter by kind), the item on the right: its values hidden until the eye is clicked (hidden again
// after 20 s), copy buttons that clear the clipboard after 30 s, the edit form with the password generator, the
// password history, the connections that take their login from the item, and the agents allowed to read it
// without asking. Also the requests of the agents (`nx-vault get NAME` in an agent's terminal): any page shows them
// in a dialog (vaultRequests, from /ws/events), with a browser notification when the tab is hidden.
import { confirmAction, el, esc, openDialog, recall, remember, req, toast } from './devkit.js';
import { vaultUnlock } from './native.js';
import { createBulk } from './bulk.js';

const SHOW_MS = 20000; // a shown secret is hidden again after this
const CLEAR_MS = 30000; // a copied secret leaves the clipboard after this
const DOTS = '••••••••••';
const KIND_TAG = { login: 'LOGIN', note: 'NOTE', ssh: 'SSH', card: 'CARD', bank: 'BANK' };
const enc = encodeURIComponent;
const get = (url) => req('GET', url);
const post = (url, body = {}) => req('POST', url, body);

let root = null;
let opts = { setView: () => {} };
let data = { items: [], folders: [], tags: [], kinds: [], linkable: [] };
let loaded = false;
let selected = recall('neximus.vaultItem') || null;
let mode = 'view'; // view | edit | new | log
let newKind = 'login';
let query = '';
let kindFilter = recall('neximus.vaultKind') || '';
let tagFilter = '';
const folded = new Set(JSON.parse(recall('neximus.vaultFolded') || '[]'));
let detail = null; // the item shown, with its secrets: { id, item, linked }
let pendingList = [];
let agentsCache = { at: 0, list: [] };
let undoTimer = 0;

const $ = (s) => root.querySelector(s);
const kindOf = (key) => data.kinds.find((k) => k.key === key) ?? data.kinds[0] ?? { key: 'login', label: 'Login', fields: [] };
const when = (iso) => {
  if (!iso) return '';
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
};
// {{vault:NAME}} or {{vault:NAME.FIELD}}: how the API client, Publish, Tools and .env files use an item
const refOf = (name, field = '') => `{{vault:${name}${field ? `.${field}` : ''}}}`;

export const vaultMenu = {
  init(o = {}) {
    opts = { ...opts, ...o };
  },
  show() {
    root = document.getElementById('view-vault');
    if (!root) return;
    if (!root.dataset.built) build();
    load();
  },
  hide() {
    hideAll();
  },
};

// ---------- the page ----------

function build() {
  root.dataset.built = '1';
  root.classList.add('vt-page');
  root.innerHTML = `
    <aside class="nx-side vt-side">
      <div class="sidebar-head">
        <h2 class="nx-row">Vault <span class="muted" data-r="count"></span><span class="spacer"></span><button class="btn tiny primary" type="button" data-a="new" title="Add an item">+ New</button></h2>
        <div class="search"><input type="search" data-r="q" placeholder="Search name, URL, username, tags..." spellcheck="false" autocomplete="off" /></div>
        <div class="chips vt-kinds" data-r="kinds"></div>
        <div class="vt-tagbar" data-r="tagbar" hidden></div>
      </div>
      <div class="bulk-bar vt-bulk" data-r="bulk"></div>
      <div class="vt-list" data-r="list"></div>
      <div class="vt-sidefoot">
        <button class="btn tiny" type="button" data-a="log" title="What agents asked for, and the answers">Requests from agents <b class="vt-badge" data-r="badge"></b></button>
        <button class="btn tiny" type="button" data-a="import" title="Import logins from a browser's CSV">Import</button>
        <button class="btn tiny" type="button" data-a="export" title="Download every login as a browser CSV (plain text)">Export</button>
      </div>
    </aside>
    <section class="nx-main vt-main">
      <div class="vt-narrow"><button class="btn small" type="button" data-a="back">‹ Items</button><b data-r="ntitle"></b></div>
      <div class="vt-scroll" data-r="main"></div>
    </section>
    <div class="vt-undo" data-r="undo" hidden></div>`;
  $('[data-r=q]').addEventListener('input', (e) => {
    query = e.target.value.trim().toLowerCase();
    renderList();
  });
  root.addEventListener('click', onClick);
  // (before the list's own click: a click that toggles the selection is taken there and opens nothing)
  bulk.attach($('[data-r=list]'), $('[data-r=bulk]'));
  $('[data-r=list]').addEventListener('keydown', (e) => {
    if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('.vt-row')) {
      e.preventDefault();
      e.target.click();
    }
  });
  $('[data-r=list]').addEventListener('click', (e) => {
    if (e.defaultPrevented || e.target.closest('.bulk-check')) return;
    const f = e.target.closest('[data-folder]');
    if (f) {
      const name = f.dataset.folder;
      if (folded.has(name)) folded.delete(name);
      else folded.add(name);
      remember('neximus.vaultFolded', JSON.stringify([...folded]));
      renderList();
      return;
    }
    const tag = e.target.closest('[data-tag]');
    if (tag) {
      e.stopPropagation();
      tagFilter = tag.dataset.tag;
      renderList();
      return;
    }
    const row = e.target.closest('[data-id]');
    if (row) select(row.dataset.id);
  });
}

// ---------- bulk delete (web/js/bulk.js) ----------

const itemOf = (id) => data.items.find((i) => i.id === id);

const bulk = createBulk({
  one: 'secret',
  many: 'secrets',
  redraw: () => renderList(),
  done: async () => {
    await load();
    if (detail && !itemOf(detail.id)) {
      hideAll();
      detail = null;
      selected = null;
      setNarrow(null);
      renderMain();
    }
  },
  actions: [
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      subtitle: 'Deleted secrets cannot be brought back. Connections that take their login from one keep the username and password they have now.',
      // on top of the list: the number typed, as "delete 3 secrets"
      typed: (n) => `delete ${n} secret${n === 1 ? '' : 's'}`,
      applies: (id) => (itemOf(id) ? true : 'gone'),
      warn: (id) => {
        const i = itemOf(id);
        const w = [];
        if (i?.linked) w.push(`${i.linked} connection${i.linked === 1 ? ' takes' : 's take'} the login from it: kept, unlinked`);
        if (i?.agentsAllowed?.length) w.push(`${i.agentsAllowed.length} agent${i.agentsAllowed.length === 1 ? '' : 's'} may read it without asking`);
        return w.join('; ') || null;
      },
      detail: (id) => itemOf(id)?.kindLabel ?? null,
      chunk: 5,
      runMany: (ids) => post('/api/vault/bulk', { action: 'delete', ids }).then((r) => r.results),
    },
  ],
});

async function load() {
  try {
    data = await get('/api/vault');
    loaded = true;
  } catch (err) {
    toast(err.message, 'error');
    return;
  }
  if (selected && !data.items.some((i) => i.id === selected)) selected = null;
  renderList();
  if (mode === 'view') {
    if (selected && detail?.id !== selected) openItem(selected);
    else renderMain();
  } else if (mode === 'log') renderLog();
}

function filtered() {
  return data.items.filter((i) => {
    if (kindFilter && i.kind !== kindFilter) return false;
    if (tagFilter && !i.tags.includes(tagFilter)) return false;
    if (!query) return true;
    return [i.name, i.url, i.username, i.folder, ...i.tags].some((t) => (t || '').toLowerCase().includes(query));
  });
}

function renderList() {
  if (!root) return;
  $('[data-r=count]').textContent = data.items.length ? String(data.items.length) : '';
  const counts = {};
  for (const i of data.items) counts[i.kind] = (counts[i.kind] ?? 0) + 1;
  $('[data-r=kinds]').innerHTML = [['', 'All', data.items.length], ...data.kinds.map((k) => [k.key, k.label, counts[k.key] ?? 0])]
    .map(([key, label, n]) => `<button type="button" class="chip${kindFilter === key ? ' active' : ''}" data-kind="${esc(key)}">${esc(label)}${n ? ` <b>${n}</b>` : ''}</button>`)
    .join('');
  const tagbar = $('[data-r=tagbar]');
  tagbar.hidden = !tagFilter;
  tagbar.innerHTML = tagFilter ? `<span class="muted">Tag</span> <button type="button" class="chip active" data-a="untag" title="Show every tag">#${esc(tagFilter)} ✕</button>` : '';
  const list = filtered();
  const box = $('[data-r=list]');
  // (nothing listed: no bar; the full list below sets it again)
  bulk.update(data.items.map((i) => ({ id: i.id, label: i.name })), []);
  $('[data-r=bulk]').innerHTML = '';
  if (!loaded) {
    box.innerHTML = '<p class="muted vt-pad">Loading…</p>';
    return;
  }
  if (!data.items.length) {
    box.innerHTML = `<div class="vt-pad muted"><p>The Vault is empty.</p><p>Add a login, a note, an SSH key, a card or a bank account with <b>+ New</b>, or import the passwords a browser exported (<b>Import</b>).</p></div>`;
    return;
  }
  if (!list.length) {
    box.innerHTML = '<p class="muted vt-pad">Nothing matches.</p>';
    return;
  }
  const groups = new Map();
  for (const i of list) {
    const f = i.folder || '';
    if (!groups.has(f)) groups.set(f, []);
    groups.get(f).push(i);
  }
  const keys = [...groups.keys()].sort((a, b) => (a === '') - (b === '') || a.localeCompare(b));
  // the bulk selection: every item, the shown ones (a folded folder hides its items, as the filter does)
  bulk.update(
    data.items.map((i) => ({ id: i.id, label: i.name })),
    keys.flatMap((f) => (folded.has(f) && !query ? [] : groups.get(f).map((i) => i.id))),
  );
  $('[data-r=bulk]').innerHTML = bulk.barHtml();
  picking = bulk.selected().length > 0;
  box.innerHTML = keys
    .map((f) => {
      const items = groups.get(f);
      const shut = folded.has(f) && !query;
      return `<div class="vt-group">
        <button type="button" class="vt-folder" data-folder="${esc(f)}" aria-expanded="${!shut}"><span class="vt-tw">${shut ? '▸' : '▾'}</span><span>${esc(f || 'No folder')}</span><small>${items.length}</small></button>
        ${shut ? '' : items.map(rowHtml).join('')}</div>`;
    })
    .join('');
}

// while items are selected the list shows the selection, else the item open
let picking = false;

function rowHtml(i) {
  const tags = i.tags.map((t) => `<span class="vt-tagchip" data-tag="${esc(t)}" title="Show only #${esc(t)}">#${esc(t)}</span>`).join('');
  const mark = picking ? (bulk.isSelected(i.id) ? ' bulk-selected' : '') : i.id === selected && mode !== 'log' ? ' active' : '';
  return `<div role="button" tabindex="0" class="vt-row${mark}" data-id="${esc(i.id)}" data-bulk-row="${esc(i.id)}">${bulk.checkHtml(i.id)}
    <span class="nx-tag vt-k-${esc(i.kind)}">${KIND_TAG[i.kind] ?? 'ITEM'}</span>
    <span class="vt-row-text"><span class="vt-row-name">${esc(i.name)}${i.agentsAllowed.length ? ' <span class="vt-mini" title="Agents allowed always">⚙</span>' : ''}</span>
    <small class="muted">${esc(i.subtitle || i.url || i.kindLabel)}</small>${tags ? `<span class="vt-row-tags">${tags}</span>` : ''}</span></div>`;
}

function setNarrow(title) {
  root.toggleAttribute('data-detail', title !== null);
  $('[data-r=ntitle]').textContent = title ?? '';
}

async function onClick(e) {
  const kind = e.target.closest('[data-kind]');
  if (kind && root.contains(kind) && kind.closest('[data-r=kinds]')) {
    kindFilter = kind.dataset.kind;
    remember('neximus.vaultKind', kindFilter);
    renderList();
    return;
  }
  const a = e.target.closest('[data-a]')?.dataset.a;
  if (!a) return;
  if (a === 'new') return newItem();
  if (a === 'untag') {
    tagFilter = '';
    return renderList();
  }
  if (a === 'back') {
    mode = 'view';
    selected = null;
    detail = null;
    setNarrow(null);
    renderList();
    return renderMain();
  }
  if (a === 'log') return showLog();
  if (a === 'import') return importCsv();
  if (a === 'export') return exportCsv();
}

// ---------- one item ----------

async function select(id) {
  if (mode === 'edit' || mode === 'new') {
    const leave = await confirmAction({ title: 'Leave the form?', html: '<p>Your changes in the form are not saved.</p>', label: 'Leave', kind: 'danger' });
    if (!leave) return;
  }
  openItem(id);
}

async function openItem(id) {
  hideAll();
  selected = id;
  remember('neximus.vaultItem', id);
  mode = 'view';
  renderList();
  const summary = data.items.find((i) => i.id === id);
  setNarrow(summary?.name ?? '');
  try {
    const item = await post(`/api/vault/items/${enc(id)}/reveal`);
    if (selected !== id) return;
    detail = { id, item, linked: item.linked ?? [] };
  } catch (err) {
    detail = null;
    $('[data-r=main]').innerHTML = `<div class="nx-empty"><b>${esc(summary?.name ?? 'This item')}</b><p class="bad">${esc(err.message)}</p></div>`;
    return;
  }
  renderMain();
}

function renderMain() {
  if (!root) return;
  const main = $('[data-r=main]');
  if (mode === 'log') return renderLog();
  if (!detail || detail.id !== selected) {
    setNarrow(null);
    main.innerHTML = `<div class="nx-empty vt-empty"><b>Vault</b>
      <p>Logins, secure notes, SSH keys, payment cards and bank accounts, encrypted for this machine. Values stay hidden until you click the eye, and copied ones leave the clipboard after 30 seconds.</p>
      <p class="muted">An agent asks for a value with <code>nx-vault get NAME</code> in its terminal; you allow it once, always, or refuse.</p>
      <p><button class="btn primary" type="button" data-a="new">+ New item</button></p></div>`;
    return;
  }
  const it = detail.item;
  const k = kindOf(it.kind);
  const secrets = [];
  const valueRow = (label, value, { secret = false, multiline = false, link = false, ref = '' } = {}) => {
    if (!value) return '';
    const i = secrets.push(value) - 1;
    const shown = secret ? DOTS : esc(value);
    const body = link && /^https?:\/\//i.test(value) ? `<a href="${esc(value)}" target="_blank" rel="noopener noreferrer">${esc(value)}</a>` : `<code class="${multiline ? 'vt-multi' : ''}" data-v="${i}">${shown}</code>`;
    return `<div class="vt-field"><span class="vt-label">${esc(label)}</span><div class="vt-value${secret ? ' secret' : ''}">${body}
      <span class="vt-tools">${secret ? `<button type="button" class="btn tiny vt-eye" data-eye="${i}" title="Show for 20 seconds" aria-label="Show ${esc(label)}">${eyeSvg()}</button>` : ''}
      <button type="button" class="btn tiny" data-copy="${i}" data-what="${esc(label)}" data-secret="${secret ? 1 : ''}" title="Copy${secret ? ' (cleared from the clipboard after 30 s)' : ''}">Copy</button>
      ${ref ? `<button type="button" class="btn tiny" data-ref="${esc(ref)}" title="Copy the reference ${esc(ref)} (for the API client, Publish, Tools and .env files)">{ }</button>` : ''}</span></div></div>`;
  };
  const fields = k.fields.map((f) => valueRow(f.label, it.values?.[f.key] ?? '', { secret: f.secret, multiline: f.multiline, link: f.key === 'url', ref: refOf(it.name, f.key === 'password' ? '' : f.key) })).join('');
  const own = (it.fields ?? []).map((f) => valueRow(f.name, f.value, { secret: f.secret, ref: refOf(it.name, f.name) })).join('');
  const notes = valueRow('Notes', it.notes, { secret: true, multiline: true, ref: refOf(it.name, 'notes') });
  const tags = it.tags.map((t) => `<span class="vt-tagchip">#${esc(t)}</span>`).join(' ');
  const linked = detail.linked;
  main.innerHTML = `
    <div class="vt-head">
      <span class="nx-tag vt-k-${esc(it.kind)}">${KIND_TAG[it.kind] ?? 'ITEM'}</span>
      <h2>${esc(it.name)}</h2>
      <span class="muted">${esc(it.kindLabel)}${it.folder ? ` · ${esc(it.folder)}` : ''}</span>
      <span class="vt-head-tags">${tags}</span>
      <span class="spacer"></span>
      <div class="vt-head-btns">
        <button class="btn small primary" type="button" data-do="edit">Edit</button>
        <button class="btn small" type="button" data-do="history" title="The old values of its secrets">History${it.historyCount ? ` <b>${it.historyCount}</b>` : ''}</button>
        <button class="btn small danger" type="button" data-do="delete">Delete</button>
      </div>
    </div>
    <section class="nx-card vt-card">${fields || own || notes ? `${fields}${own}${notes}` : '<p class="muted">No value saved yet: Edit to add some.</p>'}</section>
    <section class="nx-card vt-card">
      <h4>Used by</h4>
      ${linked.length
        ? `<div class="vt-links">${linked.map((l) => `<div class="vt-link"><span class="pill">${esc(l.label)}</span><b>${esc(l.name || l.id)}</b><span class="spacer"></span><span class="vt-tools"><button class="btn tiny" type="button" data-open="${esc(l.collection)}">Open</button><button class="btn tiny" type="button" data-unlink="${esc(l.collection)}|${esc(l.id)}" title="It keeps the username and password it has now">Unlink</button></span></div>`).join('')}</div>`
        : `<p class="muted">No SSH server, SQL or Redis / MongoDB connection takes its login from this item. In their edit dialog, <b>From the Vault…</b> next to the username links one: it then follows this item when it changes.</p>`}
    </section>
    <section class="nx-card vt-card">
      <h4>Agents allowed always</h4>
      <div class="vt-agents" data-r="agents"><span class="muted">…</span></div>
      <p class="muted vt-hint">An agent asks with <code>nx-vault get "${esc(it.name)}"</code> (or <code>--field username</code>…) in its terminal. Unless it is listed here, you are asked each time: once, always, or refuse.</p>
    </section>
    <p class="muted vt-meta">Changed ${esc(when(it.updatedAt))} · created ${esc(when(it.createdAt))} · reference <code>${esc(refOf(it.name))}</code></p>`;
  main.querySelectorAll('[data-eye]').forEach((b) => b.addEventListener('click', () => toggleShow(main, b.dataset.eye, secrets[b.dataset.eye], b.getAttribute('aria-label'))));
  main.querySelectorAll('[data-copy]').forEach((b) => b.addEventListener('click', () => (b.dataset.secret ? copySecret(secrets[b.dataset.copy], b.dataset.what) : copyPlain(secrets[b.dataset.copy], b.dataset.what))));
  main.querySelectorAll('[data-ref]').forEach((b) => b.addEventListener('click', () => copyPlain(b.dataset.ref, 'Reference')));
  main.querySelector('[data-do=edit]').addEventListener('click', () => editItem());
  main.querySelector('[data-do=history]').addEventListener('click', () => historyDialog());
  main.querySelector('[data-do=delete]').addEventListener('click', () => deleteItem());
  main.querySelectorAll('[data-open]').forEach((b) => b.addEventListener('click', () => opts.setView({ servers: 'ssh', databases: 'sql', nosqlConnections: 'nosql' }[b.dataset.open] ?? 'agents')));
  main.querySelectorAll('[data-unlink]').forEach((b) =>
    b.addEventListener('click', async () => {
      const [collection, recordId] = b.dataset.unlink.split('|');
      try {
        await post('/api/vault/link', { collection, recordId, itemId: null });
        detail.linked = detail.linked.filter((l) => !(l.collection === collection && l.id === recordId));
        renderMain();
        toast('Unlinked: it keeps the login it has now.', 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    }),
  );
  renderAgents(it);
}

const eyeSvg = (off = false) => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/>${off ? '<path d="M4 4l16 16"/>' : ''}</svg>`;

// Shows one secret for SHOW_MS, then hides it again (or hides it at once when shown). In the Android app with
// "biometric before Vault values" on, showing asks for the fingerprint first (hiding never does).
const showTimers = new Map();
async function toggleShow(scope, i, value, what = 'Show a Vault value') {
  const code = scope.querySelector(`[data-v="${i}"]`);
  const eye = scope.querySelector(`[data-eye="${i}"]`);
  if (!code) return;
  const hide = () => {
    code.textContent = DOTS;
    code.classList.remove('shown');
    if (eye) eye.innerHTML = eyeSvg();
    clearTimeout(showTimers.get(code));
    showTimers.delete(code);
  };
  if (showTimers.has(code)) return hide();
  if (!(await vaultUnlock(`${what} (Vault)`))) return undefined;
  if (!code.isConnected) return undefined;
  code.textContent = value;
  code.classList.add('shown');
  if (eye) eye.innerHTML = eyeSvg(true);
  showTimers.set(code, setTimeout(hide, SHOW_MS));
}

// Leaving the item, the page or the form: every shown value is hidden and the plain values are dropped.
function hideAll() {
  for (const t of showTimers.values()) clearTimeout(t);
  showTimers.clear();
  detail = null;
}

async function agentsList() {
  if (Date.now() - agentsCache.at < 10000) return agentsCache.list;
  try {
    agentsCache = { at: Date.now(), list: await get('/api/agents') };
  } catch {
    // names unknown: ids are shown
  }
  return agentsCache.list;
}

async function renderAgents(it) {
  const box = $('[data-r=agents]');
  const all = await agentsList();
  if (!box || !box.isConnected || detail?.id !== it.id) return;
  const nameOf = (id) => all.find((a) => a.id === id)?.name ?? `(an agent that is gone: ${id})`;
  const allowed = it.agentsAllowed ?? [];
  const others = all.filter((a) => !allowed.includes(a.id));
  box.innerHTML = `${allowed.length ? allowed.map((id) => `<span class="vt-agent"><b>${esc(nameOf(id))}</b><button type="button" class="btn tiny" data-rm="${esc(id)}" title="Ask again next time">✕</button></span>`).join('') : '<span class="muted">None: every agent is asked.</span>'}
    ${others.length ? `<select data-add aria-label="Allow an agent always"><option value="">Allow an agent always…</option>${others.map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('')}</select>` : ''}`;
  const save = async (list) => {
    try {
      const s = await req('PUT', `/api/vault/items/${enc(it.id)}/agents`, { agents: list });
      it.agentsAllowed = s.agentsAllowed;
      const row = data.items.find((x) => x.id === it.id);
      if (row) row.agentsAllowed = s.agentsAllowed;
      renderList();
      renderAgents(it);
    } catch (err) {
      toast(err.message, 'error');
    }
  };
  box.querySelectorAll('[data-rm]').forEach((b) => b.addEventListener('click', () => save(allowed.filter((x) => x !== b.dataset.rm))));
  box.querySelector('[data-add]')?.addEventListener('change', (e) => e.target.value && save([...allowed, e.target.value]));
}

// ---------- copy ----------

let clipTimer = 0;
let clipValue = null;

// A secret to the clipboard, cleared after CLEAR_MS when the clipboard still holds it. The Clipboard API needs a
// secure context (https, or localhost): over plain http the page copies through a selection and cannot clear it.
async function copySecret(value, what = 'Value') {
  if (!(await vaultUnlock(`Copy ${what} (Vault)`))) return;
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(value);
      clipValue = value;
      clearTimeout(clipTimer);
      clipTimer = setTimeout(() => clearClipboard(value), CLEAR_MS);
      toast(`${what} copied: the clipboard is cleared in 30 s.`, 'ok');
      return;
    } catch {
      // not allowed now (no focus...): the selection copy below
    }
  }
  if (selectionCopy(value)) toast(`${what} copied. This page is not on https, so it cannot clear the clipboard: clear it yourself when done.`, 'warn');
  else toast('Could not copy: select the value and copy it yourself.', 'error');
}

async function copyPlain(value, what = 'Value') {
  try {
    if (!window.isSecureContext || !navigator.clipboard?.writeText) throw new Error('no clipboard');
    await navigator.clipboard.writeText(value);
  } catch {
    if (!selectionCopy(value)) return toast('Could not copy.', 'error');
  }
  toast(`${what} copied.`, 'ok');
}

function selectionCopy(text) {
  const area = el('<textarea class="vt-offscreen" readonly></textarea>');
  area.value = text;
  document.body.append(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  }
  area.remove();
  return ok;
}

// Empties the clipboard when it still holds `value`. Reading it needs the browser's permission: when it is granted
// the clipboard is compared first; when it is not, it is emptied (the user asked for this copy to go away). A page
// without the focus cannot write it: then it is done when the focus comes back.
async function clearClipboard(value) {
  if (clipValue !== value) return;
  let current;
  try {
    const p = await navigator.permissions?.query({ name: 'clipboard-read' });
    if (p?.state === 'granted') current = await navigator.clipboard.readText();
  } catch {
    current = undefined;
  }
  if (current !== undefined && current !== value) {
    clipValue = null;
    return;
  }
  try {
    await navigator.clipboard.writeText('');
    clipValue = null;
  } catch {
    window.addEventListener('focus', () => setTimeout(() => clearClipboard(value), 200), { once: true });
  }
}

// ---------- the form ----------

function newItem() {
  hideAll();
  mode = 'new';
  newKind = kindFilter || 'login';
  renderList();
  setNarrow('New item');
  renderForm(null);
}

function editItem() {
  if (!detail) return;
  mode = 'edit';
  setNarrow(detail.item.name);
  renderForm(detail.item);
}

function renderForm(it) {
  const main = $('[data-r=main]');
  const k = kindOf(it?.kind ?? newKind);
  const fieldHtml = (f) => {
    const v = it?.values?.[f.key] ?? '';
    const gen = f.secret && ['password', 'passphrase'].includes(f.key);
    if (f.multiline) return `<label class="field vt-wide"><span>${esc(f.label)}</span>${f.secret ? `<div class="vt-secret-area"><textarea name="v:${esc(f.key)}" rows="5" spellcheck="false" class="vt-masked">${esc(v)}</textarea><button type="button" class="btn tiny vt-eye" data-feye="v:${esc(f.key)}" title="Show for 20 seconds">${eyeSvg()}</button></div>` : `<textarea name="v:${esc(f.key)}" rows="4" spellcheck="false">${esc(v)}</textarea>`}</label>`;
    return `<div class="field${gen ? ' vt-wide' : ''}"><span>${esc(f.label)}</span><div class="input-row">
      <input name="v:${esc(f.key)}" value="${esc(v)}" ${f.secret ? 'type="password" autocomplete="new-password"' : 'autocomplete="off"'} spellcheck="false" ${f.key === 'url' ? 'inputmode="url"' : ''} />
      ${f.secret ? `<button type="button" class="btn small vt-eye" data-feye="v:${esc(f.key)}" title="Show for 20 seconds">${eyeSvg()}</button>` : ''}
      ${gen ? `<button type="button" class="btn small" data-gen="v:${esc(f.key)}" title="Make a new password">Generate</button>` : ''}
    </div>${gen ? `<div class="vt-gen" data-genbox="v:${esc(f.key)}" hidden></div>` : ''}</div>`;
  };
  main.innerHTML = `
    <form class="vt-form" autocomplete="off">
      <div class="vt-head"><h2>${it ? `Edit ${esc(it.name)}` : 'New item'}</h2></div>
      <div class="vt-grid">
        <label class="field"><span>Kind</span><select name="kind" ${it ? 'disabled' : ''}>${data.kinds.map((x) => `<option value="${esc(x.key)}"${x.key === k.key ? ' selected' : ''}>${esc(x.label)}</option>`).join('')}</select></label>
        <label class="field"><span>Name <small class="muted">(how agents and references find it)</small></span><input name="name" value="${esc(it?.name ?? '')}" required maxlength="120" spellcheck="false" placeholder="e.g. GitHub, Prod DB" /></label>
        <label class="field"><span>Folder</span><input name="folder" value="${esc(it?.folder ?? '')}" list="vt-folders" spellcheck="false" placeholder="No folder" /></label>
        <label class="field"><span>Tags <small class="muted">(comma separated)</small></span><input name="tags" value="${esc((it?.tags ?? []).join(', '))}" spellcheck="false" placeholder="work, db" /></label>
      </div>
      <datalist id="vt-folders">${data.folders.map((f) => `<option value="${esc(f)}"></option>`).join('')}</datalist>
      <div class="vt-grid">${k.fields.map(fieldHtml).join('') || '<p class="muted vt-wide">A secure note: write it in Notes below.</p>'}</div>
      <label class="field"><span>Notes <small class="muted">(encrypted)</small></span><div class="vt-secret-area"><textarea name="notes" rows="${k.key === 'note' ? 9 : 4}" spellcheck="false" class="${it?.notes ? 'vt-masked' : ''}">${esc(it?.notes ?? '')}</textarea>${it?.notes ? `<button type="button" class="btn tiny vt-eye" data-feye="notes" title="Show for 20 seconds">${eyeSvg()}</button>` : ''}</div></label>
      <h4>Fields of your own</h4>
      <div class="vt-own" data-r="own"></div>
      <p><button type="button" class="btn small" data-add-field>+ Add a field</button></p>
      <p class="form-error" data-r="err"></p>
      <div class="vt-formbtns"><button class="btn primary" type="submit">${it ? 'Save' : 'Add to the Vault'}</button><button class="btn" type="button" data-cancel>Cancel</button></div>
    </form>`;
  const form = main.querySelector('form');
  const own = main.querySelector('[data-r=own]');
  const addOwn = (f = { name: '', value: '', secret: false }) => {
    const row = el(`<div class="vt-ownrow">
      <input data-o="name" value="${esc(f.name)}" placeholder="Name" spellcheck="false" aria-label="Field name" />
      <input data-o="value" value="${esc(f.value)}" placeholder="Value" spellcheck="false" ${f.secret ? 'type="password" autocomplete="new-password"' : 'autocomplete="off"'} aria-label="Field value" />
      <label class="check small" title="Hidden like a password (encrypted)"><input type="checkbox" data-o="secret" ${f.secret ? 'checked' : ''} /> Hidden</label>
      <button type="button" class="btn tiny" data-o="rm" title="Remove this field">✕</button></div>`);
    row.querySelector('[data-o=secret]').addEventListener('change', (e) => (row.querySelector('[data-o=value]').type = e.target.checked ? 'password' : 'text'));
    row.querySelector('[data-o=rm]').addEventListener('click', () => row.remove());
    own.append(row);
  };
  (it?.fields ?? []).forEach(addOwn);
  main.querySelector('[data-add-field]').addEventListener('click', () => addOwn());
  form.elements.kind.addEventListener('change', (e) => {
    newKind = e.target.value;
    const keep = { name: form.elements.name.value, folder: form.elements.folder.value, tags: form.elements.tags.value, notes: form.elements.notes.value };
    renderForm(null);
    const f2 = $('[data-r=main] form');
    for (const [key, v] of Object.entries(keep)) f2.elements[key].value = v;
  });
  // the eye of a form field: shown for 20 s
  main.querySelectorAll('[data-feye]').forEach((b) =>
    b.addEventListener('click', () => {
      const input = form.elements[b.dataset.feye];
      const isArea = input.tagName === 'TEXTAREA';
      const hidden = isArea ? input.classList.contains('vt-masked') : input.type === 'password';
      const hide = () => {
        if (isArea) input.classList.add('vt-masked');
        else input.type = 'password';
        b.innerHTML = eyeSvg();
      };
      clearTimeout(b._t);
      if (!hidden) return hide();
      if (isArea) input.classList.remove('vt-masked');
      else input.type = 'text';
      b.innerHTML = eyeSvg(true);
      b._t = setTimeout(hide, SHOW_MS);
    }),
  );
  main.querySelectorAll('[data-gen]').forEach((b) => b.addEventListener('click', () => toggleGenerator(main.querySelector(`[data-genbox="${b.dataset.gen}"]`), form.elements[b.dataset.gen])));
  main.querySelector('[data-cancel]').addEventListener('click', () => {
    mode = 'view';
    if (it) openItem(it.id);
    else {
      setNarrow(null);
      renderMain();
    }
  });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const body = {
      id: it?.id ?? '',
      kind: k.key,
      name: form.elements.name.value,
      folder: form.elements.folder.value,
      tags: form.elements.tags.value.split(',').map((t) => t.trim()).filter(Boolean),
      notes: form.elements.notes.value,
      values: Object.fromEntries(k.fields.map((f) => [f.key, form.elements[`v:${f.key}`].value])),
      fields: [...own.querySelectorAll('.vt-ownrow')].map((r) => ({ name: r.querySelector('[data-o=name]').value, value: r.querySelector('[data-o=value]').value, secret: r.querySelector('[data-o=secret]').checked })),
    };
    const btn = form.querySelector('[type=submit]');
    btn.disabled = true;
    try {
      const saved = it ? await req('PUT', `/api/vault/items/${enc(it.id)}`, body) : await post('/api/vault/items', body);
      toast(it ? `Saved ${saved.name}` : `${saved.name} added to the Vault`, 'ok');
      mode = 'view';
      await load();
      openItem(saved.id);
    } catch (err) {
      main.querySelector('[data-r=err]').textContent = err.message;
    } finally {
      btn.disabled = false;
    }
  });
  (it ? form.elements.name : form.elements.kind).focus();
}

// ---------- the password generator ----------

const GEN_DEFAULTS = { mode: 'chars', length: 20, upper: true, lower: true, digits: true, symbols: true, noLookalikes: false, words: 5, separator: '-' };
const genOpts = () => {
  try {
    return { ...GEN_DEFAULTS, ...JSON.parse(recall('neximus.vaultGen') || '{}') };
  } catch {
    return { ...GEN_DEFAULTS };
  }
};

function toggleGenerator(box, target) {
  if (!box.hidden) {
    box.hidden = true;
    box.innerHTML = '';
    return;
  }
  const o = genOpts();
  const check = (key, label) => `<label class="check small"><input type="checkbox" data-g="${key}" ${o[key] ? 'checked' : ''} /> ${label}</label>`;
  box.innerHTML = `
    <div class="vt-gen-row"><label class="field"><span>Make</span><select data-g="mode"><option value="chars"${o.mode === 'chars' ? ' selected' : ''}>Characters</option><option value="words"${o.mode === 'words' ? ' selected' : ''}>Words (a passphrase)</option></select></label>
      <label class="field" data-only="chars"><span>Length <b data-r="len">${o.length}</b></span><input type="range" min="4" max="128" value="${o.length}" data-g="length" /></label>
      <label class="field" data-only="words"><span>Words</span><input type="number" min="3" max="12" value="${o.words}" data-g="words" /></label>
      <label class="field" data-only="words"><span>Separator</span><input maxlength="3" value="${esc(o.separator)}" data-g="separator" spellcheck="false" /></label></div>
    <div class="vt-gen-row">${check('upper', 'A–Z')}${check('lower', 'a–z')}${check('digits', '0–9')}${check('symbols', '!@#…')}${check('noLookalikes', 'No look-alikes (0 O 1 l I)')}</div>
    <div class="vt-gen-out"><code data-r="pw">…</code><button type="button" class="btn tiny" data-r="again" title="Another one">↻</button><button type="button" class="btn small primary" data-r="use">Use</button></div>`;
  box.hidden = false;
  const read = () => {
    const v = (k) => box.querySelector(`[data-g=${k}]`);
    return { mode: v('mode').value, length: Number(v('length').value), upper: v('upper').checked, lower: v('lower').checked, digits: v('digits').checked, symbols: v('symbols').checked, noLookalikes: v('noLookalikes').checked, words: Number(v('words').value) || 5, separator: v('separator').value };
  };
  let seq = 0;
  const make = async () => {
    const c = read();
    remember('neximus.vaultGen', JSON.stringify(c));
    for (const n of box.querySelectorAll('[data-only]')) n.hidden = n.dataset.only !== c.mode;
    box.querySelector('[data-r=len]').textContent = String(c.length);
    const mine = ++seq;
    try {
      const r = await post('/api/vault/generate', { ...c, words: c.mode === 'words' ? c.words : 0 });
      if (mine === seq) box.querySelector('[data-r=pw]').textContent = r.password;
    } catch (err) {
      box.querySelector('[data-r=pw]').textContent = err.message;
    }
  };
  box.addEventListener('input', make);
  box.querySelector('[data-r=again]').addEventListener('click', make);
  box.querySelector('[data-r=use]').addEventListener('click', () => {
    target.value = box.querySelector('[data-r=pw]').textContent;
    target.dispatchEvent(new Event('input', { bubbles: true }));
    box.hidden = true;
    box.innerHTML = '';
    toast('Generated password put in the form: Save to keep it (the old one goes to the history).', 'ok');
  });
  make();
}

// ---------- history, delete ----------

async function historyDialog() {
  const it = detail?.item;
  if (!it) return;
  let rows;
  try {
    rows = await post(`/api/vault/items/${enc(it.id)}/history`);
  } catch (err) {
    return toast(err.message, 'error');
  }
  await openDialog({
    title: `History of ${it.name}`,
    width: 'mid',
    html: rows.length
      ? `<p class="muted">The values its secrets had before, newest first (the last 30 are kept).</p><div class="vt-hist">${rows
          .map((h, i) => `<div class="vt-histrow"><span class="vt-hist-what"><b>${esc(h.label || h.field)}</b><small class="muted">until ${esc(when(h.until))}</small></span>
            <code data-v="${i}">${DOTS}</code><span class="vt-tools"><button type="button" class="btn tiny vt-eye" data-eye="${i}" title="Show for 20 seconds">${eyeSvg()}</button><button type="button" class="btn tiny" data-copy="${i}">Copy</button><button type="button" class="btn tiny" data-restore="${h.index}" title="Put it back (the current value goes to the history)">Restore</button></span></div>`)
          .join('')}</div>`
      : '<p class="muted">No old value yet: when you change a password (or another hidden value), the one it had is kept here.</p>',
    buttons: [],
    cancelLabel: 'Close',
    setup: (d) => {
      d.querySelectorAll('[data-eye]').forEach((b) => b.addEventListener('click', () => toggleShow(d, b.dataset.eye, rows[b.dataset.eye].value, 'Show an old value')));
      d.querySelectorAll('[data-copy]').forEach((b) => b.addEventListener('click', () => copySecret(rows[b.dataset.copy].value, rows[b.dataset.copy].label || 'Old value')));
      d.querySelectorAll('[data-restore]').forEach((b) =>
        b.addEventListener('click', async () => {
          try {
            await post(`/api/vault/items/${enc(it.id)}/history/${b.dataset.restore}/restore`);
            d.close();
            toast('Restored: the value it replaced is in the history now.', 'ok');
            await load();
            openItem(it.id);
          } catch (err) {
            toast(err.message, 'error');
          }
        }),
      );
    },
  });
}

async function deleteItem() {
  const it = detail?.item;
  if (!it) return;
  const linked = detail.linked.length;
  if (linked && !(await confirmAction({ title: `Delete ${it.name}?`, html: `<p>${linked} connection${linked === 1 ? '' : 's'} take${linked === 1 ? 's' : ''} its login from this item: they keep the username and password they have now, unlinked.</p>`, label: 'Delete' }))) return;
  try {
    const r = await req('DELETE', `/api/vault/items/${enc(it.id)}`);
    hideAll();
    selected = null;
    setNarrow(null);
    await load();
    renderMain();
    showUndo(r.item.name, r.undo);
  } catch (err) {
    toast(err.message, 'error');
  }
}

function showUndo(name, id) {
  const bar = $('[data-r=undo]');
  bar.innerHTML = `<span>Deleted <b>${esc(name)}</b>.</span><button class="btn small primary" type="button">Undo</button>`;
  bar.hidden = false;
  clearTimeout(undoTimer);
  undoTimer = setTimeout(() => (bar.hidden = true), 10000);
  bar.querySelector('button').addEventListener('click', async () => {
    bar.hidden = true;
    try {
      const s = await post(`/api/vault/items/${enc(id)}/restore`);
      await load();
      openItem(s.id);
      toast(`${s.name} is back (connections that used it stay unlinked).`, 'ok');
    } catch (err) {
      toast(err.message, 'error');
    }
  });
}

// ---------- import / export ----------

function importCsv() {
  return openDialog({
    title: 'Import passwords',
    html: `<p>A CSV that a browser exported: Chrome or Edge (Settings › Passwords › Export), Firefox (Passwords › … › Export), or another password manager with the columns <code>name, url, username, password, note</code>.</p>
      <label class="field"><span>CSV file</span><input type="file" name="file" accept=".csv,text/csv" /></label>
      <label class="field"><span>Into the folder</span><input name="folder" value="Imported" list="vt-folders-imp" spellcheck="false" /></label>
      <datalist id="vt-folders-imp">${data.folders.map((f) => `<option value="${esc(f)}"></option>`).join('')}</datalist>
      <p class="muted">Every line becomes a login, encrypted for this machine. An item whose name exists gets a number. Delete the CSV afterwards: it holds the passwords in plain text.</p>`,
    buttons: [{ label: 'Import', value: 'ok', kind: 'primary' }],
    submit: async (_v, d) => {
      const file = d.querySelector('[name=file]').files[0];
      if (!file) throw new Error('Choose the CSV file first.');
      if (file.size > 20 << 20) throw new Error('This file is too big for a password export.');
      const text = await file.text();
      const res = await fetch(`/api/vault/import?folder=${enc(d.querySelector('[name=folder]').value)}`, { method: 'POST', headers: { 'Content-Type': 'text/csv' }, body: text });
      const r = await res.json().catch(() => null);
      if (!res.ok) throw new Error(r?.error || `${res.status} ${res.statusText}`);
      toast(`${r.imported} login${r.imported === 1 ? '' : 's'} imported.`, 'ok');
      await load();
      return 'ok';
    },
  });
}

async function exportCsv() {
  const ok = await confirmAction({
    title: 'Export the Vault',
    html: `<p><b>The file holds every password in plain text.</b> Anyone who opens it can read them: import it where you need it, then delete it (and empty the trash).</p><p class="muted">The logins, and the URL, username and password of the other items that have them, as a browser CSV (name, url, username, password, note). Fields of your own are not in it.</p>`,
    label: 'Download the CSV',
    kind: 'danger',
  });
  if (!ok) return;
  const a = el('<a href="/api/vault/export" download hidden></a>');
  document.body.append(a);
  a.click();
  a.remove();
}

// ---------- requests from agents ----------

function showLog() {
  hideAll();
  mode = 'log';
  selected = null;
  renderList();
  setNarrow('Requests from agents');
  renderLog();
}

async function renderLog() {
  const main = $('[data-r=main]');
  let log = [];
  try {
    log = await get('/api/vault/log');
  } catch (err) {
    toast(err.message, 'error');
  }
  if (mode !== 'log') return;
  const canNotify = 'Notification' in window && Notification.permission === 'default';
  main.innerHTML = `
    <div class="vt-head"><h2>Requests from agents</h2><span class="spacer"></span>
      <div class="vt-head-btns">${canNotify ? '<button class="btn small" type="button" data-do="notify" title="When this tab is hidden">Allow notifications</button>' : ''}<button class="btn small danger" type="button" data-do="clear" ${log.length ? '' : 'disabled'}>Clear the log</button></div></div>
    <p class="muted vt-hint">In an agent's terminal, <code>nx-vault get NAME</code> (or <code>--field FIELD</code>) asks for a value; <code>nx-vault list</code> shows the names. You are asked on any page of Neximus; no answer within 2 minutes is a refusal. The value goes to the command only: it is never written in this log.</p>
    <div data-r="pending"></div>
    <section class="nx-card vt-card"><h4>Log <span class="muted">(this machine only, not synced)</span></h4>
    ${log.length
      ? `<div class="vt-tablewrap"><table class="nx-table vt-log"><thead><tr><th>When</th><th>Agent</th><th>Item</th><th>Field</th><th>Answer</th></tr></thead><tbody>${log
          .map((l) => `<tr><td>${esc(when(l.at))}</td><td>${esc(l.agent)}</td><td>${esc(l.item)}</td><td><code>${esc(l.field)}</code></td><td class="${/refused/.test(l.result) ? 'bad' : 'good'}">${esc(l.result)}</td></tr>`)
          .join('')}</tbody></table></div>`
      : '<p class="muted">No agent asked for a value yet.</p>'}</section>`;
  main.querySelector('[data-do=clear]')?.addEventListener('click', async () => {
    if (!(await confirmAction({ title: 'Clear the log?', html: '<p>Every line of the log is deleted.</p>', label: 'Clear' }))) return;
    try {
      await req('DELETE', '/api/vault/log');
      renderLog();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  main.querySelector('[data-do=notify]')?.addEventListener('click', () => Notification.requestPermission().then(() => renderLog()));
  renderPendingCards();
}

function renderPendingCards() {
  const box = root?.querySelector('[data-r=pending]');
  if (!box) return;
  box.innerHTML = pendingList.length
    ? `<section class="nx-card vt-card vt-waiting"><h4>Waiting for you</h4>${pendingList
        .map((p) => `<div class="vt-req"><span>${askText(p)}</span><span class="vt-req-btns">${decisionButtons(p.id)}</span></div>`)
        .join('')}</section>`
    : '';
}

const askText = (p) => `<b>${esc(p.agent)}</b> asks for <b>${esc(p.field)}</b> of <b>${esc(p.item)}</b>`;
const decisionButtons = (id) =>
  `<button type="button" class="btn small primary" data-decide="once" data-req="${esc(id)}">Allow once</button><button type="button" class="btn small" data-decide="always" data-req="${esc(id)}">Always allow this agent</button><button type="button" class="btn small danger" data-decide="deny" data-req="${esc(id)}">Refuse</button>`;

async function decide(id, decision) {
  try {
    await post(`/api/vault/requests/${enc(id)}`, { decision });
    toast(decision === 'deny' ? 'Refused.' : decision === 'always' ? 'Allowed, and from now on without asking.' : 'Allowed once.', decision === 'deny' ? '' : 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
  pendingList = pendingList.filter((p) => p.id !== id);
  paintRequests();
  if (mode === 'log') setTimeout(() => mode === 'log' && renderLog(), 300);
}

// The answer buttons work wherever they are (the dialog, the cards of the log).
document.addEventListener('click', (e) => {
  const b = e.target.closest('[data-decide][data-req]');
  if (!b) return;
  for (const x of document.querySelectorAll(`[data-req="${CSS.escape(b.dataset.req)}"]`)) x.disabled = true;
  decide(b.dataset.req, b.dataset.decide);
});

let askDialog = null;
const notified = new Set();

// The requests waiting for the user (from /ws/events, on every page): a dialog for the first one, a badge on the
// rail, a browser notification for each new one while the tab is hidden.
export function vaultRequests(list) {
  pendingList = Array.isArray(list) ? list : [];
  for (const p of pendingList) {
    if (notified.has(p.id)) continue;
    notified.add(p.id);
    if (document.hidden && 'Notification' in window && Notification.permission === 'granted') {
      try {
        const n = new Notification('Neximus Vault', { body: `${p.agent} asks for ${p.field} of ${p.item}`, tag: `vault-${p.id}`, requireInteraction: true });
        n.onclick = () => {
          window.focus();
          n.close();
        };
      } catch {
        // no notification on this browser
      }
    }
  }
  for (const id of [...notified]) if (!pendingList.some((p) => p.id === id)) notified.delete(id);
  paintRequests();
}

// A tapped Vault notification of the Android app: that request's dialog first. The list may not have come yet over
// /ws/events, so it is asked for.
export async function showVaultRequest(id) {
  if (!pendingList.some((p) => p.id === id)) {
    try {
      const list = await get('/api/vault/requests');
      if (Array.isArray(list)) pendingList = list;
    } catch {
      // the dialog shows what the events gave
    }
  }
  const i = pendingList.findIndex((p) => p.id === id);
  if (i < 0) return toast('That request was answered already, or timed out.');
  pendingList = [pendingList[i], ...pendingList.filter((_, j) => j !== i)];
  paintRequests();
  return undefined;
}

function paintRequests() {
  const badge = document.getElementById('vault-req-count');
  if (badge) badge.textContent = pendingList.length ? String(pendingList.length) : '';
  const inPage = root?.querySelector('[data-r=badge]');
  if (inPage) inPage.textContent = pendingList.length ? String(pendingList.length) : '';
  if (mode === 'log') renderPendingCards();
  const first = pendingList[0];
  if (!first) {
    askDialog?.close();
    return;
  }
  if (!askDialog) {
    askDialog = el(`<dialog class="dialog vt-ask" aria-labelledby="vt-ask-title"><form method="dialog">
      <h3 id="vt-ask-title">An agent asks the Vault</h3><div data-r="body"></div>
      <div class="dialog-actions vt-ask-btns" data-r="btns"></div></form></dialog>`);
    // Escape is no answer: the request waits until answered or timed out (the dialog comes back on the next list)
    askDialog.addEventListener('cancel', (e) => e.preventDefault());
    askDialog.addEventListener('close', () => {
      askDialog?.remove();
      askDialog = null;
    });
    document.body.append(askDialog);
  }
  if (askDialog.dataset.id !== first.id) {
    askDialog.dataset.id = first.id;
    const canNotify = 'Notification' in window && Notification.permission === 'default';
    askDialog.querySelector('[data-r=body]').innerHTML = `<p class="vt-ask-line">${askText(first)}.</p>
      <p class="muted">Asked ${esc(when(first.at))} with <code>nx-vault</code> in its terminal. The value goes to that command only. No answer within 2 minutes is a refusal.</p>
      ${pendingList.length > 1 ? `<p class="muted">${pendingList.length - 1} more request${pendingList.length > 2 ? 's' : ''} after this one.</p>` : ''}
      ${canNotify ? '<p><button type="button" class="btn tiny" data-notify>Notify me when this tab is hidden</button></p>' : ''}`;
    askDialog.querySelector('[data-r=btns]').innerHTML = decisionButtons(first.id);
    askDialog.querySelector('[data-notify]')?.addEventListener('click', (e) => Notification.requestPermission().then(() => e.target.remove()));
  }
  if (!askDialog.open) askDialog.showModal();
}
