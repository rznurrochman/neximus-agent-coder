// The Todo tab of an agent's window: a short list of work for that agent. Each todo has a title, optional notes
// (the full prompt), a priority, a due date and a status (todo, doing, done). "Send" types it into the agent's
// running CLI and marks it doing. Saved on the server (the "todos" collection), so it is in every backup.
import { api } from './api.js';
import { escapeHtml, isLive, toast } from './ui.js';

const PRIORITY = { high: 'High', normal: 'Normal', low: 'Low' };
const STATUS = { todo: 'To do', doing: 'Doing', done: 'Done' };
const FILTERS = {
  open: { label: 'Open', test: (t) => t.status !== 'done' },
  doing: { label: 'Doing', test: (t) => t.status === 'doing' },
  done: { label: 'Done', test: (t) => t.status === 'done' },
  all: { label: 'All', test: () => true },
};

let todos = [];
let filter = 'open';
let editingId = null;
let armedId = null;
let armedTimer = null;
let pane = null;
let agent = null;
let hooks = { onSent: () => {} };
let lastKey = '';

export const todosOf = (agentId) => todos.filter((t) => t.agentId === agentId);

// open (not done) todos per agent id
export function openCounts() {
  const counts = new Map();
  for (const t of todos) if (t.status !== 'done') counts.set(t.agentId, (counts.get(t.agentId) ?? 0) + 1);
  return counts;
}

export function setTodos(list) {
  todos = Array.isArray(list) ? list : [];
  if (editingId && !todos.some((t) => t.id === editingId)) editingId = null;
  renderTodos();
}

export function initTodos(container, { onSent = () => {} } = {}) {
  pane = container;
  hooks = { onSent };
  pane.innerHTML = `
    <form class="todo-add" autocomplete="off">
      <input name="title" placeholder="Add a todo...  (Enter)" maxlength="300" spellcheck="false" />
      <select name="priority" title="Priority">
        <option value="normal">Normal</option><option value="high">High</option><option value="low">Low</option>
      </select>
      <input name="due" type="date" title="Due date (optional)" />
      <button type="submit" class="btn small primary">Add</button>
    </form>
    <nav class="todo-filter" data-filter></nav>
    <div class="todo-list" data-list></div>`;
  const addForm = pane.querySelector('.todo-add');
  addForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!agent) return;
    const title = addForm.elements.title.value.trim();
    if (!title) return addForm.elements.title.focus();
    try {
      await api('POST', `/api/agents/${encodeURIComponent(agent.id)}/todos`, {
        title,
        priority: addForm.elements.priority.value,
        due: addForm.elements.due.value,
      });
      addForm.reset();
      if (filter === 'done') filter = 'open';
      addForm.elements.title.focus();
    } catch (err) {
      toast(err.message, 'error');
    }
  });
  pane.querySelector('[data-filter]').addEventListener('click', (e) => {
    const key = e.target.closest('[data-key]')?.dataset.key;
    if (!key) return;
    filter = key;
    renderTodos(true);
  });
  const list = pane.querySelector('[data-list]');
  list.addEventListener('click', onListClick);
  list.addEventListener('change', onListChange);
  list.addEventListener('submit', onEditSubmit);
  list.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && editingId) {
      editingId = null;
      renderTodos(true);
    }
  });
}

// The agent whose todos the tab shows (null: none).
export function showTodosFor(next) {
  if (next?.id !== agent?.id) {
    editingId = null;
    pane?.querySelector('.todo-add')?.reset();
  }
  agent = next;
  if (pane) pane.querySelector('.todo-add input[name="title"]').placeholder = agent ? `Add a todo for ${agent.name}...  (Enter)` : 'Add a todo...';
  renderTodos();
}

export function focusTodoInput() {
  pane?.querySelector('.todo-add input[name="title"]')?.focus();
}

function dueInfo(due) {
  if (!due) return null;
  const today = new Date();
  const t = `${today.getFullYear()}-${String(today.getMonth() + 1).padStart(2, '0')}-${String(today.getDate()).padStart(2, '0')}`;
  const label = new Date(`${due}T00:00:00`).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: due.slice(0, 4) === t.slice(0, 4) ? undefined : 'numeric' });
  if (due < t) return { cls: 'overdue', label: `Overdue · ${label}` };
  if (due === t) return { cls: 'today', label: 'Due today' };
  return { cls: '', label: `Due ${label}` };
}

function ago(iso) {
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  return `${Math.round(s / 86400)}d ago`;
}

function rowHtml(t, running) {
  if (t.id === editingId) return editHtml(t);
  const due = t.status === 'done' ? null : dueInfo(t.due);
  const armed = armedId === t.id;
  return `
    <div class="todo" data-id="${escapeHtml(t.id)}" data-status="${t.status}" data-prio="${t.priority}">
      <label class="todo-check" title="${t.status === 'done' ? 'Mark as not done' : 'Mark as done'}"><input type="checkbox" data-act="done" ${t.status === 'done' ? 'checked' : ''} /><span></span></label>
      <div class="todo-main">
        <div class="todo-title">${escapeHtml(t.title)}</div>
        ${t.notes ? `<div class="todo-notes">${escapeHtml(t.notes)}</div>` : ''}
        <div class="todo-meta">
          ${t.status === 'doing' ? '<span class="tag st-doing">Doing</span>' : ''}
          ${t.priority !== 'normal' ? `<span class="tag prio-${t.priority}">${PRIORITY[t.priority]}</span>` : ''}
          ${due ? `<span class="tag due ${due.cls}">${escapeHtml(due.label)}</span>` : ''}
          ${t.sentAt ? `<span class="muted">sent${t.sentCount > 1 ? ` ${t.sentCount}×` : ''} ${ago(t.sentAt)}</span>` : ''}
          ${t.status === 'done' && t.doneAt ? `<span class="muted">done ${ago(t.doneAt)}</span>` : ''}
        </div>
      </div>
      <div class="todo-acts">
        ${t.status === 'done' ? '' : `<button class="btn small primary send" data-act="send" ${running ? '' : 'disabled'} title="${running ? 'Type this todo into the CLI as a prompt and mark it Doing' : 'Switch the agent ON to send it'}">Send &#9656;</button>`}
        <button class="btn small icon" data-act="edit" title="Edit" aria-label="Edit"><svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path fill="currentColor" d="M11.5 1.5l3 3-8.5 8.5-4 1 1-4z"/></svg></button>
        <button class="btn small icon danger ${armed ? 'confirm' : ''}" data-act="delete" title="${armed ? 'Sure? Click again to delete' : 'Delete'}" aria-label="Delete"><svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"><path fill="currentColor" d="M6 1h4l1 2h3v2H2V3h3zM3 6h10l-1 9H4z"/></svg></button>
      </div>
    </div>`;
}

function editHtml(t) {
  const opts = (map, value) => Object.entries(map).map(([k, label]) => `<option value="${k}" ${k === value ? 'selected' : ''}>${label}</option>`).join('');
  return `
    <form class="todo-edit" data-id="${escapeHtml(t.id)}" autocomplete="off">
      <input name="title" value="${escapeHtml(t.title)}" maxlength="300" placeholder="Title" required />
      <textarea name="notes" rows="5" placeholder="Notes: the full prompt for the agent (optional). Sent after the title.">${escapeHtml(t.notes)}</textarea>
      <div class="todo-edit-row">
        <label>Priority<select name="priority">${opts(PRIORITY, t.priority)}</select></label>
        <label>Due<input name="due" type="date" value="${escapeHtml(t.due)}" /></label>
        <label>Status<select name="status">${opts(STATUS, t.status)}</select></label>
      </div>
      <div class="todo-edit-actions">
        <button type="button" class="btn small" data-act="cancel">Cancel</button>
        <button type="submit" class="btn small primary">Save</button>
      </div>
    </form>`;
}

// force: redraw even when nothing changed (filter clicked, edit opened). An open editor is never redrawn by
// updates from the server, so typing in it is never lost.
export function renderTodos(force = false) {
  if (!pane) return;
  const mine = agent ? todosOf(agent.id) : [];
  const running = agent ? agent.status.state === 'running' : false;
  const key = JSON.stringify([agent?.id, running, filter, editingId, armedId, mine]);
  if (!force && (key === lastKey || (editingId && pane.querySelector('.todo-edit')))) return;
  lastKey = key;

  pane.querySelector('[data-filter]').innerHTML = Object.entries(FILTERS)
    .map(([k, f]) => `<button data-key="${k}" class="${k === filter ? 'active' : ''}">${f.label} <b>${mine.filter(f.test).length}</b></button>`)
    .join('');
  const shown = mine.filter(FILTERS[filter].test);
  const list = pane.querySelector('[data-list]');
  if (!agent) {
    list.innerHTML = '<div class="todo-empty">Select an agent.</div>';
    return;
  }
  if (!shown.length) {
    list.innerHTML = `<div class="todo-empty">${
      filter === 'done' ? 'Nothing done yet.' : mine.length ? `No ${FILTERS[filter].label.toLowerCase()} todos.` : `<b>No todos for ${escapeHtml(agent.name)} yet.</b><br />Type one above and press Enter. <b>Send</b> types it into the CLI as a prompt.`
    }</div>`;
    return;
  }
  list.innerHTML = shown.map((t) => rowHtml(t, running && isLive(agent.status))).join('');
  list.querySelector('.todo-edit input[name="title"]')?.focus();
}

const find = (id) => todos.find((t) => t.id === id);

async function save(id, changes) {
  try {
    await api('PUT', `/api/todos/${encodeURIComponent(id)}`, changes);
    return true;
  } catch (err) {
    toast(err.message, 'error');
    return false;
  }
}

async function onListClick(e) {
  const btn = e.target.closest('[data-act]');
  if (!btn || btn.dataset.act === 'done') return;
  const id = btn.closest('[data-id]')?.dataset.id;
  const todo = find(id);
  const act = btn.dataset.act;
  if (act === 'cancel') {
    editingId = null;
    return renderTodos(true);
  }
  if (!todo) return;
  if (act === 'edit') {
    editingId = id;
    return renderTodos(true);
  }
  if (act === 'delete') {
    if (armedId !== id) {
      clearTimeout(armedTimer);
      armedId = id;
      armedTimer = setTimeout(() => {
        armedId = null;
        renderTodos(true);
      }, 3000);
      return renderTodos(true);
    }
    clearTimeout(armedTimer);
    armedId = null;
    try {
      await api('DELETE', `/api/todos/${encodeURIComponent(id)}`);
    } catch (err) {
      toast(err.message, 'error');
    }
    return;
  }
  if (act === 'send') {
    btn.disabled = true;
    try {
      await api('POST', `/api/todos/${encodeURIComponent(id)}/send`);
      toast(`Sent to ${agent?.name ?? 'the agent'}: ${todo.title}`, 'ok');
      hooks.onSent(todo);
    } catch (err) {
      toast(err.message, 'error');
      btn.disabled = false;
    }
  }
}

async function onListChange(e) {
  if (e.target.dataset.act !== 'done') return;
  const id = e.target.closest('[data-id]')?.dataset.id;
  const todo = find(id);
  if (!todo) return;
  const done = e.target.checked;
  if (!(await save(id, { status: done ? 'done' : 'todo' }))) e.target.checked = !done;
}

async function onEditSubmit(e) {
  e.preventDefault();
  const form = e.target.closest('.todo-edit');
  if (!form) return;
  const el = form.elements;
  const ok = await save(form.dataset.id, {
    title: el.title.value,
    notes: el.notes.value,
    priority: el.priority.value,
    due: el.due.value,
    status: el.status.value,
  });
  if (ok) {
    editingId = null;
    renderTodos(true);
  }
}
