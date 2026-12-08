// The SQL editor tab: CodeMirror on top, results below. A tab has its own database connection in the Neximus
// server, so its transaction (manual commit) and its running statement belong to it alone.
import { toast } from './ui.js';
import { app, base, confirmStatements, copyText, el, esc, execStream, family, formatCount, formatMs, openDialog, req } from './sql-api.js';
import { aiDialog, chartDialog, queryBuilderDialog, saveQueryDialog, valuePanelHtml } from './sql-extra.js';
import { Grid, modeSwitch, setGridMode } from './sql-grid.js';
import { exportDialog, planHtml, viewValue } from './sql-tools.js';
import { classify, splitSql, statementAt } from '/vendor/nx-sql/split.js';
import { createEditor as createCodeEditor } from './editor/code-editor.js';

const LANGS = { mysql: 'mysql', postgres: 'pgsql', sqlite: 'sqlite', mssql: 'mssql' };
const LIMITS = [100, 200, 500, 1000, 5000, 20000];
const MAX_RESULT_TABS = 20;

// ---------- the editor: the shared one (editor/code-editor.js) with SQL of the connection's dialect ----------

// A read-only or editable SQL editor in `host`. keys: { 'Mod-Enter': (editor) => ... } (CodeMirror 6 key names).
export function createEditor(host, { value = '', kind = 'mysql', readOnly = false, keys = {}, ...rest } = {}) {
  return createCodeEditor(host, { value, language: LANGS[kind] ?? 'sql', readOnly, keys, statusBar: readOnly ? false : 'mini', preview: false, format: { eol: 'LF', bom: false, indent: { tabs: false, width: 2 } }, ...rest });
}

// ---------- the tab ----------

let counter = 0;

export class EditorTab {
  kind = 'sql';
  #cm = null;
  #results = []; // [{ label, kind: 'grid' | 'plan', ... }]
  #active = 'output';
  #log = []; // lines of the Output tab
  #running = false;
  #tx = false;
  #marks = [];
  #grid = null;
  #completion = null; // { key, tables, columns }
  #saved = '';
  #text;

  constructor({ id, connId, db = null, text = '', title = null, script = null, auto = true, limit = 200 } = {}) {
    this.id = id ?? `sql-${Date.now().toString(36)}-${++counter}`;
    this.connId = connId ?? null;
    this.db = db;
    this.script = script; // the saved script this tab edits, if any
    this.title = title ?? script ?? `Script ${++EditorTab.count}`;
    this.auto = auto;
    this.limit = LIMITS.includes(limit) ? limit : 200;
    this.#text = text;
    this.#saved = script ? text : '';
    this.el = el(`
      <div class="sql-pane sqle">
        <div class="sql-bar sqle-bar">
          <span class="type-dot" data-dot></span>
          <select data-conn title="Connection"></select>
          <select data-db title="Database"></select>
          <button class="btn small primary" data-run title="Run the statement at the cursor, or the selected text (Ctrl+Enter)">▶ Run</button>
          <button class="btn small" data-script title="Run the whole script, statement by statement (Alt+X)">▶▶ Script</button>
          <button class="btn small" data-explain title="Show the plan of the statement at the cursor (Ctrl+Shift+E). Shift+click: run it and measure (ANALYZE)">Explain</button>
          <button class="btn small danger" data-cancel hidden>■ Cancel</button>
          <span class="sql-sep"></span>
          <label class="check small" title="Off: statements run in a transaction until you commit or roll back"><input type="checkbox" data-auto /> Auto-commit</label>
          <button class="btn small sql-commit" data-commit hidden>Commit</button>
          <button class="btn small" data-rollback hidden>Rollback</button>
          <span class="sql-sep"></span>
          <label class="sql-limit" title="Rows fetched at first; Fetch more loads the next ones">Rows <select data-limit>${LIMITS.map((n) => `<option value="${n}">${n}</option>`).join('')}</select></label>
          <span class="sql-sep"></span>
          <button class="btn small" data-builder title="Build a SELECT by picking a table, columns and conditions">Builder</button>
          <button class="btn small" data-ai title="Ask an AI agent of the server to write, explain or speed up a query">AI</button>
          <span class="spacer"></span>
          <span class="status-text" data-status></span>
          <button class="btn small" data-bookmark title="Save the query at the cursor (or the selection) as a saved query">★</button>
          <button class="btn small" data-save title="Save as a script (Ctrl+S)">Save</button>
        </div>
        <div class="sqle-editor" data-editor></div>
        <div class="sqle-split" data-split title="Drag to resize"></div>
        <div class="sqle-results">
          <div class="sqle-rtabs" data-rtabs></div>
          <div class="sqle-rbody" data-rbody></div>
        </div>
      </div>`);
    this.#wire();
    this.#init();
  }

  static count = 0;

  $(name) {
    return this.el.querySelector(`[data-${name}]`);
  }

  get conn() {
    return app.connection(this.connId);
  }

  get meta() {
    return app.meta(this.connId);
  }

  // the SQL of the connection's engine family (statement splitting, highlighting)
  get dialect() {
    return family(this.conn?.kind ?? 'mysql');
  }

  get text() {
    return this.#cm ? this.#cm.getValue() : this.#text;
  }

  get dirty() {
    return Boolean(this.script) && this.text !== this.#saved;
  }

  state() {
    return { kind: 'sql', id: this.id, connId: this.connId, db: this.db, text: this.text.length > 400000 ? '' : this.text, title: this.title, script: this.script, auto: this.auto, limit: this.limit };
  }

  async #init() {
    try {
      this.#cm = await createEditor(this.$('editor'), {
        value: this.#text,
        kind: this.dialect,
        keys: {
          'Mod-Enter': () => this.run('current'),
          'Alt-x': () => this.run('script'),
          'Mod-Shift-e': () => this.explain(false),
          'Mod-s': () => this.save(),
        },
        // column names of every table of the database, for a bare word (the SQL language itself suggests
        // keywords, tables, and the columns of "table.")
        completion: (ctx) => this.#columnCompletion(ctx),
      });
    } catch (err) {
      this.$('editor').innerHTML = `<p class="form-error">${esc(err.message)}</p>`;
      return;
    }
    this.#cm.on('change', () => {
      this.#clearMarks();
      app.tabChanged(this);
    });
    this.#syncMode();
    this.#renderResults();
    if (this.visible) {
      this.#cm.refresh();
      this.#cm.focus();
    }
  }

  show() {
    this.visible = true;
    this.renderBar();
    requestAnimationFrame(() => {
      this.#cm?.refresh();
      this.#cm?.focus();
    });
  }

  hide() {
    this.visible = false;
  }

  // closing a tab ends its connection in the server: an open transaction is rolled back with it
  async close() {
    if (this.#tx && !(await openDialog({ title: 'Open transaction', html: `<p><b>${esc(this.title)}</b> has changes that are not committed. Closing the tab rolls them back.</p>`, buttons: [{ label: 'Roll back and close', value: 'yes', kind: 'danger' }] }))) return false;
    if (this.dirty && !(await openDialog({ title: 'Unsaved script', html: `<p><b>${esc(this.title)}</b> has changes that are not saved.</p>`, buttons: [{ label: 'Close without saving', value: 'yes', kind: 'danger' }] }))) return false;
    if (this.connId && (this.#tx || this.#running || this.#everRan)) fetch(`${base(this.connId)}/tab/close`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ tab: this.id }) }).catch(() => {});
    this.#grid?.destroy();
    return true;
  }

  #everRan = false;

  onState() {
    const conn = this.conn;
    // the server dropped the connection: its transaction is gone
    if (!conn || conn.status.state !== 'connected') this.#tx = false;
    this.renderBar();
  }

  focusText(text) {
    if (!this.#cm) {
      this.#text = text;
      return;
    }
    this.#cm.replaceRange(0, this.#cm.length, text);
    this.#cm.setCursor(0);
    this.#cm.focus();
  }

  insert(text) {
    if (!this.#cm) {
      this.#text += text;
      return;
    }
    this.#cm.insertAtEnd(`${this.#cm.getValue().trim() ? '\n\n' : ''}${text}`);
    this.#cm.setCursor(this.#cm.lineStart(this.#cm.lineCount - 1));
    this.#cm.focus();
  }

  // ----- toolbar -----

  renderBar() {
    const conns = app.state.connections;
    const conn = this.conn;
    const connected = conn?.status.state === 'connected';
    this.$('dot').style.setProperty('--c', conn?.color ?? '#94a3b8');
    this.$('conn').innerHTML =
      (conn ? '' : '<option value="">Choose a connection</option>') +
      conns.map((c) => `<option value="${c.id}" ${c.id === this.connId ? 'selected' : ''}>${esc(c.name)}${c.status.state === 'connected' ? '  ●' : ''}</option>`).join('');
    const meta = connected ? this.meta : null;
    const dbs = connected && meta?.hasDatabases ? app.databases(this.connId) : null;
    const db = this.db ?? meta?.defaultDb ?? '';
    this.$('db').hidden = !meta?.hasDatabases;
    if (meta?.hasDatabases) {
      const names = dbs ? dbs.map((d) => d.name) : [];
      if (db && !names.includes(db)) names.unshift(db);
      this.$('db').innerHTML = names.map((n) => `<option ${n === db ? 'selected' : ''}>${esc(n)}</option>`).join('') || '<option value="">(default)</option>';
      if (!dbs) app.loadDatabases(this.connId).then(() => this.visible && this.renderBar()).catch(() => {});
    }
    this.$('auto').checked = this.auto;
    this.$('limit').value = String(this.limit);
    this.$('run').disabled = this.#running || !conn;
    this.$('script').disabled = this.#running || !conn;
    this.$('explain').disabled = this.#running || !conn;
    this.$('cancel').hidden = !this.#running;
    this.$('commit').hidden = !this.#tx;
    this.$('rollback').hidden = !this.#tx;
    this.$('auto').disabled = this.#running;
    const status = this.$('status');
    const label = !conn ? 'no connection' : this.#running ? 'running...' : this.#tx ? 'transaction open' : connected ? `${conn.env === 'prod' ? 'PRODUCTION · ' : ''}${conn.readOnly ? 'read-only' : 'connected'}` : conn.status.state === 'connecting' ? 'connecting...' : 'not connected';
    status.textContent = label;
    status.style.color = this.#running || this.#tx ? '#fb923c' : !connected ? '#9ca3af' : conn.env === 'prod' ? '#f87171' : '#4ade80';
    status.dataset.mood = this.#running ? 'working' : 'off';
    this.$('save').textContent = this.script ? (this.dirty ? 'Save *' : 'Save') : 'Save as…';
  }

  // the dialect of the connection, and its tables and columns to suggest
  #syncMode() {
    this.#completion = null;
    this.#cm?.setLanguage(LANGS[this.dialect] ?? 'sql', { sql: {} });
    this.#loadCompletion().then(() => {
      const c = this.#completion;
      if (c && this.#cm && Object.keys(c.tables).length) this.#cm.setLanguage(LANGS[this.dialect] ?? 'sql', { sql: { schema: c.tables, defaultSchema: this.meta?.defaultSchema || undefined } });
    });
  }

  #wire() {
    this.$('conn').addEventListener('change', async (e) => {
      if (this.#tx) {
        toast('Commit or roll back the open transaction before switching the connection.', 'error');
        return this.renderBar();
      }
      if (this.connId && this.#everRan) fetch(`${base(this.connId)}/tab/close`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ tab: this.id }) }).catch(() => {});
      this.connId = e.target.value || null;
      this.db = null;
      this.#syncMode();
      this.renderBar();
      app.tabChanged(this);
    });
    this.$('db').addEventListener('change', (e) => {
      if (this.#tx) {
        toast('Commit or roll back the open transaction before switching the database.', 'error');
        return this.renderBar();
      }
      this.db = e.target.value || null;
      this.#syncMode();
      app.tabChanged(this);
    });
    this.$('run').addEventListener('click', () => this.run('current'));
    this.$('script').addEventListener('click', () => this.run('script'));
    this.$('explain').addEventListener('click', (e) => this.explain(e.shiftKey));
    this.$('cancel').addEventListener('click', () => this.cancel());
    this.$('auto').addEventListener('change', async (e) => {
      // going back to auto-commit ends the open transaction first
      if (e.target.checked && this.#tx && !(await this.#endTx('commit'))) e.target.checked = false;
      this.auto = e.target.checked;
      this.renderBar();
      app.tabChanged(this);
    });
    this.$('commit').addEventListener('click', () => this.#endTx('commit'));
    this.$('rollback').addEventListener('click', () => this.#endTx('rollback'));
    this.$('limit').addEventListener('change', (e) => {
      this.limit = Number(e.target.value);
      app.tabChanged(this);
    });
    this.$('save').addEventListener('click', () => this.save());
    this.$('builder').addEventListener('click', async () => {
      if (!(await this.#ensureConnected())) return;
      const sql = await queryBuilderDialog({ connId: this.connId, db: this.db ?? this.meta?.defaultDb, schemaDefault: this.meta?.defaultSchema ?? '' });
      if (typeof sql === 'string') this.insert(sql);
    });
    this.$('ai').addEventListener('click', async () => {
      if (!(await this.#ensureConnected())) return;
      const sql = await aiDialog({ connId: this.connId, db: this.db ?? undefined, sql: this.#currentSql() });
      if (typeof sql === 'string' && sql.trim()) this.insert(sql.trim());
    });
    this.$('bookmark').addEventListener('click', async () => {
      const sql = this.#currentSql();
      if (!sql) return toast('Nothing to save: the editor is empty.');
      const done = await saveQueryDialog({ connId: this.connId, sql });
      if (done) {
        toast(`Saved the query ${done.name}`, 'ok');
        app.savedChanged?.();
      }
      return undefined;
    });
    this.$('rtabs').addEventListener('click', (e) => {
      const tab = e.target.closest('[data-rt]');
      if (!tab) return;
      this.#active = tab.dataset.rt === 'output' ? 'output' : Number(tab.dataset.rt);
      this.#renderResults();
    });
    // the bar between editor and results
    this.$('split').addEventListener('mousedown', (e) => {
      e.preventDefault();
      const editor = this.$('editor');
      const startY = e.clientY;
      const startH = editor.offsetHeight;
      const onMove = (m) => {
        editor.style.flex = `0 0 ${Math.max(60, Math.min(this.el.clientHeight - 140, startH + m.clientY - startY))}px`;
        this.#cm?.refresh();
      };
      const onUp = () => {
        window.removeEventListener('mousemove', onMove);
        window.removeEventListener('mouseup', onUp);
      };
      window.addEventListener('mousemove', onMove);
      window.addEventListener('mouseup', onUp);
    });
  }

  // ----- autocomplete: keywords (CodeMirror's), tables and columns of the tab's database -----

  async #loadCompletion() {
    const key = `${this.connId}|${this.db ?? ''}`;
    if (this.#completion?.key === key) return;
    this.#completion = { key, tables: {}, columns: [] };
    if (this.conn?.status.state !== 'connected') return;
    try {
      const schemas = await app.completion(this.connId, this.db ?? this.meta?.defaultDb);
      if (this.#completion.key !== key) return;
      const tables = {};
      const columns = new Set();
      const def = this.meta?.defaultSchema ?? '';
      for (const [schema, list] of Object.entries(schemas)) {
        for (const [table, cols] of Object.entries(list)) {
          if (schema) tables[`${schema}.${table}`] = cols;
          if (!schema || schema === def || !(table in tables)) tables[table] = cols;
          for (const c of cols) columns.add(c);
        }
      }
      this.#completion = { key, tables, columns: [...columns].sort() };
    } catch {
      // no suggestions for names then
    }
  }

  #columnCompletion(ctx) {
    const word = ctx.matchBefore(/\w{2,}/);
    if (!word || ctx.state.sliceDoc(word.from - 1, word.from) === '.') return null;
    this.#loadCompletion();
    const lower = word.text.toLowerCase();
    const options = (this.#completion?.columns ?? []).filter((c) => c.toLowerCase().startsWith(lower)).slice(0, 60).map((label) => ({ label, type: 'property', detail: 'column', boost: -1 }));
    return options.length ? { from: word.from, options, validFor: /^\w*$/ } : null;
  }

  // the selection, else the statement at the cursor
  #currentSql() {
    const cm = this.#cm;
    if (!cm) return '';
    return cm.getSelection().trim() || statementAt(cm.getValue(), cm.cursor, { dialect: this.dialect })?.sql?.trim() || '';
  }

  // ----- running -----

  async #ensureConnected() {
    const conn = this.conn;
    if (!conn) {
      toast('Choose a connection for this script first.', 'error');
      return false;
    }
    if (conn.status.state === 'connected') return true;
    return app.connect(this.connId);
  }

  #clearMarks() {
    for (const m of this.#marks) m.clear();
    this.#marks = [];
  }

  // Shows where the database says the error is: a character (PostgreSQL) or a line (MySQL, SQL Server).
  #markError(statement, error) {
    const ed = this.#cm;
    if (!ed || !statement || statement.start == null) return;
    let pos;
    if (error.position) pos = statement.start + error.position - 1;
    else if (error.line) pos = ed.lineStart(ed.lineOf(statement.start) + error.line - 1);
    else pos = statement.start;
    pos = Math.max(0, Math.min(pos, ed.length));
    if (error.position) {
      // the word (or character) the database points at
      const n = ed.lineOf(pos);
      const start = ed.lineStart(n);
      const text = ed.lineText(n) ?? '';
      const at = pos - start;
      const before = /[\w$]*$/.exec(text.slice(0, at))[0].length;
      const after = /^[\w$]*/.exec(text.slice(at))[0].length;
      this.#marks.push(ed.mark(pos - before, Math.max(pos + after, pos - before + 1), 'sql-error-mark'));
    }
    this.#marks.push(ed.markLine(pos, 'sql-error-line'));
    ed.scrollIntoView(pos);
  }

  // mode: 'current' (the selection, else the statement at the cursor) or 'script' (everything, or the selection)
  async run(mode) {
    const cm = this.#cm;
    if (!cm || this.#running) return;
    if (!(await this.#ensureConnected())) return;
    const dialect = this.dialect;
    const selection = cm.getSelection();
    const selStart = cm.selectionRange.from;
    let statements;
    if (mode === 'script') {
      // a SQL Server script runs batch by batch (split at GO), so variables live as long as their batch
      const source = selection.trim() ? selection : cm.getValue();
      const offset = selection.trim() ? selStart : 0;
      statements = splitSql(source, { dialect, batches: dialect === 'mssql' }).map((s) => ({ ...s, start: s.start + offset }));
    } else if (selection.trim()) {
      statements = splitSql(selection, { dialect }).map((s) => ({ ...s, start: s.start + selStart }));
    } else {
      const s = statementAt(cm.getValue(), cm.cursor, { dialect });
      statements = s ? [s] : [];
      if (s) this.#marks.push(cm.mark(s.start, s.end, 'sql-ran'));
    }
    if (!statements.length) {
      toast('Nothing to run: the editor is empty.');
      return;
    }
    await this.#execute(statements);
  }

  async #execute(statements, confirmed = false) {
    const body = { tab: this.id, db: this.db ?? undefined, statements: statements.map((s) => s.sql), maxRows: this.limit, autocommit: this.auto, confirmed, editable: statements.length === 1 };
    this.#clearMarks();
    this.#running = true;
    this.#everRan = true;
    this.#log = [];
    this.#results = [];
    this.#active = 'output';
    this.#grid?.destroy();
    this.#grid = null;
    this.renderBar();
    this.#renderResults();
    const started = Date.now();
    let failed = null;
    let cancelled = false;
    const ran = new Set(); // a statement can give several results: count statements, not results
    try {
      await execStream(this.connId, body, (line) => {
        if (line.done) {
          this.#tx = Boolean(line.tx);
          cancelled = Boolean(line.cancelled);
          return;
        }
        const statement = statements[line.index];
        ran.add(line.index);
        this.#tx = Boolean(line.tx);
        if (line.ok) {
          for (const set of line.sets) {
            if (set.columns) {
              if (this.#results.length < MAX_RESULT_TABS) this.#results.push({ kind: 'grid', label: `Result ${this.#results.length + 1}`, set, statement, cursor: set.more ? line.cursor : null, ms: line.ms, fetched: set.rows.length });
              this.#log.push({ ok: true, statement, ms: line.ms, text: `${formatCount(set.rows.length)} row${set.rows.length === 1 ? '' : 's'}${set.more ? ' fetched, more available' : ''}` });
            } else {
              this.#log.push({ ok: true, statement, ms: line.ms, text: set.affected != null ? `${formatCount(set.affected)} row${set.affected === 1 ? '' : 's'} affected${set.insertId ? ` · new id ${set.insertId}` : ''}` : `OK${set.command ? ` · ${set.command}` : ''}` });
            }
          }
          for (const n of line.notices ?? []) this.#log.push({ ok: true, notice: true, statement, text: n });
        } else {
          failed = { statement, error: line.error };
          for (const n of line.notices ?? []) this.#log.push({ ok: true, notice: true, statement, text: n });
          this.#log.push({ ok: false, statement, ms: line.ms, text: line.error.message, detail: line.error.detail, at: line.error.line ? `line ${line.error.line}` : null });
        }
        this.#renderResults();
      });
    } catch (err) {
      this.#running = false;
      if (err.data?.confirm) {
        this.renderBar();
        const risky = err.data.confirm;
        const prod = this.conn?.env === 'prod';
        const yes = await confirmStatements({
          title: prod ? 'Run on a production database?' : 'Are you sure?',
          intro: `${risky.length === 1 ? 'This statement' : `${risky.length} statements`} can destroy data${prod ? ` on <b>${esc(this.conn.name)}</b>, a production connection` : ''}:`,
          statements: risky.map((r) => `-- ${r.reason}\n${r.sql}`),
          label: 'Run anyway',
          kind: 'danger',
          note: this.auto ? 'Auto-commit is on: this cannot be rolled back.' : 'Auto-commit is off: you can still roll back afterwards.',
        });
        if (yes) return this.#execute(statements, true);
        this.#log.push({ ok: false, text: 'Not run: cancelled at the confirmation.' });
        this.#renderResults();
        return undefined;
      }
      this.#log.push({ ok: false, text: err.message });
      failed = failed ?? { error: { message: err.message } };
    }
    this.#running = false;
    const total = Date.now() - started;
    if (statements.length > 1 || cancelled) {
      const what = this.dialect === 'mssql' && statements.length > 1 ? 'batch' : 'statement';
      this.#log.push({ ok: !failed && !cancelled, summary: true, text: `${cancelled ? 'Cancelled' : failed ? 'Stopped at the error' : 'Finished'}: ${ran.size} of ${statements.length} ${what}${statements.length === 1 ? '' : what === 'batch' ? 'es' : 's'} in ${formatMs(total)}` });
    }
    if (failed?.statement) this.#markError(failed.statement, failed.error);
    this.#active = this.#results.length && !failed ? 0 : this.#results.length && statements.length === 1 ? 0 : 'output';
    if (failed) this.#active = 'output';
    this.renderBar();
    this.#renderResults();
    // structure may have changed: let the navigator know
    if (statements.some((s) => ['create', 'drop', 'alter', 'rename'].includes(classify(s.sql).word))) app.structureChanged(this.connId);
    return undefined;
  }

  async cancel() {
    try {
      await req('POST', `${base(this.connId)}/cancel`, { tab: this.id });
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  async #endTx(action) {
    try {
      await req('POST', `${base(this.connId)}/tx`, { tab: this.id, action });
      this.#tx = false;
      this.#log.push({ ok: true, text: action === 'commit' ? 'Committed.' : 'Rolled back.' });
      toast(action === 'commit' ? 'Committed' : 'Rolled back', 'ok');
      this.renderBar();
      if (this.#active === 'output') this.#renderResults();
      return true;
    } catch (err) {
      toast(err.message, 'error');
      this.#tx = false;
      this.renderBar();
      return false;
    }
  }

  async explain(analyze) {
    const cm = this.#cm;
    if (!cm || this.#running) return;
    if (!(await this.#ensureConnected())) return;
    const sql = cm.getSelection().trim() || statementAt(cm.getValue(), cm.cursor, { dialect: this.dialect })?.sql;
    if (!sql) return;
    if (analyze && classify(sql).write && !(await openDialog({ title: 'Explain analyze', html: '<p>Analyze <b>runs</b> the statement to measure it. What it changes is rolled back afterwards.</p>', buttons: [{ label: 'Run and measure', value: 'yes', kind: 'primary' }] }))) return;
    try {
      const plan = await req('POST', `${base(this.connId)}/explain`, { db: this.db ?? undefined, sql, analyze });
      this.#results = this.#results.filter((r) => r.kind !== 'plan');
      this.#results.push({ kind: 'plan', label: plan.analyzed ? 'Plan (measured)' : 'Plan', plan });
      this.#active = this.#results.length - 1;
      this.#renderResults();
    } catch (err) {
      this.#log.push({ ok: false, text: `Explain: ${err.message}` });
      this.#active = 'output';
      this.#renderResults();
    }
  }

  // ----- results -----

  #renderResults() {
    const tabs = this.$('rtabs');
    const active = this.#active;
    tabs.innerHTML =
      this.#results.map((r, i) => `<button class="sql-rtab ${active === i ? 'active' : ''}" data-rt="${i}">${esc(r.label)}${r.kind === 'grid' ? ` <i>${formatCount(r.fetched)}${r.cursor ? '+' : ''}</i>` : ''}</button>`).join('') +
      `<button class="sql-rtab ${active === 'output' ? 'active' : ''}" data-rt="output">Output${this.#log.some((l) => !l.ok) ? ' <i class="bad">!</i>' : ''}</button>` +
      (this.#running ? '<span class="sql-running">running...</span>' : '');
    const body = this.$('rbody');
    const result = active === 'output' ? null : this.#results[active];
    if (!result) {
      this.#grid?.destroy();
      this.#grid = null;
      this.#shown = null;
      body.innerHTML = `<div class="sql-output">${
        this.#log.length
          ? this.#log
              .map((l) => {
                const sql = l.statement ? l.statement.sql.replace(/\s+/g, ' ').slice(0, 160) : '';
                return `<div class="sql-out ${l.ok ? (l.notice ? 'notice' : 'ok') : 'bad'} ${l.summary ? 'summary' : ''}"><span class="sql-out-mark">${l.notice ? 'ⓘ' : l.ok ? '✓' : '✗'}</span><div><div class="sql-out-text">${esc(l.text)}${l.at ? ` <span class="muted">(${esc(l.at)})</span>` : ''}${l.ms != null ? ` <span class="muted">· ${formatMs(l.ms)}</span>` : ''}</div>${l.detail ? `<div class="sql-out-detail">${esc(l.detail)}</div>` : ''}${sql && !l.notice ? `<code class="sql-out-sql">${esc(sql)}</code>` : ''}</div></div>`;
              })
              .join('')
          : `<p class="muted">${this.#running ? 'Running...' : 'Run a statement with <b>Ctrl+Enter</b>, or the whole script with <b>Alt+X</b>. Results show up here.'}</p>`
      }</div>`;
      return;
    }
    if (result.kind === 'plan') {
      this.#grid?.destroy();
      this.#grid = null;
      this.#shown = null;
      body.innerHTML = planHtml(result.plan);
      return;
    }
    if (this.#shown === result) return this.#renderFoot();
    this.#shown = result;
    this.#grid?.destroy();
    body.innerHTML = `<div class="sqle-gridrow"><div class="sql-gridwrap" data-grid></div><aside class="sqlx-vp" data-vp ${this.#panel ? '' : 'hidden'}></aside></div><div class="sql-foot" data-foot></div>`;
    body.querySelector('[data-vp]').addEventListener('click', (e) => {
      if (e.target.closest('[data-vp-copy]')) copyText(body.querySelector('.sqlx-vp-text')?.textContent ?? '').then(() => toast('Copied', 'ok'));
    });
    const edit = result.set.edit && !this.conn?.readOnly ? result.set.edit : null;
    // the result's column names may be aliases: the key and the read-only columns are named by the result's names
    const names = result.set.columns.map((c) => c.name);
    const aliasOf = (column) => names[edit.columns.indexOf(column)];
    const unique = new Set(names).size === names.length;
    this.#grid = new Grid(body.querySelector('[data-grid]'), {
      onChanges: () => this.#renderFoot(),
      onSelect: () => {
        this.#renderFoot(true);
        this.#renderPanel();
      },
      onView: (value, info) => viewValue(value, info),
      onSave: () => this.#saveEdits(result),
    });
    this.#grid.setData(result.set.columns, result.set.rows, {
      editable: edit && unique
        ? {
            key: edit.key.map(aliasOf),
            readonly: edit.meta.filter((m) => m.generated).map((m) => aliasOf(m.name)).filter(Boolean),
            meta: edit.meta.map((m) => ({ ...m, name: aliasOf(m.name) })).filter((m) => m.name),
          }
        : null,
    });
    this.#renderFoot();
    body.querySelector('[data-foot]').addEventListener('click', (e) => this.#footClick(e));
    body.querySelector('[data-foot]').addEventListener('input', (e) => {
      if (e.target.matches('[data-filter]')) {
        this.#grid.setFilter(e.target.value);
        this.#renderFoot(true);
      }
    });
  }

  #shown = null;
  #panel = false;

  #renderPanel() {
    const vp = this.$('rbody').querySelector('[data-vp]');
    if (!vp) return;
    vp.hidden = !this.#panel;
    if (this.#panel) vp.innerHTML = valuePanelHtml(this.#grid?.current);
  }

  #renderFoot(keepFilter = false) {
    const foot = this.$('rbody').querySelector('[data-foot]');
    const result = this.#shown;
    const grid = this.#grid;
    if (!foot || !result || !grid) return;
    const filter = foot.querySelector('[data-filter]');
    if (keepFilter && filter) {
      foot.querySelector('[data-info]').textContent = this.#footInfo(result, grid);
      return;
    }
    const value = filter?.value ?? '';
    const focused = document.activeElement === filter;
    const n = grid.changeCount;
    foot.innerHTML = `
      <span class="muted" data-info>${esc(this.#footInfo(result, grid))}</span>
      ${result.cursor ? '<button class="btn tiny" data-act="more" title="Fetch the next rows">Fetch more</button><button class="btn tiny" data-act="all" title="Fetch every remaining row">All</button>' : ''}
      <span class="spacer"></span>
      ${grid.editable ? modeSwitch(grid) : ''}${grid.editable && grid.mode === 'edit' ? `<button class="btn tiny" data-act="add" title="Add a row">+ Row</button><button class="btn tiny" data-act="dup" title="Add a copy of the selected row">Duplicate</button><button class="btn tiny danger" data-act="del" title="Delete the selected rows (Ctrl+Del)">Delete</button>
        <button class="btn tiny" data-act="preview" ${n ? '' : 'disabled'}>SQL</button><button class="btn tiny primary" data-act="save" ${n ? '' : 'disabled'}>Save${n ? ` (${n})` : ''}</button><button class="btn tiny" data-act="discard" ${n ? '' : 'disabled'}>Cancel</button><span class="sql-sep"></span>` : ''}
      <input type="search" class="sql-filter" data-filter placeholder="Filter these rows" value="${esc(value)}" spellcheck="false" />
      <button class="btn tiny ${this.#panel ? 'active' : ''}" data-act="panel" title="Show the selected value in full beside the rows">Value</button>
      <button class="btn tiny" data-act="chart" title="Draw the rows as a chart">Chart</button>
      <button class="btn tiny" data-act="export">Export</button>`;
    if (focused) foot.querySelector('[data-filter]').focus();
  }

  #footInfo(result, grid) {
    const sel = grid.selection;
    return `${formatCount(grid.loaded)} row${grid.loaded === 1 ? '' : 's'}${result.cursor ? ' fetched' : ''}${grid.shown < grid.loaded ? ` · ${formatCount(grid.shown)} match the filter` : ''} · ${formatMs(result.ms)}${sel && sel.rows * sel.cols > 1 ? ` · ${sel.rows} × ${sel.cols} selected` : ''}${grid.editable ? (grid.mode === 'edit' ? ' · editing' : ' · read-only (editable)') : ''}`;
  }

  async #footClick(e) {
    const act = e.target.closest('[data-act]')?.dataset.act;
    const result = this.#shown;
    const grid = this.#grid;
    if (!act || !result || !grid) return;
    if (act === 'more' || act === 'all') return this.#fetchMore(result, act === 'all');
    if (act === 'panel') {
      this.#panel = !this.#panel;
      this.#renderFoot();
      return this.#renderPanel();
    }
    if (act === 'chart') return chartDialog(result.set.columns, result.set.rows);
    if (act === 'export') return exportDialog({ connId: this.connId, db: this.db ?? undefined, source: { sql: result.statement.sql }, name: this.title });
    if (act === 'add') return grid.addRow();
    if (act === 'dup') return grid.addRow(true);
    if (act === 'del') return grid.deleteSelected();
    if (act === 'discard') return grid.discard();
    try {
      if (act === 'mode-read' || act === 'mode-edit') setGridMode(grid, act);
      else if (act === 'preview') {
        const { statements } = await req('POST', `${base(this.connId)}/edits`, { ...this.#editBody(result), preview: true });
        await confirmStatements({ title: 'Changes to save', statements, label: 'Close', intro: 'Save runs these in one transaction:' });
      } else if (act === 'save') await this.#saveEdits(result);
    } catch (err) {
      toast(err.message, 'error');
    }
    return undefined;
  }

  // The staged changes of the grid, with the result's aliases turned back into the table's column names.
  #editBody(result) {
    const edit = result.set.edit;
    const names = result.set.columns.map((c) => c.name);
    const real = (obj) => Object.fromEntries(Object.entries(obj ?? {}).map(([alias, v]) => [edit.columns[names.indexOf(alias)], v]));
    const changes = this.#grid.changes().map((c) => ({ type: c.type, ...(c.key ? { key: real(c.key) } : {}), ...(c.set ? { set: real(c.set) } : {}), ...(c.values ? { values: real(c.values) } : {}) }));
    return { db: edit.db ?? this.db ?? undefined, schema: edit.schema, name: edit.name, changes };
  }

  // Saves the staged changes in one transaction, then runs the query again. Throws when the database refuses.
  async #saveEdits(result) {
    if (!this.#grid?.changeCount) return;
    const res = await req('POST', `${base(this.connId)}/edits`, this.#editBody(result));
    toast(`Saved ${res.applied} change${res.applied === 1 ? '' : 's'} to ${result.set.edit.name}`, 'ok');
    // reload what the query returns now (new ids, defaults, triggers)
    await this.#execute([result.statement]);
  }

  async #fetchMore(result, all) {
    if (this.#running) return;
    this.#running = true;
    this.renderBar();
    try {
      do {
        const res = await req('POST', `${base(this.connId)}/more`, { tab: this.id, cursor: result.cursor, maxRows: all ? 5000 : this.limit });
        result.set.rows.push(...res.rows);
        result.fetched += res.rows.length;
        this.#grid.append(res.rows);
        if (!res.more) result.cursor = null;
        for (const extra of res.extra ?? []) {
          if (extra.columns && this.#results.length < MAX_RESULT_TABS) this.#results.push({ kind: 'grid', label: `Result ${this.#results.length + 1}`, set: extra, statement: result.statement, cursor: null, ms: result.ms, fetched: extra.rows.length });
        }
      } while (all && result.cursor && this.#shown === result && result.fetched < 2000000);
    } catch (err) {
      result.cursor = null;
      toast(err.message, 'error');
    }
    this.#running = false;
    this.renderBar();
    this.#renderResults();
    this.#renderFoot();
  }

  // ----- saved scripts -----

  async save() {
    const text = this.text;
    try {
      if (!this.script) {
        const name = await openDialog({
          title: 'Save script',
          html: `<label class="field"><span>Name</span><input name="name" value="${esc(/^Script \d+$/.test(this.title) ? '' : this.title)}" required spellcheck="false" autocomplete="off" /></label><p class="hint">Scripts are saved as .sql files in the Neximus data folder and show up in the Scripts list.</p>`,
          buttons: [{ label: 'Save', value: 'save', kind: 'primary' }],
          setup: (dialog) => dialog.querySelector('[name=name]').focus(),
          submit: async (button, dialog) => (await req('PUT', `/api/sql/scripts/${encodeURIComponent(dialog.querySelector('[name=name]').value.trim())}`, { text, create: true })).name,
        });
        if (!name) return;
        this.script = name;
        this.title = name;
      } else await req('PUT', `/api/sql/scripts/${encodeURIComponent(this.script)}`, { text });
      this.#saved = text;
      toast(`Saved ${this.script}`, 'ok');
      this.renderBar();
      app.tabChanged(this, true);
      app.scriptsChanged();
    } catch (err) {
      toast(err.message, 'error');
    }
  }

  renamed(name) {
    this.script = name;
    this.title = name;
    this.renderBar();
  }
}
