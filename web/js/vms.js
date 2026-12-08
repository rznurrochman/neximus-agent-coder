import { api, wsUrl } from './api.js';
import { confirmHostKey } from './files.js';
import { mountTerminal } from './terminal.js';
import { escapeHtml, formatBytes, toast } from './ui.js';
import { mountAvd } from './vms-avd.js';
import { createBulk } from './bulk.js';

// The Virtual machines page (the desktop app's Virtual machines menu, src/views/vms.rs): the VMs Neximus runs with
// QEMU and the libvirt domains, on the Neximus server or on a saved SSH server. The list on the left, the VM shown
// on the right in tabs: overview and live graphs, its screen (noVNC over /ws/vms/screen), its serial console and SSH
// (a terminal), disks, CD, snapshots and USB, network and shared folders, settings. New VM and Templates are
// dialogs; long work (a start, a clone, a template download) runs on the server and shows in the list.
//
// A switch on top swaps the whole body for the Android (AVD) tab (vms-avd.js), which works on the Neximus server only.
//
// mountVms(container) renders the page into the container and returns { show, hide } (polling only while shown).

const POLL_MS = 2000;
const TABS = [
  ['overview', 'Overview'],
  ['display', 'Display'],
  ['console', 'Console'],
  ['storage', 'Storage'],
  ['network', 'Network'],
  ['settings', 'Settings'],
];

const recall = (k, d = null) => {
  try {
    return localStorage.getItem(k) ?? d;
  } catch {
    return d;
  }
};
const remember = (k, v) => {
  try {
    if (v == null) localStorage.removeItem(k);
    else localStorage.setItem(k, v);
  } catch {
    // not remembered
  }
};
const esc = escapeHtml;
const rate = (v) => `${formatBytes(Math.max(0, Math.round(v || 0)))}/s`;
const gib = (mib) => (mib >= 1024 ? `${(mib / 1024).toFixed(mib % 1024 ? 1 : 0)} GiB` : `${mib} MiB`);
const shortPath = (p) => String(p ?? '').replace(/^\/home\/[^/]+/, '~');

// ---------- a dialog of this page ----------

// The dialogs of the VMs, Kubernetes and Guard pages (k8s.js and guard.js import them from here). A dialog opened
// from another one (the file picker of the New VM form) stacks on it: one element each.
const dialogs = [];
export function dialog({ title, body, ok = 'OK', danger = false, wide = false, onOpen = null, validate = null }) {
  let d = dialogs.find((x) => !x.open);
  if (!d) {
    d = document.createElement('dialog');
    d.className = 'dialog nxi-dialog';
    document.body.append(d);
    dialogs.push(d);
  }
  d.classList.toggle('wide', wide);
  d.innerHTML = `<form method="dialog" autocomplete="off"><h3>${esc(title)}</h3><div class="nxi-dbody">${body}</div><p class="form-error" data-err></p><div class="dialog-actions">${
    ok ? `<button class="btn ${danger ? 'danger' : 'primary'}" value="ok">${esc(ok)}</button>` : ''
  }<button class="btn" value="" type="button" data-cancel>${ok ? 'Cancel' : 'Close'}</button></div></form>`;
  const form = d.querySelector('form');
  return new Promise((resolve) => {
    const finish = (v) => {
      d.close();
      resolve(v);
    };
    d.querySelector('[data-cancel]').onclick = () => finish(null);
    d.oncancel = (e) => {
      e.preventDefault();
      finish(null);
    };
    form.onsubmit = async (e) => {
      e.preventDefault();
      if (e.submitter?.value !== 'ok') return;
      const values = Object.fromEntries(new FormData(form));
      for (const cb of form.querySelectorAll('input[type=checkbox][name]')) values[cb.name] = cb.checked;
      if (validate) {
        const err = await validate(values, form);
        if (err) {
          form.querySelector('[data-err]').textContent = err;
          return;
        }
      }
      finish(values);
    };
    d.showModal();
    onOpen?.(form);
  });
}

export const confirmDo = (title, text, ok = 'OK', danger = true) => dialog({ title, body: `<p class="nxi-text">${esc(text)}</p>`, ok, danger }).then((v) => v !== null);
export const prompt = (title, label, value = '', hint = '') =>
  dialog({ title, body: `<label class="field"><span>${esc(label)}</span><input name="v" value="${esc(value)}" spellcheck="false" /></label>${hint ? `<p class="muted nxi-text">${esc(hint)}</p>` : ''}`, onOpen: (f) => f.v.select() }).then((v) => (v === null ? null : v.v.trim()));

// ---------- a line chart (SVG; colours from the page's CSS) ----------

export function chart(series, { max = null, format = (v) => String(Math.round(v)) } = {}) {
  const n = Math.max(2, ...series.map((s) => s.values.length));
  const top = max ?? Math.max(1, ...series.flatMap((s) => s.values)) * 1.15;
  const lines = series
    .map((s) => {
      if (s.values.length < 2) return '';
      const off = n - s.values.length;
      const d = s.values.map((v, i) => `${(((i + off) / (n - 1)) * 100).toFixed(2)},${(39 - (Math.min(top, Math.max(0, v)) / top) * 38).toFixed(2)}`).join(' ');
      return `<polyline class="nxi-area ${s.cls}" points="${(off / (n - 1)) * 100},40 ${d} 100,40"/><polyline class="nxi-line ${s.cls}" points="${d}"/>`;
    })
    .join('');
  const legend = series.map((s) => `<span class="nxi-key ${s.cls}">${esc(s.label)}${s.now != null ? ` <b>${esc(s.now)}</b>` : ''}</span>`).join('');
  return `<div class="nxi-chart"><div class="nxi-legend">${legend}<span class="spacer"></span><span class="muted">max ${esc(format(top))}</span></div><svg viewBox="0 0 100 40" preserveAspectRatio="none"><line class="nxi-grid" x1="0" y1="10" x2="100" y2="10"/><line class="nxi-grid" x1="0" y1="20" x2="100" y2="20"/><line class="nxi-grid" x1="0" y1="30" x2="100" y2="30"/>${lines}</svg></div>`;
}

// a toast with an Undo button (8 s)
export function undoToast(text, undo) {
  const el = document.createElement('div');
  el.className = 'toast ok nxi-undo';
  el.innerHTML = `${esc(text)} <button class="btn tiny">Undo</button>`;
  el.querySelector('button').onclick = () => {
    el.remove();
    undo();
  };
  document.getElementById('toasts')?.append(el);
  setTimeout(() => el.remove(), 8000);
}

// ---------- the page ----------

export function mountVms(root) {
  root.classList.add('nxi-page', 'vm-page');
  root.innerHTML = `
    <nav class="vm-modes" role="tablist" aria-label="Virtual machines or Android emulators">
      <button class="vm-mode" data-mode="vms" role="tab">Virtual machines</button>
      <button class="vm-mode" data-mode="avd" role="tab">Android (AVD)</button>
    </nav>
    <section class="docker-main vm-main">
      <div class="files-bar docker-bar vm-bar">
        <span class="type-dot" data-r="dot"></span>
        <select data-r="host" title="Where the VMs run: the Neximus server or a saved SSH server"></select>
        <span class="status-text" data-r="status"></span>
        <button class="btn small primary" data-act="connect" hidden>Connect</button>
        <button class="btn small" data-act="refresh" title="Refresh (and look again for QEMU, libvirt and the tools)">&#8635;</button>
        <code class="muted ellipsis" data-r="info"></code>
      </div>
      <details class="linux-note vm-missing" data-r="missing" hidden><summary data-r="missing-sum"></summary><div data-r="missing-text"></div></details>
      <div class="vm-split" data-r="split">
        <aside class="vm-side">
          <div class="vm-side-head"><b>Virtual machines</b> <span class="muted" data-r="count"></span></div>
          <div class="vm-side-tools">
            <button class="btn small primary" data-act="new">+ New VM</button>
            <button class="btn small" data-act="templates" title="Ubuntu, Debian, Arch, Fedora cloud images, ready to boot">Templates</button>
            <button class="btn small" data-act="import" title="A VM for a disk image you already have">Add existing disk…</button>
          </div>
          <input type="search" data-r="search" placeholder="Search name, OS, state…" spellcheck="false" autocomplete="off" />
          <div class="vm-jobs" data-r="jobs"></div>
          <div class="bulk-bar" data-r="bulk"></div>
          <div class="vm-list" data-r="list"></div>
        </aside>
        <section class="vm-detail" data-r="detail">
          <div class="vm-empty muted" data-r="empty">Choose a VM, or make one: + New VM, or a template.</div>
          <div class="vm-shown" data-r="shown" hidden>
            <div class="vm-head">
              <button class="btn small vm-back" data-act="back" title="Back to the list">&#8592;</button>
              <span class="vm-dot" data-r="d-dot"></span>
              <b class="vm-name" data-r="d-name"></b>
              <span class="vm-state" data-r="d-state"></span>
              <span class="chip" data-r="d-backend"></span>
              <code class="muted ellipsis" data-r="d-sub"></code>
            </div>
            <div class="vm-actions" data-r="d-actions"></div>
            <nav class="docker-tabs vm-tabs" data-r="tabs">${TABS.map(([k, l]) => `<button class="dtab" data-tab="${k}">${l}</button>`).join('')}</nav>
            <div class="vm-tab" data-r="tab"></div>
          </div>
        </section>
      </div>
    </section>
    <section class="docker-main" data-r="avd" hidden></section>`;
  const $ = (name) => root.querySelector(`[data-r="${name}"]`);
  // the Android (AVD) body: its own markup, events and polling
  const avd = mountAvd($('avd'));
  queueMicrotask(() => vmBulk.attach($('list'), $('bulk')));
  let mode = recall('neximus.vmsMode') === 'avd' ? 'avd' : 'vms';

  let hosts = [];
  let hostId = recall('neximus.vmsHost', '');
  let data = null; // the last answer of /api/vms
  let selected = recall('neximus.vmsSelected');
  let tab = TABS.some((t) => t[0] === recall('neximus.vmsTab')) ? recall('neximus.vmsTab') : 'overview';
  let query = '';
  let shown = false;
  let timer = 0;
  let detailOpen = false;
  let focusMode = false;
  let loading = false;
  let connecting = false;
  const seenDone = new Map(); // "host|key" -> the time of the last end of work shown
  let seeded = false;
  const local = { busy: new Map() }; // ops sent, until the list says busy
  let tabSig = '';
  let screen = null; // { key, rfb, fit }
  let term = null; // { id, view }
  const narrowMq = matchMedia('(max-width: 700px)');

  const item = (key = selected) => data?.vms.find((v) => v.key === key) ?? null;
  const host = () => data?.host ?? hosts.find((h) => h.id === hostId) ?? null;

  // ---------- bulk: Start / Shut down / Delete the selected VMs, each through /api/vms/op (and its checks) ----------

  /// Runs an op and waits for the end of its work (the server runs it in the background): its message, or throws.
  async function opAndWait(v, name, extra = {}) {
    const before = v.done?.at ?? 0;
    const r = await api('POST', '/api/vms/op', { host: hostId, key: v.key, op: name, ...extra });
    if (!r.busy) return r.message ?? '';
    for (let i = 0; i < 1800; i++) {
      await new Promise((res) => setTimeout(res, 700));
      const next = await api('GET', `/api/vms?host=${encodeURIComponent(hostId)}`);
      const now = next.vms.find((x) => x.key === v.key);
      if (!now) return r.message ?? '';
      if (now.busy) continue;
      if (now.done && now.done.at !== before) {
        if (now.done.ok) return now.done.message ?? '';
        throw new Error(now.done.message || 'It failed.');
      }
      if (i > 6) return '';
    }
    throw new Error('Still busy after 20 minutes: see the list.');
  }
  const vmBulk = createBulk({
    one: 'VM',
    many: 'VMs',
    redraw: () => renderList(),
    done: () => {
      if (selected && !item(selected)) selected = null;
      poll();
    },
    actions: [
      {
        name: 'start',
        label: 'Start',
        verb: 'Starting',
        applies: (k) => {
          const v = item(k);
          if (!v) return 'gone';
          if (v.paused) return 'paused: use Resume';
          return v.running ? 'already running' : true;
        },
        detail: (k) => item(k)?.backend ?? null,
        run: (k) => opAndWait(item(k), 'start'),
      },
      {
        name: 'stop',
        label: 'Shut down',
        verb: 'Shutting down',
        options: [{ key: 'force', label: 'Force stop: pull the plug (what the guests did not save is lost)', default: false, tip: 'Without it, the guests are asked to shut down (ACPI)' }],
        applies: (k, o) => {
          const v = item(k);
          if (!v) return 'gone';
          if (!v.running && !v.paused) return 'not running';
          return v.paused && !o.force ? 'paused: it cannot shut down (tick Force stop)' : true;
        },
        warn: (k, o) => (o.force ? 'pulled: unsaved work in the guest is lost' : null),
        run: (k, o) => opAndWait(item(k), o.force ? 'force' : 'shutdown'),
      },
      {
        name: 'delete',
        label: 'Delete',
        verb: 'Deleting',
        danger: true,
        subtitle: 'The VMs, their UEFI variables, TPM state and logs are removed; libvirt domains are undefined.',
        options: [{ key: 'keep', label: 'Keep the disk images (libvirt: its storage volumes)', default: true, tip: 'As the single Delete: untick to delete the disks too' }],
        applies: (k) => {
          const v = item(k);
          if (!v) return 'gone';
          return v.running || v.paused ? 'running: shut it down first' : true;
        },
        warn: (k, o) => {
          const v = item(k);
          if (!v || o.keep) return null;
          if (v.kind !== 'nx') return 'its storage volumes are removed too (virsh undefine --remove-all-storage)';
          const d = v.def?.disks ?? [];
          return d.length ? `its disk image${d.length > 1 ? 's go' : ' goes'} too: ${d.map((x) => shortPath(x.path)).join(', ')}` : null;
        },
        detail: (k) => (item(k)?.kind === 'nx' ? `${item(k).def?.disks.length ?? 0} disk(s)` : 'libvirt'),
        run: (k, o) => opAndWait(item(k), 'delete', { keep: !!o.keep }),
      },
    ],
  });

  // ---------- hosts ----------

  async function loadHosts() {
    try {
      hosts = (await api('GET', '/api/vms/hosts')).hosts;
    } catch (e) {
      toast(e.message, 'error');
    }
    if (!hosts.some((h) => h.id === hostId)) hostId = '';
    renderHostPicker();
  }

  function renderHostPicker() {
    $('host').innerHTML = hosts.map((h) => `<option value="${esc(h.id)}" ${h.id === hostId ? 'selected' : ''}>${esc(h.local ? 'This machine (the Neximus server)' : `${h.name}  (${h.target})${h.connected ? '  ●' : ''}`)}</option>`).join('');
  }

  function selectHost(id) {
    if (id === hostId) return;
    closeScreen();
    closeTerm();
    hostId = id;
    remember('neximus.vmsHost', id);
    data = null;
    selected = null;
    seeded = false;
    render();
    poll();
  }

  async function connect(trustHostKey) {
    if (connecting) return;
    connecting = true;
    render();
    try {
      const res = await fetch(`/api/vms/hosts/${encodeURIComponent(hostId)}/connect`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ trustHostKey }) });
      const body = await res.json().catch(() => null);
      if (res.status === 409 && body?.hostKey) {
        connecting = false;
        if (await confirmHostKey(hosts.find((h) => h.id === hostId), body.hostKey)) return connect(body.hostKey.fingerprint);
        return;
      }
      if (!res.ok) throw new Error(body?.error || `${res.status} ${res.statusText}`);
      toast(body.message, 'ok');
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      connecting = false;
      await loadHosts();
      poll();
    }
  }

  async function disconnect() {
    closeScreen();
    closeTerm();
    await api('POST', `/api/vms/hosts/${encodeURIComponent(hostId)}/disconnect`).catch((e) => toast(e.message, 'error'));
    await loadHosts();
    poll();
  }

  // ---------- polling ----------

  async function poll() {
    clearTimeout(timer);
    if (!shown) return;
    if (loading) return void (timer = setTimeout(poll, POLL_MS));
    loading = true;
    try {
      const sel = selected ? `&sel=${encodeURIComponent(selected)}` : '';
      const next = await api('GET', `/api/vms?host=${encodeURIComponent(hostId)}${sel}`);
      if (next.host.id === hostId) {
        data = next;
        announce();
        render();
      }
    } catch (e) {
      if (!data) {
        $('status').textContent = e.message;
      }
    } finally {
      loading = false;
      if (shown) timer = setTimeout(poll, POLL_MS);
    }
  }

  // the end of work done on the server: a toast once
  function announce() {
    for (const v of data.vms) {
      const k = `${hostId}|${v.key}`;
      if (v.busy) local.busy.delete(k);
      if (!v.done) continue;
      if (seeded && seenDone.get(k) !== v.done.at) {
        if (v.done.message || !v.done.ok) toast(v.done.message || 'Failed', v.done.ok ? 'ok' : 'error');
        if (v.key === selected) tabSig = '';
      }
      seenDone.set(k, v.done.at);
    }
    for (const j of data.jobs) {
      const k = `job|${j.id}`;
      const state = j.error ? 'error' : j.done ? 'done' : '';
      if (seeded && state && seenDone.get(k) !== state) {
        toast(j.error ? j.error : `${j.title}: ${j.text}`, j.error ? 'error' : 'ok');
        if (j.done && j.key) select(j.key);
      }
      seenDone.set(k, state);
    }
    seeded = true;
  }

  // ---------- rendering ----------

  function stateClass(v) {
    if (v.busy || local.busy.has(`${hostId}|${v.key}`)) return 'busy';
    if (v.paused) return 'paused';
    return v.running ? 'running' : 'stopped';
  }

  function render() {
    renderBar();
    renderList();
    renderDetail();
    applyStack();
  }

  function renderBar() {
    const h = host();
    const connected = h?.connected ?? hostId === '';
    $('dot').style.setProperty('--c', hostId === '' ? 'var(--accent)' : hosts.find((x) => x.id === hostId)?.color || 'var(--muted)');
    const status = connecting ? 'connecting…' : (data?.host.status ?? (connected ? 'loading…' : 'not connected'));
    const st = $('status');
    st.textContent = status;
    st.dataset.tone = status === 'ready' ? 'good' : status.includes('error') ? 'bad' : 'muted';
    const btn = root.querySelector('[data-act=connect]');
    btn.hidden = hostId === '';
    btn.textContent = connected ? 'Disconnect' : 'Connect';
    btn.classList.toggle('primary', !connected);
    btn.disabled = connecting;
    $('info').textContent = data?.host.info ?? '';
    const missing = data?.host.missing ?? [];
    $('missing').hidden = !missing.length;
    // what the host lacks: folded once QEMU itself is there (the rest only limits some features)
    const sum = !data?.host.qemu && data?.host.connected ? missing[0] : `${missing.length} note${missing.length === 1 ? '' : 's'} about this host: tools that are missing`;
    if ($('missing-sum').textContent !== sum) {
      $('missing-sum').textContent = sum;
      if (data && data.host.connected && !data.host.qemu) $('missing').open = true;
    }
    $('missing-text').textContent = missing.map((m) => `• ${m}`).join('\n');
  }

  function renderList() {
    const list = $('list');
    const jobs = $('jobs');
    jobs.innerHTML = (data?.jobs ?? [])
      .map((j) => {
        const pct = j.frac < 0 ? null : Math.round(j.frac * 100);
        const over = j.done || j.error;
        return `<div class="vm-job" data-job="${esc(j.id)}"><b>${esc(j.title)}</b>
          ${over ? '' : `<span class="vm-progress ${pct === null ? 'indeterminate' : ''}"><span style="width:${pct ?? 30}%"></span></span>`}
          <span class="${j.error ? 'bad' : j.done ? 'good' : 'muted'} vm-job-text">${esc(j.error || j.text)}</span>
          <button class="btn tiny ${over ? '' : 'danger'}" data-job-act="${over ? 'close' : 'cancel'}">${over ? 'Close' : 'Cancel'}</button></div>`;
      })
      .join('');
    if (!data) {
      list.innerHTML = `<p class="muted vm-note">${host()?.connected === false ? 'Connect to this server to see its VMs.' : 'Loading…'}</p>`;
      $('count').textContent = '';
      return;
    }
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    const shownVms = data.vms.filter((v) => terms.every((t) => `${v.name} ${v.detail} ${v.state} ${v.backend}`.toLowerCase().includes(t)));
    vmBulk.update(
      data.vms.map((v) => ({ id: v.key, label: v.name })),
      data.host.connected ? shownVms.map((v) => v.key) : [],
    );
    $('bulk').innerHTML = vmBulk.barHtml();
    $('count').textContent = data.vms.length ? `${data.vms.length}` : '';
    if (!data.host.connected) {
      list.innerHTML = `<p class="muted vm-note">Not connected to ${esc(data.host.name)}: press Connect.</p>`;
      return;
    }
    if (!shownVms.length) {
      list.innerHTML = `<p class="muted vm-note">${data.vms.length ? 'No VM matches.' : 'No VM yet: + New VM, or a template.'}</p>`;
      return;
    }
    list.innerHTML = shownVms
      .map((v) => {
        const cls = stateClass(v);
        const busy = v.busy || local.busy.get(`${hostId}|${v.key}`);
        const toggle = v.running ? (v.paused ? ['resume', '&#9654;', 'Resume'] : ['shutdown', '&#9211;', 'Shut down (ACPI)']) : ['start', '&#9654;', 'Start'];
        const cpu = v.rates ? `${Math.round(v.rates.cpuVm)}%` : '';
        return `<div class="vm-card ${v.key === selected ? 'selected' : ''} ${vmBulk.rowClass(v.key)}" data-key="${esc(v.key)}" data-bulk-row="${esc(v.key)}" data-state="${cls}" tabindex="0">
          <div class="vm-card-top">${vmBulk.checkHtml(v.key)}<span class="vm-dot"></span><b class="ellipsis" title="${esc(v.name)}">${esc(v.name)}</b><span class="vm-state">${esc(busy || v.state)}</span></div>
          <div class="vm-card-mid"><span class="chip">${esc(v.backend)}</span><span class="muted ellipsis">${esc(v.detail)}</span><code class="muted">${cpu}</code></div>
          <div class="vm-card-act">
            <button class="btn tiny" data-op="${toggle[0]}" title="${toggle[2]}" ${busy ? 'disabled' : ''}>${toggle[1]}</button>
            <button class="btn tiny" data-go="display" title="Screen">Screen</button>
            <button class="btn tiny" data-go="console" title="Console">Console</button>
          </div></div>`;
      })
      .join('');
  }

  function actionButtons(v) {
    const b = [];
    const busy = v.busy || local.busy.get(`${hostId}|${v.key}`);
    if (busy) return `<button class="btn small" disabled><span class="nxi-spin"></span> ${esc(busy)}</button>`;
    const btn = (op, label, kind = '', title = '') => b.push(`<button class="btn small ${kind}" data-op="${op}" title="${esc(title)}">${label}</button>`);
    if (!v.running) {
      btn('start', '&#9654; Start', 'primary', 'Start the VM');
      if (v.kind === 'nx') {
        btn('startpaused', 'Start paused', '', 'Start with the CPUs stopped (connect the screen first, then Resume)');
        btn('clone', 'Clone', '', 'Copy the VM and its disks');
        btn('rename', 'Rename…');
      }
      btn('delete', 'Delete…', 'danger', 'Delete the VM');
    } else if (v.paused) {
      btn('resume', '&#9654; Resume', 'primary');
      btn('reset', 'Reset', '', 'Hard reset');
      btn('force', 'Force stop', 'danger', 'Pull the plug');
    } else {
      btn('shutdown', '&#9211; Shut down', 'primary', 'ACPI power button: the guest shuts down cleanly');
      btn('pause', 'Pause', '', 'Stop the CPUs (the RAM stays)');
      btn('reset', 'Reset', '', 'Hard reset');
      btn('force', 'Force stop', 'danger', 'Pull the plug');
      if (v.kind === 'lv') btn('reboot', 'Reboot', '', 'Ask the guest to reboot');
    }
    if (v.kind === 'lv') btn(v.dom?.autostart ? 'autostart-off' : 'autostart-on', v.dom?.autostart ? 'Autostart: on' : 'Autostart: off', '', 'Start with the host (libvirt)');
    return b.join('');
  }

  function renderDetail() {
    const v = item();
    $('empty').hidden = !!v;
    $('shown').hidden = !v;
    if (!v) {
      closeScreen();
      closeTerm();
      return;
    }
    const cls = stateClass(v);
    $('shown').dataset.state = cls;
    $('d-name').textContent = v.name;
    $('d-state').textContent = v.busy || local.busy.get(`${hostId}|${v.key}`) || v.state;
    $('d-backend').textContent = v.kind === 'nx' ? 'QEMU · run by Neximus' : 'libvirt';
    $('d-sub').textContent = v.kind === 'nx' ? (v.pid ? `pid ${v.pid}` : '') : (v.dom?.uuid ?? '');
    $('d-actions').innerHTML = actionButtons(v);
    for (const t of root.querySelectorAll('.vm-tabs .dtab')) t.classList.toggle('active', t.dataset.tab === tab);
    renderTab(v);
  }

  // the tab is drawn again only when what it shows changed (it holds forms, a terminal, a screen)
  function renderTab(v) {
    const box = $('tab');
    const def = JSON.stringify(v.def ?? v.dom);
    if (tab === 'overview') {
      box.innerHTML = overviewHtml(v);
      tabSig = '';
      return;
    }
    const sig = `${tab}|${v.key}|${v.running}|${v.paused}|${def}|${!!v.busy}|${v.console?.id ?? ''}`;
    if (sig === tabSig) {
      if (tab === 'display') screenBar(v);
      return;
    }
    tabSig = sig;
    if (tab === 'display') return showDisplay(v);
    closeScreen();
    if (tab === 'console') return showConsole(v);
    closeTerm();
    if (tab === 'storage') return showStorage(v);
    if (tab === 'network') return showNetwork(v);
    if (tab === 'settings') return showSettings(v);
  }

  function setTab(t) {
    tab = t;
    remember('neximus.vmsTab', t);
    tabSig = '';
    renderDetail();
  }

  function select(key) {
    if (key !== selected) {
      closeScreen();
      closeTerm();
    }
    selected = key;
    remember('neximus.vmsSelected', key);
    detailOpen = true;
    tabSig = '';
    render();
    poll();
  }

  function applyStack() {
    const narrow = narrowMq.matches;
    const open = detailOpen && !!item();
    root.querySelector('.vm-main .vm-split').dataset.mode = focusMode ? 'focus' : narrow ? (open ? 'detail' : 'list') : 'both';
    root.querySelector('.vm-main .vm-back').hidden = !narrow && !focusMode;
    root.querySelector('.vm-bar').hidden = focusMode || (narrow && open);
    $('missing').hidden = focusMode || (narrow && open) || !(data?.host.missing ?? []).length;
  }

  // ---------- overview ----------

  function chips(v) {
    const c = [];
    const chip = (t, title = '') => c.push(`<span class="chip" title="${esc(title)}">${esc(t)}</span>`);
    const d = v.def;
    if (d) {
      chip(`${d.arch} · ${d.machine}`, 'Architecture and machine type');
      chip(`${d.cpus} vCPU`, 'Virtual CPUs');
      chip(gib(d.memory), 'Memory');
      chip(d.firmware === 'uefi' ? `UEFI${d.secureBoot ? ' · Secure Boot' : ''}` : 'BIOS', 'Firmware');
      if (d.tpm) chip('TPM 2.0', 'swtpm');
      chip(d.network === 'bridge' ? `bridge ${d.bridge}` : d.network === 'none' ? 'no network' : `NAT${d.portForwards.map((f) => ` · ${f.hostPort}→${f.guestPort}`).join('')}`, 'Network');
      d.disks.forEach((x, n) => chip(`disk${n} ${x.format}`, x.path));
      if (d.cdrom) chip(`ISO ${d.cdrom.split('/').pop()}`, d.cdrom);
      if (d.sharedFolders.length) chip(`${d.sharedFolders.length} shared folder(s) · ${data.host.shareKind}`, 'Shared folders');
      if (d.seed) chip('cloud-init', d.seed);
      if (d.autostart) chip('starts with Neximus', 'Autostart');
    } else if (v.dom) {
      chip(`${v.dom.vcpus} vCPU`, 'Virtual CPUs');
      chip(gib(v.dom.memoryMib), 'Memory');
      chip(v.dom.persistent ? 'persistent' : 'transient', 'libvirt domain');
      chip(v.dom.autostart ? 'autostart' : 'no autostart', 'Starts with the host');
    }
    return c.join('');
  }

  function overviewHtml(v) {
    const d = v.def;
    let note = '';
    if (d) {
      const port = d.portForwards.find((f) => f.guestPort === 22 && f.proto !== 'udp')?.hostPort;
      if (port) note = `SSH: ssh -p ${port} ${d.sshUser ? `${d.sshUser}@` : ''}127.0.0.1${hostId ? ` (on ${data.host.name})` : ' (on the Neximus server)'}`;
      if (d.notes) note = note ? `${note}\n${d.notes}` : d.notes;
    } else if (v.dom) note = `Managed by libvirt (qemu:///system): edit its hardware with virt-manager or virsh edit ${v.dom ? v.name : ''}.`;
    const r = v.rates;
    const badges = v.running && r
      ? [`CPU ${Math.round(r.cpuVm)}% (${Math.round(r.cpu)}% of a host core)`, `RAM ${gib(Math.round(r.memMib))}`, `disk ↓${rate(r.diskRd)} ↑${rate(r.diskWr)}`, `net ↓${rate(r.netRx)} ↑${rate(r.netTx)}`].map((t) => `<span class="chip vm-live">${esc(t)}</span>`).join('')
      : '';
    const h = data.hist;
    const memMax = d ? d.memory : v.dom?.memoryMib;
    const graphs = v.running && h
      ? chart(
          [
            { label: 'CPU %', cls: 's-cpu', values: h.cpu, now: r ? `${Math.round(r.cpuVm)}%` : null },
            { label: 'Memory %', cls: 's-mem', values: h.mem.map((m) => (memMax ? (m / memMax) * 100 : 0)), now: r ? gib(Math.round(r.memMib)) : null },
          ],
          { max: 100, format: (x) => `${Math.round(x)}%` },
        ) +
        chart(
          [
            { label: 'disk read', cls: 's-rd', values: h.diskRd },
            { label: 'disk write', cls: 's-wr', values: h.diskWr },
            { label: v.kind === 'nx' ? 'net in ≈' : 'net in', cls: 's-rx', values: h.netRx },
            { label: v.kind === 'nx' ? 'net out ≈' : 'net out', cls: 's-tx', values: h.netTx },
          ],
          { format: rate },
        )
      : `<p class="muted vm-note">${v.running ? 'The graphs fill in as the VM runs.' : 'Start the VM for its live graphs.'}</p>`;
    return `<div class="vm-overview">
      <div class="vm-chips">${chips(v)}</div>
      ${badges ? `<div class="vm-chips">${badges}</div>` : ''}
      ${note ? `<pre class="vm-pre">${esc(note)}</pre>` : ''}
      <div class="vm-graphs">${graphs}</div>
      ${data.log && !v.running ? `<pre class="vm-pre muted">Last lines of the QEMU log:\n${esc(data.log)}</pre>` : ''}
    </div>`;
  }

  // ---------- display: noVNC ----------

  function closeScreen() {
    if (!screen) return;
    try {
      screen.rfb?.disconnect();
    } catch {
      // already closed
    }
    screen = null;
  }

  function screenBar(v) {
    const info = $('tab').querySelector('[data-r=v-info]');
    if (!info) return;
    if (!v.running) info.textContent = 'The VM is not running.';
  }

  function showDisplay(v) {
    const box = $('tab');
    if (v.def?.display === 'none') {
      closeScreen();
      box.innerHTML = '<p class="muted vm-note">This VM has no display (Settings › Display): use its serial console.</p>';
      return;
    }
    if (screen?.key === v.key && screen.box?.isConnected && v.running) return;
    closeScreen();
    box.innerHTML = `<div class="vm-display">
      <div class="vm-vbar">
        <button class="btn small primary" data-v="connect">Connect</button>
        <button class="btn small" data-v="fit" title="Scale the screen to the window / one pixel per pixel">Fit</button>
        <button class="btn small" data-v="cad">Ctrl+Alt+Del</button>
        <button class="btn small" data-v="paste" title="Give text to the guest's clipboard (needs spice-vdagent in the guest)">Paste…</button>
        <button class="btn small" data-v="type" title="Type text as key presses (any guest, ASCII)">Type text…</button>
        <button class="btn small" data-v="full" title="The screen alone, full screen">Full screen</button>
        <button class="btn small" data-v="focus" title="Hide the list and the bar: only the screen">Focus</button>
        <code class="muted ellipsis" data-r="v-info"></code>
      </div>
      <div class="vm-screen" data-r="screen"><p class="muted">${v.running ? 'Connecting…' : 'Start the VM to see its screen.'}</p></div>
    </div>`;
    if (v.running) openScreen(v);
    else box.querySelector('[data-r=v-info]').textContent = 'The VM is not running.';
  }

  async function openScreen(v) {
    const box = $('tab').querySelector('[data-r=screen]');
    const info = $('tab').querySelector('[data-r=v-info]');
    if (!box) return;
    closeScreen();
    const me = { key: v.key, rfb: null, fit: recall('neximus.vmsFit', '1') === '1', box };
    screen = me;
    let RFB;
    try {
      RFB = (await import('/vendor/novnc/core/rfb.js')).default;
    } catch {
      box.innerHTML = '<p class="bad">noVNC is missing on this server (web/vendor/novnc: run scripts/web-assets.sh).</p>';
      return;
    }
    if (screen !== me) return;
    box.innerHTML = '';
    const url = wsUrl(`/ws/vms/screen?host=${encodeURIComponent(hostId)}&key=${encodeURIComponent(v.key)}`);
    const rfb = new RFB(box, url, { wsProtocols: ['binary'] });
    me.rfb = rfb;
    rfb.scaleViewport = me.fit;
    rfb.resizeSession = false;
    rfb.focusOnClick = true;
    rfb.background = 'transparent';
    info.textContent = 'connecting…';
    rfb.addEventListener('connect', () => {
      if (screen === me) info.textContent = `connected · ${me.fit ? 'fitted' : '1:1'}`;
    });
    rfb.addEventListener('desktopname', (e) => {
      if (screen === me) info.textContent = `${e.detail.name} · ${me.fit ? 'fitted' : '1:1'}`;
    });
    rfb.addEventListener('disconnect', (e) => {
      if (screen !== me) return;
      info.textContent = e.detail.clean ? 'disconnected' : 'the screen is not reachable (the VM stopped, or its display is off)';
      me.rfb = null;
    });
    rfb.addEventListener('credentialsrequired', async () => {
      const pw = await dialog({ title: 'VNC password', body: '<label class="field"><span>The password of the VM\'s screen</span><input name="pw" type="password" autocomplete="off" /></label>' });
      if (pw) rfb.sendCredentials({ password: pw.pw });
      else rfb.disconnect();
    });
    rfb.addEventListener('securityfailure', (e) => toast(`The screen refused the login: ${e.detail.reason || e.detail.status}`, 'error'));
  }

  async function typeText(text) {
    const rfb = screen?.rfb;
    if (!rfb) return toast('Connect the screen first.', 'error');
    const { default: keysyms } = await import('/vendor/novnc/core/input/keysymdef.js');
    for (const ch of text) {
      const code = ch === '\n' ? 0xff0d : ch === '\t' ? 0xff09 : keysyms.lookup(ch.codePointAt(0));
      rfb.sendKey(code, null, true);
      rfb.sendKey(code, null, false);
      await new Promise((r) => setTimeout(r, 8));
    }
  }

  async function displayAct(act) {
    const v = item();
    if (!v) return;
    if (act === 'connect') {
      if (!v.running) return toast('Start the VM first.', 'error');
      return openScreen(v);
    }
    if (act === 'focus') {
      focusMode = !focusMode;
      return applyStack();
    }
    if (act === 'full') return $('tab').querySelector('[data-r=screen]')?.requestFullscreen?.().catch(() => {});
    if (!screen?.rfb) return toast('Connect the screen first.', 'error');
    if (act === 'fit') {
      screen.fit = !screen.fit;
      remember('neximus.vmsFit', screen.fit ? '1' : '0');
      screen.rfb.scaleViewport = screen.fit;
      $('tab').querySelector('[data-r=v-info]').textContent = screen.fit ? 'fitted' : '1:1';
    } else if (act === 'cad') screen.rfb.sendCtrlAltDel();
    else if (act === 'paste' || act === 'type') {
      const r = await dialog({ title: act === 'paste' ? 'Paste into the guest' : 'Type into the guest', body: '<label class="field"><span>Text</span><textarea name="t" rows="5" spellcheck="false"></textarea></label>', ok: act === 'paste' ? 'Paste' : 'Type' });
      if (!r?.t) return;
      if (act === 'paste') screen.rfb.clipboardPasteFrom(r.t);
      else typeText(r.t);
    }
  }

  // ---------- console ----------

  function closeTerm() {
    term?.view.dispose();
    term = null;
  }

  function showConsole(v) {
    const box = $('tab');
    const c = v.console;
    const canSsh = !!v.def?.portForwards.some((f) => f.guestPort === 22 && f.proto !== 'udp');
    if (term && c && term.id === c.id && term.box?.isConnected) return;
    closeTerm();
    box.innerHTML = `<div class="vm-console">
      <div class="vm-vbar">
        <button class="btn small" data-c="serial" ${v.kind === 'nx' ? '' : 'disabled'}>Serial console</button>
        <button class="btn small" data-c="ssh" title="ssh into the guest through its forwarded SSH port" ${canSsh ? '' : 'disabled'}>SSH</button>
        <button class="btn small danger" data-c="close" ${c ? '' : 'disabled'}>Close</button>
        <button class="btn small" data-c="copy" title="Copy the selection" ${c ? '' : 'disabled'}>Copy</button>
        <span class="muted" data-r="c-info">${c ? `${esc(c.kind)} · ${c.live ? 'connected' : 'closed'}` : ''}</span>
      </div>
      <div class="vm-term" data-r="term">${c ? '' : '<p class="muted vm-note">Open the serial console (Linux guests print their boot and a login on ttyS0), or SSH into the guest.</p>'}</div>
    </div>`;
    if (c) {
      const tbox = box.querySelector('[data-r=term]');
      term = { id: c.id, box: tbox, view: mountTerminal(tbox, c.id, { endpoint: '/ws/vms/console', what: 'console' }) };
    }
  }

  async function openConsole(kind, extra = {}) {
    const v = item();
    if (!v) return;
    try {
      let r = await api('POST', '/api/vms/console', { host: hostId, key: v.key, kind, ...extra });
      if (r.needsUser) {
        const user = await prompt('SSH user', 'The user to log in as in the guest', r.user);
        if (!user) return;
        r = await api('POST', '/api/vms/console', { host: hostId, key: v.key, kind, user, ...extra });
      }
      if (tab !== 'console') setTab('console');
      tabSig = '';
      await poll();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  async function consoleAct(act) {
    const v = item();
    if (!v) return;
    if (act === 'serial' || act === 'ssh') return openConsole(act);
    if (act === 'copy') {
      const t = term?.view.selection();
      if (t) navigator.clipboard?.writeText(t).then(() => toast('Copied', 'ok'), () => toast('The browser did not allow copying.', 'error'));
      return;
    }
    if (act === 'close') {
      closeTerm();
      await api('DELETE', `/api/vms/console?host=${encodeURIComponent(hostId)}&key=${encodeURIComponent(v.key)}`).catch((e) => toast(e.message, 'error'));
      tabSig = '';
      poll();
    }
  }

  // ---------- storage ----------

  const q = (v) => `host=${encodeURIComponent(hostId)}&key=${encodeURIComponent(v.key)}`;

  async function showStorage(v) {
    const box = $('tab');
    box.innerHTML = `<div class="vm-sections">
      <section><div class="vm-sec-head"><b>Disks</b>${v.kind === 'nx' ? '<button class="btn tiny" data-s="newdisk">+ New disk</button><button class="btn tiny" data-s="adddisk">Attach a disk file…</button>' : ''}</div><div data-r="disks"><p class="muted">Loading…</p></div></section>
      ${v.kind === 'nx' ? `<section><div class="vm-sec-head"><b>CD / DVD</b><code class="ellipsis" title="${esc(v.def.cdrom)}">${esc(v.def.cdrom ? shortPath(v.def.cdrom) : 'empty')}</code><button class="btn tiny" data-s="iso">Insert ISO…</button><button class="btn tiny" data-s="eject" ${v.def.cdrom ? '' : 'disabled'}>Eject</button></div></section>` : ''}
      <section><div class="vm-sec-head"><b>Snapshots</b><button class="btn tiny" data-s="snap">Take snapshot</button><button class="btn tiny" data-s="snaps" title="Read the snapshots again">&#8635;</button></div><p class="muted" data-r="snapnote"></p><div data-r="snaps"></div></section>
      <section><div class="vm-sec-head"><b>USB devices</b><button class="btn tiny" data-s="usb" title="Look again">&#8635;</button></div><p class="muted" data-r="usbnote"></p><div data-r="usb"></div></section>
    </div>`;
    loadDisks(v);
    loadSnaps(v);
    loadUsb(v);
  }

  async function loadDisks(v) {
    const el = $('tab').querySelector('[data-r=disks]');
    try {
      const r = await api('GET', `/api/vms/storage?${q(v)}`);
      if (!el.isConnected) return;
      if (r.libvirt) {
        el.innerHTML = '<p class="muted">The disks of a libvirt VM are managed by libvirt (virt-manager, virsh vol-*).</p>';
        return;
      }
      el.innerHTML = r.disks.length
        ? r.disks
            .map(
              (d, n) => `<div class="vm-row" data-disk="${n}" data-gib="${d.virtualGib ?? ''}"><b>disk${n}</b><span class="muted">${esc(d.format)} · ${esc(d.bus)}</span><code>${esc(d.size ?? '…')}</code>
              <code class="ellipsis vm-path" title="${esc(d.path)}">${esc(d.short)}</code>
              <span class="vm-row-act"><button class="btn tiny" data-d="resize">Grow…</button><button class="btn tiny" data-d="convert" title="qcow2 ↔ raw (the VM stopped)">Convert…</button><button class="btn tiny danger" data-d="detach" title="Remove from the VM (the file stays)">Detach</button></span></div>`,
            )
            .join('')
        : '<p class="muted">No disk: the VM boots from its ISO only.</p>';
    } catch (e) {
      el.innerHTML = `<p class="bad">${esc(e.message)}</p>`;
    }
  }

  async function loadSnaps(v) {
    const el = $('tab').querySelector('[data-r=snaps]');
    try {
      const r = await api('GET', `/api/vms/snapshots?${q(v)}`);
      if (!el.isConnected) return;
      $('tab').querySelector('[data-r=snapnote]').textContent = r.note;
      el.dataset.default = r.default;
      el.innerHTML = r.rows
        .map((s) => {
          const meta = `${s.date}${s.size ? ` · ${s.size}` : ''}${s.full ? ' · with RAM' : ' · disks only'}${s.current ? ' · current' : ''}`;
          const back = v.kind === 'nx' && !v.running && s.full ? '<button class="btn tiny" data-n="startfrom" title="Start the VM in the state of this snapshot (RAM included)">Start from it</button>' : '<button class="btn tiny" data-n="revert">Revert</button>';
          return `<div class="vm-row" data-snap="${esc(s.name)}"><b>${esc(s.name)}</b><span class="muted">${esc(meta)}</span><span class="vm-row-act">${back}<button class="btn tiny danger" data-n="delete" title="Delete the snapshot">Delete</button></span></div>`;
        })
        .join('');
    } catch (e) {
      $('tab').querySelector('[data-r=snapnote]').textContent = e.message;
    }
  }

  async function loadUsb(v) {
    const el = $('tab').querySelector('[data-r=usb]');
    try {
      const r = await api('GET', `/api/vms/usb?${q(v)}`);
      if (!el.isConnected) return;
      $('tab').querySelector('[data-r=usbnote]').textContent = r.note;
      el.innerHTML = r.devices
        .map((d) => `<div class="vm-row" data-dev="${esc(d.id)}"><b>${esc(d.name)}</b><code class="muted">${esc(d.id)} · bus ${d.bus} dev ${d.dev}</code><span class="vm-row-act">${d.attached ? '<button class="btn tiny danger" data-u="detach">Detach</button>' : '<button class="btn tiny" data-u="attach">Give to the VM</button>'}</span></div>`)
        .join('');
    } catch (e) {
      $('tab').querySelector('[data-r=usbnote]').textContent = e.message;
    }
  }

  // ---------- network ----------

  async function showNetwork(v) {
    const box = $('tab');
    box.innerHTML = '<p class="muted vm-note">Loading…</p>';
    let r;
    try {
      r = await api('GET', `/api/vms/network?${q(v)}`);
    } catch (e) {
      box.innerHTML = `<p class="bad vm-note">${esc(e.message)}</p>`;
      return;
    }
    if (!box.isConnected || item()?.key !== v.key || tab !== 'network') return;
    if (r.libvirt) {
      box.innerHTML = `<p class="muted vm-note">${esc(r.mode)}</p>`;
      return;
    }
    box.innerHTML = `<div class="vm-sections">
      <p class="muted">${esc(r.mode)}</p>
      <section><div class="vm-sec-head"><b>Port forwards</b><button class="btn tiny" data-w="addfwd">+ Add</button><button class="btn tiny" data-w="ssh" ${r.sshPort && r.running ? '' : 'disabled'}>SSH into the VM</button></div>
        ${r.forwards.length ? r.forwards.map((f, n) => `<div class="vm-row" data-n="${n}"><code>${esc(f.proto)} ${esc(f.hostAddr || '127.0.0.1')}:${f.hostPort} → guest ${f.guestPort}</code><span class="muted">${f.guestPort === 22 ? 'SSH' : ''}</span><span class="vm-row-act"><button class="btn tiny danger" data-w="rmfwd">Remove</button></span></div>`).join('') : '<p class="muted">No port forward.</p>'}
        <p class="muted">The forwards listen on the host of the VM (${esc(data.host.name)}), not on this device.</p></section>
      <section><div class="vm-sec-head"><b>Shared folders</b><button class="btn tiny" data-w="share">+ Share a folder…</button></div><p class="muted">${esc(r.shareNote)}</p>
        ${r.shares
          .map(
            (s, n) => `<div class="vm-row" data-n="${n}" data-cmd="${esc(s.command)}"><code class="ellipsis vm-path" title="${esc(s.path)}">${esc(s.short)}</code><span class="muted">→ ${esc(s.mount)} (tag ${esc(s.tag)})${s.readonly ? ' · read-only' : ''}</span>
            <span class="vm-row-act"><button class="btn tiny" data-w="copy">Mount command</button><button class="btn tiny" data-w="ro">${s.readonly ? 'Make writable' : 'Make read-only'}</button><button class="btn tiny danger" data-w="rmshare">Remove</button></span></div>`,
          )
          .join('')}</section>
      <section><div class="vm-sec-head"><b>Agents in this VM (sandbox)</b></div><p class="muted">Run an agent's CLI inside the VM instead of on the server: its project folder is shared into the VM and the CLI runs there over SSH, in that folder. The CLI must be installed in the guest.</p>
        ${r.agents.length ? r.agents.map((a) => `<div class="vm-row" data-agent="${esc(a.id)}"><b>${esc(a.name)}</b><code class="muted ellipsis">${esc(a.folder)}</code><span class="muted">${a.shared ? `shared → ${esc(a.shared)}` : 'not shared'}</span><span class="vm-row-act">${a.shared ? '<button class="btn tiny" data-w="agentrun" title="ssh into the VM and start the agent\'s CLI in its folder">Run in the VM</button>' : '<button class="btn tiny" data-w="agentshare">Share its folder</button>'}</span></div>`).join('') : '<p class="muted">No agent yet (Workspace › + Add agent).</p>'}</section>
    </div>`;
  }

  // ---------- settings ----------

  function showSettings(v) {
    const box = $('tab');
    const d = v.def;
    if (!d) {
      box.innerHTML = '<p class="muted vm-note">A libvirt VM is configured in libvirt: virt-manager, or virsh edit NAME in a terminal.</p>';
      return;
    }
    const sel = (name, items, cur) => `<select name="${name}">${items.map(([val, label]) => `<option value="${val}" ${val === cur ? 'selected' : ''}>${esc(label)}</option>`).join('')}</select>`;
    const f = (label, inner) => `<label class="field"><span>${esc(label)}</span>${inner}</label>`;
    box.innerHTML = `<form class="vm-settings" data-r="settings" autocomplete="off">
      <p class="muted">${v.running ? 'The VM is running: these settings apply at its next start.' : 'These settings apply at the next start.'}</p>
      ${f('Name', `<input name="name" value="${esc(d.name)}" />`)}
      <div class="grid-3">${f('vCPUs', `<input name="cpus" value="${d.cpus}" inputmode="numeric" />`)}${f('Memory (MiB)', `<input name="memory" value="${d.memory}" inputmode="numeric" />`)}${f('OS', sel('os', [['linux', 'Linux'], ['windows', 'Windows'], ['other', 'Other']], d.os))}</div>
      <div class="grid-3">${f('Firmware', sel('firmware', [['bios', 'BIOS'], ['uefi', 'UEFI']], d.firmware))}${f('Machine', sel('machine', [['q35', 'q35 (modern)'], ['pc', 'pc (i440fx, old guests)']], d.machine))}
        <div class="vm-checks"><label class="check"><input type="checkbox" name="secureBoot" ${d.secureBoot ? 'checked' : ''} /> Secure Boot</label><label class="check"><input type="checkbox" name="tpm" ${d.tpm ? 'checked' : ''} /> TPM 2.0</label></div></div>
      <div class="grid-3">${f('Network', sel('network', [['nat', 'NAT'], ['bridge', 'Bridge'], ['none', 'None']], d.network))}${f('Bridge', `<input name="bridge" value="${esc(d.bridge)}" />`)}${f('Network card', sel('nic', [['', 'Auto'], ['virtio', 'virtio'], ['e1000e', 'e1000e']], d.nic))}</div>
      <div class="grid-3">${f('Display', sel('display', [['std', 'Standard VGA'], ['virtio', 'virtio-gpu'], ['qxl', 'QXL'], ['none', 'None']], d.display))}${f('SSH user in the guest', `<input name="sshUser" value="${esc(d.sshUser)}" />`)}
        <div class="vm-checks"><label class="check"><input type="checkbox" name="autostart" ${d.autostart ? 'checked' : ''} /> Start with Neximus</label></div></div>
      ${f('More QEMU arguments', `<input name="extraArgs" value="${esc(d.extraArgs)}" placeholder="e.g. -device intel-hda -device hda-duplex" spellcheck="false" />`)}
      ${f('Notes', `<input name="notes" value="${esc(d.notes)}" />`)}
      <div class="dialog-actions"><button class="btn primary" type="submit">Save</button></div>
    </form>`;
    box.querySelector('form').onsubmit = async (e) => {
      e.preventDefault();
      const form = e.target;
      const s = Object.fromEntries(new FormData(form));
      for (const cb of form.querySelectorAll('input[type=checkbox]')) s[cb.name] = cb.checked;
      await op('settings', { settings: s });
    };
  }

  // ---------- operations ----------

  async function op(name, extra = {}, v = item()) {
    if (!v) return null;
    try {
      const r = await api('POST', '/api/vms/op', { host: hostId, key: v.key, op: name, ...extra });
      if (r.busy) local.busy.set(`${hostId}|${v.key}`, r.busy);
      else if (r.message) toast(r.message, 'ok');
      tabSig = '';
      renderList();
      renderDetail();
      setTimeout(poll, 300);
      return r;
    } catch (e) {
      toast(e.message, 'error');
      return null;
    }
  }

  async function vmOp(name, v = item()) {
    if (!v) return;
    if (name === 'reset' && !(await confirmDo('Reset', `Hard reset ${v.name}? What the guest did not save is lost.`, 'Reset'))) return;
    if (name === 'force' && !(await confirmDo('Force stop', `Pull the plug of ${v.name}${v.kind === 'lv' ? ' (virsh destroy)' : ''}? What the guest did not save is lost.`, 'Force stop'))) return;
    if (name === 'rename') {
      const n = await prompt('Rename', 'The new name of the VM', v.name);
      if (n) op('rename', { name: n }, v);
      return;
    }
    if (name === 'clone') {
      const names = data.vms.map((x) => x.name);
      let i = 2;
      while (names.includes(`${v.name}-${i}`)) i++;
      const n = await prompt('Clone', 'The name of the copy', `${v.name}-${i}`, 'Its disks are copied; reflinks on Btrfs or XFS make that instant.');
      if (n) op('clone', { name: n }, v);
      return;
    }
    if (name === 'delete') return deleteVm(v);
    op(name, {}, v);
  }

  async function deleteVm(v) {
    if (v.running) return toast('Stop the VM first.', 'error');
    const nx = v.kind === 'nx';
    const r = await dialog({
      title: `Delete ${v.name}?`,
      body: `<p class="nxi-text">${nx ? 'The VM, its UEFI variables, TPM state and logs are removed. Its disk images too, unless you keep them.' : 'The libvirt domain is undefined (virsh undefine). Without “Keep”, its storage volumes are removed too.'}</p>
        ${nx && v.def.disks.length ? `<pre class="vm-pre">${esc(v.def.disks.map((d) => shortPath(d.path)).join('\n'))}</pre>` : ''}
        <label class="check"><input type="checkbox" name="keep" /> Keep the disk images</label>`,
      ok: 'Delete',
      danger: true,
    });
    if (!r) return;
    const res = await op('delete', { keep: !!r.keep }, v);
    if (res) {
      selected = null;
      remember('neximus.vmsSelected', null);
      render();
    }
  }

  async function storageAct(btn) {
    const v = item();
    if (!v) return;
    const s = btn.dataset.s;
    if (s === 'newdisk') {
      if (v.running) return toast('Stop the VM to add a disk.', 'error');
      const g = await prompt('New disk', 'Size in GiB', '20', 'qcow2: the file grows as the guest writes.');
      if (g) op('disk-new', { sizeGib: g });
    } else if (s === 'adddisk') {
      if (v.running) return toast('Stop the VM to attach a disk.', 'error');
      const p = await pickPath({ title: 'Attach a disk image', exts: ['.qcow2', '.img', '.raw'] });
      if (p) op('disk-attach', { path: p });
    } else if (s === 'iso') {
      const p = await pickPath({ title: 'Insert an ISO', exts: ['.iso'], start: data.host.local ? undefined : undefined });
      if (p) op('iso', { path: p });
    } else if (s === 'eject') op('iso', { path: '' });
    else if (s === 'snap') {
      const def = $('tab').querySelector('[data-r=snaps]')?.dataset.default ?? 'snap';
      const name = await prompt('Take a snapshot', 'A name without spaces', def, v.running ? 'A running VM saves its RAM too (it pauses while it is written; every disk must be qcow2).' : 'The VM is stopped: the disks only.');
      if (name) op('snapshot', { action: 'create', name });
    } else if (s === 'snaps') loadSnaps(v);
    else if (s === 'usb') loadUsb(v);
    else if (btn.dataset.d) {
      const row = btn.closest('[data-disk]');
      const n = Number(row.dataset.disk);
      const disk = v.def.disks[n];
      if (btn.dataset.d === 'resize') {
        const cur = Number(row.dataset.gib) || 0;
        const g = await prompt('Grow the disk', 'The new size in GiB (bigger than now)', cur ? String(Math.ceil(cur) + 10) : '40', 'Grow the partition in the guest afterwards (growpart and resize2fs, or Disk Management).');
        if (g) op('disk-resize', { index: n, sizeGib: g });
      } else if (btn.dataset.d === 'convert') {
        if (v.running) return toast('Stop the VM to convert a disk.', 'error');
        const to = disk.format === 'qcow2' ? 'raw' : 'qcow2';
        if (await confirmDo('Convert', `Convert disk${n} to ${to}? The new file is made next to the old one, which is kept (delete it yourself when the VM works).`, 'Convert', false)) op('disk-convert', { index: n });
      } else if (btn.dataset.d === 'detach') {
        if (v.running) return toast('Stop the VM to detach a disk.', 'error');
        if (await confirmDo('Detach', `Remove disk${n} from the VM? The file stays: ${disk.path}`, 'Detach')) op('disk-detach', { index: n });
      }
    } else if (btn.dataset.n) {
      const name = btn.closest('[data-snap]').dataset.snap;
      const action = btn.dataset.n;
      if (action === 'revert' && !(await confirmDo('Snapshot', `Go back to the snapshot ${name}? What changed since is lost.`, 'Revert'))) return;
      if (action === 'delete' && !(await confirmDo('Snapshot', `Delete the snapshot ${name}?`, 'Delete'))) return;
      op('snapshot', { action, name });
    } else if (btn.dataset.u) {
      const r = await op('usb', { action: btn.dataset.u, dev: btn.closest('[data-dev]').dataset.dev });
      if (r) setTimeout(() => loadUsb(v), 1500);
    }
  }

  async function networkAct(btn) {
    const v = item();
    if (!v) return;
    const w = btn.dataset.w;
    const n = Number(btn.closest('[data-n]')?.dataset.n);
    if (w === 'addfwd') {
      const t = await prompt('Port forward', 'host port:guest port', '', 'e.g. 8080:80 (tcp), udp 5353:53, or 0.0.0.0:8080:80 to open it to the network of the host');
      if (t) op('fwd-add', { text: t });
    } else if (w === 'rmfwd') {
      const r = await op('fwd-remove', { index: n });
      if (r?.removed) undoToast('Port forward removed', () => op('fwd-restore', { forward: r.removed }));
    } else if (w === 'ssh') openConsole('ssh');
    else if (w === 'share') {
      const p = await pickPath({ title: 'Share a folder with the VM', dirs: true });
      if (p) op('share-add', { path: p });
    } else if (w === 'copy') {
      const cmd = btn.closest('[data-cmd]').dataset.cmd;
      navigator.clipboard?.writeText(cmd).then(() => toast('Mount command copied: run it in the guest', 'ok'), () => prompt('Mount command', 'Run it in the guest', cmd));
    } else if (w === 'ro') op('share-ro', { index: n });
    else if (w === 'rmshare') {
      const r = await op('share-remove', { index: n });
      if (r?.removed) undoToast('Shared folder removed', () => op('share-restore', { share: r.removed }));
    } else if (w === 'agentshare') op('agent-share', { agentId: btn.closest('[data-agent]').dataset.agent });
    else if (w === 'agentrun') openConsole('agent', { agentId: btn.closest('[data-agent]').dataset.agent });
  }

  // ---------- a file or folder of the VM's host ----------

  async function pickPath({ title, dirs = false, exts = [], start } = {}) {
    let cur = start;
    let chosen = null;
    const body = `<div class="vm-pick"><div class="vm-pick-path"><button type="button" class="btn tiny" data-p="up" title="Up one folder">&#8593;</button><input data-p="path" spellcheck="false" /></div><div class="vm-pick-list" data-p="list"><p class="muted">Loading…</p></div>
      <label class="field"><span>${dirs ? 'Folder' : 'File'}</span><input name="path" spellcheck="false" placeholder="A path on ${esc(data?.host.local ? 'the Neximus server' : (data?.host.name ?? 'the host'))}" /></label>${exts.length ? `<label class="check small"><input type="checkbox" data-p="all" /> Show every file (not only ${esc(exts.join(' '))})</label>` : ''}</div>`;
    const r = await dialog({
      title,
      body,
      ok: dirs ? 'Use this folder' : 'Use this file',
      wide: true,
      onOpen(form) {
        const list = form.querySelector('[data-p=list]');
        const pathIn = form.querySelector('[data-p=path]');
        const all = form.querySelector('[data-p=all]');
        const load = async (dir) => {
          list.innerHTML = '<p class="muted">Loading…</p>';
          try {
            const res = await api('GET', `/api/vms/files?host=${encodeURIComponent(hostId)}${dir ? `&dir=${encodeURIComponent(dir)}` : ''}`);
            cur = res.dir;
            pathIn.value = res.dir;
            form.querySelector('[data-p=up]').dataset.parent = res.parent ?? '';
            if (dirs) form.path.value = res.dir;
            const show = res.entries.filter((e) => !e.name.startsWith('.') && (e.dir || (!dirs && (all?.checked || !exts.length || exts.some((x) => e.name.toLowerCase().endsWith(x))))));
            list.innerHTML = show.length
              ? show.map((e) => `<button type="button" class="vm-pick-row ${e.dir ? 'dir' : ''}" data-name="${esc(e.name)}" data-dir="${e.dir}"><span>${e.dir ? '&#128193;' : '&#128196;'}</span><span class="ellipsis">${esc(e.name)}</span><span class="muted">${e.dir ? '' : formatBytes(e.size)}</span></button>`).join('')
              : '<p class="muted">Nothing here.</p>';
          } catch (e) {
            list.innerHTML = `<p class="bad">${esc(e.message)}</p>`;
          }
        };
        const join = (n) => `${cur === '/' ? '' : cur}/${n}`;
        list.onclick = (e) => {
          const row = e.target.closest('.vm-pick-row');
          if (!row) return;
          if (row.dataset.dir === 'true') load(join(row.dataset.name));
          else form.path.value = join(row.dataset.name);
        };
        list.ondblclick = (e) => {
          const row = e.target.closest('.vm-pick-row');
          if (row && row.dataset.dir !== 'true') form.querySelector('button[value=ok]').click();
        };
        form.querySelector('[data-p=up]').onclick = (e) => e.currentTarget.dataset.parent && load(e.currentTarget.dataset.parent);
        pathIn.onkeydown = (e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
            load(pathIn.value.trim());
          }
        };
        if (all) all.onchange = () => load(cur);
        load(cur);
      },
      validate: (vals) => (vals.path.trim() ? null : dirs ? 'Pick a folder.' : 'Pick a file.'),
    });
    chosen = r?.path?.trim() || null;
    return chosen;
  }

  // ---------- new VM, templates ----------

  async function wizard(existing = false) {
    if (!data?.host.connected) return toast(`Connect to ${data?.host.name ?? 'the server'} first.`, 'error');
    let info;
    try {
      info = await api('GET', `/api/vms/wizard?host=${encodeURIComponent(hostId)}`);
    } catch (e) {
      return toast(e.message, 'error');
    }
    const f = (label, inner, cls = '') => `<label class="field ${cls}"><span>${esc(label)}</span>${inner}</label>`;
    const body = `
      <p class="muted nxi-text">On ${esc(data.host.name)}. ${esc(info.where)} ${esc(info.hostInfo)}</p>
      <div class="vm-presets"><span class="muted">Presets:</span><button type="button" class="btn tiny" data-preset="linux">Linux</button><button type="button" class="btn tiny" data-preset="win11">Windows 11</button><button type="button" class="btn tiny" data-preset="win10">Windows 10</button><button type="button" class="btn tiny" data-preset="other">Other</button></div>
      ${f('Name', `<input name="name" value="${esc(info.name)}" />`)}
      ${f('Install ISO (optional)', `<span class="vm-pickrow"><input name="iso" spellcheck="false" placeholder="/path/to/installer.iso" /><button type="button" class="btn small" data-browse="iso">Browse…</button></span>`)}
      ${f(existing ? 'Existing disk image' : 'Existing disk image (optional, instead of a new disk)', `<span class="vm-pickrow"><input name="existing" spellcheck="false" placeholder="/path/to/disk.qcow2" /><button type="button" class="btn small" data-browse="disk">Browse…</button></span>`)}
      <div class="grid-3">${f('OS', '<select name="os"><option value="linux">Linux</option><option value="windows">Windows</option><option value="other">Other</option></select>')}${f('vCPUs', '<input name="cpus" value="2" inputmode="numeric" />')}${f('Memory (MiB)', '<input name="memory" value="2048" inputmode="numeric" />')}</div>
      <div class="grid-3">${f('New disk (GiB, 0: none)', `<input name="diskGib" value="${existing ? 0 : 32}" inputmode="decimal" />`)}${f('Disk format', '<select name="format"><option value="qcow2">qcow2 (grows)</option><option value="raw">raw</option></select>')}${f('Disk bus', '<select name="bus"><option value="virtio">virtio</option><option value="sata">SATA</option><option value="nvme">NVMe</option></select>')}</div>
      <div class="grid-3">${f('Firmware', '<select name="firmware"><option value="bios">BIOS</option><option value="uefi">UEFI</option></select>')}${f('Network', '<select name="network"><option value="nat">NAT</option><option value="bridge">Bridge</option><option value="none">None</option></select>')}${f('Bridge', '<input name="bridge" value="br0" />')}</div>
      <div class="grid-3">${f('Display', '<select name="display"><option value="std">Standard VGA</option><option value="virtio">virtio-gpu</option><option value="qxl">QXL</option><option value="none">None</option></select>')}${f('SSH host port', `<input name="sshPort" value="${info.sshPort}" inputmode="numeric" />`)}<div></div></div>
      <p class="muted nxi-text">${esc(info.fwInfo)}</p>
      <div class="vm-checks wrap"><label class="check"><input type="checkbox" name="secureBoot" /> Secure Boot</label><label class="check"><input type="checkbox" name="tpm" /> TPM 2.0</label><label class="check"><input type="checkbox" name="ssh" checked /> Forward SSH (port 22)</label><label class="check"><input type="checkbox" name="autostart" /> Start with Neximus</label><label class="check"><input type="checkbox" name="start" checked /> Start it now</label></div>`;
    const r = await dialog({
      title: existing ? 'New VM for an existing disk' : 'New VM',
      body,
      ok: 'Create',
      wide: true,
      onOpen(form) {
        const set = (n, v) => (form[n].value = v);
        const check = (n, on) => (form[n].checked = on);
        const preset = (p) => {
          if (p === 'win11' || p === 'win10') {
            const eleven = p === 'win11';
            set('os', 'windows');
            set('cpus', '4');
            set('memory', eleven ? '8192' : '4096');
            set('diskGib', eleven ? '80' : '64');
            set('bus', 'sata');
            set('firmware', eleven ? 'uefi' : 'bios');
            check('secureBoot', eleven);
            check('tpm', eleven);
            check('ssh', false);
          } else if (p === 'linux') {
            set('os', 'linux');
            set('cpus', '2');
            set('memory', '2048');
            set('diskGib', '32');
            set('bus', 'virtio');
            set('firmware', 'bios');
            check('secureBoot', false);
            check('tpm', false);
            check('ssh', true);
          } else {
            set('os', 'other');
            set('bus', 'sata');
            check('ssh', false);
          }
        };
        form.querySelector('.vm-presets').onclick = (e) => e.target.dataset.preset && preset(e.target.dataset.preset);
        form.onclick = async (e) => {
          const b = e.target.closest('[data-browse]');
          if (!b) return;
          const iso = b.dataset.browse === 'iso';
          const p = await pickPath({ title: iso ? 'Install ISO' : 'Disk image', exts: iso ? ['.iso'] : ['.qcow2', '.img', '.raw'] });
          if (!p) return;
          form[iso ? 'iso' : 'existing'].value = p;
          if (iso) {
            // an ISO names the VM and, for Windows, picks its preset (as the desktop wizard does)
            const lower = p.toLowerCase();
            if (form.name.value.startsWith('vm')) form.name.value = p.split('/').pop().replace(/\.iso$/i, '').slice(0, 24);
            if (lower.includes('win')) preset(/win(dows)?_?10/.test(lower) ? 'win10' : 'win11');
          }
        };
        if (existing) set('diskGib', '0');
      },
      validate: (v) => (!v.name.trim() ? 'Give the VM a name.' : null),
    });
    if (r) submitWizard(r);
  }

  async function submitWizard(r) {
    try {
      const res = await api('POST', '/api/vms/create', { host: hostId, ...r });
      local.busy.set(`${hostId}|${res.key}`, res.busy);
      select(res.key);
    } catch (e) {
      toast(e.message, 'error');
      return;
    }
  }

  async function templates() {
    if (!data?.host.connected) return toast(`Connect to ${data?.host.name ?? 'the server'} first.`, 'error');
    let info;
    try {
      info = await api('GET', `/api/vms/templates?host=${encodeURIComponent(hostId)}`);
    } catch (e) {
      return toast(e.message, 'error');
    }
    const f = (label, inner) => `<label class="field"><span>${esc(label)}</span>${inner}</label>`;
    const t0 = info.templates[0];
    const body = `<p class="muted nxi-text">On ${esc(data.host.name)}. ${esc(info.where)}</p>
      ${f('Image', `<select name="template">${info.templates.map((t) => `<option value="${esc(t.key)}">${esc(t.name)}${t.cached ? '  (downloaded)' : ''}</option>`).join('')}</select>`)}
      <p class="muted nxi-text" data-t="note"></p>
      <div class="grid-2">${f('Name', `<input name="name" value="${esc(t0?.defaultName ?? '')}" />`)}${f('Hostname', `<input name="hostname" value="${esc(t0?.defaultName ?? '')}" />`)}</div>
      <div class="grid-2">${f('User', `<input name="user" value="${esc(t0?.user ?? '')}" />`)}${f('Password (optional with a key)', '<input name="password" type="password" autocomplete="new-password" />')}</div>
      <label class="check"><input type="checkbox" name="useKeys" ${info.keys ? 'checked' : ''} ${info.keys ? '' : 'disabled'} /> Log in with the SSH keys of the Neximus server</label>
      <p class="muted nxi-text">${esc(info.keyInfo)}</p>
      <div class="grid-3">${f('vCPUs', '<input name="cpus" value="2" inputmode="numeric" />')}${f('Memory (MiB)', '<input name="memory" value="2048" inputmode="numeric" />')}${f('Disk (GiB)', `<input name="diskGib" value="${Math.max(20, t0?.minDiskGib ?? 20)}" inputmode="numeric" />`)}</div>
      <div class="grid-2">${f('SSH host port', `<input name="sshPort" value="${info.sshPort}" inputmode="numeric" />`)}${f('Packages (optional, space separated)', '<input name="packages" placeholder="e.g. git build-essential" spellcheck="false" />')}</div>
      <p class="muted nxi-text">${esc(info.seedInfo)}</p>
      <label class="check"><input type="checkbox" name="start" checked /> Start it when it is ready</label>`;
    const r = await dialog({
      title: 'New VM from a template',
      body,
      ok: 'Create',
      wide: true,
      onOpen(form) {
        const fill = () => {
          const t = info.templates.find((x) => x.key === form.template.value);
          if (!t) return;
          form.name.value = t.defaultName;
          form.hostname.value = t.defaultName;
          form.user.value = t.user;
          form.diskGib.value = Math.max(20, t.minDiskGib);
          form.querySelector('[data-t=note]').textContent = `${t.note}${t.cached ? ' Already downloaded.' : ' Downloaded when you create the VM.'}`;
        };
        form.template.onchange = fill;
        fill();
      },
      validate: (v) => (!v.name.trim() ? 'Give the VM a name.' : !v.password && !v.useKeys ? 'Set a password or log in with an SSH key: else nobody can log in.' : null),
    });
    if (!r) return;
    try {
      await api('POST', '/api/vms/templates', { host: hostId, ...r });
      toast('Making the VM: its progress is in the list.', 'ok');
      poll();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // ---------- events ----------

  root.addEventListener('click', async (e) => {
    const t = e.target;
    const m = t.closest('.vm-mode');
    if (m) return setMode(m.dataset.mode);
    if (t.closest('.avd-main')) return;
    const act = t.closest('[data-act]')?.dataset.act;
    if (act === 'connect') return host()?.connected && hostId ? disconnect() : connect();
    if (act === 'refresh') {
      await loadHosts();
      return poll();
    }
    if (act === 'new') return wizard(false);
    if (act === 'import') return wizard(true);
    if (act === 'templates') return templates();
    if (act === 'back') {
      if (focusMode) focusMode = false;
      else detailOpen = false;
      return applyStack();
    }
    const job = t.closest('[data-job-act]');
    if (job) {
      const id = job.closest('[data-job]').dataset.job;
      await api(job.dataset.jobAct === 'close' ? 'DELETE' : 'POST', job.dataset.jobAct === 'close' ? `/api/vms/jobs/${id}` : `/api/vms/jobs/${id}/cancel`).catch((er) => toast(er.message, 'error'));
      return poll();
    }
    const card = t.closest('.vm-card');
    if (card) {
      const key = card.dataset.key;
      const opBtn = t.closest('[data-op]');
      if (opBtn) return vmOp(opBtn.dataset.op, item(key));
      const go = t.closest('[data-go]');
      if (go) {
        select(key);
        setTab(go.dataset.go);
        if (go.dataset.go === 'console' && !item(key)?.console && item(key)?.running && item(key)?.kind === 'nx') openConsole('serial');
        return;
      }
      // while VMs are selected a click on a card toggles it (bulk.js), it does not open it
      if (t.closest('.bulk-check') || vmBulk.selected().length || e.ctrlKey || e.metaKey) return;
      return select(key);
    }
    const tabBtn = t.closest('.vm-tabs .dtab');
    if (tabBtn) return setTab(tabBtn.dataset.tab);
    const opBtn = t.closest('.vm-actions [data-op]');
    if (opBtn) return vmOp(opBtn.dataset.op);
    const v = t.closest('[data-v]');
    if (v) return displayAct(v.dataset.v);
    const c = t.closest('[data-c]');
    if (c) return consoleAct(c.dataset.c);
    const s = t.closest('[data-s],[data-d],[data-n],[data-u]');
    if (s && s.tagName === 'BUTTON' && $('tab').contains(s) && tab === 'storage') return storageAct(s);
    const w = t.closest('[data-w]');
    if (w) return networkAct(w);
  });
  root.addEventListener('keydown', (e) => {
    if (e.target.closest?.('.avd-main')) return;
    const card = e.target.closest?.('.vm-card');
    if (card && (e.key === 'Enter' || e.key === ' ') && e.target === card) {
      e.preventDefault();
      select(card.dataset.key);
    }
  });
  $('host').addEventListener('change', (e) => selectHost(e.target.value));
  $('search').addEventListener('input', (e) => {
    query = e.target.value;
    renderList();
  });
  narrowMq.addEventListener('change', applyStack);

  // ---------- Virtual machines | Android (AVD) ----------

  let pageShown = false;
  async function vmShow() {
    if (shown) return;
    shown = true;
    await loadHosts();
    render();
    poll();
  }
  function vmHide() {
    shown = false;
    clearTimeout(timer);
    closeScreen();
  }
  function applyMode() {
    for (const b of root.querySelectorAll('.vm-mode')) {
      b.classList.toggle('active', b.dataset.mode === mode);
      b.setAttribute('aria-selected', String(b.dataset.mode === mode));
    }
    root.querySelector('.vm-main').hidden = mode !== 'vms';
    $('avd').hidden = mode !== 'avd';
  }
  function setMode(next) {
    if (next === mode) return;
    mode = next;
    remember('neximus.vmsMode', mode);
    applyMode();
    if (!pageShown) return;
    if (mode === 'avd') {
      vmHide();
      avd.show();
    } else {
      avd.hide();
      vmShow();
    }
  }
  applyMode();

  return {
    async show() {
      if (pageShown) return;
      pageShown = true;
      if (mode === 'avd') avd.show();
      else await vmShow();
    },
    hide() {
      pageShown = false;
      vmHide();
      avd.hide();
    },
    focusSearch: () => (mode === 'avd' ? avd.focusSearch() : $('search').focus()),
  };
}
