// The bridge to the Android app (android/BRIEF.md, "The native bridge"). The app's local proxy serves this web UI
// and injects window.NEXIMUS_APP before the first script; its /__native/* endpoints reach the phone: biometrics,
// notification and lock settings, shared content and tapped notifications. In a browser NEXIMUS_APP is undefined:
// every function here then does nothing, and the pages keep their native parts hidden.
import { toast } from './ui.js';

const APP = window.NEXIMUS_APP && typeof window.NEXIMUS_APP === 'object' ? window.NEXIMUS_APP : null;

export const isApp = () => APP !== null;
export const appInfo = () => APP;
// a touch screen: the terminals get their extra key row (in the app too, whatever the pointer)
export const isTouch = () => APP !== null || matchMedia('(pointer: coarse)').matches;

if (APP) document.documentElement.dataset.app = APP.platform || 'app';

async function call(method, path, body) {
  const res = await fetch(`/__native/${path}`, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
  return data;
}

// an endpoint of the app; outside it, a plain refusal
const native = (method, path, body) => (APP ? call(method, path, body) : Promise.reject(new Error('Only in the Neximus app.')));

// {platform, version, versionCode, apiVersion, server: {url, deviceId, deviceName}}
export const nativeInfo = () => native('GET', 'info');

// The fingerprint / face prompt (device PIN as a fallback): {ok: true} or {ok: false, error}. Outside the app there
// is nothing to ask, so it passes.
export async function biometric(reason) {
  if (!APP) return { ok: true };
  try {
    const r = await call('POST', 'biometric', { reason });
    return r?.ok ? { ok: true } : { ok: false, error: r?.error || 'Not confirmed.' };
  } catch (err) {
    return { ok: false, error: err.message };
  }
}

export const NOTIFY_KINDS = {
  'agent.waiting': 'An agent waits for you',
  'agent.exited': 'An agent stopped on its own',
  'agent.limit': 'An account hit its usage limit',
  'vault.request': 'An agent asks the Vault',
  guard: 'Guard events',
  monitor: 'Monitor alerts',
  publish: 'Publish flow notifications',
  tasks: 'Background tasks finished / failed',
};

export const getNotifySettings = () => native('GET', 'notify-settings');
export const putNotifySettings = (s) => native('PUT', 'notify-settings', s);
export const getLockSettings = () => native('GET', 'lock-settings');
export const putLockSettings = (s) => native('PUT', 'lock-settings', s);
export const openExternal = (url) => native('POST', 'open-external', { url: new URL(url, location.origin).href });
export const unpair = () => native('POST', 'unpair');
// the app's connect page, to scan a new QR of this server (a new address) while staying paired
export const rescan = () => native('POST', 'rescan');
export const shareFileUrl = (id, index) => `/__native/share/${encodeURIComponent(id)}/${encodeURIComponent(index)}`;
export const shareDone = (id) => native('POST', `share/${encodeURIComponent(id)}/done`).catch(() => null);

// The lock settings are read once and kept: the Vault asks them before every reveal and copy.
let lockCache = null;
export async function lockSettings({ fresh = false } = {}) {
  if (!APP) return null;
  if (!lockCache || fresh) lockCache = await getLockSettings().catch(() => lockCache);
  return lockCache;
}
export function rememberLockSettings(s) {
  lockCache = s;
}

// Before a Vault value is shown or copied: in the app with "biometric before Vault" on, the phone asks for the
// fingerprint first. True when it may go on.
export async function vaultUnlock(what) {
  if (!APP) return true;
  const s = await lockSettings();
  if (!s?.vaultBiometric) return true;
  const r = await biometric(what);
  if (!r.ok) toast(r.error ? `Not unlocked: ${r.error}` : 'Not unlocked.', 'warn');
  return r.ok;
}

// ---------- the events of the app (/__native/events, SSE) ----------
// open: a notification was tapped; share: something was shared to the app (sent again on each connect until it is
// done); resume: the app came back to the front. An event that arrives before its page listens waits for it.

const handlers = { open: [], share: [], resume: [] };
const queued = { open: [], share: [], resume: [] };
let source = null;

function deliver(type, data) {
  if (!handlers[type].length) {
    queued[type].push(data);
    return;
  }
  for (const h of handlers[type]) {
    try {
      h(data);
    } catch (err) {
      console.error(err);
    }
  }
}

function listen() {
  if (!APP || source) return;
  source = new EventSource('/__native/events');
  for (const type of Object.keys(handlers)) {
    source.addEventListener(type, (e) => {
      // "open" is also EventSource's own event when the stream connects: that one carries no data
      if (!(e instanceof MessageEvent) || !e.data) return;
      let data = {};
      try {
        data = JSON.parse(e.data);
      } catch {
        return;
      }
      deliver(type, data);
    });
  }
}

function on(type, handler) {
  handlers[type].push(handler);
  listen();
  for (const data of queued[type].splice(0)) handler(data);
}

export const onNativeOpen = (handler) => on('open', handler);
export const onNativeShare = (handler) => on('share', handler);
export const onNativeResume = (handler) => on('resume', handler);

// ---------- the version of the app and of the server ----------

// In the app: a banner when the web UI it carries and the server's API do not match, or when the server offers a
// newer app. "Download" asks the server for a one-time link and opens it in the system browser (Android installs
// the APK from there).
export function checkCompatibility(meta) {
  if (!APP || !meta) return;
  const server = Number(meta.apiVersion);
  const mine = Number(APP.apiVersion);
  const android = meta.android ?? null;
  let text = '';
  let download = false;
  if (server && mine && server > mine) {
    text = `This app is older than the Neximus server (API ${mine}, the server speaks ${server}): some pages may not work. Update the app.`;
    download = Boolean(android);
  } else if (server && mine && server < mine) {
    text = `The Neximus server is older than this app (API ${server}, the app speaks ${mine}): some pages may not work. Update the server.`;
  } else if (!server && mine) {
    text = 'The Neximus server is older than this app: some pages may not work. Update the server.';
  } else if (android && Number(android.versionCode) > Number(APP.versionCode || 0)) {
    text = `A newer app is on the server: Neximus ${android.version}.`;
    download = true;
  }
  const key = `neximus.compatDismissed:${text}`;
  try {
    if (!text || sessionStorage.getItem(key)) return;
  } catch {
    if (!text) return;
  }
  document.getElementById('compat-banner')?.remove();
  const bar = document.createElement('div');
  bar.className = 'compat-banner';
  bar.id = 'compat-banner';
  bar.setAttribute('role', 'status');
  bar.innerHTML = `<span class="compat-text"></span>${download ? '<button type="button" class="btn small primary" data-compat="download">Download</button>' : ''}<button type="button" class="btn small icon" data-compat="close" aria-label="Dismiss" title="Dismiss">✕</button>`;
  bar.querySelector('.compat-text').textContent = text;
  bar.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-compat]');
    if (!b) return;
    if (b.dataset.compat === 'download') {
      b.disabled = true;
      try {
        await downloadApp();
      } finally {
        b.disabled = false;
      }
      return;
    }
    try {
      sessionStorage.setItem(key, '1');
    } catch {
      // shown again on the next start
    }
    bar.remove();
  });
  const shell = document.getElementById('shell');
  if (shell) shell.prepend(bar);
  else document.body.prepend(bar);
}

// The APK of the server: in the app through a one-time link in the system browser, in a browser as a download.
export async function downloadApp() {
  try {
    if (APP) {
      const res = await fetch('/api/devices/download-link', { method: 'POST' });
      const data = await res.json().catch(() => null);
      if (!res.ok) throw new Error(data?.error || `${res.status} ${res.statusText}`);
      await openExternal(data.url);
      toast('The download opens in the browser: install it from there.', 'ok');
    } else {
      location.href = '/download/neximus-android.apk';
    }
  } catch (err) {
    toast(`Could not get the app: ${err.message}`, 'error');
  }
}
