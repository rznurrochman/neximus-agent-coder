// Tools of the SQL menu that sit beside the editor and the table tabs: the value viewer, export and CSV import,
// the plan viewer, and the tabs for sessions, users and privileges, backup / restore and an object's DDL.
import { formatBytes, toast } from './ui.js';
import { app, base, confirmAction, confirmStatements, copyText, download, downloadUrl, el, esc, formatMs, openDialog, qs, req, when } from './sql-api.js';
import { fullText } from './sql-grid.js';
import { advancedBackup } from './sql-extra.js';

// ---------- value viewer ----------

function hexDump(hex) {
  const lines = [];
  for (let i = 0; i < hex.length; i += 32) {
    const chunk = hex.slice(i, i + 32);
    const bytes = chunk.match(/../g) ?? [];
    const ascii = bytes.map((b) => {
      const n = parseInt(b, 16);
      return n >= 32 && n < 127 ? String.fromCharCode(n) : '.';
    });
    lines.push(`${(i / 2).toString(16).padStart(8, '0')}  ${bytes.join(' ').padEnd(47)}  ${ascii.join('')}`);
  }
  return lines.join('\n');
}

// Shows one value in full. save(value): the cell can be edited (text only).
export function viewValue(value, { column, save = null } = {}) {
  const binary = value !== null && typeof value === 'object' && value.$bin !== undefined;
  const cut = value !== null && typeof value === 'object' && value.$text !== undefined;
  const text = binary ? hexDump(value.$bin) : fullText(value);
  const size = binary ? `${value.size} bytes${value.size * 2 > value.$bin.length ? `, the first ${value.$bin.length / 2} shown` : ''}` : cut ? `${value.size} characters, the first ${value.$text.length} shown` : value === null ? 'NULL' : `${text.length} characters`;
  let json = null;
  if (!binary && value !== null && /^\s*[[{]/.test(text)) {
    try {
      json = JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      // not JSON
    }
  }
  return openDialog({
    title: column?.name ?? 'Value',
    width: 'wide',
    html: `
      <p class="muted">${esc(column?.type ?? '')}${column?.type ? ' · ' : ''}${esc(size)}</p>
      <textarea class="sql-value" spellcheck="false" ${save && !binary && !cut ? '' : 'readonly'}>${esc(text)}</textarea>
      <div class="sql-value-bar">
        <button type="button" class="btn small" data-copy>Copy</button>
        ${json ? '<button type="button" class="btn small" data-json>Format JSON</button>' : ''}
        <label class="check small"><input type="checkbox" data-wrap checked /> Wrap lines</label>
      </div>`,
    buttons: save && !binary && !cut ? [{ label: 'Set value', value: 'save', kind: 'primary' }, { label: 'Set NULL', value: 'null' }] : [],
    cancelLabel: save && !binary && !cut ? 'Cancel' : 'Close',
    setup(dialog) {
      const area = dialog.querySelector('.sql-value');
      dialog.querySelector('[data-copy]').addEventListener('click', () => copyText(area.value).then(() => toast('Copied', 'ok')));
      dialog.querySelector('[data-json]')?.addEventListener('click', () => (area.value = json));
      dialog.querySelector('[data-wrap]').addEventListener('change', (e) => (area.wrap = e.target.checked ? 'soft' : 'off'));
    },
    submit(button, dialog) {
      save(button === 'null' ? null : dialog.querySelector('.sql-value').value);
      return true;
    },
  });
}

// ---------- export ----------

// source: { sql } or { table: { db, schema, name }, where, orderBy }
export function exportDialog({ connId, db, source, name }) {
  return openDialog({
    title: 'Export',
    html: `
      <p class="muted">${source.table ? `Table <b>${esc(source.table.name)}</b>${source.where ? ', with the current filter' : ', all rows'}` : 'All rows of the query (it runs again for the export, without the row limit)'}.</p>
      <label class="field"><span>Format</span>
        <select name="format">
          <option value="csv">CSV</option><option value="xlsx">Excel (.xlsx)</option><option value="json">JSON</option><option value="sql">SQL INSERT statements</option>
        </select></label>
      <div data-for="csv">
        <div class="grid-2">
          <label class="field"><span>Delimiter</span><select name="delimiter"><option value=",">Comma ,</option><option value=";">Semicolon ;</option><option value="tab">Tab</option><option value="|">Pipe |</option></select></label>
          <label class="field"><span>NULL is written as</span><input name="nullText" placeholder="(empty)" /></label>
        </div>
        <label class="check"><input type="checkbox" name="header" checked /> First line has the column names</label>
        <label class="check"><input type="checkbox" name="bom" /> Add a byte order mark (older Excel then reads UTF-8 right)</label>
      </div>
      <div data-for="sql" hidden>
        <label class="field"><span>Table name in the INSERT statements</span><input name="table" placeholder="${esc(source.table?.name ?? 'table_name')}" spellcheck="false" /></label>
      </div>`,
    buttons: [{ label: 'Export', value: 'go', kind: 'primary' }],
    setup(dialog) {
      const format = dialog.querySelector('[name=format]');
      const sync = () => {
        for (const part of dialog.querySelectorAll('[data-for]')) part.hidden = part.dataset.for !== format.value;
      };
      format.addEventListener('change', sync);
      sync();
    },
    async submit(button, dialog) {
      const f = (n) => dialog.querySelector(`[name=${n}]`);
      const format = f('format').value;
      const options = format === 'csv' ? { delimiter: f('delimiter').value, nullText: f('nullText').value, header: f('header').checked, bom: f('bom').checked } : format === 'sql' ? { table: f('table').value } : {};
      const { token, filename } = await req('POST', `${base(connId)}/export`, { db, source, format, options, name });
      download(token);
      toast(`Exporting to ${filename}`, 'ok');
      return true;
    },
  });
}

// ---------- CSV import ----------

export function importDialog({ connId, db, schema, table, columns, onDone }) {
  let upload = null;
  let preview = null;
  const dropUpload = () => upload && fetch(`/api/sql/import/${upload.token}`, { method: 'DELETE' }).catch(() => {});
  return openDialog({
    title: `Import CSV into ${table}`,
    width: 'wide',
    html: `
      <div class="grid-2">
        <label class="field"><span>CSV file</span><input type="file" name="file" accept=".csv,.tsv,.txt,text/csv,text/plain" /></label>
        <div class="grid-2">
          <label class="field"><span>Delimiter</span><select name="delimiter"><option value="">Detect</option><option value=",">Comma ,</option><option value=";">Semicolon ;</option><option value="tab">Tab</option><option value="|">Pipe |</option></select></label>
          <div class="field"><span>&nbsp;</span><label class="check"><input type="checkbox" name="header" checked /> First line has names</label></div>
        </div>
      </div>
      <div data-map class="sql-import-map"><p class="muted">Choose a file to see its columns.</p></div>
      <label class="check"><input type="checkbox" name="emptyAsNull" checked /> An empty value becomes NULL</label>
      <label class="check"><input type="checkbox" name="emptyFirst" /> Delete every row of ${esc(table)} first</label>
      <p class="hint">The whole file is imported in one transaction: if a row fails, nothing is imported.</p>`,
    buttons: [{ label: 'Import', value: 'go', kind: 'primary' }],
    setup(dialog) {
      const f = (n) => dialog.querySelector(`[name=${n}]`);
      const error = dialog.querySelector('[data-error]');
      const map = dialog.querySelector('[data-map]');
      const loadPreview = async () => {
        if (!upload) return;
        try {
          preview = await req('POST', '/api/sql/import/preview', { token: upload.token, delimiter: f('delimiter').value || undefined, header: f('header').checked });
        } catch (err) {
          error.textContent = err.message;
          return;
        }
        const lower = preview.columns.map((c) => c.toLowerCase());
        map.innerHTML = `
          <table class="sql-form-table">
            <thead><tr><th>Table column</th><th>Gets the CSV column</th><th>First values</th></tr></thead>
            <tbody>${columns
              .map((col, i) => {
                const guess = lower.indexOf(col.name.toLowerCase());
                const pick = guess >= 0 ? guess : !f('header').checked && i < preview.columns.length ? i : -1;
                return `<tr><td><code>${esc(col.name)}</code> <span class="muted">${esc(col.type)}</span></td>
                  <td><select data-col="${esc(col.name)}"><option value="-1">(skip: use the default)</option>${preview.columns.map((c, n) => `<option value="${n}" ${n === pick ? 'selected' : ''}>${esc(c)}</option>`).join('')}</select></td>
                  <td class="muted ellipsis" data-sample></td></tr>`;
              })
              .join('')}</tbody>
          </table>
          <p class="muted">${esc(preview.name)} · ${formatBytes(preview.size)} · ${preview.partial ? 'more than ' : ''}${preview.rows.length}${preview.partial ? '' : ''} ${preview.partial ? 'rows in the first part of the file' : `row${preview.rows.length === 1 ? '' : 's'} read for this preview`}</p>`;
        const sample = () => {
          for (const tr of map.querySelectorAll('tbody tr')) {
            const n = Number(tr.querySelector('select').value);
            tr.querySelector('[data-sample]').textContent = n < 0 ? '' : preview.rows.slice(0, 3).map((r) => (r[n] === '' || r[n] === undefined ? '∅' : r[n])).join('  ·  ');
          }
        };
        map.addEventListener('change', sample);
        sample();
      };
      f('file').addEventListener('change', async () => {
        const file = f('file').files[0];
        if (!file) return;
        error.textContent = '';
        map.innerHTML = '<p class="muted">Reading the file...</p>';
        dropUpload();
        upload = null;
        try {
          const res = await fetch(`/api/sql/import/upload?${qs({ name: file.name })}`, { method: 'PUT', body: file });
          const data = await res.json().catch(() => null);
          if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
          upload = data;
          await loadPreview();
        } catch (err) {
          map.innerHTML = '';
          error.textContent = err.message;
        }
      });
      f('delimiter').addEventListener('change', loadPreview);
      f('header').addEventListener('change', loadPreview);
      dialog.addEventListener('close', () => dropUpload());
    },
    async submit(button, dialog) {
      if (!upload || !preview) throw new Error('Choose a CSV file first.');
      const f = (n) => dialog.querySelector(`[name=${n}]`);
      const mapping = [...dialog.querySelectorAll('[data-col]')].map((s) => ({ column: s.dataset.col, index: Number(s.value) })).filter((m) => m.index >= 0);
      if (!mapping.length) throw new Error('Map at least one CSV column to a table column.');
      const res = await req('POST', `${base(connId)}/import`, { token: upload.token, db, schema, table, delimiter: preview.delimiter, header: f('header').checked, mapping, emptyAsNull: f('emptyAsNull').checked, emptyFirst: f('emptyFirst').checked });
      upload = null;
      toast(`Imported ${res.inserted} row${res.inserted === 1 ? '' : 's'} into ${table}`, 'ok');
      onDone?.();
      return true;
    },
  });
}

// ---------- plan viewer ----------

export function planHtml(plan) {
  const numeric = (v) => typeof v === 'number' || /^-?\d+(\.\d+)?(\.\.\d+(\.\d+)?)?$/.test(String(v ?? ''));
  return `
    <div class="sql-plan">
      <p class="muted">${plan.analyzed ? 'Measured: the statement was run' : 'Estimated: the statement was not run'}${plan.rolledBack ? ', and what it changed was rolled back' : ''}.${plan.text && plan.columns.length > 1 ? ` ${esc(plan.text)}` : ''}</p>
      <table class="sql-plan-table">
        <thead><tr>${plan.columns.map((c) => `<th>${esc(c)}</th>`).join('')}</tr></thead>
        <tbody>${plan.rows
          .map((r) => `<tr>${r.cells.map((v, i) => `<td class="${i === 0 ? 'node' : numeric(v) ? 'num' : ''}" ${i === 0 ? `style="padding-left:${8 + r.depth * 18}px"` : ''}>${i === 0 && r.depth ? '<span class="muted">└ </span>' : ''}${esc(v ?? '')}</td>`).join('')}</tr>`)
          .join('')}</tbody>
      </table>
    </div>`;
}

// ---------- a base for the tool tabs ----------

class ToolTab {
  constructor({ id, connId, db, title }) {
    this.id = id;
    this.connId = connId;
    this.db = db;
    this.title = title;
    this.el = el('<div class="sql-pane sql-tool"></div>');
  }

  get conn() {
    return app.connection(this.connId);
  }

  get connected() {
    return this.conn?.status.state === 'connected';
  }

  show() {
    if (!this.loaded) this.refresh();
  }

  hide() {}

  close() {
    return true;
  }

  state() {
    return null;
  }

  onState() {}

  offline() {
    this.el.innerHTML = `<div class="sql-offline"><b>${esc(this.conn?.name ?? 'This connection')}</b><p>Not connected.</p><button class="btn primary" data-connect>Connect</button></div>`;
    this.el.querySelector('[data-connect]').addEventListener('click', async () => {
      if (await app.connect(this.connId)) this.refresh();
    });
  }
}

// ---------- sessions ----------

export class SessionsTab extends ToolTab {
  kind = 'sessions';
  #timer = null;
  #auto = false;

  constructor(options) {
    super({ ...options, title: 'Sessions' });
  }

  hide() {
    clearInterval(this.#timer);
    this.#timer = null;
  }

  show() {
    this.refresh();
    if (this.#auto) this.#timer = setInterval(() => this.refresh(true), 5000);
  }

  close() {
    this.hide();
    return true;
  }

  async refresh(quiet = false) {
    if (!this.connected) return this.offline();
    let data;
    try {
      data = await req('GET', `${base(this.connId)}/sessions`);
    } catch (err) {
      if (!quiet) this.el.innerHTML = `<div class="sql-offline"><p class="form-error">${esc(err.message)}</p></div>`;
      return;
    }
    this.loaded = true;
    const statement = data.columns.length - 1;
    this.el.innerHTML = `
      <div class="sql-bar">
        <b>${esc(this.conn.name)}</b><span class="muted">${data.rows.length} session${data.rows.length === 1 ? '' : 's'}</span>
        <span class="spacer"></span>
        <label class="check small"><input type="checkbox" data-auto ${this.#auto ? 'checked' : ''} /> Refresh every 5 s</label>
        <button class="btn small" data-refresh>Refresh</button>
      </div>
      <div class="sql-scroll">
        <table class="dtable sql-list">
          <thead><tr>${data.columns.map((c) => `<th>${esc(c)}</th>`).join('')}<th></th></tr></thead>
          <tbody>${data.rows
            .map((r) => {
              const own = data.own.includes(String(r[0]));
              return `<tr data-pid="${esc(r[0])}" style="--c:${own ? '#93c5fd' : 'var(--line)'}">${r
                .map((v, i) => `<td class="${i === statement ? 'sql-stmt' : 'nowrap'}" ${i === statement ? `title="${esc(v ?? '')}"` : ''}>${i === statement ? `<code>${esc(String(v ?? '').slice(0, 300))}</code>` : esc(v ?? '')}${i === 0 && own ? ' <span class="pill" style="--c:#93c5fd">Neximus</span>' : ''}</td>`)
                .join('')}<td class="cactions">${data.canCancel ? '<button class="btn tiny" data-act="cancel" title="Stop the statement that session is running">Cancel query</button> ' : ''}<button class="btn tiny danger" data-act="kill" title="End that session">Kill</button></td></tr>`;
            })
            .join('')}</tbody>
        </table>
      </div>`;
    this.el.querySelector('[data-refresh]').addEventListener('click', () => this.refresh());
    this.el.querySelector('[data-auto]').addEventListener('change', (e) => {
      this.#auto = e.target.checked;
      this.hide();
      if (this.#auto) this.#timer = setInterval(() => this.refresh(true), 5000);
    });
    this.el.querySelector('tbody').addEventListener('click', async (e) => {
      const button = e.target.closest('[data-act]');
      if (!button) return;
      const pid = button.closest('tr').dataset.pid;
      const cancel = button.dataset.act === 'cancel';
      if (!cancel && !(await confirmAction({ title: 'Kill session', html: `<p>End session <b>${esc(pid)}</b>? Its open transaction is rolled back.</p>`, label: 'Kill session' }))) return;
      try {
        await req('POST', `${base(this.connId)}/sessions/kill`, { pid: Number(pid), cancel });
        toast(cancel ? `Asked session ${pid} to stop its statement` : `Session ${pid} was killed`, 'ok');
        setTimeout(() => this.refresh(true), 400);
      } catch (err) {
        toast(err.message, 'error');
      }
    });
  }
}

// ---------- users and privileges ----------

export class UsersTab extends ToolTab {
  kind = 'users';

  constructor(options) {
    super({ ...options, title: 'Users' });
  }

  get meta() {
    return app.meta(this.connId);
  }

  async refresh() {
    if (!this.connected) return this.offline();
    const meta = this.meta;
    const noun = meta.kind === 'postgres' ? 'role' : meta.kind === 'mssql' ? 'login' : 'user';
    let data;
    try {
      data = await req('GET', `${base(this.connId)}/users?${qs({ db: this.db })}`);
    } catch (err) {
      this.el.innerHTML = `<div class="sql-offline"><p class="form-error">${esc(err.message)}</p></div>`;
      return;
    }
    this.loaded = true;
    const show = (v) => (typeof v === 'boolean' ? (v ? 'yes' : '') : esc(v ?? ''));
    this.el.innerHTML = `
      <div class="sql-bar">
        <b>${esc(this.conn.name)}</b><span class="muted">${data.rows.length} ${noun}${data.rows.length === 1 ? '' : 's'}${meta.kind === 'mssql' ? ` · database ${esc(this.db ?? meta.defaultDb)}` : ''}</span>
        <span class="spacer"></span>
        <button class="btn small primary" data-new>+ New ${noun}</button>
        <button class="btn small" data-refresh>Refresh</button>
      </div>
      <div class="sql-scroll">
        <table class="dtable sql-list">
          <thead><tr>${data.columns.map((c) => `<th>${esc(c)}</th>`).join('')}<th></th></tr></thead>
          <tbody>${data.rows
            .map((r) => `<tr data-id="${esc(r.id)}">${r.cells.map((v, i) => `<td class="nowrap">${i === 0 ? `<b>${show(v)}</b>` : show(v)}</td>`).join('')}<td class="cactions"><button class="btn tiny" data-act="grants">Privileges</button> <button class="btn tiny" data-act="password">Password</button> <button class="btn tiny danger" data-act="drop">Drop</button></td></tr>`)
            .join('')}</tbody>
        </table>
      </div>`;
    this.el.querySelector('[data-refresh]').addEventListener('click', () => this.refresh());
    this.el.querySelector('[data-new]').addEventListener('click', () => this.#create(noun));
    this.el.querySelector('tbody').addEventListener('click', (e) => {
      const button = e.target.closest('[data-act]');
      if (!button) return;
      const id = button.closest('tr').dataset.id;
      if (button.dataset.act === 'grants') this.#grants(id);
      else if (button.dataset.act === 'password') this.#password(id);
      else this.#drop(id, noun);
    });
  }

  // shows the statements (passwords hidden), then runs them
  async #apply(action, input, title) {
    const body = { db: this.db, action, input };
    const { statements } = await req('POST', `${base(this.connId)}/users/action`, body);
    if (!(await confirmStatements({ title, statements, label: 'Run', kind: action === 'drop' ? 'danger' : 'primary' }))) return false;
    await req('POST', `${base(this.connId)}/users/action`, { ...body, apply: true });
    return true;
  }

  async #create(noun) {
    const kind = this.meta.kind;
    const done = await openDialog({
      title: `New ${noun}`,
      html: `
        <div class="grid-2">
          <label class="field"><span>Name</span><input name="name" required spellcheck="false" autocomplete="off" /></label>
          ${kind === 'mysql' ? '<label class="field"><span>May connect from (host)</span><input name="host" value="%" spellcheck="false" /></label>' : '<span></span>'}
        </div>
        <label class="field"><span>Password${kind === 'postgres' ? ' (empty: a role that cannot log in with a password)' : ''}</span><input name="password" type="password" autocomplete="new-password" /></label>
        ${kind === 'postgres' ? '<label class="check"><input type="checkbox" name="login" checked /> Can log in</label><label class="check"><input type="checkbox" name="createdb" /> Can create databases</label><label class="check"><input type="checkbox" name="createrole" /> Can create roles</label><label class="check"><input type="checkbox" name="superuser" /> Superuser</label>' : ''}
        ${kind === 'mssql' ? `<label class="check"><input type="checkbox" name="dbUser" checked /> Also create a user for it in the database ${esc(this.db ?? this.meta.defaultDb)}</label>` : ''}`,
      buttons: [{ label: 'Continue', value: 'go', kind: 'primary' }],
      submit: async (button, dialog) => {
        const f = (n) => dialog.querySelector(`[name=${n}]`);
        const input = { name: f('name').value.trim(), password: f('password').value, host: f('host')?.value, login: f('login')?.checked, createdb: f('createdb')?.checked, createrole: f('createrole')?.checked, superuser: f('superuser')?.checked, dbUser: f('dbUser')?.checked };
        return (await this.#apply('create', input, `Create ${noun}`)) || false;
      },
    });
    if (done) {
      toast(`Created the ${noun}`, 'ok');
      this.refresh();
    }
  }

  async #password(id) {
    const done = await openDialog({
      title: `Password of ${id}`,
      html: '<label class="field"><span>New password</span><input name="password" type="password" autocomplete="new-password" required /></label>',
      buttons: [{ label: 'Continue', value: 'go', kind: 'primary' }],
      submit: async (button, dialog) => (await this.#apply('password', { id, password: dialog.querySelector('[name=password]').value }, 'Change password')) || false,
    });
    if (done) toast('Password changed', 'ok');
  }

  async #drop(id, noun) {
    const extra = this.meta.kind === 'postgres';
    const done = await openDialog({
      title: `Drop ${noun}`,
      html: `<p>Drop <b>${esc(id)}</b>?</p>${extra ? `<label class="check"><input type="checkbox" name="owned" /> First remove its privileges and drop what it owns in the database ${esc(this.db ?? this.meta.defaultDb)} (DROP OWNED BY)</label><p class="hint">PostgreSQL refuses to drop a role that still has privileges or owns objects.</p>` : ''}`,
      buttons: [{ label: 'Continue', value: 'go', kind: 'danger' }],
      submit: async (button, dialog) => (await this.#apply('drop', { id, owned: dialog.querySelector('[name=owned]')?.checked }, `Drop ${noun}`)) || false,
    });
    if (done) {
      toast(`Dropped ${id}`, 'ok');
      this.refresh();
    }
  }

  async #grants(id) {
    const meta = this.meta;
    const u = meta.users;
    const levelLabels = { global: 'Everything (*.*)', database: 'A database', schema: 'A schema', tables: 'All tables of a schema', table: 'One table' };
    await openDialog({
      title: `Privileges of ${id}`,
      width: 'wide',
      html: `
        <pre class="sql-preview" data-grants>Loading...</pre>
        <h4>Grant or revoke</h4>
        <div class="sql-grant">
          <label class="field"><span>Privileges</span><input name="privileges" list="sql-priv-list" placeholder="SELECT, INSERT, UPDATE" spellcheck="false" /></label>
          <datalist id="sql-priv-list">${u.privileges.map((p) => `<option value="${esc(p)}"></option>`).join('')}</datalist>
          <label class="field"><span>On</span><select name="level">${u.levels.map((l) => `<option value="${l}">${levelLabels[l]}</option>`).join('')}</select></label>
          <label class="field" data-part="db"><span>Database</span><input name="db" value="${esc(this.db ?? meta.defaultDb ?? '')}" spellcheck="false" /></label>
          <label class="field" data-part="schema"><span>Schema</span><input name="schema" value="${esc(meta.defaultSchema ?? '')}" spellcheck="false" /></label>
          <label class="field" data-part="table"><span>Table</span><input name="table" spellcheck="false" /></label>
        </div>
        <label class="check small"><input type="checkbox" name="withGrant" /> May grant these to others (WITH GRANT OPTION)</label>
        <div class="sql-value-bar"><button type="button" class="btn small primary" data-do="grant">Grant…</button><button type="button" class="btn small" data-do="revoke">Revoke…</button></div>
        ${u.roles || u.dbRoles ? `
        <h4>${u.dbRoles ? 'Database role' : 'Role membership'}</h4>
        <div class="sql-grant">
          <label class="field"><span>Role</span><input name="role" list="sql-role-list" spellcheck="false" /></label>
          <datalist id="sql-role-list">${(u.dbRoles ?? []).map((p) => `<option value="${esc(p)}"></option>`).join('')}</datalist>
        </div>
        <div class="sql-value-bar"><button type="button" class="btn small primary" data-do="grant-role">Add to role…</button><button type="button" class="btn small" data-do="revoke-role">Remove from role…</button></div>` : ''}`,
      buttons: [],
      cancelLabel: 'Close',
      setup: (dialog) => {
        const f = (n) => dialog.querySelector(`[name=${n}]`);
        const error = dialog.querySelector('[data-error]');
        const load = async () => {
          try {
            const detail = await req('POST', `${base(this.connId)}/users/detail`, { db: this.db, user: id });
            dialog.querySelector('[data-grants]').textContent = detail.grants.join('\n') || '(no privileges)';
          } catch (err) {
            dialog.querySelector('[data-grants]').textContent = err.message;
          }
        };
        const sync = () => {
          const level = f('level').value;
          const parts = { db: level === 'database' || (level === 'table' && meta.kind === 'mysql'), schema: ['schema', 'tables'].includes(level) || (level === 'table' && meta.kind !== 'mysql'), table: level === 'table' };
          if (meta.kind === 'mssql') parts.db = false; // SQL Server grants inside the tab's database
          for (const part of dialog.querySelectorAll('[data-part]')) part.hidden = !parts[part.dataset.part];
        };
        f('level').addEventListener('change', sync);
        sync();
        load();
        dialog.addEventListener('click', async (e) => {
          const act = e.target.closest('[data-do]')?.dataset.do;
          if (!act) return;
          error.textContent = '';
          const role = act.endsWith('-role');
          const input = role
            ? { id, role: f('role').value.trim() }
            : { id, privileges: f('privileges').value, withGrant: f('withGrant').checked, scope: { level: f('level').value, db: f('db').value.trim(), schema: f('schema').value.trim(), table: f('table').value.trim() } };
          try {
            if (role && !input.role) throw new Error('Type the role.');
            if (await this.#apply(act.startsWith('grant') ? 'grant' : 'revoke', input, act.startsWith('grant') ? 'Grant' : 'Revoke')) {
              toast('Done', 'ok');
              load();
            }
          } catch (err) {
            error.textContent = err.message;
          }
        });
      },
    });
    this.refresh();
  }
}

// ---------- backup and restore ----------

export class BackupTab extends ToolTab {
  kind = 'backup';
  #tools = null;
  #home = '';
  #databases = [];
  #logs = new Map(); // job id -> the log is shown (true) or hidden (false); unset: shown while running or failed

  constructor(options) {
    super({ ...options, title: 'Backup' });
  }

  get meta() {
    return app.meta(this.connId);
  }

  onState() {
    if (this.loaded) this.#renderJobs();
  }

  async refresh() {
    if (!this.connected) return this.offline();
    const meta = this.meta;
    try {
      [this.#tools, this.#databases, this.#home] = await Promise.all([
        req('GET', `${base(this.connId)}/dump/tools`),
        meta.hasDatabases ? req('GET', `${base(this.connId)}/databases`) : [],
        req('GET', '/api/local/home').then((h) => h.path).catch(() => ''),
      ]);
    } catch (err) {
      this.el.innerHTML = `<div class="sql-offline"><p class="form-error">${esc(err.message)}</p></div>`;
      return;
    }
    this.loaded = true;
    const kind = meta.kind;
    const t = this.#tools;
    const db = this.db ?? meta.defaultDb;
    this.el.innerHTML = `
      <div class="sql-bar"><b>${esc(this.conn.name)}</b><span class="muted">Backup and restore</span></div>
      <div class="sql-scroll sql-backup">
        <div data-advanced></div>
        <form class="sql-backup-form" data-form data-classic hidden>
          <div class="grid-2">
            <label class="field"><span>Action</span><select name="action"><option value="backup">Backup (dump) a database to a file</option><option value="restore">Restore a database from a file</option></select></label>
            ${meta.hasDatabases ? `<label class="field"><span>Database</span><select name="db">${this.#databases.map((d) => `<option ${d.name === db ? 'selected' : ''}>${esc(d.name)}</option>`).join('')}</select></label>` : '<span></span>'}
          </div>
          ${kind === 'mysql' || kind === 'postgres' ? `
          <label class="field"><span>Run the tools on</span>
            <select name="where">
              <option value="local">This machine</option>
              ${t.server ? `<option value="server">${esc(t.serverName)} (the SSH server of the tunnel)</option>` : ''}
            </select></label>
          <p class="hint" data-tools></p>` : ''}
          <label class="field"><span data-file-label>File</span><input name="file" spellcheck="false" autocomplete="off" /></label>
          <label class="field" data-upload hidden><span>…or a file from this browser (it is uploaded to the server first)</span><input type="file" name="upload" /></label>
          <p class="hint" data-file-hint></p>
          <div data-opts>
            ${kind === 'postgres' ? '<label class="field"><span>Format</span><select name="format"><option value="plain">SQL script (.sql), restored with psql</option><option value="custom">Custom archive (.dump), restored with pg_restore</option></select></label>' : ''}
            ${kind === 'sqlite' ? '<label class="field"><span>Format</span><select name="format"><option value="db">A copy of the database file (VACUUM INTO)</option><option value="sql">SQL script</option></select></label>' : ''}
            ${kind !== 'mssql' ? '<label class="check"><input type="checkbox" name="schemaOnly" /> Structure only (no rows)</label><label class="check"><input type="checkbox" name="dataOnly" /> Rows only (no structure)</label>' : ''}
          </div>
          <p class="form-error" data-error></p>
          <div class="dialog-actions"><button class="btn primary" type="submit" data-start>Start backup</button></div>
        </form>
        <div class="sql-jobs" data-jobs></div>
      </div>`;
    const form = this.el.querySelector('[data-form]');
    const f = (n) => form.elements.namedItem(n);
    const stamp = () => {
      const d = new Date();
      const p = (n) => String(n).padStart(2, '0');
      return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`;
    };
    const suggest = () => {
      const action = f('action').value;
      const where = f('where')?.value ?? 'local';
      const name = f('db')?.value || this.conn.name.replace(/[^\w.-]+/g, '_');
      const ext = kind === 'mssql' ? 'bak' : f('format')?.value === 'custom' ? 'dump' : f('format')?.value === 'db' ? 'db' : 'sql';
      const sep = this.#home.includes('\\') ? '\\' : '/';
      const dir = kind === 'mssql' ? '/var/opt/mssql/data' : where === 'server' ? '/tmp' : this.#home;
      if (action === 'backup') f('file').value = `${dir}${kind === 'mssql' || where === 'server' ? '/' : sep}${name}-${stamp()}.${ext}`;
      else if (!f('file').dataset.touched) f('file').value = '';
    };
    const sync = () => {
      const action = f('action').value;
      const where = f('where')?.value ?? 'local';
      this.el.querySelector('[data-start]').textContent = action === 'backup' ? 'Start backup' : 'Start restore';
      this.el.querySelector('[data-start]').classList.toggle('danger', action === 'restore');
      this.el.querySelector('[data-start]').classList.toggle('primary', action !== 'restore');
      this.el.querySelector('[data-opts]').hidden = action === 'restore';
      this.el.querySelector('[data-upload]').hidden = action !== 'restore' || where === 'server' || kind === 'mssql';
      this.el.querySelector('[data-file-label]').textContent = kind === 'mssql' ? 'File on the SQL Server machine' : where === 'server' ? `File on ${t.serverName}` : 'File on this machine';
      const hint = this.el.querySelector('[data-file-hint]');
      hint.textContent =
        kind === 'mssql'
          ? action === 'backup' ? 'BACKUP DATABASE writes the file on the machine SQL Server runs on; its service account needs write access to the folder.' : 'RESTORE DATABASE replaces the database with the backup. Every connection to it is closed first.'
          : action === 'restore'
            ? kind === 'sqlite' ? 'An SQL script is run on this database; a database file replaces it (the current file is kept next to it).' : kind === 'postgres' ? 'A custom archive is restored with pg_restore, an SQL script with psql. Both run on top of the database as it is.' : 'The script is run with the mysql client, on top of the database as it is.'
            : '';
      hint.hidden = !hint.textContent;
      const tools = this.el.querySelector('[data-tools]');
      if (tools) {
        const set = where === 'server' ? t.server : t.local;
        const need = action === 'backup' ? ['dump'] : kind === 'postgres' ? ['restore', 'restoreCustom'] : ['restore'];
        const missing = need.filter((k) => !set?.[k]);
        tools.innerHTML = missing.length
          ? `<b class="form-error">Not found ${where === 'server' ? `on ${esc(t.serverName)}` : 'on this machine'}: ${missing.map((k) => esc(t.names[k])).join(', ')}.</b> Install the ${kind === 'mysql' ? 'MySQL or MariaDB' : 'PostgreSQL'} client tools${where === 'local' && t.server ? ', or run them on the SSH server' : ''}.`
          : `Uses ${need.map((k) => `<code>${esc(set[k])}</code>`).join(' and ')}.`;
      }
    };
    form.addEventListener('change', (e) => {
      if (e.target.name !== 'file') suggest();
      sync();
    });
    f('file').addEventListener('input', () => (f('file').dataset.touched = '1'));
    suggest();
    sync();
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      const error = this.el.querySelector('[data-error]');
      error.textContent = '';
      const body = { action: f('action').value, db: f('db')?.value, where: f('where')?.value ?? 'local', file: f('file').value.trim(), options: { format: f('format')?.value, schemaOnly: f('schemaOnly')?.checked, dataOnly: f('dataOnly')?.checked } };
      const picked = body.action === 'restore' && body.where === 'local' ? f('upload')?.files[0] : null;
      if (picked) {
        try {
          const res = await fetch(`/api/sql/import/upload?${qs({ name: picked.name })}`, { method: 'PUT', body: picked });
          const data = await res.json();
          if (!res.ok) throw new Error(data?.error || res.statusText);
          body.upload = data.token;
          body.file = picked.name;
        } catch (err) {
          error.textContent = err.message;
          return;
        }
      }
      if (body.action === 'restore' && !(await confirmAction({ title: 'Restore', html: `<p>Restore <b>${esc(body.db || this.conn.name)}</b> from <code>${esc(body.file)}</code>?</p><p class="muted">${kind === 'mssql' || kind === 'sqlite' ? 'The current content is replaced.' : 'The file runs on top of the current content; what it drops or overwrites is gone.'}</p>`, label: 'Restore' }))) return;
      for (;;) {
        try {
          await req('POST', `${base(this.connId)}/dump`, body);
          break;
        } catch (err) {
          if (err.data?.exists && (await confirmAction({ title: 'File exists', html: `<p>${esc(err.message)} Overwrite it?</p>`, label: 'Overwrite' }))) {
            body.options.overwrite = true;
            continue;
          }
          if (!err.data?.exists) error.textContent = err.message;
          return;
        }
      }
      toast(`${body.action === 'backup' ? 'Backup' : 'Restore'} started`, 'ok');
    });
    this.el.querySelector('[data-jobs]').addEventListener('click', async (e) => {
      const row = e.target.closest('[data-job]');
      if (!row) return;
      const id = row.dataset.job;
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (act === 'cancel') req('POST', `/api/sql/jobs/${id}/cancel`).catch((err) => toast(err.message, 'error'));
      else if (act === 'download') downloadUrl(`/api/sql/jobs/${id}/download?${qs({ i: e.target.closest('[data-act]').dataset.i })}`);
      else if (act === 'clear') req('POST', '/api/sql/jobs/clear').catch((err) => toast(err.message, 'error'));
      else if (act === 'log') {
        this.#logs.set(id, row.querySelector('.sql-log') === null);
        this.#renderJobs();
      }
    });
    this.#renderJobs();
    advancedBackup(this.el.querySelector('[data-advanced]'), this).catch((err) => {
      this.el.querySelector('[data-advanced]').innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
      this.el.querySelector('[data-classic]').hidden = false;
    });
  }

  #renderJobs() {
    const host = this.el.querySelector('[data-jobs]');
    if (!host) return;
    const jobs = app.state.jobs.filter((j) => j.connId === this.connId).slice().reverse();
    if (!jobs.length) {
      host.innerHTML = '<p class="muted">No backups or restores yet in this session. They run in the Neximus server, so they keep going when you close the browser.</p>';
      return;
    }
    const colors = { running: '#fb923c', done: '#4ade80', error: '#f87171', cancelled: '#9ca3af' };
    host.innerHTML =
      `<div class="sql-jobs-head"><h4>Jobs</h4><span class="spacer"></span><button class="btn tiny" data-job="" data-act="clear">Clear finished</button></div>` +
      jobs
        .map((j) => {
          const open = this.#logs.get(j.id) ?? (j.state === 'running' || j.state === 'error');
          return `
          <div class="sql-job" data-job="${j.id}" style="--c:${colors[j.state]}">
            <div class="sql-job-head">
              <span class="status-text" style="color:${colors[j.state]}" data-mood="${j.state === 'running' ? 'working' : 'off'}">${j.state}</span>
              <b>${j.action === 'backup' ? 'Backup' : 'Restore'}${j.db ? ` of ${esc(j.db)}` : ''}</b>
              <code class="ellipsis" title="${esc(j.file)}">${esc(j.file)}</code>
              <span class="muted nowrap">${when(j.startedAt)}${j.endedAt ? ` · ${formatMs(j.endedAt - j.startedAt)}` : ''}${j.size != null ? ` · ${formatBytes(j.size)}` : ''}</span>
              <span class="spacer"></span>
              ${j.state === 'running' ? '<button class="btn tiny danger" data-act="cancel">Cancel</button>' : ''}
              ${j.state === 'done' && j.action === 'backup' && j.where !== 'server' ? (j.outputs?.length ? j.outputs : [j.file]).map((o, i) => `<button class="btn tiny" data-act="download" data-i="${i}" title="${esc(o)}">Download${(j.outputs?.length ?? 0) > 1 ? ` ${i + 1}` : ''}</button>`).join('') : ''}
              <button class="btn tiny" data-act="log">${open ? 'Hide log' : 'Log'}</button>
            </div>
            ${j.state === 'running' && j.progress != null ? `<div class="sqlx-bar"><span style="width:${Math.round(j.progress * 100)}%"></span></div>` : ''}
            ${open ? `<pre class="sql-log">${esc(j.log || '...')}</pre>` : ''}
          </div>`;
        })
        .join('');
    for (const pre of host.querySelectorAll('.sql-log')) pre.scrollTop = pre.scrollHeight;
  }
}
