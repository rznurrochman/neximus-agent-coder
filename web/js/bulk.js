// Bulk selection and bulk actions, one component for every list of the web UI (docs/bulk-actions/BRIEF.md; the
// desktop twin is src/views/bulk.rs, with the same parts and contract).
//
//   const bulk = createBulk({ one: 'container', many: 'containers', actions: [...], redraw, done });
//   on every render:  bulk.update(allRows /* [{id, label}] */, visibleIds /* in order */);
//                     bar.innerHTML = bulk.barHtml();  row: `<td class="bulk-cell">${bulk.checkHtml(id)}</td>`,
//                     `<tr data-bulk-row="${id}" class="${bulk.rowClass(id)}">`
//   once:             bulk.attach(listEl, barEl)   (clicks, checkboxes, Ctrl/Cmd+A, Esc, Delete)
//   a menu's own set: bulk.open('delete', ids, { word: 'docker', preset: { force: true } })
//
// An action: { name, label, verb, danger, hidden, subtitle, word (to type first), prepare(ids, opts) -> Promise (awaited
//   before the dialog opens: e.g. the statements it shows), options: [{ key, label, default, tip }],
//   applies(id, opts) -> true (act on it) | 'reason' (skipped, the dialog says why) | false / '' (left out),
//   warn(id, opts) -> text | null, detail(id, opts) -> text | null, notes(ids, opts) -> [text],
//   run(id, opts) -> Promise<detail text | undefined>                       (one call per id), or
//   runMany(ids, opts) -> Promise<[{ id, ok, error, detail }]>, chunk: n    (one bulk call per n ids),
//   before(ids) -> bool | Promise<bool>     (asked before the confirmation opens; false opens nothing)
//   typed(n) -> text to type before it runs, from how many ids it acts on (when `open` gives no word) }
// A run goes one id (or chunk) after the other with "4 / 12" progress and Cancel between them; then a summary
// per id (done / failed with the reason) with "Retry failed". `done(summary)` is called once at the end.
import { escapeHtml, toast } from './ui.js';

const SHOW_MAX = 150;
const esc = (v) => escapeHtml(String(v ?? ''));

let dialog = null; // the one <dialog> all lists share
let current = null; // { bulk, action, ids, opts, word, phase: 'confirm' | 'run' | 'summary', cancel, summary }

function ensureDialog() {
  if (dialog) return dialog;
  dialog = document.createElement('dialog');
  dialog.className = 'dialog bulk-dialog';
  dialog.innerHTML = `
    <h3 class="bulk-title"></h3>
    <p class="bulk-sub muted"></p>
    <div class="bulk-opts"></div>
    <div class="bulk-body"></div>
    <label class="field bulk-word" hidden><span class="bulk-word-label"></span><input type="text" spellcheck="false" autocomplete="off" /></label>
    <div class="dialog-actions bulk-actions"></div>`;
  document.body.append(dialog);
  dialog.addEventListener('cancel', (e) => {
    // Esc during a run cancels between ids instead of hiding the progress
    if (current?.phase === 'run') {
      e.preventDefault();
      current.cancel = true;
      drawButtons();
    }
  });
  dialog.addEventListener('close', () => {
    if (current?.phase !== 'run') current = null;
  });
  dialog.querySelector('.bulk-opts').addEventListener('change', (e) => {
    const box = e.target.closest('input[data-opt]');
    if (!box || !current) return;
    current.opts[box.dataset.opt] = box.checked;
    drawConfirm();
  });
  dialog.querySelector('.bulk-word input').addEventListener('input', drawButtons);
  dialog.querySelector('.bulk-word input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      dialog.querySelector('[data-bulk-act="ok"]:not(:disabled)')?.click();
    }
  });
  dialog.querySelector('.bulk-actions').addEventListener('click', (e) => {
    const act = e.target.closest('[data-bulk-act]')?.dataset.bulkAct;
    if (!act || !current) return;
    if (act === 'cancel' || act === 'close') dialog.close();
    else if (act === 'stop') {
      current.cancel = true;
      drawButtons();
    } else if (act === 'ok') start(plan(current.action, current.ids, current.opts).items.map((i) => i.id));
    else if (act === 'retry') start(current.summary.outcomes.filter((o) => !o.ok).map((o) => o.id));
  });
  return dialog;
}

const defaults = (a) => Object.fromEntries((a.options ?? []).map((o) => [o.key, Boolean(o.default)]));

/** What the confirmation shows: the ids acted on (warning, detail) and those skipped (reason). */
export function plan(action, ids, opts) {
  const items = [];
  const skipped = [];
  for (const id of ids) {
    const r = action.applies ? action.applies(id, opts) : true;
    if (r === true) items.push({ id, warn: action.warn?.(id, opts) ?? null, detail: action.detail?.(id, opts) ?? null });
    else if (typeof r === 'string' && r) skipped.push({ id, reason: r });
  }
  return { items, skipped };
}

/** Runs ids one after the other (or in chunks with runMany), checking `state.cancel` between them. */
export async function runAll(action, ids, opts, state, progress = () => {}) {
  const outcomes = [];
  const step = action.runMany ? Math.max(1, action.chunk ?? 5) : 1;
  let n = 0;
  for (; n < ids.length; n += step) {
    if (state.cancel) break;
    const part = ids.slice(n, n + step);
    progress(n, ids.length, part[0]);
    if (action.runMany) {
      try {
        const res = await action.runMany(part, opts);
        const by = new Map((res ?? []).map((r) => [r.id, r]));
        for (const id of part) {
          const r = by.get(id);
          outcomes.push(r ? { id, ok: Boolean(r.ok), text: r.ok ? (r.detail ?? '') : (r.error ?? 'failed') } : { id, ok: false, text: 'No answer for it.' });
        }
      } catch (err) {
        for (const id of part) outcomes.push({ id, ok: false, text: err.message });
      }
    } else {
      try {
        outcomes.push({ id: part[0], ok: true, text: (await action.run(part[0], opts)) ?? '' });
      } catch (err) {
        outcomes.push({ id: part[0], ok: false, text: err.message });
      }
    }
  }
  progress(outcomes.length, ids.length, '');
  const done = new Set(outcomes.map((o) => o.id));
  return { action: action.name, outcomes, notRun: ids.filter((id) => !done.has(id)), cancelled: Boolean(state.cancel) && done.size < ids.length };
}

function drawConfirm() {
  const { bulk, action, ids, opts } = current;
  const p = plan(action, ids, opts);
  const notes = action.notes?.(p.items.map((i) => i.id), opts) ?? [];
  const n = p.items.length;
  dialog.querySelector('.bulk-title').textContent = `${action.label} ${n} ${n === 1 ? bulk.one : bulk.many}?`;
  const label = (id) => esc(bulk.label(id));
  dialog.querySelector('.bulk-body').innerHTML =
    notes.map((t) => `<p class="warn-note">⚠ ${esc(t)}</p>`).join('') +
    (n
      ? `<h4>${esc(action.label)} (${n})</h4><ul class="bulk-list">${p.items
          .slice(0, SHOW_MAX)
          .map((i) => `<li><span class="bulk-name" title="${esc(i.id)}">${label(i.id)}</span>${i.detail ? `<span class="muted">${esc(i.detail)}</span>` : ''}${i.warn ? `<span class="bulk-warn">⚠ ${esc(i.warn)}</span>` : ''}</li>`)
          .join('')}${n > SHOW_MAX ? `<li class="muted">and ${n - SHOW_MAX} more</li>` : ''}</ul>`
      : `<p class="muted">Nothing to do: none of the chosen ${esc(bulk.many)} applies.</p>`) +
    (p.skipped.length
      ? `<h4>Skipped (${p.skipped.length})</h4><ul class="bulk-list skipped">${p.skipped
          .slice(0, SHOW_MAX)
          .map((s) => `<li><span class="bulk-name">${label(s.id)}</span><span class="muted">${esc(s.reason)}</span></li>`)
          .join('')}</ul>`
      : '');
  drawButtons();
}

function drawButtons() {
  if (!current) return;
  const { bulk, action, phase } = current;
  const el = dialog.querySelector('.bulk-actions');
  if (phase === 'confirm') {
    const n = plan(action, current.ids, current.opts).items.length;
    const typed = !current.word || dialog.querySelector('.bulk-word input').value.trim() === current.word;
    el.innerHTML = `<button type="button" class="btn" data-bulk-act="cancel">Cancel</button>
      <button type="button" class="btn ${action.danger ? 'danger' : 'primary'}" data-bulk-act="ok" ${n && typed ? '' : 'disabled'}>${esc(`${action.label} ${n} ${n === 1 ? bulk.one : bulk.many}`)}</button>`;
  } else if (phase === 'run') {
    el.innerHTML = `<button type="button" class="btn" data-bulk-act="stop" ${current.cancel ? 'disabled' : ''} title="Stops after the current one">${current.cancel ? 'Stopping…' : 'Cancel'}</button>`;
  } else {
    const failed = current.summary.outcomes.filter((o) => !o.ok).length;
    el.innerHTML = `${failed ? `<button type="button" class="btn" data-bulk-act="retry">Retry failed (${failed})</button>` : ''}<button type="button" class="btn primary" data-bulk-act="close">Close</button>`;
  }
}

function drawProgress(done, total, next) {
  if (!current || current.phase !== 'run') return;
  dialog.querySelector('.bulk-title').textContent = `${current.action.verb ?? current.action.label} ${done} / ${total}`;
  dialog.querySelector('.bulk-body').innerHTML = `<progress class="bulk-progress" max="${total || 1}" value="${done}"></progress><p class="muted">${next && done < total ? `Now: ${esc(current.bulk.label(next))}` : 'Finishing…'}</p>`;
}

async function start(ids) {
  if (!current || !ids.length) return;
  const run = current;
  Object.assign(run, { phase: 'run', cancel: false });
  run.bulk._running(true);
  for (const s of ['.bulk-opts', '.bulk-sub', '.bulk-word']) dialog.querySelector(s).hidden = true;
  drawButtons();
  const summary = await runAll(run.action, ids, run.opts, run, drawProgress);
  run.bulk._finished(summary);
  const ok = summary.outcomes.filter((o) => o.ok).length;
  const failed = summary.outcomes.length - ok;
  const text = `${run.action.label}: ${ok} done${failed ? `, ${failed} failed` : ''}${summary.cancelled ? `, ${summary.notRun.length} not run (cancelled)` : ''}`;
  toast(text, failed ? 'error' : 'ok');
  if (!dialog.open || current !== run) {
    if (current === run) current = null;
    return;
  }
  Object.assign(run, { phase: 'summary', summary });
  dialog.querySelector('.bulk-title').textContent = text;
  const outcomes = [...summary.outcomes.filter((o) => !o.ok), ...summary.outcomes.filter((o) => o.ok)];
  dialog.querySelector('.bulk-body').innerHTML = `<ul class="bulk-list result">${outcomes
    .slice(0, SHOW_MAX * 2)
    .map((o) => `<li class="${o.ok ? 'ok' : 'bad'}"><b>${o.ok ? '✓' : '✕'}</b><span class="bulk-name">${esc(run.bulk.label(o.id))}</span><span class="${o.ok ? 'muted' : 'bulk-error'}">${esc(o.text)}</span></li>`)
    .join('')}${summary.notRun.map((id) => `<li class="muted"><b>–</b><span class="bulk-name">${esc(run.bulk.label(id))}</span><span>not run</span></li>`).join('')}</ul>`;
  drawButtons();
}

/** One list's selection and actions. */
export function createBulk({ one = 'item', many = 'items', actions = [], redraw = () => {}, done = () => {} }) {
  const sel = new Set();
  let visible = [];
  let labels = new Map();
  let running = false;

  const selected = () => visible.filter((id) => sel.has(id));
  const changed = () => redraw();
  const action = (name) => actions.find((a) => a.name === name);

  const bulk = {
    one,
    many,
    actions,
    /** Every row (id, label) and the ids shown now in their order; vanished ids leave the selection. */
    update(all, shown) {
      // the ids of this list's open dialog keep their labels (a refresh during a run drops deleted rows; the
      // summary still names them, as the desktop dialog does with the labels it took when it opened)
      const before = labels;
      labels = new Map(all.map((r) => [r.id, r.label ?? r.id]));
      if (current?.bulk === bulk) for (const id of current.ids) if (!labels.has(id) && before.has(id)) labels.set(id, before.get(id));
      const ids = new Set(all.map((r) => r.id));
      for (const id of [...sel]) if (!ids.has(id)) sel.delete(id);
      visible = [...shown];
    },
    label: (id) => labels.get(id) ?? id,
    selected,
    isSelected: (id) => sel.has(id),
    rowClass: (id) => (sel.has(id) ? 'bulk-selected' : ''),
    checkHtml: (id) => `<label class="bulk-check" title="Select (Ctrl+A: all shown, Esc: none)"><input type="checkbox" data-bulk-check="${esc(id)}" ${sel.has(id) ? 'checked' : ''} /></label>`,
    selectAll() {
      for (const id of visible) sel.add(id);
      changed();
    },
    clear() {
      sel.clear();
      changed();
    },
    toggle(id, on = !sel.has(id)) {
      if (on) sel.add(id);
      else sel.delete(id);
      changed();
    },
    /** The "Select all" checkbox and, while something is selected, the action bar. */
    barHtml() {
      if (!visible.length) return '';
      const chosen = selected();
      const all = chosen.length === visible.length;
      const hidden = sel.size - chosen.length;
      const head = chosen.length ? `${chosen.length} selected` : `Select all (${visible.length})`;
      let out = `<label class="bulk-all check" title="Select every ${esc(one)} shown (Ctrl+A)"><input type="checkbox" data-bulk-all ${all ? 'checked' : ''} /><span>${esc(head)}</span></label>`;
      if (chosen.length) {
        const buttons = actions
          .filter((a) => !a.hidden)
          .map((a) => {
            const n = plan(a, chosen, defaults(a)).items.length;
            return `<button type="button" class="btn small ${a.danger ? 'danger' : ''}" data-bulk-open="${esc(a.name)}" ${(n || a.danger) && !running ? '' : 'disabled'}>${esc(a.label)} (${n})</button>`;
          });
        out += `<span class="bulk-acts">${buttons.join('')}</span><button type="button" class="btn small ghost bulk-clear" data-bulk-clear title="Clear the selection (Esc)">✕</button>`;
      }
      if (hidden > 0) out += `<span class="muted bulk-hidden" title="Rows the filter hides are never acted on">+${hidden} hidden by the filter</span>`;
      return out;
    },
    /** Wires the list (row checkboxes, clicks on rows while something is selected, keys) and its bar. */
    attach(listEl, barEl) {
      if (!listEl.hasAttribute('tabindex')) listEl.tabIndex = -1;
      listEl.classList.add('bulk-list-host');
      listEl.addEventListener('change', (e) => {
        const box = e.target.closest('input[data-bulk-check]');
        if (box) bulk.toggle(box.dataset.bulkCheck, box.checked);
      });
      listEl.addEventListener('click', (e) => {
        if (e.target.closest('button, a, input, select, textarea, label')) return;
        const row = e.target.closest('[data-bulk-row]');
        if (row && (sel.size || e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          bulk.toggle(row.dataset.bulkRow);
        }
      });
      const keys = (e) => {
        // a bar inside the list's element hears the key twice (bar, then list): once is enough
        if (e.bulkSeen === bulk) return;
        e.bulkSeen = bulk;
        if (e.target.closest('input:not([type=checkbox]), textarea, select, [contenteditable]')) return;
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
          e.preventDefault();
          bulk.selectAll();
        } else if (e.key === 'Escape' && selected().length) {
          e.preventDefault();
          bulk.clear();
        } else if (e.key === 'Delete' && selected().length) {
          const a = actions.find((x) => x.danger && !x.hidden);
          if (a) {
            e.preventDefault();
            bulk.open(a.name, selected());
          }
        }
      };
      listEl.addEventListener('keydown', keys);
      barEl?.addEventListener('keydown', keys);
      barEl?.addEventListener('change', (e) => {
        if (e.target.closest('input[data-bulk-all]')) (e.target.checked ? bulk.selectAll : bulk.clear)();
      });
      barEl?.addEventListener('click', (e) => {
        if (e.target.closest('[data-bulk-clear]')) bulk.clear();
        const name = e.target.closest('[data-bulk-open]')?.dataset.bulkOpen;
        if (name) bulk.open(name, selected());
      });
    },
    /** The confirmation of an action for `ids` (word: to type first; preset: options ticked or not). */
    open(name, ids, { word = null, preset = {}, _prepared = false } = {}) {
      const a = action(name);
      if (!a) return;
      // an action's own word is asked whoever opens it (the bar, the Delete key)
      word = word ?? a.word ?? null;
      // prepare(ids, opts): fetched first (e.g. the statements the dialog shows); the dialog opens when it is done
      if (a.prepare && !_prepared) {
        if (current?.phase === 'run') return toast('A bulk action is running: wait for it, or cancel it.', 'error');
        return Promise.resolve(a.prepare([...ids], { ...defaults(a), ...preset })).then(
          () => bulk.open(name, ids, { word, preset, _prepared: true }),
          (err) => toast(err.message, 'error'),
        );
      }
      if (current?.phase === 'run') return toast('A bulk action is running: wait for it, or cancel it.', 'error');
      // a question before the confirmation (e.g. how many replicas): false or a refused promise opens nothing
      if (a.before) {
        Promise.resolve(a.before([...ids]))
          .then((ok) => ok !== false && bulk._open(a, ids, word, preset))
          .catch((err) => err?.message && toast(err.message, 'error'));
        return;
      }
      bulk._open(a, ids, word, preset);
    },
    _open(a, ids, word, preset) {
      const d = ensureDialog();
      if (d.open) d.close();
      const opts = { ...defaults(a), ...preset };
      // typed(n): a confirmation to type, made from how many ids it acts on ("delete 3 secrets")
      if (!word && a.typed) word = a.typed(plan(a, ids, opts).items.length);
      current = { bulk, action: a, ids: [...ids], opts, word, phase: 'confirm', cancel: false, summary: null };
      d.querySelector('.bulk-sub').textContent = a.subtitle ?? '';
      d.querySelector('.bulk-sub').hidden = !a.subtitle;
      d.querySelector('.bulk-opts').hidden = !(a.options ?? []).length;
      d.querySelector('.bulk-opts').innerHTML = (a.options ?? [])
        .map((o) => `<label class="check small" title="${esc(o.tip ?? '')}"><input type="checkbox" data-opt="${esc(o.key)}" ${current.opts[o.key] ? 'checked' : ''} /><span>${esc(o.label)}</span></label>`)
        .join('');
      const w = d.querySelector('.bulk-word');
      w.hidden = !word;
      w.querySelector('input').value = '';
      w.querySelector('input').placeholder = word ?? '';
      w.querySelector('.bulk-word-label').textContent = word ? `Type ${word} to confirm` : '';
      drawConfirm();
      d.showModal();
      if (word) w.querySelector('input').focus();
    },
    _running(on) {
      running = on;
      changed();
    },
    _finished(summary) {
      running = false;
      // what worked leaves the selection; the failed ones stay selected for another try
      for (const o of summary.outcomes) if (o.ok) sel.delete(o.id);
      try {
        done(summary);
      } finally {
        changed();
      }
    },
  };
  return bulk;
}
