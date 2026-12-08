// Settings > Mobile app: pairing Neximus for Android with this server (a one-time code shown as a QR), the paired
// devices (each has its own key: rename, revoke) and the APK the server carries. Inside the app also the app's own
// settings: notifications per kind, the app lock, and disconnecting from the server. The endpoints are those of
// android/BRIEF.md; on a server without them the section says so and the rest of Settings is unaffected.
import { api } from './api.js';
import { confirmAction, promptText } from './devkit.js';
import { NOTIFY_KINDS, appInfo, downloadApp, getLockSettings, getNotifySettings, isApp, nativeInfo, putLockSettings, putNotifySettings, rememberLockSettings, rescan, unpair } from './native.js';
import { escapeHtml, formatBytes, toast } from './ui.js';

const $ = (id) => document.getElementById(id);
let info = null; // the app's /__native/info
let notify = null;
let lock = null;
let qrTimer = 0;

const when = (v) => {
  if (!v) return '';
  const d = new Date(typeof v === 'number' && v < 1e12 ? v * 1000 : v);
  return Number.isNaN(d.getTime()) ? String(v) : d.toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
};

// a server older than the app's API answers 404 ("No such call")
const missing = (e) => /^404\b|No such call/.test(e?.message ?? '');

// localhost and 127.x only work on this machine: a phone opening them reaches itself
function unreachable(origin) {
  try {
    const host = new URL(origin).hostname.replace(/^\[|\]$/g, '');
    return host === 'localhost' || host.endsWith('.localhost') || /^127\./.test(host) || host === '::1' || host === '0.0.0.0';
  } catch {
    return false;
  }
}

function syncOriginWarn() {
  $('mob-origin-warn').hidden = !unreachable($('mob-origin').value.trim());
}

function hideQr() {
  clearInterval(qrTimer);
  $('mob-qr').hidden = true;
  $('mob-qr-img').innerHTML = '';
  $('btn-mob-pair').textContent = 'Show the QR code';
}

async function showQr() {
  const err = $('mob-pair-error');
  err.textContent = '';
  const origin = $('mob-origin').value.trim().replace(/\/+$/, '');
  if (!/^https?:\/\/[^/\s]+$/i.test(origin)) {
    err.textContent = 'Type the address as http(s)://host or http(s)://host:port, without a path.';
    return;
  }
  const btn = $('btn-mob-pair');
  btn.disabled = true;
  try {
    const r = await api('POST', '/api/devices/pair-code', { origin });
    // the server's QR: dark modules in currentColor on a transparent background, so it follows the theme
    $('mob-qr-img').innerHTML = r.svg;
    $('mob-qr').hidden = false;
    btn.textContent = 'New code';
    const expires = typeof r.expires === 'number' && r.expires < 1e12 ? r.expires * 1000 : new Date(r.expires).getTime();
    const tick = () => {
      const left = Math.round((expires - Date.now()) / 1000);
      if (!(left > 0)) {
        $('mob-qr-expires').textContent = 'This code has expired: make a new one.';
        $('mob-qr-img').classList.add('expired');
        clearInterval(qrTimer);
        return;
      }
      $('mob-qr-expires').textContent = `For ${origin}. Valid ${left >= 60 ? `${Math.ceil(left / 60)} more minute${left > 60 ? 's' : ''}` : `${left} more seconds`}, for one phone.`;
    };
    $('mob-qr-img').classList.remove('expired');
    clearInterval(qrTimer);
    if (Number.isFinite(expires)) {
      tick();
      qrTimer = setInterval(tick, 1000);
    } else {
      $('mob-qr-expires').textContent = `For ${origin}. Valid 10 minutes, for one phone.`;
    }
  } catch (e) {
    hideQr();
    err.textContent = missing(e) ? 'This server cannot pair phones yet: update Neximus on the server.' : e.message;
  } finally {
    btn.disabled = false;
  }
}

async function loadDevices() {
  const box = $('mob-devices');
  let list;
  try {
    list = await api('GET', '/api/devices');
  } catch (e) {
    box.innerHTML = `<p class="muted">${missing(e) ? 'This server does not know paired devices yet: update Neximus on the server.' : escapeHtml(e.message)}</p>`;
    return;
  }
  if (!Array.isArray(list) || !list.length) {
    box.innerHTML = '<p class="muted">No phone is paired yet.</p>';
    return;
  }
  box.innerHTML = list
    .map(
      (d) => `<div class="mob-device" data-id="${escapeHtml(d.id)}">
        <div class="mob-device-main"><b>${escapeHtml(d.name || 'Phone')}</b>${d.current ? ' <span class="pill">this device</span>' : ''}
          <small class="muted">Paired ${escapeHtml(when(d.created))}${d.lastSeen ? ` · last seen ${escapeHtml(when(d.lastSeen))}` : ''}${d.lastIp ? ` from ${escapeHtml(d.lastIp)}` : ''}</small></div>
        <div class="mob-device-btns"><button type="button" class="btn small" data-dev="rename">Rename</button><button type="button" class="btn small danger" data-dev="revoke">Revoke</button></div>
      </div>`,
    )
    .join('');
  box.dataset.list = JSON.stringify(list.map((d) => ({ id: d.id, name: d.name, current: Boolean(d.current) })));
}

async function onDevice(e) {
  const b = e.target.closest('[data-dev]');
  if (!b) return;
  const id = b.closest('[data-id]').dataset.id;
  const dev = JSON.parse($('mob-devices').dataset.list || '[]').find((d) => d.id === id) ?? { id, name: '' };
  try {
    if (b.dataset.dev === 'rename') {
      const name = await promptText({ title: 'Rename the device', label: 'Name', value: dev.name, okLabel: 'Rename' });
      if (name == null || !name.trim() || name.trim() === dev.name) return;
      await api('PUT', `/api/devices/${encodeURIComponent(id)}`, { name: name.trim() });
    } else {
      const sure = await confirmAction({
        title: `Revoke ${dev.name || 'this device'}?`,
        html: `<p>Its key stops working at once: it gets no more notifications and has to be paired again.${dev.current ? ' <b>This is the device you use now</b>: the app goes back to its connect page.' : ''}</p>`,
        label: 'Revoke',
      });
      if (!sure) return;
      await api('DELETE', `/api/devices/${encodeURIComponent(id)}`);
      toast(`${dev.name || 'The device'} was revoked.`, 'ok');
    }
  } catch (err) {
    toast(err.message, 'error');
  }
  loadDevices();
}

function renderDownload(meta) {
  const a = meta?.android;
  $('mob-download').hidden = !a;
  if (!a) return;
  const size = a.size ? `, ${formatBytes(a.size)}` : '';
  $('mob-dl-text').textContent = isApp()
    ? `The server has Neximus for Android ${a.version}${size}. This app is ${appInfo()?.version ?? 'an unknown version'}.`
    : `Neximus for Android ${a.version}${size}. Open this page on the phone to download it there, or download it here and send it over.`;
}

// ---------- the app's own settings ----------

function renderNative() {
  const box = $('mob-native');
  box.hidden = false;
  $('mob-this').textContent = info ? `${info.server?.deviceName || 'This phone'}, paired with ${info.server?.url || 'this server'}. Neximus app ${info.version ?? ''}.` : 'This phone.';
  const kinds = notify?.kinds ?? {};
  $('mob-kinds').innerHTML = Object.entries(NOTIFY_KINDS)
    .map(([k, label]) => `<label class="mob-row mob-sub"><span>${escapeHtml(label)}</span><span class="switch"><input type="checkbox" data-kind="${k}" ${kinds[k] !== false ? 'checked' : ''} /><span class="track"></span></span></label>`)
    .join('');
  const n = $('mob-notify');
  n.querySelector('[data-notify=enabled]').checked = Boolean(notify?.enabled);
  n.querySelector('[data-notify=background]').checked = Boolean(notify?.background);
  for (const i of n.querySelectorAll('[data-kind], [data-notify=background]')) i.disabled = !notify?.enabled;
  n.classList.toggle('off', !notify?.enabled);
  const l = $('mob-lock');
  l.querySelector('[data-lock=appLock]').checked = Boolean(lock?.appLock);
  l.querySelector('[data-lock=vaultBiometric]').checked = Boolean(lock?.vaultBiometric);
  const after = l.querySelector('[data-lock=lockAfterSeconds]');
  after.value = String(lock?.lockAfterSeconds ?? 0);
  after.disabled = !lock?.appLock;
}

async function loadNative() {
  $('mob-native-error').textContent = '';
  try {
    [info, notify, lock] = await Promise.all([nativeInfo(), getNotifySettings(), getLockSettings()]);
    rememberLockSettings(lock);
  } catch (e) {
    $('mob-native-error').textContent = e.message;
  }
  renderNative();
  // a phone shows the address it opens: the same one the next phone needs
  if (info?.server?.url && !$('mob-origin').dataset.typed) {
    $('mob-origin').value = info.server.url.replace(/\/+$/, '');
    syncOriginWarn();
  }
}

async function saveNotify() {
  const n = $('mob-notify');
  const next = {
    enabled: n.querySelector('[data-notify=enabled]').checked,
    background: n.querySelector('[data-notify=background]').checked,
    kinds: Object.fromEntries(Object.keys(NOTIFY_KINDS).map((k) => [k, n.querySelector(`[data-kind="${k}"]`)?.checked !== false])),
  };
  $('mob-native-error').textContent = '';
  try {
    await putNotifySettings(next);
    notify = next;
  } catch (e) {
    $('mob-native-error').textContent = e.message;
  }
  renderNative();
}

async function saveLock() {
  const l = $('mob-lock');
  const next = {
    appLock: l.querySelector('[data-lock=appLock]').checked,
    lockAfterSeconds: Number(l.querySelector('[data-lock=lockAfterSeconds]').value) || 0,
    vaultBiometric: l.querySelector('[data-lock=vaultBiometric]').checked,
  };
  $('mob-native-error').textContent = '';
  try {
    await putLockSettings(next);
    lock = next;
    rememberLockSettings(lock);
  } catch (e) {
    $('mob-native-error').textContent = e.message;
  }
  renderNative();
}

async function disconnect() {
  const sure = await confirmAction({
    title: 'Disconnect from this server?',
    html: '<p>The app forgets this server and its key, and goes back to its connect page. The agents keep running on the server. To use it again, pair the phone again.</p>',
    label: 'Disconnect',
  });
  if (!sure) return;
  try {
    // the server revokes the key too, so a lost phone's key cannot come back
    if (info?.server?.deviceId) await api('DELETE', `/api/devices/${encodeURIComponent(info.server.deviceId)}`).catch(() => null);
    await unpair();
  } catch (e) {
    $('mob-native-error').textContent = e.message;
  }
}

// ---------- wiring ----------

async function open() {
  $('mob-pair-error').textContent = '';
  if (!$('mob-origin').dataset.typed) $('mob-origin').value = location.origin;
  syncOriginWarn();
  hideQr();
  loadDevices();
  if (isApp()) loadNative();
  try {
    renderDownload(await api('GET', '/api/meta'));
  } catch {
    renderDownload(null);
  }
}

$('btn-settings').addEventListener('click', open);
$('settings-dialog').addEventListener('close', hideQr);
$('mob-origin').addEventListener('input', () => {
  $('mob-origin').dataset.typed = '1';
  syncOriginWarn();
  if (!$('mob-qr').hidden) $('btn-mob-pair').textContent = 'Show the QR code for this address';
});
$('mob-origin').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') {
    e.preventDefault();
    showQr();
  }
});
$('btn-mob-pair').addEventListener('click', showQr);
$('mob-devices').addEventListener('click', onDevice);
$('btn-mob-download').addEventListener('click', () => downloadApp());
$('mob-notify').addEventListener('change', (e) => {
  e.stopPropagation();
  saveNotify();
});
$('mob-lock').addEventListener('change', (e) => {
  e.stopPropagation();
  saveLock();
});
$('btn-mob-unpair').addEventListener('click', disconnect);
$('btn-mob-rescan').addEventListener('click', () => rescan().catch((e) => { $('mob-native-error').textContent = e.message; }));
