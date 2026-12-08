// The Keys menu: this user's ~/.ssh. Four tabs: My keys (key pairs), authorized_keys (who may log in here),
// known_hosts (servers this machine trusts) and config (Host aliases). A key can be installed on a saved server
// (like ssh-copy-id) and tested there. Private keys are only shown after the user confirms.
// As in the desktop app, a key can be renamed (the saved servers that use it follow) and imported from a file of
// this device (picked, or dropped on My keys); .pub files dropped on authorized_keys are added there.
import { api } from './api.js';
import { confirmHostKey } from './files.js';
import { escapeHtml, toast } from './ui.js';
import { upgradeTextarea } from './editor/code-editor.js';
import { createBulk } from './bulk.js';

const $ = (id) => document.getElementById(id);
const TABS = ['keys', 'authorized', 'known', 'config'];
const TYPE_COLOR = { ED25519: '#6ea2ff', RSA: '#fbbf24', ECDSA: '#34d399', DSA: '#f87171', 'Security key': '#c084fc' };

let tab = 'keys';
let visible = false;
let servers = [];
let getMeta = () => ({});
const data = { keys: null, dir: '', authorized: null, known: null, config: null };
let knownQuery = '';
let armed = null; // { what, id, timer }: a delete that waits for its second click
let configRaw = false;

// a fetch that keeps the reply's extra fields (hostKey, needsPassword, needsPassphrase) on the error
async function call(method, url, body) {
  const res = await fetch(url, { method, headers: body === undefined ? {} : { 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  const out = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw Object.assign(new Error(out?.error || `${res.status} ${res.statusText}`), { status: res.status, data: out ?? {} });
  return out;
}

export function initKeys({ meta }) {
  getMeta = meta;
  $('keys-tabs').addEventListener('click', (e) => {
    const t = e.target.closest('[data-tab]')?.dataset.tab;
    if (t) setTab(t);
  });
  $('keys-refresh').addEventListener('click', () => load(true));
  $('keys-primary').addEventListener('click', primaryAction);
  // Import...: next to "+ New key" (My keys only)
  const importBtn = Object.assign(document.createElement('button'), { className: 'btn small', id: 'keys-import', textContent: 'Import...', title: 'Copy a key file of this device into the SSH folder (or drop it on the list)' });
  importBtn.addEventListener('click', () => importDialog());
  $('keys-primary').before(importBtn);
  $('keys-body').addEventListener('dragover', (e) => {
    if (!e.dataTransfer.types.includes('Files') || !['keys', 'authorized'].includes(tab)) return;
    e.preventDefault();
    $('keys-body').classList.add('drop');
  });
  $('keys-body').addEventListener('dragleave', (e) => {
    if (!$('keys-body').contains(e.relatedTarget)) $('keys-body').classList.remove('drop');
  });
  $('keys-body').addEventListener('drop', (e) => {
    $('keys-body').classList.remove('drop');
    if (!e.dataTransfer.files.length || !['keys', 'authorized'].includes(tab)) return;
    e.preventDefault();
    const files = [...e.dataTransfer.files];
    if (tab === 'keys') importFiles(files);
    else authorizeFiles(files);
  });
  $('keys-body').addEventListener('click', onBodyClick);
  $('keys-body').addEventListener('change', onBodyChange);
  $('keys-body').addEventListener('input', (e) => {
    if (e.target.id === 'known-search') {
      knownQuery = e.target.value.trim();
      clearTimeout(onBodyChange.t);
      onBodyChange.t = setTimeout(() => loadTab('known'), 250);
    }
  });
  $('keys-menu').addEventListener('click', onMenuClick);
  document.addEventListener('pointerdown', (e) => {
    if (!e.target.closest?.('#keys-menu, [data-more]')) $('keys-menu').hidden = true;
  });
  document.addEventListener('keydown', (e) => e.key === 'Escape' && ($('keys-menu').hidden = true));
  $('keys-dialog-form').addEventListener('click', (e) => {
    if (e.target.closest('[data-cancel]')) $('keys-dialog').close();
  });
  try {
    tab = TABS.includes(localStorage.getItem('neximus.keysTab')) ? localStorage.getItem('neximus.keysTab') : 'keys';
  } catch {
    // storage unavailable
  }
}

export function setKeyServers(list) {
  servers = (list ?? []).filter((s) => (s.protocol ?? 'ssh') === 'ssh');
}

export function showKeys() {
  visible = true;
  setTab(tab);
  load();
}

export function hideKeys() {
  visible = false;
  $('keys-menu').hidden = true;
}

export const focusKeySearch = () => $('known-search')?.focus();

// The key files for the server dialog's "Private key file" field.
export async function keyFiles() {
  try {
    return (await api('GET', '/api/ssh-keys')).keys.filter((k) => k.hasPrivate);
  } catch {
    return [];
  }
}

function setTab(t) {
  tab = TABS.includes(t) ? t : 'keys';
  try {
    localStorage.setItem('neximus.keysTab', tab);
  } catch {
    // storage unavailable
  }
  for (const b of $('keys-tabs').querySelectorAll('[data-tab]')) b.classList.toggle('active', b.dataset.tab === tab);
  const primary = { keys: '+ New key', authorized: '+ Add key', known: 'Forget host...', config: '+ Add host' }[tab];
  $('keys-primary').textContent = primary;
  $('keys-primary').classList.toggle('primary', tab !== 'known');
  if ($('keys-import')) $('keys-import').hidden = tab !== 'keys';
  render();
  if (visible) loadTab(tab);
}

async function load(all = false) {
  await Promise.all((all ? TABS : [tab, 'keys']).map(loadTab));
}

async function loadTab(t) {
  try {
    if (t === 'keys') {
      const r = await api('GET', '/api/ssh-keys');
      data.keys = r.keys;
      data.dir = r.dir;
    } else if (t === 'authorized') data.authorized = await api('GET', '/api/ssh-authorized');
    else if (t === 'known') data.known = await api('GET', `/api/ssh-known-hosts?q=${encodeURIComponent(knownQuery)}`);
    else if (t === 'config') data.config = await api('GET', '/api/ssh-config-file');
  } catch (err) {
    toast(err.message, 'error');
  }
  renderCounts();
  if (t === tab) render();
}

function renderCounts() {
  const n = {
    keys: data.keys?.length,
    authorized: data.authorized?.entries.filter((e) => !e.invalid).length,
    known: data.known?.entries.length,
    config: data.config?.blocks.filter((b) => b.kind === 'host').length,
  };
  for (const t of TABS) $(`kcount-${t}`).textContent = n[t] ?? '';
  $('keys-dir').textContent = data.dir || '~/.ssh';
}

// ---------- rendering ----------

const keyIcon = '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="8" cy="15" r="4"/><path d="m10.8 12.2 8.7-8.7M16 7l2.5 2.5M14 9l2 2"/></svg>';
const lockIcon = '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/></svg>';
const isArmed = (what, id) => armed?.what === what && armed?.id === id;

function arm(what, id) {
  clearTimeout(armed?.timer);
  armed = { what, id, timer: setTimeout(() => ((armed = null), render()), 3000) };
  render();
}

function render() {
  if (!visible) return;
  const body = $('keys-body');
  // the bulk bar shows on My keys only (renderKeys updates its rows first)
  if (tab === 'keys') body.innerHTML = renderKeys();
  else if (tab === 'authorized') body.innerHTML = renderAuthorized();
  else if (tab === 'known') {
    const focused = document.activeElement?.id === 'known-search';
    const caret = focused ? document.activeElement.selectionStart : null;
    body.innerHTML = renderKnown();
    if (focused) {
      const input = $('known-search');
      input.focus();
      input.setSelectionRange(caret, caret);
    }
  } else body.innerHTML = renderConfig();
  keyBulkBar().innerHTML = tab === 'keys' ? keyBulk.barHtml() : '';
}

// ---------- bulk: Delete the selected key pairs (to the trash), each through DELETE /api/ssh-keys/:name ----------

const keyOf = (name) => data.keys?.find((k) => k.name === name) ?? null;
const keyBulk = createBulk({
  one: 'key',
  many: 'keys',
  redraw: () => render(),
  done: () => load(),
  actions: [
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Moving to the trash',
      danger: true,
      subtitle: 'The key files go to the trash.',
      applies: (n) => (keyOf(n) ? true : 'gone'),
      warn: (n) => {
        const k = keyOf(n);
        if (!k) return null;
        const w = [];
        if (k.usedBy.length) w.push(`used by saved server${k.usedBy.length > 1 ? 's' : ''} ${k.usedBy.join(', ')}: ${k.usedBy.length > 1 ? 'they' : 'it'} can no longer log in with it`);
        if (k.inConfig.length) w.push(`named in ~/.ssh/config: ${k.inConfig.join(', ')}`);
        return w.length ? w.join('; ') : null;
      },
      detail: (n) => (keyOf(n) ? `${keyOf(n).label}${keyOf(n).hasPrivate ? '' : ' (public only)'}` : null),
      notes: (ids) => {
        const used = ids.flatMap((n) => keyOf(n)?.usedBy ?? []);
        return used.length ? [`${used.length} saved server${used.length === 1 ? ' logs' : 's log'} in with these keys.`] : [];
      },
      run: async (n) => {
        await call('DELETE', `/api/ssh-keys/${encodeURIComponent(n)}`);
        return 'moved to the trash';
      },
    },
  ],
});
let keyBar = null;
function keyBulkBar() {
  if (!keyBar) {
    keyBar = document.createElement('div');
    keyBar.className = 'bulk-bar';
    keyBar.id = 'keys-bulk';
    $('keys-body').before(keyBar);
    keyBulk.attach($('keys-body'), keyBar);
  }
  return keyBar;
}

function renderKeys() {
  keyBulk.update(
    (data.keys ?? []).map((k) => ({ id: k.name, label: k.name })),
    (data.keys ?? []).map((k) => k.name),
  );
  if (!data.keys) return '<div class="keys-empty">Loading...</div>';
  if (!data.keys.length) {
    return `<div class="keys-empty"><b>No SSH keys yet</b><p>A key lets you log in to servers without a password. Make one, then install it on a server.</p><button class="btn primary" data-act="new-key">+ New key</button></div>`;
  }
  return `<div class="key-grid">${data.keys.map(keyCard).join('')}</div>`;
}

function keyCard(k) {
  const color = TYPE_COLOR[k.label] ?? '#94a3b8';
  const uses = [...k.usedBy.map((n) => `<span class="tag use" title="Saved server that logs in with this key">${escapeHtml(n)}</span>`), ...k.inConfig.map((n) => `<span class="tag use cfg" title="~/.ssh/config Host">${escapeHtml(n)}</span>`)];
  const warn = [
    !k.hasPrivate && '<span class="kwarn">Only the public key is here</span>',
    k.hasPrivate && !k.hasPublic && `<span class="kwarn">No .pub file <button class="btn tiny" data-act="make-pub" data-name="${escapeHtml(k.name)}">Make .pub</button></span>`,
    k.loosePermissions && `<span class="kwarn bad">Others can read it (${k.mode}); ssh refuses such keys <button class="btn tiny" data-act="fix" data-name="${escapeHtml(k.name)}">Fix (600)</button></span>`,
  ].filter(Boolean);
  return `
    <article class="key-card ${keyBulk.rowClass(k.name)}" data-name="${escapeHtml(k.name)}" data-bulk-row="${escapeHtml(k.name)}" style="--c:${color}">
      <header>
        ${keyBulk.checkHtml(k.name)}<span class="key-tile">${keyIcon}</span>
        <div class="key-title">
          <b>${escapeHtml(k.name)}</b>
          <span><span class="tag type">${escapeHtml(k.label)}${k.bits ? ` · ${k.bits}` : ''}</span>${k.encrypted ? `<span class="tag lock" title="Protected by a passphrase">${lockIcon}passphrase</span>` : k.hasPrivate && k.encrypted === false ? '<span class="tag open" title="No passphrase">no passphrase</span>' : ''}</span>
        </div>
        <button class="btn small icon" data-more data-name="${escapeHtml(k.name)}" title="More" aria-label="More actions">&#8943;</button>
      </header>
      <code class="key-fp" title="Fingerprint">${escapeHtml(k.fingerprint ?? 'fingerprint unknown (encrypted, no .pub)')}</code>
      <div class="key-comment">${k.comment ? escapeHtml(k.comment) : '<span class="muted">no comment</span>'}</div>
      ${uses.length ? `<div class="key-uses">${uses.join('')}</div>` : ''}
      ${warn.length ? `<div class="key-warns">${warn.join('')}</div>` : ''}
      <footer>
        <button class="btn small" data-act="copy-pub" data-name="${escapeHtml(k.name)}" ${k.publicKey || k.hasPublic ? '' : 'disabled'}>Copy public key</button>
        <button class="btn small primary" data-act="install" data-name="${escapeHtml(k.name)}" ${k.publicKey ? '' : 'disabled'} title="Add it to a saved server's authorized_keys">Install on server</button>
        <button class="btn small" data-act="test" data-name="${escapeHtml(k.name)}" ${k.hasPrivate ? '' : 'disabled'} title="Log in to a saved server with only this key">Test login</button>
      </footer>
    </article>`;
}

function renderAuthorized() {
  const a = data.authorized;
  if (!a) return '<div class="keys-empty">Loading...</div>';
  const meta = getMeta();
  const head = `<p class="keys-note">Keys that may log in to <b>${escapeHtml(meta.user ?? 'you')}@${escapeHtml(meta.hostname ?? 'this machine')}</b> over SSH. <code>${escapeHtml(a.file)}</code></p>`;
  if (!a.entries.length) return `${head}<div class="keys-empty"><b>Nobody can log in here with a key</b><p>Add a public key to let its owner log in to this machine.</p><button class="btn primary" data-act="add-auth">+ Add key</button></div>`;
  return `${head}<div class="dtable-wrap"><table class="dtable ktable"><thead><tr><th>On</th><th>Key</th><th>Comment</th><th>Fingerprint</th><th>Options</th><th></th></tr></thead><tbody>${a.entries
    .map((e) =>
      e.invalid
        ? `<tr class="invalid"><td></td><td colspan="4"><span class="tag bad">not a key</span> <code>${escapeHtml(e.raw.slice(0, 120))}</code></td><td class="cactions"><button class="btn small danger ${isArmed('auth', e.index) ? 'confirm' : ''}" data-act="del-auth" data-index="${e.index}">${isArmed('auth', e.index) ? 'Sure?' : 'Remove'}</button></td></tr>`
        : `<tr class="${e.enabled ? '' : 'off'}" style="--c:${TYPE_COLOR[e.label] ?? '#94a3b8'}">
            <td><label class="switch" title="${e.enabled ? 'Switch off (the line is commented out, not deleted)' : 'Switch on'}"><input type="checkbox" data-act="toggle-auth" data-index="${e.index}" ${e.enabled ? 'checked' : ''} /><span class="track"></span></label></td>
            <td class="nowrap"><span class="tag type">${escapeHtml(e.label)}${e.bits ? ` · ${e.bits}` : ''}</span></td>
            <td>${e.comment ? escapeHtml(e.comment) : '<span class="muted">-</span>'}</td>
            <td><code>${escapeHtml(e.fingerprint)}</code></td>
            <td>${e.options ? `<code class="opts">${escapeHtml(e.options)}</code>` : '<span class="muted">-</span>'}</td>
            <td class="cactions"><button class="btn small danger ${isArmed('auth', e.index) ? 'confirm' : ''}" data-act="del-auth" data-index="${e.index}">${isArmed('auth', e.index) ? 'Sure?' : 'Remove'}</button></td>
          </tr>`,
    )
    .join('')}</tbody></table></div>`;
}

function renderKnown() {
  const k = data.known;
  const search = `<div class="dtools"><input type="search" id="known-search" placeholder="Find a host, e.g. 192.168.1.10 or example.com (finds hashed entries too)" value="${escapeHtml(knownQuery)}" spellcheck="false" autocomplete="off" /><span class="spacer"></span><span class="muted small">${k ? escapeHtml(k.file) : ''}</span></div>`;
  if (!k) return `${search}<div class="keys-empty">Loading...</div>`;
  const list = knownQuery ? k.entries.filter((e) => e.match) : k.entries;
  if (!k.entries.length) return `${search}<div class="keys-empty"><b>No trusted servers yet</b><p>ssh adds a server here the first time you connect and accept its host key.</p></div>`;
  return `${search}${
    knownQuery && list.length ? `<p class="keys-note">${list.length} entr${list.length === 1 ? 'y' : 'ies'} for <b>${escapeHtml(knownQuery)}</b>. <button class="btn small danger" data-act="forget" data-host="${escapeHtml(knownQuery)}">Forget ${escapeHtml(knownQuery)}</button></p>` : ''
  }<div class="dtable-wrap"><table class="dtable ktable"><thead><tr><th>Host</th><th>Key</th><th>Fingerprint</th><th></th></tr></thead><tbody>${
    list.length
      ? list
          .map(
            (e) => `<tr style="--c:${TYPE_COLOR[e.label] ?? '#94a3b8'}">
          <td>${e.hashed ? `<span class="tag hashed" title="The host name is stored as a hash; search for it by name">hashed</span>${e.match ? ` <b>${escapeHtml(knownQuery)}</b>` : ''}` : e.hosts.map((h) => `<code>${escapeHtml(h)}</code>`).join(' ')}${e.marker ? ` <span class="tag">${escapeHtml(e.marker)}</span>` : ''}</td>
          <td class="nowrap"><span class="tag type">${escapeHtml(e.label)}</span></td>
          <td><code>${escapeHtml(e.fingerprint)}</code></td>
          <td class="cactions"><button class="btn small danger ${isArmed('known', e.index) ? 'confirm' : ''}" data-act="del-known" data-index="${e.index}">${isArmed('known', e.index) ? 'Sure?' : 'Remove'}</button></td>
        </tr>`,
          )
          .join('')
      : `<tr><td class="dempty" colspan="4">No entry for ${escapeHtml(knownQuery)}.</td></tr>`
  }</tbody></table></div>`;
}

function renderConfig() {
  const c = data.config;
  if (!c) return '<div class="keys-empty">Loading...</div>';
  const bar = `<div class="dtools"><div class="chips"><button class="chip ${configRaw ? '' : 'active'}" data-act="cfg-form">Hosts</button><button class="chip ${configRaw ? 'active' : ''}" data-act="cfg-raw">Edit as text</button></div><span class="spacer"></span><span class="muted small">${escapeHtml(c.file)} · the previous version is kept as config.neximus.bak</span></div>`;
  if (configRaw) {
    return `${bar}<form class="cfg-raw" id="cfg-raw-form"><textarea name="text" spellcheck="false" rows="22">${escapeHtml(c.text)}</textarea><div class="dialog-actions"><button type="button" class="btn" data-act="cfg-form">Cancel</button><button type="submit" class="btn primary">Save config</button></div></form>`;
  }
  const hosts = c.blocks.filter((b) => b.kind === 'host');
  const others = c.blocks.filter((b) => b.kind !== 'host');
  const card = (b) => {
    const f = b.fields;
    const rows = [['HostName', f.HostName], ['User', f.User], ['Port', f.Port], ['IdentityFile', f.IdentityFile], ['ProxyJump', f.ProxyJump]].filter(([, v]) => v);
    const extra = b.other.filter((l) => l && !l.startsWith('#')).length;
    return `
      <article class="cfg-card" data-index="${b.index}">
        <header><span class="key-tile">${'<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M13 15h4"/></svg>'}</span><div class="key-title"><b>${escapeHtml(b.patterns.join(' '))}</b><span class="muted small">${f.User ? `${escapeHtml(f.User)}@` : ''}${escapeHtml(f.HostName ?? b.patterns[0])}${f.Port ? `:${escapeHtml(f.Port)}` : ''}</span></div></header>
        <dl>${rows.map(([k, v]) => `<dt>${k}</dt><dd><code>${escapeHtml(v)}</code></dd>`).join('')}</dl>
        ${extra ? `<div class="muted small">+ ${extra} other option${extra === 1 ? '' : 's'}</div>` : ''}
        <footer><button class="btn small" data-act="cfg-edit" data-index="${b.index}">Edit</button><button class="btn small danger ${isArmed('cfg', b.index) ? 'confirm' : ''}" data-act="cfg-del" data-index="${b.index}">${isArmed('cfg', b.index) ? 'Sure?' : 'Delete'}</button></footer>
      </article>`;
  };
  return `${bar}${
    hosts.length ? `<div class="key-grid">${hosts.map(card).join('')}</div>` : '<div class="keys-empty"><b>No Host aliases yet</b><p>A Host block gives a server a short name: <code>ssh myserver</code> instead of <code>ssh -p 2222 me@203.0.113.5</code>.</p><button class="btn primary" data-act="cfg-add">+ Add host</button></div>'
  }${others.length ? `<h4 class="keys-sub">Other blocks <span class="muted">(edit them as text)</span></h4>${others.map((b) => `<pre class="cfg-other">${escapeHtml(b.lines.join('\n'))}</pre>`).join('')}` : ''}`;
}

// ---------- the dialog ----------

function dialog({ title, html, submit = 'Save', danger = false, onSubmit }) {
  const d = $('keys-dialog');
  $('keys-dialog-title').textContent = title;
  $('keys-dialog-body').innerHTML = html;
  $('keys-dialog-error').textContent = '';
  $('keys-dialog-actions').innerHTML = `<button type="button" class="btn" data-cancel>${submit ? 'Cancel' : 'Close'}</button>${submit ? `<button type="submit" class="btn ${danger ? 'danger confirm' : 'primary'}">${escapeHtml(submit)}</button>` : ''}`;
  const form = $('keys-dialog-form');
  form.onsubmit = async (e) => {
    e.preventDefault();
    if (!onSubmit) return d.close();
    const btn = form.querySelector('[type="submit"]');
    btn.disabled = true;
    $('keys-dialog-error').textContent = '';
    try {
      if ((await onSubmit(form.elements)) !== false) d.close();
    } catch (err) {
      $('keys-dialog-error').textContent = err.message;
    } finally {
      btn.disabled = false;
    }
  };
  d.showModal();
  form.querySelector('input:not([type=hidden]):not([disabled]), textarea, select')?.focus();
}

const serverOptions = (selected) =>
  servers.length
    ? servers.map((s) => `<option value="${s.id}" ${s.id === selected ? 'selected' : ''}>${escapeHtml(s.name)} (${escapeHtml(s.username ? `${s.username}@` : '')}${escapeHtml(s.host)})</option>`).join('')
    : '<option value="" disabled selected>No saved SSH servers: add one in the SSH menu</option>';

const keyByName = (name) => data.keys?.find((k) => k.name === name);

function newKeyDialog() {
  const meta = getMeta();
  const suggest = (type) => {
    const base = `id_${type}`;
    if (!data.keys?.some((k) => k.name === base)) return base;
    for (let i = 2; ; i++) if (!data.keys.some((k) => k.name === `${base}_${i}`)) return `${base}_${i}`;
  };
  dialog({
    title: 'New SSH key',
    submit: 'Create key',
    html: `
      <div class="grid-2">
        <label class="field"><span>Type</span><select name="type"><option value="ed25519">ED25519 (recommended)</option><option value="rsa">RSA</option><option value="ecdsa">ECDSA</option></select></label>
        <label class="field" data-bits hidden><span>Size</span><select name="bits"></select></label>
      </div>
      <label class="field"><span>File name <small class="muted">in ${escapeHtml(data.dir)}</small></span><input name="name" value="${suggest('ed25519')}" spellcheck="false" required /></label>
      <label class="field"><span>Comment <small class="muted">(shown on servers, e.g. who and which machine)</small></span><input name="comment" value="${escapeHtml(`${meta.user ?? 'me'}@${meta.hostname ?? 'pc'}`)}" spellcheck="false" /></label>
      <div class="grid-2">
        <label class="field"><span>Passphrase <small class="muted">(optional)</small></span><input name="passphrase" type="password" autocomplete="new-password" /></label>
        <label class="field"><span>Repeat passphrase</span><input name="passphrase2" type="password" autocomplete="new-password" /></label>
      </div>
      <p class="hint">A passphrase protects the key if the file is ever copied. Without one, anyone who gets the file can use it.</p>`,
    onSubmit: async (f) => {
      if (f.passphrase.value !== f.passphrase2.value) throw new Error('The two passphrases are not the same.');
      const key = await call('POST', '/api/ssh-keys', { name: f.name.value.trim(), type: f.type.value, bits: f.bits.value, comment: f.comment.value, passphrase: f.passphrase.value });
      f.passphrase.value = '';
      f.passphrase2.value = '';
      toast(`Created ${key.name}`, 'ok');
      await loadTab('keys');
    },
  });
  const f = $('keys-dialog-form').elements;
  const bits = { rsa: [4096, 3072, 2048], ecdsa: [521, 384, 256] };
  f.type.addEventListener('change', () => {
    const t = f.type.value;
    document.querySelector('#keys-dialog [data-bits]').hidden = !bits[t];
    f.bits.innerHTML = (bits[t] ?? []).map((b) => `<option value="${b}">${b} bits</option>`).join('');
    if (/^id_(ed25519|rsa|ecdsa)(_\d+)?$/.test(f.name.value)) f.name.value = suggest(t);
  });
}

// Install the key on a saved server: asks for a password once when the server has none saved (and no key works).
function installDialog(name, preset = {}) {
  const k = keyByName(name);
  dialog({
    title: `Install ${name} on a server`,
    submit: 'Install',
    html: `
      <p class="muted small">Adds the public key to <code>~/.ssh/authorized_keys</code> on the server, like <code>ssh-copy-id</code>. It is not added twice.</p>
      <code class="key-line">${escapeHtml(k?.publicKey ?? '')}</code>
      <label class="field"><span>Server</span><select name="server" required>${serverOptions(preset.serverId)}</select></label>
      <label class="field" data-pass ${preset.needsPassword ? '' : 'hidden'}><span>Password for this login <small class="muted">(used once, not saved)</small></span><input name="password" type="password" autocomplete="off" /></label>
      <label class="check"><input type="checkbox" name="use" ${preset.use === false ? '' : 'checked'} /><span>Also use this key for the server (its <b>Private key file</b>), so SSH, Files and the other menus log in with it</span></label>`,
    onSubmit: async (f) => {
      const serverId = f.server.value;
      if (!serverId) throw new Error('Pick a saved server first.');
      const body = { serverId, password: f.password.value || undefined, useForServer: f.use.checked };
      const send = async (trustHostKey) => {
        try {
          return await call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/install`, { ...body, trustHostKey });
        } catch (err) {
          if (err.data?.hostKey) {
            if (await confirmHostKey(servers.find((s) => s.id === serverId), err.data.hostKey)) return send(err.data.hostKey.fingerprint);
            throw new Error('Not installed: the server\'s host key was not trusted.');
          }
          if (err.data?.needsPassword) {
            document.querySelector('#keys-dialog [data-pass]').hidden = false;
            f.password.focus();
            throw new Error(f.password.value ? 'That password did not work.' : 'The server needs a password for this login. Type it and press Install again.');
          }
          throw err;
        }
      };
      const r = await send();
      f.password.value = '';
      toast(r.added ? `${name} is installed on ${r.server}` : `${r.server} already had ${name}`, 'ok');
      await loadTab('keys');
    },
  });
}

function testDialog(name) {
  const k = keyByName(name);
  dialog({
    title: `Test login with ${name}`,
    submit: 'Test',
    html: `
      <p class="muted small">Logs in with only this key: no saved password, no ssh-agent, no other key.</p>
      <label class="field"><span>Server</span><select name="server" required>${serverOptions()}</select></label>
      ${k?.encrypted ? '<label class="field"><span>Passphrase of the key</span><input name="passphrase" type="password" autocomplete="off" /></label>' : ''}
      <div class="test-result" id="key-test-result"></div>`,
    onSubmit: async (f) => {
      const serverId = f.server.value;
      if (!serverId) throw new Error('Pick a saved server first.');
      const out = $('key-test-result');
      out.className = 'test-result busy';
      out.textContent = 'Connecting...';
      const run = async (trustHostKey) => {
        try {
          return await call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/test`, { serverId, passphrase: f.passphrase?.value || undefined, trustHostKey });
        } catch (err) {
          if (err.data?.hostKey && (await confirmHostKey(servers.find((s) => s.id === serverId), err.data.hostKey))) return run(err.data.hostKey.fingerprint);
          throw err;
        }
      };
      try {
        const r = await run();
        out.className = `test-result ${r.ok ? 'ok' : 'bad'}`;
        out.innerHTML = r.ok
          ? `<b>It works.</b> ${escapeHtml(r.server)} accepted ${escapeHtml(name)}${r.user ? `, logged in as <code>${escapeHtml(r.user)}</code>` : ''}.`
          : `<b>Not accepted.</b> ${escapeHtml(r.error)} <button type="button" class="btn small primary" data-install>Install on ${escapeHtml(servers.find((s) => s.id === serverId)?.name ?? 'server')}</button>`;
        out.querySelector('[data-install]')?.addEventListener('click', () => {
          $('keys-dialog').close();
          installDialog(name, { serverId });
        });
      } catch (err) {
        out.className = 'test-result bad';
        out.textContent = err.message;
      }
      return false; // stay open to show the result
    },
  });
}

// Two steps: a warning, then the key with Copy and Download.
function privateDialog(name) {
  dialog({
    title: 'Show private key?',
    submit: 'Show private key',
    danger: true,
    html: `<p class="hostkey-warn"><b>Anyone who sees this text can log in wherever ${escapeHtml(name)} is installed.</b><br />Only continue to move it to another machine you own. Never paste it into chats, tickets or websites.</p>`,
    onSubmit: async () => {
      const { privateKey } = await call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/private`, { confirm: true });
      $('keys-dialog').close();
      dialog({
        title: `Private key: ${name}`,
        submit: '',
        html: `<textarea class="private-text" readonly rows="14" spellcheck="false">${escapeHtml(privateKey)}</textarea><div class="input-row"><button type="button" class="btn" data-copy-private>Copy</button><button type="button" class="btn" data-download-private>Download</button><span class="spacer"></span><span class="muted small">Closing this window clears it.</span></div>`,
      });
      const box = document.querySelector('#keys-dialog .private-text');
      document.querySelector('#keys-dialog [data-copy-private]').addEventListener('click', async () => {
        await navigator.clipboard.writeText(privateKey).then(() => toast('Private key copied', 'ok'), () => toast('The browser did not allow copying; select the text and press Ctrl+C.', 'error'));
      });
      document.querySelector('#keys-dialog [data-download-private]').addEventListener('click', () => {
        const a = document.createElement('a');
        a.href = URL.createObjectURL(new Blob([privateKey], { type: 'application/octet-stream' }));
        a.download = name;
        a.click();
        setTimeout(() => URL.revokeObjectURL(a.href), 1000);
      });
      $('keys-dialog').addEventListener('close', () => (box.value = ''), { once: true });
      return false;
    },
  });
}

function commentDialog(name) {
  const k = keyByName(name);
  dialog({
    title: `Comment of ${name}`,
    html: `<label class="field"><span>Comment <small class="muted">(in ${escapeHtml(name)}.pub)</small></span><input name="comment" value="${escapeHtml(k?.comment ?? '')}" spellcheck="false" /></label>`,
    onSubmit: async (f) => {
      await call('PUT', `/api/ssh-keys/${encodeURIComponent(name)}/comment`, { comment: f.comment.value });
      await loadTab('keys');
    },
  });
}

function passphraseDialog(name) {
  const k = keyByName(name);
  dialog({
    title: `Passphrase of ${name}`,
    submit: 'Change passphrase',
    html: `
      ${k?.encrypted ? '<label class="field"><span>Current passphrase</span><input name="old" type="password" autocomplete="off" /></label>' : '<p class="muted small">This key has no passphrase yet.</p>'}
      <div class="grid-2">
        <label class="field"><span>New passphrase <small class="muted">(empty: none)</small></span><input name="next" type="password" autocomplete="new-password" /></label>
        <label class="field"><span>Repeat</span><input name="next2" type="password" autocomplete="new-password" /></label>
      </div>
      <p class="hint">Servers keep working: only the file on this machine changes.</p>`,
    onSubmit: async (f) => {
      if (f.next.value !== f.next2.value) throw new Error('The two new passphrases are not the same.');
      await call('PUT', `/api/ssh-keys/${encodeURIComponent(name)}/passphrase`, { oldPassphrase: f.old?.value ?? '', newPassphrase: f.next.value });
      toast(f.next.value ? `${name} has a new passphrase` : `${name} no longer has a passphrase`, 'ok');
      await loadTab('keys');
    },
  });
}

function makePublicDialog(name) {
  const k = keyByName(name);
  if (!k?.encrypted) return run(() => call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/make-public`, {}), `${name}.pub written`);
  dialog({
    title: `Make ${name}.pub`,
    submit: 'Write .pub',
    html: '<label class="field"><span>Passphrase of the key</span><input name="passphrase" type="password" autocomplete="off" /></label>',
    onSubmit: async (f) => {
      await call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/make-public`, { passphrase: f.passphrase.value });
      toast(`${name}.pub written`, 'ok');
      await loadTab('keys');
    },
  });
}

function addAuthorizedDialog() {
  const mine = (data.keys ?? []).filter((k) => k.publicKey);
  dialog({
    title: 'Allow a key to log in here',
    submit: 'Add key',
    html: `
      ${mine.length ? `<label class="field"><span>One of my keys</span><select name="mine"><option value="">(paste one below)</option>${mine.map((k) => `<option value="${escapeHtml(k.publicKey)}">${escapeHtml(k.name)} · ${escapeHtml(k.comment)}</option>`).join('')}</select></label>` : ''}
      <label class="field"><span>Public key line</span><textarea name="line" rows="4" spellcheck="false" placeholder="ssh-ed25519 AAAAC3Nza... someone@laptop"></textarea></label>
      <label class="field"><span>Or a .pub file of this device</span><input name="pubfile" type="file" accept=".pub,text/plain" /></label>
      <p class="hint">Only paste <b>public</b> keys (they start with ssh-ed25519, ssh-rsa or ecdsa-...). Options such as <code>from="10.0.0.*"</code> may go in front.</p>`,
    onSubmit: async (f) => {
      await call('POST', '/api/ssh-authorized', { line: f.line.value, version: data.authorized?.version });
      toast('Key added to authorized_keys', 'ok');
      await loadTab('authorized');
    },
  });
  $('keys-dialog-form').elements.mine?.addEventListener('change', (e) => {
    $('keys-dialog-form').elements.line.value = e.target.value;
  });
  $('keys-dialog-form').elements.pubfile.addEventListener('change', async (e) => {
    const file = e.target.files[0];
    if (!file) return;
    try {
      $('keys-dialog-form').elements.line.value = (await readText(file)).trim();
    } catch (err) {
      $('keys-dialog-error').textContent = err.message;
    }
  });
}

function forgetDialog(host = knownQuery) {
  dialog({
    title: 'Forget a host',
    submit: 'Forget',
    danger: true,
    html: `<p class="muted small">Removes every known_hosts entry of the host, hashed ones too (like <code>ssh-keygen -R</code>). Do this after a server was reinstalled; the next connection asks to trust its new key. The old file is kept as known_hosts.old.</p><label class="field"><span>Host</span><input name="host" value="${escapeHtml(host)}" placeholder="example.com or [example.com]:2222" spellcheck="false" required /></label>`,
    onSubmit: async (f) => {
      const r = await call('POST', '/api/ssh-known-hosts/forget', { host: f.host.value, version: data.known?.version });
      toast(`Forgot ${f.host.value} (${r.removed} entr${r.removed === 1 ? 'y' : 'ies'})`, 'ok');
      knownQuery = '';
      await loadTab('known');
    },
  });
}

function hostDialog(index = -1) {
  const b = index >= 0 ? data.config.blocks.find((x) => x.index === index) : null;
  const f = b?.fields ?? {};
  const keys = (data.keys ?? []).filter((k) => k.hasPrivate);
  dialog({
    title: b ? `Edit Host ${b.patterns.join(' ')}` : 'Add a Host',
    html: `
      <label class="field"><span>Host <small class="muted">(the short name; several names separated by spaces)</small></span><input name="patterns" value="${escapeHtml(b?.patterns.join(' ') ?? '')}" placeholder="myserver" spellcheck="false" required /></label>
      <div class="grid-host">
        <label class="field"><span>HostName</span><input name="HostName" value="${escapeHtml(f.HostName ?? '')}" placeholder="203.0.113.5 or server.example.com" spellcheck="false" /></label>
        <label class="field"><span>Port</span><input name="Port" value="${escapeHtml(f.Port ?? '')}" placeholder="22" inputmode="numeric" /></label>
      </div>
      <div class="grid-2">
        <label class="field"><span>User</span><input name="User" value="${escapeHtml(f.User ?? '')}" spellcheck="false" /></label>
        <label class="field"><span>ProxyJump <small class="muted">(optional)</small></span><input name="ProxyJump" value="${escapeHtml(f.ProxyJump ?? '')}" placeholder="bastion" spellcheck="false" /></label>
      </div>
      <label class="field"><span>IdentityFile <small class="muted">(the key to log in with)</small></span><input name="IdentityFile" value="${escapeHtml(f.IdentityFile ?? '')}" list="cfg-keys" placeholder="~/.ssh/id_ed25519" spellcheck="false" /><datalist id="cfg-keys">${keys.map((k) => `<option value="~/.ssh/${escapeHtml(k.name)}">${escapeHtml(k.label)} · ${escapeHtml(k.comment)}</option>`).join('')}</datalist></label>
      <label class="field"><span>Other options <small class="muted">(one per line, e.g. ServerAliveInterval 30)</small></span><textarea name="other" rows="4" spellcheck="false">${escapeHtml((b?.other ?? []).join('\n'))}</textarea></label>`,
    onSubmit: async (el) => {
      const block = { patterns: el.patterns.value, fields: Object.fromEntries(['HostName', 'User', 'Port', 'IdentityFile', 'ProxyJump'].map((k) => [k, el[k].value])), other: el.other.value };
      data.config = await call(b ? 'PUT' : 'POST', b ? `/api/ssh-config-file/hosts/${b.index}` : '/api/ssh-config-file/hosts', { block, version: data.config.version });
      toast(b ? 'Host saved' : 'Host added', 'ok');
      renderCounts();
      render();
    },
  });
}

// Another name for the key pair (both files); saved servers that log in with it follow.
function renameDialog(name) {
  dialog({
    title: `Rename ${name}`,
    submit: 'Rename',
    html: `<label class="field"><span>New name <small class="muted">(in ${escapeHtml(data.dir)}; the .pub follows)</small></span><input name="name" value="${escapeHtml(name)}" spellcheck="false" required /></label>`,
    onSubmit: async (f) => {
      const r = await call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/rename`, { name: f.name.value.trim() });
      toast(`${name} is now ${r.name}${r.serversUpdated ? ` (${r.serversUpdated} saved server${r.serversUpdated > 1 ? 's' : ''} updated)` : ''}`, 'ok');
      if (r.inConfig?.length) toast(`~/.ssh/config still names ${name} (Host ${r.inConfig.join(', ')}): edit it in the config tab.`);
      await loadTab('keys');
    },
  });
  const input = $('keys-dialog-form').elements.name;
  input.setSelectionRange(0, input.value.length);
}

const readText = (file) => (file.size > 64 * 1024 ? Promise.reject(new Error(`${file.name} is too big for an SSH key.`)) : file.text());

// Key files of this device: a private key brings its .pub along when both are given.
async function importFiles(files, name) {
  const groups = new Map();
  for (const f of files) {
    const base = f.name.replace(/\.pub$/, '');
    const g = groups.get(base) ?? {};
    if (f.name.endsWith('.pub')) g.pub = f;
    else g.key = f;
    groups.set(base, g);
  }
  const done = [];
  for (const [base, g] of groups) {
    try {
      const text = await readText(g.key ?? g.pub);
      const publicText = g.key && g.pub ? await readText(g.pub) : undefined;
      await call('POST', '/api/ssh-keys/import', { name: groups.size === 1 && name ? name : base, text, publicText });
      done.push(groups.size === 1 && name ? name : base);
    } catch (err) {
      toast(err.message, 'error');
    }
  }
  if (done.length) toast(`Imported ${done.join(', ')}`, 'ok');
  await loadTab('keys');
  return done.length > 0;
}

function importDialog() {
  dialog({
    title: 'Import an SSH key',
    submit: 'Import',
    html: `
      <p class="muted small">Copies a key file of this device into <code>${escapeHtml(data.dir)}</code> (a private key gets the permissions 600). Pick the private key and its .pub together to keep both.</p>
      <label class="field"><span>Key file(s)</span><input name="files" type="file" multiple required /></label>
      <label class="field"><span>Name in ~/.ssh</span><input name="name" spellcheck="false" placeholder="from the file name" /></label>`,
    onSubmit: async (f) => {
      const files = [...f.files.files];
      if (!files.length) throw new Error('Pick a key file first.');
      if (!(await importFiles(files, f.name.value.trim()))) return false;
    },
  });
  const f = $('keys-dialog-form').elements;
  f.files.addEventListener('change', () => {
    const first = [...f.files.files].find((x) => !x.name.endsWith('.pub')) ?? f.files.files[0];
    if (first && !f.name.value) f.name.value = first.name.replace(/\.pub$/, '');
  });
}

// Public keys dropped on authorized_keys: every key line in them may log in here.
async function authorizeFiles(files) {
  let added = 0;
  for (const file of files) {
    try {
      const lines = (await readText(file)).split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith('#'));
      for (const line of lines) {
        data.authorized = await call('POST', '/api/ssh-authorized', { line, version: data.authorized?.version });
        added++;
      }
    } catch (err) {
      toast(`${file.name}: ${err.message}`, 'error');
    }
  }
  if (added) toast(`${added} key${added > 1 ? 's' : ''} added to authorized_keys`, 'ok');
  await loadTab('authorized');
}

// ---------- actions ----------

async function run(fn, ok) {
  try {
    await fn();
    if (ok) toast(ok, 'ok');
  } catch (err) {
    toast(err.message, 'error');
  }
  await loadTab(tab);
}

function primaryAction() {
  if (tab === 'keys') newKeyDialog();
  else if (tab === 'authorized') addAuthorizedDialog();
  else if (tab === 'known') forgetDialog();
  else hostDialog();
}

async function copyPublic(name) {
  try {
    const { publicKey } = await api('GET', `/api/ssh-keys/${encodeURIComponent(name)}/public`);
    await navigator.clipboard.writeText(publicKey);
    toast(`Public key of ${name} copied`, 'ok');
  } catch (err) {
    toast(err.message.includes('passphrase') ? err.message : `Could not copy: ${err.message}`, 'error');
  }
}

function openMenu(btn) {
  const name = btn.dataset.name;
  const k = keyByName(name);
  const menu = $('keys-menu');
  menu.dataset.name = name;
  const item = (act, label, extra = '') => `<button class="ctx-item ${extra}" data-act="${act}" role="menuitem"><span>${label}</span></button>`;
  menu.innerHTML = [
    item('rename', 'Rename...'),
    item('comment', 'Edit comment'),
    k?.hasPrivate ? item('passphrase', k.encrypted ? 'Change passphrase' : 'Add a passphrase') : '',
    k?.hasPrivate && !k.hasPublic ? item('make-pub', 'Make .pub') : '',
    k?.hasPrivate ? item('fix', 'Fix permissions (600)') : '',
    '<div class="ctx-sep"></div>',
    k?.hasPrivate ? item('private', 'Show private key...', 'warnish') : '',
    item('delete', isArmed('key', name) ? 'Click again to move to the trash' : 'Delete (to the trash)', `danger ${isArmed('key', name) ? 'confirm' : ''}`),
  ].join('');
  menu.hidden = false;
  const r = btn.getBoundingClientRect();
  const m = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(6, Math.min(r.right - m.width, innerWidth - m.width - 6))}px`;
  menu.style.top = `${Math.min(r.bottom + 6, innerHeight - m.height - 6)}px`;
}

async function onMenuClick(e) {
  const act = e.target.closest('[data-act]')?.dataset.act;
  const name = $('keys-menu').dataset.name;
  if (!act) return;
  if (act === 'delete') {
    if (!isArmed('key', name)) {
      arm('key', name);
      return openMenu(document.querySelector(`[data-more][data-name="${CSS.escape(name)}"]`));
    }
    armed = null;
    $('keys-menu').hidden = true;
    return run(() => call('DELETE', `/api/ssh-keys/${encodeURIComponent(name)}`), `${name} moved to the trash`);
  }
  $('keys-menu').hidden = true;
  if (act === 'rename') renameDialog(name);
  else if (act === 'comment') commentDialog(name);
  else if (act === 'passphrase') passphraseDialog(name);
  else if (act === 'make-pub') makePublicDialog(name);
  else if (act === 'fix') run(() => call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/fix-permissions`, {}), `Permissions of ${name} fixed`);
  else if (act === 'private') privateDialog(name);
}

async function onBodyClick(e) {
  if (e.target.closest('[data-more]')) return openMenu(e.target.closest('[data-more]'));
  const btn = e.target.closest('[data-act]');
  if (!btn || btn.matches('input')) return;
  const { act, name } = btn.dataset;
  const index = Number(btn.dataset.index);
  if (act === 'new-key') newKeyDialog();
  else if (act === 'copy-pub') copyPublic(name);
  else if (act === 'install') installDialog(name);
  else if (act === 'test') testDialog(name);
  else if (act === 'make-pub') makePublicDialog(name);
  else if (act === 'fix') run(() => call('POST', `/api/ssh-keys/${encodeURIComponent(name)}/fix-permissions`, {}), `Permissions of ${name} fixed`);
  else if (act === 'add-auth') addAuthorizedDialog();
  else if (act === 'del-auth') {
    if (!isArmed('auth', index)) return arm('auth', index);
    armed = null;
    run(async () => (data.authorized = await call('DELETE', `/api/ssh-authorized/${index}?version=${data.authorized.version}`)), 'Removed from authorized_keys');
  } else if (act === 'del-known') {
    if (!isArmed('known', index)) return arm('known', index);
    armed = null;
    run(() => call('DELETE', `/api/ssh-known-hosts/${index}?version=${data.known.version}`), 'Removed from known_hosts');
  } else if (act === 'forget') forgetDialog(btn.dataset.host);
  else if (act === 'cfg-raw') {
    configRaw = true;
    render();
    $('cfg-raw-form').addEventListener('submit', saveRaw);
    upgradeTextarea($('cfg-raw-form').elements.text, { filename: 'ssh_config', language: 'text', autofocus: true });
  } else if (act === 'cfg-form') {
    configRaw = false;
    render();
  } else if (act === 'cfg-add') hostDialog();
  else if (act === 'cfg-edit') hostDialog(index);
  else if (act === 'cfg-del') {
    if (!isArmed('cfg', index)) return arm('cfg', index);
    armed = null;
    run(() => call('DELETE', `/api/ssh-config-file/hosts/${index}?version=${data.config.version}`), 'Host removed');
  }
}

async function saveRaw(e) {
  e.preventDefault();
  try {
    data.config = await call('PUT', '/api/ssh-config-file', { text: e.target.elements.text.value, version: data.config.version });
    configRaw = false;
    toast('~/.ssh/config saved', 'ok');
    renderCounts();
    render();
  } catch (err) {
    toast(err.message, 'error');
  }
}

function onBodyChange(e) {
  if (e.target.dataset?.act !== 'toggle-auth') return;
  const index = Number(e.target.dataset.index);
  const enabled = e.target.checked;
  run(() => call('PUT', `/api/ssh-authorized/${index}`, { enabled, version: data.authorized.version }), enabled ? 'Key switched on' : 'Key switched off');
}
