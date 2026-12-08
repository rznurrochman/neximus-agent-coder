import { escapeHtml } from './ui.js';

// The folder picker of the web version. The Electron app's "Browse..." buttons asked the server for a desktop folder
// dialog (POST /api/browse-folder, answered with { path }); a server has no desktop, so the folders of the server are
// listed here (GET /api/browse-folder?path=) and picked in the page. The pages that call the old POST keep working:
// that one call is answered by this picker in the page (see the end of this file).

let dialog = null;
let state = null; // { path, parent, home, folders, hidden, resolve }

const STYLE = `
.fp-dialog { width: min(560px, calc(100vw - 24px)); max-height: min(640px, calc(100vh - 24px)); padding: 0; display: flex; }
.fp-dialog[open] { display: flex; flex-direction: column; }
.fp-dialog form { display: flex; flex-direction: column; gap: 10px; padding: 16px; min-height: 0; flex: 1; }
.fp-dialog h3 { margin: 0; }
.fp-path { display: flex; gap: 6px; flex-wrap: wrap; }
.fp-path input { flex: 1 1 220px; min-width: 0; font-family: var(--mono); }
.fp-crumbs { display: flex; flex-wrap: wrap; gap: 2px; font-family: var(--mono); font-size: 12px; color: var(--text-2); }
.fp-crumbs button { background: none; border: 0; color: inherit; padding: 2px 4px; border-radius: var(--r-sm); cursor: pointer; font: inherit; }
.fp-crumbs button:hover { background: var(--hover); color: var(--text); }
.fp-list { flex: 1; min-height: 160px; overflow: auto; border: 1px solid var(--line); border-radius: var(--r); background: var(--sunken); }
.fp-item { display: flex; align-items: center; gap: 8px; width: 100%; padding: 7px 10px; background: none; border: 0; border-bottom: 1px solid var(--line); color: var(--text); text-align: left; cursor: pointer; font: inherit; }
.fp-item:hover, .fp-item:focus-visible { background: var(--hover); outline: none; }
.fp-item.hidden-dir { color: var(--muted); }
.fp-item svg { flex: none; width: 15px; height: 15px; color: light-dark(#b7791f, #fbbf24); }
.fp-item span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.fp-empty { padding: 14px; color: var(--muted); }
.fp-foot { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.fp-foot .spacer { flex: 1; }
`;

const FOLDER_ICON = '<svg viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M1 3h5l2 2h7v8H1z"/></svg>';

function build() {
  if (!document.getElementById('fp-style')) {
    const style = document.createElement('style');
    style.id = 'fp-style';
    style.textContent = STYLE;
    document.head.append(style);
  }
  dialog = document.createElement('dialog');
  dialog.className = 'dialog fp-dialog';
  dialog.innerHTML = `
    <form method="dialog" autocomplete="off">
      <h3>Choose a folder <small class="muted">on the server</small></h3>
      <div class="fp-path"><input data-path spellcheck="false" aria-label="Folder" /><button type="button" class="btn small" data-go>Go</button></div>
      <div class="fp-crumbs" data-crumbs></div>
      <div class="fp-list" data-list role="listbox" aria-label="Folders"></div>
      <p class="form-error" data-error></p>
      <div class="fp-foot">
        <button type="button" class="btn small" data-up title="The folder above">Up</button>
        <button type="button" class="btn small" data-home>Home</button>
        <label class="check"><input type="checkbox" data-hidden /><span>Hidden folders</span></label>
        <span class="spacer"></span>
        <button type="button" class="btn" data-cancel>Cancel</button>
        <button type="button" class="btn primary" data-choose>Choose this folder</button>
      </div>
    </form>`;
  document.body.append(dialog);
  const q = (sel) => dialog.querySelector(sel);
  q('[data-go]').addEventListener('click', () => load(q('[data-path]').value));
  q('[data-path]').addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      load(q('[data-path]').value);
    }
  });
  q('[data-up]').addEventListener('click', () => state?.parent && load(state.parent));
  q('[data-home]').addEventListener('click', () => load(state?.home ?? ''));
  q('[data-hidden]').addEventListener('change', (e) => {
    if (state) state.hidden = e.target.checked;
    load(state?.path ?? '');
  });
  q('[data-list]').addEventListener('click', (e) => {
    const item = e.target.closest('[data-dir]');
    if (item) load(item.dataset.dir);
  });
  q('[data-crumbs]').addEventListener('click', (e) => {
    const b = e.target.closest('[data-dir]');
    if (b) load(b.dataset.dir);
  });
  q('[data-cancel]').addEventListener('click', () => finish(''));
  q('[data-choose]').addEventListener('click', () => finish(state?.path ?? ''));
  dialog.addEventListener('cancel', () => finish(''));
}

function finish(path) {
  const resolve = state?.resolve;
  if (state) state.resolve = null;
  if (dialog.open) dialog.close();
  resolve?.(path);
}

const join = (dir, name) => (dir.endsWith('/') ? `${dir}${name}` : `${dir}/${name}`);

async function load(path) {
  const q = (sel) => dialog.querySelector(sel);
  q('[data-error]').textContent = '';
  try {
    const params = new URLSearchParams({ path: path ?? '', hidden: state?.hidden ? '1' : '0' });
    const res = await fetch(`/api/browse-folder?${params}`);
    const data = await res.json().catch(() => null);
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    state = { ...state, ...data };
    q('[data-path]').value = data.path;
    q('[data-up]').disabled = !data.parent;
    const parts = data.path.split('/').filter(Boolean);
    q('[data-crumbs]').innerHTML =
      `<button type="button" data-dir="/">/</button>` +
      parts.map((p, i) => `<button type="button" data-dir="${escapeHtml(`/${parts.slice(0, i + 1).join('/')}`)}">${escapeHtml(p)}/</button>`).join('');
    q('[data-list]').innerHTML = data.folders.length
      ? data.folders
          .map((f) => `<button type="button" class="fp-item ${f.hidden ? 'hidden-dir' : ''}" role="option" data-dir="${escapeHtml(join(data.path, f.name))}">${FOLDER_ICON}<span>${escapeHtml(f.name)}</span></button>`)
          .join('')
      : '<div class="fp-empty">No folders in here.</div>';
    q('[data-list]').scrollTop = 0;
  } catch (err) {
    q('[data-error]').textContent = err.message;
  }
}

/** Lets the user pick a folder of the server. Resolves with its path, or '' when cancelled. */
export function pickFolder(initial = '') {
  if (!dialog) build();
  if (state?.resolve) finish('');
  return new Promise((resolve) => {
    state = { ...(state ?? {}), resolve };
    dialog.querySelector('[data-hidden]').checked = Boolean(state.hidden);
    dialog.showModal();
    load(initial);
  });
}

// The pages' old call (POST /api/browse-folder { initial } -> { path }) is answered by the picker above, so every
// "Browse..." button of the pages opens it without a change to them.
const realFetch = window.fetch.bind(window);
window.fetch = async (input, init = {}) => {
  const url = typeof input === 'string' ? input : input?.url ?? '';
  const method = String(init?.method ?? (typeof input === 'object' ? input.method : 'GET') ?? 'GET').toUpperCase();
  if (method === 'POST' && new URL(url, location.href).pathname === '/api/browse-folder') {
    let initial = '';
    try {
      initial = JSON.parse(init.body ?? '{}')?.initial ?? '';
    } catch {
      // no body: start in the home folder
    }
    const path = await pickFolder(initial);
    return new Response(JSON.stringify({ path }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  }
  return realFetch(input, init);
};
