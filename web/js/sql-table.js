// The table tab of the SQL menu: Data (browse, filter, sort and edit rows), Structure (columns, keys, indexes
// and foreign keys through a form; also "new table") and DDL. Views get Data and DDL. Other objects get DDL only.
import { toast } from './ui.js';
import { app, base, confirmStatements, copyText, el, esc, formatCount, qs, req } from './sql-api.js';
import { createEditor } from './sql-editor.js';
import { Grid, modeSwitch, setGridMode } from './sql-grid.js';
import { exportDialog, importDialog, viewValue } from './sql-tools.js';
import { rowsBulk } from './sql-bulk.js';

const PAGE_SIZES = [100, 200, 500, 1000, 5000];
const FK_ACTIONS = ['NO ACTION', 'RESTRICT', 'CASCADE', 'SET NULL', 'SET DEFAULT'];

let counter = 0;

export class TableTab {
  kind = 'table';
  #view;
  #grid = null;
  #data = null; // the last page(s) loaded
  #where = '';
  #orderBy = [];
  #limit = 200;
  #loading = false;
  #count = null;
  #info = null; // the table as loaded for the structure editor
  #spec = null; // what the form holds
  #ddl = null;
  #ddlEditor = null;
  #rows = null; // the Select mode of the grid (web/js/sql-bulk.js)

  // ctx: { db, schema, name }; objectKind: 'table' | 'view' | ...; create: a new table (ctx.name empty)
  constructor({ connId, ctx, objectKind = 'table', create = false, view = null, extra = {} }) {
    this.id = `tab-${Date.now().toString(36)}-${++counter}`;
    this.connId = connId;
    this.ctx = { ...ctx };
    this.objectKind = objectKind;
    this.create = create;
    this.extra = extra; // oid / args of a PostgreSQL routine, the table of a trigger
    this.title = create ? 'New table' : ctx.name;
    this.#view = view ?? (create ? 'structure' : ['table', 'view'].includes(objectKind) ? 'data' : 'ddl');
    this.el = el('<div class="sql-pane sqlt"></div>');
    this.#frame();
  }

  get conn() {
    return app.connection(this.connId);
  }

  get meta() {
    return app.meta(this.connId);
  }

  get connected() {
    return this.conn?.status.state === 'connected';
  }

  get dirty() {
    return Boolean(this.#grid?.changeCount);
  }

  // the same object is not opened twice
  matches(connId, ctx, objectKind) {
    return !this.create && this.connId === connId && this.objectKind === objectKind && this.ctx.name === ctx.name && (this.ctx.db ?? '') === (ctx.db ?? '') && (this.ctx.schema ?? '') === (ctx.schema ?? '');
  }

  state() {
    return null;
  }

  show() {
    this.visible = true;
    this.#open(this.#view);
  }

  hide() {
    this.visible = false;
  }

  async close() {
    if (this.dirty && !(await confirmStatements({ title: 'Unsaved changes', intro: `<b>${esc(this.title)}</b> has changes in the grid that are not saved. Close anyway?`, statements: ['-- the staged changes are lost'], label: 'Close without saving', kind: 'danger' }))) return false;
    this.#grid?.destroy();
    return true;
  }

  onState() {
    if (this.visible && !this.connected) this.#open(this.#view);
  }

  showView(view) {
    this.#open(view);
  }

  #frame() {
    const where = [this.ctx.db, this.ctx.schema].filter(Boolean).join('.');
    const views = this.create ? [['structure', 'Structure']] : this.objectKind === 'table' ? [['data', 'Data'], ['structure', 'Structure'], ['ddl', 'DDL']] : this.objectKind === 'view' ? [['data', 'Data'], ['ddl', 'DDL']] : [['ddl', 'DDL']];
    this.el.innerHTML = `
      <div class="sql-bar sqlt-head">
        <span class="type-dot" style="--c:${this.conn?.color ?? '#94a3b8'}"></span>
        <b data-title>${esc(this.title)}</b>
        <span class="muted ellipsis">${esc(this.objectKind)}${where ? ` in ${esc(where)}` : ''} · ${esc(this.conn?.name ?? '')}</span>
        <span class="spacer"></span>
        <div class="sql-views" data-views>${views.map(([k, label]) => `<button class="sql-rtab" data-view="${k}">${label}</button>`).join('')}</div>
      </div>
      <div class="sqlt-body" data-body></div>`;
    this.el.querySelector('[data-views]').addEventListener('click', (e) => {
      const button = e.target.closest('[data-view]');
      if (button) this.#open(button.dataset.view);
    });
  }

  get body() {
    return this.el.querySelector('[data-body]');
  }

  #open(view) {
    this.#view = view;
    for (const b of this.el.querySelectorAll('[data-view]')) b.classList.toggle('active', b.dataset.view === view);
    if (!this.connected) {
      this.#grid?.destroy();
      this.#grid = null;
      this.body.innerHTML = `<div class="sql-offline"><b>${esc(this.conn?.name ?? 'This connection')}</b><p>Not connected.</p><button class="btn primary" data-connect>Connect</button></div>`;
      this.body.querySelector('[data-connect]').addEventListener('click', async () => {
        if (await app.connect(this.connId)) this.#open(this.#view);
      });
      return;
    }
    if (view === 'data') this.#openData();
    else if (view === 'structure') this.#openStructure();
    else this.#openDdl();
  }

  // ========== Data ==========

  #openData() {
    if (this.body.querySelector('[data-grid]')) return; // already showing
    this.#ddlEditor = null;
    this.body.innerHTML = `
      <div class="sql-bar sqlt-filter">
        <span class="muted">WHERE</span>
        <input class="sqlt-where" data-where spellcheck="false" autocomplete="off" placeholder="a condition, e.g.  status = 'paid' AND total > 100   (Enter applies it)" value="${esc(this.#where)}" />
        <button class="btn small" data-act="apply">Apply</button>
        <button class="btn small" data-act="refresh" title="Load the rows again (F5)">Refresh</button>
        <label class="sql-limit">Rows <select data-limit>${PAGE_SIZES.map((n) => `<option ${n === this.#limit ? 'selected' : ''}>${n}</option>`).join('')}</select></label>
      </div>
      <div class="bulk-bar sqlt-bulk" data-bulk hidden></div>
      <div class="sql-gridwrap" data-grid></div>
      <div class="sql-foot" data-foot></div>`;
    this.#rows = rowsBulk({ connId: this.connId, ctx: this.ctx, conn: this.conn, grid: () => this.#grid, reload: () => this.#load() });
    this.#grid = new Grid(this.body.querySelector('[data-grid]'), {
      onSort: (column, dir) => {
        this.#orderBy = column ? [{ column, dir }] : [];
        this.#load();
      },
      onChanges: () => this.#renderFoot(),
      onSelect: () => this.#renderFoot(),
      onView: (value, info) => viewValue(value, info),
      onSave: () => this.#saveEdits(),
      menu: ({ column, value }) => [
        '-',
        {
          label: value === null ? `Filter: ${column.name} IS NULL` : `Filter: ${column.name} = this value`,
          disabled: value !== null && typeof value === 'object',
          run: () => {
            const d = this.meta.kind;
            const q = d === 'mysql' ? `\`${column.name.replace(/`/g, '``')}\`` : d === 'mssql' ? `[${column.name.replace(/]/g, ']]')}]` : `"${column.name.replace(/"/g, '""')}"`;
            const lit = typeof value === 'number' ? String(value) : typeof value === 'boolean' ? (d === 'postgres' ? String(value) : value ? '1' : '0') : `'${String(value).replace(/'/g, "''")}'`;
            const cond = value === null ? `${q} IS NULL` : `${q} = ${lit}`;
            this.#where = this.#where.trim() ? `(${this.#where.trim()}) AND ${cond}` : cond;
            this.body.querySelector('[data-where]').value = this.#where;
            this.#load();
          },
        },
      ],
    });
    const whereInput = this.body.querySelector('[data-where]');
    const apply = () => {
      this.#where = whereInput.value;
      this.#load();
    };
    whereInput.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') apply();
    });
    this.body.querySelector('.sqlt-filter').addEventListener('click', (e) => {
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (act === 'apply') apply();
      else if (act === 'refresh') this.#load();
    });
    this.body.querySelector('[data-limit]').addEventListener('change', (e) => {
      this.#limit = Number(e.target.value);
      this.#load();
    });
    this.#rows.attach(this.body.querySelector('[data-grid]'), this.body.querySelector('[data-bulk]'));
    this.body.querySelector('[data-foot]').addEventListener('click', (e) => this.#footClick(e));
    this.body.addEventListener('keydown', (e) => {
      if (e.key === 'F5' && this.#view === 'data') {
        e.preventDefault();
        this.#load();
      }
    });
    this.#load();
  }

  async #guardChanges() {
    if (!this.#grid?.changeCount) return true;
    return confirmStatements({ title: 'Unsaved changes', intro: 'The grid has changes that are not saved. Loading the rows again discards them.', statements: ['-- the staged changes are lost'], label: 'Discard and load', kind: 'danger' });
  }

  async #load(append = false) {
    if (this.#loading) return;
    if (!append && !(await this.#guardChanges())) return;
    this.#loading = true;
    this.#renderFoot();
    try {
      const data = await req('POST', `${base(this.connId)}/data`, { ...this.ctx, where: this.#where, orderBy: this.#orderBy, limit: this.#limit, offset: append ? this.#data.rows.length : 0 });
      if (append) {
        this.#data.rows.push(...data.rows);
        this.#data.more = data.more;
        this.#grid.append(data.rows);
      } else {
        this.#data = data;
        this.#count = null;
        const canEdit = data.key && !this.conn.readOnly;
        this.#grid.setData(data.columns, data.rows, { keepWidths: true, editable: canEdit ? { key: data.key, readonly: data.meta.filter((m) => m.generated).map((m) => m.name), meta: data.meta } : null });
        if (this.#orderBy[0]) this.#grid.setSort(this.#orderBy[0].column, this.#orderBy[0].dir);
      }
      this.#rows?.refresh();
      this.#error = null;
    } catch (err) {
      this.#error = err.message;
      if (!append && !this.#data) this.#grid.setData([], []);
    }
    this.#loading = false;
    this.#renderFoot();
  }

  #error = null;

  #renderFoot() {
    const foot = this.body.querySelector('[data-foot]');
    const grid = this.#grid;
    if (!foot || !grid) return;
    const d = this.#data;
    if (this.#error) {
      foot.innerHTML = `<span class="form-error sql-foot-error" title="${esc(this.#error)}">${esc(this.#error)}</span><span class="spacer"></span><button class="btn tiny" data-act="clear">Clear filter</button>`;
      return;
    }
    if (!d) {
      foot.innerHTML = '<span class="muted">Loading...</span>';
      return;
    }
    const n = grid.changeCount;
    const sel = grid.selection;
    const why = this.conn.readOnly ? 'read-only connection' : d.kind !== 'table' ? 'a view' : !d.key ? 'no primary key or unique index, so rows cannot be told apart' : '';
    foot.innerHTML = `
      <span class="muted">${this.#loading ? 'Loading... ' : ''}${formatCount(grid.loaded)} row${grid.loaded === 1 ? '' : 's'}${d.more ? ' loaded' : ''}${this.#count != null ? ` of ${formatCount(this.#count)}` : ''}${sel && sel.rows * sel.cols > 1 ? ` · ${sel.rows} × ${sel.cols} selected` : ''}</span>
      ${d.more ? '<button class="btn tiny" data-act="more">Load more</button>' : ''}
      ${this.#count == null ? '<button class="btn tiny" data-act="count" title="Count the rows that match the filter">Count</button>' : ''}
      <span class="spacer"></span>
      ${grid.editable
        ? `${modeSwitch(grid)}${grid.mode === 'edit' ? `<button class="btn tiny" data-act="add">+ Row</button><button class="btn tiny" data-act="dup" title="Add a copy of the selected row">Duplicate</button><button class="btn tiny danger" data-act="del" title="Delete the selected rows (Ctrl+Del)">Delete</button>
           <button class="btn tiny" data-act="preview" ${n ? '' : 'disabled'} title="Show the statements Save will run">SQL</button><button class="btn tiny primary" data-act="save" ${n ? '' : 'disabled'}>Save${n ? ` (${n})` : ''}</button><button class="btn tiny" data-act="discard" ${n ? '' : 'disabled'}>Cancel</button>` : ''}`
        : `<span class="muted" title="${esc(why)}">not editable: ${esc(why)}</span>`}
      ${d.kind === 'table' ? `<button class="btn tiny ${this.#rows?.picking ? 'active' : ''}" data-act="pick" aria-pressed="${Boolean(this.#rows?.picking)}" title="Tick rows to delete several at once (Ctrl+A: all shown, Esc: none)">Select</button>` : ''}
      <span class="sql-sep"></span>
      <button class="btn tiny" data-act="sql" title="Open this query in an editor tab">SQL editor</button>
      <button class="btn tiny" data-act="export">Export</button>
      ${d.kind === 'table' && !this.conn.readOnly ? '<button class="btn tiny" data-act="import">Import CSV</button>' : ''}`;
  }

  async #footClick(e) {
    const act = e.target.closest('[data-act]')?.dataset.act;
    const grid = this.#grid;
    if (!act || !grid) return;
    try {
      if (act === 'more') await this.#load(true);
      else if (act === 'clear') {
        this.#where = '';
        this.body.querySelector('[data-where]').value = '';
        await this.#load();
      } else if (act === 'count') {
        this.#count = (await req('POST', `${base(this.connId)}/count`, { ...this.ctx, where: this.#where })).count;
        this.#renderFoot();
      } else if (act === 'mode-read' || act === 'mode-edit') setGridMode(grid, act);
      else if (act === 'pick') {
        this.#rows.toggle();
        this.#renderFoot();
      }
      else if (act === 'add') grid.addRow();
      else if (act === 'dup') grid.addRow(true);
      else if (act === 'del') grid.deleteSelected();
      else if (act === 'discard') grid.discard();
      else if (act === 'sql') app.openEditor({ connId: this.connId, db: this.ctx.db, text: `${this.#data.sql};\n` });
      else if (act === 'export') exportDialog({ connId: this.connId, db: this.ctx.db, source: { table: this.ctx, where: this.#where, orderBy: this.#orderBy }, name: this.ctx.name });
      else if (act === 'import') importDialog({ connId: this.connId, ...this.ctx, table: this.ctx.name, columns: this.#data.meta.filter((m) => !m.generated), onDone: () => this.#load() });
      else if (act === 'preview') {
        const { statements } = await req('POST', `${base(this.connId)}/edits`, { ...this.ctx, changes: grid.changes(), preview: true });
        await confirmStatements({ title: 'Changes to save', statements, label: 'Close', intro: 'Save runs these in one transaction:' });
      } else if (act === 'save') await this.#saveEdits();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  // Saves the staged changes in one transaction, then loads the rows again. Throws when the database refuses.
  async #saveEdits() {
    const grid = this.#grid;
    if (!grid?.changeCount) return;
    const res = await req('POST', `${base(this.connId)}/edits`, { ...this.ctx, changes: grid.changes() });
    toast(`Saved ${res.applied} change${res.applied === 1 ? '' : 's'} to ${this.ctx.name}`, 'ok');
    grid.discard(); // the staged changes are in the database now
    await this.#load();
  }

  // ========== Structure ==========

  async #openStructure() {
    this.#grid?.destroy();
    this.#grid = null;
    this.#ddlEditor = null;
    this.body.innerHTML = '<div class="sql-scroll"><p class="muted" style="padding:16px">Loading...</p></div>';
    const meta = this.meta;
    try {
      if (this.create) {
        this.#info = null;
        const idType = { mysql: 'int', postgres: 'integer', sqlite: 'INTEGER', mssql: 'int' }[meta.kind] ?? meta.types.find((t) => /int/i.test(t)) ?? meta.types[0];
        this.#spec ??= { name: '', comment: '', columns: [{ name: 'id', type: idType, nullable: false, default: '', autoIncrement: true, comment: '', pk: true, orig: null }], indexes: [], foreignKeys: [] };
      } else {
        this.#info = await req('GET', `${base(this.connId)}/table?${qs(this.ctx)}`);
        const i = this.#info;
        this.#spec = {
          name: i.name,
          comment: i.comment ?? '',
          columns: i.columns.map((c) => ({ ...c, orig: c.name })),
          indexes: i.indexes.filter((x) => !x.primary).map((x) => ({ name: x.name, columns: [...x.columns], unique: x.unique, orig: x.name, constraint: x.constraint })),
          foreignKeys: i.foreignKeys.map((f) => ({ ...f, columns: [...f.columns], refColumns: [...f.refColumns], orig: f.name })),
        };
      }
    } catch (err) {
      this.body.innerHTML = `<div class="sql-offline"><p class="form-error">${esc(err.message)}</p></div>`;
      return;
    }
    this.#renderStructure();
  }

  #renderStructure() {
    const meta = this.meta;
    const s = this.#spec;
    const ro = this.conn.readOnly;
    const comments = !meta.noComments;
    const dis = ro ? 'disabled' : '';
    const colNames = s.columns.map((c) => c.name).filter(Boolean);
    const colsInput = (list, attr) => `<input ${attr} value="${esc(list.join(', '))}" list="sqlt-cols" spellcheck="false" placeholder="col1, col2" ${dis} />`;
    this.body.innerHTML = `
      <div class="sql-scroll sqlt-structure">
        <datalist id="sqlt-types">${meta.types.map((t) => `<option value="${esc(t)}"></option>`).join('')}</datalist>
        <datalist id="sqlt-cols">${colNames.map((c) => `<option value="${esc(c)}"></option>`).join('')}</datalist>
        <div class="sqlt-top">
          <label class="field"><span>Table name</span><input data-f="name" value="${esc(s.name)}" spellcheck="false" autocomplete="off" ${dis} /></label>
          ${comments ? `<label class="field sqlt-grow"><span>Comment</span><input data-f="comment" value="${esc(s.comment)}" ${dis} /></label>` : ''}
        </div>

        <h4>Columns</h4>
        <table class="sql-form-table" data-list="columns">
          <thead><tr><th>Name</th><th>Type</th><th title="Not null">Not null</th><th>Default (SQL)</th><th title="Primary key">PK</th><th title="${meta.kind === 'postgres' ? 'Identity column' : 'Auto increment'}">Auto</th>${comments ? '<th>Comment</th>' : ''}<th></th></tr></thead>
          <tbody>${s.columns
            .map(
              (c, i) => `<tr data-i="${i}" class="${c.orig ? '' : 'new'}">
                <td><input data-k="name" value="${esc(c.name)}" spellcheck="false" autocomplete="off" ${dis} ${c.generated ? 'disabled' : ''} /></td>
                <td><input data-k="type" value="${esc(c.type)}" list="sqlt-types" spellcheck="false" autocomplete="off" ${dis} ${c.generated ? 'disabled' : ''} /></td>
                <td class="c"><input type="checkbox" data-k="notnull" ${c.nullable ? '' : 'checked'} ${dis} /></td>
                <td><input data-k="default" value="${esc(c.default ?? '')}" spellcheck="false" autocomplete="off" placeholder="${c.generated ? '(generated)' : ''}" ${dis} ${c.generated ? 'disabled' : ''} /></td>
                <td class="c"><input type="checkbox" data-k="pk" ${c.pk ? 'checked' : ''} ${dis} /></td>
                <td class="c"><input type="checkbox" data-k="auto" ${c.autoIncrement ? 'checked' : ''} ${dis} /></td>
                ${comments ? `<td><input data-k="comment" value="${esc(c.comment ?? '')}" ${dis} /></td>` : ''}
                <td class="c"><button type="button" class="btn tiny danger" data-del title="Remove this column" ${dis}>✕</button></td>
              </tr>`,
            )
            .join('')}</tbody>
        </table>
        <button type="button" class="btn small" data-add="columns" ${dis}>+ Column</button>

        <h4>Indexes</h4>
        <table class="sql-form-table" data-list="indexes">
          <thead><tr><th>Name</th><th>Columns</th><th>Unique</th><th></th></tr></thead>
          <tbody>${
            s.indexes
              .map(
                (x, i) => `<tr data-i="${i}" class="${x.orig ? '' : 'new'}">
                <td><input data-k="name" value="${esc(x.name)}" spellcheck="false" autocomplete="off" ${dis} /></td>
                <td>${colsInput(x.columns, 'data-k="columns"')}</td>
                <td class="c"><input type="checkbox" data-k="unique" ${x.unique ? 'checked' : ''} ${dis} /></td>
                <td class="c"><button type="button" class="btn tiny danger" data-del ${dis}>✕</button></td>
              </tr>`,
              )
              .join('') || '<tr class="none"><td colspan="4" class="muted">No indexes besides the primary key.</td></tr>'
          }</tbody>
        </table>
        <button type="button" class="btn small" data-add="indexes" ${dis}>+ Index</button>

        <h4>Foreign keys</h4>
        <table class="sql-form-table" data-list="foreignKeys">
          <thead><tr><th>Name</th><th>Columns</th><th>References table</th><th>Columns there</th><th>On update</th><th>On delete</th><th></th></tr></thead>
          <tbody>${
            s.foreignKeys
              .map(
                (f, i) => `<tr data-i="${i}" class="${f.orig ? '' : 'new'}">
                <td><input data-k="name" value="${esc(f.name)}" spellcheck="false" autocomplete="off" ${dis} /></td>
                <td>${colsInput(f.columns, 'data-k="columns"')}</td>
                <td><input data-k="refTable" value="${esc(f.refSchema ? `${f.refSchema}.${f.refTable}` : f.refTable)}" list="sqlt-tables" spellcheck="false" autocomplete="off" ${dis} /></td>
                <td><input data-k="refColumns" value="${esc(f.refColumns.join(', '))}" spellcheck="false" autocomplete="off" placeholder="id" ${dis} /></td>
                <td><select data-k="onUpdate" ${dis}>${FK_ACTIONS.map((a) => `<option ${a === f.onUpdate ? 'selected' : ''}>${a}</option>`).join('')}</select></td>
                <td><select data-k="onDelete" ${dis}>${FK_ACTIONS.map((a) => `<option ${a === f.onDelete ? 'selected' : ''}>${a}</option>`).join('')}</select></td>
                <td class="c"><button type="button" class="btn tiny danger" data-del ${dis}>✕</button></td>
              </tr>`,
              )
              .join('') || '<tr class="none"><td colspan="7" class="muted">No foreign keys.</td></tr>'
          }</tbody>
        </table>
        <datalist id="sqlt-tables">${app.tableNames(this.connId, this.ctx).map((t) => `<option value="${esc(t)}"></option>`).join('')}</datalist>
        <button type="button" class="btn small" data-add="foreignKeys" ${dis}>+ Foreign key</button>

        <p class="form-error" data-error></p>
        <div class="sqlt-actions">
          ${ro ? '<span class="muted">Read-only connection: the structure cannot be changed here.</span>' : `<button type="button" class="btn" data-act="preview">Show SQL</button><button type="button" class="btn primary" data-act="save">${this.create ? 'Create table' : 'Save changes'}</button>${this.create ? '' : '<button type="button" class="btn" data-act="reset">Reset</button>'}`}
        </div>
        ${this.#info?.unkept?.length ? `<p class="hint warn-note">A rebuild of this table would not keep: ${this.#info.unkept.map(esc).join(', ')}. Changes that need one (dropping a column, changing a type or a key) are refused; adding and renaming columns work.</p>` : ''}
        ${meta.kind === 'sqlite' && !this.create ? '<p class="hint">SQLite can only add and rename columns in place. Other changes rebuild the table: a new table is created, the rows are copied, the old table is dropped (inside one transaction).</p>' : ''}
      </div>`;
    const root = this.body.querySelector('.sqlt-structure');
    const list = (v) => v.split(',').map((x) => x.trim()).filter(Boolean);
    const read = (e) => {
      const t = e.target;
      if (t.dataset.f) {
        s[t.dataset.f] = t.value;
        return;
      }
      const tr = t.closest('tr[data-i]');
      const kind = t.closest('[data-list]')?.dataset.list;
      if (!tr || !kind || !t.dataset.k) return;
      const item = s[kind][Number(tr.dataset.i)];
      const k = t.dataset.k;
      if (k === 'notnull') item.nullable = !t.checked;
      else if (k === 'pk') {
        item.pk = t.checked;
        if (t.checked && item.nullable) {
          item.nullable = false; // a key column is never NULL
          tr.querySelector('[data-k=notnull]').checked = true;
        }
      } else if (k === 'auto') item.autoIncrement = t.checked;
      else if (k === 'unique') item.unique = t.checked;
      else if (k === 'columns' || k === 'refColumns') item[k] = list(t.value);
      else if (k === 'refTable') {
        const parts = t.value.trim().split('.');
        item.refTable = parts.pop() ?? '';
        item.refSchema = parts.length ? parts.join('.') : null;
      } else item[k] = t.value;
    };
    root.addEventListener('input', read);
    root.addEventListener('change', read);
    root.addEventListener('click', (e) => {
      const add = e.target.closest('[data-add]')?.dataset.add;
      const del = e.target.closest('[data-del]');
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (add === 'columns') s.columns.push({ name: '', type: meta.types.find((t) => /char|text/i.test(t)) ?? meta.types[0], nullable: true, default: '', autoIncrement: false, comment: '', pk: false, orig: null });
      else if (add === 'indexes') s.indexes.push({ name: `${s.name || 'table'}_${s.indexes.length + 1}_idx`, columns: [], unique: false, orig: null });
      else if (add === 'foreignKeys') s.foreignKeys.push({ name: `${s.name || 'table'}_${s.foreignKeys.length + 1}_fk`, columns: [], refSchema: null, refTable: '', refColumns: [], onUpdate: 'NO ACTION', onDelete: 'NO ACTION', orig: null });
      else if (del) {
        const kind = del.closest('[data-list]').dataset.list;
        s[kind].splice(Number(del.closest('tr').dataset.i), 1);
      } else if (act === 'reset') return this.#openStructure();
      else if (act) return this.#saveStructure(act === 'save');
      else return undefined;
      this.#renderStructure();
      if (add) this.body.querySelector(`[data-list="${add}"] tbody tr:last-child input`)?.focus(); // the form was rebuilt
      return undefined;
    });
  }

  async #saveStructure(apply) {
    const error = this.body.querySelector('[data-error]');
    error.textContent = '';
    const body = { db: this.ctx.db, schema: this.ctx.schema, original: this.create ? null : this.#info.name, spec: this.#spec };
    try {
      const { statements } = await req('POST', `${base(this.connId)}/alter`, body);
      if (!apply) {
        await confirmStatements({ title: this.create ? 'Create table' : 'Structure changes', statements, label: 'Copy', kind: '' }).then((yes) => yes && copyText(statements.join(';\n\n')));
        return;
      }
      if (!statements.length) {
        toast('Nothing changed.');
        return;
      }
      const yes = await confirmStatements({
        title: this.create ? 'Create table' : 'Apply structure changes',
        statements,
        label: this.create ? 'Create' : 'Apply',
        kind: statements.some((x) => /\bDROP\b/i.test(x)) ? 'danger' : 'primary',
        note: this.meta.kind === 'mysql' ? 'MySQL and MariaDB commit each structure statement on its own; they cannot be rolled back together.' : 'The statements run in one transaction: if one fails, nothing is changed.',
      });
      if (!yes) return;
      const res = await req('POST', `${base(this.connId)}/alter`, { ...body, apply: true });
      toast(this.create ? `Created ${res.name}` : `Changed ${res.name}`, 'ok');
      app.structureChanged(this.connId, this.ctx);
      if (this.create) {
        // from now on this tab is the new table's tab
        this.create = false;
        this.ctx.name = res.name;
        this.title = res.name;
        this.#spec = null;
        this.#frame();
        app.tabChanged(this, true);
        this.#open('structure');
      } else {
        if (res.name !== this.ctx.name) {
          this.ctx.name = res.name;
          this.title = res.name;
          this.el.querySelector('[data-title]').textContent = res.name;
          app.tabChanged(this, true);
        }
        this.#data = null;
        this.#ddl = null;
        this.#openStructure();
      }
    } catch (err) {
      error.textContent = err.message;
      error.scrollIntoView({ block: 'nearest' });
    }
  }

  // ========== DDL ==========

  async #openDdl() {
    this.#grid?.destroy();
    this.#grid = null;
    this.body.innerHTML = `
      <div class="sql-bar"><span class="muted">The statement that creates this ${esc(this.objectKind)}</span><span class="spacer"></span><button class="btn small" data-act="copy">Copy</button><button class="btn small" data-act="edit">Open in SQL editor</button><button class="btn small" data-act="refresh">Refresh</button></div>
      <div class="sqlt-ddl" data-ddl><p class="muted" style="padding:16px">Loading...</p></div>`;
    this.body.querySelector('.sql-bar').addEventListener('click', (e) => {
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (act === 'copy' && this.#ddl != null) copyText(this.#ddl).then(() => toast('Copied', 'ok'));
      else if (act === 'edit' && this.#ddl != null) app.openEditor({ connId: this.connId, db: this.ctx.db, text: `${this.#ddl}\n` });
      else if (act === 'refresh') {
        this.#ddl = null;
        this.#openDdl();
      }
    });
    const host = this.body.querySelector('[data-ddl]');
    try {
      this.#ddl ??= (await req('POST', `${base(this.connId)}/ddl`, { ...this.ctx, kind: this.objectKind, ...this.extra })).ddl;
      if (this.#view !== 'ddl' || !host.isConnected) return;
      host.innerHTML = '';
      this.#ddlEditor = await createEditor(host, { value: this.#ddl, kind: this.meta.kind, readOnly: true });
    } catch (err) {
      host.innerHTML = `<p class="form-error" style="padding:16px">${esc(err.message)}</p>`;
    }
  }
}
