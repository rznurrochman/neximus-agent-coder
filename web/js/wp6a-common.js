import { escapeHtml, toast } from './ui.js';

// Small helpers shared by the Remote Access, VPS, SSH help and Tools pages: dialogs made on the fly (these pages
// have no markup in index.html), copying (also on plain-HTTP pages, where navigator.clipboard is missing), files
// for the browser to save, and polling that stops when the page is hidden.

export const esc = escapeHtml;

/** As api() of api.js, but the error keeps the whole answer (err.data: a host key to confirm...). */
export async function apiFull(method, url, body) {
  const res = await fetch(url, { method, headers: body === undefined ? {} : { 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) {
    const err = new Error(data?.error || `${res.status} ${res.statusText}`);
    err.data = data;
    err.status = res.status;
    throw err;
  }
  return data;
}

/** A dialog with a form. `body` is HTML; the values of its named fields come back with the button pressed. */
export function formDialog({ title, body = '', buttons = [{ label: 'OK', value: 'ok', kind: 'primary' }], wide = false, cancel = 'Cancel', onOpen = null }) {
  const dialog = document.createElement('dialog');
  dialog.className = `dialog wp-dialog${wide ? ' wide' : ''}`;
  dialog.innerHTML = `<form method="dialog" autocomplete="off">
    <h3>${esc(title)}</h3>
    <div class="wp-dialog-body">${body}</div>
    <div class="dialog-actions">${cancel ? `<button type="button" class="btn" data-cancel>${esc(cancel)}</button>` : ''}${buttons
      .map((b) => `<button type="submit" class="btn ${b.kind ?? ''}" value="${esc(b.value)}">${esc(b.label)}</button>`)
      .join('')}</div>
  </form>`;
  document.body.append(dialog);
  const form = dialog.querySelector('form');
  dialog.querySelector('[data-cancel]')?.addEventListener('click', () => dialog.close(''));
  onOpen?.(form, dialog);
  dialog.showModal();
  form.querySelector('[autofocus]')?.focus();
  return new Promise((resolve) => {
    dialog.addEventListener(
      'close',
      () => {
        const button = dialog.returnValue;
        const values = {};
        for (const el of form.elements) {
          if (!el.name) continue;
          values[el.name] = el.type === 'checkbox' ? el.checked : el.value;
        }
        dialog.remove();
        resolve(button ? { button, values } : null);
      },
      { once: true },
    );
  });
}

/** Yes / no. */
export async function confirmBox(title, text, { ok = 'OK', danger = false } = {}) {
  const r = await formDialog({ title, body: `<p class="wp-dialog-text">${esc(text)}</p>`, buttons: [{ label: ok, value: 'yes', kind: danger ? 'danger confirm' : 'primary' }] });
  return r?.button === 'yes';
}

/** A dialog that only shows things (text, a command to copy). */
export function infoBox(title, body, { wide = false } = {}) {
  return formDialog({ title, body, wide, cancel: '', buttons: [{ label: 'Close', value: 'close', kind: 'primary' }], onOpen: wireCopy });
}

/** One text value. */
export async function askText(title, label, value = '', { password = false, placeholder = '', hint = '' } = {}) {
  const r = await formDialog({
    title,
    body: `<label class="field"><span>${esc(label)}</span><input name="v" type="${password ? 'password' : 'text'}" value="${esc(value)}" placeholder="${esc(placeholder)}" spellcheck="false" autofocus /></label>${hint ? `<p class="hint">${esc(hint)}</p>` : ''}`,
  });
  return r ? r.values.v : null;
}

/** Copies text (the clipboard API needs HTTPS; a hidden textarea works on plain HTTP too). */
export async function copyText(text, what = 'Copied') {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
    } else {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.append(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    toast(what, 'ok');
  } catch {
    toast('Could not copy: select the text and copy it yourself.', 'error');
  }
}

/** Buttons with data-copy="text" inside `root` copy their text. */
export function wireCopy(root) {
  root.addEventListener('click', (e) => {
    const b = e.target.closest('[data-copy]');
    if (!b) return;
    e.preventDefault();
    copyText(b.dataset.copy, b.dataset.copied || 'Copied');
  });
}

/** Saves a Blob as a file of the browser. */
export function saveBlob(name, blob) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
}

export const saveText = (name, text, type = 'text/plain') => saveBlob(name, new Blob([text], { type }));

/** A download from the API (GET, or POST with a JSON body): the file name comes from Content-Disposition. */
export async function fetchDownload(url, body = undefined, fallbackName = 'download') {
  const res = await fetch(url, body === undefined ? {} : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    throw new Error(data?.error || `${res.status} ${res.statusText}`);
  }
  const cd = res.headers.get('content-disposition') || '';
  const name = /filename="([^"]+)"/.exec(cd)?.[1] || fallbackName;
  saveBlob(name, await res.blob());
  return { name, headers: res.headers };
}

/** Reads a file the user picks (for imports). */
export function pickTextFile(accept = '.json,application/json') {
  return new Promise((resolve) => {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = accept;
    input.addEventListener('change', async () => resolve(input.files[0] ? await input.files[0].text() : null), { once: true });
    input.click();
  });
}

/** Calls `fn` every `ms` while `active()` says so (and the browser tab is visible). Returns a stop function. */
export function every(ms, fn, active = () => true) {
  let stopped = false;
  let timer = 0;
  const tick = async () => {
    if (stopped) return;
    if (active() && document.visibilityState === 'visible') {
      try {
        await fn();
      } catch {
        // the next tick tries again
      }
    }
    if (!stopped) timer = setTimeout(tick, ms);
  };
  timer = setTimeout(tick, ms);
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}

/** A tab bar (the .docker-tabs look). */
export const tabsHtml = (tabs, active, attr = 'data-tab') =>
  tabs.map(([key, label, badge]) => `<button type="button" class="dtab${key === active ? ' active' : ''}" ${attr}="${esc(key)}">${esc(label)}${badge ? ` <b>${esc(badge)}</b>` : ''}</button>`).join('');

/** A preformatted block. */
export const preHtml = (text, cls = '') => `<pre class="wp-pre ${cls}">${esc(text)}</pre>`;

export const fail = (err) => toast(err?.message || String(err), 'error');

/** Disables a button and shows `busy` on it while `work` runs. */
export async function busyButton(button, busy, work) {
  const old = button?.innerHTML;
  if (button) {
    button.disabled = true;
    button.textContent = busy;
  }
  try {
    return await work();
  } finally {
    if (button && button.isConnected) {
      button.disabled = false;
      button.innerHTML = old;
    }
  }
}

/** A folder of the server, picked in a small browser (the API's /api/local/list): the web replacement of the
 *  desktop app's folder dialog. Resolves to the path, or null. */
export function pickFolder(start = '', title = 'Choose a folder') {
  return new Promise((resolve) => {
    let current = start;
    let picked = null;
    const load = async (dialog, path) => {
      const list = dialog.querySelector('[data-list]');
      try {
        const r = await fetch(`/api/local/list?path=${encodeURIComponent(path)}`).then(async (x) => {
          const d = await x.json().catch(() => null);
          if (!x.ok) throw new Error(d?.error || x.statusText);
          return d;
        });
        current = r.path;
        dialog.querySelector('[name=path]').value = r.path;
        const dirs = r.entries.filter((e) => e.dir).sort((a, b) => a.name.localeCompare(b.name));
        list.innerHTML =
          (r.parent ? `<button type="button" class="wp-folder" data-go="${esc(r.parent)}">&#8593; ..</button>` : '') +
          dirs.map((d) => `<button type="button" class="wp-folder" data-go="${esc(`${r.path.replace(/\/$/, '')}/${d.name}`)}">&#128193; ${esc(d.name)}</button>`).join('') +
          (dirs.length ? '' : '<p class="muted">No folders here.</p>');
      } catch (err) {
        list.innerHTML = `<p class="wp-bad">${esc(err.message)}</p>`;
      }
    };
    formDialog({
      title,
      wide: true,
      body: `<div class="wp-row"><input name="path" spellcheck="false" value="${esc(start)}" /><button type="button" class="btn small" data-open>Open</button></div><div class="wp-folders" data-list></div>`,
      buttons: [{ label: 'Use this folder', value: 'use', kind: 'primary' }],
      onOpen: (form, dialog) => {
        dialog.addEventListener('click', (e) => {
          const go = e.target.closest('[data-go]');
          if (go) load(dialog, go.dataset.go);
          if (e.target.closest('[data-open]')) load(dialog, form.path.value);
        });
        form.path.addEventListener('keydown', (e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
            load(dialog, form.path.value);
          }
        });
        load(dialog, start);
      },
    }).then((r) => {
      picked = r ? r.values.path || current : null;
      resolve(picked);
    });
  });
}
