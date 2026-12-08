import { ask } from './files.js';
import { linuxShared, registerLinuxMenu } from './linux.js';
import { escapeHtml, toast } from './ui.js';
import { upgradeTextarea } from './editor/code-editor.js';
import { contextMenu, copyText } from './sql-api.js';
import { createBulk } from './bulk.js';

// The Firewall menu: ufw, firewalld and plain iptables / ip6tables on the server picked in the Services / Cron Jobs
// menus (same connection). Every change goes through the server's safety net unless it is switched off: when a new
// SSH login fails after a change, the old rules come back (see server/firewall.js).

const { request, renderBar, renderOffline, wireBar, showText, armDelete, wireDialogClose, connected, status, base, serverOf, recall, remember } = linuxShared;
const $ = (id) => document.getElementById(id);

const TOOLS = { ufw: 'ufw', firewalld: 'firewalld', iptables: 'iptables' };
const UFW_ACTIONS = ['allow', 'deny', 'reject', 'limit'];
const ACTION_COLORS = { allow: '#4ade80', limit: '#facc15', deny: '#f87171', reject: '#fb923c', ACCEPT: '#4ade80', DROP: '#f87171', REJECT: '#fb923c', RETURN: '#93c5fd', LOG: '#c4b5fd', MASQUERADE: '#67e8f9', SNAT: '#67e8f9', DNAT: '#67e8f9', REDIRECT: '#67e8f9' };
const FWD_KINDS = {
  services: { kind: 'service', label: 'Service' },
  ports: { kind: 'port', label: 'Port' },
  sources: { kind: 'source', label: 'Source' },
  protocols: { kind: 'protocol', label: 'Protocol' },
  forwardPorts: { kind: 'forward-port', label: 'Forward port' },
  richRules: { kind: 'rich-rule', label: 'Rich rule' },
};
const KIND_LABELS = Object.fromEntries(Object.values(FWD_KINDS).map((k) => [k.kind, k.label]));
const TARGETS = { filter: ['ACCEPT', 'DROP', 'REJECT', 'LOG', 'RETURN'], nat: ['ACCEPT', 'MASQUERADE', 'SNAT', 'DNAT', 'REDIRECT', 'RETURN', 'LOG'], mangle: ['ACCEPT', 'DROP', 'MARK', 'RETURN', 'LOG'], raw: ['ACCEPT', 'DROP', 'CT', 'NOTRACK', 'RETURN'], security: ['ACCEPT', 'DROP', 'RETURN'] };
const STATES = ['NEW', 'ESTABLISHED', 'RELATED', 'INVALID'];

// ---------- rule text <-> form ----------

// like the server's splitArgs: shell-style words, nothing is run
function splitArgs(text) {
  const out = [];
  let cur = null;
  let quote = null;
  const s = String(text ?? '');
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (quote) {
      if (c === quote) quote = null;
      else if (c === '\\' && quote === '"' && i + 1 < s.length) cur += s[++i];
      else cur += c;
    } else if (c === '"' || c === "'") {
      quote = c;
      cur ??= '';
    } else if (/\s/.test(c)) {
      if (cur !== null) out.push(cur);
      cur = null;
    } else if (c === '\\' && i + 1 < s.length) cur = (cur ?? '') + s[++i];
    else cur = (cur ?? '') + c;
  }
  if (quote) return null;
  if (cur !== null) out.push(cur);
  return out;
}

const quote = (v) => (/[\s'"\\]/.test(v) ? `"${v.replace(/(["\\])/g, '\\$1')}"` : v);

// "allow from 10.0.0.0/8 to any port 22 proto tcp comment 'x'" -> form values, or null when the form can't show it
function parseUfw(text) {
  const t = splitArgs(text);
  if (!t?.length) return null;
  const f = { action: '', direction: 'in', iface: '', port: '', proto: 'any', from: '', fromPort: '', to: '', app: '', comment: '' };
  let i = 0;
  if (!UFW_ACTIONS.includes(t[i])) return null;
  f.action = t[i++];
  if (t[i] === 'in' || t[i] === 'out') f.direction = t[i++];
  if (t[i] === 'on') {
    f.iface = t[i + 1] ?? '';
    i += 2;
  }
  if (t[i] !== undefined && !['from', 'to', 'proto', 'comment', 'log', 'log-all'].includes(t[i])) {
    const v = t[i++];
    const m = /^([\d,:]+)(?:\/(tcp|udp))?$/.exec(v);
    if (m) {
      f.port = m[1];
      f.proto = m[2] ?? 'any';
    } else f.app = v;
  }
  while (i < t.length) {
    const [k, v] = [t[i], t[i + 1]];
    if (v === undefined) return null;
    if (k === 'from') {
      f.from = v === 'any' ? '' : v;
      i += 2;
      if (t[i] === 'port') {
        f.fromPort = t[i + 1] ?? '';
        i += 2;
      } else if (t[i] === 'app') return null;
    } else if (k === 'to') {
      f.to = v === 'any' ? '' : v;
      i += 2;
      if (t[i] === 'port') {
        f.port = t[i + 1] ?? '';
        i += 2;
      } else if (t[i] === 'app') {
        f.app = t[i + 1] ?? '';
        i += 2;
      }
    } else if (k === 'proto') {
      f.proto = v;
      i += 2;
    } else if (k === 'comment') {
      f.comment = v;
      i += 2;
    } else return null;
  }
  return f;
}

function ufwText(f) {
  const a = [f.action];
  if (f.direction === 'out' || f.iface) a.push(f.direction);
  if (f.iface) a.push('on', f.iface);
  const simple = !f.from && !f.to && !f.fromPort && !f.iface;
  if (simple && (f.app || f.port)) a.push(f.app ? quote(f.app) : f.proto !== 'any' ? `${f.port}/${f.proto}` : f.port);
  else {
    a.push('from', f.from || 'any');
    if (f.fromPort) a.push('port', f.fromPort);
    a.push('to', f.to || 'any');
    if (f.app) a.push('app', quote(f.app));
    else if (f.port) a.push('port', f.port);
    if (!f.app && f.proto !== 'any') a.push('proto', f.proto);
  }
  if (f.comment) a.push('comment', quote(f.comment));
  return a.join(' ');
}

const v6Only = (text) => {
  const f = parseUfw(text);
  return Boolean(f && ((f.from && f.from.includes(':')) || (f.to && f.to.includes(':'))));
};

// "-s 10.0.0.0/8 -p tcp -m tcp --dport 22 -j ACCEPT" -> form values, or null for options the form doesn't have
function parseSpec(spec) {
  const t = splitArgs(spec);
  if (!t) return null;
  const f = { proto: 'any', src: '', dst: '', in: '', out: '', dport: '', sport: '', states: [], comment: '', target: '', targetOpts: '' };
  for (let i = 0; i < t.length; i++) {
    const [k, v] = [t[i], t[i + 1]];
    if (k === '-j' || k === '--jump') {
      f.target = v ?? '';
      f.targetOpts = t.slice(i + 2).map(quote).join(' ');
      break;
    }
    if (v === undefined) return null;
    if (k === '-p' || k === '--protocol') f.proto = v;
    else if (k === '-s' || k === '--source') f.src = v;
    else if (k === '-d' || k === '--destination') f.dst = v;
    else if (k === '-i' || k === '--in-interface') f.in = v;
    else if (k === '-o' || k === '--out-interface') f.out = v;
    else if (k === '--dport' || k === '--destination-port' || k === '--dports') f.dport = v;
    else if (k === '--sport' || k === '--source-port' || k === '--sports') f.sport = v;
    else if (k === '--ctstate' || k === '--state') f.states = v.split(',');
    else if (k === '--comment') f.comment = v;
    else if (k === '-m' || k === '--match') {
      if (!['tcp', 'udp', 'multiport', 'conntrack', 'state', 'comment', 'icmp', 'icmp6'].includes(v)) return null;
    } else return null;
    i++;
  }
  return f.target ? f : null;
}

function specText(f) {
  const a = [];
  if (f.proto !== 'any') a.push('-p', f.proto);
  if (f.src) a.push('-s', f.src);
  if (f.dst) a.push('-d', f.dst);
  if (f.in) a.push('-i', f.in);
  if (f.out) a.push('-o', f.out);
  if ((f.dport || f.sport) && (f.proto === 'tcp' || f.proto === 'udp')) {
    if (/,/.test(`${f.dport}${f.sport}`)) {
      a.push('-m', 'multiport');
      if (f.sport) a.push('--sports', f.sport);
      if (f.dport) a.push('--dports', f.dport);
    } else {
      a.push('-m', f.proto);
      if (f.sport) a.push('--sport', f.sport);
      if (f.dport) a.push('--dport', f.dport);
    }
  }
  if (f.states.length) a.push('-m', 'conntrack', '--ctstate', f.states.join(','));
  if (f.comment) a.push('-m', 'comment', '--comment', quote(f.comment));
  a.push('-j', f.target || 'ACCEPT');
  if (f.targetOpts) a.push(f.targetOpts);
  return a.join(' ');
}

// ---------- the menu ----------

// ---------- bulk delete (web/js/bulk.js): one call, one change behind one safety net (netops::firewall::change_batch) ----------
// The ids name a rule by what it is (as the server's resolve_*): "u:<rule>", "f:<kind>=<value>", "i:<chain>\t<n>\t<line>".

const ufwId = (r) => `u:${r.text}`;
const fwdId = (kind, value) => `f:${kind}=${value}`;
/** The ids of a chain's rules: the n-th rule with the same line (a chain may hold one twice). */
function iptIds(c) {
  const seen = new Map();
  return c.rules.map((r) => {
    const n = seen.get(r.line) ?? 0;
    seen.set(r.line, n + 1);
    return `i:${c.name}\t${n}\t${r.line}`;
  });
}
/** Every rule of the tab: { id, label, ssh } (ssh: it lets SSH in). */
function bulkRules() {
  const d = fw.data[fw.tab];
  if (!d) return [];
  const port = String(serverOf()?.port || 22);
  if (fw.tab === 'ufw') {
    return d.rules.map((r) => {
      const f = parseUfw(r.text);
      const ssh = Boolean(f && (f.action === 'allow' || f.action === 'limit') && f.direction === 'in' && (/^(open)?ssh$/i.test(f.app ?? '') || String(f.port ?? '').split(',').includes(port)));
      return { id: ufwId(r), label: r.text, ssh };
    });
  }
  if (fw.tab === 'firewalld') {
    const z = d.running ? d.zones.find((x) => x.name === fw.zone) : null;
    const items = z ? Object.entries(FWD_KINDS).flatMap(([key, k]) => z[key].map((value) => ({ kind: k.kind, value }))) : [];
    return items.map((i) => ({ id: fwdId(i.kind, i.value), label: `${KIND_LABELS[i.kind]} ${i.value}`, ssh: (i.kind === 'service' && i.value === 'ssh') || (i.kind === 'port' && i.value === `${port}/tcp`) }));
  }
  return d.chains.flatMap((c) => {
    const ids = iptIds(c);
    return c.rules.map((r, i) => ({ id: ids[i], label: `${c.name} ${r.spec}`, ssh: r.target === 'ACCEPT' && new RegExp(`--dport ${port}( |$)`).test(r.spec) }));
  });
}
const ruleOf = (id) => bulkRules().find((r) => r.id === id);
const fwBulk = createBulk({
  one: 'rule',
  many: 'rules',
  redraw: () => fw.renderTable(),
  done: () => fw.afterBulk(),
  actions: [
    {
      name: 'delete', label: 'Delete', verb: 'Deleting', danger: true,
      subtitle: 'The rules are removed in one change, and checked once at the end.',
      applies: (id) => (ruleOf(id) ? true : 'gone'),
      warn: (id) => (ruleOf(id)?.ssh ? 'lets SSH in: without it you may be locked out' : null),
      notes: (ids) => (ids.length ? [fw.safety ? `Safety net on: if a new SSH login fails afterwards, all ${ids.length} come back.` : 'Safety net off: a delete that locks you out stays.'] : []),
      // every id in one call: one change
      chunk: 500,
      runMany: async (ids) => {
        fw.applying = fw.safety ? 'Deleting rules: applying, then checking that a new SSH login still works...' : 'Deleting rules: applying...';
        fw.render();
        const r = await request('POST', `${base()}/firewall/${fw.tab}/bulk`, { action: 'delete', ids, zone: fw.zone, family: fw.family, table: fw.table, safety: fw.safety });
        fw.bulkOutcome = r;
        return r.results;
      },
    },
  ],
});

const fw = {
  searchInput: 'fw-search',
  overview: null,
  data: { ufw: null, firewalld: null, iptables: null },
  tab: recall('neximus.fwTab'),
  zone: null,
  family: recall('neximus.fwFamily') === '6' ? '6' : '4',
  table: recall('neximus.fwTable') || 'filter',
  safety: recall('neximus.fwSafety') !== 'off',
  query: '',
  loaded: null,
  loading: false,
  applying: false,
  error: null,
  deleteArmed: null,
  dialog: null,

  key: () => base(),

  reset() {
    this.overview = null;
    this.data = { ufw: null, firewalld: null, iptables: null };
    this.loaded = null;
    this.error = null;
    this.zone = null;
    this.tab = null; // another server: start on the firewall that is on there
  },

  tools() {
    const o = this.overview;
    if (!o) return [];
    return Object.keys(TOOLS).filter((t) => o[t]?.installed);
  },

  async refresh() {
    if (!connected()) return this.render();
    if (this.loading) return;
    this.loading = true;
    const key = this.key();
    this.render();
    try {
      const overview = await request('GET', `${base()}/firewall`);
      if (key !== this.key()) return;
      this.overview = overview;
      const tools = this.tools();
      if (!tools.includes(this.tab)) {
        const last = recall('neximus.fwTab');
        this.tab = (overview.ufw.active && 'ufw') || (overview.firewalld.running && 'firewalld') || (tools.includes(last) && last) || tools[0] || null;
      }
      await this.loadTab(key);
      this.loaded = key;
      this.error = null;
    } catch (err) {
      if (key === this.key()) this.error = err.message;
    } finally {
      this.loading = false;
      this.render();
    }
  },

  async loadTab(key = this.key()) {
    const tab = this.tab;
    if (!tab) return;
    const url =
      tab === 'iptables' ? `${base()}/firewall/iptables?family=${this.family}&table=${encodeURIComponent(this.table)}` : `${base()}/firewall/${tab}`;
    const data = await request('GET', url);
    if (key !== this.key() || tab !== this.tab) return;
    this.data[tab] = data;
    if (tab === 'ufw') this.overview.ufw.active = data.active;
    if (tab === 'firewalld') {
      this.overview.firewalld.running = data.running;
      if (!data.zones.some((z) => z.name === this.zone)) this.zone = data.defaultZone || data.zones[0]?.name || null;
    }
  },

  async reloadTab() {
    try {
      await this.loadTab();
    } catch (err) {
      toast(err.message, 'error');
    }
    this.render();
  },

  setTab(tab) {
    if (tab === this.tab) return;
    this.tab = tab;
    remember('neximus.fwTab', tab);
    this.deleteArmed = null;
    this.render();
    this.reloadTab();
  },

  // ----- rendering -----

  render() {
    renderBar('fw');
    renderOffline('fw', { ready: () => true, problem: () => '' });
    if (!connected()) return;
    this.renderTabs();
    this.renderControls();
    this.renderNote();
    this.renderTable();
  },

  renderTabs() {
    const o = this.overview;
    const badge = (t) => {
      if (t === 'ufw') return o.ufw.active ? '<b class="on">on</b>' : '<b class="off">off</b>';
      if (t === 'firewalld') return o.firewalld.running ? '<b class="on">on</b>' : '<b class="off">off</b>';
      return '';
    };
    $('fw-tabs').innerHTML = o ? this.tools().map((t) => `<button class="dtab ${t === this.tab ? 'active' : ''}" data-tab="${t}">${TOOLS[t]} ${badge(t)}</button>`).join('') : '';
  },

  renderControls() {
    const el = $('fw-controls');
    const busy = this.applying ? 'disabled' : '';
    const d = this.data[this.tab];
    $('fw-new').hidden = !d || (this.tab === 'firewalld' && !d.running);
    $('fw-new').disabled = Boolean(this.applying);
    if (!d) {
      el.innerHTML = '';
      return;
    }
    if (this.tab === 'ufw') {
      const policy = (dir, label) =>
        `<label class="fw-inline">${label} <select data-default="${dir}" ${busy}>${['allow', 'deny', 'reject'].map((p) => `<option ${d.defaults[dir] === p ? 'selected' : ''}>${p}</option>`).join('')}</select></label>`;
      el.innerHTML = `
        <span class="pill fw-state ${d.active ? 'on' : ''}">${d.active ? 'active' : 'inactive'}</span>
        <button class="btn small ${d.active ? '' : 'primary'}" data-op="${d.active ? 'disable' : 'enable'}" ${busy}>${d.active ? 'Disable' : 'Enable'}</button>
        <button class="btn small" data-op="reload" ${busy} ${d.active ? '' : 'hidden'} title="ufw reload">Reload</button>
        <span class="fw-sep"></span>
        ${policy('incoming', 'Incoming')}${policy('outgoing', 'Outgoing')}${policy('routed', 'Routed')}`;
    } else if (this.tab === 'firewalld') {
      if (!d.running) {
        el.innerHTML = `<span class="pill fw-state">${escapeHtml(d.state)}</span><button class="btn small primary" data-op="start" ${busy}>Start firewalld</button>`;
        return;
      }
      const zone = d.zones.find((z) => z.name === this.zone);
      el.innerHTML = `
        <span class="pill fw-state on">running</span>
        <label class="fw-inline">Zone <select id="fw-zone" ${busy}>${d.zones
          .map((z) => `<option value="${escapeHtml(z.name)}" ${z.name === this.zone ? 'selected' : ''}>${escapeHtml(z.name)}${z.isDefault ? ' (default)' : ''}${z.active ? ' ●' : ''}</option>`)
          .join('')}</select></label>
        ${zone && !zone.isDefault ? `<button class="btn small" data-op="default-zone" ${busy} title="New interfaces and connections without a zone use the default zone">Make default</button>` : ''}
        ${zone ? `<label class="check small fw-inline"><input type="checkbox" id="fw-masq" ${zone.masquerade ? 'checked' : ''} ${busy} /><span>Masquerade (NAT)</span></label>` : ''}
        <span class="fw-sep"></span>
        <button class="btn small" data-op="reload" ${busy} title="firewall-cmd --reload: back to the saved (permanent) settings">Reload</button>
        <button class="btn small" data-op="stop" ${busy}>Stop firewalld</button>`;
    } else {
      const saved = d.saved;
      el.innerHTML = `
        <select id="fw-family" ${busy}><option value="4" ${this.family === '4' ? 'selected' : ''}>IPv4 (iptables)</option>${this.overview.iptables.ipv6 ? `<option value="6" ${this.family === '6' ? 'selected' : ''}>IPv6 (ip6tables)</option>` : ''}</select>
        <select id="fw-iptable" title="iptables table" ${busy}>${Object.keys(TARGETS).map((t) => `<option ${t === this.table ? 'selected' : ''}>${t}</option>`).join('')}</select>
        <button class="btn small" data-op="new-chain" ${busy}>+ Chain</button>
        <span class="fw-sep"></span>
        <button class="btn small ${saved.differs ? 'primary' : ''}" data-op="save" ${busy} title="Write the live rules to ${escapeHtml(saved.file)}">Save${saved.differs ? ' *' : ''}</button>
        <button class="btn small" data-op="reload" ${busy} ${saved.exists ? '' : 'disabled'} title="Load ${escapeHtml(saved.file)} again (iptables-restore)">Reload</button>`;
    }
  },

  renderNote() {
    const notes = [];
    const d = this.data[this.tab];
    if (this.applying) notes.push(this.applying);
    else if (this.error) notes.push(this.error);
    else if (this.overview && !this.tools().length) notes.push(`No firewall tool found (ufw, firewalld or iptables).${this.overview.nft ? ' This server only has nftables (nft), which this menu does not manage.' : ''}`);
    else if (this.tab === 'iptables' && d) {
      if (this.overview.ufw.active) notes.push('ufw is on: it rewrites these rules on reload, so change them in the ufw tab.');
      if (this.overview.firewalld.running) notes.push('firewalld is running: manage the firewall in its tab; rules added here are lost when it reloads.');
      const s = d.saved;
      notes.push(
        s.exists
          ? `Saved file: ${s.file}${s.differs ? ' — the live rules have unsaved changes.' : ' (matches the live rules).'}`
          : `Not saved yet. Save writes ${s.file}.`,
      );
      if (s.persist === 'none') notes.push('Nothing on this server loads that file at boot; install iptables-persistent (Debian/Ubuntu) or iptables-services (RHEL) for that.');
    } else if (this.tab === 'firewalld' && d?.running) {
      const z = d.zones.find((x) => x.name === this.zone);
      if (z) notes.push(`Zone ${z.name}: target ${z.target || 'default'} · interfaces ${z.interfaces.join(', ') || '-'}${z.isDefault ? ' · default zone' : ''}. Changes apply now and are saved (permanent).`);
    }
    if (!this.safety && !this.applying) notes.push('Safety net off: a change that locks you out stays.');
    $('fw-note').hidden = !notes.length;
    $('fw-note').textContent = notes.join('  ');
    $('fw-note').classList.toggle('busy', Boolean(this.applying));
  },

  matches(text) {
    const terms = this.query.toLowerCase().split(/\s+/).filter(Boolean);
    return terms.every((t) => text.toLowerCase().includes(t));
  },

  /** After a bulk delete: what the safety net said, the rules read again. */
  async afterBulk() {
    const r = this.bulkOutcome;
    this.bulkOutcome = null;
    this.applying = false;
    if (r && (r.check === 'reverted' || r.check === 'pending')) showText(r.check === 'reverted' ? 'Change undone' : 'Locked out', `<p>${escapeHtml(r.message)}</p>`, [{ label: 'OK', value: 'ok', kind: 'primary' }]);
    await this.loadTab().catch((err) => toast(err.message, 'error'));
    this.render();
  },

  renderTable() {
    // the bulk selection: every rule of the tab, the ones shown (filled in below), the bar
    const all = bulkRules();
    const shownIds = [];
    const check = (id) => {
      shownIds.push(id);
      return `<td class="bulk-cell">${fwBulk.checkHtml(id)}</td>`;
    };
    const rowAttrs = (id) => `data-bulk-row="${escapeHtml(id)}" class="${fwBulk.rowClass(id)}"`;
    try {
      this.renderRules(check, rowAttrs);
    } finally {
      fwBulk.update(all, shownIds);
      $('fw-bulk').innerHTML = fwBulk.barHtml();
    }
  },

  renderRules(check, rowAttrs) {
    const table = $('fw-table');
    const d = this.data[this.tab];
    if (!d) {
      table.innerHTML = `<tbody><tr><td class="dempty">${this.loading ? 'Loading...' : this.error ? `<p class="form-error">${escapeHtml(this.error)}</p>` : this.overview && !this.tools().length ? 'No firewall tool on this server.' : 'Loading...'}</td></tr></tbody>`;
      return;
    }
    const busy = this.applying ? 'disabled' : '';
    const del = (key) => `<button class="btn tiny danger ${this.deleteArmed?.key === key ? 'confirm' : ''}" data-act="delete" ${busy}>${this.deleteArmed?.key === key ? 'Sure?' : 'Delete'}</button>`;
    const pill = (text) => `<span class="pill fw-act" style="--c:${ACTION_COLORS[text] ?? '#94a3b8'}">${escapeHtml(text)}</span>`;

    if (this.tab === 'ufw') {
      const rows = d.rules.filter((r) => this.matches(r.text));
      if (!d.rules.length) {
        table.innerHTML = `<tbody><tr><td class="dempty">No rules yet. Click <b>+ Add rule</b>${d.active ? '' : ', allow SSH first, then Enable'}.</td></tr></tbody>`;
        return;
      }
      table.innerHTML =
        '<thead><tr><th class="bulk-cell"></th><th>#</th><th>Action</th><th>Rule</th><th>Comment</th><th></th></tr></thead><tbody>' +
        rows
          .map((r) => {
            const f = parseUfw(r.text);
            const action = f?.action ?? splitArgs(r.text)?.[0] ?? '';
            // the rule as written, without its action, direction and comment (shown in their own columns)
            const body = f ? r.text.replace(/^\S+(\s+(in|out))?(\s+on\s+\S+)?\s*/, '').replace(/\s+comment\s+(['"]).*\1\s*$/, '') : r.text;
            return `
            <tr data-key="${r.index}" ${rowAttrs(ufwId(r))} style="--c:${ACTION_COLORS[action] ?? '#94a3b8'}">
              ${check(ufwId(r))}
              <td class="muted nowrap">${r.index}</td>
              <td class="nowrap">${pill(action)}${f && (f.direction === 'out' || f.iface) ? ` <span class="muted">${escapeHtml(f.direction)}${f.iface ? ` on ${escapeHtml(f.iface)}` : ''}</span>` : ''}</td>
              <td class="fw-rule"><code>${escapeHtml(body)}</code></td>
              <td class="muted">${escapeHtml(f?.comment ?? '')}</td>
              <td class="cactions"><div class="btn-group"><button class="btn tiny" data-act="edit" ${busy}>Edit</button>${del(`u:${r.text}`)}</div></td>
            </tr>`;
          })
          .join('') +
        '</tbody>';
      return;
    }

    if (this.tab === 'firewalld') {
      if (!d.running) {
        table.innerHTML = '<tbody><tr><td class="dempty">firewalld is not running. Start it to see and change its zones.</td></tr></tbody>';
        return;
      }
      const z = d.zones.find((x) => x.name === this.zone);
      const items = z ? Object.entries(FWD_KINDS).flatMap(([key, k]) => z[key].map((value) => ({ kind: k.kind, value }))) : [];
      const rows = items.filter((i) => this.matches(`${KIND_LABELS[i.kind]} ${i.value}`));
      if (!items.length) {
        table.innerHTML = '<tbody><tr><td class="dempty">Nothing allowed in this zone yet. Click <b>+ Add</b>.</td></tr></tbody>';
        return;
      }
      table.innerHTML =
        '<thead><tr><th class="bulk-cell"></th><th>Kind</th><th>Value</th><th></th></tr></thead><tbody>' +
        rows
          .map(
            (i) => `
            <tr data-key="${escapeHtml(`${i.kind}\n${i.value}`)}" ${rowAttrs(fwdId(i.kind, i.value))} style="--c:${i.kind === 'rich-rule' ? '#c4b5fd' : '#4ade80'}">
              ${check(fwdId(i.kind, i.value))}
              <td class="nowrap"><span class="pill fw-kind">${KIND_LABELS[i.kind]}</span></td>
              <td class="fw-rule"><code>${escapeHtml(i.value)}</code></td>
              <td class="cactions"><div class="btn-group"><button class="btn tiny" data-act="edit" ${busy}>Edit</button>${del(`f:${i.kind}\n${i.value}`)}</div></td>
            </tr>`,
          )
          .join('') +
        '</tbody>';
      return;
    }

    // iptables: one group per chain
    const html = d.chains
      .map((c) => {
        const cids = iptIds(c);
        const idOf = new Map(c.rules.map((r, i) => [r, cids[i]]));
        const rules = c.rules.filter((r) => this.matches(`${c.name} ${r.spec}`));
        if (this.query && !rules.length && !this.matches(c.name)) return '';
        const policy = c.builtin
          ? c.policy && ['ACCEPT', 'DROP'].includes(c.policy) && this.table === 'filter'
            ? `<select data-policy="${escapeHtml(c.name)}" ${busy}><option ${c.policy === 'ACCEPT' ? 'selected' : ''}>ACCEPT</option><option ${c.policy === 'DROP' ? 'selected' : ''}>DROP</option></select>`
            : `<span class="muted">policy ${escapeHtml(c.policy ?? '-')}</span>`
          : '<span class="pill fw-kind">your chain</span>';
        const head = `
          <tr class="fw-chain" data-chain="${escapeHtml(c.name)}">
            <td colspan="4"><b>${escapeHtml(c.name)}</b> ${policy} <span class="muted">${c.rules.length} rule${c.rules.length === 1 ? '' : 's'}</span></td>
            <td class="cactions"><div class="btn-group"><button class="btn tiny" data-act="add-in" ${busy}>+ Rule</button>${c.builtin ? '' : del(`c:${c.name}`).replace('data-act="delete"', 'data-act="delete-chain"')}</div></td>
          </tr>`;
        const body = rules.length
          ? rules
              .map(
                (r) => `
          <tr data-chain="${escapeHtml(c.name)}" data-key="${r.num}" ${rowAttrs(idOf.get(r))} style="--c:${ACTION_COLORS[r.target] ?? '#94a3b8'}">
            ${check(idOf.get(r))}
            <td class="muted nowrap">${r.num}</td>
            <td class="nowrap">${pill(r.target || '-')}</td>
            <td class="fw-rule"><code>${escapeHtml(r.spec)}</code></td>
            <td class="cactions"><div class="btn-group"><button class="btn tiny" data-act="edit" ${busy}>Edit</button>${del(`i:${c.name}:${r.num}`)}</div></td>
          </tr>`,
              )
              .join('')
          : '<tr class="fw-none"><td colspan="5" class="muted">No rules.</td></tr>';
        return head + body;
      })
      .join('');
    table.innerHTML = `<thead><tr><th class="bulk-cell"></th><th>#</th><th>Target</th><th>Rule</th><th></th></tr></thead><tbody>${html || '<tr><td class="dempty" colspan="5">Nothing matches.</td></tr>'}</tbody>`;
  },

  // ----- changes -----

  // Runs one change on the server; resolves with the result, or throws so a dialog can show the error.
  async apply(tool, op, body, label) {
    this.applying = this.safety ? `${label}: applying, then checking that a new SSH login still works...` : `${label}: applying...`;
    this.render();
    try {
      const res = await request('POST', `${base()}/firewall/${tool}/${op}`, { ...body, safety: this.safety });
      if (res.check === 'kept') toast(`${label}. ${res.message}`, 'ok');
      else if (res.check === 'off') toast(`${label}: done`, 'ok');
      else showText(res.check === 'reverted' ? 'Change undone' : 'Locked out', `<p class="hostkey-warn"><b>${escapeHtml(label)}</b></p><p>${escapeHtml(res.message)}</p>`, [{ label: 'OK', value: 'ok', kind: 'primary' }]);
      return res;
    } finally {
      this.applying = false;
      await this.loadTab().catch((err) => toast(err.message, 'error'));
      if (tool !== 'iptables') this.overview = await request('GET', `${base()}/firewall`).catch(() => this.overview);
      this.render();
    }
  },

  async run(tool, op, body, label) {
    try {
      return await this.apply(tool, op, body, label);
    } catch (err) {
      toast(err.message, 'error');
      return null;
    }
  },

  async op(op, extra = {}) {
    const d = this.data[this.tab];
    if (this.tab === 'ufw') {
      if (op === 'enable') {
        const sshPort = String(serverOf()?.port || 22);
        const allowsSsh = d.rules.some((r) => {
          const f = parseUfw(r.text);
          return f && ['allow', 'limit'].includes(f.action) && f.direction === 'in' && (/^(OpenSSH|SSH)$/i.test(f.app) || f.port.split(/[,]/).includes(sshPort) || f.port.split(',').some((p) => p.includes(':') && Number(p.split(':')[0]) <= sshPort && sshPort <= Number(p.split(':')[1])));
        });
        if (d.defaults.incoming !== 'allow' && !allowsSsh) {
          const r = await ask({
            title: 'Allow SSH first?',
            html: `<p>No rule allows SSH (port ${escapeHtml(sshPort)}) and incoming connections are <b>${escapeHtml(d.defaults.incoming)}</b> by default, so turning ufw on would lock you out.</p>`,
            buttons: [
              { label: `Allow ${sshPort}/tcp, then enable`, value: 'add', kind: 'primary' },
              { label: 'Enable anyway', value: 'anyway', kind: 'danger' },
            ],
          });
          if (!r) return;
          if (r.button === 'add' && !(await this.run('ufw', 'add', { text: `allow ${sshPort}/tcp comment 'SSH (added by Neximus)'` }, `Allow ${sshPort}/tcp`))) return;
        }
        return this.run('ufw', 'enable', {}, 'Enable ufw');
      }
      if (op === 'disable') {
        if (!(await ask({ title: 'Turn ufw off?', html: '<p>Every port is open again until you enable it.</p>', buttons: [{ label: 'Disable', value: 'yes', kind: 'danger' }] }))) return;
        return this.run('ufw', 'disable', {}, 'Disable ufw');
      }
      if (op === 'reload') return this.run('ufw', 'reload', {}, 'Reload ufw');
      if (op === 'default') return this.run('ufw', 'default', extra, `Default ${extra.direction}: ${extra.policy}`);
    }
    if (this.tab === 'firewalld') {
      if (op === 'start') return this.run('firewalld', 'start', {}, 'Start firewalld');
      if (op === 'stop') {
        if (!(await ask({ title: 'Stop firewalld?', html: '<p>It stops and won\'t start at boot; the server has no firewall until you start it again.</p>', buttons: [{ label: 'Stop', value: 'yes', kind: 'danger' }] }))) return;
        return this.run('firewalld', 'stop', {}, 'Stop firewalld');
      }
      if (op === 'reload') return this.run('firewalld', 'reload', {}, 'Reload firewalld');
      if (op === 'default-zone') return this.run('firewalld', 'default-zone', { zone: this.zone }, `Default zone: ${this.zone}`);
      if (op === 'masquerade') return this.run('firewalld', 'masquerade', { zone: this.zone, on: extra.on }, `Masquerade ${extra.on ? 'on' : 'off'} in ${this.zone}`);
    }
    if (this.tab === 'iptables') {
      const at = { family: this.family, table: this.table };
      if (op === 'save') return this.run('iptables', 'save', at, `Saved to ${d.saved.file}`);
      if (op === 'reload') {
        const r = await ask({
          title: 'Reload the saved rules?',
          html: `<p>The live ${this.family === '6' ? 'IPv6' : 'IPv4'} rules are replaced by <code>${escapeHtml(d.saved.file)}</code>. Rules added since it was saved (also by Docker or other tools) are gone until they add them again.</p>`,
          buttons: [{ label: 'Reload', value: 'yes', kind: 'danger' }],
        });
        if (!r) return;
        return this.run('iptables', 'reload', at, 'Reload saved rules');
      }
      if (op === 'new-chain') {
        const r = await ask({ title: 'New chain', html: `<p>A new chain in the <b>${escapeHtml(this.table)}</b> table. Jump to it from a rule with target set to its name.</p>`, input: { label: 'Name', value: '' }, buttons: [{ label: 'Create', value: 'yes', kind: 'primary' }] });
        if (!r?.value.trim()) return;
        return this.run('iptables', 'new-chain', { ...at, chain: r.value.trim() }, `Chain ${r.value.trim()}`);
      }
      if (op === 'policy') {
        if (extra.policy === 'DROP') {
          const r = await ask({
            title: `${extra.chain} policy DROP?`,
            html: `<p>Packets that no rule in <b>${escapeHtml(extra.chain)}</b> accepts are dropped. Make sure a rule accepts SSH${extra.chain === 'INPUT' ? ' and established connections (<code>-m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT</code>)' : ''} first.</p>`,
            buttons: [{ label: 'Set DROP', value: 'yes', kind: 'danger' }],
          });
          if (!r) return this.render();
        }
        return this.run('iptables', 'policy', { ...at, chain: extra.chain, policy: extra.policy }, `${extra.chain} policy ${extra.policy}`);
      }
    }
  },

  async rowAction(row, act) {
    const d = this.data[this.tab];
    if (this.tab === 'ufw') {
      const rule = d.rules.find((r) => String(r.index) === row.dataset.key);
      if (!rule) return;
      if (act === 'edit') return this.openDialog({ rule });
      if (act === 'delete' && armDelete(this, `u:${rule.text}`)) return this.run('ufw', 'delete', { old: rule.text }, `Delete rule ${rule.index}`);
    }
    if (this.tab === 'firewalld') {
      const [kind, value] = row.dataset.key.split('\n');
      if (act === 'edit') return this.openDialog({ kind, value });
      if (act === 'delete' && armDelete(this, `f:${kind}\n${value}`)) return this.run('firewalld', 'delete', { zone: this.zone, kind, old: value }, `Remove ${KIND_LABELS[kind].toLowerCase()} ${value}`);
    }
    if (this.tab === 'iptables') {
      const c = d.chains.find((x) => x.name === row.dataset.chain);
      if (!c) return;
      const at = { family: this.family, table: this.table, chain: c.name };
      if (act === 'add-in') return this.openDialog({ chain: c.name });
      if (act === 'delete-chain' && armDelete(this, `c:${c.name}`)) return this.run('iptables', 'delete-chain', at, `Delete chain ${c.name}`);
      const r = c.rules.find((x) => String(x.num) === row.dataset.key);
      if (!r) return;
      if (act === 'edit') return this.openDialog({ chain: c.name, rule: r });
      if (act === 'delete' && armDelete(this, `i:${c.name}:${r.num}`)) return this.run('iptables', 'delete', { ...at, num: r.num, old: r.line }, `Delete ${c.name} rule ${r.num}`);
    }
  },

  // ----- the Add / Edit dialog: its fields depend on the tab -----

  openDialog(what = {}) {
    const d = this.data[this.tab];
    if (!d) return;
    this.dialog = { tab: this.tab, ...what, textEdited: false };
    $('fw-error').textContent = '';
    $('fw-hint').textContent = '';
    const edit = Boolean(what.rule || what.value);
    if (this.tab === 'ufw') {
      $('fw-dialog-title').textContent = edit ? `Edit ufw rule ${what.rule.index}` : 'New ufw rule';
      const f = (what.rule && parseUfw(what.rule.text)) || { action: 'allow', direction: 'in', iface: '', port: '', proto: 'tcp', from: '', fromPort: '', to: '', app: '', comment: '' };
      $('fw-fields').innerHTML = `
        <div class="grid-3">
          <label class="field"><span>Action</span><select name="action">${UFW_ACTIONS.map((a) => `<option ${a === f.action ? 'selected' : ''}>${a}</option>`).join('')}</select></label>
          <label class="field"><span>Direction</span><select name="direction"><option value="in" ${f.direction === 'in' ? 'selected' : ''}>in (to this server)</option><option value="out" ${f.direction === 'out' ? 'selected' : ''}>out (from this server)</option></select></label>
          <label class="field"><span>Interface <small class="muted">(optional)</small></span><input name="iface" value="${escapeHtml(f.iface)}" placeholder="e.g. eth0" /></label>
        </div>
        <div class="grid-3">
          <label class="field"><span>Port(s)</span><input name="port" value="${escapeHtml(f.port)}" placeholder="22, 80,443 or 6000:6007" /></label>
          <label class="field"><span>Protocol</span><select name="proto">${['tcp', 'udp', 'any'].map((p) => `<option ${p === f.proto ? 'selected' : ''}>${p}</option>`).join('')}</select></label>
          <label class="field"><span>Or an app profile</span><select name="app"><option value="">-</option>${d.apps.map((a) => `<option ${a === f.app ? 'selected' : ''}>${escapeHtml(a)}</option>`).join('')}</select></label>
        </div>
        <div class="grid-3">
          <label class="field"><span>From <small class="muted">(empty: anywhere)</small></span><input name="from" value="${escapeHtml(f.from)}" placeholder="e.g. 203.0.113.5 or 10.0.0.0/8" /></label>
          <label class="field"><span>From port <small class="muted">(optional)</small></span><input name="fromPort" value="${escapeHtml(f.fromPort)}" /></label>
          <label class="field"><span>To <small class="muted">(empty: any)</small></span><input name="to" value="${escapeHtml(f.to)}" placeholder="an address of this server" /></label>
        </div>
        <div class="grid-2">
          <label class="field"><span>Comment</span><input name="comment" value="${escapeHtml(f.comment)}" /></label>
          <label class="field"><span>Position <small class="muted">${edit ? '(stays where it is)' : '(empty: at the end)'}</small></span><input name="position" ${edit ? 'disabled' : ''} placeholder="e.g. 1 = first" /></label>
        </div>
        <label class="field"><span>Rule <small class="muted">(what runs after <code>ufw</code>; you can also type it here)</small></span><input name="text" class="mono" value="${escapeHtml(what.rule?.text ?? '')}" /></label>`;
      if (what.rule && !parseUfw(what.rule.text)) $('fw-hint').textContent = 'This rule uses options the form does not have: edit it as text.';
      $('fw-hint').textContent ||= 'limit allows a connection but blocks an address that opens 6 or more in 30 seconds (good for SSH).';
    } else if (this.tab === 'firewalld') {
      const kind = what.kind ?? 'service';
      $('fw-dialog-title').textContent = edit ? `Edit ${KIND_LABELS[kind].toLowerCase()} in ${this.zone}` : `Add to zone ${this.zone}`;
      $('fw-fields').innerHTML = `
        <label class="field"><span>Kind</span><select name="kind" ${edit ? 'disabled' : ''}>${Object.values(FWD_KINDS).map((k) => `<option value="${k.kind}" ${k.kind === kind ? 'selected' : ''}>${k.label}</option>`).join('')}</select></label>
        <div id="fw-kind-fields"></div>
        <datalist id="fw-services">${d.services.map((s) => `<option value="${escapeHtml(s)}"></option>`).join('')}</datalist>`;
      this.kindFields(kind, what.value ?? '');
    } else {
      const chains = d.chains.map((c) => c.name);
      const chain = what.chain ?? (chains.includes('INPUT') ? 'INPUT' : chains[0]);
      const f = (what.rule && parseSpec(what.rule.spec)) || { proto: 'tcp', src: '', dst: '', in: '', out: '', dport: '', sport: '', states: [], comment: '', target: 'ACCEPT', targetOpts: '' };
      const targets = [...new Set([...TARGETS[this.table], ...chains.filter((c) => !d.chains.find((x) => x.name === c)?.builtin), f.target].filter(Boolean))];
      const protos = ['tcp', 'udp', this.family === '6' ? 'ipv6-icmp' : 'icmp', 'any'];
      if (!protos.includes(f.proto)) protos.push(f.proto);
      $('fw-dialog-title').textContent = edit ? `Edit ${chain} rule ${what.rule.num}` : `New rule in ${this.table}`;
      $('fw-fields').innerHTML = `
        <div class="grid-3">
          <label class="field"><span>Chain</span><select name="chain" ${edit ? 'disabled' : ''}>${chains.map((c) => `<option ${c === chain ? 'selected' : ''}>${escapeHtml(c)}</option>`).join('')}</select></label>
          <label class="field"><span>Position <small class="muted">${edit ? '' : '(empty: at the end)'}</small></span><input name="position" ${edit ? `disabled value="${what.rule.num}"` : 'placeholder="e.g. 1 = first"'} /></label>
          <label class="field"><span>Protocol</span><select name="proto">${protos.map((p) => `<option ${p === f.proto ? 'selected' : ''}>${p}</option>`).join('')}</select></label>
        </div>
        <div class="grid-3">
          <label class="field"><span>Source <small class="muted">(empty: any)</small></span><input name="src" value="${escapeHtml(f.src)}" placeholder="e.g. 10.0.0.0/8" /></label>
          <label class="field"><span>Destination</span><input name="dst" value="${escapeHtml(f.dst)}" /></label>
          <label class="field"><span>Destination port(s)</span><input name="dport" value="${escapeHtml(f.dport)}" placeholder="22, 80,443 or 6000:6007" /></label>
        </div>
        <div class="grid-3">
          <label class="field"><span>In interface</span><input name="in" value="${escapeHtml(f.in)}" placeholder="e.g. eth0" /></label>
          <label class="field"><span>Out interface</span><input name="out" value="${escapeHtml(f.out)}" /></label>
          <label class="field"><span>Source port(s)</span><input name="sport" value="${escapeHtml(f.sport)}" /></label>
        </div>
        <div class="field"><span>Connection state <small class="muted">(empty: any)</small></span><div class="fw-states">${STATES.map((s) => `<label class="check small"><input type="checkbox" name="state" value="${s}" ${f.states.includes(s) ? 'checked' : ''} /><span>${s}</span></label>`).join('')}</div></div>
        <div class="grid-3">
          <label class="field"><span>Target</span><select name="target">${targets.map((t) => `<option ${t === f.target ? 'selected' : ''}>${escapeHtml(t)}</option>`).join('')}</select></label>
          <label class="field"><span>Target options</span><input name="targetOpts" value="${escapeHtml(f.targetOpts)}" placeholder="e.g. --to-destination 10.0.0.5:80" /></label>
          <label class="field"><span>Comment</span><input name="comment" value="${escapeHtml(f.comment)}" /></label>
        </div>
        <label class="field"><span>Rule <small class="muted">(the options after the chain; you can also type them here)</small></span><input name="text" class="mono" value="${escapeHtml(what.rule?.spec ?? '')}" /></label>`;
      if (what.rule && !parseSpec(what.rule.spec)) $('fw-hint').textContent = 'This rule uses options the form does not have: edit it as text.';
    }
    // a rule the form can't show is edited as text only, so a field can't overwrite it
    const textOnly = (this.tab === 'ufw' && what.rule && !parseUfw(what.rule.text)) || (this.tab === 'iptables' && what.rule && !parseSpec(what.rule.spec));
    if (textOnly) {
      this.dialog.textEdited = true;
      for (const el of $('fw-fields').querySelectorAll('input, select, textarea')) if (el.name !== 'text') el.disabled = true;
    }
    if (!$('fw-form').elements.text?.value) this.syncText();
    $('fw-dialog').showModal();
    ($('fw-form').querySelector('input:not([disabled]):not([type=checkbox])') ?? $('fw-save')).focus();
  },

  kindFields(kind, value = '') {
    const [portPart, protoPart] = kind === 'port' ? value.split('/') : [];
    const fwd = Object.fromEntries(kind === 'forward-port' ? value.split(':').map((p) => p.split('=')) : []);
    const protoSel = (name, cur) => `<select name="${name}">${['tcp', 'udp', 'sctp', 'dccp'].map((p) => `<option ${p === cur ? 'selected' : ''}>${p}</option>`).join('')}</select>`;
    const html = {
      service: `<label class="field"><span>Service <small class="muted">(predefined by firewalld, e.g. http, https, ssh)</small></span><input name="value" list="fw-services" value="${escapeHtml(value)}" /></label>`,
      port: `<div class="grid-2"><label class="field"><span>Port or range</span><input name="port" value="${escapeHtml(portPart ?? '')}" placeholder="e.g. 8080 or 3000-3010" /></label><label class="field"><span>Protocol</span>${protoSel('proto', protoPart ?? 'tcp')}</label></div>`,
      source: `<label class="field"><span>Source <small class="muted">(everything from it uses this zone)</small></span><input name="value" value="${escapeHtml(value)}" placeholder="e.g. 10.0.0.0/8" /></label>`,
      protocol: `<label class="field"><span>Protocol</span><input name="value" value="${escapeHtml(value)}" placeholder="e.g. icmp, gre" /></label>`,
      'forward-port': `<div class="grid-2"><label class="field"><span>Port</span><input name="port" value="${escapeHtml(fwd.port ?? '')}" placeholder="e.g. 80" /></label><label class="field"><span>Protocol</span>${protoSel('proto', fwd.proto ?? 'tcp')}</label></div>
        <div class="grid-2"><label class="field"><span>To port</span><input name="toport" value="${escapeHtml(fwd.toport ?? '')}" placeholder="e.g. 8080" /></label><label class="field"><span>To address <small class="muted">(empty: this server)</small></span><input name="toaddr" value="${escapeHtml(fwd.toaddr ?? '')}" /></label></div>`,
      'rich-rule': `<label class="field"><span>Rich rule</span><textarea name="value" rows="3" class="mono">${escapeHtml(value)}</textarea></label>`,
    }[kind];
    $('fw-kind-fields').innerHTML = html;
    const rule = kind === 'rich-rule' && $('fw-kind-fields').querySelector('textarea');
    if (rule) upgradeTextarea(rule, { language: 'text', lineNumbers: false, wrap: true });
    $('fw-hint').textContent =
      kind === 'rich-rule'
        ? 'e.g. rule family="ipv4" source address="203.0.113.0/24" service name="ssh" accept'
        : kind === 'forward-port'
          ? 'Forwarding to another address also needs Masquerade on.'
          : '';
  },

  // the rule text from the form (until the text was typed by hand)
  syncText() {
    const form = $('fw-form');
    const e = form.elements;
    if (!e.text || this.dialog.textEdited) return;
    const v = (name) => e[name]?.value.trim() ?? '';
    if (this.dialog.tab === 'ufw') {
      e.text.value = ufwText({ action: v('action'), direction: v('direction'), iface: v('iface'), port: v('port'), proto: v('proto'), from: v('from'), fromPort: v('fromPort'), to: v('to'), app: v('app'), comment: v('comment') });
    } else {
      e.text.value = specText({
        proto: v('proto'),
        src: v('src'),
        dst: v('dst'),
        in: v('in'),
        out: v('out'),
        dport: v('dport'),
        sport: v('sport'),
        states: [...form.querySelectorAll('input[name=state]:checked')].map((x) => x.value),
        comment: v('comment'),
        target: v('target'),
        targetOpts: v('targetOpts'),
      });
    }
  },

  async save() {
    const dlg = this.dialog;
    const e = $('fw-form').elements;
    const v = (name) => e[name]?.value.trim() ?? '';
    $('fw-error').textContent = '';
    let call;
    if (dlg.tab === 'ufw') {
      const text = v('text');
      if (!text) return ($('fw-error').textContent = 'Fill in a port, an app profile or an address.');
      if (dlg.rule) {
        const rules = this.data.ufw.rules;
        const before = rules.filter((r) => r.index < dlg.rule.index && !v6Only(r.text)).length;
        call = ['ufw', 'update', { old: dlg.rule.text, text, position: v6Only(dlg.rule.text) ? undefined : before + 1 }, `Rule ${dlg.rule.index} saved`];
      } else call = ['ufw', 'add', { text, position: v('position') || undefined }, 'Rule added'];
    } else if (dlg.tab === 'firewalld') {
      const kind = dlg.kind ?? v('kind');
      let value = v('value');
      if (kind === 'port') value = `${v('port')}/${v('proto')}`;
      if (kind === 'forward-port') value = `port=${v('port')}:proto=${v('proto')}${v('toport') ? `:toport=${v('toport')}` : ''}${v('toaddr') ? `:toaddr=${v('toaddr')}` : ''}`;
      if (dlg.value) call = ['firewalld', 'update', { zone: this.zone, kind, old: dlg.value, value }, `${KIND_LABELS[kind]} saved`];
      else call = ['firewalld', 'add', { zone: this.zone, kind, value }, `${KIND_LABELS[kind]} ${value} added`];
    } else {
      const spec = v('text');
      const at = { family: this.family, table: this.table, chain: dlg.rule ? dlg.chain : v('chain') };
      if (dlg.rule) call = ['iptables', 'update', { ...at, num: dlg.rule.num, old: dlg.rule.line, spec }, `${at.chain} rule ${dlg.rule.num} saved`];
      else call = ['iptables', 'add', { ...at, spec, position: v('position') || undefined }, `Rule added to ${at.chain}`];
    }
    $('fw-save').disabled = true;
    try {
      const res = await this.apply(...call);
      $('fw-dialog').close();
      return res;
    } catch (err) {
      $('fw-error').textContent = err.message;
    } finally {
      $('fw-save').disabled = false;
    }
  },
};

// ---------- events ----------

$('fw-tabs').addEventListener('click', (e) => {
  const tab = e.target.closest('[data-tab]');
  if (tab) fw.setTab(tab.dataset.tab);
});
$('fw-controls').addEventListener('click', (e) => {
  const b = e.target.closest('[data-op]');
  if (b) fw.op(b.dataset.op);
});
$('fw-controls').addEventListener('change', (e) => {
  const t = e.target;
  if (t.dataset.default) fw.op('default', { direction: t.dataset.default, policy: t.value });
  else if (t.id === 'fw-zone') {
    fw.zone = t.value;
    fw.render();
  } else if (t.id === 'fw-masq') fw.op('masquerade', { on: t.checked });
  else if (t.id === 'fw-family' || t.id === 'fw-iptable') {
    if (t.id === 'fw-family') fw.family = t.value;
    else fw.table = t.value;
    remember('neximus.fwFamily', fw.family);
    remember('neximus.fwTable', fw.table);
    fw.data.iptables = null;
    fw.render();
    fw.reloadTab();
  }
});
$('fw-table').addEventListener('click', (e) => {
  const b = e.target.closest('[data-act]');
  const row = e.target.closest('tr');
  if (b && row) fw.rowAction(row, b.dataset.act);
});
// The right-click menu of a rule, as the desktop app's: edit, copy the rule, a rule in this chain, delete.
$('fw-table').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('tr[data-key]');
  if (!row || !fw.data[fw.tab]) return;
  e.preventDefault();
  const d = fw.data[fw.tab];
  let text = '';
  if (fw.tab === 'ufw') text = `ufw ${d.rules.find((r) => String(r.index) === row.dataset.key)?.text ?? ''}`;
  else if (fw.tab === 'firewalld') text = row.dataset.key.split('\n')[1] ?? '';
  else text = d.chains.find((c) => c.name === row.dataset.chain)?.rules.find((r) => String(r.num) === row.dataset.key)?.line ?? '';
  // deleting from the menu asks once (the button's second click does the same)
  const del = () => {
    fw.deleteArmed = null;
    const key = fw.tab === 'ufw' ? `u:${d.rules.find((r) => String(r.index) === row.dataset.key)?.text}` : fw.tab === 'firewalld' ? `f:${row.dataset.key}` : `i:${row.dataset.chain}:${row.dataset.key}`;
    fw.deleteArmed = { key, timer: setTimeout(() => (fw.deleteArmed = null), 3000) };
    fw.rowAction(row, 'delete');
  };
  contextMenu(e.clientX, e.clientY, [
    { label: 'Edit...', run: () => fw.rowAction(row, 'edit') },
    fw.tab === 'iptables' ? { label: '+ Rule in this chain...', run: () => fw.rowAction(row, 'add-in') } : null,
    { label: 'Copy the rule', run: () => copyText(text.trim()).then((ok) => toast(ok ? 'Rule copied' : 'The browser did not allow copying.', ok ? 'ok' : 'error')) },
    '-',
    { label: 'Delete...', danger: true, run: async () => {
      const r = await ask({ title: 'Delete this rule?', html: `<pre class="inspect">${escapeHtml(text)}</pre>`, buttons: [{ label: 'Delete', value: 'yes', kind: 'danger' }] });
      if (r) del();
    } },
  ]);
});
$('fw-table').addEventListener('change', (e) => {
  const sel = e.target.closest('[data-policy]');
  if (sel) fw.op('policy', { chain: sel.dataset.policy, policy: sel.value });
});
fwBulk.attach($('fw-tablewrap'), $('fw-bulk'));
$('fw-table').addEventListener('dblclick', (e) => {
  const row = e.target.closest('tr[data-key]');
  if (row && !e.target.closest('button, select, .bulk-check') && !fwBulk.selected().length) fw.rowAction(row, 'edit');
});
$('fw-search').addEventListener('input', (e) => {
  fw.query = e.target.value;
  fw.renderTable();
});
$('fw-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.target.value = '';
    fw.query = '';
    fw.renderTable();
    e.target.blur();
  }
});
$('fw-safety').checked = fw.safety;
$('fw-safety').addEventListener('change', (e) => {
  fw.safety = e.target.checked;
  remember('neximus.fwSafety', fw.safety ? 'on' : 'off');
  fw.renderNote();
});
$('fw-refresh').addEventListener('click', () => fw.refresh());
$('fw-new').addEventListener('click', () => fw.openDialog());
$('fw-form').addEventListener('input', (e) => {
  if (e.target.name === 'text') fw.dialog.textEdited = true;
  else fw.syncText();
});
$('fw-form').addEventListener('change', (e) => {
  if (e.target.name === 'kind') fw.kindFields(e.target.value);
  else if (e.target.name !== 'text') fw.syncText();
});
$('fw-form').addEventListener('submit', (e) => {
  e.preventDefault();
  fw.save();
});
wireDialogClose('fw-dialog');
wireBar('fw');

export const firewallMenu = registerLinuxMenu('firewall', fw);
