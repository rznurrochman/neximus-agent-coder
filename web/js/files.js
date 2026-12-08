import { api } from './api.js';
import { apiSudo, localStatus, onLocalStatus } from './sudo.js';
import { TransferLink } from './transfer-link.js';
import { escapeHtml, formatBytes, formatRate, toast } from './ui.js';
import { openFileEditor } from './editor/file-editor.js';

// The Files menu: this machine on the left, the server (SFTP / FTP / FTPS) on the right, transfers at the bottom.
// On Linux the left side can work as root (the "root" switch): its requests then carry `root`, and the server does
// them through sudo.
//
// In the web version "this machine" is the one Neximus runs on. Files of the browser's own device go up to either
// side (Upload: picked, or dropped from the desktop, folders too) in chunks, and come down as downloads (a folder as
// a .tar.gz). Transfers show how they go (tar+zstd, rsync, sftp ×4, ...) and failed ones can be tried again.

const $ = (id) => document.getElementById(id);
const DRAG_TYPE = 'application/x-neximus-files';

let getMeta = () => ({});
let showView = () => {};
let servers = [];
let transfers = [];
let serverId = localStorage.getItem('neximus.filesServer');
let visible = false;
let connecting = false;
let dragging = null; // { side, names }
const lastState = new Map(); // transfer id -> state, to refresh a folder when something lands in it
let road = null;

const panes = {
  local: { side: 'local', cwd: null, parent: null, entries: [], selected: new Set(), anchor: null, loading: false, error: null, token: 0 },
  remote: { side: 'remote', cwd: null, parent: null, entries: [], selected: new Set(), anchor: null, loading: false, error: null, token: 0 },
};

const findServer = (id) => servers.find((s) => s.id === id);
const current = () => findServer(serverId);
const connected = () => Boolean(current()?.files?.connected);
const PROTOCOL_LABELS = { ssh: 'SFTP', ftp: 'FTP', ftps: 'FTPS', 'ftps-implicit': 'FTPS (implicit)' };
const protocolLabel = (s) => getMeta().fileProtocols?.[s.protocol ?? 'ssh'] ?? PROTOCOL_LABELS[s.protocol ?? 'ssh'] ?? 'SFTP';
const other = (side) => (side === 'local' ? 'remote' : 'local');

// this machine's own path style: "\\" on Windows, "/" on Linux
const sep = () => getMeta().pathSep ?? '\\';
const unix = () => sep() === '/';
// the web version: the machine Neximus runs on, by name (the browser's device is another one)
const machine = () => (getMeta().web ? getMeta().hostname || 'This server' : unix() ? 'This machine' : 'This PC');
const CHUNK = 8 * 1024 * 1024;
const joinLocal = (dir, name) => (dir.endsWith(sep()) ? `${dir}${name}` : `${dir}${sep()}${name}`);
const joinRemote = (dir, name) => (dir === '/' ? `/${name}` : `${dir}/${name}`);
const join = (side, dir, name) => (side === 'local' ? joinLocal(dir, name) : joinRemote(dir, name));
const remoteDirOf = (p) => p.slice(0, p.lastIndexOf('/')) || '/';
const localDirOf = (p) => {
  const dir = p.slice(0, p.lastIndexOf(sep()));
  if (unix()) return dir || '/';
  return /^[A-Za-z]:$/.test(dir) ? `${dir}\\` : dir;
};

// "as root" for the local side: only on Linux, and pointless when Neximus itself runs as root
let localRoot = localStorage.getItem('neximus.filesRoot') === '1';
const canRoot = () => unix() && !localStatus().root && localStatus().hasSudo;
const rootMode = () => localRoot && canRoot();
// whether a side shows permissions (and has Chmod): the server always, this machine when it is not Windows
const hasPerms = (side) => side === 'remote' || unix();

function remember(key, value) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // storage unavailable
  }
}

export function initFiles({ meta, setView }) {
  getMeta = meta;
  showView = setView;
  buildPane('local');
  buildPane('remote');
  onLocalStatus(() => renderPane('local'));
  road = new TransferLink($('transfer-link'), { localLabel: getMeta().hostname || getMeta().machine || 'This machine' });
}

export function setFileServers(list) {
  const wasConnected = connected();
  servers = list;
  if (!findServer(serverId)) serverId = servers[0]?.id ?? null;
  if (wasConnected && !connected()) {
    panes.remote.entries = [];
    panes.remote.cwd = null;
  }
  renderBadge();
  renderBar();
  renderPane('remote');
  if (visible && connected() && panes.remote.cwd == null && !panes.remote.loading) openRemoteStart();
}

export function setTransfers(list) {
  transfers = list;
  road?.setJobs(list);
  // refresh the folder a finished transfer landed in
  const refresh = new Set();
  for (const job of list) {
    const before = lastState.get(job.id);
    lastState.set(job.id, job.state);
    // (an upload from this device can be over before this page saw it running)
    const fresh = before === undefined && job.fromBrowser && Date.now() - (job.endedAt ?? 0) < 15000;
    if ((before === undefined && !fresh) || before === job.state || job.state !== 'done') continue;
    if (job.direction === 'upload' && job.serverId === serverId && remoteDirOf(job.remote) === panes.remote.cwd) refresh.add('remote');
    if (job.direction === 'download' && localDirOf(job.local) === panes.local.cwd) refresh.add('local');
  }
  for (const side of refresh) load(side, panes[side].cwd, { keepSelection: true });
  renderTransfers();
}

export function showFiles() {
  visible = true;
  if (panes.local.cwd == null && !panes.local.loading) openLocalStart();
  if (connected() && panes.remote.cwd == null && !panes.remote.loading) openRemoteStart();
  renderBar();
}

export function hideFiles() {
  visible = false;
}

// From the SSH menu's "Files" button.
// dir: a folder to open (on the server; with id "local", in the local pane), e.g. from the Sites menu
export function openFilesFor(id, dir = '') {
  if (id === 'local') {
    showView('files');
    if (dir) load('local', dir);
    return;
  }
  if (dir) {
    try {
      localStorage.setItem(`neximus.filesRemote.${id}`, dir);
    } catch {
      // not remembered: the server's home opens
    }
  }
  selectServer(id);
  showView('files');
  if (!connected()) connect();
  else if (dir) load('remote', dir);
  else if (panes.remote.cwd == null && !panes.remote.loading) openRemoteStart();
}

// ---------- server bar ----------

function selectServer(id) {
  if (id === serverId) return;
  serverId = id;
  remember('neximus.filesServer', id);
  panes.remote.entries = [];
  panes.remote.cwd = null;
  panes.remote.selected.clear();
  panes.remote.error = null;
  renderBar();
  renderPane('remote');
  if (connected()) openRemoteStart();
}

function renderBar() {
  road?.setServer(findServer(serverId)?.name);
  const s = current();
  const select = $('files-server');
  select.innerHTML = servers.length
    ? servers.map((x) => `<option value="${x.id}" ${x.id === serverId ? 'selected' : ''}>${escapeHtml(x.name)}  (${escapeHtml(protocolLabel(x))})${x.files?.connected ? '  ●' : ''}</option>`).join('')
    : '<option value="">No saved servers</option>';
  select.disabled = !servers.length;
  $('files-dot').style.setProperty('--c', s?.color ?? '#94a3b8');
  $('files-proto').textContent = s ? protocolLabel(s) : '';
  $('files-proto').hidden = !s;
  const on = connected();
  const status = $('files-status');
  status.textContent = !s ? '' : connecting ? 'connecting...' : on ? 'connected' : 'not connected';
  status.style.color = connecting ? '#fb923c' : on ? '#4ade80' : '#9ca3af';
  status.dataset.mood = connecting ? 'stopping' : on ? 'idle' : 'off';
  $('files-url').textContent = s ? ((s.protocol ?? 'ssh') === 'ssh' ? `sftp://${s.username ? `${s.username}@` : ''}${s.host}${s.port ? `:${s.port}` : ''}` : s.resolvedCommand) : '';
  const button = $('files-connect');
  button.textContent = on ? 'Disconnect' : 'Connect';
  button.classList.toggle('primary', !on);
  button.disabled = !s || connecting;
}

$('files-server').addEventListener('change', (e) => selectServer(e.target.value));
$('files-connect').addEventListener('click', () => (connected() ? disconnect() : connect()));

async function connect(trustHostKey) {
  const s = current();
  if (!s || connecting) return;
  connecting = true;
  renderBar();
  renderPane('remote');
  try {
    const res = await fetch(`/api/files/${encodeURIComponent(s.id)}/connect`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ trustHostKey }),
    });
    const data = await res.json().catch(() => null);
    if (res.status === 409 && data?.hostKey) {
      connecting = false;
      if (await confirmHostKey(s, data.hostKey)) return connect(data.hostKey.fingerprint);
      return;
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    s.files = { connected: true, home: data.home };
    toast(`Connected to ${s.name}`, 'ok');
    panes.remote.cwd = null;
    openRemoteStart();
  } catch (err) {
    toast(err.message, 'error');
    panes.remote.error = err.message;
  } finally {
    connecting = false;
    renderBar();
    renderPane('remote');
  }
}

async function disconnect() {
  const s = current();
  if (!s) return;
  const running = transfers.filter((j) => j.serverId === s.id && (j.state === 'running' || j.state === 'queued')).length;
  if (running) {
    const choice = await ask({
      title: 'Disconnect?',
      html: `<p>${running} transfer${running > 1 ? 's' : ''} to <b>${escapeHtml(s.name)}</b> will be cancelled.</p>`,
      buttons: [{ label: 'Disconnect', value: 'yes', kind: 'danger' }],
    });
    if (!choice) return;
  }
  try {
    await api('POST', `/api/files/${encodeURIComponent(s.id)}/disconnect`);
    s.files = { connected: false };
    panes.remote.entries = [];
    panes.remote.cwd = null;
  } catch (err) {
    toast(err.message, 'error');
  }
  renderBar();
  renderPane('remote');
}

export function confirmHostKey(server, key) {
  const html = key.changed
    ? `<p class="hostkey-warn"><b>WARNING: the host key of ${escapeHtml(key.host)} has changed.</b><br />Someone could be intercepting the connection, or the server was reinstalled. Only continue if you know why it changed.</p>`
    : `<p>This is the first connection to <b>${escapeHtml(key.host)}:${key.port}</b> from Neximus. Check that the fingerprint matches the server's before trusting it.</p>`;
  return ask({
    title: key.changed ? 'Host key changed' : 'Trust this server?',
    html: `${html}<p class="fingerprint"><span class="muted">${escapeHtml(key.type)}</span><br /><code>${escapeHtml(key.fingerprint)}</code></p>`,
    buttons: [{ label: key.changed ? 'Trust the new key' : 'Trust and connect', value: 'yes', kind: key.changed ? 'danger' : 'primary' }],
  });
}

// ---------- panes ----------

function buildPane(side) {
  const remote = side === 'remote';
  $(`pane-${side}`).innerHTML = `
    <div class="fpane-head"><h2>${remote ? 'Server' : machine()}</h2><span class="muted ellipsis" data-where></span>${remote ? '' : '<span class="spacer"></span><button class="btn tiny root-switch" data-act="root" hidden></button>'}</div>
    <div class="fpane-path">
      <button class="btn tiny" data-act="up" title="Up one folder (Backspace)">&#8593;</button>
      <button class="btn tiny" data-act="home" title="${remote ? 'Start folder' : 'Home folder'}">~</button>
      <input class="path-input" data-path spellcheck="false" autocomplete="off" title="Type a path and press Enter" />
      <button class="btn tiny" data-act="refresh" title="Refresh (F5)">&#8635;</button>
      <button class="btn tiny" data-act="mkdir" title="New folder">+ Folder</button>
    </div>
    <div class="flist" tabindex="0" data-list>
      <div class="frow fhead"><span></span><span>Name</span><span>Size</span><span>Modified</span>${hasPerms(side) ? '<span>Perms</span>' : ''}</div>
      <div class="frows" data-rows></div>
      <div class="fpane-empty" data-empty hidden></div>
    </div>
    <div class="fpane-foot">
      <span class="muted ellipsis" data-sel></span><span class="spacer"></span>
      <button class="btn tiny" data-act="device-up" title="Upload files or a folder from this device (or drop them on the list)">&#8679; Device</button>
      <button class="btn tiny" data-act="device-down" title="Download the selected items to this device (a folder as .tar.gz)">&#8681; Device</button>
      <button class="btn tiny" data-act="edit" title="Edit the selected text file (F4)">Edit</button>
      <button class="btn tiny" data-act="rename" title="Rename (F2)">Rename</button>
      ${hasPerms(side) ? '<button class="btn tiny" data-act="chmod" title="Change permissions">Chmod</button>' : ''}
      <button class="btn tiny danger" data-act="delete" title="${remote ? 'Delete from the server' : unix() ? 'Move to the Trash' : 'Move to the Recycle Bin'} (Del)">Delete</button>
    </div>`;
  $(`pane-${side}`).classList.toggle('perms', hasPerms(side));
  wirePane(side);
}

const part = (side, name) => $(`pane-${side}`).querySelector(`[data-${name}]`);

async function openLocalStart() {
  let start = localStorage.getItem('neximus.filesLocal');
  if (!start) start = (await api('GET', '/api/local/home').catch(() => ({ path: '' }))).path;
  const ok = await load('local', start);
  if (!ok && start) load('local', '');
}

async function openRemoteStart() {
  const s = current();
  if (!s) return;
  const saved = localStorage.getItem(`neximus.filesRemote.${s.id}`);
  const home = s.files?.home || '/';
  const ok = await load('remote', saved || home);
  if (!ok && saved && saved !== home) load('remote', home);
}

async function load(side, dir, { keepSelection = false } = {}) {
  const p = panes[side];
  const token = ++p.token;
  p.loading = true;
  renderPane(side);
  try {
    const data =
      side === 'local'
        ? await apiSudo('GET', `/api/local/list?path=${encodeURIComponent(dir ?? '')}${rootMode() ? '&root=1' : ''}`)
        : await api('POST', `/api/files/${encodeURIComponent(serverId)}/list`, { path: dir });
    if (token !== p.token) return false;
    const changedDir = data.path !== p.cwd;
    p.cwd = data.path;
    p.parent = data.parent;
    p.entries = data.entries.sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }) : a.dir ? -1 : 1));
    if (changedDir || !keepSelection) p.selected.clear();
    else for (const name of p.selected) if (!p.entries.some((e) => e.name === name)) p.selected.delete(name);
    p.error = null;
    remember(side === 'local' ? 'neximus.filesLocal' : `neximus.filesRemote.${serverId}`, p.cwd);
    return true;
  } catch (err) {
    if (token !== p.token) return false;
    // the session ended on the server (idle timeout, dropped connection) before this page heard about it
    if (side === 'remote' && /^Not connected/.test(err.message) && current()) {
      current().files = { connected: false };
      p.cwd = null;
      p.entries = [];
      renderBar();
      return false;
    }
    if (p.cwd == null) p.error = err.message;
    toast(err.message, 'error');
    return false;
  } finally {
    if (token === p.token) {
      p.loading = false;
      renderPane(side);
    }
  }
}

const pad = (n) => String(n).padStart(2, '0');
function formatDate(ms) {
  if (!ms) return '';
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function renderPane(side) {
  const p = panes[side];
  const remote = side === 'remote';
  const s = current();
  const offline = remote && !connected();
  part(side, 'where').textContent = remote ? (s ? s.name : '') : '';
  const input = part(side, 'path');
  if (document.activeElement !== input) input.value = p.cwd ?? '';
  input.placeholder = remote ? '/' : machine();
  input.disabled = offline;
  for (const b of $(`pane-${side}`).querySelectorAll('[data-act]')) b.disabled = offline || p.loading;
  if (!remote) {
    const button = $(`pane-${side}`).querySelector('[data-act="root"]');
    button.hidden = !canRoot();
    button.textContent = rootMode() ? 'root: on' : 'root: off';
    button.classList.toggle('on', rootMode());
    button.title = rootMode()
      ? `Working as root on this machine (through sudo): every file can be read and changed, deletes are for good. Click to go back to ${localStatus().user || 'your own user'}.`
      : 'Work as root on this machine (through sudo), to reach files your own user may not read or change';
    $(`pane-${side}`).classList.toggle('as-root', rootMode());
  }
  $(`pane-${side}`).classList.toggle('loading', p.loading);

  const empty = part(side, 'empty');
  const rows = part(side, 'rows');
  if (offline) {
    rows.innerHTML = '';
    empty.hidden = false;
    empty.innerHTML = !s
      ? '<b>No saved servers</b><p>Add one in the <b>SSH</b> menu (SSH, FTP or FTPS).</p>'
      : connecting
        ? `<b>Connecting to ${escapeHtml(s.name)}...</b>`
        : `<b>${escapeHtml(s.name)}</b><p>${escapeHtml(protocolLabel(s))} &middot; not connected</p><button class="btn primary" data-act-connect>Connect</button>${panes.remote.error ? `<p class="form-error">${escapeHtml(panes.remote.error)}</p>` : ''}`;
    part(side, 'sel').textContent = '';
    return;
  }
  if (p.error && p.cwd == null) {
    rows.innerHTML = '';
    empty.hidden = false;
    empty.innerHTML = `<p class="form-error">${escapeHtml(p.error)}</p>`;
    return;
  }
  empty.hidden = !(p.cwd != null && !p.entries.length && !p.loading);
  empty.innerHTML = '<p class="muted">This folder is empty.</p>';

  const up = p.parent != null ? `<div class="frow up" data-up><span class="ficon up"></span><span class="fname">..</span><span></span><span></span>${hasPerms(side) ? '<span></span>' : ''}</div>` : '';
  rows.innerHTML =
    up +
    p.entries
      .map((e) => {
        const kind = e.drive ? 'drive' : e.dir ? 'dir' : 'file';
        return `<div class="frow ${p.selected.has(e.name) ? 'sel' : ''}" draggable="true" data-name="${escapeHtml(e.name)}" title="${escapeHtml(e.name)}${e.link ? ' (link)' : ''}">
          <span class="ficon ${kind}${e.link ? ' link' : ''}"></span>
          <span class="fname ellipsis">${escapeHtml(e.name)}</span>
          <span class="fsize">${e.dir ? '' : formatBytes(e.size)}</span>
          <span class="fdate">${formatDate(e.mtime)}</span>
          ${hasPerms(side) ? `<span class="fperm">${escapeHtml(e.perms ?? '')}</span>` : ''}
        </div>`;
      })
      .join('');
  const chosen = selectedEntries(side);
  const bytes = chosen.reduce((sum, e) => sum + (e.dir ? 0 : e.size ?? 0), 0);
  part(side, 'sel').textContent = chosen.length
    ? `${chosen.length} selected${bytes ? ` · ${formatBytes(bytes)}` : ''}`
    : `${p.entries.length} item${p.entries.length === 1 ? '' : 's'}`;
  syncTransferButtons();
}

function syncTransferButtons() {
  const on = connected();
  $('btn-upload').disabled = !on || !selectedEntries('local').some((e) => !e.drive) || panes.remote.cwd == null;
  $('btn-download').disabled = !on || !panes.remote.selected.size || !panes.local.cwd;
}

const selectedEntries = (side) => panes[side].entries.filter((e) => panes[side].selected.has(e.name));
const entryOf = (side, name) => panes[side].entries.find((e) => e.name === name);

// double click: a folder opens, a file is transferred to the other side
function openRow(side, row) {
  const p = panes[side];
  if (row.dataset.up !== undefined) return load(side, p.parent);
  const entry = entryOf(side, row.dataset.name);
  if (!entry) return;
  if (entry.dir) load(side, entry.drive ? entry.name : join(side, p.cwd, entry.name));
  else {
    p.selected = new Set([entry.name]);
    transfer(side === 'local' ? 'upload' : 'download', [entry]);
  }
}

function wirePane(side) {
  const el = $(`pane-${side}`);
  const list = part(side, 'list');
  const p = panes[side];

  el.addEventListener('click', (e) => {
    if (e.target.closest('[data-act-connect]')) return connect();
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (act) return paneAction(side, act);
    const row = e.target.closest('.frow');
    if (!row || row.classList.contains('fhead')) return;
    // a double click is read here, not from 'dblclick': the first click re-renders the rows, so that event would
    // go to a row that is no longer in the page
    if (e.detail === 2 && !e.shiftKey && !e.ctrlKey && !e.metaKey) return openRow(side, row);
    if (row.dataset.up !== undefined) return;
    const name = row.dataset.name;
    const names = p.entries.map((x) => x.name);
    if (e.shiftKey && p.anchor != null) {
      const [a, b] = [names.indexOf(p.anchor), names.indexOf(name)].sort((x, y) => x - y);
      if (!e.ctrlKey) p.selected.clear();
      for (const n of names.slice(Math.max(0, a), b + 1)) p.selected.add(n);
    } else if (e.ctrlKey || e.metaKey) {
      if (p.selected.has(name)) p.selected.delete(name);
      else p.selected.add(name);
      p.anchor = name;
    } else {
      p.selected.clear();
      p.selected.add(name);
      p.anchor = name;
    }
    renderPane(side);
    list.focus();
  });

  part(side, 'path').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      load(side, e.target.value.trim());
      list.focus();
    } else if (e.key === 'Escape') {
      e.target.value = p.cwd ?? '';
      list.focus();
    }
  });

  list.addEventListener('keydown', (e) => {
    if (e.target !== list) return;
    if (e.key === 'Backspace' && p.parent != null) load(side, p.parent);
    else if (e.key === 'Enter') {
      const chosen = selectedEntries(side);
      if (chosen.length === 1 && chosen[0].dir) load(side, chosen[0].drive ? chosen[0].name : join(side, p.cwd, chosen[0].name));
      else if (chosen.length) transfer(side === 'local' ? 'upload' : 'download', chosen);
    } else if (e.key === 'Delete') paneAction(side, 'delete');
    else if (e.key === 'F2') paneAction(side, 'rename');
    else if (e.key === 'F4') {
      e.preventDefault();
      paneAction(side, 'edit');
    }
    else if (e.key === 'F5') paneAction(side, 'refresh');
    else if (e.key === 'a' && (e.ctrlKey || e.metaKey)) {
      p.selected = new Set(p.entries.map((x) => x.name));
      renderPane(side);
    } else return;
    e.preventDefault();
  });

  // ----- drag & drop: between the panels, onto a folder, or files from the desktop onto the server -----
  list.addEventListener('dragstart', (e) => {
    const row = e.target.closest('.frow[data-name]');
    if (!row) return;
    if (!p.selected.has(row.dataset.name)) {
      p.selected = new Set([row.dataset.name]);
      p.anchor = row.dataset.name;
      renderPane(side);
    }
    dragging = { side, names: [...p.selected] };
    e.dataTransfer.setData(DRAG_TYPE, side);
    e.dataTransfer.effectAllowed = 'copyMove';
  });
  list.addEventListener('dragend', () => {
    dragging = null;
    clearDropMarks();
  });
  list.addEventListener('dragover', (e) => {
    const fromOther = dragging && dragging.side !== side;
    const fromDesktop = !dragging && e.dataTransfer.types.includes('Files');
    const row = e.target.closest('.frow[data-name]');
    const entry = row && entryOf(side, row.dataset.name);
    // items dragged onto a folder of their own panel move into it (as in the desktop app)
    const moveHere = dragging && dragging.side === side && entry?.dir && !entry.drive && !dragging.names.includes(entry.name);
    if (!(fromOther || fromDesktop || moveHere) || (side === 'remote' && !connected()) || p.cwd == null || p.cwd === '') return;
    e.preventDefault();
    e.dataTransfer.dropEffect = moveHere ? 'move' : 'copy';
    clearDropMarks();
    if (entry?.dir && !entry.drive) row.classList.add('drop-target');
    else list.classList.add('drop');
  });
  list.addEventListener('dragleave', (e) => {
    if (!list.contains(e.relatedTarget)) clearDropMarks();
  });
  list.addEventListener('drop', (e) => {
    e.preventDefault();
    clearDropMarks();
    const row = e.target.closest('.frow[data-name]');
    const entry = row && entryOf(side, row.dataset.name);
    const targetDir = entry?.dir && !entry.drive ? join(side, p.cwd, entry.name) : p.cwd;
    if (dragging && dragging.side !== side) {
      const from = dragging.side;
      const entries = dragging.names.map((n) => entryOf(from, n)).filter(Boolean);
      dragging = null;
      transfer(from === 'local' ? 'upload' : 'download', entries, targetDir);
    } else if (dragging && dragging.side === side && targetDir !== p.cwd) {
      const names = dragging.names;
      dragging = null;
      moveInto(side, names, targetDir);
    } else if (!dragging && e.dataTransfer.types.includes('Files')) {
      uploadDropped(side, e.dataTransfer, targetDir);
    }
  });
}

function clearDropMarks() {
  for (const el of document.querySelectorAll('.flist.drop, .frow.drop-target')) el.classList.remove('drop', 'drop-target');
}

// The text editor (editor/file-editor.js) on a file of this machine or of the server.
async function editFile(side, path, { base, asRoot, send }) {
  const remote = side === 'remote';
  const cwd = panes[side].cwd;
  let data;
  try {
    data = await send('POST', `${base}/read-text`, { path });
  } catch (err) {
    if (!/too big|binary|not UTF-8/.test(err.message)) throw err;
    const r = await ask({
      title: 'Cannot edit here',
      html: `<p>${escapeHtml(err.message)}</p>`,
      buttons: [{ label: 'Download to this device', value: 'device', kind: 'primary' }, ...(remote ? [{ label: `Copy to ${machine()}`, value: 'transfer' }] : [])],
    });
    const entry = selectedEntries(side)[0];
    if (r?.button === 'device' && entry) downloadToDevice(side, [entry]);
    else if (r?.button === 'transfer' && entry) transfer('download', [entry]);
    return;
  }
  const server = current();
  openFileEditor({
    path: data.path,
    where: remote ? server?.name ?? '' : asRoot ? `${machine()} (root)` : machine(),
    info: data.owner ? `${data.owner}${data.mode != null ? ` · ${data.mode.toString(8)}` : ''}` : data.mode != null ? data.mode.toString(8) : '',
    content: data.content,
    save: (text) => saveText(`${base}/text?path=${encodeURIComponent(data.path)}${asRoot ? '&root=1' : ''}`, text),
    onSaved: () => {
      if (panes[side].cwd === cwd && (!remote || current()?.id === server?.id)) load(side, cwd, { keepSelection: true });
    },
  });
}

// PUT of the raw text; as root, the sudo password is asked for when the server needs it
async function saveText(url, text) {
  for (let attempt = 0; ; attempt++) {
    const res = await fetch(url, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: new Blob([text]) });
    if (res.ok) return;
    const data = await res.json().catch(() => null);
    if (res.status === 403 && data?.needsSudo && attempt < 3) {
      const { askLocalSudo } = await import('./sudo.js');
      if (await askLocalSudo(data.error)) continue;
      throw new Error('Cancelled: this needs root.');
    }
    throw new Error(data?.error || `${res.status} ${res.statusText}`);
  }
}

async function paneAction(side, act) {
  const p = panes[side];
  const remote = side === 'remote';
  if (act === 'up') return p.parent != null && load(side, p.parent);
  if (act === 'refresh') return load(side, p.cwd, { keepSelection: true });
  if (act === 'home') {
    if (remote) return load(side, current()?.files?.home || '/');
    return load(side, (await api('GET', '/api/local/home')).path);
  }
  if (act === 'root') {
    localRoot = !rootMode();
    remember('neximus.filesRoot', localRoot ? '1' : null);
    renderPane(side);
    return load(side, p.cwd ?? '');
  }
  if (p.cwd == null || p.cwd === '') return;
  if (act === 'device-up') return pickUpload(side);
  if (act === 'device-down') return downloadToDevice(side, selectedEntries(side).filter((e) => !e.drive));
  const chosen = selectedEntries(side).filter((e) => !e.drive);
  const base = remote ? `/api/files/${encodeURIComponent(serverId)}` : '/api/local';
  // the local side as root: the same requests with `root`, and the sudo password asked for when the server needs it
  const asRoot = !remote && rootMode();
  const send = (method, url, body) => (remote ? api(method, url, body) : apiSudo(method, url, asRoot ? { ...body, root: true } : body));
  try {
    if (act === 'mkdir') {
      const r = await ask({ title: 'New folder', input: { label: `In ${p.cwd}`, value: 'New folder' }, buttons: [{ label: 'Create', value: 'ok', kind: 'primary' }] });
      if (!r?.value.trim()) return;
      await send('POST', `${base}/mkdir`, { path: join(side, p.cwd, r.value.trim()) });
      await load(side, p.cwd, { keepSelection: true });
      p.selected = new Set([r.value.trim()]);
      renderPane(side);
    } else if (act === 'edit') {
      const file = chosen.length === 1 && !chosen[0].dir ? chosen[0] : null;
      if (!file) return toast('Select one file to edit.');
      await editFile(side, join(side, p.cwd, file.name), { base, asRoot, send });
    } else if (act === 'rename') {
      if (chosen.length !== 1) return toast('Select one item to rename.');
      const old = chosen[0].name;
      const dot = chosen[0].dir ? -1 : old.lastIndexOf('.');
      const r = await ask({ title: 'Rename', input: { label: 'New name', value: old, select: [0, dot > 0 ? dot : old.length] }, buttons: [{ label: 'Rename', value: 'ok', kind: 'primary' }] });
      const name = r?.value.trim();
      if (!name || name === old) return;
      await send('POST', `${base}/rename`, { from: join(side, p.cwd, old), to: join(side, p.cwd, name) });
      await load(side, p.cwd);
      p.selected = new Set([name]);
      renderPane(side);
    } else if (act === 'chmod') {
      if (!chosen.length) return toast('Select the items to change.');
      const mode = chosen[0].mode != null ? (chosen[0].mode & 0o777).toString(8).padStart(3, '0') : '644';
      const r = await ask({
        title: 'Change permissions',
        html: `<p class="muted">${chosen.length === 1 ? escapeHtml(chosen[0].name) : `${chosen.length} items`} &middot; octal, e.g. 644 for files, 755 for folders and scripts</p>`,
        input: { label: 'Mode', value: mode },
        buttons: [{ label: 'Apply', value: 'ok', kind: 'primary' }],
      });
      if (!r) return;
      if (!/^[0-7]{3,4}$/.test(r.value.trim())) return toast('Mode must be 3 or 4 octal digits, e.g. 755.', 'error');
      for (const e of chosen) await send('POST', `${base}/chmod`, { path: join(side, p.cwd, e.name), mode: r.value.trim() });
      await load(side, p.cwd, { keepSelection: true });
    } else if (act === 'delete') {
      if (!chosen.length) return;
      const what = chosen.length === 1 ? `<b>${escapeHtml(chosen[0].name)}</b>${chosen[0].dir ? ' and everything in it' : ''}` : `<b>${chosen.length} items</b>`;
      const bin = unix() ? 'Trash' : 'Recycle Bin';
      const r = await ask({
        title: remote ? 'Delete from server' : asRoot ? 'Delete as root' : `Move to ${bin}`,
        html: remote
          ? `<p>Delete ${what} from <b>${escapeHtml(current()?.name ?? '')}</b>? This cannot be undone.</p>`
          : asRoot
            ? `<p>Delete ${what} for good? As root nothing goes to the Trash, so this cannot be undone.</p>`
            : `<p>Move ${what} to the ${bin}?</p>`,
        buttons: [{ label: 'Delete', value: 'ok', kind: 'danger' }],
      });
      if (!r) return;
      if (remote) await send('POST', `${base}/delete`, { items: chosen.map((e) => ({ path: join(side, p.cwd, e.name), dir: e.dir, link: Boolean(e.link) })) });
      else await send('POST', `${base}/delete`, { paths: chosen.map((e) => join(side, p.cwd, e.name)) });
      toast(`Deleted ${chosen.length} item${chosen.length > 1 ? 's' : ''}`, 'ok');
      await load(side, p.cwd);
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

// ---------- transfers ----------

async function transfer(direction, entries, targetDir) {
  const s = current();
  if (!s || !connected()) return toast('Connect to a server first.');
  const fromSide = direction === 'upload' ? 'local' : 'remote';
  const toSide = other(fromSide);
  const src = panes[fromSide];
  const dst = panes[toSide];
  const dir = targetDir ?? dst.cwd;
  if (!dir) return toast(toSide === 'local' ? `Open a folder on ${machine().toLowerCase()} first.` : 'Open a folder on the server first.');
  let items = entries.filter((e) => e && !e.drive);
  if (!items.length) return;

  // files with the same name in the target folder: overwrite, skip, or stop
  if (dir === dst.cwd) {
    const existing = new Set(dst.entries.map((e) => e.name));
    const clash = items.filter((e) => existing.has(e.name));
    if (clash.length) {
      const list = clash.slice(0, 6).map((e) => `<li>${escapeHtml(e.name)}</li>`).join('') + (clash.length > 6 ? `<li>... and ${clash.length - 6} more</li>` : '');
      const r = await ask({
        title: 'Already there',
        html: `<p>${clash.length} item${clash.length > 1 ? 's' : ''} already exist${clash.length > 1 ? '' : 's'} in <code>${escapeHtml(dir)}</code>:</p><ul class="clash">${list}</ul>`,
        buttons: [
          { label: 'Overwrite', value: 'overwrite', kind: 'primary' },
          ...(clash.length < items.length ? [{ label: 'Skip those', value: 'skip' }] : []),
        ],
      });
      if (!r) return;
      if (r.button === 'skip') items = items.filter((e) => !existing.has(e.name));
    }
  }
  const body = items.map((e) =>
    direction === 'upload'
      ? { local: joinLocal(src.cwd, e.name), remote: joinRemote(dir, e.name) }
      : { local: joinLocal(dir, e.name), remote: joinRemote(src.cwd, e.name) },
  );
  try {
    await apiSudo('POST', `/api/files/${encodeURIComponent(s.id)}/transfer`, { direction, items: body, ...(rootMode() ? { root: true } : {}) });
  } catch (err) {
    toast(err.message, 'error');
  }
}

$('btn-upload').addEventListener('click', () => transfer('upload', selectedEntries('local')));
$('btn-download').addEventListener('click', () => transfer('download', selectedEntries('remote')));

// ---------- this device (the browser's) ----------

// Items dragged onto a folder of their own panel move into it (a rename, on the server or here).
async function moveInto(side, names, dir) {
  const p = panes[side];
  const remote = side === 'remote';
  const pairs = names.map((n) => [join(side, p.cwd, n), join(side, dir, n)]).filter(([a, b]) => a !== b && !b.startsWith(`${a}${remote ? '/' : sep()}`));
  if (!pairs.length) return toast('A folder cannot go inside itself.', 'error');
  const asRoot = !remote && rootMode();
  try {
    for (const [from, to] of pairs) {
      if (remote) await api('POST', `/api/files/${encodeURIComponent(serverId)}/rename`, { from, to });
      else await apiSudo('POST', '/api/local/rename', { from, to, ...(asRoot ? { root: true } : {}) });
    }
    toast(`Moved ${pairs.length} item${pairs.length > 1 ? 's' : ''} into ${dir.split(remote ? '/' : sep()).pop() || '/'}`, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
  load(side, p.cwd, { keepSelection: false });
}

// Upload button: files or a whole folder of this device.
async function pickUpload(side) {
  if (side === 'remote' && !connected()) return toast('Connect to a server first.');
  const r = await ask({
    title: 'Upload from this device',
    html: `<p>To <code>${escapeHtml(panes[side].cwd ?? '')}</code> on <b>${escapeHtml(side === 'remote' ? current()?.name ?? 'the server' : machine())}</b>. You can also drop files and folders on the list.</p>`,
    buttons: [
      { label: 'Files...', value: 'files', kind: 'primary' },
      { label: 'A folder...', value: 'folder' },
    ],
  });
  if (!r) return;
  const input = Object.assign(document.createElement('input'), { type: 'file', multiple: true });
  if (r.button === 'folder') input.webkitdirectory = true;
  input.addEventListener('change', () => {
    const items = [...input.files].map((file) => ({ file, rel: file.webkitRelativePath || file.name }));
    if (items.length) uploadFromDevice(side, items, panes[side].cwd);
  });
  input.click();
}

// Everything dropped from the desktop, folders walked through (their files keep their place under the folder).
async function uploadDropped(side, dataTransfer, dir) {
  if (side === 'remote' && !connected()) return toast('Connect to a server first.');
  const entries = [...dataTransfer.items].filter((i) => i.kind === 'file').map((i) => i.webkitGetAsEntry?.()).filter(Boolean);
  const plain = entries.length ? [] : [...dataTransfer.files].map((file) => ({ file, rel: file.name }));
  const items = [...plain];
  const readAll = (reader) =>
    new Promise((resolve, reject) => {
      const out = [];
      const next = () => reader.readEntries((batch) => (batch.length ? (out.push(...batch), next()) : resolve(out)), reject);
      next();
    });
  const walk = async (entry, prefix) => {
    if (entry.isFile) items.push({ file: await new Promise((res, rej) => entry.file(res, rej)), rel: `${prefix}${entry.name}` });
    else if (entry.isDirectory) for (const child of await readAll(entry.createReader())) await walk(child, `${prefix}${entry.name}/`);
  };
  try {
    for (const entry of entries) await walk(entry, '');
  } catch (err) {
    return toast(`Could not read what was dropped: ${err.message}`, 'error');
  }
  if (items.length) uploadFromDevice(side, items, dir);
}

// Uploads in progress from this device: { id, side, name, bytes, total, state, error, abort }
const deviceUploads = [];
const randomId = () => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, '0')).join('');

// Sends the files in chunks to a staging folder of the server, then puts them in place: to a saved server through
// the transfer queue (a folder as one stream), on this machine straight into the folder.
async function uploadFromDevice(side, items, dir) {
  const s = current();
  const remote = side === 'remote';
  if (!dir) return;
  // names already in the folder: overwrite, skip, or stop
  const tops = [...new Set(items.map((i) => i.rel.split('/')[0]))];
  let overwrite = false;
  if (dir === panes[side].cwd) {
    const existing = new Set(panes[side].entries.map((e) => e.name));
    const clash = tops.filter((n) => existing.has(n));
    if (clash.length) {
      const list = clash.slice(0, 6).map((n) => `<li>${escapeHtml(n)}</li>`).join('') + (clash.length > 6 ? `<li>... and ${clash.length - 6} more</li>` : '');
      const r = await ask({
        title: 'Already there',
        html: `<p>${clash.length} item${clash.length > 1 ? 's' : ''} already exist${clash.length > 1 ? '' : 's'} in <code>${escapeHtml(dir)}</code>:</p><ul class="clash">${list}</ul>`,
        buttons: [{ label: 'Overwrite', value: 'overwrite', kind: 'primary' }, ...(clash.length < tops.length ? [{ label: 'Skip those', value: 'skip' }] : [])],
      });
      if (!r) return;
      if (r.button === 'skip') items = items.filter((i) => !clash.includes(i.rel.split('/')[0]));
      else overwrite = true;
    }
  }
  if (!items.length) return;
  const batch = randomId();
  const controller = new AbortController();
  const up = {
    id: batch,
    side,
    name: tops.length === 1 ? tops[0] : `${tops.length} items`,
    dir: items.some((i) => i.rel.includes('/')),
    where: remote ? s?.name ?? 'server' : machine(),
    bytes: 0,
    total: items.reduce((n, i) => n + i.file.size, 0),
    state: 'running',
    started: Date.now(),
    abort: () => controller.abort(),
  };
  deviceUploads.unshift(up);
  renderTransfers();
  const asRoot = !remote && rootMode();
  try {
    for (const { file, rel } of items) {
      let offset = 0;
      do {
        const piece = file.slice(offset, offset + CHUNK);
        const res = await fetch(`/api/uploads/${batch}?rel=${encodeURIComponent(rel)}&offset=${offset}`, { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: piece, signal: controller.signal });
        const data = await res.json().catch(() => null);
        // the server has another part of the file (a chunk sent twice): go on from there
        if (res.status === 409 && typeof data?.size === 'number') {
          up.bytes += data.size - offset;
          offset = data.size;
          continue;
        }
        if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
        up.bytes += piece.size;
        offset += piece.size;
        renderTransfers();
      } while (offset < file.size);
    }
    up.state = 'placing';
    renderTransfers();
    if (remote) {
      await api('POST', `/api/files/${encodeURIComponent(s.id)}/upload-commit`, { batch, dir });
      toast(`Sending ${up.name} to ${s.name}...`);
    } else {
      await apiSudo('POST', '/api/local/upload-commit', { batch, dir, overwrite, ...(asRoot ? { root: true } : {}) });
      toast(`Uploaded ${up.name}`, 'ok');
      if (panes.local.cwd === dir) load('local', dir, { keepSelection: true });
    }
    up.state = 'done';
  } catch (err) {
    up.state = controller.signal.aborted ? 'cancelled' : 'error';
    up.error = err.message;
    if (!controller.signal.aborted) toast(`${up.name}: ${err.message}`, 'error');
    fetch(`/api/uploads/${batch}`, { method: 'DELETE' }).catch(() => {});
  }
  // a remote upload shows on in the transfer queue; this row only covered the way up
  if (remote && up.state === 'done') deviceUploads.splice(deviceUploads.indexOf(up), 1);
  renderTransfers();
}

// Each selected item becomes a download of the browser (a folder as NAME.tar.gz); the server is asked first, so an
// error shows here instead of as a broken file.
async function downloadToDevice(side, entries) {
  if (!entries.length) return toast('Select the items to download.');
  const remote = side === 'remote';
  const asRoot = !remote && rootMode();
  for (const e of entries) {
    const path = join(side, panes[side].cwd, e.name);
    const url = remote
      ? `/api/files/${encodeURIComponent(serverId)}/download?path=${encodeURIComponent(path)}`
      : `/api/local/download?path=${encodeURIComponent(path)}${asRoot ? '&root=1' : ''}`;
    try {
      const info = remote ? await api('GET', `${url}&check=1`) : await apiSudo('GET', `${url}&check=1`);
      const a = Object.assign(document.createElement('a'), { href: url, download: info.name });
      document.body.append(a);
      a.click();
      a.remove();
      if (info.dir) toast(`Packing ${e.name} as ${info.name}...`);
      // browsers drop downloads that start at the same moment
      await new Promise((r) => setTimeout(r, 400));
    } catch (err) {
      toast(`${e.name}: ${err.message}`, 'error');
    }
  }
}

function eta(job) {
  if (!job.speed || !job.total) return '';
  const s = Math.max(0, Math.round((job.total - job.bytes) / job.speed));
  return s >= 3600 ? `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m` : `${Math.floor(s / 60)}:${pad(s % 60)}`;
}

const ORDER = { running: 0, queued: 1, error: 2, cancelled: 3, done: 3 };

// An upload from this device on its way to the server's staging folder.
function deviceRow(u) {
  const pct = u.total ? Math.floor((u.bytes / u.total) * 100) : u.state === 'done' ? 100 : 0;
  const secs = (Date.now() - u.started) / 1000;
  const rate = secs > 0.5 ? u.bytes / secs : 0;
  const stats =
    u.state === 'running'
      ? `${formatBytes(u.bytes)} / ${formatBytes(u.total)} · <b>${formatRate(rate)}</b>`
      : u.state === 'placing'
        ? 'putting it in place...'
        : u.state === 'done'
          ? `${formatBytes(u.total)} · uploaded`
          : u.state === 'cancelled'
            ? 'cancelled'
            : `<span class="terr">${escapeHtml(u.error ?? 'failed')}</span>`;
  const state = u.state === 'placing' ? 'running' : u.state;
  return `
    <div class="tjob device" data-device="${u.id}" data-state="${state}" style="--c:${current()?.color ?? '#94a3b8'}">
      <span class="tdir up" title="Upload from this device">▲</span>
      <div class="tmain">
        <div class="tline"><b class="ellipsis">${escapeHtml(u.name)}${u.dir ? '/' : ''}</b><span class="muted ellipsis">from this device to ${escapeHtml(u.where)}</span></div>
        <div class="tbar"><i style="width:${pct}%"></i></div>
        <div class="tstats">${stats}</div>
      </div>
      ${u.state === 'running' ? '<button class="tab-close" data-cancel-device title="Cancel">&#10005;</button>' : `<span class="tstate">${u.state === 'done' ? '✓' : u.state === 'error' ? '!' : u.state === 'placing' ? '…' : '-'}</span>`}
    </div>`;
}

function renderTransfers() {
  const rate = { upload: 0, download: 0 };
  let running = 0;
  let waiting = 0;
  for (const j of transfers) {
    if (j.state === 'running') {
      rate[j.direction] += j.speed || 0;
      running++;
    } else if (j.state === 'queued') waiting++;
  }
  $('rate-up').textContent = formatRate(rate.upload);
  $('rate-down').textContent = formatRate(rate.download);
  $('rate-up').parentElement.classList.toggle('active', rate.upload > 0);
  $('rate-down').parentElement.classList.toggle('active', rate.download > 0);
  $('dock-summary').textContent = [running && `${running} running`, waiting && `${waiting} waiting`].filter(Boolean).join(' · ');
  $('btn-clear-transfers').disabled = !transfers.some((j) => j.state !== 'running' && j.state !== 'queued');

  const list = [...transfers].sort((a, b) => ORDER[a.state] - ORDER[b.state] || (b.endedAt ?? b.createdAt) - (a.endedAt ?? a.createdAt)).slice(0, 60);
  const device = deviceUploads.slice(0, 20).map(deviceRow).join('');
  $('transfer-list').innerHTML = list.length || device
    ? device + list
        .map((j) => {
          const up = j.direction === 'upload';
          const pct = j.state === 'done' ? 100 : j.total ? Math.floor((j.bytes / j.total) * 100) : 0;
          const files = j.files > 1 ? ` · ${j.filesDone}/${j.files} files` : '';
          let stats;
          if (j.state === 'running') stats = `${formatBytes(j.bytes)} / ${j.total == null ? '...' : formatBytes(j.total)} · <b>${formatRate(j.speed)}</b>${eta(j) ? ` · ${eta(j)} left` : ''}`;
          else if (j.state === 'queued') stats = 'waiting...';
          else if (j.state === 'done') stats = `${formatBytes(j.total)} · avg ${formatRate(j.speed)}`;
          else if (j.state === 'cancelled') stats = 'cancelled';
          else stats = `<span class="terr">${escapeHtml(j.error ?? 'failed')}</span>`;
          const where = up ? j.remote : j.local;
          const how = [j.method, j.fromBrowser && 'from this device'].filter(Boolean).join(' · ');
          return `
          <div class="tjob" data-id="${j.id}" data-state="${j.state}" style="--c:${j.color ?? '#94a3b8'}">
            <span class="tdir ${up ? 'up' : 'down'}" title="${up ? 'Upload' : 'Download'}">${up ? '▲' : '▼'}</span>
            <div class="tmain">
              <div class="tline"><b class="ellipsis" title="${escapeHtml(where)}">${escapeHtml(j.name)}${j.dir ? '/' : ''}</b><span class="muted ellipsis">${up ? 'to' : 'from'} ${escapeHtml(j.serverName)}${files}${j.root ? ' · as root' : ''}${how ? ` · ${escapeHtml(how)}` : ''}</span></div>
              <div class="tbar"><i style="width:${pct}%"></i></div>
              <div class="tstats">${stats}</div>
            </div>
            ${j.state === 'error' || j.state === 'cancelled' ? '<button class="btn tiny" data-retry title="Try again (an interrupted file goes on from where it stopped)">Retry</button>' : ''}
            ${j.state === 'running' || j.state === 'queued' ? '<button class="tab-close" data-cancel title="Cancel">&#10005;</button>' : `<span class="tstate">${j.state === 'done' ? '✓' : j.state === 'error' ? '!' : '-'}</span>`}
          </div>`;
        })
        .join('')
    : '<div class="empty">No transfers yet. Select files and click <b>Upload</b> or <b>Download</b>, double-click a file, or drag it to the other panel.</div>';
  renderBadge();
}

// Menu badge: transfers in flight, otherwise how many servers have a Files session open.
function renderBadge() {
  const active = transfers.filter((j) => j.state === 'running' || j.state === 'queued').length;
  const live = servers.filter((s) => s.files?.connected).length;
  const badge = $('files-live-count');
  badge.textContent = active ? `${active}↕` : live ? String(live) : '';
  badge.title = active ? `${active} transfer${active > 1 ? 's' : ''} in progress` : live ? `${live} connected` : '';
}

$('transfer-list').addEventListener('click', async (e) => {
  const job = e.target.closest('.tjob');
  if (!job) return;
  if (e.target.closest('[data-cancel-device]')) return deviceUploads.find((u) => u.id === job.dataset.device)?.abort();
  const act = e.target.closest('[data-cancel]') ? 'cancel' : e.target.closest('[data-retry]') ? 'retry' : null;
  if (!act || !job.dataset.id) return;
  try {
    await api('POST', `/api/transfers/${encodeURIComponent(job.dataset.id)}/${act}`);
  } catch (err) {
    toast(err.message, 'error');
  }
});

$('btn-clear-transfers').addEventListener('click', () => {
  for (let i = deviceUploads.length - 1; i >= 0; i--) if (deviceUploads[i].state !== 'running' && deviceUploads[i].state !== 'placing') deviceUploads.splice(i, 1);
  renderTransfers();
  api('POST', '/api/transfers/clear').catch((err) => toast(err.message, 'error'));
});

// ---------- small dialog for names, permissions and confirmations ----------

export function ask({ title, html = '', input = null, buttons = [] }) {
  const dialog = $('files-dialog');
  $('files-dialog-title').textContent = title;
  $('files-dialog-body').innerHTML = html;
  $('files-dialog-field').hidden = !input;
  const field = $('files-dialog-input');
  // a password field goes back to plain text (and is emptied) when the dialog closes
  field.type = input?.password ? 'password' : 'text';
  if (input) {
    $('files-dialog-label').textContent = input.label;
    field.value = input.value ?? '';
  }
  // the first submit button is the one Enter presses
  $('files-dialog-actions').innerHTML =
    buttons.map((b) => `<button type="submit" class="btn ${b.kind ?? ''}" value="${escapeHtml(b.value)}">${escapeHtml(b.label)}</button>`).join('') +
    '<button type="button" class="btn" data-dialog-cancel>Cancel</button>';
  dialog.returnValue = '';
  dialog.showModal();
  if (input) {
    field.focus();
    const [a, b] = input.select ?? [0, field.value.length];
    field.setSelectionRange(a, b);
  }
  return new Promise((resolve) => {
    dialog.addEventListener(
      'close',
      () => {
        const button = dialog.returnValue;
        const value = field.value;
        if (input?.password) {
          field.value = '';
          field.type = 'text';
        }
        resolve(button ? { button, value } : null);
      },
      { once: true },
    );
  });
}

$('files-dialog-actions').addEventListener('click', (e) => {
  if (e.target.closest('[data-dialog-cancel]')) $('files-dialog').close('');
});
