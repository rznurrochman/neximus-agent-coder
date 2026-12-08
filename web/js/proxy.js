import { linuxShared, registerLinuxMenu } from './linux.js';
import { escapeHtml, toast } from './ui.js';
import { upgradeTextarea } from './editor/code-editor.js';
import { contextMenu, copyText } from './sql-api.js';
import { createBulk } from './bulk.js';

// The Proxy menu (like Nginx Proxy Manager) on the server picked in the Services / Cron Jobs / Firewall menus (same
// connection). It follows what the server already runs: detection finds Nginx, OpenResty, Caddy, Nginx Proxy Manager
// and cloudflared (on the server or in containers), and the menu works on the chosen one. Server blocks / site blocks
// Neximus did not write show as "existing" items, edited in the form when that is lossless, else as text.
// See src/netops/proxy.rs and src/server/api_system/netops.rs.

const { request, renderBar, renderOffline, wireBar, showText, armDelete, wireDialogClose, connected, base } = linuxShared;
const $ = (id) => document.getElementById(id);
const esc = escapeHtml;

const TABS = {
  proxy: { label: 'Proxy hosts', add: '+ Proxy host' },
  redirect: { label: 'Redirections', add: '+ Redirection' },
  dead: { label: '404 hosts', add: '+ 404 host' },
  static: { label: 'Static sites', add: '+ Static site' },
  stream: { label: 'Streams', add: '+ Stream' },
  access: { label: 'Access lists', add: '+ Access list' },
  certs: { label: 'Certificates', add: '+ Certificate' },
  tunnel: { label: 'Public hostnames', add: '+ Hostname' },
  log: { label: 'Log' },
  setup: { label: 'Setup' },
};
const KIND_LABEL = { proxy: 'proxy host', redirect: 'redirection', dead: '404 host', static: 'static site', stream: 'stream', access: 'access list', tunnel: 'public hostname' };
const HOST_KINDS = ['proxy', 'redirect', 'dead', 'static'];

// the tabs each engine has (Caddy has no streams; the tunnel only hostnames)
const ENGINE_TABS = {
  nginx: ['proxy', 'redirect', 'dead', 'static', 'stream', 'access', 'certs', 'log', 'setup'],
  openresty: ['proxy', 'redirect', 'dead', 'static', 'stream', 'access', 'certs', 'log', 'setup'],
  npm: ['proxy', 'redirect', 'dead', 'stream', 'access', 'certs', 'log', 'setup'],
  caddy: ['proxy', 'redirect', 'dead', 'static', 'access', 'certs', 'setup'],
  tunnel: ['tunnel', 'setup'],
  '': ['setup'],
};
const ENGINE_LABEL = { nginx: 'Nginx', openresty: 'OpenResty', caddy: 'Caddy', npm: 'Nginx Proxy Manager', tunnel: 'Cloudflare Tunnel' };
const TEST_CMD = { nginx: 'nginx -t', openresty: 'openresty -t', caddy: 'caddy validate' };
// install buttons: [detection key, label, install route, what it does]
const INSTALLS = [
  ['nginx', 'Nginx', 'nginx', "from the distribution's packages"],
  ['openresty', 'OpenResty', 'openresty', 'from the official OpenResty repository (nginx with Lua)'],
  ['caddy', 'Caddy', 'caddy', 'from the official Caddy repository (automatic HTTPS)'],
  ['caddy', 'Caddy with Cloudflare DNS', 'caddy-cloudflare', "Caddy's official build with the caddy-dns/cloudflare module (wildcards, no port 80 needed)"],
  ['npm', 'Nginx Proxy Manager', 'npm', 'the jc21/nginx-proxy-manager container (needs Docker)'],
  ['tunnel', 'cloudflared', 'cloudflared', 'Cloudflare Tunnel: hostnames reach this server without open ports'],
];
const LUA_PHASES = [
  ['access', 'Access', 'access_by_lua_block'],
  ['rewrite', 'Rewrite', 'rewrite_by_lua_block'],
  ['content', 'Content', 'content_by_lua_block'],
  ['headerFilter', 'Header filter', 'header_filter_by_lua_block'],
  ['bodyFilter', 'Body filter', 'body_filter_by_lua_block'],
  ['log', 'Log', 'log_by_lua_block'],
];
const CADDY_TLS = [
  ['auto', 'Automatic (Caddy gets and renews the certificate)'],
  ['internal', "Internal (Caddy's own CA, for local names)"],
  ['email', 'Automatic, with my e-mail for the CA'],
  ['dns', 'Cloudflare DNS challenge (wildcards, no port 80)'],
  ['custom', 'Uploaded certificate'],
  ['files', 'Certificate files on the server'],
  ['off', 'Off (HTTP only)'],
];
const NPM_CONTAINER = 'neximus-npm';

const days = (t) => (t ? Math.floor((t - Date.now()) / 86400000) : null);
const expiry = (t) => {
  const d = days(t);
  if (d === null) return '<span class="muted">unknown</span>';
  const color = d < 0 ? 'var(--bad)' : d < 14 ? 'var(--warn)' : 'var(--good)';
  return `<span style="color:${color}" title="${esc(new Date(t).toLocaleString())}">${d < 0 ? `expired ${-d} d ago` : `${d} d left`}</span>`;
};
const checkbox = (name, label, checked, title = '') => `<label class="check" ${title ? `title="${esc(title)}"` : ''}><input type="checkbox" name="${name}" ${checked ? 'checked' : ''} /><span>${label}</span></label>`;
const field = (label, inner, hint = '') => `<label class="field"><span>${label}${hint ? ` <small class="muted">${hint}</small>` : ''}</span>${inner}</label>`;
const input = (name, value = '', attrs = '') => `<input name="${name}" value="${esc(value ?? '')}" spellcheck="false" ${attrs} />`;
const select = (name, options, value) => `<select name="${name}">${options.map(([v, l]) => `<option value="${esc(v)}" ${String(v) === String(value) ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`;
const badge = (cls, text, title = '') => `<span class="px-badge ${cls}" ${title ? `title="${esc(title)}"` : ''}>${text}</span>`;
const isChanged = (msg) => /changed on the server|is gone\. Refresh|gone\. Refresh/i.test(msg);
const needsDnsReplace = (msg) => /Replace the DNS record/.test(msg);

/// Where a detected engine runs, short ("on the server", "docker web-1").
const placeText = (t) => (t?.place?.kind === 'container' ? `${t.place.runtime} ${t.place.name}` : 'on the server');
const stateDot = (t) => (t.state === 'running' ? 'ok' : t.state === 'stopped' ? 'off' : 'warn');

const px = {
  key: () => base(),
  loaded: null,
  tab: 'proxy',
  overview: null,
  detect: null,
  tunnel: null, // GET /proxy/tunnel (when the engine is the tunnel)
  data: null,
  zones: null, // { list, error } of GET /api/cloudflare/zones
  query: '',
  deleteArmed: null,
  searchInput: 'px-search',
  loading: false,
  error: '',
  jobs: new Map(), // job id -> job
  dialog: null, // { kind, item, raw, section }
  log: { which: 'error', lines: 200, text: '' },

  reset() {
    this.loaded = null;
    this.overview = null;
    this.detect = null;
    this.tunnel = null;
    this.data = null;
    this.zones = null;
    this.error = '';
    this.log.text = '';
  },

  mode() {
    return this.overview?.settings.mode ?? '';
  },

  /// The key of the engine the menu works on ('' = none yet).
  engine() {
    const t = this.overview?.target;
    if (t) return t.engine;
    const m = this.mode();
    return m === 'native' ? 'nginx' : m === 'npm' ? 'npm' : '';
  },

  target() {
    return this.overview?.target ?? null;
  },

  isNginx() {
    return ['nginx', 'openresty'].includes(this.engine());
  },

  /// An Nginx Proxy Manager the user installed (not Neximus's own container).
  foreignNpm() {
    const t = this.target();
    return this.engine() === 'npm' && t?.place?.kind === 'container' && t.place.name !== NPM_CONTAINER;
  },

  ready() {
    const o = this.overview;
    if (!o) return false;
    const e = this.engine();
    if (!o.target) return o.settings.mode === 'native' && o.server.nginx.ready;
    if (e === 'npm') return Boolean(o.target.running) && o.settings.npmLoggedIn && o.npm?.reachable !== false;
    // nginx / OpenResty: existing server blocks show even before Neximus is set up in it
    return true;
  },

  tabs() {
    return ENGINE_TABS[this.engine()] ?? ENGINE_TABS[''];
  },

  async refresh({ fresh = false } = {}) {
    if (!connected()) return this.render();
    const key = this.key();
    this.loading = true;
    this.render();
    try {
      // the overview (fresh) re-detects; the detection then comes from that 30-second cache
      this.overview = await request('GET', `${base()}/proxy${fresh ? '?fresh=1' : ''}`);
      this.detect = await request('GET', `${base()}/proxy/detect`).catch((err) => ({ targets: [], ports: {}, chosen: null, installable: [], error: err.message }));
      this.error = '';
      this.tunnel = this.engine() === 'tunnel' ? await request('GET', `${base()}/proxy/tunnel`).catch((err) => ({ error: err.message })) : null;
      this.data = this.ready() ? await request('GET', `${base()}/proxy/items`) : null;
      const tabs = this.tabs();
      if (!this.ready()) this.tab = 'setup';
      else if (!tabs.includes(this.tab) || (this.loaded !== key && this.tab === 'setup')) this.tab = tabs[0];
      this.loaded = key;
    } catch (err) {
      this.error = err.message;
      if (/Log in to Nginx Proxy Manager|saved Nginx Proxy Manager login|Choose how this server is managed/.test(err.message)) this.tab = 'setup';
    } finally {
      this.loading = false;
      this.render();
    }
    if (this.tab === 'log' && this.ready()) this.loadLog();
  },

  render() {
    renderBar('px');
    renderOffline('px', { ready: () => true, problem: () => '' });
    const e = this.engine();
    const t = this.target();
    $('px-mode').textContent = e ? `${ENGINE_LABEL[e] ?? e}${t?.place?.kind === 'container' ? ` · ${t.place.name}` : ''}` : '';
    $('px-mode').hidden = !e;
    if (!connected()) {
      $('px-engines').hidden = true;
      return;
    }
    this.renderEngines();
    const counts = { proxy: 0, redirect: 0, dead: 0, static: 0, stream: this.data?.streams.length ?? 0, access: this.data?.accessLists.length ?? 0, certs: this.data?.certificates.length ?? 0, tunnel: e === 'tunnel' ? this.data?.hosts.length ?? 0 : undefined };
    if (e !== 'tunnel') for (const h of this.data?.hosts ?? []) counts[h.kind] = (counts[h.kind] ?? 0) + 1;
    const ready = this.ready();
    $('px-tabs').innerHTML = this.tabs()
      .map((k) => {
        const tab = TABS[k];
        const off = !ready && !['setup', 'log'].includes(k);
        return `<button class="dtab ${k === this.tab ? 'active' : ''}" data-tab="${k}" ${off ? 'disabled title="Finish the Setup tab first"' : ''}>${tab.label}${counts[k] !== undefined && ready ? ` <b>${counts[k] || ''}</b>` : ''}</button>`;
      })
      .join('');
    const tab = TABS[this.tab];
    $('px-new').hidden = !tab.add || !ready || !this.canAdd();
    $('px-new').textContent = tab.add ?? '';
    $('px-search').hidden = ['log', 'setup'].includes(this.tab);
    this.renderNote();
    this.renderBody();
  },

  /// Whether new items can be added on this tab (Caddy-managed certificates are Caddy's; a fresh nginx needs Setup).
  canAdd() {
    if (this.isNginx() && this.overview?.target && !this.overview.server.nginx.ready && this.tab !== 'certs') return false;
    return true;
  },

  // ----- the engines found on the server -----

  renderEngines() {
    const box = $('px-engines');
    const d = this.detect;
    if (!d) {
      box.hidden = !this.loading;
      box.innerHTML = this.loading ? '<span class="muted">Looking for proxies on the server...</span>' : '';
      return;
    }
    box.hidden = false;
    const chosen = this.target()?.id ?? d.chosen;
    const targets = d.targets ?? [];
    const seg = targets.length
      ? `<div class="px-seg" role="tablist" aria-label="Proxy engines on this server">${targets
          .map((t) => {
            const title = t.usable ? `${t.label} ${placeText(t)}${t.version ? ` · ${t.version}` : ''} · ${t.state}` : t.why || 'Not usable';
            return `<button type="button" role="tab" class="px-seg-btn ${t.id === chosen ? 'active' : ''}" data-target="${esc(t.id)}" aria-selected="${t.id === chosen}" ${t.usable ? '' : 'disabled'} title="${esc(title)}"><span class="px-dot ${stateDot(t)}"></span><b>${esc(t.label)}</b><small>${esc(placeText(t))}</small></button>`;
          })
          .join('')}</div>`
      : `<span class="muted">${d.error ? esc(d.error) : 'No proxy found on this server. Install one in the Setup tab.'}</span>`;
    const pick = !chosen && targets.some((t) => t.usable) ? '<p class="px-pick">&#8593; Several engines run here and none holds ports 80/443: pick the one this menu should work on.</p>' : '';
    box.innerHTML = `<div class="px-engines-row">${seg}<button type="button" class="btn small" data-act="detect" title="Look again for engines, containers and port owners">Detect again</button></div>${pick}${this.conflictsHtml()}`;
  },

  /// One warning per pair of engines that want the same port.
  conflictsHtml() {
    const d = this.detect;
    if (!d?.targets?.length) return '';
    const byId = new Map(d.targets.map((t) => [t.id, t]));
    const seen = new Set();
    const lines = [];
    for (const t of d.targets) {
      for (const other of t.conflicts ?? []) {
        const pair = [t.id, other].sort().join('|');
        if (seen.has(pair)) continue;
        seen.add(pair);
        const o = byId.get(other);
        const ports = (t.ports ?? []).filter((p) => (o?.ports ?? []).includes(p) && [80, 443].includes(p));
        const portText = ports.length ? `port${ports.length > 1 ? 's' : ''} ${ports.join(' and ')}` : 'ports 80/443';
        const owners = ['80', '443'].map((p) => (d.ports?.[p] ? `${p}: ${d.ports[p]}` : '')).filter(Boolean).join(', ');
        lines.push(`<b>${esc(t.label)}</b> (${esc(placeText(t))}) and <b>${esc(o?.label ?? other)}</b> (${esc(o ? placeText(o) : '')}) both want ${portText}. Only one can listen on a port${owners ? `; now ${esc(owners)}` : ''}. Stop one of them, or move it to other ports.`);
      }
    }
    return lines.map((l) => `<p class="px-warn" role="alert">&#9888; ${l}</p>`).join('');
  },

  async useTarget(id) {
    if (id === this.target()?.id) return;
    try {
      await request('PUT', `${base()}/proxy/settings`, { target: id });
      this.data = null;
      this.tab = 'proxy';
      await this.refresh();
      toast(`Working on ${ENGINE_LABEL[this.engine()] ?? id}.`, 'ok');
    } catch (err) {
      toast(err.message, 'error');
    }
  },

  renderNote() {
    const running = [...this.jobs.values()].filter((j) => j.state === 'running');
    const note = $('px-note');
    const parts = [];
    const e = this.engine();
    if (this.loading) parts.push('Reading the server...');
    if (this.error) parts.push(`<span class="form-error">${esc(this.error)}</span>`);
    for (const j of running) parts.push(`&#9203; ${esc(j.title)}: running for ${Math.round((Date.now() - j.startedAt) / 1000)} s...`);
    for (const w of this.data?.warnings ?? []) parts.push(`<span class="px-warn-text">&#9888; ${esc(w)}</span>`);
    const listTab = ['proxy', 'redirect', 'dead', 'static', 'stream', 'access'].includes(this.tab);
    if (TEST_CMD[e] && this.ready() && listTab) parts.push(`<span class="muted">Every change is tested with <code>${TEST_CMD[e]}</code> before ${esc(ENGINE_LABEL[e])} reloads; existing files are backed up first, and put back when the test fails.</span>`);
    if (this.isNginx() && this.overview?.target && !this.overview.server.nginx.ready && listTab) parts.push(`<span>Existing server blocks can be edited now. To add new hosts, set Neximus up in ${esc(ENGINE_LABEL[e])} first: <button class="btn small" data-act="setup">Set up</button></span>`);
    note.hidden = !parts.length;
    note.innerHTML = parts.join('<br />');
  },

  matches(text) {
    const q = this.query.trim().toLowerCase();
    return !q || text.toLowerCase().includes(q);
  },

  certName(id) {
    if (!id) return '';
    const c = this.data?.certificates.find((x) => x.id === id);
    return c ? c.name : id.replace(/^(le|custom|npm|caddy):/, '');
  },

  renderBody() {
    this.renderTable();
    // on a narrow screen a table row is a card: each cell shows its column name
    for (const table of $('px-body').querySelectorAll('table.px-table')) {
      const labels = [...table.querySelectorAll('thead th')].map((th) => th.textContent.trim());
      for (const tr of table.querySelectorAll('tbody tr')) [...tr.children].forEach((td, i) => (td.dataset.label = labels[i] ?? ''));
    }
  },

  /// The badges under a host's domains: existing file, read-only, Remote Access, tunnel.
  badges(h) {
    const out = [];
    if (h.origin === 'external' && h.file) out.push(badge('ext', `existing: ${esc(h.file)}${h.line ? `:${esc(h.line)}` : ''}`, h.editable === 'raw' ? 'Found in a config Neximus did not write; edited as text' : 'Found in a config Neximus did not write'));
    if (h.owner === 'remote-access') out.push(badge('ra', 'Remote Access', 'Made by the Remote Access menu: change it there'));
    else if (h.readonly) out.push(badge('ro', 'read-only', h.why || (h.engine === 'tunnel' ? 'Only http:// and https:// services can be changed here' : 'Shown only')));
    if (h.origin === 'external' && h.editable === 'raw' && !h.readonly) out.push(badge('raw', 'text', 'Too complex for the form: edited as text'));
    if (h.tunnel?.on && h.engine !== 'tunnel') out.push(badge('cf', '&#9729; Tunnel', h.tunnel.hostname || ''));
    if (h.enabled === false) out.push(badge('off', 'off'));
    return out.length ? `<div class="px-badges">${out.join('')}</div>` : '';
  },

  sslCell(h) {
    if ((h.engine ?? this.engine()) === 'caddy') {
      const tls = h.tls || (h.certificate ? 'custom' : 'auto');
      if (tls === 'off') return '<span class="muted">HTTP only</span>';
      const text = { auto: 'Automatic', internal: 'Internal CA', email: 'Automatic', dns: 'Cloudflare DNS', custom: this.certName(h.certificate), files: 'Certificate files' }[tls] ?? tls;
      return `<span class="pill" style="--c:var(--good)">${esc(text)}</span>${h.hsts ? ' <small class="muted">HSTS</small>' : ''}`;
    }
    if (h.certificate) return `<span class="pill" style="--c:var(--good)">${esc(this.certName(h.certificate))}</span>${h.forceSsl ? ' <small class="muted">forced</small>' : ''}`;
    if (h.ssl) return `<span class="pill" style="--c:var(--good)" title="${esc(h.sslCertificate ?? '')}">${esc((h.sslCertificate ?? '').split('/').slice(-2).join('/') || 'SSL')}</span>`;
    return '<span class="muted">HTTP only</span>';
  },

  renderTable() {
    const body = $('px-body');
    if (!BULK_TABS.includes(this.tab) || !this.data) {
      pxBulk.update([], []);
      bulkBar().innerHTML = '';
    }
    if (this.tab === 'setup') return (body.innerHTML = this.setupHtml());
    if (this.tab === 'log') return (body.innerHTML = this.logHtml());
    if (this.tab === 'tunnel') return (body.innerHTML = `${this.tunnelCardHtml()}${this.tunnelTableHtml()}`);
    if (!this.data) return (body.innerHTML = this.loading ? '' : '<div class="empty">Nothing to show yet.</div>');
    const armed = (k) => this.deleteArmed?.key === k;
    const del = (k) => `<button class="btn small icon danger ${armed(k) ? 'confirm' : ''}" data-act="delete" title="${armed(k) ? 'Sure? Click again to delete' : 'Delete'}" aria-label="Delete">&#128465;</button>`;
    const toggle = (item) => `<label class="switch" title="${item.enabled ? 'On: click to switch off' : 'Off: click to switch on'}"><input type="checkbox" data-act="toggle" ${item.enabled ? 'checked' : ''} /><span class="track"></span><span class="switch-label">${item.enabled ? 'ON' : 'OFF'}</span></label>`;
    const add = this.canAdd() ? ` <button class="btn small primary" data-act="new">${TABS[this.tab].add}</button>` : '';
    const empty = (what) => `<div class="empty">No ${what} yet.${add}</div>`;
    const native = this.isNginx();

    if (HOST_KINDS.includes(this.tab)) {
      const rows = this.data.hosts.filter((h) => h.kind === this.tab && this.matches(`${h.domains.join(' ')} ${h.forwardHost ?? ''} ${h.redirectTo ?? ''} ${h.root ?? ''} ${h.file ?? ''}`));
      bulkUpdate(rows, (h) => `${h.kind}:${h.id}`, (h) => h.domains[0] ?? '(default server)');
      if (!rows.length) return (body.innerHTML = this.query ? '<div class="empty">No match.</div>' : empty(TABS[this.tab].label.toLowerCase()));
      const heads = {
        proxy: '<th>Domains</th><th>Forwards to</th><th>SSL</th><th>Access</th><th></th><th></th>',
        redirect: '<th>Domains</th><th>Redirects to</th><th>SSL</th><th></th><th></th>',
        static: '<th>Domains</th><th>Serves</th><th>SSL</th><th></th><th></th>',
        dead: '<th>Domains</th><th>SSL</th><th></th><th></th>',
      };
      body.innerHTML = `<table class="dtable px-table"><thead><tr><th class="bulk-cell"></th>${heads[this.tab]}</tr></thead><tbody>${rows
        .map((h) => {
          const key = `${h.kind}:${h.id}`;
          const ssl = this.sslCell(h);
          const access = h.accessList ? esc(this.data.accessLists.find((a) => a.id === h.accessList || `npm:${a.id}` === h.accessList)?.name ?? '?') : '<span class="muted">public</span>';
          const https = h.certificate || h.ssl || ((h.engine ?? this.engine()) === 'caddy' && h.tls !== 'off');
          const names = h.domains.length ? h.domains.map((d) => `<a href="${https ? 'https' : 'http'}://${esc(d.replace(/^\*\./, ''))}" target="_blank" rel="noopener">${esc(d)}</a>`).join('<br />') : '<span class="muted">(any name: the default server)</span>';
          const domains = `${names}${this.badges(h)}`;
          const raw = '<span class="muted">see the text</span>';
          const cells =
            h.kind === 'proxy'
              ? `<td>${domains}</td><td>${h.forwardHost ? `<code>${esc(`${h.scheme}://${h.forwardHost}:${h.forwardPort}`)}</code>` : raw}${h.locations?.length ? ` <small class="muted">+${h.locations.length} locations</small>` : ''}${h.websockets && h.engine !== 'caddy' ? ' <small class="muted">ws</small>' : ''}${h.lua ? ' <small class="muted">Lua</small>' : ''}</td><td>${ssl}</td><td>${access}</td>`
              : h.kind === 'redirect'
                ? `<td>${domains}</td><td>${h.redirectTo ? `<code>${esc(h.code)} → ${esc(h.redirectTo)}</code>${h.preservePath ? ' <small class="muted">+path</small>' : ''}` : raw}</td><td>${ssl}</td>`
                : h.kind === 'static'
                  ? `<td>${domains}</td><td>${h.root ? `<code>${esc(h.root)}</code>${h.index ? ` <small class="muted">${esc(h.index)}</small>` : ''}` : raw}</td><td>${ssl}</td>`
                  : `<td>${domains}${h.lua?.content ? ' <small class="muted">Lua content</small>' : ''}</td><td>${ssl}</td>`;
          const edit = h.readonly ? `<button class="btn small" data-act="edit" title="${esc(h.why || 'Read-only')}">View</button>` : '<button class="btn small" data-act="edit">Edit</button>';
          return `<tr data-key="${esc(key)}" data-bulk-row="${esc(key)}" class="${h.enabled === false ? 'px-off' : ''} ${pxBulk.rowClass(key)}" style="--c:${h.enabled ? 'var(--good)' : 'var(--muted)'}"><td class="bulk-cell">${pxBulk.checkHtml(key)}</td>${cells}<td>${h.readonly ? '' : toggle(h)}</td><td class="px-actions">${edit}${native && h.origin !== 'external' ? '<button class="btn small" data-act="log" title="This host\'s log">Log</button>' : ''}${h.readonly ? '' : del(key)}</td></tr>`;
        })
        .join('')}</tbody></table>`;
      return;
    }
    if (this.tab === 'stream') {
      const rows = this.data.streams.filter((s) => this.matches(`${s.port} ${s.forwardHost} ${s.forwardPort}`));
      bulkUpdate(rows, (s) => `stream:${s.id}`, (s) => `:${s.port} → ${s.forwardHost}:${s.forwardPort}`);
      if (!rows.length) return (body.innerHTML = this.query ? '<div class="empty">No match.</div>' : `${this.streamsHint()}${empty('streams')}`);
      body.innerHTML = `${this.streamsHint()}<table class="dtable px-table"><thead><tr><th class="bulk-cell"></th><th>Incoming port</th><th>Forwards to</th><th>Protocol</th><th></th><th></th></tr></thead><tbody>${rows
        .map((s) => {
          const key = `stream:${s.id}`;
          return `<tr data-key="${esc(key)}" data-bulk-row="${esc(key)}" class="${s.enabled === false ? 'px-off' : ''} ${pxBulk.rowClass(key)}" style="--c:${s.enabled ? 'var(--good)' : 'var(--muted)'}"><td class="bulk-cell">${pxBulk.checkHtml(key)}</td><td><b>${esc(s.port)}</b></td><td><code>${esc(`${s.forwardHost}:${s.forwardPort}`)}</code></td><td>${[s.tcp && 'TCP', s.udp && 'UDP'].filter(Boolean).join(' + ')}</td><td>${toggle(s)}</td><td class="px-actions"><button class="btn small" data-act="edit">Edit</button>${del(key)}</td></tr>`;
        })
        .join('')}</tbody></table>`;
      return;
    }
    if (this.tab === 'access') {
      const rows = this.data.accessLists.filter((a) => this.matches(`${a.name ?? ''} ${(a.users ?? []).map((u) => u.username).join(' ')} ${(a.clients ?? []).map((c) => c.address).join(' ')}`));
      if (!rows.length) return (body.innerHTML = this.query ? '<div class="empty">No match.</div>' : empty('access lists'));
      body.innerHTML = `<table class="dtable px-table"><thead><tr><th>Name</th><th>Users</th><th>IP rules</th><th>Used by</th><th></th></tr></thead><tbody>${rows
        .map((a) => {
          const key = `access:${a.id}`;
          const used = this.data.hosts.filter((h) => h.accessList === a.id || h.accessList === `npm:${a.id}` || h.id === a.host).map((h) => h.domains[0]);
          const ext = a.host ? `<div class="px-badges">${badge('ext', 'existing: in the site block', 'The basic_auth of an existing site block')}</div>` : '';
          return `<tr data-key="${esc(key)}"><td><b>${esc(a.name || (a.host ? 'basic auth' : ''))}</b>${a.satisfyAny ? ' <small class="muted">any of</small>' : ''}${ext}</td><td>${(a.users ?? []).map((u) => esc(u.username)).join(', ') || '<span class="muted">none</span>'}</td><td>${(a.clients ?? []).map((c) => `<code>${esc(c.directive)} ${esc(c.address)}</code>`).join(' ') || '<span class="muted">none</span>'}</td><td>${used.map(esc).join(', ') || '<span class="muted">nothing</span>'}</td><td class="px-actions"><button class="btn small" data-act="edit">Edit</button>${a.host ? '' : del(key)}</td></tr>`;
        })
        .join('')}</tbody></table>`;
      return;
    }
    if (this.tab === 'certs') {
      const rows = this.data.certificates.filter((c) => this.matches(`${c.name} ${c.domains.join(' ')}`));
      const caddy = this.engine() === 'caddy';
      const renew = this.overview?.server.certbot.renew;
      const hint = caddy
        ? '<p class="linux-note">Caddy gets and renews its certificates by itself; they show here read-only. Uploaded certificates can be picked in a host\'s HTTPS tab ("Uploaded certificate").</p>'
        : native
          ? `<p class="linux-note">${renew ? `Let's Encrypt certificates renew on their own (${esc(renew)}); ${esc(ENGINE_LABEL[this.engine()])} reloads after each renewal.` : 'No automatic renewal was found for certbot on this server. Add it in the Setup tab.'}</p>`
          : '';
      if (!rows.length) return (body.innerHTML = this.query ? '<div class="empty">No match.</div>' : `${hint}${empty('certificates')}`);
      body.innerHTML = `${hint}<table class="dtable px-table"><thead><tr><th>Name</th><th>Domains</th><th>Type</th><th>Expires</th><th>Used by</th><th></th></tr></thead><tbody>${rows
        .map((c) => {
          const key = `cert:${c.id}`;
          const used = this.data.hosts.filter((h) => h.certificate === c.id).map((h) => h.domains[0]);
          const canRenew = c.provider === 'letsencrypt' && !c.id.startsWith('caddy:');
          const type = c.id.startsWith('caddy:') ? `Caddy (${esc(c.provider || 'managed')})` : c.provider === 'letsencrypt' ? "Let's Encrypt" : 'uploaded';
          const tag = c.id.startsWith('caddy:') ? ' <small class="muted" title="Managed by Caddy: it renews them itself">read-only</small>' : c.managed ? '' : ' <small class="muted" title="Not made by Neximus: it can be used, but Neximus does not delete it">external</small>';
          return `<tr data-key="${esc(key)}" style="--c:${(days(c.expires) ?? 99) < 14 ? 'var(--warn)' : 'var(--good)'}"><td><b>${esc(c.name)}</b>${tag}</td><td>${c.domains.map(esc).join('<br />')}</td><td>${type}${c.dns ? ' (DNS)' : ''}</td><td>${expiry(c.expires)}</td><td>${used.map(esc).join(', ') || '<span class="muted">nothing</span>'}</td><td class="px-actions">${canRenew ? '<button class="btn small" data-act="renew">Renew now</button>' : ''}${c.managed ? del(key) : ''}</td></tr>`;
        })
        .join('')}</tbody></table>`;
    }
  },

  streamsHint() {
    if (this.engine() === 'npm') {
      if (this.foreignNpm()) return '<p class="linux-note">This Nginx Proxy Manager was not deployed by Neximus: a stream port must be published by its container (in its compose file or run command).</p>';
      const ports = this.overview.settings.npmPorts;
      return `<p class="linux-note">Nginx Proxy Manager runs in a container: a stream port must be published by it. Published: ${ports.length ? ports.map((p) => `<code>${esc(p)}</code>`).join(' ') : 'none'} (change them in the Setup tab, then re-deploy).</p>`;
    }
    const n = this.overview?.server.nginx;
    if (n && n.ready && !n.streamsEnabled) return `<p class="linux-note">Streams are off on this server. <button class="btn small" data-act="setup-streams">Switch streams on</button> (adds one marked <code>stream { include ...; }</code> block to ${esc(n.conf)}, tested before ${esc(ENGINE_LABEL[this.engine()] ?? 'nginx')} reloads).</p>`;
    return '';
  },

  // ----- Cloudflare Tunnel tab -----

  tunnelCardHtml() {
    const s = this.tunnel;
    if (!s) return this.loading ? '' : '<div class="empty">Reading the tunnel...</div>';
    if (s.error) return `<p class="linux-note form-error">${esc(s.error)}</p>`;
    const c = s.cloudflared ?? {};
    const t = s.tunnel;
    const cell = (label, value, small = '') => `<div class="px-tcell"><span>${label}</span><b>${value}</b>${small ? `<small>${small}</small>` : ''}</div>`;
    const status = t ? `<span class="px-dot ${/healthy|running/i.test(t.status) ? 'ok' : /degraded|stopped|inactive/i.test(t.status) ? 'warn' : 'off'}"></span>${esc(t.status || 'unknown')}` : '<span class="muted">none</span>';
    const tokenForm = `<div class="px-inline px-token">
        ${field('Cloudflare API token', input('cfToken', '', `type="password" autocomplete="off" placeholder="${s.token ? 'saved (paste to replace)' : 'paste the token'}"`), 'shared with the Remote Access menu; stored encrypted')}
        <button class="btn small ${s.token ? '' : 'primary'}" data-act="tunnel-token">Save API token</button>
      </div>
      <p class="hint">Make it at dash.cloudflare.com &rsaquo; My Profile &rsaquo; API Tokens &rsaquo; Create Token &rsaquo; Custom, with the permissions <b>Account &rsaquo; Cloudflare Tunnel &rsaquo; Edit</b> and <b>Zone &rsaquo; DNS &rsaquo; Edit</b> (for the domains you want to use).</p>`;
    const needSetup = !t || !c.running;
    return `<section class="px-tcard">
      <div class="px-tgrid">
        ${cell('cloudflared', c.installed ? esc(c.version || 'installed') : '<span class="muted">not installed</span>', c.installed ? `${c.running ? 'running' : 'not running'} · ${esc(c.place === 'host' ? 'on the server' : c.place || '')}` : '')}
        ${cell('Tunnel', t ? esc(t.name || '(no name)') : '<span class="muted">none yet</span>', t?.id ? `<code>${esc(t.id)}</code>` : '')}
        ${cell('Managed', t ? (t.managed === 'remote' ? 'Remote (dashboard / API)' : 'Local (config.yml)') : '<span class="muted">-</span>', t?.conf && t.managed === 'local' ? `<code>${esc(t.conf)}</code>` : '')}
        ${cell('Status', status, t ? `${Number(t.connections) || 0} connection${Number(t.connections) === 1 ? '' : 's'}` : '')}
        ${cell('API token', s.token ? 'saved' : '<span class="muted">not saved</span>', s.token && s.zones?.length ? `${s.zones.length} domain${s.zones.length === 1 ? '' : 's'}` : '')}
      </div>
      ${(s.warnings ?? []).map((w) => `<p class="px-warn">&#9888; ${esc(w)}</p>`).join('')}
      <div class="px-tactions">
        ${needSetup ? `<button class="btn small primary" data-act="tunnel-setup">${t ? 'Start the tunnel' : 'Set up tunnel'}</button><span class="muted">${t ? 'installs or starts cloudflared for this tunnel' : 'creates a tunnel (or adopts the one Remote Access made), installs cloudflared and starts it'}</span>` : '<span class="muted">The tunnel runs. New hostnames join it; Neximus adds their DNS records.</span>'}
      </div>
      ${s.token ? `<details class="px-tokenbox"><summary>Replace the API token</summary>${tokenForm}</details>` : tokenForm}
    </section>`;
  },

  tunnelTableHtml() {
    const hosts = this.data?.hosts ?? [];
    const rows = hosts.filter((h) => this.matches(`${h.domains.join(' ')} ${h.service ?? ''} ${h.forwardHost ?? ''}`));
    if (this.data) bulkUpdate(rows, (h) => `tunnel:${h.id}`, (h) => h.domains[0] ?? h.id);
    if (!rows.length) return this.query ? '<div class="empty">No match.</div>' : `<div class="empty">No public hostnames yet. <button class="btn small primary" data-act="new">${TABS.tunnel.add}</button></div>`;
    const armed = (k) => this.deleteArmed?.key === k;
    return `<table class="dtable px-table"><thead><tr><th class="bulk-cell"></th><th>Hostname</th><th>Goes to</th><th>Options</th><th></th><th></th></tr></thead><tbody>${rows
      .map((h) => {
        const key = `tunnel:${h.id}`;
        const host = h.domains[0] ?? '';
        const target = h.forwardHost ? `${h.scheme}://${h.forwardHost}${h.forwardPort ? `:${h.forwardPort}` : ''}` : h.service ?? '';
        const opts = [h.path && `path <code>${esc(h.path)}</code>`, h.noTLSVerify && 'no TLS verify', h.httpHostHeader && `Host: ${esc(h.httpHostHeader)}`, h.originServerName && `SNI ${esc(h.originServerName)}`].filter(Boolean).join(' · ');
        const toggle = h.readonly ? '' : `<label class="switch" title="${h.enabled ? 'On: click to switch off' : 'Off: click to switch on'}"><input type="checkbox" data-act="toggle" ${h.enabled ? 'checked' : ''} /><span class="track"></span><span class="switch-label">${h.enabled ? 'ON' : 'OFF'}</span></label>`;
        const actions = h.readonly ? `<button class="btn small" data-act="edit" title="${esc(h.owner === 'remote-access' ? 'Change it in the Remote Access menu' : 'Only http:// and https:// services can be changed here')}">View</button>` : `<button class="btn small" data-act="edit">Edit</button><button class="btn small icon danger ${armed(key) ? 'confirm' : ''}" data-act="delete" title="${armed(key) ? 'Sure? Click again to delete' : 'Delete'}" aria-label="Delete">&#128465;</button>`;
        return `<tr data-key="${esc(key)}" data-bulk-row="${esc(key)}" class="${h.enabled === false ? 'px-off' : ''} ${pxBulk.rowClass(key)}" style="--c:${h.enabled ? 'var(--good)' : 'var(--muted)'}"><td class="bulk-cell">${pxBulk.checkHtml(key)}</td><td><a href="https://${esc(host)}${esc(h.path ?? '')}" target="_blank" rel="noopener">${esc(host)}</a>${this.badges(h)}</td><td><code>${esc(target)}</code></td><td>${opts || '<span class="muted">-</span>'}</td><td>${toggle}</td><td class="px-actions">${actions}</td></tr>`;
      })
      .join('')}</tbody></table>`;
  },

  // ----- setup tab -----

  setupHtml() {
    const o = this.overview;
    if (!o) return this.loading ? '' : `<div class="empty">${this.error ? esc(this.error) : 'Could not read the server.'}</div>`;
    const s = o.server;
    const e = this.engine();
    const line = (ok, label, detail, action = '') => `<div class="px-check"><span class="px-dot ${ok === true ? 'ok' : ok === 'warn' ? 'warn' : 'off'}"></span><div><b>${label}</b><div class="muted">${detail}</div></div><span class="spacer"></span>${action}</div>`;
    const install = (what, label) => (o.server.installs[what] ? `<button class="btn small" data-install="${what}">${label}</button>` : '<span class="muted">install it by hand</span>');

    // an NPM the user installed and Neximus has no login for yet: its login card comes first
    let html = `<div class="px-setup">${this.foreignNpm() && !this.ready() ? this.npmConnectHtml() : ''}${this.foundHtml()}`;

    if (this.isNginx() || (!e && o.settings.mode === 'native')) {
      const n = s.nginx;
      const name = ENGINE_LABEL[e] ?? 'Nginx';
      const dir = `${(n.conf || '/etc/nginx/nginx.conf').replace(/\/[^/]*$/, '')}/neximus`;
      const test = TEST_CMD[e] ?? 'nginx -t';
      html += `<section><h4>${esc(name)}${this.target()?.place?.kind === 'container' ? ` <small class="muted">in ${esc(placeText(this.target()))}</small>` : ''}</h4>
        ${line(n.installed, esc(name), n.installed ? `${esc(n.version)} · ${n.running ? 'running' : 'not running'} · ${esc(n.conf)}` : 'not installed', n.installed || e === 'openresty' ? '' : install('nginx', 'Install nginx'))}
        ${line(n.ready, `Neximus in ${esc(name)}`, n.ready ? `include line in ${esc(n.includeFile)}; Neximus files in ${esc(dir)}` : n.includeDir ? `adds ${esc(n.includeDir)}/neximus.conf (one include line) and the snippets in ${esc(dir)}. Existing server blocks show without it.` : 'no conf.d / http.d / sites-enabled include found in the main config', n.installed ? `<button class="btn small ${n.ready ? '' : 'primary'}" data-act="setup">${n.ready ? 'Set up again' : 'Set up'}</button>` : '')}
        ${line(s.certbot.installed, 'certbot', s.certbot.installed ? esc(s.certbot.version) : "not installed: needed for Let's Encrypt certificates", s.certbot.installed ? '' : install('certbot', 'Install certbot'))}
        ${line(s.certbot.cloudflare, 'Cloudflare DNS plugin', s.certbot.cloudflare ? 'installed: wildcard certificates and servers without port 80 work' : 'for the DNS challenge (wildcards)', s.certbot.cloudflare || !s.certbot.installed ? '' : install('cloudflare', 'Install plugin'))}
        ${s.certbot.installed ? line(s.certbot.renew ? true : 'warn', 'Automatic renewal', s.certbot.renew ? esc(s.certbot.renew) : 'no certbot timer or cron job found', s.certbot.renew ? '' : install('renew', 'Add cron job')) : ''}
        ${line(n.streamModule ? true : 'warn', 'Stream module (TCP/UDP)', n.streamModule === 'dynamic' ? 'dynamic module' : n.streamModule ? 'available' : `not found in this ${esc(name)}`, n.streamModule || !n.installed || e === 'openresty' ? '' : install('stream', 'Install module'))}
        ${n.ready ? line(n.streamsEnabled ? true : n.otherStreamBlock ? 'warn' : 'off', 'Streams', n.streamsEnabled ? `on: ${esc(dir)}/stream/*.conf is included in a stream { } block` : n.otherStreamBlock ? 'the main config has its own stream { } block: add the include line inside it by hand' : 'off', n.streamsEnabled ? '' : '<button class="btn small" data-act="setup-streams">Switch on</button>') : ''}
        <p class="muted">Every change runs <code>${esc(test)}</code> before a reload.</p>
      </section>`;
    }
    if (e === 'caddy') html += this.caddySetupHtml(line);
    if (e === 'tunnel') html += `<section><h4>Cloudflare Tunnel</h4><p class="muted">The tunnel, its token and its public hostnames are in the <button class="linkish" data-act="goto-tunnel">Public hostnames</button> tab.</p></section>`;
    if (e === 'npm' && !this.foreignNpm()) {
      const d = s.docker;
      const npm = o.npm;
      html += `<section><h4>Nginx Proxy Manager</h4>
        ${line(d.installed, 'Docker', d.installed ? 'installed' : 'not installed', d.installed ? '' : install('docker', 'Install Docker'))}
        ${line(d.npm === 'running' ? true : d.npm ? 'warn' : 'off', `Container ${NPM_CONTAINER}`, d.npm ? `${esc(d.npm)}${d.npmPorts.length ? ` · ${d.npmPorts.map(esc).join(' ')}` : ''}` : 'not deployed', d.installed ? `<button class="btn small ${d.npm ? '' : 'primary'}" data-act="npm-deploy">${d.npm ? 'Re-deploy' : 'Deploy'}</button>` : '')}
        ${d.npm === 'running' ? line(npm?.reachable && o.settings.npmLoggedIn ? true : 'warn', 'Login', npm?.reachable === false ? `not reachable yet: ${esc(npm.error)}` : o.settings.npmLoggedIn ? `as ${esc(o.settings.npmEmail)}${npm?.version ? ` · NPM ${esc(npm.version)}` : ''}` : 'not logged in', `<button class="btn small ${o.settings.npmLoggedIn ? '' : 'primary'}" data-act="npm-login">${o.settings.npmLoggedIn ? 'Log in again' : 'Log in'}</button>`) : ''}
        <div class="px-inline">${field('Stream ports', input('npmPorts', o.settings.npmPorts.join(', '), 'placeholder="e.g. 5432/tcp, 53/udp"'), 'published by the container; re-deploy after a change')}<button class="btn small" data-act="save-ports">Save ports</button></div>
        <p class="muted">Deploy runs: <code>${o.commands.npmDeploy.map(esc).join('</code><br /><code>')}</code></p>
      </section>`;
    }
    if (e === 'npm' && this.foreignNpm() && this.ready()) {
      html += `<section><h4>Nginx Proxy Manager</h4>${line(true, 'Login', `as ${esc(o.settings.npmEmail)}${o.npm?.version ? ` · NPM ${esc(o.npm.version)}` : ''}`, '<button class="btn small" data-act="npm-reconnect">Log in again</button>')}</section>`;
    }
    if (this.isNginx() || e === 'npm' || (!e && o.settings.mode === 'native')) {
      html += `<section><h4>Certificates</h4>
        <div class="px-inline">${field("Let's Encrypt e-mail", input('email', o.settings.email, 'type="email" placeholder="you@example.com"'), 'for expiry notices')}
        ${field('Cloudflare API token', input('cloudflareToken', '', `type="password" placeholder="${o.settings.hasCloudflareToken ? 'saved (type to replace)' : 'Zone > DNS > Edit'}"`), 'for the DNS challenge; stored encrypted')}
        <button class="btn small" data-act="save-cert-settings">Save</button>${o.settings.hasCloudflareToken ? '<button class="btn small" data-act="forget-token">Forget token</button>' : ''}</div>
      </section>`;
    }
    return `${html}${this.installHtml()}</div>`;
  },

  /// Every engine detection found, with where it runs, its version, state and the owners of 80/443.
  foundHtml() {
    const d = this.detect;
    if (!d) return '';
    const chosen = this.target()?.id ?? d.chosen;
    const rows = (d.targets ?? [])
      .map((t) => {
        const where = t.place?.kind === 'container' ? `${esc(t.place.runtime)} container <b>${esc(t.place.name)}</b> <small class="muted">${esc(t.place.image)}</small>` : 'on the server';
        const facts = [t.version && esc(t.version), esc(t.state), (t.ports ?? []).length ? `ports ${t.ports.map(esc).join(', ')}` : ''].filter(Boolean).join(' · ');
        const action = t.id === chosen ? '<em class="px-inuse">in use</em>' : t.usable ? `<button class="btn small" data-target="${esc(t.id)}">Use this</button>` : '';
        return `<div class="px-found ${t.id === chosen ? 'active' : ''}"><span class="px-dot ${stateDot(t)}"></span><div class="px-found-main"><b>${esc(t.label)}</b> <span class="muted">${where}</span><div class="muted">${facts}${t.conf ? ` · <code>${esc(t.conf)}</code>` : ''}</div>${t.why ? `<div class="px-warn-text">${esc(t.why)}</div>` : ''}${(t.conflicts ?? []).length ? `<div class="px-warn-text">&#9888; wants the same port as ${t.conflicts.map(esc).join(', ')}</div>` : ''}</div>${action}</div>`;
      })
      .join('');
    const port = (p) => `<span>Port ${p}: ${d.ports?.[p] ? `<code>${esc(d.ports[p])}</code>` : '<span class="muted">free</span>'}</span>`;
    return `<section><div class="px-section-head"><h4>Found on this server</h4><button class="btn small" data-act="detect">Detect again</button></div>
      ${rows || `<p class="muted">${d.error ? esc(d.error) : 'No Nginx, OpenResty, Caddy, Nginx Proxy Manager or cloudflared was found. Install one below.'}</p>`}
      <p class="px-ports">${port('80')} ${port('443')}</p>
    </section>`;
  },

  installHtml() {
    const can = new Set(this.detect?.installable ?? []);
    const caddyNoDns = this.engine() === 'caddy' && this.overview?.engine && !this.overview.engine.cloudflare;
    const items = INSTALLS.filter(([key, , what]) => can.has(key) || (what === 'caddy-cloudflare' && caddyNoDns));
    if (!items.length) return '';
    return `<section><h4>Install</h4><div class="px-installs">${items
      .map(([, label, what, text]) => `<button type="button" class="px-install" data-install-engine="${what}"><b>${esc(label)}</b><span>${esc(text)}</span></button>`)
      .join('')}</div><p class="hint">Each install runs on the server as root, as a job you can follow here. Nothing that already runs is changed.</p></section>`;
  },

  caddySetupHtml(line) {
    const c = this.overview.engine;
    if (!c) return '<section><h4>Caddy</h4><p class="muted">Could not read Caddy.</p></section>';
    return `<section><h4>Caddy${this.target()?.place?.kind === 'container' ? ` <small class="muted">in ${esc(placeText(this.target()))}</small>` : ''}</h4>
      ${line(c.installed, 'Caddy', c.installed ? `${esc(c.version)} · ${c.running ? 'running' : 'not running'} · ${esc(c.conf)}` : 'not installed')}
      ${line(c.confExists ? (c.importLine ? 'warn' : true) : 'off', 'Neximus in the Caddyfile', c.confExists ? (c.importLine ? `Neximus adds one import line for ${esc(c.ourDir)} when you add the first host` : `new hosts go to ${esc(c.ourDir)}, imported by the Caddyfile`) : 'no Caddyfile yet: Neximus makes one with the first host')}
      ${line(c.cloudflare ? true : 'warn', 'Cloudflare DNS module', c.cloudflare ? 'caddy-dns/cloudflare is built in: the DNS challenge works (wildcards, no port 80)' : 'not in this caddy: needed for the Cloudflare DNS challenge', c.cloudflare ? '' : '<button class="btn small" data-install-engine="caddy-cloudflare">Install Caddy with Cloudflare DNS</button>')}
      ${(c.errors ?? []).map((er) => `<p class="px-warn">&#9888; ${esc(er)}</p>`).join('')}
      <p class="muted">Every change runs <code>caddy validate</code> before <code>caddy reload</code>; the files are put back when it fails.</p>
    </section>`;
  },

  npmConnectHtml() {
    const t = this.target();
    return `<section class="px-connect"><h4>Connect to Nginx Proxy Manager</h4>
      <p class="muted">Found <b>${esc(t.place.name)}</b> <small>(${esc(t.place.image)})</small>${t.version ? `, version ${esc(t.version)}` : ''}. Neximus drives it through its API over SSH with your NPM admin login; its hosts, certificates and access lists show and can be edited. The password is stored encrypted on this PC.</p>
      <div class="grid-2">${field('E-mail', input('connectEmail', this.overview.settings.npmEmail ?? '', 'type="email" autocomplete="username"'))}${field('Password', input('connectPassword', '', 'type="password" autocomplete="current-password"'))}</div>
      <div class="px-tactions"><button class="btn small primary" data-act="npm-connect">Connect</button><span class="form-error" id="px-connect-error"></span></div>
    </section>`;
  },

  // ----- log tab -----

  logHtml() {
    if (!this.ready()) return '<div class="empty">Finish the Setup tab first.</div>';
    const native = this.isNginx() || this.mode() === 'native';
    const name = ENGINE_LABEL[this.engine()] ?? 'nginx';
    const opts = native
      ? [['error', `${name} error.log`], ['access', `${name} access.log`], ['test', `${TEST_CMD[this.engine()] ?? 'nginx -t'} and status`], ['certbot', 'certbot log'], ...(this.data?.hosts ?? []).filter((h) => h.origin !== 'external').map((h) => [`host:${h.id}`, `host ${h.domains[0]}`])]
      : [['npm', 'Nginx Proxy Manager container']];
    return `<div class="px-logbar">${select('which', opts, this.log.which)} ${select('lines', [[100, '100 lines'], [200, '200 lines'], [500, '500 lines'], [2000, '2000 lines']], this.log.lines)} <button class="btn small" data-act="log-refresh" aria-label="Refresh">&#8635;</button></div><pre class="px-pre">${esc(this.log.text || 'Loading...')}</pre>`;
  },

  async loadLog() {
    try {
      const r = await request('GET', `${base()}/proxy/log?which=${encodeURIComponent(this.log.which)}&lines=${this.log.lines}`);
      this.log.text = r.text || '(empty)';
    } catch (err) {
      this.log.text = err.message;
    }
    if (this.tab === 'log') this.renderBody();
  },

  // ----- jobs (installs, deploy, certificates, tunnel) -----

  async confirmRun(title, command) {
    const r = await showText(title, `<p>Neximus runs this on the server as root:</p><pre class="px-pre">${esc(command)}</pre>`, [{ label: 'Run', value: 'run', kind: 'primary' }]);
    return r === 'run' || r?.button === 'run' || r?.value === 'run';
  },

  async confirm(title, html, label) {
    const r = await showText(title, html, [{ label, value: 'ok', kind: 'primary' }]);
    return r === 'ok' || r?.button === 'ok';
  },

  async follow(res, { onDone } = {}) {
    let job = res.job;
    this.jobs.set(job.id, job);
    this.renderNote();
    toast(`${job.title}: started`, 'ok');
    while (job.state === 'running') {
      await new Promise((r) => setTimeout(r, 1500));
      try {
        job = await request('GET', `/api/proxy/jobs/${job.id}`);
      } catch (err) {
        job = { ...job, state: 'failed', error: err.message };
      }
      this.jobs.set(job.id, job);
      this.renderNote();
    }
    this.jobs.delete(job.id);
    if (job.state === 'done') toast(`${job.title}: done`, 'ok');
    else toast(`${job.title}: ${job.error}`, 'error');
    if (job.output || job.state === 'failed') {
      await showText(job.title, `${job.state === 'failed' ? `<p class="form-error">${esc(job.error)}</p>` : ''}${job.output ? `<pre class="px-pre">${esc(job.output)}</pre>` : ''}`);
    }
    await this.refresh({ fresh: true });
    if (job.state === 'done') onDone?.(job);
  },

  async startJob(url, body) {
    try {
      await this.follow(await request('POST', url, body));
    } catch (err) {
      toast(err.message, 'error');
    }
  },

  async act(fn, okMessage) {
    try {
      const r = await fn();
      toast(r?.message || okMessage || 'Done.', 'ok');
      await this.refresh({ fresh: true });
      return r;
    } catch (err) {
      if (err.message.includes('\n')) await showText('Not changed', `<pre class="px-pre">${esc(err.message)}</pre>`);
      else toast(err.message, 'error');
      return null;
    }
  },

  async installEngine(what) {
    const item = INSTALLS.find((i) => i[2] === what);
    if (what === 'npm') return this.setupAction({ dataset: { act: 'npm-deploy' } });
    if (what === 'nginx' && this.overview?.server.installs.nginx) {
      if (!(await this.confirmRun('Install nginx', this.overview.server.installs.nginx))) return;
    } else if (!(await this.confirm(`Install ${item?.[1] ?? what}`, `<p>Neximus installs <b>${esc(item?.[1] ?? what)}</b> on the server as root: ${esc(item?.[3] ?? '')}.</p>${what === 'caddy-cloudflare' ? "<p class=\"muted\">The caddy binary is replaced by Caddy's official build with the caddy-dns/cloudflare module; the saved Cloudflare token goes into its service environment.</p>" : ''}<p class="muted">The job's output shows here when it ends.</p>`, 'Install'))) return;
    await this.startJob(`${base()}/proxy/install/${what}`);
  },

  async setupAction(el) {
    const act = el.dataset.act;
    const o = this.overview;
    const panel = $('px-body');
    if (el.dataset.target) return this.useTarget(el.dataset.target);
    if (el.dataset.installEngine) return this.installEngine(el.dataset.installEngine);
    if (el.dataset.install) {
      const what = el.dataset.install;
      if (!(await this.confirmRun(`Install ${what}`, o.server.installs[what]))) return;
      return this.startJob(`${base()}/proxy/install/${what}`);
    }
    if (act === 'detect') return this.refresh({ fresh: true });
    if (act === 'goto-tunnel') {
      this.tab = 'tunnel';
      return this.render();
    }
    if (act === 'setup') {
      const n = o.server.nginx;
      const name = ENGINE_LABEL[this.engine()] ?? 'nginx';
      const dir = `${(n.conf || '/etc/nginx/nginx.conf').replace(/\/[^/]*$/, '')}/neximus`;
      if (!(await this.confirm(`Set up Neximus in ${name}`, `<p>Neximus adds one file with one include line to <code>${esc(n.includeFile || `${n.includeDir}/neximus.conf`)}</code> and its own folder <code>${esc(dir)}</code> (snippets, hosts, streams, access lists). Nothing else in your config is changed. It is tested with <code>${esc(TEST_CMD[this.engine()] ?? 'nginx -t')}</code> before ${esc(name)} reloads.</p>`, 'Set up'))) return;
      return this.act(() => request('POST', `${base()}/proxy/setup`));
    }
    if (act === 'setup-streams') {
      const n = o.server.nginx;
      if (!(await this.confirm('Switch streams on', `<p>TCP/UDP streams live in nginx's <code>stream { }</code> context, at the top level of <code>${esc(n.conf)}</code>, so this once adds a marked block at its end:</p><pre class="px-pre">${esc(`# neximus-stream-begin ...\nstream {\n    include .../neximus/stream/*.conf;\n}\n# neximus-stream-end`)}</pre><p>It is tested first; if the test fails (e.g. no stream module), the file is put back as it was.</p>`, 'Switch on'))) return;
      return this.act(() => request('POST', `${base()}/proxy/streams`));
    }
    if (act === 'npm-deploy') {
      const docker = o.server.docker;
      if (!docker.installed) return toast('Docker is not installed on this server. Install it first.', 'error');
      const warn = o.server.nginx.running ? '<p class="form-error">A native nginx is running here and holds ports 80/443: stop it first, or the container cannot start.</p>' : '';
      if (!(await this.confirm(docker.npm ? 'Re-deploy Nginx Proxy Manager' : 'Deploy Nginx Proxy Manager', `${warn}<p>Neximus runs this on the server as root. Hosts, certificates and the login are kept in <code>/opt/neximus-npm</code>, so a re-deploy keeps them.</p><pre class="px-pre">${esc(o.commands.npmDeploy.join('\n'))}</pre><p class="muted">The admin port 81 is published on 127.0.0.1 only. Neximus reaches it through SSH.</p>`, 'Deploy'))) return;
      try {
        await this.follow(await request('POST', `${base()}/proxy/npm/deploy`), { onDone: () => setTimeout(() => this.npmLogin(), 4000) });
      } catch (err) {
        toast(err.message, 'error');
      }
      return;
    }
    if (act === 'npm-login') return this.npmLogin();
    if (act === 'npm-reconnect') return this.openDialog('npm-connect');
    if (act === 'npm-connect') return this.npmConnect(panel.querySelector('[name=connectEmail]').value, panel.querySelector('[name=connectPassword]').value, $('px-connect-error'), el);
    if (act === 'save-ports') return this.act(() => request('PUT', `${base()}/proxy/settings`, { npmPorts: panel.querySelector('[name=npmPorts]').value }), 'Stream ports saved. Re-deploy to publish them.');
    if (act === 'save-cert-settings') {
      const body = { email: panel.querySelector('[name=email]').value };
      const token = panel.querySelector('[name=cloudflareToken]').value.trim();
      if (token) body.cloudflareToken = token;
      return this.act(() => request('PUT', `${base()}/proxy/settings`, body), 'Saved.');
    }
    if (act === 'forget-token') return this.act(() => request('PUT', `${base()}/proxy/settings`, { cloudflareToken: '' }), 'Token forgotten.');
    if (act === 'tunnel-token') {
      const token = panel.querySelector('[name=cfToken]').value.trim();
      if (!token) return toast('Paste the token first.', 'error');
      el.disabled = true;
      try {
        const r = await request('PUT', `${base()}/proxy/tunnel/token`, { token });
        this.zones = null;
        toast(`Token saved${r.zones?.length ? `: ${r.zones.length} domain${r.zones.length === 1 ? '' : 's'}` : ''}.`, 'ok');
        await this.refresh();
      } catch (err) {
        toast(err.message, 'error');
      } finally {
        el.disabled = false;
      }
      return;
    }
    if (act === 'tunnel-setup') {
      const t = this.tunnel?.tunnel;
      const r = await showText(t ? 'Start the tunnel' : 'Set up Cloudflare Tunnel', `<p>${t ? `Neximus installs cloudflared when needed and starts it for the tunnel <b>${esc(t.name || t.id)}</b>.` : 'Neximus creates a tunnel in your Cloudflare account (or adopts the one the Remote Access menu made for this server: never two), installs cloudflared on the server as a service and starts it.'}</p>${this.tunnel?.token ? '' : '<p class="form-error">Save a Cloudflare API token first: it is needed to create the tunnel.</p>'}`, t ? [{ label: 'Start', value: 'ok', kind: 'primary' }] : [{ label: 'Set up', value: 'ok', kind: 'primary' }]);
      if (r?.button !== 'ok' && r !== 'ok') return;
      return this.startJob(`${base()}/proxy/tunnel/setup`, {});
    }
  },

  async npmConnect(email, password, errorEl, button) {
    if (errorEl) errorEl.textContent = '';
    if (button) button.disabled = true;
    try {
      const res = await request('POST', `${base()}/proxy/npm/connect`, { email, password, target: this.target()?.id ?? '' });
      if (!res.ok) {
        // NPM's default login must be replaced first: the login dialog asks for the new e-mail and password
        this.openDialog('npm-login', null, { error: res.message, email });
        return false;
      }
      toast(`Connected as ${res.email}`, 'ok');
      this.tab = 'proxy';
      await this.refresh({ fresh: true });
      return true;
    } catch (err) {
      if (errorEl) errorEl.textContent = err.message;
      else throw err;
      return false;
    } finally {
      if (button) button.disabled = false;
    }
  },

  // ----- Cloudflare zones (the domain picker) -----

  async loadZones(force = false) {
    if (this.zones && !force && !this.zones.loading) return this.zones;
    if (this.zones?.loading && !force) return this.zones.promise;
    const promise = request('GET', '/api/cloudflare/zones')
      .then((r) => (this.zones = { list: r.zones ?? [] }))
      .catch((err) => (this.zones = { list: [], error: err.message }));
    this.zones = { loading: true, list: [], promise };
    return promise;
  },

  /// The zone of a hostname ("app.example.com" -> example.com) and the subdomain in it.
  splitHost(hostname) {
    const h = (hostname ?? '').toLowerCase().replace(/^\*\./, '');
    const zone = (this.zones?.list ?? []).filter((z) => h === z.name || h.endsWith(`.${z.name}`)).sort((a, b) => b.name.length - a.name.length)[0];
    if (!zone) return null;
    return { zone, subdomain: h === zone.name ? '' : h.slice(0, -zone.name.length - 1) };
  },

  /// Subdomain + domain picker + live preview; `p` prefixes the field names.
  zonePickerHtml(p, value = {}) {
    return `<div class="px-zone" data-zone-picker="${p}">
      <div class="px-zone-row">${field('Subdomain', input(`${p}subdomain`, value.subdomain ?? '', 'placeholder="app" autocapitalize="off"'), 'empty = the domain itself')}<span class="px-zone-dot">.</span>${field('Domain', `<select name="${p}zone" data-zone-value="${esc(value.zoneId ?? '')}" data-zone-name="${esc(value.zone ?? '')}"><option value="">Loading your domains...</option></select>`)}</div>
      <div class="px-zone-fallback" hidden>${field('Full hostname', input(`${p}hostname`, value.hostname ?? '', 'placeholder="app.example.com" autocapitalize="off"'), 'without a token the domains cannot be listed')}</div>
      <p class="px-preview">Full hostname: <code data-preview="${p}">-</code></p>
      <p class="hint px-zone-hint" hidden></p>
      <label class="check px-overwrite" data-overwrite="${p}" hidden><input type="checkbox" name="${p}overwriteDns" /><span>Replace the DNS record</span></label>
    </div>`;
  },

  /// Fills the domain selects of the dialog once the zones are known (and prefills from the host's first domain).
  async fillZones() {
    const f = $('px-fields');
    if (!f.querySelector('[data-zone-picker]')) return;
    const z = await this.loadZones();
    for (const box of f.querySelectorAll('[data-zone-picker]')) {
      const p = box.dataset.zonePicker;
      const sel = box.querySelector(`[name="${p}zone"]`);
      const hint = box.querySelector('.px-zone-hint');
      if (z.error || !z.list.length) {
        sel.innerHTML = '<option value="">No domains</option>';
        box.querySelector('.px-zone-row').hidden = true;
        box.querySelector('.px-zone-fallback').hidden = false;
        box.querySelector('.px-preview').hidden = true;
        hint.hidden = false;
        hint.innerHTML = z.error ? `${esc(z.error)} <button type="button" class="linkish" data-act="zones-retry">Try again</button>` : 'The token sees no domains. Add the Zone &rsaquo; DNS &rsaquo; Edit permission for your domains.';
        const fb = box.querySelector(`[name="${p}hostname"]`);
        if (!fb.value) fb.value = this.dialogFirstDomain() ?? '';
      } else {
        box.querySelector('.px-zone-row').hidden = false;
        box.querySelector('.px-zone-fallback').hidden = true;
        box.querySelector('.px-preview').hidden = false;
        hint.hidden = true;
        let want = sel.value || sel.dataset.zoneValue || z.list.find((x) => x.name === sel.dataset.zoneName)?.id || '';
        const subEl = box.querySelector(`[name="${p}subdomain"]`);
        if (!want) {
          // prefill from the host's first domain when it is in one of the zones
          const split = this.splitHost(this.dialogFirstDomain());
          if (split) {
            want = split.zone.id;
            if (!subEl.value) subEl.value = split.subdomain;
          }
        }
        sel.innerHTML = `${want ? '' : '<option value="">Pick a domain</option>'}${z.list.map((x) => `<option value="${esc(x.id)}" data-name="${esc(x.name)}" ${x.id === want ? 'selected' : ''}>${esc(x.name)}</option>`).join('')}`;
      }
      this.syncPreview(p);
    }
  },

  dialogFirstDomain() {
    const item = this.dialog?.item;
    const typed = $('px-fields').querySelector('[name=domains]')?.value ?? '';
    return typed.split(/[\s,]+/).filter(Boolean)[0] ?? item?.domains?.[0] ?? (item?.raw ? (item.raw.match(/server_name\s+([^\s;]+)/)?.[1] ?? null) : null);
  },

  zoneValue(p) {
    const f = $('px-fields');
    const sel = f.querySelector(`[name="${p}zone"]`);
    const fallback = f.querySelector(`[data-zone-picker="${p}"] .px-zone-fallback`);
    const sub = (f.querySelector(`[name="${p}subdomain"]`)?.value ?? '').trim().toLowerCase().replace(/^\.+|\.+$/g, '');
    if (!sel || (fallback && !fallback.hidden)) {
      const hostname = (f.querySelector(`[name="${p}hostname"]`)?.value ?? '').trim().toLowerCase();
      return { zoneId: '', zone: '', subdomain: '', hostname };
    }
    const opt = sel.selectedOptions[0];
    const zone = opt?.dataset.name ?? '';
    return { zoneId: sel.value, zone, subdomain: sub, hostname: zone ? (sub ? `${sub}.${zone}` : zone) : '' };
  },

  syncPreview(p) {
    const el = $('px-fields').querySelector(`[data-preview="${p}"]`);
    if (!el) return;
    const v = this.zoneValue(p);
    el.textContent = v.hostname || '-';
  },

  // ----- dialogs -----

  /// opts: { raw (edit an external block as text), error, overwrite (show "Replace the DNS record"), email }
  openDialog(kind, item = null, opts = {}) {
    const raw = Boolean(item && item.origin === 'external' && (item.editable === 'raw' || item.readonly || opts.raw));
    this.dialog = { kind, item, raw, section: 'details' };
    const isNew = !item;
    const titles = { cert: 'New certificate', 'npm-login': 'Log in to Nginx Proxy Manager', 'npm-connect': 'Connect to Nginx Proxy Manager' };
    $('px-dialog-title').textContent = titles[kind] ?? `${item?.readonly ? 'View' : isNew ? 'New' : 'Edit'} ${item?.origin === 'external' ? 'existing ' : ''}${KIND_LABEL[kind]}`;
    $('px-error').textContent = opts.error ?? '';
    $('px-fields').innerHTML = raw ? this.rawHtml(kind, item) : this.formHtml(kind, item ?? {}, opts);
    const sections = [...$('px-fields').querySelectorAll('[data-section]')];
    $('px-dtabs').innerHTML = sections.length > 1 ? sections.map((s) => `<button type="button" class="dtab ${s.dataset.section === 'details' ? 'active' : ''}" data-section="${s.dataset.section}">${esc(s.dataset.label)}</button>`).join('') : '';
    this.showSection(opts.overwrite && kind !== 'tunnel' ? 'tunnel' : 'details');
    $('px-save').textContent = kind === 'cert' ? (this.engine() === 'caddy' ? 'Upload' : 'Create') : kind === 'npm-login' ? 'Log in' : kind === 'npm-connect' ? 'Connect' : 'Save';
    $('px-save').hidden = Boolean(item?.readonly);
    if (!$('px-dialog').open) $('px-dialog').showModal();
    // configuration and Lua get the code editor (highlighting, search); textarea.value keeps working
    const lang = this.engine() === 'caddy' ? 'text' : 'nginx';
    for (const t of $('px-fields').querySelectorAll('textarea[name="snippet"], textarea[name="raw"]')) upgradeTextarea(t, { language: lang, lineNumbers: true });
    for (const t of $('px-fields').querySelectorAll('textarea[data-lua]')) upgradeTextarea(t, { language: 'lua', lineNumbers: true });
    this.syncTunnelFields();
    this.syncCaddyTls();
    if (opts.overwrite) for (const o of $('px-fields').querySelectorAll('[data-overwrite]')) o.hidden = false;
    this.fillZones();
    if (!opts.overwrite) $('px-fields').querySelector('input:not([type=checkbox]):not([type=radio]), textarea, select')?.focus();
  },

  showSection(name) {
    for (const s of $('px-fields').querySelectorAll('[data-section]')) s.hidden = s.dataset.section !== name;
    for (const b of $('px-dtabs').querySelectorAll('[data-section]')) b.classList.toggle('active', b.dataset.section === name);
  },

  certOptions(value) {
    const certs = (this.data?.certificates ?? []).filter((c) => !c.id.startsWith('caddy:'));
    return [['', 'None (HTTP only)'], ...certs.map((c) => [c.id, `${c.name}  (${c.domains.slice(0, 3).join(', ')}${c.domains.length > 3 ? ', ...' : ''}${c.expires ? ` · ${days(c.expires)} d` : ''})`])].concat(value && !certs.some((c) => c.id === value) ? [[value, `${value} (missing)`]] : []);
  },

  /// An external block edited as its own text, with a dry run ("Check").
  rawHtml(kind, it) {
    const e = this.engine();
    const ro = it.readonly;
    const test = TEST_CMD[e] ?? 'the engine test';
    return `<div data-section="details" data-label="Text">
      <p class="hint">${ro ? `<b>Read-only:</b> ${esc(it.why || 'this block can only be shown')}<br />` : ''}Block ${Number(it.blockIndex ?? 0) + 1} of <code>${esc(it.file ?? '')}</code>${it.line ? `, line ${esc(it.line)}` : ''}. ${ro ? '' : `Saving replaces exactly this block: the file is backed up, <code>${esc(test)}</code> runs, and ${esc(ENGINE_LABEL[e] ?? '')} reloads only when it passes; otherwise the backup comes back.`}</p>
      <textarea name="raw" rows="16" spellcheck="false" ${ro ? 'readonly' : ''}>${esc(it.raw ?? '')}</textarea>
      ${ro ? '' : `<div class="px-checkbar"><button type="button" class="btn small" data-act="raw-check">Check</button><span class="muted">a dry run of <code>${esc(test)}</code> with this text; nothing is reloaded</span></div>`}
      <pre class="px-pre px-check-out" id="px-check-out" hidden></pre>
      ${!ro && it.editable === 'form' ? '<p class="hint"><button type="button" class="linkish" data-act="as-form">Back to the form</button></p>' : ''}
    </div>${ro || !HOST_KINDS.includes(kind) ? '' : this.tunnelSection(it)}`;
  },

  /// The "Also through Cloudflare Tunnel" option of a host of another engine.
  tunnelSection(it) {
    const t = it.tunnel ?? {};
    const engine = ENGINE_LABEL[this.engine()] ?? 'the proxy';
    return `<div data-section="tunnel" data-label="Cloudflare Tunnel">
      <label class="check px-big-check"><input type="checkbox" name="tunnelOn" ${t.on ? 'checked' : ''} /><span>Also through Cloudflare Tunnel</span></label>
      <p class="hint">The hostname reaches ${esc(engine)} through this server's tunnel (port 80, or 443 when the host has SSL), so ports 80/443 need not be open. Neximus adds the DNS record (a proxied CNAME to the tunnel). Set the tunnel up with the Cloudflare Tunnel engine or the Remote Access menu.</p>
      <div data-tunnel-fields>${this.zonePickerHtml('t-', t)}</div>
    </div>`;
  },

  luaSection(kind, it) {
    const lua = it.lua ?? {};
    return `<div data-section="lua" data-label="Lua">
      <p class="hint">OpenResty runs these Lua blocks at each phase of a request (<code>*_by_lua_block { ... }</code>). Leave a phase empty to skip it.${kind === 'dead' ? '' : ' <b>Content</b> replaces what a host serves, so it is only offered on 404 hosts.'}</p>
      ${LUA_PHASES.filter(([k]) => k !== 'content' || kind === 'dead')
        .map(([k, label, dir]) => `<details class="px-lua" ${lua[k] ? 'open' : ''}><summary><b>${label}</b> <code>${dir}</code>${lua[k] ? ' <small class="muted">set</small>' : ''}</summary><textarea name="lua-${k}" data-lua rows="6" spellcheck="false" placeholder="-- Lua">${esc(lua[k] ?? '')}</textarea></details>`)
        .join('')}
    </div>`;
  },

  caddySslSection(it) {
    const custom = (this.data?.certificates ?? []).filter((c) => c.id.startsWith('custom:'));
    const tls = it.tls || (it.certificate ? 'custom' : 'auto');
    const noDns = this.overview?.engine && !this.overview.engine.cloudflare;
    return `<div data-section="ssl" data-label="HTTPS">
      ${field('HTTPS', select('tls', CADDY_TLS, tls))}
      <div data-tls="email">${field('E-mail', input('tlsEmail', it.tlsEmail ?? this.overview?.settings.email ?? '', 'type="email" placeholder="you@example.com"'), 'the CA sends expiry notices here')}</div>
      <div data-tls="dns"><p class="hint">Uses the saved Cloudflare token (Tunnel tab or Remote Access). ${noDns ? '<span class="form-error">This caddy has no Cloudflare DNS module.</span> <button type="button" class="linkish" data-act="install-caddy-cf">Install Caddy with Cloudflare DNS</button>' : 'Wildcards (*.example.com) work.'}</p></div>
      <div data-tls="custom">${field('Certificate', select('certificate', [['', custom.length ? 'Pick one' : 'No uploaded certificate yet'], ...custom.map((c) => [c.id, `${c.name} (${c.domains.slice(0, 3).join(', ')})`])], it.certificate ?? ''), 'upload one in the Certificates tab')}</div>
      <div data-tls="files" class="grid-2">${field('Certificate file', input('tlsCert', it.tlsCert ?? '', 'placeholder="/etc/ssl/site/fullchain.pem"'))}${field('Key file', input('tlsKey', it.tlsKey ?? '', 'placeholder="/etc/ssl/site/privkey.pem"'))}</div>
      <div class="px-checks" data-tls="auto internal email dns custom files">${checkbox('hsts', 'HSTS', it.hsts, 'Browsers only use HTTPS for this domain for a long time. Hard to undo!')}${checkbox('hstsSubdomains', 'HSTS for subdomains', it.hstsSubdomains)}</div>
      <p class="hint">Caddy redirects HTTP to HTTPS and speaks HTTP/2 by itself.</p>
    </div>`;
  },

  syncCaddyTls() {
    const sel = $('px-fields').querySelector('select[name=tls]');
    if (!sel) return;
    for (const el of $('px-fields').querySelectorAll('[data-tls]')) el.hidden = !el.dataset.tls.split(' ').includes(sel.value);
  },

  syncTunnelFields() {
    const on = $('px-fields').querySelector('[name=tunnelOn]');
    const box = $('px-fields').querySelector('[data-tunnel-fields]');
    if (on && box) box.hidden = !on.checked;
  },

  formHtml(kind, it, opts = {}) {
    const e = this.engine();
    const caddy = e === 'caddy';
    const ext = it.origin === 'external';
    // an external nginx block in the form: only what form_edit changes (names and the kind's own directive)
    const slim = ext && this.isNginx();
    const sslSection = () =>
      caddy
        ? this.caddySslSection(it)
        : `<div data-section="ssl" data-label="SSL">
      ${field('Certificate', select('certificate', this.certOptions(it.certificate), it.certificate ?? ''), '<button type="button" class="linkish" data-act="new-cert-for">request a new one for these domains</button>')}
      <div class="px-checks">${checkbox('forceSsl', 'Force HTTPS', it.forceSsl ?? true)}${checkbox('http2', 'HTTP/2', it.http2 ?? true)}${checkbox('hsts', 'HSTS', it.hsts, 'Browsers only use HTTPS for this domain for 2 years. Hard to undo!')}${checkbox('hstsSubdomains', 'HSTS for subdomains', it.hstsSubdomains)}</div>
      <p class="hint">Without a certificate the host answers on port 80 only. Certificates come from the Certificates tab: Let's Encrypt (HTTP or Cloudflare DNS) or your own.</p>
    </div>`;
    const advanced = () => `<div data-section="advanced" data-label="Advanced">
      ${field(caddy ? 'Custom Caddy directives' : 'Custom nginx configuration', `<textarea name="snippet" rows="8" spellcheck="false" placeholder="${caddy ? 'encode gzip' : 'client_max_body_size 100m;'}">${esc(it.snippet ?? '')}</textarea>`)}
      <p class="hint warn-hint">${caddy ? 'These lines go into the site block as they are; caddy validate checks them' : 'These lines go into the server block as they are. Braces must be balanced; the engine test checks the rest'}, and a failing test changes nothing. Only add what you understand.</p>
    </div>`;
    const extras = (k) => (slim ? `${this.tunnelSection(it)}` : `${sslSection()}${e === 'openresty' ? this.luaSection(k, it) : ''}${this.tunnelSection(it)}${advanced()}`);
    const extNote = ext ? `<p class="hint">Existing block in <code>${esc(it.file ?? '')}</code>${it.line ? `, line ${esc(it.line)}` : ''}. ${slim ? 'The form changes only the names and the target; everything else in the block stays as it is.' : ''} <button type="button" class="linkish" data-act="as-text">Edit as text instead</button></p>` : '';
    const domains = field('Domain names', `<textarea name="domains" rows="2" spellcheck="false" placeholder="example.com, www.example.com">${esc((it.domains ?? []).join(', '))}</textarea>`, 'comma or space separated; *.example.com needs a DNS certificate');
    const enabled = ext ? '' : checkbox('enabled', 'On', it.enabled ?? true);
    if (kind === 'proxy') {
      const lists = this.data?.accessLists ?? [];
      const listValue = (a) => (e === 'npm' ? `npm:${a.id}` : a.id);
      const checks = caddy
        ? `${checkbox('hostHeader', 'Send the upstream address as Host', it.hostHeader, 'For upstreams that only answer to their own name (header_up Host {upstream_hostport}). Off: the original Host header is passed, as Caddy does by default')}${checkbox('insecureSkipVerify', 'Skip TLS verification (https upstream)', it.insecureSkipVerify, 'For an upstream with a self-signed certificate')}`
        : slim
          ? ''
          : `${checkbox('websockets', 'Websockets', it.websockets ?? true)}${checkbox('blockExploits', 'Block common exploits', it.blockExploits ?? true)}`;
      return `<div data-section="details" data-label="Details">
        ${extNote}${domains}
        <div class="grid-3">${field('Scheme', select('scheme', [['http', 'http'], ['https', 'https']], it.scheme ?? 'http'))}${field('Forward host / IP', input('forwardHost', it.forwardHost ?? '', 'placeholder="127.0.0.1"'))}${field('Forward port', input('forwardPort', it.forwardPort ?? '', 'type="number" min="1" max="65535" placeholder="3000"'))}</div>
        ${slim ? '' : field('Access list', select('accessList', [['', 'Public (no access list)'], ...lists.map((a) => [listValue(a), a.name || 'basic auth'])], it.accessList ?? ''))}
        <div class="px-checks">${checks}${enabled}</div>
      </div>
      ${slim ? '' : `<div data-section="locations" data-label="Custom locations">
        <p class="hint">Send a path to another place, e.g. <code>/api/</code> to <code>127.0.0.1:8080</code>.</p>
        <div id="px-locations">${(it.locations ?? []).map((l) => this.locationRow(l)).join('')}</div>
        <button type="button" class="btn small" data-act="add-location">+ Location</button>
      </div>`}
      ${extras('proxy')}`;
    }
    if (kind === 'redirect') {
      return `<div data-section="details" data-label="Details">
        ${extNote}${domains}
        <div class="grid-3">${field('Scheme', select('redirectScheme', [['auto', 'auto (same as the request)'], ['https', 'https'], ['http', 'http']], it.redirectScheme ?? 'auto'))}${field('Redirect to', input('redirectTo', it.redirectTo ?? '', 'placeholder="new.example.com/path"'))}${field('Code', select('code', [[301, '301 permanent'], [302, '302 temporary'], [307, '307 temporary (keeps method)'], [308, '308 permanent (keeps method)']], it.code ?? 301))}</div>
        <div class="px-checks">${checkbox('preservePath', 'Keep the path', it.preservePath ?? true, 'example.com/a?b goes to new.example.com/a?b')}${caddy || slim ? '' : checkbox('blockExploits', 'Block common exploits', it.blockExploits)}${enabled}</div>
      </div>${extras('redirect')}`;
    }
    if (kind === 'static') {
      return `<div data-section="details" data-label="Details">
        ${extNote}${domains}
        <div class="grid-2">${field('Folder (root)', input('root', it.root ?? '', 'placeholder="/var/www/site"'), 'an absolute path on the server')}${field('Index files', input('index', it.index ?? 'index.html', 'placeholder="index.html index.htm"'), 'separated by spaces')}</div>
        <p class="hint">${caddy ? 'Caddy serves the folder with <code>file_server</code>.' : `Files are served from the folder; missing ones answer 404 (<code>try_files $uri $uri/ =404</code>).${this.target()?.place?.kind === 'container' ? ' The path is the one inside the container.' : ''}`}</p>
        <div class="px-checks">${enabled}</div>
      </div>${extras('static')}`;
    }
    if (kind === 'dead') {
      return `<div data-section="details" data-label="Details">${extNote}${domains}<p class="hint">These domains answer 404 Not Found (handy for domains that point here but should not show anything).${e === 'openresty' && !slim ? ' With Lua content (Lua tab) they answer what the Lua says instead.' : ''}</p><div class="px-checks">${enabled}</div></div>${extras('dead')}`;
    }
    if (kind === 'tunnel') {
      return `<div data-section="details" data-label="Hostname">
        ${this.zonePickerHtml('', { ...(it.tunnel ?? {}), hostname: it.domains?.[0] ?? '' })}
        <div class="grid-3">${field('Scheme', select('scheme', [['http', 'http'], ['https', 'https']], it.scheme ?? 'http'))}${field('Service host', input('forwardHost', it.forwardHost ?? 'localhost', 'placeholder="localhost"'))}${field('Port', input('forwardPort', it.forwardPort ?? '', 'type="number" min="1" max="65535" placeholder="3000"'))}</div>
        ${field('Path', input('path', it.path ?? '', 'placeholder="(all paths)"'), 'optional; a regular expression such as ^/api')}
        <div class="px-checks">${checkbox('enabled', 'On', it.enabled ?? true)}</div>
        <p class="hint">The hostname goes straight to the app through the tunnel; no web server is needed. Neximus adds the DNS record (a proxied CNAME to the tunnel).</p>
      </div>
      <div data-section="origin" data-label="Origin settings">
        <div class="px-checks">${checkbox('noTLSVerify', 'No TLS verify', it.noTLSVerify, 'For an https service with a self-signed certificate')}</div>
        <div class="grid-2">${field('HTTP Host header', input('httpHostHeader', it.httpHostHeader ?? '', 'placeholder="(the hostname)"'))}${field('Origin server name (SNI)', input('originServerName', it.originServerName ?? '', 'placeholder="(the hostname)"'))}</div>
      </div>`;
    }
    if (kind === 'stream') {
      return `<div data-section="details" data-label="Details">
        <div class="grid-3">${field('Incoming port', input('port', it.port ?? '', 'type="number" min="1" max="65535" placeholder="5432"'))}${field('Forward host / IP', input('forwardHost', it.forwardHost ?? '', 'placeholder="10.0.0.5"'))}${field('Forward port', input('forwardPort', it.forwardPort ?? '', 'type="number" min="1" max="65535"'))}</div>
        <div class="px-checks">${checkbox('tcp', 'TCP', it.tcp ?? true)}${checkbox('udp', 'UDP', it.udp)}${checkbox('enabled', 'On', it.enabled ?? true)}</div>
        <p class="hint">Raw TCP/UDP forwarding (databases, game servers, ...). The port must be open in the firewall.</p>
      </div>`;
    }
    if (kind === 'access') {
      return `<div data-section="details" data-label="Details">
        ${it.host ? '<p class="hint">The basic_auth of an existing site block: its users can be changed here.</p>' : field('Name', input('name', it.name ?? '', 'placeholder="Team"'))}
        <div class="px-checks">${checkbox('satisfyAny', 'Either a login or an allowed IP is enough', it.satisfyAny, 'Off: an allowed IP AND a login are both needed (when both are set)')}${checkbox('passAuth', 'Pass the login on to the app', it.passAuth, 'Off: the Authorization header is removed before the request reaches the app')}</div>
      </div>
      <div data-section="users" data-label="Users">
        <p class="hint">HTTP basic auth. Leave a password empty to keep the saved one.</p>
        <div id="px-users">${(it.users ?? []).map((u) => this.userRow(u)).join('')}</div>
        <button type="button" class="btn small" data-act="add-user">+ User</button>
      </div>
      <div data-section="clients" data-label="IP rules">
        <p class="hint">Checked in order. When there is an "allow" rule, every other address is denied at the end.</p>
        <div id="px-clients">${(it.clients ?? []).map((c) => this.clientRow(c)).join('')}</div>
        <button type="button" class="btn small" data-act="add-client">+ Rule</button>
      </div>`;
    }
    if (kind === 'cert') {
      const hasToken = this.overview?.settings.hasCloudflareToken;
      if (caddy) {
        return `<div data-section="details" data-label="Details">
          <input type="hidden" name="type" value="custom" />
          <p class="hint">Caddy gets its own certificates. Upload one here to use it in a host's HTTPS tab ("Uploaded certificate").</p>
          ${field('Name', input('name', '', 'placeholder="my-cert"'))}
          ${field('Certificate (PEM, with the chain)', '<textarea name="cert" rows="5" spellcheck="false" placeholder="-----BEGIN CERTIFICATE-----"></textarea>')}
          ${field('Private key (PEM)', '<textarea name="key" rows="5" spellcheck="false" placeholder="-----BEGIN PRIVATE KEY-----"></textarea>', 'sent over SSH, readable by caddy only')}
        </div>`;
      }
      return `<div data-section="details" data-label="Details">
        <div class="px-checks px-radios">
          <label class="check"><input type="radio" name="type" value="http" ${it.type !== 'dns' && it.type !== 'custom' ? 'checked' : ''} /><span>Let's Encrypt (HTTP)</span></label>
          <label class="check"><input type="radio" name="type" value="dns" ${it.type === 'dns' ? 'checked' : ''} /><span>Let's Encrypt (Cloudflare DNS)</span></label>
          <label class="check"><input type="radio" name="type" value="custom" ${it.type === 'custom' ? 'checked' : ''} /><span>Upload my own</span></label>
        </div>
        <div data-for="http dns">${field('Domain names', `<textarea name="domains" rows="2" spellcheck="false" placeholder="example.com, www.example.com">${esc((it.domains ?? []).join(', '))}</textarea>`)}
        ${field('E-mail', input('email', this.overview?.settings.email ?? '', 'type="email"'), "Let's Encrypt sends expiry notices here")}</div>
        <p class="hint" data-for="http">The domains must already point to this server, and port 80 must be reachable from the internet.</p>
        <p class="hint" data-for="dns">${hasToken ? 'Uses the saved Cloudflare token. Wildcards (*.example.com) work.' : '<span class="form-error">Save a Cloudflare API token in the Setup tab first.</span>'}</p>
        <div data-for="custom">${field('Name', input('name', '', 'placeholder="my-cert"'))}
        ${field('Certificate (PEM, with the chain)', '<textarea name="cert" rows="5" spellcheck="false" placeholder="-----BEGIN CERTIFICATE-----"></textarea>')}
        ${field('Private key (PEM)', '<textarea name="key" rows="5" spellcheck="false" placeholder="-----BEGIN PRIVATE KEY-----"></textarea>', 'sent over SSH, stored 0600 on the server')}</div>
      </div>`;
    }
    if (kind === 'npm-login') {
      const s = this.overview?.settings;
      const foreign = this.foreignNpm();
      return `<div data-section="details" data-label="Login">
        <p class="hint">${foreign ? 'This Nginx Proxy Manager still has its default login, which must be replaced first. Type the current login and the new e-mail and password: Neximus changes them and saves the new ones (encrypted).' : 'A fresh Nginx Proxy Manager has a well-known default login (admin@example.com / changeme) or none at all: Neximus then sets the new e-mail and password below right away. The password is stored encrypted on this PC.'}</p>
        <div class="grid-2">${field('E-mail', input('email', opts.email ?? s?.npmEmail ?? '', `type="email" placeholder="${foreign ? 'admin@example.com' : 'leave empty on first run'}"`))}${field('Password', input('password', '', `type="password" placeholder="${foreign ? 'changeme' : 'leave empty on first run'}"`))}</div>
        <div class="grid-2">${field('New e-mail', input('newEmail', '', 'type="email"'), 'first run only')}${field('New password', input('newPassword', '', 'type="password" minlength="8"'), 'first run only, 8+ characters')}</div>
      </div>`;
    }
    if (kind === 'npm-connect') {
      const s = this.overview?.settings;
      return `<div data-section="details" data-label="Login">
        <p class="hint">The admin login of this Nginx Proxy Manager. The password is stored encrypted on this PC.</p>
        <div class="grid-2">${field('E-mail', input('email', s?.npmEmail ?? '', 'type="email" autocomplete="username"'))}${field('Password', input('password', '', 'type="password" autocomplete="current-password"'))}</div>
      </div>`;
    }
    return '';
  },

  locationRow(l = {}) {
    const caddy = this.engine() === 'caddy';
    return `<div class="px-row px-loc">${input('path', l.path ?? '', 'placeholder="/api/"')}${select('lscheme', [['http', 'http'], ['https', 'https']], l.scheme ?? 'http')}${input('lhost', l.forwardHost ?? '', 'placeholder="127.0.0.1"')}${input('lport', l.forwardPort ?? '', 'type="number" placeholder="8080"')}<button type="button" class="btn small icon danger" data-act="remove-row" aria-label="Remove">&#10005;</button><textarea name="lsnippet" rows="1" spellcheck="false" placeholder="extra ${caddy ? 'Caddy directives' : 'nginx lines'} for this location (optional)">${esc(l.snippet ?? '')}</textarea></div>`;
  },
  userRow(u = {}) {
    return `<div class="px-row">${input('username', u.username ?? '', 'placeholder="user name"')}${input('upassword', '', `type="password" placeholder="${u.username ? 'unchanged' : 'password'}"`)}<button type="button" class="btn small icon danger" data-act="remove-row" aria-label="Remove">&#10005;</button></div>`;
  },
  clientRow(c = {}) {
    return `<div class="px-row">${select('directive', [['allow', 'allow'], ['deny', 'deny']], c.directive ?? 'allow')}${input('address', c.address ?? '', 'placeholder="10.0.0.0/8 or 203.0.113.7 or all"')}<button type="button" class="btn small icon danger" data-act="remove-row" aria-label="Remove">&#10005;</button></div>`;
  },

  syncCertType() {
    const type = $('px-fields').querySelector('[name=type]:checked')?.value;
    if (!type) return;
    for (const el of $('px-fields').querySelectorAll('[data-for]')) el.hidden = !el.dataset.for.split(' ').includes(type);
  },

  /// The per-host tunnel option as the save sends it (nothing when it was never on).
  tunnelValue() {
    const f = $('px-fields');
    const on = f.querySelector('[name=tunnelOn]');
    if (!on) return undefined;
    const old = this.dialog.item?.tunnel;
    if (!on.checked && !old?.on) return undefined;
    const z = this.zoneValue('t-');
    if (!on.checked) return { on: false, zoneId: old.zoneId ?? '', zone: old.zone ?? '', subdomain: old.subdomain ?? '', hostname: old.hostname ?? '' };
    return { on: true, ...z, overwriteDns: Boolean(f.querySelector('[name="t-overwriteDns"]')?.checked) };
  },

  formValues() {
    const f = $('px-fields');
    const v = (n) => f.querySelector(`[name="${n}"]`)?.value ?? '';
    const c = (n) => Boolean(f.querySelector(`[name="${n}"]`)?.checked);
    const has = (n) => Boolean(f.querySelector(`[name="${n}"]`));
    const { kind, item, raw } = this.dialog;
    const e = this.engine();
    const ext = item?.origin === 'external';
    const tunnel = this.tunnelValue();
    const extra = (o) => {
      if (tunnel) o.tunnel = tunnel;
      if (ext) Object.assign(o, { origin: 'external', original: item.raw ?? '', kind });
      return o;
    };
    if (raw) return extra({ raw: v('raw'), rawEdit: true, editable: 'raw' });
    let ssl = {};
    if (has('tls')) ssl = { tls: v('tls'), tlsEmail: v('tlsEmail'), tlsCert: v('tlsCert'), tlsKey: v('tlsKey'), certificate: v('tls') === 'custom' ? v('certificate') : '', hsts: c('hsts'), hstsSubdomains: c('hstsSubdomains'), snippet: v('snippet') };
    else if (has('certificate')) ssl = { certificate: v('certificate'), forceSsl: c('forceSsl'), http2: c('http2'), hsts: c('hsts'), hstsSubdomains: c('hstsSubdomains'), snippet: v('snippet') };
    if (e === 'openresty' && f.querySelector('[data-lua]')) ssl.lua = Object.fromEntries(LUA_PHASES.filter(([k]) => has(`lua-${k}`)).map(([k]) => [k, v(`lua-${k}`)]));
    const domainList = v('domains').split(/[\s,]+/).filter(Boolean);
    const on = has('enabled') ? { enabled: c('enabled') } : {};
    if (kind === 'proxy') {
      const locations = [...f.querySelectorAll('.px-loc')].map((r) => ({ path: r.querySelector('[name=path]').value, scheme: r.querySelector('[name=lscheme]').value, forwardHost: r.querySelector('[name=lhost]').value, forwardPort: r.querySelector('[name=lport]').value, snippet: r.querySelector('[name=lsnippet]').value })).filter((l) => l.path || l.forwardHost);
      const base = { domains: domainList, scheme: v('scheme'), forwardHost: v('forwardHost'), forwardPort: v('forwardPort'), ...on, ...ssl };
      if (has('accessList')) base.accessList = v('accessList');
      if (has('websockets')) Object.assign(base, { websockets: c('websockets'), blockExploits: c('blockExploits') });
      if (has('hostHeader')) Object.assign(base, { hostHeader: c('hostHeader'), insecureSkipVerify: c('insecureSkipVerify') });
      if (f.querySelector('#px-locations')) base.locations = locations;
      return extra(base);
    }
    if (kind === 'redirect') return extra({ domains: domainList, redirectScheme: v('redirectScheme'), redirectTo: v('redirectTo'), code: Number(v('code')), preservePath: c('preservePath'), ...(has('blockExploits') ? { blockExploits: c('blockExploits') } : {}), ...on, ...ssl });
    if (kind === 'static') return extra({ domains: domainList, root: v('root'), index: v('index'), ...on, ...ssl });
    if (kind === 'dead') return extra({ domains: domainList, ...on, ...ssl });
    if (kind === 'tunnel') {
      const z = this.zoneValue('');
      return { ...z, domains: z.hostname ? [z.hostname] : [], scheme: v('scheme'), forwardHost: v('forwardHost'), forwardPort: v('forwardPort'), path: v('path').trim(), enabled: c('enabled'), noTLSVerify: c('noTLSVerify'), httpHostHeader: v('httpHostHeader').trim(), originServerName: v('originServerName').trim(), overwriteDns: c('overwriteDns') };
    }
    if (kind === 'stream') return { port: v('port'), forwardHost: v('forwardHost'), forwardPort: v('forwardPort'), tcp: c('tcp'), udp: c('udp'), enabled: c('enabled') };
    if (kind === 'access') {
      const rows = (sel, map) => [...f.querySelectorAll(`${sel} .px-row`)].map(map);
      return {
        name: has('name') ? v('name') : item?.name ?? '',
        satisfyAny: c('satisfyAny'),
        passAuth: c('passAuth'),
        users: rows('#px-users', (r) => ({ username: r.querySelector('[name=username]').value.trim(), password: r.querySelector('[name=upassword]').value })).filter((u) => u.username),
        clients: rows('#px-clients', (r) => ({ directive: r.querySelector('[name=directive]').value, address: r.querySelector('[name=address]').value.trim() })).filter((x) => x.address),
      };
    }
    if (kind === 'cert') return { type: f.querySelector('[name=type]:checked')?.value || v('type') || 'http', domains: domainList, email: v('email'), name: v('name'), cert: v('cert'), key: v('key') };
    if (kind === 'npm-login') return { email: v('email'), password: v('password'), newEmail: v('newEmail'), newPassword: v('newPassword') };
    if (kind === 'npm-connect') return { email: v('email'), password: v('password') };
    return {};
  },

  /// The error line of the dialog; "changed on the server" gets a Refresh button.
  showError(msg) {
    const el = $('px-error');
    if (isChanged(msg)) el.innerHTML = `${esc(msg)} <button type="button" class="btn small" data-act="reload-item">Refresh</button>`;
    else el.textContent = msg;
  },

  /// After a refresh: the dialog's item again (an external block's id changes with its text: found by file and place).
  findAgain(kind, item, hostname) {
    const hosts = this.data?.hosts ?? [];
    if (item) {
      const same = hosts.find((h) => h.id === item.id) ?? (item.file ? hosts.find((h) => h.file === item.file && h.blockIndex === item.blockIndex) : null);
      if (same) return same;
    }
    const want = hostname ?? item?.domains?.[0];
    return want ? hosts.find((h) => (kind === 'tunnel' || h.kind === kind) && h.domains.includes(want)) : null;
  },

  /// The DNS name is taken elsewhere: the host is (being) saved, so the dialog comes back on it with
  /// "Replace the DNS record" to tick.
  async askDnsReplace(kind, message, hostname, tunnel) {
    const { item } = this.dialog;
    $('px-dialog').close();
    await this.refresh();
    const again = this.findAgain(kind, item, hostname);
    if (!again) return toast(message, 'error');
    // existing blocks and NPM hosts do not keep the option: the one just sent comes back
    const shown = tunnel && !again.tunnel?.on ? { ...again, tunnel } : again;
    this.openDialog(kind, shown, { overwrite: true, error: message });
  },

  async save() {
    const { kind, item, raw } = this.dialog;
    const body = this.formValues();
    const button = $('px-save');
    button.disabled = true;
    $('px-error').textContent = '';
    try {
      if (kind === 'cert') {
        const res = await request('POST', `${base()}/proxy/certificates`, body);
        $('px-dialog').close();
        if (res.job) await this.follow(res);
        else {
          toast(res.message || 'Saved.', 'ok');
          await this.refresh();
        }
        return;
      }
      if (kind === 'npm-login') {
        const res = await request('POST', `${base()}/proxy/npm/login`, body);
        if (res.needNew) {
          $('px-error').textContent = res.message;
          return;
        }
        $('px-dialog').close();
        toast(`Logged in as ${res.email}`, 'ok');
        if (this.tab === 'setup') this.tab = 'proxy';
        await this.refresh({ fresh: true });
        return;
      }
      if (kind === 'npm-connect') {
        const res = await request('POST', `${base()}/proxy/npm/connect`, { ...body, target: this.target()?.id ?? '' });
        // NPM's default login must be replaced first: the login dialog asks for the new e-mail and password
        if (!res.ok) return this.openDialog('npm-login', null, { error: res.message, email: body.email });
        $('px-dialog').close();
        toast(`Connected as ${res.email}`, 'ok');
        this.tab = 'proxy';
        await this.refresh({ fresh: true });
        return;
      }
      const urlKind = kind === 'tunnel' ? 'proxy' : kind;
      const res = item ? await request('PUT', `${base()}/proxy/${urlKind}/${encodeURIComponent(item.id)}`, body) : await request('POST', `${base()}/proxy/${urlKind}`, body);
      const message = res?.message || 'Saved.';
      if (needsDnsReplace(message)) {
        // the host itself was saved; its tunnel hostname is taken in DNS
        const hostname = raw ? null : body.domains?.[0] ?? body.tunnel?.hostname;
        return this.askDnsReplace(kind, message, item?.domains?.[0] ?? hostname, body.tunnel);
      }
      $('px-dialog').close();
      toast(message, /Cloudflare Tunnel: /.test(message) ? 'error' : 'ok');
      await this.refresh();
    } catch (err) {
      if (needsDnsReplace(err.message) && kind === 'tunnel') return this.askDnsReplace(kind, err.message, body.hostname);
      if (err.message.includes('\n') && !isChanged(err.message)) $('px-error').innerHTML = `<pre class="px-pre small">${esc(err.message)}</pre>`;
      else this.showError(err.message);
    } finally {
      button.disabled = false;
    }
  },

  async rawCheck(el) {
    const { item } = this.dialog;
    const out = $('px-check-out');
    el.disabled = true;
    out.hidden = false;
    out.className = 'px-pre px-check-out';
    out.textContent = 'Checking...';
    try {
      const r = await request('POST', `${base()}/proxy/raw/check`, { kind: this.dialog.kind, raw: $('px-fields').querySelector('[name=raw]').value, file: item?.file ?? '', blockIndex: item?.blockIndex ?? 0 });
      out.classList.add(r.ok ? 'ok' : 'bad');
      out.textContent = `${r.ok ? '✓ The test passes.' : '✗ The test fails.'}${r.output ? `\n\n${r.output}` : ''}`;
    } catch (err) {
      out.classList.add('bad');
      out.textContent = err.message;
    } finally {
      el.disabled = false;
    }
  },

  async reloadItem() {
    const { kind, item } = this.dialog;
    $('px-dialog').close();
    await this.refresh({ fresh: true });
    const again = this.findAgain(kind, item);
    if (again) this.openDialog(kind, again, { error: 'Loaded again from the server. Make your change once more.' });
    else toast('That block is not there any more.', 'error');
  },

  npmLogin() {
    this.openDialog('npm-login');
  },

  findItem(key) {
    const [kind, ...rest] = key.split(':');
    const id = rest.join(':');
    if (kind === 'cert') return { kind, item: this.data.certificates.find((c) => c.id === id) };
    if (kind === 'stream') return { kind, item: this.data.streams.find((s) => s.id === id) };
    if (kind === 'access') return { kind, item: this.data.accessLists.find((a) => a.id === id) };
    if (kind === 'tunnel') return { kind, item: this.data.hosts.find((h) => h.id === id) };
    return { kind, item: this.data.hosts.find((h) => h.kind === kind && h.id === id) };
  },

  async rowAction(row, act, el) {
    const key = row.dataset.key;
    const { kind, item } = this.findItem(key);
    if (!item) return;
    const urlKind = kind === 'tunnel' ? 'proxy' : kind;
    if (act === 'edit') return this.openDialog(kind, item);
    if (act === 'log') {
      this.log.which = `host:${item.id}`;
      this.tab = 'log';
      this.render();
      return this.loadLog();
    }
    if (act === 'toggle') {
      row.classList.add('busy');
      return this.act(() => request('POST', `${base()}/proxy/${urlKind}/${encodeURIComponent(item.id)}/enabled`, { enabled: el.checked }), el.checked ? 'Switched on.' : 'Switched off.');
    }
    if (act === 'renew') return this.startJob(`${base()}/proxy/certificates/${encodeURIComponent(item.id)}/renew`);
    if (act === 'delete') {
      if (!armDelete(this, key)) return;
      row.classList.add('busy');
      if (kind === 'cert') return this.act(() => request('DELETE', `${base()}/proxy/certificates/${encodeURIComponent(item.id)}`), 'Deleted.');
      return this.act(() => request('DELETE', `${base()}/proxy/${urlKind}/${encodeURIComponent(item.id)}`), 'Deleted.');
    }
  },
};

// ---------- bulk: switch on / off / delete the selected hosts or streams of the open tab in one transaction ----------

const BULK_TABS = [...HOST_KINDS, 'stream', 'tunnel'];
const BULK_NOUNS = { proxy: ['proxy host', 'proxy hosts'], redirect: ['redirection', 'redirections'], dead: ['404 host', '404 hosts'], static: ['static site', 'static sites'], stream: ['stream', 'streams'], tunnel: ['hostname', 'hostnames'] };
const bulkItem = (k) => (px.data ? px.findItem(k).item : null);
function bulkBlocked(it) {
  if (it.owner === 'remote-access') return 'made in the Remote Access menu: change it there';
  if (it.readonly) return it.why ? `read-only: ${it.why}` : 'read-only here';
  return null;
}
function bulkNotes() {
  const e = px.engine();
  if (e === 'npm') return ['Nginx Proxy Manager applies each change itself, one after the other.'];
  if (e === 'tunnel') return ['Each hostname is changed at Cloudflare, one after the other.'];
  if (e === 'caddy') return ['One transaction: every file is changed, caddy validates once and reloads once; if it refuses, everything is put back.'];
  return [`One transaction: every file is changed, ${e === 'openresty' ? 'openresty' : 'nginx'} -t tests once and it reloads once; if the test fails, everything is put back.`];
}
// all ids in one call: one transaction on the server (the page's "tunnel:" rows are the server's "proxy:" items)
const bulkRun = (action) => (ids) =>
  request('POST', `${base()}/proxy/bulk`, { action, ids: ids.map((k) => k.replace(/^tunnel:/, 'proxy:')) }).then((r) => r.results.map((x, i) => ({ ...x, id: ids[i] })));
const bulkToggle = (name, label, verb, on) => ({
  name,
  label,
  verb,
  applies: (k) => {
    const it = bulkItem(k);
    if (!it) return 'gone';
    return bulkBlocked(it) ?? (Boolean(it.enabled) === on ? (on ? 'already on' : 'already off') : true);
  },
  warn: (k) => (bulkItem(k)?.origin === 'external' && bulkItem(k)?.file ? `existing block: changed in place in ${bulkItem(k).file}` : null),
  notes: bulkNotes,
  chunk: 500,
  runMany: bulkRun(name),
});
const pxBulk = createBulk({
  one: 'host',
  many: 'hosts',
  redraw: () => px.renderBody(),
  done: () => px.refresh({ fresh: true }),
  actions: [
    bulkToggle('enable', 'Switch on', 'Switching on', true),
    bulkToggle('disable', 'Switch off', 'Switching off', false),
    {
      name: 'delete',
      label: 'Delete',
      verb: 'Deleting',
      danger: true,
      subtitle: "They are removed from the server's configuration.",
      applies: (k) => {
        const it = bulkItem(k);
        return it ? (bulkBlocked(it) ?? true) : 'gone';
      },
      warn: (k) => {
        const it = bulkItem(k);
        if (!it) return null;
        const w = [];
        if (it.origin === 'external' && it.file) w.push(`existing block: cut from ${it.file} (a copy of the file is kept in /var/backups/neximus-nginx)`);
        if (it.tunnel?.on && it.engine !== 'tunnel') w.push(`its Cloudflare Tunnel route ${it.tunnel.hostname ?? ''} goes too`);
        return w.length ? w.join('; ') : null;
      },
      notes: bulkNotes,
      chunk: 500,
      runMany: bulkRun('delete'),
    },
  ],
});
let pxBulkBar = null;
/// The bar above the open tab's table (one list: another tab's rows leave the selection).
function bulkBar() {
  if (!pxBulkBar) {
    pxBulkBar = document.createElement('div');
    pxBulkBar.className = 'bulk-bar';
    pxBulkBar.id = 'px-bulk';
    $('px-body').before(pxBulkBar);
    pxBulk.attach($('px-body'), pxBulkBar);
  }
  return pxBulkBar;
}
/// Every row of the open tab and the shown ones (in the table's order), before the rows are drawn.
function bulkUpdate(rows, keyOf, labelOf) {
  [pxBulk.one, pxBulk.many] = BULK_NOUNS[px.tab] ?? ['item', 'items'];
  const all = px.tab === 'stream' ? px.data.streams : px.tab === 'tunnel' ? px.data.hosts : px.data.hosts.filter((h) => h.kind === px.tab);
  pxBulk.update(
    all.map((x) => ({ id: keyOf(x), label: labelOf(x) })),
    rows.map(keyOf),
  );
  bulkBar().innerHTML = pxBulk.barHtml();
}

// ---------- wiring ----------

// The right-click menu of a row, as the desktop app's: edit, log, renew, copy the domains, delete.
$('px-body').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('tr[data-key]');
  const { kind, item } = row && px.data ? px.findItem(row.dataset.key) : {};
  if (!item) return;
  e.preventDefault();
  const domains = item.domains ?? [];
  const managed = (kind !== 'cert' || item.managed) && !item.readonly && !item.host;
  contextMenu(e.clientX, e.clientY, [
    kind === 'cert' ? null : { label: item.readonly ? 'View...' : 'Edit...', run: () => px.rowAction(row, 'edit') },
    item.origin === 'external' && item.editable === 'form' && !item.readonly ? { label: 'Edit as text...', run: () => px.openDialog(kind, item, { raw: true }) } : null,
    HOST_KINDS.includes(kind) && px.isNginx() && item.origin !== 'external' ? { label: 'Log', run: () => px.rowAction(row, 'log') } : null,
    kind === 'cert' && row.querySelector('[data-act=renew]') ? { label: 'Renew now', run: () => px.rowAction(row, 'renew') } : null,
    item.file ? { label: 'Copy the file path', run: () => copyText(item.file).then((ok) => toast(ok ? 'Path copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error')) } : null,
    domains.length ? { label: 'Copy the domains', run: () => copyText(domains.join(' ')).then((ok) => toast(ok ? 'Domains copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error')) } : null,
    managed ? '-' : null,
    managed
      ? { label: 'Delete...', danger: true, run: async () => {
          const where = item.origin === 'external' && item.file ? `<p class="muted">This removes the block from <code>${esc(item.file)}</code>; a copy of the file is kept.</p>` : '';
          const r = await showText('Delete this?', `<p><b>${esc(item.name || domains.join(', ') || item.id)}</b></p>${where}`, [{ label: 'Delete', value: 'yes', kind: 'danger' }]);
          if (r?.button !== 'yes' && r !== 'yes') return;
          px.deleteArmed = { key: row.dataset.key, timer: setTimeout(() => (px.deleteArmed = null), 3000) };
          px.rowAction(row, 'delete');
        } }
      : null,
  ]);
});
$('px-tabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-tab]');
  if (!b || b.disabled) return;
  px.tab = b.dataset.tab;
  px.query = '';
  $('px-search').value = '';
  px.render();
  if (px.tab === 'log') px.loadLog();
});
$('px-engines').addEventListener('click', (e) => {
  const el = e.target.closest('[data-target], [data-act]');
  if (!el || el.disabled) return;
  if (el.dataset.target) return px.useTarget(el.dataset.target);
  if (el.dataset.act === 'detect') px.refresh({ fresh: true });
});
$('px-body').addEventListener('click', (e) => {
  const el = e.target.closest('[data-act], [data-install], [data-install-engine], [data-target]');
  if (!el) return;
  const row = el.closest('tr[data-key]');
  if (row && el.dataset.act && el.dataset.act !== 'toggle') return px.rowAction(row, el.dataset.act, el);
  if (el.dataset.act === 'new') return $('px-new').click();
  if (el.dataset.act === 'log-refresh') return px.loadLog();
  px.setupAction(el);
});
$('px-note').addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (el) px.setupAction(el);
});
$('px-body').addEventListener('change', (e) => {
  const el = e.target;
  const row = el.closest('tr[data-key]');
  if (row && el.dataset.act === 'toggle') return px.rowAction(row, 'toggle', el);
  if (el.name === 'which' || el.name === 'lines') {
    px.log[el.name] = el.name === 'lines' ? Number(el.value) : el.value;
    px.loadLog();
  }
});
$('px-search').addEventListener('input', (e) => {
  px.query = e.target.value;
  px.renderBody();
});
$('px-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.target.value = '';
    px.query = '';
    px.renderBody();
    e.target.blur();
  }
});
$('px-refresh').addEventListener('click', () => px.refresh({ fresh: true }));
$('px-new').addEventListener('click', () => {
  const kind = px.tab === 'certs' ? 'cert' : px.tab;
  if (KIND_LABEL[kind] || kind === 'cert') {
    px.openDialog(kind);
    if (kind === 'cert') px.syncCertType();
  }
});
$('px-dtabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-section]');
  if (b) px.showSection(b.dataset.section);
});
$('px-error').addEventListener('click', (e) => {
  if (e.target.closest('[data-act=reload-item]')) px.reloadItem();
});
$('px-fields').addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (!el) return;
  const act = el.dataset.act;
  if (act === 'remove-row') el.closest('.px-row').remove();
  else if (act === 'add-location') $('px-locations').insertAdjacentHTML('beforeend', px.locationRow());
  else if (act === 'add-user') $('px-users').insertAdjacentHTML('beforeend', px.userRow());
  else if (act === 'add-client') $('px-clients').insertAdjacentHTML('beforeend', px.clientRow());
  else if (act === 'raw-check') px.rawCheck(el);
  else if (act === 'as-text' || act === 'as-form') {
    const { kind, item } = px.dialog;
    px.openDialog(kind, item, { raw: act === 'as-text' });
  } else if (act === 'zones-retry') px.loadZones(true).then(() => px.fillZones());
  else if (act === 'install-caddy-cf') {
    $('px-dialog').close();
    px.installEngine('caddy-cloudflare');
  } else if (act === 'new-cert-for') {
    const list = ($('px-fields').querySelector('[name=domains]')?.value ?? '').split(/[\s,]+/).filter(Boolean);
    $('px-dialog').close();
    px.openDialog('cert', null);
    $('px-fields').querySelector('[name=domains]').value = list.join(', ');
    const type = list.some((d) => d.startsWith('*.')) ? 'dns' : 'http';
    for (const r of $('px-fields').querySelectorAll('[name=type]')) r.checked = r.value === type;
    px.syncCertType();
  }
});
$('px-fields').addEventListener('change', (e) => {
  const n = e.target.name;
  if (n === 'type') px.syncCertType();
  else if (n === 'tls') px.syncCaddyTls();
  else if (n === 'tunnelOn') {
    px.syncTunnelFields();
    if (e.target.checked) px.fillZones();
  } else if (/zone$/.test(n)) px.syncPreview(n.slice(0, -4));
});
$('px-fields').addEventListener('input', (e) => {
  const n = e.target.name ?? '';
  if (/(subdomain|hostname)$/.test(n)) px.syncPreview(n.replace(/(subdomain|hostname)$/, ''));
});
$('px-form').addEventListener('submit', (e) => {
  e.preventDefault();
  px.save();
});
wireDialogClose('px-dialog');
wireBar('px');
setInterval(() => {
  if (px.jobs.size) px.renderNote();
}, 1000);

export const proxyMenu = registerLinuxMenu('proxy', px);
