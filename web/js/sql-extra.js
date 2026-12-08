// What the desktop app's SQL menu has beyond the old pages: transfers and compares between connections,
// migrations, saved tasks with their schedules, fake data, the monitor, backups with the built-in engine (remote
// destinations, encryption) and restores with a preview, saved queries, charts, the query builder, the value panel
// and the AI helper of the editor. The long work runs in the server ("work"); these pages poll it.
import { formatBytes, toast } from './ui.js';
import { app, base, confirmAction, copyText, el, esc, family, formatCount, formatMs, openDialog, pollWork, qs, req, sshServers, when } from './sql-api.js';
import { fullText } from './sql-grid.js';

let counter = 0;
const uid = (kind) => `${kind}-${Date.now().toString(36)}-${++counter}`;
const connName = (id) => app.connection(id)?.name ?? '?';

// ---------- the progress of a piece of work ----------

export function workHtml(w) {
  if (!w) return '';
  const pct = w.progress != null ? Math.round(w.progress * 100) : null;
  const tone = w.state === 'error' ? 'bad' : w.state === 'done' ? 'good' : w.state === 'cancelled' ? 'muted' : 'warn';
  return `
    <div class="sqlx-work" data-state="${esc(w.state)}">
      <div class="sqlx-work-head">
        <span class="sqlx-state ${tone}">${esc(w.state)}</span>
        <b>${esc(w.title)}</b>
        <span class="muted ellipsis">${esc(w.status || '')}${w.endedAt ? ` · ${formatMs(w.endedAt - w.startedAt)}` : ''}</span>
        <span class="spacer"></span>
        ${w.state === 'running' ? '<button type="button" class="btn tiny danger" data-work-cancel>Stop</button>' : ''}
      </div>
      ${pct != null || w.state === 'running' ? `<div class="sqlx-bar"><span style="width:${pct ?? 100}%" class="${pct == null ? 'busy' : ''}"></span></div>` : ''}
      ${w.error ? `<p class="form-error">${esc(w.error)}</p>` : ''}
      ${w.log ? `<pre class="sql-log">${esc(w.log)}</pre>` : ''}
    </div>`;
}

// Runs a piece of work started by `start()` (it answers { id }) and shows it in `host`; resolves with the result.
export async function runWork(host, start) {
  let id;
  try {
    id = (await start()).id;
  } catch (err) {
    host.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    throw err;
  }
  host.onclick = (e) => {
    if (e.target.closest('[data-work-cancel]')) req('POST', `/api/sql/work/${id}/cancel`).catch(() => {});
  };
  const w = await pollWork(id, (x) => {
    host.innerHTML = workHtml(x);
    const log = host.querySelector('.sql-log');
    if (log) log.scrollTop = log.scrollHeight;
  });
  if (w.state !== 'done') throw new Error(w.error || w.state);
  return w.result;
}

// ---------- a connection, database and schema to pick ----------

class PlacePicker {
  constructor(label, place = {}, onChange = null) {
    this.place = { conn: place.conn ?? app.state.connections[0]?.id ?? '', db: place.db ?? null, schema: place.schema ?? null };
    this.onChange = onChange;
    this.el = el(`<fieldset class="sqlx-place"><legend>${esc(label)}</legend>
      <label class="field"><span>Connection</span><select data-p="conn"></select></label>
      <label class="field" data-pdb><span>Database</span><select data-p="db"></select></label>
      <label class="field" data-psch><span>Schema</span><select data-p="schema"></select></label>
      <button type="button" class="btn small primary" data-pconnect hidden>Connect</button>
    </fieldset>`);
    this.el.addEventListener('change', (e) => {
      const k = e.target.dataset.p;
      if (!k) return;
      this.place[k] = e.target.value || null;
      if (k === 'conn') {
        this.place.db = null;
        this.place.schema = null;
      }
      if (k === 'db') this.place.schema = null;
      this.render();
    });
    this.el.querySelector('[data-pconnect]').addEventListener('click', async () => {
      if (await app.connect(this.place.conn)) this.render();
    });
    // (after the constructor: the owner keeps the picker before it hears of a change)
    queueMicrotask(() => this.render());
  }

  get value() {
    return { conn: this.place.conn, db: this.place.db || undefined, schema: this.place.schema || undefined };
  }

  get connected() {
    return app.connection(this.place.conn)?.status.state === 'connected';
  }

  async render() {
    const f = (k) => this.el.querySelector(`[data-p=${k}]`);
    f('conn').innerHTML = app.state.connections.map((c) => `<option value="${c.id}" ${c.id === this.place.conn ? 'selected' : ''}>${esc(c.name)}${c.status.state === 'connected' ? '  ●' : ''}</option>`).join('');
    const connected = this.connected;
    this.el.querySelector('[data-pconnect]').hidden = connected || !this.place.conn;
    const meta = connected ? app.meta(this.place.conn) : null;
    this.el.querySelector('[data-pdb]').hidden = !meta?.hasDatabases;
    this.el.querySelector('[data-psch]').hidden = !meta?.hasSchemas;
    if (meta?.hasDatabases) {
      const dbs = await app.loadDatabases(this.place.conn).catch(() => []);
      this.place.db ??= meta.defaultDb || dbs[0]?.name || null;
      f('db').innerHTML = dbs.map((d) => `<option ${d.name === this.place.db ? 'selected' : ''}>${esc(d.name)}</option>`).join('');
    }
    if (meta?.hasSchemas) {
      const schemas = await req('GET', `${base(this.place.conn)}/schemas?${qs({ db: this.place.db })}`).catch(() => []);
      this.place.schema ??= meta.defaultSchema && schemas.some((s) => s.name === meta.defaultSchema) ? meta.defaultSchema : schemas[0]?.name ?? null;
      f('schema').innerHTML = schemas.map((s) => `<option ${s.name === this.place.schema ? 'selected' : ''}>${esc(s.name)}</option>`).join('');
    }
    this.onChange?.(this);
  }

  async tables() {
    if (!this.connected) return [];
    const p = this.value;
    const o = await req('GET', `${base(p.conn)}/objects?${qs({ db: p.db, schema: p.schema })}`);
    return (o.tables ?? []).map((t) => t.name);
  }
}

// ---------- a base for these tabs ----------

class ExtraTab {
  constructor({ id, kind, connId, title }) {
    this.id = id ?? uid(kind);
    this.kind = kind;
    this.connId = connId;
    this.title = title;
    this.el = el('<div class="sql-pane sql-tool sqlx"></div>');
  }

  show() {
    if (!this.loaded) {
      this.loaded = true;
      this.render();
    }
  }

  hide() {}

  close() {
    return true;
  }

  state() {
    return null;
  }

  onState() {}
}

async function saveAsTask(kind, connId, config, name) {
  const done = await openDialog({
    title: 'Save as task',
    html: `<label class="field"><span>Name</span><input name="name" value="${esc(name)}" required /></label>
      <label class="field"><span>Schedule (systemd calendar, optional)</span><input name="schedule" placeholder="daily, Mon *-*-* 02:00, *-*-* 03:30:00" spellcheck="false" /></label>
      <p class="hint">A scheduled task runs on the server even when no page is open. Manage tasks in the Tasks tab.</p>`,
    buttons: [{ label: 'Save task', value: 'go', kind: 'primary' }],
    submit: async (b, d) => {
      const schedule = d.querySelector('[name=schedule]').value.trim();
      return req('POST', '/api/sql/tasks', { kind, name: d.querySelector('[name=name]').value.trim(), connId, config, schedule, scheduled: Boolean(schedule) });
    },
  });
  if (done) toast(`Saved the task ${done.name}`, 'ok');
}

// ---------- transfer ----------

const MODES = [
  ['create', 'Create tables (stop if one exists)'],
  ['replace', 'Replace (drop and create)'],
  ['append', 'Append to existing tables'],
  ['upsert', 'Upsert by key (insert or update)'],
  ['truncate', 'Truncate the target first'],
];

export class TransferTab extends ExtraTab {
  constructor({ connId, db, schema }) {
    super({ kind: 'transfer', connId, title: 'Transfer' });
    this.from = { conn: connId, db, schema };
  }

  render() {
    this.el.innerHTML = `
      <div class="sql-bar"><b>Transfer data</b><span class="muted">Copy tables between any two connections, with the types mapped to the target's</span></div>
      <div class="sql-scroll">
        <div class="sqlx-two" data-places></div>
        <h4>Tables</h4>
        <div class="sqlx-tables" data-tables><p class="muted">Pick a connected source.</p></div>
        <div class="sqlx-opts">
          <label class="field"><span>Target tables</span><select name="mode">${MODES.map(([k, l]) => `<option value="${k}">${esc(l)}</option>`).join('')}</select></label>
          <label class="field"><span>Rows per batch</span><input name="batch" type="number" min="1" value="500" /></label>
          <label class="check"><input type="checkbox" name="data" checked /> Copy the rows (off: structure only)</label>
          <label class="check"><input type="checkbox" name="fks" checked /> Foreign keys between the copied tables</label>
          <label class="check"><input type="checkbox" name="stop" checked /> Stop at the first error</label>
          <label class="check"><input type="checkbox" name="resume" checked /> Continue an interrupted transfer</label>
        </div>
        <div class="sqlx-actions"><button class="btn primary" data-go>Start transfer</button><button class="btn" data-task>Save as task…</button></div>
        <div data-work></div>
      </div>`;
    const places = this.el.querySelector('[data-places]');
    this.src = new PlacePicker('From', this.from, () => this.#loadTables());
    this.dst = new PlacePicker('To', { conn: app.state.connections.find((c) => c.id !== this.connId)?.id ?? this.connId });
    places.append(this.src.el, this.dst.el);
    this.el.querySelector('[data-go]').addEventListener('click', () => this.#start());
    this.el.querySelector('[data-task]').addEventListener('click', () => saveAsTask('transfer', this.src.value.conn, this.#config(), `Transfer to ${connName(this.dst.value.conn)}`));
  }

  async #loadTables() {
    const host = this.el.querySelector('[data-tables]');
    if (!this.src.connected) {
      host.innerHTML = '<p class="muted">Connect the source to list its tables.</p>';
      return;
    }
    try {
      const names = await this.src.tables();
      host.innerHTML = names.length
        ? `<label class="check small"><input type="checkbox" data-all checked /> All ${names.length} tables</label>
           <table class="sql-form-table"><thead><tr><th></th><th>Source table</th><th>Target name</th></tr></thead><tbody>${names
             .map((n) => `<tr><td class="c"><input type="checkbox" data-t="${esc(n)}" checked /></td><td><code>${esc(n)}</code></td><td><input data-to="${esc(n)}" value="${esc(n)}" spellcheck="false" /></td></tr>`)
             .join('')}</tbody></table>`
        : '<p class="muted">No tables there.</p>';
      host.querySelector('[data-all]')?.addEventListener('change', (e) => {
        for (const c of host.querySelectorAll('[data-t]')) c.checked = e.target.checked;
      });
    } catch (err) {
      host.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    }
  }

  #config() {
    const f = (n) => this.el.querySelector(`[name=${n}]`);
    const tables = [...this.el.querySelectorAll('[data-t]:checked')].map((c) => ({ source: c.dataset.t, target: this.el.querySelector(`[data-to="${CSS.escape(c.dataset.t)}"]`).value.trim() || c.dataset.t }));
    return { source: this.src.value, target: this.dst.value, tables, mode: f('mode').value, batch: Number(f('batch').value) || 500, data: f('data').checked, foreignKeys: f('fks').checked, stopOnError: f('stop').checked, resume: f('resume').checked };
  }

  async #start() {
    const cfg = this.#config();
    if (!cfg.tables.length) return toast('Pick at least one table.', 'error');
    if (!this.dst.connected && !(await app.connect(cfg.target.conn))) return undefined;
    const target = app.connection(cfg.target.conn);
    if (target?.env === 'prod' && !(await confirmAction({ title: 'Transfer', html: `<p>Write ${cfg.tables.length} table(s) into <b>${esc(target.name)}</b>, a production connection?</p>`, label: 'Transfer' }))) return undefined;
    const go = this.el.querySelector('[data-go]');
    go.disabled = true;
    try {
      const r = await runWork(this.el.querySelector('[data-work]'), () => req('POST', '/api/sql/transfer', cfg));
      toast(`Transferred ${r.tables.length} table(s)`, 'ok');
      app.structureChanged(cfg.target.conn);
    } catch (err) {
      toast(err.message, 'error');
    }
    go.disabled = false;
    return undefined;
  }
}

// ---------- compare (structure or rows) and migrations ----------

export class CompareTab extends ExtraTab {
  #work = null;
  #result = null;

  constructor({ connId, db, schema }) {
    super({ kind: 'compare', connId, title: 'Compare' });
    this.from = { conn: connId, db, schema };
  }

  render() {
    this.el.innerHTML = `
      <div class="sql-bar"><b>Compare</b>
        <span class="sql-mode" role="group"><button class="btn tiny active" data-mode="schema">Structure</button><button class="btn tiny" data-mode="data">Rows of a table</button></span>
        <span class="muted">The script makes the target like the source</span></div>
      <div class="sql-scroll">
        <div class="sqlx-two" data-places></div>
        <div class="sqlx-opts" data-for="schema">
          <label class="check"><input type="checkbox" name="same" /> List identical items too</label>
          <label class="check"><input type="checkbox" name="drops" /> Tick what only the target has (drops)</label>
        </div>
        <div class="sqlx-opts" data-for="data" hidden>
          <label class="field"><span>Table</span><select name="table"></select></label>
          <label class="field"><span>Target table (empty: the same name)</span><input name="targetTable" spellcheck="false" /></label>
          <label class="field"><span>At most rows (0: all)</span><input name="maxRows" type="number" min="0" value="0" /></label>
          <label class="check"><input type="checkbox" name="insert" checked /> INSERT missing rows</label>
          <label class="check"><input type="checkbox" name="update" checked /> UPDATE changed rows</label>
          <label class="check"><input type="checkbox" name="delete" /> DELETE rows only the target has</label>
        </div>
        <div class="sqlx-actions"><button class="btn primary" data-go>Compare</button><button class="btn" data-task>Save as task…</button></div>
        <div data-work></div>
        <div data-result></div>
      </div>`;
    this.mode = 'schema';
    this.src = new PlacePicker('Source', this.from, () => this.#loadTables());
    this.dst = new PlacePicker('Target', { conn: app.state.connections.find((c) => c.id !== this.connId)?.id ?? this.connId });
    this.el.querySelector('[data-places]').append(this.src.el, this.dst.el);
    this.el.querySelector('.sql-bar').addEventListener('click', (e) => {
      const m = e.target.closest('[data-mode]')?.dataset.mode;
      if (!m) return;
      this.mode = m;
      for (const b of this.el.querySelectorAll('[data-mode]')) b.classList.toggle('active', b.dataset.mode === m);
      for (const p of this.el.querySelectorAll('[data-for]')) p.hidden = p.dataset.for !== m;
    });
    this.el.querySelector('[data-go]').addEventListener('click', () => this.#compare());
    this.el.querySelector('[data-task]').addEventListener('click', () => saveAsTask('compare', this.src.value.conn, this.#taskConfig(), `Compare with ${connName(this.dst.value.conn)}`));
  }

  async #loadTables() {
    const names = await this.src.tables().catch(() => []);
    this.el.querySelector('[name=table]').innerHTML = names.map((n) => `<option>${esc(n)}</option>`).join('');
  }

  #opts() {
    const f = (n) => this.el.querySelector(`[name=${n}]`);
    return { same: f('same').checked, drops: f('drops').checked, table: f('table').value, targetTable: f('targetTable').value.trim(), maxRows: Number(f('maxRows').value) || 0, insert: f('insert').checked, update: f('update').checked, delete: f('delete').checked };
  }

  #taskConfig() {
    return { mode: this.mode, source: this.src.value, target: this.dst.value, ...this.#opts(), apply: false };
  }

  async #compare() {
    for (const p of [this.src, this.dst]) if (!p.connected && !(await app.connect(p.value.conn))) return;
    const body = { source: this.src.value, target: this.dst.value, ...this.#opts() };
    this.el.querySelector('[data-result]').innerHTML = '';
    const go = this.el.querySelector('[data-go]');
    go.disabled = true;
    try {
      let id;
      this.#result = await runWork(this.el.querySelector('[data-work]'), async () => {
        const r = await req('POST', `/api/sql/compare/${this.mode}`, body);
        id = r.id;
        return r;
      });
      this.#work = id;
      this.el.querySelector('[data-work]').innerHTML = '';
      this.#show();
    } catch (err) {
      toast(err.message, 'error');
    }
    go.disabled = false;
  }

  #show() {
    const r = this.#result;
    const host = this.el.querySelector('[data-result]');
    const scriptBox = `<h4>Script for the target</h4><textarea class="sql-value sqlx-script" readonly spellcheck="false" data-script>${esc(r.script)}</textarea>
      <div class="sqlx-actions"><button class="btn small" data-a="copy">Copy</button><button class="btn small" data-a="editor">Open in SQL editor</button><button class="btn small" data-a="migration">Save as migration…</button><button class="btn small danger" data-a="run">Run on the target…</button></div>
      <div data-apply></div>`;
    if (this.mode === 'schema') {
      const items = r.items;
      host.innerHTML = `
        ${r.notes.length ? `<p class="hint">${r.notes.map(esc).join('<br>')}</p>` : ''}
        <h4>Differences (${items.filter((i) => i.parent == null && i.status !== 'same').length})</h4>
        ${items.length ? `<table class="dtable sql-list sqlx-diff"><thead><tr><th></th><th></th><th>Kind</th><th>Name</th><th>Status</th><th>Source</th><th>Target</th></tr></thead><tbody>${items
          .map((it, i) => `<tr class="${it.parent != null ? 'child' : ''}"><td class="c">${it.parent == null && it.status !== 'same' ? `<input type="checkbox" data-tick="${i}" ${r.ticked[i] ? 'checked' : ''} />` : ''}</td><td class="sqlx-mark ${it.status.replace(/ /g, '-')}">${esc(it.mark)}</td><td>${esc(it.kind)}</td><td><b>${esc(it.parent != null ? `  ${it.name}` : it.name)}</b>${it.detail ? `<div class="muted">${esc(it.detail)}</div>` : ''}</td><td class="nowrap">${esc(it.status)}</td><td><code class="sqlx-def">${esc(it.source)}</code></td><td><code class="sqlx-def">${esc(it.target)}</code></td></tr>`)
          .join('')}</tbody></table>` : '<p class="muted">The structures are the same.</p>'}
        ${scriptBox}`;
      host.querySelector('tbody')?.addEventListener('change', () => this.#rescript());
    } else {
      const st = r.stats;
      const cols = r.columns;
      host.innerHTML = `
        <div class="sqlx-tiles">${[['Same', st.same], ['Different', st.different], ['Only in source', st.onlySource], ['Only in target', st.onlyTarget], ['Read (source)', st.readSource], ['Read (target)', st.readTarget]].map(([l, n]) => `<div class="sqlx-tile"><b>${formatCount(n)}</b><span>${esc(l)}</span></div>`).join('')}</div>
        ${r.partial ? '<p class="hint">The compare stopped before the end: the counts are partial.</p>' : ''}${r.capped ? '<p class="hint">More differences than kept: the script holds the first ones.</p>' : ''}
        ${r.diffs.length ? `<h4>First differences</h4><div class="sql-scroll-x"><table class="dtable sql-list"><thead><tr><th></th>${cols.map((c) => `<th>${esc(c.source)}</th>`).join('')}</tr></thead><tbody>${r.diffs
          .map((d) => {
            if (d.kind === 'update') {
              const at = new Map(d.cells.map((c) => [c.column, c]));
              let k = 0;
              return `<tr><td class="sqlx-mark different">≠</td>${cols.map((c, i) => (at.has(i) ? `<td><s class="muted">${esc(fullText(at.get(i).target))}</s> ${esc(fullText(at.get(i).source))}</td>` : r.key.includes(i) ? `<td>${esc(fullText(d.key[k++]))}</td>` : '<td class="muted">=</td>')).join('')}</tr>`;
            }
            const row = d.row;
            return `<tr><td class="sqlx-mark ${d.kind === 'insert' ? 'only-in-source' : 'only-in-target'}">${d.kind === 'insert' ? '+' : '−'}</td>${row.map((v) => `<td>${esc(fullText(v))}</td>`).join('')}</tr>`;
          })
          .join('')}</tbody></table></div>` : '<p class="muted">No rows differ.</p>'}
        ${scriptBox}`;
      for (const n of ['insert', 'update', 'delete']) this.el.querySelector(`[name=${n}]`).onchange = () => this.#rescript();
    }
    host.querySelector('.sqlx-actions').addEventListener('click', (e) => this.#act(e.target.closest('[data-a]')?.dataset.a));
  }

  async #rescript() {
    const ticked = this.#result.items ? this.#result.items.map((_, i) => Boolean(this.el.querySelector(`[data-tick="${i}"]`)?.checked)) : undefined;
    try {
      const r = await req('POST', '/api/sql/compare/script', { work: this.#work, ticked, ...this.#opts() });
      this.#result.script = r.script;
      this.el.querySelector('[data-script]').value = r.script;
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  async #act(a) {
    const script = this.el.querySelector('[data-script]').value;
    const target = this.dst.value;
    if (!a) return;
    if (a === 'copy') copyText(script).then(() => toast('Copied', 'ok'));
    else if (a === 'editor') app.openEditor({ connId: target.conn, db: target.db, text: `${script}\n`, title: 'Sync script' });
    else if (a === 'migration') {
      const done = await openDialog({ title: 'Save as migration', html: '<label class="field"><span>Description</span><input name="d" required placeholder="add orders table" /></label><p class="hint">Saved as the next numbered file (V###__description.sql) in the migrations folder of the target connection.</p>', buttons: [{ label: 'Save', value: 'go', kind: 'primary' }], submit: (b, d) => req('POST', '/api/sql/migrations/save', { place: target, description: d.querySelector('[name=d]').value, script }) });
      if (done) toast(`Saved ${done.file}`, 'ok');
    } else if (a === 'run') {
      if (!script.trim()) return toast('The script is empty.', 'error');
      const c = app.connection(target.conn);
      if (!(await confirmAction({ title: 'Run the script', html: `<p>Run the script on <b>${esc(c?.name ?? '')}</b>${c?.env === 'prod' ? ', a <b>production</b> connection' : ''}?</p>`, label: 'Run' }))) return undefined;
      try {
        await runWork(this.el.querySelector('[data-apply]'), () => req('POST', '/api/sql/compare/apply', { target, script, data: this.mode === 'data' }));
        toast('The script ran', 'ok');
        app.structureChanged(target.conn);
      } catch (err) {
        toast(err.message, 'error');
      }
    }
    return undefined;
  }
}

export class MigrationsTab extends ExtraTab {
  constructor({ connId, db, schema }) {
    super({ kind: 'migrations', connId, title: 'Migrations' });
    this.from = { conn: connId, db, schema };
  }

  render() {
    this.el.innerHTML = `
      <div class="sql-bar"><b>Migrations</b><span class="muted">Numbered scripts (V001__name.sql) and the history table neximus_schema_history</span><span class="spacer"></span><button class="btn small" data-new>+ New migration</button><button class="btn small" data-refresh>Refresh</button></div>
      <div class="sql-scroll"><div class="sqlx-two" data-places></div><div data-body></div><div data-work></div></div>`;
    this.place = new PlacePicker('Database', this.from, () => this.load());
    this.el.querySelector('[data-places]').append(this.place.el);
    this.el.querySelector('[data-refresh]').addEventListener('click', () => this.load());
    this.el.querySelector('[data-new]').addEventListener('click', async () => {
      const done = await openDialog({ title: 'New migration', width: 'wide', html: '<label class="field"><span>Description</span><input name="d" required /></label><label class="field"><span>Script</span><textarea name="s" class="sql-value" spellcheck="false"></textarea></label>', buttons: [{ label: 'Save', value: 'go', kind: 'primary' }], submit: (b, d) => req('POST', '/api/sql/migrations/save', { place: this.place.value, description: d.querySelector('[name=d]').value, script: d.querySelector('[name=s]').value }) });
      if (done) this.load();
    });
  }

  async load() {
    const body = this.el.querySelector('[data-body]');
    try {
      const o = await req('POST', '/api/sql/migrations', { place: this.place.value });
      const row = (m, state) => `<tr><td><b>V${esc(m.version)}</b></td><td>${esc(m.description)}</td><td class="nowrap">${state}</td><td><code class="ellipsis">${esc(m.file ?? '')}</code></td></tr>`;
      body.innerHTML = `
        <p class="muted">Folder on the server: <code>${esc(o.folder)}</code>${o.connected ? (o.hasTable ? '' : ' · nothing applied yet (the history table is made on the first apply)') : ' · connect to see what is applied'}</p>
        ${o.mismatches.length ? `<p class="form-error">Changed after they were applied: ${o.mismatches.map((m) => `V${esc(m.version)}`).join(', ')}</p>` : ''}
        ${o.missing.length ? `<p class="hint">Applied but missing in the folder: ${o.missing.map(esc).join(', ')}</p>` : ''}
        ${o.outOfOrder.length ? `<p class="hint">Older than the last applied one: ${o.outOfOrder.map(esc).join(', ')}</p>` : ''}
        <table class="dtable sql-list"><thead><tr><th>Version</th><th>Description</th><th>State</th><th>File</th></tr></thead><tbody>
          ${o.applied.map((a) => `<tr><td><b>V${esc(a.version)}</b></td><td>${esc(a.description)}</td><td class="nowrap ${a.success ? 'good' : 'bad'}">${a.success ? 'applied' : 'failed'} ${esc(a.appliedAt)}</td><td></td></tr>`).join('')}
          ${o.pending.map((m) => row(m, '<span class="warn">pending</span>')).join('')}
        </tbody></table>
        ${!o.applied.length && !o.pending.length ? '<p class="muted">No migrations yet. Save one from a compare, or make a new one.</p>' : ''}
        <div class="sqlx-actions"><button class="btn primary" data-apply ${o.pending.length && o.connected ? '' : 'disabled'}>Apply ${o.pending.length} pending</button></div>`;
      body.querySelector('[data-apply]').addEventListener('click', async () => {
        if (!(await confirmAction({ title: 'Apply migrations', html: `<p>Run ${o.pending.length} migration(s) on <b>${esc(connName(this.place.value.conn))}</b>?</p>`, label: 'Apply', kind: 'primary' }))) return;
        try {
          await runWork(this.el.querySelector('[data-work]'), () => req('POST', '/api/sql/migrations/apply', { place: this.place.value }));
          app.structureChanged(this.place.value.conn);
        } catch (err) {
          toast(err.message, 'error');
        }
        this.load();
      });
    } catch (err) {
      body.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    }
  }
}

// ---------- backup options and destinations (the backup tab and backup tasks) ----------

export function destHtml(d = {}, servers = []) {
  const s3 = d.s3 ?? {};
  return `
    <div class="grid-2">
      <label class="field"><span>Destination</span><select name="destKind"><option value="local" ${d.kind !== 'sftp' && d.kind !== 's3' ? 'selected' : ''}>A folder on the server</option><option value="sftp" ${d.kind === 'sftp' ? 'selected' : ''}>An SSH server (SFTP)</option><option value="s3" ${d.kind === 's3' ? 'selected' : ''}>S3-compatible storage</option></select></label>
      <label class="field" data-dk="local"><span>Folder</span><input name="destDir" value="${esc(d.dir ?? '')}" spellcheck="false" placeholder="/home/me/backups" /></label>
    </div>
    <div class="grid-2" data-dk="sftp">
      <label class="field"><span>SSH server</span><select name="destServer">${servers.map((x) => `<option value="${x.id}" ${x.id === d.serverId ? 'selected' : ''}>${esc(x.name)}</option>`).join('') || '<option value="">(no SSH servers saved)</option>'}</select></label>
      <label class="field"><span>Folder there</span><input name="destRemote" value="${esc(d.remoteDir ?? '')}" spellcheck="false" placeholder="/var/backups" /></label>
    </div>
    <div data-dk="s3">
      <div class="grid-2">
        <label class="field"><span>Endpoint</span><input name="s3Endpoint" value="${esc(s3.endpoint ?? '')}" placeholder="https://s3.amazonaws.com" spellcheck="false" /></label>
        <label class="field"><span>Region</span><input name="s3Region" value="${esc(s3.region ?? '')}" placeholder="us-east-1" /></label>
        <label class="field"><span>Bucket</span><input name="s3Bucket" value="${esc(s3.bucket ?? '')}" spellcheck="false" /></label>
        <label class="field"><span>Prefix (folder)</span><input name="s3Prefix" value="${esc(s3.prefix ?? '')}" spellcheck="false" /></label>
        <label class="field"><span>Access key</span><input name="s3Key" value="${esc(s3.accessKey ?? '')}" spellcheck="false" autocomplete="off" /></label>
        <label class="field"><span>Secret key</span><input name="s3Secret" type="password" autocomplete="new-password" placeholder="${s3.secretSet ? '(saved - leave empty to keep it)' : ''}" /></label>
      </div>
      <label class="check small"><input type="checkbox" name="s3Path" ${s3.pathStyle ? 'checked' : ''} /> Bucket in the path (MinIO and most self-hosted servers)</label>
    </div>
    <label class="check small" data-dk="remote"><input type="checkbox" name="destKeep" ${d.keepLocal ? 'checked' : ''} /> Keep a copy on the server too</label>`;
}

export function readDest(root) {
  const f = (n) => root.querySelector(`[name=${n}]`);
  const kind = f('destKind').value;
  return { kind, dir: f('destDir').value.trim(), serverId: f('destServer').value, remoteDir: f('destRemote').value.trim(), keepLocal: f('destKeep').checked, s3: { endpoint: f('s3Endpoint').value.trim(), region: f('s3Region').value.trim(), bucket: f('s3Bucket').value.trim(), prefix: f('s3Prefix').value.trim(), accessKey: f('s3Key').value.trim(), secret: f('s3Secret').value, pathStyle: f('s3Path').checked } };
}

export function syncDest(root) {
  const kind = root.querySelector('[name=destKind]')?.value;
  for (const p of root.querySelectorAll('[data-dk]')) p.hidden = p.dataset.dk === 'remote' ? kind === 'local' : p.dataset.dk !== kind;
}

export function backupOptsHtml(o = {}, meta = {}) {
  // (meta.kind is the engine family: CockroachDB counts as PostgreSQL, TiDB as MySQL)
  const fam = meta.kind;
  const tool = fam === 'mysql' || fam === 'postgres';
  return `
    <div class="grid-2">
      <label class="field"><span>Engine</span><select name="engine"><option value="native">Built-in (any database, no tools needed)</option>${tool ? `<option value="tool" ${o.engine === 'tool' ? 'selected' : ''}>${fam === 'mysql' ? 'mysqldump' : 'pg_dump'}</option>` : ''}</select></label>
      <label class="field"><span>Content</span><select name="content"><option value="both">Structure and rows</option><option value="schema" ${o.content === 'schema' ? 'selected' : ''}>Structure only</option><option value="data" ${o.content === 'data' ? 'selected' : ''}>Rows only</option></select></label>
      <label class="field"><span>Compression</span><select name="compression"><option value="gzip">gzip</option><option value="zstd" ${o.compression === 'zstd' ? 'selected' : ''}>zstd</option><option value="none" ${o.compression === 'none' ? 'selected' : ''}>None</option></select></label>
      <label class="field"><span>Layout</span><select name="layout"><option value="file">One file</option><option value="folder" ${o.layout === 'folder' ? 'selected' : ''}>A folder (a file per table)</option><option value="tar" ${o.layout === 'tar' ? 'selected' : ''}>A tar archive</option></select></label>
      ${fam === 'postgres' ? `<label class="field" data-tool><span>pg_dump format</span><select name="pgFormat"><option value="plain">SQL script</option><option value="custom" ${o.pgFormat === 'custom' ? 'selected' : ''}>Custom archive</option><option value="directory" ${o.pgFormat === 'directory' ? 'selected' : ''}>Directory</option></select></label>` : ''}
      <label class="field"><span>Encrypt with a passphrase (optional)</span><input name="passphrase" type="password" autocomplete="new-password" placeholder="${o.passphraseSet ? '(saved - leave empty to keep it)' : 'AES-256-GCM'}" /></label>
      <label class="field"><span>File name start (empty: the database's name)</span><input name="prefix" value="${esc(o.name ?? '')}" spellcheck="false" /></label>
      <label class="field"><span>Only these tables (comma separated, empty: all)</span><input name="tables" value="${esc((o.tables ?? []).join(', '))}" spellcheck="false" /></label>
    </div>`;
}

export function readBackupOpts(root, db) {
  const f = (n) => root.querySelector(`[name=${n}]`);
  return {
    db,
    engine: f('engine').value,
    content: f('content').value,
    compression: f('compression').value,
    layout: f('layout').value,
    pgFormat: f('pgFormat')?.value ?? 'plain',
    passphrase: f('passphrase').value,
    name: f('prefix').value.trim(),
    tables: f('tables').value.split(',').map((x) => x.trim()).filter(Boolean),
    dest: readDest(root),
  };
}

// The built-in backup and the restore with a preview, inside the Backup tab (sql-tools.js).
export async function advancedBackup(host, tab) {
  const meta = app.meta(tab.connId);
  const servers = await sshServers();
  const home = await req('GET', '/api/local/home').then((h) => h.path).catch(() => '');
  const dbs = meta.hasDatabases ? await app.loadDatabases(tab.connId).catch(() => []) : [];
  const db = tab.db ?? meta.defaultDb;
  host.innerHTML = `
    <div class="sql-mode sqlx-switch" role="group"><button type="button" class="btn small active" data-m="backup">Backup</button><button type="button" class="btn small" data-m="restore">Restore</button><button type="button" class="btn small" data-m="classic">Classic (dump tools)</button></div>
    <form class="sql-backup-form" data-m-form="backup">
      ${meta.hasDatabases ? `<label class="field"><span>Database</span><select name="db">${dbs.map((d) => `<option ${d.name === db ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}</select></label>` : ''}
      ${backupOptsHtml({}, meta)}
      ${destHtml({ kind: 'local', dir: home ? `${home}/backups` : '' }, servers)}
      <p class="form-error" data-error></p>
      <div class="dialog-actions"><button class="btn primary" type="submit">Start backup</button><button type="button" class="btn" data-test>Test destination</button><button type="button" class="btn" data-task>Save as task…</button></div>
      <p class="hint" data-hint></p>
    </form>
    <form class="sql-backup-form" data-m-form="restore" hidden>
      <div class="grid-2">
        <label class="field"><span>From</span><select name="from"><option value="local">A file or folder on the server</option><option value="upload">A file from this browser</option><option value="remote">The destination below (SFTP / S3)</option></select></label>
        <label class="field" data-rf="local"><span>Path on the server</span><input name="path" spellcheck="false" /></label>
        <label class="field" data-rf="upload"><span>Backup file</span><input type="file" name="file" /></label>
        <label class="field" data-rf="remote"><span>Backup</span><select name="remoteName"><option value="">(list the destination first)</option></select></label>
      </div>
      <div data-rf="remote">${destHtml({ kind: 'sftp' }, servers)}<button type="button" class="btn small" data-list>List backups</button></div>
      <label class="field"><span>Passphrase (encrypted backups)</span><input name="rpass" type="password" autocomplete="off" /></label>
      <div class="dialog-actions"><button type="button" class="btn" data-preview>Preview</button></div>
      <div data-pv></div>
      <div class="grid-2">
        <label class="field"><span>Restore into</span><select name="target"><option value="new">A new ${meta.hasDatabases ? 'database' : 'database file'}</option><option value="existing">The existing one (on top)</option><option value="replace">Replace it entirely</option></select></label>
        <label class="field"><span>${meta.hasDatabases ? 'Database' : 'Database file'}</span><input name="targetDb" value="${esc(meta.hasDatabases ? `${db ?? 'restored'}_restored` : '')}" spellcheck="false" /></label>
        <label class="field" data-confirm hidden><span>Type the name to confirm</span><input name="confirm" spellcheck="false" autocomplete="off" /></label>
      </div>
      <label class="check small"><input type="checkbox" name="cont" /> Continue after a failed statement</label>
      <label class="check small"><input type="checkbox" name="ignoreSum" /> Restore although the checksum does not match</label>
      <p class="form-error" data-error></p>
      <div class="dialog-actions"><button class="btn danger" type="submit">Start restore</button></div>
    </form>`;
  const forms = Object.fromEntries([...host.querySelectorAll('[data-m-form]')].map((f) => [f.dataset.mForm, f]));
  const classic = tab.el.querySelector('[data-classic]');
  const setMode = (m) => {
    for (const b of host.querySelectorAll('[data-m]')) b.classList.toggle('active', b.dataset.m === m);
    for (const [k, f] of Object.entries(forms)) f.hidden = k !== m;
    if (classic) classic.hidden = m !== 'classic';
  };
  host.querySelector('.sqlx-switch').addEventListener('click', (e) => {
    const m = e.target.closest('[data-m]')?.dataset.m;
    if (m) setMode(m);
  });
  setMode('backup');
  // backup
  const bf = forms.backup;
  const dbOf = (f) => f.querySelector('[name=db]')?.value ?? '';
  const sync = () => {
    syncDest(bf);
    const tool = bf.querySelector('[name=engine]').value === 'tool';
    for (const x of bf.querySelectorAll('[data-tool]')) x.hidden = !tool;
    bf.querySelector('[data-hint]').textContent = bf.querySelector('[name=destKind]').value === 'local' ? 'A finished backup on the server can be downloaded from its job below.' : 'The backup is written on the server, then sent to the destination.';
  };
  bf.addEventListener('change', sync);
  sync();
  bf.addEventListener('submit', async (e) => {
    e.preventDefault();
    bf.querySelector('[data-error]').textContent = '';
    try {
      await req('POST', `${base(tab.connId)}/backup`, readBackupOpts(bf, dbOf(bf)));
      toast('Backup started', 'ok');
    } catch (err) {
      bf.querySelector('[data-error]').textContent = err.message;
    }
  });
  bf.querySelector('[data-test]').addEventListener('click', async () => {
    try {
      toast((await req('POST', '/api/sql/backup/test', { dest: readDest(bf) })).message, 'ok');
    } catch (err) {
      bf.querySelector('[data-error]').textContent = err.message;
    }
  });
  bf.querySelector('[data-task]').addEventListener('click', () => backupTaskDialog({ connId: tab.connId, config: readBackupOpts(bf, dbOf(bf)) }));
  // restore
  const rf = forms.restore;
  let upload = null;
  const rsync = () => {
    const from = rf.querySelector('[name=from]').value;
    for (const x of rf.querySelectorAll('[data-rf]')) x.hidden = x.dataset.rf !== from;
    syncDest(rf);
    rf.querySelector('[data-confirm]').hidden = rf.querySelector('[name=target]').value === 'new';
  };
  rf.addEventListener('change', rsync);
  rsync();
  rf.querySelector('[name=file]').addEventListener('change', async (e) => {
    const file = e.target.files[0];
    if (!file) return;
    rf.querySelector('[data-error]').textContent = `Uploading ${file.name}…`;
    try {
      const res = await fetch(`/api/sql/import/upload?${qs({ name: file.name })}`, { method: 'PUT', body: file });
      const data = await res.json();
      if (!res.ok) throw new Error(data?.error || res.statusText);
      upload = data.token;
      rf.querySelector('[data-error]').textContent = '';
      toast(`Uploaded ${file.name} (${formatBytes(file.size)})`, 'ok');
    } catch (err) {
      rf.querySelector('[data-error]').textContent = err.message;
    }
  });
  const source = () => {
    const from = rf.querySelector('[name=from]').value;
    if (from === 'upload') return { upload };
    if (from === 'remote') {
      const dest = readDest(rf);
      return { kind: dest.kind, path: rf.querySelector('[name=remoteName]').value, dest };
    }
    return { kind: 'local', path: rf.querySelector('[name=path]').value.trim() };
  };
  rf.querySelector('[data-list]').addEventListener('click', async () => {
    try {
      const list = await req('POST', '/api/sql/backup/list', { dest: readDest(rf) });
      rf.querySelector('[name=remoteName]').innerHTML = list.filter((x) => !x.name.endsWith('.sha256')).map((x) => `<option value="${esc(x.name)}">${esc(x.name)}${x.dir ? '/' : ` (${formatBytes(x.size)})`}</option>`).join('') || '<option value="">(empty)</option>';
    } catch (err) {
      rf.querySelector('[data-error]').textContent = err.message;
    }
  });
  rf.querySelector('[data-preview]').addEventListener('click', async () => {
    const pv = rf.querySelector('[data-pv]');
    pv.innerHTML = '<p class="muted">Reading the backup…</p>';
    try {
      const p = await req('POST', `${base(tab.connId)}/restore/preview`, { source: source(), passphrase: rf.querySelector('[name=rpass]').value });
      pv.innerHTML = `<p class="muted">${esc(p.source)} · ${esc(p.layers)}${p.checksum === true ? ' · checksum matches' : p.checksum === false ? ' · <b class="bad">checksum does NOT match</b>' : ''}${p.native && !p.complete ? ' · <b class="bad">incomplete</b>' : ''}</p>
        ${p.notes.map((n) => `<p class="hint">${esc(n)}</p>`).join('')}
        ${p.tables.length ? `<label class="check small"><input type="checkbox" data-allt checked /> All ${p.tables.length} tables</label><div class="sqlx-checks">${p.tables.map((t) => `<label class="check small"><input type="checkbox" data-rt="${esc(t.name)}" checked /> ${esc(t.name)}${t.rows != null ? ` <span class="muted">${formatCount(t.rows)}</span>` : ''}</label>`).join('')}</div>` : ''}
        ${p.objects.length ? `<p class="muted">Also: ${p.objects.slice(0, 40).map((o) => `${esc(o.kind)} ${esc(o.name)}`).join(', ')}${p.objects.length > 40 ? '…' : ''}</p>` : ''}`;
      pv.querySelector('[data-allt]')?.addEventListener('change', (e) => {
        for (const c of pv.querySelectorAll('[data-rt]')) c.checked = e.target.checked;
      });
    } catch (err) {
      pv.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    }
  });
  rf.addEventListener('submit', async (e) => {
    e.preventDefault();
    const f = (n) => rf.querySelector(`[name=${n}]`);
    const all = [...rf.querySelectorAll('[data-rt]')];
    const tables = all.length && all.some((c) => !c.checked) ? all.filter((c) => c.checked).map((c) => c.dataset.rt) : [];
    const body = { source: source(), passphrase: f('rpass').value, target: f('target').value, targetDb: f('targetDb').value.trim(), confirm: f('confirm').value.trim(), tables, continueOnError: f('cont').checked, ignoreChecksum: f('ignoreSum').checked };
    if (body.target !== 'new' && !(await confirmAction({ title: 'Restore', html: `<p>${body.target === 'replace' ? 'Replace' : 'Restore on top of'} <b>${esc(body.targetDb)}</b>? What is there now is overwritten.</p>`, label: 'Restore' }))) return;
    rf.querySelector('[data-error]').textContent = '';
    try {
      await req('POST', `${base(tab.connId)}/restore`, body);
      toast('Restore started', 'ok');
    } catch (err) {
      rf.querySelector('[data-error]').textContent = err.message;
    }
  });
}

export async function backupTaskDialog({ task = null, connId, config = {} }) {
  const servers = await sshServers();
  const cid = task?.connId ?? connId;
  const meta = app.meta(cid) ?? { kind: app.connection(cid)?.kind };
  const cfg = task?.config ?? config;
  const done = await openDialog({
    title: task ? `Edit ${task.name}` : 'New backup task',
    width: 'wide',
    html: `
      <div class="grid-2">
        <label class="field"><span>Name</span><input name="tname" value="${esc(task?.name ?? `Backup of ${connName(cid)}`)}" required /></label>
        <label class="field"><span>Connection</span><select name="tconn">${app.state.connections.map((c) => `<option value="${c.id}" ${c.id === cid ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select></label>
        <label class="field"><span>Database (empty: the default)</span><input name="tdb" value="${esc(cfg.db ?? '')}" spellcheck="false" /></label>
        <label class="field"><span>Schedule (systemd calendar)</span><input name="tsched" value="${esc(task?.schedule ?? '')}" placeholder="daily · Mon..Fri *-*-* 02:00" spellcheck="false" /></label>
        <label class="field"><span>Keep the last N backups</span><input name="keepLast" type="number" min="0" value="${task?.keepLast ?? ''}" /></label>
        <label class="field"><span>Keep the backups of the last N days</span><input name="keepDays" type="number" min="0" value="${task?.keepDays ?? ''}" /></label>
      </div>
      <label class="check small"><input type="checkbox" name="ton" ${task ? (task.scheduled ? 'checked' : '') : 'checked'} /> Run on its schedule (a systemd timer of the server's user)</label>
      ${backupOptsHtml(cfg, meta)}
      ${destHtml(cfg.dest ?? { kind: 'local' }, servers)}`,
    buttons: [{ label: task ? 'Save' : 'Create task', value: 'go', kind: 'primary' }],
    setup: (d) => {
      syncDest(d);
      d.addEventListener('change', () => syncDest(d));
    },
    submit: async (b, d) => {
      const f = (n) => d.querySelector(`[name=${n}]`);
      const schedule = f('tsched').value.trim();
      const body = { kind: 'backup', name: f('tname').value.trim(), connId: f('tconn').value, schedule, scheduled: f('ton').checked && Boolean(schedule), keepLast: Number(f('keepLast').value) || null, keepDays: Number(f('keepDays').value) || null, config: readBackupOpts(d, f('tdb').value.trim()) };
      return task ? req('PUT', `/api/sql/tasks/${task.id}`, body) : req('POST', '/api/sql/tasks', body);
    },
  });
  if (done) toast(`Saved the task ${done.name}`, 'ok');
  return done;
}

// ---------- tasks ----------

export class TasksTab extends ExtraTab {
  constructor() {
    super({ kind: 'tasks', id: 'tasks', connId: null, title: 'Tasks' });
  }

  render() {
    this.el.innerHTML = `
      <div class="sql-bar"><b>Tasks</b><span class="muted">Saved backups, transfers and compares; with a schedule they run on the server on their own</span><span class="spacer"></span><button class="btn small primary" data-new>+ Backup task</button><button class="btn small" data-refresh>Refresh</button></div>
      <div class="sql-scroll"><div data-list></div><div data-work></div><pre class="sql-log" data-log hidden></pre></div>`;
    this.el.querySelector('[data-new]').addEventListener('click', async () => {
      if (await backupTaskDialog({ connId: app.state.connections[0]?.id })) this.load();
    });
    this.el.querySelector('[data-refresh]').addEventListener('click', () => this.load());
    this.el.querySelector('[data-list]').addEventListener('click', (e) => this.#act(e));
    this.load();
  }

  show() {
    super.show();
    if (this.list) this.load();
  }

  async load() {
    const host = this.el.querySelector('[data-list]');
    try {
      this.list = await req('GET', '/api/sql/tasks');
    } catch (err) {
      host.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
      return;
    }
    host.innerHTML = this.list.length
      ? `<table class="dtable sql-list"><thead><tr><th>Task</th><th>Kind</th><th>Connection</th><th>Schedule</th><th>Last run</th><th></th></tr></thead><tbody>${this.list
          .map((t) => `<tr data-id="${t.id}"><td><b>${esc(t.name)}</b></td><td>${esc(t.kind)}</td><td>${esc(connName(t.connId))}</td>
            <td class="nowrap">${t.schedule ? `<label class="check small"><input type="checkbox" data-a="toggle" ${t.scheduled ? 'checked' : ''} /> <code>${esc(t.schedule)}</code></label>` : '<span class="muted">by hand</span>'}</td>
            <td class="nowrap">${t.lastRun ? `<span class="${t.lastRun.ok ? 'good' : 'bad'}">${t.lastRun.ok ? 'ok' : 'failed'}</span> ${esc(when(t.lastRun.at))}${t.lastRun.message ? `<div class="muted ellipsis" title="${esc(t.lastRun.message)}">${esc(t.lastRun.message)}</div>` : ''}` : '<span class="muted">never</span>'}</td>
            <td class="cactions"><button class="btn tiny primary" data-a="run">Run now</button> <button class="btn tiny" data-a="log">Log</button> ${t.kind === 'backup' ? '<button class="btn tiny" data-a="edit">Edit</button> ' : ''}<button class="btn tiny danger" data-a="del">Delete</button></td></tr>`)
          .join('')}</tbody></table>`
      : '<p class="muted">No tasks yet. Make a backup task here, or save a transfer or a compare as a task from its tab.</p>';
  }

  async #act(e) {
    const a = e.target.closest('[data-a]')?.dataset.a;
    const t = this.list?.find((x) => x.id === e.target.closest('[data-id]')?.dataset.id);
    if (!a || !t) return;
    try {
      if (a === 'run') {
        await runWork(this.el.querySelector('[data-work]'), () => req('POST', `/api/sql/tasks/${t.id}/run`));
        toast(`${t.name} finished`, 'ok');
      } else if (a === 'toggle') {
        await req('POST', `/api/sql/tasks/${t.id}/schedule`, { on: e.target.checked });
        toast(e.target.checked ? `${t.name} runs on its schedule` : `${t.name} no longer runs on its own`, 'ok');
      } else if (a === 'log') {
        const pre = this.el.querySelector('[data-log]');
        pre.hidden = false;
        pre.textContent = (await req('GET', `/api/sql/tasks/${t.id}/log`)).log || '(empty)';
        pre.scrollTop = pre.scrollHeight;
      } else if (a === 'edit') {
        await backupTaskDialog({ task: t });
      } else if (a === 'del') {
        if (!(await confirmAction({ title: 'Delete task', html: `<p>Delete <b>${esc(t.name)}</b>, its schedule and its log?</p>`, label: 'Delete' }))) return;
        await req('DELETE', `/api/sql/tasks/${t.id}`);
      }
    } catch (err) {
      toast(err.message, 'error');
    }
    this.load();
  }
}

// ---------- fake data ----------

export class FakeTab extends ExtraTab {
  constructor({ connId, ctx }) {
    super({ kind: 'fake', connId, title: `Fake ${ctx.name}` });
    this.ctx = { db: ctx.db, schema: ctx.schema, name: ctx.name };
  }

  matches(connId, ctx) {
    return this.connId === connId && this.ctx.name === ctx.name && (this.ctx.db ?? '') === (ctx.db ?? '') && (this.ctx.schema ?? '') === (ctx.schema ?? '');
  }

  async render() {
    this.el.innerHTML = `<div class="sql-bar"><b>Fake data for ${esc(this.ctx.name)}</b><span class="muted">${esc(connName(this.connId))}</span></div><div class="sql-scroll" data-body><p class="muted">Reading the table…</p></div>`;
    const body = this.el.querySelector('[data-body]');
    try {
      this.plan = await req('POST', `${base(this.connId)}/fake/plan`, this.ctx);
    } catch (err) {
      body.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
      return;
    }
    const p = this.plan;
    body.innerHTML = `
      ${p.notes.map((n) => `<p class="hint">${esc(n)}</p>`).join('')}
      <table class="sql-form-table"><thead><tr><th>Column</th><th>Type</th><th>Filled with</th><th>Settings</th><th>NULLs %</th></tr></thead><tbody>${p.columns
        .map((c) => `<tr data-col="${esc(c.name)}"><td><code>${esc(c.name)}</code></td><td class="muted">${esc(c.type)}</td><td><select data-k="kind">${p.kinds.map((k) => `<option ${k === c.kind ? 'selected' : ''}>${esc(k)}</option>`).join('')}</select></td><td><input data-k="params" value="${esc(c.params)}" spellcheck="false" ${c.kind === 'foreign key' ? 'disabled' : ''} /></td><td><input data-k="nulls" type="number" min="0" max="100" value="${Math.round(c.nulls * 100)}" ${c.nullable ? '' : 'disabled'} /></td></tr>`)
        .join('')}</tbody></table>
      <div class="sqlx-opts">
        <label class="field"><span>Rows</span><input name="count" type="number" min="1" value="1000" /></label>
        <label class="field"><span>Rows per batch</span><input name="batch" type="number" min="1" value="500" /></label>
        <label class="field"><span>Seed</span><input name="seed" type="number" value="${Math.floor(Math.random() * 999999)}" /></label>
      </div>
      <div class="sqlx-actions"><button class="btn" data-preview>Preview</button><button class="btn primary" data-insert ${app.connection(this.connId)?.readOnly ? 'disabled' : ''}>Insert rows</button></div>
      <div data-out></div><div data-work></div>`;
    body.querySelector('[data-preview]').addEventListener('click', () => this.#preview());
    body.querySelector('[data-insert]').addEventListener('click', () => this.#insert());
  }

  #body() {
    const f = (n) => this.el.querySelector(`[name=${n}]`);
    const columns = [...this.el.querySelectorAll('[data-col]')].map((tr) => ({ name: tr.dataset.col, kind: tr.querySelector('[data-k=kind]').value, params: tr.querySelector('[data-k=params]').value, nulls: Number(tr.querySelector('[data-k=nulls]').value) / 100 }));
    return { ...this.ctx, columns, count: Number(f('count').value), batch: Number(f('batch').value), seed: Number(f('seed').value) };
  }

  async #preview() {
    const out = this.el.querySelector('[data-out]');
    try {
      const r = await req('POST', `${base(this.connId)}/fake/preview`, { ...this.#body(), count: 20 });
      out.innerHTML = `<div class="sql-scroll-x"><table class="dtable sql-list"><thead><tr>${r.columns.map((c) => `<th>${esc(c)}</th>`).join('')}</tr></thead><tbody>${r.rows.map((row) => `<tr>${row.map((v) => `<td class="nowrap">${v === null ? '<span class="muted">NULL</span>' : esc(fullText(v)).slice(0, 80)}</td>`).join('')}</tr>`).join('')}</tbody></table></div>`;
    } catch (err) {
      out.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
    }
  }

  async #insert() {
    const body = this.#body();
    const c = app.connection(this.connId);
    if (!(await confirmAction({ title: 'Fake data', html: `<p>Insert ${formatCount(body.count)} generated rows into <b>${esc(this.ctx.name)}</b>${c?.env === 'prod' ? ' on a <b>production</b> connection' : ''}?</p>`, label: 'Insert', kind: c?.env === 'prod' ? 'danger' : 'primary' }))) return;
    try {
      const r = await runWork(this.el.querySelector('[data-work]'), () => req('POST', `${base(this.connId)}/fake/insert`, body));
      toast(`${formatCount(r.inserted)} fake rows inserted`, 'ok');
      app.structureChanged(this.connId);
    } catch (err) {
      toast(err.message, 'error');
    }
  }
}

// ---------- the monitor ----------

export class MonitorTab extends ExtraTab {
  #timer = null;
  #last = null;
  #sizes = false;

  constructor({ connId }) {
    super({ kind: 'monitor', connId, title: 'Monitor' });
  }

  show() {
    this.visible = true;
    if (!this.loaded) {
      this.loaded = true;
      this.el.innerHTML = `<div class="sql-bar"><b>Monitor</b><span class="muted">${esc(connName(this.connId))} · every 3 s</span><span class="spacer"></span><label class="check small"><input type="checkbox" data-sizes /> Table and index sizes</label><button class="btn small" data-refresh>Refresh</button></div><div class="sql-scroll" data-body></div>`;
      this.el.querySelector('[data-refresh]').addEventListener('click', () => this.tick());
      this.el.querySelector('[data-sizes]').addEventListener('change', (e) => {
        this.#sizes = e.target.checked;
        this.tick();
      });
      this.el.querySelector('[data-body]').addEventListener('click', (e) => this.#kill(e));
    }
    this.tick();
    this.#timer = setInterval(() => this.tick(), 3000);
  }

  hide() {
    this.visible = false;
    clearInterval(this.#timer);
  }

  close() {
    this.hide();
    return true;
  }

  async tick() {
    const body = this.el.querySelector('[data-body]');
    if (app.connection(this.connId)?.status.state !== 'connected') {
      body.innerHTML = '<p class="muted">Not connected.</p>';
      return;
    }
    let s;
    try {
      s = await req('GET', `${base(this.connId)}/monitor?${qs({ sizes: this.#sizes ? 1 : '' })}`);
    } catch (err) {
      body.innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
      return;
    }
    const o = s.overview;
    const prev = this.#last;
    this.#last = s;
    const rate = prev && o.queries != null && prev.overview.queries != null ? Math.max(0, (o.queries - prev.overview.queries) / ((s.at - prev.at) / 1000)) : null;
    const tile = (label, value) => `<div class="sqlx-tile"><b>${value ?? '–'}</b><span>${esc(label)}</span></div>`;
    const part = (title, p) => (p.state === 'rows' ? `<h4>${esc(title)}</h4><div class="sql-scroll-x"><table class="dtable sql-list"><thead><tr>${p.columns.map((c) => `<th>${esc(c)}</th>`).join('')}</tr></thead><tbody>${p.rows.map((r) => `<tr>${r.map((v) => `<td class="nowrap">${esc(fullText(v)).slice(0, 200)}</td>`).join('')}</tr>`).join('')}</tbody></table></div>` : p.state === 'error' ? `<h4>${esc(title)}</h4><p class="form-error">${esc(p.error)}</p>` : '');
    body.innerHTML = `
      ${o.error ? `<p class="form-error">${esc(o.error)}</p>` : `<div class="sqlx-tiles">${tile('Version', esc(o.version))}${tile('Up', o.uptime != null ? formatMs(Math.round(o.uptime * 1000)) : null)}${tile('Connections', o.connections != null ? `${formatCount(o.connections)}${o.maxConnections ? ` / ${formatCount(o.maxConnections)}` : ''}` : null)}${tile(s.tps ? 'Transactions / s' : 'Queries / s', rate != null ? rate.toFixed(1) : null)}${tile('Cache hits', o.cacheHit != null ? `${(o.cacheHit * 100).toFixed(1)} %` : null)}</div>`}
      ${s.chains.length ? `<h4>Blocking</h4>${s.chains.map((c) => `<p class="warn"><code>${esc(c)}</code></p>`).join('')}` : ''}
      ${s.runningState === 'rows' ? `<h4>Running statements (${s.running.length})</h4>${s.running.length ? `<table class="dtable sql-list"><thead><tr><th>Id</th><th>User</th><th>Database</th><th>State</th><th>Time</th><th>Statement</th><th></th></tr></thead><tbody>${s.running.map((r) => `<tr data-pid="${esc(r.id)}"><td>${esc(r.id)}</td><td>${esc(r.user)}</td><td>${esc(r.db)}</td><td>${esc(r.state)}${r.wait ? ` <span class="muted">${esc(r.wait)}</span>` : ''}</td><td class="nowrap">${r.ms != null ? formatMs(Math.round(r.ms)) : ''}</td><td class="sql-stmt"><code>${esc(r.query.slice(0, 300))}</code></td><td>${r.canKill ? '<button class="btn tiny" data-kill="cancel">Cancel</button> <button class="btn tiny danger" data-kill="kill">Kill</button>' : ''}</td></tr>`).join('')}</tbody></table>` : '<p class="muted">Nothing is running.</p>'}` : ''}
      ${part('Sessions', s.sessions)}${part('Locks', s.locks)}${part('Biggest tables', s.tables)}${part('Biggest indexes', s.indexes)}
      ${s.sessions.state === 'na' && s.runningState === 'na' ? '<p class="muted">This database has no sessions or running statements to show.</p>' : ''}`;
  }

  async #kill(e) {
    const b = e.target.closest('[data-kill]');
    if (!b) return;
    const pid = b.closest('[data-pid]').dataset.pid;
    const cancel = b.dataset.kill === 'cancel';
    if (!cancel && !(await confirmAction({ title: 'Kill session', html: `<p>End session <b>${esc(pid)}</b>? Its open transaction is rolled back.</p>`, label: 'Kill session' }))) return;
    try {
      await req('POST', `${base(this.connId)}/sessions/kill`, { pid, cancel });
      toast(cancel ? 'Asked it to stop' : 'Killed', 'ok');
      this.tick();
    } catch (err) {
      toast(err.message, 'error');
    }
  }
}

// ---------- saved queries ----------

export async function saveQueryDialog({ connId, sql, existing = null }) {
  return openDialog({
    title: existing ? 'Edit saved query' : 'Save query',
    html: `<label class="field"><span>Name</span><input name="name" value="${esc(existing?.name ?? '')}" required /></label>
      <label class="field"><span>Folder (a/b for nested ones, empty: under its connection)</span><input name="folder" value="${esc(existing?.folder ?? '')}" spellcheck="false" /></label>
      <label class="check small"><input type="checkbox" name="mine" ${existing ? (existing.connId ? 'checked' : '') : 'checked'} /> Only for ${esc(connName(connId))}</label>
      <p class="hint">Parameters: <code>{{name}}</code> or <code>{{name:default}}</code> are asked for when the query is opened.</p>`,
    buttons: [{ label: 'Save', value: 'go', kind: 'primary' }],
    submit: (b, d) => {
      const body = { name: d.querySelector('[name=name]').value.trim(), folder: d.querySelector('[name=folder]').value.trim(), connId: d.querySelector('[name=mine]').checked ? connId : '', sql };
      return existing ? req('PUT', `/api/sql/saved/${existing.id}`, body) : req('POST', '/api/sql/saved', body);
    },
  });
}

// The SQL of a saved query with its parameters filled in (asked for); null when cancelled.
export async function fillParams(q, kind) {
  if (!q.params?.length) return q.sql;
  const values = await openDialog({
    title: q.name,
    html: q.params.map((p) => `<label class="field"><span>${esc(p.name)}</span><input data-p="${esc(p.name)}" value="${esc(p.default ?? '')}" /></label>`).join(''),
    buttons: [{ label: 'Insert', value: 'go', kind: 'primary' }],
    submit: (b, d) => Object.fromEntries([...d.querySelectorAll('[data-p]')].map((i) => [i.dataset.p, i.value])),
  });
  if (!values) return null;
  const quote = (v) => (/^-?\d+(\.\d+)?$/.test(v) ? v : `'${v.replace(/'/g, "''")}'`);
  void kind;
  return q.sql.replace(/\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*(?::[^}]*)?\}\}/g, (m, name) => (name in values ? quote(values[name]) : m));
}

// ---------- the editor's helpers: chart, value panel, query builder, AI ----------

const isNum = (v) => typeof v === 'number' || (typeof v === 'string' && v.trim() !== '' && !Number.isNaN(Number(v)));

// An SVG chart of a result: bars, lines or points of one or more number columns against a label column.
export function chartDialog(columns, rows) {
  const numeric = columns.map((c, i) => c.cat === 'num' || (rows.length && rows.slice(0, 50).every((r) => r[i] === null || isNum(r[i]))));
  const nums = columns.map((c, i) => ({ c, i })).filter((x) => numeric[x.i]);
  if (!nums.length) return openDialog({ title: 'Chart', html: '<p>This result has no number column to draw.</p>', buttons: [], cancelLabel: 'Close' });
  const labelCol = columns.findIndex((_, i) => !numeric[i]);
  return openDialog({
    title: 'Chart',
    width: 'wide',
    html: `
      <div class="sqlx-opts">
        <label class="field"><span>Kind</span><select name="kind"><option value="bar">Bars</option><option value="line">Lines</option><option value="dot">Points</option></select></label>
        <label class="field"><span>Labels (x)</span><select name="x"><option value="-1">Row number</option>${columns.map((c, i) => `<option value="${i}" ${i === labelCol ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select></label>
        <label class="field"><span>Values (y)</span><select name="y" multiple size="${Math.min(4, nums.length)}">${nums.map((x, n) => `<option value="${x.i}" ${n === 0 ? 'selected' : ''}>${esc(x.c.name)}</option>`).join('')}</select></label>
      </div>
      <div class="sqlx-chart" data-chart></div>
      <p class="muted">${rows.length > 500 ? 'The first 500 rows are drawn.' : `${rows.length} rows.`}</p>`,
    buttons: [{ label: 'Save SVG', value: 'svg' }],
    cancelLabel: 'Close',
    setup: (d) => {
      const draw = () => {
        const kind = d.querySelector('[name=kind]').value;
        const xi = Number(d.querySelector('[name=x]').value);
        const ys = [...d.querySelector('[name=y]').selectedOptions].map((o) => Number(o.value));
        d.querySelector('[data-chart]').innerHTML = chartSvg(rows.slice(0, 500), xi, ys, kind, columns);
      };
      d.addEventListener('change', draw);
      draw();
    },
    submit: (b, d) => {
      const svg = d.querySelector('[data-chart] svg');
      if (!svg) return false;
      const blob = new Blob([svg.outerHTML.replace('<svg', '<svg xmlns="http://www.w3.org/2000/svg"')], { type: 'image/svg+xml' });
      const a = el(`<a download="chart.svg" href="${URL.createObjectURL(blob)}"></a>`);
      document.body.append(a);
      a.click();
      a.remove();
      return false;
    },
  });
}

function chartSvg(rows, xi, ys, kind, columns) {
  if (!ys.length || !rows.length) return '<p class="muted">Pick a value column.</p>';
  const W = 860;
  const H = 360;
  const L = 60;
  const B = 50;
  const vals = rows.flatMap((r) => ys.map((y) => Number(r[y]))).filter((v) => Number.isFinite(v));
  let lo = Math.min(0, ...vals);
  let hi = Math.max(0, ...vals);
  if (hi === lo) hi = lo + 1;
  const y = (v) => H - B - ((v - lo) / (hi - lo)) * (H - B - 16);
  const step = (W - L - 10) / rows.length;
  const x = (i) => L + step * (i + 0.5);
  const series = ys.map((col, s) => {
    const cls = `sqlx-s${s % 6}`;
    if (kind === 'bar') {
      const w = Math.max(1, (step * 0.8) / ys.length);
      return rows.map((r, i) => (Number.isFinite(Number(r[col])) ? `<rect class="${cls}" x="${x(i) - (step * 0.4) + s * w}" y="${Math.min(y(Number(r[col])), y(0))}" width="${w}" height="${Math.abs(y(Number(r[col])) - y(0))}"><title>${esc(String(r[col]))}</title></rect>` : '')).join('');
    }
    const pts = rows.map((r, i) => [x(i), Number(r[col])]).filter(([, v]) => Number.isFinite(v));
    const dots = pts.map(([px, v]) => `<circle class="${cls}" cx="${px}" cy="${y(v)}" r="${kind === 'dot' ? 3.5 : 2}"><title>${v}</title></circle>`).join('');
    return (kind === 'line' ? `<polyline class="${cls} line" points="${pts.map(([px, v]) => `${px},${y(v)}`).join(' ')}" />` : '') + dots;
  });
  const ticks = [0, 0.25, 0.5, 0.75, 1].map((t) => lo + (hi - lo) * t);
  const every = Math.max(1, Math.ceil(rows.length / 9));
  const label = (r, i) => (xi < 0 ? String(i + 1) : fullText(r[xi]).slice(0, 11));
  return `<svg class="sqlx-svg" viewBox="0 0 ${W} ${H}" role="img">
    ${ticks.map((t) => `<line class="grid" x1="${L}" x2="${W - 10}" y1="${y(t)}" y2="${y(t)}" /><text class="ax" x="${L - 6}" y="${y(t) + 4}" text-anchor="end">${Number(t.toPrecision(4))}</text>`).join('')}
    ${series.join('')}
    ${rows.map((r, i) => (i % every ? '' : `<text class="ax" x="${x(i)}" y="${H - B + 16}" text-anchor="middle">${esc(label(r, i))}</text>`)).join('')}
    ${ys.map((col, s) => `<rect class="sqlx-s${s % 6}" x="${L + s * 150}" y="${H - 18}" width="10" height="10" /><text class="ax" x="${L + s * 150 + 14}" y="${H - 9}">${esc(columns[col].name)}</text>`).join('')}
  </svg>`;
}

// The value panel beside a result: the selected cell in full (JSON formatted, binary as hex).
export function valuePanelHtml(cur) {
  if (!cur) return '<p class="muted">Select a cell.</p>';
  const v = cur.value;
  const binary = v !== null && typeof v === 'object' && v.$bin !== undefined;
  let text = v === null ? 'NULL' : fullText(v);
  let kind = binary ? `${v.size} bytes` : v === null ? 'NULL' : `${text.length} characters`;
  if (!binary && v !== null && /^\s*[[{]/.test(text)) {
    try {
      text = JSON.stringify(JSON.parse(text), null, 2);
      kind += ' · JSON';
    } catch {
      // not JSON
    }
  }
  if (binary) text = (v.$bin.match(/.{1,32}/g) ?? []).map((l) => l.replace(/(..)/g, '$1 ').trim()).join('\n');
  return `<div class="sqlx-vp-head"><b>${esc(cur.column.name)}</b><span class="muted">${esc(cur.column.type ?? '')} · ${esc(kind)}</span><span class="spacer"></span><button class="btn tiny" data-vp-copy>Copy</button></div><pre class="sqlx-vp-text ${v === null ? 'muted' : ''}">${esc(text)}</pre>`;
}

// A SELECT made by picking: a table, its columns, conditions, order and a limit.
export async function queryBuilderDialog({ connId, db, schemaDefault }) {
  const tables = await app.completion(connId, db).catch(() => ({}));
  const list = Object.entries(tables).flatMap(([schema, t]) => Object.entries(t).map(([name, cols]) => ({ schema, name, cols, label: schema && schema !== schemaDefault ? `${schema}.${name}` : name })));
  if (!list.length) return openDialog({ title: 'Query builder', html: '<p>No tables found in this database.</p>', buttons: [], cancelLabel: 'Close' });
  const meta = app.meta(connId);
  const fam = family(meta?.kind);
  const q = fam === 'mysql' ? (n) => `\`${n.replace(/`/g, '``')}\`` : fam === 'mssql' ? (n) => `[${n.replace(/]/g, ']]')}]` : (n) => `"${n.replace(/"/g, '""')}"`;
  const plain = (n) => (/^[a-z_][a-z0-9_]*$/.test(n) ? n : q(n));
  const OPS = ['=', '<>', '<', '<=', '>', '>=', 'LIKE', 'IN', 'IS NULL', 'IS NOT NULL'];
  return openDialog({
    title: 'Query builder',
    width: 'wide',
    html: `
      <div class="sqlx-opts">
        <label class="field"><span>Table</span><select name="t">${list.map((t, i) => `<option value="${i}">${esc(t.label)}</option>`).join('')}</select></label>
        <label class="field"><span>Limit</span><input name="limit" type="number" min="0" value="100" /></label>
        <label class="check"><input type="checkbox" name="distinct" /> DISTINCT</label>
        <label class="check"><input type="checkbox" name="count" /> Count rows per group</label>
      </div>
      <div class="sqlx-qb" data-cols></div>
      <h4>Conditions</h4><div data-where></div><button type="button" class="btn tiny" data-addw>+ Condition</button>
      <h4>SQL</h4><pre class="sql-preview" data-sql></pre>`,
    buttons: [{ label: 'Insert into the editor', value: 'go', kind: 'primary' }],
    setup: (d) => {
      const cols = () => list[Number(d.querySelector('[name=t]').value)].cols;
      const renderCols = () => {
        d.querySelector('[data-cols]').innerHTML = `<table class="sql-form-table"><thead><tr><th>Show</th><th>Column</th><th>Group by</th><th>Sort</th></tr></thead><tbody>${cols()
          .map((c) => `<tr data-c="${esc(c)}"><td class="c"><input type="checkbox" data-show checked /></td><td><code>${esc(c)}</code></td><td class="c"><input type="checkbox" data-group /></td><td><select data-sort><option value=""></option><option value="ASC">ascending</option><option value="DESC">descending</option></select></td></tr>`)
          .join('')}</tbody></table>`;
        d.querySelector('[data-where]').innerHTML = '';
      };
      const addWhere = () => {
        d.querySelector('[data-where]').append(el(`<div class="sqlx-wrow"><select data-wc>${cols().map((c) => `<option>${esc(c)}</option>`).join('')}</select><select data-wo>${OPS.map((o) => `<option>${o}</option>`).join('')}</select><input data-wv placeholder="value (IN: a, b, c)" /><button type="button" class="btn tiny danger" data-wdel>✕</button></div>`));
      };
      const lit = (v) => (/^-?\d+(\.\d+)?$/.test(v.trim()) ? v.trim() : `'${v.replace(/'/g, "''")}'`);
      const build = () => {
        const t = list[Number(d.querySelector('[name=t]').value)];
        const rows = [...d.querySelectorAll('[data-c]')];
        const shown = rows.filter((r) => r.querySelector('[data-show]').checked).map((r) => plain(r.dataset.c));
        const groups = rows.filter((r) => r.querySelector('[data-group]').checked).map((r) => plain(r.dataset.c));
        const count = d.querySelector('[name=count]').checked;
        const sel = groups.length ? [...groups, ...(count ? ['COUNT(*) AS n'] : [])] : count ? ['COUNT(*) AS n'] : shown.length === cols().length ? ['*'] : shown;
        const where = [...d.querySelectorAll('.sqlx-wrow')].map((w) => {
          const c = plain(w.querySelector('[data-wc]').value);
          const o = w.querySelector('[data-wo]').value;
          const v = w.querySelector('[data-wv]').value;
          if (o.startsWith('IS')) return `${c} ${o}`;
          if (o === 'IN') return `${c} IN (${v.split(',').map(lit).join(', ')})`;
          return `${c} ${o} ${lit(v)}`;
        });
        const order = rows.filter((r) => r.querySelector('[data-sort]').value).map((r) => `${plain(r.dataset.c)} ${r.querySelector('[data-sort]').value}`);
        const limit = Number(d.querySelector('[name=limit]').value) || 0;
        const name = [t.schema && t.schema !== schemaDefault ? plain(t.schema) : null, plain(t.name)].filter(Boolean).join('.');
        const top = fam === 'mssql' && limit ? `TOP ${limit} ` : '';
        const sql = `SELECT ${top}${d.querySelector('[name=distinct]').checked ? 'DISTINCT ' : ''}${(sel.length ? sel : ['*']).join(', ')}\nFROM ${name}${where.length ? `\nWHERE ${where.join('\n  AND ')}` : ''}${groups.length ? `\nGROUP BY ${groups.join(', ')}` : ''}${order.length ? `\nORDER BY ${order.join(', ')}` : ''}${limit && fam !== 'mssql' ? `\nLIMIT ${limit}` : ''};`;
        d.querySelector('[data-sql]').textContent = sql;
        return sql;
      };
      d.querySelector('[name=t]').addEventListener('change', renderCols);
      d.querySelector('[data-addw]').addEventListener('click', () => {
        addWhere();
        build();
      });
      d.addEventListener('click', (e) => {
        if (e.target.closest('[data-wdel]')) {
          e.target.closest('.sqlx-wrow').remove();
          build();
        }
      });
      d.addEventListener('input', build);
      d.addEventListener('change', build);
      renderCols();
      build();
      d.build = build;
    },
    submit: (b, d) => d.build(),
  });
}

// Asks an AI agent installed on the server: write a query, explain one, or make one faster.
export async function aiDialog({ connId, db, sql }) {
  const agents = await req('GET', '/api/sql/ai/agents').catch(() => []);
  if (!agents.length) return openDialog({ title: 'AI helper', html: '<p>No AI agent (claude, codex, gemini...) is installed on the server.</p>', buttons: [], cancelLabel: 'Close' });
  return openDialog({
    title: 'AI helper',
    width: 'wide',
    html: `
      <div class="sqlx-opts">
        <label class="field"><span>Agent</span><select name="agent">${agents.map((a) => `<option>${esc(a)}</option>`).join('')}</select></label>
        <label class="field"><span>Ask</span><select name="ask"><option value="write">Write a query</option><option value="explain" ${sql ? '' : 'disabled'}>Explain the query at the cursor</option><option value="optimize" ${sql ? '' : 'disabled'}>Make it faster</option></select></label>
      </div>
      <label class="field" data-req><span>What should the query do?</span><textarea name="request" class="sqlx-ask" placeholder="customers who ordered more than 3 times last month"></textarea></label>
      <p class="hint">The agent gets the tables and columns of the database (never its rows) and runs nothing.</p>
      <div data-work></div><div data-answer></div>`,
    buttons: [{ label: 'Ask', value: 'ask', kind: 'primary' }, { label: 'Insert the SQL', value: 'insert' }],
    setup: (d) => d.querySelector('[name=ask]').addEventListener('change', (e) => (d.querySelector('[data-req]').hidden = e.target.value !== 'write')),
    submit: async (button, d) => {
      if (button === 'insert') {
        if (!d.result?.sql) throw new Error('Ask first: there is no SQL yet.');
        return d.result.sql;
      }
      const body = { agent: d.querySelector('[name=agent]').value, ask: d.querySelector('[name=ask]').value, request: d.querySelector('[name=request]').value, sql, db };
      d.result = await runWork(d.querySelector('[data-work]'), () => req('POST', `${base(connId)}/ai`, body));
      d.querySelector('[data-work]').innerHTML = '';
      d.querySelector('[data-answer]').innerHTML = `<pre class="sql-preview">${esc(d.result.ask === 'write' ? d.result.sql || d.result.answer : d.result.answer)}</pre>`;
      return false;
    },
  });
}
