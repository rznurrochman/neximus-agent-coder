// The result grid of the SQL menu. Only the cells in view exist in the page (rows and columns are both
// virtualised), so a result with a hundred thousand rows or hundreds of columns scrolls like a small one.
// It sorts, filters, resizes columns, selects and copies ranges, and - when the result has a key - stages edits:
// changed cells, new rows and deleted rows are kept here and highlighted until the caller saves or discards them.
import { closeMenu, contextMenu, copyText, esc, openDialog } from './sql-api.js';

const ROW = 24;
const HEAD = 44;
const GUTTER = 54;
const CHAR = 7.25; // width of a character of the grid's 12px monospace font
const MIN_COL = 48;

const isObj = (v) => v !== null && typeof v === 'object';

// what a cell shows (one line), and how
export function cellText(v) {
  if (v === null) return 'NULL';
  if (v === undefined) return '';
  if (isObj(v)) return v.$bin !== undefined ? `[${v.size} bytes] ${v.$bin.slice(0, 48)}${v.size * 2 > 48 ? '…' : ''}` : `${v.$text.slice(0, 300)}…`;
  if (typeof v === 'boolean') return v ? 'true' : 'false';
  const s = String(v);
  return s.length > 400 ? `${s.slice(0, 400)}…` : s;
}

// the whole value as text, for copying and for the value viewer
export function fullText(v) {
  if (v === null || v === undefined) return '';
  if (isObj(v)) return v.$bin !== undefined ? `0x${v.$bin}${v.size * 2 > v.$bin.length ? '…' : ''}` : v.$text;
  return String(v);
}

// The Read only / Edit switch of an editable result, for the footer of the grid's host (data-act="mode-read|mode-edit").
export function modeSwitch(grid) {
  const ro = grid.mode !== 'edit';
  return `<span class="sql-mode" role="group" aria-label="Mode"><button type="button" class="btn tiny ${ro ? 'active' : ''}" data-act="mode-read" aria-pressed="${ro}" title="Look without changing anything (double-click shows a value)">Read only</button><button type="button" class="btn tiny ${ro ? '' : 'active'}" data-act="mode-edit" aria-pressed="${!ro}" title="Edit cells in place, add and delete rows">Edit</button></span>`;
}

// Applies a click on the switch; throws when read-only is refused because of staged changes.
export function setGridMode(grid, act) {
  if (!grid.setMode(act === 'mode-edit' ? 'edit' : 'read')) {
    throw new Error(`Save or cancel the ${grid.changeCount} staged change${grid.changeCount === 1 ? '' : 's'} first.`);
  }
}

export class Grid {
  #host;
  #opts;
  #root;
  #scroll;
  #size;
  #head;
  #gutter;
  #body;
  #over; // holds the cell editor: a layer of its own, because re-rendering the cells would take its focus away
  #empty;
  #columns = [];
  #rows = []; // loaded rows followed by the rows added here
  #base = 0; // how many of #rows came from the database
  #view = []; // indexes into #rows, in the order shown
  #widths = [];
  #lefts = [];
  #total = 0;
  #sort = null; // { c, dir }
  #filter = '';
  #sel = null; // { r, c, r2, c2 } in view coordinates
  #edit = null; // { key: [column indexes], readonly: Set, info: [per column: { type, nullable, default, autoIncrement, generated }] }
  #mode = 'read'; // 'read' | 'edit': an editable result starts read-only, so a stray key or click changes nothing
  #edits = new Map(); // row index -> Map(column index -> new value)
  #deleted = new Set();
  #editor = null;
  #frame = 0;
  #observer;
  #dragging = false;
  #picker = null; // the Select mode: { bulk (web/js/bulk.js), id(rowIndex) } puts a check box in each loaded row's gutter

  // opts: onSort(column, dir) -> true when the caller sorts (on the server); onChanges(); onView(value, info);
  //       menu(cell) -> extra context menu items; onSave() -> saves the staged changes (the row form's Save)
  constructor(host, opts = {}) {
    this.#host = host;
    this.#opts = opts;
    host.innerHTML = `
      <div class="sqlgrid" tabindex="0">
        <div class="sg-scroll">
          <div class="sg-size">
            <div class="sg-head"></div>
            <div class="sg-gutter"></div>
            <div class="sg-body"></div>
            <div class="sg-over"></div>
          </div>
        </div>
        <div class="sg-empty" hidden></div>
      </div>`;
    this.#root = host.firstElementChild;
    this.#scroll = this.#root.querySelector('.sg-scroll');
    this.#size = this.#root.querySelector('.sg-size');
    this.#head = this.#root.querySelector('.sg-head');
    this.#gutter = this.#root.querySelector('.sg-gutter');
    this.#body = this.#root.querySelector('.sg-body');
    this.#over = this.#root.querySelector('.sg-over');
    this.#empty = this.#root.querySelector('.sg-empty');
    this.#scroll.addEventListener('scroll', () => this.#schedule(), { passive: true });
    this.#observer = new ResizeObserver(() => this.#schedule());
    this.#observer.observe(this.#scroll);
    this.#wire();
  }

  destroy() {
    this.#observer.disconnect();
    cancelAnimationFrame(this.#frame);
    this.#host.innerHTML = '';
  }

  focus() {
    this.#root.focus({ preventScroll: true });
  }

  // ----- data -----

  // editable: { key: [column names], readonly: [column names], meta: [{ name, type, nullable, default, autoIncrement, generated }] } or null
  setData(columns, rows, { editable = null, keepWidths = false } = {}) {
    this.#closeEditor(false);
    const sameShape = keepWidths && columns.length === this.#columns.length && columns.every((c, i) => c.name === this.#columns[i].name);
    this.#columns = columns;
    this.#rows = rows.slice();
    this.#base = rows.length;
    this.#edits.clear();
    this.#deleted.clear();
    this.#sel = null;
    const index = (name) => columns.findIndex((c) => c.name === name);
    this.#edit = editable && editable.key.every((k) => index(k) >= 0) ? { key: editable.key.map(index), readonly: new Set((editable.readonly ?? []).map(index)), info: columns.map((col) => editable.meta?.find((m) => m.name === col.name) ?? null) } : null;
    if (!sameShape) {
      this.#sort = null;
      this.#autoWidths();
      this.#scroll.scrollLeft = 0;
    }
    this.#scroll.scrollTop = 0;
    this.#layout();
    this.#rebuildView();
    this.#opts.onChanges?.();
  }

  append(rows) {
    // rows added in the grid stay at the end, after everything that was loaded
    this.#rows.splice(this.#base, 0, ...rows);
    const shift = rows.length;
    if (shift && this.#rows.length > this.#base + shift) {
      const moved = new Map();
      for (const [ri, m] of this.#edits) moved.set(ri >= this.#base ? ri + shift : ri, m);
      this.#edits = moved;
      this.#deleted = new Set([...this.#deleted].map((ri) => (ri >= this.#base ? ri + shift : ri)));
    }
    this.#base += shift;
    this.#rebuildView(true);
  }

  get columns() {
    return this.#columns;
  }

  get loaded() {
    return this.#base;
  }

  get shown() {
    return this.#view.length;
  }

  get sort() {
    return this.#sort && { column: this.#columns[this.#sort.c].name, dir: this.#sort.dir };
  }

  setSort(column, dir) {
    const c = this.#columns.findIndex((x) => x.name === column);
    this.#sort = c >= 0 && dir ? { c, dir } : null;
    this.#schedule();
  }

  setFilter(text) {
    this.#filter = String(text ?? '').trim().toLowerCase();
    this.#sel = null;
    this.#rebuildView();
  }

  get editable() {
    return Boolean(this.#edit);
  }

  // ----- the Select mode (bulk actions on whole rows) -----

  // picker: { bulk, id(ri) } or null. While it is set the gutter shows a check box per loaded row and the bulk
  // component handles Ctrl+A / Esc / Delete (the grid leaves those keys alone).
  setPicker(picker) {
    this.#picker = picker;
    this.#schedule();
  }

  get picking() {
    return Boolean(this.#picker);
  }

  // The loaded rows (indexes) in the order shown (the grid's filter applies), and all of them.
  pickRows() {
    return { shown: this.#view.filter((ri) => ri < this.#base), all: Array.from({ length: this.#base }, (_, i) => i) };
  }

  // The key columns of an editable result (null otherwise) and a loaded row's key values in their order.
  get keyNames() {
    return this.#edit ? this.#edit.key.map((c) => this.#columns[c].name) : null;
  }

  keyValues(ri) {
    return this.#edit ? this.#edit.key.map((c) => this.#rows[ri]?.[c]) : null;
  }

  // Draws the gutter again (the selection of the Select mode changed).
  redrawPick() {
    this.#schedule();
  }

  get mode() {
    return this.#mode;
  }

  // 'read' or 'edit'. Going back to read-only is refused (false) while there are staged changes: save or cancel them.
  setMode(mode) {
    const next = mode === 'edit' ? 'edit' : 'read';
    if (next === this.#mode) return true;
    if (next === 'read' && this.changeCount) return false;
    this.#closeEditor(false);
    this.#mode = next;
    this.#schedule();
    this.#opts.onChanges?.();
    return true;
  }

  // Cells can be changed: the result has a key and the grid is in edit mode.
  get #writable() {
    return Boolean(this.#edit) && this.#mode === 'edit';
  }

  // The value a cell has now: an edit wins over what was loaded.
  #value(ri, c) {
    const e = this.#edits.get(ri);
    return e?.has(c) ? e.get(c) : this.#rows[ri][c];
  }

  #rebuildView(keepScroll = false) {
    let view = this.#rows.map((_, i) => i);
    if (this.#filter) {
      const f = this.#filter;
      view = view.filter((ri) => ri >= this.#base || this.#rows[ri].some((v, c) => fullText(this.#value(ri, c)).toLowerCase().includes(f) || (v === null && 'null'.includes(f))));
    }
    if (this.#sort && !this.#opts.onSort) {
      const { c, dir } = this.#sort;
      const num = this.#columns[c]?.cat === 'num';
      const sign = dir === 'desc' ? -1 : 1;
      const key = (ri) => this.#rows[ri][c];
      view.sort((a, b) => {
        if (a >= this.#base || b >= this.#base) return (a >= this.#base) - (b >= this.#base) || a - b; // new rows stay last
        const x = key(a);
        const y = key(b);
        if (x === null || y === null) return (x === null) - (y === null) || a - b; // NULLs last
        if (num) {
          const d = Number(x) - Number(y);
          if (!Number.isNaN(d) && d !== 0) return sign * d;
          if (!Number.isNaN(d)) return a - b;
        }
        const s = fullText(x).localeCompare(fullText(y), undefined, { numeric: true });
        return s ? sign * s : a - b;
      });
    }
    this.#view = view;
    if (!keepScroll) this.#scroll.scrollTop = Math.min(this.#scroll.scrollTop, Math.max(0, view.length * ROW));
    this.#size.style.height = `${HEAD + view.length * ROW + 2}px`;
    this.#schedule();
  }

  #autoWidths() {
    const sample = this.#rows.slice(0, 60);
    this.#widths = this.#columns.map((col, c) => {
      let len = Math.max(col.name.length, (col.type ?? '').length * 0.85);
      for (const row of sample) len = Math.max(len, Math.min(60, cellText(row[c]).length));
      return Math.round(Math.max(MIN_COL, Math.min(440, len * CHAR + 22)));
    });
  }

  #layout() {
    let x = 0;
    this.#lefts = this.#widths.map((w) => {
      const left = x;
      x += w;
      return left;
    });
    this.#total = x;
    this.#size.style.width = `${GUTTER + x}px`;
  }

  // ----- rendering -----

  #schedule() {
    if (this.#frame) return;
    this.#frame = requestAnimationFrame(() => {
      this.#frame = 0;
      this.#render();
    });
  }

  #range() {
    const top = this.#scroll.scrollTop;
    const left = this.#scroll.scrollLeft;
    const r0 = Math.max(0, Math.floor(top / ROW) - 3);
    const r1 = Math.min(this.#view.length - 1, Math.ceil((top + this.#scroll.clientHeight - HEAD) / ROW) + 3);
    let c0 = 0;
    while (c0 < this.#columns.length - 1 && this.#lefts[c0] + this.#widths[c0] < left - 200) c0++;
    let c1 = c0;
    const right = left + this.#scroll.clientWidth - GUTTER + 200;
    while (c1 < this.#columns.length - 1 && this.#lefts[c1 + 1] < right) c1++;
    return { r0, r1, c0, c1 };
  }

  #selBox() {
    const s = this.#sel;
    return s ? { r0: Math.min(s.r, s.r2), r1: Math.max(s.r, s.r2), c0: Math.min(s.c, s.c2), c1: Math.max(s.c, s.c2) } : null;
  }

  #render() {
    const columns = this.#columns;
    this.#empty.hidden = columns.length > 0;
    if (!columns.length) {
      this.#head.innerHTML = '';
      this.#gutter.innerHTML = '';
      this.#body.innerHTML = '';
      return;
    }
    const { r0, r1, c0, c1 } = this.#range();
    const box = this.#selBox();
    let head = `<div class="sg-corner" title="Select all">${this.#writable ? '✎' : ''}</div>`;
    for (let c = c0; c <= c1; c++) {
      const col = columns[c];
      const sorted = this.#sort?.c === c ? (this.#sort.dir === 'desc' ? ' ▼' : ' ▲') : '';
      const key = this.#edit?.key.includes(c) ? ' key' : '';
      head += `<div class="sg-hcell${key}${box && c >= box.c0 && c <= box.c1 ? ' insel' : ''}" data-c="${c}" style="left:${GUTTER + this.#lefts[c]}px;width:${this.#widths[c]}px" title="${esc(col.name)}${col.type ? ` · ${esc(col.type)}` : ''}"><b>${esc(col.name)}${sorted}</b><i>${esc(col.type ?? '')}</i><span class="sg-resize" data-resize="${c}"></span></div>`;
    }
    this.#head.innerHTML = head;
    let gutter = '';
    let body = '';
    for (let r = r0; r <= r1; r++) {
      const ri = this.#view[r];
      const row = this.#rows[ri];
      const added = ri >= this.#base;
      const gone = this.#deleted.has(ri);
      const edits = this.#edits.get(ri);
      const top = r * ROW;
      const pid = this.#picker && !added ? this.#picker.id(ri) : null;
      gutter += pid
        ? `<div class="sg-num pick ${this.#picker.bulk.rowClass(pid)}" data-r="${r}" data-bulk-row="${esc(pid)}" style="top:${top}px" title="Row ${r + 1}">${this.#picker.bulk.checkHtml(pid)}</div>`
        : `<div class="sg-num${added ? ' added' : ''}${gone ? ' gone' : ''}${edits?.size && !added ? ' changed' : ''}${box && r >= box.r0 && r <= box.r1 ? ' insel' : ''}" data-r="${r}" style="top:${top}px">${added ? '+' : gone ? '−' : r + 1}</div>`;
      for (let c = c0; c <= c1; c++) {
        const edited = edits?.has(c);
        const v = edited ? edits.get(c) : row[c];
        let cls = 'sg-cell';
        if (v === null) cls += ' null';
        else if (v === undefined) cls += ' unset';
        else if (isObj(v)) cls += ' special';
        else if (typeof v === 'number' || columns[c].cat === 'num') cls += ' num';
        if (r % 2) cls += ' odd';
        if (edited && !added) cls += ' edited';
        if (added) cls += ' added';
        if (gone) cls += ' gone';
        if (box && r >= box.r0 && r <= box.r1 && c >= box.c0 && c <= box.c1) cls += r === this.#sel.r && c === this.#sel.c ? ' sel active' : ' sel';
        const text = v === undefined ? 'default' : cellText(v);
        body += `<div class="${cls}" data-r="${r}" data-c="${c}" style="left:${this.#lefts[c]}px;top:${top}px;width:${this.#widths[c]}px">${esc(text.includes('\n') ? text.replace(/\r?\n/g, '↵') : text)}</div>`;
      }
    }
    this.#gutter.innerHTML = gutter;
    this.#body.innerHTML = body;
  }

  // ----- selection -----

  #select(r, c, extend = false) {
    if (!this.#view.length || !this.#columns.length) return;
    const rr = Math.max(0, Math.min(this.#view.length - 1, r));
    const cc = Math.max(0, Math.min(this.#columns.length - 1, c));
    if (extend && this.#sel) this.#sel = { ...this.#sel, r2: rr, c2: cc };
    else this.#sel = { r: rr, c: cc, r2: rr, c2: cc };
    this.#reveal(rr, cc);
    this.#schedule();
    this.#opts.onSelect?.();
  }

  #reveal(r, c) {
    const s = this.#scroll;
    const top = r * ROW;
    if (top < s.scrollTop) s.scrollTop = top;
    else if (top + ROW > s.scrollTop + s.clientHeight - HEAD) s.scrollTop = top + ROW - (s.clientHeight - HEAD) + 2;
    const left = this.#lefts[c];
    if (left < s.scrollLeft) s.scrollLeft = left;
    else if (left + this.#widths[c] > s.scrollLeft + s.clientWidth - GUTTER) s.scrollLeft = left + this.#widths[c] - (s.clientWidth - GUTTER) + 2;
  }

  // the selected rows, as indexes into #rows
  #selectedRows() {
    const box = this.#selBox();
    if (!box) return [];
    const out = [];
    for (let r = box.r0; r <= box.r1; r++) out.push(this.#view[r]);
    return out;
  }

  get selection() {
    const box = this.#selBox();
    return box && { rows: box.r1 - box.r0 + 1, cols: box.c1 - box.c0 + 1 };
  }

  // The cell the selection started at (the value panel shows it): { column, value } or null.
  get current() {
    const s = this.#sel;
    const ri = s ? this.#view[s.r] : undefined;
    if (ri === undefined || !this.#columns[s.c]) return null;
    return { column: this.#columns[s.c], value: this.#value(ri, s.c) };
  }

  // The selection as tab-separated text (what a spreadsheet pastes as cells).
  selectedText({ headers = false, format = 'tsv' } = {}) {
    const box = this.#selBox();
    if (!box) return '';
    const cols = [];
    for (let c = box.c0; c <= box.c1; c++) cols.push(c);
    const rows = [];
    for (let r = box.r0; r <= box.r1; r++) rows.push(cols.map((c) => this.#value(this.#view[r], c)));
    if (format === 'json') {
      return JSON.stringify(rows.map((row) => Object.fromEntries(cols.map((c, i) => [this.#columns[c].name, isObj(row[i]) ? fullText(row[i]) : (row[i] ?? null)]))), null, 2);
    }
    const clean = (v) => (v === null ? 'NULL' : fullText(v).replace(/[\t\r\n]+/g, ' '));
    const lines = rows.map((row) => row.map(clean).join('\t'));
    if (headers) lines.unshift(cols.map((c) => this.#columns[c].name).join('\t'));
    return lines.join('\n');
  }

  // ----- editing -----

  get changeCount() {
    let n = this.#deleted.size + (this.#rows.length - this.#base);
    for (const [ri, m] of this.#edits) if (ri < this.#base && !this.#deleted.has(ri) && m.size) n++;
    return n;
  }

  // What to save: [{ type: 'update', key, set } | { type: 'insert', values } | { type: 'delete', key }]
  changes() {
    if (!this.#edit) return [];
    const name = (c) => this.#columns[c].name;
    const keyOf = (ri) => Object.fromEntries(this.#edit.key.map((c) => [name(c), this.#rows[ri][c]]));
    const out = [];
    for (const ri of this.#deleted) if (ri < this.#base) out.push({ type: 'delete', key: keyOf(ri) });
    for (const [ri, m] of this.#edits) {
      if (ri >= this.#base || this.#deleted.has(ri) || !m.size) continue;
      out.push({ type: 'update', key: keyOf(ri), set: Object.fromEntries([...m].map(([c, v]) => [name(c), v])) });
    }
    for (let ri = this.#base; ri < this.#rows.length; ri++) {
      if (this.#deleted.has(ri)) continue;
      const m = this.#edits.get(ri) ?? new Map();
      out.push({ type: 'insert', values: Object.fromEntries([...m].map(([c, v]) => [name(c), v])) });
    }
    return out;
  }

  discard() {
    this.#closeEditor(false);
    this.#rows.length = this.#base;
    this.#edits.clear();
    this.#deleted.clear();
    this.#sel = null;
    this.#rebuildView(true);
    this.#opts.onChanges?.();
  }

  #set(ri, c, value) {
    if (!this.#writable || this.#edit.readonly.has(c) || this.#deleted.has(ri)) return false;
    const original = this.#rows[ri][c];
    if (isObj(original) && ri < this.#base) return false; // binary and cut-off values are not edited here
    let m = this.#edits.get(ri);
    const same = ri < this.#base && (value === original || (value !== null && original !== null && original !== undefined && String(value) === String(original)));
    if (same) {
      m?.delete(c);
      if (m && !m.size) this.#edits.delete(ri);
    } else {
      if (!m) this.#edits.set(ri, (m = new Map()));
      m.set(c, value);
    }
    return true;
  }

  setSelected(value) {
    const box = this.#selBox();
    if (!box || !this.#writable) return;
    for (let r = box.r0; r <= box.r1; r++) for (let c = box.c0; c <= box.c1; c++) this.#set(this.#view[r], c, value);
    this.#schedule();
    this.#opts.onChanges?.();
  }

  // Adds a row at the end; copy: with the values of the active row (without its key).
  addRow(copy = false) {
    if (!this.#writable) return;
    const row = new Array(this.#columns.length).fill(undefined);
    this.#rows.push(row);
    const ri = this.#rows.length - 1;
    if (copy && this.#sel) {
      const from = this.#view[this.#sel.r];
      const m = new Map();
      this.#columns.forEach((_, c) => {
        const v = this.#value(from, c);
        if (v !== undefined && !isObj(v) && !this.#edit.key.includes(c) && !this.#edit.readonly.has(c)) m.set(c, v);
      });
      if (m.size) this.#edits.set(ri, m);
    }
    this.#rebuildView(true);
    this.#select(this.#view.indexOf(ri), this.#sel?.c ?? 0);
    this.#opts.onChanges?.();
  }

  deleteSelected() {
    if (!this.#writable) return;
    for (const ri of this.#selectedRows()) {
      if (ri >= this.#base) {
        // a row that was never saved just disappears
        this.#deleted.add(ri);
      } else if (this.#deleted.has(ri)) this.#deleted.delete(ri);
      else this.#deleted.add(ri);
    }
    this.#schedule();
    this.#opts.onChanges?.();
  }

  #startEdit(r, c, initial = null) {
    const ri = this.#view[r];
    if (!this.#writable || this.#edit.readonly.has(c) || this.#deleted.has(ri)) return false;
    const current = this.#value(ri, c);
    if (isObj(current)) return false;
    this.#closeEditor(true);
    const input = document.createElement('input');
    input.className = 'sg-edit';
    input.spellcheck = false;
    input.value = initial ?? (current === null || current === undefined ? '' : String(current));
    input.style.cssText = `left:${this.#lefts[c]}px;top:${r * ROW}px;width:${Math.max(this.#widths[c], 120)}px`;
    this.#editor = { input, ri, r, c, was: current };
    this.#over.append(input);
    input.focus();
    if (initial === null) input.select();
    input.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') {
        e.preventDefault();
        this.#closeEditor(true);
        this.#select(r + 1, c);
        this.focus();
      } else if (e.key === 'Tab') {
        e.preventDefault();
        this.#closeEditor(true);
        this.#select(r, c + (e.shiftKey ? -1 : 1));
        this.focus();
      } else if (e.key === 'Escape') {
        e.preventDefault();
        this.#closeEditor(false);
        this.focus();
      }
    });
    // leaving the cell saves what was typed; switching to another window does not end the edit
    input.addEventListener('blur', () => {
      if (document.hasFocus()) this.#closeEditor(true);
    });
    return true;
  }

  #closeEditor(commit) {
    const ed = this.#editor;
    if (!ed) return;
    this.#editor = null;
    const text = ed.input.value;
    ed.input.remove();
    if (!commit) return;
    // leaving an empty NULL / unset cell untouched keeps it NULL / unset
    if (text === '' && (ed.was === null || ed.was === undefined)) return;
    if (this.#set(ed.ri, ed.c, text)) {
      this.#schedule();
      this.#opts.onChanges?.();
    }
  }

  // ----- the row form -----

  // One row as a form: a field per column with its name and type. r: the row in view, or null for a new row.
  // Changes are staged like cell edits (the grid switches to edit mode); Save also saves them at once.
  // Without a key the form only shows the row.
  rowForm(r) {
    const adding = r === null || r === undefined;
    const ri = adding ? null : this.#view[r];
    if (!adding && ri === undefined) return Promise.resolve(null);
    const canEdit = Boolean(this.#edit) && (adding || !this.#deleted.has(ri));
    const fields = this.#columns.map((col, c) => {
      const info = this.#edit?.info?.[c] ?? null;
      const value = adding ? undefined : this.#value(ri, c);
      const special = isObj(value);
      const auto = Boolean(info?.autoIncrement || info?.generated || this.#edit?.readonly.has(c));
      const locked = !canEdit || this.#edit.readonly.has(c) || special || (adding && Boolean(info?.generated));
      const key = Boolean(this.#edit?.key.includes(c));
      const text = value === null || value === undefined ? '' : fullText(value);
      const type = info?.type || col.type || '';
      const long = text.includes('\n') || text.length > 80 || /json|xml/i.test(type) || (/text|clob/i.test(type) && text.length > 40);
      const flags = [
        key && '<span class="sgf-flag key" title="Part of the key that identifies the row">key</span>',
        info?.autoIncrement && '<span class="sgf-flag" title="Filled in by the database">auto</span>',
        info?.generated && '<span class="sgf-flag" title="Computed by the database: it cannot be set">generated</span>',
        info && info.nullable === false && '<span class="sgf-flag" title="NOT NULL">required</span>',
        info?.default !== undefined && info?.default !== null && info?.default !== '' && `<span class="sgf-flag" title="Default">default ${esc(String(info.default))}</span>`,
        special && `<span class="sgf-flag" title="Binary or cut-off values are not edited here">${value.$bin !== undefined ? 'binary' : 'cut off'}</span>`,
      ].filter(Boolean).join('');
      const attrs = `data-c="${c}" spellcheck="false" ${locked ? 'readonly' : ''} ${value === null ? 'disabled' : ''} placeholder="${adding ? (auto ? '(set by the database)' : info?.default ? '(default)' : '') : value === undefined ? '(not set)' : ''}"`;
      const input = long ? `<textarea class="code" rows="${Math.min(8, Math.max(3, text.split('\n').length))}" ${attrs}>${esc(text)}</textarea>` : `<input ${attrs} value="${esc(text)}" ${col.cat === 'num' ? 'inputmode="decimal"' : ''} />`;
      const nullBox = locked || key || info?.nullable === false ? '' : `<label class="check small sgf-null" title="Set the value to NULL"><input type="checkbox" data-null="${c}" ${value === null ? 'checked' : ''} /> NULL</label>`;
      return `
        <div class="sgf-row${key ? ' is-key' : ''}">
          <div class="sgf-label">
            <b title="${esc(col.name)}">${esc(col.name)}</b>
            <code class="sgf-type" title="Data type">${esc(type || 'unknown type')}</code>
            <span class="sgf-flags">${flags}</span>
          </div>
          <div class="sgf-input">${input}${nullBox}</div>
        </div>`;
    });
    const title = adding ? 'Add row' : `${canEdit ? 'Edit' : 'View'} row ${ri >= this.#base ? '(new)' : r + 1}`;
    const note = !this.#edit
      ? '<p class="muted">This result cannot be edited (no key, a view, or a read-only connection); the form only shows the row.</p>'
      : this.#mode === 'read'
        ? '<p class="muted">The result is in read-only mode: applying switches it to edit mode with these changes staged.</p>'
        : '';
    const buttons = canEdit
      ? [...(this.#opts.onSave ? [{ label: 'Save', value: 'save', kind: 'primary' }] : []), { label: 'Apply (stage)', value: 'apply', kind: this.#opts.onSave ? '' : 'primary' }]
      : [];
    const dirty = new Set();
    return openDialog({
      title,
      width: 'wide',
      html: `${note}<div class="sgf-search"><input type="search" data-find placeholder="Find a column..." spellcheck="false" /><span class="muted">${this.#columns.length} columns</span></div><div class="sgf">${fields.join('')}</div>`,
      buttons,
      cancelLabel: canEdit ? 'Cancel' : 'Close',
      setup: (dialog) => {
        dialog.classList.add('sql-row-form');
        dialog.addEventListener('input', (e) => {
          const c = e.target.dataset.c;
          if (c !== undefined) dirty.add(Number(c));
          if (e.target.matches('[data-find]')) {
            const q = e.target.value.trim().toLowerCase();
            for (const row of dialog.querySelectorAll('.sgf-row')) row.hidden = Boolean(q) && !row.querySelector('.sgf-label').textContent.toLowerCase().includes(q);
          }
        });
        dialog.addEventListener('change', (e) => {
          const c = e.target.dataset.null;
          if (c === undefined) return;
          dirty.add(Number(c));
          const field = dialog.querySelector(`[data-c="${c}"]`);
          field.disabled = e.target.checked;
          if (!e.target.checked) field.focus();
        });
        (dialog.querySelector('.sgf [data-c]:not([readonly]):not([disabled])') ?? dialog.querySelector('[data-find]'))?.focus();
      },
      submit: async (button, dialog) => {
        if (!canEdit) return true;
        if (!dirty.size && !adding) return true;
        const wasRead = this.#mode === 'read';
        if (wasRead) this.setMode('edit');
        let row = ri;
        if (adding) {
          this.#rows.push(new Array(this.#columns.length).fill(undefined));
          row = this.#rows.length - 1;
        }
        for (const c of dirty) {
          const isNull = dialog.querySelector(`[data-null="${c}"]`)?.checked;
          const field = dialog.querySelector(`[data-c="${c}"]`);
          if (!field || field.readOnly) continue;
          this.#set(row, c, isNull ? null : field.value);
        }
        if (adding) {
          this.#rebuildView(true);
          this.#select(this.#view.indexOf(row), 0);
        } else this.#schedule();
        this.#opts.onChanges?.();
        if (button === 'save') {
          await this.#opts.onSave();
          // saved straight from read-only: back to read-only
          if (wasRead && !this.changeCount) this.setMode('read');
        }
        return true;
      },
    });
  }

  // ----- events -----

  #cellAt(target) {
    const cell = target.closest?.('.sg-cell');
    return cell ? { r: Number(cell.dataset.r), c: Number(cell.dataset.c) } : null;
  }

  // The cell under the pointer, from its position: a click selects the cell, which re-renders the cells, so by the
  // second click of a double-click the element that was clicked first no longer exists.
  #cellFromPoint(e) {
    const rect = this.#body.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const head = this.#head.getBoundingClientRect();
    if (x < 0 || y < 0 || e.clientY < head.bottom) return null;
    const r = Math.floor(y / ROW);
    const c = this.#lefts.findIndex((left, i) => x >= left && x < left + this.#widths[i]);
    return r < this.#view.length && c >= 0 ? { r, c } : null;
  }

  #open(r, c) {
    const ri = this.#view[r];
    const col = this.#columns[c];
    const can = this.#writable && !this.#edit.readonly.has(c) && !this.#deleted.has(ri) && !isObj(this.#rows[ri][c]);
    this.#opts.onView?.(this.#value(ri, c), { column: col, save: can ? (value) => this.#set(ri, c, value) && (this.#schedule(), this.#opts.onChanges?.()) : null });
  }

  #wire() {
    const root = this.#root;
    root.addEventListener('mousedown', (e) => {
      if (e.target.closest('.sg-edit')) return;
      const resize = e.target.closest('[data-resize]');
      if (resize) return this.#startResize(e, Number(resize.dataset.resize));
      if (e.button !== 0) return;
      const cell = this.#cellAt(e.target);
      const num = e.target.closest('.sg-num');
      if (cell) {
        this.#closeEditor(true);
        this.#select(cell.r, cell.c, e.shiftKey);
        this.#dragging = true;
      } else if (num && this.#picker && num.dataset.bulkRow) {
        // the bulk component toggles the row (its check box or the gutter cell)
      } else if (num) {
        const r = Number(num.dataset.r);
        if (e.shiftKey && this.#sel) this.#sel = { ...this.#sel, c: 0, r2: r, c2: this.#columns.length - 1 };
        else this.#sel = { r, c: 0, r2: r, c2: this.#columns.length - 1 };
        this.#schedule();
        this.#opts.onSelect?.();
      } else if (e.target.closest('.sg-corner')) this.#selectAll();
    });
    root.addEventListener('mousemove', (e) => {
      if (!this.#dragging || !(e.buttons & 1)) return;
      const cell = this.#cellAt(e.target);
      if (cell && this.#sel && (cell.r !== this.#sel.r2 || cell.c !== this.#sel.c2)) {
        this.#sel = { ...this.#sel, r2: cell.r, c2: cell.c };
        this.#schedule();
        this.#opts.onSelect?.();
      }
    });
    window.addEventListener('mouseup', () => (this.#dragging = false));
    this.#head.addEventListener('click', (e) => {
      const cell = e.target.closest('.sg-hcell');
      if (!cell || e.target.closest('[data-resize]')) return;
      const c = Number(cell.dataset.c);
      const dir = this.#sort?.c !== c ? 'asc' : this.#sort.dir === 'asc' ? 'desc' : null;
      this.#sort = dir ? { c, dir } : null;
      if (this.#opts.onSort) this.#opts.onSort(dir ? this.#columns[c].name : null, dir);
      else this.#rebuildView(true);
    });
    root.addEventListener('dblclick', (e) => {
      if (e.target.closest('.sg-edit, .sg-head, .sg-num')) return;
      const cell = this.#cellFromPoint(e);
      if (!cell) return;
      if (!this.#startEdit(cell.r, cell.c)) this.#open(cell.r, cell.c);
    });
    root.addEventListener('contextmenu', (e) => {
      const cell = this.#cellAt(e.target);
      if (!cell) return;
      e.preventDefault();
      const box = this.#selBox();
      if (!box || cell.r < box.r0 || cell.r > box.r1 || cell.c < box.c0 || cell.c > box.c1) this.#select(cell.r, cell.c);
      const edit = this.#writable;
      const many = this.selection.rows * this.selection.cols > 1;
      const added = this.#view[cell.r] >= this.#base;
      contextMenu(e.clientX, e.clientY, [
        { label: many ? 'Copy cells' : 'Copy', hint: 'Ctrl+C', run: () => copyText(this.selectedText()) },
        { label: 'Copy with column names', hint: 'Ctrl+Shift+C', run: () => copyText(this.selectedText({ headers: true })) },
        { label: 'Copy as JSON', run: () => copyText(this.selectedText({ format: 'json' })) },
        { label: 'View value…', hint: 'F4', run: () => this.#open(cell.r, cell.c) },
        ...(this.#opts.menu?.({ column: this.#columns[cell.c], value: this.#value(this.#view[cell.r], cell.c) }) ?? []),
        '-',
        this.#edit && !this.#deleted.has(this.#view[cell.r])
          ? { label: added ? 'Edit new row…' : 'Edit row…', hint: 'Ctrl+E', run: () => this.rowForm(cell.r) }
          : { label: 'View row…', hint: 'Ctrl+E', run: () => this.rowForm(cell.r) },
        ...(this.#edit ? [{ label: 'Add row with form…', run: () => this.rowForm(null) }] : []),
        ...(edit
          ? ['-', { label: 'Edit cell', hint: 'F2', run: () => this.#startEdit(cell.r, cell.c) }, { label: 'Set NULL', hint: 'Del', run: () => this.setSelected(null) }, '-', { label: 'Add row', run: () => this.addRow() }, { label: 'Duplicate row', run: () => this.addRow(true) }, { label: 'Delete row', danger: true, run: () => this.deleteSelected() }]
          : []),
      ]);
    });
    root.addEventListener('keydown', (e) => this.#onKey(e));
    root.addEventListener('copy', (e) => {
      if (e.target.closest('.sg-edit') || !this.#sel) return;
      e.preventDefault();
      e.clipboardData.setData('text/plain', this.selectedText());
    });
  }

  #selectAll() {
    if (!this.#view.length) return;
    this.#sel = { r: 0, c: 0, r2: this.#view.length - 1, c2: this.#columns.length - 1 };
    this.#schedule();
    this.#opts.onSelect?.();
  }

  #onKey(e) {
    if (e.target.closest('.sg-edit')) return;
    const s = this.#sel;
    const ctrl = e.ctrlKey || e.metaKey;
    // the Select mode's keys belong to the bulk component (ticks, not cells; Delete deletes the ticked rows)
    if (this.#picker && (e.key === 'Delete' || e.key === 'Escape' || (ctrl && e.key.toLowerCase() === 'a'))) return;
    if (ctrl && e.key.toLowerCase() === 'a') {
      e.preventDefault();
      return this.#selectAll();
    }
    if (!s) return;
    const page = Math.max(1, Math.floor((this.#scroll.clientHeight - HEAD) / ROW) - 1);
    const cur = e.shiftKey ? { r: s.r2, c: s.c2 } : { r: s.r, c: s.c };
    const move = (r, c) => {
      e.preventDefault();
      closeMenu();
      this.#select(r, c, e.shiftKey);
    };
    switch (e.key) {
      case 'ArrowUp':
        return move(ctrl ? 0 : cur.r - 1, cur.c);
      case 'ArrowDown':
        return move(ctrl ? this.#view.length - 1 : cur.r + 1, cur.c);
      case 'ArrowLeft':
        return move(cur.r, ctrl ? 0 : cur.c - 1);
      case 'ArrowRight':
        return move(cur.r, ctrl ? this.#columns.length - 1 : cur.c + 1);
      case 'PageUp':
        return move(cur.r - page, cur.c);
      case 'PageDown':
        return move(cur.r + page, cur.c);
      case 'Home':
        return move(ctrl ? 0 : cur.r, 0);
      case 'End':
        return move(ctrl ? this.#view.length - 1 : cur.r, this.#columns.length - 1);
      case 'Tab':
        return move(cur.r, cur.c + (e.shiftKey ? -1 : 1));
      case 'Enter':
      case 'F2':
        e.preventDefault();
        if (!this.#startEdit(s.r, s.c) && e.key === 'Enter') this.#open(s.r, s.c);
        return undefined;
      case 'F4':
        e.preventDefault();
        return this.#open(s.r, s.c);
      case 'Delete':
        if (this.#writable) {
          e.preventDefault();
          if (ctrl) this.deleteSelected();
          else this.setSelected(null);
        }
        return undefined;
      default:
    }
    if (ctrl && e.shiftKey && e.key.toLowerCase() === 'c') {
      e.preventDefault();
      copyText(this.selectedText({ headers: true }));
    } else if (ctrl && e.key.toLowerCase() === 'e') {
      e.preventDefault();
      this.rowForm(s.r);
    } else if (this.#writable && !ctrl && !e.altKey && e.key.length === 1) {
      // typing over a cell starts editing it with that character
      if (this.#startEdit(s.r, s.c, e.key)) e.preventDefault();
    }
    return undefined;
  }

  #startResize(e, c) {
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startW = this.#widths[c];
    const onMove = (m) => {
      this.#widths[c] = Math.max(MIN_COL, startW + m.clientX - startX);
      this.#layout();
      this.#schedule();
    };
    const onUp = () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
  }
}
