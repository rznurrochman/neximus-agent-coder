// Shared pieces of the native app's own menus in the web (API client, Code, Debug, Quality, Redis & MongoDB,
// DevToys): requests, the jobs the server runs for them, and small DOM helpers. The dialog, the context menu and
// the clipboard are the SQL menu's (sql-api.js).
import { confirmAction, contextMenu, copyText, el, esc, openDialog, recall, remember, req } from './sql-api.js';
import { toast } from './ui.js';

export { confirmAction, contextMenu, copyText, el, esc, openDialog, recall, remember, req, toast };

export const get = (url) => req('GET', url);
export const post = (url, body = {}) => req('POST', url, body);
export const put = (url, body = {}) => req('PUT', url, body);
export const del = (url, body) => req('DELETE', url, body);

export const enc = encodeURIComponent;

// A function that runs `fn` `ms` after the last call.
export function debounce(fn, ms = 150) {
  let t = 0;
  return (...args) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...args), ms);
  };
}

// Whether a page's element is on screen (its menu shown): polling stops while it is not.
export const shown = (node) => !!node && node.isConnected && node.offsetParent !== null;

// Follows a job of the server (/api/dev/jobs): onOut(text) for each piece of output, onProgress(data) for its live
// data; resolves with { result, error, stopped } when it ends. stop() asks the server to stop it.
export function followJob(id, { onOut = () => {}, onProgress = () => {}, every = 350 } = {}) {
  let from = 0;
  let stopped = false;
  let lastProgress = '';
  const done = new Promise((resolve) => {
    const tick = async () => {
      try {
        const r = await get(`/api/dev/jobs/${enc(id)}?from=${from}`);
        if (r.out) onOut(r.out);
        from = r.next;
        const p = JSON.stringify(r.progress);
        if (p !== lastProgress) {
          lastProgress = p;
          if (r.progress != null) onProgress(r.progress);
        }
        if (r.done) return resolve({ result: r.result, error: r.error, stopped: r.stopped || stopped });
      } catch (err) {
        return resolve({ result: null, error: err.message, stopped });
      }
      setTimeout(tick, every);
    };
    tick();
  });
  return {
    done,
    stop: () => {
      stopped = true;
      return post(`/api/dev/jobs/${enc(id)}/stop`).catch(() => {});
    },
  };
}

// Saves text as a file of the browser.
export function saveText(name, text, type = 'text/plain') {
  const url = URL.createObjectURL(new Blob([text], { type: `${type};charset=utf-8` }));
  const a = el(`<a download="${esc(name)}" href="${url}" hidden></a>`);
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
}

// Starts the download of a URL of the server (a GET that answers with a file).
export function downloadUrl(url) {
  const a = el(`<a href="${esc(url)}" download hidden></a>`);
  document.body.append(a);
  a.click();
  a.remove();
}

// "3 h 05" / "42 min" (as the desktop's time tracking)
export function hm(ms) {
  const m = Math.round((ms || 0) / 60000);
  return m >= 60 ? `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, '0')}` : `${m} min`;
}

export const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;

// Asks for one line of text; resolves with it, or null.
export function promptText({ title, label = '', value = '', placeholder = '', okLabel = 'OK', hint = '' }) {
  return openDialog({
    title,
    html: `<label class="field"><span>${esc(label)}</span><input name="v" value="${esc(value)}" placeholder="${esc(placeholder)}" spellcheck="false" autocomplete="off" /></label>${hint ? `<p class="muted">${hint}</p>` : ''}`,
    buttons: [{ label: okLabel, value: 'ok', kind: 'primary' }],
    setup: (d) => d.querySelector('input').select(),
    submit: (_v, d) => d.querySelector('input').value,
  });
}

// A sidebar that folds behind a button on narrow screens: the button toggles data-side-open on the page.
export function wireNarrowSide(page, button) {
  button.addEventListener('click', () => page.toggleAttribute('data-side-open'));
}

// A folder of the server, picked in a dialog that walks the folders (/api/dev/dirs): resolves with its path or null.
export function pickFolder(start = '') {
  let path = start;
  return openDialog({
    title: 'Choose a folder',
    width: 'mid',
    html: `<div class="nx-row"><button type="button" class="btn tiny" data-up title="The folder above">↑</button><input data-path class="ac-grow" spellcheck="false" /><button type="button" class="btn tiny" data-go>Go</button></div><p class="muted" data-mark></p><div class="nx-dirlist" data-list></div>`,
    buttons: [{ label: 'Choose this folder', value: 'ok', kind: 'primary' }],
    setup: (d) => {
      const show = async (p) => {
        try {
          const r = await get(`/api/dev/dirs?path=${enc(p)}`);
          path = r.path;
          d.querySelector('[data-path]').value = r.path;
          d.querySelector('[data-up]').dataset.to = r.parent ?? '';
          d.querySelector('[data-mark]').textContent = r.project.length ? `A project: ${r.project.join(', ')}` : '';
          d.querySelector('[data-list]').innerHTML = r.dirs.length ? r.dirs.map((n) => `<button type="button" class="nx-item" data-dir="${esc(n)}"><span>▸ ${esc(n)}</span></button>`).join('') : '<p class="muted">No folder inside.</p>';
        } catch (err) {
          d.querySelector('[data-mark]').textContent = err.message;
        }
      };
      d.addEventListener('click', (e) => {
        const dir = e.target.closest('[data-dir]')?.dataset.dir;
        if (dir) show(`${path.replace(/\/$/, '')}/${dir}`);
        if (e.target.closest('[data-up]')?.dataset.to) show(e.target.closest('[data-up]').dataset.to);
        if (e.target.closest('[data-go]')) show(d.querySelector('[data-path]').value);
      });
      d.querySelector('[data-path]').addEventListener('keydown', (e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          show(e.target.value);
        }
      });
      show(start);
    },
    submit: (_v, d) => d.querySelector('[data-path]').value || path,
  });
}

// A terminal of a page (/ws/dev/term?id=KEY: what the server runs for it), in `host`: the view of terminal.js.
export async function mountTerm(host, key) {
  const { mountTerminal } = await import('./terminal.js');
  return mountTerminal(host, key, { endpoint: '/ws/dev/term', what: 'program' });
}
