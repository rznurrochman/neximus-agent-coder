// ER diagram tab of the SQL menu: the tables of a database / schema with their columns and keys, and a line for
// every foreign key. Tables can be dragged, the canvas pans and zooms, and the layout is remembered per connection.
import { toast } from './ui.js';
import { app, base, confirmStatements, el, esc, openDialog, qs, req } from './sql-api.js';

const HEAD = 28;
const ROW = 19;
const MAX_COLS = 40;
const GAP_X = 90;
const GAP_Y = 36;

const boxWidth = (t) => Math.round(Math.max(170, Math.min(340, Math.max(t.name.length * 8.2 + 30, ...t.columns.map((c) => (c.name.length + c.type.length) * 6.7 + 56)))));
const boxHeight = (t) => HEAD + Math.min(t.columns.length, MAX_COLS) * ROW + (t.columns.length > MAX_COLS ? ROW : 0) + 6;

// Tables that are referenced go left, the ones that refer to them go right of them; unrelated tables fill a grid below.
function autoLayout(model, sizes) {
  const refs = new Map(model.tables.map((t) => [t.name, new Set()]));
  const related = new Set();
  for (const r of model.relations) {
    if (r.from === r.to) continue;
    refs.get(r.from)?.add(r.to);
    related.add(r.from).add(r.to);
  }
  const level = new Map();
  const visit = (name, path) => {
    if (level.has(name)) return level.get(name);
    if (path.has(name)) return 0; // a cycle: cut it here
    path.add(name);
    let l = 0;
    for (const to of refs.get(name) ?? []) l = Math.max(l, visit(to, path) + 1);
    path.delete(name);
    level.set(name, l);
    return l;
  };
  for (const t of model.tables) if (related.has(t.name)) visit(t.name, new Set());
  const layout = {};
  const columns = [];
  for (const t of model.tables) if (related.has(t.name)) (columns[level.get(t.name)] ??= []).push(t);
  let x = 40;
  let bottom = 40;
  for (const list of columns.filter(Boolean)) {
    let y = 40;
    let width = 0;
    for (const t of list.sort((a, b) => a.name.localeCompare(b.name))) {
      layout[t.name] = { x, y };
      y += sizes[t.name].h + GAP_Y;
      width = Math.max(width, sizes[t.name].w);
    }
    bottom = Math.max(bottom, y);
    x += width + GAP_X;
  }
  const loose = model.tables.filter((t) => !related.has(t.name));
  const perRow = Math.max(1, Math.ceil(Math.sqrt(loose.length * 1.6)));
  let gx = 40;
  let gy = bottom + (related.size ? 30 : 0);
  let rowH = 0;
  loose.forEach((t, i) => {
    if (i && i % perRow === 0) {
      gx = 40;
      gy += rowH + GAP_Y;
      rowH = 0;
    }
    layout[t.name] = { x: gx, y: gy };
    gx += sizes[t.name].w + 40;
    rowH = Math.max(rowH, sizes[t.name].h);
  });
  return layout;
}

let counter = 0;

export class ErTab {
  kind = 'er';
  #model = null;
  #layout = {};
  #sizes = {};
  #view = { x: 0, y: 0, k: 1 };
  #saveTimer = null;
  #highlight = null;

  // ctx: { db, schema }
  constructor({ connId, ctx }) {
    this.id = `er-${Date.now().toString(36)}-${++counter}`;
    this.connId = connId;
    this.ctx = { ...ctx };
    this.title = `ER ${ctx.schema ?? ctx.db ?? app.connection(connId)?.name ?? ''}`.trim();
    this.el = el(`
      <div class="sql-pane sqler">
        <div class="sql-bar">
          <span class="type-dot" style="--c:${app.connection(connId)?.color ?? '#94a3b8'}"></span>
          <b>${esc([ctx.db, ctx.schema].filter(Boolean).join('.') || app.connection(connId)?.name || '')}</b>
          <span class="muted" data-info></span>
          <span class="spacer"></span>
          <input type="search" class="sql-filter" data-find placeholder="Find a table" spellcheck="false" />
          <button class="btn small" data-act="newtable" title="Create a table here">+ Table</button>
          <button class="btn small" data-act="relation" title="Add or drop a foreign key between two tables">Relations…</button>
          <button class="btn small" data-act="auto" title="Arrange the tables again">Auto layout</button>
          <button class="btn small" data-act="fit" title="Show everything (0)">Fit</button>
          <button class="btn small" data-act="out" title="Zoom out">−</button>
          <button class="btn small" data-act="in" title="Zoom in">+</button>
          <button class="btn small" data-act="svg" title="Save the diagram as an SVG image">SVG</button>
          <button class="btn small" data-act="refresh">Refresh</button>
        </div>
        <div class="sqler-canvas" data-canvas tabindex="0"></div>
      </div>`);
    this.#wire();
  }

  matches(connId, ctx) {
    return this.connId === connId && (this.ctx.db ?? '') === (ctx.db ?? '') && (this.ctx.schema ?? '') === (ctx.schema ?? '');
  }

  state() {
    return null;
  }

  show() {
    this.visible = true;
    if (!this.#model) this.refresh();
  }

  hide() {
    this.visible = false;
  }

  close() {
    this.#flush();
    return true;
  }

  onState() {}

  get canvas() {
    return this.el.querySelector('[data-canvas]');
  }

  async refresh() {
    const canvas = this.canvas;
    if (app.connection(this.connId)?.status.state !== 'connected') {
      canvas.innerHTML = '<div class="sql-offline"><p>Not connected.</p><button class="btn primary" data-connect>Connect</button></div>';
      canvas.querySelector('[data-connect]').addEventListener('click', async () => {
        if (await app.connect(this.connId)) this.refresh();
      });
      return;
    }
    canvas.innerHTML = '<p class="muted" style="padding:16px">Loading the tables...</p>';
    try {
      const { model, layout } = await req('GET', `${base(this.connId)}/er?${qs(this.ctx)}`);
      this.#model = model;
      this.#sizes = Object.fromEntries(model.tables.map((t) => [t.name, { w: boxWidth(t), h: boxHeight(t) }]));
      const auto = autoLayout(model, this.#sizes);
      // remembered places win; tables that are new since then get their automatic place
      this.#layout = Object.fromEntries(model.tables.map((t) => [t.name, layout?.tables?.[t.name] ?? auto[t.name]]));
      this.#draw();
      if (layout?.view) this.#view = layout.view;
      else this.#fit();
      this.#applyView();
    } catch (err) {
      canvas.innerHTML = `<div class="sql-offline"><p class="form-error">${esc(err.message)}</p></div>`;
    }
  }

  // ----- drawing -----

  #anchor(name, column, side) {
    const t = this.#model.tables.find((x) => x.name === name);
    const p = this.#layout[name];
    const i = Math.max(0, t.columns.findIndex((c) => c.name === column));
    const y = p.y + HEAD + Math.min(i, MAX_COLS) * ROW + ROW / 2;
    return { x: side === 'right' ? p.x + this.#sizes[name].w : p.x, y };
  }

  #path(r) {
    const a = this.#layout[r.from];
    const b = this.#layout[r.to];
    const aw = this.#sizes[r.from].w;
    const bw = this.#sizes[r.to].w;
    let from;
    let to;
    if (r.from === r.to) {
      from = this.#anchor(r.from, r.columns[0], 'right');
      to = this.#anchor(r.to, r.refColumns[0], 'right');
      return `M${from.x},${from.y} C${from.x + 60},${from.y} ${to.x + 60},${to.y} ${to.x + 7},${to.y}`;
    }
    if (a.x + aw + 30 < b.x) {
      from = this.#anchor(r.from, r.columns[0], 'right');
      to = this.#anchor(r.to, r.refColumns[0], 'left');
    } else if (b.x + bw + 30 < a.x) {
      from = this.#anchor(r.from, r.columns[0], 'left');
      to = this.#anchor(r.to, r.refColumns[0], 'right');
    } else {
      // the boxes overlap sideways: go around on the right of both
      from = this.#anchor(r.from, r.columns[0], 'right');
      to = this.#anchor(r.to, r.refColumns[0], 'right');
      const out = Math.max(from.x, to.x) + 50;
      return `M${from.x},${from.y} C${out},${from.y} ${out},${to.y} ${to.x + 7},${to.y}`;
    }
    const dir = to.x > from.x ? 1 : -1;
    const bend = Math.max(40, Math.abs(to.x - from.x) / 2);
    return `M${from.x},${from.y} C${from.x + dir * bend},${from.y} ${to.x - dir * bend},${to.y} ${to.x - dir * 7},${to.y}`;
  }

  #svg() {
    const m = this.#model;
    const tables = m.tables
      .map((t) => {
        const { w, h } = this.#sizes[t.name];
        const p = this.#layout[t.name];
        const cols = t.columns.slice(0, MAX_COLS);
        return `
        <g class="er-table" data-table="${esc(t.name)}" transform="translate(${p.x},${p.y})">
          <rect class="er-box" width="${w}" height="${h}" />
          <rect class="er-head" width="${w}" height="${HEAD}" />
          <text class="er-name" x="10" y="${HEAD / 2 + 4.5}">${esc(t.name)}</text>
          ${cols
            .map((c, i) => {
              const y = HEAD + i * ROW + ROW / 2 + 4;
              return `<text class="er-col${c.pk ? ' pk' : ''}${c.fk ? ' fk' : ''}" x="10" y="${y}"><tspan class="er-mark">${c.pk ? '◆' : c.fk ? '◇' : '·'}</tspan> ${esc(c.name)}</text><text class="er-type" x="${w - 8}" y="${y}" text-anchor="end">${esc(c.type.length > 22 ? `${c.type.slice(0, 21)}…` : c.type)}${c.nullable ? '' : ' !'}</text>`;
            })
            .join('')}
          ${t.columns.length > MAX_COLS ? `<text class="er-type" x="10" y="${HEAD + MAX_COLS * ROW + ROW / 2 + 4}">… ${t.columns.length - MAX_COLS} more columns</text>` : ''}
        </g>`;
      })
      .join('');
    const lines = m.relations.map((r, i) => `<path class="er-line" data-rel="${i}" d="${this.#path(r)}" marker-end="url(#er-arrow)"><title>${esc(`${r.name}: ${r.from}(${r.columns.join(', ')}) → ${r.to}(${r.refColumns.join(', ')})`)}</title></path>`).join('');
    return `<svg class="er-svg" xmlns="http://www.w3.org/2000/svg">
      <defs><marker id="er-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" orient="auto-start-reverse"><path d="M0,1 L10,5 L0,9 z" class="er-arrow" /></marker></defs>
      <g data-root><g data-lines>${lines}</g><g data-tables>${tables}</g></g>
    </svg>`;
  }

  #draw() {
    const m = this.#model;
    this.el.querySelector('[data-info]').textContent = `${m.tables.length} table${m.tables.length === 1 ? '' : 's'} · ${m.relations.length} foreign key${m.relations.length === 1 ? '' : 's'}`;
    this.canvas.innerHTML = m.tables.length ? this.#svg() : '<p class="muted" style="padding:16px">There are no tables here yet.</p>';
  }

  #applyView() {
    this.canvas.querySelector('[data-root]')?.setAttribute('transform', `translate(${this.#view.x},${this.#view.y}) scale(${this.#view.k})`);
  }

  #bounds() {
    let x1 = Infinity;
    let y1 = Infinity;
    let x2 = -Infinity;
    let y2 = -Infinity;
    for (const t of this.#model.tables) {
      const p = this.#layout[t.name];
      x1 = Math.min(x1, p.x);
      y1 = Math.min(y1, p.y);
      x2 = Math.max(x2, p.x + this.#sizes[t.name].w);
      y2 = Math.max(y2, p.y + this.#sizes[t.name].h);
    }
    return { x1, y1, x2, y2 };
  }

  #fit() {
    if (!this.#model?.tables.length) return;
    const b = this.#bounds();
    const cw = this.canvas.clientWidth || 800;
    const ch = this.canvas.clientHeight || 500;
    const k = Math.max(0.15, Math.min(1, (cw - 40) / (b.x2 - b.x1 + 1), (ch - 40) / (b.y2 - b.y1 + 1)));
    this.#view = { k, x: (cw - (b.x2 - b.x1) * k) / 2 - b.x1 * k, y: Math.max(20, (ch - (b.y2 - b.y1) * k) / 2) - b.y1 * k };
  }

  #zoom(factor, cx = this.canvas.clientWidth / 2, cy = this.canvas.clientHeight / 2) {
    const k = Math.max(0.15, Math.min(2.5, this.#view.k * factor));
    const f = k / this.#view.k;
    this.#view = { k, x: cx - (cx - this.#view.x) * f, y: cy - (cy - this.#view.y) * f };
    this.#applyView();
    this.#save();
  }

  #updateLines(table) {
    this.#model.relations.forEach((r, i) => {
      if (table && r.from !== table && r.to !== table) return;
      this.canvas.querySelector(`[data-rel="${i}"]`)?.setAttribute('d', this.#path(r));
    });
  }

  #setHighlight(name) {
    if (this.#highlight === name) return;
    this.#highlight = name;
    const m = this.#model;
    const linked = new Set(name ? [name] : []);
    m.relations.forEach((r, i) => {
      const on = name && (r.from === name || r.to === name);
      this.canvas.querySelector(`[data-rel="${i}"]`)?.classList.toggle('on', Boolean(on));
      if (on) linked.add(r.from).add(r.to);
    });
    for (const g of this.canvas.querySelectorAll('.er-table')) g.classList.toggle('dim', Boolean(name) && !linked.has(g.dataset.table));
  }

  // ----- the remembered layout -----

  #save() {
    clearTimeout(this.#saveTimer);
    this.#saveTimer = setTimeout(() => this.#flush(), 800);
  }

  #flush() {
    if (!this.#saveTimer || !this.#model) return;
    clearTimeout(this.#saveTimer);
    this.#saveTimer = null;
    req('PUT', `${base(this.connId)}/er/layout`, { ...this.ctx, layout: { tables: this.#layout, view: this.#view } }).catch(() => {});
  }

  // ----- editing: relations are foreign keys, changed through the structure editor's statements -----

  async #relations() {
    const m = this.#model;
    const conn = app.connection(this.connId);
    const tables = m.tables.map((t) => t.name);
    const colsOf = (name) => m.tables.find((t) => t.name === name)?.columns.map((c) => c.name) ?? [];
    const opts = (list, pick) => list.map((n) => `<option ${n === pick ? 'selected' : ''}>${esc(n)}</option>`).join('');
    const done = await openDialog({
      title: 'Relations',
      width: 'wide',
      html: `
        ${m.relations.length ? `<table class="sql-form-table"><thead><tr><th>Name</th><th>From</th><th>To</th><th></th></tr></thead><tbody>${m.relations.map((r, i) => `<tr><td><code>${esc(r.name.split('.').pop())}</code></td><td>${esc(r.from)} (${esc(r.columns.join(', '))})</td><td>${esc(r.to)} (${esc(r.refColumns.join(', '))})</td><td><button type="button" class="btn tiny danger" data-drop="${i}" ${conn?.readOnly ? 'disabled' : ''}>Drop…</button></td></tr>`).join('')}</tbody></table>` : '<p class="muted">No relations yet.</p>'}
        <h4>New relation</h4>
        <div class="grid-2">
          <label class="field"><span>Table</span><select name="from">${opts(tables)}</select></label>
          <label class="field"><span>Column</span><select name="col"></select></label>
          <label class="field"><span>References table</span><select name="to">${opts(tables)}</select></label>
          <label class="field"><span>Column there</span><select name="ref"></select></label>
          <label class="field"><span>On delete</span><select name="onDelete"><option>NO ACTION</option><option>CASCADE</option><option>SET NULL</option><option>RESTRICT</option></select></label>
          <label class="field"><span>On update</span><select name="onUpdate"><option>NO ACTION</option><option>CASCADE</option><option>SET NULL</option><option>RESTRICT</option></select></label>
        </div>`,
      buttons: conn?.readOnly ? [] : [{ label: 'Add relation…', value: 'add', kind: 'primary' }],
      cancelLabel: 'Close',
      setup: (d) => {
        const sync = () => {
          const to = d.querySelector('[name=to]').value;
          d.querySelector('[name=col]').innerHTML = opts(colsOf(d.querySelector('[name=from]').value));
          const ref = m.tables.find((t) => t.name === to)?.columns.find((c) => c.pk)?.name;
          d.querySelector('[name=ref]').innerHTML = opts(colsOf(to), ref);
        };
        d.querySelector('[name=from]').addEventListener('change', sync);
        d.querySelector('[name=to]').addEventListener('change', sync);
        sync();
        d.addEventListener('click', async (e) => {
          const i = e.target.closest('[data-drop]')?.dataset.drop;
          if (i === undefined) return;
          const r = m.relations[Number(i)];
          try {
            if (await this.#changeFks(r.from, (fks) => fks.filter((f) => f.name !== r.name.split('.').pop()), 'Drop relation')) d.close();
          } catch (err) {
            d.querySelector('[data-error]').textContent = err.message;
          }
        });
      },
      submit: async (b, d) => {
        const f = (n) => d.querySelector(`[name=${n}]`);
        const from = f('from').value;
        const fk = { name: `${from}_${f('col').value}_fk`.slice(0, 60), columns: [f('col').value], refSchema: null, refTable: f('to').value, refColumns: [f('ref').value], onUpdate: f('onUpdate').value, onDelete: f('onDelete').value, orig: null };
        return (await this.#changeFks(from, (fks) => [...fks, fk], 'Add relation')) || false;
      },
    });
    if (done) this.refresh();
  }

  // Loads a table, changes its foreign keys, shows the statements and runs them. True when they ran.
  async #changeFks(table, change, title) {
    const ctx = { ...this.ctx, name: table };
    const info = await req('GET', `${base(this.connId)}/table?${qs(ctx)}`);
    const spec = {
      name: info.name,
      comment: info.comment ?? '',
      columns: info.columns.map((c) => ({ ...c, orig: c.name })),
      indexes: info.indexes.filter((x) => !x.primary).map((x) => ({ ...x, orig: x.name })),
      foreignKeys: change(info.foreignKeys.map((f) => ({ ...f, orig: f.name }))),
    };
    const body = { db: this.ctx.db, schema: this.ctx.schema, original: info.name, spec };
    const { statements } = await req('POST', `${base(this.connId)}/alter`, body);
    if (!(await confirmStatements({ title, statements, label: 'Apply' }))) return false;
    await req('POST', `${base(this.connId)}/alter`, { ...body, apply: true });
    toast(`${title}: done`, 'ok');
    app.structureChanged(this.connId);
    return true;
  }

  // ----- events -----

  #wire() {
    const canvas = this.canvas;
    this.el.querySelector('.sql-bar').addEventListener('click', (e) => {
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (!act || (!this.#model && act !== 'refresh')) return;
      if (act === 'refresh') this.refresh();
      else if (act === 'newtable') app.openTable({ connId: this.connId, ctx: { ...this.ctx }, create: true });
      else if (act === 'relation') this.#relations();
      else if (act === 'in') this.#zoom(1.25);
      else if (act === 'out') this.#zoom(0.8);
      else if (act === 'fit') {
        this.#fit();
        this.#applyView();
        this.#save();
      } else if (act === 'auto') {
        this.#layout = autoLayout(this.#model, this.#sizes);
        this.#draw();
        this.#fit();
        this.#applyView();
        this.#save();
      } else if (act === 'svg') this.#download();
    });
    this.el.querySelector('[data-find]').addEventListener('input', (e) => {
      const q = e.target.value.trim().toLowerCase();
      const hit = q && this.#model?.tables.find((t) => t.name.toLowerCase().includes(q));
      for (const g of canvas.querySelectorAll('.er-table')) g.classList.toggle('found', Boolean(q) && g.dataset.table.toLowerCase().includes(q));
      if (hit) {
        // bring the first match to the middle
        const p = this.#layout[hit.name];
        const s = this.#sizes[hit.name];
        this.#view = { ...this.#view, x: canvas.clientWidth / 2 - (p.x + s.w / 2) * this.#view.k, y: canvas.clientHeight / 2 - (p.y + s.h / 2) * this.#view.k };
        this.#applyView();
      }
    });
    canvas.addEventListener('wheel', (e) => {
      if (!this.#model) return;
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      this.#zoom(e.deltaY < 0 ? 1.12 : 1 / 1.12, e.clientX - rect.left, e.clientY - rect.top);
    }, { passive: false });
    // a table opens in the structure editor
    canvas.addEventListener('dblclick', (e) => {
      const g = e.target.closest('.er-table');
      if (g) app.openTable({ connId: this.connId, ctx: { ...this.ctx, name: g.dataset.table }, objectKind: 'table', view: 'structure' });
    });
    canvas.addEventListener('mousedown', (e) => {
      if (e.button !== 0 || !this.#model) return;
      const g = e.target.closest('.er-table');
      const startX = e.clientX;
      const startY = e.clientY;
      let moved = false;
      if (g) {
        const name = g.dataset.table;
        const start = { ...this.#layout[name] };
        g.classList.add('dragging');
        const onMove = (m) => {
          moved = true;
          this.#layout[name] = { x: Math.round(start.x + (m.clientX - startX) / this.#view.k), y: Math.round(start.y + (m.clientY - startY) / this.#view.k) };
          g.setAttribute('transform', `translate(${this.#layout[name].x},${this.#layout[name].y})`);
          this.#updateLines(name);
        };
        const onUp = () => {
          window.removeEventListener('mousemove', onMove);
          window.removeEventListener('mouseup', onUp);
          g.classList.remove('dragging');
          if (moved) this.#save();
        };
        window.addEventListener('mousemove', onMove);
        window.addEventListener('mouseup', onUp);
        e.preventDefault();
        return;
      }
      const start = { ...this.#view };
      canvas.classList.add('panning');
      const onMove = (m) => {
        moved = true;
        this.#view = { ...this.#view, x: start.x + m.clientX - startX, y: start.y + m.clientY - startY };
        this.#applyView();
      };
      const onUp = () => {
        window.removeEventListener('mousemove', onMove);
        window.removeEventListener('mouseup', onUp);
        canvas.classList.remove('panning');
        if (moved) this.#save();
      };
      window.addEventListener('mousemove', onMove);
      window.addEventListener('mouseup', onUp);
    });
    canvas.addEventListener('mouseover', (e) => this.#setHighlight(e.target.closest('.er-table')?.dataset.table ?? null));
    canvas.addEventListener('mouseleave', () => this.#setHighlight(null));
    canvas.addEventListener('dblclick', (e) => {
      const g = e.target.closest('.er-table');
      if (g) app.openTable({ connId: this.connId, ctx: { ...this.ctx, name: g.dataset.table }, objectKind: 'table' });
    });
    canvas.addEventListener('keydown', (e) => {
      if (e.key === '0') {
        this.#fit();
        this.#applyView();
      } else if (e.key === '+' || e.key === '=') this.#zoom(1.25);
      else if (e.key === '-') this.#zoom(0.8);
    });
  }

  // The diagram as a standalone SVG file (with its colours inlined, since the page's stylesheet won't be there).
  #download() {
    const b = this.#bounds();
    const css = '.er-box{fill:#1a1d29;stroke:#4b5270;stroke-width:2}.er-head{fill:#2f3448}.er-name{font:700 13px Consolas,monospace;fill:#e6e8f0}.er-col{font:12px Consolas,monospace;fill:#cbd5e1}.er-col.pk{fill:#fde68a}.er-col.fk{fill:#93c5fd}.er-type{font:11px Consolas,monospace;fill:#8b90a5}.er-line{fill:none;stroke:#7c86a8;stroke-width:1.5}.er-arrow{fill:#7c86a8}';
    const inner = this.canvas.querySelector('[data-root]').innerHTML;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${Math.ceil(b.x2 - b.x1 + 40)}" height="${Math.ceil(b.y2 - b.y1 + 40)}" viewBox="${b.x1 - 20} ${b.y1 - 20} ${b.x2 - b.x1 + 40} ${b.y2 - b.y1 + 40}"><style>${css}</style><defs><marker id="er-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" orient="auto-start-reverse"><path d="M0,1 L10,5 L0,9 z" class="er-arrow"/></marker></defs><rect x="${b.x1 - 20}" y="${b.y1 - 20}" width="100%" height="100%" fill="#12141c"/>${inner}</svg>`;
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([svg], { type: 'image/svg+xml' }));
    a.download = `${this.title.replace(/[^\w.-]+/g, '_')}.svg`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 5000);
    toast(`Saved ${a.download}`, 'ok');
  }
}
