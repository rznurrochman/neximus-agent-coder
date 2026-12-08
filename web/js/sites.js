import { upgradeTextarea } from './editor/code-editor.js';
import { openFilesFor } from './files.js';
import { linuxShared, registerLinuxMenu } from './linux.js';
import { contextMenu } from './sql-api.js';
import { escapeHtml, toast } from './ui.js';

// The Sites menu (Nginx Manager): static and PHP websites on the server picked in the Services / Cron Jobs /
// Firewall / Proxy menus (same connection), on the Proxy menu's nginx engine. Deploys make releases with an atomic
// switch and one-click rollback. See server/sites.js.

const { request, renderBar, renderOffline, wireBar, showText, wireDialogClose, connected, base, status } = linuxShared;
const $ = (id) => document.getElementById(id);
const esc = escapeHtml;

const TABS = { sites: { label: 'Sites' }, log: { label: 'Log' }, setup: { label: 'Setup' } };
const PRESET_COLORS = { static: '#22d3ee', spa: '#a78bfa', php: '#818cf8', laravel: '#f87171', wordpress: '#38bdf8' };

const checkbox = (name, label, checked, title = '', attrs = '') => `<label class="check" ${title ? `title="${esc(title)}"` : ''}><input type="checkbox" name="${name}" ${checked ? 'checked' : ''} ${attrs} /><span>${label}</span></label>`;
const field = (label, inner, hint = '') => `<label class="field"><span>${label}${hint ? ` <small class="muted">${hint}</small>` : ''}</span>${inner}</label>`;
const input = (name, value = '', attrs = '') => `<input name="${name}" value="${esc(value ?? '')}" spellcheck="false" ${attrs} />`;
const select = (name, options, value, attrs = '') => `<select name="${name}" ${attrs}>${options.map(([v, l]) => `<option value="${esc(v)}" ${String(v) === String(value) ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>`;
const area = (name, value, rows, attrs = '') => `<textarea name="${name}" rows="${rows}" spellcheck="false" ${attrs}>${esc(value ?? '')}</textarea>`;
const releaseTime = (r) => {
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})/.exec(r ?? '');
  if (!m || r.startsWith('00000000')) return '';
  return new Date(Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6])).toLocaleString();
};

const st = {
  key: () => base(),
  loaded: null,
  tab: 'sites',
  overview: null,
  data: null,
  query: '',
  deleteArmed: null,
  searchInput: 'st-search',
  loading: false,
  error: '',
  jobs: new Map(),
  dialog: null, // { kind, site }
  log: { site: '', which: 'error', lines: 200, text: '' },
  agents: [],

  reset() {
    this.loaded = null;
    this.overview = null;
    this.data = null;
    this.error = '';
    this.log.text = '';
  },

  ready() {
    return Boolean(this.overview?.server.nginx.ready);
  },

  async refresh({ fresh = false } = {}) {
    if (!connected()) return this.render();
    const key = this.key();
    this.loading = true;
    this.render();
    try {
      this.overview = await request('GET', `${base()}/sites${fresh ? '?fresh=1' : ''}`);
      this.error = '';
      this.data = this.ready() ? await request('GET', `${base()}/sites/list`) : null;
      if (!this.ready() && this.tab !== 'setup') this.tab = 'setup';
      this.loaded = key;
    } catch (err) {
      this.error = err.message;
    } finally {
      this.loading = false;
      this.render();
    }
    if (this.tab === 'log') this.loadLog();
  },

  render() {
    renderBar('st');
    renderOffline('st', { ready: () => true, problem: () => '' });
    if (!connected()) return;
    const ready = this.ready();
    $('st-tabs').innerHTML = Object.entries(TABS)
      .map(([k, t]) => {
        const off = !ready && k !== 'setup';
        const count = k === 'sites' && ready ? this.data?.sites.length : undefined;
        return `<button class="dtab ${k === this.tab ? 'active' : ''}" data-tab="${k}" ${off ? 'disabled title="Finish the Setup tab first"' : ''}>${t.label}${count ? ` <b>${count}</b>` : ''}</button>`;
      })
      .join('');
    $('st-new').hidden = !ready || this.tab !== 'sites';
    $('st-search').hidden = this.tab !== 'sites';
    this.renderNote();
    this.renderBody();
  },

  renderNote() {
    const running = [...this.jobs.values()].filter((j) => j.state === 'running');
    const parts = [];
    if (this.loading) parts.push('Reading the server...');
    if (this.error) parts.push(`<span class="form-error">${esc(this.error)}</span>`);
    for (const j of running) parts.push(`&#9203; ${esc(j.title)}: running for ${Math.round((Date.now() - j.startedAt) / 1000)} s... <button type="button" class="linkish" data-act="show-job" data-job="${esc(j.id)}">show</button>`);
    if (this.ready() && this.tab === 'sites' && !this.error) parts.push('<span class="muted">Sites share nginx, certificates and access lists with the Proxy menu; a domain can be served by one of them only. Every nginx change is tested with <code>nginx -t</code> first.</span>');
    $('st-note').hidden = !parts.length;
    $('st-note').innerHTML = parts.join('<br />');
  },

  matches(s) {
    const q = this.query.trim().toLowerCase();
    return !q || `${s.name} ${s.domains.join(' ')} ${s.preset} ${s.php?.version ?? ''}`.toLowerCase().includes(q);
  },

  certName(id) {
    if (!id) return '';
    const c = this.data?.certificates.find((x) => x.id === id);
    return c ? c.name : id.replace(/^(le|custom):/, '');
  },

  renderBody() {
    const body = $('st-body');
    if (this.tab === 'setup') body.innerHTML = this.setupHtml();
    else if (this.tab === 'log') body.innerHTML = this.logHtml();
    else body.innerHTML = this.sitesHtml();
    for (const table of body.querySelectorAll('table.px-table')) {
      const labels = [...table.querySelectorAll('thead th')].map((th) => th.textContent.trim());
      for (const tr of table.querySelectorAll('tbody tr')) [...tr.children].forEach((td, i) => (td.dataset.label = labels[i] ?? ''));
    }
  },

  sitesHtml() {
    if (!this.data) return this.loading ? '' : '<div class="empty">Nothing to show yet.</div>';
    const rows = this.data.sites.filter((s) => this.matches(s));
    if (!rows.length) {
      return this.query
        ? '<div class="empty">No match.</div>'
        : `<div class="empty st-empty"><b>No sites yet</b><p>A site is a folder in /var/www served by nginx: static files, a single-page app, PHP, Laravel or WordPress. Deploy from a folder on this PC (an agent's project), from git, or from a ZIP.</p><button class="btn primary" data-act="new">+ Site</button></div>`;
    }
    return `<table class="dtable px-table st-table"><thead><tr><th>Site</th><th>Domains</th><th>Live release</th><th>SSL</th><th>On</th><th></th></tr></thead><tbody>${rows
      .map((s) => {
        const key = s.id;
        const rt = s.runtime;
        const color = PRESET_COLORS[s.preset] ?? '#94a3b8';
        const live = !rt?.present
          ? '<span class="muted">not on the server yet</span>'
          : rt.current && !rt.current.startsWith('00000000')
            ? `<span title="${esc(rt.current)}">${esc(releaseTime(rt.current))}</span> <small class="muted">${rt.releases.length} release${rt.releases.length === 1 ? '' : 's'}</small>`
            : '<span class="muted">nothing deployed yet</span>';
        const maint = rt?.maintenance ? ' <span class="pill" style="--c:var(--warn)" title="Visitors see the maintenance page (503)">maintenance</span>' : '';
        const busy = s.deploying ? ' <span class="pill" style="--c:var(--accent-2)">deploying...</span>' : '';
        const ssl = s.certificate ? `<span class="pill" style="--c:var(--good)">${esc(this.certName(s.certificate))}</span>${s.forceSsl ? ' <small class="muted">forced</small>' : ''}` : '<span class="muted">HTTP only</span>';
        const domains = s.domains.map((d) => `<a href="${s.certificate ? 'https' : 'http'}://${esc(d)}" target="_blank" rel="noopener">${esc(d)}</a>`).join('<br />');
        const toggle = `<label class="switch" title="${s.enabled ? 'On: click to switch off (nginx stops serving it; files stay)' : 'Off: click to switch on'}"><input type="checkbox" data-act="toggle" ${s.enabled ? 'checked' : ''} /><span class="track"></span><span class="switch-label">${s.enabled ? 'ON' : 'OFF'}</span></label>`;
        return `<tr data-key="${esc(key)}" style="--c:${s.enabled ? color : 'var(--muted)'}">
          <td><b>${esc(s.name)}</b><br /><span class="pill" style="--c:${color}">${esc(this.overview?.presets[s.preset]?.label ?? s.preset)}</span>${s.php ? ` <small class="muted">PHP ${esc(s.php.version)}</small>` : ''}</td>
          <td>${domains}</td>
          <td>${live}${maint}${busy}</td>
          <td>${ssl}</td>
          <td>${toggle}</td>
          <td class="px-actions"><button class="btn small primary" data-act="deploy" ${s.deploying ? 'disabled' : ''}>Deploy</button><button class="btn small" data-act="releases">Releases</button><button class="btn small" data-act="edit">Edit</button><button class="btn small icon" data-act="more" title="More: maintenance, files, logs, database, delete" aria-label="More">&#8943;</button><button class="btn small icon danger" data-act="delete" title="Delete" aria-label="Delete">&#128465;</button></td>
        </tr>`;
      })
      .join('')}</tbody></table>`;
  },

  // ----- setup tab -----

  setupHtml() {
    const o = this.overview;
    if (!o) return this.loading ? '' : '<div class="empty">Could not read the server.</div>';
    const n = o.server.nginx;
    const php = o.php;
    const line = (ok, label, detail, action = '') => `<div class="px-check"><span class="px-dot ${ok === true ? 'ok' : ok === 'warn' ? 'warn' : 'off'}"></span><div><b>${label}</b><div class="muted">${detail}</div></div><span class="spacer"></span>${action}</div>`;
    const installed = new Set(php.fpm.map((f) => f.version));
    const phpRows = o.versions
      .map((v) => {
        const f = php.fpm.find((x) => x.version === v);
        return line(f ? true : 'off', `PHP ${v} (FPM)`, f ? `${esc(f.bin)} · pools in ${esc(f.poolDir)} · service ${esc(f.service)}` : 'not installed', f ? '' : o.installs.php[v] ? `<button class="btn small" data-install="php" data-version="${v}">Install PHP ${v}</button>` : '<span class="muted">install by hand</span>');
      })
      .join('');
    return `<div class="px-setup">
      <section><h4>nginx <small class="muted">(shared with the Proxy menu)</small></h4>
        ${o.server.docker.npm === 'running' ? '<p class="form-error">The Nginx Proxy Manager container runs on this server and holds ports 80 and 443: sites need the native nginx. Use one or the other.</p>' : ''}
        ${line(n.installed, 'nginx', n.installed ? `${esc(n.version)} · ${n.running ? 'running' : 'not running'} · runs as ${esc(php.nginxUser)}` : 'not installed: install it in the Proxy menu\'s Setup tab', n.installed ? '' : '<button class="btn small" data-act="go-proxy">Open Proxy setup</button>')}
        ${line(n.ready, 'Neximus in nginx', n.ready ? `Sites live in /etc/nginx/neximus/http/site-*.conf; their files in /var/www/&lt;name&gt;` : 'not set up yet', n.installed && !n.ready ? '<button class="btn small primary" data-act="setup">Set up</button>' : '')}
        ${line(php.brotli ? true : 'warn', 'Brotli module', php.brotli ? 'available: sites can switch brotli on' : 'not found: sites use gzip')}
      </section>
      <section><h4>PHP</h4>
        <p class="muted">Each PHP site gets its own PHP-FPM pool running as its own system user (<code>nx-&lt;name&gt;</code>), so one site cannot read another's files.</p>
        ${phpRows}
        ${line(php.composer ? true : installed.size ? 'off' : 'warn', 'composer', php.composer ? esc(php.composer) : 'not installed: Laravel and other composer projects need it', !php.composer && installed.size ? '<button class="btn small" data-install="composer">Install composer</button>' : '')}
      </section>
      <section><h4>Deploy tools &amp; database</h4>
        ${line(php.git ? true : 'warn', 'git', php.git ? 'installed: sites can deploy from a repository' : 'not installed: only needed for git deploys')}
        ${line(php.unzip ? true : 'warn', 'unzip', php.unzip ? 'installed' : 'not installed: only needed to deploy a .zip (a .tar.gz works without it)')}
        ${line(php.db.installed ? (php.db.rootAccess ? true : 'warn') : 'off', 'MariaDB / MySQL', php.db.installed ? `${esc(php.db.version)}${php.db.rootAccess ? ' · Neximus can create databases' : ' · root needs a password here, so Neximus cannot create databases'}` : 'not installed', php.db.installed ? '' : o.installs.db ? '<button class="btn small" data-install="db">Install MariaDB</button>' : '')}
      </section>
      <section><h4>Certificates</h4><p class="muted">Let's Encrypt and uploaded certificates are made in the <button type="button" class="linkish" data-act="go-proxy">Proxy menu &gt; Certificates</button>; every site can use them.</p></section>
    </div>`;
  },

  // ----- log tab -----

  logHtml() {
    const sites = this.data?.sites ?? [];
    if (!sites.length) return '<div class="empty">No sites yet.</div>';
    if (!sites.some((s) => s.id === this.log.site)) this.log.site = sites[0].id;
    const which = [['error', 'nginx errors'], ['access', 'nginx requests'], ['php', 'PHP errors'], ['deploy', 'deploys']];
    return `<div class="px-logbar">${select('site', sites.map((s) => [s.id, s.name]), this.log.site)} ${select('which', which, this.log.which)} ${select('lines', [[100, '100 lines'], [200, '200 lines'], [500, '500 lines'], [2000, '2000 lines']], this.log.lines)} <button class="btn small" data-act="log-refresh" title="Refresh">&#8635;</button> <label class="check"><input type="checkbox" data-act="log-live" ${this.log.live ? 'checked' : ''} /><span>Live</span></label></div><pre class="px-pre">${esc(this.log.text || 'Loading...')}</pre>`;
  },

  async loadLog() {
    if (!this.log.site) {
      this.renderBody();
      if (!this.log.site) return;
    }
    try {
      const r = await request('GET', `${base()}/sites/${encodeURIComponent(this.log.site)}/log?which=${this.log.which}&lines=${this.log.lines}`);
      this.log.text = r.text || '(empty)';
    } catch (err) {
      this.log.text = err.message;
    }
    if (this.tab === 'log') {
      const pre = $('st-body').querySelector('pre');
      if (pre) {
        const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 20;
        pre.textContent = this.log.text;
        if (atEnd) pre.scrollTop = pre.scrollHeight;
      } else this.renderBody();
    }
  },

  // ----- jobs (deploys, installs) -----

  async confirmRun(title, command) {
    const r = await showText(title, `<p>Neximus runs this on the server as root:</p><pre class="px-pre">${esc(command)}</pre>`, [{ label: 'Run', value: 'run', kind: 'primary' }]);
    return r?.button === 'run';
  },

  // Follows a job; a deploy shows its output live in a dialog.
  async follow(res, { live = false } = {}) {
    let job = res.job;
    this.jobs.set(job.id, job);
    this.renderNote();
    if (live) this.showJob(job.id);
    else toast(`${job.title}: started`, 'ok');
    while (job.state === 'running') {
      await new Promise((r) => setTimeout(r, 1200));
      try {
        job = await request('GET', `/api/sites/jobs/${job.id}`);
      } catch (err) {
        job = { ...job, state: 'failed', error: err.message };
      }
      this.jobs.set(job.id, job);
      this.updateJobView(job);
      this.renderNote();
    }
    this.jobs.delete(job.id);
    this.renderNote();
    if (job.state === 'done') toast(`${job.title}: done`, 'ok');
    else toast(`${job.title}: ${job.error}`, 'error');
    if (!live && (job.output || job.state === 'failed')) await showText(job.title, `${job.state === 'failed' ? `<p class="form-error">${esc(job.error)}</p>` : ''}${job.output ? `<pre class="px-pre">${esc(job.output)}</pre>` : ''}`);
    await this.refresh({ fresh: true });
  },

  showJob(jobId) {
    const job = this.jobs.get(jobId);
    if (!job) return;
    showText(job.title, `<p class="st-jobstate" id="st-jobstate"></p><pre class="px-pre st-joblog" id="st-joblog"></pre><p class="muted">The deploy keeps running when you close this.</p>`);
    this.updateJobView(job);
  },

  updateJobView(job) {
    const log = $('st-joblog');
    const state = $('st-jobstate');
    if (!log || !$('files-dialog').open || !$('files-dialog-title').textContent.startsWith(job.title)) return;
    const atEnd = log.scrollTop + log.clientHeight >= log.scrollHeight - 20;
    log.textContent = job.output || '...';
    if (atEnd) log.scrollTop = log.scrollHeight;
    state.innerHTML = job.state === 'running' ? `&#9203; running for ${Math.round((Date.now() - job.startedAt) / 1000)} s...` : job.state === 'done' ? '<span style="color:var(--good)">Done.</span>' : `<span class="form-error">${esc(job.error)}</span>`;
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

  async setupAction(el) {
    const o = this.overview;
    if (el.dataset.install) {
      const what = el.dataset.install;
      const version = el.dataset.version ?? '';
      const cmd = what === 'php' ? o.installs.php[version] : what === 'db' ? o.installs.db : o.installs.composer;
      if (!(await this.confirmRun(what === 'php' ? `Install PHP ${version}` : what === 'db' ? 'Install MariaDB' : 'Install composer', cmd))) return;
      try {
        await this.follow(await request('POST', `${base()}/sites/install/${what}`, { version }));
      } catch (err) {
        toast(err.message, 'error');
      }
      return;
    }
    const act = el.dataset.act;
    if (act === 'go-proxy') return document.querySelector('.view-tab[data-view=proxy]')?.click();
    if (act === 'setup') {
      if (!(await showText('Set up Neximus in nginx', '<p>Neximus adds one include line and its own folder <code>/etc/nginx/neximus</code> to nginx (the same setup as the Proxy menu). Nothing else in your nginx config changes; <code>nginx -t</code> checks it before nginx reloads.</p>', [{ label: 'Set up', value: 'ok', kind: 'primary' }]))) return;
      return this.act(() => request('POST', `${base()}/sites/setup`));
    }
  },

  // ----- dialogs -----

  findSite(id) {
    return this.data?.sites.find((s) => s.id === id) ?? null;
  },

  async loadAgents() {
    try {
      this.agents = (await request('GET', '/api/agents')).map((a) => ({ name: a.name, folder: a.folder }));
    } catch {
      this.agents = [];
    }
  },

  async openDialog(kind, site = null) {
    if (kind === 'site' || kind === 'deploy') await this.loadAgents();
    this.dialog = { kind, site };
    const titles = { site: site ? `Edit ${site.name}` : 'New site', deploy: `Deploy ${site?.name}`, releases: `Releases of ${site?.name}`, database: `Database of ${site?.name}` };
    $('st-dialog-title').textContent = titles[kind] ?? '';
    $('st-error').textContent = '';
    $('st-fields').innerHTML = kind === 'site' ? this.siteForm(site ?? {}) : kind === 'deploy' ? this.deployForm(site) : kind === 'releases' ? this.releasesHtml(site) : this.databaseHtml(site);
    const sections = [...$('st-fields').querySelectorAll('[data-section]')];
    $('st-dtabs').innerHTML = sections.length > 1 ? sections.map((s) => `<button type="button" class="dtab" data-section="${s.dataset.section}">${esc(s.dataset.label)}</button>`).join('') : '';
    $('st-save').hidden = kind === 'releases' || kind === 'database';
    $('st-dialog').querySelector('[data-close]').textContent = $('st-save').hidden ? 'Close' : 'Cancel';
    $('st-save').textContent = kind === 'deploy' ? 'Deploy' : site ? 'Save' : 'Create';
    this.showSection(sections[0]?.dataset.section ?? '');
    if (kind === 'site') this.syncPreset(false);
    if (kind === 'deploy') this.syncSource();
    $('st-dialog').showModal();
    for (const t of $('st-fields').querySelectorAll('textarea[data-lang]')) upgradeTextarea(t, { language: t.dataset.lang, lineNumbers: false });
    $('st-fields').querySelector('input:not([type=hidden]):not([disabled]), select')?.focus();
  },

  showSection(name) {
    for (const s of $('st-fields').querySelectorAll('[data-section]')) s.hidden = s.dataset.section !== name;
    for (const b of $('st-dtabs').querySelectorAll('[data-section]')) b.classList.toggle('active', b.dataset.section === name);
  },

  certOptions(value) {
    const certs = this.data?.certificates ?? [];
    return [['', 'None (HTTP only)'], ...certs.map((c) => [c.id, `${c.name}  (${c.domains.slice(0, 3).join(', ')}${c.domains.length > 3 ? ', ...' : ''})`])].concat(value && !certs.some((c) => c.id === value) ? [[value, `${value} (missing)`]] : []);
  },

  folderPicker(value) {
    const agents = this.agents.length ? `<select data-act="pick-agent" title="Use an agent's project folder"><option value="">Agent folder...</option>${this.agents.map((a) => `<option value="${esc(a.folder)}">${esc(a.name)}</option>`).join('')}</select>` : '';
    return `<div class="st-folder">${input('localFolder', value ?? '', 'placeholder="/home/me/projects/my-site"')}${agents}<button type="button" class="btn small" data-act="browse">Browse...</button></div>`;
  },

  siteForm(s) {
    const o = this.overview;
    const isNew = !s.id;
    const p = s.php ?? {};
    const versions = o.versions.map((v) => [v, `PHP ${v}${o.php.fpm.some((f) => f.version === v) ? '' : ' (not installed)'}`]);
    const presetOptions = Object.entries(o.presets).map(([k, v]) => [k, v.label]);
    return `<div data-section="details" data-label="Details">
        <div class="grid-2">${field('Name', input('name', s.name ?? '', `placeholder="my-site" ${isNew ? '' : 'disabled'}`), isNew ? 'folder /var/www/&lt;name&gt; and user nx-&lt;name&gt;' : 'cannot change')}${field('Type', select('preset', presetOptions, s.preset ?? 'static'))}</div>
        ${field('Domain names', area('domains', (s.domains ?? []).join(', '), 2, 'placeholder="example.com, www.example.com"'), 'comma or space separated')}
        <div class="grid-2">${field('Web root', input('webroot', s.webroot ?? '', 'placeholder="(the release folder itself)"'), 'folder inside the release that nginx serves, e.g. public')}${field('Releases to keep', input('keep', s.keep ?? 5, 'type="number" min="1" max="30"'))}</div>
        <div class="px-checks">${checkbox('enabled', 'On', s.enabled ?? true)}</div>
      </div>
      <div data-section="deploy" data-label="Deploy">
        <div class="px-checks px-radios">
          <label class="check"><input type="radio" name="source" value="local" ${(s.source ?? 'local') === 'local' ? 'checked' : ''} /><span>Folder on this PC</span></label>
          <label class="check"><input type="radio" name="source" value="git" ${s.source === 'git' ? 'checked' : ''} /><span>Git (cloned on the server)</span></label>
          <label class="check"><input type="radio" name="source" value="upload" ${s.source === 'upload' ? 'checked' : ''} /><span>Upload a ZIP each time</span></label>
        </div>
        <div data-for="local">${field('Folder on this PC', this.folderPicker(s.localFolder))}
          <div class="grid-2">${field('Build folder (optional)', input('buildDir', s.buildDir ?? '', 'placeholder="dist"'), 'only this subfolder is sent')}${field('Leave out', area('exclude', s.exclude ?? '.git\nnode_modules\n.env', 3), 'one pattern per line')}</div></div>
        <div data-for="git"><div class="grid-2">${field('Repository', input('repo', s.repo ?? '', 'placeholder="git@github.com:me/site.git"'))}${field('Branch', input('branch', s.branch ?? 'main'))}</div>
          <p class="hint">A private repository needs the site's deploy key: ${isNew ? 'save the site first, then' : ''} <button type="button" class="linkish" data-act="deploy-key" ${isNew ? 'disabled' : ''}>show the deploy key</button> and add it to the repository (GitHub: Settings &gt; Deploy keys, read-only).</p></div>
        <div data-for="git upload local">${field('Build commands (optional)', area('buildCommands', s.buildCommands ?? '', 3, 'data-lang="shell" placeholder="npm ci\nnpm run build"'), 'run on the server in the new release, as the site user, before it goes live')}
        ${field('Commands after deploy (optional)', area('afterCommands', s.afterCommands ?? '', 2, 'data-lang="shell" placeholder="php artisan queue:restart"'), 'run once the new release is live')}</div>
        ${field('Shared paths', area('shared', (s.shared ?? o.presets[s.preset ?? 'static']?.shared ?? []).join('\n'), 3, 'placeholder="storage/\n.env"'), 'kept across releases (a trailing / is a folder): uploads, .env, storage')}
        <div class="px-checks">${checkbox('maintenanceOnDeploy', 'Maintenance page while migrations / commands run', s.maintenanceOnDeploy ?? false)}</div>
      </div>
      <div data-section="php" data-label="PHP">
        <div class="grid-2">${field('PHP version', select('phpVersion', versions, p.version ?? o.php.fpm.at(-1)?.version ?? '8.3'))}${field('Max execution time (s)', input('maxExecutionTime', p.maxExecutionTime ?? 60, 'type="number" min="1" max="3600"'))}</div>
        <div class="grid-3">${field('Upload size', input('uploadMax', p.uploadMax ?? '64M'))}${field('POST size', input('postMax', p.postMax ?? '64M'))}${field('Memory limit', input('memoryLimit', p.memoryLimit ?? '256M'))}</div>
        <div class="px-checks">${checkbox('displayErrors', 'Show errors in pages', p.displayErrors, 'Only for development: visitors see PHP errors')}${checkbox('openBasedir', 'Lock PHP to the site folder (open_basedir)', p.openBasedir)}${checkbox('composer', 'composer install on deploy', s.composer ?? true)}</div>
        <div class="px-checks" data-for-preset="laravel">${checkbox('migrate', 'php artisan migrate --force', s.migrate ?? true)}${checkbox('optimize', 'Cache config, routes and views', s.optimize ?? true)}</div>
        <div class="px-checks" data-for-preset="wordpress">${checkbox('denyXmlrpc', 'Block xmlrpc.php', s.denyXmlrpc ?? true, 'A common target of brute-force attacks; most sites do not need it')}</div>
      </div>
      <div data-section="ssl" data-label="SSL">
        ${field('Certificate', select('certificate', this.certOptions(s.certificate), s.certificate ?? ''), 'made in the Proxy menu &gt; Certificates')}
        <div class="px-checks">${checkbox('forceSsl', 'Force HTTPS', s.forceSsl ?? true)}${checkbox('http2', 'HTTP/2', s.http2 ?? true)}${checkbox('hsts', 'HSTS', s.hsts, 'Browsers then only use HTTPS for 2 years. Hard to undo!')}${checkbox('hstsSubdomains', 'HSTS for subdomains', s.hstsSubdomains)}</div>
      </div>
      <div data-section="performance" data-label="Performance">
        <div class="px-checks">${checkbox('gzip', 'gzip', s.gzip ?? true)}${checkbox('brotli', `brotli${this.overview.php.brotli ? '' : ' (no module on this server)'}`, s.brotli, '', this.overview.php.brotli ? '' : 'disabled')}${checkbox('cacheAssets', 'Cache static files (30 days)', s.cacheAssets ?? true)}<span data-for-nopreset="spa">${checkbox('spaFallback', 'Send unknown paths to index (front controller)', s.spaFallback)}</span></div>
        <div class="grid-2">${field('404 page', input('errorPage404', s.errorPage404 ?? '', 'placeholder="404.html"'), 'in the web root')}${field('500 page', input('errorPage50x', s.errorPage50x ?? '', 'placeholder="50x.html"'))}</div>
      </div>
      <div data-section="access" data-label="Access">
        ${field('Access list', select('accessList', [['', 'Public (no access list)'], ...(this.data?.accessLists ?? []).map((a) => [a.id, a.name])], s.accessList ?? ''), 'password or IP rules, made in the Proxy menu &gt; Access lists')}
        <p class="hint">Handy for a staging site. The maintenance page is switched from the site's ⋯ menu.</p>
      </div>
      <div data-section="advanced" data-label="Advanced">
        ${field('Custom nginx configuration', area('snippet', s.snippet ?? '', 6, 'data-lang="nginx" placeholder="add_header X-Frame-Options SAMEORIGIN;"'))}
        <p class="hint warn-hint">These lines go into the site's server block as they are. Braces must be balanced; nginx -t checks the rest, and a failing test changes nothing.</p>
      </div>`;
  },

  // shows the fields that fit the chosen type; a new site also takes the type's web root and shared paths
  syncPreset(changed) {
    const f = $('st-fields');
    const preset = f.querySelector('[name=preset]')?.value;
    if (!preset) return;
    const info = this.overview.presets[preset];
    for (const el of f.querySelectorAll('[data-for-preset]')) el.hidden = el.dataset.forPreset !== preset;
    for (const el of f.querySelectorAll('[data-for-nopreset]')) el.hidden = el.dataset.forNopreset === preset;
    const phpTab = $('st-dtabs').querySelector('[data-section=php]');
    if (phpTab) phpTab.hidden = !info.php;
    if (changed && !this.dialog.site) {
      f.querySelector('[name=webroot]').value = info.webroot;
      f.querySelector('[name=shared]').value = info.shared.join('\n');
      f.querySelector('[name=maintenanceOnDeploy]').checked = info.php;
      f.querySelector('[name=composer]').checked = preset !== 'php';
    }
    this.syncSource();
  },

  syncSource() {
    const f = $('st-fields');
    const source = f.querySelector('[name=source]:checked')?.value;
    if (!source) return;
    for (const el of f.querySelectorAll('[data-for]')) el.hidden = !el.dataset.for.split(' ').includes(source);
  },

  deployForm(s) {
    const rt = s.runtime;
    return `<div data-section="deploy" data-label="Deploy">
      <div class="px-checks px-radios">
        <label class="check"><input type="radio" name="source" value="local" ${s.source === 'local' ? 'checked' : ''} /><span>Folder on this PC</span></label>
        <label class="check"><input type="radio" name="source" value="git" ${s.source === 'git' ? 'checked' : ''} ${s.repo ? '' : 'disabled title="Set the repository in the site settings first"'} /><span>Git${s.repo ? ` (${esc(s.branch)})` : ''}</span></label>
        <label class="check"><input type="radio" name="source" value="upload" ${s.source === 'upload' ? 'checked' : ''} /><span>ZIP / tar.gz</span></label>
      </div>
      <div data-for="local">${field('Folder on this PC', this.folderPicker(s.localFolder))}<p class="hint">${s.buildDir ? `Only its <code>${esc(s.buildDir)}</code> subfolder is sent. ` : ''}Left out: ${esc(s.exclude.split('\n').filter(Boolean).join(', ') || 'nothing')}.</p></div>
      <div data-for="git"><p class="hint">Clones <code>${esc(s.repo)}</code> (branch <code>${esc(s.branch)}</code>) on the server as <code>nx-${esc(s.name)}</code>, with the site's deploy key.</p></div>
      <div data-for="upload">${field('Archive', '<input type="file" name="archive" accept=".zip,.tar.gz,.tgz,.tar" />', 'one top folder inside it is unwrapped')}</div>
      <p class="hint">A new release is made next to the live one${rt?.current ? ` (now ${esc(releaseTime(rt.current) || rt.current)})` : ''}${s.shared.length ? `; shared: ${s.shared.map(esc).join(', ')}` : ''}${s.composer ? '; composer install' : ''}${s.buildCommands ? '; your build commands' : ''}${s.migrate ? '; artisan migrate' : ''}. It goes live in one step, and only when everything worked. The last ${s.keep} releases are kept for rollback.</p>
    </div>`;
  },

  releasesHtml(s) {
    const rt = s.runtime;
    const list = (rt?.releases ?? []).filter((r) => !r.startsWith('00000000'));
    if (!list.length) return '<div class="empty">No releases yet. Deploy the site first.</div>';
    return `<div class="st-releases">${list
      .map((r) => {
        const live = r === rt.current;
        return `<div class="st-release ${live ? 'live' : ''}"><div><b>${esc(releaseTime(r))}</b> <code class="muted">${esc(r)}</code>${live ? ' <span class="pill" style="--c:var(--good)">live</span>' : ''}</div>${live ? '' : `<button type="button" class="btn small" data-act="switch" data-release="${esc(r)}">Make live</button>`}</div>`;
      })
      .join('')}</div><p class="hint">Making an older release live is instant (only the <code>current</code> link changes). Shared files and the database are not rolled back.</p>`;
  },

  databaseHtml(s) {
    const db = s.database;
    const o = this.overview.php.db;
    const fallback = s.name.replace(/-/g, '_');
    if (db) {
      return `<div class="kvs st-kvs"><div class="kv"><span>Database</span><code>${esc(db.name)}</code></div><div class="kv"><span>User</span><code>${esc(db.user)}@localhost</code></div><div class="kv"><span>Host</span><code>127.0.0.1:3306 (on the server)</code></div><div class="kv"><span>Password</span><code id="st-dbpass">${s.hasDbPassword ? '••••••••' : 'not known to Neximus'}</code></div></div>
        <div class="st-row-actions">${s.hasDbPassword ? '<button type="button" class="btn small" data-act="db-reveal">Show password</button><button type="button" class="btn small" data-act="db-sql">Add to the SQL menu</button>' : ''}<button type="button" class="btn small" data-act="db-create" title="Sets a new password">New password</button></div>
        <p class="hint">${s.preset === 'laravel' ? 'Put these into the shared <code>.env</code> (DB_DATABASE, DB_USERNAME, DB_PASSWORD; DB_HOST=127.0.0.1).' : s.preset === 'wordpress' ? 'WordPress asks for these on its first visit (database host: 127.0.0.1).' : 'Use these in your app\'s config.'}</p>`;
    }
    if (!o.installed) return '<div class="empty">MariaDB / MySQL is not installed on this server. Install it in the Setup tab.</div>';
    if (!o.rootAccess) return '<div class="empty">Neximus cannot log in to MariaDB / MySQL as root without a password on this server, so it cannot create databases. Create one by hand.</div>';
    return `<div class="grid-2">${field('Database name', input('dbname', fallback))}${field('User', input('dbuser', fallback))}</div><p class="hint">A random password is made; Neximus keeps it encrypted on this PC and shows it only when you ask.</p><button type="button" class="btn primary" data-act="db-create">Create database</button>`;
  },

  formValues() {
    const f = $('st-fields');
    const v = (n) => f.querySelector(`[name=${n}]`)?.value ?? '';
    const c = (n) => Boolean(f.querySelector(`[name=${n}]`)?.checked);
    const lines = (n) => v(n).split('\n').map((l) => l.trim()).filter(Boolean);
    return {
      name: this.dialog.site?.name ?? v('name'),
      preset: v('preset'),
      domains: v('domains').split(/[\s,]+/).filter(Boolean),
      webroot: v('webroot'),
      keep: v('keep'),
      enabled: c('enabled'),
      source: f.querySelector('[name=source]:checked')?.value ?? 'local',
      localFolder: v('localFolder'),
      buildDir: v('buildDir'),
      exclude: v('exclude'),
      repo: v('repo'),
      branch: v('branch'),
      buildCommands: v('buildCommands'),
      afterCommands: v('afterCommands'),
      shared: lines('shared'),
      maintenanceOnDeploy: c('maintenanceOnDeploy'),
      phpVersion: v('phpVersion'),
      maxExecutionTime: v('maxExecutionTime'),
      uploadMax: v('uploadMax'),
      postMax: v('postMax'),
      memoryLimit: v('memoryLimit'),
      displayErrors: c('displayErrors'),
      openBasedir: c('openBasedir'),
      composer: c('composer'),
      migrate: c('migrate'),
      optimize: c('optimize'),
      denyXmlrpc: c('denyXmlrpc'),
      certificate: v('certificate'),
      forceSsl: c('forceSsl'),
      http2: c('http2'),
      hsts: c('hsts'),
      hstsSubdomains: c('hstsSubdomains'),
      gzip: c('gzip'),
      brotli: c('brotli'),
      cacheAssets: c('cacheAssets'),
      spaFallback: c('spaFallback'),
      errorPage404: v('errorPage404'),
      errorPage50x: v('errorPage50x'),
      accessList: v('accessList'),
      snippet: v('snippet'),
    };
  },

  async save() {
    const { kind, site } = this.dialog;
    const button = $('st-save');
    button.disabled = true;
    $('st-error').textContent = '';
    try {
      if (kind === 'deploy') return await this.startDeploy(site);
      const body = this.formValues();
      const res = site ? await request('PUT', `${base()}/sites/${encodeURIComponent(site.id)}`, body) : await request('POST', `${base()}/sites`, body);
      $('st-dialog').close();
      toast(res?.message || 'Saved.', 'ok');
      await this.refresh();
    } catch (err) {
      $('st-error').textContent = err.message;
    } finally {
      button.disabled = false;
    }
  },

  async startDeploy(site) {
    const f = $('st-fields');
    const source = f.querySelector('[name=source]:checked')?.value ?? site.source;
    let res;
    if (source === 'upload') {
      const file = f.querySelector('[name=archive]').files?.[0];
      if (!file) throw new Error('Choose the archive to upload.');
      $('st-error').textContent = `Uploading ${file.name} (${(file.size / 1048576).toFixed(1)} MB)...`;
      const r = await fetch(`${base()}/sites/${encodeURIComponent(site.id)}/upload?name=${encodeURIComponent(file.name)}`, { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: file });
      const data = await r.json().catch(() => null);
      if (r.status === 403 && data?.needsSudo) {
        if (await linuxShared.askSudo(data.error)) return this.startDeploy(site);
        throw new Error('Cancelled: this needs root.');
      }
      if (!r.ok) throw new Error(data?.error || `${r.status} ${r.statusText}`);
      res = data;
    } else {
      res = await request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/deploy`, { type: source, folder: source === 'local' ? f.querySelector('[name=localFolder]').value : undefined });
    }
    $('st-dialog').close();
    this.follow(res, { live: true });
    this.refresh();
  },

  async rowAction(row, act, el, e) {
    const site = this.findSite(row.dataset.key);
    if (!site) return;
    if (act === 'edit') return this.openDialog('site', site);
    if (act === 'deploy') return this.openDialog('deploy', site);
    if (act === 'releases') return this.openDialog('releases', site);
    if (act === 'toggle') {
      row.classList.add('busy');
      return this.act(() => request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/enabled`, { enabled: el.checked }), el.checked ? 'Switched on.' : 'Switched off.');
    }
    if (act === 'more') {
      const r = el.getBoundingClientRect();
      const maint = site.runtime?.maintenance;
      contextMenu(e?.clientX ?? r.left, e?.clientY ?? r.bottom, [
        { label: maint ? 'Maintenance off (back online)' : 'Maintenance on (503 page)', run: () => this.act(() => request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/maintenance`, { on: !maint })) },
        { label: 'Open the folder in Files', run: () => openFilesFor(linuxShared.serverOf()?.id ?? 'local', `/var/www/${site.name}`) },
        { label: 'Logs', run: () => this.openLog(site.id) },
        { label: site.database ? 'Database...' : 'Create a database...', run: () => this.openDialog('database', site) },
        ...(site.source === 'git' || site.repo ? [{ label: 'Deploy key...', run: () => this.showDeployKey(site) }] : []),
        '-',
        { label: 'Delete...', danger: true, run: () => this.confirmDelete(site) },
      ]);
      return;
    }
    if (act === 'delete') return this.confirmDelete(site);
  },

  openLog(siteId) {
    this.log.site = siteId;
    this.tab = 'log';
    this.render();
    this.loadLog();
  },

  async showDeployKey(site) {
    try {
      const { key } = await request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/deploy-key`);
      const r = await showText(`Deploy key of ${site.name}`, `<p>Add this public key to the repository as a <b>read-only deploy key</b> (GitHub: Settings &gt; Deploy keys; GitLab: Settings &gt; Repository &gt; Deploy keys). The private key stays on the server, readable only by <code>nx-${esc(site.name)}</code>.</p><pre class="px-pre">${esc(key)}</pre>`, [{ label: 'Copy', value: 'copy', kind: 'primary' }]);
      if (r?.button === 'copy') {
        await navigator.clipboard.writeText(key).then(() => toast('Copied', 'ok'), () => toast('The browser did not allow copying.', 'error'));
      }
    } catch (err) {
      toast(err.message, 'error');
    }
  },

  async confirmDelete(site) {
    const db = site.database;
    const r = await showText(`Delete ${site.name}?`, `<p>nginx stops serving <b>${site.domains.map(esc).join(', ')}</b> and its PHP pool is removed.</p>
      <label class="check"><input type="checkbox" id="st-del-files" /><span>Also delete <code>/var/www/${esc(site.name)}</code> (every release and the shared files) and the user <code>nx-${esc(site.name)}</code></span></label>
      ${db ? `<label class="check"><input type="checkbox" id="st-del-db" /><span>Also drop the database <code>${esc(db.name)}</code> and its user</span></label>` : ''}
      <p class="muted">Without the boxes ticked, the files${db ? ' and the database' : ''} stay on the server.</p>`, [{ label: 'Delete', value: 'delete', kind: 'danger' }]);
    if (r?.button !== 'delete') return;
    const files = $('st-del-files')?.checked ? '1' : '0';
    const database = $('st-del-db')?.checked ? '1' : '0';
    return this.act(() => request('DELETE', `${base()}/sites/${encodeURIComponent(site.id)}?files=${files}&database=${database}`));
  },

  async dialogAction(el) {
    const act = el.dataset.act;
    const { site } = this.dialog ?? {};
    const f = $('st-fields');
    if (act === 'browse') {
      const field = f.querySelector('[name=localFolder]');
      try {
        const { path } = await request('POST', '/api/browse-folder', { initial: field.value });
        if (path) field.value = path;
      } catch (err) {
        toast(err.message, 'error');
      }
      return;
    }
    if (act === 'deploy-key' && site) return this.showDeployKey(site);
    if (act === 'switch' && site) {
      const release = el.dataset.release;
      el.disabled = true;
      const r = await this.act(() => request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/rollback`, { release }));
      if (r) $('st-dialog').close();
      else el.disabled = false;
      return;
    }
    if (act === 'db-create' && site) {
      if (site.database && !(await showText('New database password?', `<p>The password of <code>${esc(site.database.user)}</code> changes: update your app's configuration afterwards.</p>`, [{ label: 'Change it', value: 'ok', kind: 'primary' }]))?.button) return;
      try {
        const res = await request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/database`, { name: f.querySelector('[name=dbname]')?.value ?? site.database?.name, user: f.querySelector('[name=dbuser]')?.value ?? site.database?.user });
        toast(res.message, 'ok');
        $('st-dialog').close();
        await this.refresh();
        const next = this.findSite(site.id);
        if (next) this.openDialog('database', next);
      } catch (err) {
        $('st-error').textContent = err.message;
      }
      return;
    }
    if (act === 'db-reveal' && site) {
      try {
        const r = await request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/database/reveal`);
        $('st-dbpass').textContent = r.password;
      } catch (err) {
        $('st-error').textContent = err.message;
      }
      return;
    }
    if (act === 'db-sql' && site) {
      try {
        const r = await request('POST', `${base()}/sites/${encodeURIComponent(site.id)}/database/sql`);
        toast(r.message, 'ok');
      } catch (err) {
        $('st-error').textContent = err.message;
      }
    }
  },
};

// ---------- wiring ----------

// A right click on a site: its menu (the ... button's, with edit, deploy, releases and copy the domains first).
$('st-body').addEventListener('contextmenu', (e) => {
  const row = e.target.closest('tr[data-key]');
  const site = row && st.findSite(row.dataset.key);
  if (!site) return;
  e.preventDefault();
  contextMenu(e.clientX, e.clientY, [
    { label: 'Edit...', run: () => st.openDialog('site', site) },
    { label: 'Deploy...', run: () => st.openDialog('deploy', site) },
    { label: 'Releases...', run: () => st.openDialog('releases', site) },
    { label: 'Copy the domains', run: () => navigator.clipboard.writeText(site.domains.join(' ')).then(() => toast('Domains copied', 'ok'), () => toast('The browser did not allow copying.', 'error')) },
    '-',
    { label: 'More...', run: () => st.rowAction(row, 'more', row.querySelector('[data-act=more]'), e) },
  ]);
});
$('st-tabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-tab]');
  if (!b || b.disabled) return;
  st.tab = b.dataset.tab;
  st.query = '';
  $('st-search').value = '';
  st.render();
  if (st.tab === 'log') st.loadLog();
});
$('st-body').addEventListener('click', (e) => {
  const el = e.target.closest('[data-act], [data-install]');
  if (!el) return;
  const row = el.closest('tr[data-key]');
  if (row && el.dataset.act && el.dataset.act !== 'toggle') return st.rowAction(row, el.dataset.act, el, e);
  if (el.dataset.act === 'new') return $('st-new').click();
  if (el.dataset.act === 'log-refresh') return st.loadLog();
  st.setupAction(el);
});
$('st-body').addEventListener('change', (e) => {
  const el = e.target;
  const row = el.closest('tr[data-key]');
  if (row && el.dataset.act === 'toggle') return st.rowAction(row, 'toggle', el);
  if (el.dataset.act === 'log-live') st.log.live = el.checked;
  if (['site', 'which', 'lines'].includes(el.name)) {
    st.log[el.name] = el.name === 'lines' ? Number(el.value) : el.value;
    st.loadLog();
  }
});
$('st-note').addEventListener('click', (e) => {
  const b = e.target.closest('[data-act=show-job]');
  if (b) st.showJob(b.dataset.job);
});
$('st-search').addEventListener('input', (e) => {
  st.query = e.target.value;
  st.renderBody();
});
$('st-search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.target.value = '';
    st.query = '';
    st.renderBody();
    e.target.blur();
  }
});
$('st-refresh').addEventListener('click', () => st.refresh({ fresh: true }));
$('st-new').addEventListener('click', () => st.openDialog('site'));
$('st-dtabs').addEventListener('click', (e) => {
  const b = e.target.closest('[data-section]');
  if (b) st.showSection(b.dataset.section);
});
$('st-fields').addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (el && el.tagName !== 'SELECT') st.dialogAction(el);
});
$('st-fields').addEventListener('change', (e) => {
  if (e.target.name === 'preset') st.syncPreset(true);
  if (e.target.name === 'source') st.syncSource();
  if (e.target.dataset.act === 'pick-agent' && e.target.value) {
    $('st-fields').querySelector('[name=localFolder]').value = e.target.value;
    e.target.value = '';
  }
});
$('st-form').addEventListener('submit', (e) => {
  e.preventDefault();
  st.save();
});
wireDialogClose('st-dialog');
wireBar('st');
setInterval(() => {
  if (st.jobs.size) st.renderNote();
  if (st.tab === 'log' && st.log.live && document.body.dataset.view === 'sites' && connected() && status().connected) st.loadLog();
}, 3000);

export const sitesMenu = registerLinuxMenu('sites', st);
