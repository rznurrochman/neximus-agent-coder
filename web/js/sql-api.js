// Shared pieces of the SQL menu's modules: requests, small DOM helpers, a dialog and a context menu.
import { escapeHtml, toast } from './ui.js';

export const esc = escapeHtml;

// What sql.js offers the other modules (filled in there, so they don't import each other in circles).
export const app = { state: { connections: [], jobs: [], work: [] }, servers: [] };

// The kinds of database the server's engine has, and the engine whose SQL (quoting, statement splitting, the old
// pages' special cases) each one shares: CockroachDB speaks PostgreSQL, TiDB MySQL, libSQL SQLite.
export const KINDS = { mysql: 'MySQL / MariaDB', postgres: 'PostgreSQL', sqlite: 'SQLite', mssql: 'SQL Server', duckdb: 'DuckDB', clickhouse: 'ClickHouse', cockroach: 'CockroachDB', tidb: 'TiDB', libsql: 'libSQL / Turso' };
export const PORTS = { mysql: 3306, postgres: 5432, mssql: 1433, clickhouse: 8123, cockroach: 26257, tidb: 4000 };
export const KIND_COLORS = { mysql: '#38bdf8', postgres: '#818cf8', sqlite: '#a3e635', mssql: '#f87171', duckdb: '#facc15', clickhouse: '#fb923c', cockroach: '#6366f1', tidb: '#ef4444', libsql: '#2dd4bf' };
const FAMILY = { cockroach: 'postgres', tidb: 'mysql', libsql: 'sqlite', duckdb: 'postgres', clickhouse: 'mysql' };
export const family = (kind) => FAMILY[kind] ?? kind;
export const isFileKind = (kind) => kind === 'sqlite' || kind === 'duckdb';

// The saved SSH servers (from the SSH menu's events; asked for directly when that list has not come).
export async function sshServers() {
  if (app.servers?.length) return app.servers.filter((s) => (s.protocol ?? 'ssh') === 'ssh');
  try {
    app.servers = await req('GET', '/api/sql/servers');
  } catch {
    // none then
  }
  return (app.servers ?? []).filter((s) => (s.protocol ?? 'ssh') === 'ssh');
}

// Polls a long piece of work of the server (a transfer, a compare, a task run...) until it ends. onUpdate(work)
// gets every state; resolves with the last one.
export async function pollWork(id, onUpdate, every = 700) {
  for (;;) {
    const w = await req('GET', `/api/sql/work/${encodeURIComponent(id)}`);
    onUpdate?.(w);
    if (w.state !== 'running') return w;
    await new Promise((r) => setTimeout(r, every));
  }
}

export const base = (connId) => `/api/sql/c/${encodeURIComponent(connId)}`;
export const qs = (params) => {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== null && v !== '') q.set(k, v);
  return q.toString();
};

// Like api(), but a failed request keeps its status and details (statements to confirm, a host key, ...).
export async function req(method, url, body) {
  const res = await fetch(url, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw Object.assign(new Error(data?.error || `${res.status} ${res.statusText}`), { status: res.status, data });
  return data;
}

// Runs statements; onLine gets one object per finished statement while the script is still running.
export async function execStream(connId, body, onLine) {
  const res = await fetch(`${base(connId)}/exec`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    throw Object.assign(new Error(data?.error || `${res.status} ${res.statusText}`), { status: res.status, data });
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (value) buffer += decoder.decode(value, { stream: true });
    let nl;
    while ((nl = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, nl);
      buffer = buffer.slice(nl + 1);
      if (line.trim()) onLine(JSON.parse(line));
    }
    if (done) break;
  }
  if (buffer.trim()) onLine(JSON.parse(buffer));
}

export function el(html) {
  const t = document.createElement('template');
  t.innerHTML = html.trim();
  return t.content.firstElementChild;
}

export function recall(key, fallback = null) {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

export function remember(key, value) {
  try {
    if (value == null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // storage unavailable or full
  }
}

export const formatMs = (ms) => (ms < 1000 ? `${ms} ms` : ms < 60000 ? `${(ms / 1000).toFixed(ms < 10000 ? 2 : 1)} s` : `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`);
export const formatCount = (n) => (n == null ? '' : Number(n).toLocaleString('en-US'));
export const when = (ms) => {
  const d = new Date(ms);
  const p = (n) => String(n).padStart(2, '0');
  const today = new Date().toDateString() === d.toDateString();
  return `${today ? '' : `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} `}${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
};

// ---------- dialog ----------

// A modal with its own form. buttons: [{ label, value, kind }]. submit(value, dialog) may be async; what it returns
// is the dialog's result, and an error it throws is shown in the dialog, which then stays open. Cancel gives null.
export function openDialog({ title, html, buttons = [{ label: 'OK', value: 'ok', kind: 'primary' }], width = '', setup = null, submit = null, cancelLabel = 'Cancel' }) {
  const dialog = el(`
    <dialog class="dialog sqld ${width}">
      <form method="dialog">
        <h3>${esc(title)}</h3>
        <div class="sqld-body">${html}</div>
        <p class="form-error" data-error></p>
        <div class="dialog-actions">
          ${buttons.map((b, i) => `<button type="${i === 0 ? 'submit' : 'button'}" class="btn ${b.kind ?? ''}" data-value="${esc(b.value)}">${esc(b.label)}</button>`).join('')}
          <button type="button" class="btn" data-cancel>${esc(cancelLabel)}</button>
        </div>
      </form>
    </dialog>`);
  document.body.append(dialog);
  const error = dialog.querySelector('[data-error]');
  return new Promise((resolve) => {
    let result = null;
    let busy = false;
    const run = async (value) => {
      if (busy) return;
      busy = true;
      error.textContent = '';
      for (const b of dialog.querySelectorAll('.dialog-actions .btn')) b.disabled = true;
      try {
        result = submit ? await submit(value, dialog) : value;
        if (result === false) return; // submit() decided to stay
        dialog.close();
      } catch (err) {
        error.textContent = err.message;
      } finally {
        busy = false;
        for (const b of dialog.querySelectorAll('.dialog-actions .btn')) b.disabled = false;
      }
    };
    dialog.querySelector('form').addEventListener('submit', (e) => {
      e.preventDefault();
      run(buttons[0]?.value);
    });
    dialog.addEventListener('click', (e) => {
      const button = e.target.closest('.dialog-actions [data-value]');
      if (button && button.type === 'button') run(button.dataset.value);
      if (e.target.closest('[data-cancel]')) dialog.close();
    });
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve(result === false ? null : result);
    });
    dialog.showModal();
    setup?.(dialog);
  });
}

// "These statements will run" with the statements listed; resolves true when confirmed.
export function confirmStatements({ title, intro = '', statements, label = 'Run', kind = 'primary', note = '' }) {
  return openDialog({
    title,
    width: 'wide',
    html: `${intro ? `<p>${intro}</p>` : ''}<pre class="sql-preview">${esc(statements.map((s) => `${s.replace(/;\s*$/, '')};`).join('\n\n')) || '-- nothing to change'}</pre>${note ? `<p class="muted">${note}</p>` : ''}`,
    buttons: statements.length ? [{ label, value: 'yes', kind }] : [],
    cancelLabel: statements.length ? 'Cancel' : 'Close',
  }).then((r) => r === 'yes');
}

export function confirmAction({ title, html, label, kind = 'danger' }) {
  return openDialog({ title, html, buttons: [{ label, value: 'yes', kind }] }).then((r) => r === 'yes');
}

// ---------- context menu ----------

let openMenu = null;
export function closeMenu() {
  openMenu?.remove();
  openMenu = null;
}

// items: [{ label, run, danger, disabled, hint } | '-']
export function contextMenu(x, y, items) {
  closeMenu();
  const list = items.filter(Boolean);
  if (!list.length) return;
  const menu = el(`<div class="sql-menu" role="menu">${list
    .map((item, i) => (item === '-' ? '<hr />' : `<button type="button" role="menuitem" data-i="${i}" class="${item.danger ? 'danger' : ''}" ${item.disabled ? 'disabled' : ''}>${esc(item.label)}${item.hint ? `<kbd>${esc(item.hint)}</kbd>` : ''}</button>`))
    .join('')}</div>`);
  document.body.append(menu);
  const rect = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(4, Math.min(x, window.innerWidth - rect.width - 4))}px`;
  menu.style.top = `${Math.max(4, Math.min(y, window.innerHeight - rect.height - 4))}px`;
  menu.addEventListener('click', (e) => {
    const button = e.target.closest('[data-i]');
    if (!button) return;
    closeMenu();
    list[Number(button.dataset.i)].run?.();
  });
  openMenu = menu;
}
document.addEventListener('mousedown', (e) => {
  if (openMenu && !openMenu.contains(e.target)) closeMenu();
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') closeMenu();
});
window.addEventListener('blur', closeMenu);

export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = el('<textarea style="position:fixed;opacity:0"></textarea>');
    area.value = text;
    document.body.append(area);
    area.select();
    const ok = document.execCommand('copy');
    area.remove();
    return ok;
  }
}

// Starts a file download of an export token.
export function download(token) {
  downloadUrl(`/api/sql/download/${encodeURIComponent(token)}`);
}

// Starts a file download from the server (a backup file, an export).
export function downloadUrl(url) {
  const frame = el('<iframe hidden></iframe>');
  frame.src = url;
  // a download never fires "load"; a page that loads here is the server's error message
  frame.addEventListener('load', () => {
    try {
      const text = frame.contentDocument?.body?.textContent;
      if (text) toast(JSON.parse(text).error ?? text, 'error');
    } catch {
      // nothing readable
    }
  });
  document.body.append(frame);
  setTimeout(() => frame.remove(), 10 * 60000);
}
