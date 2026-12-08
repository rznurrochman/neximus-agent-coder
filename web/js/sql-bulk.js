// Bulk actions of the SQL menu (web/js/bulk.js is the shared component; the desktop twins are src/sql/ui/tables.rs
// and the grid's Select mode): rows of a table deleted by their primary key, and tables truncated or dropped from
// the "Tables" tab. Every statement is fetched from the server first (POST …/bulk with preview) and shown in the
// confirmation; DROP / TRUNCATE ask for the database's name. Then POST …/bulk runs a few ids per call: each row in
// a transaction of its own that must remove exactly one row, each table statement on its own.
import { formatBytes } from './ui.js';
import { app, base, esc, formatCount, req } from './sql-api.js';
import { createBulk } from './bulk.js';

const CHUNK = 5;

// The statements of ids, from the server without running anything: Map(id -> statement).
async function previews(connId, action, ctx, ids) {
  const out = new Map();
  for (let i = 0; i < ids.length; i += 200) {
    const r = await req('POST', `${base(connId)}/bulk`, { action, ids: ids.slice(i, i + 200), ctx, preview: true });
    for (const x of r.results) out.set(x.id, x.ok ? x.detail : `-- ${x.error}`);
  }
  return out;
}

const run = (connId, action, ctx) => (ids) => req('POST', `${base(connId)}/bulk`, { action, ids, ctx }).then((r) => r.results);

// The name typed to confirm DROP / TRUNCATE: the database's, or (SQLite, DuckDB) the file's.
export function confirmWord(conn, ctx) {
  if (ctx.db) return ctx.db;
  const file = (conn?.file ?? '').split(/[\\/]/).pop();
  return file || conn?.database || conn?.name || 'main';
}

// ---------- rows of the table tab ----------

// The Select mode of a table tab's grid: a check box per loaded row, the bar above the grid, Delete (n).
// host: { connId, ctx, conn, grid(), reload() }
export function rowsBulk(host) {
  const statements = new Map();
  let key = null; // the key columns of the rows loaded
  const idOf = (ri) => {
    const g = host.grid();
    const v = g?.keyValues(ri);
    if (!v || v.some((x) => x !== null && typeof x === 'object')) return `#${ri}`; // no key (or a cut-off value): refused
    return JSON.stringify(v);
  };
  const label = (id) => {
    if (id.startsWith('#')) return `row ${Number(id.slice(1)) + 1}`;
    try {
      return JSON.parse(id).map((v, i) => `${key?.[i] ?? '?'} = ${v === null ? 'NULL' : v}`).join(', ');
    } catch {
      return id;
    }
  };
  const why = () => {
    const g = host.grid();
    if (host.conn?.readOnly) return 'the connection is read-only';
    if (!g?.editable) return 'the table has no primary key (or unique NOT NULL index): its rows cannot be told apart';
    if (g.changeCount) return 'save or cancel the staged changes first';
    return '';
  };
  const bulk = createBulk({
    one: 'row',
    many: 'rows',
    redraw: () => draw(),
    done: () => host.reload(),
    actions: [
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'Each row is found by its key as loaded and deleted in a transaction of its own, rolled back unless exactly one row goes. This cannot be undone.',
        applies: (id) => why() || (id.startsWith('#') ? 'no key to find it by' : true),
        detail: (id) => statements.get(id) ?? null,
        notes: () => (host.conn?.env === 'prod' ? [`${host.conn.name} is a production connection: check the statements before they run.`] : []),
        prepare: async (ids) => {
          const want = ids.filter((id) => !id.startsWith('#') && !statements.has(id));
          if (!want.length || why()) return;
          for (const [id, s] of await previews(host.connId, 'rows.delete', host.ctx, want)) statements.set(id, s);
        },
        chunk: CHUNK,
        runMany: (ids) => run(host.connId, 'rows.delete', host.ctx)(ids),
      },
    ],
  });
  let bar = null;
  const draw = () => {
    const g = host.grid();
    if (!g || !bar) return;
    if (!g.picking) {
      bar.hidden = true;
      bar.innerHTML = '';
      return;
    }
    key = g.keyNames;
    const { shown, all } = g.pickRows();
    bulk.update(all.map((ri) => ({ id: idOf(ri), label: label(idOf(ri)) })), shown.map(idOf));
    bar.hidden = false;
    bar.innerHTML = bulk.barHtml() || '<span class="muted">No rows loaded.</span>';
    g.redrawPick();
  };
  return {
    bulk,
    // wires the bar and the grid's host once a grid exists
    attach(gridHost, barEl) {
      bar = barEl;
      bulk.attach(gridHost, barEl);
    },
    toggle() {
      const g = host.grid();
      if (!g) return;
      if (g.picking) {
        g.setPicker(null);
        bulk.clear();
      } else {
        g.setPicker({ bulk, id: idOf });
      }
      draw();
    },
    // after the rows loaded again: the statements may differ, the ticks follow the keys
    refresh() {
      statements.clear();
      draw();
    },
    get picking() {
      return Boolean(host.grid()?.picking);
    },
  };
}

// ---------- the Tables tab ----------

// The tables of one database / schema with a check box each: Truncate (n) · Drop (n), the database's name typed.
export class TablesTab {
  kind = 'tables';
  #items = [];
  #filter = '';
  #statements = new Map();
  #bulk;
  #wired = false;

  constructor({ connId, ctx }) {
    this.id = `tables-${Date.now().toString(36)}`;
    this.connId = connId;
    this.ctx = { db: ctx.db ?? null, schema: ctx.schema ?? null };
    const where = [this.ctx.db, this.ctx.schema].filter(Boolean).join('.');
    this.title = where ? `Tables · ${where}` : 'Tables';
    this.el = document.createElement('div');
    this.el.className = 'sql-pane sql-tool sqltb';
    const make = (name, label, verb, subtitle) => ({
      name,
      label,
      verb,
      danger: name === 'drop',
      subtitle,
      get word() {
        return confirmWord(app.connection(connId), ctx);
      },
      applies: () => (this.conn?.readOnly ? 'the connection is read-only' : true),
      detail: (id) => this.#statements.get(`${name}|${id}`) ?? null,
      warn: (id) => {
        const rows = this.#items.find((t) => t.name === id)?.rows;
        return rows > 0 ? `~${formatCount(rows)} rows go` : null;
      },
      notes: (ids) => [
        ...(this.conn?.env === 'prod' ? [`${this.conn.name} is a production connection.`] : []),
        'Each statement runs on its own; a table that fails does not stop the others.',
        ...(name === 'drop' && ids.length ? ['Views, triggers and foreign keys that use a dropped table may stop working or block the drop.'] : []),
      ],
      prepare: async (ids) => {
        const want = ids.filter((id) => !this.#statements.has(`${name}|${id}`));
        if (!want.length || this.conn?.readOnly) return;
        for (const [id, s] of await previews(connId, `table.${name}`, this.ctx, want)) this.#statements.set(`${name}|${id}`, s);
      },
      chunk: CHUNK,
      runMany: (ids) => run(connId, `table.${name}`, this.ctx)(ids),
    });
    this.#bulk = createBulk({
      one: 'table',
      many: 'tables',
      redraw: () => this.#render(),
      done: () => {
        app.structureChanged?.(connId);
        this.refresh();
      },
      actions: [
        make('truncate', 'Truncate', 'Truncating', 'Every row of each table is deleted; the tables stay. This cannot be undone.'),
        make('drop', 'Drop', 'Dropping', 'The tables and all their rows are deleted. This cannot be undone.'),
      ],
    });
  }

  get conn() {
    return app.connection(this.connId);
  }

  get connected() {
    return this.conn?.status.state === 'connected';
  }

  matches(connId, ctx) {
    return this.connId === connId && (this.ctx.db ?? '') === (ctx.db ?? '') && (this.ctx.schema ?? '') === (ctx.schema ?? '');
  }

  show() {
    this.refresh();
  }

  hide() {}

  close() {
    return true;
  }

  state() {
    return null;
  }

  onState() {
    if (!this.connected) this.refresh();
  }

  async refresh() {
    if (!this.connected) {
      this.#wired = false;
      this.el.innerHTML = `<div class="sql-offline"><b>${esc(this.conn?.name ?? 'This connection')}</b><p>Not connected.</p><button class="btn primary" data-connect>Connect</button></div>`;
      this.el.querySelector('[data-connect]').addEventListener('click', async () => {
        if (await app.connect(this.connId)) this.refresh();
      });
      return;
    }
    this.#frame();
    this.#loading = true;
    this.#render();
    try {
      const q = new URLSearchParams(Object.entries(this.ctx).filter(([, v]) => v));
      const o = await req('GET', `${base(this.connId)}/objects?${q}`);
      this.#items = o.tables ?? [];
      this.#error = null;
    } catch (err) {
      this.#error = err.message;
    }
    this.#statements.clear();
    this.#loading = false;
    this.#render();
  }

  #loading = false;
  #error = null;

  #frame() {
    if (this.#wired) return;
    this.#wired = true;
    this.el.innerHTML = `
      <div class="sql-bar">
        <b>${esc(this.conn?.name ?? '')}</b><span class="muted" data-count></span>
        <input type="search" class="sqltb-filter" data-filter placeholder="Filter tables" spellcheck="false" value="${esc(this.#filter)}" />
        <span class="spacer"></span>
        <button class="btn small" data-refresh>Refresh</button>
      </div>
      <p class="muted sqltb-hint">Tick tables to truncate or drop them. The statements are shown first, and the database's name is typed to confirm.</p>
      <div class="bulk-bar" data-bulk></div>
      <div class="sql-scroll" data-list></div>`;
    this.el.querySelector('[data-refresh]').addEventListener('click', () => this.refresh());
    this.el.querySelector('[data-filter]').addEventListener('input', (e) => {
      this.#filter = e.target.value.trim().toLowerCase();
      this.#render();
    });
    this.#bulk.attach(this.el.querySelector('[data-list]'), this.el.querySelector('[data-bulk]'));
  }

  #render() {
    const list = this.el.querySelector('[data-list]');
    if (!list) return;
    const items = this.#items;
    const shown = items.filter((t) => !this.#filter || t.name.toLowerCase().includes(this.#filter));
    this.#bulk.update(items.map((t) => ({ id: t.name, label: t.name })), shown.map((t) => t.name));
    this.el.querySelector('[data-bulk]').innerHTML = this.#bulk.barHtml();
    this.el.querySelector('[data-count]').textContent = this.#filter ? `${shown.length} of ${items.length}` : `${items.length} table${items.length === 1 ? '' : 's'}`;
    if (this.#error) {
      list.innerHTML = `<p class="form-error">${esc(this.#error)}</p>`;
      return;
    }
    if (!items.length) {
      list.innerHTML = `<p class="muted sqltb-hint">${this.#loading ? 'Loading…' : 'No tables here.'}</p>`;
      return;
    }
    list.innerHTML = `<table class="dtable sql-list"><thead><tr><th class="bulk-cell"></th><th>Table</th><th>Rows</th><th class="hide-narrow">Size</th><th class="hide-narrow">Info</th></tr></thead><tbody>${shown
      .map(
        (t) =>
          `<tr data-bulk-row="${esc(t.name)}" class="${this.#bulk.rowClass(t.name)}"><td class="bulk-cell">${this.#bulk.checkHtml(t.name)}</td><td class="nowrap"><b>${esc(t.name)}</b></td><td class="nowrap">${t.rows != null ? `~${formatCount(t.rows)}` : ''}</td><td class="nowrap hide-narrow">${t.size != null ? formatBytes(t.size) : ''}</td><td class="hide-narrow muted">${esc(t.info ?? '')}</td></tr>`,
      )
      .join('')}</tbody></table>${shown.length ? '' : '<p class="muted sqltb-hint">No table matches the filter.</p>'}`;
  }
}
