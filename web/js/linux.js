import { api } from './api.js';
import { ask, confirmHostKey } from './files.js';
import { escapeHtml, toast } from './ui.js';
import { contextMenu, copyText } from './sql-api.js';
import { createBulk } from './bulk.js';

// The Services and Cron Jobs menus: systemd services and crontabs on a saved Linux server, over SSH, or on the
// machine Neximus itself runs on when that is Linux ("This machine", host id "local"). They (and the
// Firewall menu, firewall.js, through registerLinuxMenu) share the picked server and its connection. Changes that need root go through sudo; when the saved password doesn't work
// the page asks for the sudo password, which the Neximus server keeps in memory only.

const $ = (id) => document.getElementById(id);
const HOST_KEY = 'neximus.linuxHost';

function recall(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function remember(key, value) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // storage unavailable
  }
}

let setView = () => {};
let getMeta = () => ({});
let servers = [];
let serversKnown = false; // the list came (a picked server that is not in it is gone)
let state = { hosts: {} };
let hostId = recall(HOST_KEY);
let connecting = false;
let visibleMenu = null; // 'services' | 'cron' | null

// "This machine" comes first when Neximus runs on Linux; it needs no SSH and no login
const LOCAL = { id: 'local', name: 'This machine', color: '#fb923c', local: true };
const hasLocal = () => Boolean(getMeta().linuxLocal);
const sshServers = () => [...(hasLocal() ? [LOCAL] : []), ...servers.filter((s) => (s.protocol ?? 'ssh') === 'ssh')];
const serverOf = (id = hostId) => sshServers().find((s) => s.id === id);
const status = (id = hostId) => state.hosts[id] ?? { connected: false };
const connected = () => Boolean(hostId && status().connected);
const base = (id = hostId) => `/api/linux/${encodeURIComponent(id)}`;
const target = (s) => (s.local ? `${getMeta().user ?? 'you'}, no SSH` : `${s.username ? `${s.username}@` : ''}${s.host}${s.port ? `:${s.port}` : ''}`);

// ---------- requests: sudo is asked for when the server says it needs it ----------

async function request(method, url, body) {
  for (let attempt = 0; ; attempt++) {
    const res = await fetch(url, {
      method,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const data = res.status === 204 ? null : await res.json().catch(() => null);
    if (res.status === 403 && data?.needsSudo && attempt < 3) {
      if (await askSudo(data.error)) continue;
      throw new Error('Cancelled: this needs root.');
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    return data;
  }
}

async function askSudo(message, id = hostId) {
  let note = message;
  for (;;) {
    const answer = ask({
      title: 'sudo password',
      html: `<p>${escapeHtml(note)}</p><p class="muted">The Neximus server keeps it in memory until you disconnect. It is never saved.</p>`,
      input: { label: `Password of ${status(id).user ?? 'the SSH user'}`, password: true },
      buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
    });
    const r = await answer;
    if (!r) return false;
    try {
      state.hosts[id] = await api('POST', `${base(id)}/sudo`, { password: r.value });
      renderAll();
      return true;
    } catch (err) {
      note = err.message;
    }
  }
}

// ---------- the shared server and its connection ----------

function selectHost(id) {
  if (id === hostId) return;
  hostId = id;
  remember(HOST_KEY, id);
  cron.source = null; // each server remembers its own
  resetAll();
  if (connected()) menuOf(visibleMenu)?.refresh();
  renderAll();
}

async function connect(trustHostKey) {
  const id = hostId;
  if (!id || connecting) return;
  connecting = true;
  renderAll();
  try {
    const res = await fetch(`${base(id)}/connect`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
    const data = await res.json().catch(() => null);
    if (res.status === 409 && data?.hostKey) {
      connecting = false;
      if (await confirmHostKey(serverOf(id), data.hostKey)) return await connect(data.hostKey.fingerprint);
      return;
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    state.hosts[id] = data; // the live state follows
    toast(`Connected to ${serverOf(id)?.name ?? 'the server'}`, 'ok');
    if (id === hostId) menuOf(visibleMenu)?.refresh();
  } catch (err) {
    state.hosts[id] = { connected: false, error: err.message };
    toast(err.message, 'error');
  } finally {
    connecting = false;
    renderAll();
  }
}

async function disconnect() {
  const id = hostId;
  try {
    await api('POST', `${base(id)}/disconnect`);
    state.hosts[id] = { connected: false };
  } catch (err) {
    toast(err.message, 'error');
  }
  resetAll();
  renderAll();
}

function renderBar(p) {
  const list = sshServers();
  const st = status();
  const s = serverOf();
  $(`${p}-host`).innerHTML = list.length
    ? list.map((x) => `<option value="${x.id}" ${x.id === hostId ? 'selected' : ''}>${escapeHtml(x.name)}  (${escapeHtml(target(x))})${state.hosts[x.id]?.connected ? '  ●' : ''}</option>`).join('')
    : '<option value="">No SSH servers yet</option>';
  $(`${p}-host`).disabled = !list.length;
  $(`${p}-dot`).style.setProperty('--c', s?.color ?? '#94a3b8');
  const busy = connecting || st.connecting;
  const el = $(`${p}-status`);
  el.textContent = busy ? 'connecting...' : st.connected ? 'connected' : 'not connected';
  el.style.color = busy ? '#fb923c' : st.connected ? '#4ade80' : '#9ca3af';
  el.dataset.mood = busy ? 'stopping' : st.connected ? 'idle' : 'off';
  const info = st.connected ? `${st.distro} · ${st.user}@${st.hostname}${st.root ? ' (root)' : ''} · ${st.tzName}` : '';
  $(`${p}-info`).textContent = info;
  $(`${p}-info`).title = info;
  const sudo = $(`${p}-sudo`);
  sudo.hidden = !st.connected || st.root || !st.hasSudo;
  sudo.textContent = st.sudoTyped ? 'sudo ✓' : 'sudo';
  sudo.classList.toggle('ok', Boolean(st.sudoTyped));
  const button = $(`${p}-connect`);
  button.textContent = st.connected ? 'Disconnect' : 'Connect';
  button.classList.toggle('primary', !st.connected);
  button.disabled = busy || !s;
}

// The panel shown instead of the list: no server, not connected, or a server without systemd / cron.
function renderOffline(p, { ready, problem }) {
  const st = status();
  const s = serverOf();
  const busy = connecting || st.connecting;
  const offline = $(`${p}-offline`);
  const show = !s || !st.connected || (ready && !ready(st));
  offline.hidden = !show;
  $(`${p}-main`).hidden = show;
  if (!show) return;
  if (!s) {
    offline.innerHTML = `<b>No SSH servers yet</b>
      <p>Add your Linux server in the SSH menu (<b>+ Add server</b>), then pick it here.</p>
      <button class="btn primary" data-act-ssh>Open the SSH menu</button>`;
  } else if (busy) {
    offline.innerHTML = `<b>Connecting to ${escapeHtml(s.name)}...</b>`;
  } else if (!st.connected) {
    offline.innerHTML = `<b>${escapeHtml(s.name)}</b>
      <p>${s.local ? 'The machine Neximus runs on' : `${escapeHtml(target(s))}, over SSH`} &middot; not connected</p>
      <button class="btn primary" data-act-connect>Connect</button>
      ${st.error ? `<p class="form-error">${escapeHtml(st.error)}</p>` : ''}
      <p class="muted">${s.local ? `Changes that need root use sudo: the page asks for the password of ${escapeHtml(getMeta().user ?? 'your user')}.` : 'Linux servers only. Changes that need root use sudo when the SSH user is not root.'}</p>`;
  } else {
    offline.innerHTML = `<b>${escapeHtml(s.name)}</b><p>${problem(st)}</p>`;
  }
}

function wireBar(p) {
  $(`${p}-host`).addEventListener('change', (e) => selectHost(e.target.value));
  $(`${p}-connect`).addEventListener('click', () => (connected() ? disconnect() : connect()));
  $(`${p}-sudo`).addEventListener('click', () => askSudo(`Changes that need root run with sudo as ${status().user}. Type its password.`));
  $(`${p}-offline`).addEventListener('click', (e) => {
    if (e.target.closest('[data-act-connect]')) connect();
    if (e.target.closest('[data-act-ssh]')) setView('ssh');
  });
}

// shows a long text (status, logs, command output) in the shared dialog; resolves with the button pressed
function showText(title, html, buttons = []) {
  const dialog = $('files-dialog');
  dialog.classList.add('wide');
  dialog.addEventListener('close', () => dialog.classList.remove('wide'), { once: true });
  return ask({ title, html, buttons });
}

function armDelete(menu, key) {
  if (menu.deleteArmed?.key === key) {
    clearTimeout(menu.deleteArmed.timer);
    menu.deleteArmed = null;
    return true;
  }
  if (menu.deleteArmed) clearTimeout(menu.deleteArmed.timer);
  menu.deleteArmed = {
    key,
    timer: setTimeout(() => {
      menu.deleteArmed = null;
      menu.render();
    }, 3000),
  };
  menu.render();
  return false;
}

function wireDialogClose(id) {
  $(id).addEventListener('click', (e) => {
    if (e.target.closest('[data-close]')) $(id).close();
  });
}

// ========== Services ==========

const SCOPES = ['system', 'user', 'system-timers', 'user-timers'];
const SVC_FILTERS = {
  all: { label: 'All', mood: 'all', test: () => true },
  running: { label: 'Running', mood: 'running', test: (s) => s.active === 'active' },
  failed: { label: 'Failed', mood: 'failed', test: (s) => s.active === 'failed' },
  enabled: { label: 'At boot', mood: 'enabled', test: (s) => s.state === 'enabled' },
  custom: { label: 'Yours', mood: 'custom', test: (s) => s.custom },
};
const ACTIVE_COLORS = { active: '#4ade80', failed: '#f87171', activating: '#fb923c', deactivating: '#fb923c', reloading: '#fb923c', inactive: '#9ca3af' };
const activeMood = (s) => ({ active: 'idle', failed: 'crashed', activating: 'stopping', deactivating: 'stopping', reloading: 'stopping' })[s.active] ?? 'off';
// stopping or disabling these can lock you out of the server or break it
const CRITICAL = /^(ssh|sshd|dbus|dbus-broker|systemd-[a-z-]+|networking|NetworkManager|network|systemd-networkd|getty@.*|serial-getty@.*)\.service$/;
const shortName = (name) => name.replace(/\.service$/, '');

// ---------- bulk start / stop / restart / enable / disable (web/js/bulk.js; src/views/services.rs has the same) ----------

const svcRunning = (a) => a === 'active' || a === 'activating' || a === 'reloading';
/** true, or why a unit is skipped (as bulk_applies of the desktop app). */
function svcApplies(act, u) {
  if (!u) return 'gone';
  const on = svcRunning(u.active);
  const st = u.state ?? '';
  if ((act === 'start' || act === 'restart') && u.template) return 'a template: start an instance of it (name@x)';
  if (st === 'masked' && act !== 'stop') return 'masked: unmask it first';
  if (act === 'start' && on) return 'already running';
  if (act === 'stop' && !on) return 'not running';
  if (act === 'enable' && st === 'enabled') return 'already enabled';
  if (act === 'disable' && st === 'disabled') return 'already disabled';
  if ((act === 'enable' || act === 'disable') && st === 'static') return 'static: it has no [Install] section, others start it';
  if ((act === 'enable' || act === 'disable') && st !== 'enabled' && st !== 'disabled') return `${st || 'no unit file'}: cannot be ${act}d here`;
  return true;
}
/** One unit per call: a unit that needs the sudo password makes the call ask for it (request()), at most once a run. */
const svcVia = (act) => ({
  run: async (name, o) => {
    if (o.__noSudo) throw new Error('Cancelled: this needs root.');
    try {
      const r = await request('POST', `${base()}/services/bulk`, { action: act, ids: [name], scope: services.apiScope() });
      const x = r.results[0];
      if (!x?.ok) throw new Error(x?.error ?? 'failed');
      return x.detail;
    } catch (err) {
      if (/^Cancelled: this needs root/.test(err.message)) o.__noSudo = true;
      throw err;
    }
  },
});
const svcCritical = (verb) => (name) => (CRITICAL.test(name) ? `part of how the server runs or how you log in: ${verb} it can lock you out` : null);
const svcBulk = createBulk({
  one: 'unit',
  many: 'units',
  redraw: () => services.render(),
  done: () => services.refresh(),
  actions: [
    { name: 'start', label: 'Start', verb: 'Starting', applies: (n) => svcApplies('start', services.rowOf(n)), ...svcVia('start') },
    { name: 'stop', label: 'Stop', verb: 'Stopping', applies: (n) => svcApplies('stop', services.rowOf(n)), warn: svcCritical('stopping'), ...svcVia('stop') },
    { name: 'restart', label: 'Restart', verb: 'Restarting', applies: (n) => svcApplies('restart', services.rowOf(n)), detail: (n) => (svcRunning(services.rowOf(n)?.active) ? null : 'not running: it is started'), ...svcVia('restart') },
    { name: 'enable', label: 'Enable', verb: 'Enabling', subtitle: 'Started at boot from now on (systemctl enable).', applies: (n) => svcApplies('enable', services.rowOf(n)), ...svcVia('enable') },
    { name: 'disable', label: 'Disable', verb: 'Disabling', subtitle: 'Not started at boot any more (systemctl disable).', applies: (n) => svcApplies('disable', services.rowOf(n)), warn: svcCritical('disabling'), detail: (n) => (svcRunning(services.rowOf(n)?.active) ? 'keeps running until stopped' : null), ...svcVia('disable') },
  ],
});
/** The bulk part of a render: every unit of the list, the ones shown, the bar. */
function svcBulkRender(all, shown) {
  svcBulk.update(all.map((u) => ({ id: u.name, label: u.name })), shown.map((u) => u.name));
  $('svc-bulk').innerHTML = svcBulk.barHtml();
}
const svcCheck = (name) => `<td class="bulk-cell">${svcBulk.checkHtml(name)}</td>`;

const services = {
  list: [],
  scope: SCOPES.includes(recall('neximus.svcScope')) ? recall('neximus.svcScope') : 'system',
  timers: [],
  filter: recall('neximus.svcFilter') || 'all',
  query: '',
  loaded: null,
  loading: false,
  error: null,
  note: '',
  pending: new Set(),
  deleteArmed: null,
  dialog: null, // { mode, edit, file }

  // 'system' | 'user' services, or their timers ('system-timers' | 'user-timers', as the desktop app's Timers view)
  apiScope() {
    return this.scope.startsWith('user') ? 'user' : 'system';
  },
  timerMode() {
    return this.scope.endsWith('-timers');
  },

  reset() {
    this.list = [];
    this.timers = [];
    this.loaded = null;
    this.error = null;
    this.note = '';
  },

  key: () => `${hostId}|${services.scope}`,
  rowOf: (name) => (services.timerMode() ? services.timers : services.list).find((x) => x.name === name),

  async refresh() {
    if (!connected() || !status().systemd) return this.render();
    if (this.loading) return;
    this.loading = true;
    const key = this.key();
    this.render();
    try {
      if (this.timerMode()) {
        const data = await request('GET', `${base()}/timers?scope=${this.apiScope()}`);
        if (key !== this.key()) return;
        this.timers = data.timers;
        this.loaded = key;
        this.error = null;
        return;
      }
      const data = await request('GET', `${base()}/services?scope=${this.apiScope()}`);
      if (key !== this.key()) return;
      this.list = data.services;
      this.note = data.note ?? '';
      this.loaded = key;
      this.error = null;
    } catch (err) {
      if (key === this.key()) this.error = err.message;
    } finally {
      this.loading = false;
      this.render();
    }
  },

  render() {
    renderBar('svc');
    renderOffline('svc', {
      ready: (st) => st.systemd,
      problem: () => 'This server does not run systemd, so there are no services to manage here. (Cron Jobs still works.)',
    });
    if (!connected() || !status().systemd) return;
    $('svc-scope').value = this.scope;
    $('svc-user-field').hidden = this.apiScope() === 'user';
    $('svc-new').hidden = this.timerMode();
    if (this.timerMode()) return this.renderTimers();
    const count = (k) => this.list.filter(SVC_FILTERS[k].test).length;
    $('svc-filters').innerHTML = Object.entries(SVC_FILTERS)
      .map(([k, f]) => `<button class="chip ${this.filter === k ? 'active' : ''}" data-filter="${k}" data-mood="${f.mood}">${f.label} <b>${count(k)}</b></button>`)
      .join('');
    $('svc-note').hidden = !this.note;
    $('svc-note').textContent = this.note;
    const table = $('svc-table');
    // (no list: nothing to select; an empty update would also drop the selection, so only here)
    if (!this.list.length) svcBulkRender([], []);
    if (this.error && !this.list.length) {
      table.innerHTML = `<tbody><tr><td class="dempty"><p class="form-error">${escapeHtml(this.error)}</p></td></tr></tbody>`;
      return;
    }
    if (!this.list.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">${this.loading || this.loaded !== this.key() ? 'Loading...' : 'No services. Click <b>+ New service</b> to add one.'}</td></tr></tbody>`;
      return;
    }
    const terms = this.query.toLowerCase().split(/\s+/).filter(Boolean);
    const shown = this.list.filter((s) => (SVC_FILTERS[this.filter] ?? SVC_FILTERS.all).test(s) && terms.every((t) => `${s.name} ${s.description} ${s.active} ${s.sub} ${s.state}`.toLowerCase().includes(t)));
    svcBulkRender(this.list, shown);
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No services match.${this.filter === 'custom' ? ' Services you add with <b>+ New service</b> show up here.' : ''}</td></tr></tbody>`;
      return;
    }
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Service</th><th>State</th><th>At boot</th><th></th></tr></thead><tbody>' +
      shown
        .map((s) => {
          const busy = this.pending.has(s.name);
          const armed = this.deleteArmed?.key === s.name;
          const color = ACTIVE_COLORS[s.active] ?? '#9ca3af';
          const b = (act, label, extra = '') => `<button class="btn tiny ${extra}" data-act="${act}" ${busy ? 'disabled' : ''}>${label}</button>`;
          const on = s.active === 'active' || s.active === 'activating' || s.active === 'reloading';
          const lifecycle = s.template ? '' : on ? b('stop', 'Stop') + b('restart', 'Restart') : b('start', 'Start', 'primary');
          const boot =
            s.state === 'enabled' ? b('disable', 'Disable') : s.state === 'disabled' ? b('enable', 'Enable') : s.state === 'masked' ? b('unmask', 'Unmask') : '';
          const bootClass = s.state === 'enabled' ? '' : s.state === 'masked' ? 'masked' : s.state === 'static' || s.state === 'indirect' ? 'static' : 'off';
          return `
          <tr data-name="${escapeHtml(s.name)}" data-bulk-row="${escapeHtml(s.name)}" class="${busy ? 'busy' : ''} ${svcBulk.rowClass(s.name)}" style="--c:${color}">
            ${svcCheck(s.name)}
            <td class="sname">
              <div class="row"><span class="type-dot"></span><b class="ellipsis" title="${escapeHtml(s.name)}">${escapeHtml(shortName(s.name))}</b>${s.custom ? '<span class="pill custom" title="A unit file in the admin folder: yours to edit and delete">yours</span>' : ''}${s.template ? '<span class="pill vendor" title="A template: runs as name@instance">template</span>' : ''}</div>
              <span class="muted" title="${escapeHtml(s.description)}">${escapeHtml(s.description || s.name)}</span>
            </td>
            <td class="cstate"><span class="status-text" data-mood="${activeMood(s)}" style="color:${color}">${escapeHtml(s.active)}</span><div class="muted">${escapeHtml(s.sub)}</div></td>
            <td>${s.state ? `<span class="pill boot ${bootClass}">${escapeHtml(s.state)}</span>` : '<span class="muted">-</span>'}</td>
            <td class="cactions">
              <div class="btn-group">${lifecycle}${boot}</div>
              <div class="btn-group">${s.template ? '' : b('logs', 'Status &amp; logs')}${b('edit', 'Edit')}${s.custom ? `<button class="btn tiny danger ${armed ? 'confirm' : ''}" data-act="delete" ${busy ? 'disabled' : ''}>${armed ? 'Sure?' : 'Delete'}</button>` : ''}</div>
            </td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  },

  // The timers: what each runs, its next and last run (systemd's own text when it gives no time stamp).
  renderTimers() {
    const count = (k) => this.timers.filter(SVC_FILTERS[k].test).length;
    $('svc-filters').innerHTML = Object.entries(SVC_FILTERS)
      .filter(([k]) => k !== 'failed')
      .map(([k, f]) => `<button class="chip ${this.filter === k ? 'active' : ''}" data-filter="${k}" data-mood="${f.mood}">${f.label} <b>${count(k)}</b></button>`)
      .join('');
    $('svc-note').hidden = true;
    const table = $('svc-table');
    if (!this.timers.length) svcBulkRender([], []);
    if (this.error && !this.timers.length) {
      table.innerHTML = `<tbody><tr><td class="dempty"><p class="form-error">${escapeHtml(this.error)}</p></td></tr></tbody>`;
      return;
    }
    const terms = this.query.toLowerCase().split(/\s+/).filter(Boolean);
    const shown = this.timers.filter((t) => (SVC_FILTERS[this.filter] ?? SVC_FILTERS.all).test(t) && terms.every((w) => `${t.name} ${t.description} ${t.unit}`.toLowerCase().includes(w)));
    svcBulkRender(this.timers, shown);
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">${this.loading || this.loaded !== this.key() ? 'Loading...' : this.timers.length ? 'No timers match.' : 'No timers.'}</td></tr></tbody>`;
      return;
    }
    const when = (iso, raw) => {
      if (!iso) return raw && raw !== 'n/a' ? `<span class="nowrap">${escapeHtml(raw)}</span>` : '<span class="muted">-</span>';
      const n = serverTime(iso);
      return `<span class="nowrap">${n.when}</span>${Date.parse(iso) > Date.now() ? `<div class="muted">${n.rel}</div>` : ''}`;
    };
    table.innerHTML =
      '<thead><tr><th class="bulk-cell"></th><th>Timer</th><th>Next run</th><th>Last run</th><th>At boot</th><th></th></tr></thead><tbody>' +
      shown
        .map((t) => {
          const busy = this.pending.has(t.name);
          const color = ACTIVE_COLORS[t.active] ?? '#9ca3af';
          const b = (act, label, extra = '') => `<button class="btn tiny ${extra}" data-act="${act}" ${busy ? 'disabled' : ''}>${label}</button>`;
          const on = t.active === 'active';
          const boot = t.state === 'enabled' ? b('disable', 'Disable') : t.state === 'disabled' ? b('enable', 'Enable') : t.state === 'masked' ? b('unmask', 'Unmask') : '';
          return `
          <tr data-name="${escapeHtml(t.name)}" data-bulk-row="${escapeHtml(t.name)}" class="${busy ? 'busy' : ''} ${svcBulk.rowClass(t.name)}" style="--c:${color}">
            ${svcCheck(t.name)}
            <td class="sname">
              <div class="row"><span class="type-dot"></span><b class="ellipsis" title="${escapeHtml(t.name)}">${escapeHtml(t.name.replace(/\.timer$/, ''))}</b>${t.custom ? '<span class="pill custom">yours</span>' : ''}</div>
              <span class="muted" title="${escapeHtml(t.description)}">${escapeHtml(t.unit ? `runs ${t.unit}` : t.description || t.name)}</span>
            </td>
            <td>${when(t.next, t.nextRaw)}</td>
            <td>${when(t.last, t.lastRaw)}</td>
            <td>${t.state ? `<span class="pill boot ${t.state === 'enabled' ? '' : 'off'}">${escapeHtml(t.state)}</span>` : '<span class="muted">-</span>'}</td>
            <td class="cactions"><div class="btn-group">${on ? b('stop', 'Stop') : b('start', 'Start', 'primary')}${boot}${b('logs', 'Status &amp; logs')}</div></td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  },

  // The right-click menu of a row, as the desktop app's.
  menu(s, x, y) {
    const on = s.active === 'active' || s.active === 'activating' || s.active === 'reloading';
    const timer = s.name.endsWith('.timer');
    const copy = () => copyText(s.name).then((ok) => toast(ok ? `Copied ${s.name}` : 'The browser did not allow copying.', ok ? 'ok' : 'error'));
    contextMenu(x, y, [
      s.template ? null : on ? { label: 'Stop', run: () => this.action(s, 'stop') } : { label: 'Start', run: () => this.action(s, 'start') },
      s.template || !on ? null : { label: 'Restart', run: () => this.action(s, 'restart') },
      s.state === 'enabled' ? { label: 'Disable at boot', run: () => this.action(s, 'disable') } : s.state === 'disabled' ? { label: 'Enable at boot', run: () => this.action(s, 'enable') } : s.state === 'masked' ? { label: 'Unmask', run: () => this.action(s, 'unmask') } : null,
      '-',
      s.template ? null : { label: 'Status & logs', run: () => this.showStatus(s) },
      timer ? null : { label: 'Edit...', run: () => this.openDialog(s) },
      { label: 'Copy the name', run: copy },
      s.custom && !timer ? '-' : null,
      s.custom && !timer ? { label: 'Delete...', danger: true, run: () => this.remove(s, true) } : null,
    ]);
  },

  async busy(name, fn) {
    this.pending.add(name);
    this.render();
    try {
      return await fn();
    } catch (err) {
      toast(err.message, 'error');
      return null;
    } finally {
      this.pending.delete(name);
      this.render();
    }
  },

  async action(s, act) {
    if (act === 'logs') return this.showStatus(s);
    if (act === 'edit') return this.openDialog(s);
    if (act === 'delete') return this.remove(s);
    if (['stop', 'disable', 'mask'].includes(act) && CRITICAL.test(s.name)) {
      const r = await ask({
        title: `${act} ${shortName(s.name)}?`,
        html: `<p><b>${escapeHtml(s.name)}</b> is part of how the server runs or how you log in to it. ${act === 'stop' ? 'Stopping' : 'Disabling'} it can lock you out or break the server.</p>`,
        buttons: [{ label: `${act[0].toUpperCase()}${act.slice(1)} anyway`, value: 'yes', kind: 'danger' }],
      });
      if (!r) return;
    }
    const info = await this.busy(s.name, () => request('POST', `${base()}/services/${encodeURIComponent(s.name)}/action/${act}`, { scope: this.apiScope() }));
    if (!info) return;
    Object.assign(s, { active: info.active, sub: info.sub, state: info.state || s.state, description: info.description || s.description });
    const past = { start: 'started', stop: 'stopped', restart: 'restarted', reload: 'reloaded', enable: 'enabled', disable: 'disabled', mask: 'masked', unmask: 'unmasked' }[act];
    if (info.active === 'failed') toast(`${shortName(s.name)} failed. Open "Status & logs" to see why.`, 'error');
    else toast(`${shortName(s.name)} ${past}`, 'ok');
    this.render();
  },

  async showStatus(s) {
    for (;;) {
      const data = await this.busy(s.name, () => request('POST', `${base()}/services/${encodeURIComponent(s.name)}/status`, { scope: this.apiScope(), lines: 300 }));
      if (!data) return;
      const r = await showText(
        shortName(s.name),
        `<pre class="inspect">${escapeHtml(data.status || '(no status)')}</pre><h4>Last log lines</h4><pre class="inspect logs">${escapeHtml(data.logs || '(nothing logged)')}</pre>`,
        [{ label: 'Refresh', value: 'refresh', kind: 'primary' }],
      );
      if (!r) return;
    }
  },

  async remove(s, asked = false) {
    if (asked) {
      const r = await ask({ title: `Delete ${shortName(s.name)}?`, html: `<p>The unit file of <b>${escapeHtml(s.name)}</b> is removed (a copy of a package's unit goes back to the package's).</p>`, buttons: [{ label: 'Delete', value: 'yes', kind: 'danger' }] });
      if (!r) return;
    } else if (!armDelete(this, s.name)) return;
    const res = await this.busy(s.name, () => request('DELETE', `${base()}/services/${encodeURIComponent(s.name)}?scope=${this.apiScope()}`));
    if (!res) return;
    toast(res.reverted ? `Removed your copy of ${shortName(s.name)}; the package's own unit is used again.` : `${shortName(s.name)} deleted`, 'ok');
    this.refresh();
  },

  // ----- the New / Edit dialog -----

  async openDialog(s = null) {
    const form = $('svc-form');
    form.reset();
    $('svc-error').textContent = '';
    let file = null;
    if (s) {
      file = await this.busy(s.name, () => request('GET', `${base()}/services/${encodeURIComponent(s.name)}/file?scope=${this.apiScope()}`));
      if (!file) return;
    }
    this.dialog = { edit: s?.name ?? null, file, mode: null }; // null: setMode() below converts nothing
    $('svc-dialog-title').textContent = s ? `Edit ${shortName(s.name)}` : this.apiScope() === 'user' ? 'New user service' : 'New service';
    form.elements.name.value = s ? s.name : '';
    form.elements.name.readOnly = Boolean(s);
    const user = this.apiScope() === 'user';
    $('svc-user-field').hidden = user;
    form.elements.wantedBy.placeholder = user ? 'default.target' : 'multi-user.target';
    form.elements.after.placeholder = 'network.target';
    if (s) {
      form.elements.text.value = file.text;
      const parsed = parseUnit(file.text);
      if (parsed) fillUnitForm(parsed);
      this.setMode(parsed ? 'form' : 'file', parsed ? '' : 'This unit file uses settings the form does not cover, so it opens as a file.');
      form.elements.enable.checked = s.state === 'enabled';
      form.elements.start.checked = false;
      $('svc-start-label').textContent = s.active === 'active' ? 'Restart it now, so the changes take effect' : 'Start it now';
      $('svc-hint').textContent = file.custom
        ? `File: ${file.path}`
        : `This unit comes from a package (${file.path}). Saving writes a full copy to ${file.admin}, which takes over from it. Delete that copy later to go back to the package's version.`;
    } else {
      fillUnitForm({ type: 'simple', restart: 'on-failure', restartSec: '5', after: user ? '' : 'network.target', wantedBy: user ? 'default.target' : 'multi-user.target', environment: [] });
      this.setMode('form');
      form.elements.enable.checked = true;
      form.elements.start.checked = true;
      $('svc-start-label').textContent = 'Start it now';
      $('svc-hint').textContent = user ? `Saved in ~/.config/systemd/user of ${status().user}.` : 'Saved in /etc/systemd/system.';
    }
    $('svc-dialog').showModal();
    (s ? (this.dialog.mode === 'form' ? form.elements.execStart : form.elements.text) : form.elements.name).focus();
  },

  setMode(mode, note = '') {
    const form = $('svc-form');
    if (mode === 'file' && this.dialog.mode === 'form') form.elements.text.value = unitFromForm(form, this.apiScope(), form.elements.name.value);
    if (mode === 'form' && this.dialog.mode === 'file') {
      const parsed = parseUnit(form.elements.text.value);
      if (!parsed) {
        $('svc-error').textContent = 'The file uses settings the form does not cover. Keep editing it as a file.';
        return;
      }
      fillUnitForm(parsed);
    }
    this.dialog.mode = mode;
    $('svc-error').textContent = note;
    $('svc-fields').hidden = mode !== 'form';
    $('svc-file').hidden = mode !== 'file';
    $('svc-file-label').textContent = this.dialog.file ? `Unit file (${this.dialog.file.custom ? this.dialog.file.path : this.dialog.file.admin})` : 'Unit file';
    for (const chip of $('svc-modes').querySelectorAll('[data-mode]')) chip.classList.toggle('active', chip.dataset.mode === mode);
  },

  async save() {
    const form = $('svc-form');
    const name = form.elements.name.value.trim();
    if (this.dialog.mode === 'form' && !form.elements.execStart.value.trim()) {
      $('svc-error').textContent = 'Type the command the service runs.';
      form.elements.execStart.focus();
      return;
    }
    const text = this.dialog.mode === 'form' ? unitFromForm(form, this.apiScope(), name) : form.elements.text.value;
    $('svc-save').disabled = true;
    $('svc-error').textContent = '';
    try {
      const info = await request('PUT', `${base()}/services/${encodeURIComponent(name)}`, {
        scope: this.apiScope(),
        text,
        create: !this.dialog.edit,
        enable: form.elements.enable.checked,
        start: form.elements.start.checked,
      });
      $('svc-dialog').close();
      if (info.warning) toast(info.warning, 'error');
      else if (info.active === 'failed') toast(`${shortName(info.name)} was saved but failed to start. Open "Status & logs" to see why.`, 'error');
      else toast(`${shortName(info.name)} saved${form.elements.start.checked ? ` (${info.active})` : ''}`, 'ok');
      // disabling at boot is the one switch the save itself doesn't do
      if (this.dialog.edit && !form.elements.enable.checked && info.state === 'enabled') {
        await request('POST', `${base()}/services/${encodeURIComponent(info.name)}/action/disable`, { scope: this.apiScope() }).catch((err) => toast(err.message, 'error'));
      }
      this.refresh();
    } catch (err) {
      $('svc-error').textContent = err.message;
    } finally {
      $('svc-save').disabled = false;
    }
  },
};

// ----- unit files <-> the form -----

const UNIT_KEYS = { Unit: ['Description', 'After'], Service: ['Type', 'User', 'WorkingDirectory', 'Environment', 'ExecStart', 'Restart', 'RestartSec'], Install: ['WantedBy'] };

// The form's values, or null when the file has anything the form would lose (comments, other settings, ...).
function parseUnit(text) {
  const out = { environment: [] };
  const seen = new Set();
  let section = null;
  for (const raw of String(text).replace(/\r\n/g, '\n').split('\n')) {
    const line = raw.trim();
    if (!line) continue;
    if (line.startsWith('#') || line.startsWith(';') || line.endsWith('\\')) return null;
    const head = /^\[(\w+)\]$/.exec(line);
    if (head) {
      if (!UNIT_KEYS[head[1]]) return null;
      section = head[1];
      continue;
    }
    const m = /^([A-Za-z]+)\s*=\s*(.*)$/.exec(line);
    if (!m || !section || !UNIT_KEYS[section].includes(m[1])) return null;
    const [, key, value] = m;
    if (key === 'Environment') {
      for (const t of value.matchAll(/"((?:[^"\\]|\\.)*)"|(\S+)/g)) out.environment.push(t[1] !== undefined ? t[1].replace(/\\(.)/g, '$1') : t[2]);
      continue;
    }
    if (seen.has(key)) return null;
    seen.add(key);
    out[key[0].toLowerCase() + key.slice(1)] = value;
  }
  return out;
}

function fillUnitForm(v) {
  const f = $('svc-form').elements;
  f.description.value = v.description ?? '';
  f.execStart.value = v.execStart ?? '';
  f.workingDirectory.value = v.workingDirectory ?? '';
  f.user.value = v.user ?? '';
  f.environment.value = (v.environment ?? []).join('\n');
  f.type.value = ['simple', 'exec', 'forking', 'oneshot', 'notify'].includes(v.type) ? v.type : 'simple';
  f.restart.value = ['no', 'on-failure', 'always', 'on-abnormal'].includes(v.restart) ? v.restart : 'no';
  f.restartSec.value = v.restartSec ?? '';
  f.after.value = v.after ?? '';
  f.wantedBy.value = v.wantedBy ?? '';
}

function unitFromForm(form, scope, name) {
  const f = form.elements;
  const v = (el) => el.value.trim();
  const env = f.environment.value
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l && l.includes('='))
    .map((l) => (/[\s"\\]/.test(l) ? `Environment="${l.replace(/[\\"]/g, '\\$&')}"` : `Environment=${l}`));
  const lines = [
    '[Unit]',
    `Description=${v(f.description) || name.replace(/\.service$/, '')}`,
    v(f.after) ? `After=${v(f.after)}` : null,
    '',
    '[Service]',
    `Type=${f.type.value}`,
    scope !== 'user' && v(f.user) ? `User=${v(f.user)}` : null,
    v(f.workingDirectory) ? `WorkingDirectory=${v(f.workingDirectory)}` : null,
    ...env,
    `ExecStart=${v(f.execStart)}`,
    `Restart=${f.restart.value}`,
    f.restart.value !== 'no' && v(f.restartSec) ? `RestartSec=${v(f.restartSec)}` : null,
    '',
    '[Install]',
    `WantedBy=${v(f.wantedBy) || (scope === 'user' ? 'default.target' : 'multi-user.target')}`,
  ];
  return `${lines.filter((l) => l !== null).join('\n')}\n`;
}

$('svc-table').addEventListener('click', (e) => {
  const button = e.target.closest('[data-act]');
  const row = e.target.closest('tr[data-name]');
  const s = row && services.rowOf(row.dataset.name);
  if (button && s) services.action(s, button.dataset.act);
});
$('svc-table').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('tr[data-name]');
  const s = row && services.rowOf(row.dataset.name);
  if (!s) return;
  e.preventDefault();
  services.menu(s, e.clientX, e.clientY);
});
svcBulk.attach($('svc-tablewrap'), $('svc-bulk'));
$('svc-table').addEventListener('dblclick', (e) => {
  const row = e.target.closest('tr[data-name]');
  const s = row && !e.target.closest('button, .bulk-check') && !svcBulk.selected().length && services.rowOf(row.dataset.name);
  if (s && !s.template) services.showStatus(s);
});
$('svc-filters').addEventListener('click', (e) => {
  const chip = e.target.closest('[data-filter]');
  if (!chip) return;
  services.filter = services.filter === chip.dataset.filter && chip.dataset.filter !== 'all' ? 'all' : chip.dataset.filter;
  remember('neximus.svcFilter', services.filter);
  services.render();
});
$('svc-search').addEventListener('input', (e) => {
  services.query = e.target.value;
  services.render();
});
$('svc-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.target.value = '';
    services.query = '';
    services.render();
    e.target.blur();
  }
});
$('svc-scope').addEventListener('change', (e) => {
  services.scope = SCOPES.includes(e.target.value) ? e.target.value : 'system';
  remember('neximus.svcScope', services.scope);
  services.reset();
  services.refresh();
});
// the timers (the desktop app's Timers view) are two more scopes of the same picker
$('svc-scope').add(new Option('System timers', 'system-timers'));
$('svc-scope').add(new Option('User timers (--user)', 'user-timers'));
$('svc-refresh').addEventListener('click', () => services.refresh());
$('svc-new').addEventListener('click', () => services.openDialog());
$('svc-modes').addEventListener('click', (e) => {
  const chip = e.target.closest('[data-mode]');
  if (chip && chip.dataset.mode !== services.dialog?.mode) services.setMode(chip.dataset.mode);
});
$('svc-form').addEventListener('submit', (e) => {
  e.preventDefault();
  services.save();
});
wireDialogClose('svc-dialog');
wireBar('svc');

// ========== Cron Jobs ==========

const WEEKDAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const DAY_NAMES = { sun: 0, mon: 1, tue: 2, wed: 3, thu: 4, fri: 5, sat: 6 };
const MACROS = {
  '@reboot': 'At every boot',
  '@yearly': 'Every year on 1 Jan at 00:00',
  '@annually': 'Every year on 1 Jan at 00:00',
  '@monthly': 'On the 1st of every month at 00:00',
  '@weekly': 'Every Sunday at 00:00',
  '@daily': 'Every day at 00:00',
  '@midnight': 'Every day at 00:00',
  '@hourly': 'Every hour at :00',
};
const PRESETS = [
  ['Every minute', '* * * * *'],
  ['Every 5 min', '*/5 * * * *'],
  ['Every 15 min', '*/15 * * * *'],
  ['Hourly', '0 * * * *'],
  ['Daily 02:00', '0 2 * * *'],
  ['Weekdays 08:00', '0 8 * * 1-5'],
  ['Sundays 03:00', '0 3 * * 0'],
  ['Monthly', '0 4 1 * *'],
  ['At boot', '@reboot'],
];

function weekdaysText(field) {
  const day = (v) => (v in DAY_NAMES ? DAY_NAMES[v] : /^\d$/.test(v) ? Number(v) : null);
  const range = /^(\w+)-(\w+)$/.exec(field);
  if (range) {
    const [a, b] = [day(range[1]), day(range[2])];
    if (a === 1 && b === 5) return 'Monday to Friday';
    return a !== null && b !== null ? `${WEEKDAYS[a]} to ${WEEKDAYS[b]}` : null;
  }
  const list = field.split(',').map(day);
  if (list.some((d) => d === null)) return null;
  if (list.length === 2 && list.includes(6) && (list.includes(0) || list.includes(7))) return 'Saturday and Sunday';
  return `Every ${list.map((d) => WEEKDAYS[d]).join(', ')}`;
}

// A plain description of a schedule, or '' when it is not a common shape.
function describeCron(expr) {
  const s = String(expr ?? '').trim().toLowerCase().replace(/\s+/g, ' ');
  if (MACROS[s]) return MACROS[s];
  const p = s.split(' ');
  if (p.length !== 5) return '';
  const [mi, h, dom, mon, dow] = p;
  const num = (v) => /^\d+$/.test(v);
  const every = (v) => /^\*\/\d+$/.exec(v) && Number(v.slice(2));
  const two = (v) => v.padStart(2, '0');
  const restAny = dom === '*' && mon === '*' && dow === '*';
  if (p.every((x) => x === '*')) return 'Every minute';
  if (every(mi) && h === '*' && restAny) return `Every ${every(mi)} minutes`;
  if (num(mi) && h === '*' && restAny) return `Every hour at :${two(mi)}`;
  if (num(mi) && every(h) && restAny) return `Every ${every(h)} hours at :${two(mi)}`;
  if (num(mi) && num(h)) {
    const time = `${two(h)}:${two(mi)}`;
    if (mon === '*' && dom === '*' && dow === '*') return `Every day at ${time}`;
    if (mon === '*' && dom === '*') {
      const days = weekdaysText(dow);
      return days ? `${days} at ${time}` : '';
    }
    if (mon === '*' && num(dom) && dow === '*') return `On day ${dom} of every month at ${time}`;
    if (num(mon) && num(dom) && dow === '*' && Number(mon) >= 1 && Number(mon) <= 12) return `Every year on ${dom} ${MONTHS[mon - 1]} at ${time}`;
  }
  return '';
}

// A time from the server, shown on the server's clock (its UTC offset), plus how far away it is.
function serverTime(iso) {
  const st = status();
  const t = Date.parse(iso);
  const d = new Date(t + (st.tzOffset ?? 0) * 60000);
  const two = (n) => String(n).padStart(2, '0');
  const when = `${WEEKDAYS[d.getUTCDay()].slice(0, 3)} ${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]} ${two(d.getUTCHours())}:${two(d.getUTCMinutes())}`;
  const mins = Math.round((t - Date.now()) / 60000);
  const rel = mins < 1 ? 'in < 1 min' : mins < 60 ? `in ${mins} min` : mins < 48 * 60 ? `in ${Math.round(mins / 60)} h` : `in ${Math.round(mins / 1440)} days`;
  return { when, rel };
}

function tzLabel(st) {
  const off = st.tzOffset ?? 0;
  const two = (n) => String(n).padStart(2, '0');
  return `${st.tzName ? `${st.tzName}, ` : ''}UTC${off < 0 ? '-' : '+'}${two(Math.floor(Math.abs(off) / 60))}:${two(Math.abs(off) % 60)}`;
}

const jobKey = (j) => `${j.file}#${j.line}`;

// ---------- Cron bulk: Enable / Disable / Delete for the selected jobs, each file written once (one bulk call) ----------

const cronLabel = (j) => (j.name || j.command).slice(0, 70);
function cronBulkNotes() {
  const out = ['The file is written once, at the end (one write per file).'];
  const source = cron.sourceNow();
  if (source === 'system' || (source.startsWith('user:') && source.slice(5) !== status().user)) out.push('This needs root: sudo is asked for once if needed.');
  return out;
}
function cronBulkRun(action) {
  // every id in one call: the server writes each file once for all of them
  return (ids) => {
    const jobs = Object.fromEntries(ids.map((k) => [k, cron.find(k)]).filter((x) => x[1]).map(([k, j]) => [k, cron.jobRef(j)]));
    return request('POST', `${base()}/cron/bulk`, { action, ids, jobs, source: cron.sourceNow() }).then((r) => r.results);
  };
}
const cronToggle = (name, label, verb, on) => ({
  name,
  label,
  verb,
  applies: (k) => {
    const j = cron.find(k);
    if (!j) return 'gone';
    return j.enabled === on ? (on ? 'already enabled' : 'already disabled') : true;
  },
  detail: (k) => cron.find(k)?.schedule ?? null,
  notes: cronBulkNotes,
  chunk: 500,
  runMany: cronBulkRun(name),
});
const cronBulk = createBulk({
  one: 'job',
  many: 'jobs',
  redraw: () => cron.render(),
  done: () => cron.refresh(),
  actions: [
    cronToggle('enable', 'Enable', 'Enabling', true),
    cronToggle('disable', 'Disable', 'Disabling', false),
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      subtitle: 'The jobs (and their name comments) are removed from the file. This cannot be undone.',
      applies: (k) => (cron.find(k) ? true : 'gone'),
      detail: (k) => cron.find(k)?.schedule ?? null,
      warn: (k) => (cron.find(k)?.schedule.toLowerCase() === '@reboot' ? 'runs at every boot' : null),
      notes: cronBulkNotes,
      chunk: 500,
      runMany: cronBulkRun('delete'),
    },
  ],
});
let cronBulkBar = null;
function cronBulkAttach() {
  if (cronBulkBar) return cronBulkBar;
  cronBulkBar = document.createElement('div');
  cronBulkBar.className = 'bulk-bar';
  cronBulkBar.id = 'cron-bulk';
  $('cron-table').closest('.dtable-wrap').before(cronBulkBar);
  cronBulk.attach($('cron-table'), cronBulkBar);
  return cronBulkBar;
}

const cron = {
  data: null, // { source, users, jobs, env, files, unreadable, newFile }
  source: null,
  query: '',
  loaded: null,
  loading: false,
  error: null,
  pending: new Set(),
  deleteArmed: null,
  dialog: null, // { job }
  previewTimer: null,

  reset() {
    this.data = null;
    this.loaded = null;
    this.error = null;
  },

  sourceNow() {
    const st = status();
    const saved = recall(`neximus.cronSource.${hostId}`);
    return this.source ?? saved ?? `user:${st.user}`;
  },

  key: () => `${hostId}|${cron.sourceNow()}`,
  isSystem: () => cron.sourceNow() === 'system',

  async refresh() {
    if (!connected() || !status().crontab) return this.render();
    if (this.loading) return;
    this.loading = true;
    const key = this.key();
    this.render();
    try {
      const data = await request('GET', `${base()}/cron?source=${encodeURIComponent(this.sourceNow())}`);
      if (key !== this.key()) return;
      this.data = data;
      this.loaded = key;
      this.error = null;
    } catch (err) {
      if (key === this.key()) {
        this.error = err.message;
        this.data = null;
      }
    } finally {
      this.loading = false;
      this.render();
    }
  },

  setSource(source) {
    this.source = source;
    remember(`neximus.cronSource.${hostId}`, source);
    this.reset();
    this.refresh();
  },

  render() {
    renderBar('cron');
    renderOffline('cron', {
      ready: (st) => st.crontab,
      problem: () => 'This server has no <code>crontab</code> command. Install cron first (e.g. <code>sudo apt install cron</code>, or <code>sudo dnf install cronie</code>).',
    });
    if (!connected() || !status().crontab) return;
    const st = status();
    const source = this.sourceNow();
    const users = this.data?.users ?? [...new Set([st.user, 'root'])];
    const userOptions = users.map((u) => `<option value="user:${escapeHtml(u)}" ${source === `user:${u}` ? 'selected' : ''}>Crontab of ${escapeHtml(u)}${u === st.user ? ' (you)' : ''}</option>`);
    if (source.startsWith('user:') && !users.includes(source.slice(5))) userOptions.push(`<option value="${escapeHtml(source)}" selected>Crontab of ${escapeHtml(source.slice(5))}</option>`);
    $('cron-source').innerHTML = `${userOptions.join('')}<option value="system" ${source === 'system' ? 'selected' : ''}>System (/etc/crontab, /etc/cron.d)</option>`;
    const notes = [`Times are the server's clock (${tzLabel(st)}).`];
    if (this.data?.env?.length) notes.push(`Settings: ${this.data.env.join(' · ')}`);
    if (this.data?.unreadable?.length) notes.push(`Could not read: ${this.data.unreadable.join(', ')}`);
    $('cron-note').hidden = false;
    $('cron-note').textContent = notes.join('  ');
    const table = $('cron-table');
    if (this.error && !this.data) {
      table.innerHTML = `<tbody><tr><td class="dempty"><p class="form-error">${escapeHtml(this.error)}</p></td></tr></tbody>`;
      return;
    }
    const jobs = this.data?.jobs ?? [];
    const terms = this.query.toLowerCase().split(/\s+/).filter(Boolean);
    const shown = jobs.filter((j) => terms.every((t) => `${j.name} ${j.command} ${j.schedule} ${j.user ?? ''} ${j.file}`.toLowerCase().includes(t)));
    cronBulk.update(
      jobs.map((j) => ({ id: jobKey(j), label: cronLabel(j) })),
      shown.map(jobKey),
    );
    cronBulkAttach().innerHTML = cronBulk.barHtml();
    if (!jobs.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">${this.loading || this.loaded !== this.key() ? 'Loading...' : 'No cron jobs here yet. Click <b>+ New job</b> to add one.'}</td></tr></tbody>`;
      return;
    }
    if (!shown.length) {
      table.innerHTML = `<tbody><tr><td class="dempty">No jobs match.</td></tr></tbody>`;
      return;
    }
    const system = this.isSystem();
    table.innerHTML =
      `<thead><tr><th class="bulk-cell"></th><th>Job</th><th>Schedule</th><th>Next run</th>${system ? '<th>User</th>' : ''}<th></th></tr></thead><tbody>` +
      shown
        .map((j) => {
          const key = jobKey(j);
          const busy = this.pending.has(key);
          const armed = this.deleteArmed?.key === key;
          const b = (act, label, extra = '', title = '') => `<button class="btn tiny ${extra}" data-act="${act}" ${title ? `title="${title}"` : ''} ${busy ? 'disabled' : ''}>${label}</button>`;
          const describe = describeCron(j.schedule);
          let next = '<span class="muted">-</span>';
          if (!j.enabled) next = '<span class="muted">off</span>';
          else if (j.schedule.toLowerCase() === '@reboot') next = '<span class="muted">at the next boot</span>';
          else if (j.next?.length) {
            const n = serverTime(j.next[0]);
            next = `<span class="nowrap">${n.when}</span><div class="muted">${n.rel}</div>`;
          }
          return `
          <tr data-key="${escapeHtml(key)}" data-bulk-row="${escapeHtml(key)}" class="${busy ? 'busy' : ''} ${j.enabled ? '' : 'off'} ${cronBulk.rowClass(key)}" style="--c:${j.enabled ? '#4ade80' : '#64748b'}">
            <td class="bulk-cell">${cronBulk.checkHtml(key)}</td>
            <td class="ccmd">
              ${j.name ? `<b>${escapeHtml(j.name)}</b>` : ''}
              <code>${escapeHtml(j.command)}</code>
              ${system ? `<span class="cron-file">${escapeHtml(j.file)}</span>` : ''}
            </td>
            <td class="cron-sched"><code>${escapeHtml(j.schedule)}</code><div class="muted">${escapeHtml(describe)}</div></td>
            <td>${next}</td>
            ${system ? `<td><code>${escapeHtml(j.user ?? '')}</code></td>` : ''}
            <td class="cactions">
              <div class="btn-group">${j.enabled ? b('disable', 'Disable', '', 'Comment it out: it stays in the file but no longer runs') : b('enable', 'Enable', 'primary')}${b('run', 'Run now', 'term', 'Run the command once now, as its user')}</div>
              <div class="btn-group">${b('edit', 'Edit')}<button class="btn tiny danger ${armed ? 'confirm' : ''}" data-act="delete" ${busy ? 'disabled' : ''}>${armed ? 'Sure?' : 'Delete'}</button>${b('more', '&#8943;', '', 'More: duplicate, copy')}</div>
            </td>
          </tr>`;
        })
        .join('') +
      '</tbody>';
  },

  find: (key) => cron.data?.jobs.find((j) => jobKey(j) === key),
  jobRef: (j) => ({ file: j.file, line: j.line, raw: j.raw, nameLine: j.nameLine, user: j.user, command: j.command }),

  async busy(key, fn) {
    this.pending.add(key);
    this.render();
    try {
      return await fn();
    } catch (err) {
      toast(err.message, 'error');
      return undefined;
    } finally {
      this.pending.delete(key);
      this.render();
    }
  },

  // The row's menu (the ... button or a right click), as the desktop app's: duplicate and copy besides the buttons.
  menu(j, x, y) {
    contextMenu(x, y, [
      { label: 'Edit...', run: () => this.openDialog(j) },
      { label: 'Run now...', run: () => this.run(j) },
      { label: 'Duplicate...', run: () => this.openDialog(null, j) },
      '-',
      { label: 'Copy the command', run: () => copyText(j.command).then((ok) => toast(ok ? 'Command copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error')) },
      { label: 'Copy the cron line', run: () => copyText(j.raw.replace(/^\s*#\s*/, '')).then((ok) => toast(ok ? 'Cron line copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error')) },
      '-',
      { label: 'Delete...', danger: true, run: () => this.confirmDelete(j) },
    ]);
  },

  async confirmDelete(j) {
    const what = j.name || j.command;
    const r = await ask({
      title: 'Delete this cron job?',
      html: `<p><b>${escapeHtml(what)}</b></p><pre class="inspect">${escapeHtml(`${j.schedule}  ${j.command}`)}</pre><p class="muted">It is removed from ${j.file.startsWith('crontab:') ? 'the crontab' : escapeHtml(j.file)}.</p>`,
      buttons: [{ label: 'Delete', value: 'yes', kind: 'danger' }],
    });
    if (!r) return;
    const ok = await this.busy(jobKey(j), () => request('POST', `${base()}/cron/delete`, { source: this.sourceNow(), job: this.jobRef(j) }).then(() => true));
    if (ok) toast('Job deleted', 'ok');
    this.refresh();
  },

  async action(j, act, e) {
    const key = jobKey(j);
    const source = this.sourceNow();
    if (act === 'more') {
      const r = e?.target.closest('button')?.getBoundingClientRect();
      return this.menu(j, r ? r.left : 0, r ? r.bottom : 0);
    }
    if (act === 'edit') return this.openDialog(j);
    if (act === 'run') return this.run(j);
    if (act === 'enable' || act === 'disable') {
      const ok = await this.busy(key, () => request('POST', `${base()}/cron/toggle`, { source, job: this.jobRef(j), enabled: act === 'enable' }).then(() => true));
      if (ok) toast(act === 'enable' ? 'Job enabled' : 'Job disabled', 'ok');
      return this.refresh();
    }
    if (act === 'delete') {
      if (!armDelete(this, key)) return;
      const ok = await this.busy(key, () => request('POST', `${base()}/cron/delete`, { source, job: this.jobRef(j) }).then(() => true));
      if (ok) toast('Job deleted', 'ok');
      return this.refresh();
    }
  },

  async run(j) {
    const user = this.isSystem() ? j.user : this.sourceNow().slice(5);
    const r = await ask({
      title: 'Run this job now?',
      html: `<p>Runs once now as <b>${escapeHtml(user)}</b>, from its home folder:</p><pre class="inspect">${escapeHtml(j.command)}</pre><p class="muted">cron's own environment (its short PATH, MAILTO, ...) is not copied, so the result can differ from a scheduled run. Stops after 5 minutes.</p>`,
      buttons: [{ label: 'Run now', value: 'run', kind: 'primary' }],
    });
    if (!r) return;
    const res = await this.busy(jobKey(j), () => request('POST', `${base()}/cron/run`, { source: this.sourceNow(), job: this.jobRef(j) }));
    if (!res) return;
    showText(
      `${res.code === 0 ? 'Done' : `Failed (exit code ${res.code})`} in ${(res.ms / 1000).toFixed(1)} s`,
      `<pre class="inspect logs">${escapeHtml(res.output || '(no output)')}</pre>`,
    );
  },

  async showLog() {
    if (!connected()) return;
    for (;;) {
      $('cron-log').disabled = true;
      let data;
      try {
        data = await request('GET', `${base()}/cron/log?lines=300`);
      } catch (err) {
        toast(err.message, 'error');
        return;
      } finally {
        $('cron-log').disabled = false;
      }
      const r = await showText('Cron log', `<pre class="inspect logs">${escapeHtml(data.logs)}</pre>`, [{ label: 'Refresh', value: 'refresh', kind: 'primary' }]);
      if (!r) return;
    }
  },

  // ----- the New / Edit dialog -----

  // j: the job to edit; seed: a job to copy into a new one (Duplicate)
  openDialog(j = null, seed = null) {
    const form = $('cron-form');
    form.reset();
    this.dialog = { job: j };
    this.ensureBuilder();
    $('cron-error').textContent = '';
    $('cron-dialog-title').textContent = j ? 'Edit cron job' : seed ? 'Duplicate cron job' : 'New cron job';
    const system = this.isSystem();
    $('cron-user-field').hidden = !system;
    const users = this.data?.users ?? [status().user, 'root'];
    form.elements.user.innerHTML = [...new Set([...(j?.user ? [j.user] : []), ...users])].map((u) => `<option value="${escapeHtml(u)}">${escapeHtml(u)}</option>`).join('');
    const from = j ?? seed;
    if (seed?.user && ![...form.elements.user.options].some((o) => o.value === seed.user)) form.elements.user.add(new Option(seed.user, seed.user));
    form.elements.user.value = from?.user ?? 'root';
    form.elements.name.value = j ? j.name : seed ? (seed.name ? `${seed.name} (copy)` : '') : '';
    form.elements.schedule.value = from?.schedule ?? '0 2 * * *';
    form.elements.command.value = from?.command ?? '';
    form.elements.enabled.checked = from ? from.enabled : true;
    $('cron-presets').innerHTML = PRESETS.map(([label, expr]) => `<button type="button" class="chip" data-expr="${escapeHtml(expr)}">${escapeHtml(label)}</button>`).join('');
    const source = this.sourceNow();
    $('cron-target').textContent = system ? `Saved in ${j ? j.file : (this.data?.newFile ?? '/etc/cron.d/neximus')}.` : `Saved in the crontab of ${source.slice(5)}.`;
    this.preview();
    $('cron-dialog').showModal();
    (j ? form.elements.command : form.elements.name).focus();
  },

  // The schedule builder of the desktop app: the five fields of the schedule, kept in step with it both ways.
  ensureBuilder() {
    if ($('cron-builder')) return;
    const box = document.createElement('div');
    box.id = 'cron-builder';
    box.className = 'cron-builder';
    box.innerHTML = [
      ['Minute', '0-59'],
      ['Hour', '0-23'],
      ['Day', '1-31'],
      ['Month', '1-12'],
      ['Weekday', '0-7, mon'],
    ]
      .map(([label, hint], i) => `<label class="field"><span>${label}</span><input data-f="${i}" placeholder="${hint}" spellcheck="false" autocomplete="off" /></label>`)
      .join('');
    $('cron-form').elements.schedule.closest('.field').after(box);
    box.addEventListener('input', () => {
      const parts = [...box.querySelectorAll('[data-f]')].map((el) => el.value.replace(/\s+/g, '') || '*');
      $('cron-form').elements.schedule.value = parts.join(' ');
      this.preview({ fromBuilder: true });
    });
  },

  fieldsFromSchedule() {
    const parts = $('cron-form').elements.schedule.value.trim().split(/\s+/);
    // a @macro has no fields
    for (const el of $('cron-builder')?.querySelectorAll('[data-f]') ?? []) el.value = parts.length === 5 ? parts[Number(el.dataset.f)] : '';
  },

  preview({ fromBuilder = false } = {}) {
    clearTimeout(this.previewTimer);
    if (!fromBuilder) this.fieldsFromSchedule();
    const expr = $('cron-form').elements.schedule.value.trim();
    const el = $('cron-preview');
    for (const chip of $('cron-presets').querySelectorAll('[data-expr]')) chip.classList.toggle('active', chip.dataset.expr === expr.replace(/\s+/g, ' '));
    const describe = describeCron(expr);
    el.classList.remove('bad');
    el.innerHTML = describe ? `<b>${escapeHtml(describe)}</b>` : '';
    if (!expr) return;
    this.previewTimer = setTimeout(async () => {
      try {
        const data = await api('GET', `${base()}/cron/next?expr=${encodeURIComponent(expr)}`);
        if ($('cron-form').elements.schedule.value.trim() !== expr) return;
        const next = data.reboot ? 'runs when the server boots' : data.next.length ? `next: ${data.next.map((t) => serverTime(t).when).join(', ')}` : 'never runs';
        el.innerHTML = `${describe ? `<b>${escapeHtml(describe)}</b> &middot; ` : ''}<span>${escapeHtml(next)}</span>`;
      } catch (err) {
        if ($('cron-form').elements.schedule.value.trim() !== expr) return;
        el.classList.add('bad');
        el.innerHTML = `<code>${escapeHtml(err.message)}</code>`;
      }
    }, 250);
  },

  async save() {
    const form = $('cron-form');
    const input = {
      name: form.elements.name.value,
      schedule: form.elements.schedule.value,
      command: form.elements.command.value,
      user: this.isSystem() ? form.elements.user.value : undefined,
      enabled: form.elements.enabled.checked,
    };
    const j = this.dialog?.job;
    $('cron-save').disabled = true;
    $('cron-error').textContent = '';
    try {
      if (j) await request('POST', `${base()}/cron/update`, { source: this.sourceNow(), job: this.jobRef(j), input });
      else await request('POST', `${base()}/cron/add`, { source: this.sourceNow(), input });
      $('cron-dialog').close();
      toast(j ? 'Job saved' : 'Job added', 'ok');
      this.refresh();
    } catch (err) {
      $('cron-error').textContent = err.message;
    } finally {
      $('cron-save').disabled = false;
    }
  },
};

$('cron-table').addEventListener('click', (e) => {
  const button = e.target.closest('[data-act]');
  const row = e.target.closest('tr[data-key]');
  const j = row && cron.find(row.dataset.key);
  if (button && j) cron.action(j, button.dataset.act, e);
});
$('cron-table').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('tr[data-key]');
  const j = row && cron.find(row.dataset.key);
  if (!j) return;
  e.preventDefault();
  cron.menu(j, e.clientX, e.clientY);
});
$('cron-table').addEventListener('dblclick', (e) => {
  const row = e.target.closest('tr[data-key]');
  const j = row && !e.target.closest('button, .bulk-check') && cron.find(row.dataset.key);
  // while jobs are selected a click toggles a row: no dialog then
  if (j && !cronBulk.selected().length) cron.openDialog(j);
});
$('cron-source').addEventListener('change', (e) => cron.setSource(e.target.value));
$('cron-search').addEventListener('input', (e) => {
  cron.query = e.target.value;
  cron.render();
});
$('cron-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.target.value = '';
    cron.query = '';
    cron.render();
    e.target.blur();
  }
});
$('cron-refresh').addEventListener('click', () => cron.refresh());
$('cron-log').addEventListener('click', () => cron.showLog());
$('cron-new').addEventListener('click', () => cron.openDialog());
$('cron-presets').addEventListener('click', (e) => {
  const chip = e.target.closest('[data-expr]');
  if (!chip) return;
  $('cron-form').elements.schedule.value = chip.dataset.expr;
  cron.preview();
});
$('cron-form').elements.schedule.addEventListener('input', () => cron.preview());
$('cron-form').addEventListener('submit', (e) => {
  e.preventDefault();
  cron.save();
});
wireDialogClose('cron-dialog');
wireBar('cron');

// ---------- the two menus ----------

const MENUS = { services, cron };
const menuOf = (key) => MENUS[key] ?? null;

function renderAll() {
  for (const menu of Object.values(MENUS)) menu.render();
}

function resetAll() {
  for (const menu of Object.values(MENUS)) menu.reset();
}

function menuApi(key) {
  const menu = MENUS[key];
  return {
    show() {
      visibleMenu = key;
      // (the saved servers come with the first live update: until then the remembered one is kept)
      if (!hostId || (serversKnown && !sshServers().some((s) => s.id === hostId))) {
        const first = sshServers()[0];
        if (first) selectHost(first.id);
      }
      if (connected() && menu.loaded !== menu.key()) menu.refresh();
      else menu.render();
    },
    hide() {
      if (visibleMenu === key) visibleMenu = null;
    },
    focusSearch() {
      const input = $(menu.searchInput ?? (key === 'services' ? 'svc-search' : 'cron-search'));
      input.focus();
      input.select();
    },
  };
}

// Another menu on the same server and connection (the Firewall menu). menu: { render, reset, refresh, key(), loaded,
// searchInput }. Returns its show / hide / focusSearch, like servicesMenu.
export function registerLinuxMenu(key, menu) {
  MENUS[key] = menu;
  return menuApi(key);
}

export const linuxShared = { request, askSudo, renderBar, renderOffline, wireBar, showText, armDelete, wireDialogClose, connected, status, base, serverOf, recall, remember };

export const servicesMenu = menuApi('services');
export const cronMenu = menuApi('cron');

export function initLinux(options) {
  setView = options.setView;
  getMeta = options.meta ?? getMeta;
  renderAll();
}

export function setLinuxServers(list) {
  servers = list;
  serversKnown = true;
  if (hostId && !sshServers().some((s) => s.id === hostId)) {
    hostId = null;
    resetAll();
  }
  if (!hostId && sshServers().length) selectHost(sshServers()[0].id);
  renderAll();
}

export function setLinuxState(next) {
  const was = connected();
  state = next;
  if (was && !connected()) {
    resetAll();
  } else if (!was && connected() && visibleMenu) {
    menuOf(visibleMenu).refresh();
  }
  renderAll();
}
