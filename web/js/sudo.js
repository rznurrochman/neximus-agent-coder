import { ask } from './files.js';
import { escapeHtml } from './ui.js';

// Root on the machine Neximus runs on (Linux). Neximus runs as a normal user; the few things that need root go
// through sudo, whose password is typed here once and kept in the Neximus server's memory only.

let status = { user: '', root: false, hasSudo: false, sudoTyped: false };
const listeners = new Set();

export const localStatus = () => status;
export const onLocalStatus = (fn) => listeners.add(fn);

export function setLocalStatus(next) {
  status = { ...status, ...next };
  for (const fn of listeners) fn(status);
}

// Asks for the sudo password until it is right or the dialog is cancelled.
export async function askLocalSudo(message) {
  let note = message;
  for (;;) {
    const r = await ask({
      title: 'sudo password',
      html: `<p>${escapeHtml(note)}</p><p class="muted">The Neximus server keeps it in memory only, until you make it forget (Settings) or it stops. It is never saved.</p>`,
      input: { label: `Password of ${status.user || 'your user'} on this machine`, password: true },
      buttons: [{ label: 'OK', value: 'ok', kind: 'primary' }],
    });
    if (!r) return false;
    const res = await fetch('/api/local/sudo', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ password: r.value }) });
    const data = await res.json().catch(() => null);
    if (res.ok) {
      setLocalStatus(data);
      return true;
    }
    note = data?.error || `${res.status} ${res.statusText}`;
  }
}

// Like api(), for requests that may need root on this machine: when the server answers "needs sudo", the password
// is asked for and the request sent again.
export async function apiSudo(method, url, body) {
  for (let attempt = 0; ; attempt++) {
    const res = await fetch(url, {
      method,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const data = res.status === 204 ? null : await res.json().catch(() => null);
    if (res.status === 403 && data?.needsSudo && attempt < 3) {
      if (await askLocalSudo(data.error)) continue;
      throw new Error('Cancelled: this needs root.');
    }
    if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
    return data;
  }
}
