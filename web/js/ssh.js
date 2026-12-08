import { api } from './api.js';
import { keyFiles } from './keys.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, fillSshHead, isLive, sshMood, sshStatusInfo, toast } from './ui.js';
import { vaultLoginRow } from './vault-link.js';
import { createBulk } from './bulk.js';

// The SSH menu: saved servers on the left, their terminal sessions as tabs on the right. As in the desktop app a
// server can be tested (one login), duplicated and renamed in place (double-click its name); the list comes in the
// order the desktop app's sort sets.

// the styles of the Remote pages (SSH, Files, Keys) that the shared sheets do not have
if (!document.querySelector('link[data-remote-css]')) {
  const link = Object.assign(document.createElement('link'), { rel: 'stylesheet', href: '/css/remote.css' });
  link.dataset.remoteCss = '';
  document.head.append(link);
}

const $ = (id) => document.getElementById(id);
const DEFAULT_COLOR = '#22d3ee';

let getMeta = () => ({});
let openFiles = () => {};
let servers = [];
let loaded = false;
let visible = false;
let query = '';
let pane = null; // { id, term }
let deleteArmed = null; // { id, timer }
const pending = new Set();

function loadTabs() {
  try {
    const tabs = JSON.parse(localStorage.getItem('neximus.sshTabs'));
    return Array.isArray(tabs) ? tabs.filter((id) => typeof id === 'string') : [];
  } catch {
    return [];
  }
}
let tabs = loadTabs(); // server ids, in tab order
let activeId = localStorage.getItem('neximus.sshActive');

function saveTabs() {
  localStorage.setItem('neximus.sshTabs', JSON.stringify(tabs));
  if (activeId) localStorage.setItem('neximus.sshActive', activeId);
  else localStorage.removeItem('neximus.sshActive');
}

const findServer = (id) => servers.find((s) => s.id === id);
const target = (s) => `${s.username ? `${s.username}@` : ''}${s.host}${s.port ? `:${s.port}` : ''}`;
const isSsh = (s) => (s.protocol ?? 'ssh') === 'ssh';
const FTP_LABELS = { ftp: 'FTP', ftps: 'FTPS', 'ftps-implicit': 'FTPS' };

export function initSsh({ meta, openFiles: open }) {
  getMeta = meta;
  openFiles = open;
}

export function setServers(list) {
  servers = list;
  loaded = true;
  render();
}

export function showSsh() {
  visible = true;
  render();
  requestAnimationFrame(() => {
    pane?.term.fit();
    pane?.term.focus();
  });
}

export function hideSsh() {
  visible = false;
}

export const setSshTheme = (key) => pane?.term.setTheme(key);

export function focusServerSearch() {
  $('server-search').focus();
  $('server-search').select();
}

// ---------- rendering ----------

function render() {
  const ids = new Set(servers.map((s) => s.id));
  if (loaded) tabs = tabs.filter((id) => ids.has(id) && isSsh(findServer(id)));
  if (!tabs.includes(activeId)) activeId = tabs.at(-1) ?? null;
  saveTabs();

  const live = servers.filter((s) => isLive(s.status)).length;
  $('ssh-live-count').textContent = live ? String(live) : '';
  $('ssh-missing').hidden = Boolean(getMeta().ssh);
  renderList();
  renderTabs();
  renderPane();
}

function matches(s) {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = [s.name, target(s), s.remoteCommand, sshStatusInfo(s.status).label].join(' ').toLowerCase();
  return terms.every((t) => haystack.includes(t));
}

// ---------- bulk: Delete the selected saved servers, each through DELETE /api/servers/:id ----------

const serverBulk = createBulk({
  one: 'server',
  many: 'servers',
  redraw: () => renderList(),
  done: () => render(),
  actions: [
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      subtitle: 'The saved servers are removed. Their key files stay.',
      applies: (id) => (findServer(id) ? true : 'gone'),
      warn: (id) => {
        const s = findServer(id);
        if (!s) return null;
        return isLive(s.status) || s.files?.connected ? 'connected: its session ends' : null;
      },
      detail: (id) => (findServer(id) ? target(findServer(id)) : null),
      run: async (id) => {
        await api('DELETE', `/api/servers/${encodeURIComponent(id)}`);
        servers = servers.filter((x) => x.id !== id);
        return '';
      },
    },
  ],
});
let serverBar = null;
function serverBulkBar() {
  if (!serverBar) {
    serverBar = document.createElement('div');
    serverBar.className = 'bulk-bar';
    serverBar.id = 'server-bulk';
    $('server-list').before(serverBar);
    serverBulk.attach($('server-list'), serverBar);
  }
  return serverBar;
}

let renaming = false; // a name is being edited in place: the list is not redrawn under it

function renderList() {
  if (renaming) return;
  const list = $('server-list');
  const shown = servers.filter(matches);
  serverBulk.update(
    servers.map((x) => ({ id: x.id, label: x.name })),
    shown.map((x) => x.id),
  );
  serverBulkBar().innerHTML = serverBulk.barHtml();
  $('server-count').textContent = query ? `${shown.length}/${servers.length}` : servers.length ? String(servers.length) : '';
  if (!servers.length) {
    list.innerHTML = '<div class="empty">No servers yet.<br />Click <b>+ Add server</b> to save one.</div>';
    return;
  }
  if (!shown.length) {
    list.innerHTML = `<div class="empty">No servers match "<b>${escapeHtml(query)}</b>".</div>`;
    return;
  }
  list.innerHTML = shown.map(cardHtml).join('');
}

function cardHtml(s) {
  if (!isSsh(s)) return ftpCardHtml(s);
  const info = sshStatusInfo(s.status);
  const live = isLive(s.status);
  const busy = pending.has(s.id) || s.status.state === 'stopping';
  const armed = deleteArmed?.id === s.id;
  const command = live ? s.status.command : s.resolvedCommand;
  return `
    <div class="agent-card server-card ${s.id === activeId ? 'selected' : ''} ${serverBulk.rowClass(s.id)}" data-id="${s.id}" data-bulk-row="${escapeHtml(s.id)}" data-mood="${sshMood(s.status)}" style="--c:${s.color}">
      <div class="row">
        ${serverBulk.checkHtml(s.id)}<span class="type-dot"></span>
        <span class="name ellipsis" data-rename title="${escapeHtml(s.name)} (double-click to rename)">${escapeHtml(s.name)}</span>
        <span class="status-text" data-mood="${sshMood(s.status)}" style="color:${info.color}">${escapeHtml(info.label)}</span>
      </div>
      <div class="row">
        <span class="folder ellipsis" title="${escapeHtml(target(s))}">${escapeHtml(target(s))}</span>
        ${s.hasPassword ? `<button class="btn tiny" data-action="copy-password" title="Copy the saved password to the clipboard" ${pending.has(`pw:${s.id}`) ? 'disabled' : ''}>Copy password</button>` : ''}
      </div>
      <code class="cmd ellipsis" title="${escapeHtml(command)}">${escapeHtml(command)}</code>
      <div class="card-actions">
        ${
          live
            ? `<button class="btn small" data-action="open">Open</button>
               <button class="btn small" data-action="disconnect" ${busy ? 'disabled' : ''}>Disconnect</button>`
            : `<button class="btn small primary" data-action="connect" ${busy || !getMeta().ssh ? 'disabled' : ''}>Connect</button>`
        }
        <button class="btn small files" data-action="files" title="Browse and transfer files over SFTP">Files</button>
        <button class="btn small" data-action="test" title="Log in once (SFTP) to check the settings" ${pending.has(`test:${s.id}`) ? 'disabled' : ''}>${pending.has(`test:${s.id}`) ? 'Testing...' : 'Test'}</button>
        <button class="btn small" data-action="edit">Edit</button>
        <button class="btn small" data-action="duplicate" title="Duplicate: a copy of this server to change">Duplicate</button>
        <button class="btn small danger ${armed ? 'confirm' : ''}" data-action="delete">${armed ? 'Sure?' : 'Delete'}</button>
      </div>
    </div>`;
}

// FTP / FTPS servers have no terminal; they open in the Files menu.
function ftpCardHtml(s) {
  const armed = deleteArmed?.id === s.id;
  const on = Boolean(s.files?.connected);
  return `
    <div class="agent-card server-card ${s.id === activeId ? 'selected' : ''} ${serverBulk.rowClass(s.id)}" data-id="${s.id}" data-bulk-row="${escapeHtml(s.id)}" data-mood="${on ? 'idle' : 'off'}" style="--c:${s.color}">
      <div class="row">
        ${serverBulk.checkHtml(s.id)}<span class="type-dot"></span>
        <span class="name ellipsis" data-rename title="${escapeHtml(s.name)} (double-click to rename)">${escapeHtml(s.name)}</span>
        <span class="pill">${FTP_LABELS[s.protocol] ?? 'FTP'}</span>
        <span class="status-text" data-mood="${on ? 'idle' : 'off'}" style="color:${on ? '#4ade80' : '#9ca3af'}">${on ? 'connected' : 'not connected'}</span>
      </div>
      <div class="row">
        <span class="folder ellipsis" title="${escapeHtml(target(s))}">${escapeHtml(target(s))}</span>
        ${s.hasPassword ? `<button class="btn tiny" data-action="copy-password" title="Copy the saved password to the clipboard" ${pending.has(`pw:${s.id}`) ? 'disabled' : ''}>Copy password</button>` : ''}
      </div>
      <code class="cmd ellipsis" title="${escapeHtml(s.resolvedCommand)}">${escapeHtml(s.resolvedCommand)}</code>
      <div class="card-actions">
        <button class="btn small primary" data-action="files">Open files</button>
        <button class="btn small" data-action="test" title="Log in once to check the settings" ${pending.has(`test:${s.id}`) ? 'disabled' : ''}>${pending.has(`test:${s.id}`) ? 'Testing...' : 'Test'}</button>
        <button class="btn small" data-action="edit">Edit</button>
        <button class="btn small" data-action="duplicate" title="Duplicate: a copy of this server to change">Duplicate</button>
        <button class="btn small danger ${armed ? 'confirm' : ''}" data-action="delete">${armed ? 'Sure?' : 'Delete'}</button>
      </div>
    </div>`;
}

function renderTabs() {
  $('ssh-tabs').innerHTML = tabs
    .map(findServer)
    .filter(Boolean)
    .map(
      (s) => `
      <div class="ssh-tab ${s.id === activeId ? 'active' : ''} ${isLive(s.status) ? 'live' : ''}" data-id="${s.id}" style="--c:${s.color}" title="${escapeHtml(`${s.name} - ${sshStatusInfo(s.status).label}`)}">
        <span class="type-dot"></span><span class="ellipsis">${escapeHtml(s.name)}</span>
        <button class="tab-close" data-close-tab title="Close tab${isLive(s.status) ? ' (stays connected)' : ''}">&#10005;</button>
      </div>`,
    )
    .join('');
  $('ssh-tabs').hidden = !tabs.length;
}

function renderPane() {
  const server = findServer(activeId);
  $('ssh-pane').hidden = !server;
  $('ssh-empty').hidden = Boolean(server);
  if (!server) {
    unmountPane();
    return;
  }
  // xterm measures its cells when it opens, so only mount it while the SSH menu is on screen
  if (visible && pane?.id !== server.id) {
    unmountPane();
    pane = { id: server.id, term: mountTerminal($('ssh-term'), server.id, { theme: getMeta().settings?.terminalTheme, endpoint: '/ws/ssh', what: 'server' }) };
    requestAnimationFrame(() => {
      pane?.term.fit();
      pane?.term.focus();
    });
  }
  fillSshHead(server, pending.has(server.id), 'ssh');
}

function unmountPane() {
  pane?.term.dispose();
  pane = null;
  $('ssh-pane').classList.remove('max');
}

// ---------- actions ----------

function openTab(id) {
  if (!tabs.includes(id)) tabs.push(id);
  activeId = id;
  render();
  pane?.term.focus();
}

function closeTab(id) {
  const i = tabs.indexOf(id);
  if (i === -1) return;
  tabs.splice(i, 1);
  if (activeId === id) activeId = tabs[Math.min(i, tabs.length - 1)] ?? null;
  render();
}

async function connect(id) {
  const server = findServer(id);
  openTab(id); // attach first, so the terminal shows the connection from its first line
  pending.add(id);
  render();
  try {
    const { warning } = await api('POST', `/api/servers/${encodeURIComponent(id)}/connect`);
    if (warning) toast(warning, 'error');
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    pending.delete(id);
    render();
    if (server) pane?.term.focus();
  }
}

async function disconnect(id) {
  pending.add(id);
  render();
  try {
    await api('POST', `/api/servers/${encodeURIComponent(id)}/disconnect`);
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    pending.delete(id);
    render();
  }
}

// Decrypting takes a moment, so the clipboard gets a promise right away, while the click still counts as the
// user's gesture (writeText after an await can be refused).
async function copyPassword(id) {
  const key = `pw:${id}`;
  pending.add(key);
  renderList();
  const password = api('POST', `/api/servers/${encodeURIComponent(id)}/password`).then((r) => r.password);
  try {
    if (window.ClipboardItem) {
      const blob = password.then((p) => new Blob([p], { type: 'text/plain' }));
      await navigator.clipboard.write([new ClipboardItem({ 'text/plain': blob })]);
    } else {
      await navigator.clipboard.writeText(await password);
    }
    toast(`Password of ${findServer(id)?.name ?? 'server'} copied`, 'ok');
  } catch (err) {
    // a failed request rejects both promises; report the server's reason, not the clipboard's
    toast((await password.then(() => null, (e) => e.message)) ?? `Could not copy: ${err.message}`, 'error');
  } finally {
    pending.delete(key);
    renderList();
  }
}

// One login (SFTP for SSH servers, FTP otherwise) to check the settings; an unknown host key is asked about.
async function testServer(id, trustHostKey) {
  const key = `test:${id}`;
  const server = findServer(id);
  pending.add(key);
  renderList();
  try {
    const res = await fetch(`/api/servers/${encodeURIComponent(id)}/test`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
    const data = await res.json().catch(() => null);
    if (res.status === 409 && data?.hostKey) {
      pending.delete(key);
      const { confirmHostKey } = await import('./files.js');
      if (await confirmHostKey(server, data.hostKey)) return testServer(id, data.hostKey.fingerprint);
      return;
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    toast(data.message, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  } finally {
    pending.delete(key);
    renderList();
  }
}

// A copy of the server (no host key carried over), opened in the dialog to change it.
async function duplicateServer(id) {
  try {
    const copy = await api('POST', `/api/servers/${encodeURIComponent(id)}/duplicate`);
    if (!findServer(copy.id)) servers = [...servers, copy];
    render();
    toast(`${copy.name} added`, 'ok');
    openServerDialog(copy);
  } catch (err) {
    toast(err.message, 'error');
  }
}

// The name becomes a field: Enter saves, Escape or leaving it keeps the old name.
function renameInline(id, label) {
  const server = findServer(id);
  if (!server) return;
  const input = Object.assign(document.createElement('input'), { className: 'rename-input', value: server.name, maxLength: 40, spellcheck: false });
  label.replaceWith(input);
  renaming = true;
  input.focus();
  input.select();
  let done = false;
  const finish = async (save) => {
    if (done) return;
    done = true;
    renaming = false;
    const name = input.value.trim();
    if (save && name && name !== server.name) {
      try {
        const saved = await api('PUT', `/api/servers/${encodeURIComponent(id)}`, { name });
        servers = servers.map((s) => (s.id === id ? saved : s));
        toast(`Renamed to ${saved.name}`, 'ok');
      } catch (err) {
        toast(err.message, 'error');
      }
    }
    renderList();
  };
  input.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Enter') finish(true);
    else if (e.key === 'Escape') finish(false);
  });
  input.addEventListener('blur', () => finish(true));
  input.addEventListener('click', (e) => e.stopPropagation());
}

async function deleteServer(id) {
  if (deleteArmed?.id !== id) {
    clearTimeout(deleteArmed?.timer);
    deleteArmed = { id, timer: setTimeout(() => ((deleteArmed = null), render()), 3000) };
    render();
    return;
  }
  clearTimeout(deleteArmed.timer);
  deleteArmed = null;
  try {
    await api('DELETE', `/api/servers/${encodeURIComponent(id)}`);
    toast('Server removed', 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
}

$('server-list').addEventListener('click', (e) => {
  const card = e.target.closest('.server-card');
  if (!card) return;
  const id = card.dataset.id;
  const action = e.target.closest('[data-action]')?.dataset.action;
  if (action === 'connect') connect(id);
  else if (action === 'open') openTab(id);
  else if (action === 'disconnect') disconnect(id);
  else if (action === 'copy-password') copyPassword(id);
  else if (action === 'files') openFiles(id);
  else if (action === 'edit') openServerDialog(findServer(id));
  else if (action === 'test') testServer(id);
  else if (action === 'duplicate') duplicateServer(id);
  else if (action === 'delete') deleteServer(id);
});

$('server-list').addEventListener('dblclick', (e) => {
  const card = e.target.closest('.server-card');
  if (!card || e.target.closest('[data-action], .bulk-check') || serverBulk.selected().length) return;
  if (e.target.closest('[data-rename]')) return renameInline(card.dataset.id, e.target.closest('[data-rename]'));
  const server = findServer(card.dataset.id);
  if (server && !isSsh(server)) openFiles(server.id);
  else if (server && isLive(server.status)) openTab(server.id);
  else if (server && getMeta().ssh) connect(server.id);
});

$('ssh-tabs').addEventListener('click', (e) => {
  const tab = e.target.closest('.ssh-tab');
  if (!tab) return;
  if (e.target.closest('[data-close-tab]')) closeTab(tab.dataset.id);
  else openTab(tab.dataset.id);
});

$('ssh-tabs').addEventListener('auxclick', (e) => {
  const tab = e.target.closest('.ssh-tab');
  if (tab && e.button === 1) closeTab(tab.dataset.id);
});

const search = $('server-search');
search.addEventListener('input', () => {
  query = search.value.trim();
  renderList();
});
search.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    search.value = '';
    query = '';
    renderList();
    search.blur();
  } else if (e.key === 'Enter') {
    const first = servers.find(matches);
    if (first) (!isSsh(first) ? openFiles : isLive(first.status) ? openTab : connect)(first.id);
  }
});

$('ssh-toggle').addEventListener('click', () => {
  const server = findServer(activeId);
  if (server) (isLive(server.status) ? disconnect : connect)(server.id);
});
$('ssh-max').addEventListener('click', () => {
  $('ssh-pane').classList.toggle('max');
  requestAnimationFrame(() => pane?.term.fit());
});
$('ssh-popout').addEventListener('click', () => {
  const id = activeId;
  if (!id) return;
  window.open(`/terminal.html?kind=ssh&id=${encodeURIComponent(id)}`, `neximus-ssh-${id}`, 'popup,width=1100,height=700');
  closeTab(id);
});

// ---------- add / edit server ----------

let editingId = null;
let configHosts = [];
const form = $('server-form');
const field = (name) => form.elements.namedItem(name);
// "From the Vault…": the username and password can come from a Vault item (linked after the save)
const vaultRow = vaultLoginRow({ anchor: field('username').closest('.grid-2'), collection: 'servers', userInput: field('username'), passwordInputs: [field('password')] });

async function openServerDialog(server = null) {
  editingId = server?.id ?? null;
  form.reset();
  $('server-dialog-title').textContent = server ? 'Edit server' : 'Add server';
  field('protocol').value = server?.protocol ?? 'ssh';
  field('ftpInsecure').checked = Boolean(server?.ftpInsecure);
  for (const key of ['host', 'username', 'name', 'identityFile', 'args', 'remoteCommand', 'remotePath']) field(key).value = server?.[key] ?? '';
  // the key field offers the private keys in ~/.ssh (the Keys menu)
  keyFiles().then((keys) => {
    $('server-key-files').innerHTML = keys.map((k) => `<option value="${escapeHtml(k.path)}">${escapeHtml(k.label)}${k.bits ? ` ${k.bits}` : ''} · ${escapeHtml(k.comment || k.name)}</option>`).join('');
  });
  field('port').value = server?.port ?? '';
  field('color').value = server?.color ?? DEFAULT_COLOR;
  field('password').placeholder = server?.hasPassword ? 'Saved (empty = keep)' : 'Not saved';
  field('password').type = 'password';
  field('password').disabled = false;
  $('ssh-password-show').textContent = 'Show';
  $('ssh-password-clear-row').hidden = !server?.hasPassword;
  $('server-form-error').textContent = server || getMeta().ssh ? '' : `No SSH client was found on ${getMeta().machine ?? 'this PC'}. You can save servers, but not connect yet.`;
  $('ssh-import-row').dataset.hosts = '';
  vaultRow.load(server);
  syncServerForm();
  $('server-dialog').showModal();
  if (server) return;
  try {
    configHosts = await api('GET', '/api/ssh-config');
  } catch {
    configHosts = [];
  }
  $('ssh-import').innerHTML =
    `<option value="">Choose a host...</option>` +
    configHosts
      .map((h, i) => {
        const details = `${h.user ? `${h.user}@` : ''}${h.hostName || h.alias}${h.port ? `:${h.port}` : ''}`;
        return `<option value="${i}">${escapeHtml(h.alias)}${details === h.alias ? '' : ` - ${escapeHtml(details)}`}</option>`;
      })
      .join('');
  $('ssh-import-row').dataset.hosts = configHosts.length ? '1' : '';
  syncServerForm();
}

// Keep the alias as the host so ssh applies everything else in that config block (ProxyJump, keys, ...).
$('ssh-import').addEventListener('change', (e) => {
  const h = configHosts[Number(e.target.value)];
  if (!h || e.target.value === '') return;
  field('host').value = h.alias;
  field('name').value = h.alias;
  field('username').value = h.user;
  field('port').value = h.port;
  syncServerForm();
});

const quoteArg = (arg) => (/[\s"]/.test(arg) ? `"${arg.replace(/"/g, '\\"')}"` : arg);

function syncServerForm() {
  const value = (name) => field(name).value.trim();
  const protocol = field('protocol').value;
  const ssh = protocol === 'ssh';
  for (const el of form.querySelectorAll('.ssh-field')) el.hidden = !ssh;
  $('ssh-import-row').hidden = !ssh || !$('ssh-import-row').dataset.hosts;
  for (const el of form.querySelectorAll('.ftps-field')) el.hidden = !protocol.startsWith('ftps');
  field('port').placeholder = { ssh: '22', ftp: '21', ftps: '21', 'ftps-implicit': '990' }[protocol];
  $('server-save-connect').textContent = ssh ? 'Save & connect' : 'Save & open files';
  if (!ssh) {
    const scheme = protocol === 'ftp' ? 'ftp' : 'ftps';
    $('ssh-preview').textContent = `${scheme}://${value('username') ? `${value('username')}@` : ''}${value('host') || '<host>'}${value('port') ? `:${value('port')}` : ''}${value('remotePath') || '/'}`;
    return;
  }
  const args = value('args');
  const remote = value('remoteCommand');
  const tty = remote && !/(^|\s)-(t+|T)(?=\s|$)/.test(args);
  const parts = [
    'ssh',
    value('port') && `-p ${value('port')}`,
    value('identityFile') && `-i ${quoteArg(value('identityFile'))}`,
    value('username') && `-l ${quoteArg(value('username'))}`,
    tty && '-t',
    args,
    value('host') || '<host>',
    remote && quoteArg(remote),
  ];
  $('ssh-preview').textContent = parts.filter(Boolean).join(' ');
}

form.addEventListener('input', syncServerForm);

// don't keep a typed password in the page once the dialog is closed (saved or cancelled)
$('server-dialog').addEventListener('close', () => {
  field('password').value = '';
});

$('ssh-password-show').addEventListener('click', () => {
  const input = field('password');
  input.type = input.type === 'password' ? 'text' : 'password';
  $('ssh-password-show').textContent = input.type === 'password' ? 'Show' : 'Hide';
});

field('clearPassword').addEventListener('change', (e) => {
  field('password').disabled = e.target.checked;
  if (e.target.checked) field('password').value = '';
});

form.addEventListener('submit', async (e) => {
  e.preventDefault();
  const andConnect = Boolean(e.submitter?.dataset.connect);
  const body = Object.fromEntries(['protocol', 'name', 'host', 'port', 'username', 'password', 'identityFile', 'args', 'remoteCommand', 'remotePath', 'color'].map((k) => [k, field(k).value]));
  body.clearPassword = field('clearPassword').checked;
  body.ftpInsecure = field('ftpInsecure').checked;
  for (const b of form.querySelectorAll('[type=submit]')) b.disabled = true;
  try {
    const saved = editingId
      ? await api('PUT', `/api/servers/${encodeURIComponent(editingId)}`, body)
      : await api('POST', '/api/servers', body);
    await vaultRow.commit(saved.id);
    $('server-dialog').close();
    toast(editingId ? `Saved ${saved.name}` : `${saved.name} added`, 'ok');
    if (!findServer(saved.id)) servers = [...servers, saved]; // the live list may not have it yet
    const live = isLive(saved.status);
    if (andConnect && !isSsh(saved)) openFiles(saved.id);
    else if (andConnect) (live ? openTab : connect)(saved.id);
    if (editingId && live) toast(`${saved.name} is still connected with the old settings. Reconnect to use the new ones.`);
  } catch (err) {
    $('server-form-error').textContent = err.message;
  } finally {
    for (const b of form.querySelectorAll('[type=submit]')) b.disabled = false;
  }
});

$('btn-add-server').addEventListener('click', () => openServerDialog());
